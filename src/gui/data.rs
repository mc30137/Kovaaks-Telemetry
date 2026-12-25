//! 历史对局扫描、轻量元数据预解析、时间戳归一化与统计口径判定（`src/gui/data.rs`）。
//!
//! 本模块只做纯数据解析与判定，不依赖任何 `egui` 绘制逻辑，便于单元测试覆盖。

#![allow(float_literal_f32_fallback)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Deserialize;

use crate::analytics::heatmap::{
    build_uv_density_grid, DEFAULT_DENSITY_GRID_EXTENT_R, DEFAULT_DENSITY_GRID_SIZE,
};
use crate::gui::i18n::{tr, UiLang};
use crate::types::{
    replay_collider_kind, AiCoachSessionReport, ClickDisturbance, DirectionalAnisotropy8Way,
    DirectionalSectorStats, FatigueSegment, FlickKinetics, IntegrityCheck, OverallSummary,
    ReactionTimeFunnelMs, ReplayTargetMeta, SessionMeta, SessionReplayData,
    SmoothnessAndMechanics, TargetSwitching, TrackingAnalysis, TrackingDirectional8Way,
    TrackingDirectionalSectorStats, TrackingHeatmapGrid,
};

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
        self.label_i18n(UiLang::Zh)
    }

    /// 双语短标签
    pub fn label_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::Tracking => tr(lang, "跟枪", "Tracking"),
            Self::Static => tr(lang, "静态", "Static"),
            Self::TargetSwitching => tr(lang, "目标选择", "Switching"),
            Self::Other => tr(lang, "其他", "Other"),
        }
    }

    /// 悬停提示说明
    pub fn hint(self) -> &'static str {
        self.hint_i18n(UiLang::Zh)
    }

    /// 双语悬停提示说明
    pub fn hint_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::Tracking => tr(
                lang,
                "持续跟靶 / 控球 / 反应跟枪（如 SmoothBot、Whisphere、Controlsphere、Air）",
                "Sustained / reactive tracking (e.g. SmoothBot, Whisphere, Controlsphere, Air)",
            ),
            Self::Static => tr(
                lang,
                "固定靶点击 / 静态甩枪（如 1wall、ww5t、Tile Frenzy）",
                "Static clicking / precision flicks (e.g. 1wall, ww5t, Tile Frenzy)",
            ),
            Self::TargetSwitching => tr(
                lang,
                "多目标转火 / 快速切靶（如 StaticSwitching、Pokeball、*TS）",
                "Multi-target switching (e.g. StaticSwitching, Pokeball, *TS)",
            ),
            Self::Other => tr(
                lang,
                "动态点射（如 Pasu、Bounce、Popcorn）及其他场景",
                "Dynamic clicking (e.g. Pasu, Bounce, Popcorn) & other scenarios",
            ),
        }
    }
}

/// 同练习项目数据聚合范围（默认当前对局，对齐 Aimlabs 时间窗 + 自定义日期）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScenarioTimeScope {
    /// 仅当前选中的单局对局（默认）
    CurrentRun,
    /// 最近 1 天（24 小时）
    Last1Day,
    /// 最近 1 周（7 天）
    Last1Week,
    /// 最近 1 个月（30 天）
    Last1Month,
    /// 最近 1 年（365 天）
    Last1Year,
    /// 全部时间
    AllTime,
    /// 自定义日期范围（含起止日期 `YYYY-MM-DD`）
    CustomDateRange,
}

impl ScenarioTimeScope {
    /// 界面展示顺序
    pub const ALL: [ScenarioTimeScope; 7] = [
        ScenarioTimeScope::CurrentRun,
        ScenarioTimeScope::Last1Day,
        ScenarioTimeScope::Last1Week,
        ScenarioTimeScope::Last1Month,
        ScenarioTimeScope::Last1Year,
        ScenarioTimeScope::AllTime,
        ScenarioTimeScope::CustomDateRange,
    ];

    /// 双语胶囊短标签
    pub fn label_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::CurrentRun => tr(lang, "当前对局", "Current Run"),
            Self::Last1Day => tr(lang, "1天", "1D"),
            Self::Last1Week => tr(lang, "1周", "1W"),
            Self::Last1Month => tr(lang, "1月", "1M"),
            Self::Last1Year => tr(lang, "1年", "1Y"),
            Self::AllTime => tr(lang, "全部时间", "All Time"),
            Self::CustomDateRange => tr(lang, "自定义", "Custom"),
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
    if is_known_dynamic_click(&sc) {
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
    pub(crate) is_incomplete: bool,
    pub(crate) had_pause: bool,
    pub(crate) score_known: bool,
    pub(crate) official_score: f32,
    pub(crate) accuracy_pct: f32,
    pub(crate) kills_total: u32,
    pub(crate) avg_ttk_ms: f32,
    pub(crate) on_target_initial_pct: f32,
    pub(crate) overshoot_pct: f32,
    pub(crate) ldlj: f32,
    pub(crate) path_eff_pct: f32,
    /// 跟枪单次连续在靶（不脱靶）最长持续时间（ms；未缓存/非跟枪为 0.0）
    pub(crate) max_on_target_streak_ms: f32,
    pub(super) sector_settings: Option<super::sector_best::SectorContext>,
    pub(crate) modified_epoch_secs: u64,
    pub(crate) duration_sec: f64,
    pub(crate) cm_per_360: Option<f32>,
}

#[derive(Deserialize)]
struct LightReportHeader {
    session_meta: LightSessionMeta,
    overall_summary: LightOverallSummary,
    #[serde(default)]
    is_beam_tracking_session: Option<bool>,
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
    #[serde(default)]
    max_on_target_streak_ms: f32,
}

#[derive(Deserialize)]
struct LightAccuracyHeatmap {
    #[serde(default)]
    coordinate_system: String,
}

/// Category::Other also includes unclassified runs; only these names identify dynamic clicks.
fn is_known_dynamic_click(lower_name: &str) -> bool {
    ["pasu", "bounce", "popcorn", "floating", "skyclick", "arcshot", "b180"]
        .iter().any(|kw| lower_name.contains(kw))
}

#[derive(Deserialize)]
struct LightSensitivityMeta {
    #[serde(default)]
    dpi: u32,
    mid_run_changed: Option<bool>,
    #[serde(default)]
    cm_per_360: f32,
}

#[derive(Deserialize)]
struct LightSessionMeta {
    #[serde(default)]
    fov_horizontal: f32,
    scenario_name: String,
    #[serde(default)]
    scenario_hash: String,
    timestamp_utc: String,
    #[serde(default)]
    duration_sec: f64,
    #[serde(default)]
    sensitivity: Option<LightSensitivityMeta>,
    integrity_check: LightIntegrityCheck,
}

#[derive(Deserialize)]
struct LightIntegrityCheck {
    official_score: f32,
    #[serde(default)]
    pause_detected: bool,
    #[serde(default)]
    incomplete_frame_data: bool,
    #[serde(default)]
    perf_file_matched: bool,
    #[serde(default)]
    official_shots_fired: u32,
    #[serde(default)]
    telemetry_shots_fired: u32,
    #[serde(default)]
    official_shots_hit: u32,
    #[serde(default)]
    telemetry_shots_hit: u32,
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

/// 根据场景名称识别经典方块靶（Tile / Cube / Box）或胶囊靶场景。
///
/// 仅用于**旧版存档**（`AccuracyHeatmap.primary_target_aspect <= 0.01` 且
/// `primary_collider_kind == 0`）的自动回填；新导出的会话一律以采样层实测的
/// `BotSnapshot.collider_kind` 为准。
pub fn infer_collider_kind_from_scenario_name(scenario_name: &str) -> Option<u8> {
    let lower = scenario_name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    // 典型方块 / 瓷砖靶：Tile Frenzy、Jumbo Tile、Microshot Tile、Cube、Box 系列。
    // 注意：KovaaK's 的 1wall 6targets small / TE / 9000 系列是 Spheroid 靶，
    // 不是方块靶；“1wall”绝不能进入 BOX 分支。
    if lower.contains("tile") || lower.contains("cube") || lower.contains("box") {
        return Some(replay_collider_kind::BOX);
    }
    // 典型胶囊 / 柱体靶：SmoothBot、Vox、Cylinder、Capsule、Strafe、Gauntlet。
    if lower.contains("smoothbot")
        || lower.contains("vox")
        || lower.contains("cylinder")
        || lower.contains("capsule")
        || lower.contains("strafe")
        || lower.contains("gauntlet")
    {
        return Some(replay_collider_kind::CAPSULE);
    }
    None
}

/// 解析当前报告最可信的标靶几何形态：
/// - 新版报告（`primary_target_aspect > 0.01`）直接采信导出期实测的
///   `primary_collider_kind`，其中 `0` 代表实测确认的球体；
/// - 旧版存档（两字段均为缺省 0）再按场景名回填（如 `Tile Frenzy` → Box）。
pub fn resolve_report_collider_kind(report: &AiCoachSessionReport) -> u8 {
    let kind = report.accuracy_heatmap.primary_collider_kind;
    if kind == replay_collider_kind::BOX || kind == replay_collider_kind::CAPSULE {
        return kind;
    }
    if report.accuracy_heatmap.primary_target_aspect > 0.01 {
        return replay_collider_kind::SPHERE;
    }
    if let Some(inferred) =
        infer_collider_kind_from_scenario_name(&report.session_meta.scenario_name)
    {
        return inferred;
    }
    replay_collider_kind::SPHERE
}

/// 解析报告的目标纵横比 `H/R`（胶囊靶的垂直半高比例）：
/// - 胶囊的 `H/R` 理论上必须 >= 1.0；Task I 早期采样曾把 `CylBody` 躯干网格半高
///   （如 Air Pure 的 15cm）写进 `half_height`，得到 0.05..0.50 的非法值；
///   对这种旧存档按 `1 + H/R` 自愈回含上下球帽的真实比例；
/// - 旧存档缺省 0 时给胶囊一个 1.85 的典型比例；
/// - Sphere / Box 缺省时回退 1.0。
pub fn resolve_report_target_aspect(report: &AiCoachSessionReport) -> f32 {
    let kind = resolve_report_collider_kind(report);
    let raw = report.accuracy_heatmap.primary_target_aspect;
    if !raw.is_finite() {
        return if kind == replay_collider_kind::CAPSULE {
            1.85
        } else {
            1.0
        };
    }
    if kind == replay_collider_kind::CAPSULE {
        if (0.05..=0.50).contains(&raw) {
            return (1.0 + raw).clamp(1.0, 1.5);
        }
        if raw < 1.0 {
            return if raw <= 0.01 { 1.85 } else { 1.0 + raw };
        }
        return raw.clamp(1.0, 5.0);
    }
    if raw > 0.01 {
        return raw.clamp(0.2, 5.0);
    }
    1.0
}

/// 自愈旧回放侧车中的胶囊几何：`CylBody` 躯干半高 H<R 时，按 `1 + H/R` 还原总半高。
/// 只改胶囊目标，不动 Box / Sphere；返回修正的目标数量。
pub fn repair_legacy_capsule_meta(catalog: &mut [ReplayTargetMeta]) -> usize {
    let mut repaired = 0usize;
    for meta in catalog {
        if meta.collider_kind != replay_collider_kind::CAPSULE {
            continue;
        }
        let r = meta.radius_cm.max(0.5);
        let h = meta.half_height_cm;
        if h > 0.5 && h / r < 0.50 {
            let ratio = (h / r).clamp(0.05, 0.50);
            meta.half_height_cm = r * (1.0 + ratio);
            repaired += 1;
        }
    }
    repaired
}

/// 旧侧车「赛前预览」兜底裁剪。
///
/// 2026-11-30 的 Air Pure 侧车时长 134.4s，但正式回合只有约 72s；相机关键帧在
/// `61.564s` 处从 `[0,0,0]` 跳到 `[0,0,369]`，之前是菜单/预览。新导出已由
/// `trim_frames_to_actual_round` 处理，这里只对旧存档做 GUI 级自愈：
/// 找到最后一个「零相机 → 非零相机」关键帧作为正式回合起点，裁掉前缀并平移事件、
/// 相机关键帧；返回被裁掉的前缀毫秒数（未裁剪返回 `None`）。
pub fn trim_legacy_replay_pre_roll(
    report_duration_sec: f64,
    data: &mut SessionReplayData,
) -> Option<u32> {
    let old_duration = data.duration_ms;
    if old_duration < 2_000 {
        return None;
    }
    // 仅当报告时长显著大于侧车（旧版把 1000s 场景预算写进 duration_sec）时才启用。
    if report_duration_sec <= old_duration as f64 / 1000.0 + 5.0 {
        return None;
    }

    let mut prefix: Option<u32> = None;
    for pair in data.cam_keys.windows(2) {
        let prev = pair[0].1;
        let cur = pair[1].1;
        let prev_zero = prev.iter().all(|v| v.abs() < 1);
        let cur_zero = cur.iter().all(|v| v.abs() < 1);
        if prev_zero && !cur_zero {
            prefix = Some(pair[1].0);
        }
    }
    let prefix = prefix?;
    if prefix < 500 || old_duration.saturating_sub(prefix) < 1_000 {
        return None;
    }

    // 计算第一帧需要保留的 dt：跳过完整前缀帧，首帧保留 `dt - skip`。
    let mut acc = 0u32;
    let mut start_idx = 0usize;
    let mut skip = 0u32;
    for (i, f) in data.frames.iter().enumerate() {
        let dt = f.dt_ms() as u32;
        if acc.saturating_add(dt) < prefix {
            acc = acc.saturating_add(dt);
            continue;
        }
        start_idx = i;
        skip = prefix.saturating_sub(acc);
        break;
    }
    if start_idx >= data.frames.len() {
        return None;
    }
    let mut frames = data.frames[start_idx..].to_vec();
    if let Some(first) = frames.first_mut() {
        first.0 = first.0.saturating_sub(skip as u16);
    }
    let new_duration: u32 = frames.iter().map(|f| f.dt_ms() as u32).sum();
    if new_duration == 0 {
        return None;
    }
    data.frames = frames;
    data.duration_ms = new_duration;

    // 事件统一平移；裁掉前缀内的事件，尾部超过新时长的钳到末帧。
    data.events.retain(|e| e.t_offset_ms >= prefix);
    for e in &mut data.events {
        e.t_offset_ms = e
            .t_offset_ms
            .saturating_sub(prefix)
            .min(data.duration_ms);
    }

    // 相机关键帧：取前缀时刻的最后一个关键帧作为 0s 原点，后续关键帧整体平移。
    let base_pos = data
        .cam_keys
        .iter()
        .rfind(|(t, _)| *t <= prefix)
        .map(|(_, p)| *p)
        .unwrap_or(data.cam_origin_cm);
    let mut cam_keys: Vec<(u32, [i32; 3])> = vec![(0, base_pos)];
    for (t, p) in &data.cam_keys {
        if *t > prefix {
            cam_keys.push((t - prefix, *p));
        }
    }
    cam_keys.dedup_by_key(|(t, _)| *t);
    data.cam_keys = cam_keys;
    data.cam_origin_cm = base_pos;
    data.session_start_utc_ms = data.session_start_utc_ms.saturating_add(prefix as i64);
    Some(prefix)
}

/// 判定 `scenario_hash` 是否为合成或 2s 捕获测试会话
pub fn is_synthetic_scenario_hash(hash: &str) -> bool {
    let h = hash.trim();
    h == "live_telemetry_verify" || h == "a8f9d2c1e4b5"
}

/// 判定是否为历史落盘 JSON 中高射速光束跟靶局误触发的启发式伪击杀样本
/// （如 `VT_Controlsphere_Viscose_Easier_EXAMPLE_EPOCH.json` 与 `EXAMPLE_EPOCH.json`，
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
    !report.beam_mode_resolved
        && report.tracking_analysis.applicable
        && n_ev > 100
        && ic.official_shots_fired > n_ev.saturating_mul(2)
}

/// 将混合格式的 `timestamp_utc` 解析为 Unix 毫秒时间戳（零外部 crate 依赖，纯算法实现）。
///
/// 兼容格式：
/// 1. 旧数字毫秒字符串（如 `"1795372990000"`）或秒级数字字符串（`< 1e11`，自动 `× 1000`）；
/// 2. 标准 ISO-8601 UTC 字符串（如 `"2026-11-22T18:43:10Z"`、`"2026-11-22T18:43:10.123+00:00"`）。
pub fn parse_timestamp_utc_to_epoch_ms(ts: &str) -> Option<u64> {
    crate::timestamp::parse_report_epoch_ms(ts)
}

/// 将 Unix 毫秒时间戳拆解为 UTC `(year, month, day, hour, minute, second)`。
fn epoch_ms_to_utc_ymd_hms(epoch_ms: u64) -> (i64, u32, u32, u32, u32, u32) {
    let secs = epoch_ms / 1000;
    let days = secs / 86400;
    let rem = secs % 86400;
    let hour = (rem / 3600) as u32;
    let minute = ((rem % 3600) / 60) as u32;
    let second = (rem % 60) as u32;

    let z = days as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d, hour, minute, second)
}

#[cfg(windows)]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinSystemTime {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn SystemTimeToTzSpecificLocalTime(
        lp_time_zone_information: *const core::ffi::c_void,
        lp_universal_time: *const WinSystemTime,
        lp_local_time: *mut WinSystemTime,
    ) -> i32;
    #[cfg(test)]
    fn GetLocalTime(lp_system_time: *mut WinSystemTime);
}

/// 将 Unix 毫秒时间戳转换为当前操作系统本地时区的 `(year, month, day, hour, minute, second)`。
///
/// Windows 平台调用 `SystemTimeToTzSpecificLocalTime` 精确应用本机系统时区与历史夏令时规则；
/// 非 Windows 或越界年份回退为 UTC 拆解值。
pub fn epoch_ms_to_local_ymd_hms(epoch_ms: u64) -> (i64, u32, u32, u32, u32, u32) {
    let utc = epoch_ms_to_utc_ymd_hms(epoch_ms);
    #[cfg(windows)]
    {
        if (1601..=30827).contains(&utc.0) {
            let utc_st = WinSystemTime {
                year: utc.0 as u16,
                month: utc.1 as u16,
                day_of_week: 0,
                day: utc.2 as u16,
                hour: utc.3 as u16,
                minute: utc.4 as u16,
                second: utc.5 as u16,
                milliseconds: (epoch_ms % 1000) as u16,
            };
            let mut local_st = WinSystemTime::default();
            // SAFETY: 传入只读与可写栈上结构体指针，第一参数为空指针表示使用当前系统时区。
            let ok = unsafe {
                SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc_st, &mut local_st)
            };
            if ok != 0 {
                return (
                    local_st.year as i64,
                    local_st.month as u32,
                    local_st.day as u32,
                    local_st.hour as u32,
                    local_st.minute as u32,
                    local_st.second as u32,
                );
            }
        }
    }
    utc
}

/// 将 Unix 毫秒时间戳格式化为统一短日期时间标签 `"YYYY-MM-DD HH:MM"`（UTC）
pub fn format_epoch_ms_short_utc(epoch_ms: u64) -> String {
    let (year, m, d, hour, minute, _) = epoch_ms_to_utc_ymd_hms(epoch_ms);
    format!("{:04}-{:02}-{:02} {:02}:{:02}", year, m, d, hour, minute)
}

/// 将 Unix 毫秒时间戳格式化为本机系统时区短日期时间标签 `"YYYY-MM-DD HH:MM"`
pub fn format_epoch_ms_short_local(epoch_ms: u64) -> String {
    let (year, m, d, hour, minute, _) = epoch_ms_to_local_ymd_hms(epoch_ms);
    format!("{:04}-{:02}-{:02} {:02}:{:02}", year, m, d, hour, minute)
}

/// 将 Unix 毫秒时间戳格式化为本机系统时区日期键 `"YYYY-MM-DD"`
pub fn format_epoch_ms_date_local(epoch_ms: u64) -> String {
    let (year, m, d, _, _, _) = epoch_ms_to_local_ymd_hms(epoch_ms);
    format!("{:04}-{:02}-{:02}", year, m, d)
}

/// 获取当前系统本地日期 `(year, month, day)`
pub(crate) fn today_local_ymd() -> (i64, u32, u32) {
    let now_ms = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let (y, m, d, _, _, _) = epoch_ms_to_local_ymd_hms(now_ms);
    (y, m, d)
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
        format_epoch_ms_short_local(epoch_ms)
    } else {
        format_timestamp_short(&hdr.session_meta.timestamp_utc)
    };

    let coordinate_system = hdr
        .accuracy_heatmap
        .map(|hm| hm.coordinate_system)
        .unwrap_or_default();
    let is_backfill = is_backfill_coordinate_system(&coordinate_system);
    let is_synthetic = is_synthetic_scenario_hash(&hdr.session_meta.scenario_hash);
    let ic_hdr = &hdr.session_meta.integrity_check;
    let is_incomplete = !is_backfill
        && (ic_hdr.incomplete_frame_data
            || ((ic_hdr.perf_file_matched || ic_hdr.official_shots_fired > 0)
                && (ic_hdr.telemetry_shots_fired != ic_hdr.official_shots_fired
                    || ic_hdr.telemetry_shots_hit != ic_hdr.official_shots_hit)));
    let max_shots_fired = ic_hdr
        .official_shots_fired
        .max(ic_hdr.telemetry_shots_fired);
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

    let (tracking_applicable, max_on_target_streak_ms) = hdr
        .tracking_analysis
        .map(|tr| (tr.applicable, tr.max_on_target_streak_ms.max(0.0)))
        .unwrap_or((false, 0.0));
    let date_day = extract_date_day(&date_label);
    let category = classify_scenario_category(
        &hdr.session_meta.scenario_name,
        tracking_applicable,
        hdr.is_beam_tracking_session.unwrap_or(false),
        kills_total,
        max_shots_fired,
        avg_ttk_ms,
    );

    // The PB cohort requires measured stable sensitivity, FOV and a complete minute;
    // the ordinary history view intentionally accepts older, less complete reports.
    // Moving click targets (Pasu) also have tracking analysis; only beam mode excludes them.
    let eligible_click = hdr.is_beam_tracking_session == Some(false)
        && hdr.session_meta.integrity_check.perf_file_matched
        && (hdr.session_meta.duration_sec - 60.0).abs() <= 0.15
        && (category == ScenarioCategory::Static || (category == ScenarioCategory::Other
            && is_known_dynamic_click(&hdr.session_meta.scenario_name.to_lowercase())));
    // Native score points work for tracking, non-minute durations and clicks.
    // Keep the narrower legacy kill-window eligibility on that path only.
    let sector_settings = hdr.session_meta.sensitivity.as_ref()
        .filter(|_| hdr.session_meta.integrity_check.perf_file_matched)
        .and_then(|s| Some(super::sector_best::SectorContext {
            settings: super::sector_best::Settings::measured(
                s.cm_per_360, s.dpi, hdr.session_meta.fov_horizontal, s.mid_run_changed,
            )?,
            beam: hdr.is_beam_tracking_session?,
            click_minute: eligible_click,
        }));
    Some(SessionSummaryEntry {
        sector_settings,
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
        is_incomplete,
        had_pause: ic_hdr.pause_detected,
        score_known: ic_hdr.official_score.is_finite() && (ic_hdr.perf_file_matched || ic_hdr.official_score != 0.0),
        official_score: hdr.session_meta.integrity_check.official_score,
        accuracy_pct: hdr.overall_summary.accuracy_pct,
        kills_total,
        avg_ttk_ms,
        on_target_initial_pct,
        overshoot_pct,
        ldlj,
        path_eff_pct,
        max_on_target_streak_ms,
        modified_epoch_secs,
        duration_sec: if hdr.session_meta.duration_sec.is_finite()
            && hdr.session_meta.duration_sec > 0.0
        {
            hdr.session_meta.duration_sec
        } else {
            60.0
        },
        cm_per_360: hdr
            .session_meta
            .sensitivity
            .as_ref()
            .map(|s| s.cm_per_360)
            .filter(|v| v.is_finite() && *v > 0.0),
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

/// 生成单局可比较的最近度键 `(epoch_ms, date_label, modified_epoch_secs)`。
///
/// 单元测试构造条目时可能只填 `date_label` 而将 `epoch_ms` 留 `0`，此时自动解析
/// `timestamp_utc` 或 `date_label` 兜底，确保最近打过的项目排序稳定可靠。
fn session_recency_key(s: &SessionSummaryEntry) -> (u64, String, u64) {
    let eff_ms = if s.epoch_ms > 0 {
        s.epoch_ms
    } else {
        parse_timestamp_utc_to_epoch_ms(&s.timestamp_utc)
            .or_else(|| parse_timestamp_utc_to_epoch_ms(&s.date_label))
            .unwrap_or(0)
    };
    (eff_ms, s.date_label.clone(), s.modified_epoch_secs)
}

/// 按“每个项目最近一局的游玩时间”降序收集可选项目列表（`("项目名", 局数)`）。
///
/// 最新打过的项目排在索引 0（最上方），最近打过的项目整体靠前，同时间按名称升序兜底。
pub(crate) fn collect_available_scenarios_by_recency(
    sessions: &[SessionSummaryEntry],
) -> Vec<(String, usize)> {
    let mut grouped: std::collections::HashMap<String, (usize, (u64, String, u64))> =
        std::collections::HashMap::new();
    for s in sessions {
        let name = s.scenario_name.trim();
        if name.is_empty() {
            continue;
        }
        let recency = session_recency_key(s);
        let entry = grouped
            .entry(name.to_string())
            .or_insert_with(|| (0, recency.clone()));
        entry.0 += 1;
        if recency > entry.1 {
            entry.1 = recency;
        }
    }
    let mut items: Vec<(String, usize, (u64, String, u64))> = grouped
        .into_iter()
        .map(|(name, (cnt, recency))| (name, cnt, recency))
        .collect();
    items.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    items
        .into_iter()
        .map(|(name, cnt, _)| (name, cnt))
        .collect()
}

/// 组合校验关键词、日期、具体项目名与项目类型筛选条件
pub(crate) fn matches_session_filters_with_scenario(
    entry: &SessionSummaryEntry,
    query_lower: &str,
    selected_date: Option<&str>,
    selected_scenario: Option<&str>,
    selected_category: Option<ScenarioCategory>,
) -> bool {
    if let Some(date) = selected_date {
        if entry.date_day != date {
            return false;
        }
    }
    if let Some(scen) = selected_scenario {
        if entry.scenario_name.trim() != scen.trim() {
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

/// 组合校验关键词、日期与项目类型筛选条件
pub(crate) fn matches_session_filters(
    entry: &SessionSummaryEntry,
    query_lower: &str,
    selected_date: Option<&str>,
    selected_category: Option<ScenarioCategory>,
) -> bool {
    matches_session_filters_with_scenario(
        entry,
        query_lower,
        selected_date,
        None,
        selected_category,
    )
}

pub(crate) fn format_timestamp_short(ts: &str) -> String {
    // 兼容旧毫秒数字串 ("1795372990000") 与新 ISO-8601 ("2026-11-22T18:43:10Z")，统一按本机系统时区输出 "YYYY-MM-DD HH:MM"
    if let Some(ms) = parse_timestamp_utc_to_epoch_ms(ts) {
        return format_epoch_ms_short_local(ms);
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
    if report.is_beam_tracking_session || report.beam_mode_resolved {
        return report.is_beam_tracking_session;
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
    sm.log_dimensionless_jerk_avg != 0.0
        || sm.velocity_cv_steady != 0.0
        || sm.avg_angular_velocity_deg_s > 0.0
        || sm.max_angular_velocity_deg_s > 0.0
}

/// 三层兼容解析整局准心移动速度 `(平均速度 °/s, 最高速度 °/s)`：
///
/// 1. **原生解算字段优先**：新版报告（`SmoothnessAndMechanics::avg_angular_velocity_deg_s > 0`
///    或 `max_angular_velocity_deg_s > 0`）直接返回 500Hz 5 点 SG 平滑解算值；
/// 2. **125Hz 回放侧车精确积分回退**：旧版 JSON 字段为 0 但存在 `.replay.json` 侧车序列时，
///    按逐帧 `(pitch_deg, yaw_deg)` 与 `cos(pitch)` 水平投影积分还原整局平均角速度与峰值角速度；
/// 3. **旧版纯主报告兜底估算**：既无新字段也无回放侧车时，综合 `flick_kinetics`、8 方向峰值速度、
///    `shot_events` 拉枪角位移或 `tracking_analysis.directional_8way` 跟靶扇区速度给出稳健回退。
pub(crate) fn resolve_crosshair_angular_speed_deg_s(
    report: &AiCoachSessionReport,
    replay: Option<&crate::gui::replay_math::ReplaySequence>,
) -> Option<(f32, f32)> {
    let sm = &report.smoothness_and_mechanics;
    if sm.avg_angular_velocity_deg_s > 0.05 && sm.max_angular_velocity_deg_s > 0.05 {
        let avg = sm.avg_angular_velocity_deg_s;
        let max = sm.max_angular_velocity_deg_s.max(avg);
        return Some((avg, max));
    }

    // 层级 2：从 125Hz 回放侧车帧序列精确计算整局平均角速度与最高角速度
    if let Some(seq) = replay {
        if seq.frames.len() >= 2 {
            let mut total_ang_deg = 0.0_f64;
            let mut total_dt_s = 0.0_f64;
            let mut max_speed = 0.0_f32;
            for pair in seq.frames.windows(2) {
                let prev = &pair[0];
                let curr = &pair[1];
                let dt_ms = curr.t_ms - prev.t_ms;
                if dt_ms <= 0.5 || !dt_ms.is_finite() {
                    continue;
                }
                let d_pitch = curr.pitch_deg - prev.pitch_deg;
                let mut d_yaw = (curr.yaw_deg - prev.yaw_deg) % 360.0;
                if d_yaw > 180.0 {
                    d_yaw -= 360.0;
                } else if d_yaw < -180.0 {
                    d_yaw += 360.0;
                }
                let d_yaw_eff = d_yaw * prev.pitch_deg.to_radians().cos();
                let ang = (d_pitch * d_pitch + d_yaw_eff * d_yaw_eff).sqrt();
                let dt_s = (dt_ms as f64) * 0.001;
                let inst_speed = (ang as f64 / dt_s) as f32;
                if inst_speed.is_finite() && inst_speed >= 0.0 {
                    total_ang_deg += ang as f64;
                    total_dt_s += dt_s;
                    if inst_speed > max_speed {
                        max_speed = inst_speed;
                    }
                }
            }
            // 仅要求时间跨度足以避免除零（真实侧车为整局 60s 量级；此处放宽到 1ms，
            //  以便 20ms 级的确定性单测也能验证积分逻辑）
            if total_dt_s > 1e-3 && max_speed > 0.05 {
                let avg_speed = (total_ang_deg / total_dt_s) as f32;
                return Some((avg_speed, max_speed.max(avg_speed)));
            }
        }
    }

    // 层级 3a：旧版点击 / 转火报告（含 flick_kinetics / 8 方向峰值 / shot_events）
    let fk = &report.flick_kinetics;
    let da = &report.directional_anisotropy_8way;
    let sector_peaks = [
        da.e.avg_peak_vel,
        da.ne.avg_peak_vel,
        da.n.avg_peak_vel,
        da.nw.avg_peak_vel,
        da.w.avg_peak_vel,
        da.sw.avg_peak_vel,
        da.s.avg_peak_vel,
        da.se.avg_peak_vel,
    ];
    let max_sector_peak = sector_peaks
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .fold(0.0_f32, f32::max);

    let mut max_shot_peak = 0.0_f32;
    let mut total_flick_deg = 0.0_f64;
    let mut total_transit_s = 0.0_f64;
    for ev in &report.shot_events {
        if ev.flick_angle_deg.is_finite() && ev.flick_angle_deg > 0.0 {
            let eff = (ev.path_eff as f64).clamp(0.35, 1.0);
            let actual_arc_deg = (ev.flick_angle_deg as f64) / eff;
            total_flick_deg += actual_arc_deg;
            let active_ms = (ev.primary_flick_ms + ev.micro_corr_ms).max(12.0) as f64;
            total_transit_s += active_ms * 0.001;
            let est_peak = (ev.flick_angle_deg / ((ev.primary_flick_ms.max(8.0)) * 0.001)) * 1.55;
            if est_peak.is_finite() && est_peak > max_shot_peak {
                max_shot_peak = est_peak;
            }
        }
    }

    let peak_click = fk
        .avg_peak_angular_velocity_deg_s
        .max(max_sector_peak)
        .max(max_shot_peak);
    if peak_click > 0.05 {
        let dur_s = report.session_meta.duration_sec.max(total_transit_s);
        let avg_click = if sm.avg_angular_velocity_deg_s > 0.05 {
            sm.avg_angular_velocity_deg_s
        } else if total_flick_deg > 0.1 && dur_s > 0.5 {
            (total_flick_deg / dur_s) as f32
        } else {
            fk.avg_peak_angular_velocity_deg_s * 0.35
        };
        if avg_click > 0.05 {
            return Some((avg_click, peak_click.max(avg_click)));
        }
    }

    // 层级 3b：旧版跟枪报告（基于 tracking_analysis.directional_8way 扇区目标速度 × 速度增益）
    if report.tracking_analysis.applicable {
        if let Some(ref d8) = report.tracking_analysis.directional_8way {
            let secs = [&d8.e, &d8.ne, &d8.n, &d8.nw, &d8.w, &d8.sw, &d8.s, &d8.se];
            let mut w_sum = 0.0_f64;
            let mut spd_sum = 0.0_f64;
            let mut max_sec_spd = 0.0_f32;
            for s in secs {
                if s.sample_frames > 0 && s.avg_target_speed_deg_s > 0.0 {
                    let gain = if has_sector_gain(s) {
                        s.velocity_gain_mean
                    } else if has_tracking_gain(&report.tracking_analysis) {
                        report.tracking_analysis.velocity_gain_mean
                    } else {
                        continue;
                    };
                    let ch_spd = s.avg_target_speed_deg_s * gain;
                    let w = s.sample_frames as f64;
                    w_sum += w;
                    spd_sum += (ch_spd as f64) * w;
                    if ch_spd * 1.45 > max_sec_spd {
                        max_sec_spd = ch_spd * 1.45;
                    }
                }
            }
            if w_sum > 0.0 {
                let avg = (spd_sum / w_sum) as f32;
                return Some((avg, max_sec_spd.max(avg)));
            }
        }
    }

    None
}

/// 将最长连续不脱靶时间（ms）格式化为易读字符串：
/// - `>= 1000 ms` 显示为秒（如 `4.32 s`）；
/// - `> 0 ms` 显示为毫秒（如 `680 ms`）；
/// - `<= 0` 返回 `"—"`。
pub(crate) fn format_streak_duration(ms: f32) -> String {
    if !ms.is_finite() || ms <= 0.0 {
        "—".to_string()
    } else if ms >= 1000.0 {
        format!("{:.2} s", ms / 1000.0)
    } else {
        format!("{:.0} ms", ms)
    }
}

/// 两层兼容解析跟枪单次最长连续在靶（不脱靶）时长（ms）：
///
/// 1. **原生解算字段优先**：新版报告（`tracking_analysis.max_on_target_streak_ms > 0`）直接返回；
/// 2. **125Hz 回放侧车兜底重建**：旧版 JSON 该字段为 0 时，若存在 `.replay.json` 序列，
///    对每帧选择视线夹角最小（`<= 25°`）的主目标并按其胶囊/球/盒碰撞体归一化半径判定是否在靶（`r_norm <= 1.0`），
///    统计同目标连续在靶且相邻帧间隔 `<= 100 ms` 的最长持续时间。
pub(crate) fn resolve_max_on_target_streak_ms(
    report: &AiCoachSessionReport,
    replay: Option<&crate::gui::replay_math::ReplaySequence>,
) -> Option<f32> {
    if report.tracking_analysis.max_on_target_streak_ms > 0.0
        && report.tracking_analysis.max_on_target_streak_ms.is_finite()
    {
        return Some(report.tracking_analysis.max_on_target_streak_ms);
    }

    let seq = replay?;
    if seq.frames.len() < 2 {
        return None;
    }

    let frame_dt_ms = (seq.base_interval_ms.max(1)) as f32;
    let mut streak_start_ms: Option<f32> = None;
    let mut streak_last_ms = 0.0_f32;
    let mut streak_uid: Option<u16> = None;
    let mut max_streak_ms = 0.0_f32;

    for f in &seq.frames {
        let mut best: Option<(u16, [f32; 3], f32)> = None;
        for &(uid, pos) in &f.targets {
            let ang = crate::gui::replay_math::sightline_angle_to_target_deg(
                f.cam_pos,
                f.pitch_deg,
                f.yaw_deg,
                pos,
            );
            if best.map(|(_, _, b)| ang < b).unwrap_or(true) {
                best = Some((uid, pos, ang));
            }
        }

        let mut on_target_uid: Option<u16> = None;
        if let Some((uid, target_pos, best_ang)) = best {
            if best_ang <= 25.0 {
                if let Some(meta) = seq.target_meta(uid) {
                    let (r_cm, h_cm) = crate::gui::replay_math::collider_half_extent_cm(meta);
                    let eff_kind = if meta.collider_kind == replay_collider_kind::SPHERE
                        && (h_cm - r_cm).abs() > (r_cm * 0.06).max(1.5)
                    {
                        replay_collider_kind::CAPSULE
                    } else {
                        meta.collider_kind
                    };
                    if let Some(off) = crate::gui::replay_math::project_ray_to_target_plane(
                        f.cam_pos,
                        target_pos,
                        f.pitch_deg,
                        f.yaw_deg,
                    ) {
                        let u_norm = off.x as f64 / (r_cm as f64).max(1e-3);
                        let v_norm = off.y as f64 / (h_cm as f64).max(1e-3);
                        let r_norm = crate::math::projection_3d::compute_shape_normalized_radius(
                            u_norm,
                            v_norm,
                            r_cm as f64,
                            h_cm as f64,
                            eff_kind,
                        );
                        if r_norm <= 1.0 {
                            on_target_uid = Some(uid);
                        }
                    }
                }
            }
        }

        if let Some(uid) = on_target_uid {
            let cont = streak_start_ms.is_some()
                && streak_uid == Some(uid)
                && f.t_ms >= streak_last_ms
                && (f.t_ms - streak_last_ms) <= 100.0;
            if !cont {
                streak_start_ms = Some(f.t_ms);
                streak_uid = Some(uid);
            }
            streak_last_ms = f.t_ms;
            let dur = (streak_last_ms - streak_start_ms.unwrap_or(f.t_ms)) + frame_dt_ms;
            if dur > max_streak_ms {
                max_streak_ms = dur;
            }
        } else {
            streak_start_ms = None;
            streak_uid = None;
        }
    }

    if max_streak_ms > 0.0 {
        Some(max_streak_ms)
    } else {
        None
    }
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

/// 新报告无有效增益样本时为 (0, None)；兼容旧报告只保存均值的情况。
pub(crate) fn has_tracking_gain(t: &TrackingAnalysis) -> bool {
    t.applicable && (t.velocity_gain_p25_p75.is_some() || t.velocity_gain_mean != 0.0)
}

/// 扇区没有增益分位数。实测全零时所有增益样本均小于 0.85，低速缺测则两项都为零。
pub(crate) fn has_sector_gain(s: &TrackingDirectionalSectorStats) -> bool {
    s.velocity_gain_mean > 0.0 || s.lag_pct > 0.0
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

// ============================================================================
// 同练习项目时间范围筛选与多局遥测报告聚合引擎
// ============================================================================

/// 归一化练习项目名（去除 `(Live Capture)` 后缀并转小写，用于聚合匹配同一训练场景）
pub(crate) fn normalize_scenario_key(name: &str) -> String {
    name.replace("(Live Capture)", "").trim().to_lowercase()
}

/// 解析合法的 `YYYY-MM-DD` 前缀（需满 10 字节且第 4/7 位为 `-`，其余为数字）
fn parse_valid_day_str(raw: &str) -> Option<String> {
    let s = raw.trim();
    let prefix = s.get(..10)?;
    let b = prefix.as_bytes();
    let valid = b[0..4].iter().all(|c| c.is_ascii_digit())
        && b[4] == b'-'
        && b[5..7].iter().all(|c| c.is_ascii_digit())
        && b[7] == b'-'
        && b[8..10].iter().all(|c| c.is_ascii_digit());
    if valid {
        Some(prefix.to_string())
    } else {
        None
    }
}

/// 按时间范围筛选同一练习项目的全部有效历史对局（返回结果按 `epoch_ms` 升序排列）
pub(crate) fn filter_same_scenario_entries<'a>(
    sessions: &'a [SessionSummaryEntry],
    scenario_name: &str,
    scope: ScenarioTimeScope,
    anchor_epoch_ms: u64,
    custom_start_day: &str,
    custom_end_day: &str,
) -> Vec<&'a SessionSummaryEntry> {
    let target_key = normalize_scenario_key(scenario_name);
    if target_key.is_empty() {
        return Vec::new();
    }

    const DAY_MS: u64 = 86_400_000;
    let min_epoch_ms = match scope {
        ScenarioTimeScope::CurrentRun => 0,
        ScenarioTimeScope::Last1Day => anchor_epoch_ms.saturating_sub(DAY_MS),
        ScenarioTimeScope::Last1Week => anchor_epoch_ms.saturating_sub(7 * DAY_MS),
        ScenarioTimeScope::Last1Month => anchor_epoch_ms.saturating_sub(30 * DAY_MS),
        ScenarioTimeScope::Last1Year => anchor_epoch_ms.saturating_sub(365 * DAY_MS),
        ScenarioTimeScope::AllTime | ScenarioTimeScope::CustomDateRange => 0,
    };

    let (bound_start, bound_end) = if scope == ScenarioTimeScope::CustomDateRange {
        let s = parse_valid_day_str(custom_start_day);
        let e = parse_valid_day_str(custom_end_day);
        match (s, e) {
            (Some(a), Some(b)) if a > b => (Some(b), Some(a)),
            pair => pair,
        }
    } else {
        (None, None)
    };

    let mut matched: Vec<&'a SessionSummaryEntry> = sessions
        .iter()
        .filter(|entry| {
            if entry.is_synthetic || entry.is_empty_run {
                return false;
            }
            if normalize_scenario_key(&entry.scenario_name) != target_key {
                return false;
            }
            match scope {
                ScenarioTimeScope::CurrentRun => true,
                ScenarioTimeScope::Last1Day
                | ScenarioTimeScope::Last1Week
                | ScenarioTimeScope::Last1Month
                | ScenarioTimeScope::Last1Year => entry.epoch_ms >= min_epoch_ms,
                ScenarioTimeScope::AllTime => true,
                ScenarioTimeScope::CustomDateRange => {
                    if entry.date_day.is_empty() {
                        return false;
                    }
                    if let Some(ref s) = bound_start {
                        if entry.date_day.as_str() < s.as_str() {
                            return false;
                        }
                    }
                    if let Some(ref e) = bound_end {
                        if entry.date_day.as_str() > e.as_str() {
                            return false;
                        }
                    }
                    true
                }
            }
        })
        .collect();

    matched.sort_by(|a, b| {
        a.epoch_ms
            .cmp(&b.epoch_ms)
            .then_with(|| a.modified_epoch_secs.cmp(&b.modified_epoch_secs))
            .then_with(|| a.file_name.cmp(&b.file_name))
    });
    matched
}

/// 筛选同一练习项目下可用于单局对比的全部有效对局（按最近游玩时间降序排列）。
pub(crate) fn collect_same_scenario_comparison_candidates<'a>(
    sessions: &'a [SessionSummaryEntry],
    scenario_name: &str,
) -> Vec<&'a SessionSummaryEntry> {
    let target_key = normalize_scenario_key(scenario_name);
    if target_key.is_empty() {
        return Vec::new();
    }
    let mut list: Vec<&'a SessionSummaryEntry> = sessions
        .iter()
        .filter(|entry| {
            !entry.is_synthetic
                && !entry.is_empty_run
                && !entry.is_backfill
                && !entry.had_pause
                && normalize_scenario_key(&entry.scenario_name) == target_key
        })
        .collect();
    list.sort_by(|a, b| {
        b.epoch_ms
            .cmp(&a.epoch_ms)
            .then_with(|| b.modified_epoch_secs.cmp(&a.modified_epoch_secs))
            .then_with(|| a.file_name.cmp(&b.file_name))
    });
    list
}

/// 在同一练习项目的有效历史对局中定位「历史最高记录 (PB)」对局：
/// - 首选 `official_score` 最高；
/// - 同分时取 `accuracy_pct` 更高；
/// - 仍相同时优先有效 `avg_ttk_ms` 更短，最后取时间更新的对局。
pub(crate) fn find_same_scenario_pb_entry<'a>(
    sessions: &'a [SessionSummaryEntry],
    scenario_name: &str,
) -> Option<&'a SessionSummaryEntry> {
    let candidates = collect_same_scenario_comparison_candidates(sessions, scenario_name);
    candidates.into_iter().filter(|entry| entry.score_known && !entry.is_incomplete && !entry.had_pause).max_by(|a, b| {
        a.official_score
            .total_cmp(&b.official_score)
            .then_with(|| a.accuracy_pct.total_cmp(&b.accuracy_pct))
            .then_with(|| {
                let ta = if ttk_sample_valid(a.avg_ttk_ms, a.kills_total) {
                    a.avg_ttk_ms
                } else {
                    f32::INFINITY
                };
                let tb = if ttk_sample_valid(b.avg_ttk_ms, b.kills_total) {
                    b.avg_ttk_ms
                } else {
                    f32::INFINITY
                };
                tb.total_cmp(&ta)
            })
            .then_with(|| a.epoch_ms.cmp(&b.epoch_ms))
    })
}

/// 同练习项目多局合并后的展示视图（含聚合后的完整报告与范围统计摘要）
#[derive(Debug, Clone)]
pub(crate) struct AggregatedSessionView {
    pub(crate) report: AiCoachSessionReport,
    pub(crate) run_count: usize,
    pub(crate) valid_3d_runs: usize,
    /// 逐局优先采用官方计数，否则取遥测；原始两套计数仍独立保留用于对账。
    pub(crate) scored_runs: usize,
    pub(crate) excluded_incompatible_runs: usize,
    pub(crate) accuracy_hits: u64,
    pub(crate) accuracy_shots: u64,
    pub(crate) date_start: String,
    pub(crate) date_end: String,
    pub(crate) best_score: f32,
    #[allow(dead_code)]
    pub(crate) min_score: f32,
}

pub(crate) fn restore_fov_grid(report: &mut AiCoachSessionReport) {
    use crate::analytics::heatmap::{build_fov_grid, fov_cell};
    if report
        .accuracy_heatmap
        .fov_zone_grid
        .as_ref()
        .is_some_and(|g| g.cells.len() == 15)
    {
        return;
    }
    report.accuracy_heatmap.fov_zone_grid = None;
    if is_beam_tick_session(report)
        || is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system)
    {
        return;
    }
    report.accuracy_heatmap.fov_zone_grid = build_fov_grid(
        report.shot_events.iter().filter_map(|s| {
            let sector = ["E", "NE", "N", "NW", "W", "SW", "S", "SE"]
                .iter()
                .position(|d| *d == s.direction_sector)?;
            let angle = (45.0 * sector as f32).to_radians();
            Some((
                fov_cell(
                    s.flick_angle_deg * angle.cos(),
                    s.flick_angle_deg * angle.sin(),
                ),
                crate::types::FovZoneCell {
                    shots: 1,
                    hits: s.is_hit as u32,
                    avg_ttfm_ms: s.ttfm_ms,
                    avg_ttfs_ms: s.ttfm_ms
                        + s.primary_flick_ms
                        + s.micro_corr_ms
                        + s.trigger_delay_ms,
                    ..Default::default()
                },
            ))
        }),
        true,
    );
}

fn clean_report_for_aggregation(mut report: AiCoachSessionReport) -> AiCoachSessionReport {
    restore_fov_grid(&mut report);
    let max_shots = report
        .session_meta
        .integrity_check
        .official_shots_fired
        .max(report.session_meta.integrity_check.telemetry_shots_fired);
    if is_legacy_beam_false_kill_sample(
        max_shots,
        report.overall_summary.kills_total,
        report.overall_summary.avg_ttk_ms,
    ) {
        report.overall_summary.kills_total = 0;
        report.overall_summary.avg_ttk_ms = 0.0;
        report.overall_summary.median_ttk_ms = 0.0;
        report.overall_summary.p90_ttk_ms = 0.0;
    }
    report
}

fn aggregate_miss_timing(reports: &[AiCoachSessionReport]) -> crate::types::MissTimingBreakdown {
    let mut out = crate::types::MissTimingBreakdown::default();
    for b in reports
        .iter()
        .map(|r| &r.flick_kinetics.miss_timing_breakdown)
    {
        let w = b.total_misses_analyzed as f32;
        out.total_misses_analyzed += b.total_misses_analyzed;
        out.early_click_pct += w * b.early_click_pct;
        out.late_click_pct += w * b.late_click_pct;
        out.trajectory_miss_pct += w * b.trajectory_miss_pct;
        out.avg_early_lead_ms += w * b.early_click_pct * b.avg_early_lead_ms;
        out.avg_late_lag_ms += w * b.late_click_pct * b.avg_late_lag_ms;
    }
    if out.early_click_pct > 0.0 {
        out.avg_early_lead_ms /= out.early_click_pct;
    }
    if out.late_click_pct > 0.0 {
        out.avg_late_lag_ms /= out.late_click_pct;
    }
    let n = out.total_misses_analyzed.max(1) as f32;
    out.early_click_pct /= n;
    out.late_click_pct /= n;
    out.trajectory_miss_pct /= n;
    out
}

fn aggregate_click_sector(items: &[&DirectionalSectorStats]) -> DirectionalSectorStats {
    let count: u32 = items.iter().map(|s| s.count).sum();
    if count == 0 {
        return DirectionalSectorStats::default();
    }
    let w_sum = count as f64;
    let mut acc = 0.0_f64;
    let mut over = 0.0_f64;
    let mut under = 0.0_f64;
    let mut vel = 0.0_f64;
    let mut eff = 0.0_f64;
    for s in items {
        let w = s.count as f64;
        acc += s.acc_pct as f64 * w;
        over += s.overshoot_pct as f64 * w;
        under += s.undershoot_pct as f64 * w;
        vel += s.avg_peak_vel as f64 * w;
        eff += s.path_eff as f64 * w;
    }
    DirectionalSectorStats {
        count,
        acc_pct: (acc / w_sum) as f32,
        overshoot_pct: (over / w_sum) as f32,
        undershoot_pct: (under / w_sum) as f32,
        avg_peak_vel: (vel / w_sum) as f32,
        path_eff: (eff / w_sum) as f32,
    }
}

fn aggregate_tracking_sector(items: &[&TrackingDirectionalSectorStats]) -> TrackingDirectionalSectorStats {
    let sample_frames: u32 = items.iter().map(|s| s.sample_frames).sum();
    if sample_frames == 0 {
        return TrackingDirectionalSectorStats::default();
    }
    let w_sum = sample_frames as f64;
    let mut duration_sec = 0.0_f64;
    let mut tot = 0.0_f64;
    let mut rmse_sq = 0.0_f64;
    let mut speed = 0.0_f64;
    let mut gain_w_sum = 0.0_f64;
    let mut gain_sum = 0.0_f64;
    let mut lag_sum = 0.0_f64;
    let mut lead_sum = 0.0_f64;

    for s in items {
        let w = s.sample_frames as f64;
        duration_sec += s.duration_sec as f64;
        tot += s.time_on_target_pct as f64 * w;
        rmse_sq += (s.rmse_deg as f64) * (s.rmse_deg as f64) * w;
        speed += s.avg_target_speed_deg_s as f64 * w;
        if has_sector_gain(s) {
            gain_w_sum += w;
            gain_sum += s.velocity_gain_mean as f64 * w;
            lag_sum += s.lag_pct as f64 * w;
            lead_sum += s.lead_pct as f64 * w;
        }
    }

    TrackingDirectionalSectorStats {
        sample_frames,
        duration_sec: duration_sec as f32,
        time_on_target_pct: (tot / w_sum) as f32,
        velocity_gain_mean: if gain_w_sum > 0.0 {
            (gain_sum / gain_w_sum) as f32
        } else {
            0.0
        },
        rmse_deg: (rmse_sq / w_sum).sqrt() as f32,
        avg_target_speed_deg_s: (speed / w_sum) as f32,
        lag_pct: if gain_w_sum > 0.0 {
            (lag_sum / gain_w_sum) as f32
        } else {
            0.0
        },
        lead_pct: if gain_w_sum > 0.0 {
            (lead_sum / gain_w_sum) as f32
        } else {
            0.0
        },
    }
}

/// Both counts must come from the same source. In particular, zero hits
/// with a nonzero denominator is a measurement, zero shots is not.
pub(crate) fn hit_evidence(ic: &crate::types::IntegrityCheck) -> Option<(u64, u64)> {
    [(ic.official_shots_hit, ic.official_shots_fired),
     (ic.telemetry_shots_hit, ic.telemetry_shots_fired)]
        .into_iter().find(|&(h, n)| n > 0 && h <= n)
        .map(|(h, n)| (u64::from(h), u64::from(n)))
}

pub(crate) fn measured_score(ic: &crate::types::IntegrityCheck) -> Option<f32> {
    (ic.official_score.is_finite() && (ic.perf_file_matched || ic.official_score != 0.0))
        .then_some(ic.official_score)
}

pub(crate) fn evidenced_accuracy(r: &AiCoachSessionReport) -> Option<f32> {
    // The report preserves the native scenario's accuracy semantics (including
    // beam tick accuracy); counters establish that a denominator was observed.
    hit_evidence(&r.session_meta.integrity_check)?;
    let pct = r.overall_summary.accuracy_pct;
    (0.0..=100.0).contains(&pct).then_some(pct)
}

/// 将同练习项目的多局 [`AiCoachSessionReport`] 合并为一份可用于所有分析 Tab 的聚合报告。
///
/// 合并口径原则：
/// 1. 仅对具备真实 3D 靶面坐标的局汇总 `accuracy_heatmap`，彻底屏蔽 `backfilled_rawinput_only_no_3d_target_pos` 的全零 `(0,0)` 污染；
/// 2. 跟枪 / 光束局累加 `24×24` 停留密度网格（若混入旧版无网格跟枪局且含 3D `shot_events`，同步栅格化并累加），并置空 `shot_events` 以免堆积数万条光束 tick；
/// 3. 点击 / 动态点射局按时序拼接 `shot_events` 并顺延 `t_ms`，使热力球、Fitts 散点与时序波形完整展示。
pub(crate) fn aggregate_same_scenario_reports(
    raw_reports: &[AiCoachSessionReport],
    fallback_scenario_name: &str,
) -> Option<AggregatedSessionView> {
    let mut reports: Vec<AiCoachSessionReport> = raw_reports
        .iter()
        .filter(|r| {
            !r.session_meta.integrity_check.frame_analysis_unavailable()
                || is_backfill_coordinate_system(&r.accuracy_heatmap.coordinate_system)
        })
        .cloned()
        .map(clean_report_for_aggregation)
        .collect();
    if reports.is_empty() {
        return None;
    }
    // Input is chronological. Old difficulty revisions or a click-to-beam
    // rule change under the same display name must not pool unlike counters.
    let latest = reports.last()?;
    let rule = latest.session_meta.scenario_hash.clone();
    let beam = is_beam_tick_session(latest);
    let before = reports.len();
    reports.retain(|r| {
        if r.session_meta.scenario_hash != rule {
            return false;
        }
        if is_beam_tick_session(r) == beam {
            return true;
        }
        // Legacy tracking exports can have a real directional/heat sample,
        // yet neither a mode resolution nor any score/counters to mix. Keep
        // their geometry only; do not treat measured click accuracy as ticks.
        let ic = &r.session_meta.integrity_check;
        beam && !r.beam_mode_resolved
            && r.tracking_analysis.applicable
            && (r.tracking_analysis.directional_8way.is_some()
                || r.accuracy_heatmap.tracking_density_grid.is_some())
            && measured_score(ic).is_none()
            && ic.official_shots_fired == 0
            && ic.official_shots_hit == 0
            && ic.telemetry_shots_fired == 0
            && ic.telemetry_shots_hit == 0
            && ic.opening_baseline_compensated_fired == 0
            && ic.opening_baseline_compensated_hit == 0
    });
    let excluded_incompatible_runs = before - reports.len();
    let run_count = reports.len();

    // 1. 起止时间与元信息汇总
    let first = &reports[0];
    let last = &reports[run_count - 1];
    let scenario_name = if !last.session_meta.scenario_name.is_empty() {
        last.session_meta.scenario_name.clone()
    } else {
        fallback_scenario_name.to_string()
    };

    let mut min_epoch = u64::MAX;
    let mut max_epoch = 0_u64;
    let mut date_start = String::new();
    let mut date_end = String::new();
    for r in &reports {
        if let Some(ms) = parse_timestamp_utc_to_epoch_ms(&r.session_meta.timestamp_utc) {
            let day = format_epoch_ms_date_local(ms);
            if ms <= min_epoch {
                min_epoch = ms;
                date_start = day.clone();
            }
            if ms >= max_epoch {
                max_epoch = ms;
                date_end = day;
            }
        }
    }

    let mut total_duration = 0.0_f64;
    let mut fov_sum = 0.0_f64;
    let mut sr_sum = 0.0_f64;
    let mut raw_sr_sum = 0.0_f64;
    let mut score_sum = 0.0_f64;
    let mut best_score = f32::NEG_INFINITY;
    let mut min_score = f32::INFINITY;
    let mut score_cnt = 0_usize;

    let mut perf_matched_any = false;
    let mut off_fired_sum = 0_u32;
    let mut off_hit_sum = 0_u32;
    let mut tel_fired_sum = 0_u32;
    let mut tel_hit_sum = 0_u32;
    let mut comp_fired_sum = 0_u32;
    let mut comp_hit_sum = 0_u32;

    let mut kills_sum = 0_u32;
    let mut ttk_w_sum = 0.0_f64;
    let mut avg_ttk_sum = 0.0_f64;
    let mut med_ttk_sum = 0.0_f64;
    let mut p90_ttk_sum = 0.0_f64;
    let mut accuracy_hits = 0_u64;
    let mut accuracy_shots = 0_u64;


    for r in &reports {
        let meta = &r.session_meta;
        let ic = &meta.integrity_check;
        total_duration += meta.duration_sec.max(0.0);
        fov_sum += meta.fov_horizontal as f64;
        sr_sum += meta.sampling_rate_hz as f64;
        raw_sr_sum += meta.raw_input_rate_hz as f64;

        if measured_score(ic).is_some() {
            score_sum += ic.official_score as f64;
            best_score = best_score.max(ic.official_score);
            min_score = min_score.min(ic.official_score);
            score_cnt += 1;
        }
        perf_matched_any |= ic.perf_file_matched;
        off_fired_sum = off_fired_sum.saturating_add(ic.official_shots_fired);
        off_hit_sum = off_hit_sum.saturating_add(ic.official_shots_hit);
        tel_fired_sum = tel_fired_sum.saturating_add(ic.telemetry_shots_fired);
        tel_hit_sum = tel_hit_sum.saturating_add(ic.telemetry_shots_hit);
        comp_fired_sum = comp_fired_sum.saturating_add(ic.opening_baseline_compensated_fired);
        comp_hit_sum = comp_hit_sum.saturating_add(ic.opening_baseline_compensated_hit);

        let sum = &r.overall_summary;
        kills_sum = kills_sum.saturating_add(sum.kills_total);
        if ttk_sample_valid(sum.avg_ttk_ms, sum.kills_total) {
            let kw = sum.kills_total as f64;
            ttk_w_sum += kw;
            avg_ttk_sum += sum.avg_ttk_ms as f64 * kw;
            med_ttk_sum += sum.median_ttk_ms as f64 * kw;
            p90_ttk_sum += sum.p90_ttk_ms as f64 * kw;
        }
        if let Some((hits, fired)) = hit_evidence(ic) {
            accuracy_hits += hits;
            accuracy_shots += fired;
        }

    }

    // Untagged geometry-only runs are not votes on the anchor's weapon mode.
    let is_beam_agg = beam;
    let avg_score = if score_cnt > 0 {
        (score_sum / score_cnt as f64) as f32
    } else {
        0.0
    };
    if !best_score.is_finite() {
        best_score = 0.0;
        min_score = 0.0;
    }

    let agg_accuracy_pct = if accuracy_shots > 0 {
        (accuracy_hits as f64 * 100.0 / accuracy_shots as f64) as f32
    } else {
        0.0
    };

    let (avg_ttk_ms, median_ttk_ms, p90_ttk_ms) = if kills_sum == 0 || ttk_w_sum <= 0.0 {
        (0.0, 0.0, 0.0)
    } else {
        (
            (avg_ttk_sum / ttk_w_sum) as f32,
            (med_ttk_sum / ttk_w_sum) as f32,
            (p90_ttk_sum / ttk_w_sum) as f32,
        )
    };

    // 2. 合并 3D 靶面热力图与 24×24 停留密度网格（严禁纳入 RawInput 回填局）
    let mut valid_3d_runs = 0_usize;
    // 光束密度网格及只有摘要的存档没有逐发命中分母，保留原摘要加权近似；
    // 可用逐发记录时，改按各局真实事件数合并，不能拿官方总开火数代替有效投影。
    let use_events = !is_beam_agg
        && reports.iter().any(|r| {
            has_shot_events(r)
                && !is_backfill_coordinate_system(&r.accuracy_heatmap.coordinate_system)
        });
    let mut hm_w_sum = 0.0_f64;
    let mut hit_w_sum = 0.0_f64;
    let mut miss_w_sum = 0.0_f64;
    let mut hc_u = 0.0_f64;
    let mut hc_v = 0.0_f64;
    let mut mc_u = 0.0_f64;
    let mut mc_v = 0.0_f64;
    let mut std_u_sq = 0.0_f64;
    let mut std_v_sq = 0.0_f64;
    let mut q_tr = 0.0_f64;
    let mut q_tl = 0.0_f64;
    let mut q_bl = 0.0_f64;
    let mut q_br = 0.0_f64;
    let mut z_bull = 0.0_f64;
    let mut z_inner = 0.0_f64;
    let mut z_outer = 0.0_f64;
    let mut z_near = 0.0_f64;
    let mut z_far = 0.0_f64;
    let mut rose = [0.0_f64; 8];

    let grid_n = DEFAULT_DENSITY_GRID_SIZE as usize;
    let mut merged_cells = vec![0_u32; grid_n * grid_n];
    let mut merged_total_samples = 0_u32;
    let mut merged_in_bounds = 0_u32;
    let mut has_merged_grid = false;

    for r in &reports {
        let hm = &r.accuracy_heatmap;
        if is_backfill_coordinate_system(&hm.coordinate_system) {
            continue;
        }
        let has_3d = is_valid_3d_coordinate_system(&hm.coordinate_system)
            || hm.tracking_density_grid.is_some()
            || !r.shot_events.is_empty();
        if !has_3d {
            continue;
        }
        valid_3d_runs += 1;

        let grid_samples = hm
            .tracking_density_grid
            .as_ref()
            .map(|g| g.total_samples)
            .unwrap_or(0);
        let (w, hits, misses) = if use_events {
            let n = r.shot_events.len() as f64;
            let h = r.shot_events.iter().filter(|s| s.is_hit).count() as f64;
            (n, h, n - h)
        } else {
            let n = (r.shot_events.len() as u32)
                .max(grid_samples)
                .max(r.session_meta.integrity_check.official_shots_fired)
                .max(1) as f64;
            (n, n, n)
        };
        hm_w_sum += w;
        hit_w_sum += hits;
        miss_w_sum += misses;
        hc_u += hm.hit_centroid.u as f64 * hits;
        hc_v += hm.hit_centroid.v as f64 * hits;
        mc_u += hm.miss_centroid.u as f64 * misses;
        mc_v += hm.miss_centroid.v as f64 * misses;

        // 合并二阶矩 E[X²] = Var(X) + E[X]²。采用解算层排除背向投影后的
        // 质心与标准差，避免直接从缺少背向标记的逐发坐标重算而重新纳入异常点。
        let second_moment = |std: f32, hit: f32, miss: f32| {
            let mean = if use_events && w > 0.0 {
                (hit as f64 * hits + miss as f64 * misses) / w
            } else {
                0.0
            };
            ((std as f64).powi(2) + mean.powi(2)) * w
        };
        std_u_sq += second_moment(hm.spread_std.u_std, hm.hit_centroid.u, hm.miss_centroid.u);
        std_v_sq += second_moment(hm.spread_std.v_std, hm.hit_centroid.v, hm.miss_centroid.v);

        q_tr += hm.quadrant_distribution_pct.top_right as f64 * w;
        q_tl += hm.quadrant_distribution_pct.top_left as f64 * w;
        q_bl += hm.quadrant_distribution_pct.bottom_left as f64 * w;
        q_br += hm.quadrant_distribution_pct.bottom_right as f64 * w;

        z_bull += hm.radial_zone_pct.bullseye_0_to_0_33 as f64 * w;
        z_inner += hm.radial_zone_pct.inner_ring_0_33_to_0_66 as f64 * w;
        z_outer += hm.radial_zone_pct.outer_edge_0_66_to_1_0 as f64 * w;
        z_near += hm.radial_zone_pct.near_miss_1_0_to_1_5 as f64 * w;
        z_far += hm.radial_zone_pct.far_miss_gt_1_5 as f64 * w;

        rose[0] += hm.miss_direction_rose_deg.e_0 as f64 * misses;
        rose[1] += hm.miss_direction_rose_deg.ne_45 as f64 * misses;
        rose[2] += hm.miss_direction_rose_deg.n_90 as f64 * misses;
        rose[3] += hm.miss_direction_rose_deg.nw_135 as f64 * misses;
        rose[4] += hm.miss_direction_rose_deg.w_180 as f64 * misses;
        rose[5] += hm.miss_direction_rose_deg.sw_225 as f64 * misses;
        rose[6] += hm.miss_direction_rose_deg.s_270 as f64 * misses;
        rose[7] += hm.miss_direction_rose_deg.se_315 as f64 * misses;

        if let Some(ref g) = hm.tracking_density_grid {
            if g.grid_size == DEFAULT_DENSITY_GRID_SIZE
                && (g.extent_r - DEFAULT_DENSITY_GRID_EXTENT_R).abs() < 0.05
                && g.cells.len() == merged_cells.len()
            {
                for (dst, &src) in merged_cells.iter_mut().zip(g.cells.iter()) {
                    *dst = dst.saturating_add(src);
                }
                merged_total_samples = merged_total_samples.saturating_add(g.total_samples);
                merged_in_bounds = merged_in_bounds.saturating_add(g.in_bounds_samples);
                has_merged_grid = true;
            }
        } else if (is_beam_agg || r.tracking_analysis.applicable) && !r.shot_events.is_empty() {
            // 新旧混排跟枪合并时，把旧版局里的 3D shot_events 栅格化并累加到统一 24×24 密度网格
            if let Some(g) = build_uv_density_grid(
                r.shot_events.iter().map(|s| (s.u_norm, s.v_norm)),
                DEFAULT_DENSITY_GRID_SIZE,
                DEFAULT_DENSITY_GRID_EXTENT_R,
            ) {
                for (dst, &src) in merged_cells.iter_mut().zip(g.cells.iter()) {
                    *dst = dst.saturating_add(src);
                }
                merged_total_samples = merged_total_samples.saturating_add(g.total_samples);
                merged_in_bounds = merged_in_bounds.saturating_add(g.in_bounds_samples);
                has_merged_grid = true;
            }
        }
    }

    let mut accuracy_heatmap = crate::types::AccuracyHeatmap::default();
    let grids: Vec<_> = reports
        .iter()
        .filter_map(|r| r.accuracy_heatmap.fov_zone_grid.as_ref())
        .collect();
    accuracy_heatmap.fov_zone_grid = crate::analytics::heatmap::build_fov_grid(
        grids
            .iter()
            .flat_map(|g| g.cells.iter().cloned().enumerate()),
        grids.iter().any(|g| g.estimated),
    );
    if valid_3d_runs > 0 && hm_w_sum > 0.0 {
        accuracy_heatmap.coordinate_system = "view_aligned_target_plane_normalized_uv".to_string();
        accuracy_heatmap.hit_centroid.u = (hc_u / hit_w_sum.max(1.0)) as f32;
        accuracy_heatmap.hit_centroid.v = (hc_v / hit_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_centroid.u = (mc_u / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_centroid.v = (mc_v / miss_w_sum.max(1.0)) as f32;
        let pooled_std = |second: f64, sum: f64| {
            let mean = if use_events { sum / hm_w_sum } else { 0.0 };
            (second / hm_w_sum - mean.powi(2)).max(0.0).sqrt() as f32
        };
        accuracy_heatmap.spread_std.u_std = pooled_std(std_u_sq, hc_u + mc_u);
        accuracy_heatmap.spread_std.v_std = pooled_std(std_v_sq, hc_v + mc_v);

        accuracy_heatmap.quadrant_distribution_pct.top_right = (q_tr / hm_w_sum) as f32;
        accuracy_heatmap.quadrant_distribution_pct.top_left = (q_tl / hm_w_sum) as f32;
        accuracy_heatmap.quadrant_distribution_pct.bottom_left = (q_bl / hm_w_sum) as f32;
        accuracy_heatmap.quadrant_distribution_pct.bottom_right = (q_br / hm_w_sum) as f32;

        accuracy_heatmap.radial_zone_pct.bullseye_0_to_0_33 = (z_bull / hm_w_sum) as f32;
        accuracy_heatmap.radial_zone_pct.inner_ring_0_33_to_0_66 = (z_inner / hm_w_sum) as f32;
        accuracy_heatmap.radial_zone_pct.outer_edge_0_66_to_1_0 = (z_outer / hm_w_sum) as f32;
        accuracy_heatmap.radial_zone_pct.near_miss_1_0_to_1_5 = (z_near / hm_w_sum) as f32;
        accuracy_heatmap.radial_zone_pct.far_miss_gt_1_5 = (z_far / hm_w_sum) as f32;

        accuracy_heatmap.miss_direction_rose_deg.e_0 = (rose[0] / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_direction_rose_deg.ne_45 = (rose[1] / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_direction_rose_deg.n_90 = (rose[2] / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_direction_rose_deg.nw_135 = (rose[3] / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_direction_rose_deg.w_180 = (rose[4] / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_direction_rose_deg.sw_225 = (rose[5] / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_direction_rose_deg.s_270 = (rose[6] / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_direction_rose_deg.se_315 = (rose[7] / miss_w_sum.max(1.0)) as f32;

        if has_merged_grid && merged_total_samples > 0 {
            accuracy_heatmap.tracking_density_grid = Some(TrackingHeatmapGrid {
                grid_size: DEFAULT_DENSITY_GRID_SIZE,
                extent_r: DEFAULT_DENSITY_GRID_EXTENT_R,
                total_samples: merged_total_samples,
                in_bounds_samples: merged_in_bounds,
                cells: merged_cells,
            });
        }
    } else {
        accuracy_heatmap.coordinate_system = first.accuracy_heatmap.coordinate_system.clone();
    }

    // 汇总多局主目标碰撞体形态（取众数）与平均纵横比：
    // 新局按实测 primary_collider_kind / primary_target_aspect 统计，
    // 旧局由 resolve_report_collider_kind 按场景名回填，避免聚合视图退回 Sphere。
    let mut agg_kind_counts = [0usize; 3];
    let mut agg_aspect_sum = 0.0_f64;
    let mut agg_aspect_cnt = 0_usize;
    for r in &reports {
        let kind = resolve_report_collider_kind(r) as usize;
        if kind < 3 {
            agg_kind_counts[kind] += 1;
        }
        let aspect = if kind == replay_collider_kind::CAPSULE as usize {
            resolve_report_target_aspect(r)
        } else {
            r.accuracy_heatmap.primary_target_aspect
        };
        if aspect > 0.01 && aspect.is_finite() {
            agg_aspect_sum += aspect as f64;
            agg_aspect_cnt += 1;
        }
    }
    accuracy_heatmap.primary_collider_kind = if agg_kind_counts[2] >= agg_kind_counts[1]
        && agg_kind_counts[2] > agg_kind_counts[0]
    {
        replay_collider_kind::BOX
    } else if agg_kind_counts[1] > agg_kind_counts[0] {
        replay_collider_kind::CAPSULE
    } else {
        replay_collider_kind::SPHERE
    };
    if agg_aspect_cnt > 0 {
        accuracy_heatmap.primary_target_aspect =
            (agg_aspect_sum / agg_aspect_cnt as f64) as f32;
    }

    // 3. 拼接离散事件（跟枪光束局保持为空以免数万条逐 tick 污染图表）
    let mut shot_events = Vec::new();
    if !is_beam_agg {
        let mut t_offset_ms = 0.0_f64;
        let mut next_id = 1_u32;
        for r in &reports {
            if is_backfill_coordinate_system(&r.accuracy_heatmap.coordinate_system) {
                continue;
            }
            for ev in &r.shot_events {
                let mut cloned = ev.clone();
                cloned.shot_id = next_id;
                cloned.t_ms = ev.t_ms + t_offset_ms;
                shot_events.push(cloned);
                next_id = next_id.saturating_add(1);
            }
            let max_ev_t = r
                .shot_events
                .iter()
                .map(|s| s.t_ms)
                .fold(0.0_f64, f64::max);
            let run_ms = (r.session_meta.duration_sec * 1000.0).max(max_ev_t + 500.0);
            t_offset_ms += run_ms;
        }
    }

    // 4. 甩枪动力学与四段反应漏斗加权汇总
    let mut flick_n_sum = 0_u32;
    let mut flick_w_sum = 0.0_f64;
    let mut fk_ang = 0.0_f64;
    let mut fk_vel = 0.0_f64;
    let mut fk_ont = 0.0_f64;
    let mut fk_over = 0.0_f64;
    let mut fk_under = 0.0_f64;
    let mut fk_over_mag = 0.0_f64;
    let mut fk_under_mag = 0.0_f64;
    let mut fk_micro_ms = 0.0_f64;

    let mut rf_w_sum = 0.0_f64;
    let mut rf_ttfm = 0.0_f64;
    let mut rf_prim = 0.0_f64;
    let mut rf_micro = 0.0_f64;
    let mut rf_trig = 0.0_f64;
    let mut rf_tot = 0.0_f64;

    for r in &reports {
        // 反应漏斗基于全部分析事件，甩枪统计另有角度筛选，二者分母不可混用。
        let rf = &r.reaction_time_funnel_ms;
        if rf.total_ttfs_avg > 0.0 && !is_beam_tick_session(r) {
            let w = r.shot_events.len() as f64;
            rf_w_sum += w;
            rf_ttfm += rf.ttfm_visual_confirmation_avg as f64 * w;
            rf_prim += rf.primary_flick_transit_avg as f64 * w;
            rf_micro += rf.micro_correction_avg as f64 * w;
            rf_trig += rf.trigger_confirmation_delay_avg as f64 * w;
            rf_tot += rf.total_ttfs_avg as f64 * w;
        }
        let fk = &r.flick_kinetics;
        let n = fk.total_flicks_analyzed;
        if n == 0 {
            continue;
        }
        let w = n as f64;
        flick_n_sum = flick_n_sum.saturating_add(n);
        flick_w_sum += w;
        fk_ang += fk.avg_flick_angle_deg as f64 * w;
        fk_vel += fk.avg_peak_angular_velocity_deg_s as f64 * w;
        fk_ont += fk.initial_landing_classification_pct.on_target_initial as f64 * w;
        let over = fk.initial_landing_classification_pct.overshoot as f64 * w;
        let under = fk.initial_landing_classification_pct.undershoot as f64 * w;
        fk_over += over;
        fk_under += under;
        fk_over_mag += fk.avg_overshoot_magnitude_deg as f64 * over;
        fk_under_mag += fk.avg_undershoot_magnitude_deg as f64 * under;
        fk_micro_ms += fk.avg_micro_correction_duration_ms as f64 * w;
    }

    let flick_kinetics = if flick_w_sum > 0.0 {
        let magnitude = |sum, weight| {
            if weight > 0.0 {
                (sum / weight) as f32
            } else {
                0.0
            }
        };
        FlickKinetics {
            miss_timing_breakdown: aggregate_miss_timing(&reports),
            total_flicks_analyzed: flick_n_sum,
            avg_flick_angle_deg: (fk_ang / flick_w_sum) as f32,
            avg_peak_angular_velocity_deg_s: (fk_vel / flick_w_sum) as f32,
            initial_landing_classification_pct: crate::types::InitialLandingClassificationPct {
                on_target_initial: (fk_ont / flick_w_sum) as f32,
                overshoot: (fk_over / flick_w_sum) as f32,
                undershoot: (fk_under / flick_w_sum) as f32,
            },
            avg_overshoot_magnitude_deg: magnitude(fk_over_mag, fk_over),
            avg_undershoot_magnitude_deg: magnitude(fk_under_mag, fk_under),
            avg_micro_correction_duration_ms: (fk_micro_ms / flick_w_sum) as f32,
        }
    } else {
        FlickKinetics::default()
    };
    let reaction_time_funnel_ms = if rf_w_sum > 0.0 {
        ReactionTimeFunnelMs {
            ttfm_visual_confirmation_avg: (rf_ttfm / rf_w_sum) as f32,
            primary_flick_transit_avg: (rf_prim / rf_w_sum) as f32,
            micro_correction_avg: (rf_micro / rf_w_sum) as f32,
            trigger_confirmation_delay_avg: (rf_trig / rf_w_sum) as f32,
            total_ttfs_avg: (rf_tot / rf_w_sum) as f32,
        }
    } else {
        ReactionTimeFunnelMs::default()
    };

    // 5. 点击八方向极坐标矩阵汇总
    let directional_anisotropy_8way = DirectionalAnisotropy8Way {
        e: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.e).collect::<Vec<_>>()),
        ne: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.ne).collect::<Vec<_>>()),
        n: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.n).collect::<Vec<_>>()),
        nw: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.nw).collect::<Vec<_>>()),
        w: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.w).collect::<Vec<_>>()),
        sw: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.sw).collect::<Vec<_>>()),
        s: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.s).collect::<Vec<_>>()),
        se: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.se).collect::<Vec<_>>()),
    };

    // 6. 跟靶分析与目标运动八方向合并
    let mut advanced = TrackingAnalysis::default();
    let mut tr_w_sum = 0.0_f64;
    let mut tr_gain_w = 0.0_f64;
    let mut tr_gain = 0.0_f64;
    let mut tr_p25 = 0.0_f64;
    let mut tr_p75 = 0.0_f64;
    let mut tr_p_cnt = 0.0_f64;
    let mut tr_lat_w = 0.0_f64;
    let mut tr_lat = 0.0_f64;
    let mut tr_rmse_sq = 0.0_f64;
    let mut tr_tot = 0.0_f64;
    let mut tr_max_streak_ms = 0.0_f32;
    let mut tr_cross_sq_sum = 0.0_f64;
    let mut tr_cross_w_sum = 0.0_f64;
    let mut d8_list: Vec<&TrackingDirectional8Way> = Vec::new();

    for r in &reports {
        let tr = &r.tracking_analysis;
        if !tr.applicable {
            continue;
        }
        let w = r.session_meta.duration_sec.max(1.0);
        tr_w_sum += w;
        advanced.observed_ms += tr.observed_ms;
        advanced.core_tracking_pct += tr.core_tracking_pct * tr.observed_ms;
        advanced.edge_tracking_pct += tr.edge_tracking_pct * tr.observed_ms;
        if tr.exits_by_position {
            advanced.exits_by_position = true;
            advanced.exit_count += tr.exit_count;
            advanced.leading_exit_pct += tr.leading_exit_pct * tr.exit_count as f32;
            advanced.lagging_exit_pct += tr.lagging_exit_pct * tr.exit_count as f32;
        }
        advanced.reacquisition_count += tr.reacquisition_count;
        advanced.avg_reacquisition_ms += tr.avg_reacquisition_ms * tr.reacquisition_count as f32;
        advanced.reversal_count += tr.reversal_count;
        advanced.reactive_count += tr.reactive_count;
        advanced.anticipation_reversal_pct +=
            tr.anticipation_reversal_pct * tr.reversal_count as f32;
        advanced.reversal_reaction_latency_ms_avg +=
            tr.reversal_reaction_latency_ms_avg * tr.reactive_count as f32;
        advanced.steady_tracking_sec += tr.steady_tracking_sec;
        advanced.unprompted_reversal_count += tr.unprompted_reversal_count;
        advanced.unprompted_reversal_off_target_ms += tr.unprompted_reversal_off_target_ms;
        advanced.steady_center_crossings += tr.steady_center_crossings;
        if tr.directional_reacquisition_count > 0 {
            advanced.directional_reacquisition_count += tr.directional_reacquisition_count;
            advanced.recovery_overshoot_count += tr.recovery_overshoot_count;
        }
        if tr.cross_track_observed_sec > 0.0 {
            let sw = f64::from(tr.cross_track_observed_sec);
            tr_cross_sq_sum += f64::from(tr.cross_track_rmse_r).powi(2) * sw;
            tr_cross_w_sum += sw;
        }
        tr_rmse_sq += (tr.steady_state_rmse_deg as f64).powi(2) * w;
        tr_tot += tr.time_on_target_pct as f64 * w;
        if tr.max_on_target_streak_ms > tr_max_streak_ms {
            tr_max_streak_ms = tr.max_on_target_streak_ms;
        }
        if has_tracking_gain(tr) {
            tr_gain_w += w;
            tr_gain += tr.velocity_gain_mean as f64 * w;
        }
        if let Some([p25, p75]) = tr.velocity_gain_p25_p75 {
            tr_p_cnt += w;
            tr_p25 += p25 as f64 * w;
            tr_p75 += p75 as f64 * w;
        }
        if tr.reversal_reaction_latency_ms_avg > 0.0 {
            tr_lat_w += w;
            tr_lat += tr.reversal_reaction_latency_ms_avg as f64 * w;
        }
        if let Some(ref d8) = tr.directional_8way {
            d8_list.push(d8);
        }
    }

    advanced.core_tracking_pct /= advanced.observed_ms.max(1.0);
    advanced.edge_tracking_pct /= advanced.observed_ms.max(1.0);
    advanced.leading_exit_pct /= advanced.exit_count.max(1) as f32;
    advanced.lagging_exit_pct /= advanced.exit_count.max(1) as f32;
    advanced.avg_reacquisition_ms /= advanced.reacquisition_count.max(1) as f32;
    advanced.anticipation_reversal_pct /= advanced.reversal_count.max(1) as f32;
    advanced.cross_track_observed_sec = tr_cross_w_sum as f32;
    advanced.cross_track_rmse_r = if tr_cross_w_sum > 0.0 {
        (tr_cross_sq_sum / tr_cross_w_sum).sqrt() as f32
    } else {
        0.0
    };
    let tracking_analysis = if tr_w_sum > 0.0 {
        let directional_8way = if !d8_list.is_empty() {
            Some(TrackingDirectional8Way {
                e: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.e).collect::<Vec<_>>()),
                ne: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.ne).collect::<Vec<_>>()),
                n: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.n).collect::<Vec<_>>()),
                nw: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.nw).collect::<Vec<_>>()),
                w: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.w).collect::<Vec<_>>()),
                sw: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.sw).collect::<Vec<_>>()),
                s: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.s).collect::<Vec<_>>()),
                se: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.se).collect::<Vec<_>>()),
            })
        } else {
            None
        };
        TrackingAnalysis {
            applicable: true,
            velocity_gain_mean: if tr_gain_w > 0.0 {
                (tr_gain / tr_gain_w) as f32
            } else {
                0.0
            },
            velocity_gain_p25_p75: if tr_p_cnt > 0.0 {
                Some([(tr_p25 / tr_p_cnt) as f32, (tr_p75 / tr_p_cnt) as f32])
            } else {
                None
            },
            // 有效折返次数才是分母。新档只有观测时长、没有折返时，仍保留旧档实测值。
            reversal_reaction_latency_ms_avg: if advanced.reactive_count > 0 {
                advanced.reversal_reaction_latency_ms_avg / advanced.reactive_count as f32
            } else if tr_lat_w > 0.0 {
                (tr_lat / tr_lat_w) as f32
            } else {
                0.0
            },
            steady_state_rmse_deg: (tr_rmse_sq / tr_w_sum).sqrt() as f32,
            time_on_target_pct: if reports
                .iter()
                .filter(|r| r.tracking_analysis.applicable)
                .all(|r| r.tracking_analysis.observed_ms > 0.0)
            {
                advanced.core_tracking_pct + advanced.edge_tracking_pct
            } else {
                (tr_tot / tr_w_sum) as f32
            },
            max_on_target_streak_ms: tr_max_streak_ms,
            directional_8way,
            ..advanced
        }
    } else {
        TrackingAnalysis::default()
    };

    // 7. 平滑度、准心移速、点击牵拉与转火效率合并
    let mut sm_w = 0.0_f64;
    let mut ldlj_sum = 0.0_f64;
    let mut cv_sum = 0.0_f64;
    let mut tremor_sum = 0.0_f64;
    let mut vel_w = 0.0_f64;
    let mut avg_vel_sum = 0.0_f64;
    let mut max_vel_peak = 0.0_f32;
    let mut drift_w = 0.0_f64;
    let mut drift_sum = 0.0_f64;
    let mut tension_misses_sum = 0_u32;
    let mut dir_counts: BTreeMap<String, usize> = BTreeMap::new();

    let mut sw_eff_w = 0.0_f64;
    let mut sw_eff = 0.0_f64;
    let mut sw_nn_w = 0.0_f64;
    let mut sw_nn = 0.0_f64;
    let mut sw_over_w = 0.0_f64;
    let mut sw_over = 0.0_f64;

    for r in &reports {
        let w = r.session_meta.duration_sec.max(1.0);
        if has_smoothness_metrics(r) {
            let sm = &r.smoothness_and_mechanics;
            sm_w += w;
            ldlj_sum += sm.log_dimensionless_jerk_avg as f64 * w;
            cv_sum += sm.velocity_cv_steady as f64 * w;
            tremor_sum += sm.high_freq_tremor_8_25hz_power_ratio as f64 * w;
        }
        if let Some((avg_spd, max_spd)) = resolve_crosshair_angular_speed_deg_s(r, None) {
            vel_w += w;
            avg_vel_sum += avg_spd as f64 * w;
            if max_spd > max_vel_peak {
                max_vel_peak = max_spd;
            }
        }
        let cd = &r.smoothness_and_mechanics.click_disturbance;
        // 与逐发事件拼接保持相同样本集，真实零漂移也参与平均。
        if !is_beam_agg
            && has_shot_events(r)
            && !is_backfill_coordinate_system(&r.accuracy_heatmap.coordinate_system)
        {
            let dw = r.shot_events.len() as f64;
            drift_w += dw;
            drift_sum += cd.avg_pre_click_12ms_drift_norm as f64 * dw;
            tension_misses_sum =
                tension_misses_sum.saturating_add(cd.click_tension_induced_misses_count);
        }
        let d_trimmed = cd.dominant_pull_direction.trim();
        if !d_trimmed.is_empty() && d_trimmed != "NONE" {
            *dir_counts.entry(d_trimmed.to_string()).or_insert(0) += 1;
        }

        let sw = &r.target_switching;
        let kw = r.overall_summary.kills_total.max(1) as f64;
        if sw.avg_path_efficiency_ratio > 0.0 {
            sw_eff_w += kw;
            sw_eff += sw.avg_path_efficiency_ratio as f64 * kw;
        }
        if sw.nearest_neighbor_selection_optimality_pct > 0.0 {
            sw_nn_w += kw;
            sw_nn += sw.nearest_neighbor_selection_optimality_pct as f64 * kw;
        }
        if sw.avg_overkill_stop_delay_ms > 0.0 {
            sw_over_w += kw;
            sw_over += sw.avg_overkill_stop_delay_ms as f64 * kw;
        }
    }

    let dominant_pull_direction = dir_counts
        .into_iter()
        .max_by_key(|(_, c)| *c)
        .map(|(k, _)| k)
        .unwrap_or_default();

    let smoothness_and_mechanics = SmoothnessAndMechanics {
        log_dimensionless_jerk_avg: if sm_w > 0.0 {
            (ldlj_sum / sm_w) as f32
        } else {
            0.0
        },
        velocity_cv_steady: if sm_w > 0.0 {
            (cv_sum / sm_w) as f32
        } else {
            0.0
        },
        high_freq_tremor_8_25hz_power_ratio: if sm_w > 0.0 {
            (tremor_sum / sm_w) as f32
        } else {
            0.0
        },
        click_disturbance: if is_beam_agg {
            ClickDisturbance::default()
        } else {
            ClickDisturbance {
                avg_pre_click_12ms_drift_norm: if drift_w > 0.0 {
                    (drift_sum / drift_w) as f32
                } else {
                    0.0
                },
                click_tension_induced_misses_count: tension_misses_sum,
                dominant_pull_direction,
            }
        },
        avg_angular_velocity_deg_s: if vel_w > 0.0 {
            (avg_vel_sum / vel_w) as f32
        } else {
            0.0
        },
        max_angular_velocity_deg_s: max_vel_peak,
    };

    let target_switching = TargetSwitching {
        avg_path_efficiency_ratio: if sw_eff_w > 0.0 {
            (sw_eff / sw_eff_w) as f32
        } else {
            0.0
        },
        avg_overkill_stop_delay_ms: if sw_over_w > 0.0 {
            (sw_over / sw_over_w) as f32
        } else {
            0.0
        },
        nearest_neighbor_selection_optimality_pct: if sw_nn_w > 0.0 {
            (sw_nn / sw_nn_w) as f32
        } else {
            0.0
        },
    };

    // 8. 无开火窗不参与疲劳统计。按等长窗口的原始序号对齐，不能用压缩后的数组下标。
    let mut windows = BTreeMap::<usize, Vec<&FatigueSegment>>::new();
    for r in &reports {
        for (i, seg) in r.intra_run_fatigue_segments.iter().enumerate() {
            let [start, end] = seg.window_sec;
            let index = if end > start {
                (start / (end - start)).round() as usize
            } else {
                i // 旧档没有有效的窗口边界
            };
            windows.entry(index).or_default().push(seg);
        }
    }
    let mut intra_run_fatigue_segments = Vec::with_capacity(windows.len());
    for group in windows.values() {
        let n = group.len() as f64;
        let mean =
            |value: fn(&FatigueSegment) -> f64| group.iter().map(|s| value(s)).sum::<f64>() / n;
        let mut ttk_sum = 0.0_f64;
        let mut ttk_count = 0;
        for s in group {
            if s.avg_ttk_ms > 0.0 {
                ttk_sum += s.avg_ttk_ms as f64;
                ttk_count += 1;
            }
        }
        intra_run_fatigue_segments.push(FatigueSegment {
            window_sec: [mean(|s| s.window_sec[0]), mean(|s| s.window_sec[1])],
            acc_pct: mean(|s| s.acc_pct as f64) as f32,
            avg_ttk_ms: (ttk_sum / ttk_count.max(1) as f64) as f32,
            ldlj: mean(|s| s.ldlj as f64) as f32,
            ttfm_ms: mean(|s| s.ttfm_ms as f64) as f32,
        });
    }

    let report = AiCoachSessionReport {
        schema_version: last.schema_version.clone(),
        session_meta: SessionMeta {
            scenario_name,
            scenario_hash: last.session_meta.scenario_hash.clone(),
            timestamp_utc: last.session_meta.timestamp_utc.clone(),
            duration_sec: total_duration,
            scenario_budget_sec: 0.0,
            sampling_rate_hz: (sr_sum / run_count as f64) as f32,
            raw_input_rate_hz: (raw_sr_sum / run_count as f64) as f32,
            fov_horizontal: (fov_sum / run_count as f64) as f32,
            integrity_check: IntegrityCheck {
                incomplete_frame_data: false,
                perf_file_matched: perf_matched_any,
                official_shots_fired: off_fired_sum,
                telemetry_shots_fired: tel_fired_sum,
                official_shots_hit: off_hit_sum,
                telemetry_shots_hit: tel_hit_sum,
                official_score: avg_score,
                opening_baseline_compensated_fired: comp_fired_sum,
                opening_baseline_compensated_hit: comp_hit_sum,
                duration_unverified: false,
                ..Default::default()
            },
            sensitivity: last.session_meta.sensitivity.clone(),
        },
        overall_summary: OverallSummary {
            accuracy_pct: agg_accuracy_pct,
            kills_total: kills_sum,
            avg_ttk_ms,
            median_ttk_ms,
            p90_ttk_ms,
        },
        accuracy_heatmap,
        flick_kinetics,
        reaction_time_funnel_ms,
        tracking_analysis,
        smoothness_and_mechanics,
        target_switching,
        directional_anisotropy_8way,
        intra_run_fatigue_segments,
        shot_events,
        is_beam_tracking_session: is_beam_agg,
        // 回填局参与官方对账，但不拼接其零坐标事件，汇总后的两个计数不能重跑单局启发式。
        beam_mode_resolved: true,
        // 聚合视图由多局合成，不对应任何单局回放侧车
        replay_file: None,
    };

    Some(AggregatedSessionView {
        report,
        run_count,
        valid_3d_runs,
        scored_runs: score_cnt,
        excluded_incompatible_runs,
        accuracy_hits,
        accuracy_shots,
        date_start,
        date_end,
        best_score,
        min_score,
    })
}

/// 从磁盘批量读取同练习项目对局并聚合为 [`AggregatedSessionView`]
///
/// 旧存档（`v1.2.2` 及更早）磁盘 JSON 上的 `tracking_analysis.max_on_target_streak_ms`
/// 与角速度字段均为 0，单局视图靠 `.replay.json` 侧车实时补算；聚合视图若不做同样补算，
/// KPI「最长不脱靶时间」会在切到 1D / 7D / 全部时间后突然变成 `—`。
/// 因此这里在聚合前先按侧车补齐，保证当前视图与聚合视图口径一致。
pub(crate) fn load_and_aggregate_same_scenario(
    entries: &[&SessionSummaryEntry],
    scenario_name: &str,
    backfilled: &mut Vec<(PathBuf, f32)>,
) -> Option<AggregatedSessionView> {
    let mut reports = Vec::with_capacity(entries.len());
    for entry in entries {
        if let Ok(raw) = fs::read_to_string(&entry.path) {
            if let Ok(mut report) = serde_json::from_str::<AiCoachSessionReport>(&raw) {
                // 历史摘要已缓存的值可直接回填，省去读侧车
                if report.tracking_analysis.max_on_target_streak_ms <= 0.0
                    && entry.max_on_target_streak_ms > 0.0
                {
                    report.tracking_analysis.max_on_target_streak_ms =
                        entry.max_on_target_streak_ms;
                }
                let need_vel =
                    report.smoothness_and_mechanics.avg_angular_velocity_deg_s <= 0.05;
                let need_streak = report.tracking_analysis.applicable
                    && report.tracking_analysis.max_on_target_streak_ms <= 0.0;
                if need_vel || need_streak {
                    let (replay_opt, _) =
                        crate::gui::app::load_replay_sidecar(&entry.path, &report, UiLang::Zh);
                    if need_vel {
                        if let Some((avg_spd, max_spd)) =
                            resolve_crosshair_angular_speed_deg_s(&report, replay_opt.as_ref())
                        {
                            report.smoothness_and_mechanics.avg_angular_velocity_deg_s = avg_spd;
                            report.smoothness_and_mechanics.max_angular_velocity_deg_s = max_spd;
                        }
                    }
                    if need_streak {
                        if let Some(streak_ms) =
                            resolve_max_on_target_streak_ms(&report, replay_opt.as_ref())
                        {
                            report.tracking_analysis.max_on_target_streak_ms = streak_ms;
                            // 侧车回填结果同时登记，调用方可写回 `sessions` 内存缓存：
                            // 既避免在 1D/7D/30D/AllTime 之间切换时反复读盘解析同一份侧车，
                            // 也让左侧历史列表与「历史进化」折线图立刻拿到该峰值。
                            backfilled.push((entry.path.clone(), streak_ms));
                        }
                    }
                }
                reports.push(report);
            }
        }
    }
    aggregate_same_scenario_reports(&reports, scenario_name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 旧存档场景名回填：Tile / Cube / Box 必须识别为方块，SmoothBot 识别为胶囊，
    /// 1wall 系列是 Spheroid 靶，不得识别为方块；未知场景返回 None。
    #[test]
    fn test_infer_collider_kind_from_scenario_name() {
        assert_eq!(
            infer_collider_kind_from_scenario_name("Tile Frenzy"),
            Some(replay_collider_kind::BOX)
        );
        assert_eq!(
            infer_collider_kind_from_scenario_name("1wall 6targets small"),
            None,
            "1wall 系列是 Spheroid 靶，不是方块靶"
        );
        assert_eq!(
            infer_collider_kind_from_scenario_name("SmoothBot Voltaic Easy"),
            Some(replay_collider_kind::CAPSULE)
        );
        assert_eq!(infer_collider_kind_from_scenario_name("Air Tracking"), None);

        // 旧版 Tile 存档没有形状元数据（aspect = 0），按场景名回填 Box。
        let mut report = AiCoachSessionReport::default();
        report.session_meta.scenario_name = "Tile Frenzy".to_string();
        assert_eq!(resolve_report_collider_kind(&report), replay_collider_kind::BOX);

        // 新版报告已带 aspect，即使场景名是 Tile，也必须采信实测的 Sphere(0)；
        // 这是区分“实测球体”与“旧存档缺省 0”的关键。
        report.accuracy_heatmap.primary_collider_kind = replay_collider_kind::SPHERE;
        report.accuracy_heatmap.primary_target_aspect = 1.0;
        assert_eq!(
            resolve_report_collider_kind(&report),
            replay_collider_kind::SPHERE,
            "新版实测 Sphere 不能被场景名启发式覆盖"
        );

        // 实测明确为 Capsule / Box 时优先返回实测值。
        report.accuracy_heatmap.primary_collider_kind = replay_collider_kind::CAPSULE;
        assert_eq!(
            resolve_report_collider_kind(&report),
            replay_collider_kind::CAPSULE,
            "实测字段必须优先于场景名启发式"
        );

        // 旧版 1wall 存档缺省 kind=0 / aspect=0，不得被启发式升级成方块靶。
        let mut old_1wall = AiCoachSessionReport::default();
        old_1wall.session_meta.scenario_name = "1wall 6targets small".to_string();
        assert_eq!(
            resolve_report_collider_kind(&old_1wall),
            replay_collider_kind::SPHERE,
            "旧版 1wall 侧车应保持 Sphere 兜底"
        );
    }

    fn shape_report(kind: u8, aspect: f32) -> AiCoachSessionReport {
        let mut report = AiCoachSessionReport::default();
        report.session_meta.scenario_name = "Test Scenario".to_string();
        report.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();
        report.accuracy_heatmap.primary_collider_kind = kind;
        report.accuracy_heatmap.primary_target_aspect = aspect;
        report
    }

    #[test]
    fn test_aggregate_preserves_primary_collider_shape_and_aspect() {
        let reports = vec![
            shape_report(replay_collider_kind::CAPSULE, 2.0),
            shape_report(replay_collider_kind::CAPSULE, 2.2),
            shape_report(replay_collider_kind::BOX, 1.0),
        ];
        let agg = aggregate_same_scenario_reports(&reports, "Test Scenario")
            .expect("三局同场景应可聚合");
        assert_eq!(
            agg.report.accuracy_heatmap.primary_collider_kind,
            replay_collider_kind::CAPSULE,
            "2 局胶囊 + 1 局方块应取胶囊众数"
        );
        assert!(
            (agg.report.accuracy_heatmap.primary_target_aspect - 1.7333).abs() < 1e-3,
            "聚合纵横比应为三局有效值的平均"
        );
    }

    #[test]
    fn test_resolve_legacy_capsule_aspect_self_heal() {
        let old_air = shape_report(replay_collider_kind::CAPSULE, 0.176);
        assert!(
            (resolve_report_target_aspect(&old_air) - 1.176).abs() < 1e-4,
            "R85/H15 的 0.176 应还原为 1+H/R=1.176"
        );
        let valid_air = shape_report(replay_collider_kind::CAPSULE, 1.176);
        assert!((resolve_report_target_aspect(&valid_air) - 1.176).abs() < 1e-4);
        let missing = shape_report(replay_collider_kind::CAPSULE, 0.0);
        assert!((resolve_report_target_aspect(&missing) - 1.85).abs() < 1e-4);
        let sphere = shape_report(replay_collider_kind::SPHERE, 0.0);
        assert!((resolve_report_target_aspect(&sphere) - 1.0).abs() < 1e-4);
    }

    #[test]
    fn test_repair_legacy_capsule_catalog_keeps_other_shapes() {
        let mut catalog = vec![
            ReplayTargetMeta {
                target_uid: 1,
                collider_kind: replay_collider_kind::BOX,
                radius_cm: 100.0,
                half_height_cm: 100.0,
                anchor_pos_cm: [0; 3],
            },
            ReplayTargetMeta {
                target_uid: 2,
                collider_kind: replay_collider_kind::CAPSULE,
                radius_cm: 85.0,
                half_height_cm: 15.0,
                anchor_pos_cm: [0; 3],
            },
        ];
        let repaired = repair_legacy_capsule_meta(&mut catalog);
        assert_eq!(repaired, 1);
        assert!((catalog[1].half_height_cm - 100.0).abs() < 1e-4,
            "R85/H15 应还原为 R*(1+15/85)=100cm");
        assert_eq!(catalog[0].half_height_cm, 100.0, "Box 几何不得被误改");
    }

    #[test]
    fn test_trim_legacy_replay_pre_roll_shifts_window_and_events() {
        use crate::types::{ReplayCombatEvent, ReplayFrameTuple};
        let mut data = SessionReplayData {
            duration_ms: 30_000,
            cam_origin_cm: [0; 3],
            cam_keys: vec![(0, [0, 0, 0]), (20_000, [0, 0, 369])],
            frames: (0..30)
                .map(|_| ReplayFrameTuple(1000, 0, 9000, 1, vec![1], vec![]))
                .collect(),
            events: vec![ReplayCombatEvent {
                t_offset_ms: 25_000,
                event_kind: 2,
                target_uid: 1,
                plane_du_mm: 0,
                plane_dv_mm: 0,
                pitch_centi_deg: 0,
                yaw_centi_deg: 0,
            }],
            session_start_utc_ms: 1_000,
            ..Default::default()
        };
        let prefix = trim_legacy_replay_pre_roll(100.0, &mut data).expect("应裁剪 20s 前缀");
        assert_eq!(prefix, 20_000);
        assert_eq!(data.duration_ms, 10_000);
        assert_eq!(data.events[0].t_offset_ms, 5_000);
        assert_eq!(data.cam_origin_cm, [0, 0, 369]);
        assert_eq!(data.cam_keys.first(), Some(&(0, [0, 0, 369])));
        assert_eq!(data.session_start_utc_ms, 21_000);
        // 报告时长 60s 且侧车 60s 时不得误裁
        let mut normal = SessionReplayData {
            duration_ms: 60_000,
            cam_keys: vec![(0, [0, 0, 100]), (10_000, [0, 0, 100])],
            ..Default::default()
        };
        assert!(trim_legacy_replay_pre_roll(60.0, &mut normal).is_none());
    }

    #[test]
    fn test_aggregate_legacy_tile_falls_back_to_box() {
        let mut old_tile = AiCoachSessionReport::default();
        old_tile.session_meta.scenario_name = "Tile Frenzy".to_string();
        old_tile.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();
        let agg = aggregate_same_scenario_reports(&[old_tile], "Tile Frenzy")
            .expect("单局旧存档应可聚合");
        assert_eq!(
            agg.report.accuracy_heatmap.primary_collider_kind,
            replay_collider_kind::BOX,
            "旧版 Tile 聚合必须按场景名回填 Box"
        );
        assert_eq!(agg.report.accuracy_heatmap.primary_target_aspect, 0.0);
    }

    #[test]
    fn test_resolve_crosshair_angular_speed_three_tiers() {
        use crate::gui::replay_math::ReplaySequence;
        use crate::types::ReplayFrameTuple;

        // Tier 1: 原生解算字段直接命中
        let mut r1 = AiCoachSessionReport::default();
        r1.smoothness_and_mechanics.avg_angular_velocity_deg_s = 135.4;
        r1.smoothness_and_mechanics.max_angular_velocity_deg_s = 682.0;
        let (avg1, max1) =
            resolve_crosshair_angular_speed_deg_s(&r1, None).expect("Tier 1 原生字段应命中");
        assert!((avg1 - 135.4).abs() < 1e-3);
        assert!((max1 - 682.0).abs() < 1e-3);

        // Tier 2: 旧版 JSON 字段为 0，由 125Hz 回放侧车精确积分还原
        let r2 = AiCoachSessionReport::default();
        let replay_data = SessionReplayData {
            duration_ms: 20,
            frames: vec![
                ReplayFrameTuple(0, 0, 0, 1, vec![1], vec![]),
                ReplayFrameTuple(10, 0, 100, 1, vec![], vec![]), // 10ms 内 Yaw +1.0° => 100 °/s
                ReplayFrameTuple(10, 0, 400, 1, vec![], vec![]), // 10ms 内 Yaw +3.0° => 300 °/s
            ],
            ..Default::default()
        };
        let seq = ReplaySequence::build(&replay_data);
        let (avg2, max2) = resolve_crosshair_angular_speed_deg_s(&r2, Some(&seq))
            .expect("Tier 2 回放侧车积分应命中");
        assert!((avg2 - 200.0).abs() < 1.0, "20ms 内累计 4° 均值应为 200°/s，实际 {avg2}");
        assert!((max2 - 300.0).abs() < 1.0, "峰值应为 300°/s，实际 {max2}");

        // Tier 3: 无侧车旧版点击报告按 flick_kinetics / 8 方向峰值回退
        let mut r3 = AiCoachSessionReport::default();
        r3.session_meta.duration_sec = 60.0;
        r3.flick_kinetics.avg_peak_angular_velocity_deg_s = 420.0;
        r3.directional_anisotropy_8way.e.avg_peak_vel = 510.0;
        let (avg3, max3) =
            resolve_crosshair_angular_speed_deg_s(&r3, None).expect("Tier 3 点击回退应命中");
        assert!(avg3 > 100.0 && max3 >= 510.0);
    }

    #[test]
    fn test_find_same_scenario_pb_entry_selects_highest_score_and_tiebreaks() {
        let mk = |file: &str, scen: &str, score: f32, acc: f32, ttk: f32, epoch: u64, synth: bool| {
            SessionSummaryEntry {
                path: PathBuf::from(file),
                file_name: file.to_string(),
                scenario_name: scen.to_string(),
                scenario_hash: String::new(),
                timestamp_utc: String::new(),
                epoch_ms: epoch,
                date_label: "2026-11-30 12:00".to_string(),
                date_day: "2026-11-30".to_string(),
                category: ScenarioCategory::Static,
                coordinate_system: "view_aligned_target_plane_normalized_uv".to_string(),
                is_backfill: false,
                is_synthetic: synth,
                is_empty_run: false,
                is_incomplete: false,
                had_pause: false,
                score_known: true,
                official_score: score,
                accuracy_pct: acc,
                kills_total: 100,
                avg_ttk_ms: ttk,
                on_target_initial_pct: 50.0,
                overshoot_pct: 20.0,
                ldlj: -5.0,
                path_eff_pct: 85.0,
                max_on_target_streak_ms: 0.0,
                sector_settings: None,
                modified_epoch_secs: 0,
                duration_sec: 60.0,
                cm_per_360: None,
            }
        };
        let sessions = vec![
            mk("a.json", "1wall 6targets small", 1210.0, 91.0, 480.0, 100, false),
            mk("b.json", "1wall 6targets small (Live Capture)", 1340.0, 92.0, 450.0, 200, false),
            mk("c.json", "1wall 6targets small", 1340.0, 94.5, 440.0, 150, false),
            mk("synth.json", "1wall 6targets small", 9999.0, 100.0, 100.0, 300, true),
            mk("other.json", "SmoothBot", 5000.0, 99.0, 0.0, 400, false),
        ];
        let pb = find_same_scenario_pb_entry(&sessions, "1wall 6targets small")
            .expect("应找到同项目 PB");
        assert_eq!(pb.file_name, "c.json", "应排除合成局与异项目，并在同分 1340 时选高命中率 c.json");
        let mut unknown = mk("unknown.json", "Pasu", 0., 100., 200., 20, false);
        unknown.score_known = false;
        let mut interrupted = mk("partial.json", "Pasu", 99., 90., 300., 30, false);
        interrupted.is_incomplete = true;
        let real = mk("valid.json", "Pasu", -2., 50., 400., 10, false);
        assert!(find_same_scenario_pb_entry(&[unknown.clone(), interrupted.clone()], "Pasu").is_none());
        assert_eq!(find_same_scenario_pb_entry(&[unknown, interrupted, real], "Pasu").unwrap().file_name, "valid.json");

    }

    #[test]
    fn test_format_streak_duration_and_resolve_max_on_target_streak() {
        assert_eq!(format_streak_duration(0.0), "—");
        assert_eq!(format_streak_duration(-5.0), "—");
        assert_eq!(format_streak_duration(680.4), "680 ms");
        assert_eq!(format_streak_duration(1000.0), "1.00 s");
        assert_eq!(format_streak_duration(4326.0), "4.33 s");

        // Tier 1：主报告字段直接存在时优先返回
        let mut rep = AiCoachSessionReport::default();
        rep.tracking_analysis.applicable = true;
        rep.tracking_analysis.max_on_target_streak_ms = 2450.0;
        assert_eq!(resolve_max_on_target_streak_ms(&rep, None), Some(2450.0));

        // Tier 2：旧存档字段为 0 时从 125Hz 回放侧车兜底还原
        rep.tracking_analysis.max_on_target_streak_ms = 0.0;
        assert_eq!(resolve_max_on_target_streak_ms(&rep, None), None);

        use crate::gui::replay_math::{ReplaySequence, ResolvedFrame};
        // 相机在原点朝 +X（pitch=0, yaw=0），球体在 (1000, 0, 0) 半径 50 cm：
        // yaw=0° 在靶；yaw=10° 偏出约 176 cm (>50 cm) 脱靶。
        let frames: Vec<ResolvedFrame> = (0..10)
            .map(|i| {
                let yaw = if i == 3 { 10.0 } else { 0.0 };
                ResolvedFrame {
                    t_ms: i as f32 * 8.0,
                    cam_pos: [0.0, 0.0, 0.0],
                    pitch_deg: 0.0,
                    yaw_deg: yaw,
                    primary_uid: 1,
                    targets: vec![(1, [1000.0, 0.0, 0.0])],
                }
            })
            .collect();
        let seq = ReplaySequence {
            scenario_name: "SmoothBot".to_string(),
            duration_ms: 80,
            base_interval_ms: 8,
            frames,
            cam_keys: vec![(0, [0.0, 0.0, 0.0])],
            catalog: vec![ReplayTargetMeta {
                target_uid: 1,
                collider_kind: replay_collider_kind::SPHERE,
                radius_cm: 50.0,
                half_height_cm: 50.0,
                anchor_pos_cm: [1000, 0, 0],
            }],
            events: Vec::new(),
            is_truncated_window: false,
            map_boxes: Vec::new(),
            room_bounds: None,
            ..Default::default()
        };
        // 帧 0..=2 (24ms) 与帧 4..=9 (48ms)，最长应为 48ms
        let resolved = resolve_max_on_target_streak_ms(&rep, Some(&seq))
            .expect("回放兜底应还原最长连续在靶时长");
        assert!((resolved - 48.0).abs() < 1e-3, "期望 48ms，实际 {}", resolved);
    }

    #[test]
    fn test_local_time_formatting_matches_system_clock() {
        let ts = "2026-11-30T14:35:14Z";
        let ms = parse_timestamp_utc_to_epoch_ms(ts).expect("应解析 ISO-8601 UTC");
        assert_eq!(format_timestamp_short(ts), format_epoch_ms_short_local(ms));
        assert_eq!(
            extract_date_day(&format_epoch_ms_short_local(ms)),
            format_epoch_ms_date_local(ms)
        );

        #[cfg(windows)]
        {
            let now_ms = SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let mut st = WinSystemTime::default();
            // SAFETY: 传入栈上可写结构体指针读取系统本地时钟。
            unsafe { GetLocalTime(&mut st) };
            let os_local = format!(
                "{:04}-{:02}-{:02} {:02}:{:02}",
                st.year, st.month, st.day, st.hour, st.minute
            );
            let ours = format_epoch_ms_short_local(now_ms);
            // 允许分钟进位临界点 ±60s 差值
            let ours_next = format_epoch_ms_short_local(now_ms + 60_000);
            let ours_prev = format_epoch_ms_short_local(now_ms.saturating_sub(60_000));
            assert!(
                ours == os_local || ours_next == os_local || ours_prev == os_local,
                "本机时区转换 {ours} 应与 Windows GetLocalTime ({os_local}) 一致"
            );
        }
    }
}

#[cfg(test)]
mod advanced_aggregation_tests {
    use super::*;
    use crate::types::{FovZoneCell, MissTimingBreakdown};

    fn report(shots: u32, early: u32, delay: f32) -> AiCoachSessionReport {
        let mut r = AiCoachSessionReport::default();
        r.accuracy_heatmap.coordinate_system = "view_aligned_target_plane_normalized_uv".into();
        r.flick_kinetics.total_flicks_analyzed = shots;
        r.flick_kinetics.miss_timing_breakdown = MissTimingBreakdown {
            total_misses_analyzed: shots,
            early_click_pct: 100.0 * early as f32 / shots as f32,
            late_click_pct: 100.0 * (shots - early) as f32 / shots as f32,
            avg_early_lead_ms: delay,
            ..Default::default()
        };
        r.accuracy_heatmap.fov_zone_grid = crate::analytics::heatmap::build_fov_grid(
            [(
                7,
                FovZoneCell {
                    shots,
                    hits: early,
                    avg_ttfm_ms: delay,
                    ..Default::default()
                },
            )],
            false,
        );
        r
    }

    #[test]
    fn aggregate_keeps_the_latest_comparable_rules_and_reports_exclusions() {
        let mut current = report(10, 5, 20.);
        current.session_meta.scenario_hash = "v2".into();
        current.session_meta.integrity_check.perf_file_matched = true;
        current.session_meta.integrity_check.official_score = 0.;
        let mut other_rule = current.clone();
        other_rule.session_meta.scenario_hash = "v1".into();
        other_rule.session_meta.integrity_check.official_score = 100.;
        let mut other_mode = current.clone();
        other_mode.is_beam_tracking_session = true;
        let agg = aggregate_same_scenario_reports(&[other_rule, other_mode, current], "test").unwrap();
        assert_eq!((agg.run_count, agg.excluded_incompatible_runs, agg.scored_runs), (1, 2, 1));
        assert_eq!(agg.best_score, 0.);
        assert_eq!(agg.report.session_meta.integrity_check.official_score, 0.);
    }

    #[test]
    fn legacy_geometry_must_not_pool_measured_click_counters_into_a_beam() {
        let mut beam = report(10, 2, 5.0);
        beam.is_beam_tracking_session = true;
        beam.session_meta.integrity_check.official_shots_fired = 20;
        beam.session_meta.integrity_check.official_shots_hit = 5;
        beam.session_meta.integrity_check.telemetry_shots_fired = 20;
        beam.session_meta.integrity_check.telemetry_shots_hit = 5;
        assert!(!beam.session_meta.integrity_check.incomplete_frames());
        let mut clicks = beam.clone();
        clicks.is_beam_tracking_session = false;
        clicks.tracking_analysis.applicable = true;
        clicks.tracking_analysis.directional_8way = Some(Default::default());
        let agg = aggregate_same_scenario_reports(&[clicks, beam], "same").unwrap();
        assert_eq!((agg.run_count, agg.excluded_incompatible_runs), (1, 1));
        assert_eq!((agg.accuracy_hits, agg.accuracy_shots), (5, 20));
        assert!(agg.report.is_beam_tracking_session);
    }

    #[test]
    fn aggregation_uses_the_denominator_for_each_measurement() {
        let agg =
            aggregate_same_scenario_reports(&[report(10, 5, 20.0), report(30, 3, 60.0)], "test")
                .unwrap()
                .report;
        let b = &agg.flick_kinetics.miss_timing_breakdown;
        assert_eq!(b.total_misses_analyzed, 40);
        assert_eq!(b.early_click_pct, 20.0);
        assert_eq!(b.avg_early_lead_ms, 35.0);
        let grid = agg.accuracy_heatmap.fov_zone_grid.unwrap();
        assert_eq!(grid.cells[7].acc_pct, 20.0);
        assert_eq!(grid.center_ttfm_ms, 50.0);
    }

    #[test]
    fn overshoot_and_reaction_use_different_samples() {
        let mut a = report(10, 0, 0.0);
        let mut b = report(100, 0, 0.0);
        a.flick_kinetics
            .initial_landing_classification_pct
            .overshoot = 100.0;
        a.flick_kinetics.avg_overshoot_magnitude_deg = 4.0;
        b.flick_kinetics
            .initial_landing_classification_pct
            .undershoot = 50.0;
        b.flick_kinetics.avg_undershoot_magnitude_deg = 2.0;
        for (r, ms) in [(&mut a, 200.0), (&mut b, 400.0)] {
            r.shot_events = vec![
                crate::types::ShotEventRecord {
                    ttfm_ms: ms,
                    ..Default::default()
                };
                100
            ];
            r.reaction_time_funnel_ms.ttfm_visual_confirmation_avg = ms;
            r.reaction_time_funnel_ms.total_ttfs_avg = ms;
        }
        let agg = aggregate_same_scenario_reports(&[a, b], "test")
            .unwrap()
            .report;
        assert_eq!(agg.flick_kinetics.avg_overshoot_magnitude_deg, 4.0);
        assert_eq!(agg.flick_kinetics.avg_undershoot_magnitude_deg, 2.0);
        assert_eq!(agg.reaction_time_funnel_ms.total_ttfs_avg, 300.0);
    }

    #[test]
    fn newer_run_without_reversals_does_not_hide_legacy_latency() {
        let mut old = report(10, 0, 0.0);
        old.is_beam_tracking_session = true;
        old.tracking_analysis.applicable = true;
        old.tracking_analysis.reversal_reaction_latency_ms_avg = 157.0;
        let mut new = old.clone();
        new.tracking_analysis.observed_ms = 60_000.0;
        new.tracking_analysis.reversal_reaction_latency_ms_avg = 0.0;
        let agg = aggregate_same_scenario_reports(&[old, new], "test").unwrap();
        let t = agg.report.tracking_analysis;
        assert_eq!(t.reactive_count, 0);
        assert_eq!(t.reversal_reaction_latency_ms_avg, 157.0);
    }

    #[test]
    fn backfilled_shots_cannot_turn_click_history_into_a_beam_session() {
        let mut click = report(120, 0, 0.0);
        click.session_meta.integrity_check.official_shots_fired = 120;
        click.session_meta.integrity_check.telemetry_shots_fired = 120;
        click.tracking_analysis.applicable = true;
        click.shot_events = vec![
            crate::types::ShotEventRecord {
                ttfm_ms: 250.0,
                ..Default::default()
            };
            120
        ];
        let mut raw = click.clone();
        raw.tracking_analysis = TrackingAnalysis::default();
        raw.accuracy_heatmap.coordinate_system = "backfilled_rawinput_only_no_3d_target_pos".into();
        let agg = aggregate_same_scenario_reports(&[click, raw.clone(), raw], "test")
            .unwrap()
            .report;
        assert_eq!(agg.session_meta.integrity_check.official_shots_fired, 360);
        assert_eq!(agg.shot_events.len(), 120);
        assert!(!is_beam_batched_session(&agg));
        assert_eq!(kpi_metric_mode(&agg), KpiMetricMode::Click);

        // 磁盘单局仍遵循原协议和旧批采样判据，内部合并标识不能写入或从 JSON 注入。
        let mut json = serde_json::to_value(&agg).unwrap();
        assert!(json.get("beam_mode_resolved").is_none());
        json["beam_mode_resolved"] = true.into();
        let single: AiCoachSessionReport = serde_json::from_value(json).unwrap();
        assert!(is_beam_batched_session(&single));
        assert_eq!(kpi_metric_mode(&single), KpiMetricMode::BeamTracking);
    }

    #[test]
    fn fatigue_keeps_alignment_across_an_idle_middle_window() {
        let window = |start, acc_pct| FatigueSegment {
            window_sec: [start, start + 2.0],
            acc_pct,
            ..Default::default()
        };
        let mut a = report(10, 0, 0.0);
        let mut b = a.clone();
        a.intra_run_fatigue_segments = vec![window(0.0, 80.0), window(4.0, 0.0)];
        b.intra_run_fatigue_segments =
            vec![window(0.0, 60.0), window(2.0, 90.0), window(4.0, 80.0)];
        let agg = aggregate_same_scenario_reports(&[a, b], "test").unwrap();
        let measured: Vec<_> = agg
            .report
            .intra_run_fatigue_segments
            .iter()
            .map(|s| (s.window_sec[0], s.acc_pct))
            .collect();
        assert_eq!(measured, [(0.0, 70.0), (2.0, 90.0), (4.0, 40.0)]);
    }

    #[test]
    fn sector_gain_keeps_measured_zero_and_skips_slow_motion_without_gain() {
        let stopped = TrackingDirectionalSectorStats {
            sample_frames: 2000,
            avg_target_speed_deg_s: 6.0,
            lag_pct: 100.0,
            ..Default::default()
        };
        let matched = TrackingDirectionalSectorStats {
            velocity_gain_mean: 1.0,
            lag_pct: 0.0,
            ..stopped
        };
        let slow = TrackingDirectionalSectorStats {
            avg_target_speed_deg_s: 4.0,
            lag_pct: 0.0,
            ..stopped
        };
        let agg = aggregate_tracking_sector(&[&stopped, &matched, &slow]);
        assert_eq!((agg.velocity_gain_mean, agg.lag_pct), (0.5, 50.0));

        let mut r = AiCoachSessionReport::default();
        r.tracking_analysis.applicable = true;
        r.tracking_analysis.directional_8way = Some(TrackingDirectional8Way {
            e: stopped,
            ..Default::default()
        });
        assert_eq!(
            resolve_crosshair_angular_speed_deg_s(&r, None),
            Some((0.0, 0.0))
        );
        r.tracking_analysis.directional_8way.as_mut().unwrap().e = slow;
        assert_eq!(resolve_crosshair_angular_speed_deg_s(&r, None), None);
    }

    #[test]
    fn missing_score_and_invalid_denominators_are_not_measurements() {
        let mut ic = crate::types::IntegrityCheck::default();
        assert_eq!(measured_score(&ic), None);
        ic.perf_file_matched = true;
        assert_eq!(measured_score(&ic), Some(0.));
        ic.official_score = -2.;
        assert_eq!(measured_score(&ic), Some(-2.));
        ic.official_score = f32::NAN;
        assert_eq!(measured_score(&ic), None);
        ic.official_shots_fired = 2; ic.official_shots_hit = 3;
        assert_eq!(hit_evidence(&ic), None);
        ic.telemetry_shots_fired = 5;
        assert_eq!(hit_evidence(&ic), Some((0, 5)));
    }

    #[test]
    fn accuracy_picks_one_source_per_run() {
        let mut a = report(100, 0, 0.0);
        a.session_meta.integrity_check = IntegrityCheck {
            perf_file_matched: true,
            official_shots_fired: 100,
            official_shots_hit: 90,
            telemetry_shots_fired: 100,
            telemetry_shots_hit: 90,
            ..Default::default()
        };
        let mut b = report(100, 0, 0.0);
        b.session_meta.integrity_check.telemetry_shots_fired = 100;
        b.session_meta.integrity_check.telemetry_shots_hit = 50;
        let agg = aggregate_same_scenario_reports(&[a, b], "test").unwrap();
        assert_eq!(agg.report.overall_summary.accuracy_pct, 70.0);
        assert_eq!((agg.accuracy_hits, agg.accuracy_shots), (140, 200));
        let ic = &agg.report.session_meta.integrity_check;
        assert_eq!((ic.official_shots_hit, ic.telemetry_shots_hit), (90, 140));
    }

    #[test]
    fn spread_includes_between_run_variation_and_separates_hit_miss_centers() {
        let mut a = report(10, 0, 0.0);
        let mut b = a.clone();
        a.accuracy_heatmap.hit_centroid.u = -0.5;
        a.shot_events = vec![
            crate::types::ShotEventRecord {
                is_hit: true,
                u_norm: -0.5,
                ..Default::default()
            };
            10
        ];
        b.accuracy_heatmap.miss_centroid.u = 1.5;
        b.accuracy_heatmap.miss_direction_rose_deg.e_0 = 100.0;
        b.shot_events = vec![
            crate::types::ShotEventRecord {
                u_norm: 1.5,
                ..Default::default()
            };
            10
        ];
        let agg = aggregate_same_scenario_reports(&[a, b], "test").unwrap();
        let hm = &agg.report.accuracy_heatmap;
        assert_eq!(hm.hit_centroid.u, -0.5);
        assert_eq!(hm.miss_centroid.u, 1.5);
        assert_eq!(hm.spread_std.u_std, 1.0);
        assert_eq!(hm.miss_direction_rose_deg.e_0, 100.0);
    }

    #[test]
    fn legacy_estimates_require_directional_evidence() {
        let mut r = AiCoachSessionReport::default();
        r.shot_events.push(crate::types::ShotEventRecord {
            flick_angle_deg: 20.0,
            direction_sector: "W".into(),
            ttfm_ms: 140.0,
            ..Default::default()
        });
        restore_fov_grid(&mut r);
        let grid = r.accuracy_heatmap.fov_zone_grid.take().unwrap();
        assert!(grid.estimated);
        assert_eq!(grid.cells[5].shots, 1);
        r.accuracy_heatmap.coordinate_system = "backfilled_rawinput_only_no_3d_target_pos".into();
        restore_fov_grid(&mut r);
        assert!(r.accuracy_heatmap.fov_zone_grid.is_none());
    }
}

#[cfg(test)]
mod audit_qa_probes {
    use super::*;

    /// QA-BUG-009：History 时间范围自定义输入框的非 ASCII 文本触发 `&s[..10]` 字节边界 panic。
    #[test]
    fn qa_bug_009_custom_date_filter_must_reject_non_ascii_without_panic() {
        assert!(parse_valid_day_str("2026-11-中").is_none());
        assert_eq!(
            filter_same_scenario_entries(
                &[],
                "Scenario",
                ScenarioTimeScope::CustomDateRange,
                0,
                "2026年11月",
                "2026-12-01",
            )
            .len(),
            0
        );
    }
}
