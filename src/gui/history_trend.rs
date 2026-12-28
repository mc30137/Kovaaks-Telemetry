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
    self, Align, Align2, Color32, FontId, Layout, Margin, Mesh, Pos2, Rect, RichText, Rounding,
    Sense, Stroke, Vec2,
};

use super::{HistoryShellAction, HistoryShellState, HistoryTrendDateRange, HistoryTrendMetric};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::official_history::{DisplaySourceBadge, DualPbSummary, HistoryRunRow};
use crate::gui::pages::{parse_ymd_days, today_days_local};
use crate::gui::theme::{palette, semibold_font, type_scale, RichTextExt};
use crate::gui::widgets::draw_dashed_line;
use crate::gui::motion::{self, MotionTokens};
use super::HistoryStageMode;

/// 趋势画布固定高度（含 X 轴日期标签行）。
const CANVAS_HEIGHT: f32 = 420.0;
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

/// 趋势图横向密度分档（按单点平均逻辑像素间距划分）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrendDensityTier {
    /// 单点像素间距 >= 10.0 pt：稀疏态，保留完整节点样式
    Sparse,
    /// 4.0 pt <= 间距 < 10.0 pt：中等密度，官方节点轻量化
    Medium,
    /// 间距 < 4.0 pt：高密度，常态隐藏官方黑心圆
    Dense,
}

/// 单个可绘节点的 PB 高亮标记。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct PbMarkerFlags {
    pub(crate) is_all_time_pb: bool,
    pub(crate) is_running_pb: bool,
}

// ---------------------------------------------------------------------------
// 纯函数层（无 `Ui` 依赖，全部可单测）
// ---------------------------------------------------------------------------

/// 根据绘图区宽度与点数判定密度分档。
pub(crate) fn density_tier(plot_width: f32, point_count: usize) -> TrendDensityTier {
    if point_count <= 1 || !plot_width.is_finite() || plot_width <= 0.0 {
        return TrendDensityTier::Sparse;
    }
    let px_per_pt = plot_width / (point_count - 1) as f32;
    if px_per_pt < 4.0 {
        TrendDensityTier::Dense
    } else if px_per_pt < 10.0 {
        TrendDensityTier::Medium
    } else {
        TrendDensityTier::Sparse
    }
}

/// 「全部」范围且进入高密度（`Dense`）后，常态仅保留 PB 节点（隐藏其余常态散点，
/// 选中与悬停态仍强制显现完整来源形态）。
pub(crate) fn is_dense_all_pb_only(
    date_range: HistoryTrendDateRange,
    tier: TrendDensityTier,
) -> bool {
    date_range == HistoryTrendDateRange::All && tier == TrendDensityTier::Dense
}

/// 为居中滚动均值辅助线选择高对比度配色：
/// 默认及冷色强调主题下使用亮橙 `palette::ORANGE`（与主蓝线、深色底和金色 PB 均拉开色相与亮度差）；
/// 若用户主强调色本身偏暖橙/黄，则自动切换亮青 `palette::TEAL`，确保任意主题下清晰可辨。
pub(crate) fn ma_guide_color(accent: Color32) -> Color32 {
    let is_warm_orange = accent.r() >= 200 && accent.g() >= 90 && accent.b() <= 110;
    if is_warm_orange {
        palette::TEAL
    } else {
        palette::ORANGE
    }
}

/// 居中滚动均值：利用 `f64` 前缀和在 O(n) 时间内计算每个样本 `[i - half_win, i + half_win]` 闭区间的算术平均。
pub(crate) fn rolling_mean(values: &[f32], half_win: usize) -> Vec<f32> {
    let n = values.len();
    if n == 0 {
        return Vec::new();
    }
    let mut prefix_sum = Vec::with_capacity(n + 1);
    let mut prefix_cnt = Vec::with_capacity(n + 1);
    prefix_sum.push(0.0_f64);
    prefix_cnt.push(0_usize);
    let mut acc_sum = 0.0_f64;
    let mut acc_cnt = 0_usize;
    for &v in values {
        if v.is_finite() {
            acc_sum += f64::from(v);
            acc_cnt += 1;
        }
        prefix_sum.push(acc_sum);
        prefix_cnt.push(acc_cnt);
    }

    let mut out = Vec::with_capacity(n);
    for (i, &orig) in values.iter().enumerate() {
        let lo = i.saturating_sub(half_win);
        let hi_excl = (i + half_win).min(n - 1) + 1;
        let cnt = prefix_cnt[hi_excl] - prefix_cnt[lo];
        if cnt > 0 {
            out.push(((prefix_sum[hi_excl] - prefix_sum[lo]) / cnt as f64) as f32);
        } else {
            out.push(orig);
        }
    }
    out
}

/// 判定每个可绘样本是否为「全历史 PB」或「历次破纪录 PB」节点。
///
/// 约定：
/// - 仅分数轴标记 PB 金点，避免命中率/TTK 轴出现语义混淆。
/// - 全历史 PB 严格按 `dual_pb.all_history_pb.run_id` 精确匹配，绝不做近似分差回退或空值封顶。
/// - 历次破纪录仅在 `All` 视图且总可绘局数 `> 25` 时启用，排除 `is_synthetic` 合成局，并跳过前 15 局热身期。
pub(crate) fn compute_pb_markers(
    series: &[&HistoryRunRow],
    samples: &[(usize, f32)],
    metric: HistoryTrendMetric,
    date_range: HistoryTrendDateRange,
    dual_pb: &DualPbSummary,
) -> Vec<PbMarkerFlags> {
    let mut flags = vec![PbMarkerFlags::default(); samples.len()];
    if metric != HistoryTrendMetric::Score || samples.is_empty() {
        return flags;
    }

    let track_running_pb = date_range == HistoryTrendDateRange::All && samples.len() > 25;
    let mut best_so_far = f32::NEG_INFINITY;

    for (si, &(series_idx, val)) in samples.iter().enumerate() {
        if series.get(series_idx).is_some_and(|r| r.is_synthetic || r.evidence.had_pause) {
            continue;
        }
        if val > best_so_far + 1e-4 {
            best_so_far = val;
            if track_running_pb && si >= 15 {
                flags[si].is_running_pb = true;
            }
        }
    }

    if let Some(pb) = dual_pb.all_history_pb.as_ref() {
        if let Some(pos) = samples
            .iter()
            .position(|&(series_idx, _)| series.get(series_idx).is_some_and(|r| r.id == pb.run_id))
        {
            flags[pos].is_all_time_pb = true;
        }
    }

    flags
}

/// 过滤出「同项目 + 当前口径 + 日期范围」的对局序列，按时间升序排列。
pub(crate) fn trend_series<'a>(
    rows: impl IntoIterator<Item = &'a HistoryRunRow>,
    scenario_key: &str,
    include_official: bool,
    date_range: HistoryTrendDateRange,
    today_days: i64,
) -> Vec<&'a HistoryRunRow> {
    let cutoff_days = today_days - 29;
    let mut series: Vec<&HistoryRunRow> = rows
        .into_iter()
        .filter(|r| r.scenario_key == scenario_key && !r.is_empty_run)
        .filter(|r| include_official || r.badge.is_complete())
        .filter(|r| match date_range {
            HistoryTrendDateRange::All => true,
            HistoryTrendDateRange::Last30Days => {
                parse_ymd_days(&r.date_day).is_some_and(|d| d >= cutoff_days && d <= today_days)
            }
        })
        .collect();
    series.sort_by(|a, b| a.epoch_ms.cmp(&b.epoch_ms).then_with(|| a.id.cmp(&b.id)));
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

const GOAL_WINDOW: usize = 20;
const MAX_GOAL_CHARS: usize = 24;

#[derive(Debug, PartialEq)]
struct GoalProgress {
    hits: usize,
    runs: usize,
    previous_hits: Option<usize>,
}

/// 复用已合并来源、筛选并按时间升序的趋势序列。先选有效实测局再分组，不能按分数去重。
fn score_goal_progress(series: &[&HistoryRunRow], target: f32) -> Option<GoalProgress> {
    let mut scores = series
        .iter()
        .rev()
        .filter(|row| !row.is_synthetic)
        .filter_map(|row| metric_value(row, HistoryTrendMetric::Score));
    let mut window = || {
        scores
            .by_ref()
            .take(GOAL_WINDOW)
            .fold((0, 0), |(hits, runs), score| {
                (hits + usize::from(score >= target), runs + 1)
            })
    };
    let (hits, runs) = window();
    let (previous_hits, previous_runs) = window();
    (runs > 0).then_some(GoalProgress {
        hits,
        runs,
        previous_hits: (previous_runs == GOAL_WINDOW).then_some(previous_hits),
    })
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

/// 高密度横向拾取兜底：在 `max_dx` 内取横向距离指针最近的节点，确保隐藏官方点仍可顺滑悬停。
fn nearest_node_by_x(px: f32, nodes: &[Pos2], max_dx: f32) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for (i, p) in nodes.iter().enumerate() {
        let dx = (p.x - px).abs();
        if dx > max_dx {
            continue;
        }
        if best.is_none_or(|(_, bd)| dx < bd) {
            best = Some((i, dx));
        }
    }
    best.map(|(i, _)| i)
}

/// 跨多段折线连续累计虚线相位，防止高密度短折线段把虚线画成实线。
fn draw_dashed_polyline(
    painter: &egui::Painter,
    points: &[Pos2],
    stroke: Stroke,
    dash_len: f32,
    gap_len: f32,
) {
    let period = dash_len + gap_len;
    if points.len() < 2 || period <= 1e-3 {
        return;
    }
    let mut phase = 0.0_f32;
    for seg in points.windows(2) {
        let a = seg[0];
        let b = seg[1];
        let delta = b - a;
        let len = delta.length();
        if len < 1e-4 {
            continue;
        }
        let dir = delta / len;
        let mut pos = 0.0_f32;
        while pos < len {
            let phase_mod = phase.rem_euclid(period);
            if phase_mod < dash_len {
                let take = (dash_len - phase_mod).min(len - pos);
                let p0 = a + dir * pos;
                let p1 = a + dir * (pos + take);
                painter.line_segment([p0, p1], stroke);
                pos += take;
                phase += take;
            } else {
                let skip = (period - phase_mod).min(len - pos);
                pos += skip;
                phase += skip;
            }
        }
    }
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
    let series = trend_series(
        state.index.scenario_rows(rows, scenario_key),
        scenario_key,
        state.trend_include_official,
        state.trend_date_range,
        today_days_local(),
    );
    render_header(ui, lang, &series, state, action_out);
    render_canvas(ui, lang, &series, dual_pb, state, action_out);
    render_score_goal(ui, lang, scenario_key, &series, state.trend_metric);
}

pub(super) fn trend_options(ui: &mut egui::Ui, lang: UiLang, state: &mut HistoryShellState) {
    let mut action = None;
    render_date_range_switcher(ui, lang, state.trend_date_range, &mut action);
    render_ma_toggle_chip(ui, lang, state.trend_show_ma, &mut action);
    match action {
        Some(HistoryShellAction::SetTrendDateRange(range)) => state.trend_date_range = range,
        Some(HistoryShellAction::ToggleTrendMa) => state.trend_show_ma = !state.trend_show_ma,
        _ => {}
    }
}

/// 只保留当前项目的一份临时输入。即使切项目时在看命中率或 TTK，也要清掉上一项目的目标。
fn render_score_goal(
    ui: &mut egui::Ui,
    lang: UiLang,
    scenario_key: &str,
    series: &[&HistoryRunRow],
    metric: HistoryTrendMetric,
) {
    let slot = egui::Id::new("history_score_goal");
    let editor = slot.with(scenario_key);
    let mut input = ui.data_mut(|data| {
        let (active, text) = data.get_temp_mut_or_insert_with(slot, || (editor, String::new()));
        if *active != editor {
            *active = editor;
            text.clear();
        }
        text.clone()
    });
    if metric != HistoryTrendMetric::Score {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(tr(lang, "目标分 ≥", "Score goal ≥")).on_hover_text(tr(
            lang,
            "按当前趋势范围，每组最多 20 局，不计模拟局、空局和无效成绩。切换项目或退出后清空。",
            "Up to 20 valid runs per group in this trend, excluding simulated and empty runs. Resets on scenario change or exit.",
        ));
        let response = ui.add(
            egui::TextEdit::singleline(&mut input)
                .id(editor)
                .desired_width(80.0)
                // 多留一位判定超长，避免把粘贴内容截断后的数字前缀误当成目标。
                .char_limit(MAX_GOAL_CHARS + 1)
                .hint_text(tr(lang, "可选", "Optional")),
        );
        if response.changed() {
            ui.data_mut(|data| data.insert_temp(slot, (editor, input.clone())));
        }
        if input.chars().count() > MAX_GOAL_CHARS {
            ui.colored_label(palette::AMBER, tr(lang, "输入过长", "Input too long"));
            return;
        }
        let text = input.trim();
        if text.is_empty() {
            return;
        }
        let Some(target) = text.parse::<f32>().ok().filter(|x| x.is_finite() && *x > 0.0) else {
            ui.colored_label(palette::AMBER, tr(lang, "请输入正数", "Enter a positive score"));
            return;
        };
        let Some(goal) = score_goal_progress(series, target) else {
            ui.weak(tr(lang, "暂无有效成绩", "No valid scores"));
            return;
        };
        let recent = format!("{} {}/{}", tr(lang, "近期达标", "Recent"), goal.hits, goal.runs);
        ui.add(egui::Label::new(RichText::new(recent).color(palette::accent())).extend());
        if let Some(previous) = goal.previous_hits {
            let prior = format!("{} {previous}/{GOAL_WINDOW}", tr(lang, "此前", "Prior"));
            ui.add(egui::Label::new(RichText::new(prior).weak()).extend());
        }
    });
}

/// 卡片头部：标题、日期范围、均值辅助线开关、诚实来源图例与统计摘要。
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
        if state.stage_mode != HistoryStageMode::Trend {
            ui.label(RichText::new(tr(lang, "同项目近期趋势", "Scenario Trend")).size(type_scale::CAPTION).bold().color(palette::TEXT_PRIMARY));
            render_date_range_switcher(ui, lang, state.trend_date_range, action_out);
            render_ma_toggle_chip(ui, lang, state.trend_show_ma, action_out);
            if ui.available_width() < 560.0 {
                ui.end_row();
            }
        }
        legend_item_with_tip(
            ui,
            "●",
            palette::accent(),
            tr(lang, "完整采集", "Complete"),
            tr(
                lang,
                "「全部」视图进入高密度后常态仅显示 PB 节点，悬停或选中时显现完整来源点",
                "In dense All view, only PB nodes show at rest; hover or select to reveal full source markers",
            ),
        );
        legend_item_with_tip(
            ui,
            "○",
            palette::TEXT_SECONDARY,
            tr(lang, "官方历史", "Official"),
            tr(
                lang,
                "高密度视图下常态隐藏（全部高密仅显示 PB），悬停或选中时即时显现",
                "Hidden at rest in dense view (dense All shows PB only); revealed on hover or selection",
            ),
        );
        if metric == HistoryTrendMetric::Score {
            legend_item(
                ui,
                "●",
                palette::GOLD,
                tr(lang, "PB 节点", "PB Peak"),
            );
        }
        if state.trend_show_ma {
            legend_item(
                ui,
                "--",
                ma_guide_color(palette::accent()),
                tr(lang, "滚动均值", "Avg Line"),
            );
        }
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
    });
}

/// 渲染趋势图两段日期范围切换器（「30天」/「全部」），按文本实际宽度定宽以防折行挤压或重叠。
fn render_date_range_switcher(
    ui: &mut egui::Ui,
    lang: UiLang,
    selected: HistoryTrendDateRange,
    action_out: &mut Option<HistoryShellAction>,
) {
    let gap = 2.0;
    let items = [
        (
            HistoryTrendDateRange::Last30Days,
            tr(lang, "30天", "30D"),
            tr(
                lang,
                "仅显示最近 30 天（含今日）的同项目趋势",
                "Show runs from the last 30 days (including today)",
            ),
        ),
        (
            HistoryTrendDateRange::All,
            tr(lang, "全部", "All"),
            tr(
                lang,
                "显示全部历史日期的同项目趋势",
                "Show all historical runs for this scenario",
            ),
        ),
    ]
    .map(|(range, label, tip)| {
        let text = RichText::new(label)
            .size(type_scale::CAPTION)
            .bold()
            .color(if selected == range {
                palette::TEXT_PRIMARY
            } else {
                palette::TEXT_MUTED
            });
        let galley = egui::WidgetText::from(text).into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Button,
        );
        (range, galley, tip)
    });
    let width = items
        .iter()
        .map(|(_, g, _)| g.size().x + 2.0 * ui.spacing().button_padding.x)
        .sum::<f32>()
        + (items.len() - 1) as f32 * gap;
    // Frame 内部的子布局无法让父级换行，提前为两段和左右内边距留出空间。
    let margin = Margin::symmetric(2.0, 1.0);
    if ui.available_size_before_wrap().x < width + margin.sum().x {
        ui.end_row();
    }
    egui::Frame::none()
        .fill(palette::BG_CARD_ALT)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(8.0))
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(gap, 0.0);
            ui.allocate_ui_with_layout(
                Vec2::new(width, ui.spacing().interact_size.y),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.horizontal(|ui| {
                        for (range, label, tip) in items {
                            let active = selected == range;
                            let btn = egui::Button::new(label)
                                .fill(if active {
                                    palette::BG_RAISED
                                } else {
                                    Color32::TRANSPARENT
                                })
                                .stroke(if active {
                                    Stroke::new(1.0, palette::BORDER_STRONG)
                                } else {
                                    Stroke::NONE
                                })
                                .rounding(Rounding::same(6.0));
                            if ui.add(btn).on_hover_text(tip).clicked() && !active {
                                *action_out = Some(HistoryShellAction::SetTrendDateRange(range));
                            }
                        }
                    });
                },
            );
        });
}

/// 均值辅助线切换胶囊（默认开启，位于日期范围切换器右侧）。
fn render_ma_toggle_chip(
    ui: &mut egui::Ui,
    lang: UiLang,
    active: bool,
    action_out: &mut Option<HistoryShellAction>,
) {
    let label = tr(lang, "均值辅助线", "Avg Line");
    let tip = tr(
        lang,
        "开关居中滚动均值虚线（仅作底盘参考，不遮挡逐局真实折线）",
        "Toggle centered rolling mean dashed line (subtle baseline reference)",
    );
    let ma_color = ma_guide_color(palette::accent());
    let btn = egui::Button::new(
        RichText::new(label)
            .size(type_scale::CAPTION)
            .bold()
            .color(if active {
                palette::TEXT_PRIMARY
            } else {
                palette::TEXT_MUTED
            }),
    )
    .fill(if active {
        palette::tint(ma_color, 36)
    } else {
        palette::BG_CARD_ALT
    })
    .stroke(Stroke::new(
        1.0,
        if active {
            palette::tint(ma_color, 165)
        } else {
            palette::BORDER
        },
    ))
    .rounding(Rounding::same(8.0));
    if ui.add(btn).on_hover_text(tip).clicked() {
        *action_out = Some(HistoryShellAction::ToggleTrendMa);
    }
}

/// 单条图例：用 `LayoutJob` 将彩色字形与灰色说明合为单个原子 `Label`，
/// 配合 `.extend()` 禁止内部折行，整项参与父级 `horizontal_wrapped` 换行（不溢出右边界）。
fn legend_item(ui: &mut egui::Ui, glyph: &str, color: Color32, text: &str) {
    let job = build_legend_job(glyph, color, text);
    ui.add(egui::Label::new(job).extend());
}

/// 带悬停说明的单条图例。
fn legend_item_with_tip(
    ui: &mut egui::Ui,
    glyph: &str,
    color: Color32,
    text: &str,
    tip: &str,
) {
    let job = build_legend_job(glyph, color, text);
    ui.add(egui::Label::new(job).extend()).on_hover_text(tip);
}

fn build_legend_job(glyph: &str, color: Color32, text: &str) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        glyph,
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(type_scale::CAPTION),
            color,
            ..Default::default()
        },
    );
    job.append(
        text,
        3.0,
        egui::TextFormat {
            font_id: FontId::proportional(type_scale::FOOTNOTE),
            color: palette::TEXT_SECONDARY,
            ..Default::default()
        },
    );
    job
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
    let width = ui.available_width().max(1.);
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
        let empty_hint = if state.trend_date_range == HistoryTrendDateRange::Last30Days {
            if series.is_empty() {
                tr(
                    lang,
                    "近 30 天内暂无记录，可切换「全部」或放宽来源口径",
                    "No runs in last 30 days; switch to All or widen source scope",
                )
            } else {
                tr(
                    lang,
                    "近 30 天的记录缺少当前指标，可切换指标或放宽来源口径",
                    "Last 30 days' runs lack this metric; switch metric or widen source scope",
                )
            }
        } else {
            tr(
                lang,
                "可切换指标或放宽「趋势含官方历史」口径",
                "Switch metric or widen the trend scope",
            )
        };
        painter.text(
            plot.center() + Vec2::new(0.0, 10.0),
            Align2::CENTER_CENTER,
            empty_hint,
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
                Stroke::new(1.0, palette::tint(Color32::WHITE, 9)),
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
            Stroke::new(1.0, palette::tint(Color32::WHITE, 9)),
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
            Stroke::new(1.0, palette::tint(Color32::WHITE, 9)),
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
                palette::RECORD_PURPLE,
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

    // ---- 节点坐标与密度分档 ----------------------------------------------
    let tier = density_tier(plot.width(), n);
    let pb_markers = compute_pb_markers(series, &samples, metric, state.trend_date_range, dual_pb);
    let mut pos_of: Vec<Option<Pos2>> = vec![None; n];
    let mut val_of: Vec<Option<f32>> = vec![None; n];
    let mut nodes: Vec<Pos2> = Vec::with_capacity(samples.len());
    for (idx, val) in &samples {
        let p = Pos2::new(x_of(*idx), y_of(*val));
        pos_of[*idx] = Some(p);
        val_of[*idx] = Some(*val);
        nodes.push(p);
    }

    let reveal = motion::ease_out_quart(motion::reveal_progress(
        ui.ctx(),
        ui.make_persistent_id("trend-reveal"),
        egui::Id::new((&state.selected_run_id, &state.active_scenario_key)),
        MotionTokens::CURVE_REVEAL_SEC,
    ));
    let full_painter = painter;
    let painter = full_painter.with_clip_rect(Rect::from_min_max(
        rect.min,
        Pos2::new(
            if reveal < 1. {
                plot.left() + plot.width() * reveal
            } else {
                rect.right()
            },
            rect.bottom(),
        ),
    ));
    // ---- 第 2–3 层：柔和面积渐变 + 主折线（逐局真实走势） ----------------
    let line_stroke = match tier {
        TrendDensityTier::Dense => Stroke::new(1.45, palette::tint(palette::accent(), 230)),
        TrendDensityTier::Medium | TrendDensityTier::Sparse => Stroke::new(2.0, palette::accent()),
    };
    let indices: Vec<usize> = samples.iter().map(|(i, _)| *i).collect();
    let segments = contiguous_segments(&indices);
    for &(start, end) in &segments {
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

        let line = match tier {
            TrendDensityTier::Dense => seg,
            TrendDensityTier::Medium => smooth_polyline(&seg, 2, plot.top(), plot.bottom()),
            TrendDensityTier::Sparse => smooth_polyline(&seg, 6, plot.top(), plot.bottom()),
        };
        painter.add(egui::Shape::line(line, line_stroke));
    }

    // ---- 第 4 层：辅助层（居中滚动均值虚线，缺值处严格断线） --------------
    if state.trend_show_ma {
        let ma_stroke = Stroke::new(1.8, palette::tint(ma_guide_color(palette::accent()), 235));
        for &(start, end) in &segments {
            let seg_indices: Vec<usize> = (start..=end).filter(|&i| val_of[i].is_some()).collect();
            if seg_indices.len() < 6 {
                continue;
            }
            let seg_vals: Vec<f32> = seg_indices.iter().filter_map(|&i| val_of[i]).collect();
            let half_win = match tier {
                TrendDensityTier::Dense => (seg_vals.len() / 28).max(5),
                TrendDensityTier::Medium | TrendDensityTier::Sparse => 3,
            };
            let ma_vals = rolling_mean(&seg_vals, half_win);
            let ma_pts: Vec<Pos2> = seg_indices
                .iter()
                .zip(ma_vals.iter())
                .map(|(&idx, &v)| Pos2::new(x_of(idx), y_of(v)))
                .collect();
            draw_dashed_polyline(&painter, &ma_pts, ma_stroke, 6.0, 4.0);
        }
    }

    // ---- 悬停命中（高密度下隐藏官方点仍可精确拾取） ----------------------
    let pointer = resp.hover_pos().filter(|p| plot.expand(6.0).contains(*p));
    let hovered = pointer.and_then(|p| {
        nearest_node(p, &nodes, HIT_RADIUS).or_else(|| {
            if tier == TrendDensityTier::Dense && plot.contains(p) {
                nearest_node_by_x(p.x, &nodes, HIT_RADIUS)
            } else {
                None
            }
        })
    });

    // ---- 第 5 层：节点分层绘制（5a 官方 -> 5b 缺帧/回填 -> 5c 完整 -> 5d PB 金点） ----
    let pb_only_nodes = is_dense_all_pb_only(state.trend_date_range, tier);

    // 5a: 官方历史节点（Dense 态常态跳过，Medium 态轻量化，Sparse 态完整空心环）
    if tier != TrendDensityTier::Dense {
        for (i, (idx, _)) in samples.iter().enumerate() {
            if pb_markers[i].is_all_time_pb {
                continue;
            }
            let row = series[*idx];
            if !matches!(
                row.badge,
                DisplaySourceBadge::OfficialPerf | DisplaySourceBadge::OfficialCsv
            ) {
                continue;
            }
            let pos = nodes[i];
            match tier {
                TrendDensityTier::Medium => {
                    painter.circle_filled(pos, 1.7, palette::tint(palette::TEXT_SECONDARY, 130));
                }
                TrendDensityTier::Sparse => {
                    painter.circle_filled(pos, 3.3, palette::BG_CANVAS);
                    painter.circle_stroke(pos, 3.3, Stroke::new(1.5, palette::TEXT_SECONDARY));
                }
                TrendDensityTier::Dense => {}
            }
        }
    }

    if !pb_only_nodes {
        // 5b: 缺帧 / 回填菱形
        for (i, (idx, _)) in samples.iter().enumerate() {
            if pb_markers[i].is_all_time_pb {
                continue;
            }
            let row = series[*idx];
            if !matches!(
                row.badge,
                DisplaySourceBadge::IncompleteTelemetry | DisplaySourceBadge::RawInputBackfill
            ) {
                continue;
            }
            let r = match tier {
                TrendDensityTier::Dense => 2.8,
                TrendDensityTier::Medium => 3.2,
                TrendDensityTier::Sparse => 3.6,
            };
            paint_diamond(&painter, nodes[i], r, row.badge);
        }

        // 5c: 完整采集实心点置顶
        for (i, (idx, _)) in samples.iter().enumerate() {
            if pb_markers[i].is_all_time_pb {
                continue;
            }
            let row = series[*idx];
            if row.badge != DisplaySourceBadge::Complete {
                continue;
            }
            let pos = nodes[i];
            match tier {
                TrendDensityTier::Dense => {
                    painter.circle_filled(pos, 2.5, palette::accent());
                    painter.circle_stroke(pos, 2.5, Stroke::new(0.9, palette::BG_CANVAS));
                }
                TrendDensityTier::Medium => {
                    painter.circle_filled(pos, 3.0, palette::accent());
                    painter.circle_stroke(pos, 3.0, Stroke::new(0.8, palette::BG_CANVAS));
                }
                TrendDensityTier::Sparse => {
                    painter.circle_filled(pos, 3.5, palette::accent());
                }
            }
        }
    }

    if tier == TrendDensityTier::Dense {
        // P2-01 / P2-06：Dense 模式下被缺值隔开的孤立单点无折线相连，
        // 若其常态节点被隐藏（All+Dense 下所有非 PB 点；30天+Dense 下官方点），补绘轻量小点以免隐身。
        let mut idx_to_sample = vec![None; n];
        for (si, &(idx, _)) in samples.iter().enumerate() {
            idx_to_sample[idx] = Some(si);
        }
        for &(start, end) in &segments {
            if start != end {
                continue;
            }
            let Some(si) = idx_to_sample[start] else {
                continue;
            };
            if pb_markers[si].is_all_time_pb || pb_markers[si].is_running_pb {
                continue;
            }
            let is_official = matches!(
                series[start].badge,
                DisplaySourceBadge::OfficialPerf | DisplaySourceBadge::OfficialCsv
            );
            if pb_only_nodes {
                painter.circle_filled(nodes[si], 2.2, palette::tint(palette::accent(), 185));
            } else if is_official {
                painter.circle_filled(nodes[si], 2.2, palette::tint(palette::TEXT_SECONDARY, 165));
            }
        }
    }

    // 5d: PB 金点置顶（历次破纪录小金点 + 全历史 PB 光晕金点）
    for (i, _) in samples.iter().enumerate() {
        let m = pb_markers[i];
        let pos = nodes[i];
        if m.is_running_pb && !m.is_all_time_pb {
            painter.circle_filled(pos, 3.0, palette::GOLD);
            painter.circle_stroke(pos, 3.0, Stroke::new(1.0, palette::BG_CANVAS));
        }
    }
    for (i, _) in samples.iter().enumerate() {
        if pb_markers[i].is_all_time_pb {
            let pos = nodes[i];
            painter.circle_filled(pos, 7.5, palette::tint(palette::GOLD, 56));
            painter.circle_filled(pos, 4.2, palette::GOLD);
            painter.circle_stroke(pos, 4.2, Stroke::new(1.3, palette::BG_CANVAS));
        }
    }

    let painter = full_painter;
    // ---- 第 6 层：选中态与悬停聚焦高亮 + 信息卡 ---------------------------
    for (i, (idx, _)) in samples.iter().enumerate() {
        let row = series[*idx];
        let is_selected = state.selected_run_id.as_ref() == Some(&row.id);
        if is_selected && hovered != Some(i) {
            paint_focus_node(
                &painter,
                nodes[i],
                4.6,
                row.badge,
                pb_markers[i].is_all_time_pb,
            );
            painter.circle_stroke(nodes[i], 7.6, Stroke::new(1.4, palette::TEXT_PRIMARY));
        }
    }

    if let Some(i) = hovered {
        let pos = nodes[i];
        let row = series[samples[i].0];
        let val = samples[i].1;
        let pb = pb_markers[i];
        draw_dashed_line(
            &painter,
            Pos2::new(pos.x, plot.top()),
            Pos2::new(pos.x, plot.bottom()),
            Stroke::new(1.0, palette::tint(palette::accent(), 115)),
            3.0,
            3.0,
        );
        paint_focus_node(&painter, pos, 4.6, row.badge, pb.is_all_time_pb);
        painter.circle_stroke(
            pos,
            7.8,
            Stroke::new(1.4, palette::tint(palette::TEXT_PRIMARY, 218)),
        );
        paint_hover_card(&painter, rect, pos, row, (metric, val), pb, lang);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let hovered_series_idx = hovered.and_then(|i| samples.get(i).map(|(idx, _)| *idx));
    if let Some(action) = resolve_click_action(resp.clicked(), hovered_series_idx, series) {
        *action_out = Some(action);
    }
}

/// 绘制缺帧 / 仅回填菱形节点。
fn paint_diamond(
    painter: &egui::Painter,
    pos: Pos2,
    radius: f32,
    badge: DisplaySourceBadge,
) {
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

/// 悬停或选中时强制绘制完整节点形态（高密度下常态隐藏的官方空心环在此即时显现）。
fn paint_focus_node(
    painter: &egui::Painter,
    pos: Pos2,
    radius: f32,
    badge: DisplaySourceBadge,
    is_all_time_pb: bool,
) {
    if is_all_time_pb {
        painter.circle_filled(pos, radius + 3.4, palette::tint(palette::GOLD, 72));
    }
    match badge {
        DisplaySourceBadge::Complete => {
            painter.circle_filled(pos, radius, palette::accent());
            if is_all_time_pb {
                painter.circle_stroke(pos, radius, Stroke::new(1.5, palette::GOLD));
            }
        }
        DisplaySourceBadge::OfficialPerf | DisplaySourceBadge::OfficialCsv => {
            painter.circle_filled(pos, radius, palette::BG_CANVAS);
            let ring_color = if is_all_time_pb {
                palette::GOLD
            } else {
                palette::TEXT_PRIMARY
            };
            painter.circle_stroke(pos, radius, Stroke::new(1.8, ring_color));
        }
        DisplaySourceBadge::IncompleteTelemetry | DisplaySourceBadge::RawInputBackfill => {
            paint_diamond(painter, pos, radius, badge);
        }
    }
}

/// 悬停信息卡：固定画布内浮动，包含时间、来源、PB 标记、分数、命中率、TTK 与当前指标值。
fn paint_hover_card(
    painter: &egui::Painter,
    bounds: Rect,
    node: Pos2,
    row: &HistoryRunRow,
    (metric, value): (HistoryTrendMetric, f32),
    pb: PbMarkerFlags,
    lang: UiLang,
) {
    let title_font = semibold_font(painter.ctx(), 10.5);
    let body_font = FontId::proportional(10.5);

    let pb_suffix = if pb.is_all_time_pb {
        tr(lang, "  ·  全历史 PB", "  ·  All-Time PB")
    } else if pb.is_running_pb {
        tr(lang, "  ·  当时新高", "  ·  New PB")
    } else {
        ""
    };
    let line1 = format!(
        "{}  ·  {}{}",
        row.date_label,
        source_title(row.badge, lang),
        pb_suffix
    );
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

    let title_color = if pb.is_all_time_pb {
        palette::GOLD
    } else {
        palette::TEXT_PRIMARY
    };
    let g1 = painter.layout_no_wrap(line1, title_font, title_color);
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
    let border_color = if pb.is_all_time_pb {
        palette::tint(palette::GOLD, 165)
    } else {
        palette::tint(palette::accent(), 120)
    };
    painter.rect_filled(card, Rounding::same(8.0), palette::BG_CARD_ALT);
    painter.rect_stroke(card, Rounding::same(8.0), Stroke::new(1.0, border_color));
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
    fn w3_narrow_trend_header_keeps_legends_and_range_in_sync() {
        let mut rows = mixed_rows();
        for (i, row) in rows.iter_mut().enumerate() {
            row.date_day = crate::gui::pages::format_day_key(if i == 0 { 60 } else { 100 });
        }
        for pixels in [720., 840., 960.] {
            for lang in [UiLang::Zh, UiLang::En] {
                let ctx = egui::Context::default();
                configure_visuals_and_fonts(&ctx);
                let scale = crate::gui::settings::apply_ui_font_scale_for_test(&ctx, 1.35);
                let size = Vec2::new(pixels / scale - 88., 360.);
                let mut state = HistoryShellState {
                    stage_mode: HistoryStageMode::Trend,
                    ..Default::default()
                };
                let frame = |events, state: &mut HistoryShellState| {
                    ctx.run(egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        events,
                        ..Default::default()
                    }, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                super::super::render_history_top_controls(ui, lang, state, false, false);
                            });
                            let series = trend_series(&rows, scen(), true, state.trend_date_range, 100);
                            render_header(ui, lang, &series, state, &mut None);
                        });
                    })
                };
                let _ = frame(vec![], &mut state);
                for (target, expected, count) in [
                    (tr(lang, "30天", "30D"), HistoryTrendDateRange::Last30Days, 4),
                    (tr(lang, "全部", "All"), HistoryTrendDateRange::All, 5),
                ] {
                    let out = frame(vec![], &mut state);
                    let pos = out.shapes.iter().find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == target =>
                            Some(t.galley.rect.translate(t.pos.to_vec2()).center()),
                        _ => None,
                    }).expect("date range button");
                    let click = |pressed| egui::Event::PointerButton {
                        pos, pressed, button: egui::PointerButton::Primary, modifiers: Default::default(),
                    };
                    let _ = frame(vec![egui::Event::PointerMoved(pos), click(true)], &mut state);
                    let _ = frame(vec![click(false)], &mut state);
                    assert_eq!(state.trend_date_range, expected);
                    let out = frame(vec![], &mut state);
                    let mut texts = Vec::new();
                    for s in &out.shapes {
                        if let egui::Shape::Text(t) = &s.shape {
                            let rect = t.galley.mesh_bounds.translate(t.pos.to_vec2());
                            let text = t.galley.text();
                            assert!(s.clip_rect.expand(1.).contains_rect(rect), "{text} {rect:?} vs {:?}", s.clip_rect);
                            assert!(rect.right() <= size.x && t.galley.rows.len() == 1, "{text}: {rect:?}");
                            texts.push(text);
                        }
                    }
                    for item in [tr(lang, "完整采集", "Complete"), tr(lang, "官方历史", "Official"),
                        tr(lang, "PB 节点", "PB Peak"), tr(lang, "滚动均值", "Avg Line")] {
                        assert!(texts.iter().any(|t| t.ends_with(item)), "{texts:?}");
                    }
                    let total = format!("{count} {}", tr(lang, "局可绘", "plotted"));
                    assert!(texts.iter().any(|t| t.contains(&total)), "{texts:?}");
                }
            }
        }
    }

    #[test]
    fn headless_trend_header_never_overlaps_or_splits_legends_on_narrow_width() {
        let rows = mixed_rows();
        let dual_pb = compute_dual_pb(&rows, scen());
        // 混合来源的 TTK 同时显示均值与缺值说明，挤压头部剩余空间。
        let state = HistoryShellState {
            trend_metric: HistoryTrendMetric::Ttk,
            ..Default::default()
        };
        for scale in [1.0, 1.35, 1.50] {
            for lang in [UiLang::Zh, UiLang::En] {
                let texts = super::super::tests::visible_texts(350.0, scale, |ui| {
                    render_trend_strip(ui, lang, &rows, scen(), &dual_pb, &state, &mut None);
                });
                for removed in [
                    tr(lang, "展开下半屏", "Expand Detail"),
                    tr(lang, "恢复双图视图", "Restore Split"),
                ] {
                    assert!(
                        texts.iter().all(|(s, _, _)| s != removed),
                        "已删除的按钮 {removed} 不应再出现：{texts:?}"
                    );
                }
                for expected in [
                    tr(lang, "30天", "30D"),
                    tr(lang, "全部", "All"),
                    tr(lang, "均值辅助线", "Avg Line"),
                    tr(lang, "完整采集", "Complete"),
                    tr(lang, "官方历史", "Official"),
                    tr(lang, "滚动均值", "Avg Line"),
                    tr(lang, "均值", "Avg"),
                ] {
                    assert!(
                        texts.iter().any(|(s, _, _)| s.contains(expected)),
                        "缺少 {expected}（scale={scale}, lang={lang:?}）：{texts:?}"
                    );
                }
                // P2-03：图例项内部严禁拆行
                for legend_key in [
                    tr(lang, "完整采集", "Complete"),
                    tr(lang, "官方历史", "Official"),
                    tr(lang, "滚动均值", "Avg Line"),
                ] {
                    let (_, _, rows_cnt) = texts
                        .iter()
                        .rfind(|(s, _, _)| s.contains(legend_key))
                        .unwrap();
                    assert_eq!(*rows_cnt, 1, "图例 {legend_key} 不应内部折行");
                }
                let r_30d = texts
                    .iter()
                    .find(|(s, _, _)| s == tr(lang, "30天", "30D"))
                    .unwrap()
                    .1;
                let r_all = texts
                    .iter()
                    .find(|(s, _, _)| s == tr(lang, "全部", "All"))
                    .unwrap()
                    .1;
                let r_ma = texts
                    .iter()
                    .find(|(s, _, _)| s == tr(lang, "均值辅助线", "Avg Line"))
                    .unwrap()
                    .1;
                assert!(!r_30d.intersects(r_all), "{lang:?}：30天与全部按钮重叠");
                assert!(!r_all.intersects(r_ma), "{lang:?}：全部与均值辅助线按钮重叠");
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
            had_pause: false,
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

    fn goal_rows() -> Vec<HistoryRunRow> {
        // 最近 20 局达标 7 局，之前 20 局 3 局，更早的高分不应计入。前两局同分同时间但 ID 不同。
        (0..41)
            .map(|age| {
                let score = match age {
                    0..=6 | 20..=22 => 900.5,
                    40 => 950.0,
                    _ => 900.49,
                };
                mk_row(
                    RunId::Telemetry(format!("{age}.json").into()),
                    scen(),
                    100 - age.max(1),
                    score,
                    DisplaySourceBadge::Complete,
                )
            })
            .collect()
    }

    #[test]
    fn goal_uses_exact_recent_denominator_and_only_compares_two_full_windows() {
        let rows = goal_rows();
        for (count, previous_hits) in [
            (19, None),
            (20, None),
            (39, None),
            (40, Some(3)),
            (41, Some(3)),
        ] {
            let series = trend_series(&rows[..count], scen(), true, HistoryTrendDateRange::All, 0);
            assert_eq!(
                score_goal_progress(&series, 900.5),
                Some(GoalProgress {
                    hits: 7,
                    runs: count.min(20),
                    previous_hits,
                }),
                "{count} 局",
            );
        }
    }

    #[test]
    fn goal_inherits_trend_scope_and_skips_invalid_runs_before_counting() {
        let mut rows = mixed_rows();
        rows[0].date_day = "2026-11-10".into();
        // 已合并的遥测 + 官方证据是一局，不应按文件数重复统计。
        rows[1].evidence.perf_path = Some(PathBuf::from("attached.perf"));
        let today = parse_ymd_days("2026-12-10").unwrap();
        for (all_sources, range, hits, runs) in [
            (true, HistoryTrendDateRange::All, 2, 5),
            (true, HistoryTrendDateRange::Last30Days, 1, 4),
            (false, HistoryTrendDateRange::All, 1, 2),
        ] {
            let series = trend_series(&rows, scen(), all_sources, range, today);
            assert_eq!(
                score_goal_progress(&series, 121.0),
                Some(GoalProgress {
                    hits,
                    runs,
                    previous_hits: None
                }),
            );
        }
        rows[0].is_synthetic = true;
        rows[1].is_empty_run = true;
        rows[2].score = f32::INFINITY;
        rows[3].score = f32::NAN;
        rows[4].score = f32::NEG_INFINITY;
        let all = |rows: &[HistoryRunRow]| {
            score_goal_progress(
                &trend_series(rows, scen(), true, HistoryTrendDateRange::All, today),
                900.5,
            )
        };
        assert_eq!(all(&rows), None);
        rows.extend(goal_rows());
        assert_eq!(
            all(&rows),
            Some(GoalProgress {
                hits: 7,
                runs: 20,
                previous_hits: Some(3)
            })
        );
    }

    #[test]
    fn headless_score_goal_rejects_invalid_or_truncated_paste() {
        let rows = goal_rows();
        let series = trend_series(&rows, scen(), true, HistoryTrendDateRange::All, 0);
        let valid = format!("900.5{}", "0".repeat(MAX_GOAL_CHARS - 5));
        for (paste, expected) in [
            (format!("{valid}{}", "1".repeat(4096)), "输入过长"),
            (valid, "近期达标 7/20"),
            ("NaN".into(), "请输入正数"),
            ("0".into(), "请输入正数"),
        ] {
            let texts = super::super::tests::visible_texts(320.0, 1.35, |ui| {
                let editor = egui::Id::new("history_score_goal").with(scen());
                ui.memory_mut(|m| m.request_focus(editor));
                ui.input_mut(|i| i.events.push(egui::Event::Paste(paste)));
                render_score_goal(ui, UiLang::Zh, scen(), &series, HistoryTrendMetric::Score);
            });
            assert!(texts.iter().any(|(s, _, _)| s == expected), "{texts:?}");
        }
    }

    #[test]
    fn headless_score_goal_is_visible_and_resets_across_scenarios() {
        let rows = goal_rows();
        let pb = compute_dual_pb(&rows, scen());
        let state = HistoryShellState::default();
        for lang in [UiLang::Zh, UiLang::En] {
            let texts = super::super::tests::visible_texts(320.0, 1.35, |ui| {
                let slot = egui::Id::new("history_score_goal");
                ui.memory_mut(|m| m.request_focus(slot.with(scen())));
                ui.input_mut(|i| i.events.push(egui::Event::Text("900.5".into())));
                render_trend_strip(ui, lang, &rows, scen(), &pb, &state, &mut None);
                render_score_goal(ui, lang, "other", &[], HistoryTrendMetric::Ttk);
                let (_, input) = ui.data(|d| d.get_temp::<(egui::Id, String)>(slot)).unwrap();
                assert!(input.is_empty(), "切项目必须清空旧目标");
            });
            let mut rects = Vec::new();
            for label in [
                tr(lang, "目标分 ≥", "Score goal ≥"),
                "900.5",
                tr(lang, "近期达标 7/20", "Recent 7/20"),
                tr(lang, "此前 3/20", "Prior 3/20"),
            ] {
                let (_, rect, lines) = texts
                    .iter()
                    .find(|(s, _, _)| s == label)
                    .unwrap_or_else(|| panic!("缺少 {label}：{texts:?}"));
                assert_eq!(*lines, 1, "{label} 不应折行");
                assert!(rect.right() < 320.0, "{label} 越界");
                assert!(rects.iter().all(|r| !rect.intersects(*r)), "{label} 重叠");
                rects.push(*rect);
            }
        }
    }

    #[test]
    fn trend_series_filters_scope_and_scenario_in_chronological_order() {
        let rows = mixed_rows();
        let today = parse_ymd_days("2026-12-10").unwrap();
        let all = trend_series(&rows, scen(), true, HistoryTrendDateRange::All, today);
        assert_eq!(all.len(), 5, "同项目 5 局（排除其它项目）");
        let epochs: Vec<u64> = all.iter().map(|r| r.epoch_ms).collect();
        assert_eq!(epochs, vec![1500, 1900, 2200, 2600, 3000], "必须按时间升序");

        let complete_only =
            trend_series(&rows, scen(), false, HistoryTrendDateRange::All, today);
        assert_eq!(complete_only.len(), 2, "仅完整口径只留 2 局");
        assert!(complete_only.iter().all(|r| r.badge.is_complete()));
    }

    #[test]
    fn trend_series_all_preserves_more_than_sixty_points() {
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
        let today = parse_ymd_days("2026-12-10").unwrap();
        let series = trend_series(&rows, scen(), true, HistoryTrendDateRange::All, today);
        assert_eq!(series.len(), 70, "全部日期应保留所有 70 局，不再 60 局硬截断");
        assert_eq!(series.first().unwrap().epoch_ms, 1000);
        assert_eq!(series.last().unwrap().epoch_ms, 1069);
    }

    #[test]
    fn trend_series_last_30_days_respects_inclusive_local_day_window() {
        let today = parse_ymd_days("2026-12-14").unwrap();
        let day_key = |offset: i64| crate::gui::pages::format_day_key(today + offset);

        let mut rows = vec![
            mk_row(
                RunId::Telemetry(PathBuf::from("today.json")),
                scen(),
                5000,
                130.0,
                DisplaySourceBadge::Complete,
            ),
            mk_row(
                RunId::Official("day29.perf".into()),
                scen(),
                4000,
                125.0,
                DisplaySourceBadge::OfficialPerf,
            ),
            mk_row(
                RunId::Telemetry(PathBuf::from("day30_out.json")),
                scen(),
                3000,
                120.0,
                DisplaySourceBadge::Complete,
            ),
            mk_row(
                RunId::Telemetry(PathBuf::from("future.json")),
                scen(),
                6000,
                135.0,
                DisplaySourceBadge::Complete,
            ),
            mk_row(
                RunId::Telemetry(PathBuf::from("empty_day.json")),
                scen(),
                2000,
                110.0,
                DisplaySourceBadge::Complete,
            ),
            mk_row(
                RunId::Telemetry(PathBuf::from("other_scen.json")),
                "Pasu Voltaic",
                5500,
                999.0,
                DisplaySourceBadge::Complete,
            ),
        ];
        rows[0].date_day = day_key(0); // 今日（第 1 天）
        rows[1].date_day = day_key(-29); // 第 30 天边界（含）
        rows[2].date_day = day_key(-30); // 第 31 天（剔除）
        rows[3].date_day = day_key(1); // 未来日（剔除）
        rows[4].date_day.clear(); // 缺日期（剔除）
        rows[5].date_day = day_key(0);

        let last30_all =
            trend_series(&rows, scen(), true, HistoryTrendDateRange::Last30Days, today);
        let epochs: Vec<u64> = last30_all.iter().map(|r| r.epoch_ms).collect();
        assert_eq!(epochs, vec![4000, 5000], "30天应包含 [today-29, today]");

        let last30_complete = trend_series(
            &rows,
            scen(),
            false,
            HistoryTrendDateRange::Last30Days,
            today,
        );
        assert_eq!(last30_complete.len(), 1);
        assert_eq!(last30_complete[0].epoch_ms, 5000);

        let all_dates = trend_series(&rows, scen(), true, HistoryTrendDateRange::All, today);
        assert_eq!(all_dates.len(), 5, "All 口径保留全部同项目对局");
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
        let today = parse_ymd_days("2026-12-10").unwrap();
        let series = trend_series(&rows, scen(), true, HistoryTrendDateRange::All, today);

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

    #[test]
    fn headless_date_range_switcher_emits_expected_actions() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        let rows = mixed_rows();
        let dual_pb = compute_dual_pb(&rows, scen());

        let click_label = |selected: HistoryTrendDateRange, target_label: &str| {
            let state = HistoryShellState {
                trend_date_range: selected,
                ..Default::default()
            };
            let base = || egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 400.0))),
                ..Default::default()
            };
            let out = ctx.run(base(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut action = None;
                    render_trend_strip(ui, UiLang::Zh, &rows, scen(), &dual_pb, &state, &mut action);
                });
            });
            let mut target_pos = None;
            for clipped in &out.shapes {
                if let egui::Shape::Text(t) = &clipped.shape {
                    if t.galley.text() == target_label {
                        target_pos = Some(t.galley.rect.translate(t.pos.to_vec2()).center());
                        break;
                    }
                }
            }
            let pos = target_pos.unwrap_or_else(|| panic!("未找到按钮文案 {target_label}"));

            let mut press = base();
            press.events.push(egui::Event::PointerMoved(pos));
            press.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            });
            let _ = ctx.run(press, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut action = None;
                    render_trend_strip(ui, UiLang::Zh, &rows, scen(), &dual_pb, &state, &mut action);
                });
            });

            let mut release = base();
            release.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            });
            let mut emitted = None;
            let _ = ctx.run(release, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_trend_strip(ui, UiLang::Zh, &rows, scen(), &dual_pb, &state, &mut emitted);
                });
            });
            emitted
        };

        assert_eq!(
            click_label(HistoryTrendDateRange::All, "30天"),
            Some(HistoryShellAction::SetTrendDateRange(
                HistoryTrendDateRange::Last30Days
            ))
        );
        assert_eq!(
            click_label(HistoryTrendDateRange::Last30Days, "全部"),
            Some(HistoryShellAction::SetTrendDateRange(
                HistoryTrendDateRange::All
            ))
        );
        assert_eq!(
            click_label(HistoryTrendDateRange::All, "均值辅助线"),
            Some(HistoryShellAction::ToggleTrendMa)
        );
    }

    #[test]
    fn density_tier_classifies_sparse_medium_dense_by_pixel_spacing() {
        assert_eq!(density_tier(600.0, 0), TrendDensityTier::Sparse);
        assert_eq!(density_tier(600.0, 1), TrendDensityTier::Sparse);
        assert_eq!(density_tier(-10.0, 50), TrendDensityTier::Sparse);
        assert_eq!(density_tier(f32::NAN, 50), TrendDensityTier::Sparse);

        // 600 / 29 ≈ 20.69 >= 10 -> Sparse
        assert_eq!(density_tier(600.0, 30), TrendDensityTier::Sparse);
        // 600 / 99 ≈ 6.06 in [4, 10) -> Medium
        assert_eq!(density_tier(600.0, 100), TrendDensityTier::Medium);
        // 600 / 259 ≈ 2.32 < 4 -> Dense
        assert_eq!(density_tier(600.0, 260), TrendDensityTier::Dense);
    }

    #[test]
    fn rolling_mean_preserves_length_and_smooths_edge_windows() {
        assert!(rolling_mean(&[], 3).is_empty());
        assert_eq!(rolling_mean(&[42.0], 3), vec![42.0]);

        let out = rolling_mean(&[10.0, 20.0, 30.0, 40.0], 1);
        assert_eq!(out.len(), 4);
        assert!((out[0] - 15.0).abs() < 1e-4); // [10, 20]
        assert!((out[1] - 20.0).abs() < 1e-4); // [10, 20, 30]
        assert!((out[2] - 30.0).abs() < 1e-4); // [20, 30, 40]
        assert!((out[3] - 35.0).abs() < 1e-4); // [30, 40]
    }

    #[test]
    fn pb_markers_skip_warmup_and_pin_all_time_pb() {
        // 30 局：前 15 局有递增高分（热身期不标），第 20 局突破 130，第 25 局全历史最高 140
        let rows: Vec<HistoryRunRow> = (0..30)
            .map(|i| {
                let score = if i < 15 {
                    100.0 + i as f32
                } else if i == 20 {
                    130.0
                } else if i == 25 {
                    140.0
                } else {
                    110.0
                };
                mk_row(
                    RunId::Official(format!("r_{i}")),
                    scen(),
                    1000 + i as u64,
                    score,
                    DisplaySourceBadge::OfficialPerf,
                )
            })
            .collect();
        let today = parse_ymd_days("2026-12-10").unwrap();
        let series = trend_series(&rows, scen(), true, HistoryTrendDateRange::All, today);
        let samples: Vec<(usize, f32)> = series
            .iter()
            .enumerate()
            .filter_map(|(i, r)| metric_value(r, HistoryTrendMetric::Score).map(|v| (i, v)))
            .collect();
        let dual_pb = compute_dual_pb(&rows, scen());

        let markers = compute_pb_markers(
            &series,
            &samples,
            HistoryTrendMetric::Score,
            HistoryTrendDateRange::All,
            &dual_pb,
        );
        assert_eq!(markers.len(), 30);
        // 前 15 局热身期不得标 is_running_pb
        assert!(markers[..15].iter().all(|m| !m.is_running_pb));
        assert!(markers[20].is_running_pb);
        assert!(markers[25].is_running_pb);
        assert!(markers[25].is_all_time_pb);
        assert_eq!(markers.iter().filter(|m| m.is_all_time_pb).count(), 1);

        // 非分数轴（Accuracy / Ttk）严禁标出任何 PB 金点
        let acc_markers = compute_pb_markers(
            &series,
            &samples,
            HistoryTrendMetric::Accuracy,
            HistoryTrendDateRange::All,
            &dual_pb,
        );
        assert!(acc_markers
            .iter()
            .all(|m| !m.is_all_time_pb && !m.is_running_pb));

        // 30 天视图中若全历史 PB（140.0）不在窗口内，即使窗口内次高分接近（139.97，差 0.03 <= 0.05），
        // 也严禁误标为全历史 PB（P1-01）
        let mut rows_near = rows.clone();
        rows_near[19].score = 139.97;
        let series_near = trend_series(&rows_near, scen(), true, HistoryTrendDateRange::All, today);
        let dual_near = compute_dual_pb(&rows_near, scen());
        let recent_only = &series_near[..20];
        let recent_samples: Vec<(usize, f32)> = recent_only
            .iter()
            .enumerate()
            .filter_map(|(i, r)| metric_value(r, HistoryTrendMetric::Score).map(|v| (i, v)))
            .collect();
        let recent_markers = compute_pb_markers(
            recent_only,
            &recent_samples,
            HistoryTrendMetric::Score,
            HistoryTrendDateRange::Last30Days,
            &dual_near,
        );
        assert!(recent_markers
            .iter()
            .all(|m| !m.is_all_time_pb && !m.is_running_pb));

        // 来源过滤掉官方 PB 后，完整采集次高分即使在 0.02 内也不得误标全历史 PB
        let mut rows_src = rows.clone();
        rows_src[24] = mk_row(
            RunId::Telemetry(PathBuf::from("comp_near.json")),
            scen(),
            1024,
            139.98,
            DisplaySourceBadge::Complete,
        );
        let dual_src = compute_dual_pb(&rows_src, scen());
        let complete_series =
            trend_series(&rows_src, scen(), false, HistoryTrendDateRange::All, today);
        let complete_samples: Vec<(usize, f32)> = complete_series
            .iter()
            .enumerate()
            .filter_map(|(i, r)| metric_value(r, HistoryTrendMetric::Score).map(|v| (i, v)))
            .collect();
        let complete_markers = compute_pb_markers(
            &complete_series,
            &complete_samples,
            HistoryTrendMetric::Score,
            HistoryTrendDateRange::All,
            &dual_src,
        );
        assert!(complete_markers.iter().all(|m| !m.is_all_time_pb));

        // 全合成数据（dual_pb.all_history_pb == None）：零全历史 PB 且零历次破纪录
        let mut synth_rows = rows.clone();
        for r in &mut synth_rows {
            r.is_synthetic = true;
        }
        let synth_dual = compute_dual_pb(&synth_rows, scen());
        assert!(synth_dual.all_history_pb.is_none());
        let synth_series: Vec<&HistoryRunRow> = synth_rows.iter().collect();
        let synth_samples: Vec<(usize, f32)> = synth_series
            .iter()
            .enumerate()
            .filter_map(|(i, r)| metric_value(r, HistoryTrendMetric::Score).map(|v| (i, v)))
            .collect();
        let synth_markers = compute_pb_markers(
            &synth_series,
            &synth_samples,
            HistoryTrendMetric::Score,
            HistoryTrendDateRange::All,
            &synth_dual,
        );
        assert!(synth_markers
            .iter()
            .all(|m| !m.is_all_time_pb && !m.is_running_pb));

        // 小幅真实破纪录（130.00 -> 130.02，> 1e-4）应被标记
        let mut small_inc = rows.clone();
        small_inc[21].score = 130.02;
        let small_series =
            trend_series(&small_inc, scen(), true, HistoryTrendDateRange::All, today);
        let small_samples: Vec<(usize, f32)> = small_series
            .iter()
            .enumerate()
            .filter_map(|(i, r)| metric_value(r, HistoryTrendMetric::Score).map(|v| (i, v)))
            .collect();
        let small_markers = compute_pb_markers(
            &small_series,
            &small_samples,
            HistoryTrendMetric::Score,
            HistoryTrendDateRange::All,
            &compute_dual_pb(&small_inc, scen()),
        );
        assert!(small_markers[21].is_running_pb);
    }

    #[test]
    fn hover_hits_hidden_official_node_in_dense_mode() {
        let rows: Vec<HistoryRunRow> = (0..260)
            .map(|i| {
                mk_row(
                    RunId::Official(format!("off_{i}")),
                    scen(),
                    1000 + i as u64,
                    90.0 + (i % 17) as f32,
                    DisplaySourceBadge::OfficialPerf,
                )
            })
            .collect();
        let today = parse_ymd_days("2026-12-10").unwrap();
        let series = trend_series(&rows, scen(), true, HistoryTrendDateRange::All, today);
        let plot_w = 600.0_f32;
        assert_eq!(density_tier(plot_w, series.len()), TrendDensityTier::Dense);

        let nodes: Vec<Pos2> = (0..series.len())
            .map(|i| Pos2::new((i as f32 / (series.len() - 1) as f32) * plot_w, 80.0))
            .collect();
        let target_idx = 123usize;
        let pointer = Pos2::new(nodes[target_idx].x + 0.4, 140.0);
        // 2D 距离超出 12pt，但横向距离 < 12pt，Dense 兜底仍能精确拾取并触发选局
        assert_eq!(nearest_node(pointer, &nodes, HIT_RADIUS), None);
        let hit = nearest_node_by_x(pointer.x, &nodes, HIT_RADIUS);
        assert_eq!(hit, Some(target_idx));
        assert_eq!(
            resolve_click_action(true, hit, &series),
            Some(HistoryShellAction::SelectRun(series[target_idx].id.clone()))
        );
    }

    #[test]
    fn headless_trend_strip_renders_last_30_days_empty_and_dense_all_series() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);

        // 仅有 40 天前的记录，在 30 天口径下应正常渲染空态提示
        let mut old_row = mk_row(
            RunId::Telemetry(PathBuf::from("old.json")),
            scen(),
            1000,
            110.0,
            DisplaySourceBadge::Complete,
        );
        old_row.date_day = crate::gui::pages::format_day_key(today_days_local() - 40);
        let old_rows = vec![old_row];
        let old_pb = compute_dual_pb(&old_rows, scen());
        let state_30d = HistoryShellState {
            trend_date_range: HistoryTrendDateRange::Last30Days,
            ..Default::default()
        };
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 400.0))),
            ..Default::default()
        };
        let out_empty = ctx.run(raw.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut action = None;
                render_trend_strip(
                    ui,
                    UiLang::Zh,
                    &old_rows,
                    scen(),
                    &old_pb,
                    &state_30d,
                    &mut action,
                );
            });
        });
        assert!(!out_empty.shapes.is_empty());

        // 180 局密集 All 序列，无截断也可正常渲染
        let dense_rows: Vec<HistoryRunRow> = (0..180)
            .map(|i| {
                mk_row(
                    RunId::Telemetry(PathBuf::from(format!("d{}.json", i))),
                    scen(),
                    1000 + i as u64,
                    80.0 + (i as f32 * 0.2),
                    DisplaySourceBadge::Complete,
                )
            })
            .collect();
        let dense_pb = compute_dual_pb(&dense_rows, scen());
        let state_all = HistoryShellState::default();
        let out_dense = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut action = None;
                render_trend_strip(
                    ui,
                    UiLang::Zh,
                    &dense_rows,
                    scen(),
                    &dense_pb,
                    &state_all,
                    &mut action,
                );
            });
        });
        assert!(!out_dense.shapes.is_empty());
    }

    #[test]
    fn dense_all_pb_only_predicate_matches_only_all_and_dense() {
        assert!(is_dense_all_pb_only(
            HistoryTrendDateRange::All,
            TrendDensityTier::Dense
        ));
        assert!(!is_dense_all_pb_only(
            HistoryTrendDateRange::All,
            TrendDensityTier::Medium
        ));
        assert!(!is_dense_all_pb_only(
            HistoryTrendDateRange::All,
            TrendDensityTier::Sparse
        ));
        for tier in [
            TrendDensityTier::Sparse,
            TrendDensityTier::Medium,
            TrendDensityTier::Dense,
        ] {
            assert!(!is_dense_all_pb_only(
                HistoryTrendDateRange::Last30Days,
                tier
            ));
        }
    }

    #[test]
    fn headless_dense_all_hides_non_pb_nodes_and_keeps_pb_markers() {
        fn count_shapes(
            shape: &egui::Shape,
            accent_circles: &mut usize,
            gold_circles: &mut usize,
            diamonds: &mut usize,
        ) {
            match shape {
                egui::Shape::Vec(items) => items
                    .iter()
                    .for_each(|s| count_shapes(s, accent_circles, gold_circles, diamonds)),
                egui::Shape::Circle(c) => {
                    if c.fill == palette::accent() {
                        *accent_circles += 1;
                    } else if c.fill == palette::GOLD {
                        *gold_circles += 1;
                    }
                }
                egui::Shape::Path(p)
                    if p.closed
                        && (p.stroke.color == eframe::epaint::ColorMode::Solid(palette::AMBER)
                            || p.stroke.color
                                == eframe::epaint::ColorMode::Solid(palette::VIOLET)) =>
                {
                    *diamonds += 1;
                }
                _ => {}
            }
        }

        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        let today = today_days_local();
        let day_today = crate::gui::pages::format_day_key(today);
        // 260 局全部落在今日，包含完整采集、官方、缺帧与仅回填，确保 660pt 宽下为 Dense
        let rows: Vec<HistoryRunRow> = (0..260)
            .map(|i| {
                let badge = match i % 4 {
                    0 => DisplaySourceBadge::Complete,
                    1 => DisplaySourceBadge::OfficialPerf,
                    2 => DisplaySourceBadge::IncompleteTelemetry,
                    _ => DisplaySourceBadge::RawInputBackfill,
                };
                let mut r = mk_row(
                    RunId::Telemetry(PathBuf::from(format!("mix_{i}.json"))),
                    scen(),
                    1000 + i as u64,
                    80.0 + if i == 200 { 60.0 } else { (i % 20) as f32 },
                    badge,
                );
                r.date_day = day_today.clone();
                r
            })
            .collect();
        let dual_pb = compute_dual_pb(&rows, scen());

        let run_and_count = |state: &HistoryShellState| {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(660.0, 400.0))),
                ..Default::default()
            };
            let out = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut action = None;
                    render_trend_strip(ui, UiLang::Zh, &rows, scen(), &dual_pb, state, &mut action);
                });
            });
            let (mut accent_c, mut gold_c, mut diamonds) = (0, 0, 0);
            for cs in &out.shapes {
                count_shapes(&cs.shape, &mut accent_c, &mut gold_c, &mut diamonds);
            }
            (accent_c, gold_c, diamonds)
        };

        // 1) All + Dense + 无选中态：只显示 PB 金点，隐藏其余完整采集圆点与菱形
        let state_all = HistoryShellState::default();
        let (accent_all, gold_all, diamonds_all) = run_and_count(&state_all);
        assert!(gold_all >= 1, "All + Dense 必须保留金色 PB 节点");
        assert_eq!(accent_all, 0, "All + Dense 常态应隐藏非 PB 完整采集点");
        assert_eq!(diamonds_all, 0, "All + Dense 常态应隐藏缺帧/回填菱形");

        // 2) 选中第 0 局（Complete）时，选中态仍必须显现完整采集聚焦圆
        let state_selected = HistoryShellState {
            selected_run_id: Some(rows[0].id.clone()),
            ..Default::default()
        };
        let (accent_sel, _, _) = run_and_count(&state_selected);
        assert_eq!(accent_sel, 1, "选中态仍应显现该局完整来源节点");

        // 3) 切换到 Last30Days（虽同为 Dense，但非 All 口径）：完整采集与菱形仍照常绘制
        let state_30d = HistoryShellState {
            trend_date_range: HistoryTrendDateRange::Last30Days,
            ..Default::default()
        };
        let (accent_30d, _, diamonds_30d) = run_and_count(&state_30d);
        assert!(accent_30d > 0 && diamonds_30d > 0, "30天视图仍保留完整采集与菱形");
    }

    #[test]
    fn ma_guide_color_maintains_high_contrast_across_cool_and_warm_accents() {
        let cool = ma_guide_color(Color32::from_rgb(10, 132, 255));
        assert_eq!(cool, palette::ORANGE);
        assert!(palette::wcag_contrast(cool, palette::BG_CANVAS) >= 5.0);

        let warm = ma_guide_color(palette::ORANGE);
        assert_eq!(warm, palette::TEAL);
        assert!(palette::wcag_contrast(warm, palette::BG_CANVAS) >= 5.0);
    }

    #[test]
    fn rolling_mean_prefix_sum_handles_non_finite_and_large_dense_series() {
        let vals = vec![10.0, f32::NAN, 20.0, 30.0, f32::INFINITY, 40.0];
        let out = rolling_mean(&vals, 1);
        assert!((out[0] - 10.0).abs() < 1e-4);
        assert!((out[1] - 15.0).abs() < 1e-4); // (10 + 20) / 2
        assert!((out[2] - 25.0).abs() < 1e-4); // (20 + 30) / 2
        assert!((out[3] - 25.0).abs() < 1e-4); // (20 + 30) / 2
        assert!((out[4] - 35.0).abs() < 1e-4); // (30 + 40) / 2
        assert!((out[5] - 40.0).abs() < 1e-4);

        let large: Vec<f32> = (0..1000).map(|i| 100.0 + (i % 13) as f32).collect();
        let res = rolling_mean(&large, 35);
        assert_eq!(res.len(), 1000);
        let expected_mid = large[465..=535].iter().sum::<f32>() / 71.0;
        assert!((res[500] - expected_mid).abs() < 1e-3);
    }

    #[test]
    fn hover_click_maps_sample_index_to_series_index_with_missing_ttk() {
        // 混合来源：官方局无 TTK，故 samples 下标与 series 下标不同
        let rows = mixed_rows();
        let today = parse_ymd_days("2026-12-10").unwrap();
        let series = trend_series(&rows, scen(), true, HistoryTrendDateRange::All, today);
        let samples: Vec<(usize, f32)> = series
            .iter()
            .enumerate()
            .filter_map(|(i, r)| metric_value(r, HistoryTrendMetric::Ttk).map(|v| (i, v)))
            .collect();
        assert_eq!(samples.len(), 2);
        // series[0]=c1(Complete), series[1]=inc(IncompleteTelemetry), series[2]=off_csv, series[3]=c3(Complete)
        assert_eq!(samples[1].0, 3);
        let mapped_series_idx = samples.get(1).map(|(idx, _)| *idx);
        assert_eq!(
            resolve_click_action(true, mapped_series_idx, &series),
            Some(HistoryShellAction::SelectRun(series[3].id.clone()))
        );
    }

    #[test]
    fn headless_dense_all_isolated_ttk_sample_remains_visible() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        // 220 局，奇数局有 TTK（全是孤立单点区段），偶数局官方缺 TTK
        let rows: Vec<HistoryRunRow> = (0..220)
            .map(|i| {
                let badge = if i % 2 == 0 {
                    DisplaySourceBadge::OfficialPerf
                } else {
                    DisplaySourceBadge::Complete
                };
                mk_row(
                    RunId::Telemetry(PathBuf::from(format!("iso_{i}.json"))),
                    scen(),
                    1000 + i as u64,
                    100.0,
                    badge,
                )
            })
            .collect();
        let dual_pb = compute_dual_pb(&rows, scen());
        let state = HistoryShellState {
            trend_metric: HistoryTrendMetric::Ttk,
            trend_date_range: HistoryTrendDateRange::All,
            ..Default::default()
        };
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(660.0, 400.0))),
            ..Default::default()
        };
        let out = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut action = None;
                render_trend_strip(ui, UiLang::Zh, &rows, scen(), &dual_pb, &state, &mut action);
            });
        });
        let isolated_dot = palette::tint(palette::accent(), 185);
        let mut count = 0usize;
        fn walk(shape: &egui::Shape, target: Color32, count: &mut usize) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, target, count)),
                egui::Shape::Circle(c) if c.fill == target => *count += 1,
                _ => {}
            }
        }
        out.shapes
            .iter()
            .for_each(|cs| walk(&cs.shape, isolated_dot, &mut count));
        assert_eq!(count, 110, "孤立单点在 All + Dense 非分数轴必须保留轻量小点");

        // P2-06：Last30Days + Dense + Accuracy 下，孤立官方样本也必须保留轻量小点
        let day_today = crate::gui::pages::format_day_key(today_days_local());
        let off_rows: Vec<HistoryRunRow> = (0..220)
            .map(|i| {
                let mut r = mk_row(
                    RunId::Official(format!("off_iso_{i}")),
                    scen(),
                    2000 + i as u64,
                    100.0,
                    DisplaySourceBadge::OfficialPerf,
                );
                r.date_day = day_today.clone();
                r.accuracy_pct = if i % 2 == 0 { Some(85.0) } else { None };
                r
            })
            .collect();
        let off_pb = compute_dual_pb(&off_rows, scen());
        let off_state = HistoryShellState {
            trend_metric: HistoryTrendMetric::Accuracy,
            trend_date_range: HistoryTrendDateRange::Last30Days,
            ..Default::default()
        };
        let off_raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(660.0, 400.0))),
            ..Default::default()
        };
        let off_out = ctx.run(off_raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut action = None;
                render_trend_strip(
                    ui,
                    UiLang::Zh,
                    &off_rows,
                    scen(),
                    &off_pb,
                    &off_state,
                    &mut action,
                );
            });
        });
        let off_dot = palette::tint(palette::TEXT_SECONDARY, 165);
        let mut off_count = 0usize;
        off_out
            .shapes
            .iter()
            .for_each(|cs| walk(&cs.shape, off_dot, &mut off_count));
        assert_eq!(
            off_count, 110,
            "Last30Days + Dense 下孤立官方样本必须保留轻量小点"
        );
    }

    #[test]
    fn headless_last_30_days_distinguishes_no_runs_vs_missing_metric_hint() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        let today = today_days_local();

        // 情况 A：30 天内真无记录（仅有 40 天前）
        let mut old = mk_row(
            RunId::Official("old".into()),
            scen(),
            1000,
            100.0,
            DisplaySourceBadge::OfficialPerf,
        );
        old.date_day = crate::gui::pages::format_day_key(today - 40);
        let rows_a = vec![old];
        let pb_a = compute_dual_pb(&rows_a, scen());
        let texts_a = super::super::tests::visible_texts(700.0, 1.0, |ui| {
            let state = HistoryShellState {
                trend_date_range: HistoryTrendDateRange::Last30Days,
                ..Default::default()
            };
            render_trend_strip(ui, UiLang::Zh, &rows_a, scen(), &pb_a, &state, &mut None);
        });
        assert!(texts_a
            .iter()
            .any(|(s, _, _)| s.contains("近 30 天内暂无记录")));

        // 情况 B：30 天内有官方记录，但全缺 TTK
        let mut recent_off = mk_row(
            RunId::Official("rec_off".into()),
            scen(),
            2000,
            110.0,
            DisplaySourceBadge::OfficialPerf,
        );
        recent_off.date_day = crate::gui::pages::format_day_key(today);
        let rows_b = vec![recent_off];
        let pb_b = compute_dual_pb(&rows_b, scen());
        let texts_b = super::super::tests::visible_texts(700.0, 1.0, |ui| {
            let state = HistoryShellState {
                trend_metric: HistoryTrendMetric::Ttk,
                trend_date_range: HistoryTrendDateRange::Last30Days,
                ..Default::default()
            };
            render_trend_strip(ui, UiLang::Zh, &rows_b, scen(), &pb_b, &state, &mut None);
        });
        assert!(texts_b
            .iter()
            .any(|(s, _, _)| s.contains("近 30 天的记录缺少当前指标")));
    }
}
