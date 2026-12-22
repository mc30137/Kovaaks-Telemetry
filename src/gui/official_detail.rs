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
    self, Align2, Color32, FontId, Margin, Mesh, Pos2, Rect, RichText, Rounding,
    Sense, Stroke, Vec2,
};

use crate::collector::perf_watcher::{PerfDecodedRun, PerfSecondBucket};
use crate::gui::history_shell::{find_latest_complete_run_for_scenario, HistoryShellAction};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::official_history::{
    DisplaySourceBadge, DualPbSummary, FeatureUnavailableReason, HistoryRunRow, RunCapabilities,
};
use crate::gui::celebration::CelebrationFrame;
use crate::gui::motion::{self, MotionTokens};
use crate::gui::score_sectors::{local_pace::LocalPaceReason, Highlight, Pace, Review};
mod score_feedback;
use crate::gui::sector_best::{RunHighlights, WindowHighlight, DEFAULT_WINDOW_SEC, WINDOW_SIZES};
use crate::gui::settings::{AppSettings, ScoreCurveMode};
use crate::gui::tabs::ActiveTabId;
use crate::gui::theme::{palette, type_scale, RichTextExt};
use crate::gui::widgets::{
    draw_dashed_line, lerp_color, render_mini_pill, render_segmented_pill_bar, show_card,
    show_tinted_notice,
};

/// 局内双轴曲线画布高度（逻辑像素，对齐原型 215px）。
const CURVE_HEIGHT: f32 = 215.0;
/// 曲绘画布左侧留给纵轴（累计得分）标签的宽度。
const CURVE_AXIS_LEFT: f32 = 44.0;
/// 曲绘画布右侧留给纵轴（命中率百分比）标签的宽度。
const CURVE_AXIS_RIGHT: f32 = 44.0;
/// 横轴（时间）标签占用的底部高度。
const CURVE_AXIS_BOTTOM: f32 = 20.0;
/// 曲绘画布顶部内缩（预留顶部金色最佳赛段徽章空间）。
const CURVE_AXIS_TOP: f32 = 26.0;

/// 局内得分与命中率走势图交互状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PerfCurveUiState {
    pub(crate) mode: ScoreCurveMode,
    pub(crate) show_score: bool,
    pub(crate) show_acc: bool,
    pub(crate) show_best: bool,
    pub(crate) collapsed: bool,
    pub(crate) window_sec: usize,
    pub(crate) chip_hover_sec: Option<u32>,
    pub(crate) score_review_pending: bool,
}

impl Default for PerfCurveUiState {
    fn default() -> Self {
        Self {
            mode: ScoreCurveMode::default(),
            show_score: true,
            show_acc: true,
            show_best: true,
            collapsed: false,
            window_sec: DEFAULT_WINDOW_SEC,
            chip_hover_sec: None,
            score_review_pending: false,
        }
    }
}

impl PerfCurveUiState {
    pub(crate) fn from_settings(settings: &AppSettings) -> Self {
        let win = if WINDOW_SIZES.contains(&(settings.sector_best_window_sec as usize)) {
            settings.sector_best_window_sec as usize
        } else {
            DEFAULT_WINDOW_SEC
        };
        Self {
            mode: settings.score_curve_mode,
            show_score: true,
            show_acc: !settings.score_curve_hide_acc,
            show_best: !settings.score_curve_hide_best,
            collapsed: settings.score_curve_collapsed,
            window_sec: win,
            chip_hover_sec: None,
            score_review_pending: false,
        }
    }

    pub(crate) fn apply_to_settings(&self, settings: &mut AppSettings) {
        settings.score_curve_mode = self.mode;
        settings.score_curve_collapsed = self.collapsed;
        settings.score_curve_hide_score = false;
        settings.score_curve_hide_acc = !self.show_acc;
        settings.score_curve_hide_best = !self.show_best;
    }

    pub(crate) fn apply_window_to_settings(&self, settings: &mut AppSettings) {
        settings.sector_best_window_sec = if WINDOW_SIZES.contains(&self.window_sec) {
            self.window_sec as u8
        } else {
            DEFAULT_WINDOW_SEC as u8
        };
    }
}

/// 局内走势图向宿主回传的交互动作。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PerfCurveAction {
    pub(crate) replay_window: Option<(u32, u32)>,
    pub(crate) settings_changed: bool,
    pub(crate) window_changed: bool,
}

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
        // 第一行：来源徽章 + 时间（项目名由历史页顶部触发器唯一渲染，此处不得再画）
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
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

/// 逐秒时间轴的真实跨度：使用实际分桶的最后一秒，绝不套用场景预算时长。
fn perf_axis_span(decoded: &PerfDecodedRun) -> u32 {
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

/// 单秒派生点（严格忠实于 `.perf` 桶，无开火秒不补 0% 命中率）。
#[derive(Debug, Clone, Copy)]
struct DerivedPerfPoint<'a> {
    bucket: &'a PerfSecondBucket,
    cum_score: f32,
    active: bool,
    recent_accuracy_pct: Option<f32>,
}

/// 按秒升序构建累计得分序列（过滤非有限值）。
fn build_cumulative_series(decoded: &PerfDecodedRun) -> (Vec<DerivedPerfPoint<'_>>, bool, f32, f32) {
    let mut ordered: Vec<&PerfSecondBucket> = decoded.timeline.iter().collect();
    ordered.sort_by_key(|b| b.sec);

    let mut running = 0.0_f32;
    let mut has_score = false;
    let mut min_score = 0.0_f32;
    let mut max_score = 0.0_f32;
    let mut points = Vec::with_capacity(ordered.len());

    for (i, &b) in ordered.iter().enumerate() {
        // Shot-weighted trailing three seconds; the current second must have shots.
        let recent_accuracy_pct = (b.shots_fired > 0).then(|| {
            let (hits, fired) = ordered[..=i].iter().rev()
                .take_while(|prior| b.sec - prior.sec < 3)
                .filter(|prior| prior.shots_fired > 0)
                .fold((0u64, 0u64), |(h, f), prior|
                    (h + u64::from(prior.shots_hit), f + u64::from(prior.shots_fired)));
            (100.0 * hits as f64 / fired as f64) as f32
        });
        let delta = if b.score_delta.is_finite() {
            b.score_delta
        } else {
            0.0
        };
        if delta.abs() > 1e-6 {
            has_score = true;
        }
        running += delta;
        min_score = min_score.min(running);
        max_score = max_score.max(running);
        let active = b.shots_fired > 0 || delta.abs() > 1e-6;
        points.push(DerivedPerfPoint {
            bucket: b,
            cum_score: running,
            active,
            recent_accuracy_pct,
        });
    }

    let (nice_min, nice_max) = nice_score_bounds(min_score, max_score);
    (points, has_score, nice_min, nice_max)
}

/// 计算清爽的整数左轴上限（保证 0 / 25% / 50% / 75% / 100% 刻度整洁）。
fn nice_score_bounds(min_v: f32, max_v: f32) -> (f32, f32) {
    let lo = if min_v < -1e-3 {
        let step = ((min_v.abs() / 4.0) / 10.0).ceil().max(1.0) * 10.0;
        -(step * 4.0)
    } else {
        0.0
    };
    let span = (max_v - lo).max(1.0);
    let raw_hi = if max_v <= 0.0 {
        10.0
    } else {
        span * 1.07
    };
    let mag = 10.0_f32.powf((raw_hi.max(1.0).log10().floor() - 1.0).max(0.0));
    let candidates = [1.0_f32, 2.0, 2.5, 4.0, 5.0, 8.0, 10.0];
    let step = candidates
        .iter()
        .map(|c| c * mag)
        .find(|&s| s >= raw_hi / 4.0)
        .unwrap_or((raw_hi / 4.0).ceil().max(1.0));
    let nice_span = (step * 4.0).max(4.0);
    (lo, lo + nice_span)
}

/// 计算某时间段 `[start_sec, end_sec)` 内真实 `.perf` 桶的得分增益（缺失或全零则返回 `None`）。
fn window_score_gain(decoded: &PerfDecodedRun, start_sec: usize, end_sec: usize) -> Option<f32> {
    let sum: f32 = decoded
        .timeline
        .iter()
        .filter(|b| (start_sec..end_sec).contains(&(b.sec as usize)) && b.score_delta.is_finite())
        .map(|b| b.score_delta)
        .sum();
    (sum > 0.05).then_some(sum)
}

/// 图例开关胶囊（对齐原型 `.lg-pill`）。
fn render_legend_pill(
    ui: &mut egui::Ui,
    on: bool,
    swatch_color: Color32,
    is_band: bool,
    label: &str,
    gold_style: bool,
) -> egui::Response {
    let bg = if on {
        if gold_style {
            palette::tint(palette::GOLD, 36)
        } else {
            palette::BG_CARD_ALT
        }
    } else {
        palette::BG_PANEL
    };
    let stroke_col = if on {
        if gold_style {
            palette::tint(palette::GOLD, 115)
        } else {
            palette::BORDER_STRONG
        }
    } else {
        palette::BORDER
    };
    let txt_col = if on {
        if gold_style {
            palette::GOLD
        } else {
            palette::TEXT_PRIMARY
        }
    } else {
        palette::TEXT_MUTED
    };

    let galley = ui.fonts(|f| {
        f.layout_no_wrap(
            label.to_string(),
            FontId::proportional(type_scale::CAPTION),
            txt_col,
        )
    });
    let swatch_w = if is_band { 8.0 } else { 10.0 };
    let desired = Vec2::new(8.0 + swatch_w + 5.0 + galley.size().x + 8.0, 22.0);
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    let p = ui.painter();
    p.rect_filled(rect, Rounding::same(999.0), bg);
    p.rect_stroke(rect, Rounding::same(999.0), Stroke::new(1.0, stroke_col));

    let cy = rect.center().y;
    let sw_left = rect.left() + 8.0;
    if is_band {
        let sw = Rect::from_min_size(Pos2::new(sw_left, cy - 4.0), Vec2::new(8.0, 8.0));
        p.rect_filled(
            sw,
            Rounding::same(2.0),
            palette::tint(swatch_color, if on { 90 } else { 35 }),
        );
        p.rect_stroke(
            sw,
            Rounding::same(2.0),
            Stroke::new(
                1.0,
                if on {
                    swatch_color
                } else {
                    palette::tint(swatch_color, 90)
                },
            ),
        );
    } else {
        p.line_segment(
            [Pos2::new(sw_left, cy), Pos2::new(sw_left + swatch_w, cy)],
            Stroke::new(
                2.4,
                if on {
                    swatch_color
                } else {
                    palette::tint(swatch_color, 85)
                },
            ),
        );
    }
    p.galley(
        Pos2::new(sw_left + swatch_w + 5.0, cy - galley.size().y * 0.5),
        galley,
        txt_col,
    );
    resp
}

/// 渲染 `.perf` 局内双轴得分与命中率曲线，以及个人最佳赛段高光条。
pub(crate) fn render_in_run_perf_curve(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    perf_result: Option<&Result<PerfDecodedRun, String>>,
    ui_state: &mut PerfCurveUiState,
    highlights: Option<&RunHighlights>,
    review: Option<&Review>,
    can_replay: bool,
    is_official_only: bool,
) -> PerfCurveAction {
    render_in_run_perf_curve_with_frame(
        ui, lang, row, perf_result, ui_state, highlights, review, can_replay, is_official_only, None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_in_run_perf_curve_with_frame(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    perf_result: Option<&Result<PerfDecodedRun, String>>,
    ui_state: &mut PerfCurveUiState,
    highlights: Option<&RunHighlights>,
    review: Option<&Review>,
    can_replay: bool,
    is_official_only: bool,
    celebration: Option<&CelebrationFrame>,
) -> PerfCurveAction {
    let mut action = PerfCurveAction::default();
    // The ranked score feed is the only automatic celebration. Existing kill-based
    // diagnostics (and their replay controls) remain available on explicit request.
    let kill_toggle_id = ui.make_persistent_id(("view-kill-sector-detail", &row.id));
    let has_kill_detail = highlights.is_some_and(|h| !h.is_empty());
    let opt_in_kills = ui.ctx().data(|d| d.get_temp::<bool>(kill_toggle_id)).unwrap_or(false);
    let highlights = highlights.filter(|_| !ui_state.score_review_pending && (review.is_none() || opt_in_kills));
    let active_hl = highlights.and_then(|h| h.get(ui_state.window_sec));
    let mut chip_hovered_this_frame: Option<u32> = None;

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
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(7.0, 5.0);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "本局得分与命中率走势",
                        "In-Run Score & Accuracy",
                    ))
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
                );
                let c_lbl = if ui_state.collapsed {
                    tr(lang, "展开", "Expand")
                } else {
                    tr(lang, "收起", "Collapse")
                };
                if ui.small_button(c_lbl).clicked() {
                    ui_state.collapsed = !ui_state.collapsed;
                    action.settings_changed = true;
                }
            });
            if ui_state.collapsed {
                return;
            }
            ui.add_space(4.0);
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

        if !decoded.has_timed_events || decoded.timeline.is_empty() {
            if is_official_only {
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
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(7.0, 5.0);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "本局得分与命中率走势",
                        "In-Run Score & Accuracy",
                    ))
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
                );
                let c_lbl = if ui_state.collapsed {
                    tr(lang, "展开", "Expand")
                } else {
                    tr(lang, "收起", "Collapse")
                };
                if ui.small_button(c_lbl).clicked() {
                    ui_state.collapsed = !ui_state.collapsed;
                    action.settings_changed = true;
                }
            });
            if ui_state.collapsed {
                return;
            }
            ui.add_space(4.0);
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
                        "保留官方汇总，不用平均值推算缺失的逐秒曲线。",
                        "The official summary is retained; no curve is estimated from averages.",
                    ))
                    .size(type_scale::BODY)
                    .color(palette::TEXT_SECONDARY),
                );
            });
            return;
        }

        let span_sec = perf_axis_span(decoded);
        let active_secs = decoded
            .timeline
            .iter()
            .filter(|b| b.shots_fired > 0 || b.score_delta.abs() > 1e-6)
            .count();

        // Keep overflowing English labels off the title row at narrow scale factors.
        ui.label(
            RichText::new(tr(lang, "本局得分与命中率走势", "In-Run Score & Accuracy"))
                .size(type_scale::SECTION_TITLE)
                .bold()
                .color(palette::TEXT_PRIMARY),
        );
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(7.0, 5.0);
            render_mini_pill(
                ui,
                &match lang {
                    UiLang::Zh => format!("官方 .perf 逐秒 · 有效 {active_secs}s / {span_sec}s"),
                    UiLang::En => {
                        format!("Official .perf · {active_secs}s / {span_sec}s active")
                    }
                },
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
                    "游戏时间倍率；横轴为已记录事件的实际秒数。",
                    "Game time scale; the x-axis shows recorded elapsed seconds.",
                ));
            }

        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
            if render_segmented_pill_bar(ui, &mut ui_state.mode, &[
                (ScoreCurveMode::Record, tr(lang, "纪录模式", "Record")),
                (ScoreCurveMode::Performance, tr(lang, "表现模式", "Performance")),
            ]) {
                action.settings_changed = true;
            }
            let collapse_lbl = if ui_state.collapsed {
                tr(lang, "展开", "Expand")
            } else {
                tr(lang, "收起", "Collapse")
            };
            let c_btn = egui::Button::new(
                RichText::new(collapse_lbl)
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_SECONDARY),
            )
            .fill(palette::BG_PANEL)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(6.0))
            .min_size(Vec2::new(0.0, 22.0));
            if ui.add(c_btn).clicked() {
                ui_state.collapsed = !ui_state.collapsed;
                ui_state.chip_hover_sec = None;
                action.settings_changed = true;
            }

            if !ui_state.collapsed && review.is_some() && has_kill_detail && !ui_state.score_review_pending {
                let label=if opt_in_kills { tr(lang, "收起击杀赛段详情", "Hide kill-sector details") }
                    else { tr(lang, "查看击杀赛段详情", "Inspect kill-sector details") };
                if ui.small_button(label).clicked() {
                    ui.ctx().data_mut(|d| d.insert_temp(kill_toggle_id, !opt_in_kills));
                    ui.ctx().request_repaint();
                }
                // The independent, optional kill analysis still needs a window selector even
                // when the old header is suppressed to avoid a fourth automatic achievement.
                if let Some(hls)=highlights {
                    for w in hls.available_windows() {
                        let label=match lang {
                            UiLang::Zh=>format!("击杀窗口 {w}s"),
                            UiLang::En=>format!("Kill window {w}s"),
                        };
                        if ui.selectable_label(ui_state.window_sec==w,label).clicked() && ui_state.window_sec!=w {
                            ui_state.window_sec=w; ui_state.chip_hover_sec=None;
                            action.window_changed=true;
                        }
                    }
                }
            }

            if let Some(hl) = active_hl {
                let best_lbl = match lang {
                    UiLang::Zh => format!("最佳 {}s", hl.window_sec),
                    UiLang::En => format!("Best {}s", hl.window_sec),
                };
                if render_legend_pill(
                    ui,
                    ui_state.show_best,
                    palette::GOLD,
                    true,
                    &best_lbl,
                    true,
                )
                .clicked()
                {
                    ui_state.show_best = !ui_state.show_best;
                    action.settings_changed = true;
                }
            }

            if render_legend_pill(
                ui,
                ui_state.show_acc,
                palette::ACC_CYAN,
                false,
                tr(lang, "近 3 秒命中率（右轴）", "3s accuracy (R)"),
                false,
            )
            .clicked()
            {
                ui_state.show_acc = !ui_state.show_acc;
                action.settings_changed = true;
            }
        });

        if ui_state.collapsed {
            return;
        }

        if is_official_only {
            ui.add_space(6.0);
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
        }

        ui.add_space(6.0);
        let focus = if ui_state.score_review_pending {
            ui.weak(tr(lang, "正在比较同条件的历史对局…", "Comparing matching historical runs…"));
            None
        } else {
            score_feedback::render(ui, lang, row, review, celebration)
        };
        let (series, has_score_series, score_min, score_max) = build_cumulative_series(decoded);
        if has_score_series && ui_state.show_score {
            score_legend(ui, lang, ui_state.mode);
        }
        paint_perf_curve_canvas(
            ui,
            lang,
            &series,
            has_score_series,
            score_min,
            score_max,
            span_sec,
            ui_state,
            active_hl,
            review,
            if opt_in_kills && active_hl.is_some() { None } else { focus },
            egui::Id::new(&row.id),
            celebration,
        );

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

    if !ui_state.collapsed {
        // 金色个人最佳高光条（仅在命中当前窗口纪录，或存在其他已刷新窗口时渲染）
        if let Some(hl) = active_hl {
            ui.add_space(8.0);
            let score_gain = perf_result.and_then(|r| r.as_ref().ok())
                .and_then(|d| window_score_gain(d, hl.start_sec, hl.end_sec));
            let start_s = format_mmss(hl.start_sec as u32);
            let end_s = format_mmss(hl.end_sec as u32);
            let frame_fill = palette::tint(
                palette::GOLD,
                if ui_state.show_best { 24 } else { 10 },
            );
            let frame_stroke = palette::tint(
                palette::GOLD,
                if ui_state.show_best { 64 } else { 28 },
            );
            egui::Frame::none()
                .fill(frame_fill)
                .stroke(Stroke::new(1.0, frame_stroke))
                .rounding(Rounding::same(8.0))
                .inner_margin(Margin::symmetric(10.0, 7.0))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(7.0, 4.0);
                        let title = match lang {
                            UiLang::Zh => format!(
                                "★ 本局高光 · {start_s}–{end_s} 个人最佳 {} 秒",
                                hl.window_sec
                            ),
                            UiLang::En => format!(
                                "★ Highlight · {start_s}–{end_s} Personal Best {}s",
                                hl.window_sec
                            ),
                        };
                        let title_col = if ui_state.show_best {
                            palette::GOLD
                        } else {
                            palette::tint(palette::GOLD, 120)
                        };
                        ui.label(
                            RichText::new(title)
                                .size(type_scale::BODY)
                                .bold()
                                .color(title_col),
                        );

                        let desc = match (lang, score_gain) {
                            (UiLang::Zh, Some(sg)) => format!(
                                "拿到 {} 杀（+{sg:.1} 分），超过此前 {} 局同设置同时间段纪录（原 {} 杀）。",
                                hl.kills, hl.compared, hl.previous
                            ),
                            (UiLang::Zh, None) => format!(
                                "拿到 {} 杀，超过此前 {} 局同设置同时间段纪录（原 {} 杀）。",
                                hl.kills, hl.compared, hl.previous
                            ),
                            (UiLang::En, Some(sg)) => format!(
                                "{} kills (+{sg:.1} pts), beating {} earlier matched runs (prev {}).",
                                hl.kills, hl.compared, hl.previous
                            ),
                            (UiLang::En, None) => format!(
                                "{} kills, beating {} earlier matched runs (prev {}).",
                                hl.kills, hl.compared, hl.previous
                            ),
                        };
                        ui.label(
                            RichText::new(desc)
                                .size(type_scale::CAPTION)
                                .color(if ui_state.show_best {
                                    palette::TEXT_SECONDARY
                                } else {
                                    palette::TEXT_MUTED
                                }),
                        );

                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);
                        if can_replay && !is_official_only {
                            let replay_lbl = match lang {
                                UiLang::Zh => format!("▶ 慢放 {start_s}–{end_s}"),
                                UiLang::En => format!("▶ Slow-mo {start_s}–{end_s}"),
                            };
                            let rbtn = egui::Button::new(
                                RichText::new(replay_lbl)
                                    .size(type_scale::CAPTION)
                                    .bold()
                                    .color(palette::GOLD),
                            )
                            .fill(palette::tint(palette::GOLD, 40))
                            .stroke(Stroke::new(1.0, palette::tint(palette::GOLD, 102)))
                            .rounding(Rounding::same(6.0))
                            .min_size(Vec2::new(0.0, 22.0));
                            if ui.add(rbtn).clicked() {
                                action.replay_window =
                                    Some((hl.start_sec as u32, hl.end_sec as u32));
                            }
                        }

                        for (offset, &k) in hl.seconds.iter().enumerate() {
                            let sec = (hl.start_sec + offset) as u32;
                            let is_hov = ui_state.chip_hover_sec == Some(sec);
                            let chip_txt = match lang {
                                UiLang::Zh => format!("{sec}s:{k}杀"),
                                UiLang::En => format!("{sec}s:{k}k"),
                            };
                            let chip_btn = egui::Button::new(
                                RichText::new(chip_txt).size(type_scale::FOOTNOTE).color(
                                    if is_hov {
                                        palette::GOLD
                                    } else {
                                        palette::TEXT_SECONDARY
                                    },
                                ),
                            )
                            .fill(if is_hov {
                                palette::tint(palette::GOLD, 58)
                            } else {
                                palette::BG_PANEL
                            })
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(4.0))
                            .min_size(Vec2::new(0.0, 20.0));
                            let resp = ui.add(chip_btn);
                            if resp.hovered() {
                                chip_hovered_this_frame = Some(sec);
                            }
                            if resp.clicked() && can_replay && !is_official_only {
                                action.replay_window = Some((sec, sec + 1));
                            }
                        }
                    });
                });
        } else if let Some(hls) = highlights.filter(|h| !h.is_empty()) {
            let avail = hls.available_windows();
            ui.add_space(6.0);
            egui::Frame::none()
                .fill(palette::BG_PANEL)
                .stroke(Stroke::new(1.0, palette::BORDER))
                .rounding(Rounding::same(8.0))
                .inner_margin(Margin::symmetric(10.0, 6.0))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                        ui.label(
                            RichText::new(match lang {
                                UiLang::Zh => format!(
                                    "当前 {}s 窗口未刷新同设置历史纪录 · 已刷新：",
                                    ui_state.window_sec
                                ),
                                UiLang::En => format!(
                                    "No new matched-setting record for {}s · Beat:",
                                    ui_state.window_sec
                                ),
                            })
                            .size(type_scale::CAPTION)
                            .color(palette::TEXT_MUTED),
                        );
                        for w in avail {
                            let btn = egui::Button::new(
                                RichText::new(match lang {
                                    UiLang::Zh => format!("最佳 {w}s"),
                                    UiLang::En => format!("Best {w}s"),
                                })
                                .size(type_scale::FOOTNOTE)
                                .color(palette::GOLD),
                            )
                            .fill(palette::tint(palette::GOLD, 30))
                            .stroke(Stroke::new(1.0, palette::tint(palette::GOLD, 90)))
                            .rounding(Rounding::same(999.0));
                            if ui.add(btn).clicked() {
                                ui_state.window_sec = w;
                                ui_state.chip_hover_sec = None;
                                action.window_changed = true;
                            }
                        }
                    });
                });
        }
    }

    // 统一在卡片外层收尾芯片悬停态，避免提前返回分支残留旧十字线
    if ui_state.chip_hover_sec != chip_hovered_this_frame {
        ui_state.chip_hover_sec = chip_hovered_this_frame;
        ui.ctx().request_repaint();
    }

    action
}

fn pace_label(lang: UiLang, pace: Pace) -> (&'static str, Color32) {
    match pace {
        Pace::Below => (tr(lang, "低于平均", "Below average"), palette::PACE_YELLOW),
        Pace::Near => (tr(lang, "接近平均", "Near average"), palette::PACE_GREEN),
        Pace::Above => (tr(lang, "高于平均", "Above average"), palette::RECORD_PURPLE),
    }
}

const BRIGHT_PURPLE: Color32 = Color32::from_rgb(196, 108, 255);
const BLUE_VIOLET: Color32 = Color32::from_rgb(104, 102, 255);

#[derive(Clone, Copy)]
struct RecordBand {
    x0: f32,
    x1: f32,
    edge: f32,
}

impl RecordBand {
    fn new(x0: f32, x1: f32) -> Self {
        let w = (x1 - x0).max(1.0);
        let edge = (w * 0.18).clamp(4.0, 36.0).min(w * 0.21);
        // Map the minimum 1 pt design width back to a subpixel bucket without
        // widening it or allowing the two ordered ramps to cross.
        let edge = edge * ((x1 - x0) / w);
        Self { x0, x1, edge }
    }

    fn color(self, x: f32) -> Color32 {
        let t = (x - self.x0).min(self.x1 - x) / self.edge;
        if t < 0.5 {
            lerp_color(palette::accent(), BLUE_VIOLET, t * 2.)
        } else {
            lerp_color(BLUE_VIOLET, BRIGHT_PURPLE, t * 2. - 1.)
        }
    }

    fn markers(self, painter: &egui::Painter, plot: Rect, h: &Highlight, y: f32) {
        for x in [self.x0, self.x1] {
            draw_dashed_line(
                painter,
                Pos2::new(x, plot.top()),
                Pos2::new(x, plot.bottom()),
                Stroke::new(1., palette::tint(BRIGHT_PURPLE, 160)),
                3.,
                3.,
            );
        }
        let label = |s: String| painter.layout_no_wrap(s, FontId::proportional(10.), BRIGHT_PURPLE);
        let a = label(format!("{}s", h.start));
        let b = label(format!("{}s", h.end));
        let left =
            |x: f32, w: f32| (x - w * 0.5).clamp(plot.left(), (plot.right() - w).max(plot.left()));
        let xa = left(self.x0, a.size().x);
        let xb = left(self.x1, b.size().x);
        if xa + a.size().x + 6. <= xb {
            painter.galley(Pos2::new(xa, y), a, BRIGHT_PURPLE);
            painter.galley(Pos2::new(xb, y), b, BRIGHT_PURPLE);
        } else {
            let both = label(format!("{}–{}s", h.start, h.end));
            if both.size().x <= plot.width() {
                let x = left((self.x0 + self.x1) * 0.5, both.size().x);
                painter.galley(Pos2::new(x, y), both, BRIGHT_PURPLE);
            }
        }
    }

    // Interpolate on the original polyline. Subdivide just the two ramps, even
    // when a whole ramp falls between two consecutive bucket centres.
    fn paint(self, painter: &egui::Painter, pts: &[(Pos2, Color32)], bottom: f32) {
        let mut clip = painter.clip_rect();
        clip.min.x = clip.min.x.max(self.x0);
        clip.max.x = clip.max.x.min(self.x1);
        if clip.width() <= 0. {
            return;
        }
        let painter = painter.with_clip_rect(clip);
        let glow = Stroke::new(5.5, palette::tint(BRIGHT_PURPLE, 44));
        if let [(p, _)] = pts {
            if (self.x0..=self.x1).contains(&p.x) {
                painter.circle_filled(*p, 4., palette::tint(BRIGHT_PURPLE, 44));
                painter.circle_filled(*p, 2.8, BRIGHT_PURPLE);
            }
            return;
        }
        let mut mesh = Mesh::default();
        let mut strokes = Vec::new();
        for pair in pts.windows(2) {
            let (a, b) = (pair[0].0, pair[1].0);
            let start = a.x.max(self.x0);
            let end = b.x.min(self.x1);
            if start >= end {
                continue;
            }
            let mut x = start;
            let at = |x| Pos2::new(x, egui::lerp(a.y..=b.y, (x - a.x) / (b.x - a.x)));
            painter.line_segment([at(x), at(end)], glow);
            let mut segment = |next: f32| {
                let (p, q) = (at(x), at(next));
                let base = mesh.vertices.len() as u32;
                for v in [p, q] {
                    mesh.colored_vertex(v, palette::tint(self.color(v.x), 46));
                }
                for v in [q, p] {
                    mesh.colored_vertex(Pos2::new(v.x, bottom), palette::tint(self.color(v.x), 2));
                }
                mesh.add_triangle(base, base + 1, base + 2);
                mesh.add_triangle(base, base + 2, base + 3);
                strokes.push(egui::Shape::line_segment(
                    [p, q],
                    Stroke::new(2.8, self.color((x + next) * 0.5)),
                ));
                x = next;
            };
            if start < self.x0 + self.edge || end > self.x1 - self.edge {
                for i in 1..=12 {
                    let stop = self.x0 + self.edge * (i as f32 / 12.);
                    if start < stop && stop < end {
                        segment(stop);
                    }
                }
                for i in (1..=12).rev() {
                    let stop = self.x1 - self.edge * (i as f32 / 12.);
                    if start < stop && stop < end {
                        segment(stop);
                    }
                }
            }
            segment(end);
        }
        if !mesh.vertices.is_empty() {
            painter.add(egui::Shape::mesh(mesh));
            painter.extend(strokes);
        }
    }
}

fn score_legend(ui: &mut egui::Ui, lang: UiLang, mode: ScoreCurveMode) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(12., 2.);
        let mut item = |label: &str, color: Option<Color32>| {
            let text = ui.painter().layout_no_wrap(
                label.into(),
                FontId::proportional(type_scale::FOOTNOTE),
                palette::TEXT_SECONDARY,
            );
            let (rect, _) =
                ui.allocate_exact_size(text.size() + Vec2::new(29., 0.), Sense::hover());
            let from = rect.left_center();
            let to = from + Vec2::new(24., 0.);
            if let Some(c) = color {
                ui.painter().line_segment([from, to], Stroke::new(2.5, c));
            } else {
                let band = RecordBand::new(from.x, to.x);
                for i in 0..24 {
                    let p = from + Vec2::new(i as f32, 0.);
                    ui.painter()
                        .line_segment([p, p + Vec2::X], Stroke::new(3., band.color(p.x + 0.5)));
                }
            }
            ui.painter()
                .galley(rect.min + Vec2::new(29., 0.), text, palette::TEXT_SECONDARY);
        };
        match mode {
            ScoreCurveMode::Record => {
                item(
                    tr(lang, "累计得分", "Cumulative score"),
                    Some(palette::accent()),
                );
                item(tr(lang, "历史同期最佳区间", "All-time best interval"), None);
            }
            ScoreCurveMode::Performance => {
                for pace in [Pace::Below, Pace::Near, Pace::Above] {
                    let (label, color) = pace_label(lang, pace);
                    item(label, Some(color));
                }
                item(
                    tr(lang, "样本不足", "Insufficient data"),
                    Some(palette::TEXT_MUTED),
                );
            }
        }
    });
}

/// 绘制双轴得分 + 命中率折线图与金色最佳赛段高亮带。
#[allow(clippy::too_many_arguments)]
fn paint_perf_curve_canvas(
    ui: &mut egui::Ui,
    lang: UiLang,
    series: &[DerivedPerfPoint<'_>],
    has_score_series: bool,
    score_min: f32,
    score_max: f32,
    span_sec: u32,
    ui_state: &PerfCurveUiState,
    active_hl: Option<&WindowHighlight>,
    review: Option<&Review>,
    focus: Option<(usize, usize)>,
    run_id: egui::Id,
    celebration: Option<&CelebrationFrame>,
) {
    let is_perf = ui_state.mode == ScoreCurveMode::Performance;
    let mix = motion::animate_bool(
        ui.ctx(),
        ui.make_persistent_id("score-curve-mode"),
        is_perf,
        MotionTokens::CARD_UPDATE_SEC,
    );
    let regular = 1. - celebration.map_or(0., |f| f.score_purple);
    let record = review.and_then(|r| r.record_stint.as_ref()).filter(|h| {
        h.kind == crate::gui::score_sectors::HighlightKind::AllTime
            && h.start < h.end
            && h.end <= span_sec as usize
    });
    // Keep the plot geometry stable across modes, including the kill badge lane.
    let extra = if record.is_some() && ui_state.show_best && active_hl.is_some() {
        18.
    } else {
        0.
    };
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(ui.available_width().max(0.0), CURVE_HEIGHT + extra),
        Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, Rounding::same(9.0), palette::BG_CANVAS);

    if rect.width() <= CURVE_AXIS_LEFT + CURVE_AXIS_RIGHT + 2.0 {
        return;
    }
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + CURVE_AXIS_LEFT, rect.top() + CURVE_AXIS_TOP + extra),
        Pos2::new(
            rect.right() - CURVE_AXIS_RIGHT,
            rect.bottom() - CURVE_AXIS_BOTTOM,
        ),
    );
    let last_sec = span_sec.saturating_sub(1);
    let x_of = |sec: u32| -> f32 {
        if last_sec == 0 {
            plot.center().x
        } else {
            plot.left() + (sec.min(last_sec) as f32 / last_sec as f32) * plot.width()
        }
    };
    let score_span = (score_max - score_min).max(1e-3);
    let y_score = |v: f32| -> f32 {
        plot.bottom() - ((v.clamp(score_min, score_max) - score_min) / score_span) * plot.height()
    };
    let y_acc = |v: f32| -> f32 {
        plot.bottom() - (v.clamp(0.0, 100.0) / 100.0) * plot.height()
    };

    let accent = palette::accent();
    let teal = palette::ACC_CYAN;
    let gold = palette::GOLD;
    let half = plot.width() / (2. * last_sec.max(1) as f32);
    let boundary = |sec: usize| {
        if sec >= span_sec as usize {
            plot.right()
        } else {
            (x_of(sec as u32) - half).max(plot.left())
        }
    };
    let band = record
        .map(|h| RecordBand::new(boundary(h.start), boundary(h.end)))
        .filter(|b| b.x1 > b.x0);
    let local = |sec: usize| {
        review
            .and_then(|r| r.local_pace.get(sec))
            .filter(|p| p.sec == sec)
    };
    let color_for = |sec| {
        let pace = local(sec)
            .and_then(|p| p.pace)
            .map_or(palette::TEXT_MUTED, |p| pace_label(lang, p).1);
        lerp_color(accent, pace, mix * regular)
    };
    let record_alpha = (1. - mix) * regular;

    // ---- 参考网格与双侧纵轴刻度 ----
    for i in 0..=4 {
        let frac = i as f32 / 4.0;
        let y = plot.bottom() - frac * plot.height();
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0, palette::GRID_LINE),
        );
        if ui_state.show_score && has_score_series {
            let val = score_min + score_span * frac;
            painter.text(
                Pos2::new(plot.left() - 7.0, y),
                Align2::RIGHT_CENTER,
                format!("{:.0}", val),
                FontId::proportional(10.0),
                palette::tint(accent, 215),
            );
        }
        if ui_state.show_acc {
            painter.text(
                Pos2::new(plot.right() + 7.0, y),
                Align2::LEFT_CENTER,
                format!("{:.0}%", 100.0 * frac),
                FontId::proportional(10.0),
                palette::tint(teal, 215),
            );
        }
    }

    // ---- 横轴 mm:ss 刻度（按实际记录跨度，不拉伸）----
    let x_ticks: Vec<u32> = if last_sec == 0 {
        vec![0]
    } else if last_sec <= 10 {
        vec![0, last_sec / 2, last_sec]
    } else {
        let step = 10.max(((last_sec as f32 / 6.0) / 5.0).ceil() as u32 * 5);
        let mut t = Vec::new();
        let mut cur = 0u32;
        while cur < last_sec {
            t.push(cur);
            cur += step;
        }
        t.push(last_sec);
        t
    };
    // Endpoints sit inside the plot, unlike centered ticks. Reserve the actual
    // final label width so narrow views never read as e.g. "0:500:59".
    let tick = |sec| painter.layout_no_wrap(format_mmss(sec), FontId::proportional(10.0), palette::TEXT_MUTED);
    let end_tick = tick(last_sec);
    let end_left = plot.right() - end_tick.size().x;
    let y = plot.bottom() + 5.;
    let mut prev_right = f32::NEG_INFINITY;
    for &sec in &x_ticks {
        if sec == last_sec { continue }
        let galley = tick(sec);
        let left = if sec == 0 { plot.left() } else { x_of(sec) - galley.size().x * 0.5 };
        let right = left + galley.size().x;
        if left < prev_right + 8. || right + 8. > end_left { continue }
        painter.galley(Pos2::new(left,y),galley,palette::TEXT_MUTED);
        prev_right = right;
    }
    let left = if last_sec == 0 { plot.center().x - end_tick.size().x * 0.5 } else { end_left };
    painter.galley(Pos2::new(left.max(plot.left()),y),end_tick,palette::TEXT_MUTED);
    painter.line_segment(
        [
            Pos2::new(plot.left(), plot.bottom()),
            Pos2::new(plot.right(), plot.bottom()),
        ],
        Stroke::new(1.0, palette::AXIS_LINE),
    );

    if ui_state.show_score && has_score_series {
        if let Some(r) = review {
            for (i, sector) in r.sectors.iter().enumerate() {
                let (left, right) = (boundary(sector.start), boundary(sector.end));
                if i > 0 && left < plot.right() {
                    draw_dashed_line(
                        &painter,
                        Pos2::new(left, plot.top()),
                        Pos2::new(left, plot.bottom()),
                        Stroke::new(1., palette::tint(palette::TEXT_PRIMARY, 26)),
                        4.,
                        4.,
                    );
                }
                if right - left > 25. {
                    let y = if record.is_some() || (ui_state.show_best && active_hl.is_some()) {
                        plot.top() + 10.
                    } else {
                        plot.top() - 11.
                    };
                    painter.text(
                        Pos2::new((left + right) * 0.5, y),
                        Align2::CENTER_CENTER,
                        format!("S{}", i + 1),
                        FontId::proportional(type_scale::MICRO),
                        palette::TEXT_MUTED,
                    );
                }
            }
        }
    }

    // Neutral bracket + light backdrop, drawn underneath both data series.
    // Edges straddle bucket centers; even a single last-second record stays visible.
    if ui_state.show_score && has_score_series {
        if let Some((a, b)) = focus.filter(|(a,b)| a < b && *b <= span_sec as usize) {
            let (x0, x1) = (boundary(a), boundary(b));
            let band = Rect::from_min_max(Pos2::new(x0,plot.top()),Pos2::new(x1,plot.bottom()));
            let entry = motion::ease_out_cubic(motion::reveal_progress(
                ui.ctx(), ui.make_persistent_id("focus-entry"), run_id, MotionTokens::RUN_SWITCH_SEC,
            ));
            painter.rect_filled(band, Rounding::ZERO,
                palette::tint(palette::TEXT_PRIMARY, (16. * entry) as u8));
            let line = Stroke::new(1.5,palette::TEXT_SECONDARY);
            painter.line_segment([band.left_top(),band.right_top()],line);
            for x in [x0,x1] {
                painter.line_segment([Pos2::new(x,plot.top()),Pos2::new(x,plot.top()+6.)],line);
            }
        }
    }

    // ---- 金色最佳赛段竖带 + 顶部徽章 ----
    if ui_state.show_best {
        if let Some(hl) = active_hl {
            let bx1 = x_of(hl.start_sec as u32);
            let bx2 = x_of((hl.end_sec as u32).min(last_sec)).max(bx1 + 4.0);
            let band = Rect::from_min_max(Pos2::new(bx1, plot.top()), Pos2::new(bx2, plot.bottom()));
            painter.rect_filled(band, Rounding::ZERO, palette::tint(gold, 30));
            draw_dashed_line(
                &painter,
                Pos2::new(bx1, plot.top()),
                Pos2::new(bx1, plot.bottom()),
                Stroke::new(1.0, palette::tint(gold, 140)),
                3.0,
                3.0,
            );
            draw_dashed_line(
                &painter,
                Pos2::new(bx2, plot.top()),
                Pos2::new(bx2, plot.bottom()),
                Stroke::new(1.0, palette::tint(gold, 140)),
                3.0,
                3.0,
            );

            let tag = match lang {
                UiLang::Zh => format!(
                    "★ 最佳 {}s · {}–{}s (+{}杀)",
                    hl.window_sec,
                    hl.start_sec,
                    hl.end_sec,
                    hl.gain()
                ),
                UiLang::En => format!(
                    "★ Best {}s · {}–{}s (+{}k)",
                    hl.window_sec,
                    hl.start_sec,
                    hl.end_sec,
                    hl.gain()
                ),
            };
            let galley = ui.fonts(|f| {
                f.layout_no_wrap(tag, FontId::proportional(10.0), gold)
            });
            let tw = galley.size().x + 12.0;
            let th = 18.0;
            let px = ((bx1 + bx2) * 0.5 - tw * 0.5)
                .clamp(plot.left(), (plot.right() - tw).max(plot.left()));
            let py = (plot.top() - th - 4.0).max(rect.top() + 3.0);
            let pill_rect = Rect::from_min_size(Pos2::new(px, py), Vec2::new(tw, th));
            painter.rect_filled(pill_rect, Rounding::same(9.0), palette::tint(gold, 46));
            painter.rect_stroke(
                pill_rect,
                Rounding::same(9.0),
                Stroke::new(1.0, palette::tint(gold, 132)),
            );
            painter.galley(
                Pos2::new(pill_rect.left() + 6.0, pill_rect.center().y - galley.size().y * 0.5),
                galley,
                gold,
            );
        }
    }

    // ---- 右轴：近 3 秒合计命中率（1.5px 青蓝折线，缺口/零开火秒严格断开）----
    if ui_state.show_acc {
        let acc_stroke = Stroke::new(1.5, palette::tint(teal, 217));
        let mut prev: Option<(u32, Pos2)> = None;
        for pt in series {
            let Some(acc) = pt.recent_accuracy_pct else {
                prev = None;
                continue;
            };
            let pos = Pos2::new(x_of(pt.bucket.sec), y_acc(acc));
            if let Some((prev_sec, prev_pos)) = prev {
                if prev_sec.saturating_add(1) == pt.bucket.sec {
                    painter.line_segment([prev_pos, pos], acc_stroke);
                } else {
                    painter.circle_filled(pos, 1.8, palette::tint(teal, 217));
                }
            } else {
                painter.circle_filled(pos, 1.8, palette::tint(teal, 217));
            }
            prev = Some((pt.bucket.sec, pos));
        }
    }

    // ---- 左轴：累计得分（2.2px 主强调色折线 + 顶部柔和渐变填充，无开火秒弱虚线诚实桥接）----
    if ui_state.show_score && has_score_series {
        let reveal = motion::ease_out_quart(motion::reveal_progress(
            ui.ctx(),
            ui.make_persistent_id("score-curve-reveal"),
            run_id,
            MotionTokens::CURVE_REVEAL_SEC,
        ));
        let clip = |t: f32| {
            Rect::from_min_max(
                rect.min,
                Pos2::new(
                    if t >= 1. {
                        rect.right()
                    } else {
                        plot.left() + plot.width() * t
                    },
                    rect.bottom(),
                ),
            )
        };
        let painter = painter.with_clip_rect(clip(reveal));
        // Markers use the whole canvas so partial reveal never cuts a timestamp in half.
        let mut record_painter = ui.painter_at(rect);
        record_painter.multiply_opacity(record_alpha);
        if let Some((band, h)) = band.zip(record).filter(|_| record_alpha > 0. && reveal >= 1.) {
            band.markers(&record_painter, plot, h, rect.top() + 5.);
        }
        let record_painter = record_painter.with_clip_rect(clip(reveal));
        let top_fill = palette::tint(accent, (56. * (1. - mix)) as u8);
        let bot_fill = palette::tint(accent, (3. * (1. - mix)) as u8);
        let mut seg: Vec<(Pos2, Color32)> = Vec::new();
        let mut last_active: Option<(u32, Pos2)> = None;

        let flush_score_seg = |p: &egui::Painter, pts: &mut Vec<(Pos2, Color32)>| {
            if pts.len() >= 2 {
                let mut mesh = Mesh::default();
                for pair in pts.windows(2).filter(|_| mix < 1.) {
                    let a = pair[0].0;
                    let b = pair[1].0;
                    let base = mesh.vertices.len() as u32;
                    let t_a = ((a.y - plot.top()) / plot.height().max(1.0)).clamp(0.0, 1.0);
                    let t_b = ((b.y - plot.top()) / plot.height().max(1.0)).clamp(0.0, 1.0);
                    let lerp_col = |t| crate::gui::widgets::lerp_color(top_fill, bot_fill, t);
                    mesh.colored_vertex(a, lerp_col(t_a));
                    mesh.colored_vertex(b, lerp_col(t_b));
                    mesh.colored_vertex(Pos2::new(b.x, plot.bottom()), bot_fill);
                    mesh.colored_vertex(Pos2::new(a.x, plot.bottom()), bot_fill);
                    mesh.add_triangle(base, base + 1, base + 2);
                    mesh.add_triangle(base, base + 2, base + 3);
                }
                if !mesh.vertices.is_empty() {
                    p.add(egui::Shape::mesh(mesh));
                }
                for pair in pts.windows(2) {
                    let [(a, ca), (b, cb)] = [pair[0], pair[1]];
                    if ca == cb {
                        p.line_segment([a, b], Stroke::new(2.2, ca));
                    } else {
                        let mid = a.lerp(b, 0.5);
                        p.line_segment([a, mid], Stroke::new(2.2, ca));
                        p.line_segment([mid, b], Stroke::new(2.2, cb));
                    }
                }
            } else if let Some(&(only,color)) = pts.first() {
                p.circle_filled(only, 2.2, color);
            }
            if let Some(band) = band.filter(|_| record_alpha > 0.) {
                band.paint(&record_painter, pts, plot.bottom());
            }
            pts.clear();
        };

        for pt in series {
            if !pt.active {
                flush_score_seg(&painter, &mut seg);
                continue;
            }
            let pos = Pos2::new(x_of(pt.bucket.sec), y_score(pt.cum_score));
            if let Some((prev_sec, prev_pos)) = last_active {
                if prev_sec.saturating_add(1) != pt.bucket.sec {
                    flush_score_seg(&painter, &mut seg);
                    draw_dashed_line(
                        &painter,
                        prev_pos,
                        pos,
                        Stroke::new(1.2, palette::tint(palette::TEXT_MUTED, 96)),
                        2.5,
                        3.0,
                    );
                }
            }
            seg.push((pos, color_for(pt.bucket.sec as usize)));
            last_active = Some((pt.bucket.sec, pos));
        }
        flush_score_seg(&painter, &mut seg);

        // Kill highlights keep their own gold band and badge above. The score
        // stroke always follows the selected mode, even without a verified review.

        // Reuse the same bucket coordinates and gaps. Clipping interpolates
        // the moving leading edge even in a long, sparsely sampled chart.
        if let Some(f) = celebration.filter(|f| f.curve_overlay_alpha > 0.) {
            let sweep = f.curve_sweep.min(reveal);
            let front = plot.left() + plot.width() * sweep;
            let overlay = painter.with_clip_rect(clip(sweep));
            let purple = |alpha: f32| {
                palette::tint(
                    palette::RECORD_PURPLE,
                    (alpha * f.curve_overlay_alpha).round() as u8,
                )
            };
            let mut prev: Option<(u32, Pos2)> = None;
            let mut fill = Mesh::default();
            let mut stroke = Vec::new();
            for pt in series {
                if !pt.active {
                    prev = None;
                    continue;
                }
                let sec = pt.bucket.sec;
                let pos = Pos2::new(x_of(sec), y_score(pt.cum_score));
                if let Some((_, a)) = prev.filter(|(s, _)| s.saturating_add(1) == sec) {
                    let base = fill.vertices.len() as u32;
                    for vertex in [
                        a,
                        pos,
                        Pos2::new(pos.x, plot.bottom()),
                        Pos2::new(a.x, plot.bottom()),
                    ] {
                        fill.colored_vertex(vertex, purple(42.));
                    }
                    fill.add_triangle(base, base + 1, base + 2);
                    fill.add_triangle(base, base + 2, base + 3);
                    stroke.push(egui::Shape::line_segment(
                        [a, pos],
                        Stroke::new(2.8, purple(255.)),
                    ));
                } else {
                    stroke.push(egui::Shape::circle_filled(pos, 1.4, purple(255.)));
                }
                if pos.x > front {
                    break;
                }
                prev = Some((sec, pos));
            }
            if !fill.vertices.is_empty() {
                overlay.add(egui::Shape::mesh(fill));
            }
            overlay.extend(stroke);
            if sweep < 1. {
                painter.line_segment(
                    [
                        Pos2::new(front, plot.top()),
                        Pos2::new(front, plot.bottom()),
                    ],
                    Stroke::new(2., purple(210.)),
                );
            }
        }
    }

    // 空状态诚实提示
    if ui_state.show_acc && !ui_state.show_score && series.iter().all(|p| p.recent_accuracy_pct.is_none()) {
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
    if !ui_state.show_acc && ui_state.show_score && !has_score_series {
        painter.text(
            plot.center(),
            Align2::CENTER_CENTER,
            tr(
                lang,
                "本局 .perf 未包含逐秒得分增量",
                "This .perf carries no per-second score deltas",
            ),
            FontId::proportional(11.5),
            palette::TEXT_MUTED,
        );
        return;
    }

    // ---- 悬停联动（画布鼠标悬停 或 下方秒数 chip 悬停）----
    let canvas_hover_sec = resp.hover_pos().filter(|p| plot.contains(*p)).map(|hover| {
        let ratio = ((hover.x - plot.left()) / plot.width().max(1.0)).clamp(0.0, 1.0);
        (ratio * last_sec as f32).round() as u32
    });
    let target = canvas_hover_sec.or(ui_state.chip_hover_sec);
    let alpha = motion::ease_out_cubic(motion::animate_bool(
        ui.ctx(),
        resp.id.with(("hud", run_id)),
        target.is_some(),
        MotionTokens::OVERLAY_SEC,
    ));
    let Some(target_sec) = target else {
        return;
    };
    let Some(pt) = point_at_second(series, target_sec) else {
        return;
    };

    let cx = x_of(pt.bucket.sec);
    let in_best = ui_state.show_best
        && active_hl.is_some_and(|hl| {
            let s = pt.bucket.sec as usize;
            s >= hl.start_sec && s < hl.end_sec
        });
    draw_dashed_line(
        &painter,
        Pos2::new(cx, plot.top()),
        Pos2::new(cx, plot.bottom()),
        Stroke::new(
            1.0,
            if in_best {
                palette::tint(gold, 165)
            } else {
                palette::tint(palette::TEXT_PRIMARY, 78)
            },
        ),
        3.0,
        3.0,
    );

    if ui_state.show_score && has_score_series && pt.active {
        let cy = y_score(pt.cum_score);
        let mut color = color_for(pt.bucket.sec as usize);
        if let Some(band) = band.filter(|b| (b.x0..=b.x1).contains(&cx)) {
            color = lerp_color(color, band.color(cx), record_alpha);
        }
        painter.circle_filled(Pos2::new(cx, cy), 4.0, color);
    }
    if ui_state.show_acc {
        if let Some(acc) = pt.recent_accuracy_pct {
            let cy = y_acc(acc);
            painter.circle_filled(Pos2::new(cx, cy), 3.4, teal);
        }
    }

    let mut header = format_mmss(pt.bucket.sec);
    if in_best {
        if let Some(hl) = active_hl {
            header.push_str(&match lang {
                UiLang::Zh => format!(" · 最佳 {}s", hl.window_sec),
                UiLang::En => format!(" · Best {}s", hl.window_sec),
            });
        }
    }
    let mut lines = hover_lines(pt, header, has_score_series, lang);
    if has_score_series && ui_state.show_score {
        let sec = target_sec as usize;
        if is_perf {
            if let Some(p) = local(sec) {
                let label = p
                    .pace
                    .map_or(tr(lang, "样本不足", "Insufficient data"), |pace| {
                        pace_label(lang, pace).0
                    });
                lines.push(format!("{}–{}s · {label}", p.win_start, p.win_end));
                if let Some(v) = p.current {
                    lines.push(format!("{} {v:.2}", tr(lang, "局部得分", "Window score")));
                }
                if let Some(avg) = p.mean {
                    lines.push(format!(
                        "{} {avg:.3} ±{:.3}",
                        tr(lang, "同期均值", "Aligned mean"),
                        p.margin
                    ));
                }
                lines.push(match lang {
                    UiLang::Zh => format!("同期样本 {} 局", p.prior_n),
                    UiLang::En => format!("{} prior runs", p.prior_n),
                });
                if let Some(reason) = p.insufficient {
                    lines.push(
                        match reason {
                            LocalPaceReason::CurrentUncovered => {
                                tr(lang, "本局未完整覆盖", "Incomplete current window")
                            }
                            LocalPaceReason::InsufficientHistory => {
                                tr(lang, "历史同期不足 3 局", "Fewer than 3 aligned runs")
                            }
                        }
                        .into(),
                    );
                }
            } else {
                lines.push(
                    if ui_state.score_review_pending {
                        tr(lang, "正在比较历史对局…", "Comparing prior runs…")
                    } else {
                        tr(lang, "缺少可核验的同期数据", "No verified aligned data")
                    }
                    .into(),
                );
            }
        } else if let Some(h) = record.filter(|h| h.start <= sec && sec < h.end) {
            lines.push(format!(
                "{} · {}–{}s ({}s)",
                tr(lang, "历史同期最佳", "All-time best"),
                h.start,
                h.end,
                h.end - h.start
            ));
            lines.push(format!(
                "{} {:.2} · {} {:.2}",
                tr(lang, "区间得分", "Points"),
                h.score,
                tr(lang, "原纪录", "Prior best"),
                h.reference
            ));
            lines.push(format!(
                "{} {:+.2}",
                tr(lang, "提升", "Gain"),
                h.score - h.reference
            ));
        }
    }

    let mut hud = painter.clone();
    hud.set_opacity(alpha);
    paint_hover_card(&hud, cx, &lines, rect, plot, in_best);
}

fn point_at_second<'a, 'b>(series: &'a [DerivedPerfPoint<'b>], sec: u32) -> Option<&'a DerivedPerfPoint<'b>> {
    series.binary_search_by_key(&sec, |p| p.bucket.sec).ok().map(|i| &series[i])
}

fn hover_lines(pt: &DerivedPerfPoint<'_>, header: String, has_score_series: bool, lang: UiLang) -> Vec<String> {
    if !pt.active {
        vec![
            header,
            tr(
                lang,
                "本秒无开火记录（已跳过）",
                "No shots fired (skipped)",
            )
            .to_string(),
        ]
    } else {
        let acc_txt = pt
            .bucket
            .accuracy_pct
            .map(|a| format!("{a:.0}%"))
            .unwrap_or_else(|| "—".to_string());
        let line1 = if has_score_series {
            match lang {
                UiLang::Zh => format!("得分 {:.1} · 本秒 {acc_txt}", pt.cum_score),
                UiLang::En => format!("Score {:.1} · This sec {acc_txt}", pt.cum_score),
            }
        } else {
            match lang {
                UiLang::Zh => format!("本秒命中率 {acc_txt}"),
                UiLang::En => format!("This sec {acc_txt}"),
            }
        };
        let window_txt = pt.recent_accuracy_pct.map(|a| format!("{a:.1}%")).unwrap_or_else(|| "—".into());
        let window_label = format!("{} {window_txt}", tr(lang, "近 3 秒命中率", "3s accuracy"));
        let line2 = match lang {
            UiLang::Zh => format!(
                "本秒击杀 {} · {}/{}",
                pt.bucket.kills, pt.bucket.shots_hit, pt.bucket.shots_fired
            ),
            UiLang::En => format!(
                "Kills {} · {}/{}",
                pt.bucket.kills, pt.bucket.shots_hit, pt.bucket.shots_fired
            ),
        };
        vec![header, line1, window_label, line2]
    }
}

/// 在曲线画布内绘制逐秒明细卡，自动左右翻转避免溢出。
fn paint_hover_card(
    painter: &egui::Painter,
    anchor_x: f32,
    lines: &[String],
    bounds: Rect,
    plot: Rect,
    in_best: bool,
) {
    let font = FontId::proportional(10.5);
    let text_width = lines
        .iter()
        .map(|line| {
            painter
                .layout_no_wrap(line.clone(), font.clone(), palette::TEXT_PRIMARY)
                .size()
                .x
        })
        .fold(152., f32::max);
    let width = (text_width + 18.).min(bounds.width() - 8.);
    let line_h = 15.0_f32;
    let height = 10.0 + line_h * lines.len() as f32;
    let mut left = anchor_x + 12.0;
    if left + width > bounds.right() - 4.0 {
        left = anchor_x - 12.0 - width;
    }
    let left = left.max(bounds.left() + 4.0);
    let top = (plot.top() + 6.0)
        .min(bounds.bottom() - height - 4.0)
        .max(bounds.top() + 2.0);
    let card = Rect::from_min_size(Pos2::new(left, top), Vec2::new(width, height));
    painter.rect_filled(card, Rounding::same(4.0), palette::tint(palette::BG_PANEL, 246));
    painter.rect_stroke(
        card,
        Rounding::same(4.0),
        Stroke::new(
            1.0,
            if in_best {
                palette::tint(palette::GOLD, 115)
            } else {
                palette::BORDER_STRONG
            },
        ),
    );

    for (i, line) in lines.iter().enumerate() {
        let color = if i == 0 {
            if in_best {
                palette::GOLD
            } else {
                palette::TEXT_PRIMARY
            }
        } else if i == 1 {
            Color32::from_rgb(229, 229, 234)
        } else {
            palette::TEXT_SECONDARY
        };
        painter.text(
            Pos2::new(card.left() + 9.0, card.top() + 6.0 + line_h * i as f32),
            Align2::LEFT_TOP,
            line,
            FontId::proportional((10.5 * (width - 18.) / text_width).min(10.5)),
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
            minute_clock: Default::default(),
            score_budget: None,
            complete_score_ticks: false,
            score_last_tick: 0.,
            recorded_score: true,
            score_coverage: vec![],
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
        let mut decoded = decoded_with(timeline, 100.0, 0.75);
        decoded.observed_last_wall_sec = 60.006; // end-of-second export jitter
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
    fn hover_reports_raw_and_weighted_accuracy_without_snapping_over_gaps() {
        let decoded = decoded_with(vec![
            bucket(0, 2, 2, 0, 3.0), bucket(1, 0, 0, 0, 0.0), bucket(2, 4, 3, 1, 7.5),
        ], 60., 1.);
        let (series, has_score, _, _) = build_cumulative_series(&decoded);
        assert!(point_at_second(&series, 99).is_none());
        let silent = point_at_second(&series, 1).unwrap();
        let lines = hover_lines(silent, format_mmss(1), has_score, UiLang::Zh);
        assert_eq!(lines[0], "0:01");
        assert!(lines[1].contains("无开火"));
        assert!(lines.iter().all(|s| !s.contains('%')));
        let point = point_at_second(&series, 2).unwrap();
        let en = hover_lines(point, format_mmss(2), has_score, UiLang::En);
        assert!(en.iter().any(|s| s.contains("This sec 75%")));
        assert!(en.iter().any(|s| s.contains("3s accuracy 83.3%")));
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

        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 760.0))),
            ..Default::default()
        };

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
                        let mut curve_state = PerfCurveUiState::default();
                        for perf in [&ok_perf, &no_event, &broken] {
                            let _ = render_in_run_perf_curve(
                                ui,
                                UiLang::Zh,
                                &rows[0],
                                Some(perf),
                                &mut curve_state,
                                None,
                                None,
                                false,
                                true,
                            );
                        }
                        // csv 局与尚未加载的 .perf 也必须走诚实分支而不 panic
                        let _ = render_in_run_perf_curve(
                            ui,
                            UiLang::Zh,
                            &rows[1],
                            None,
                            &mut curve_state,
                            None,
                            None,
                            false,
                            true,
                        );
                        let _ = render_in_run_perf_curve(
                            ui,
                            UiLang::En,
                            &rows[0],
                            None,
                            &mut curve_state,
                            None,
                            None,
                            false,
                            true,
                        );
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

    #[test]
    fn build_cumulative_series_accumulates_score_and_preserves_silent_gaps() {
        let timeline = vec![
            bucket(2, 2, 2, 1, 10.0),
            bucket(0, 3, 2, 1, 12.5),
            bucket(1, 0, 0, 0, 0.0),
        ];
        let decoded = decoded_with(timeline, 3.0, 1.0);
        let (series, has_score, min_s, max_s) = build_cumulative_series(&decoded);
        assert!(has_score);
        assert_eq!(series.len(), 3);
        assert_eq!(series[0].bucket.sec, 0);
        assert!(series[0].active);
        assert!((series[0].cum_score - 12.5).abs() < 1e-4);
        assert_eq!(series[1].bucket.sec, 1);
        assert!(!series[1].active, "零开火且零增分秒必须标记为非活跃");
        assert!(
            (series[1].cum_score - 12.5).abs() < 1e-4,
            "静默秒累计得分保持延续，绝不归零"
        );
        assert_eq!(series[2].bucket.sec, 2);
        assert!(series[2].active);
        assert!((series[2].cum_score - 22.5).abs() < 1e-4);
        assert!(min_s <= 0.0 && max_s >= 22.5);
    }

    #[test]
    fn trailing_accuracy_weights_shots_not_percentages_and_keeps_gaps_empty() {
        let decoded = decoded_with(vec![
            bucket(0, 1, 0, 0, 0.), bucket(1, 9, 9, 0, 0.),
            bucket(2, 0, 0, 0, 0.), bucket(3, 1, 0, 0, 0.),
            bucket(7, 2, 1, 0, 0.)], 8., 1.);
        let (points, _, _, _) = build_cumulative_series(&decoded);
        assert_eq!(points.iter().map(|p| p.recent_accuracy_pct).collect::<Vec<_>>(),
            [Some(0.), Some(90.), None, Some(90.), Some(50.)]);
        assert_eq!(points[1].bucket.accuracy_pct, Some(100.)); // hover keeps raw data
    }

    #[test]
    fn window_score_gain_returns_none_when_zero_and_sums_range_honestly() {
        let timeline = vec![
            bucket(0, 2, 2, 1, 5.0),
            bucket(1, 0, 0, 0, 0.0),
            bucket(2, 3, 2, 2, 12.25),
            bucket(3, 1, 1, 1, 4.0),
        ];
        let decoded = decoded_with(timeline, 4.0, 1.0);
        assert_eq!(window_score_gain(&decoded, 1, 2), None);
        assert_eq!(window_score_gain(&decoded, 10, 13), None);
        let sum = window_score_gain(&decoded, 0, 3).expect("range gain");
        assert!((sum - 17.25).abs() < 1e-4);
    }

    #[test]
    fn headless_dual_axis_curve_with_highlight_and_official_isolation() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        let mut timeline = Vec::new();
        for s in 0..30u32 {
            if s == 15 {
                timeline.push(bucket(s, 0, 0, 0, 0.0));
            } else {
                timeline.push(bucket(s, 4, 3, if (10..13).contains(&s) { 3 } else { 1 }, 2.5));
            }
        }
        let ok_perf = Ok(decoded_with(timeline, 30.0, 1.0));
        let row = mk_row(
            RunId::Telemetry(PathBuf::from("full.json")),
            "1wall 6targets small",
            2000,
            125.0,
            DisplaySourceBadge::OfficialPerf,
        );
        let mut hl = RunHighlights::default();
        hl.set_for_test(WindowHighlight {
            window_sec: 3,
            start_sec: 10,
            end_sec: 13,
            kills: 9,
            previous: 5,
            compared: 4,
            seconds: vec![3, 3, 3],
        });
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 760.0))),
            ..Default::default()
        };
        let collect_text = |out: &egui::FullOutput| -> String {
            let mut buf = String::new();
            fn walk(shape: &egui::Shape, out: &mut String) {
                match shape {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                    egui::Shape::Text(t) => {
                        out.push_str(t.galley.text());
                        out.push('\n');
                    }
                    _ => {}
                }
            }
            for c in &out.shapes {
                walk(&c.shape, &mut buf);
            }
            buf
        };

        // 完整遥测局：含图例胶囊、高光条与慢放按钮
        let mut state = PerfCurveUiState::default();
        let out_tel = ctx.run(raw_input.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = render_in_run_perf_curve(
                    ui,
                    UiLang::Zh,
                    &row,
                    Some(&ok_perf),
                    &mut state,
                    Some(&hl),
                    None,
                    true,
                    false,
                );
            });
        });
        let text_tel = collect_text(&out_tel);
        assert!(!text_tel.contains("得分（左轴）"));
        assert!(text_tel.contains("近 3 秒命中率（右轴）"));
        assert!(text_tel.contains("个人最佳 3 秒"));
        assert!(text_tel.contains("慢放 0:10–0:13"));

        // The CSV record is independent of the per-second official timeline.
        let no_ticks = Ok(decoded_with(vec![], 60., 1.));
        let mut wide_hl = RunHighlights::default();
        wide_hl.set_for_test(WindowHighlight { window_sec: 10, start_sec: 10, end_sec: 20,
            kills: 10, previous: 7, compared: 3, seconds: vec![1; 10] });
        for lang in [UiLang::Zh, UiLang::En] {
            let ctx = egui::Context::default();
            configure_visuals_and_fonts(&ctx);
            let narrow = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320., 900.))),
                ..Default::default()
            };
            let mut narrow_state = PerfCurveUiState { window_sec: 10, ..Default::default() };
            let narrow_frame = |ctx: &egui::Context, state: &mut PerfCurveUiState| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = render_in_run_perf_curve(ui, lang, &row, Some(&no_ticks), state,
                        Some(&wide_hl), None, false, false);
                });
            };
            let _ = ctx.run(narrow.clone(), |ctx| narrow_frame(ctx, &mut narrow_state));
            let out = ctx.run(narrow, |ctx| narrow_frame(ctx, &mut narrow_state));
            let text = collect_text(&out);
            assert!(text.contains(tr(lang, "个人最佳 10 秒", "Personal Best 10s")));
            assert!(text.contains(tr(lang, "19s:1杀", "19s:1k")), "last chip must be visible");
            assert!(!text.contains(tr(lang, "近 3 秒命中率（右轴）", "3s accuracy (R)")));
            assert!(!text.contains("+0.0"));
            for shape in &out.shapes {
                if let egui::Shape::Text(t) = &shape.shape {
                    if t.galley.text().contains("s:1") {
                        let bounds = shape.shape.visual_bounding_rect();
                        assert!(shape.clip_rect.expand(2.).contains_rect(bounds), "clipped chip: {bounds:?}");
                    }
                }
            }
        }

        // 官方独有局：即使误传 can_replay = true，也绝不渲染慢放按钮
        let off_row = mk_row(
            RunId::Official("off".into()),
            "1wall 6targets small",
            2000,
            125.0,
            DisplaySourceBadge::OfficialPerf,
        );
        let out_off = ctx.run(raw_input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = render_in_run_perf_curve(
                    ui,
                    UiLang::Zh,
                    &off_row,
                    Some(&ok_perf),
                    &mut state,
                    Some(&hl),
                    None,
                    true,
                    true,
                );
            });
        });
        let text_off = collect_text(&out_off);
        assert!(
            !text_off.contains("慢放 0:10–0:13"),
            "纯官方局不得出现回放慢放按钮"
        );
    }

    #[test]
    fn score_mode_round_trips_and_old_settings_keep_the_score_visible() {
        let mut old = serde_json::to_value(AppSettings::default()).unwrap();
        old.as_object_mut().unwrap().remove("score_curve_mode");
        old["score_curve_hide_score"] = true.into();
        let mut settings: AppSettings = serde_json::from_value(old).unwrap();
        let mut state = PerfCurveUiState::from_settings(&settings);
        assert!(state.show_score);
        assert_eq!(state.mode, ScoreCurveMode::Record);
        state.mode = ScoreCurveMode::Performance;
        state.show_acc = false;
        state.apply_to_settings(&mut settings);
        let saved = serde_json::to_value(&settings).unwrap();
        assert_eq!(saved["score_curve_mode"], "performance");
        assert_eq!(saved["score_curve_hide_score"], false);
        let restored = serde_json::from_value(saved).unwrap();
        assert_eq!(PerfCurveUiState::from_settings(&restored), state);
    }

    #[test]
    fn record_ramps_stay_inside_even_a_single_bucket() {
        for width in [0.1, 1., 2., 6., 20., 180., 480.] {
            let b = RecordBand::new(0., width);
            assert!(width - 2. * b.edge >= 0.58 * width - 1e-5);
            assert!(b.edge <= 36.);
            assert_eq!(b.color(0.), palette::accent());
            assert_eq!(b.color(b.edge * 0.5), BLUE_VIOLET);
            assert_eq!(b.color(width * 0.5), BRIGHT_PURPLE);
            assert_eq!(b.color(width - b.edge * 0.5), BLUE_VIOLET);
            assert_eq!(b.color(width), palette::accent());
        }
    }

    #[test]
    fn mode_specific_hover_and_strokes_share_bucket_boundaries() {
        use crate::gui::score_sectors::local_pace::LocalPaceReason::*;
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        motion::sync_context_config(&ctx, false);
        let decoded = decoded_with((0..60).map(|i| bucket(i, 1, 1, 0, 1.)).collect(), 60., 1.);
        let (series, has, min, max) = build_cumulative_series(&decoded);
        let mut review = sample_score_review();
        let h = review.record_stint.as_mut().unwrap();
        h.start = 59;
        for (sec, reason) in [(2, InsufficientHistory), (3, CurrentUncovered)] {
            let p = &mut review.local_pace[sec];
            p.insufficient = Some(reason);
            p.pace = None;
            if sec == 2 {
                p.mean = None;
                p.prior_n = 2;
            } else {
                p.current = None;
            }
        }
        let frame = |mode, sec, review: &Review| {
            let state = PerfCurveUiState {
                mode,
                chip_hover_sec: Some(sec),
                ..Default::default()
            };
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(370., 320.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        paint_perf_curve_canvas(
                            ui,
                            UiLang::En,
                            &series,
                            has,
                            min,
                            max,
                            60,
                            &state,
                            None,
                            Some(review),
                            None,
                            egui::Id::new("test"),
                            None,
                        );
                    });
                },
            );
            let mut labels = String::new();
            let mut glow = false;
            let mut gray = false;
            for shape in out.shapes {
                match shape.shape {
                    egui::Shape::Text(t) => labels.push_str(t.galley.text()),
                    egui::Shape::LineSegment { points, stroke } if stroke.width == 5.5 => {
                        glow = true;
                        assert!(points
                            .iter()
                            .all(|p| shape.clip_rect.expand(0.01).contains(*p)));
                        assert!(shape.clip_rect.width() < 3.);
                    }
                    egui::Shape::LineSegment { stroke, .. } if stroke.width == 2.2 => {
                        gray |= matches!(stroke.color, egui::epaint::ColorMode::Solid(c) if c == palette::TEXT_MUTED);
                    }
                    _ => {}
                }
            }
            (labels, glow, gray)
        };
        use ScoreCurveMode::*;
        let (labels, glow, gray) = frame(Record, 59, &review);
        assert!(glow && !gray && labels.contains("Prior best") && labels.contains("59–60s"));
        assert!(!frame(Record, 58, &review).0.contains("Prior best"));
        let (labels, glow, gray) = frame(Performance, 20, &review);
        assert!(!glow && gray && labels.contains("18–23s") && labels.contains("Aligned mean"));
        assert!(frame(Performance, 2, &review)
            .0
            .contains("Fewer than 3 aligned runs"));
        assert!(frame(Performance, 3, &review)
            .0
            .contains("Incomplete current window"));
        review.record_stint = None;
        let (labels, glow, gray) = frame(Record, 59, &review);
        assert!(!glow && !gray && !labels.contains("Prior best"));
    }

    fn sample_score_review() -> Review {
        use crate::gui::score_sectors::{Highlight, HighlightKind, Pace, Record, Review, Sector, Stint};
        use crate::gui::score_sectors::local_pace::LocalPacePoint;
        let record = Highlight {
            kind: HighlightKind::AllTime, start: 40, end: 60, score: 20., reference: 10., at: 5000,
            source: Some(Record { at: 1000, attempts: 2, previous: 10. }), n: 3,
        };
        Review {
            record_stint: Some(record.clone()),
            local_pace: (0usize..60).map(|sec| LocalPacePoint {
                sec, win_start: sec.saturating_sub(2), win_end: (sec + 3).min(60),
                current: Some(5.), mean: Some([4., 6., 5.][sec / 5 % 3]), margin: 0.5,
                prior_n: 3, pace: Some([Pace::Above, Pace::Below, Pace::Near][sec / 5 % 3]),
                insufficient: None,
            }).collect(),
            overall_pb: None,
            winning_sector: None,
            all_purple: false,
            sectors: std::array::from_fn(|i| Sector {
                is_pb: false,
                start: 20 * i,
                end: 20 * (i + 1),
                current: 20.,
                observed: true,
                prior_n: 3,
                best: [30., 20., 20.][i],
                best_at: [1000, 2000, 5000][i],
                margin: 1.,
                record: None,
                mean: Some([30., 20., 10.][i]),
                pace: Some([Pace::Below, Pace::Near, Pace::Above][i]),
            }),
            prior: 3,
            actual: 60.,
            theory_before: Some(60.),
            calibration: crate::gui::score_sectors::Calibration::Insufficient,
            recent_n: 3,
            progress: Default::default(),
            highlights: vec![record],
            longest: Some(Stint {
                start: 40,
                end: 60,
                score: 20.,
                lead: 10.,
                at: 5000,
            }),
        }
    }

    fn synthetic_pb() -> Review {
        use crate::gui::score_sectors::{OverallPbSummary, WinningSector};
        let mut r = sample_score_review();
        r.prior = 10;
        r.all_purple = true;
        for s in &mut r.sectors {
            s.is_pb = true;
            s.best = s.current;
            s.mean = Some(15.);
            s.pace = Some(Pace::Above);
        }
        r.overall_pb = Some(OverallPbSummary {
            score: 60.,
            previous: 54.,
            margin: 6.,
            record: r.highlights[0].source,
            prior_n: 10,
        });
        r.winning_sector = Some(WinningSector {
            start: 12,
            end: 17,
            current_pts: 5.,
            prior_pb_pts: 1.,
            advantage: 4.,
            total_pb_margin: 6.,
            share: 4. / 6.,
        });
        r
    }

    #[test]
    fn live_only_once_with_delayed_review_and_cancellation() {
        use crate::gui::celebration::{CelebrationController, CelebrationMode};
        let r = synthetic_pb();
        let id = RunId::Telemetry("new.json".into());
        let other = RunId::Official("other".into());
        let mut c = CelebrationController::default();
        assert!(c.frame(Some(&id), Some(&r), true, 1.).is_none());
        c.live_export(other.clone());
        assert!(c.frame(Some(&other), Some(&r), true, 2.).is_none());
        c.live_export(id.clone());
        assert!(c.frame(Some(&id), None, true, 3.).is_none());
        let start = c.frame(Some(&id), Some(&r), true, 5.).unwrap();
        assert_eq!(
            (start.mode, start.elapsed),
            (CelebrationMode::AllPurple, 0.)
        );
        c.live_export(id.clone());
        assert_eq!(c.frame(Some(&id), Some(&r), true, 6.).unwrap().elapsed, 1.);
        assert!(c.frame(Some(&id), Some(&r), true, 8.3).is_none());
        c.live_export(id.clone());
        assert!(c.frame(Some(&id), Some(&r), true, 9.).is_none());
        for pending in [false, true] {
            for (selected, enabled) in [(Some(&other), true), (None, true), (Some(&id), false)] {
                let mut c = CelebrationController::default();
                c.live_export(id.clone());
                if !pending {
                    assert!(c.frame(Some(&id), Some(&r), true, 0.).is_some());
                }
                assert!(c.frame(selected, Some(&r), enabled, 0.1).is_none());
                assert!(c.frame(Some(&id), Some(&r), true, 0.2).is_none());
            }
        }
    }

    #[test]
    fn celebration_layout_sweep_and_static_evidence_at_narrow_zoom() {
        use crate::gui::celebration::{CelebrationMode, CelebrationPlayback};
        let review = synthetic_pb();
        let perf = Ok(decoded_with(
            (0..60).map(|s| bucket(s, 2, 1, 1, 1.)).collect(),
            60.,
            1.,
        ));
        let row = mk_row(
            RunId::Telemetry("new.json".into()),
            "QA",
            5000,
            60.,
            DisplaySourceBadge::OfficialPerf,
        );
        let p = CelebrationPlayback::start_at(row.id.clone(), CelebrationMode::AllPurple, 0.);
        for lang in [UiLang::Zh, UiLang::En] {
            for (width, zoom) in [(370., 1.), (570., 1.), (900., 1.35), (500., 1.35)] {
                let ctx = egui::Context::default();
                configure_visuals_and_fonts(&ctx);
                ctx.set_zoom_factor(zoom);
                let mut state = PerfCurveUiState::default();
                for time in [0., 0.75, 1.5, 3.5] {
                    let frame = p.sample(time);
                    motion::sync_context_config(&ctx, frame.active);
                    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width / zoom, 2000.));
                    let out = ctx.run(
                        egui::RawInput {
                            time: Some(time),
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                render_in_run_perf_curve_with_frame(
                                    ui,
                                    lang,
                                    &row,
                                    Some(&perf),
                                    &mut state,
                                    None,
                                    Some(&review),
                                    false,
                                    false,
                                    frame.active.then_some(&frame),
                                );
                            });
                        },
                    );
                    let mut labels = String::new();
                    let mut overlay = 0;
                    let mut local_glow = 0;
                    for shape in out.shapes {
                        match shape.shape {
                            egui::Shape::Text(t) => {
                                let rect = t.galley.rect.translate(t.pos.to_vec2());
                                let clip = shape.clip_rect.expand(2.);
                                assert!(
                                    rect.left() >= clip.left() && rect.right() <= clip.right(),
                                    "{lang:?} {width}/{zoom} clipped {:?} {rect:?} {clip:?}",
                                    t.galley.text()
                                );
                                labels.push_str(t.galley.text());
                            }
                            egui::Shape::LineSegment { stroke, .. }
                                if (stroke.width - 5.5).abs() < 0.01 => local_glow += 1,
                            egui::Shape::LineSegment { stroke, .. }
                                if (stroke.width - 2.8).abs() < 0.01
                                    && matches!(stroke.color, egui::epaint::ColorMode::Solid(c)
                                        if c == palette::RECORD_PURPLE) =>
                            {
                                overlay += 1;
                            }
                            _ => {}
                        }
                    }
                    if time >= 1.5 {
                        assert!(labels.contains("ALL PURPLE"));
                        assert!(labels.contains(tr(lang, "制胜赛段", "Winning sector")));
                        assert!(labels.contains("66.7%"));
                    }
                    if time == 0.75 {
                        assert!((28..=31).contains(&overlay), "{overlay}");
                    }
                    if time == 1.5 {
                        assert_eq!(overlay, 59);
                        assert_eq!(local_glow, 0);
                    }
                    if !frame.active {
                        assert_eq!(overlay, 0);
                        assert!(local_glow > 0);
                    }
                }
            }
        }
    }

    #[test]
    fn incomplete_sector_never_paints_placeholder_points_or_source_date() {
        let mut r=sample_score_review();
        r.highlights.clear();
        r.record_stint = None;
        r.sectors[0].observed=false;
        r.sectors[0].prior_n=2;
        r.sectors[0].current=9666.25;
        r.sectors[0].pace=None; r.sectors[0].mean=None;
        r.sectors[1].observed=false;
        r.sectors[1].prior_n=0;
        r.sectors[1].current=9666.25; r.sectors[1].best=9777.25; r.sectors[1].best_at=0;
        r.sectors[1].pace=None; r.sectors[1].mean=None;
        r.theory_before=None;
        let row=mk_row(RunId::Official("partial".into()),"QA",5000,60.,DisplaySourceBadge::OfficialPerf);
        for lang in [UiLang::En,UiLang::Zh]{
            let ctx=egui::Context::default();
            configure_visuals_and_fonts(&ctx);
            ctx.memory_mut(|m| m.set_everything_is_visible(true));
            for _ in 0..2 {
                let out=ctx.run(egui::RawInput{screen_rect:Some(Rect::from_min_size(Pos2::ZERO,Vec2::new(370.,1500.))),..Default::default()},|ctx|{
                    egui::CentralPanel::default().show(ctx,|ui|{ score_feedback::render(ui,lang,&row,Some(&r),None); });
                });
                let mut text=String::new();
                for shape in out.shapes { if let egui::Shape::Text(t)=shape.shape {text.push_str(t.galley.text());text.push('\n');} }
                assert!(text.contains(tr(lang,"已知历史最佳","known prior best")));
                assert!(text.contains(tr(lang,"本局和历史均缺该段记录","no verified current or prior segment")));
                assert!(text.contains(tr(lang,"暂不计算组合成绩","no three-sector composite")));
                assert!(!text.contains("9666.25") && !text.contains("9777.25"));
            }
        }
    }

    #[test]
    fn competitive_feedback_focus_and_evidence_follow_the_selected_run() {
        use crate::gui::score_sectors::{Highlight, HighlightKind, progress::{Metric, MetricKind}};
        let mut r=sample_score_review();
        r.highlights.push(Highlight{kind:HighlightKind::Recent,start:1,end:2,score:5.,reference:4.,at:5000,source:None,n:20});
        r.progress.recent_count=20;
        r.progress.target_n=20;
        r.progress.per_window=20;
        r.progress.reference_count=10;
        r.progress.peak_pace_by_start=vec![Some(3.2),None,Some(2.7)];
        r.progress.stability_guard=Some((77.25,79.25,8.5,5.5));
        for (kind, reference) in [(MetricKind::PeakHold,None),(MetricKind::Floor,None),(MetricKind::Stability,None),(MetricKind::RepeatRate,Some(73.5)),(MetricKind::Realization,Some(82.75))]{
            r.progress.metrics.push(Metric{kind,before:10.,after:11.,reference,reference_count:if reference.is_some(){10}else{0},improved:false,announce:false});
        }
        let row=mk_row(RunId::Official("synthetic-first".into()),"QA",5000,60.,DisplaySourceBadge::OfficialPerf);
        let other=mk_row(RunId::Official("synthetic-other".into()),"QA",9000,60.,DisplaySourceBadge::OfficialPerf);
        for lang in [UiLang::Zh,UiLang::En] {
            let ctx=egui::Context::default();
            configure_visuals_and_fonts(&ctx);
            let render=|events:Vec<egui::Event>,row:&HistoryRunRow| {
                let mut focus=None;
                let out=ctx.run(egui::RawInput{screen_rect:Some(Rect::from_min_size(Pos2::ZERO,Vec2::new(370.,1700.))),events,..Default::default()},|ctx|{
                    egui::CentralPanel::default().show(ctx,|ui|{
                        focus=score_feedback::render(ui,lang,row,Some(&r),None);
                    });
                });
                let labels=out.shapes.iter().filter_map(|s|match &s.shape{
                    egui::Shape::Text(t)=>Some((t.galley.text().to_string(),t.galley.rect.translate(t.pos.to_vec2()).center())),_=>None
                }).collect::<Vec<_>>();
                (focus,labels)
            };
            let (_, _)=render(vec![],&row);
            let (default,labels)=render(vec![],&row);
            assert_eq!(default,Some((40,60)));
            let buttons:Vec<_>=labels.iter().filter(|(s,_)|s==tr(lang,"在曲线上定位","Locate on curve")).collect();
            assert_eq!(buttons.len(),2);
            let pos=buttons[1].1;
            let click=|pressed|egui::Event::PointerButton{pos,button:egui::PointerButton::Primary,pressed,modifiers:Default::default()};
            render(vec![egui::Event::PointerMoved(pos),click(true)],&row);
            let (selected,_)=render(vec![click(false)],&row);
            assert_eq!(selected,Some((1,2)), "second real button must focus its 1s interval");
            assert_eq!(render(vec![],&other).0,None, "a different run must not inherit the old interval");
            ctx.memory_mut(|m|m.set_everything_is_visible(true));
            let _=render(vec![],&row);
            let (_,expanded)=render(vec![],&row);
            let text=expanded.iter().map(|(s,_)|s.as_str()).collect::<Vec<_>>().join("\n");
            for need in [tr(lang,"巅峰维持时间","Peak hold"),tr(lang,"得分下限","Score floor"),
                tr(lang,"得分离散度","Score spread"),tr(lang,"高分复现率","High-score repeat rate"),
                tr(lang,"理论分兑现率","Theoretical conversion"),"3.20","73.50","82.75","77.25","79.25","5.50", "S1", "S2", "S3"]{
                assert!(text.contains(need), "missing score evidence ({lang:?}): {need}");
            }
        }
    }

    #[test]
    fn score_pace_chart_uses_three_distinct_score_strokes_in_both_locales() {
        use eframe::egui::{Color32, Shape};
        fn read_shape(shape: &Shape, colored: &mut [usize; 3], text: &mut Vec<(String, Rect)>) {
            let mut accept_line = |a: Pos2, b: Pos2, color: Color32| {
                if (a.x - b.x).abs() > 0.5 && (a.y - b.y).abs() > 0.25 {
                    for (i, expected) in [palette::PACE_YELLOW, palette::PACE_GREEN, palette::RECORD_PURPLE]
                        .iter()
                        .enumerate()
                    {
                        if color == *expected {
                            colored[i] += 1;
                        }
                    }
                }
            };
            match shape {
                Shape::LineSegment { points, stroke } => {
                    if let eframe::egui::epaint::ColorMode::Solid(color) = stroke.color {
                        accept_line(points[0], points[1], color)
                    }
                }
                Shape::Text(t) => text.push((
                    t.galley.text().into(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                Shape::Vec(v) => {
                    for s in v {
                        read_shape(s, colored, text)
                    }
                }
                _ => {}
            }
        }

        let perf = Ok(decoded_with(
            (0..60).map(|s| bucket(s, 2, 1, 1, 1.)).collect(),
            60.,
            1.,
        ));
        let row = mk_row(
            RunId::Telemetry(PathBuf::from("synthetic.json")),
            "QA",
            5000,
            60.,
            DisplaySourceBadge::OfficialPerf,
        );
        let review = sample_score_review();
        assert_eq!(review.theoretical(), 70.);
        for lang in [UiLang::Zh, UiLang::En] {
            for width in [370., 800.] {
                let size = Vec2::new(width, 1500.);
                let viewport = Rect::from_min_size(Pos2::ZERO, size);
                let ctx = egui::Context::default();
                configure_visuals_and_fonts(&ctx);
                motion::sync_context_config(&ctx, false);
                for show_score in [true, false] {
                    let mut state = PerfCurveUiState {
                        mode: ScoreCurveMode::Performance,
                        show_score,
                        ..Default::default()
                    };
                    let out = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(viewport),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                render_in_run_perf_curve(
                                    ui,
                                    lang,
                                    &row,
                                    Some(&perf),
                                    &mut state,
                                    None,
                                    Some(&review),
                                    false,
                                    false,
                                );
                            });
                        },
                    );
                    let mut colored = [0; 3];
                    let mut labels_seen = String::new();
                    let mut time_ticks=Vec::new();
                    for c in &out.shapes {
                        let mut labels = Vec::new();
                        read_shape(&c.shape, &mut colored, &mut labels);
                        for (label, rect) in labels {
                            if label.trim().is_empty() {
                                continue;
                            }
                            let allowed = viewport.intersect(c.clip_rect).expand(2.);
                            assert!(rect.left()>=allowed.left() && rect.right()<=allowed.right(),
                                "{lang:?} {width}pt: clipped '{label}' ({rect:?}; clip {allowed:?})");
                            if label.strip_prefix("0:").is_some_and(|s|s.len()==2&&s.bytes().all(|b|b.is_ascii_digit())) {
                                time_ticks.push((label.clone(),rect));
                            }
                            labels_seen.push_str(&label);
                            labels_seen.push('\n');
                        }
                    }
                    time_ticks.sort_by(|a,b|a.1.left().total_cmp(&b.1.left()));
                    assert_eq!(time_ticks.first().map(|(s,_)|s.as_str()),Some("0:00"));
                    assert_eq!(time_ticks.last().map(|(s,_)|s.as_str()),Some("0:59"));
                    assert!(time_ticks.windows(2).all(|v|v[0].1.right()+7.<=v[1].1.left()),
                        "{lang:?} {width}pt: adjacent time labels must read separately: {time_ticks:?}");
                    for label in [
                        tr(lang, "低于平均", "Below average"),
                        tr(lang, "接近平均", "Near average"),
                        tr(lang, "高于平均", "Above average"),
                        tr(lang, "历史赛段新纪录", "New all-time stint"),
                        tr(lang, "期间 2 次", "2 intervening attempts"),
                    ] {
                        assert!(
                            labels_seen.contains(label),
                            "missing non-color pace label: {label}"
                        );
                    }
                    assert_eq!(
                        colored.map(|n| n > 0),
                        [show_score; 3],
                        "{lang:?} {width}pt colored strokes {colored:?}"
                    );
                    // Optional visual artifact only; CI never writes into the repository.
                    if show_score {
                        if let Some(dir) = std::env::var_os("KVK_UI_QA_PNG_DIR") {
                            let path = std::path::Path::new(&dir)
                                .join(format!("score-{lang:?}-{width:.0}.png"));
                            crate::gui::screenshot::render_to_png(
                                &ctx,
                                out,
                                size,
                                1.,
                                palette::BG_CANVAS,
                                &path,
                            )
                            .unwrap();
                        }
                    }
                }
            }
        }
    }
}
