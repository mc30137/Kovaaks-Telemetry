//! 独立一级页面：「概览 (Overview · 图表视觉仪表盘)」与「评分 (In-App Rating)」（`src/gui/pages/`）。
//!
//! - `overview`：RefleK's 极简暗色 Bento 栅格仪表盘与训练日历；
//! - `rating`：应用内六维雷达图、分项得分卡、0–100 手部紧张度与 ±8% 灵敏度适配参考；
//! - `mod`：共享导航动作 `PageNavActions`、自然日与时长格式化基础工具及对外统一导出。

#![allow(float_literal_f32_fallback)]

use std::path::PathBuf;

use crate::gui::local_insights::FocusYAxisHint;

mod overview;
mod rating;

#[allow(unused_imports)]
pub(crate) use overview::{
    compute_training_streak_days, format_compact_number, render_overview_page,
    OfficialActivitySummary, OverviewCompScope, OverviewScatterMetric, OverviewScatterScope,
    OverviewTrendMetric, OverviewTrendScope, OverviewUiState,
};
#[allow(unused_imports)]
pub(crate) use rating::{
    filter_rating_sessions, render_rating_page, resolve_rating_date_range, score_accent,
    RatingTimeScope, RatingUiState,
};

/// 概览 / 评分页面回传给主应用的导航与交互动作
#[derive(Debug, Default)]
pub(crate) struct PageNavActions {
    pub select_session_path: Option<PathBuf>,
    pub go_history: bool,
    pub go_rating: bool,
    pub go_settings: bool,
    pub go_ai_coach: bool,
    pub jump_to_replay_shot: Option<u32>,
    pub jump_to_replay_window: Option<(u32, u32)>,
    pub jump_to_shot: Option<(u32, FocusYAxisHint)>,
    /// 概览页训练日历的「每日目标局数」被用户改动，需要主应用落盘持久化
    pub daily_goal_changed: bool,
    /// 用户点击了 F1 广播计分卡上的重播按钮
    pub replay_f1: bool,
}

/// 将时长秒数格式化为可读短文本（`<1m` / `23m` / `1h 12m`）
pub(super) fn format_duration_compact(sec: f64) -> String {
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
    let s = day.trim();
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' || !b[..10].is_ascii() {
        return None;
    }
    let y: i64 = s.get(0..4)?.parse().ok()?;
    let m: i64 = s.get(5..7)?.parse().ok()?;
    let d: i64 = s.get(8..10)?.parse().ok()?;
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

#[cfg(test)]
pub(super) fn mk_day_entry(day: &str) -> crate::gui::data::SessionSummaryEntry {
    use crate::gui::data::{ScenarioCategory, SessionSummaryEntry};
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
            had_pause: false,
            score_known: true,
            official_score: 100.0,
            accuracy_pct: 90.0,
            kills_total: 80,
            avg_ttk_ms: 400.0,
            on_target_initial_pct: 70.0,
            overshoot_pct: 10.0,
            ldlj: -4.0,
            path_eff_pct: 90.0,
            max_on_target_streak_ms: 0.0,
            sector_settings: None,
            modified_epoch_secs: 0,
            duration_sec: 60.0,
            cm_per_360: None,
        }
    }

#[cfg(test)]
mod tests {
    use super::*;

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

}

#[cfg(test)]
mod audit_qa_probes {
    use super::*;

    /// QA-BUG-008：Overview / Rating 自定义日期输入框中的非 ASCII 文本触发 UTF-8 字节边界 panic。
    #[test]
    fn qa_bug_008_parse_ymd_days_must_reject_non_ascii_without_panic() {
        assert_eq!(parse_ymd_days("2026-11-中"), None);
        assert_eq!(parse_ymd_days("2026年11月"), None);
    }
}
