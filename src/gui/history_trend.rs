//! 历史记录页「同项目多局趋势」画布（任务包 B3a 精修版）。
//!
//! 契约（与派工单包 B3a 一一对应）：
//! - **只读消费** `&[HistoryRunRow]` 与 `&DualPbSummary`：本模块不重新去重、不读磁盘、
//!   不计算第二套 PB，所有选局动作统一经 `HistoryShellAction::SelectRun(RunId)` 回传宿主。
//! - 实心圆 `●` = `Complete`；空心环 `○` = `OfficialPerf` / `OfficialCsv`；
//!   缺帧局与仅回填局用空心菱形（琥珀 / 紫）诚实区分，绝不被画成官方局。
//! - 金色虚线参考线（全历史 PB）与次级虚线（完整 PB）**只在「分数」指标轴绘制**。
//! - 缺值样本一律**断线跳过**，绝不补零画假点。
//!
//! 说明：本文件由 `src/gui/history_shell.rs` 以 `#[path]` 子模块方式挂载，
//! 因而无需改动 `src/gui/mod.rs`（派工单 B3a 的文件白名单只含本文件与 `history_shell.rs`）。

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Layout, Mesh, Pos2, Rect, RichText, Rounding, Sense,
    Stroke, Vec2,
};

use super::{HistoryShellAction, HistoryShellState, HistoryTrendMetric};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::official_history::{DisplaySourceBadge, DualPbSummary, HistoryRunRow};
use crate::gui::theme::{palette, semibold_font, type_scale, RichTextExt};
use crate::gui::widgets::{draw_dashed_line, show_card};

/// 趋势图最多绘制的局数（超出只保留最近 60 局，避免 60 个节点以上挤成一片）。
const MAX_TREND_POINTS: usize = 60;
/// 趋势画布固定高度（含 X 轴日期标签行）。
const CANVAS_HEIGHT: f32 = 176.0;
/// 节点命中半径（pt）：比视觉半径大，便于点击与悬停。
const HIT_RADIUS: f32 = 12.0;
/// 左侧 Y 轴刻度栏宽度。
const Y_AXIS_WIDTH: f32 = 44.0;
/// 底部 X 轴日期标签行高度。
const X_AXIS_HEIGHT: f32 = 18.0;

/// PB 参考线语义（仅用于分数轴）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PbLineKind {
    /// 含官方历史的全历史 PB（金色虚线）
    AllHistory,
    /// 仅完整 3D 遥测采集的 PB（次级虚线）
    Complete,
}

// ---------------------------------------------------------------------------
// 纯函数层（无 `Ui` 依赖，全部可单测）
// ---------------------------------------------------------------------------

/// 过滤出「同项目 + 当前口径」的对局序列，按时间升序并只保留最近 `MAX_TREND_POINTS` 局。
pub(crate) fn trend_series<'a>(
    rows: &'a [HistoryRunRow],
    scenario_key: &str,
    include_official: bool,
) -> Vec<&'a HistoryRunRow> {
    let mut series: Vec<&HistoryRunRow> = rows
        .iter()
        .filter(|r| r.scenario_key == scenario_key && !r.is_empty_run)
        .filter(|r| include_official || r.badge.is_complete())
        .collect();
    series.sort_by(|a, b| a.epoch_ms.cmp(&b.epoch_ms).then_with(|| a.id.cmp(&b.id)));
    if series.len() > MAX_TREND_POINTS {
        let overflow = series.len() - MAX_TREND_POINTS;
        series.drain(0..overflow);
    }
    series
}

/// 取某局在当前指标轴上的数值；`None` 表示该局在此指标上**缺值**（必须断线，不得补零）。
pub(crate) fn metric_value(row: &HistoryRunRow, metric: HistoryTrendMetric) -> Option<f32> {
    match metric {
        HistoryTrendMetric::Score => {
            (row.score.is_finite() && !row.is_empty_run).then_some(row.score)
        }
        HistoryTrendMetric::Accuracy => row.accuracy_pct.filter(|v| v.is_finite()),
        HistoryTrendMetric::Ttk => row.avg_ttk_ms.filter(|v| v.is_finite() && *v > 0.0),
    }
}

/// 把升序样本下标切成「连续区段」（闭区间）；缺值处自然断线，绝不跨缺值连直线。
pub(crate) fn contiguous_segments(indices: &[usize]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut iter = indices.iter().copied();
    let Some(first) = iter.next() else {
        return out;
    };
    let mut start = first;
    let mut prev = first;
    for idx in iter {
        if idx == prev.saturating_add(1) {
            prev = idx;
            continue;
        }
        out.push((start, prev));
        start = idx;
        prev = idx;
    }
    out.push((start, prev));
    out
}

/// 分数轴上的 PB 参考线：全历史 PB（金色）+ 完整 PB（次级）。
///
/// 非分数轴一律返回空表；两条参考线数值相同（同一局既是全历史 PB 也是完整 PB）时只画一条，
/// 避免两条虚线重叠成一条「加粗假线」。
pub(crate) fn pb_reference_values(
    metric: HistoryTrendMetric,
    dual_pb: &DualPbSummary,
) -> Vec<(PbLineKind, f32)> {
    if metric != HistoryTrendMetric::Score {
        return Vec::new();
    }
    let all = dual_pb
        .all_history_pb
        .as_ref()
        .map(|p| p.score)
        .filter(|v| v.is_finite());
    let complete = dual_pb
        .complete_pb
        .as_ref()
        .map(|p| p.score)
        .filter(|v| v.is_finite());

    let mut out: Vec<(PbLineKind, f32)> = Vec::new();
    if let Some(v) = all {
        out.push((PbLineKind::AllHistory, v));
    }
    if let Some(v) = complete {
        if all.is_none_or(|a| (a - v).abs() > 0.05) {
            out.push((PbLineKind::Complete, v));
        }
    }
    out
}

/// 计算 Y 轴上下界：把样本值与参考线纳入同一口径并留出 14% 外扩，单值序列也不会退化成零高。
pub(crate) fn axis_bounds(values: &[f32], extra: &[f32]) -> (f32, f32) {
    let mut min_v = f32::INFINITY;
    let mut max_v = f32::NEG_INFINITY;
    for v in values.iter().chain(extra.iter()) {
        if !v.is_finite() {
            continue;
        }
        min_v = min_v.min(*v);
        max_v = max_v.max(*v);
    }
    if !min_v.is_finite() || !max_v.is_finite() {
        return (0.0, 1.0);
    }
    let span = max_v - min_v;
    if span.abs() < 1e-3 {
        let pad = max_v.abs().max(1.0) * 0.08;
        return (min_v - pad, max_v + pad);
    }
    let pad = span * 0.14;
    (min_v - pad, max_v + pad)
}

/// 生成「整数感」的 Y 轴刻度（1 / 2 / 2.5 / 5 × 10^k），避免出现 `96 / 114 / 132` 这类读不出的轴标。
///
/// 刻度值严格落在 `[lo, hi]` 内；区间过窄或非有限时返回空表，由调用方回退三等分。
pub(crate) fn nice_ticks(lo: f32, hi: f32) -> Vec<f32> {
    if !lo.is_finite() || !hi.is_finite() || hi <= lo {
        return Vec::new();
    }
    let span = hi - lo;
    // 目标步长同时受「4 等分」与「量值 2%」约束：后者防止极窄区间把同一读数刷成多条网格线
    let target = (span / 4.0).max(lo.abs().max(hi.abs()) * 0.02);
    if !target.is_finite() || target <= 0.0 {
        return Vec::new();
    }
    let mut step = 0.0_f32;
    'decade: for decade in -9..=9 {
        let magnitude = 10f32.powi(decade);
        for k in [1.0_f32, 2.0, 2.5, 5.0, 10.0] {
            let cand = k * magnitude;
            if cand >= target {
                step = cand;
                break 'decade;
            }
        }
    }
    if step <= 0.0 {
        return Vec::new();
    }

    let mut out: Vec<f32> = Vec::new();
    let first = (lo / step).ceil() * step;
    let mut v = first;
    // 上限保护：极端区间下最多 12 条网格线
    while v <= hi + step * 1e-3 && out.len() < 12 {
        // 消除浮点累计误差（如 0.30000001），保证刻度文案干净
        out.push((v / step).round() * step);
        v += step;
    }
    out
}

/// 指标数值的展示文本（悬停卡 / 图例统一口径）。
pub(crate) fn format_metric_value(metric: HistoryTrendMetric, v: f32) -> String {
    match metric {
        HistoryTrendMetric::Score => format!("{:.1}", v),
        HistoryTrendMetric::Accuracy => format!("{:.1}%", v),
        HistoryTrendMetric::Ttk => format!("{:.0} ms", v),
    }
}

/// Y 轴刻度文本（比悬停卡更紧凑）。
pub(crate) fn format_axis_tick(metric: HistoryTrendMetric, v: f32) -> String {
    match metric {
        HistoryTrendMetric::Score => format!("{:.0}", v),
        HistoryTrendMetric::Accuracy => format!("{:.0}%", v),
        HistoryTrendMetric::Ttk => format!("{:.0}", v),
    }
}

/// 最近节点命中：只在 `radius` 内取距离最小的节点，返回其在 `nodes` 中的下标。
pub(crate) fn nearest_node(pointer: Pos2, nodes: &[Pos2], radius: f32) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (i, p) in nodes.iter().enumerate() {
        let d = (*p - pointer).length();
        if d > radius {
            continue;
        }
        if best.is_none_or(|(_, bd)| d < bd) {
            best = Some((i, d));
        }
    }
    best.map(|(i, _)| i)
}

/// 点击 → 选局意图；未命中任何节点时返回 `None`（绝不误选别的局）。
pub(crate) fn resolve_click_action(
    clicked: bool,
    hovered: Option<usize>,
    series: &[&HistoryRunRow],
) -> Option<HistoryShellAction> {
    if !clicked {
        return None;
    }
    let row = series.get(hovered?)?;
    Some(HistoryShellAction::SelectRun(row.id.clone()))
}

/// Catmull-Rom 样条插值：在锚点之间生成平滑曲线点列并把纵坐标夹紧在绘图区内。
///
/// 与概览页 `pages::catmull_rom_smooth_points` 语义一致，但此处需按「连续区段」独立平滑，
/// 故在本模块内自带一份实现（派工单 B3a 不允许改动 `pages.rs`）。
fn smooth_polyline(anchors: &[Pos2], steps_per_seg: usize, min_y: f32, max_y: f32) -> Vec<Pos2> {
    if anchors.len() < 3 {
        return anchors.to_vec();
    }
    let steps = steps_per_seg.max(1);
    let mut smooth: Vec<Pos2> = Vec::with_capacity((anchors.len() - 1) * (steps + 1));
    for i in 0..anchors.len() - 1 {
        let p0 = if i == 0 { anchors[0] } else { anchors[i - 1] };
        let p1 = anchors[i];
        let p2 = anchors[i + 1];
        let p3 = if i + 2 >= anchors.len() {
            anchors[anchors.len() - 1]
        } else {
            anchors[i + 2]
        };
        let start_step = if i == 0 { 0 } else { 1 };
        for step in start_step..=steps {
            let t = step as f32 / steps as f32;
            let t2 = t * t;
            let t3 = t2 * t;
            let x = 0.5
                * ((2.0 * p1.x)
                    + (-p0.x + p2.x) * t
                    + (2.0 * p0.x - 5.0 * p1.x + 4.0 * p2.x - p3.x) * t2
                    + (-p0.x + 3.0 * p1.x - 3.0 * p2.x + p3.x) * t3);
            let y = 0.5
                * ((2.0 * p1.y)
                    + (-p0.y + p2.y) * t
                    + (2.0 * p0.y - 5.0 * p1.y + 4.0 * p2.y - p3.y) * t2
                    + (-p0.y + 3.0 * p1.y - 3.0 * p2.y + p3.y) * t3);
            smooth.push(Pos2::new(x, y.clamp(min_y, max_y)));
        }
    }
    smooth
}

// ---------------------------------------------------------------------------
// 渲染层
// ---------------------------------------------------------------------------

/// 渲染左主画布上半区的多局趋势卡片（标题 + 图例 + 统计摘要 + 精修画布）。
pub(crate) fn render_trend_strip(
    ui: &mut egui::Ui,
    lang: UiLang,
    rows: &[HistoryRunRow],
    scenario_key: &str,
    dual_pb: &DualPbSummary,
    state: &HistoryShellState,
    action_out: &mut Option<HistoryShellAction>,
) {
    let series = trend_series(rows, scenario_key, state.trend_include_official);
    show_card(ui, |ui| {
        render_header(ui, lang, &series, state, action_out);
        if state.bottom_expanded {
            return;
        }
        ui.add_space(6.0);
        render_canvas(ui, lang, &series, dual_pb, state, action_out);
    });
}

/// 卡片头部：标题、诚实来源图例、统计摘要与「展开下半屏」开关。
fn render_header(
    ui: &mut egui::Ui,
    lang: UiLang,
    series: &[&HistoryRunRow],
    state: &HistoryShellState,
    action_out: &mut Option<HistoryShellAction>,
) {
    let metric = state.trend_metric;
    let plottable: Vec<f32> = series
        .iter()
        .filter_map(|r| metric_value(r, metric))
        .collect();
    let missing = series.len().saturating_sub(plottable.len());
    let has_partial = series
        .iter()
        .any(|r| r.badge == DisplaySourceBadge::IncompleteTelemetry);
    let has_backfill = series
        .iter()
        .any(|r| r.badge == DisplaySourceBadge::RawInputBackfill);

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
        ui.label(
            RichText::new(tr(lang, "同项目近期趋势", "Scenario Trend"))
                .size(type_scale::SECTION_TITLE)
                .bold()
                .color(palette::TEXT_PRIMARY),
        );
        legend_item(ui, "●", palette::accent(), tr(lang, "完整采集", "Complete"));
        legend_item(
            ui,
            "○",
            palette::TEXT_SECONDARY,
            tr(lang, "官方历史", "Official"),
        );
        if has_partial {
            legend_item(ui, "◆", palette::AMBER, tr(lang, "缺帧", "Partial"));
        }
        if has_backfill {
            legend_item(ui, "◆", palette::VIOLET, tr(lang, "仅回填", "Backfill"));
        }
        if !plottable.is_empty() {
            let mean = plottable.iter().sum::<f32>() / plottable.len() as f32;
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "{} {}  ·  {} {}",
                        tr(lang, "均值", "Avg"),
                        format_metric_value(metric, mean),
                        plottable.len(),
                        tr(lang, "局可绘", "plotted"),
                    ))
                    .size(type_scale::FOOTNOTE)
                    .color(palette::TEXT_MUTED),
                )
                .extend(),
            );
        }
        if missing > 0 {
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "{} {}",
                        missing,
                        tr(
                            lang,
                            "局缺该指标（断线不补零）",
                            "runs lack this metric (line breaks)"
                        )
                    ))
                    .size(type_scale::FOOTNOTE)
                    .color(palette::AMBER),
                )
                .extend(),
            );
        }
        let toggle_lbl = if state.bottom_expanded {
            tr(lang, "恢复双图视图", "Restore Split")
        } else {
            tr(lang, "展开下半屏", "Expand Detail")
        };
        let toggle = if ui.available_size_before_wrap().x >= 110.0 {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.small_button(toggle_lbl)
            })
            .inner
        } else {
            ui.small_button(toggle_lbl)
        };
        if toggle.clicked() {
            *action_out = Some(HistoryShellAction::ToggleBottomExpanded);
        }
    });
}

/// 单条图例：彩色字形 + 灰色说明（比一整串彩色文本更易扫读）。
fn legend_item(ui: &mut egui::Ui, glyph: &str, color: Color32, text: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        ui.label(RichText::new(glyph).size(type_scale::CAPTION).color(color));
        ui.label(
            RichText::new(text)
                .size(type_scale::FOOTNOTE)
                .color(palette::TEXT_MUTED),
        );
    });
}

/// 精修画布：网格 + 刻度 + PB 参考线 + 渐变面积 + 平滑折线 + 节点 + 悬停卡 + 点击选局。
fn render_canvas(
    ui: &mut egui::Ui,
    lang: UiLang,
    series: &[&HistoryRunRow],
    dual_pb: &DualPbSummary,
    state: &HistoryShellState,
    action_out: &mut Option<HistoryShellAction>,
) {
    let metric = state.trend_metric;
    let width = ui.available_width().max(220.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, CANVAS_HEIGHT), Sense::click());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, Rounding::same(10.0), palette::BG_CANVAS);
    painter.rect_stroke(
        rect,
        Rounding::same(10.0),
        Stroke::new(1.0, palette::BORDER),
    );

    let plot = Rect::from_min_max(
        Pos2::new(rect.left() + Y_AXIS_WIDTH, rect.top() + 12.0),
        Pos2::new(rect.right() - 12.0, rect.bottom() - X_AXIS_HEIGHT),
    );
    if plot.width() < 40.0 || plot.height() < 40.0 {
        return;
    }

    let samples: Vec<(usize, f32)> = series
        .iter()
        .enumerate()
        .filter_map(|(i, r)| metric_value(r, metric).map(|v| (i, v)))
        .collect();

    if samples.is_empty() {
        painter.text(
            plot.center() - Vec2::new(0.0, 8.0),
            Align2::CENTER_CENTER,
            tr(
                lang,
                "当前口径下暂无可绘制的趋势点",
                "No plottable trend points in current filter",
            ),
            FontId::proportional(12.0),
            palette::TEXT_MUTED,
        );
        painter.text(
            plot.center() + Vec2::new(0.0, 10.0),
            Align2::CENTER_CENTER,
            tr(
                lang,
                "可切换指标或放宽「趋势含官方历史」口径",
                "Switch metric or widen the trend scope",
            ),
            FontId::proportional(10.0),
            palette::TEXT_MUTED,
        );
        return;
    }

    let pb_lines = pb_reference_values(metric, dual_pb);
    let values: Vec<f32> = samples.iter().map(|(_, v)| *v).collect();
    let extra: Vec<f32> = pb_lines.iter().map(|(_, v)| *v).collect();
    let (y_min, y_max) = axis_bounds(&values, &extra);
    let span = (y_max - y_min).max(1e-4);

    let n = series.len().max(1);
    let x_of = |idx: usize| -> f32 {
        if n <= 1 {
            plot.center().x
        } else {
            plot.left() + (idx as f32 / (n - 1) as f32) * plot.width()
        }
    };
    let y_of =
        |v: f32| -> f32 { plot.bottom() - ((v - y_min) / span).clamp(0.0, 1.0) * plot.height() };

    // ---- 网格与 Y 轴刻度（整数刻度：1 / 2 / 2.5 / 5 × 10^k） --------------
    let ticks = nice_ticks(y_min, y_max);
    if ticks.is_empty() {
        // 防御：极端范围内退化为三等分，仍保证有网格可读
        for frac in [0.0_f32, 0.5, 1.0] {
            let y = plot.bottom() - frac * plot.height();
            let val = y_min + frac * span;
            painter.line_segment(
                [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
                Stroke::new(1.0, palette::GRID_LINE),
            );
            painter.text(
                Pos2::new(plot.left() - 6.0, y),
                Align2::RIGHT_CENTER,
                format_axis_tick(metric, val),
                FontId::proportional(9.5),
                palette::TEXT_MUTED,
            );
        }
    }
    for tick in &ticks {
        let y = y_of(*tick);
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0, palette::GRID_LINE),
        );
        painter.text(
            Pos2::new(plot.left() - 6.0, y),
            Align2::RIGHT_CENTER,
            format_axis_tick(metric, *tick),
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

    // ---- X 轴刻度（最多 4 个日期锚点 + 淡竖线） ---------------------------
    let mut x_ticks: Vec<usize> = Vec::new();
    if n == 1 {
        x_ticks.push(0);
    } else {
        for frac in [0.0_f32, 1.0 / 3.0, 2.0 / 3.0, 1.0] {
            let idx = ((frac * (n - 1) as f32).round() as usize).min(n - 1);
            if x_ticks.last() != Some(&idx) {
                x_ticks.push(idx);
            }
        }
    }
    let last_x_tick = x_ticks.len().saturating_sub(1);
    for (pos, idx) in x_ticks.iter().copied().enumerate() {
        let x = x_of(idx);
        painter.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1.0, palette::GRID_LINE),
        );
        // 首/末锚点贴边对齐，中间锚点居中，避免两端日期被画布圆角切掉
        let (anchor, text_x) = if x_ticks.len() == 1 {
            (Align2::CENTER_TOP, x)
        } else if pos == 0 {
            (Align2::LEFT_TOP, plot.left())
        } else if pos == last_x_tick {
            (Align2::RIGHT_TOP, plot.right())
        } else {
            (Align2::CENTER_TOP, x)
        };
        painter.text(
            Pos2::new(text_x, plot.bottom() + 3.0),
            anchor,
            series[idx].date_label.as_str(),
            FontId::proportional(9.0),
            palette::TEXT_MUTED,
        );
    }

    // ---- PB 参考线（仅分数轴；标签贴左内侧并加柔和底片防压字） ------------
    let mut all_history_label_top: Option<f32> = None;
    for (kind, value) in &pb_lines {
        let y = y_of(*value);
        let (color, dash, gap, width, label) = match kind {
            PbLineKind::AllHistory => (
                palette::GOLD,
                6.0,
                4.0,
                1.2,
                format!(
                    "{} {}",
                    tr(lang, "全历史 PB", "All-Time PB"),
                    format_metric_value(metric, *value)
                ),
            ),
            PbLineKind::Complete => (
                palette::TEXT_SECONDARY,
                3.0,
                4.0,
                1.0,
                format!(
                    "{} {}",
                    tr(lang, "完整 PB", "Complete PB"),
                    format_metric_value(metric, *value)
                ),
            ),
        };
        draw_dashed_line(
            &painter,
            Pos2::new(plot.left(), y),
            Pos2::new(plot.right(), y),
            Stroke::new(width, color),
            dash,
            gap,
        );

        let galley = painter.layout_no_wrap(label, FontId::proportional(9.5), color);
        let chip = Vec2::new(galley.size().x + 8.0, galley.size().y + 2.0);
        // 默认压在线上方；贴顶时翻到线下；与另一条标签过近则错开一行
        let mut top = y - chip.y - 2.0;
        if top < plot.top() + 1.0 {
            top = y + 2.0;
        }
        if let Some(prev_top) = all_history_label_top {
            if (top - prev_top).abs() < chip.y - 1.0 {
                top = prev_top + chip.y;
            }
        }
        let top = top.clamp(plot.top() + 1.0, plot.bottom() - chip.y - 1.0);
        if *kind == PbLineKind::AllHistory {
            all_history_label_top = Some(top);
        }
        let chip_rect = Rect::from_min_size(Pos2::new(plot.left() + 5.0, top), chip);
        painter.rect_filled(
            chip_rect,
            Rounding::same(4.0),
            palette::tint(palette::BG_CANVAS, 214),
        );
        painter.galley(
            Pos2::new(chip_rect.left() + 4.0, chip_rect.top() + 1.0),
            galley,
            color,
        );
    }

    // ---- 节点坐标 --------------------------------------------------------
    let mut pos_of: Vec<Option<Pos2>> = vec![None; n];
    let mut nodes: Vec<Pos2> = Vec::with_capacity(samples.len());
    for (idx, val) in &samples {
        let p = Pos2::new(x_of(*idx), y_of(*val));
        pos_of[*idx] = Some(p);
        nodes.push(p);
    }

    // ---- 渐变面积 + 平滑折线（按连续区段绘制，缺值处断线） ----------------
    let indices: Vec<usize> = samples.iter().map(|(i, _)| *i).collect();
    for (start, end) in contiguous_segments(&indices) {
        let seg: Vec<Pos2> = (start..=end).filter_map(|i| pos_of[i]).collect();
        if seg.len() < 2 {
            continue;
        }
        // 面积渐变：折线处偏实、基线处近乎透明（走 palette::tint 的 gamma 空间预乘）
        let top_color = palette::tint(palette::accent(), 56);
        let bottom_color = palette::tint(palette::accent(), 4);
        let mut mesh = Mesh::default();
        let mut strip: Vec<(u32, u32)> = Vec::with_capacity(seg.len());
        for p in &seg {
            // `Mesh::colored_vertex` 返回 `()`，索引需自行按当前顶点数计算
            let top = mesh.vertices.len() as u32;
            mesh.colored_vertex(*p, top_color);
            let bottom = mesh.vertices.len() as u32;
            mesh.colored_vertex(Pos2::new(p.x, plot.bottom()), bottom_color);
            strip.push((top, bottom));
        }
        for pair in strip.windows(2) {
            let (t0, b0) = pair[0];
            let (t1, b1) = pair[1];
            mesh.add_triangle(t0, b0, t1);
            mesh.add_triangle(b0, b1, t1);
        }
        painter.add(egui::Shape::mesh(mesh));

        let line = smooth_polyline(&seg, 6, plot.top(), plot.bottom());
        painter.add(egui::Shape::line(line, Stroke::new(2.0, palette::accent())));
    }

    // ---- 悬停命中 --------------------------------------------------------
    let pointer = resp.hover_pos().filter(|p| plot.expand(6.0).contains(*p));
    let hovered = pointer.and_then(|p| nearest_node(p, &nodes, HIT_RADIUS));

    // ---- 节点 ------------------------------------------------------------
    for (i, (idx, _)) in samples.iter().enumerate() {
        let row = series[*idx];
        let pos = nodes[i];
        let is_selected = state.selected_run_id.as_ref() == Some(&row.id);
        let is_hovered = hovered == Some(i);
        let radius = if is_selected {
            5.2
        } else if is_hovered {
            4.8
        } else {
            3.6
        };
        paint_node(&painter, pos, radius, row.badge);
        if is_hovered || is_selected {
            painter.circle_stroke(pos, radius + 3.0, Stroke::new(1.4, palette::TEXT_PRIMARY));
        }
    }

    // ---- 悬停：竖参考线 + 信息卡（时间/来源/分数/命中率/TTK） -------------
    if let Some(i) = hovered {
        let pos = nodes[i];
        let row = series[samples[i].0];
        let val = samples[i].1;
        draw_dashed_line(
            &painter,
            Pos2::new(pos.x, plot.top()),
            Pos2::new(pos.x, plot.bottom()),
            Stroke::new(1.0, palette::tint(palette::accent(), 90)),
            3.0,
            3.0,
        );
        paint_hover_card(&painter, rect, pos, row, metric, val, lang);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    if let Some(action) = resolve_click_action(resp.clicked(), hovered, series) {
        *action_out = Some(action);
    }
}

/// 按来源语义绘制节点：`●` 完整采集、`○` 官方、`◆` 缺帧 / 仅回填（诚实区分）。
fn paint_node(painter: &egui::Painter, pos: Pos2, radius: f32, badge: DisplaySourceBadge) {
    match badge {
        DisplaySourceBadge::Complete => {
            painter.circle_filled(pos, radius, palette::accent());
        }
        DisplaySourceBadge::OfficialPerf | DisplaySourceBadge::OfficialCsv => {
            painter.circle_filled(pos, radius, palette::BG_CANVAS);
            painter.circle_stroke(pos, radius, Stroke::new(1.6, palette::TEXT_SECONDARY));
        }
        DisplaySourceBadge::IncompleteTelemetry | DisplaySourceBadge::RawInputBackfill => {
            let color = if badge == DisplaySourceBadge::IncompleteTelemetry {
                palette::AMBER
            } else {
                palette::VIOLET
            };
            let r = radius + 0.6;
            let diamond = [
                Pos2::new(pos.x, pos.y - r),
                Pos2::new(pos.x + r, pos.y),
                Pos2::new(pos.x, pos.y + r),
                Pos2::new(pos.x - r, pos.y),
            ];
            painter.add(egui::Shape::convex_polygon(
                diamond.to_vec(),
                palette::BG_CANVAS,
                Stroke::new(1.4, color),
            ));
        }
    }
}

/// 悬停信息卡：固定画布内浮动，包含时间、来源、分数、命中率、TTK 与当前指标值。
fn paint_hover_card(
    painter: &egui::Painter,
    bounds: Rect,
    node: Pos2,
    row: &HistoryRunRow,
    metric: HistoryTrendMetric,
    value: f32,
    lang: UiLang,
) {
    let title_font = semibold_font(painter.ctx(), 10.5);
    let body_font = FontId::proportional(10.5);

    let line1 = format!("{}  ·  {}", row.date_label, source_title(row.badge, lang));
    let acc = row
        .accuracy_pct
        .map(|v| format!("{:.1}%", v))
        .unwrap_or_else(|| "—".to_string());
    let line2 = format!(
        "{} {:.1}  ·  {} {}",
        tr(lang, "分数", "Score"),
        row.score,
        tr(lang, "命中率", "Acc"),
        acc
    );
    let ttk = row
        .avg_ttk_ms
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(|v| format!("{:.0} ms", v))
        .unwrap_or_else(|| tr(lang, "缺值", "n/a").to_string());
    let line3 = format!("{} {}", tr(lang, "TTK", "TTK"), ttk);
    let line4 = format!(
        "{} {}",
        tr(lang, "当前指标", "Metric"),
        format_metric_value(metric, value)
    );

    let g1 = painter.layout_no_wrap(line1, title_font, palette::TEXT_PRIMARY);
    let g2 = painter.layout_no_wrap(line2, body_font.clone(), palette::TEXT_SECONDARY);
    let g3 = painter.layout_no_wrap(line3, body_font.clone(), palette::TEXT_SECONDARY);
    let g4 = painter.layout_no_wrap(line4, body_font, palette::accent());

    let pad_x = 9.0;
    let pad_y = 7.0;
    let gap = 2.0;
    let text_w = g1
        .size()
        .x
        .max(g2.size().x)
        .max(g3.size().x)
        .max(g4.size().x);
    let box_w = text_w + pad_x * 2.0;
    let box_h = g1.size().y + g2.size().y + g3.size().y + g4.size().y + gap * 3.0 + pad_y * 2.0;

    // 优先放在节点右侧；右侧越界则翻到左侧，再不行就在画布内夹紧
    let mut x0 = node.x + 14.0;
    if x0 + box_w > bounds.right() - 6.0 {
        x0 = node.x - 14.0 - box_w;
    }
    let x0 = x0.clamp(
        bounds.left() + 6.0,
        (bounds.right() - 6.0 - box_w).max(bounds.left() + 6.0),
    );
    let y0 = (node.y - box_h * 0.5).clamp(
        bounds.top() + 6.0,
        (bounds.bottom() - 6.0 - box_h).max(bounds.top() + 6.0),
    );

    let card = Rect::from_min_size(Pos2::new(x0, y0), Vec2::new(box_w, box_h));
    painter.rect_filled(card, Rounding::same(8.0), palette::BG_CARD_ALT);
    painter.rect_stroke(
        card,
        Rounding::same(8.0),
        Stroke::new(1.0, palette::tint(palette::accent(), 120)),
    );
    // 节点到信息卡的短引导线
    let anchor_x = if x0 > node.x {
        card.left()
    } else {
        card.right()
    };
    painter.line_segment(
        [Pos2::new(node.x, node.y), Pos2::new(anchor_x, node.y)],
        Stroke::new(1.0, palette::tint(palette::accent(), 80)),
    );

    let mut y = y0 + pad_y;
    for g in [g1, g2, g3, g4] {
        let h = g.size().y;
        painter.galley(Pos2::new(x0 + pad_x, y), g, palette::TEXT_PRIMARY);
        y += h + gap;
    }
}

/// 悬停卡的来源标题：比 `short_label` 更具体（`.perf` 有逐秒事件、`Stats.csv` 只有汇总）。
fn source_title(badge: DisplaySourceBadge, lang: UiLang) -> &'static str {
    match badge {
        DisplaySourceBadge::Complete => tr(lang, "完整 3D 遥测", "Full 3D telemetry"),
        DisplaySourceBadge::IncompleteTelemetry => tr(lang, "遥测（缺帧）", "Telemetry (partial)"),
        DisplaySourceBadge::RawInputBackfill => tr(lang, "仅 RawInput 回填", "RawInput backfill"),
        DisplaySourceBadge::OfficialPerf => tr(lang, "官方 .perf", "Official .perf"),
        DisplaySourceBadge::OfficialCsv => tr(lang, "官方 Stats.csv", "Official Stats.csv"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::official_history::{compute_capabilities, compute_dual_pb, RunEvidence, RunId};
    use crate::gui::theme::configure_visuals_and_fonts;
    use eframe::egui::Rect;
    use std::path::PathBuf;

    #[test]
    fn headless_trend_header_toggle_never_overlaps_on_narrow_width() {
        let rows = mixed_rows();
        let dual_pb = compute_dual_pb(&rows, scen());
        // 混合来源的 TTK 同时显示均值与缺值说明，挤压按钮所在行的剩余空间。
        let state = HistoryShellState {
            trend_metric: HistoryTrendMetric::Ttk,
            ..Default::default()
        };
        for scale in [1.0, 1.50] {
            for lang in [UiLang::Zh, UiLang::En] {
                let texts = super::super::tests::visible_texts(350.0, scale, |ui| {
                    render_trend_strip(ui, lang, &rows, scen(), &dual_pb, &state, &mut None);
                });
                let label = tr(lang, "展开下半屏", "Expand Detail");
                let toggle = texts
                    .iter()
                    .find(|(s, _, _)| s == label)
                    .unwrap_or_else(|| panic!("缺少展开按钮：{texts:?}"))
                    .1;
                for expected in [
                    tr(lang, "完整采集", "Complete"),
                    tr(lang, "官方历史", "Official"),
                    tr(lang, "均值", "Avg"),
                ] {
                    assert!(
                        texts.iter().any(|(s, _, _)| s.starts_with(expected)),
                        "缺少 {expected}：{texts:?}"
                    );
                }
                for (text, rect, _) in &texts {
                    if text != label {
                        assert!(
                            !toggle.intersects(*rect),
                            "{lang:?}：{text} {rect:?} 与 {toggle:?} 重叠"
                        );
                    }
                }
            }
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
            scenario_key: crate::gui::data::normalize_scenario_key(scen),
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

    fn scen() -> &'static str {
        "1wall 6targets small"
    }

    fn mixed_rows() -> Vec<HistoryRunRow> {
        vec![
            mk_row(
                RunId::Official("off_perf".into()),
                scen(),
                3000,
                128.0,
                DisplaySourceBadge::OfficialPerf,
            ),
            mk_row(
                RunId::Telemetry(PathBuf::from("c3.json")),
                scen(),
                2600,
                121.0,
                DisplaySourceBadge::Complete,
            ),
            mk_row(
                RunId::Official("off_csv".into()),
                scen(),
                2200,
                118.0,
                DisplaySourceBadge::OfficialCsv,
            ),
            mk_row(
                RunId::Telemetry(PathBuf::from("inc.json")),
                scen(),
                1900,
                110.0,
                DisplaySourceBadge::IncompleteTelemetry,
            ),
            mk_row(
                RunId::Telemetry(PathBuf::from("c1.json")),
                scen(),
                1500,
                100.0,
                DisplaySourceBadge::Complete,
            ),
            mk_row(
                RunId::Telemetry(PathBuf::from("other.json")),
                "Pasu Voltaic",
                2400,
                999.0,
                DisplaySourceBadge::Complete,
            ),
        ]
    }

    #[test]
    fn trend_series_filters_scope_and_scenario_in_chronological_order() {
        let rows = mixed_rows();
        let all = trend_series(&rows, scen(), true);
        assert_eq!(all.len(), 5, "同项目 5 局（排除其它项目）");
        let epochs: Vec<u64> = all.iter().map(|r| r.epoch_ms).collect();
        assert_eq!(epochs, vec![1500, 1900, 2200, 2600, 3000], "必须按时间升序");

        let complete_only = trend_series(&rows, scen(), false);
        assert_eq!(complete_only.len(), 2, "仅完整口径只留 2 局");
        assert!(complete_only.iter().all(|r| r.badge.is_complete()));
    }

    #[test]
    fn trend_series_truncates_to_last_sixty_points() {
        let rows: Vec<HistoryRunRow> = (0..70)
            .map(|i| {
                mk_row(
                    RunId::Telemetry(PathBuf::from(format!("r{}.json", i))),
                    scen(),
                    1000 + i as u64,
                    50.0 + i as f32,
                    DisplaySourceBadge::Complete,
                )
            })
            .collect();
        let series = trend_series(&rows, scen(), true);
        assert_eq!(series.len(), MAX_TREND_POINTS);
        assert_eq!(
            series.first().unwrap().epoch_ms,
            1000 + 10,
            "保留最近 60 局"
        );
        assert_eq!(series.last().unwrap().epoch_ms, 1069);
    }

    #[test]
    fn metric_value_skips_missing_ttk_and_non_finite_scores() {
        let complete = mk_row(
            RunId::Telemetry(PathBuf::from("c.json")),
            scen(),
            1000,
            120.0,
            DisplaySourceBadge::Complete,
        );
        assert_eq!(
            metric_value(&complete, HistoryTrendMetric::Score),
            Some(120.0)
        );
        assert_eq!(
            metric_value(&complete, HistoryTrendMetric::Ttk),
            Some(400.0)
        );

        let official = mk_row(
            RunId::Official("o".into()),
            scen(),
            1100,
            118.0,
            DisplaySourceBadge::OfficialPerf,
        );
        assert_eq!(
            metric_value(&official, HistoryTrendMetric::Ttk),
            None,
            "官方局无 TTK，必须返回 None 而不是 0"
        );
        assert_eq!(
            metric_value(&official, HistoryTrendMetric::Accuracy),
            Some(82.0)
        );

        let mut nan_row = official.clone();
        nan_row.score = f32::NAN;
        nan_row.accuracy_pct = Some(f32::INFINITY);
        assert_eq!(metric_value(&nan_row, HistoryTrendMetric::Score), None);
        assert_eq!(metric_value(&nan_row, HistoryTrendMetric::Accuracy), None);

        let mut zero_ttk = complete.clone();
        zero_ttk.avg_ttk_ms = Some(0.0);
        assert_eq!(metric_value(&zero_ttk, HistoryTrendMetric::Ttk), None);
    }

    #[test]
    fn contiguous_segments_break_at_missing_values() {
        assert!(contiguous_segments(&[]).is_empty());
        assert_eq!(contiguous_segments(&[3]), vec![(3, 3)]);
        assert_eq!(
            contiguous_segments(&[0, 1, 2, 5, 6, 9]),
            vec![(0, 2), (5, 6), (9, 9)]
        );
        assert_eq!(
            contiguous_segments(&[0, 2, 4]),
            vec![(0, 0), (2, 2), (4, 4)]
        );
    }

    #[test]
    fn pb_reference_values_only_on_score_axis() {
        let rows = mixed_rows();
        let dual = compute_dual_pb(&rows, scen());
        assert!(dual.all_history_pb.is_some());
        assert!(dual.complete_pb.is_some());

        let score_lines = pb_reference_values(HistoryTrendMetric::Score, &dual);
        assert_eq!(score_lines.len(), 2, "分数轴同时画全历史 PB 与完整 PB");
        assert_eq!(score_lines[0].0, PbLineKind::AllHistory);
        assert_eq!(score_lines[1].0, PbLineKind::Complete);
        assert_eq!(score_lines[0].1, 128.0);
        assert_eq!(score_lines[1].1, 121.0);

        assert!(pb_reference_values(HistoryTrendMetric::Accuracy, &dual).is_empty());
        assert!(pb_reference_values(HistoryTrendMetric::Ttk, &dual).is_empty());
    }

    #[test]
    fn pb_reference_values_skip_duplicate_and_missing_entries() {
        let rows = mixed_rows();
        let mut dual = compute_dual_pb(&rows, scen());
        // 同一局既是最佳完整局又是全历史 PB 时只保留一条，避免两条虚线重叠
        if let Some(cp) = dual.complete_pb.as_mut() {
            cp.score = dual.all_history_pb.as_ref().unwrap().score;
        }
        let lines = pb_reference_values(HistoryTrendMetric::Score, &dual);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].0, PbLineKind::AllHistory);

        dual.all_history_pb = None;
        let lines = pb_reference_values(HistoryTrendMetric::Score, &dual);
        assert_eq!(lines.len(), 1, "缺全历史 PB 时仍绘制完整 PB");
        assert_eq!(lines[0].0, PbLineKind::Complete);

        dual.complete_pb = None;
        assert!(pb_reference_values(HistoryTrendMetric::Score, &dual).is_empty());
    }

    #[test]
    fn axis_bounds_pads_and_survives_degenerate_input() {
        let (lo, hi) = axis_bounds(&[100.0, 120.0], &[]);
        assert!(lo < 100.0 && hi > 120.0, "必须外扩");
        assert!((hi - lo - (20.0 * 1.28)).abs() < 0.5);

        let (lo, hi) = axis_bounds(&[120.0], &[]);
        assert!(hi > lo && (hi - lo) > 1.0, "单值序列不得退化成零高");

        let (lo, hi) = axis_bounds(&[], &[128.0]);
        assert!(lo < 128.0 && hi > 128.0, "参考线也应纳入轴范围");

        let (lo, hi) = axis_bounds(&[f32::NAN], &[]);
        assert_eq!((lo, hi), (0.0, 1.0));
    }

    #[test]
    fn nice_ticks_produce_round_steps_inside_range() {
        let ticks = nice_ticks(93.2, 132.6);
        assert_eq!(ticks, vec![100.0, 110.0, 120.0, 130.0]);
        assert!(nice_ticks(0.0, 100.0).len() >= 3);
        assert!(
            nice_ticks(90.0, 90.0001).len() <= 2,
            "极窄区间不得刷满屏网格"
        );
        assert!(nice_ticks(1.0, 1.0).is_empty());
        assert!(nice_ticks(f32::NAN, 1.0).is_empty());
        assert!(nice_ticks(2.0, 1.0).is_empty());
    }

    #[test]
    fn nearest_node_respects_hit_radius_and_picks_closest() {
        let nodes = vec![Pos2::new(10.0, 10.0), Pos2::new(40.0, 10.0)];
        assert_eq!(nearest_node(Pos2::new(11.0, 11.0), &nodes, 12.0), Some(0));
        assert_eq!(nearest_node(Pos2::new(38.5, 10.5), &nodes, 12.0), Some(1));
        assert_eq!(
            nearest_node(Pos2::new(25.0, 60.0), &nodes, 12.0),
            None,
            "超出半径不得误命中"
        );
        // 两个节点都在半径内时取更近的那个
        let close = vec![Pos2::new(10.0, 10.0), Pos2::new(14.0, 10.0)];
        assert_eq!(nearest_node(Pos2::new(13.0, 10.0), &close, 12.0), Some(1));
    }

    #[test]
    fn resolve_click_action_only_when_node_hovered() {
        let rows = mixed_rows();
        let series = trend_series(&rows, scen(), true);

        assert_eq!(resolve_click_action(false, Some(0), &series), None);
        assert_eq!(resolve_click_action(true, None, &series), None);
        assert_eq!(
            resolve_click_action(true, Some(1), &series),
            Some(HistoryShellAction::SelectRun(series[1].id.clone()))
        );
        assert_eq!(resolve_click_action(true, Some(99), &series), None);
    }

    #[test]
    fn headless_trend_strip_renders_all_metrics_and_widths() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        let rows = mixed_rows();
        let dual_pb = compute_dual_pb(&rows, scen());

        for width in [320.0_f32, 640.0, 1100.0] {
            for lang in [UiLang::Zh, UiLang::En] {
                for metric in [
                    HistoryTrendMetric::Score,
                    HistoryTrendMetric::Accuracy,
                    HistoryTrendMetric::Ttk,
                ] {
                    let state = HistoryShellState {
                        selected_run_id: Some(rows[1].id.clone()),
                        trend_metric: metric,
                        ..Default::default()
                    };
                    let raw = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            Vec2::new(width.max(360.0), 700.0),
                        )),
                        ..Default::default()
                    };
                    let output = ctx.run(raw, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let mut action = None;
                            render_trend_strip(
                                ui,
                                lang,
                                &rows,
                                scen(),
                                &dual_pb,
                                &state,
                                &mut action,
                            );
                            assert!(action.is_none(), "无指针交互时不得自行产生动作");
                        });
                    });
                    assert!(
                        !output.shapes.is_empty(),
                        "趋势卡必须产出可见几何（{width}px / {lang:?} / {metric:?}）"
                    );
                }
            }
        }
    }

    #[test]
    fn headless_trend_strip_collapses_when_bottom_expanded() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        let rows = mixed_rows();
        let dual_pb = compute_dual_pb(&rows, scen());
        let state = HistoryShellState {
            bottom_expanded: true,
            ..Default::default()
        };
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
            ..Default::default()
        };
        let output = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut action = None;
                render_trend_strip(ui, UiLang::Zh, &rows, scen(), &dual_pb, &state, &mut action);
                assert!(action.is_none());
            });
        });
        // 折叠态只保留标题行（无画布），但卡片本身仍必须有几何
        assert!(!output.shapes.is_empty());
    }

    #[test]
    fn headless_trend_strip_shows_empty_state_without_plottable_points() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        // 只有官方局且关闭「含官方历史」口径 → 无点可绘
        let rows = vec![mk_row(
            RunId::Official("only_off".into()),
            scen(),
            3000,
            128.0,
            DisplaySourceBadge::OfficialPerf,
        )];
        let dual_pb = compute_dual_pb(&rows, scen());
        let state = HistoryShellState {
            trend_include_official: false,
            ..Default::default()
        };
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
            ..Default::default()
        };
        let output = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut action = None;
                render_trend_strip(ui, UiLang::Zh, &rows, scen(), &dual_pb, &state, &mut action);
                assert!(action.is_none());
            });
        });
        assert!(!output.shapes.is_empty(), "空态也必须渲染提示文案");
    }

    #[test]
    fn smoothed_polyline_stays_inside_plot_and_keeps_anchor_count() {
        let anchors = vec![
            Pos2::new(0.0, 50.0),
            Pos2::new(10.0, 10.0),
            Pos2::new(20.0, 60.0),
        ];
        let smooth = smooth_polyline(&anchors, 4, 12.0, 58.0);
        assert!(smooth.len() > anchors.len());
        assert!(smooth.iter().all(|p| p.y >= 12.0 && p.y <= 58.0));
        assert_eq!(smooth_polyline(&anchors[..2], 4, 0.0, 100.0).len(), 2);
    }
}
