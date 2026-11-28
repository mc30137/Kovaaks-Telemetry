//! 历史对局扫描、轻量元数据预解析、时间戳归一化与统计口径判定（`src/gui/data.rs`）。
//!
//! 本模块只做纯数据解析与判定，不依赖任何 `egui` 绘制逻辑，便于单元测试覆盖。

#![allow(float_literal_f32_fallback)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Deserialize;

use crate::types::AiCoachSessionReport;

// ============================================================================
// 历史对局项目类型分类（跟枪 / 静态 / 目标选择 / 其他）
// ============================================================================

/// 历史对局项目类型分类（用于左侧历史记录筛选与卡片徽章）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScenarioCategory {
    /// 跟枪：持续跟靶、控球、反应式跟枪（SmoothBot、Whisphere、Controlsphere、Air 等）
    Tracking,
    /// 静态：固定靶点击与经典静态甩枪（1wall、ww5t、Tile Frenzy 等）
    Static,
    /// 目标选择：快速转火与多目标切靶（StaticSwitching、Pokeball、*TS 等）
    TargetSwitching,
    /// 其他：动态点射（Pasu、Bounce、Popcorn 等）及其他未归类场景
    Other,
}

impl ScenarioCategory {
    /// 界面展示顺序
    pub const ALL: [ScenarioCategory; 4] = [
        ScenarioCategory::Tracking,
        ScenarioCategory::Static,
        ScenarioCategory::TargetSwitching,
        ScenarioCategory::Other,
    ];

    /// 中文短标签
    pub fn label(self) -> &'static str {
        match self {
            Self::Tracking => "跟枪",
            Self::Static => "静态",
            Self::TargetSwitching => "目标选择",
            Self::Other => "其他",
        }
    }

    /// 悬停提示说明
    pub fn hint(self) -> &'static str {
        match self {
            Self::Tracking => "持续跟靶 / 控球 / 反应跟枪（如 SmoothBot、Whisphere、Controlsphere、Air）",
            Self::Static => "固定靶点击 / 静态甩枪（如 1wall、ww5t、Tile Frenzy）",
            Self::TargetSwitching => "多目标转火 / 快速切靶（如 StaticSwitching、Pokeball、*TS）",
            Self::Other => "动态点射（如 Pasu、Bounce、Popcorn）及其他场景",
        }
    }
}

/// 检查原始场景名中是否存在独立的 ASCII 单词（不区分大小写，避免子串误匹配）
fn has_ascii_word_ci(name: &str, word: &str) -> bool {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok.eq_ignore_ascii_case(word))
}

/// 检查原始场景名中是否包含以大写 `TS` 结尾的转火缩写词（如 `voxTS`、`kinTS`、`BounceTS`、`TS`）
fn has_uppercase_ts_token(name: &str) -> bool {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok.len() >= 2 && tok.ends_with("TS"))
}

/// 结合场景名称与轻量遥测信号将对局归类为「跟枪 / 静态 / 目标选择 / 其他」。
///
/// 判定优先级：
/// 1. 目标选择关键词优先于静态（例如 `StaticSwitchingVox` 同时含 `static` 与 `switch`，归入目标选择）；
/// 2. 跟枪关键词（精确匹配 `smoothsphere` / `whisphere` / `controlsphere` 等，避免误伤 `6sphere` 等静态球）；
/// 3. 动态点射显式护栏（`pasu` / `bounce` / `popcorn` / `floating` / `skyclick` / `arcshot`）归入「其他」，
///    防止含短时跟靶段的动态点射被遥测兜底误判为跟枪；
/// 4. 静态关键词（`1wall` / `ww5t` / `tile frenzy` / `static` / `6sphere` 等）归入「静态」；
/// 5. 未知名称按遥测特征兜底：高频多杀短 TTK 归入目标选择，0 击杀高开火或光束持续跟靶归入跟枪，其余归入「其他」。
pub fn classify_scenario_category(
    scenario_name: &str,
    tracking_applicable: bool,
    is_beam_tracking_session: bool,
    kills_total: u32,
    max_shots_fired: u32,
    avg_ttk_ms: f32,
) -> ScenarioCategory {
    let sc = scenario_name.trim().to_lowercase();

    // 1. 目标选择（Target Switching）
    const SWITCHING_KW: &[&str] = &[
        "switch",
        "pokeball",
        "kints",
        "voxts",
        "patts",
        "devts",
        "psalmts",
        "beants",
        "waldts",
        "waldost",
        "controlts",
        "dotts",
        "driftts",
        "eddiets",
        "flyts",
        "evats",
        "smoothts",
        "bouncets",
    ];
    if SWITCHING_KW.iter().any(|kw| sc.contains(kw)) || has_uppercase_ts_token(scenario_name) {
        return ScenarioCategory::TargetSwitching;
    }

    // 2. 跟枪（Tracking）
    const TRACKING_KW: &[&str] = &[
        "smoothsphere",
        "whisphere",
        "controlsphere",
        "smoothbot",
        "b180t",
        "track",
        "leapstrafes",
        "preciseorb",
        "pgti",
        "reactive",
        "center",
        "cloverrawcontrol",
        "rawcontrol",
        "raw control",
        "ground plaza",
        "plaza",
        "aether",
        "frogtagon",
        "strafe",
        "cata ic",
        "close fast",
        "close long",
        "thin aiming",
        "vertical long",
    ];
    if TRACKING_KW.iter().any(|kw| sc.contains(kw))
        || has_ascii_word_ci(scenario_name, "air")
        || has_ascii_word_ci(scenario_name, "pgt")
        || has_ascii_word_ci(scenario_name, "csu")
    {
        return ScenarioCategory::Tracking;
    }

    // 3. 显式动态点射护栏：归入「其他」，避免被后续静态/遥测兜底误分类
    const DYNAMIC_OTHER_KW: &[&str] = &[
        "pasu", "bounce", "popcorn", "floating", "skyclick", "arcshot", "b180",
    ];
    if DYNAMIC_OTHER_KW.iter().any(|kw| sc.contains(kw)) {
        return ScenarioCategory::Other;
    }

    // 4. 静态（Static Clicking）
    const STATIC_KW: &[&str] = &[
        "1wall",
        "1w4t",
        "1w5t",
        "1w6t",
        "1w2t",
        "1w3t",
        "ww3t",
        "ww4t",
        "ww5t",
        "ww6t",
        "wide wall",
        "widewall",
        "tile frenzy",
        "tilefrenzy",
        "static",
        "6sphere",
        "5sphere",
        "4sphere",
        "3sphere",
        "gridshot",
        "microshot",
        "sixshot",
        "multishot",
        "clusters",
        "pressure aiming",
        "reflex",
    ];
    if STATIC_KW.iter().any(|kw| sc.contains(kw)) {
        return ScenarioCategory::Static;
    }

    // 5. 未知场景名按遥测信号兜底
    if (is_beam_tracking_session || max_shots_fired >= 300)
        && kills_total >= 15
        && avg_ttk_ms > 0.0
        && avg_ttk_ms < 750.0
    {
        return ScenarioCategory::TargetSwitching;
    }
    if (kills_total == 0 && max_shots_fired > 80)
        || (tracking_applicable && is_beam_tracking_session)
    {
        return ScenarioCategory::Tracking;
    }

    ScenarioCategory::Other
}

/// 从规范化日期时间标签（`"YYYY-MM-DD HH:MM"`）中提取 `"YYYY-MM-DD"` 日期键
pub(crate) fn extract_date_day(date_label: &str) -> String {
    let trimmed = date_label.trim();
    if trimmed.len() >= 10 {
        let bytes = trimmed.as_bytes();
        if bytes[4] == b'-' && bytes[7] == b'-' {
            return trimmed[0..10].to_string();
        }
    }
    String::new()
}

// ============================================================================
// 轻量级历史对局元数据预解析结构体（避免扫描列表时全量解析 shot_events）
// ============================================================================

#[derive(Debug, Clone)]
pub(crate) struct SessionSummaryEntry {
    pub(crate) path: PathBuf,
    pub(crate) file_name: String,
    pub(crate) scenario_name: String,
    pub(crate) scenario_hash: String,
    pub(crate) timestamp_utc: String,
    pub(crate) epoch_ms: u64,
    pub(crate) date_label: String,
    pub(crate) date_day: String,
    pub(crate) category: ScenarioCategory,
    pub(crate) coordinate_system: String,
    pub(crate) is_backfill: bool,
    pub(crate) is_synthetic: bool,
    pub(crate) is_empty_run: bool,
    pub(crate) official_score: f32,
    pub(crate) accuracy_pct: f32,
    pub(crate) kills_total: u32,
    pub(crate) avg_ttk_ms: f32,
    pub(crate) on_target_initial_pct: f32,
    pub(crate) overshoot_pct: f32,
    pub(crate) ldlj: f32,
    pub(crate) path_eff_pct: f32,
    pub(crate) modified_epoch_secs: u64,
}

#[derive(Deserialize)]
struct LightReportHeader {
    session_meta: LightSessionMeta,
    overall_summary: LightOverallSummary,
    #[serde(default)]
    is_beam_tracking_session: bool,
    #[serde(default)]
    tracking_analysis: Option<LightTrackingAnalysis>,
    #[serde(default)]
    accuracy_heatmap: Option<LightAccuracyHeatmap>,
    #[serde(default)]
    flick_kinetics: Option<LightFlickKinetics>,
    #[serde(default)]
    smoothness_and_mechanics: Option<LightSmoothness>,
    #[serde(default)]
    target_switching: Option<LightTargetSwitching>,
}

#[derive(Deserialize)]
struct LightTrackingAnalysis {
    #[serde(default)]
    applicable: bool,
}

#[derive(Deserialize)]
struct LightAccuracyHeatmap {
    #[serde(default)]
    coordinate_system: String,
}

#[derive(Deserialize)]
struct LightSessionMeta {
    scenario_name: String,
    #[serde(default)]
    scenario_hash: String,
    timestamp_utc: String,
    integrity_check: LightIntegrityCheck,
}

#[derive(Deserialize)]
struct LightIntegrityCheck {
    official_score: f32,
    #[serde(default)]
    official_shots_fired: u32,
    #[serde(default)]
    telemetry_shots_fired: u32,
}

#[derive(Deserialize)]
struct LightOverallSummary {
    accuracy_pct: f32,
    kills_total: u32,
    avg_ttk_ms: f32,
}

#[derive(Deserialize)]
struct LightFlickKinetics {
    initial_landing_classification_pct: LightLandingPct,
}

#[derive(Deserialize)]
struct LightLandingPct {
    on_target_initial: f32,
    overshoot: f32,
}

#[derive(Deserialize)]
struct LightSmoothness {
    log_dimensionless_jerk_avg: f32,
}

#[derive(Deserialize)]
struct LightTargetSwitching {
    avg_path_efficiency_ratio: f32,
}

// ============================================================================
// 历史目录扫描、时间戳归一化与统计口径判定
// ============================================================================

pub(crate) fn scan_sessions_recursive_one_level(root: &Path, out: &mut Vec<SessionSummaryEntry>) {
    let Ok(read_dir) = fs::read_dir(root) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.is_dir() {
            // 扫描一层子目录（如 output/sessions/2026-11-21/*.json）
            if let Ok(sub_dir) = fs::read_dir(&path) {
                for sub_entry in sub_dir.flatten() {
                    let sub_path = sub_entry.path();
                    if is_json_file(&sub_path) {
                        if let Some(item) = parse_session_summary(&sub_path) {
                            out.push(item);
                        }
                    }
                }
            }
        } else if is_json_file(&path) {
            if let Some(item) = parse_session_summary(&path) {
                out.push(item);
            }
        }
    }
}

fn is_json_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("json"))
            .unwrap_or(false)
}

/// 判定坐标系是否为 RawInput 离线历史回填（无 3D 靶点坐标，u/v/r 全 0）
pub fn is_backfill_coordinate_system(coord: &str) -> bool {
    coord.trim() == "backfilled_rawinput_only_no_3d_target_pos"
}

/// 判定坐标系是否为有效的 3D 靶面归一化坐标系（兼容实机 `view_aligned_target_plane_normalized_uv` 与规范 `target_centric_normalized_radius_1`）
pub fn is_valid_3d_coordinate_system(coord: &str) -> bool {
    let c = coord.trim();
    c == "view_aligned_target_plane_normalized_uv" || c == "target_centric_normalized_radius_1"
}

/// 判定 `scenario_hash` 是否为合成或 2s 捕获测试会话
pub fn is_synthetic_scenario_hash(hash: &str) -> bool {
    let h = hash.trim();
    h == "live_telemetry_verify" || h == "a8f9d2c1e4b5"
}

/// 判定是否为历史落盘 JSON 中高射速光束跟靶局误触发的启发式伪击杀样本
/// （如 `VT_Controlsphere_Viscose_Easier_1795379377.json` 与 `1795379592.json`，
/// 其开火数 > 5000，但旧导出器因单帧位移 >50cm 误写入 `kills_total = 1..2, avg_ttk_ms ≈ 250ms`）。
pub fn is_legacy_beam_false_kill_sample(
    shots_fired: u32,
    kills_total: u32,
    avg_ttk_ms: f32,
) -> bool {
    shots_fired >= 2000 && kills_total <= 2 && avg_ttk_ms < 500.0
}

/// 判定 TTK 是否具备有效击杀样本：无击杀或统计耗时 ≤ 0 时视为缺失样本。
///
/// 连续跟靶 / 无击杀场景（如 `VT Controlsphere`）整局 0 击杀，`avg_ttk_ms` 恒为 0.0；
/// 该值表示「无样本」而非「0ms 击杀」，跨局均值与 PB 比较必须将其剔除。
pub(crate) fn ttk_sample_valid(avg_ttk_ms: f32, kills_total: u32) -> bool {
    kills_total > 0 && avg_ttk_ms > 0.0
}

/// 结合总开火数判定 TTK 样本有效性（额外拦截高射速连续光束跟靶局的历史伪击杀样本）。
pub(crate) fn ttk_sample_valid_with_shots(avg_ttk_ms: f32, kills_total: u32, shots_fired: u32) -> bool {
    ttk_sample_valid(avg_ttk_ms, kills_total)
        && !is_legacy_beam_false_kill_sample(shots_fired, kills_total, avg_ttk_ms)
}

/// 从历史列表中提取具备有效击杀样本的 TTK 序列（用于均值 / PB / 走势图）
pub(crate) fn history_ttk_values(history: &[&SessionSummaryEntry]) -> Vec<f32> {
    history
        .iter()
        .filter(|s| ttk_sample_valid(s.avg_ttk_ms, s.kills_total))
        .map(|s| s.avg_ttk_ms)
        .collect()
}

/// 判定当前报告是否为连续光束武器 ~50Hz 批量计数会话
pub(crate) fn is_beam_batched_session(report: &AiCoachSessionReport) -> bool {
    let ic = &report.session_meta.integrity_check;
    let n_ev = report.shot_events.len() as u32;
    report.tracking_analysis.applicable
        && n_ev > 100
        && ic.official_shots_fired > n_ev.saturating_mul(2)
}

/// 将混合格式的 `timestamp_utc` 解析为 Unix 毫秒时间戳（零外部 crate 依赖，纯算法实现）。
///
/// 兼容格式：
/// 1. 旧数字毫秒字符串（如 `"1795372990000"`）或秒级数字字符串（`< 1e11`，自动 `× 1000`）；
/// 2. 标准 ISO-8601 UTC 字符串（如 `"2026-11-22T18:43:10Z"`、`"2026-11-22T18:43:10.123+00:00"`）。
pub fn parse_timestamp_utc_to_epoch_ms(ts: &str) -> Option<u64> {
    let s = ts.trim();
    if s.is_empty() {
        return None;
    }
    let core_digits = s.strip_suffix('Z').unwrap_or(s);
    if !core_digits.is_empty() && core_digits.bytes().all(|b| b.is_ascii_digit()) {
        let v: u64 = core_digits.parse().ok()?;
        return Some(if v < 100_000_000_000 {
            v.saturating_mul(1000)
        } else {
            v
        });
    }

    // 解析 YYYY-MM-DD[T ]HH:MM:SS(.sss)(Z|+HH:MM|-HH:MM)
    if s.len() < 16 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' || (bytes[10] != b'T' && bytes[10] != b' ') {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: u64 = s[11..13].parse().ok()?;
    let minute: u64 = s[14..16].parse().ok()?;
    let second: u64 = if s.len() >= 19 && bytes[16] == b':' {
        s[17..19].parse().ok()?
    } else {
        0
    };

    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    let days = days_from_civil(year, month, day);
    if days < 0 {
        return None;
    }
    let base_secs = (days as u64)
        .saturating_mul(86400)
        .saturating_add(hour * 3600 + minute * 60 + second);

    // 解析可选毫秒小数与时区偏移
    let mut frac_ms: u64 = 0;
    let mut tz_offset_secs: i64 = 0;
    if s.len() > 19 {
        let tail = &s[19..];
        let mut rest = tail;
        if let Some(after_dot) = tail.strip_prefix('.') {
            let d_len = after_dot
                .bytes()
                .take_while(|b| b.is_ascii_digit())
                .count();
            let d_str = &after_dot[..d_len];
            rest = &after_dot[d_len..];
            if !d_str.is_empty() {
                let mut ms_val: u64 = 0;
                let mut weight: u64 = 100;
                for b in d_str.bytes().take(3) {
                    ms_val += ((b - b'0') as u64) * weight;
                    weight /= 10;
                }
                frac_ms = ms_val;
            }
        }
        let rest = rest.trim();
        if (rest.starts_with('+') || rest.starts_with('-')) && rest.len() >= 6 {
            let sign: i64 = if rest.starts_with('+') { 1 } else { -1 };
            let tz_h: i64 = rest[1..3].parse().unwrap_or(0);
            let tz_m: i64 = rest[4..6].parse().unwrap_or(0);
            tz_offset_secs = sign * (tz_h * 3600 + tz_m * 60);
        }
    }

    let utc_secs = (base_secs as i64).saturating_sub(tz_offset_secs).max(0) as u64;
    Some(utc_secs.saturating_mul(1000).saturating_add(frac_ms))
}

/// Howard Hinnant `days_from_civil` 纯算法：计算 `YYYY-MM-DD` 距离 `1970-01-01` 的天数
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + (doe as i64) - 719468
}

/// 将 Unix 毫秒时间戳格式化为统一短日期时间标签 `"YYYY-MM-DD HH:MM"`（UTC）
pub fn format_epoch_ms_short_utc(epoch_ms: u64) -> String {
    let secs = epoch_ms / 1000;
    let days = secs / 86400;
    let rem = secs % 86400;
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;

    let z = days as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{:04}-{:02}-{:02} {:02}:{:02}", year, m, d, hour, minute)
}

fn parse_session_summary(path: &Path) -> Option<SessionSummaryEntry> {
    let raw = fs::read_to_string(path).ok()?;
    let hdr: LightReportHeader = serde_json::from_str(&raw).ok()?;
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let modified_epoch_secs = fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let (on_target_initial_pct, overshoot_pct) = hdr
        .flick_kinetics
        .map(|fk| {
            (
                fk.initial_landing_classification_pct.on_target_initial,
                fk.initial_landing_classification_pct.overshoot,
            )
        })
        .unwrap_or((0.0, 0.0));
    let ldlj = hdr
        .smoothness_and_mechanics
        .map(|sm| sm.log_dimensionless_jerk_avg)
        .unwrap_or(0.0);
    let path_eff_pct = hdr
        .target_switching
        .map(|sw| sw.avg_path_efficiency_ratio * 100.0)
        .unwrap_or(0.0);

    let epoch_ms = parse_timestamp_utc_to_epoch_ms(&hdr.session_meta.timestamp_utc)
        .unwrap_or_else(|| modified_epoch_secs.saturating_mul(1000));
    let date_label = if epoch_ms > 0 {
        format_epoch_ms_short_utc(epoch_ms)
    } else {
        format_timestamp_short(&hdr.session_meta.timestamp_utc)
    };

    let coordinate_system = hdr
        .accuracy_heatmap
        .map(|hm| hm.coordinate_system)
        .unwrap_or_default();
    let is_backfill = is_backfill_coordinate_system(&coordinate_system);
    let is_synthetic = is_synthetic_scenario_hash(&hdr.session_meta.scenario_hash);
    let max_shots_fired = hdr
        .session_meta
        .integrity_check
        .official_shots_fired
        .max(hdr.session_meta.integrity_check.telemetry_shots_fired);
    let is_empty_run = max_shots_fired == 0;
    // 防护已落盘的历史光束跟靶伪击杀 JSON（shots_fired >= 2000 && kills_total <= 2 && avg_ttk_ms < 500.0）
    let (kills_total, avg_ttk_ms) = if ttk_sample_valid_with_shots(
        hdr.overall_summary.avg_ttk_ms,
        hdr.overall_summary.kills_total,
        max_shots_fired,
    ) {
        (
            hdr.overall_summary.kills_total,
            hdr.overall_summary.avg_ttk_ms,
        )
    } else {
        (0, 0.0)
    };

    let tracking_applicable = hdr
        .tracking_analysis
        .map(|tr| tr.applicable)
        .unwrap_or(false);
    let date_day = extract_date_day(&date_label);
    let category = classify_scenario_category(
        &hdr.session_meta.scenario_name,
        tracking_applicable,
        hdr.is_beam_tracking_session,
        kills_total,
        max_shots_fired,
        avg_ttk_ms,
    );

    Some(SessionSummaryEntry {
        path: path.to_path_buf(),
        file_name,
        scenario_name: hdr.session_meta.scenario_name,
        scenario_hash: hdr.session_meta.scenario_hash,
        timestamp_utc: hdr.session_meta.timestamp_utc,
        epoch_ms,
        date_label,
        date_day,
        category,
        coordinate_system,
        is_backfill,
        is_synthetic,
        is_empty_run,
        official_score: hdr.session_meta.integrity_check.official_score,
        accuracy_pct: hdr.overall_summary.accuracy_pct,
        kills_total,
        avg_ttk_ms,
        on_target_initial_pct,
        overshoot_pct,
        ldlj,
        path_eff_pct,
        modified_epoch_secs,
    })
}

pub(crate) fn matches_query(entry: &SessionSummaryEntry, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    entry.scenario_name.to_lowercase().contains(query_lower)
        || entry.file_name.to_lowercase().contains(query_lower)
        || entry.date_label.to_lowercase().contains(query_lower)
        || entry.category.label().contains(query_lower)
}

/// 收集所有历史对局中出现过的日期及对应局数，按日期降序排列（最新日期在前）
pub(crate) fn collect_available_dates(sessions: &[SessionSummaryEntry]) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for s in sessions {
        if !s.date_day.is_empty() {
            *counts.entry(s.date_day.clone()).or_insert(0) += 1;
        }
    }
    counts.into_iter().rev().collect()
}

/// 组合校验关键词、日期与项目类型筛选条件
pub(crate) fn matches_session_filters(
    entry: &SessionSummaryEntry,
    query_lower: &str,
    selected_date: Option<&str>,
    selected_category: Option<ScenarioCategory>,
) -> bool {
    if let Some(date) = selected_date {
        if entry.date_day != date {
            return false;
        }
    }
    if let Some(cat) = selected_category {
        if entry.category != cat {
            return false;
        }
    }
    matches_query(entry, query_lower)
}

pub(crate) fn format_timestamp_short(ts: &str) -> String {
    // 兼容旧毫秒数字串 ("1795372990000") 与新 ISO-8601 ("2026-11-22T18:43:10Z")，统一输出 "YYYY-MM-DD HH:MM"
    if let Some(ms) = parse_timestamp_utc_to_epoch_ms(ts) {
        return format_epoch_ms_short_utc(ms);
    }
    let cleaned = ts.replace('T', " ");
    cleaned.chars().take(16).collect()
}

pub(crate) fn short_mm_dd_hh_mm(date_label: &str) -> String {
    let chars: Vec<char> = date_label.chars().collect();
    if chars.len() >= 16 {
        chars[5..16].iter().collect()
    } else if chars.len() >= 10 {
        chars[5..10].iter().collect()
    } else {
        date_label.to_string()
    }
}

pub(crate) fn linear_regression(points: &[(f32, f32)]) -> Option<(f32, f32)> {
    if points.len() < 2 {
        return None;
    }
    let n = points.len() as f32;
    let sum_x: f32 = points.iter().map(|(x, _)| *x).sum();
    let sum_y: f32 = points.iter().map(|(_, y)| *y).sum();
    let mean_x = sum_x / n;
    let mean_y = sum_y / n;

    let mut num = 0.0_f32;
    let mut den = 0.0_f32;
    for &(x, y) in points {
        let dx = x - mean_x;
        num += dx * (y - mean_y);
        den += dx * dx;
    }
    if den.abs() < 1e-5 {
        return None;
    }
    let slope = num / den;
    let intercept = mean_y - slope * mean_x;
    Some((slope, intercept))
}

/// 判定逐发开火事件是否为「光束武器逐 tick 伪事件」。
///
/// 判据按优先级：
/// 0. **权威字段优先**：`report.is_beam_tracking_session`（任务包 E 追加，`#[serde(default)]`）。
///    为 true 时解算层已确认该局为光束口径，且 `shot_events` 通常被整体抑制（0 条），
///    后续启发式必然失效，故直接采信。
/// 1. 解算层批采样签名成立（[`is_beam_batched_session`]）：官方开火 tick 数远大于遥测事件数；
/// 2. 逐 tick 间隔启发式：事件样本 `>= 300` 且「TTFM + 主拉枪 + 微调 + 扳机」四段总耗时
///    中位数 `< 35 ms`。人类可持续点击间隔下限约 36 ms（28 CPS），中位数低于该阈值意味着
///    事件来自武器 tick 而非手指动作。
///
/// 旧 JSON（2026-11-22 / 2026-11-24 之前导出）没有该字段，反序列化为 `false`，
/// 完全走 1 / 2 两条启发式，历史样本行为不退化。
///
/// 该判定**不要求** `tracking_analysis.applicable`：`StaticSwitchingVox` 这类光束转火 /
/// 动态点射场景没有持续 >300ms 的跟靶段（因此 `applicable == false`），但同样会逐 tick 写入
/// 数千条伪事件，其四段反应漏斗实测仅约 `17 ms`，必须一并拦截。
pub(crate) fn is_beam_tick_session(report: &AiCoachSessionReport) -> bool {
    if report.is_beam_tracking_session {
        return true;
    }
    if is_beam_batched_session(report) {
        return true;
    }
    if report.shot_events.len() < 300 {
        return false;
    }
    let mut totals: Vec<f32> = report
        .shot_events
        .iter()
        .map(|s| s.ttfm_ms + s.primary_flick_ms + s.micro_corr_ms + s.trigger_delay_ms)
        .collect();
    totals.sort_by(|a, b| a.total_cmp(b));
    totals[totals.len() / 2] < 35.0
}

/// 解算层是否产出了逐发点击事件。
///
/// 任务包 E 起，连续光束跟靶会话在**解算层**就不再产出伪甩枪事件（`shot_events` 为空数组），
/// 因此 GUI 不能把「事件数为 0」等同于「本局没开火」并退回点击口径渲染一张全零反应漏斗。
/// 该判定用于把这类会话引导到跟靶 / 平滑度口径，或给出明确的成因说明。
pub(crate) fn has_shot_events(report: &AiCoachSessionReport) -> bool {
    !report.shot_events.is_empty()
}

/// 平滑度指标是否可用。
///
/// 武器 / Bot 句柄未挂载或对局过短时，解算层会把 `log_dimensionless_jerk_avg` 与
/// `velocity_cv_steady` 留为 `0.0`；此时展示三张全零 KPI 卡反而误导，应直接隐藏。
pub(crate) fn has_smoothness_metrics(report: &AiCoachSessionReport) -> bool {
    let sm = &report.smoothness_and_mechanics;
    sm.log_dimensionless_jerk_avg != 0.0 || sm.velocity_cv_steady != 0.0
}

/// 判定会话是否为「连续光束跟靶」会话（Tab 3 / Tab 4 需切换为跟靶同步动力学视图）。
///
/// 成立条件：`tracking_analysis.applicable`（存在持续跟靶段）且满足下列任一：
/// - [`is_beam_tick_session`]：光束逐 tick 会话；
/// - [`has_shot_events`] 为假：任务包 E 起，光束跟靶会话在解算层整体抑制伪甩枪事件，
///   `shot_events` 为空数组，此时逐 tick 判据必然失效，但仍应展示跟靶同步动力学。
///
/// 真实点击式跟靶（事件数虽少但 `is_beam_tick_session == false` 且有事件）不会命中，
/// 仍走点击口径。
pub(crate) fn is_continuous_beam_tracking(report: &AiCoachSessionReport) -> bool {
    report.tracking_analysis.applicable && (is_beam_tick_session(report) || !has_shot_events(report))
}

/// 全局 KPI 横幅（`render_global_kpi_ribbon`）应采用的展示口径。
///
/// 三种口径决定第 4 / 5 / 6 张卡片的字段来源，避免在光束会话下展示
/// 「Initial On-Target 0.0%」「点击牵拉空枪 0 次」「路径效率 0.0%」这类无物理意义的数值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KpiMetricMode {
    /// 真实点击 / 甩枪局：沿用原始 6 卡点击口径，不做任何替换。
    Click,
    /// 连续光束跟靶：第 4 卡换为 Tracking On-Target + Velocity Gain，第 6 卡去除点击牵拉。
    BeamTracking,
    /// 光束转火 / 点射（无持续跟靶段）：隐藏 Initial On-Target 与点击牵拉计数，
    /// 改为过杀停火延迟 + 平滑度 + 生理震颤。
    BeamSwitching,
}

/// 依据会话类型解析全局 KPI 横幅口径。
pub(crate) fn kpi_metric_mode(report: &AiCoachSessionReport) -> KpiMetricMode {
    if is_continuous_beam_tracking(report) {
        KpiMetricMode::BeamTracking
    } else if is_beam_tick_session(report) {
        KpiMetricMode::BeamSwitching
    } else {
        KpiMetricMode::Click
    }
}

/// 开局挂载盲窗基线补偿量（任务包 E 追加字段）。
///
/// 挑战开始瞬间武器 / Bot 句柄尚未挂载，首帧计数器已包含但帧窗口增量未覆盖的开火与命中
/// 会在此补偿。返回 `Some((fired, hit))` 表示本局发生过补偿；旧 JSON 两字段缺省为 `0`，
/// 返回 `None`。GUI 需明示该增量，否则用户会误判 `telemetry_shots_fired` 的来源。
pub(crate) fn opening_baseline_compensation(report: &AiCoachSessionReport) -> Option<(u32, u32)> {
    let ic = &report.session_meta.integrity_check;
    if ic.opening_baseline_compensated_fired > 0 || ic.opening_baseline_compensated_hit > 0 {
        Some((
            ic.opening_baseline_compensated_fired,
            ic.opening_baseline_compensated_hit,
        ))
    } else {
        None
    }
}
