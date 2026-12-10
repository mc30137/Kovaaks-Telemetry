//! 官方历史局详情视图（`src/gui/official_detail.rs`）。
//!
//! 从 `history_shell.rs` 拆出的三块官方局视图：
//! 1. [`render_official_summary_header`]：单局摘要头 + 可点击「置灰」页签栏；
//! 2. [`render_in_run_perf_curve`]：`.perf` 逐秒曲线（按实际有效时长标轴 + 逐秒悬停）或诚实提示；
//! 3. [`render_official_degradation_card`]：点击置灰页签后展示的诚实降级说明卡。
//!
//! 职责边界（硬约束）：
//! - 只消费 `RunCapabilities` 能力矩阵与按需解码的 `PerfDecodedRun`；不读磁盘、不重新去重、
//!   不自行构造 `AiCoachSessionReport`，也绝不编造官方记录未提供的数据。
//! - 所有选局 / 返回 / 跳转意图统一通过 `Option<HistoryShellAction>` 交还宿主原子提交。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{
    self, Align2, FontId, Pos2, Rect, RichText, Rounding, Sense, Stroke, Vec2,
};

use crate::collector::perf_watcher::{PerfDecodedRun, PerfSecondBucket};
use crate::gui::history_shell::{find_latest_complete_run_for_scenario, HistoryShellAction};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::official_history::{
    DisplaySourceBadge, DualPbSummary, FeatureUnavailableReason, HistoryRunRow, RunCapabilities,
};
use crate::gui::tabs::ActiveTabId;
use crate::gui::theme::{palette, type_scale, RichTextExt};
use crate::gui::widgets::{draw_dashed_line, render_mini_pill, show_card, show_tinted_notice};

/// 局内逐秒曲线画布高度（逻辑像素）。
const CURVE_HEIGHT: f32 = 188.0;
/// 曲绘画布左侧留给纵轴（命中率百分比）标签的宽度。
const CURVE_AXIS_LEFT: f32 = 40.0;
/// 曲绘画布右侧内缩（避免曲线贴住卡片边缘）。
const CURVE_AXIS_RIGHT: f32 = 14.0;
/// 横轴（时间）标签占用的底部高度。
const CURVE_AXIS_BOTTOM: f32 = 20.0;
/// 曲绘画布顶部内缩。
const CURVE_AXIS_TOP: f32 = 12.0;

// ============================================================================
// 通用文案 / 颜色映射
// ============================================================================

/// 官方来源徽章的文案与语义色。
fn source_badge(lang: UiLang, badge: DisplaySourceBadge) -> (&'static str, egui::Color32) {
    match badge {
        DisplaySourceBadge::OfficialPerf => (tr(lang, "官方 .perf 记录", "Official .perf"), palette::TEAL),
        DisplaySourceBadge::OfficialCsv => (
            tr(lang, "官方 Stats.csv", "Official Stats.csv"),
            palette::VIOLET,
        ),
        _ => (badge.short_label(lang == UiLang::Zh), palette::TEXT_SECONDARY),
    }
}

/// 功能不可用的诚实原因短文案（严格不使用「估算 / 回填」措辞）。
pub(crate) fn feature_unavailable_label(
    lang: UiLang,
    reason: FeatureUnavailableReason,
) -> &'static str {
    match reason {
        FeatureUnavailableReason::OfficialPerfOnly => tr(
            lang,
            "官方 .perf 不含 3D 靶面与输入流",
            "Official .perf has no 3D plane or input stream",
        ),
        FeatureUnavailableReason::OfficialCsvOnly => tr(
            lang,
            "官方 Stats.csv 仅含单局汇总",
            "Official Stats.csv has summary only",
        ),
        FeatureUnavailableReason::RawInputBackfillOnly => tr(
            lang,
            "仅 RawInput 回填，缺 3D 落点",
            "RawInput backfill only, no 3D landings",
        ),
        FeatureUnavailableReason::IncompleteTelemetry => {
            tr(lang, "本地遥测缺帧", "Local telemetry has frame gaps")
        }
        FeatureUnavailableReason::MissingReplaySidecar => {
            tr(lang, "缺少回放侧车文件", "Replay sidecar missing")
        }
        FeatureUnavailableReason::NoPerfTimeline => {
            tr(lang, "无匹配 .perf 逐秒文件", "No matching .perf timeline")
        }
    }
}

/// `mm:ss` 时间轴标签（局内时长均小于 1 小时）。
fn format_mmss(sec: u32) -> String {
    format!("{}:{:02}", sec / 60, sec % 60)
}

// ============================================================================
// 单局摘要头 + 可点击置灰页签栏
// ============================================================================

/// 渲染官方历史局的单局摘要头与「可点击置灰」纯遥测 Tab 栏（零布局跳动、严禁用 `add_enabled(false)`）。
pub(crate) fn render_official_summary_header(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    dual_pb: &DualPbSummary,
    active_degraded_tab: Option<ActiveTabId>,
    action_out: &mut Option<HistoryShellAction>,
) {
    show_card(ui, |ui| {
        // 第一行：场景名 + 来源徽章 + 时间
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(
                RichText::new(&row.scenario_name)
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            let (badge_txt, badge_col) = source_badge(lang, row.badge);
            render_mini_pill(ui, badge_txt, badge_col).on_hover_text(tr(
                lang,
                "官方历史记录只含单局汇总与（若存在）逐秒开火事件，不含 3D 靶面落点与 RawInput 帧数据。",
                "Official history holds summary plus (when present) per-second shot events — never 3D landings or RawInput frames.",
            ));
            ui.label(
                RichText::new(&row.date_label)
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_MUTED),
            );
            if row.is_empty_run {
                render_mini_pill(ui, tr(lang, "空局", "Empty run"), palette::ORANGE);
            }
        });

        ui.add_space(8.0);

        // 第二行：分数主值 + 双轨 PB 差值（全历史 / 完整采集）
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(
                RichText::new(format!("{:.1}", row.score))
                    .size(30.0)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            if let Some(ref pb) = dual_pb.all_history_pb {
                let diff = row.score - pb.score;
                let col = if diff >= -0.05 {
                    palette::GREEN
                } else {
                    palette::TEXT_SECONDARY
                };
                render_mini_pill(
                    ui,
                    &format!("{} {:+.1}", tr(lang, "全历史 PB", "All-Time PB"), diff),
                    col,
                )
                .on_hover_text(format!(
                    "{}: {:.1}",
                    tr(lang, "全历史最佳成绩", "All-time best"),
                    pb.score
                ));
            }
            if let Some(ref pb) = dual_pb.complete_pb {
                let diff = row.score - pb.score;
                let col = if diff >= -0.05 {
                    palette::GREEN
                } else {
                    palette::TEXT_SECONDARY
                };
                render_mini_pill(
                    ui,
                    &format!("{} {:+.1}", tr(lang, "完整 PB", "Complete PB"), diff),
                    col,
                )
                .on_hover_text(format!(
                    "{}: {:.1}",
                    tr(lang, "仅完整采集局最佳成绩", "Best among complete runs"),
                    pb.score
                ));
            }
        });

        ui.add_space(10.0);

        // 第三行：单局指标条（缺值一律显示 `—`，不留白也不补零）
        let items = vec![
            (
                tr(lang, "时长", "Duration").to_string(),
                row.duration_sec
                    .map(|s| format!("{:.1}s", s))
                    .unwrap_or_else(|| "—".to_string()),
            ),
            (
                tr(lang, "击杀", "Kills").to_string(),
                row.kills_total
                    .map(|k| k.to_string())
                    .unwrap_or_else(|| "—".to_string()),
            ),
            (
                tr(lang, "命中率", "Accuracy").to_string(),
                row.accuracy_pct
                    .map(|a| format!("{:.1}%", a))
                    .unwrap_or_else(|| "—".to_string()),
            ),
            (
                tr(lang, "击杀耗时", "TTK").to_string(),
                row.avg_ttk_ms
                    .map(|t| format!("{:.0} ms", t))
                    .unwrap_or_else(|| "—".to_string()),
            ),
            (
                tr(lang, "灵敏度", "Sens").to_string(),
                row.cm_per_360
                    .map(|c| format!("{:.1} cm", c))
                    .unwrap_or_else(|| "—".to_string()),
            ),
        ];
        paint_metric_strip(ui, &items);
    });

    ui.add_space(6.0);
    render_degraded_tab_bar(ui, lang, active_degraded_tab, action_out);
}

/// 以固定栅格的「标签 / 数值」指标条渲染，缺值不补零。
fn paint_metric_strip(ui: &mut egui::Ui, items: &[(String, String)]) {
    if items.is_empty() {
        return;
    }
    let avail = ui.available_width().max(160.0);
    let per_row = ((avail / 104.0).floor() as usize).clamp(1, items.len());
    let rows = items.len().div_ceil(per_row);
    let row_h = 38.0;
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(avail, row_h * rows as f32),
        Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    // 单元格宽度上限 150pt：指标少时左对齐成紧凑条带，避免被拉伸成空旷长条
    let cell_w = (rect.width() / per_row as f32).min(150.0);
    for (i, (label, value)) in items.iter().enumerate() {
        let r = i / per_row;
        let c = i % per_row;
        let cell = Rect::from_min_size(
            Pos2::new(rect.left() + cell_w * c as f32, rect.top() + row_h * r as f32),
            Vec2::new(cell_w, row_h),
        );
        if c > 0 {
            painter.line_segment(
                [
                    Pos2::new(cell.left() - 6.0, cell.top() + 4.0),
                    Pos2::new(cell.left() - 6.0, cell.top() + row_h - 10.0),
                ],
                Stroke::new(1.0, palette::BORDER_STRONG),
            );
        }
        painter.text(
            Pos2::new(cell.left() + 2.0, cell.top() + 2.0),
            Align2::LEFT_TOP,
            label,
            FontId::proportional(type_scale::FOOTNOTE),
            palette::TEXT_MUTED,
        );
        painter.text(
            Pos2::new(cell.left() + 2.0, cell.top() + 16.0),
            Align2::LEFT_TOP,
            value,
            FontId::proportional(13.0),
            palette::TEXT_PRIMARY,
        );
    }
}

/// 单行页签栏：局内曲线 + 7 个原位置「置灰但仍可点击」的纯遥测 Tab（保持零布局跳动）。
fn render_degraded_tab_bar(
    ui: &mut egui::Ui,
    lang: UiLang,
    active_degraded_tab: Option<ActiveTabId>,
    action_out: &mut Option<HistoryShellAction>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let curve_active = active_degraded_tab.is_none();
        let curve_btn = egui::Button::new(
            RichText::new(tr(lang, "局内曲线", "In-Run Curve"))
                .size(type_scale::CAPTION)
                .bold()
                .color(if curve_active {
                    palette::TEXT_DARK
                } else {
                    palette::TEXT_PRIMARY
                }),
        )
        .fill(if curve_active {
            palette::accent()
        } else {
            palette::BG_CARD_ALT
        })
        .rounding(Rounding::same(7.0));
        if ui.add(curve_btn).clicked() {
            *action_out = Some(HistoryShellAction::ReturnToPerfCurve);
        }

        let muted_tabs = [
            (ActiveTabId::Heatmap, tr(lang, "热力图 & 结论", "Heatmap")),
            (ActiveTabId::Polar8Way, tr(lang, "八方向雷达", "8-Way")),
            (
                ActiveTabId::ReactionFitts,
                tr(lang, "反应 & 动力学", "Reaction"),
            ),
            (
                ActiveTabId::MechanicsFatigue,
                tr(lang, "平滑 & 疲劳", "Smoothness"),
            ),
            (
                ActiveTabId::TimelineInspector,
                tr(lang, "逐发时序", "Timeline"),
            ),
            (ActiveTabId::Progression, tr(lang, "历史进化", "Progression")),
            (ActiveTabId::Replay, tr(lang, "回放", "Replay")),
        ];
        for (tab_id, lbl) in muted_tabs {
            let selected = active_degraded_tab == Some(tab_id);
            let btn = egui::Button::new(
                RichText::new(lbl)
                    .size(type_scale::CAPTION)
                    .color(if selected {
                        palette::TEXT_PRIMARY
                    } else {
                        palette::TEXT_MUTED
                    }),
            )
            .fill(if selected {
                palette::BG_RAISED
            } else {
                palette::BG_CARD
            })
            .stroke(Stroke::new(
                1.0,
                if selected {
                    palette::BORDER_STRONG
                } else {
                    palette::BORDER
                },
            ))
            .rounding(Rounding::same(7.0));
            if ui.add(btn).clicked() {
                *action_out = Some(HistoryShellAction::SwitchTab(tab_id));
            }
        }
    });
    if active_degraded_tab.is_none() {
        ui.add_space(4.0);
        ui.label(
            RichText::new(tr(
                lang,
                "纯遥测页签在官方记录下仍可点击，会打开「为何不可用」的诚实说明。",
                "Telemetry-only tabs stay clickable on official runs to explain why they are unavailable.",
            ))
            .size(type_scale::FOOTNOTE)
            .color(palette::TEXT_MUTED),
        );
    }
}

// ============================================================================
// 局内逐秒曲线
// ============================================================================

/// 逐秒时间轴的真实跨度：优先使用实际事件最大墙钟秒数，绝不套用场景预算时长。
fn perf_axis_span(decoded: &PerfDecodedRun) -> u32 {
    if decoded.observed_last_wall_sec.is_finite() && decoded.observed_last_wall_sec > 0.0 {
        return (decoded.observed_last_wall_sec.floor() as u32)
            .saturating_add(1)
            .max(1);
    }
    decoded
        .timeline
        .iter()
        .map(|b| b.sec.saturating_add(1))
        .max()
        .unwrap_or(0)
        .max(1)
}

/// 整局汇总口径（优先官方汇总，缺失时才由逐秒桶求和，两者皆空则保持 0）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct PerfTotals {
    fired: u32,
    hit: u32,
    kills: u32,
    score: f32,
    accuracy_pct: Option<f32>,
}

fn perf_totals(decoded: &PerfDecodedRun) -> PerfTotals {
    let s = &decoded.summary;
    let sum_fired: u32 = decoded.timeline.iter().map(|b| b.shots_fired).sum();
    let sum_hit: u32 = decoded.timeline.iter().map(|b| b.shots_hit).sum();
    let sum_kills: u32 = decoded.timeline.iter().map(|b| b.kills).sum();
    let sum_score: f32 = decoded.timeline.iter().map(|b| b.score_delta).sum();

    let fired = if s.official_shots_fired > 0 {
        s.official_shots_fired
    } else {
        sum_fired
    };
    let hit = if s.official_shots_hit > 0 {
        s.official_shots_hit
    } else {
        sum_hit
    };
    let kills = if s.official_kills > 0 {
        s.official_kills
    } else {
        sum_kills
    };
    let score = if s.official_score.abs() > 1e-6 {
        s.official_score
    } else {
        sum_score
    };
    PerfTotals {
        fired,
        hit,
        kills,
        score,
        accuracy_pct: if fired > 0 {
            Some(hit as f32 / fired as f32 * 100.0)
        } else {
            None
        },
    }
}

/// 在逐秒桶序列中定位与目标秒最近的一桶（用于悬停十字线）。
fn nearest_bucket_by_sec<'a>(
    decoded: &'a PerfDecodedRun,
    target_sec: u32,
) -> Option<&'a PerfSecondBucket> {
    decoded.timeline.iter().min_by_key(|b| {
        if b.sec >= target_sec {
            b.sec - target_sec
        } else {
            target_sec - b.sec
        }
    })
}

/// 悬停卡文案：时间 / 开火 / 命中 / 命中率 / 击杀 / 分数增量（零开火秒命中率显示 `—`）。
fn bucket_detail_lines(bucket: &PerfSecondBucket, lang: UiLang) -> Vec<String> {
    vec![
        format_mmss(bucket.sec),
        format!(
            "{} {} · {} {}",
            tr(lang, "开火", "Shots"),
            bucket.shots_fired,
            tr(lang, "命中", "Hits"),
            bucket.shots_hit
        ),
        format!(
            "{} {}",
            tr(lang, "命中率", "Accuracy"),
            bucket
                .accuracy_pct
                .map(|a| format!("{:.1}%", a))
                .unwrap_or_else(|| "—".to_string())
        ),
        format!(
            "{} {} · {} {:+.1}",
            tr(lang, "击杀", "Kills"),
            bucket.kills,
            tr(lang, "分数", "Score"),
            bucket.score_delta
        ),
    ]
}

/// 渲染 `.perf` 局内逐秒曲线，或 `Stats.csv` / 无事件时的诚实提示。
pub(crate) fn render_in_run_perf_curve(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    perf_result: Option<&Result<PerfDecodedRun, String>>,
) {
    show_card(ui, |ui| {
        if let Err(reason) = row.capabilities.perf_curve {
            show_tinted_notice(ui, palette::TEXT_SECONDARY, |ui| {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "该记录不包含逐秒曲线数据",
                        "This record carries no per-second curve data",
                    ))
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(feature_unavailable_label(lang, reason))
                        .size(type_scale::BODY)
                        .color(palette::TEXT_SECONDARY),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "上方摘要仍为 KovaaK's 官方原始数值（分数 / 击杀 / 命中率 / 时长），仅缺少逐秒时间轴。",
                        "The summary above still shows KovaaK's official raw values (score / kills / accuracy / duration); only the per-second timeline is missing.",
                    ))
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_MUTED),
                );
            });
            return;
        }

        let Some(res) = perf_result else {
            ui.label(
                RichText::new(tr(lang, "正在准备局内曲线…", "Preparing in-run curve…"))
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_MUTED),
            );
            return;
        };
        let Ok(decoded) = res else {
            ui.label(
                RichText::new(tr(
                    lang,
                    "官方 .perf 文件读取或解码失败（已安全跳过，不编造数据）。",
                    "Failed to decode .perf file (honestly skipped without fabrication).",
                ))
                .size(type_scale::BODY)
                .color(palette::AMBER),
            );
            return;
        };

        let totals = perf_totals(decoded);
        let agg = vec![
            (
                tr(lang, "开火", "Shots").to_string(),
                totals.fired.to_string(),
            ),
            (tr(lang, "命中", "Hits").to_string(), totals.hit.to_string()),
            (
                tr(lang, "命中率", "Accuracy").to_string(),
                totals
                    .accuracy_pct
                    .map(|a| format!("{:.1}%", a))
                    .unwrap_or_else(|| "—".to_string()),
            ),
            (
                tr(lang, "击杀", "Kills").to_string(),
                totals.kills.to_string(),
            ),
            (
                tr(lang, "总分", "Score").to_string(),
                format!("{:.1}", totals.score),
            ),
        ];
        paint_metric_strip(ui, &agg);
        ui.add_space(6.0);

        if !decoded.has_timed_events || decoded.timeline.is_empty() {
            show_tinted_notice(ui, palette::TEXT_SECONDARY, |ui| {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "该 .perf 文件未记录逐秒事件时间戳",
                        "This .perf file recorded no per-second timestamps",
                    ))
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "仅可查看上方单局汇总数据；本软件不会用平均值拉平出虚假的逐秒曲线。",
                        "Only the summary above is available; no synthetic flat curve is drawn from averages.",
                    ))
                    .size(type_scale::BODY)
                    .color(palette::TEXT_SECONDARY),
                );
            });
            return;
        }

        let span_sec = perf_axis_span(decoded);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(
                RichText::new(format!(
                    "{} (0:00–{})",
                    tr(
                        lang,
                        "局内逐秒命中率曲线",
                        "In-Run Per-Second Accuracy"
                    ),
                    format_mmss(span_sec)
                ))
                .size(type_scale::CAPTION)
                .bold()
                .color(palette::TEXT_PRIMARY),
            );
            render_mini_pill(
                ui,
                &format!("{} {}s", tr(lang, "有效记录", "Recorded"), span_sec),
                palette::TEXT_SECONDARY,
            );
            if (decoded.time_scale - 1.0).abs() > 0.01 {
                render_mini_pill(
                    ui,
                    &format!("TimeScale {:.2}x", decoded.time_scale),
                    palette::TEAL,
                )
                .on_hover_text(tr(
                    lang,
                    "游戏内减速倍率；横轴按实际记录到的秒数标轴，不做墙钟换算。",
                    "In-game slowdown factor; the x-axis follows actually recorded seconds, not wall-clock.",
                ));
            }
        });

        ui.add_space(6.0);
        paint_perf_curve_canvas(ui, lang, decoded, span_sec);

        // 有效记录跨度与官方局时长不一致时如实说明（不拉伸坐标、不补零）
        let declared = decoded.summary.duration_sec;
        if declared > 1.0 && (declared - span_sec as f64).abs() > 1.5 {
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "{}: {}s · {}: {:.0}s（{}）",
                    tr(lang, "有效记录", "Recorded"),
                    span_sec,
                    tr(lang, "官方局时长", "official run length"),
                    declared,
                    tr(
                        lang,
                        "未记录的秒不绘制，绝不补零",
                        "unrecorded seconds are skipped, never zero-filled"
                    )
                ))
                .size(type_scale::FOOTNOTE)
                .color(palette::TEXT_MUTED),
            );
        }
    });
}

/// 绘制带坐标轴、参考网格与逐秒悬停的命中率曲线画布。
fn paint_perf_curve_canvas(
    ui: &mut egui::Ui,
    lang: UiLang,
    decoded: &PerfDecodedRun,
    span_sec: u32,
) {
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(ui.available_width().max(260.0), CURVE_HEIGHT),
        Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, Rounding::same(8.0), palette::BG_CANVAS);

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + CURVE_AXIS_LEFT, rect.top() + CURVE_AXIS_TOP),
        Pos2::new(
            rect.right() - CURVE_AXIS_RIGHT,
            rect.bottom() - CURVE_AXIS_BOTTOM,
        ),
    );

    // ---- 纵轴：命中率 0/25/50/75/100% 参考网格 ----
    for pct in [0.0_f32, 25.0, 50.0, 75.0, 100.0] {
        let y = plot.bottom() - (pct / 100.0) * plot.height();
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0, palette::GRID_LINE),
        );
        painter.text(
            Pos2::new(plot.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            format!("{:.0}%", pct),
            FontId::proportional(9.5),
            palette::TEXT_MUTED,
        );
    }

    // ---- 横轴：按实际记录跨度均分 4 段，标签为 mm:ss ----
    let ticks = 4usize;
    for i in 0..=ticks {
        let t = i as f32 / ticks as f32;
        let x = plot.left() + t * plot.width();
        let sec = (span_sec as f32 * t).round() as u32;
        painter.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1.0, palette::GRID_LINE),
        );
        let (anchor, label_x) = if i == 0 {
            (Align2::LEFT_TOP, x + 2.0)
        } else if i == ticks {
            (Align2::RIGHT_TOP, x - 2.0)
        } else {
            (Align2::CENTER_TOP, x)
        };
        painter.text(
            Pos2::new(label_x, plot.bottom() + 4.0),
            anchor,
            format_mmss(sec),
            FontId::proportional(9.5),
            palette::TEXT_MUTED,
        );
    }
    painter.line_segment(
        [
            Pos2::new(plot.left(), plot.bottom()),
            Pos2::new(plot.right(), plot.bottom()),
        ],
        Stroke::new(1.0, palette::AXIS_LINE),
    );

    let x_of = |sec: u32| -> f32 {
        if span_sec <= 1 {
            plot.center().x
        } else {
            plot.left() + (sec as f32 / (span_sec - 1) as f32) * plot.width()
        }
    };

    // ---- 曲线：仅连接相邻且均有命中率的秒，缺口断线（不补 0%）----
    let accent = palette::accent();
    let mut prev: Option<(u32, Pos2)> = None;
    for b in decoded.timeline.iter() {
        let Some(acc) = b.accuracy_pct else {
            prev = None;
            continue;
        };
        let point = Pos2::new(
            x_of(b.sec),
            plot.bottom() - (acc.clamp(0.0, 100.0) / 100.0) * plot.height(),
        );
        if let Some((prev_sec, prev_pt)) = prev {
            painter.line_segment([prev_pt, point], Stroke::new(1.8, accent));
            if prev_sec.saturating_add(1) == b.sec {
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        prev_pt,
                        point,
                        Pos2::new(point.x, plot.bottom()),
                        Pos2::new(prev_pt.x, plot.bottom()),
                    ],
                    palette::tint(accent, 12),
                    Stroke::NONE,
                ));
            }
        }
        painter.circle_filled(point, 2.2, accent);
        prev = Some((b.sec, point));
    }

    if decoded.timeline.iter().all(|b| b.accuracy_pct.is_none()) {
        painter.text(
            plot.center(),
            Align2::CENTER_CENTER,
            tr(
                lang,
                "本局每秒均无开火记录，无命中率可绘制",
                "No shots were fired in any second — nothing to plot",
            ),
            FontId::proportional(11.5),
            palette::TEXT_MUTED,
        );
        return;
    }

    // ---- 悬停：十字线 + 逐秒明细卡 ----
    let Some(hover) = resp.hover_pos().filter(|p| plot.contains(*p)) else {
        return;
    };
    let ratio = ((hover.x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0);
    let target_sec = (ratio * (span_sec.saturating_sub(1).max(1)) as f32).round() as u32;
    let Some(bucket) = nearest_bucket_by_sec(decoded, target_sec) else {
        return;
    };

    let cx = x_of(bucket.sec);
    draw_dashed_line(
        &painter,
        Pos2::new(cx, plot.top()),
        Pos2::new(cx, plot.bottom()),
        Stroke::new(1.0, palette::TEXT_MUTED),
        3.0,
        3.0,
    );
    if let Some(acc) = bucket.accuracy_pct {
        let cy = plot.bottom() - (acc.clamp(0.0, 100.0) / 100.0) * plot.height();
        painter.circle_filled(Pos2::new(cx, cy), 4.2, accent);
        painter.circle_stroke(
            Pos2::new(cx, cy),
            6.4,
            Stroke::new(1.2, palette::tint(accent, 120)),
        );
    }
    paint_hover_card(&painter, cx, &bucket_detail_lines(bucket, lang), rect, plot);
}

/// 在曲线画布内绘制逐秒明细卡，自动左右翻转避免溢出。
fn paint_hover_card(
    painter: &egui::Painter,
    anchor_x: f32,
    lines: &[String],
    bounds: Rect,
    plot: Rect,
) {
    let width = 172.0_f32;
    let line_h = 15.0_f32;
    let height = 10.0 + line_h * lines.len() as f32;
    let mut left = anchor_x + 12.0;
    if left + width > bounds.right() - 4.0 {
        left = anchor_x - 12.0 - width;
    }
    let left = left.max(bounds.left() + 4.0);
    let top = (plot.top() + 2.0)
        .min(bounds.bottom() - height - 4.0)
        .max(bounds.top() + 2.0);
    let card = Rect::from_min_size(Pos2::new(left, top), Vec2::new(width, height));
    painter.rect_filled(card, Rounding::same(7.0), palette::BG_PANEL);
    painter.rect_stroke(card, Rounding::same(7.0), Stroke::new(1.0, palette::BORDER_STRONG));

    for (i, line) in lines.iter().enumerate() {
        let color = if i == 0 {
            palette::TEXT_PRIMARY
        } else {
            palette::TEXT_SECONDARY
        };
        painter.text(
            Pos2::new(card.left() + 9.0, card.top() + 5.0 + line_h * i as f32),
            Align2::LEFT_TOP,
            line,
            FontId::proportional(if i == 0 { 11.5 } else { 10.5 }),
            color,
        );
    }
}

// ============================================================================
// 诚实降级说明卡
// ============================================================================

/// 渲染官方局点击置灰纯遥测 Tab 后的诚实降级说明卡（含直达返回按钮与最近完整局跳转）。
pub(crate) fn render_official_degradation_card(
    ui: &mut egui::Ui,
    lang: UiLang,
    rows: &[HistoryRunRow],
    current_row: &HistoryRunRow,
    capabilities: &RunCapabilities,
    action_out: &mut Option<HistoryShellAction>,
) {
    show_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            render_mini_pill(
                ui,
                tr(lang, "零编造原则", "Zero Fabrication"),
                palette::AMBER,
            );
            ui.label(
                RichText::new(tr(
                    lang,
                    "该页签在官方记录下不可用",
                    "This tab is unavailable for official records",
                ))
                .size(type_scale::SECTION_TITLE)
                .bold()
                .color(palette::TEXT_PRIMARY),
            );
        });
        ui.add_space(6.0);
        ui.label(
            RichText::new(tr(
                lang,
                "当前选中为 KovaaK's 官方历史记录：只包含单局汇总与（若存在）逐秒开火事件，不包含 3D 靶面落点与 RawInput 逐帧遥测。为保证零编造原则，本软件不会估算或回填 3D 热力图、3D 回放、八方向雷达或手部动力学指标。",
                "This is a KovaaK's official history record: summary plus (when present) per-second shot events only — no 3D target plane, no RawInput frames. Per the zero-fabrication policy, 3D heatmaps, 3D replay, 8-way polar and hand kinetics are never estimated or backfilled.",
            ))
            .size(type_scale::BODY)
            .color(palette::TEXT_SECONDARY),
        );

        ui.add_space(10.0);
        let capability_rows: [(&'static str, Result<(), FeatureUnavailableReason>); 5] = [
            (
                tr(lang, "局内逐秒曲线", "In-run per-second curve"),
                capabilities.perf_curve,
            ),
            (
                tr(lang, "3D 热力图 & 八方向", "3D heatmap & 8-way"),
                capabilities.diagnostics_3d,
            ),
            (
                tr(lang, "逐发时序检视", "Shot timeline inspector"),
                capabilities.timeline_inspector,
            ),
            (
                tr(lang, "3D 回放", "3D replay"),
                capabilities.replay_3d,
            ),
            (
                tr(lang, "跨局对比", "Cross-run compare"),
                capabilities.compare,
            ),
        ];
        paint_capability_rows(ui, lang, &capability_rows);

        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let ret_label = if current_row.capabilities.perf_curve.is_ok() {
                tr(lang, "返回局内曲线", "Back to In-Run Curve")
            } else {
                tr(lang, "返回单局摘要", "Back to Run Summary")
            };
            let ret_btn = egui::Button::new(
                RichText::new(ret_label)
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_PRIMARY),
            )
            .fill(palette::BG_CARD_ALT)
            .rounding(Rounding::same(7.0));
            if ui.add(ret_btn).clicked() {
                *action_out = Some(HistoryShellAction::ReturnToPerfCurve);
            }

            match find_latest_complete_run_for_scenario(rows, &current_row.scenario_key) {
                Some(latest) => {
                    let jump_btn = egui::Button::new(
                        RichText::new(tr(
                            lang,
                            "跳到本项目最近完整局",
                            "Jump to Latest Complete Run",
                        ))
                        .size(type_scale::CAPTION)
                        .bold()
                        .color(palette::TEXT_DARK),
                    )
                    .fill(palette::accent())
                    .rounding(Rounding::same(7.0));
                    if ui
                        .add(jump_btn)
                        .on_hover_text(format!(
                            "{} {} · {:.1}",
                            latest.date_label,
                            latest.badge.short_label(lang == UiLang::Zh),
                            latest.score
                        ))
                        .clicked()
                    {
                        *action_out = Some(HistoryShellAction::JumpToLatestComplete(
                            current_row.scenario_key.clone(),
                        ));
                    }
                }
                None => {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "本项目暂无完整 3D 遥测局可跳转",
                            "No complete 3D telemetry run for this scenario yet",
                        ))
                        .size(type_scale::FOOTNOTE)
                        .color(palette::TEXT_MUTED),
                    );
                }
            }
        });
    });
}

/// 以圆点 + 名称 + 诚实原因渲染能力矩阵，可用项填实心绿点、不可用项为空心环。
fn paint_capability_rows(
    ui: &mut egui::Ui,
    lang: UiLang,
    items: &[(&str, Result<(), FeatureUnavailableReason>)],
) {
    if items.is_empty() {
        return;
    }
    let row_h = 20.0;
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width().max(160.0), row_h * items.len() as f32),
        Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    for (i, (label, res)) in items.iter().enumerate() {
        let cy = rect.top() + row_h * (i as f32 + 0.5);
        match res {
            Ok(()) => {
                painter.circle_filled(Pos2::new(rect.left() + 4.0, cy), 3.0, palette::GREEN);
            }
            Err(_) => {
                painter.circle_stroke(
                    Pos2::new(rect.left() + 4.0, cy),
                    3.0,
                    Stroke::new(1.2, palette::TEXT_MUTED),
                );
            }
        }
        painter.text(
            Pos2::new(rect.left() + 14.0, cy),
            Align2::LEFT_CENTER,
            *label,
            FontId::proportional(type_scale::CAPTION),
            palette::TEXT_SECONDARY,
        );
        let (status, color) = match res {
            Ok(()) => (tr(lang, "可用", "Available"), palette::GREEN),
            Err(reason) => (
                feature_unavailable_label(lang, *reason),
                palette::TEXT_MUTED,
            ),
        };
        painter.text(
            Pos2::new(rect.left() + 208.0, cy),
            Align2::LEFT_CENTER,
            status,
            FontId::proportional(type_scale::FOOTNOTE),
            color,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::data::normalize_scenario_key;
    use crate::gui::official_history::{
        compute_capabilities, compute_dual_pb, RunEvidence, RunId,
    };
    use crate::gui::theme::configure_visuals_and_fonts;
    use crate::types::OfficialPerfSummary;
    use eframe::egui::Rect;
    use std::path::PathBuf;

    fn bucket(sec: u32, fired: u32, hit: u32, kills: u32, delta: f32) -> PerfSecondBucket {
        PerfSecondBucket {
            sec,
            shots_fired: fired,
            shots_hit: hit,
            shots_missed: fired.saturating_sub(hit),
            kills,
            score_delta: delta,
            accuracy_pct: (fired > 0).then(|| hit as f32 / fired as f32 * 100.0),
        }
    }

    fn decoded_with(timeline: Vec<PerfSecondBucket>, duration: f64, scale: f32) -> PerfDecodedRun {
        PerfDecodedRun {
            summary: OfficialPerfSummary {
                duration_sec: duration,
                ..Default::default()
            },
            has_timed_events: !timeline.is_empty(),
            timeline,
            time_scale: scale,
            observed_last_wall_sec: 0.0,
        }
    }

    fn mk_row(
        id: RunId,
        scen: &str,
        epoch_ms: u64,
        score: f32,
        badge: DisplaySourceBadge,
    ) -> HistoryRunRow {
        let evidence = RunEvidence {
            telemetry_path: matches!(id, RunId::Telemetry(_)).then(|| PathBuf::from("a.json")),
            perf_path: matches!(badge, DisplaySourceBadge::OfficialPerf)
                .then(|| PathBuf::from("a.perf")),
            csv_path: matches!(badge, DisplaySourceBadge::OfficialCsv)
                .then(|| PathBuf::from("a.csv")),
            has_replay_sidecar: badge == DisplaySourceBadge::Complete,
        };
        HistoryRunRow {
            id,
            scenario_name: scen.to_string(),
            scenario_key: normalize_scenario_key(scen),
            epoch_ms,
            date_label: "12-10 18:00".to_string(),
            date_day: "2026-12-10".to_string(),
            score,
            accuracy_pct: Some(82.0),
            kills_total: Some(30),
            avg_ttk_ms: badge.is_complete().then_some(400.0),
            duration_sec: Some(60.0),
            cm_per_360: badge.is_complete().then_some(34.6),
            is_empty_run: false,
            is_synthetic: false,
            badge,
            capabilities: compute_capabilities(badge, &evidence),
            evidence,
            telemetry_index: None,
        }
    }

    #[test]
    fn axis_span_follows_recorded_seconds_not_declared_duration() {
        // 0.75x SlowMo 局：官方 declaration 是 100s，但实际只记录到 59 秒桶
        let timeline: Vec<_> = (0..60).map(|s| bucket(s, 2, 1, 0, 1.0)).collect();
        let decoded = decoded_with(timeline, 100.0, 0.75);
        assert_eq!(perf_axis_span(&decoded), 60);

        // 中间存在空洞（第 10~19 秒无记录）时，跨度仍按最后记录到的秒数
        let gapped: Vec<_> = (0..10)
            .chain(20..30)
            .map(|s| bucket(s, 1, 1, 0, 0.5))
            .collect();
        let decoded = decoded_with(gapped, 30.0, 1.0);
        assert_eq!(perf_axis_span(&decoded), 30);

        // 空时间轴必须退化为 1，绝不出现 0 或除零
        let decoded = decoded_with(Vec::new(), 60.0, 1.0);
        assert_eq!(perf_axis_span(&decoded), 1);
    }

    #[test]
    fn totals_prefer_official_summary_then_fall_back_to_timeline() {
        let timeline = vec![bucket(0, 3, 2, 1, 10.0), bucket(1, 5, 1, 0, 4.0)];
        let mut decoded = decoded_with(timeline, 60.0, 1.0);
        // 官方汇总缺失时由逐秒桶求和
        let t = perf_totals(&decoded);
        assert_eq!((t.fired, t.hit, t.kills), (8, 3, 1));
        assert!((t.score - 14.0).abs() < 1e-4);
        assert!((t.accuracy_pct.unwrap() - 37.5).abs() < 1e-4);

        // 官方汇总存在时以官方为准，不被逐秒桶覆盖
        decoded.summary.official_shots_fired = 10;
        decoded.summary.official_shots_hit = 5;
        decoded.summary.official_kills = 2;
        decoded.summary.official_score = 66.5;
        let t = perf_totals(&decoded);
        assert_eq!((t.fired, t.hit, t.kills), (10, 5, 2));
        assert!((t.score - 66.5).abs() < 1e-4);
        assert!((t.accuracy_pct.unwrap() - 50.0).abs() < 1e-4);

        // 零开火局绝不编造 0% 命中率
        let empty = decoded_with(vec![bucket(0, 0, 0, 0, 0.0)], 60.0, 1.0);
        assert!(perf_totals(&empty).accuracy_pct.is_none());
    }

    #[test]
    fn hover_resolves_nearest_bucket_and_zero_fire_second_stays_honest() {
        let timeline = vec![
            bucket(0, 2, 2, 0, 3.0),
            bucket(1, 0, 0, 0, 0.0),
            bucket(2, 4, 3, 1, 7.5),
        ];
        let decoded = decoded_with(timeline, 60.0, 1.0);
        assert_eq!(nearest_bucket_by_sec(&decoded, 0).unwrap().sec, 0);
        assert_eq!(nearest_bucket_by_sec(&decoded, 1).unwrap().sec, 1);
        assert_eq!(nearest_bucket_by_sec(&decoded, 2).unwrap().sec, 2);
        // 超出末端的探测值夹回最近桶而不是产生空指针
        assert_eq!(nearest_bucket_by_sec(&decoded, 99).unwrap().sec, 2);

        let lines = bucket_detail_lines(nearest_bucket_by_sec(&decoded, 1).unwrap(), UiLang::Zh);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], "0:01");
        assert!(lines[2].contains('—'), "零开火秒命中率必须显示 —：{lines:?}");
        assert!(!lines[2].contains("0.0%"), "零开火秒绝不写 0%：{lines:?}");
        assert_eq!(lines[3], "击杀 0 · 分数 +0.0");

        let en = bucket_detail_lines(nearest_bucket_by_sec(&decoded, 2).unwrap(), UiLang::En);
        assert_eq!(en[0], "0:02");
        assert!(en[2].starts_with("Accuracy 75.0%"), "{en:?}");
    }

    #[test]
    fn feature_unavailable_labels_are_bilingual_and_never_suggest_estimation() {
        for reason in [
            FeatureUnavailableReason::OfficialPerfOnly,
            FeatureUnavailableReason::OfficialCsvOnly,
            FeatureUnavailableReason::RawInputBackfillOnly,
            FeatureUnavailableReason::IncompleteTelemetry,
            FeatureUnavailableReason::MissingReplaySidecar,
            FeatureUnavailableReason::NoPerfTimeline,
        ] {
            let zh = feature_unavailable_label(UiLang::Zh, reason);
            let en = feature_unavailable_label(UiLang::En, reason);
            assert!(!zh.is_empty() && !en.is_empty());
            assert_ne!(zh, en, "中英文案必须分离：{reason:?}");
            assert!(!zh.contains("估算") && !en.to_lowercase().contains("estimate"));
        }
    }

    #[test]
    fn headless_official_detail_renders_all_three_states() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);

        let rows = vec![
            mk_row(
                RunId::Official("off_perf".into()),
                "1wall 6targets small",
                2000,
                125.0,
                DisplaySourceBadge::OfficialPerf,
            ),
            mk_row(
                RunId::Official("off_csv".into()),
                "1wall 6targets small",
                1800,
                118.0,
                DisplaySourceBadge::OfficialCsv,
            ),
            mk_row(
                RunId::Telemetry(PathBuf::from("full.json")),
                "1wall 6targets small",
                1500,
                115.0,
                DisplaySourceBadge::Complete,
            ),
        ];
        let dual_pb = compute_dual_pb(&rows, "1wall 6targets small");
        let timeline: Vec<_> = (0..60).map(|s| bucket(s, 3, 2, 0, 2.0)).collect();
        let ok_perf = Ok(decoded_with(timeline, 60.0, 1.0));
        let no_event = Ok(decoded_with(Vec::new(), 60.0, 1.0));
        let broken: Result<PerfDecodedRun, String> = Err("corrupt".into());

        let mut raw_input = egui::RawInput::default();
        raw_input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 760.0)));

        for degraded in [None, Some(ActiveTabId::Replay)] {
            let _ = ctx.run(raw_input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut action = None;
                    render_official_summary_header(
                        ui,
                        UiLang::Zh,
                        &rows[0],
                        &dual_pb,
                        degraded,
                        &mut action,
                    );
                    assert!(action.is_none(), "纯渲染不应自行触发状态迁移");
                    if degraded.is_some() {
                        render_official_degradation_card(
                            ui,
                            UiLang::Zh,
                            &rows,
                            &rows[0],
                            &rows[0].capabilities,
                            &mut action,
                        );
                    } else {
                        for perf in [&ok_perf, &no_event, &broken] {
                            render_in_run_perf_curve(ui, UiLang::Zh, &rows[0], Some(perf));
                        }
                        // csv 局与尚未加载的 .perf 也必须走诚实分支而不 panic
                        render_in_run_perf_curve(ui, UiLang::Zh, &rows[1], None);
                        render_in_run_perf_curve(ui, UiLang::En, &rows[0], None);
                    }
                });
            });
        }
    }

    #[test]
    fn degradation_card_jump_target_only_exists_for_complete_runs() {
        // 仅官方局：没有任何完整 3D 遥测局可跳转
        let official_only = vec![mk_row(
            RunId::Official("off".into()),
            "Pasu",
            2000,
            120.0,
            DisplaySourceBadge::OfficialPerf,
        )];
        assert!(
            find_latest_complete_run_for_scenario(&official_only, "pasu").is_none(),
            "官方局不得被当作完整局跳转目标"
        );

        // 混入完整局后按钮出现并指向最近一局
        let mut rows = official_only;
        rows.push(mk_row(
            RunId::Telemetry(PathBuf::from("c1.json")),
            "Pasu",
            1500,
            100.0,
            DisplaySourceBadge::Complete,
        ));
        rows.push(mk_row(
            RunId::Telemetry(PathBuf::from("c2.json")),
            "Pasu",
            1700,
            108.0,
            DisplaySourceBadge::Complete,
        ));
        let target = find_latest_complete_run_for_scenario(&rows, "pasu").unwrap();
        assert_eq!(target.id, RunId::Telemetry(PathBuf::from("c2.json")));
    }
}
