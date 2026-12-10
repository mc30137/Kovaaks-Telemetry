//! 独立一级页面：「概览 (Overview · 图表视觉仪表盘)」与「评分 (In-App Rating)」（`src/gui/pages.rs`）。
//!
//! 设计原则：
//! - **概览页**采用 RefleK's 极简暗色 Bento 栅格，以原生矢量图形（火焰/靶心/仪表微图标、
//!   7 日热身折线、最近训练项目横向条形统计图、本月训练日历热力网格、Catmull-Rom 最近分数样条图、
//!   表现-灵敏度散点图、会话场景构成甜甜圈图）为核心，减少文字阅读疲劳；
//! - **评分页**承载应用内六维雷达图、分项得分卡、0–100 手部紧张度（含 10 段走势）、
//!   教练诊断与 ±8% 灵敏度适配参考；
//! - 所有应用内评分严格仅限前端渲染与便携离线 HTML 战报导出，绝不写入任何导出给 AI Coach 的 JSON。

#![allow(float_literal_f32_fallback)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Layout, Margin, Pos2, Rect, RichText, Rounding, Sense,
    Stroke, Vec2,
};

use crate::collector::sensitivity::scale_display_name;
use crate::gui::data::{
    collect_available_scenarios_by_recency, is_backfill_coordinate_system,
    is_synthetic_scenario_hash, normalize_scenario_key, ScenarioCategory, SessionSummaryEntry,
};
use crate::gui::html_report::export_html_report_to_dir;
use crate::gui::i18n::{tr, UiLang};
use crate::gui::local_insights::{
    aggregate_period_insights, compute_local_session_insights, FocusYAxisHint,
    HandTensionInsight, LocalSessionInsights,
};
use crate::gui::official_history::HistoryRunRow;
use crate::gui::settings::{find_grip_preset, AppUiMode};
use crate::gui::theme::{palette, type_scale, RichTextExt};
use crate::gui::widgets::{
    draw_dashed_line, render_mini_pill, render_section_card, render_section_card_with_badge,
    render_segmented_pill_bar, show_tinted_notice, truncate_str,
};
use crate::types::{AiCoachSessionReport, SensitivityMeta};

/// 概览 / 评分页面回传给主应用的导航与交互动作
#[derive(Debug, Default)]
pub(crate) struct PageNavActions {
    pub select_session_path: Option<PathBuf>,
    pub go_history: bool,
    pub go_rating: bool,
    pub go_settings: bool,
    pub go_ai_coach: bool,
    pub jump_to_replay_shot: Option<u32>,
    pub jump_to_shot: Option<(u32, FocusYAxisHint)>,
    /// 概览页训练日历的「每日目标局数」被用户改动，需要主应用落盘持久化
    pub daily_goal_changed: bool,
}

/// 概览散点图的时间筛选范围
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverviewScatterScope {
    Last7Days,
    Last30Days,
    AllTime,
}

/// 概览散点图的纵轴指标
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverviewScatterMetric {
    Score,
    Accuracy,
}

/// 会话场景构成甜甜圈的统计范围
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverviewCompScope {
    LatestDay,
    AllTime,
}

/// 「最近训练项目」统计图的时间范围（一天 = 今天自然日，一周 = 近 7 天，一个月 = 近 30 天）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverviewTrendScope {
    Day,
    Week,
    Month,
    Custom,
}

/// 「最近训练项目」统计图的横向条形指标
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverviewTrendMetric {
    /// 训练局数
    Runs,
    /// 累计训练时长（分钟）
    Playtime,
    /// 官方分数均值
    AvgScore,
}

/// 概览页只读「官方历史活跃」摘要。
///
/// 只统计**官方独有**记录（`.perf` / `Stats.csv` 中未与本地遥测合并的局），
/// 仅用于概览页顶部一条只读提示，**绝不参与**概览页的分数、命中率、训练日历、
/// 散点图与 PB 计算（v2 架构裁决 2：官方历史与遥测统计严格隔离）。
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct OfficialActivitySummary {
    /// 官方独有局总数（已排除空局）
    pub(crate) runs: usize,
    /// 近 7 个本地自然日内的官方独有局数
    pub(crate) runs_7d: usize,
    /// 官方独有局涉及的项目数
    pub(crate) scenarios: usize,
    /// 官方独有局最高分
    pub(crate) best_score: f32,
    /// 最高分对应的项目名（空串表示未知）
    pub(crate) best_scenario: String,
    /// 最近一局的本地短时间标签
    pub(crate) latest_label: String,
}

impl OfficialActivitySummary {
    /// 从统一只读历史行提取官方活跃统计；无官方独有局时返回 `None`。
    ///
    /// `today_days` 与概览日历同为**本地自然日**口径（`today_days_local()`）。
    pub(crate) fn from_rows(rows: &[HistoryRunRow], today_days: i64) -> Option<Self> {
        let mut summary = Self::default();
        let mut scenarios: BTreeSet<&str> = BTreeSet::new();
        let mut best = f32::NEG_INFINITY;
        for row in rows {
            if !row.badge.is_official() || row.is_empty_run {
                continue;
            }
            summary.runs += 1;
            if summary.latest_label.is_empty() {
                // 行已按 `epoch_ms DESC` 排序，首个官方独有行即最近一局
                summary.latest_label = row.date_label.clone();
            }
            if !row.scenario_key.is_empty() {
                scenarios.insert(row.scenario_key.as_str());
            }
            if let Some(day) = parse_ymd_days(&row.date_day) {
                if day >= today_days - 6 && day <= today_days {
                    summary.runs_7d += 1;
                }
            }
            if row.score > best {
                best = row.score;
                summary.best_score = row.score;
                summary.best_scenario = row.scenario_name.clone();
            }
        }
        if summary.runs == 0 {
            return None;
        }
        summary.scenarios = scenarios.len();
        Some(summary)
    }
}

/// 概览页面交互状态（由主应用持久化保留）
#[derive(Debug, Clone)]
pub(crate) struct OverviewUiState {
    pub daily_goal: usize,
    pub scatter_scope: OverviewScatterScope,
    pub scatter_metric: OverviewScatterMetric,
    pub comp_scope: OverviewCompScope,
    /// 最近训练项目统计图的时间范围
    pub trend_scope: OverviewTrendScope,
    /// 最近训练项目统计图的条形指标
    pub trend_metric: OverviewTrendMetric,
    /// 自定义范围起始日（`"YYYY-MM-DD"`，空串表示尚未填写）
    pub trend_custom_start: String,
    /// 自定义范围结束日（`"YYYY-MM-DD"`，空串表示尚未填写）
    pub trend_custom_end: String,
    /// 训练日历当前查看的月份 `(年, 月)`；`None` 表示跟随系统当前月
    pub calendar_month: Option<(i64, u32)>,
    /// 只读官方活跃统计（由主应用在历史行重建时注入，`None` = 未启用或无官方记录）
    pub official_activity: Option<OfficialActivitySummary>,
}

impl Default for OverviewUiState {
    fn default() -> Self {
        Self {
            daily_goal: 20,
            scatter_scope: OverviewScatterScope::AllTime,
            scatter_metric: OverviewScatterMetric::Score,
            comp_scope: OverviewCompScope::LatestDay,
            trend_scope: OverviewTrendScope::Week,
            trend_metric: OverviewTrendMetric::Runs,
            trend_custom_start: String::new(),
            trend_custom_end: String::new(),
            calendar_month: None,
            official_activity: None,
        }
    }
}

/// 评分页评估周期（单局 / 一天 / 一周 / 一个月 / 自定义 / 全部时间）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RatingTimeScope {
    SingleSession,
    Day,
    Week,
    Month,
    Custom,
    AllTime,
}

impl Default for RatingTimeScope {
    fn default() -> Self {
        Self::SingleSession
    }
}

/// 单局评分缓存键：`(文件路径, 修改时间戳, 语言索引, 握法, 备用cm360*100)`
type RatingCacheKey = (PathBuf, u64, u8, String, i64);

/// 评分页面交互状态与惰性单局评分缓存（由主应用持久化保留）
#[derive(Debug, Default)]
pub(crate) struct RatingUiState {
    pub scope: RatingTimeScope,
    /// 自定义日期范围起始日（`"YYYY-MM-DD"`，空串表示尚未填写）
    pub custom_start: String,
    /// 自定义日期范围结束日（`"YYYY-MM-DD"`，空串表示尚未填写）
    pub custom_end: String,
    /// 按训练项目筛选（`None` = 全部项目）
    pub selected_scenario: Option<String>,
    /// 多局周期聚合用的单局评分缓存（避免重复读取 JSON 文件）
    insights_cache: HashMap<RatingCacheKey, Option<LocalSessionInsights>>,
}

impl RatingUiState {
    /// 清空已缓存的单局评分（切换数据目录或强制刷新时调用）
    pub(crate) fn clear_cache(&mut self) {
        self.insights_cache.clear();
    }
}

/// 解析评分页时间周期对应的本地自然日闭区间；单局与全部时间返回 `None`
pub(crate) fn resolve_rating_date_range(
    scope: RatingTimeScope,
    custom_start: &str,
    custom_end: &str,
    today: i64,
) -> Option<(i64, i64)> {
    match scope {
        RatingTimeScope::SingleSession | RatingTimeScope::AllTime => None,
        RatingTimeScope::Day => Some((today, today)),
        RatingTimeScope::Week => Some((today - 6, today)),
        RatingTimeScope::Month => Some((today - 29, today)),
        RatingTimeScope::Custom => Some(resolve_trend_range(
            OverviewTrendScope::Custom,
            custom_start,
            custom_end,
            today,
        )),
    }
}

/// 判断单局摘要是否满足评分准入口径（仅完整 3D 遥测局，排除空局/缺帧/回填/合成演示）。
fn is_rating_eligible_summary(s: &SessionSummaryEntry) -> bool {
    !s.is_empty_run && !s.is_incomplete && !s.is_backfill && !s.is_synthetic
}

/// 判断单局完整报告是否满足评分准入口径（排除空局、缺帧、回填与合成局）。
fn is_rating_eligible_report(rep: &AiCoachSessionReport) -> bool {
    let ic = &rep.session_meta.integrity_check;
    let is_empty = ic.official_shots_fired.max(ic.telemetry_shots_fired) == 0;
    !is_empty
        && !ic.incomplete_frame_data
        && !ic.incomplete_frames()
        && !is_backfill_coordinate_system(&rep.accuracy_heatmap.coordinate_system)
        && !is_synthetic_scenario_hash(&rep.session_meta.scenario_hash)
}

/// 根据周期和训练项目筛选评分候选对局（自动剔除空局、缺帧、回填与合成局）
pub(crate) fn filter_rating_sessions<'a>(
    sessions: &'a [SessionSummaryEntry],
    scope: RatingTimeScope,
    custom_start: &str,
    custom_end: &str,
    selected_scenario: Option<&str>,
    today: i64,
) -> Vec<&'a SessionSummaryEntry> {
    let range = resolve_rating_date_range(scope, custom_start, custom_end, today);
    let target_scen = selected_scenario.map(str::trim).filter(|s| !s.is_empty());
    sessions
        .iter()
        .filter(|s| is_rating_eligible_summary(s))
        .filter(|s| match target_scen {
            Some(scen) => s.scenario_name.trim() == scen,
            None => true,
        })
        .filter(|s| match range {
            Some((d0, d1)) => parse_ymd_days(&s.date_day).is_some_and(|d| d >= d0 && d <= d1),
            None => true,
        })
        .collect()
}

pub(crate) fn score_accent(score: u8) -> Color32 {
    if score >= 86 {
        palette::GREEN
    } else if score >= 74 {
        palette::accent()
    } else if score >= 62 {
        palette::AMBER
    } else {
        palette::RED
    }
}

fn tension_accent(level: &str) -> Color32 {
    match level {
        "relaxed" => palette::GREEN,
        "mild" => palette::accent(),
        "high" => palette::AMBER,
        _ => palette::RED,
    }
}

/// 将数值格式化为紧凑短字符串（例如 `12530 -> 12.5k`，`102 -> 102`）
pub(crate) fn format_compact_number(v: f32) -> String {
    if !v.is_finite() {
        return "—".to_string();
    }
    let abs = v.abs();
    if abs >= 1_000_000.0 {
        format!("{:.1}M", v / 1_000_000.0)
    } else if abs >= 1_000.0 {
        format!("{:.1}k", v / 1_000.0)
    } else if (v - v.round()).abs() < 0.05 {
        format!("{:.0}", v)
    } else {
        format!("{:.1}", v)
    }
}

/// 将时长秒数格式化为可读短文本（`<1m` / `23m` / `1h 12m`）
fn format_duration_compact(sec: f64) -> String {
    if !sec.is_finite() || sec <= 0.0 {
        return "0m".to_string();
    }
    if sec < 60.0 {
        return "<1m".to_string();
    }
    let mins = (sec / 60.0).round() as u64;
    if mins < 60 {
        format!("{}m", mins)
    } else {
        format!("{}h {}m", mins / 60, mins % 60)
    }
}

/// 将 `"YYYY-MM-DD"` 转为自公元 0 年起的连续天数，用于准确计算连续训练天数（Streak）
pub(crate) fn parse_ymd_days(day: &str) -> Option<i64> {
    let b = day.trim().as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let y: i64 = day[0..4].parse().ok()?;
    let m: i64 = day[5..7].parse().ok()?;
    let d: i64 = day[8..10].parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y_adj = y - if m <= 2 { 1 } else { 0 };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = y_adj - era * 400;
    let m_adj = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * m_adj + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146097 + doe - 719468)
}

/// 计算从最新训练日期起连续打卡的训练天数（至少有 1 局记 1 天）
pub(crate) fn compute_training_streak_days(sessions: &[SessionSummaryEntry]) -> usize {
    let mut days_desc: Vec<i64> = sessions
        .iter()
        .filter(|s| !s.is_empty_run)
        .filter_map(|s| parse_ymd_days(&s.date_day))
        .collect::<BTreeSet<i64>>()
        .into_iter()
        .collect();
    if days_desc.is_empty() {
        return 0;
    }
    days_desc.sort_by(|a, b| b.cmp(a));
    let mut streak = 1usize;
    for w in days_desc.windows(2) {
        if w[0] - w[1] == 1 {
            streak += 1;
        } else {
            break;
        }
    }
    streak
}

/// 由自 1970-01-01 起的连续天数反解 `(年, 月, 日)`（`parse_ymd_days` 的逆运算）
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (y + i64::from(m <= 2), m, d)
}

/// 将连续天数格式化为 `"YYYY-MM-DD"` 日期键
pub(crate) fn format_day_key(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{:04}-{:02}-{:02}", y, m, d)
}

/// 当前系统本地时刻对应的自然日连续天数。
///
/// 口径说明：`SessionSummaryEntry::date_day` 由 `format_epoch_ms_short_local` 生成，
/// 因此这里同样按本机系统时区自然日取整，保证日历 / 统计图与历史记录日期筛选、连续训练天数完全一致。
pub(crate) fn today_days_local() -> i64 {
    let (y, m, d) = crate::gui::data::today_local_ymd();
    parse_ymd_days(&format!("{:04}-{:02}-{:02}", y, m, d)).unwrap_or(0)
}

/// 某年某月的天数（含格里高利闰年规则）
pub(crate) fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
            if leap {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

/// 该连续天数是周几（`0 = 周一` … `6 = 周日`；1970-01-01 为周四）
pub(crate) fn weekday_mon0(days: i64) -> usize {
    (days + 3).rem_euclid(7) as usize
}

/// 按自然日聚合有效局数（键为自 1970-01-01 起的连续天数）
fn runs_per_day(pool: &[&SessionSummaryEntry]) -> BTreeMap<i64, usize> {
    let mut map: BTreeMap<i64, usize> = BTreeMap::new();
    for s in pool {
        if let Some(d) = parse_ymd_days(&s.date_day) {
            *map.entry(d).or_insert(0) += 1;
        }
    }
    map
}

/// 线性插值两个颜色（`t` 自动钳制到 `0.0..=1.0`）
fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

/// 训练日历「当日局数」徽章底色：半透明深墨，压在灰 / 强调色 / 绿任意格子底色上都能压暗出稳定对比
const CALENDAR_COUNT_CHIP: Color32 = Color32::from_rgba_premultiplied(8, 9, 11, 175);
/// 训练日历「当日局数」数字色：Apple Ice Cyan，与日期数字（深墨 / 近白 / 暗灰）明确区分，
/// 且在石墨深灰 / 强调色 / 绿等徽章底色上保持足够亮度差。
const CALENDAR_COUNT_TEXT: Color32 = Color32::from_rgb(100, 210, 255);

/// 训练日历单元格配色：无训练 = 灰色；有训练时按达成度由灰渐变到当前强调色；
/// 达标（>= 目标）= Apple 系统绿色。渐变跟随预设实时联动。
fn goal_cell_color(runs: usize, goal: usize) -> Color32 {
    if runs == 0 {
        return palette::BG_CARD_ALT;
    }
    let ratio = runs as f32 / goal.max(1) as f32;
    if ratio >= 1.0 {
        return palette::GREEN;
    }
    lerp_color(Color32::from_rgb(62, 66, 78), palette::accent(), ratio)
}

/// 解析「最近训练项目」统计图的时间范围，返回闭区间 `(起始日, 结束日)` 连续天数。
///
/// 自定义范围任一端解析失败时安全回退为近 7 天；起止倒置时自动交换。
fn resolve_trend_range(
    scope: OverviewTrendScope,
    custom_start: &str,
    custom_end: &str,
    today: i64,
) -> (i64, i64) {
    match scope {
        OverviewTrendScope::Day => (today, today),
        OverviewTrendScope::Week => (today - 6, today),
        OverviewTrendScope::Month => (today - 29, today),
        OverviewTrendScope::Custom => {
            match (parse_ymd_days(custom_start), parse_ymd_days(custom_end)) {
                (Some(a), Some(b)) => {
                    if a <= b {
                        (a, b)
                    } else {
                        (b, a)
                    }
                }
                _ => (today - 6, today),
            }
        }
    }
}

/// 「最近训练项目」统计图中单个场景的聚合行
#[derive(Debug, Clone)]
struct ScenarioTrendRow {
    /// 展示用场景名（取该归一化键下最新一局的原始名）
    name: String,
    category: ScenarioCategory,
    runs: usize,
    playtime_sec: f64,
    score_sum: f32,
    score_cnt: usize,
    best_score: f32,
    /// 该项目最新一局的路径，用于点击条形跳转到历史记录
    latest_path: PathBuf,
}

impl ScenarioTrendRow {
    /// 按当前选择的指标取值（局数 / 分钟 / 均分）
    fn metric_value(&self, metric: OverviewTrendMetric) -> f32 {
        match metric {
            OverviewTrendMetric::Runs => self.runs as f32,
            OverviewTrendMetric::Playtime => (self.playtime_sec / 60.0) as f32,
            OverviewTrendMetric::AvgScore => {
                if self.score_cnt == 0 {
                    0.0
                } else {
                    self.score_sum / self.score_cnt as f32
                }
            }
        }
    }
}

/// 将范围内对局按归一化场景键聚合成统计行（入参需按时间倒序，保证首见即最新）
fn aggregate_scenario_trend(pool: &[&SessionSummaryEntry]) -> Vec<ScenarioTrendRow> {
    let mut order: Vec<String> = Vec::new();
    let mut map: BTreeMap<String, ScenarioTrendRow> = BTreeMap::new();
    for s in pool {
        let key = normalize_scenario_key(&s.scenario_name);
        if key.is_empty() {
            continue;
        }
        let row = map.entry(key.clone()).or_insert_with(|| {
            order.push(key.clone());
            ScenarioTrendRow {
                name: s.scenario_name.clone(),
                category: s.category,
                runs: 0,
                playtime_sec: 0.0,
                score_sum: 0.0,
                score_cnt: 0,
                best_score: 0.0,
                latest_path: s.path.clone(),
            }
        });
        row.runs += 1;
        row.playtime_sec += s.duration_sec.max(0.0);
        if s.official_score.is_finite() && s.official_score > 0.0 {
            row.score_sum += s.official_score;
            row.score_cnt += 1;
            row.best_score = row.best_score.max(s.official_score);
        }
    }
    order
        .into_iter()
        .filter_map(|k| map.remove(&k))
        .collect()
}

#[derive(Clone, Copy)]
enum MicroIcon {
    Clock,
    Gamepad,
    Flame,
    Wave,
    Target,
    Gauge,
    /// 散点分布（三个错落圆点）
    Scatter,
    /// 构成环（同心双环）
    Donut,
}

fn draw_micro_icon(ui: &mut egui::Ui, icon: MicroIcon, color: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
    let p = ui.painter();
    let c = r.center();
    let stroke = Stroke::new(1.35, color);
    match icon {
        MicroIcon::Clock => {
            p.circle_stroke(c, 5.5, stroke);
            p.line_segment([c, Pos2::new(c.x, c.y - 3.2)], stroke);
            p.line_segment([c, Pos2::new(c.x + 2.5, c.y + 1.2)], stroke);
        }
        MicroIcon::Gamepad => {
            let rect = Rect::from_center_size(c, Vec2::new(11.0, 6.8));
            p.rect_stroke(rect, Rounding::same(3.0), stroke);
            p.circle_filled(Pos2::new(c.x - 2.6, c.y), 1.0, color);
            p.circle_filled(Pos2::new(c.x + 2.6, c.y - 1.0), 0.9, color);
            p.circle_filled(Pos2::new(c.x + 2.6, c.y + 1.0), 0.9, color);
        }
        MicroIcon::Flame => {
            let pts = vec![
                Pos2::new(c.x, c.y - 5.5),
                Pos2::new(c.x + 3.8, c.y + 0.5),
                Pos2::new(c.x + 2.4, c.y + 4.8),
                Pos2::new(c.x - 2.4, c.y + 4.8),
                Pos2::new(c.x - 3.8, c.y + 0.5),
            ];
            p.add(egui::Shape::closed_line(pts, stroke));
        }
        MicroIcon::Wave => {
            let pts = vec![
                Pos2::new(c.x - 5.5, c.y + 1.0),
                Pos2::new(c.x - 2.5, c.y - 3.0),
                Pos2::new(c.x, c.y + 2.5),
                Pos2::new(c.x + 2.8, c.y - 4.0),
                Pos2::new(c.x + 5.5, c.y),
            ];
            p.add(egui::Shape::line(pts, stroke));
        }
        MicroIcon::Target => {
            p.circle_stroke(c, 5.2, stroke);
            p.circle_stroke(c, 2.2, stroke);
        }
        MicroIcon::Gauge => {
            let mut arc = Vec::with_capacity(11);
            for i in 0..=10 {
                let ang = std::f32::consts::PI + (i as f32 / 10.0) * std::f32::consts::PI;
                arc.push(Pos2::new(c.x + 5.2 * ang.cos(), c.y + 2.0 + 5.2 * ang.sin()));
            }
            p.add(egui::Shape::line(arc, stroke));
            p.line_segment(
                [Pos2::new(c.x, c.y + 2.0), Pos2::new(c.x + 3.0, c.y - 1.8)],
                stroke,
            );
        }
        MicroIcon::Scatter => {
            // 三个错落圆点暗示散点分布（填充点比描边在小尺寸下更清晰）
            p.circle_filled(Pos2::new(c.x - 3.4, c.y + 2.6), 1.3, color);
            p.circle_filled(Pos2::new(c.x - 0.4, c.y - 3.0), 1.3, color);
            p.circle_filled(Pos2::new(c.x + 3.2, c.y + 0.6), 1.3, color);
        }
        MicroIcon::Donut => {
            p.circle_stroke(c, 5.3, stroke);
            p.circle_stroke(c, 2.4, stroke);
        }
    }
}

/// 可点击 Bento 卡片的悬停强调描边与手型光标。
///
/// 概览页「上次训练」「表现」两张微卡整卡可点，但卡片本身是静态视觉块；
/// 悬停时补一圈 `accent()` 描边并提供手型光标，明确「整卡可点击」的交互语义。
fn paint_card_hover_affordance(ui: &egui::Ui, resp: &egui::Response) {
    if !resp.hovered() {
        return;
    }
    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    ui.painter().rect_stroke(
        resp.rect,
        Rounding::same(12.0),
        Stroke::new(1.0, palette::accent()),
    );
}

fn category_color(cat: ScenarioCategory) -> Color32 {
    match cat {
        ScenarioCategory::Tracking => palette::accent(),
        ScenarioCategory::Static => palette::GREEN,
        ScenarioCategory::TargetSwitching => palette::VIOLET,
        ScenarioCategory::Other => palette::AMBER,
    }
}

fn draw_ring_arc(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    start_rad: f32,
    end_rad: f32,
    width: f32,
    color: Color32,
) {
    let span = (end_rad - start_rad).abs();
    if span < 0.01 {
        return;
    }
    let steps = ((span * 26.0).ceil() as usize).max(4);
    let mut pts = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let a = start_rad + (end_rad - start_rad) * t;
        pts.push(Pos2::new(center.x + radius * a.cos(), center.y + radius * a.sin()));
    }
    painter.add(egui::Shape::line(pts, Stroke::new(width, color)));
}

/// 渲染「概览 (Overview)」一级页面：图表为主、低文字负担的暗色 Bento 仪表盘
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_overview_page(
    ctx: &egui::Context,
    lang: UiLang,
    sessions: &[SessionSummaryEntry],
    selected_session_path: Option<&Path>,
    current_report: Option<&AiCoachSessionReport>,
    fallback_sens: Option<&SensitivityMeta>,
    grip_key: &str,
    data_save_dir: &Path,
    pending_export_count: usize,
    ov_state: &mut OverviewUiState,
    html_feedback: &mut Option<(bool, String, Option<PathBuf>)>,
    ui_mode: AppUiMode,
    active_prescription: Option<&crate::gui::coach_export::AiTrainingPrescription>,
) -> PageNavActions {
    let mut actions = PageNavActions::default();
    let valid_sessions: Vec<&SessionSummaryEntry> = sessions
        .iter()
        .filter(|s| !s.is_empty_run)
        .collect();
    let latest_day = valid_sessions
        .first()
        .map(|s| s.date_day.as_str())
        .filter(|d| !d.is_empty())
        .unwrap_or("");
    let latest_day_runs: Vec<&SessionSummaryEntry> = valid_sessions
        .iter()
        .copied()
        .filter(|s| !latest_day.is_empty() && s.date_day == latest_day)
        .collect();

    let latest_day_dur_sec: f64 = latest_day_runs.iter().map(|s| s.duration_sec).sum();
    let streak_days = compute_training_streak_days(sessions);
    // 训练日历与统计图共用的「今天」与每日局数聚合（与 date_day 同为本机系统时区自然日口径）
    let today_days = today_days_local();
    let day_run_counts = runs_per_day(&valid_sessions);

    // 参考对局：优先当前已选对局，否则取最新有效局
    let anchor_entry = selected_session_path
        .and_then(|sel| valid_sessions.iter().copied().find(|s| s.path == sel))
        .or_else(|| valid_sessions.first().copied());
    let anchor_scen_key = anchor_entry
        .map(|e| normalize_scenario_key(&e.scenario_name))
        .unwrap_or_default();
    let same_scen_runs: Vec<&SessionSummaryEntry> = if anchor_scen_key.is_empty() {
        Vec::new()
    } else {
        valid_sessions
            .iter()
            .copied()
            .filter(|s| normalize_scenario_key(&s.scenario_name) == anchor_scen_key)
            .collect()
    };

    // 表现信号：同一场景近 5 局与此前均值对比
    let (perf_delta_opt, perf_badge) = if same_scen_runs.len() >= 4 {
        let recent_n = 5.min(same_scen_runs.len() / 2);
        let recent_avg: f32 = same_scen_runs[..recent_n]
            .iter()
            .map(|s| s.official_score)
            .sum::<f32>()
            / recent_n as f32;
        let prev_slice = &same_scen_runs[recent_n..];
        let prev_avg: f32 =
            prev_slice.iter().map(|s| s.official_score).sum::<f32>() / prev_slice.len() as f32;
        if prev_avg > 1e-3 {
            let pct = ((recent_avg - prev_avg) / prev_avg) * 100.0;
            let badge = if pct >= 2.0 {
                tr(lang, "状态上升", "Trending Up")
            } else if pct <= -2.0 {
                tr(lang, "略有回落", "Cooling Off")
            } else {
                tr(lang, "发挥稳定", "Steady")
            };
            (Some(pct), badge)
        } else {
            (None, tr(lang, "正在建立信号", "Building Signal"))
        }
    } else {
        (None, tr(lang, "正在建立信号", "Building Signal"))
    };

    egui::CentralPanel::default()
        .frame(
            egui::Frame::none()
                .fill(palette::BG_ROOT)
                .inner_margin(Margin::symmetric(16.0, 14.0)),
        )
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .id_source("overview_bento_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // ========================================================
                    // 页头（不属于 Bento 5 段结构）：标题 + 统计口径说明 + 今日速览胶囊
                    // ========================================================
                    let today_runs = day_run_counts.get(&today_days).copied().unwrap_or(0);
                    ui.horizontal_wrapped(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(tr(lang, "概览", "Overview"))
                                    .size(20.0)
                                    .bold()
                                    .color(palette::TEXT_PRIMARY),
                            );
                            ui.label(
                                RichText::new(tr(
                                    lang,
                                    "今日训练量、最近趋势与项目构成（按本机自然日统计）",
                                    "Today's volume, recent trends and scenario mix (local calendar days)",
                                ))
                                .size(11.0)
                                .color(palette::TEXT_MUTED),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let streak_txt = match lang {
                                UiLang::Zh => format!("连续 {streak_days} 天"),
                                UiLang::En => format!("{streak_days}d streak"),
                            };
                            render_mini_pill(ui, &streak_txt, palette::ORANGE);
                            let today_txt = match lang {
                                UiLang::Zh => format!("今日 {today_runs} 局"),
                                UiLang::En => format!("{today_runs} runs today"),
                            };
                            render_mini_pill(ui, &today_txt, palette::accent());
                        });
                    });
                    ui.add_space(12.0);

                    // ========================================================
                    // 顶部置顶：AI 教练今日练习清单进度条（严格位于 Bento 网格之外）
                    // ========================================================
                    if let Some(rx) = active_prescription.filter(|r| !r.items.is_empty()) {
                        let progress =
                            crate::gui::coach_export::evaluate_prescription_progress(rx, sessions);
                        let total_runs: u32 = rx.items.iter().map(|i| i.target_runs).sum();
                        let done_runs: u32 = progress
                            .iter()
                            .map(|p| p.completed_runs.min(p.target_runs))
                            .sum();
                        let all_done =
                            !progress.is_empty() && progress.iter().all(|p| p.is_done);
                        let notice_col = if all_done {
                            palette::GREEN
                        } else {
                            palette::accent()
                        };
                        let next_item = rx
                            .items
                            .iter()
                            .zip(progress.iter())
                            .find(|(_, p)| !p.is_done)
                            .map(|(it, _)| it);
                        show_tinted_notice(ui, notice_col, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                render_mini_pill(
                                    ui,
                                    &format!(
                                        "{}: {}",
                                        tr(lang, "AI 练习清单", "AI Playlist"),
                                        if rx.playlist_name.is_empty() {
                                            "AI_Coach_Daily"
                                        } else {
                                            rx.playlist_name.as_str()
                                        }
                                    ),
                                    notice_col,
                                );
                                let prog_msg = if all_done {
                                    match lang {
                                        UiLang::Zh => format!(
                                            "🎉 今日练习清单已全部完成（{done_runs}/{total_runs} 局）"
                                        ),
                                        UiLang::En => format!(
                                            "🎉 Daily playlist completed ({done_runs}/{total_runs} runs)"
                                        ),
                                    }
                                } else {
                                    match lang {
                                        UiLang::Zh => format!("已完成 {done_runs} / {total_runs} 局"),
                                        UiLang::En => format!("{done_runs} / {total_runs} runs done"),
                                    }
                                };
                                ui.label(
                                    RichText::new(prog_msg)
                                        .size(12.0)
                                        .bold()
                                        .color(palette::TEXT_PRIMARY),
                                );
                                if let Some(item) = next_item {
                                    let cue_text = if item.action_cue.is_empty() {
                                        format!("▶ {}", item.scenario_name)
                                    } else {
                                        format!("▶ {} · 💡 {}", item.scenario_name, item.action_cue)
                                    };
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(cue_text)
                                                .size(11.5)
                                                .color(palette::TEXT_SECONDARY),
                                        )
                                        .wrap(),
                                    );
                                }
                                if ui
                                    .small_button(tr(
                                        lang,
                                        "查看练习清单 →",
                                        "View playlist →",
                                    ))
                                    .clicked()
                                {
                                    actions.go_ai_coach = true;
                                }
                            });
                        });
                        ui.add_space(10.0);
                    }

                    // ========================================================
                    // 只读官方历史活跃提示（仅启用且存在官方独有局时出现）
                    // 说明：这条提示是纯只读陈述，绝不计入下方任何遥测统计与 PB
                    // ========================================================
                    if let Some(act) = ov_state.official_activity.as_ref() {
                        show_tinted_notice(ui, palette::TEAL, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                render_mini_pill(
                                    ui,
                                    tr(lang, "官方历史 · 只读", "Official · Read-only"),
                                    palette::TEAL,
                                );
                                let best_txt = if act.best_scenario.is_empty() {
                                    format_compact_number(act.best_score)
                                } else {
                                    format!(
                                        "{}（{}）",
                                        format_compact_number(act.best_score),
                                        truncate_str(&act.best_scenario, 18)
                                    )
                                };
                                let body = match lang {
                                    UiLang::Zh => format!(
                                        "近 7 天 {} 局 · 涉及 {} 个项目 · 最高 {} · 未计入遥测统计",
                                        act.runs_7d, act.scenarios, best_txt
                                    ),
                                    UiLang::En => format!(
                                        "{} runs in 7d · {} scenarios · best {} · excluded from telemetry stats",
                                        act.runs_7d, act.scenarios, best_txt
                                    ),
                                };
                                ui.label(
                                    RichText::new(body)
                                        .size(type_scale::FOOTNOTE)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .small_button(tr(
                                            lang,
                                            "在历史记录中查看 →",
                                            "View in History →",
                                        ))
                                        .clicked()
                                    {
                                        actions.go_history = true;
                                    }
                                    if !act.latest_label.is_empty() {
                                        ui.label(
                                            RichText::new(format!(
                                                "{} {}",
                                                tr(lang, "最近", "Latest"),
                                                act.latest_label
                                            ))
                                            .size(type_scale::FOOTNOTE)
                                            .color(palette::TEXT_MUTED),
                                        );
                                    }
                                });
                            });
                        });
                        ui.add_space(10.0);
                    }

                    let mid_wide = ui.available_width() >= 680.0;
                    let top_card_h = 104.0;
                    let module_card_h = 300.0;
                    let spline_card_h = 176.0;

                    // ========================================================
                    // 第 1 段：顶部 3 张微卡片（连续训练 / 上次训练 / 表现）
                    // ========================================================
                    let draw_top_kpi_row = |ui: &mut egui::Ui, acts: &mut PageNavActions| {
                        let draw_c2 = |ui: &mut egui::Ui| {
                            bento_card(ui, top_card_h, |ui| {
                                ui.horizontal(|ui| {
                                    draw_micro_icon(ui, MicroIcon::Flame, palette::ORANGE);
                                    ui.label(
                                        RichText::new(tr(lang, "连续训练与时长", "Streak & Volume"))
                                            .size(12.0)
                                            .bold()
                                            .color(palette::TEXT_SECONDARY),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(
                                            RichText::new(tr(lang, "近 7 天", "Last 7d"))
                                                .size(10.0)
                                                .color(palette::TEXT_MUTED),
                                        );
                                    });
                                });
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(match lang {
                                            UiLang::Zh => format!("{} 天", streak_days),
                                            UiLang::En => format!("{}d", streak_days),
                                        })
                                        .size(22.0)
                                        .bold()
                                        .color(palette::ORANGE),
                                    );
                                    ui.label(
                                        RichText::new(format!(
                                            "{} {}",
                                            tr(lang, "当日", "Day"),
                                            format_duration_compact(latest_day_dur_sec)
                                        ))
                                        .size(11.0)
                                        .color(palette::TEXT_MUTED),
                                    );
                                });
                                // 底部最近连续 7 个本地自然日训练量（0 局休息日如实落回基线）
                                let mut day_stats: BTreeMap<String, (usize, f64)> = BTreeMap::new();
                                for s in &valid_sessions {
                                    if !s.date_day.is_empty() {
                                        let entry = day_stats
                                            .entry(s.date_day.clone())
                                            .or_insert((0, 0.0));
                                        entry.0 += 1;
                                        entry.1 += s.duration_sec.max(0.0);
                                    }
                                }
                                let recent7: Vec<(String, usize, f64)> = (0..7_i64)
                                    .rev()
                                    .map(|offset| {
                                        let key = format_day_key(today_days - offset);
                                        let (runs, dur) =
                                            day_stats.get(&key).copied().unwrap_or((0, 0.0));
                                        (key, runs, dur)
                                    })
                                    .collect();
                                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                                    let sw = ui.available_width().max(80.0);
                                    let (sr, sp) =
                                        ui.allocate_painter(Vec2::new(sw, 28.0), Sense::hover());
                                    draw_sparkline_ribbon(&sr, &sp, &recent7, palette::AMBER, lang);
                                });
                            });
                        };

                        let draw_c3 = |ui: &mut egui::Ui, acts: &mut PageNavActions| {
                            let resp = bento_card(ui, top_card_h, |ui| {
                                ui.horizontal(|ui| {
                                    draw_micro_icon(ui, MicroIcon::Wave, palette::TEXT_SECONDARY);
                                    ui.label(
                                        RichText::new(tr(lang, "上次训练", "Last Run"))
                                            .size(12.0)
                                            .bold()
                                            .color(palette::TEXT_SECONDARY),
                                    );
                                    if let Some(e) = anchor_entry {
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.label(
                                                RichText::new(truncate_str(&e.scenario_name, 16))
                                                    .size(10.5)
                                                    .color(palette::TEXT_MUTED),
                                            );
                                        });
                                    }
                                });
                                ui.add_space(6.0);
                                if let Some(e) = anchor_entry {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format_compact_number(e.official_score))
                                                .size(22.0)
                                                .bold()
                                                .color(palette::TEXT_PRIMARY),
                                        );
                                        draw_micro_icon(ui, MicroIcon::Target, palette::TEXT_MUTED);
                                        ui.label(
                                            RichText::new(format!("{:.1}%", e.accuracy_pct))
                                                .size(14.5)
                                                .bold()
                                                .color(palette::TEXT_SECONDARY),
                                        );
                                    });
                                } else {
                                    ui.label(RichText::new("—").size(22.0).color(palette::TEXT_MUTED));
                                }
                                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(tr(lang, "分数和准确率", "Score & Accuracy"))
                                                .size(10.5)
                                                .color(palette::TEXT_MUTED),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.label(
                                                RichText::new(match lang {
                                                    UiLang::Zh => format!("{} 次训练", same_scen_runs.len()),
                                                    UiLang::En => format!("{} runs", same_scen_runs.len()),
                                                })
                                                .size(10.5)
                                                .color(palette::TEXT_SECONDARY),
                                            );
                                        });
                                    });
                                });
                            });
                            paint_card_hover_affordance(ui, &resp);
                            if resp.interact(Sense::click()).clicked() {
                                acts.go_history = true;
                            }
                        };

                        let draw_c4 = |ui: &mut egui::Ui, acts: &mut PageNavActions| {
                            let resp = bento_card(ui, top_card_h, |ui| {
                                ui.horizontal(|ui| {
                                    draw_micro_icon(ui, MicroIcon::Gauge, palette::TEXT_SECONDARY);
                                    ui.label(
                                        RichText::new(tr(lang, "表现", "Performance"))
                                            .size(12.0)
                                            .bold()
                                            .color(palette::TEXT_SECONDARY),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let badge_col = match perf_delta_opt {
                                            Some(p) if p >= 2.0 => palette::GREEN,
                                            Some(p) if p <= -2.0 => palette::AMBER,
                                            _ => palette::TEXT_MUTED,
                                        };
                                        ui.label(
                                            RichText::new(perf_badge).size(10.5).color(badge_col),
                                        );
                                    });
                                });
                                ui.add_space(6.0);
                                let (big_txt, col, sub_txt) = match perf_delta_opt {
                                    Some(p) => (
                                        format!("{:+.1}%", p),
                                        if p >= 0.0 { palette::GREEN } else { palette::AMBER },
                                        tr(lang, "近 5 局较此前均值", "Last 5 runs vs prior").to_string(),
                                    ),
                                    None => (
                                        "--".to_string(),
                                        palette::TEXT_PRIMARY,
                                        tr(lang, "需要更多同项目历史记录", "Need >=4 runs for trend").to_string(),
                                    ),
                                };
                                ui.label(RichText::new(big_txt).size(22.0).bold().color(col));
                                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                                    ui.label(
                                        RichText::new(sub_txt).size(10.5).color(palette::TEXT_MUTED),
                                    );
                                });
                            });
                            paint_card_hover_affordance(ui, &resp);
                            if resp.interact(Sense::click()).clicked() {
                                acts.go_rating = true;
                            }
                        };

                        if ui.available_width() >= 560.0 {
                            ui.columns(3, |c| {
                                c[0].vertical(draw_c2);
                                c[1].vertical(|ui| draw_c3(ui, acts));
                                c[2].vertical(|ui| draw_c4(ui, acts));
                            });
                        } else {
                            draw_c2(ui);
                            ui.add_space(8.0);
                            draw_c3(ui, acts);
                            ui.add_space(8.0);
                            draw_c4(ui, acts);
                        }
                    };

                    // 新增模块①：最近训练项目统计图（一天 / 一周 / 一个月 / 自定义范围）
                    let draw_recent_projects_card = |ui: &mut egui::Ui,
                                                     state: &mut OverviewUiState,
                                                     acts: &mut PageNavActions| {
                        bento_card(ui, module_card_h, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.horizontal(|ui| {
                                    draw_micro_icon(ui, MicroIcon::Gamepad, palette::accent());
                                    ui.label(
                                        RichText::new(tr(lang, "最近训练项目", "Recent Scenarios"))
                                            .size(13.5)
                                            .bold()
                                            .color(palette::TEXT_PRIMARY),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    render_segmented_pill_bar(
                                        ui,
                                        &mut state.trend_scope,
                                        &[
                                            (OverviewTrendScope::Day, tr(lang, "一天", "1D")),
                                            (OverviewTrendScope::Week, tr(lang, "一周", "7D")),
                                            (OverviewTrendScope::Month, tr(lang, "一个月", "30D")),
                                            (OverviewTrendScope::Custom, tr(lang, "自定义", "Custom")),
                                        ],
                                    );
                                });
                            });

                            // 自定义范围：首次切换时填入近 7 天默认值，格式非法时红字提示并安全回退
                            if state.trend_scope == OverviewTrendScope::Custom {
                                if state.trend_custom_start.is_empty() {
                                    state.trend_custom_start = format_day_key(today_days - 6);
                                }
                                if state.trend_custom_end.is_empty() {
                                    state.trend_custom_end = format_day_key(today_days);
                                }
                                let start_ok = parse_ymd_days(&state.trend_custom_start).is_some();
                                let end_ok = parse_ymd_days(&state.trend_custom_end).is_some();
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(tr(lang, "从", "From"))
                                            .size(10.5)
                                            .color(palette::TEXT_MUTED),
                                    );
                                    ui.add(
                                        egui::TextEdit::singleline(&mut state.trend_custom_start)
                                            .desired_width(86.0)
                                            .hint_text("YYYY-MM-DD")
                                            .text_color(if start_ok {
                                                palette::TEXT_PRIMARY
                                            } else {
                                                palette::RED
                                            }),
                                    );
                                    ui.label(
                                        RichText::new(tr(lang, "至", "To"))
                                            .size(10.5)
                                            .color(palette::TEXT_MUTED),
                                    );
                                    ui.add(
                                        egui::TextEdit::singleline(&mut state.trend_custom_end)
                                            .desired_width(86.0)
                                            .hint_text("YYYY-MM-DD")
                                            .text_color(if end_ok {
                                                palette::TEXT_PRIMARY
                                            } else {
                                                palette::RED
                                            }),
                                    );
                                    if !start_ok || !end_ok {
                                        ui.label(
                                            RichText::new(tr(
                                                lang,
                                                "日期格式需为 YYYY-MM-DD",
                                                "Use YYYY-MM-DD",
                                            ))
                                            .size(10.0)
                                            .color(palette::RED),
                                        );
                                    }
                                });
                            }

                            let (d0, d1) = resolve_trend_range(
                                state.trend_scope,
                                &state.trend_custom_start,
                                &state.trend_custom_end,
                                today_days,
                            );
                            let pool: Vec<&SessionSummaryEntry> = valid_sessions
                                .iter()
                                .copied()
                                .filter(|s| {
                                    parse_ymd_days(&s.date_day)
                                        .map(|d| d >= d0 && d <= d1)
                                        .unwrap_or(false)
                                })
                                .collect();
                            let mut rows = aggregate_scenario_trend(&pool);
                            let metric = state.trend_metric;
                            rows.sort_by(|a, b| {
                                b.metric_value(metric)
                                    .partial_cmp(&a.metric_value(metric))
                                    .unwrap_or(std::cmp::Ordering::Equal)
                                    .then_with(|| b.runs.cmp(&a.runs))
                                    .then_with(|| a.name.cmp(&b.name))
                            });

                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{} ~ {}  ·  {} {}  ·  {} {}",
                                        format_day_key(d0),
                                        format_day_key(d1),
                                        pool.len(),
                                        tr(lang, "局", "runs"),
                                        rows.len(),
                                        tr(lang, "个项目", "scenarios"),
                                    ))
                                    .size(10.5)
                                    .color(palette::TEXT_MUTED),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    render_segmented_pill_bar(
                                        ui,
                                        &mut state.trend_metric,
                                        &[
                                            (OverviewTrendMetric::Runs, tr(lang, "局数", "Runs")),
                                            (OverviewTrendMetric::Playtime, tr(lang, "时长", "Time")),
                                            (OverviewTrendMetric::AvgScore, tr(lang, "均分", "Score")),
                                        ],
                                    );
                                });
                            });
                            ui.add_space(6.0);

                            let w = ui.available_width().max(220.0);
                            let ch = (ui.available_height() - 2.0).clamp(60.0, 240.0);
                            let (resp, painter) =
                                ui.allocate_painter(Vec2::new(w, ch), Sense::hover());
                            if let Some(idx) =
                                draw_scenario_bar_chart(&resp, &painter, &rows, metric, lang)
                            {
                                if let Some(row) = rows.get(idx) {
                                    acts.select_session_path = Some(row.latest_path.clone());
                                    acts.go_history = true;
                                }
                            }
                        });
                    };

                    // 新增模块②：本月训练日历（灰=未训练 / 橙渐变=接近目标 / 绿=达标）
                    let draw_training_calendar_card = |ui: &mut egui::Ui,
                                                       state: &mut OverviewUiState,
                                                       acts: &mut PageNavActions| {
                        bento_card(ui, module_card_h, |ui| {
                            let (cur_y, cur_m, _) = civil_from_days(today_days);
                            let (view_y, view_m) = state.calendar_month.unwrap_or((cur_y, cur_m));
                            let month_first = parse_ymd_days(&format!(
                                "{:04}-{:02}-01",
                                view_y, view_m
                            ))
                            .unwrap_or(today_days);
                            let month_len = days_in_month(view_y, view_m) as i64;
                            let mut month_runs = 0usize;
                            let mut trained_days = 0usize;
                            let mut goal_days = 0usize;
                            for d in month_first..month_first + month_len {
                                let cnt = day_run_counts.get(&d).copied().unwrap_or(0);
                                month_runs += cnt;
                                if cnt > 0 {
                                    trained_days += 1;
                                }
                                if cnt >= state.daily_goal.max(1) {
                                    goal_days += 1;
                                }
                            }

                            ui.horizontal_wrapped(|ui| {
                                ui.horizontal(|ui| {
                                    draw_micro_icon(ui, MicroIcon::Clock, palette::AMBER);
                                    ui.label(
                                        RichText::new(tr(lang, "训练日历", "Training Calendar"))
                                            .size(13.5)
                                            .bold()
                                            .color(palette::TEXT_PRIMARY),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .small_button("+")
                                        .on_hover_text(tr(lang, "提高每日目标局数", "Raise daily goal"))
                                        .clicked()
                                    {
                                        state.daily_goal = (state.daily_goal + 1).min(200);
                                        acts.daily_goal_changed = true;
                                    }
                                    ui.label(
                                        RichText::new(format!(
                                            "{} {}",
                                            state.daily_goal,
                                            tr(lang, "局/天", "runs/day")
                                        ))
                                        .size(11.0)
                                        .bold()
                                        .color(palette::TEXT_SECONDARY),
                                    );
                                    if ui
                                        .small_button("-")
                                        .on_hover_text(tr(lang, "降低每日目标局数", "Lower daily goal"))
                                        .clicked()
                                    {
                                        state.daily_goal = state.daily_goal.saturating_sub(1).max(1);
                                        acts.daily_goal_changed = true;
                                    }
                                    ui.label(
                                        RichText::new(tr(lang, "每日目标", "Daily goal"))
                                            .size(10.5)
                                            .color(palette::TEXT_MUTED),
                                    );
                                });
                            });
                            ui.add_space(2.0);

                            ui.horizontal_wrapped(|ui| {
                                if ui.small_button("‹").clicked() {
                                    let (ny, nm) = if view_m == 1 {
                                        (view_y - 1, 12)
                                    } else {
                                        (view_y, view_m - 1)
                                    };
                                    state.calendar_month = Some((ny, nm));
                                }
                                ui.label(
                                    RichText::new(match lang {
                                        UiLang::Zh => format!("{}年{}月", view_y, view_m),
                                        UiLang::En => format!("{:04}-{:02}", view_y, view_m),
                                    })
                                    .size(11.5)
                                    .bold()
                                    .color(palette::TEXT_PRIMARY),
                                );
                                if ui.small_button("›").clicked() {
                                    let (ny, nm) = if view_m == 12 {
                                        (view_y + 1, 1)
                                    } else {
                                        (view_y, view_m + 1)
                                    };
                                    state.calendar_month = Some((ny, nm));
                                }
                                if (view_y, view_m) != (cur_y, cur_m)
                                    && ui.small_button(tr(lang, "回到本月", "This month")).clicked()
                                {
                                    state.calendar_month = None;
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "{} {}  ·  {}/{} {}",
                                            month_runs,
                                            tr(lang, "局", "runs"),
                                            goal_days,
                                            trained_days,
                                            tr(lang, "天达标", "days on goal"),
                                        ))
                                        .size(10.5)
                                        .color(palette::TEXT_MUTED),
                                    );
                                });
                            });
                            ui.add_space(4.0);

                            let w = ui.available_width().max(220.0);
                            // 预留底部配色图例与其间距后再分配日历网格
                            let gh = (ui.available_height() - 36.0).clamp(60.0, 240.0);
                            let (resp, painter) =
                                ui.allocate_painter(Vec2::new(w, gh), Sense::hover());
                            if let Some(day) = draw_calendar_grid(
                                &resp,
                                &painter,
                                view_y,
                                view_m,
                                today_days,
                                state.daily_goal,
                                &day_run_counts,
                                lang,
                            ) {
                                let key = format_day_key(day);
                                if let Some(e) =
                                    valid_sessions.iter().copied().find(|s| s.date_day == key)
                                {
                                    acts.select_session_path = Some(e.path.clone());
                                    acts.go_history = true;
                                }
                            }

                            // 底部三段配色图例
                            ui.horizontal_wrapped(|ui| {
                                for (col, label) in [
                                    (palette::BG_CARD_ALT, tr(lang, "未训练", "None")),
                                    (palette::ORANGE, tr(lang, "接近目标", "Close")),
                                    (palette::GREEN, tr(lang, "已达标", "On goal")),
                                ] {
                                    let (dr, _) =
                                        ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
                                    ui.painter().rect_filled(dr, Rounding::same(2.0), col);
                                    ui.label(
                                        RichText::new(label)
                                            .size(10.0)
                                            .color(palette::TEXT_MUTED),
                                    );
                                }
                            });
                        });
                    };

                    // 右侧通高卡：最近分数 Catmull-Rom 曲线图
                    let draw_recent_scores_card = |ui: &mut egui::Ui| {
                        bento_card(ui, spline_card_h, |ui| {
                            ui.horizontal(|ui| {
                                draw_micro_icon(ui, MicroIcon::Wave, palette::TEAL);
                                ui.label(
                                    RichText::new(tr(lang, "最近分数", "Recent Scores"))
                                        .size(13.5)
                                        .bold()
                                        .color(palette::TEXT_PRIMARY),
                                );
                                if let Some(e) = anchor_entry {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(
                                            RichText::new(truncate_str(&e.scenario_name, 16))
                                                .size(10.5)
                                                .color(palette::TEXT_MUTED),
                                        );
                                    });
                                }
                            });
                            ui.add_space(4.0);

                            // 取同场景最近 14 局并反转成时间正序
                            let mut pts_src: Vec<&SessionSummaryEntry> =
                                same_scen_runs.iter().copied().take(14).collect();
                            pts_src.reverse();
                            let w = ui.available_width().max(140.0);
                            let sh = (ui.available_height() - 2.0).clamp(50.0, 220.0);
                            let (resp, painter) =
                                ui.allocate_painter(Vec2::new(w, sh), Sense::hover());
                            draw_recent_score_spline(&resp, &painter, &pts_src, lang);
                        });
                    };

                    // 第 1 段：3 张微卡片横排；第 1b 段：最近训练项目统计图 + 本月训练日历；第 1c 段：最近分数样条
                    draw_top_kpi_row(ui, &mut actions);
                    ui.add_space(10.0);
                    if mid_wide {
                        ui.columns(2, |cols| {
                            draw_recent_projects_card(&mut cols[0], ov_state, &mut actions);
                            draw_training_calendar_card(&mut cols[1], ov_state, &mut actions);
                        });
                    } else {
                        draw_recent_projects_card(ui, ov_state, &mut actions);
                        ui.add_space(10.0);
                        draw_training_calendar_card(ui, ov_state, &mut actions);
                    }
                    ui.add_space(10.0);
                    draw_recent_scores_card(ui);

                    ui.add_space(10.0);

                    // ========================================================
                    // 第 2 段：极简全宽通栏条（对齐 RefleK's 中部窄横幅）
                    // ========================================================
                    let grip = find_grip_preset(grip_key);
                    let eff_sens = current_report
                        .and_then(|r| r.session_meta.sensitivity.as_ref())
                        .or(fallback_sens);
                    let gear_summary = match eff_sens {
                        Some(s) => format!(
                            "{} DPI · {:.3} ({}) · {:.1} cm/360° · {}",
                            s.dpi,
                            s.horizontal_sens,
                            scale_display_name(&s.sens_scale),
                            s.cm_per_360,
                            if lang == UiLang::Zh { grip.zh_name } else { grip.en_name }
                        ),
                        None => tr(
                            lang,
                            "未检测到灵敏度参数，可点击右侧按钮或进入设置自动读取。",
                            "Sensitivity not configured; detect or enter in Settings.",
                        )
                        .to_string(),
                    };

                    egui::Frame::none()
                        .fill(palette::BG_CARD)
                        .stroke(Stroke::new(1.0, palette::BORDER))
                        .rounding(Rounding::same(12.0))
                        .inner_margin(Margin::symmetric(16.0, 10.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new(tr(
                                            lang,
                                            "AI Coach 与应用内评分概览",
                                            "AI Coach & In-App Insights",
                                        ))
                                        .size(13.5)
                                        .bold()
                                        .color(palette::TEXT_PRIMARY),
                                    );
                                    ui.label(
                                        RichText::new(match lang {
                                            UiLang::Zh => format!(
                                                "{}  •  待导出 {} 局（导出包不含任何应用内评分）",
                                                gear_summary, pending_export_count
                                            ),
                                            UiLang::En => format!(
                                                "{}  •  {} pending for AI Coach (score-free JSON)",
                                                gear_summary, pending_export_count
                                            ),
                                        })
                                        .size(11.0)
                                        .color(palette::TEXT_MUTED),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add_enabled(
                                            current_report.is_some_and(|r| {
                                                !r.session_meta.integrity_check.incomplete_frames()
                                            }),
                                            egui::Button::new(tr(
                                                lang,
                                                "导出离线 HTML",
                                                "Export HTML",
                                            )),
                                        )
                                        .clicked()
                                    {
                                        if let Some(rep) = current_report {
                                            let ins = compute_local_session_insights(
                                                rep,
                                                fallback_sens,
                                                grip_key,
                                                lang,
                                            );
                                            match export_html_report_to_dir(data_save_dir, rep, &ins, lang) {
                                                Ok(p) => {
                                                    *html_feedback = Some((
                                                        false,
                                                        format!("HTML: {}", p.display()),
                                                        Some(p),
                                                    ));
                                                }
                                                Err(e) => *html_feedback = Some((true, e, None)),
                                            }
                                        }
                                    }
                                    if ui
                                        .button(tr(lang, "打开 AI 教练", "Open AI Coach"))
                                        .clicked()
                                    {
                                        actions.go_ai_coach = true;
                                    }
                                    if ui
                                        .button(tr(lang, "查看能力评分", "View Rating"))
                                        .clicked()
                                    {
                                        actions.go_rating = true;
                                    }
                                    if ui
                                        .button(tr(lang, "灵敏度设置", "Sens Settings"))
                                        .clicked()
                                    {
                                        actions.go_settings = true;
                                    }
                                });
                            });

                            if let Some((is_err, ref msg, ref opt_path)) = *html_feedback {
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(msg)
                                            .size(11.0)
                                            .color(if is_err { palette::RED } else { palette::GREEN }),
                                    );
                                    if let Some(ref p) = opt_path {
                                        if ui
                                            .small_button(tr(lang, "打开浏览器查看", "Open HTML"))
                                            .clicked()
                                        {
                                            #[cfg(windows)]
                                            {
                                                let _ = std::process::Command::new("explorer.exe").arg(p).spawn();
                                            }
                                        }
                                    }
                                });
                            }
                        });

                    ui.add_space(10.0);

                    // ========================================================
                    // 第 3 段：底部双大图区（左：表现与灵敏度散点；右：会话场景构成甜甜圈）
                    // ========================================================
                    let draw_bottom_left = |ui: &mut egui::Ui, state: &mut OverviewUiState| {
                        let big_h = 310.0;
                        bento_card(ui, big_h, |ui| {
                            let scope_ms: Option<u64> = match state.scatter_scope {
                                OverviewScatterScope::Last7Days => Some(7 * 86_400_000),
                                OverviewScatterScope::Last30Days => Some(30 * 86_400_000),
                                OverviewScatterScope::AllTime => None,
                            };
                            let max_epoch = valid_sessions.first().map(|s| s.epoch_ms).unwrap_or(0);
                            let mut scoped_runs: Vec<&SessionSummaryEntry> = same_scen_runs
                                .iter()
                                .copied()
                                .filter(|s| match scope_ms {
                                    Some(win) if max_epoch > win => s.epoch_ms >= max_epoch - win,
                                    _ => true,
                                })
                                .collect();
                            scoped_runs.reverse(); // 时间升序

                            let distinct_cm: BTreeSet<i32> = scoped_runs
                                .iter()
                                .filter_map(|s| s.cm_per_360.map(|v| (v * 10.0).round() as i32))
                                .collect();
                            let multi_sens_mode = distinct_cm.len() >= 2;

                            ui.horizontal_wrapped(|ui| {
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        draw_micro_icon(ui, MicroIcon::Scatter, palette::accent());
                                        ui.label(
                                            RichText::new(if multi_sens_mode {
                                                tr(lang, "表现与灵敏度", "Performance vs Sensitivity")
                                            } else {
                                                tr(lang, "同场景表现分布", "Scenario Performance Scatter")
                                            })
                                            .size(13.5)
                                            .bold()
                                            .color(palette::TEXT_PRIMARY),
                                        );
                                    });
                                    let scen_title = anchor_entry
                                        .map(|e| truncate_str(&e.scenario_name, 26))
                                        .unwrap_or_else(|| "—".to_string());
                                    ui.label(
                                        RichText::new(format!(
                                            "{} · {} {} · {}",
                                            scen_title,
                                            scoped_runs.len(),
                                            tr(lang, "次训练", "runs"),
                                            if state.scatter_metric == OverviewScatterMetric::Score {
                                                tr(lang, "分数", "Score")
                                            } else {
                                                tr(lang, "命中率", "Acc")
                                            }
                                        ))
                                        .size(10.5)
                                        .color(palette::TEXT_MUTED),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    render_segmented_pill_bar(
                                        ui,
                                        &mut state.scatter_metric,
                                        &[
                                            (OverviewScatterMetric::Score, tr(lang, "分数", "Score")),
                                            (OverviewScatterMetric::Accuracy, tr(lang, "命中", "Acc")),
                                        ],
                                    );
                                    render_segmented_pill_bar(
                                        ui,
                                        &mut state.scatter_scope,
                                        &[
                                            (OverviewScatterScope::Last7Days, tr(lang, "7天", "7D")),
                                            (OverviewScatterScope::Last30Days, tr(lang, "30天", "30D")),
                                            (OverviewScatterScope::AllTime, tr(lang, "全部", "All")),
                                        ],
                                    );
                                });
                            });
                            ui.add_space(6.0);

                            let w = ui.available_width().max(220.0);
                            let ch = (ui.available_height() - 4.0).max(195.0);
                            let (resp, painter) = ui.allocate_painter(Vec2::new(w, ch), Sense::hover());
                            draw_overview_scatter_plot(
                                &resp,
                                &painter,
                                &scoped_runs,
                                state.scatter_metric,
                                multi_sens_mode,
                                lang,
                            );
                        });
                    };

                    let draw_bottom_right = |ui: &mut egui::Ui, state: &mut OverviewUiState| {
                        let big_h = 310.0;
                        bento_card(ui, big_h, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        draw_micro_icon(ui, MicroIcon::Donut, palette::VIOLET);
                                        ui.label(
                                            RichText::new(tr(
                                                lang,
                                                "会话场景构成",
                                                "Session Composition",
                                            ))
                                            .size(13.5)
                                            .bold()
                                            .color(palette::TEXT_PRIMARY),
                                        );
                                    });
                                    ui.label(
                                        RichText::new(tr(
                                            lang,
                                            "所选范围内运行过的场景及每个场景的运行量。",
                                            "Scenarios played and share of runs in range.",
                                        ))
                                        .size(10.5)
                                        .color(palette::TEXT_MUTED),
                                    );
                                });
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    render_segmented_pill_bar(
                                        ui,
                                        &mut state.comp_scope,
                                        &[
                                            (OverviewCompScope::LatestDay, tr(lang, "最近一天", "Latest")),
                                            (OverviewCompScope::AllTime, tr(lang, "全部", "All")),
                                        ],
                                    );
                                });
                            });
                            ui.add_space(6.0);

                            let pool: &[&SessionSummaryEntry] = match state.comp_scope {
                                OverviewCompScope::LatestDay => &latest_day_runs,
                                OverviewCompScope::AllTime => &valid_sessions,
                            };
                            draw_composition_donut(ui, pool, lang);
                        });
                    };

                    if ui_mode == AppUiMode::Professional {
                        if ui.available_width() >= 840.0 {
                            ui.columns(2, |cols| {
                                draw_bottom_left(&mut cols[0], ov_state);
                                draw_bottom_right(&mut cols[1], ov_state);
                            });
                        } else {
                            draw_bottom_left(ui, ov_state);
                            ui.add_space(10.0);
                            draw_bottom_right(ui, ov_state);
                        }
                    }
                });
        });

    actions
}

/// 固定高度 Bento 卡片。
///
/// 必须显式分配高度：卡片内部的 `Layout::bottom_up` 会吃掉「剩余可用高度」，
/// 若只设 `min_height` 而不约束 `max_rect`，在 `ui.columns` 中会被撑满整列视口高度。
fn bento_card(
    ui: &mut egui::Ui,
    height: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let w = ui.available_width();
    ui.allocate_ui_with_layout(Vec2::new(w, height), Layout::top_down(Align::LEFT), |ui| {
        let resp = egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(14.0, 12.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                // 上下 inner_margin 各 12px，扣除后即为内容区最小高度
                ui.set_min_height((height - 24.0).max(0.0));
                add_contents(ui);
            })
            .response;
        // Apple 卡片顶部 1px 反光高光（Specular Top Hairline）
        crate::gui::widgets::paint_specular_top(ui, resp.rect);
        resp
    })
    .inner
}

/// Catmull-Rom 样条插值：在给定锚点之间生成平滑曲线点列并夹紧纵坐标。
fn catmull_rom_smooth_points(
    anchors: &[Pos2],
    steps_per_seg: usize,
    min_y: f32,
    max_y: f32,
) -> Vec<Pos2> {
    if anchors.len() < 2 {
        return anchors.to_vec();
    }
    let steps = steps_per_seg.max(1);
    let mut smooth = Vec::with_capacity((anchors.len() - 1) * (steps + 1));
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

/// 绘制最近 7 个自然日的暖金色平滑训练量 Sparkline（垂直渐变填充 + 节点圆点 + 悬停每日明细）
fn draw_sparkline_ribbon(
    resp: &egui::Response,
    painter: &egui::Painter,
    days: &[(String, usize, f64)],
    color: Color32,
    lang: UiLang,
) {
    let rect = resp.rect;
    let base_y = rect.max.y - 3.0;
    let top_y = rect.min.y + 4.0;

    // 柔和水平基线
    painter.line_segment(
        [Pos2::new(rect.min.x + 4.0, base_y), Pos2::new(rect.max.x - 4.0, base_y)],
        Stroke::new(1.0, palette::BORDER),
    );

    if days.len() < 2 {
        return;
    }

    let max_runs = days.iter().map(|(_, r, _)| *r as f32).fold(1.0_f32, f32::max);
    let left_x = rect.min.x + 6.0;
    let span_x = (rect.width() - 12.0).max(1.0);
    let span_y = (base_y - top_y).max(1.0);

    let anchors: Vec<Pos2> = days
        .iter()
        .enumerate()
        .map(|(i, (_, runs, _))| {
            let tx = i as f32 / (days.len() - 1) as f32;
            let ty = (*runs as f32 / max_runs).clamp(0.0, 1.0);
            Pos2::new(left_x + tx * span_x, base_y - ty * span_y)
        })
        .collect();

    let curve_pts = catmull_rom_smooth_points(&anchors, 10, top_y, base_y);

    // 垂直渐变 Mesh 填充（避免凸多边形在波谷处产生斜切伪影）
    if curve_pts.len() >= 2 {
        let mut mesh = egui::epaint::Mesh::default();
        let top_col = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 72);
        let bot_col = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 4);
        for pt in &curve_pts {
            mesh.vertices.push(egui::epaint::Vertex {
                pos: *pt,
                uv: egui::epaint::WHITE_UV,
                color: top_col,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: Pos2::new(pt.x, base_y),
                uv: egui::epaint::WHITE_UV,
                color: bot_col,
            });
        }
        for i in 0..curve_pts.len() - 1 {
            let v0 = (i * 2) as u32;
            let v1 = v0 + 1;
            let v2 = v0 + 2;
            let v3 = v0 + 3;
            mesh.indices.extend_from_slice(&[v0, v2, v3, v0, v3, v1]);
        }
        painter.add(egui::Shape::mesh(mesh));
    }

    painter.add(egui::Shape::line(curve_pts, Stroke::new(2.0, color)));

    let last_idx = days.len() - 1;
    for (idx, pt) in anchors.iter().enumerate() {
        let runs = days[idx].1;
        if runs == 0 {
            painter.circle_filled(*pt, 1.8, palette::BORDER_STRONG);
        } else if idx == last_idx {
            painter.circle_filled(
                *pt,
                5.0,
                Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 45),
            );
            painter.circle_filled(*pt, 2.8, palette::ORANGE);
            painter.circle_stroke(*pt, 2.8, Stroke::new(1.3, color));
        } else {
            painter.circle_filled(*pt, 2.4, palette::BG_CARD);
            painter.circle_stroke(*pt, 2.4, Stroke::new(1.4, color));
        }
    }

    if let Some(pointer) = resp.hover_pos() {
        if rect.expand(4.0).contains(pointer) {
            if let Some((h_idx, h_pt)) = anchors
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| (a.x - pointer.x).abs().total_cmp(&(b.x - pointer.x).abs()))
            {
                painter.line_segment(
                    [Pos2::new(h_pt.x, top_y - 2.0), Pos2::new(h_pt.x, base_y)],
                    Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 95),
                    ),
                );
                painter.circle_filled(*h_pt, 3.6, palette::TEXT_PRIMARY);
                painter.circle_stroke(*h_pt, 3.6, Stroke::new(1.5, color));

                let (ref day_key, runs, dur_sec) = days[h_idx];
                let today_tag = if h_idx == last_idx {
                    tr(lang, "（今天）", " (Today)")
                } else {
                    ""
                };
                resp.clone().on_hover_ui_at_pointer(|ui| {
                    ui.label(
                        RichText::new(format!("{day_key}{today_tag}"))
                            .size(11.5)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                    if runs == 0 {
                        ui.label(
                            RichText::new(tr(lang, "未训练", "Rest day"))
                                .size(11.0)
                                .color(palette::TEXT_MUTED),
                        );
                    } else {
                        ui.label(
                            RichText::new(match lang {
                                UiLang::Zh => {
                                    format!("{runs} 局 · {}", format_duration_compact(dur_sec))
                                }
                                UiLang::En => {
                                    format!("{runs} runs · {}", format_duration_compact(dur_sec))
                                }
                            })
                            .size(11.0)
                            .color(color),
                        );
                    }
                });
            }
        }
    }
}

/// 使用 Catmull-Rom 样条插值绘制丝滑最近分数趋势图 + 均值虚线 + 悬停节点 Tooltip
fn draw_recent_score_spline(
    resp: &egui::Response,
    painter: &egui::Painter,
    runs: &[&SessionSummaryEntry],
    lang: UiLang,
) {
    let rect = resp.rect;
    if runs.is_empty() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            tr(lang, "暂无同场景分数序列", "No score history"),
            FontId::proportional(11.5),
            palette::TEXT_MUTED,
        );
        return;
    }

    let plot = Rect::from_min_max(
        Pos2::new(rect.min.x + 36.0, rect.min.y + 8.0),
        Pos2::new(rect.max.x - 8.0, rect.max.y - 10.0),
    );
    let scores: Vec<f32> = runs.iter().map(|s| s.official_score).collect();
    let raw_min = scores.iter().copied().fold(f32::INFINITY, f32::min);
    let raw_max = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let pad = ((raw_max - raw_min) * 0.18).max(raw_max.abs() * 0.05).max(1.0);
    let y_min = (raw_min - pad).max(0.0);
    let y_max = raw_max + pad;
    let avg = scores.iter().sum::<f32>() / scores.len() as f32;

    // 3 条柔和水平网格线 + 左侧刻度
    for frac in [0.0_f32, 0.5, 1.0] {
        let y = plot.max.y - frac * plot.height();
        let val = y_min + frac * (y_max - y_min);
        painter.line_segment(
            [Pos2::new(plot.min.x, y), Pos2::new(plot.max.x, y)],
            Stroke::new(1.0, palette::GRID_LINE),
        );
        painter.text(
            Pos2::new(plot.min.x - 5.0, y),
            Align2::RIGHT_CENTER,
            format_compact_number(val),
            FontId::proportional(9.5),
            palette::TEXT_MUTED,
        );
    }

    // 琥珀虚线均值线
    let avg_t = ((avg - y_min) / (y_max - y_min).max(1e-4)).clamp(0.0, 1.0);
    let avg_y = plot.max.y - avg_t * plot.height();
    draw_dashed_line(
        painter,
        Pos2::new(plot.min.x, avg_y),
        Pos2::new(plot.max.x, avg_y),
        Stroke::new(1.2, palette::GOLD.linear_multiply(0.7)),
        4.0,
        3.0,
    );

    let n = runs.len();
    let anchors: Vec<Pos2> = runs
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let tx = if n <= 1 { 0.5 } else { i as f32 / (n - 1) as f32 };
            let ty = ((s.official_score - y_min) / (y_max - y_min).max(1e-4)).clamp(0.0, 1.0);
            Pos2::new(plot.min.x + tx * plot.width(), plot.max.y - ty * plot.height())
        })
        .collect();

    if anchors.len() >= 2 {
        let smooth = catmull_rom_smooth_points(&anchors, 8, plot.min.y, plot.max.y);
        painter.add(egui::Shape::line(smooth, Stroke::new(2.0, palette::GREEN)));
    }

    let hover = resp.hover_pos();
    let mut hovered_idx: Option<usize> = None;
    let mut best_d = 12.0_f32;
    for (idx, pt) in anchors.iter().enumerate() {
        painter.circle_filled(*pt, 2.8, palette::TEXT_PRIMARY);
        painter.circle_stroke(*pt, 3.3, Stroke::new(1.2, palette::GREEN));
        if let Some(hp) = hover {
            let d = hp.distance(*pt);
            if d < best_d {
                best_d = d;
                hovered_idx = Some(idx);
            }
        }
    }
    if let Some(i) = hovered_idx {
        let e = runs[i];
        painter.circle_stroke(anchors[i], 6.0, Stroke::new(1.5, palette::accent()));
        resp.clone().on_hover_text(format!(
            "{}  •  {} {:.1}  •  {:.1}%",
            e.date_label,
            tr(lang, "分数", "Score"),
            e.official_score,
            e.accuracy_pct
        ));
    }
}

/// 「最近训练项目」横向条形统计图：左侧场景名 + 中部条形 + 右侧数值。
///
/// 超出可视行数的项目合并为末尾「其他」条；返回被点击的真实项目下标（用于跳转历史记录）。
fn draw_scenario_bar_chart(
    resp: &egui::Response,
    painter: &egui::Painter,
    rows: &[ScenarioTrendRow],
    metric: OverviewTrendMetric,
    lang: UiLang,
) -> Option<usize> {
    let rect = resp.rect;
    painter.rect_filled(rect, Rounding::same(8.0), palette::BG_CANVAS);
    painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));
    if rows.is_empty() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            tr(lang, "该时间范围内暂无训练记录", "No runs in this range"),
            FontId::proportional(12.0),
            palette::TEXT_MUTED,
        );
        return None;
    }

    let inner = rect.shrink2(Vec2::new(10.0, 8.0));
    let row_h = 24.0;
    let max_rows = ((inner.height() / row_h).floor() as usize).clamp(1, 8);
    let (shown, others) = if rows.len() > max_rows {
        (&rows[..max_rows - 1], Some(&rows[max_rows - 1..]))
    } else {
        (rows, None)
    };

    // 「其他」聚合值：局数 / 时长求和，均分按有效样本数加权
    let others_val = others.map(|rest| match metric {
        OverviewTrendMetric::Runs => rest.iter().map(|r| r.runs as f32).sum::<f32>(),
        OverviewTrendMetric::Playtime => {
            rest.iter().map(|r| r.playtime_sec as f32).sum::<f32>() / 60.0
        }
        OverviewTrendMetric::AvgScore => {
            let sum: f32 = rest.iter().map(|r| r.score_sum).sum();
            let cnt: usize = rest.iter().map(|r| r.score_cnt).sum();
            if cnt == 0 {
                0.0
            } else {
                sum / cnt as f32
            }
        }
    });
    let max_v = shown
        .iter()
        .map(|r| r.metric_value(metric))
        .chain(others_val)
        .fold(0.0_f32, f32::max)
        .max(1e-3);

    let label_w = (inner.width() * 0.34).clamp(64.0, 150.0);
    let value_w = 52.0;
    let bar_x0 = inner.min.x + label_w + 6.0;
    let bar_x1 = (inner.max.x - value_w - 6.0).max(bar_x0 + 20.0);
    let label_chars = (label_w / 6.6).max(6.0) as usize;

    let hover = resp.hover_pos();
    let mut hovered: Option<usize> = None;
    let total_rows = shown.len() + usize::from(others.is_some());
    for i in 0..total_rows {
        let band = Rect::from_min_size(
            Pos2::new(inner.min.x, inner.min.y + i as f32 * row_h),
            Vec2::new(inner.width(), row_h),
        );
        if let Some(hp) = hover {
            if band.contains(hp) {
                hovered = Some(i);
            }
        }
    }

    for i in 0..total_rows {
        let is_other = i >= shown.len();
        let (name, val, col, runs) = if is_other {
            (
                match lang {
                    UiLang::Zh => format!("其他 {} 项", others.map(|r| r.len()).unwrap_or(0)),
                    UiLang::En => format!("Others ({})", others.map(|r| r.len()).unwrap_or(0)),
                },
                others_val.unwrap_or(0.0),
                palette::TEXT_MUTED,
                others.map(|r| r.iter().map(|x| x.runs).sum::<usize>()).unwrap_or(0),
            )
        } else {
            let r = &shown[i];
            (
                truncate_str(&r.name, label_chars),
                r.metric_value(metric),
                category_color(r.category),
                r.runs,
            )
        };
        let cy = inner.min.y + i as f32 * row_h + row_h * 0.5 - 2.0;
        let is_hover = hovered == Some(i);

        painter.text(
            Pos2::new(inner.min.x, cy),
            Align2::LEFT_CENTER,
            name,
            FontId::proportional(11.0),
            if is_hover {
                palette::TEXT_PRIMARY
            } else {
                palette::TEXT_SECONDARY
            },
        );
        let track = Rect::from_min_max(
            Pos2::new(bar_x0, cy - 6.0),
            Pos2::new(bar_x1, cy + 6.0),
        );
        painter.rect_filled(track, Rounding::same(3.0), palette::BG_CARD_ALT);
        let bw = ((val / max_v) * track.width()).clamp(if val > 0.0 { 2.0 } else { 0.0 }, track.width());
        if bw > 0.0 {
            let bar = Rect::from_min_max(track.min, Pos2::new(track.min.x + bw, track.max.y));
            painter.rect_filled(bar, Rounding::same(3.0), col);
            if is_hover {
                painter.rect_stroke(bar, Rounding::same(3.0), Stroke::new(1.0, palette::TEXT_PRIMARY));
            }
        }
        let val_txt = match metric {
            OverviewTrendMetric::Runs => format!("{}", runs),
            OverviewTrendMetric::Playtime => format!("{:.0}m", val),
            OverviewTrendMetric::AvgScore => format_compact_number(val),
        };
        painter.text(
            Pos2::new(inner.max.x, cy),
            Align2::RIGHT_CENTER,
            val_txt,
            FontId::proportional(11.0),
            palette::TEXT_PRIMARY,
        );
    }

    if let Some(i) = hovered {
        if let Some(r) = shown.get(i) {
            let avg = if r.score_cnt == 0 {
                "—".to_string()
            } else {
                format!("{:.1}", r.score_sum / r.score_cnt as f32)
            };
            resp.clone().on_hover_text(format!(
                "{}  ·  {}\n{}: {}  ·  {}: {}  ·  {}: {}  ·  {}: {:.1}",
                r.name,
                r.category.label_i18n(lang),
                tr(lang, "局数", "Runs"),
                r.runs,
                tr(lang, "时长", "Time"),
                format_duration_compact(r.playtime_sec),
                tr(lang, "均分", "Avg"),
                avg,
                tr(lang, "最佳", "Best"),
                r.best_score,
            ));
            if resp.interact(Sense::click()).clicked() {
                return Some(i);
            }
        }
    }
    None
}

/// 本月训练日历热力网格：无训练灰色、按达成度灰→橙渐变、达标绿色；今天描青边，未来日仅留暗轮廓。
///
/// 返回被点击且当天有训练记录的日期（自 1970-01-01 起的连续天数）。
fn draw_calendar_grid(
    resp: &egui::Response,
    painter: &egui::Painter,
    year: i64,
    month: u32,
    today: i64,
    goal: usize,
    day_counts: &BTreeMap<i64, usize>,
    lang: UiLang,
) -> Option<i64> {
    let rect = resp.rect;
    let month_first =
        parse_ymd_days(&format!("{:04}-{:02}-01", year, month)).unwrap_or(today);
    let month_len = days_in_month(year, month) as i64;
    let offset = weekday_mon0(month_first) as i64;
    let n_rows = ((offset + month_len + 6) / 7).max(1);

    let gap = 4.0;
    let header_h = 16.0;
    let cell_w = ((rect.width() - 6.0 * gap) / 7.0).max(12.0);
    let grid_h = (rect.height() - header_h - 4.0).max(40.0);
    let cell_h = ((grid_h - (n_rows as f32 - 1.0) * gap) / n_rows as f32).clamp(16.0, 34.0);

    let weekdays_zh = ["一", "二", "三", "四", "五", "六", "日"];
    let weekdays_en = ["M", "T", "W", "T", "F", "S", "S"];
    let col_x = |c: i64| rect.min.x + c as f32 * (cell_w + gap);
    for c in 0..7 {
        let lbl = match lang {
            UiLang::Zh => weekdays_zh[c],
            UiLang::En => weekdays_en[c],
        };
        painter.text(
            Pos2::new(col_x(c as i64) + cell_w * 0.5, rect.min.y + 7.0),
            Align2::CENTER_CENTER,
            lbl,
            FontId::proportional(10.0),
            palette::TEXT_MUTED,
        );
    }

    let hover = resp.hover_pos();
    let mut clicked: Option<i64> = None;
    for d in 1..=month_len {
        let idx = offset + d - 1;
        let r = idx / 7;
        let c = idx % 7;
        let cell = Rect::from_min_size(
            Pos2::new(col_x(c), rect.min.y + header_h + r as f32 * (cell_h + gap)),
            Vec2::new(cell_w, cell_h),
        );
        let day_abs = month_first + d - 1;
        let runs = day_counts.get(&day_abs).copied().unwrap_or(0);
        let is_future = day_abs > today;
        let ratio = runs as f32 / goal.max(1) as f32;

        if is_future {
            painter.rect_stroke(
                cell,
                Rounding::same(5.0),
                Stroke::new(1.0, palette::BORDER),
            );
        } else {
            painter.rect_filled(cell, Rounding::same(5.0), goal_cell_color(runs, goal));
        }
        if day_abs == today {
            painter.rect_stroke(
                cell,
                Rounding::same(5.0),
                Stroke::new(1.5, palette::border_accent()),
            );
        }

        let txt_col = if is_future || runs == 0 {
            palette::TEXT_MUTED
        } else if ratio >= 0.6 {
            palette::TEXT_DARK
        } else {
            palette::TEXT_PRIMARY
        };
        painter.text(
            Pos2::new(cell.center().x, cell.min.y + cell_h * 0.32),
            Align2::CENTER_CENTER,
            format!("{}", d),
            FontId::proportional(11.0),
            txt_col,
        );
        // 当日局数独立配色：深色半透明徽章 + 薄荷青数字，
        // 无论格子底色是灰 / 橙 / 绿都与上方日期数字明显区分，且始终保证对比度。
        if runs > 0 && cell_h >= 22.0 {
            let chip_w_raw: f32 = if runs >= 100 {
                23.0
            } else if runs >= 10 {
                18.0
            } else {
                14.0
            };
            let chip_w = chip_w_raw.min(cell_w - 4.0);
            let chip_c = Pos2::new(cell.center().x, cell.min.y + cell_h * 0.76);
            let chip = Rect::from_center_size(chip_c, Vec2::new(chip_w, 11.0));
            painter.rect_filled(chip, Rounding::same(3.0), CALENDAR_COUNT_CHIP);
            painter.text(
                chip_c,
                Align2::CENTER_CENTER,
                format!("{}", runs),
                FontId::proportional(9.0),
                CALENDAR_COUNT_TEXT,
            );
        }

        if let Some(hp) = hover {
            if cell.contains(hp) {
                painter.rect_stroke(
                    cell,
                    Rounding::same(5.0),
                    Stroke::new(1.0, palette::BORDER_STRONG),
                );
                let tip = if is_future {
                    format!("{}  ·  {}", format_day_key(day_abs), tr(lang, "尚未开始", "Upcoming"))
                } else {
                    format!(
                        "{}\n{}: {} / {}  ({:.0}%)",
                        format_day_key(day_abs),
                        tr(lang, "训练局数", "Runs"),
                        runs,
                        goal.max(1),
                        ratio * 100.0
                    )
                };
                resp.clone().on_hover_text(tip);
                if runs > 0 && resp.interact(Sense::click()).clicked() {
                    clicked = Some(day_abs);
                }
            }
        }
    }
    clicked
}

/// 底部左下大图：表现与灵敏度 / 同场景分布散点画布
fn draw_overview_scatter_plot(
    resp: &egui::Response,
    painter: &egui::Painter,
    runs: &[&SessionSummaryEntry],
    metric: OverviewScatterMetric,
    multi_sens_mode: bool,
    lang: UiLang,
) {
    let rect = resp.rect;
    painter.rect_filled(rect, Rounding::same(8.0), palette::BG_CANVAS);
    painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

    if runs.is_empty() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            tr(lang, "所选范围暂无有效对局", "No matching sessions in range"),
            FontId::proportional(12.0),
            palette::TEXT_MUTED,
        );
        return;
    }

    let plot = Rect::from_min_max(
        Pos2::new(rect.min.x + 48.0, rect.min.y + 14.0),
        Pos2::new(rect.max.x - 16.0, rect.max.y - 26.0),
    );
    let extract = |s: &SessionSummaryEntry| -> f32 {
        match metric {
            OverviewScatterMetric::Score => s.official_score,
            OverviewScatterMetric::Accuracy => s.accuracy_pct,
        }
    };

    let y_vals: Vec<f32> = runs.iter().map(|s| extract(s)).collect();
    let raw_min = y_vals.iter().copied().fold(f32::INFINITY, f32::min);
    let raw_max = y_vals.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let pad = ((raw_max - raw_min) * 0.14).max(raw_max.abs() * 0.04).max(1.0);
    let y_min = (raw_min - pad).max(0.0);
    let y_max = if metric == OverviewScatterMetric::Accuracy {
        (raw_max + pad).min(100.0)
    } else {
        raw_max + pad
    };

    for step in 0..=4 {
        let frac = step as f32 / 4.0;
        let y = plot.max.y - frac * plot.height();
        let val = y_min + frac * (y_max - y_min);
        painter.line_segment(
            [Pos2::new(plot.min.x, y), Pos2::new(plot.max.x, y)],
            Stroke::new(1.0, palette::GRID_LINE),
        );
        let lbl = if metric == OverviewScatterMetric::Accuracy {
            format!("{:.0}%", val)
        } else {
            format_compact_number(val)
        };
        painter.text(
            Pos2::new(plot.min.x - 6.0, y),
            Align2::RIGHT_CENTER,
            lbl,
            FontId::proportional(10.0),
            palette::TEXT_MUTED,
        );
    }

    let (x_min, x_max) = if multi_sens_mode {
        let lo = runs
            .iter()
            .filter_map(|s| s.cm_per_360)
            .fold(f32::INFINITY, f32::min);
        let hi = runs
            .iter()
            .filter_map(|s| s.cm_per_360)
            .fold(f32::NEG_INFINITY, f32::max);
        let xpad = ((hi - lo) * 0.15).max(1.0);
        (lo - xpad, hi + xpad)
    } else {
        (0.0_f32, (runs.len().saturating_sub(1)).max(1) as f32)
    };

    // X 轴底标
    if multi_sens_mode {
        for frac in [0.0_f32, 0.5, 1.0] {
            let x = plot.min.x + frac * plot.width();
            let val = x_min + frac * (x_max - x_min);
            painter.text(
                Pos2::new(x, rect.max.y - 6.0),
                Align2::CENTER_BOTTOM,
                format!("{:.1} cm", val),
                FontId::proportional(10.0),
                palette::TEXT_MUTED,
            );
        }
    } else {
        painter.text(
            Pos2::new(plot.min.x, rect.max.y - 6.0),
            Align2::LEFT_BOTTOM,
            runs.first().map(|s| s.date_day.as_str()).unwrap_or(""),
            FontId::proportional(10.0),
            palette::TEXT_MUTED,
        );
        painter.text(
            Pos2::new(plot.max.x, rect.max.y - 6.0),
            Align2::RIGHT_BOTTOM,
            runs.last().map(|s| s.date_day.as_str()).unwrap_or(""),
            FontId::proportional(10.0),
            palette::TEXT_MUTED,
        );
        let avg = y_vals.iter().sum::<f32>() / y_vals.len() as f32;
        let avg_y = plot.max.y
            - ((avg - y_min) / (y_max - y_min).max(1e-4)).clamp(0.0, 1.0) * plot.height();
        draw_dashed_line(
            painter,
            Pos2::new(plot.min.x, avg_y),
            Pos2::new(plot.max.x, avg_y),
            Stroke::new(1.1, palette::GOLD.linear_multiply(0.65)),
            5.0,
            4.0,
        );
    }

    let hover = resp.hover_pos();
    let mut hovered: Option<(usize, Pos2)> = None;
    let mut best_d = 11.0_f32;

    for (idx, s) in runs.iter().enumerate() {
        let xv = if multi_sens_mode {
            s.cm_per_360.unwrap_or((x_min + x_max) * 0.5)
        } else {
            idx as f32
        };
        let tx = if runs.len() <= 1 && !multi_sens_mode {
            0.5
        } else {
            ((xv - x_min) / (x_max - x_min).max(1e-4)).clamp(0.0, 1.0)
        };
        let ty = ((extract(s) - y_min) / (y_max - y_min).max(1e-4)).clamp(0.0, 1.0);
        let pt = Pos2::new(
            plot.min.x + tx * plot.width(),
            plot.max.y - ty * plot.height(),
        );
        painter.circle_filled(
            pt,
            6.5,
            palette::GREEN.linear_multiply(0.16),
        );
        painter.circle_filled(pt, 4.0, palette::GREEN);
        if let Some(hp) = hover {
            let d = hp.distance(pt);
            if d < best_d {
                best_d = d;
                hovered = Some((idx, pt));
            }
        }
    }

    if let Some((idx, pt)) = hovered {
        let s = runs[idx];
        painter.circle_stroke(pt, 7.0, Stroke::new(1.6, palette::accent()));
        let sens_note = s
            .cm_per_360
            .map(|cm| format!("  •  {:.1} cm/360°", cm))
            .unwrap_or_default();
        resp.clone().on_hover_text(format!(
            "{}  •  Score {:.1}  •  Acc {:.1}%{}",
            s.date_label, s.official_score, s.accuracy_pct, sens_note
        ));
    }
}

/// 底部右下大图：会话场景构成甜甜圈图（Top 6 场景 + 其他，居中总数 + 外部图例）
fn draw_composition_donut(
    ui: &mut egui::Ui,
    pool: &[&SessionSummaryEntry],
    lang: UiLang,
) {
    let w = ui.available_width().max(220.0);
    let h = (ui.available_height() - 4.0).max(195.0);
    if pool.is_empty() {
        let (r, p) = ui.allocate_painter(Vec2::new(w, h), Sense::hover());
        p.rect_filled(r.rect, Rounding::same(8.0), palette::BG_CANVAS);
        p.rect_stroke(r.rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));
        p.text(
            r.rect.center(),
            Align2::CENTER_CENTER,
            tr(lang, "暂无对局数据", "No sessions in scope"),
            FontId::proportional(12.0),
            palette::TEXT_MUTED,
        );
        return;
    }

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for s in pool {
        *counts.entry(s.scenario_name.clone()).or_insert(0) += 1;
    }
    let mut ranked: Vec<(String, usize)> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let mut slices: Vec<(String, usize, Color32)> = Vec::new();
    let palette_colors = [
        palette::accent(),
        palette::GREEN,
        palette::chart_secondary(),
        palette::VIOLET,
        palette::AMBER,
        palette::ORANGE,
        palette::TEXT_SECONDARY,
    ];
    let mut other_sum = 0usize;
    for (idx, (name, cnt)) in ranked.into_iter().enumerate() {
        if idx < 6 {
            slices.push((name, cnt, palette_colors[idx % palette_colors.len()]));
        } else {
            other_sum += cnt;
        }
    }
    if other_sum > 0 {
        slices.push((tr(lang, "其他场景", "Others").to_string(), other_sum, palette_colors[6]));
    }
    let total = pool.len().max(1);

    let donut_render = |ui: &mut egui::Ui, size: Vec2| {
        let (resp, painter) = ui.allocate_painter(size, Sense::hover());
        let rect = resp.rect;
        let center = rect.center();
        let radius = (rect.width().min(rect.height()) * 0.37).clamp(48.0, 82.0);
        let stroke_w = 18.0;

        painter.circle_stroke(center, radius, Stroke::new(stroke_w, palette::BG_CANVAS));
        let mut cursor = -std::f32::consts::FRAC_PI_2;
        for (_, cnt, col) in &slices {
            let sweep = (*cnt as f32 / total as f32) * std::f32::consts::TAU;
            draw_ring_arc(&painter, center, radius, cursor, cursor + sweep, stroke_w, *col);
            cursor += sweep;
        }
        painter.text(
            Pos2::new(center.x, center.y - 8.0),
            Align2::CENTER_CENTER,
            format!("{}", total),
            FontId::proportional(24.0),
            palette::TEXT_PRIMARY,
        );
        painter.text(
            Pos2::new(center.x, center.y + 12.0),
            Align2::CENTER_CENTER,
            tr(lang, "局总计", "runs"),
            FontId::proportional(10.5),
            palette::TEXT_MUTED,
        );
    };

    if w >= 390.0 {
        ui.columns(2, |cols| {
            let cw = cols[0].available_width().max(140.0);
            cols[0].vertical(|ui| donut_render(ui, Vec2::new(cw, h)));
            cols[1].vertical(|ui| {
                ui.add_space(10.0);
                for (name, cnt, col) in &slices {
                    let pct = (*cnt as f32 / total as f32) * 100.0;
                    ui.horizontal(|ui| {
                        let (dr, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                        ui.painter().circle_filled(dr.center(), 4.0, *col);
                        ui.label(
                            RichText::new(truncate_str(name, 20))
                                .size(11.5)
                                .color(palette::TEXT_PRIMARY),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{} ({:.0}%)", cnt, pct))
                                    .size(11.0)
                                    .color(palette::TEXT_MUTED),
                            );
                        });
                    });
                    ui.add_space(4.0);
                }
            });
        });
    } else {
        donut_render(ui, Vec2::new(w, (h * 0.62).max(140.0)));
        ui.horizontal_wrapped(|ui| {
            for (name, cnt, col) in &slices {
                let (dr, _) = ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
                ui.painter().circle_filled(dr.center(), 3.5, *col);
                ui.label(
                    RichText::new(format!("{} ×{}", truncate_str(name, 14), cnt))
                        .size(10.5)
                        .color(palette::TEXT_SECONDARY),
                );
            }
        });
    }
}

/// 构造评分页单个 Hero 信息摘要结构（兼容单局模式与多局周期模式）
struct RatingHeroSummary {
    title: String,
    desc: String,
    pills: Vec<(String, Color32)>,
}

/// 渲染「评分 (In-App Rating)」一级页面：支持单局与一天/一周/一个月/自定义/全部时间周期评估，并支持按项目筛选
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_rating_page(
    ctx: &egui::Context,
    lang: UiLang,
    sessions: &[SessionSummaryEntry],
    selected_session_path: Option<&Path>,
    current_report: Option<&AiCoachSessionReport>,
    fallback_sens: Option<&SensitivityMeta>,
    grip_key: &str,
    data_save_dir: &Path,
    replay: Option<&crate::gui::replay_math::ReplaySequence>,
    rating_state: &mut RatingUiState,
    html_feedback: &mut Option<(bool, String, Option<PathBuf>)>,
) -> PageNavActions {
    let mut actions = PageNavActions::default();
    let today_days = today_days_local();
    let lang_code: u8 = match lang {
        UiLang::Zh => 0,
        UiLang::En => 1,
    };
    let fallback_cm_bits: i64 = fallback_sens
        .map(|s| (s.cm_per_360 * 100.0).round() as i64)
        .unwrap_or(0);
    let grip_owned = grip_key.to_string();

    egui::CentralPanel::default()
        .frame(
            egui::Frame::none()
                .fill(palette::BG_ROOT)
                .inner_margin(Margin::symmetric(20.0, 16.0)),
        )
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .id_source("rating_page_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr(lang, "能力评分 & 手部紧张度", "Ability Rating & Hand Tension"))
                                .size(21.0)
                                .bold()
                                .color(palette::TEXT_PRIMARY),
                        );
                        ui.add_space(6.0);
                        render_mini_pill(ui, tr(lang, "六维生物力学评估", "6-Axis Assessment"), palette::GREEN);
                        render_mini_pill(
                            ui,
                            tr(lang, "仅应用内参考 · 不导出给 AI", "In-App Only · Not Exported to AI"),
                            palette::TEAL,
                        );
                        // 评分口径标签：六维评分与张力聚合只收录完整采集局，避免把缺帧/回填局误当成低分依据
                        render_mini_pill(
                            ui,
                            tr(lang, "仅完整采集局参与评估", "Complete Runs Only"),
                            palette::chart_secondary(),
                        )
                        .on_hover_text(tr(
                            lang,
                            "评分口径：只有完整 3D 遥测局参与六维评分与手部张力聚合；缺帧、RawInput 回填与合成演示局直接跳过，官方历史（.perf / Stats.csv）不参与评分。",
                            "Rating scope: only complete 3D telemetry runs feed the 6-axis scores and hand-tension aggregation. Incomplete, RawInput-backfilled and synthetic runs are skipped; official history (.perf / Stats.csv) never participates.",
                        ));
                    });
                    ui.add_space(8.0);

                    // 第一行筛选栏：时间周期胶囊 + 训练项目下拉筛选
                    let run_unit = tr(lang, "局", " runs");
                    let date_filtered_only = filter_rating_sessions(
                        sessions,
                        rating_state.scope,
                        &rating_state.custom_start,
                        &rating_state.custom_end,
                        None,
                        today_days,
                    );
                    let owned_for_scenarios: Vec<SessionSummaryEntry> =
                        date_filtered_only.iter().map(|s| (*s).clone()).collect();
                    let scenarios_in_scope =
                        collect_available_scenarios_by_recency(&owned_for_scenarios);

                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr(lang, "评估周期:", "Period:"))
                                .size(12.0)
                                .color(palette::TEXT_SECONDARY),
                        );
                        render_segmented_pill_bar(
                            ui,
                            &mut rating_state.scope,
                            &[
                                (RatingTimeScope::SingleSession, tr(lang, "单局", "Run")),
                                (RatingTimeScope::Day, tr(lang, "一天", "1D")),
                                (RatingTimeScope::Week, tr(lang, "一周", "7D")),
                                (RatingTimeScope::Month, tr(lang, "一个月", "30D")),
                                (RatingTimeScope::Custom, tr(lang, "自定义", "Custom")),
                                (RatingTimeScope::AllTime, tr(lang, "全部时间", "All Time")),
                            ],
                        );
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(tr(lang, "训练项目:", "Scenario:"))
                                .size(12.0)
                                .color(palette::TEXT_SECONDARY),
                        );
                        let cur_scen_text = match rating_state.selected_scenario.as_deref() {
                            Some(scen) => {
                                let cnt = scenarios_in_scope
                                    .iter()
                                    .find(|(n, _)| n.trim() == scen.trim())
                                    .map(|(_, c)| *c)
                                    .unwrap_or(0);
                                format!("{} ({}{})", truncate_str(scen, 24), cnt, run_unit)
                            }
                            None => format!(
                                "{} ({}{})",
                                tr(lang, "全部项目", "All Scenarios"),
                                date_filtered_only.len(),
                                run_unit
                            ),
                        };
                        let prev_scen = rating_state.selected_scenario.clone();
                        egui::ComboBox::from_id_source("rating_scenario_combo")
                            .selected_text(cur_scen_text)
                            .width(230.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut rating_state.selected_scenario,
                                    None,
                                    format!(
                                        "{} ({}{})",
                                        tr(lang, "全部项目", "All Scenarios"),
                                        date_filtered_only.len(),
                                        run_unit
                                    ),
                                );
                                for (scen, cnt) in &scenarios_in_scope {
                                    ui.selectable_value(
                                        &mut rating_state.selected_scenario,
                                        Some(scen.clone()),
                                        format!("{} ({}{})", scen, cnt, run_unit),
                                    );
                                }
                            });
                        // 单局模式下若切换了项目且当前选中对局不属于新项目，自动切换至该项目最新一局
                        if rating_state.scope == RatingTimeScope::SingleSession
                            && rating_state.selected_scenario != prev_scen
                        {
                            if let Some(ref scen) = rating_state.selected_scenario {
                                let cur_matches = selected_session_path
                                    .and_then(|sel| sessions.iter().find(|s| s.path == sel))
                                    .is_some_and(|s| {
                                        is_rating_eligible_summary(s)
                                            && s.scenario_name.trim() == scen.trim()
                                    });
                                if !cur_matches {
                                    if let Some(first_hit) = sessions
                                        .iter()
                                        .find(|s| is_rating_eligible_summary(s) && s.scenario_name.trim() == scen.trim())
                                    {
                                        actions.select_session_path = Some(first_hit.path.clone());
                                    }
                                }
                            }
                        }
                    });

                    // 自定义日期范围输入框（首次切换自动填入近 7 天，格式非法红字提示并安全回退）
                    if rating_state.scope == RatingTimeScope::Custom {
                        if rating_state.custom_start.is_empty() {
                            rating_state.custom_start = format_day_key(today_days - 6);
                        }
                        if rating_state.custom_end.is_empty() {
                            rating_state.custom_end = format_day_key(today_days);
                        }
                        let start_ok = parse_ymd_days(&rating_state.custom_start).is_some();
                        let end_ok = parse_ymd_days(&rating_state.custom_end).is_some();
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(tr(lang, "自定义区间 从", "Custom Range From"))
                                    .size(11.5)
                                    .color(palette::TEXT_SECONDARY),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut rating_state.custom_start)
                                    .desired_width(92.0)
                                    .hint_text("YYYY-MM-DD")
                                    .text_color(if start_ok {
                                        palette::TEXT_PRIMARY
                                    } else {
                                        palette::RED
                                    }),
                            );
                            ui.label(
                                RichText::new(tr(lang, "至", "To"))
                                    .size(11.5)
                                    .color(palette::TEXT_SECONDARY),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut rating_state.custom_end)
                                    .desired_width(92.0)
                                    .hint_text("YYYY-MM-DD")
                                    .text_color(if end_ok {
                                        palette::TEXT_PRIMARY
                                    } else {
                                        palette::RED
                                    }),
                            );
                            if !start_ok || !end_ok {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "日期格式需为 YYYY-MM-DD（暂按近 7 天统计）",
                                        "Use YYYY-MM-DD (falling back to 7D)",
                                    ))
                                    .size(11.0)
                                    .color(palette::RED),
                                );
                            }
                        });
                    }

                    // 根据评估模式准备用于展示的 Insights 与 Hero 摘要
                    let single_insights = if rating_state.scope == RatingTimeScope::SingleSession {
                        current_report
                            .filter(|r| is_rating_eligible_report(r))
                            .map(|rep| {
                                compute_local_session_insights(rep, fallback_sens, grip_key, lang)
                            })
                    } else {
                        None
                    };

                    if rating_state.scope == RatingTimeScope::SingleSession {
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(tr(lang, "查看对局:", "Session:"))
                                    .size(12.0)
                                    .color(palette::TEXT_SECONDARY),
                            );
                            let filtered_single: Vec<&SessionSummaryEntry> = sessions
                                .iter()
                                .filter(|s| is_rating_eligible_summary(s))
                                .filter(|s| {
                                    rating_state
                                        .selected_scenario
                                        .as_deref()
                                        .is_none_or(|sc| s.scenario_name.trim() == sc.trim())
                                })
                                .take(40)
                                .collect();
                            let current_label = selected_session_path
                                .and_then(|sel| sessions.iter().find(|s| s.path == sel))
                                .map(|s| {
                                    format!(
                                        "{} · {} ({:.1}%)",
                                        s.date_label,
                                        truncate_str(&s.scenario_name, 26),
                                        s.accuracy_pct
                                    )
                                })
                                .unwrap_or_else(|| tr(lang, "尚未选择对局", "No Session").to_string());

                            egui::ComboBox::from_id_source("rating_session_combo")
                                .selected_text(current_label)
                                .width(300.0)
                                .show_ui(ui, |ui| {
                                    for entry in filtered_single {
                                        let selected = selected_session_path == Some(entry.path.as_path());
                                        let item_lbl = format!(
                                            "{} · {} ({:.0} | {:.1}%)",
                                            entry.date_label,
                                            truncate_str(&entry.scenario_name, 24),
                                            entry.official_score,
                                            entry.accuracy_pct
                                        );
                                        if ui.selectable_label(selected, item_lbl).clicked() {
                                            actions.select_session_path = Some(entry.path.clone());
                                        }
                                    }
                                });

                            if let (Some(rep), Some(ins)) = (current_report, single_insights.as_ref()) {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(tr(lang, "导出离线 HTML 战报", "Export HTML Report"))
                                                .size(12.0)
                                                .bold()
                                                .color(palette::TEXT_DARK),
                                        )
                                        .fill(palette::accent())
                                        .stroke(Stroke::NONE)
                                        .rounding(Rounding::same(8.0)),
                                    )
                                    .clicked()
                                {
                                    match export_html_report_to_dir(data_save_dir, rep, ins, lang) {
                                        Ok(path) => {
                                            *html_feedback = Some((
                                                false,
                                                match lang {
                                                    UiLang::Zh => format!("已导出离线战报: {}", path.display()),
                                                    UiLang::En => format!("Exported HTML report: {}", path.display()),
                                                },
                                                Some(path),
                                            ));
                                        }
                                        Err(err) => *html_feedback = Some((true, err, None)),
                                    }
                                }
                            }
                        });

                        if let Some((is_err, ref msg, ref opt_path)) = *html_feedback {
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(msg)
                                        .size(11.5)
                                        .color(if is_err { palette::RED } else { palette::GREEN }),
                                );
                                if let Some(ref p) = opt_path {
                                    if ui
                                        .small_button(tr(lang, "在浏览器中打开", "Open HTML"))
                                        .clicked()
                                    {
                                        #[cfg(windows)]
                                        {
                                            let _ = std::process::Command::new("explorer.exe").arg(p).spawn();
                                        }
                                    }
                                }
                            });
                        }
                    }

                    ui.add_space(12.0);

                    if rating_state.scope == RatingTimeScope::SingleSession
                        && current_report
                            .is_some_and(|r| r.session_meta.integrity_check.incomplete_frames())
                    {
                        render_section_card(
                            ui,
                            tr(lang, "已保留官方成绩", "Official Results Preserved"),
                            |ui| {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "逐帧数据不完整，已保留官方成绩，本局跳过评分。",
                                        "Incomplete frame data. Official results are available in history; rating skipped.",
                                    ))
                                    .size(13.0)
                                    .color(palette::TEXT_MUTED),
                                );
                            },
                        );
                        return;
                    }

                    let resolved: Option<(LocalSessionInsights, RatingHeroSummary)> = if rating_state.scope
                        == RatingTimeScope::SingleSession
                    {
                        match (current_report, single_insights) {
                            (Some(rep), Some(ins)) => {
                                let mut pills = vec![
                                    (
                                        format!("Score {:.1}", rep.session_meta.integrity_check.official_score),
                                        palette::GOLD,
                                    ),
                                    (
                                        format!("Acc {:.1}%", rep.overall_summary.accuracy_pct),
                                        palette::GREEN,
                                    ),
                                    (
                                        format!("Kills {}", rep.overall_summary.kills_total),
                                        palette::accent(),
                                    ),
                                ];
                                if rep.overall_summary.avg_ttk_ms > 0.0 {
                                    pills.push((
                                        format!("TTK {:.0} ms", rep.overall_summary.avg_ttk_ms),
                                        palette::chart_secondary(),
                                    ));
                                }
                                Some((
                                    ins,
                                    RatingHeroSummary {
                                        title: rep.session_meta.scenario_name.clone(),
                                        desc: tr(
                                            lang,
                                            "根据 3D 靶面投影、反应速度、防过冲急停、平滑度与分段耐力实时计算，绝不写入 AI 导出包。",
                                            "Computed locally from 3D target plane, reaction, braking, jerk & fatigue; excluded from AI Coach JSON.",
                                        )
                                        .to_string(),
                                        pills,
                                    },
                                ))
                            }
                            _ => None,
                        }
                    } else {
                        let matched = filter_rating_sessions(
                            sessions,
                            rating_state.scope,
                            &rating_state.custom_start,
                            &rating_state.custom_end,
                            rating_state.selected_scenario.as_deref(),
                            today_days,
                        );
                        if matched.is_empty() {
                            None
                        } else {
                            let mut keys = Vec::with_capacity(matched.len());
                            for entry in &matched {
                                let key: RatingCacheKey = (
                                    entry.path.clone(),
                                    entry.modified_epoch_secs,
                                    lang_code,
                                    grip_owned.clone(),
                                    fallback_cm_bits,
                                );
                                if !rating_state.insights_cache.contains_key(&key) {
                                    let computed = fs::read_to_string(&entry.path)
                                        .ok()
                                        .and_then(|raw| serde_json::from_str::<AiCoachSessionReport>(&raw).ok())
                                        .filter(|rep| is_rating_eligible_report(rep))
                                        .map(|mut rep| {
                                            crate::gui::data::restore_fov_grid(&mut rep);
                                            compute_local_session_insights(&rep, fallback_sens, grip_key, lang)
                                        });
                                    rating_state.insights_cache.insert(key.clone(), computed);
                                }
                                keys.push(key);
                            }
                            let ins_refs: Vec<&LocalSessionInsights> = keys
                                .iter()
                                .filter_map(|k| rating_state.insights_cache.get(k).and_then(|opt| opt.as_ref()))
                                .collect();
                            aggregate_period_insights(&ins_refs, lang).map(|agg_ins| {
                                let n = matched.len();
                                // 实际参与六维聚合的完整采集局数（缺帧 / 回填 / 损坏局已在缓存阶段被剔除）
                                let evaluated = ins_refs.len();
                                let skipped = n.saturating_sub(evaluated);
                                let avg_score = matched.iter().map(|s| s.official_score as f64).sum::<f64>()
                                    / n as f64;
                                let best_score = matched
                                    .iter()
                                    .map(|s| s.official_score)
                                    .fold(f32::NEG_INFINITY, f32::max);
                                let avg_acc = matched.iter().map(|s| s.accuracy_pct as f64).sum::<f64>()
                                    / n as f64;
                                let total_kills: u64 = matched.iter().map(|s| s.kills_total as u64).sum();
                                let total_dur: f64 = matched.iter().map(|s| s.duration_sec.max(0.0)).sum();
                                let range_str = match resolve_rating_date_range(
                                    rating_state.scope,
                                    &rating_state.custom_start,
                                    &rating_state.custom_end,
                                    today_days,
                                ) {
                                    Some((d0, d1)) if d0 == d1 => format_day_key(d0),
                                    Some((d0, d1)) => format!("{} ~ {}", format_day_key(d0), format_day_key(d1)),
                                    None => {
                                        let min_day = matched
                                            .iter()
                                            .map(|s| s.date_day.as_str())
                                            .filter(|d| !d.is_empty())
                                            .min();
                                        let max_day = matched
                                            .iter()
                                            .map(|s| s.date_day.as_str())
                                            .filter(|d| !d.is_empty())
                                            .max();
                                        match (min_day, max_day) {
                                            (Some(a), Some(b)) if a != b => format!("{} ({} ~ {})", tr(lang, "全部时间", "All Time"), a, b),
                                            (Some(a), _) => format!("{} ({})", tr(lang, "全部时间", "All Time"), a),
                                            _ => tr(lang, "全部时间", "All Time").to_string(),
                                        }
                                    }
                                };
                                let title = rating_state
                                    .selected_scenario
                                    .clone()
                                    .unwrap_or_else(|| tr(lang, "全部训练项目 · 周期综合评估", "All Scenarios · Period Rating").to_string());
                                let desc = if skipped > 0 {
                                    match lang {
                                        UiLang::Zh => format!(
                                            "统计范围：{} · 评估 {} 局完整采集（另跳过 {} 局缺帧/回填/损坏），绝不写入 AI 导出包。",
                                            range_str, evaluated, skipped
                                        ),
                                        UiLang::En => format!(
                                            "Period: {} · {} complete runs evaluated ({} incomplete/backfilled skipped); excluded from AI Coach JSON.",
                                            range_str, evaluated, skipped
                                        ),
                                    }
                                } else {
                                    match lang {
                                        UiLang::Zh => format!(
                                            "统计范围：{} · 聚合 {} 局完整遥测对局，绝不写入 AI 导出包。",
                                            range_str, evaluated
                                        ),
                                        UiLang::En => format!(
                                            "Period: {} · Aggregated across {} complete runs; excluded from AI Coach JSON.",
                                            range_str, evaluated
                                        ),
                                    }
                                };
                                let pills = vec![
                                    (
                                        match lang {
                                            UiLang::Zh => format!("评估 {}{}", evaluated, run_unit),
                                            UiLang::En => format!("{} evaluated", evaluated),
                                        },
                                        palette::accent(),
                                    ),
                                    (
                                        match lang {
                                            UiLang::Zh => format!("均分 {:.1} / 最高 {:.1}", avg_score, best_score),
                                            UiLang::En => format!("Avg {:.1} / Best {:.1}", avg_score, best_score),
                                        },
                                        palette::GOLD,
                                    ),
                                    (
                                        match lang {
                                            UiLang::Zh => format!("均命中 {:.1}%", avg_acc),
                                            UiLang::En => format!("Avg Acc {:.1}%", avg_acc),
                                        },
                                        palette::GREEN,
                                    ),
                                    (
                                        match lang {
                                            UiLang::Zh => format!("总击杀 {}", total_kills),
                                            UiLang::En => format!("Kills {}", total_kills),
                                        },
                                        palette::chart_secondary(),
                                    ),
                                    (
                                        match lang {
                                            UiLang::Zh => format!("时长 {}", format_duration_compact(total_dur)),
                                            UiLang::En => format!("Time {}", format_duration_compact(total_dur)),
                                        },
                                        palette::TEAL,
                                    ),
                                ];
                                (agg_ins, RatingHeroSummary { title, desc, pills })
                            })
                        }
                    };

                    let Some((ref ins, ref hero)) = resolved else {
                        let empty_title = if rating_state.scope == RatingTimeScope::SingleSession {
                            tr(lang, "等待有效对局数据", "Waiting for Session Data")
                        } else {
                            tr(lang, "当前筛选周期内暂无对局", "No Sessions in Selected Period")
                        };
                        let empty_msg = if rating_state.scope == RatingTimeScope::SingleSession {
                            tr(
                                lang,
                                "请先在「历史记录」中选择一局或完成一局 KovaaK's 练习。",
                                "Select a run or finish a KovaaK's challenge to inspect rating.",
                            )
                        } else {
                            tr(
                                lang,
                                "当前时间周期与训练项目组合下没有可用有效对局，可切换为「全部时间」或「全部项目」。",
                                "No valid runs matched this period and scenario filter. Try switching to All Time or All Scenarios.",
                            )
                        };
                        render_section_card(ui, empty_title, |ui| {
                            ui.label(RichText::new(empty_msg).size(13.0).color(palette::TEXT_MUTED));
                            if rating_state.scope != RatingTimeScope::SingleSession {
                                ui.add_space(8.0);
                                if ui
                                    .button(tr(
                                        lang,
                                        "切换为「全部时间 + 全部项目」",
                                        "Reset to All Time & All Scenarios",
                                    ))
                                    .clicked()
                                {
                                    rating_state.scope = RatingTimeScope::AllTime;
                                    rating_state.selected_scenario = None;
                                }
                            }
                        });
                        return;
                    };

                    // 区块 1（首屏第一顺位置顶）：教练核心结论、头号短板与下局目标（含一键 0.25× 慢放）
                    render_section_card_with_badge(
                        ui,
                        tr(lang, "本局核心结论与下局唯一重点", "Core Verdict & Next Run Focus"),
                        &format!(
                            "{} {} · {}/100",
                            tr(lang, "总评", "Grade"),
                            ins.overall_grade,
                            ins.overall_score
                        ),
                        score_accent(ins.overall_score),
                        |ui| {
                            render_takeaways_body(
                                ui,
                                ins,
                                lang,
                                &mut actions,
                                replay
                                    .zip(current_report)
                                    .filter(|_| rating_state.scope == RatingTimeScope::SingleSession),
                            );
                        },
                    );
                    ui.add_space(12.0);

                    // 区块 2：综合评分圆环 + 六维雷达图（双栏共用同一最小正文高度，底边严格齐平）
                    const RATING_PAIR_BODY_HEIGHT: f32 = 246.0;
                    let hero_title = truncate_str(&hero.title, 20);
                    let draw_hero = |ui: &mut egui::Ui| {
                        render_rating_pair_card(
                            ui,
                            &hero_title,
                            Some(hero.title.as_str()),
                            Some((ins.mode_label.as_str(), palette::accent())),
                            RATING_PAIR_BODY_HEIGHT,
                            |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    draw_score_ring(ui, ins.overall_score, ins.overall_grade);
                                    ui.add_space(12.0);
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(tr(
                                                lang,
                                                "应用内综合能力评分",
                                                "Overall In-App Ability Score",
                                            ))
                                            .size(16.0)
                                            .bold()
                                            .color(palette::TEXT_PRIMARY),
                                        );
                                        ui.label(
                                            RichText::new(&hero.desc)
                                                .size(11.5)
                                                .color(palette::TEXT_SECONDARY),
                                        );
                                        ui.add_space(8.0);
                                        ui.horizontal_wrapped(|ui| {
                                            for (text, col) in &hero.pills {
                                                render_mini_pill(ui, text, *col);
                                            }
                                        });
                                    });
                                });
                            },
                        );
                    };

                    let draw_radar = |ui: &mut egui::Ui| {
                        render_rating_pair_card(
                            ui,
                            tr(lang, "六维能力雷达图 (6-Axis Radar)", "6-Axis Capability Radar"),
                            None,
                            None,
                            RATING_PAIR_BODY_HEIGHT,
                            |ui| {
                                draw_radar_canvas(ui, ins, lang);
                            },
                        );
                    };

                    if ui.available_width() >= 840.0 {
                        ui.columns(2, |cols| {
                            draw_hero(&mut cols[0]);
                            draw_radar(&mut cols[1]);
                        });
                    } else {
                        draw_hero(ui);
                        ui.add_space(10.0);
                        draw_radar(ui);
                    }
                    ui.add_space(12.0);

                    // 区块 3：六维分项能力得分卡（宽屏 3×2，窄屏 2×3）
                    render_section_card(
                        ui,
                        tr(lang, "六维分项指标详评", "6-Dimension Breakdown"),
                        |ui| {
                            let n_cols = if ui.available_width() >= 820.0 { 3 } else { 2 };
                            for chunk in ins.dimensions.chunks(n_cols) {
                                ui.columns(chunk.len(), |cols| {
                                    for (idx, dim) in chunk.iter().enumerate() {
                                        let col = score_accent(dim.score);
                                        egui::Frame::none()
                                            .fill(palette::BG_CANVAS)
                                            .stroke(Stroke::NONE)
                                            .rounding(Rounding::same(10.0))
                                            .inner_margin(Margin::symmetric(12.0, 10.0))
                                            .show(&mut cols[idx], |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new(dim.name)
                                                            .size(13.0)
                                                            .bold()
                                                            .color(palette::TEXT_PRIMARY),
                                                    );
                                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                        render_mini_pill(
                                                            ui,
                                                            &format!("{} {}", dim.score, dim.grade),
                                                            col,
                                                        );
                                                    });
                                                });
                                                ui.add_space(4.0);
                                                let pw = ui.available_width().max(80.0);
                                                let (pr, pp) = ui.allocate_painter(Vec2::new(pw, 6.0), Sense::hover());
                                                pp.rect_filled(pr.rect, Rounding::same(3.0), palette::BG_CARD);
                                                let fw = (pr.rect.width() * (dim.score as f32 / 100.0)).max(4.0);
                                                pp.rect_filled(
                                                    Rect::from_min_size(pr.rect.min, Vec2::new(fw, 6.0)),
                                                    Rounding::same(3.0),
                                                    col,
                                                );
                                                ui.add_space(4.0);
                                                ui.label(
                                                    RichText::new(&dim.metric_value)
                                                        .size(12.0)
                                                        .bold()
                                                        .color(palette::accent()),
                                                );
                                                ui.label(
                                                    RichText::new(&dim.summary)
                                                        .size(11.0)
                                                        .color(palette::TEXT_SECONDARY),
                                                );
                                            });
                                    }
                                });
                                ui.add_space(8.0);
                            }
                        },
                    );
                    ui.add_space(12.0);

                    // 区块 3：手部紧张度 0–100 + 全程 10 段走势热力条
                    draw_hand_tension_card(ui, &ins.tension, lang);
                    ui.add_space(12.0);

                    render_sensitivity_comfort_card(ui, ins, lang, &mut actions);
                });
        });

    actions
}

fn render_takeaways_body(
    ui: &mut egui::Ui,
    ins: &LocalSessionInsights,
    lang: UiLang,
    actions: &mut PageNavActions,
    replay: Option<(
        &crate::gui::replay_math::ReplaySequence,
        &AiCoachSessionReport,
    )>,
) {
    egui::Frame::none()
        .fill(palette::BG_CARD_ALT)
        .stroke(Stroke::new(1.0, palette::accent()))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(10.0, 8.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!("💡 {}", ins.next_session_goal))
                    .size(14.5)
                    .bold()
                    .color(palette::accent()),
            );
        });
    ui.add_space(6.0);
    for iss in &ins.issues {
        egui::Frame::none()
            .fill(palette::BG_CANVAS)
            .stroke(Stroke::new(1.0, palette::AMBER))
            .rounding(Rounding::same(8.0))
            .inner_margin(Margin::symmetric(10.0, 8.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(format!("▲ {}  [{}]", iss.title, iss.metric))
                        .size(12.5)
                        .bold()
                        .color(palette::AMBER),
                );
                ui.label(
                    RichText::new(&iss.detail)
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                );
                if !iss.example_shots.is_empty() {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr(lang, "查看问题枪", "Inspect shots"))
                                .size(11.0)
                                .color(palette::TEXT_MUTED),
                        );
                        for &shot_id in &iss.example_shots {
                            let replay_available = replay
                                .is_some_and(|(seq, r)| seq.shot_time_ms(shot_id, r).is_some());
                            let label = if replay_available {
                                tr(lang, "慢放", "Slow motion")
                            } else {
                                tr(lang, "逐发时序", "Timeline")
                            };
                            if ui.small_button(format!("{label} #{shot_id}")).clicked() {
                                if replay_available {
                                    actions.jump_to_replay_shot = Some(shot_id);
                                } else {
                                    actions.jump_to_shot = Some((shot_id, iss.focus_axis));
                                }
                            }
                        }
                    });
                }
            });
        ui.add_space(6.0);
    }

    for hi in &ins.highlights {
        egui::Frame::none()
            .fill(palette::BG_CANVAS)
            .stroke(Stroke::new(1.0, palette::GREEN))
            .rounding(Rounding::same(8.0))
            .inner_margin(Margin::symmetric(10.0, 8.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(format!("◆ {}  [{}]", hi.title, hi.badge))
                        .size(12.5)
                        .bold()
                        .color(palette::GREEN),
                );
                ui.label(
                    RichText::new(&hi.detail)
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                );
            });
        ui.add_space(6.0);
    }
}

fn render_sensitivity_comfort_card(
    ui: &mut egui::Ui,
    ins: &LocalSessionInsights,
    lang: UiLang,
    actions: &mut PageNavActions,
) {
    render_section_card_with_badge(
        ui,
        tr(lang, "动态灵敏度舒适区间 (±8%)", "Sensitivity Comfort Band (±8%)"),
        tr(lang, "仅供参考", "Reference"),
        palette::chart_secondary(),
        |ui| {
            if let Some(ref sens) = ins.sensitivity_hint {
                ui.horizontal_wrapped(|ui| {
                    render_mini_pill(ui, &sens.band_label, palette::chart_secondary());
                    render_mini_pill(ui, &sens.direction_label, palette::TEAL);
                });
                ui.add_space(8.0);
                ui.label(
                    RichText::new(&sens.summary)
                        .size(12.0)
                        .color(palette::TEXT_SECONDARY),
                );
                ui.add_space(8.0);
                if ui.button(tr(lang, "前往「设置」调整 DPI / 灵敏度", "Adjust in Settings")).clicked() {
                    actions.go_settings = true;
                }
            } else {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "尚未配置 DPI 与游戏灵敏度。可在「设置」中自动读取 KovaaK's weaponsettings.ini 后查看个人 ±8% 舒适适配区间。",
                        "No DPI / sensitivity metadata found. Visit Settings to auto-detect weaponsettings.ini or enter values manually.",
                    ))
                    .size(12.0)
                    .color(palette::TEXT_MUTED),
                );
                ui.add_space(8.0);
                if ui.button(tr(lang, "前往设置配置灵敏度", "Go to Settings")).clicked() {
                    actions.go_settings = true;
                }
            }
        },
    );
}

fn draw_hand_tension_card(ui: &mut egui::Ui, tension: &HandTensionInsight, lang: UiLang) {
    let level_col = tension_accent(tension.level);
    render_section_card_with_badge(
        ui,
        tr(
            lang,
            "手部紧张度与过度绷紧监测 (Hand Tension 0–100)",
            "Hand Tension & Over-Gripping Monitor (0–100)",
        ),
        tr(lang, "仅应用内分析", "In-App Only"),
        palette::TEAL,
        |ui| {
            let draw_left = |ui: &mut egui::Ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{}/100", tension.index))
                            .size(30.0)
                            .bold()
                            .color(level_col),
                    );
                    ui.add_space(8.0);
                    render_mini_pill(ui, tension.label, level_col);
                });
                ui.add_space(6.0);

                let bar_w = ui.available_width().max(160.0);
                let (bar_resp, painter) =
                    ui.allocate_painter(Vec2::new(bar_w, 16.0), Sense::hover());
                let r = bar_resp.rect;
                let track = Rect::from_min_max(
                    Pos2::new(r.min.x, r.center().y - 4.0),
                    Pos2::new(r.max.x, r.center().y + 4.0),
                );
                painter.rect_filled(track, Rounding::same(4.0), palette::BG_CANVAS);
                painter.rect_stroke(track, Rounding::same(4.0), Stroke::new(1.0, palette::BORDER));
                let frac = (tension.index as f32 / 100.0).clamp(0.02, 1.0);
                let fill_rect = Rect::from_min_max(
                    track.min,
                    Pos2::new(track.min.x + track.width() * frac, track.max.y),
                );
                painter.rect_filled(fill_rect, Rounding::same(4.0), level_col);
                let marker_x = track.min.x + track.width() * frac;
                painter.circle_filled(Pos2::new(marker_x, r.center().y), 6.0, palette::TEXT_PRIMARY);
                painter.circle_stroke(
                    Pos2::new(marker_x, r.center().y),
                    6.0,
                    Stroke::new(2.0, level_col),
                );

                ui.add_space(6.0);
                ui.label(
                    RichText::new(&tension.verdict)
                        .size(12.0)
                        .color(palette::TEXT_SECONDARY),
                );
                ui.add_space(8.0);
                for tip in &tension.relaxation_tips {
                    egui::Frame::none()
                        .fill(palette::BG_CANVAS)
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(8.0))
                        .inner_margin(Margin::symmetric(10.0, 6.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new(tip)
                                    .size(11.5)
                                    .color(palette::TEXT_PRIMARY),
                            );
                        });
                    ui.add_space(4.0);
                }
            };

            let draw_right = |ui: &mut egui::Ui| {
                for sig in &tension.signals {
                    let sig_col = match sig.status {
                        "good" => palette::GREEN,
                        "warn" => palette::AMBER,
                        _ => palette::RED,
                    };
                    ui.horizontal(|ui| {
                        let help = crate::gui::glossary::tension_signal_help(sig.key);
                        ui.label(
                            RichText::new(sig.name)
                                .size(11.5)
                                .color(palette::TEXT_PRIMARY),
                        )
                        .on_hover_text(help.unwrap_or(sig.detail.as_str()));
                        if let Some(text) = help {
                            crate::gui::glossary::help_marker(ui, text);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            render_mini_pill(
                                ui,
                                &format!("{} · {}", sig.score, sig.value_text),
                                sig_col,
                            );
                        });
                    });
                    let pw = ui.available_width().max(120.0);
                    let (pr, pp) = ui.allocate_painter(Vec2::new(pw, 6.0), Sense::hover());
                    pp.rect_filled(pr.rect, Rounding::same(3.0), palette::BG_CANVAS);
                    let fw = (pr.rect.width() * (sig.score as f32 / 100.0)).max(4.0);
                    pp.rect_filled(
                        Rect::from_min_size(pr.rect.min, Vec2::new(fw, 6.0)),
                        Rounding::same(3.0),
                        sig_col,
                    );
                    ui.add_space(3.0);
                }

                ui.add_space(8.0);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "全程 10 段紧张走势 (S1 → S10)",
                        "10-Segment Intra-Run Tension Trend (S1 → S10)",
                    ))
                    .size(11.5)
                    .color(palette::TEXT_SECONDARY),
                );
                let w = ui.available_width().max(140.0);
                let (resp, painter) = ui.allocate_painter(Vec2::new(w, 68.0), Sense::hover());
                let rect = resp.rect;
                painter.rect_filled(rect, Rounding::same(8.0), palette::BG_CANVAS);
                painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

                let inner = rect.shrink2(Vec2::new(8.0, 8.0));
                let col_w = inner.width() / 10.0;
                for (idx, val) in tension.segment_tension.iter().enumerate() {
                    let c = if *val <= 38 {
                        palette::GREEN
                    } else if *val <= 64 {
                        palette::AMBER
                    } else {
                        palette::RED
                    };
                    let h = ((inner.height() - 14.0) * (*val as f32 / 100.0)).max(5.0);
                    let x = inner.min.x + idx as f32 * col_w + col_w * 0.16;
                    let bw = (col_w * 0.68).max(6.0);
                    let y_bot = inner.max.y - 12.0;
                    painter.rect_filled(
                        Rect::from_min_max(Pos2::new(x, y_bot - h), Pos2::new(x + bw, y_bot)),
                        Rounding::same(3.0),
                        c,
                    );
                    painter.text(
                        Pos2::new(x + bw * 0.5, inner.max.y - 1.0),
                        Align2::CENTER_BOTTOM,
                        format!("{}", idx + 1),
                        FontId::proportional(9.5),
                        palette::TEXT_MUTED,
                    );
                }
            };

            if ui.available_width() >= 760.0 {
                ui.columns(2, |cols| {
                    cols[0].vertical(draw_left);
                    cols[1].vertical(draw_right);
                });
            } else {
                draw_left(ui);
                ui.add_space(10.0);
                draw_right(ui);
            }
        },
    );
}

/// 评分页双栏卡片骨架：左右两枚卡片共享同一最小正文高度，保证顶/底边齐平。
///
/// 仅用 `set_min_height` 抬高**下限**（内容更长时卡片自然增高），
/// 严禁改用 `Layout::bottom_up`，避免重演概览页把 104px 卡片撑到 872px 的定高事故。
fn render_rating_pair_card(
    ui: &mut egui::Ui,
    title: &str,
    title_hint: Option<&str>,
    badge: Option<(&str, Color32)>,
    min_body_height: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    crate::gui::widgets::show_card(ui, |ui| {
        ui.set_min_height(min_body_height);
        ui.horizontal(|ui| {
            let title_resp = ui.label(
                RichText::new(title)
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            if let Some(full) = title_hint.filter(|full| *full != title) {
                title_resp.on_hover_text(full);
            }
            if let Some((text, col)) = badge {
                if !text.is_empty() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        egui::Frame::none()
                            .fill(palette::BG_CARD_ALT)
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(crate::gui::widgets::INSET_ROUNDING))
                            .inner_margin(Margin::symmetric(9.0, 3.0))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(text)
                                        .size(type_scale::CAPTION)
                                        .bold()
                                        .color(col),
                                );
                            });
                    });
                }
            }
        });
        ui.add_space(8.0);
        add_contents(ui);
    });
}

fn draw_score_ring(ui: &mut egui::Ui, score: u8, grade: &str) {
    let size = 104.0;
    let (resp, painter) = ui.allocate_painter(Vec2::splat(size), Sense::hover());
    let center = resp.rect.center();
    let radius = 42.0;
    let col = score_accent(score);

    painter.circle_stroke(center, radius, Stroke::new(7.5, palette::BG_CANVAS));
    let frac = (score as f32 / 100.0).clamp(0.03, 1.0);
    let steps = 48usize;
    let max_step = ((steps as f32) * frac).round().max(1.0) as usize;
    let mut arc_pts = Vec::with_capacity(max_step + 1);
    for i in 0..=max_step {
        let ang = -std::f32::consts::FRAC_PI_2
            + (i as f32 / steps as f32) * std::f32::consts::TAU;
        arc_pts.push(Pos2::new(
            center.x + radius * ang.cos(),
            center.y + radius * ang.sin(),
        ));
    }
    painter.add(egui::Shape::line(arc_pts, Stroke::new(7.5, col)));
    painter.text(
        Pos2::new(center.x, center.y - 6.0),
        Align2::CENTER_CENTER,
        format!("{}", score),
        FontId::proportional(26.0),
        palette::TEXT_PRIMARY,
    );
    painter.text(
        Pos2::new(center.x, center.y + 16.0),
        Align2::CENTER_CENTER,
        grade,
        FontId::proportional(13.0),
        col,
    );
}

fn draw_radar_canvas(ui: &mut egui::Ui, insights: &LocalSessionInsights, lang: UiLang) {
    let w = ui.available_width().max(240.0);
    let h = 218.0;
    let (resp, painter) = ui.allocate_painter(Vec2::new(w, h), Sense::hover());
    let rect = resp.rect;
    painter.rect_filled(rect, Rounding::same(10.0), palette::BG_CANVAS);
    painter.rect_stroke(rect, Rounding::same(10.0), Stroke::new(1.0, palette::BORDER));

    let center = rect.center();
    let r_max = (h * 0.34).min(w * 0.28);
    let n = insights.dimensions.len().max(3);

    for ring in [0.25_f32, 0.50, 0.75, 1.0] {
        let pts: Vec<Pos2> = (0..n)
            .map(|i| {
                let ang = -std::f32::consts::FRAC_PI_2
                    + (i as f32) * std::f32::consts::TAU / (n as f32);
                Pos2::new(
                    center.x + r_max * ring * ang.cos(),
                    center.y + r_max * ring * ang.sin(),
                )
            })
            .collect();
        painter.add(egui::Shape::closed_line(
            pts,
            Stroke::new(1.0, palette::AXIS_LINE),
        ));
    }

    let mut data_pts = Vec::with_capacity(n);
    for (i, dim) in insights.dimensions.iter().enumerate() {
        let ang = -std::f32::consts::FRAC_PI_2
            + (i as f32) * std::f32::consts::TAU / (n as f32);
        let axis_end = Pos2::new(center.x + r_max * ang.cos(), center.y + r_max * ang.sin());
        painter.line_segment(
            [center, axis_end],
            Stroke::new(1.0, palette::AXIS_LINE),
        );
        let ratio = (dim.score as f32 / 100.0).clamp(0.08, 1.0);
        data_pts.push(Pos2::new(
            center.x + r_max * ratio * ang.cos(),
            center.y + r_max * ratio * ang.sin(),
        ));

        let lbl_pos = Pos2::new(
            center.x + (r_max + 22.0) * ang.cos(),
            center.y + (r_max + 16.0) * ang.sin(),
        );
        painter.text(
            lbl_pos,
            Align2::CENTER_CENTER,
            format!("{} {}", dim.name, dim.score),
            FontId::proportional(10.5),
            palette::TEXT_SECONDARY,
        );
    }

    painter.add(egui::Shape::convex_polygon(
        data_pts.clone(),
        palette::accent_soft(56),
        Stroke::new(2.0, palette::accent()),
    ));
    for pt in data_pts {
        painter.circle_filled(pt, 3.2, palette::accent());
    }
    painter.text(
        Pos2::new(rect.min.x + 10.0, rect.min.y + 8.0),
        Align2::LEFT_TOP,
        tr(lang, "六维雷达（仅应用内展示）", "6-Axis Radar (In-App Only)"),
        FontId::proportional(10.5),
        palette::TEXT_MUTED,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_day_entry(day: &str) -> SessionSummaryEntry {
        SessionSummaryEntry {
            path: PathBuf::new(),
            file_name: String::new(),
            scenario_name: "Test".to_string(),
            scenario_hash: String::new(),
            timestamp_utc: String::new(),
            epoch_ms: 0,
            date_label: String::new(),
            date_day: day.to_string(),
            category: ScenarioCategory::Static,
            coordinate_system: String::new(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: false,
            official_score: 100.0,
            accuracy_pct: 90.0,
            kills_total: 80,
            avg_ttk_ms: 400.0,
            on_target_initial_pct: 70.0,
            overshoot_pct: 10.0,
            ldlj: -4.0,
            path_eff_pct: 90.0,
            max_on_target_streak_ms: 0.0,
            modified_epoch_secs: 0,
            duration_sec: 60.0,
            cm_per_360: None,
        }
    }

    #[test]
    fn test_overview_streak_and_compact_formatting() {
        assert_eq!(format_compact_number(12530.0), "12.5k");
        assert_eq!(format_compact_number(102.0), "102");
        assert_eq!(format_duration_compact(42.0), "<1m");
        assert_eq!(format_duration_compact(1380.0), "23m");

        // 连续 3 天后断档 1 天（11-28, 11-27, 11-26, 11-24） -> streak = 3
        let list = vec![
            mk_day_entry("2026-11-28"),
            mk_day_entry("2026-11-28"),
            mk_day_entry("2026-11-27"),
            mk_day_entry("2026-11-26"),
            mk_day_entry("2026-11-24"),
        ];
        assert_eq!(compute_training_streak_days(&list), 3);
    }

    #[test]
    fn test_civil_day_roundtrip_weekday_and_month_len() {
        // 日期键 <-> 连续天数必须严格互逆（含闰年与世纪边界）
        for key in [
            "1970-01-01",
            "2000-02-29",
            "2024-02-29",
            "2026-02-28",
            "2026-03-01",
            "2026-11-28",
            "2026-12-31",
        ] {
            let d = parse_ymd_days(key).expect("合法日期键");
            assert_eq!(format_day_key(d), key);
        }
        assert_eq!(parse_ymd_days("1970-01-01"), Some(0));
        // 1970-01-01 为周四；周一记 0 时应落在索引 3
        assert_eq!(weekday_mon0(0), 3);
        // 2026-11-28 为周六
        assert_eq!(weekday_mon0(parse_ymd_days("2026-11-28").unwrap()), 5);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2000, 2), 29);
        assert_eq!(days_in_month(1900, 2), 28);
        assert_eq!(days_in_month(2026, 11), 30);
        assert_eq!(days_in_month(2026, 12), 31);
    }

    #[test]
    fn test_trend_range_resolution_and_custom_fallback() {
        let today = parse_ymd_days("2026-11-28").unwrap();
        assert_eq!(
            resolve_trend_range(OverviewTrendScope::Day, "", "", today),
            (today, today)
        );
        assert_eq!(
            resolve_trend_range(OverviewTrendScope::Week, "", "", today),
            (today - 6, today)
        );
        assert_eq!(
            resolve_trend_range(OverviewTrendScope::Month, "", "", today),
            (today - 29, today)
        );
        let s = parse_ymd_days("2026-11-01").unwrap();
        let e = parse_ymd_days("2026-11-10").unwrap();
        assert_eq!(
            resolve_trend_range(OverviewTrendScope::Custom, "2026-11-01", "2026-11-10", today),
            (s, e)
        );
        // 起止倒置时自动交换，保证闭区间有效
        assert_eq!(
            resolve_trend_range(OverviewTrendScope::Custom, "2026-11-10", "2026-11-01", today),
            (s, e)
        );
        // 任一端非法则安全回退近 7 天，绝不 panic
        assert_eq!(
            resolve_trend_range(OverviewTrendScope::Custom, "2026/11/01", "2026-11-10", today),
            (today - 6, today)
        );
        assert_eq!(
            resolve_trend_range(OverviewTrendScope::Custom, "", "", today),
            (today - 6, today)
        );
    }

    #[test]
    fn test_goal_cell_color_gray_orange_green() {
        // 无训练 = 灰；达标与超额 = 绿
        assert_eq!(goal_cell_color(0, 20), palette::BG_CARD_ALT);
        assert_eq!(goal_cell_color(20, 20), palette::GREEN);
        assert_eq!(goal_cell_color(35, 20), palette::GREEN);
        // 目标为 0 不得除零，有训练即视为达标
        assert_eq!(goal_cell_color(1, 0), palette::GREEN);
        // 未达标区间随达成度单调趋近当前动态强调色（随预设联动）
        let low = goal_cell_color(2, 20);
        let mid = goal_cell_color(10, 20);
        let high = goal_cell_color(18, 20);
        let accent = palette::accent();
        let dist = |c: Color32| -> f32 {
            let dr = c.r() as f32 - accent.r() as f32;
            let dg = c.g() as f32 - accent.g() as f32;
            let db = c.b() as f32 - accent.b() as f32;
            dr * dr + dg * dg + db * db
        };
        assert!(dist(high) < dist(mid) && dist(mid) < dist(low));
    }

    #[test]
    fn test_scenario_trend_aggregation_metrics() {
        let mut a1 = mk_day_entry("2026-11-28");
        a1.scenario_name = "Whisphere".to_string();
        a1.official_score = 100.0;
        a1.duration_sec = 60.0;
        let mut a2 = mk_day_entry("2026-11-27");
        a2.scenario_name = "Whisphere".to_string();
        a2.official_score = 200.0;
        a2.duration_sec = 120.0;
        let mut b1 = mk_day_entry("2026-11-28");
        b1.scenario_name = "1wall6targets small".to_string();
        b1.official_score = 90.0;
        let pool: Vec<&SessionSummaryEntry> = vec![&a1, &a2, &b1];

        let rows = aggregate_scenario_trend(&pool);
        assert_eq!(rows.len(), 2);
        let wh = rows.iter().find(|r| r.name == "Whisphere").expect("应聚合出 Whisphere");
        assert_eq!(wh.runs, 2);
        assert_eq!(wh.metric_value(OverviewTrendMetric::Runs), 2.0);
        assert_eq!(wh.metric_value(OverviewTrendMetric::Playtime), 3.0);
        assert_eq!(wh.metric_value(OverviewTrendMetric::AvgScore), 150.0);
        assert_eq!(wh.best_score, 200.0);
        // 零分样本不参与均分，避免把无效 0 分拉低均值
        let mut zero = mk_day_entry("2026-11-26");
        zero.scenario_name = "ZeroRun".to_string();
        zero.official_score = 0.0;
        let zero_rows = aggregate_scenario_trend(&[&zero]);
        assert_eq!(zero_rows[0].score_cnt, 0);
        assert_eq!(zero_rows[0].metric_value(OverviewTrendMetric::AvgScore), 0.0);
    }

    #[test]
    fn test_calendar_count_color_distinct_and_legible() {
        // 日期数字可能取到的三种颜色，局数数字必须与它们都不相同
        for date_col in [
            palette::TEXT_MUTED,
            palette::TEXT_DARK,
            palette::TEXT_PRIMARY,
        ] {
            assert_ne!(CALENDAR_COUNT_TEXT, date_col);
        }
        // 徽章为预乘 alpha：合成结果 = 底色 * (1 - a) + 预乘 RGB。
        // 灰 / 橙 / 绿 / 中间渐变四种底色下，薄荷青数字都要保持足够亮度差。
        let a = CALENDAR_COUNT_CHIP.a() as f32 / 255.0;
        let lum = |r: f32, g: f32, b: f32| 0.299 * r + 0.587 * g + 0.114 * b;
        let text_lum = lum(
            CALENDAR_COUNT_TEXT.r() as f32,
            CALENDAR_COUNT_TEXT.g() as f32,
            CALENDAR_COUNT_TEXT.b() as f32,
        );
        for base in [
            palette::BG_CARD_ALT,
            palette::ORANGE,
            palette::GREEN,
            goal_cell_color(10, 20),
        ] {
            let mix = |c: u8, k: u8| c as f32 * (1.0 - a) + k as f32;
            let bg_lum = lum(
                mix(base.r(), CALENDAR_COUNT_CHIP.r()),
                mix(base.g(), CALENDAR_COUNT_CHIP.g()),
                mix(base.b(), CALENDAR_COUNT_CHIP.b()),
            );
            assert!(
                text_lum - bg_lum > 95.0,
                "局数数字在底色 {:?} 上对比不足: {:.1}",
                base,
                text_lum - bg_lum
            );
        }
    }

    /// 回归守卫（包 B6）：评分页左右双栏卡片必须等高。
    ///
    /// 历史问题：左侧「综合评分」卡与右侧「六维雷达」卡各自随内容自适应高度，
    /// 底边参差；本用例断言 `render_rating_pair_card` 的定高下限让两卡高度严格一致，
    /// 同时内容更长的一侧仍可自然增高（不裁切）。
    #[test]
    fn test_rating_pair_cards_share_equal_height() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1040.0, 820.0))),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.columns(2, |cols| {
                    render_rating_pair_card(&mut cols[0], "左卡", None, None, 246.0, |ui| {
                        ui.label("短内容");
                    });
                    render_rating_pair_card(&mut cols[1], "右卡", None, None, 246.0, |ui| {
                        for _ in 0..8 {
                            ui.label("长内容");
                        }
                    });
                });
            });
        });

        let mut heights: Vec<f32> = Vec::new();
        for sh in &out.shapes {
            if let egui::epaint::Shape::Rect(r) = &sh.shape {
                if r.fill == palette::BG_CARD && r.rect.width() > 200.0 {
                    heights.push(r.rect.height());
                }
            }
        }
        assert_eq!(heights.len(), 2, "双栏应各渲染一张一级卡片");
        assert!(
            (heights[0] - heights[1]).abs() < 0.5,
            "左右双栏卡片必须等高，实际为 {:.1} / {:.1}",
            heights[0],
            heights[1]
        );
        assert!(
            heights[0] >= 246.0,
            "定高下限必须生效，实际卡片高度 {:.1}",
            heights[0]
        );
    }

    /// 回归守卫：Bento 卡片必须定高。
    ///
    /// 历史缺陷：卡片内 `Layout::bottom_up` 会吃满 `ui.columns` 分配的整列视口高度，
    /// 导致微卡片被撑到 800+ px 并把后续模块挤出屏幕。此处断言所有卡片高度受控且两张新模块卡等高。
    #[test]
    fn test_overview_bento_cards_keep_fixed_heights() {
        let sessions = mk_recent_sessions();
        for w in [1440.0_f32, 760.0] {
            let ctx = egui::Context::default();
            let mut state = OverviewUiState::default();
            let mut feedback = None;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, 900.0))),
                ..Default::default()
            };
            let s = &sessions;
            let st = &mut state;
            let fb = &mut feedback;
            let out = ctx.run(input, |ctx| {
                render_overview_page(
                    ctx,
                    UiLang::Zh,
                    s,
                    None,
                    None,
                    None,
                    "",
                    Path::new("."),
                    0,
                    st,
                    fb,
                    AppUiMode::Professional,
                    None,
                );
            });
            let mut heights: Vec<f32> = Vec::new();
            for sh in &out.shapes {
                if let egui::epaint::Shape::Rect(r) = &sh.shape {
                    if r.rect.width() > 280.0
                        && r.rect.height() > 80.0
                        && r.rect.height() < 880.0
                        && r.fill == palette::BG_CARD
                    {
                        heights.push(r.rect.height());
                    }
                }
            }
            assert!(!heights.is_empty(), "应渲染出 Bento 卡片");
            for h in &heights {
                assert!(*h <= 320.0, "卡片高度失控: {h} (width={w})");
            }
            // 两张新模块卡（统计图 / 日历）必须等高
            let module_cards: Vec<f32> = heights
                .iter()
                .copied()
                .filter(|h| (*h - 300.0).abs() < 0.5)
                .collect();
            assert_eq!(module_cards.len(), 2, "应有两张 300px 等高新模块卡");
        }
    }

    /// 构造覆盖最近 40 个自然日的合成会话，用于日历 / 统计图的无头渲染冒烟
    fn mk_recent_sessions() -> Vec<SessionSummaryEntry> {
        let today = today_days_local();
        let names = [
            "Whisphere",
            "SmoothBot Voltaic Easy",
            "1wall6targets small",
            "VT Pasu Novice S5",
            "StaticSwitchingVox",
            "eth Pasu Micro",
            "Pasu Voltaic Reload",
            "VT Controlsphere",
        ];
        let mut out = Vec::new();
        for back in 0..40_i64 {
            let day = today - back;
            let cnt = (back % 7) as usize; // 0..6 局，覆盖未训练 / 接近目标 / 达标三档
            for k in 0..cnt {
                let mut e = mk_day_entry(&format_day_key(day));
                e.scenario_name = names[(back as usize + k) % names.len()].to_string();
                e.official_score = 800.0 + (k as f32) * 35.0;
                e.duration_sec = 60.0;
                e.epoch_ms = (day as u64) * 86_400_000 + (k as u64) * 60_000;
                e.path = PathBuf::from(format!("{}.json", e.epoch_ms));
                out.push(e);
            }
        }
        out.sort_by(|a, b| b.epoch_ms.cmp(&a.epoch_ms));
        out
    }

    /// 无头渲染冒烟：概览页在 3 种宽度 × 中英文 × 4 种时间范围 × 3 种指标下均不得 panic
    #[test]
    fn smoke_render_overview_new_charts_without_panic() {
        let sessions = mk_recent_sessions();
        let today = today_days_local();
        for (w, h) in [(1440.0_f32, 900.0_f32), (760.0, 820.0), (430.0, 780.0)] {
            for lang in [UiLang::Zh, UiLang::En] {
                for scope in [
                    OverviewTrendScope::Day,
                    OverviewTrendScope::Week,
                    OverviewTrendScope::Month,
                    OverviewTrendScope::Custom,
                ] {
                    for metric in [
                        OverviewTrendMetric::Runs,
                        OverviewTrendMetric::Playtime,
                        OverviewTrendMetric::AvgScore,
                    ] {
                        let ctx = egui::Context::default();
                        let mut state = OverviewUiState {
                            trend_scope: scope,
                            trend_metric: metric,
                            ..OverviewUiState::default()
                        };
                        let mut feedback: Option<(bool, String, Option<PathBuf>)> = None;
                        let input = egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, h))),
                            ..Default::default()
                        };
                        let sessions_ref = &sessions;
                        let state_ref = &mut state;
                        let fb_ref = &mut feedback;
                        let _ = ctx.run(input, |ctx| {
                            let acts = render_overview_page(
                                ctx,
                                lang,
                                sessions_ref,
                                None,
                                None,
                                None,
                                "",
                                Path::new("."),
                                0,
                                state_ref,
                                fb_ref,
                                AppUiMode::Professional,
                                None,
                            );
                            assert!(!acts.go_history && !acts.daily_goal_changed);
                        });
                        // 自定义范围首帧应自动补全为近 7 天
                        if scope == OverviewTrendScope::Custom {
                            assert_eq!(state.trend_custom_end, format_day_key(today));
                            assert_eq!(state.trend_custom_start, format_day_key(today - 6));
                        }
                    }
                }
            }
        }
    }

    /// 空历史 + 翻月 + 极端目标值下的日历渲染冒烟（不得 panic、不得除零）
    #[test]
    fn smoke_render_overview_empty_and_month_navigation() {
        let today = today_days_local();
        let (y, m, _) = civil_from_days(today);
        let prev = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
        for lang in [UiLang::Zh, UiLang::En] {
            for goal in [1_usize, 20, 200] {
                for month in [None, Some(prev), Some((y, 2))] {
                    let ctx = egui::Context::default();
                    let mut state = OverviewUiState {
                        daily_goal: goal,
                        calendar_month: month,
                        trend_scope: OverviewTrendScope::Custom,
                        trend_custom_start: "非法日期".to_string(),
                        trend_custom_end: String::new(),
                        ..OverviewUiState::default()
                    };
                    let mut feedback = None;
                    let input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            Vec2::new(1280.0, 860.0),
                        )),
                        ..Default::default()
                    };
                    let state_ref = &mut state;
                    let fb_ref = &mut feedback;
                    let _ = ctx.run(input, |ctx| {
                        render_overview_page(
                            ctx,
                            lang,
                            &[],
                            None,
                            None,
                            None,
                            "",
                            Path::new("."),
                            0,
                            state_ref,
                            fb_ref,
                            AppUiMode::Professional,
                            None,
                        );
                    });
                }
            }
        }
    }

    #[test]
    fn test_rating_period_date_and_scenario_filtering() {
        let today = parse_ymd_days("2026-11-30").unwrap();
        let make = |name: &str, day: &str, empty: bool| -> SessionSummaryEntry {
            let mut s = mk_day_entry(day);
            s.scenario_name = name.to_string();
            s.is_empty_run = empty;
            s
        };
        let sessions = vec![
            make("1wall 6targets small", "2026-11-30", false),
            make("Smoothbot Voltaic Easy", "2026-11-26", false),
            make("1wall 6targets small", "2026-11-10", false),
            make("1wall 6targets small", "2026-10-01", false),
            make("1wall 6targets small", "2026-11-30", true),
        ];

        // 1. 一天仅含今日有效局
        let day_runs = filter_rating_sessions(&sessions, RatingTimeScope::Day, "", "", None, today);
        assert_eq!(day_runs.len(), 1);

        // 2. 一周含近 7 天两局（不同项目），叠加上项目筛选后仅剩 1 局
        let week_all = filter_rating_sessions(&sessions, RatingTimeScope::Week, "", "", None, today);
        assert_eq!(week_all.len(), 2);
        let week_1wall = filter_rating_sessions(
            &sessions,
            RatingTimeScope::Week,
            "",
            "",
            Some("1wall 6targets small"),
            today,
        );
        assert_eq!(week_1wall.len(), 1);

        // 3. 一个月覆盖近 30 天（11-01 ~ 11-30），排除 10-01
        let month_runs = filter_rating_sessions(&sessions, RatingTimeScope::Month, "", "", None, today);
        assert_eq!(month_runs.len(), 3);

        // 4. 自定义倒置日期自动交换，非法格式安全回退近 7 天
        let custom_swapped = filter_rating_sessions(
            &sessions,
            RatingTimeScope::Custom,
            "2026-11-28",
            "2026-11-10",
            None,
            today,
        );
        assert_eq!(custom_swapped.len(), 2);
        let custom_invalid = filter_rating_sessions(
            &sessions,
            RatingTimeScope::Custom,
            "bad-date",
            "",
            None,
            today,
        );
        assert_eq!(custom_invalid.len(), 2);

        // 5. 全部时间包含全部 4 局非空对局
        let all_runs = filter_rating_sessions(&sessions, RatingTimeScope::AllTime, "", "", None, today);
        assert_eq!(all_runs.len(), 4);
    }

    /// 构造一条统一只读历史行，仅用于概览页官方活跃统计的纯逻辑断言
    fn mk_history_row(
        scenario: &str,
        day: &str,
        score: f32,
        badge: crate::gui::official_history::DisplaySourceBadge,
        is_empty_run: bool,
    ) -> HistoryRunRow {
        use crate::gui::official_history::{compute_capabilities, RunEvidence, RunId};
        let evidence = RunEvidence {
            telemetry_path: None,
            perf_path: None,
            csv_path: Some(PathBuf::from("Stats.csv")),
            has_replay_sidecar: false,
        };
        HistoryRunRow {
            id: RunId::Official(format!("{scenario}-{day}-{score}")),
            scenario_name: scenario.to_string(),
            scenario_key: normalize_scenario_key(scenario),
            epoch_ms: 0,
            date_label: "12-09 21:04".to_string(),
            date_day: day.to_string(),
            score,
            accuracy_pct: None,
            kills_total: None,
            avg_ttk_ms: None,
            duration_sec: None,
            cm_per_360: None,
            is_empty_run,
            is_synthetic: false,
            badge,
            evidence: evidence.clone(),
            capabilities: compute_capabilities(badge, &evidence),
            telemetry_index: None,
        }
    }

    #[test]
    fn test_official_activity_summary_is_read_only_and_dedup_aware() {
        use crate::gui::official_history::DisplaySourceBadge;
        let today = parse_ymd_days("2026-12-10").unwrap();

        // 空列表：无官方局时不得产出提示条
        assert!(OfficialActivitySummary::from_rows(&[], today).is_none());

        let rows = vec![
            // 官方独有局（近 7 天）
            mk_history_row(
                "Tile Frenzy Flick",
                "2026-12-09",
                1234.5,
                DisplaySourceBadge::OfficialPerf,
                false,
            ),
            // 官方独有局（近 7 天边界：今天 - 6 天，含边界）
            mk_history_row(
                "Smoothbot Voltaic Easy",
                "2026-12-04",
                900.0,
                DisplaySourceBadge::OfficialCsv,
                false,
            ),
            // 超出 7 天窗口
            mk_history_row(
                "Tile Frenzy Flick",
                "2026-11-20",
                2000.0,
                DisplaySourceBadge::OfficialPerf,
                false,
            ),
            // 空局不计入
            mk_history_row(
                "Tile Frenzy Flick",
                "2026-12-10",
                0.0,
                DisplaySourceBadge::OfficialCsv,
                true,
            ),
            // 本地完整遥测局：即使分数更高也绝不能计入官方活跃统计
            mk_history_row(
                "Tile Frenzy Flick",
                "2026-12-10",
                9999.0,
                DisplaySourceBadge::Complete,
                false,
            ),
        ];

        let act = OfficialActivitySummary::from_rows(&rows, today).expect("应产出官方活跃摘要");
        assert_eq!(act.runs, 3, "仅统计 3 局官方独有非空局");
        assert_eq!(act.runs_7d, 2, "近 7 天窗口含 12-04 边界日");
        assert_eq!(act.scenarios, 2, "涉及 2 个项目");
        assert_eq!(act.best_score, 2000.0, "最高分取自官方局而非本地遥测局");
        assert_eq!(act.best_scenario, "Tile Frenzy Flick");
        assert_eq!(act.latest_label, "12-09 21:04");

        // 只有本地遥测局时不得产出提示条
        let only_telemetry = vec![mk_history_row(
            "Tile Frenzy Flick",
            "2026-12-10",
            9999.0,
            DisplaySourceBadge::Complete,
            false,
        )];
        assert!(OfficialActivitySummary::from_rows(&only_telemetry, today).is_none());
    }
}
