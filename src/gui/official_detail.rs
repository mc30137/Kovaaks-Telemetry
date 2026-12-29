//! 官方历史局详情视图（`src/gui/official_detail.rs`）。
//!
//! 从 `history_shell.rs` 拆出的三块官方局视图：
//! 1. [`render_official_summary_header`]：单局摘要头 + 可点击「置灰」页签栏；
//! 2. [`render_metrics`]：`.perf` 逐秒曲线（按实际有效时长标轴 + 逐秒悬停）或诚实提示；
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

use crate::collector::perf_watcher::PerfDecodedRun;
use crate::gui::history_shell::{find_latest_complete_run_for_scenario, HistoryShellAction};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::official_history::{
    DisplaySourceBadge, DualPbSummary, FeatureUnavailableReason, HistoryRunRow, RunCapabilities,
};
use crate::gui::celebration::CelebrationFrame;
use crate::gui::f1_reveal::{paint_f1_broadcast_card, F1CardMeta, F1RevealFrame};
use crate::gui::motion::{self, MotionTokens};
use crate::gui::score_sectors::{local_pace::LocalPaceReason, Pace, Review};

pub(crate) mod counts;
pub(crate) mod local_counts;
pub(crate) mod spm;
pub(crate) mod pb;
pub(crate) mod view_speed;
mod metric_model;
pub(super) fn invalidate_selected_metrics(ctx: &egui::Context) {
    metric_model::invalidate(ctx);
}
mod metric_plot;
mod score_preview;
pub(crate) use metric_plot::References;
mod accuracy_path;
mod curve_data;
mod canvas_axes;
mod score_feedback;
use curve_data::{perf_axis_span, perf_totals, window_score_gain};
use crate::gui::sector_best::{RunHighlights, WindowHighlight, DEFAULT_WINDOW_SEC, WINDOW_SIZES};
use crate::gui::settings::{AppSettings, ScoreCurveMode};
use crate::gui::tabs::ActiveTabId;
use crate::gui::theme::{palette, type_scale, RichTextExt};
use crate::gui::widgets::{
    draw_dashed_line, lerp_color, render_mini_pill, show_card,
    show_tinted_notice,
};

/// 结算多指标画布高度（逻辑像素，不包含可选高光标签栏）。
pub(crate) const CURVE_HEIGHT: f32 = 306.0;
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
    pub(crate) show_cumulative_acc: bool,
    pub(crate) extra: crate::gui::settings::MetricPreferences,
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
            show_cumulative_acc: false,
            extra: Default::default(),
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
            show_score: !settings.history_metrics.hide_score,
            show_acc: !settings.score_curve_hide_acc,
            show_cumulative_acc: settings.score_curve_show_cumulative_acc,
            extra: settings.history_metrics,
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
        settings.history_metrics = self.extra;
        settings.history_metrics.hide_score = !self.show_score;
        settings.score_curve_hide_score = false; // pre-v2 readers cannot hide all indicators
        settings.score_curve_hide_acc = !self.show_acc;
        settings.score_curve_show_cumulative_acc = self.show_cumulative_acc;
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
        FeatureUnavailableReason::UnverifiedOfficialLink => tr(lang,
            "官方记录仅时间和分数接近，无法确认是同一局。未叠加该记录的曲线。",
            "The official run is only a time/score match. Its curves are not attributed to this session."),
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

/// Share the same 40:60 split for official and instrumented runs.
pub(crate) fn hero_columns(
    ui: &mut egui::Ui,
    primary: impl FnOnce(&mut egui::Ui),
    secondary: impl FnOnce(&mut egui::Ui),
) {
    let width = ui.available_width();
    if width < 820. {
        primary(ui);
        ui.add_space(6.);
        secondary(ui);
        return;
    }
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.;
        let left = width * 0.40;
        let a = ui.allocate_ui_with_layout(
            Vec2::new(left - 14., 0.),
            egui::Layout::top_down(egui::Align::Min),
            primary,
        );
        let x = a.response.rect.right() + 14.;
        ui.add_space(28.);
        let b = ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 0.),
            egui::Layout::top_down(egui::Align::Min),
            secondary,
        );
        let area = a.response.rect.union(b.response.rect);
        ui.painter()
            .vline(x, area.y_range(), Stroke::new(1., palette::BORDER_SUBTLE));
    });
}

pub(crate) fn disclosure_button(ui: &mut egui::Ui, label: &str, framed: bool) -> egui::Response {
    let text = ui.painter().layout_no_wrap(
        label.into(),
        FontId::proportional(12.),
        palette::TEXT_SECONDARY,
    );
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(text.size().x + 30., 25.), Sense::click());
    if framed || resp.hovered() {
        ui.painter().rect(
            rect.shrink(0.5),
            5.,
            palette::BG_CARD,
            Stroke::new(1., palette::BORDER_SUBTLE),
        );
    }
    ui.painter().galley(
        rect.left_center() + Vec2::new(7., -text.size().y * 0.5),
        text,
        palette::TEXT_SECONDARY,
    );
    crate::gui::widgets::paint_caret_down(
        ui.painter(),
        rect.right_center() - Vec2::new(11., 0.),
        8.,
        palette::TEXT_SECONDARY,
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// 渲染官方历史局的单局摘要头与「可点击置灰」纯遥测 Tab 栏（零布局跳动、严禁用 `add_enabled(false)`）。
pub(crate) fn render_official_summary_header(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    dual_pb: &DualPbSummary,
    active_degraded_tab: Option<ActiveTabId>,
    f1: Option<(&F1CardMeta<'_>, &F1RevealFrame)>,
    action_out: &mut Option<HistoryShellAction>,
) {
    ui.scope(|ui| {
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

        hero_columns(ui,|ui|{
        if let Some((meta, frame)) = f1 {
            if paint_f1_broadcast_card(ui, lang, meta, frame, ui.available_width() < 340.0) {
                *action_out = Some(HistoryShellAction::ReplayF1Reveal);
            }
            ui.add_space(4.0);
        } else {
        ui.weak(tr(lang,"实际得分 · Score","Actual score"));
        let score=motion::animate_number(ui.ctx(),ui.make_persistent_id("official-score"),row.score, MotionTokens::NUMBER_TWEEN_SEC);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(
                RichText::new(if score.is_finite(){format!("{score:.1}")}else{"—".to_owned()})
                    .size(30.0)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            if let Some(pb) = dual_pb.all_history_pb.as_ref().filter(|_| row.score.is_finite()) {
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
            if let Some(pb) = dual_pb.complete_pb.as_ref().filter(|_| row.score.is_finite()) {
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
        }

        },|ui|{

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
        ui.weak(tr(lang,"路径效率 —   ·   LDLJ —   ·   准心移速 —   /   官方记录无采集","Path efficiency —   ·   LDLJ —   ·   Crosshair speed —   /   No telemetry in official records"));
        });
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

fn paint_official_perf_totals(ui: &mut egui::Ui, lang: UiLang, decoded: &PerfDecodedRun) {
    let totals = perf_totals(decoded);
    let agg = vec![
        (
            tr(lang, "开火计数", "Fire count").to_string(),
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

fn kill_key(row: &HistoryRunRow) -> egui::Id {
    egui::Id::new(("view-kill-sector-detail", &row.id))
}

pub(crate) fn curve_options(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    s: &mut PerfCurveUiState,
    open: &mut bool,
    highlights: Option<&RunHighlights>,
    has_review: bool,
) {
    let trigger = disclosure_button(ui, tr(lang, "预设与选项", "Presets & options"), true);
    let key = egui::Id::new("history-curve-menu");
    if trigger.clicked() {
        *open = !*open;
        ui.ctx()
            .data_mut(|d| d.remove::<(egui::Id, f64)>(key.with("reveal")));
    }
    if !*open {
        return;
    }
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) || !ui.is_rect_visible(trigger.rect) {
        *open = false;
        return;
    }
    let (opacity, dy) = motion::panel_reveal(
        ui.ctx(),
        key.with("reveal"),
        trigger.id,
        MotionTokens::POPOVER_SEC,
    );
    let panel = egui::Area::new(key)
        .order(egui::Order::Foreground)
        .movable(false)
        .pivot(Align2::RIGHT_TOP)
        .fixed_pos(trigger.rect.right_bottom() + Vec2::new(0., 4. - dy))
        .show(ui.ctx(), |ui| {
            ui.set_opacity(opacity);
            egui::Frame::popup(ui.style())
                .fill(palette::BG_CARD)
                .inner_margin(Margin::same(12.))
                .show(ui, |ui| {
                    ui.set_width((ui.ctx().screen_rect().width() - 40.).clamp(155., 275.));
                    metric_plot::presets(ui, s, lang);
                    ui.separator();
                    ui.checkbox(
                        &mut s.extra.full_aux_range,
                        tr(lang, "辅助轴全量程", "Full auxiliary axes"),
                    );
                    let key = kill_key(row);
                    let mut enabled = ui.data(|d| d.get_temp::<bool>(key).unwrap_or(!has_review));
                    let h = highlights.filter(|h| !h.is_empty() && !s.score_review_pending);
                    ui.add_enabled_ui(h.is_some(), |ui| {
                        if ui
                            .checkbox(
                                &mut enabled,
                                tr(lang, "击杀赛段详情", "Kill-sector details"),
                            )
                            .changed()
                        {
                            ui.data_mut(|d| d.insert_temp(key, enabled));
                        }
                        ui.add_enabled_ui(enabled, |ui| {
                            ui.checkbox(
                                &mut s.show_best,
                                tr(lang, "显示最佳击杀赛段", "Highlight best kill window"),
                            );
                            ui.horizontal_wrapped(|ui| {
                                ui.weak(tr(lang, "窗口", "Window"));
                                for &w in &WINDOW_SIZES {
                                    if ui
                                        .add_enabled(
                                            h.is_some_and(|v| v.get(w).is_some()),
                                            egui::SelectableLabel::new(
                                                s.window_sec == w,
                                                format!("{w}s"),
                                            ),
                                        )
                                        .clicked()
                                    {
                                        s.window_sec = w;
                                        s.chip_hover_sec = None;
                                    }
                                }
                            });
                        });
                    });
                    if h.is_none() {
                        ui.weak(tr(lang, "暂无可用击杀赛段", "No kill windows available"));
                    }
                });
        });
    if panel.response.clicked_elsewhere() && !trigger.clicked() {
        *open = false;
    }
}

fn paused_curve_notice(lang: UiLang, pauses: Option<(usize, f64)>) -> String {
    let detail = pauses.filter(|(n, t)| *n > 0 && t.is_finite() && *t >= 0.0)
        .map(|(n, t)| match lang {
            UiLang::Zh => format!("（{n} 次 / {t:.1}s）"),
            UiLang::En => format!(" ({n} / {t:.1}s)"),
        }).unwrap_or_default();
    format!("{}{} · {}", tr(lang, "本局中途存在暂停", "This run was paused"), detail,
        tr(lang, "保留官方成绩；暂停时间轴无法可靠对齐，暂不绘制曲线、不计入分段及历史纪录。",
            "Official score retained; pause clock not verified. No curves, sector or personal records."))
}

/// Borrowed evidence and presentation options for the selected run's metric curves.
/// Mutable chart interaction and sector focus are deliberately kept outside this context.
#[derive(Default)]
pub(crate) struct MetricsContext<'a> {
    pub(crate) perf_result: Option<&'a Result<PerfDecodedRun, String>>,
    pub(crate) highlights: Option<&'a RunHighlights>,
    pub(crate) review: Option<&'a Review>,
    pub(crate) can_replay: bool,
    pub(crate) is_official_only: bool,
    pub(crate) celebration: Option<&'a CelebrationFrame>,
    pub(crate) f1_reveal: Option<&'a F1RevealFrame>,
    pub(crate) refs: References<'a>,
}

pub(crate) fn render_metrics(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    ui_state: &mut PerfCurveUiState,
    context: MetricsContext<'_>,
    focused_sector: &mut Option<usize>,
) -> PerfCurveAction {
    let MetricsContext {
        perf_result,
        highlights,
        review,
        can_replay,
        is_official_only,
        celebration,
        f1_reveal,
        refs,
    } = context;
    if refs.local_counts.is_some_and(|ctx| ctx.report.session_meta.integrity_check.mixed_weapon_mechanism) {
        ui.colored_label(palette::AMBER, crate::gui::data::mixed_mechanism_label(lang));
    }
    let mut action = PerfCurveAction::default();
    // The ranked score feed is the only automatic celebration. Existing kill-based
    // diagnostics (and their replay controls) remain available on explicit request.
    if ui_state.collapsed {
        return action;
    }
    let kill_toggle_id = kill_key(row);
    let opt_in_kills = ui
        .ctx()
        .data(|d| d.get_temp::<bool>(kill_toggle_id))
        .unwrap_or(review.is_none());
    let highlights = highlights.filter(|_| !ui_state.score_review_pending && opt_in_kills
        && !row.evidence.had_pause
        && !perf_result.and_then(|r| r.as_ref().ok()).is_some_and(|d| d.chart_clock.paused || d.summary.has_pause()));
    let active_hl = highlights.and_then(|h| h.get(ui_state.window_sec))
        .filter(|h| f1_reveal.is_none_or(|f| f.finished || h.end_sec as f64 <= f.t));
    let mut chip_hovered_this_frame: Option<u32> = None;

    ui.scope(|ui| {
        let decoded_pause = perf_result.and_then(|r| r.as_ref().ok())
            .filter(|d| d.chart_clock.paused || d.summary.has_pause());
        if row.evidence.had_pause || decoded_pause.is_some() {
            let pauses = decoded_pause.and_then(|d| d.summary.pauses);
            show_tinted_notice(ui, palette::AMBER, |ui| {
                ui.label(paused_curve_notice(lang, pauses));
            });
            return;
        }
        if let Err(reason) = row.capabilities.perf_curve {
            if reason == FeatureUnavailableReason::UnverifiedOfficialLink {
                ui.weak(feature_unavailable_label(lang, reason));
                return;
            }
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
                    RichText::new(if is_official_only { tr(
                        lang,
                        "上方摘要仍为 KovaaK's 官方原始数值（分数 / 击杀 / 命中率 / 时长），仅缺少逐秒时间轴。",
                        "The summary above still shows KovaaK's official raw values (score / kills / accuracy / duration); only the per-second timeline is missing.",
                    ) } else { tr(lang, "上方为本地遥测摘要；未关联可用的官方逐秒记录。", "The summary uses local telemetry; no verified official timeline is linked.") })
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

        if !decoded.has_timed_events || decoded.timeline.is_empty() {
            if is_official_only {
                paint_official_perf_totals(ui, lang, decoded);
                ui.add_space(6.0);
            }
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

        let (changed, emphasis) = metric_plot::legend(ui, ui_state, lang);
        action.settings_changed |= changed;
        let model = metric_model::cached(ui, decoded, row, refs.local_counts);
        let review=review.filter(|_|!ui_state.score_review_pending);
        let dock=review.is_some() && ui_state.mode==ScoreCurveMode::Record;
        let sector=focused_sector.filter(|_|dock).and_then(|i|review?.sectors.get(i)).map(|v|(v.start,v.end));
        let gap=ui.spacing().item_spacing.y;
        ui.spacing_mut().item_spacing.y=0.;
        paint_perf_curve_canvas(ui, CanvasScene { lang, m: &model, span_sec, ui_state, active_hl, review, selected_fixed_sector: sector, run_id: egui::Id::new(&row.id), celebration, f1_reveal, refs, emphasis });
        ui.spacing_mut().item_spacing.y=gap;
        if ui_state.score_review_pending {
            ui.weak(tr(lang,"正在比较同条件的历史对局…","Comparing matching historical runs…"));
        } else {
            score_feedback::feedback(ui,lang,row,review,celebration,f1_reveal,dock,focused_sector);
            if review.is_none() && ui_state.mode==ScoreCurveMode::Record{metric_plot::timing_without_history(ui,lang,&model);}
        }
        if is_official_only {paint_official_perf_totals(ui,lang,decoded);}
        metric_plot::source_note(ui,lang,ui_state,&model,refs);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(7.0, 5.0);
            render_mini_pill(
                ui,
                &if decoded.tick_coverage != crate::collector::perf_watcher::TickCoverage::Independent {
                    let n = decoded.score_coverage.iter().take(span_sec as usize).filter(|&&v| v).count();
                    match lang {
                        UiLang::Zh => format!("官方 .perf · {span_sec}s 内有 {n} 个采样点"),
                        UiLang::En => format!("Official .perf · {n} samples in {span_sec}s"),
                    }
                } else {
                    match lang {
                        UiLang::Zh => format!("官方 .perf 逐秒 · 有效 {active_secs}s / {span_sec}s"),
                        UiLang::En => format!("Official .perf · {active_secs}s / {span_sec}s active"),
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
            let score_gain = perf_result
                .and_then(|r| r.as_ref().ok())
                .and_then(|d| window_score_gain(d, hl.start_sec, hl.end_sec));
            let start_s = format_mmss(hl.start_sec as u32);
            let end_s = format_mmss(hl.end_sec as u32);
            let frame_fill = palette::tint(palette::GOLD, if ui_state.show_best { 24 } else { 10 });
            let frame_stroke =
                palette::tint(palette::GOLD, if ui_state.show_best { 64 } else { 28 });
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

/// 表现模式连续渐变色：相对同期均值越高越紫，越低越黄，接近均值过渡到绿色。
fn performance_pace_color(p: &crate::gui::score_sectors::local_pace::LocalPacePoint) -> Color32 {
    if p.insufficient.is_some() {
        return palette::TEXT_MUTED;
    }
    let Some(pace) = p.pace else {
        return palette::TEXT_MUTED;
    };
    if let (Some(cur), Some(mean)) = (p.current, p.mean) {
        if cur.is_finite() && mean.is_finite() && p.margin.is_finite() && p.margin > 1e-9 {
            let z = ((cur - mean) / (2.0 * p.margin)).clamp(-1.0, 1.0) as f32;
            return if z < 0.0 {
                lerp_color(palette::PACE_GREEN, palette::PACE_YELLOW, -z)
            } else {
                lerp_color(palette::PACE_GREEN, palette::RECORD_PURPLE, z)
            };
        }
    }
    pace_label(UiLang::En, pace).1
}

// The leading dot belongs to the plotted line, including its gaps and endpoints.
fn score_at_playhead(coords: &[(usize, f64, f32, bool)], t: f64) -> Option<f32> {
    let idx = coords.partition_point(|p| p.1 < t);
    let right = coords.get(idx)?;
    if right.1 == t { return Some(right.2); }
    let left = coords.get(idx.checked_sub(1)?)?;
    if !right.3 || right.1 <= left.1 { return None; }
    Some(left.2 + (right.2 - left.2) * ((t - left.1) / (right.1 - left.1)) as f32)
}

/// 画布绘制只读输入：当前局、比较数据、选中的区间与动画快照。
#[derive(Clone, Copy)]
struct CanvasScene<'a> {
    lang: UiLang,
    m: &'a metric_model::Model,
    span_sec: u32,
    ui_state: &'a PerfCurveUiState,
    active_hl: Option<&'a WindowHighlight>,
    review: Option<&'a Review>,
    selected_fixed_sector: Option<(usize, usize)>,
    run_id: egui::Id,
    celebration: Option<&'a CelebrationFrame>,
    f1_reveal: Option<&'a F1RevealFrame>,
    refs: References<'a>,
    emphasis: Option<metric_plot::Metric>,
}

fn paint_perf_curve_canvas(ui: &mut egui::Ui, scene: CanvasScene<'_>) {
    let CanvasScene { lang, m, span_sec, ui_state, active_hl, review, run_id, celebration,
        f1_reveal, refs, emphasis, .. } = scene;
    let has_score_series = m.score.len() > 1;
    let (score_min, score_max) = m.bounds;
    let accuracy_enabled = ui_state.show_acc || ui_state.show_cumulative_acc;
    let is_perf = ui_state.mode == ScoreCurveMode::Performance;
    let mix = motion::animate_bool(
        ui.ctx(),
        ui.make_persistent_id("score-curve-mode"),
        is_perf,
        MotionTokens::CARD_UPDATE_SEC,
    );
    let regular = 1. - celebration.map_or(0., |f| f.score_purple);
    let (rect, resp) = ui.allocate_exact_size(
        Vec2::new(
            ui.available_width().max(0.0),
            egui::lerp(CURVE_HEIGHT..=450., mix),
        ),
        Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    let mut corners = Rounding::same(8.);
    if review.is_some() && !is_perf {
        corners.sw = 0.;
        corners.se = 0.;
    }
    painter.rect_filled(rect, corners, palette::BG_CANVAS);

    if rect.width() <= CURVE_AXIS_LEFT + CURVE_AXIS_RIGHT + 2.0 {
        return;
    }
    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + CURVE_AXIS_LEFT, rect.top() + CURVE_AXIS_TOP),
        Pos2::new(
            rect.right() - CURVE_AXIS_RIGHT,
            rect.bottom() - CURVE_AXIS_BOTTOM,
        ),
    );
    let last_sec = span_sec.saturating_sub(1);
    let axis_time = m.duration.unwrap_or(f64::from(span_sec.max(1)));
    let axes = canvas_axes::Axes { plot, axis_time };
    let x_time = |t: f64| axes.x(t);
    let score_span = (score_max - score_min).max(1e-3);
    let y_score = |v: f32| -> f32 {
        plot.bottom() - ((v.clamp(score_min, score_max) - score_min) / score_span) * plot.height()
    };
    let accent = palette::accent();
    let gold = palette::GOLD;
    let local = |sec: usize| {
        review
            .and_then(|r| r.local_pace.get(sec))
            .filter(|p| p.sec == sec)
    };
    let color_for = |sec| {
        let pace = local(sec).map_or(palette::TEXT_MUTED, performance_pace_color);
        lerp_color(accent, pace, mix * regular)
    };

    scene.paint_axes(&painter, axes, score_span);
    scene.paint_sectors(ui, &painter, rect, axes);

    // ---- 左轴：累计得分（2.2px 主强调色折线 + 顶部柔和渐变填充，无开火秒弱虚线诚实桥接）----
    let reveal = if let Some(f) = f1_reveal {
        if f.finished {
            1.0
        } else {
            (f.t / axis_time).clamp(0.0, 1.0) as f32
        }
    } else {
        motion::ease_out_quart(motion::reveal_progress(
            ui.ctx(),
            ui.make_persistent_id("score-curve-reveal"),
            run_id,
            MotionTokens::CURVE_REVEAL_SEC,
        ))
    };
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
    let series_painter = painter.with_clip_rect(clip(reveal));
    if ui_state.show_score && has_score_series {
        let painter = series_painter.clone();
        let top_fill = palette::tint(accent, (56. * (1. - mix)) as u8);
        let bot_fill = palette::tint(accent, (3. * (1. - mix)) as u8);
        let mut seg: Vec<(Pos2, Color32)> = Vec::new();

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
                        const SUBSTEPS: usize = 6;
                        for k in 0..SUBSTEPS {
                            let t0 = k as f32 / SUBSTEPS as f32;
                            let t1 = (k + 1) as f32 / SUBSTEPS as f32;
                            p.line_segment(
                                [a.lerp(b, t0), a.lerp(b, t1)],
                                Stroke::new(2.2, lerp_color(ca, cb, (t0 + t1) * 0.5)),
                            );
                        }
                    }
                }
            } else if let Some(&(only, color)) = pts.first() {
                p.circle_filled(only, 2.2, color);
            }
            pts.clear();
        };

        let coords: Vec<_> = m
            .score
            .iter()
            .filter_map(|p| {
                let sec = (p.t.ceil().max(1.) as usize).saturating_sub(1);
                Some((
                    sec,
                    p.t,
                    spm::equivalent_score(p.actual, axis_time)? as f32,
                    p.join,
                ))
            })
            .collect();
        let mut painter = painter;
        painter.multiply_opacity(metric_plot::opacity(metric_plot::Metric::Score, emphasis));
        for &(sec, t, score, join) in &coords {
            if !join {
                flush_score_seg(&painter, &mut seg);

            }
            seg.push((Pos2::new(x_time(t), y_score(score)), color_for(sec)));
        }
        flush_score_seg(&painter, &mut seg);

        if let Some(f) = f1_reveal.filter(|f| !f.finished && f.t > 0.0) {
            if let Some(score) = score_at_playhead(&coords, f.t) {
                let point = Pos2::new(x_time(f.t), y_score(score));
                let mut dot = ui.painter_at(plot);
                dot.multiply_opacity(metric_plot::opacity(metric_plot::Metric::Score, emphasis));
                dot.circle_filled(point, 6.5, palette::accent_soft(76));
                dot.circle_filled(point, 3.4, palette::accent());
            }
        }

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
            for &(sec, t, score, join) in &coords {
                let sec = sec as u32;
                let pos = Pos2::new(x_time(t), y_score(score));
                if let Some((_, a)) = prev.filter(|_| join) {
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

    // Overlay accuracy last: the score gradient must not wash out the dashed series.
    metric_plot::paint(
        &series_painter,
        plot,
        axis_time,
        m,
        refs,
        ui_state,
        emphasis,
    );
    if ui_state.show_cumulative_acc {
        metric_plot::paint_cumulative(&series_painter, plot, axis_time, &m.cumulative, emphasis);
    }
    let extra = ui_state.extra;
    let aux_enabled = extra.view_speed || extra.spm || extra.fire_rate || extra.prior_accuracy;

    if !aux_enabled && !ui_state.show_score && !accuracy_enabled {
        painter.text(
            plot.center(),
            Align2::CENTER_CENTER,
            tr(
                lang,
                "未选择曲线，点击上方图例开启",
                "No curves selected. Choose a legend above.",
            ),
            FontId::proportional(11.5),
            palette::TEXT_MUTED,
        );
        return;
    }
    // 空状态诚实提示
    if !aux_enabled
        && accuracy_enabled
        && !(ui_state.show_score && has_score_series)
        && !(ui_state.show_acc && m.counts.iter().any(|p| p.accuracy.is_some()))
        && !(ui_state.show_cumulative_acc && m.cumulative.iter().any(|p| p.1.is_some()))
    {
        painter.text(
            plot.center(),
            Align2::CENTER_CENTER,
            if m.counts.is_empty()
                || m.counts
                    .iter()
                    .any(|p| p.quality != counts::CountQuality::NoFire)
            {
                tr(
                    lang,
                    "没有可核验的命中率窗口",
                    "No verified accuracy windows",
                )
            } else {
                tr(
                    lang,
                    "本局每秒均无开火记录，无命中率可绘制",
                    "No shots were fired in any second — nothing to plot",
                )
            },
            FontId::proportional(11.5),
            palette::TEXT_MUTED,
        );
        return;
    }
    if !aux_enabled && !accuracy_enabled && ui_state.show_score && !has_score_series {
        painter.text(
            plot.center(),
            Align2::CENTER_CENTER,
            tr(
                lang,
                "本局没有可核实的等效得分曲线",
                "No verified equivalent-score curve for this run",
            ),
            FontId::proportional(11.5),
            palette::TEXT_MUTED,
        );
        return;
    }

    // ---- 悬停联动（画布鼠标悬停 或 下方秒数 chip 悬停）----
    let cursor_time = resp
        .hover_pos()
        .filter(|p| plot.contains(*p))
        .map(|hover| {
            f64::from(((hover.x - plot.left()) / plot.width().max(1.)).clamp(0., 1.)) * axis_time
        })
        .or_else(|| ui_state.chip_hover_sec.map(|sec| f64::from(sec) + 0.5));
    let target = cursor_time.map(|t| (t.floor() as u32).min(last_sec));
    let alpha = motion::ease_out_cubic(motion::animate_bool(
        ui.ctx(),
        resp.id.with(("hud", run_id)),
        target.is_some(),
        MotionTokens::OVERLAY_SEC,
    ));
    let Some(target_sec) = target else {
        return;
    };
    let cursor_t = cursor_time.unwrap_or(f64::from(target_sec));
    let cx = x_time(cursor_t);
    let in_best = ui_state.show_best
        && active_hl.is_some_and(|hl| (hl.start_sec..hl.end_sec).contains(&(target_sec as usize)));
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

    let unrevealed_hover = f1_reveal.is_some_and(|f| !f.finished && cursor_t > f.t + 0.05);
    let mut lines = vec![format!("{cursor_t:.2} s")];
    if unrevealed_hover {
        lines.push(tr(lang, "该时段尚未揭晓", "Not yet revealed").to_string());
    } else {
    lines.extend(metric_plot::hover(lang, ui_state, m, refs, cursor_t));
    if has_score_series && ui_state.show_score && is_perf {
        let sec = target_sec as usize;
            if let Some(p) = local(sec).filter(|p| f1_reveal.is_none_or(|f| f.finished || p.win_end as f64 <= f.t)) {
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

    }

    }

    let mut hud = painter.clone();
    hud.set_opacity(alpha);
    paint_hover_card(&hud, cx, &lines, rect, plot, in_best);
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
    use super::curve_data::fixtures::{bucket, decoded_with};
    use eframe::egui::Rect;
    use std::path::PathBuf;

    pub(super) fn mk_row(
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
            had_pause: false,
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
    fn paused_curve_never_renders_conflicting_coverage_badges() {
        let row = mk_row(RunId::Official("paused".into()), "Test", 2000, 100.0,
            DisplaySourceBadge::OfficialPerf);
        let mut decoded = decoded_with((0..60).map(|s| bucket(s, 2, 1, 1, 1.0)).collect(), 60.0, 1.0);
        decoded.summary.pauses = Some((1, 2.6));
        decoded.chart_clock.paused = true;
        let res = Ok(decoded);
        for lang in [UiLang::Zh, UiLang::En] {
            let ctx = egui::Context::default();
            configure_visuals_and_fonts(&ctx);
            let mut state = PerfCurveUiState::default();
            let out = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 650.0))),
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_metrics(
                        ui,
                        lang,
                        &row,
                        &mut state,
                        MetricsContext {
                            perf_result: Some(&res),
                            is_official_only: true,
                            ..Default::default()
                        },
                        &mut None,
                    );
                });
            });
            let text = out.shapes.iter().filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            }).collect::<Vec<_>>().join(" ");
            assert!(text.contains(tr(lang, "本局中途存在暂停", "This run was paused")), "{text}");
            assert!(text.contains("2.6s"));
            assert!(!text.contains("有效局长未核实"));
            assert!(!text.contains("Duration unverified"));
            assert!(!text.contains("60s / 60s"));
        }
    }
    #[test]
    fn count_hover_keeps_a_silent_bin_and_a_gap_distinct() {
        let d = decoded_with(vec![bucket(0,2,2,0,3.),bucket(1,0,0,0,0.),bucket(3,4,3,1,7.5)],4.,1.);
        let row=mk_row(RunId::Official("test".into()),"test",0,10.5,DisplaySourceBadge::OfficialPerf);
        let model=metric_model::Model::build(&d,&row,None);
        let state=PerfCurveUiState{show_score:false,extra:crate::gui::settings::MetricPreferences{fire_rate:true,..Default::default()},..Default::default()};
        let hover=|t|metric_plot::hover(UiLang::En,&state,&model,References::default(),t).join(" ");
        assert!(hover(1.5).contains("no fire") && hover(1.5).contains("0.00/s"));
        assert!(hover(2.5).contains("no reliable sample") && !hover(2.5).contains("0.00/s"));
        assert_eq!(model.exact_at(2.),Some(3.));
        assert_eq!(model.at(2.5).map(|p|p.actual),None);
        assert_eq!(model.exact_at(4.),Some(10.5));
    }

    #[test]
    fn timer_and_counts_do_not_need_a_score_certificate(){
        let mut d=decoded_with((0..6).map(|i|bucket(i,4,2,0,1.)).collect(),6.,1.);
        d.chart_clock.score_clock_ok=false;
        let r=mk_row(RunId::Official("test".into()),"test",0,6.,DisplaySourceBadge::OfficialPerf);
        let m=metric_model::Model::build(&d,&r,None);
        assert_eq!(m.duration,Some(6.));
        assert!(m.thirds().unwrap().iter().all(|x|x.2.is_none()));
        assert!(m.spm.is_empty() && m.score.is_empty() && m.counts.iter().any(|x|x.accuracy==Some(50.)));
    }

    #[test]
    fn equal_axis_real_score_is_two_thirds_of_1200_peak_for_800_points(){
        let d=decoded_with((0..60).map(|i|bucket(i,3,2,0,if i<20 {20.}else{10.})).collect(),60.,1.);
        let r=mk_row(RunId::Official("test".into()),"test",0,800.,DisplaySourceBadge::OfficialPerf);
        let m=metric_model::Model::build(&d,&r,None);
        let final_score=spm::equivalent_score(m.exact_at(60.).unwrap(),60.).unwrap();
        let peak=m.spm.iter().filter_map(|(_,v)| v.map(|x| x.value)).fold(f64::NEG_INFINITY,f64::max);
        assert_eq!(m.bounds.0,0.);
        assert!((peak-1200.).abs()<1e-6 && m.bounds.1>=1200.);
        let pixel_delta=|v:f64|267.*v/f64::from(m.bounds.1-m.bounds.0);
        assert!((pixel_delta(final_score)/pixel_delta(peak)-2./3.).abs()<1e-9);
    }

    #[test]
    fn exact_thirds_require_observed_boundaries_and_never_prorate() {
        for t in [3,4]{
            let d=decoded_with((0..t).map(|i|bucket(i,1,1,0,1.)).collect(),f64::from(t),1.);
            let r=mk_row(RunId::Official("test".into()),"test",0,t as f32,DisplaySourceBadge::OfficialPerf);
            let m=metric_model::Model::build(&d,&r,None);
            for (a,b,delta) in m.thirds().unwrap(){assert!((b-a-f64::from(t)/3.).abs()<1e-8);
                assert_eq!(delta, if t==3 {Some(1.)}else{None});
            }
        }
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
                        None,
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
                            let _ = render_metrics(
                                ui,
                                UiLang::Zh,
                                &rows[0],
                                &mut curve_state,
                                MetricsContext {
                                    perf_result: Some(perf),
                                    is_official_only: true,
                                    ..Default::default()
                                },
                                &mut None,
                            );
                        }
                        // csv 局与尚未加载的 .perf 也必须走诚实分支而不 panic
                        let _ = render_metrics(
                            ui,
                            UiLang::Zh,
                            &rows[1],
                            &mut curve_state,
                            MetricsContext {
                                is_official_only: true,
                                ..Default::default()
                            },
                            &mut None,
                        );
                        let _ = render_metrics(
                            ui,
                            UiLang::En,
                            &rows[0],
                            &mut curve_state,
                            MetricsContext {
                                is_official_only: true,
                                ..Default::default()
                            },
                            &mut None,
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
                let _ = render_metrics(
                    ui,
                    UiLang::Zh,
                    &row,
                    &mut state,
                    MetricsContext {
                        perf_result: Some(&ok_perf),
                        highlights: Some(&hl),
                        can_replay: true,
                        ..Default::default()
                    },
                    &mut None,
                );
            });
        });
        let text_tel = collect_text(&out_tel);
        assert!(!text_tel.contains("得分（左轴）"));
        assert!(text_tel.contains("局部命中率"));
        assert!(text_tel.contains("个人最佳 3 秒"));
        assert!(text_tel.contains("慢放 0:10–0:13"));

        // "No shots" and "no trustworthy trend" are not interchangeable.
        for (shots, expected) in [(0, "无开火记录"), (2, "没有可核验的命中率窗口")] {
            let disjoint = Ok(decoded_with(if shots==0 {(0..8).map(|s|bucket(s,0,0,0,0.)).collect()}else{vec![bucket(7,shots,1,0,0.)]},8.,1.));
            let mut acc_only = PerfCurveUiState { show_score: false, ..Default::default() };
            let out = ctx.run(raw_input.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_metrics(
                        ui,
                        UiLang::Zh,
                        &row,
                        &mut acc_only,
                        MetricsContext {
                            perf_result: Some(&disjoint),
                            can_replay: true,
                            ..Default::default()
                        },
                        &mut None,
                    );
                });
            });
            assert!(collect_text(&out).contains(expected));
        }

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
                    let _ = render_metrics(
                        ui,
                        lang,
                        &row,
                        state,
                        MetricsContext {
                            perf_result: Some(&no_ticks),
                            highlights: Some(&wide_hl),
                            ..Default::default()
                        },
                        &mut None,
                    );
                });
            };
            let _ = ctx.run(narrow.clone(), |ctx| narrow_frame(ctx, &mut narrow_state));
            let out = ctx.run(narrow, |ctx| narrow_frame(ctx, &mut narrow_state));
            let text = collect_text(&out);
            assert!(text.contains(tr(lang, "个人最佳 10 秒", "Personal Best 10s")));
            assert!(text.contains(tr(lang, "19s:1杀", "19s:1k")), "last chip must be visible");
            assert!(!text.contains(tr(lang, "实时命中率（近 3 秒）", "Recent accuracy (3s)")));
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
                let _ = render_metrics(
                    ui,
                    UiLang::Zh,
                    &off_row,
                    &mut state,
                    MetricsContext {
                        perf_result: Some(&ok_perf),
                        highlights: Some(&hl),
                        can_replay: true,
                        is_official_only: true,
                        ..Default::default()
                    },
                    &mut None,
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
        old.as_object_mut().unwrap().remove("score_curve_show_cumulative_acc");
        old["score_curve_hide_acc"] = true.into();
        old["score_curve_hide_score"] = true.into();
        let mut settings: AppSettings = serde_json::from_value(old).unwrap();
        let mut state = PerfCurveUiState::from_settings(&settings);
        assert!(state.show_score);
        assert_eq!(state.mode, ScoreCurveMode::Record);
        assert!(!state.show_acc && !state.show_cumulative_acc); // legacy opt-out stays off
        state.mode = ScoreCurveMode::Performance;
        state.show_cumulative_acc = true;
        state.apply_to_settings(&mut settings);
        let saved = serde_json::to_value(&settings).unwrap();
        assert_eq!(saved["score_curve_mode"], "performance");
        assert_eq!(saved["score_curve_hide_score"], false);
        let restored = serde_json::from_value(saved).unwrap();
        assert_eq!(PerfCurveUiState::from_settings(&restored), state);
    }

    #[test]
    fn reconciled_score_keeps_exact_anchors_between_isolated_gaps_without_filling_them() {
        use crate::collector::perf_watcher::{PerfMergedCountCandidate, TickCoverage};
        use std::sync::Arc;
        let mut d = decoded_with(
            (0..12).map(|i| bucket(i, 1, 1, 0, 1.)).collect(), 12., 1.,
        );
        // t=1 和 t=7 未采到；其后的快照各覆盖两秒。包含真实负分。
        let raw = [0., 2., 1., 1., -3., 1., 0., 2., 1., 1., 1., 1.];
        let final_score = raw.iter().sum::<f32>();
        for (b, s) in d.timeline.iter_mut().zip(raw) { b.score_delta = s; }
        d.summary.official_score = final_score;
        let mut clock = d.chart_clock.clone();
        clock.bins = d.timeline.iter()
            .filter(|b| ![0, 1, 6, 7].contains(&b.sec))
            .map(|b| crate::collector::perf_watcher::PerfChartBin {
                start_s: f64::from(b.sec), end_s: f64::from(b.sec)+1.,
                score_delta: f64::from(b.score_delta), fired: 1, hits: 1,
                needs_verified_end: false,
            }).collect::<Vec<_>>().into();
        clock.merged_count_candidates = vec![
            PerfMergedCountCandidate { start_s: 0., end_s: 2., fired: 2, hits: 2, score_delta: Some(2.) },
            PerfMergedCountCandidate { start_s: 6., end_s: 8., fired: 2, hits: 2, score_delta: Some(2.) },
        ].into();
        d.chart_clock = clock;
        let row = mk_row(RunId::Official("gap".into()), "gap", 0, final_score, DisplaySourceBadge::OfficialPerf);
        let old = metric_model::Model::build(&d,&row,None);
        assert_eq!(old.score.len(),6);
        assert!(old.exact_at(4.).is_none() && old.exact_at(6.).is_none());
        d.tick_coverage = TickCoverage::Reconciled;
        d.chart_clock.counts_reconciled_no_pause = true;
        let new = metric_model::Model::build(&d,&row,None);
        assert_eq!(new.score.len(),11);
        for t in 0..=12 {
            if [1,7].contains(&t) {
                assert!(new.at(t as f64).is_none());
            } else {
                let want = f64::from(raw[..t].iter().sum::<f32>());
                assert_eq!(new.exact_at(t as f64),Some(want), "t={t}");
            }
        }
        assert_eq!(new.thirds().unwrap().map(|x|x.2), [Some(4.),Some(0.),Some(4.)]);
        for t in [0.5,1.5,6.5,7.5] { assert!(new.at(t).is_none()); }
        assert!(new.score.iter().filter(|p| p.t==2. || p.t==8.).all(|p| !p.join));
        assert_eq!(new.spm.iter().map(|p|p.1.map(|v|v.value)).collect::<Vec<_>>(),
            old.spm.iter().map(|p|p.1.map(|v|v.value)).collect::<Vec<_>>());
        let mutations: [fn(&mut PerfDecodedRun); 6] = [
            |d| d.chart_clock.counts_reconciled_no_pause=false,
            |d| d.chart_clock.has_multi_tick_gap=true,
            |d| d.chart_clock.hits_conflict=true,
            |d| Arc::make_mut(&mut d.chart_clock.merged_count_candidates)[0].score_delta=Some(7.),
            |d| Arc::make_mut(&mut d.chart_clock.merged_count_candidates)[0].score_delta=None,
            |d| Arc::make_mut(&mut d.chart_clock.merged_count_candidates)[0].end_s=3.,
        ];
        for mutate in mutations {
            let mut bad=d.clone(); mutate(&mut bad);
            let m=metric_model::Model::build(&bad,&row,None);
            assert_eq!(m.score.len(),old.score.len());
            assert!(m.exact_at(4.).is_none());
        }
    }

    #[test]
    fn mode_specific_hover_and_strokes_share_bucket_boundaries() {
        use crate::gui::score_sectors::local_pace::LocalPaceReason::*;
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        motion::sync_context_config(&ctx, false);
        let decoded = decoded_with((0..60).map(|i| bucket(i, 1, 1, 0, 1.)).collect(), 60., 1.);
        let row=mk_row(RunId::Official("test".into()),"test",0,60.,DisplaySourceBadge::OfficialPerf);
        let model=metric_model::Model::build(&decoded,&row,None);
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
                        paint_perf_curve_canvas(ui, CanvasScene {
                            lang: UiLang::En, m: &model, span_sec: 60, ui_state: &state,
                            active_hl: None, review: Some(review), selected_fixed_sector: None,
                            run_id: egui::Id::new("test"), celebration: None, f1_reveal: None,
                            refs: References::default(), emphasis: None,
                        });
                    });
                },
            );
            let mut labels = String::new();
            let mut glow = false;
            let mut gray = false;
            for shape in out.shapes {
                match shape.shape {
                    egui::Shape::Text(t) => labels.push_str(t.galley.text()),
                    egui::Shape::LineSegment { stroke, .. } if stroke.width == 5.5 => {
                        glow = true;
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
        assert!(!glow && !gray && !labels.contains("Prior best"));
        assert!(!frame(Record, 58, &review).0.contains("Prior best"));
        let (labels, glow, gray) = frame(Performance, 20, &review);
        assert!(!glow && gray && labels.contains("18–23s") && labels.contains("Aligned mean"));
        assert!(frame(Performance, 2, &review)
            .0
            .contains("Fewer than 3 aligned runs"));
        assert!(frame(Performance, 3, &review)
            .0
            .contains("Incomplete current window"));
        // 退让后的真实区间必须同时反映在 S1 第 2 格及主曲线悬浮标签。
        let repaired = &mut review.local_pace[3];
        repaired.win_start = 2;
        repaired.current = Some(4.);
        repaired.mean = Some(4.);
        repaired.pace = Some(Pace::Near);
        repaired.insufficient = None;
        let cell = score_feedback::pace_cells(&review, &review.sectors[0])[1].unwrap();
        assert_eq!((cell.win_start, cell.win_end, cell.pace), (2, 6, Some(Pace::Near)));
        assert!(frame(Performance, 3, &review).0.contains("2–6s"));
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
            prior_pb_splits: [None; 3],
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
    fn short_run_dock_hitbox_tracks_actual_sector_boundaries() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        motion::sync_context_config(&ctx, false);
        let mut review = sample_score_review();
        for (sector, (a, b)) in review.sectors.iter_mut().zip([(0, 1), (1, 2), (2, 4)]) {
            sector.start = a;
            sector.end = b;
        }
        let mut focused = None;
        let mut click = Pos2::ZERO;
        for pressed in [None, Some(true), Some(false)] {
            let events = pressed.map_or_else(Vec::new, |pressed| vec![
                egui::Event::PointerMoved(click),
                egui::Event::PointerButton { pos: click, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() },
            ]);
            let _ = ctx.run(egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900., 300.))),
                events,
                ..Default::default()
            }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let rect = ui.available_rect_before_wrap();
                    click = egui::pos2(rect.left() + CURVE_AXIS_LEFT + 0.55 * (rect.width() - CURVE_AXIS_LEFT - CURVE_AXIS_RIGHT), rect.top() + 18.);
                    score_feedback::dock(ui, UiLang::En, &review, None, None, &mut focused);
                });
            });
        }
        // 2.2 s is in [2,4), not S2 as an equal-width hit map would say.
        assert_eq!(focused, Some(2));
    }

    #[test]
    fn dock_flush_geometry_click_toggle_and_missing_pace() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        motion::sync_context_config(&ctx, false);
        let mut review = sample_score_review();
        review.local_pace.clear();
        review.record_stint.as_mut().unwrap().start = 24;
        review.record_stint.as_mut().unwrap().end = 55;
        let row = mk_row(
            RunId::Official("dock".into()),
            "QA",
            5000,
            60.,
            DisplaySourceBadge::OfficialPerf,
        );
        let perf = Ok(decoded_with(
            (0..60).map(|s| bucket(s, 2, 1, 1, 1.)).collect(),
            60.,
            1.,
        ));
        let size = Vec2::new(940., 950.);
        let mut state = PerfCurveUiState::default();
        let mut focus = None;
        let mut frame = |events, mode| {
            state.mode = mode;
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::none().fill(palette::BG_ROOT))
                        .show(ctx, |ui| {
                            render_metrics(
                                ui,
                                UiLang::Zh,
                                &row,
                                &mut state,
                                MetricsContext {
                                    perf_result: Some(&perf),
                                    review: Some(&review),
                                    is_official_only: true,
                                    ..Default::default()
                                },
                                &mut focus,
                            );
                        });
                },
            );
            (out, focus)
        };
        let rects = |out: &egui::FullOutput, c| {
            out.shapes
                .iter()
                .filter_map(|v| match &v.shape {
                    egui::Shape::Rect(r) if r.fill == c => Some(r.rect),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let record = ScoreCurveMode::Record;
        let (out, _) = frame(vec![], record);
        let canvas = rects(&out, palette::BG_CANVAS)[0];
        let dock = rects(&out, palette::BG_DOCK)
            .into_iter()
            .max_by(|a, b| a.width().total_cmp(&b.width()))
            .unwrap();
        assert_eq!(canvas.height(), 306.);
        assert_eq!(dock.top(), canvas.bottom());
        assert_eq!(rects(&out, Color32::from_rgb(44, 49, 61)).len(), 30);
        // The obsolete automatic 24–55s record used to paint a full-height
        // accent rect and top bracket. The ordinary score fill is a mesh,
        // not this rectangular selection. Only a deliberate dock click opts in.
        let bands = |out: &egui::FullOutput| rects(out, palette::accent_soft(28))
            .into_iter().filter(|r| r.height() > canvas.height() * 0.7).count();
        assert_eq!(bands(&out), 0);
        let pos = dock.center();
        for expected in [Some(1), None] {
            for pressed in [true, false] {
                let (_, selected) = frame(
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            pressed,
                            button: egui::PointerButton::Primary,
                            modifiers: Default::default(),
                        },
                    ],
                    record,
                );
                if !pressed {
                    assert_eq!(selected, expected);
                }
            }
            assert_eq!(bands(&frame(vec![], record).0), usize::from(expected.is_some()));
        }
        assert_eq!(bands(&frame(vec![], record).0), 0);
        let (performance, _) = frame(vec![], ScoreCurveMode::Performance);
        assert_eq!(rects(&performance, palette::BG_CANVAS)[0].height(), 450.);
        assert!(rects(&performance, palette::BG_DOCK).is_empty());
        if let Some(dir) = std::env::var_os("KVK_UI_QA_PNG_DIR") {
            crate::gui::screenshot::render_to_png(
                &ctx,
                out,
                size,
                1.,
                palette::BG_ROOT,
                &PathBuf::from(dir).join("wave2-dock.png"),
            )
            .unwrap();
        }
    }

    #[test]
    fn live_only_once_with_delayed_review_and_cancellation() {
        use crate::gui::celebration::{CelebrationController, CelebrationMode};
        let r = synthetic_pb();
        let id = RunId::Telemetry("new.json".into());
        let other = RunId::Official("other".into());
        let mut c = CelebrationController::default();
        assert!(c.frame(Some(&id), Some(&r), true, true, 1.).is_none());
        c.live_export(other.clone());
        assert!(c.frame(Some(&other), Some(&r), true, true, 2.).is_none());
        c.live_export(id.clone());
        assert!(c.frame(Some(&id), None, true, true, 3.).is_none());
        let start = c.frame(Some(&id), Some(&r), true, true, 5.).unwrap();
        assert_eq!(
            (start.mode, start.elapsed),
            (CelebrationMode::AllPurple, 0.)
        );
        c.live_export(id.clone());
        assert_eq!(c.frame(Some(&id), Some(&r), true, true, 6.).unwrap().elapsed, 1.);
        assert!(c.frame(Some(&id), Some(&r), true, true, 8.3).is_none());
        c.live_export(id.clone());
        assert!(c.frame(Some(&id), Some(&r), true, true, 9.).is_none());
        for pending in [false, true] {
            for (selected, enabled) in [(Some(&other), true), (None, true), (Some(&id), false)] {
                let mut c = CelebrationController::default();
                c.live_export(id.clone());
                if !pending {
                    assert!(c.frame(Some(&id), Some(&r), true, true, 0.).is_some());
                }
                assert!(c.frame(selected, Some(&r), enabled, true, 0.1).is_none());
                assert!(c.frame(Some(&id), Some(&r), true, true, 0.2).is_none());
            }
        }
    }

    #[test]
    fn background_celebration_waits_for_visibility_and_pauses_wall_clock() {
        use crate::gui::celebration::CelebrationController;
        let review = synthetic_pb();
        let id = RunId::Telemetry("new-background.json".into());
        let mut controller = CelebrationController::default();
        controller.live_export(id.clone());
        for now in [1., 2., 10., 60.] {
            assert!(controller.frame(Some(&id), Some(&review), true, false, now).is_none());
        }
        let start = controller.frame(Some(&id), Some(&review), true, true, 61.).unwrap();
        assert_eq!(start.elapsed, 0.);
        assert_eq!(controller.frame(Some(&id), Some(&review), true, true, 61.5).unwrap().elapsed, 0.5);
        controller.set_foreground(false, 62.);
        assert!(controller.frame(Some(&id), Some(&review), true, false, 100.).is_none());
        let resume = controller.frame(Some(&id), Some(&review), true, true, 101.).unwrap();
        assert_eq!(resume.elapsed, 0.5);
        assert!(controller.frame(Some(&id), Some(&review), true, true, 104.).is_none());
        controller.live_export(id.clone());
        assert!(controller.frame(Some(&id), Some(&review), true, true, 105.).is_none());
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
                                render_metrics(
                                    ui,
                                    lang,
                                    &row,
                                    &mut state,
                                    MetricsContext {
                                        perf_result: Some(&perf),
                                        review: Some(&review),
                                        celebration: frame.active.then_some(&frame),
                                        ..Default::default()
                                    },
                                    &mut None,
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
                        assert!(labels.contains(tr(lang, "分段纪录", "Sector PB")));
                        assert!(labels.contains("ALL PURPLE"));
                        assert!(labels.contains(tr(lang, "制胜赛段", "Winning sector")));
                        assert!(labels.contains("66.7%"));
                    }
                    if time == 0.75 {
                        assert!((28..=31).contains(&overlay), "{overlay}");
                    }
                    if time == 1.5 {
                        assert_eq!(overlay, 60); // 60 measured bins span 61 cumulative boundary points, including t=0
                        assert_eq!(local_glow, 0);
                    }
                    if !frame.active {
                        assert_eq!(overlay, 0);
                        assert_eq!(local_glow, 0);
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
    fn competitive_feedback_keeps_evidence_without_obsolete_range_controls() {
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
        for lang in [UiLang::Zh,UiLang::En] {
            let ctx=egui::Context::default();
            configure_visuals_and_fonts(&ctx);
            let render=|events:Vec<egui::Event>,row:&HistoryRunRow| {
                let out=ctx.run(egui::RawInput{screen_rect:Some(Rect::from_min_size(Pos2::ZERO,Vec2::new(370.,1700.))),events,..Default::default()},|ctx|{
                    egui::CentralPanel::default().show(ctx,|ui|{
                        score_feedback::render(ui,lang,row,Some(&r),None);
                    });
                });
                let labels=out.shapes.iter().filter_map(|s|match &s.shape{
                    egui::Shape::Text(t)=>Some((t.galley.text().to_string(),t.galley.rect.translate(t.pos.to_vec2()).center())),_=>None
                }).collect::<Vec<_>>();
                labels
            };
            render(vec![],&row);
            let labels=render(vec![],&row);
            assert!(!labels.iter().any(|(s,_)|s==tr(lang,"在曲线上定位","Locate on curve")));
            ctx.memory_mut(|m|m.set_everything_is_visible(true));
            render(vec![],&row);
            let expanded=render(vec![],&row);
            assert!(!expanded.iter().any(|(s,_)|s==tr(lang,"定位整局","Locate full run")));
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
                                render_metrics(
                                    ui,
                                    lang,
                                    &row,
                                    &mut state,
                                    MetricsContext {
                                        perf_result: Some(&perf),
                                        review: Some(&review),
                                        ..Default::default()
                                    },
                                    &mut None,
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
                            if label.split_once(':').is_some_and(|(m,s)|m.len()==1 && m.bytes().all(|b|b.is_ascii_digit())&&s.len()==2&&s.bytes().all(|b|b.is_ascii_digit())) {
                                time_ticks.push((label.clone(),rect));
                            }
                            labels_seen.push_str(&label);
                            labels_seen.push('\n');
                        }
                    }
                    time_ticks.sort_by(|a,b|a.1.left().total_cmp(&b.1.left()));
                    assert_eq!(time_ticks.first().map(|(s,_)|s.as_str()),Some("0:00"));
                    assert_eq!(time_ticks.last().map(|(s,_)|s.as_str()),Some("1:00"));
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
    #[test]
    fn overlapping_winning_evidence_shares_a_card_without_range_overlay_controls() {
        use crate::gui::score_sectors::HighlightKind;
        let row = mk_row(RunId::Official("shared-stint".into()), "QA", 5000, 60., DisplaySourceBadge::OfficialPerf);
        for lang in [UiLang::Zh, UiLang::En] {
            // The all-time record is 40–60. Test identical, exactly 75%, below 75%, and disjoint.
            for (win, merged) in [
                ((40, 60), true), ((45, 60), true),
                ((46, 60), false), ((11, 18), false),
            ] {
                let mut r = synthetic_pb();
                let w = r.winning_sector.as_mut().unwrap();
                (w.start, w.end) = win;
                for (kind,start,end) in [(HighlightKind::Recent, 1, 3), (HighlightKind::Exceptional, 4, 6)] {
                    let mut h = r.record_stint.as_ref().unwrap().clone();
                    h.kind = kind;
                    (h.start, h.end) = (start, end);
                    r.highlights.push(h);
                }
                let ctx = egui::Context::default();
                configure_visuals_and_fonts(&ctx);
                let draw = |events| {
                    let frame = ctx.run(egui::RawInput { events,
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(820., 1800.))),
                        ..Default::default()
                    }, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            score_feedback::render(ui, lang, &row, Some(&r), None);
                        });
                    });
                    let labels: Vec<_> = frame.shapes.into_iter().filter_map(|s| match s.shape {
                        egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.galley.rect.translate(t.pos.to_vec2()).center())),
                        _ => None,
                    }).collect();
                    labels
                };
                draw(vec![]);
                let labels = draw(vec![]);
                let all = labels.iter().map(|(s,_)| s.as_str()).collect::<Vec<_>>().join("\n");
                assert!(all.contains(tr(lang,"历史赛段新纪录","New all-time stint")));
                assert!(all.contains(tr(lang,"制胜赛段","Winning sector")) && all.contains("66.7%"));
                assert!(all.contains(tr(lang,"近期赛段新纪录","New recent stint")));
                assert_eq!(all.contains(tr(lang,"卓越赛段","Exceptional stint")), merged,
                    "a separate winning sector takes a slot; a merged one leaves room");
                assert!(!labels.iter().any(|(s,_)|
                    s == tr(lang,"在曲线上定位","Locate on curve") ||
                    s == tr(lang,"定位制胜赛段","Locate winning sector")
                ));

            }
        }
    }

    #[test]
    fn playhead_does_not_bridge_unknown_time_or_extend_past_evidence() {
        let data = [(0, 1.0, 10.0, false), (1, 2.0, 20.0, true), (3, 4.0, 80.0, false)];
        assert_eq!(score_at_playhead(&data, 0.5), None);
        assert_eq!(score_at_playhead(&data, 1.5), Some(15.));
        assert_eq!(score_at_playhead(&data, 3.0), None);
        assert_eq!(score_at_playhead(&data, 4.0), Some(80.));
        assert_eq!(score_at_playhead(&data, 4.2), None);
    }

    #[test]
    fn f1_reveal_anti_spoiler_hides_future_sectors_summary_and_hover() {
        use crate::gui::f1_reveal::{F1RevealClock, F1RevealInputs, F1Timeline, F1Verdict};
        use crate::gui::settings::F1SectorBarMode;

        let review = synthetic_pb();
        let perf = Ok(decoded_with(
            (0..60).map(|s| bucket(s, 2, 1, 1, 1.0)).collect(),
            60.0,
            1.0,
        ));
        let row = mk_row(
            RunId::Telemetry("spoiler_check.json".into()),
            "QA",
            5000,
            60.0,
            DisplaySourceBadge::OfficialPerf,
        );
        let inputs = F1RevealInputs::fallback(
            Some(60.0),
            Some(60.0),
            Some(55.0),
            [F1Verdict::Green, F1Verdict::Purple, F1Verdict::Yellow],
        );
        let tl = F1Timeline::new(0.40, 0.55, F1SectorBarMode::Expand);
        let clock = F1RevealClock {
            elapsed: 0.15, // inside RollS1 (t < 20s)
            settled: false,
        };
        let f1_frame = clock.sample(&inputs, &tl, F1SectorBarMode::Expand);
        assert!(f1_frame.t < 20.0 && !f1_frame.finished && !f1_frame.final_locked);

        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        motion::sync_context_config(&ctx, false);
        let mut state = PerfCurveUiState::default();
        // Hover at x corresponding to t ~ 30s (middle of plot, unrevealed during RollS1)
        let hover_pos = Pos2::new(420.0, 150.0);
        let mut run_frame = |events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(820.0, 900.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        render_metrics(
                            ui,
                            UiLang::En,
                            &row,
                            &mut state,
                            MetricsContext {
                                perf_result: Some(&perf),
                                review: Some(&review),
                                f1_reveal: Some(&f1_frame),
                                ..Default::default()
                            },
                            &mut None,
                        );
                    });
                },
            )
        };
        let _ = run_frame(vec![egui::Event::PointerMoved(hover_pos)]);
        let out = run_frame(vec![egui::Event::PointerMoved(hover_pos)]);
        let texts: Vec<String> = out
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        let pending_count = texts.iter().filter(|t| t.as_str() == "Pending").count();
        assert_eq!(pending_count, 2, "S2 and S3 must stay Pending while S1 rolls: {texts:?}");
        assert!(texts.iter().any(|t| t.as_str() == "Rolling"));
        assert!(texts.iter().any(|t| t.contains("Not yet revealed")));
    }

    #[test]
    fn performance_pace_color_is_continuous_yellow_green_purple_gradient() {
        use crate::gui::score_sectors::{local_pace::LocalPacePoint, Pace};
        let mk = |cur: f64, pace: Pace, insufficient: Option<LocalPaceReason>| LocalPacePoint {
            sec: 10,
            win_start: 8,
            win_end: 13,
            current: Some(cur),
            mean: Some(100.0),
            margin: 5.0,
            prior_n: 5,
            pace: Some(pace),
            insufficient,
        };
        assert_eq!(performance_pace_color(&mk(100.0, Pace::Near, None)), palette::PACE_GREEN);
        assert_eq!(performance_pace_color(&mk(110.0, Pace::Above, None)), palette::RECORD_PURPLE);
        assert_eq!(performance_pace_color(&mk(125.0, Pace::Above, None)), palette::RECORD_PURPLE);
        assert_eq!(performance_pace_color(&mk(90.0, Pace::Below, None)), palette::PACE_YELLOW);
        assert_eq!(performance_pace_color(&mk(70.0, Pace::Below, None)), palette::PACE_YELLOW);
        let mid_above = performance_pace_color(&mk(105.0, Pace::Above, None));
        assert_ne!(mid_above, palette::PACE_GREEN);
        assert_ne!(mid_above, palette::RECORD_PURPLE);
        let mid_below = performance_pace_color(&mk(95.0, Pace::Below, None));
        assert_ne!(mid_below, palette::PACE_GREEN);
        assert_ne!(mid_below, palette::PACE_YELLOW);
        assert_eq!(
            performance_pace_color(&mk(105.0, Pace::Above, Some(LocalPaceReason::InsufficientHistory))),
            palette::TEXT_MUTED
        );
    }

    #[test]
    fn t7_p2_local_with_p0_pb_overlay_cache_invalidation_and_fallback_badge() {
        use crate::collector::perf_watcher::chart_clock::PerfChartBin;
        use crate::gui::official_detail::local_counts::{
            CountClockTier, CountSeriesSource, LocalCountContext, LocalFallbackReason,
        };
        use crate::gui::official_history::{
            compute_capabilities, official_stem_tag20, OfficialRunRecord, RunEvidence,
        };
        use crate::gui::replay_math::ReplaySequence;
        use crate::types::{
            count_sample_flags, AiCoachSessionReport, CountDeltaTuple, LocalClockEvidence,
            LocalCountSegment, LocalCountTimeline, LocalOpeningBaseline, SessionReplayData,
            COUNT_TIMELINE_SCHEMA_VERSION,
        };
        use std::sync::Arc;

        let tag = official_stem_tag20("t7 - Challenge - #1");
        let p = PathBuf::from(format!("scene_{tag}_100001.json"));
        let name = "T7Scenario";
        let mut samples = vec![CountDeltaTuple(0, 0, 0, count_sample_flags::SEGMENT_START)];
        let mut bins = Vec::new();
        let mut lf = 0u32;
        let mut lh = 0u32;
        for sec in 0..20u32 {
            let pf = 10 + (sec % 7) * 2;
            let ph = (pf * (5 + (sec % 4))) / 10;
            for k in 0..pf {
                let frac = k as f64 / (pf - 1) as f64;
                let t_local = (sec as f64 * 1000.0 + 5.0 + frac * 990.0).round() as u32;
                lf += 1;
                lh += u32::from((k + 1) * ph / pf > k * ph / pf);
                samples.push(CountDeltaTuple(t_local, lf, lh, count_sample_flags::COUNTER_CHANGE));
            }
            bins.push(PerfChartBin {
                start_s: sec as f64,
                end_s: (sec + 1) as f64,
                fired: pf,
                hits: ph,
                ..Default::default()
            });
        }
        samples.push(CountDeltaTuple(20_000, lf, lh, count_sample_flags::SEGMENT_END));
        let tl = LocalCountTimeline {
            schema_version: COUNT_TIMELINE_SCHEMA_VERSION,
            source_hz: 500,
            duration_ms: 20_000,
            is_beam_tracking: true,
            opening_baseline: LocalOpeningBaseline::default(),
            clock: LocalClockEvidence {
                session_start_utc_ms: 100_001_000,
                trim_head_ms: 0,
                kill_timestamps_ms: vec![],
                total_fired: lf,
                total_hit: lh,
                max_frame_dt_ms: 4,
            },
            segments: vec![LocalCountSegment {
                segment_id: 0,
                start_ms: 0,
                end_ms: 20_000,
                base_fired: 0,
                base_hit: 0,
                samples,
            }],
            held_spans: vec![],
            invalid_spans: vec![],
        };
        let evidence = RunEvidence {
            telemetry_path: Some(p.clone()),
            perf_path: Some("t7.perf".into()),
            csv_path: Some("t7.csv".into()),
            has_replay_sidecar: true,
            had_pause: false,
        };
        let row = HistoryRunRow {
            id: RunId::Telemetry(p.clone()),
            scenario_name: name.into(),
            scenario_key: crate::gui::data::normalize_scenario_key(name),
            epoch_ms: 100_001_000,
            date_label: String::new(),
            date_day: String::new(),
            score: 100.0,
            accuracy_pct: Some(70.0),
            kills_total: Some(0),
            avg_ttk_ms: None,
            duration_sec: Some(20.0),
            cm_per_360: None,
            is_empty_run: false,
            is_synthetic: false,
            badge: DisplaySourceBadge::Complete,
            capabilities: compute_capabilities(DisplaySourceBadge::Complete, &evidence),
            evidence,
            telemetry_index: Some(0),
        };
        let mut report = AiCoachSessionReport::default();
        report.session_meta.scenario_name = name.into();
        report.session_meta.timestamp_utc = "1970-01-02T03:46:41Z".into();
        report.session_meta.duration_sec = 20.0;
        report.session_meta.integrity_check.perf_file_matched = true;
        report.replay_file = Some(format!(
            "{}.replay.json",
            p.file_stem().unwrap().to_str().unwrap()
        ));
        let replay = ReplaySequence::build(&SessionReplayData {
            scenario_name: name.into(),
            session_start_utc_ms: 100_001_000,
            duration_ms: 20_000,
            count_timeline: Some(tl.clone()),
            ..Default::default()
        });
        let mut decoded = PerfDecodedRun::default();
        decoded.summary.perf_file_matched = true;
        decoded.summary.scenario_name = name.into();
        decoded.summary.official_score = 100.0;
        decoded.summary.official_shots_fired = lf;
        decoded.summary.official_shots_hit = lh;
        decoded.time_scale = 1.0;
        decoded.chart_clock.score_clock_ok = true;
        decoded.chart_clock.verified_end_s = Some(20.0);
        for b in &bins {
            decoded.timeline.push(crate::collector::perf_watcher::PerfSecondBucket {
                sec: b.start_s as u32,
                shots_fired: b.fired,
                shots_hit: b.hits,
                ..Default::default()
            });
        }
        decoded.chart_clock.bins = bins.into();

        let mut summary = decoded.summary.clone();
        summary.pauses = Some((0, 0.0));
        summary.official_kills = 0;
        summary.official_kills_verified = true;
        let record = OfficialRunRecord {
            verified_sectors: 0,
            score_trace: None,
            stem: "t7 - Challenge - #1".into(),
            stem_tag20: tag,
            scenario_name: name.into(),
            scenario_key: crate::gui::data::normalize_scenario_key(name),
            epoch_ms: 100_001_000,
            perf_path: Some("t7.perf".into()),
            csv_path: Some("t7.csv".into()),
            summary,
        };
        let pb_prior = pb::PriorAccuracy {
            points: Arc::new(counts::series(&decoded, Some(20.0))),
            source: "PB".into(),
            score: 120.0,
        };

        let egui_ctx = egui::Context::default();
        configure_visuals_and_fonts(&egui_ctx);
        let mut cached_p0 = None;
        let mut cached_p2 = None;
        let _ = egui_ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                // First render without replay context -> P0 OfficialPerf
                cached_p0 = Some(metric_model::cached(ui, &decoded, &row, None));
                // Async replay arrives -> cache invalidates immediately and switches to P2 LocalHighRes
                let lctx = LocalCountContext {
                    loaded_path: &p,
                    report: &report,
                    replay: &replay,
                    record: &record,
                };
                cached_p2 = Some(metric_model::cached(ui, &decoded, &row, Some(lctx)));
                assert!(std::sync::Arc::ptr_eq(cached_p2.as_ref().unwrap(),
                    &metric_model::cached(ui, &decoded, &row, Some(lctx))));
                metric_model::invalidate(ui.ctx());
                assert!(!std::sync::Arc::ptr_eq(cached_p2.as_ref().unwrap(),
                    &metric_model::cached(ui, &decoded, &row, Some(lctx))));
            });
        });
        let m0 = cached_p0.unwrap();
        let m2 = cached_p2.unwrap();
        assert!(matches!(m0.count_source, CountSeriesSource::OfficialPerf { fallback: None, .. }));
        assert!(matches!(
            m2.count_source,
            CountSeriesSource::LocalHighRes {
                tier: CountClockTier::CounterCorrelated,
                step_ms: 100,
                ..
            }
        ));

        // Hover overlay distinguishes local current run vs official PB
        let mut state = PerfCurveUiState::default();
        state.extra.prior_accuracy = true;
        state.extra.fire_rate = true;
        state.show_cumulative_acc = true;
        let refs = References {
            prior: Some(&pb_prior),
            view: None,
            local_counts: None,
        };
        let zh = metric_plot::hover(UiLang::Zh, &state, &m2, refs, 10.0).join("\n");
        let en = metric_plot::hover(UiLang::En, &state, &m2, refs, 10.0).join("\n");
        assert!(zh.contains("· 本地") && zh.contains("· 官方"), "{zh}");
        assert!(en.contains("· local") && en.contains("· official"), "{en}");

        // Fallback run with ledger mismatch reports concrete reason and renders fallback badge
        let mut bad_dec = decoded.clone();
        bad_dec.summary.official_shots_fired += 1;
        let lctx = LocalCountContext {
            loaded_path: &p,
            report: &report,
            replay: &replay,
            record: &record,
        };
        let m_fb = metric_model::Model::build(&bad_dec, &row, Some(lctx));
        assert!(matches!(
            m_fb.count_source,
            CountSeriesSource::OfficialPerf {
                fallback: Some(LocalFallbackReason::LedgerMismatch { .. }),
                ..
            }
        ));
        let out = egui_ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                metric_plot::source_note(ui, UiLang::Zh, &state, &m_fb, refs);
            });
        });
        let text: String = out
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(text.contains("已回退"), "{text}");
    }

    #[test]
    #[ignore = "Manual offline PNGs under target/qa_f1_reveal"]
    fn render_f1_reveal_visual_check() {
        use crate::gui::settings::{apply_accent_preset, AppSettings};

        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/qa_f1_reveal");
        let size = Vec2::new(1040.0, 660.0);
        for (name, rolling) in [
            ("f1_reveal_rolls2_zh.png", true),
            ("f1_reveal_settled_zh.png", false),
        ] {
            let ctx = egui::Context::default();
            apply_accent_preset(&AppSettings::default());
            configure_visuals_and_fonts(&ctx);
            let out = f1_visual_frame(&ctx, size, rolling);
            crate::gui::screenshot::render_to_png(&ctx, out, size, 1., palette::BG_ROOT, &dir.join(name)).unwrap();
        }
    }

    pub(crate) fn f1_visual_frame(ctx: &egui::Context, size: Vec2, rolling: bool) -> egui::FullOutput {
        use crate::gui::f1_reveal::{
            F1RevealClock, F1RevealInputs, F1RevealPhase, F1Timeline, F1Verdict, F1_WHITE,
        };
        use crate::gui::score_sectors::Pace;
        use crate::gui::settings::F1SectorBarMode;

        let mut review = sample_score_review();
        review.prior = 46;
        review.all_purple = false;
        review.overall_pb = None;
        review.actual = 810.0;
        review.prior_pb_splits = [Some(280.0), Some(560.0), Some(876.2)];
        review.sectors[0].current = 245.0;
        review.sectors[0].best = 300.0;
        review.sectors[0].mean = Some(251.54);
        review.sectors[0].is_pb = false;
        review.sectors[0].pace = Some(Pace::Near);
        review.sectors[1].current = 270.0;
        review.sectors[1].best = 310.0;
        review.sectors[1].mean = Some(265.0);
        review.sectors[1].is_pb = false;
        review.sectors[1].pace = Some(Pace::Above);
        review.sectors[2].current = 295.0;
        review.sectors[2].best = 303.4;
        review.sectors[2].mean = Some(270.0);
        review.sectors[2].is_pb = true;
        review.sectors[2].pace = Some(Pace::Above);
        review.local_pace = (0..60)
            .map(|s| {
                let win_end = (s + 2).min(60);
                crate::gui::score_sectors::local_pace::LocalPacePoint {
                    sec: s,
                    win_start: s,
                    win_end,
                    current: Some(24.0),
                    mean: Some(25.0),
                    margin: 1.5,
                    prior_n: 46,
                    pace: Some(match s % 5 {
                        0 => Pace::Above,
                        1 | 2 => Pace::Near,
                        _ => Pace::Below,
                    }),
                    insufficient: None,
                }
            })
            .collect();

        let perf = Ok(decoded_with(
            (0..60).map(|s| bucket(s, if s % 2 == 0 { 14 } else { 13 }, 2, 1, 1.0)).collect(),
            60.0,
            1.0,
        ));
        let row = mk_row(
            RunId::Telemetry("f1_visual_check.json".into()),
            "1wall 6targets small",
            5000,
            810.0,
            DisplaySourceBadge::OfficialPerf,
        );
        let inputs = F1RevealInputs {
            duration_sec: 60.0,
            sector_ends_sec: [20.0, 40.0, 60.0],
            sector_cum_scores: [Some(245.0), Some(515.0), Some(810.0)],
            pb_cum_scores: [Some(280.0), Some(560.0), Some(876.2)],
            verdicts: [F1Verdict::Green, F1Verdict::Purple, F1Verdict::Purple],
        };
        let tl = F1Timeline::new(0.32, 0.42, F1SectorBarMode::Expand);
        let clock = if rolling {
            F1RevealClock {
                elapsed: tl.s2_roll_start + tl.safe_roll * 0.55,
                settled: false,
            }
        } else {
            F1RevealClock::default()
        };
        let f1_frame = clock.sample(&inputs, &tl, F1SectorBarMode::Expand);
        if rolling {
            assert_eq!(f1_frame.phase, F1RevealPhase::RollS2);
            assert_eq!(f1_frame.sectors[1].color, F1_WHITE);
            assert_eq!(f1_frame.theory_bar_color, F1_WHITE);
        }
        let f1_meta = F1CardMeta {
            rank: Some(4),
            rank_total: Some(47),
            scenario_name: "1wall 6targets small",
            duration_sec: Some(60.0),
            pb_score: Some(876.2),
            score_known: true,
            can_replay: true,
        };
        motion::sync_context_config(ctx, false);
        let mut state = PerfCurveUiState::default();
        ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        }, |ctx| {
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::none()
                        .fill(palette::BG_ROOT)
                        .inner_margin(egui::Margin::symmetric(16.0, 14.0)),
                )
                .show(ctx, |ui| {
                    ui.allocate_ui(Vec2::new(340.0, 140.0), |ui| {
                        let _ = paint_f1_broadcast_card(ui, UiLang::Zh, &f1_meta, &f1_frame, false);
                    });
                    ui.add_space(12.0);
                    render_metrics(
                        ui,
                        UiLang::Zh,
                        &row,
                        &mut state,
                        MetricsContext {
                            perf_result: Some(&perf),
                            review: Some(&review),
                            f1_reveal: Some(&f1_frame),
                            ..Default::default()
                        },
                        &mut None,
                    );
                });
        })
    }

}

#[cfg(test)]
pub(crate) use tests::f1_visual_frame;

#[cfg(test)]
mod count_corpus_tests;
