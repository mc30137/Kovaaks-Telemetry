//! 主应用壳层：共享采集状态、历史对局侧边栏、场景元信息栏与 7-Tab 调度（`src/gui/app.rs`）。
//!
//! 自任务包 F 起，本文件只保留 `KovaaksCoachApp` 外壳与全局布局；具体 Tab 绘制见
//! `src/gui/tabs/`，公共绘图组件见 `src/gui/widgets.rs`，历史数据解析见 `src/gui/data.rs`。

#![allow(float_literal_f32_fallback)]

use std::fs;
mod history_panels;
mod settings_ui;
mod sidebar;
#[allow(unused_imports)]
use history_panels::*;
pub(crate) use history_panels::is_single_run_incomplete;
#[allow(unused_imports)]
pub(crate) use sidebar::{category_accent_color, render_category_filter_chip, render_session_list_row};

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, Align, Align2, Color32, Layout, Margin, Pos2, Rect, RichText, Rounding, Sense, Stroke,
    Vec2,
};

use crate::collector::perf_watcher::{detect_kovaaks_game_dir, is_valid_kovaaks_game_dir};
use crate::collector::sensitivity::{
    compute_cm_per_360_with_fov, detect_kovaaks_sensitivity, format_sens_for_scale,
    from_cm_per_360_with_fov, max_cm_per_360_for_scale, normalize_sens_scale, scale_display_name,
    to_cm_per_360_with_fov, DetectedKovaaksSens, SensScale,
};
use crate::gui::coach_export::{CoachExportPage, CoachPageAction};
use crate::gui::history_shell::{
    find_latest_complete_run_for_scenario, render_history_right_drawer, render_history_top_controls,
    render_history_trend_strip, render_official_degradation_card,
    render_official_summary_header, render_scenario_popup, render_scenario_trigger,
    should_dock_right_drawer, HistoryShellAction, HistoryShellState,
};
use crate::gui::onboarding::{render_onboarding_modal, OnboardingAction, OnboardingState};
use crate::gui::official_history::{
    compute_dual_pb, merge_history_rows, HistoryRunRow, OfficialHistoryManager, RunId,
};
use crate::gui::data::{
    collect_available_dates, collect_available_scenarios_by_recency, filter_same_scenario_entries,
    format_timestamp_short, has_shot_events, has_smoothness_metrics, is_beam_batched_session,
    is_beam_tick_session, is_continuous_beam_tracking, is_legacy_beam_false_kill_sample,
    kpi_metric_mode, load_and_aggregate_same_scenario, matches_session_filters_with_scenario,
    normalize_scenario_key, opening_baseline_compensation, scan_sessions_recursive_one_level,
    ttk_sample_valid, AggregatedSessionView, KpiMetricMode, ScenarioCategory, ScenarioTimeScope,
    SessionSummaryEntry,
};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::local_insights::FocusYAxisHint;
use crate::gui::pages::{
    civil_from_days, days_in_month, format_day_key, parse_ymd_days, render_overview_page,
    render_rating_page, today_days_local, weekday_mon0, OfficialActivitySummary, OverviewUiState,
    PageNavActions, RatingUiState,
};
use crate::gui::replay_math::ReplaySequence;
use crate::gui::replay_panel::ReplayTab;
use crate::gui::sens_lab::{render_sens_lab_page, SensLabState, SensProfileSync};
use crate::gui::settings::{
    ai_coach_dir_for_save_dir, apply_accent_preset, build_steam_launch_option,
    compute_badge_clear_watermark_ms, effective_daily_goal_runs, effective_ui_font_scale,
    effective_ui_mode, format_mouse_summary, format_mousepad_summary, inspect_ai_coach_workspace,
    is_manual_zero_sens, load_app_settings, normalize_mousepad_glide, normalize_mousepad_surface,
    normalize_ui_font_scale, open_folder_in_explorer, open_folder_or_select_file,
    query_windows_autostart_enabled, query_windows_start_menu_pinned, resolve_data_save_dir,
    resolve_effective_sensitivity_meta, save_app_settings, scaffold_ai_coach_workspace,
    sessions_dir_for_save_dir, set_windows_autostart, set_windows_start_menu_shortcut,
    should_auto_open_onboarding, spawn_windows_folder_picker, sync_hardware_profile_to_ai_coach,
    windows_start_menu_programs_dir, windows_start_menu_shortcut_path, AccentPreset, AppSettings,
    AppUiMode, DEFAULT_UI_FONT_SCALE, GRIP_PRESETS, MAX_UI_FONT_SCALE, MIN_UI_FONT_SCALE,
    SETTINGS_FILE_NAME, UI_FONT_SCALE_PRESETS, UI_FONT_SCALE_STEP,
};
use crate::gui::tabs::{
    ActiveTabId, HeatmapTab, MechanicsFatigueTab, Polar8WayTab, ProgressionTab, ReactionFittsTab,
    TimelineInspectorTab,
};
use crate::gui::theme::{apply_visuals, configure_visuals_and_fonts, palette, type_scale, RichTextExt};
use crate::gui::updater::{
    current_exe_sha256, current_pkg_version_tag, effective_local_version_tag,
    open_releases_page_in_browser, valid_installed_release_tag, AppUpdater, UpdateDownload,
    UpdateStatus, RELEASES_PAGE_URL,
};
use crate::gui::widgets::{
    render_empty_state, render_error_banner, render_mini_pill,
    render_section_card, render_segmented_pill_bar, render_underline_tab_bar, show_inset,
    truncate_str, EmptyStateAction, EmptyStateContext, INSET_ROUNDING,
};
use crate::types::{AiCoachSessionReport, SensitivityMeta, SessionReplayData};

// 任务包 F 契约：`src/gui/mod.rs` 的既有公开导出路径保持为 `app::*` 不变，
// 因此对已迁移至 `data` 子模块的公开函数在此重新导出。
pub use crate::gui::data::{
    format_epoch_ms_short_utc, is_backfill_coordinate_system, is_synthetic_scenario_hash,
    is_valid_3d_coordinate_system, parse_timestamp_utc_to_epoch_ms,
};

// ============================================================================
// 对外公开状态结构体（供 src/gui/mod.rs 与 src/main.rs 调用）
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub enum CollectorStatus {
    WaitingForGame,
    IdleInMenu,
    InChallenge {
        elapsed_sec: f32,
        shots: u32,
        hits: u32,
    },
    Exporting,
}

/// 后台采集守护线程的运行期诊断信息（仅内存，不持久化，供左侧栏和设置页提示排障）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollectorDiagnostic {
    /// 目标进程存在但只读句柄被拒（常见于游戏以管理员运行或安全软件拦截）
    AttachAccessDenied { pid: u32 },
    /// 其他挂载或主模块枚举失败
    AttachFailed(String),
    /// AOB 特征扫描失败（附带具体缺失特征或 `.text` 读取失败原因）
    AobScanFailed(String),
    /// UE4 属性反射失败（附带缺失的关键类列表或未就绪原因）
    ReflectionFailed(String),
    /// 已挂载到进程且 `UWorld` 存在，但玩家相机/控制器句柄链连续读取失败（偏移失配或读取被拦截）
    ReadStalled { consecutive_failures: u32 },
    /// 未定位到含 `performances` / `stats` 的 KovaaK's 游戏数据目录
    GameDirMissing,
}

/// 无待处理窗口显示请求
pub const SHOW_REQ_NONE: u8 = 0;
/// 仅显示窗口但不抢占前台焦点（用于跟随 KovaaK's 自动启动时避免打断游戏）
pub const SHOW_REQ_NO_ACTIVATE: u8 = 1;
/// 显示并前置激活窗口（用于用户点击托盘图标或双击主程序唤醒）
pub const SHOW_REQ_FOREGROUND: u8 = 2;

/// 跨线程无锁托盘/进程监控控制通道（连接托盘线程、KovaaK's 进程监控线程与 GUI 主循环）。
#[derive(Debug, Default)]
pub struct MonitorControl {
    /// 是否启用「跟随 KovaaK's 启动（后台托盘常驻监听）」模式
    pub follow_kovaaks_enabled: AtomicBool,
    /// 待处理的窗口唤醒请求：`SHOW_REQ_NONE` / `SHOW_REQ_NO_ACTIVATE` / `SHOW_REQ_FOREGROUND`
    pub show_window_request: AtomicU8,
    /// 用户通过托盘右键「完全退出」或设置页按钮请求彻底退出程序
    pub shutdown: Arc<super::Shutdown>,
}

#[derive(Debug, Clone)]
pub struct AppSharedState {
    pub status: CollectorStatus,
    pub memory_hz: u32,
    pub raw_input_hz: u32,
    pub export_error: Option<String>,
    pub latest_exported_session: Option<PathBuf>,
    /// 配置与程序数据根目录（`telemetry_settings.json` 所在路径）
    pub data_root: PathBuf,
    /// 当前生效的对局 JSON 保存目录（用户在设置页更换目录后同步更新）
    pub active_sessions_dir: PathBuf,
    /// 可选用户指定的 KovaaK's 游戏目录（空时自动探测 Steam 安装位置）
    pub kovaaks_game_dir: PathBuf,
    /// 当前生效的纯客观物理灵敏度元数据（随设置更新并注入新采集的 `session_meta.sensitivity`）
    pub sensitivity_meta: Option<SensitivityMeta>,
    /// 用户设置的水平 FOV（°；`0.0` 表示按游戏比例默认 FOV），供后台 live ini 探测与结算换算保持同口径
    pub fov_deg: f32,
    /// 后台托盘与 KovaaK's 进程监控无锁控制句柄
    pub monitor: Arc<MonitorControl>,
    /// 后台采集器的最新运行期诊断提示（无故障时为 `None`）
    pub collector_diagnostic: Option<CollectorDiagnostic>,
    /// 后台实际生效的 KovaaK's 游戏数据目录（含运行进程路径反推结果）
    pub resolved_game_dir: Option<PathBuf>,
}

impl Default for AppSharedState {
    fn default() -> Self {
        Self {
            status: CollectorStatus::WaitingForGame,
            memory_hz: 0,
            raw_input_hz: 0,
            export_error: None,
            latest_exported_session: None,
            data_root: PathBuf::new(),
            active_sessions_dir: PathBuf::new(),
            kovaaks_game_dir: PathBuf::new(),
            sensitivity_meta: None,
            fov_deg: 0.0,
            monitor: Arc::new(MonitorControl::default()),
            collector_diagnostic: None,
            resolved_game_dir: None,
        }
    }
}

/// 跨标签页共享上下文：承载「选中子弹」「请求切换 Tab」「请求加载其它对局」三类交互。
///
/// 该类型出现在公开 trait [`TelemetryTab`] 的方法签名中，因此本身保持 `pub`；
/// 字段仅对 `gui` 内部可见，外部 crate 无法构造，不影响公开 API 稳定性。
pub struct TabSharedContext<'a> {
    pub(crate) selected_shot_id: &'a mut Option<u32>,
    pub(crate) requested_replay_shot: &'a mut Option<u32>,
    pub(crate) requested_replay_window: &'a mut Option<(u32, u32)>,
    pub(crate) requested_tab: &'a mut Option<ActiveTabId>,
    pub(crate) requested_session_path: &'a mut Option<PathBuf>,
    pub(crate) current_session_path: Option<&'a Path>,
    pub(crate) all_sessions: &'a [SessionSummaryEntry],
    /// 当前界面语言（支持中/英文实时切换）
    pub(crate) lang: UiLang,
    /// 当前是否处于简洁模式（true = 简洁模式，false = 专业模式）
    #[allow(dead_code)]
    pub(crate) is_simple_mode: bool,
    /// 当前会话或聚合视图的即时评估结论（帧不完整时为 `None`）
    pub(crate) insights: Option<&'a crate::gui::local_insights::LocalSessionInsights>,
    /// 请求跳转至「评分」一级页面
    pub(crate) requested_rating_page: &'a mut bool,
    /// 请求在专业模式「逐发时序」定位问题发号
    pub(crate) requested_shot_jump: &'a mut Option<(u32, FocusYAxisHint)>,
    /// 当前是否处于「同练习项目多局聚合」视图（false = 单局，true = 按时间范围聚合）
    pub(crate) is_aggregated_view: bool,
    /// 聚合视图下合并的局数（单局模式下为 1）
    pub(crate) aggregated_run_count: usize,
    /// 当前单局已重建的回放序列（聚合视图或旧会话为 `None`）
    pub(crate) replay: Option<&'a ReplaySequence>,
    /// 回放侧车加载失败原因（仅在 `replay == None` 且有侧车但解析失败时非空）
    pub(crate) replay_error: Option<&'a str>,
    /// 对比对局报告（仅在开启同项目对局对比时非空）
    pub(crate) compare_report: Option<&'a AiCoachSessionReport>,
    /// 对比对局已重建的回放序列（未开启对比或对比局无侧车时为 `None`）
    pub(crate) compare_replay: Option<&'a ReplaySequence>,
}

/// 遥测分析标签页统一接口
pub trait TelemetryTab {
    fn name(&self) -> &'static str;
    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    );
}

// ============================================================================
// 主导航与主应用结构体 KovaaksCoachApp
// ============================================================================

/// 左侧一级导航菜单页面
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrimaryNavPage {
    /// 训练概览（状态总览、当前局速览、最近记录）
    Overview,
    /// 应用内能力评分（六维雷达图、分项评分、手部紧张度 0–100 + 10 段走势）
    Rating,
    /// 灵敏度实验室（交错式 5 档测试向导、物理 cm/360° 拟合曲线与纯客观 AI 裁判包导出）
    SensLab,
    /// 历史记录（左侧历史对局边栏 + 右侧 7-Tab 原始 3D 遥测看板，含双模回放）
    History,
    /// AI 教练（左侧可勾选对局状态边栏 + 右侧今日练习清单与双通道导出工作台）
    AiCoach,
    /// 软件设置（数据保存路径、`AI Coach` Agent 工作区初始化、启动方式与硬件档案）
    Settings,
}

/// 设置页顶部分区筛选胶囊（按 5 组专业分区组织，外观与动效独立成组）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsSection {
    All,
    /// 常规与外观：语言、字体缩放、主题配色
    General,
    /// 动效与展示：界面动效总开关、F1 广播计分卡同步动效、游戏中静默休眠
    Motion,
    /// 游戏与外设：KovaaK's 目录、启动方式、硬件/握法/灵敏度档案
    GameGear,
    /// 数据与存储：保存目录迁移、官方历史只读开关、存储空间清理
    DataStorage,
    /// AI 教练与更新：AI 工作区初始化、版本检查
    AiAndUpdate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderPickerTarget {
    SettingsSave,
    OnboardingSave,
    OnboardingGame,
}

pub struct KovaaksCoachApp {
    shared_state: Arc<Mutex<AppSharedState>>,
    data_root: PathBuf,
    data_save_dir: PathBuf,
    sessions_dir: PathBuf,
    settings: AppSettings,
    settings_path_input: String,
    kovaaks_game_input: String,
    detected_kovaaks_dir: Option<PathBuf>,
    dpi_input: String,
    sens_input: String,
    sens_scale_input: String,
    fov_input: String,
    settings_base_cm: Option<f64>,
    settings_sens_warning: Option<String>,
    grip_style_input: String,
    mouse_model_input: String,
    mouse_weight_input: String,
    mousepad_surface_input: String,
    mousepad_glide_input: String,
    hw_autosave_notice: Option<String>,
    detected_sens: Option<DetectedKovaaksSens>,
    cached_sensitivity_meta: Option<SensitivityMeta>,
    auto_start_enabled: bool,
    start_menu_pinned: bool,

    active_page: PrimaryNavPage,
    last_rendered_page: PrimaryNavPage,
    page_switch: Option<egui::Id>,
    /// 仅用于查看休眠界面，不写入共享采集状态或用户配置。
    pub(crate) sleep_preview_open: bool,
    sleep_preview_trigger: egui::Id,
    html_export_feedback: Option<(bool, String, Option<PathBuf>)>,
    history_verdict: Option<(
        UiLang,
        String,
        crate::gui::local_insights::LocalSessionInsights,
    )>,
    pending_replay_shot: Option<u32>,
    pending_replay_window: Option<(u32, u32)>,
    pending_shot_jump: Option<(u32, FocusYAxisHint)>,
    overview_state: OverviewUiState,
    rating_state: RatingUiState,
    sens_lab_state: SensLabState,
    coach_export_page: CoachExportPage,
    updater: AppUpdater,
    folder_picker_result: crate::gui::settings::FolderPickerSlot,
    folder_picker_busy: bool,
    folder_picker_target: FolderPickerTarget,
    settings_feedback: Option<(bool, String)>,
    onboarding: OnboardingState,
    hidden_in_tray: bool,
    monitor: Arc<MonitorControl>,

    /// 全局界面语言（默认中文）
    lang: UiLang,
    /// 界面信息密度模式（简洁 / 专业，默认专业）
    ui_mode: AppUiMode,
    /// 当前已应用到 `egui::Context` 的字体/界面缩放倍率
    applied_font_scale: f32,
    /// 设置页字体缩放滑块的当前显示值（拖拽中不实时改 `zoom_factor`，松手后生效）
    font_scale_slider_val: f32,
    /// 首帧是否已将持久化字体缩放倍率同步到 `egui::Context`
    font_scale_synced_once: bool,
    /// 同练习项目数据范围（默认当前对局，可选 1天 / 1周 / 1月 / 1年 / 全部时间 / 自定义）
    time_scope: ScenarioTimeScope,
    /// 自定义日期范围起止（`YYYY-MM-DD`）
    custom_date_start: String,
    custom_date_end: String,
    aggregated_view: Option<AggregatedSessionView>,
    aggregated_cache_key: Option<String>,

    sessions: Vec<SessionSummaryEntry>,
    search_query: String,
    /// 按日期筛选（`None` = 全部日期，`Some("YYYY-MM-DD")` = 仅显示该日对局）
    selected_date_filter: Option<String>,
    /// 历史记录侧栏日历选择器当前查看的年月 `(年, 月)`
    sidebar_calendar_month: Option<(i64, u32)>,
    /// 按练习项目筛选（`None` = 全部项目，`Some(name)` = 仅显示该项目对局，按最近游玩倒序排列）
    selected_scenario_filter: Option<String>,
    /// 按项目类型筛选（`None` = 全部类型，`Some(cat)` = 跟枪 / 静态 / 目标选择 / 其他）
    selected_category_filter: Option<ScenarioCategory>,
    selected_session_path: Option<PathBuf>,
    last_seen_exported_path: Option<PathBuf>,
    refresh_after_challenge: bool,

    current_report: Option<AiCoachSessionReport>,
    load_error: Option<String>,
    /// 当前单局经 `.replay.json` 重建的回放序列（无侧车 / 聚合视图时为 `None`）
    current_replay: Option<ReplaySequence>,
    /// 回放侧车读取或解析失败原因（`None` 表示未失败）
    replay_error: Option<String>,

    /// 同项目对局对比：当前选定的对比目标对局路径、报告与回放侧车（用于 7 卡 KPI 差值与全维对比表）
    compare_session_path: Option<PathBuf>,
    compare_report: Option<AiCoachSessionReport>,
    compare_replay: Option<ReplaySequence>,
    show_compare_detail_table: bool,
    /// 回放页顶部紧凑模式覆盖（`None` 时按屏幕高度自动精简，避免大字体下回放画布被压扁）
    replay_compact_header_override: Option<bool>,

    active_tab: ActiveTabId,
    selected_shot_id: Option<u32>,

    tab_heatmap: HeatmapTab,
    tab_polar: Polar8WayTab,
    tab_reaction: ReactionFittsTab,
    tab_mechanics: MechanicsFatigueTab,
    tab_timeline: TimelineInspectorTab,
    tab_progression: ProgressionTab,
    tab_replay: ReplayTab,
    settings_section: SettingsSection,
    storage_panel: crate::gui::storage_panel::StoragePanelState,
    official_history: OfficialHistoryManager,
    history_shell: HistoryShellState,
    history_rows: Vec<HistoryRunRow>,
    sector_bests: std::collections::HashMap<RunId, super::sector_best::RunHighlights>,
    score_sectors: std::collections::HashMap<RunId, super::score_sectors::Selection>,
    score_review: super::score_sectors::Cache,
    celebration: super::celebration::CelebrationController,
    nav_collapsed: bool,
}

fn infer_data_root_and_save_dir(
    shared_state: &Arc<Mutex<AppSharedState>>,
    sessions_dir: &Path,
) -> (PathBuf, PathBuf) {
    let shared_root = shared_state
        .lock()
        .ok()
        .map(|g| g.data_root.clone())
        .filter(|p| !p.as_os_str().is_empty());

    let default_save_dir = if sessions_dir
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.eq_ignore_ascii_case("sessions"))
        .unwrap_or(false)
    {
        sessions_dir.parent().unwrap_or(sessions_dir).to_path_buf()
    } else {
        sessions_dir.to_path_buf()
    };

    let data_root = shared_root.unwrap_or_else(|| {
        if default_save_dir
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.eq_ignore_ascii_case("output"))
            .unwrap_or(false)
        {
            default_save_dir
                .parent()
                .unwrap_or(&default_save_dir)
                .to_path_buf()
        } else {
            default_save_dir.clone()
        }
    });

    (data_root, default_save_dir)
}

/// 生产链路：把 `.sce` 场景几何与**显式诊断状态**注入回放序列（两处加载入口共用）。
///
/// 侧车自带几何时直接跳过（`map_status` 已由 `ReplaySequence::build` 置为 `Parsed`）；
/// 侧车为空时走 `sce_map_loader::load_scenario_map`（单次扫盘 + 统一缓存），
/// 并把 `UnsupportedFormat` / `Empty` / `NotFound` 落到 [`ReplaySequence::map_status`]，
/// 由回放页显式提示降级原因 —— **禁止**把空 `Vec` 静默当成「没有几何」。
pub(crate) fn apply_scenario_map_to_sequence(seq: &mut ReplaySequence, game_dir: Option<&Path>) {
    if !seq.map_boxes.is_empty() {
        return;
    }
    let load =
        crate::collector::sce_map_loader::load_scenario_map(game_dir, &seq.scenario_name);
    seq.set_map_load(load);
}

/// 按主报告的 `replay_file`（相对同目录文件名）读取并重建回放序列。
///
/// 返回 `(序列, 错误说明)`：
/// - `(None, None)`：本局没有侧车（旧会话 / 录制关闭 / 聚合视图），属于正常情况；
/// - `(None, Some(_))`：侧车存在但读取、解析失败或帧数不足，供面板显示具体原因；
/// - `(Some(_), None)`：加载成功。
pub(crate) fn load_replay_sidecar(
    session_path: &Path,
    report: &AiCoachSessionReport,
    lang: UiLang,
) -> (Option<ReplaySequence>, Option<String>) {
    let Some(file_name) = report.replay_file.as_deref() else {
        return (None, None);
    };
    let dir = session_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    let sidecar = dir.join(file_name);
    let raw = match fs::read_to_string(&sidecar) {
        Ok(v) => v,
        Err(err) => {
            return (
                None,
                Some(format!(
                    "{} ({}): {}",
                    tr(lang, "回放侧车读取失败", "Replay sidecar read failed"),
                    sidecar.display(),
                    err
                )),
            )
        }
    };
    match serde_json::from_str::<SessionReplayData>(&raw) {
        Ok(mut data) => {
            // 旧侧车兼容升级：仅当主报告本身仍是“旧版缺省形状元数据”时，才结合
            // 场景名把全 Sphere catalog 升级为 BOX / CAPSULE。新版报告只要带
            // `primary_target_aspect`，就必须采信采样层实测的 kind，避免把新版
            // 1wall（Spheroid/Sphere）或实测球体误升级成方块。
            let fallback_kind = crate::gui::data::resolve_report_collider_kind(report);
            let has_sampled_shape = report.accuracy_heatmap.primary_collider_kind
                != crate::types::replay_collider_kind::SPHERE
                || report.accuracy_heatmap.primary_target_aspect > 0.01;
            let scen_kind = if has_sampled_shape {
                fallback_kind
            } else {
                crate::gui::data::infer_collider_kind_from_scenario_name(&data.scenario_name)
                    .unwrap_or(fallback_kind)
            };
            if scen_kind != crate::types::replay_collider_kind::SPHERE
                && data
                    .target_catalog
                    .iter()
                    .all(|m| m.collider_kind == crate::types::replay_collider_kind::SPHERE)
            {
                for meta in &mut data.target_catalog {
                    meta.collider_kind = scen_kind;
                }
            }
            // 任务包 J：旧侧车若把 CylBody 躯干半高（H<R）当成胶囊总半高，
            // 按 1+H/R 自愈；否则 Air Pure 的 R85/H15 会在回放里被画成球。
            let repaired = crate::gui::data::repair_legacy_capsule_meta(&mut data.target_catalog);
            if repaired > 0 {
                eprintln!(
                    "[Replay] repaired {} legacy capsule target(s) in {}",
                    repaired,
                    sidecar.display()
                );
            }
            // 任务包 J：旧 Air Pure 侧车含 ~61.5s 赛前菜单；按相机零→非零跳变裁掉前缀，
            // 避免回放从 09:15:06 的预览画面开始、事件却落在 135s。
            if let Some(prefix) = crate::gui::data::trim_legacy_replay_pre_roll(
                report.session_meta.duration_sec,
                &mut data,
            ) {
                eprintln!(
                    "[Replay] trimmed legacy pre-roll {}ms from {} (new duration {}ms)",
                    prefix,
                    sidecar.display(),
                    data.duration_ms
                );
            }
            crate::replay_events::reconcile(&mut data, report);
            let mut seq = ReplaySequence::build(&data);
            if !seq.is_playable() {
                return (
                    None,
                    Some(
                        tr(
                            lang,
                            "回放侧车帧数不足 2 帧，无法绘制",
                            "Replay sidecar has fewer than 2 frames",
                        )
                        .to_string(),
                    ),
                );
            }
            seq.performance = crate::gui::replay_math::ReplayPerformance::build(
                &seq,
                crate::gui::data::is_beam_tick_session(report),
            );
            (Some(seq), None)
        }
        Err(err) => (
            None,
            Some(format!(
                "{} ({}): {}",
                tr(
                    lang,
                    "回放侧车 JSON 解析失败",
                    "Replay sidecar JSON parse failed"
                ),
                sidecar.display(),
                err
            )),
        ),
    }
}

impl KovaaksCoachApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        shared_state: Arc<Mutex<AppSharedState>>,
        sessions_dir: PathBuf,
    ) -> Self {
        Self::new_with_ctx(&cc.egui_ctx, shared_state, sessions_dir)
    }

    pub(crate) fn new_with_ctx(
        egui_ctx: &egui::Context,
        shared_state: Arc<Mutex<AppSharedState>>,
        sessions_dir: PathBuf,
    ) -> Self {
        configure_visuals_and_fonts(egui_ctx);

        let (data_root, fallback_save_dir) =
            infer_data_root_and_save_dir(&shared_state, &sessions_dir);
        let settings_existed = data_root.join(SETTINGS_FILE_NAME).is_file();
        let mut settings = load_app_settings(&data_root);
        // 安装用户选择的配色预设到无锁动态主题色，并按新强调色刷新 egui::Visuals
        apply_accent_preset(&settings);
        apply_visuals(egui_ctx);
        let initial_font_scale = effective_ui_font_scale(&settings);
        egui_ctx.set_zoom_factor(initial_font_scale);
        // 启动自愈：若本地 .exe 已被手动替换或重新编译导致 SHA-256 摘要与记录不符，清理残留旧版 Release 标记
        let local_exe_sha256 = current_exe_sha256();
        if !settings.installed_release_tag.trim().is_empty()
            && valid_installed_release_tag(
                &settings.installed_release_tag,
                &settings.installed_exe_sha256,
                local_exe_sha256.as_deref(),
            )
            .is_none()
        {
            settings.installed_release_tag.clear();
            settings.installed_exe_size = 0;
            settings.installed_exe_sha256.clear();
            let _ = save_app_settings(&data_root, &settings);
        }
        let initial_daily_goal = effective_daily_goal_runs(&settings) as usize;
        let data_save_dir = if settings.data_save_dir.trim().is_empty() {
            fallback_save_dir
        } else {
            resolve_data_save_dir(&data_root, &settings)
        };
        let effective_sessions_dir = if settings.data_save_dir.trim().is_empty() {
            sessions_dir
        } else {
            sessions_dir_for_save_dir(&data_save_dir)
        };
        if let Ok(mut guard) = shared_state.lock() {
            if guard.data_root.as_os_str().is_empty() {
                guard.data_root = data_root.clone();
            }
            if guard.active_sessions_dir.as_os_str().is_empty() {
                guard.active_sessions_dir = effective_sessions_dir.clone();
            }
        }

        let lang = if settings.ui_lang.eq_ignore_ascii_case("en") {
            UiLang::En
        } else {
            UiLang::Zh
        };
        let initial_ui_mode = effective_ui_mode(&settings);
        let settings_path_input = data_save_dir.to_string_lossy().into_owned();
        let detected_kovaaks_dir = detect_kovaaks_game_dir();
        let kovaaks_game_input = settings.kovaaks_game_dir.clone();
        let effective_game_dir = if !kovaaks_game_input.trim().is_empty() {
            Some(PathBuf::from(kovaaks_game_input.trim()))
        } else {
            detected_kovaaks_dir.clone()
        };
        let detected_sens = detect_kovaaks_sensitivity(effective_game_dir.as_deref());
        let cached_sensitivity_meta =
            resolve_effective_sensitivity_meta(&settings, detected_sens.as_ref());
        let dpi_input = if settings.mouse_dpi > 0 {
            settings.mouse_dpi.to_string()
        } else if let Some(k_dpi) = detected_sens.as_ref().and_then(|d| d.dpi) {
            k_dpi.to_string()
        } else {
            "800".to_string()
        };
        let sens_input = if (settings.horizontal_sens > 0.0 && settings.horizontal_sens.is_finite())
            || is_manual_zero_sens(&settings, detected_sens.as_ref())
        {
            format!("{:.4}", settings.horizontal_sens)
        } else if let Some(ref d) = detected_sens {
            format!("{:.4}", d.horizontal_sens)
        } else {
            String::new()
        };
        let sens_scale_input = if !settings.sens_scale.trim().is_empty() {
            normalize_sens_scale(&settings.sens_scale).to_string()
        } else if let Some(ref d) = detected_sens {
            d.sens_scale.clone()
        } else {
            "valorant".to_string()
        };
        let fov_input = if settings.fov_deg.is_finite()
            && (60.0..=140.0).contains(&settings.fov_deg)
        {
            settings.fov_deg.to_string()
        } else {
            SensScale::from_config_str(&sens_scale_input)
                .default_fov()
                .map(|f| format!("{:.0}", f))
                .unwrap_or_else(|| "103".to_string())
        };
        let settings_base_cm = cached_sensitivity_meta
            .as_ref()
            .map(|m| m.cm_per_360 as f64)
            .filter(|&c| c.is_finite() && c > 0.0);
        let grip_style_input = if settings.grip_style.trim().is_empty() {
            "relaxed_claw".to_string()
        } else {
            settings.grip_style.clone()
        };
        let mouse_model_input = settings.mouse_model.clone();
        let mouse_weight_input = if settings.mouse_weight_g > 0 {
            settings.mouse_weight_g.to_string()
        } else {
            String::new()
        };
        let mousepad_surface_input =
            normalize_mousepad_surface(&settings.mousepad_surface).to_string();
        let mousepad_glide_input = {
            let norm = normalize_mousepad_glide(&settings.mousepad_type);
            if !norm.is_empty() {
                norm.to_string()
            } else {
                settings.mousepad_type.clone()
            }
        };
        let auto_start_enabled = std::env::current_exe()
            .ok()
            .map(|exe| query_windows_autostart_enabled(&exe))
            .unwrap_or(settings.auto_start_with_windows);
        let start_menu_pinned = query_windows_start_menu_pinned();
        let monitor = shared_state
            .lock()
            .map(|g| g.monitor.clone())
            .unwrap_or_default();
        monitor
            .follow_kovaaks_enabled
            .store(auto_start_enabled, Ordering::Release);

        if let Ok(mut guard) = shared_state.lock() {
            if guard.kovaaks_game_dir.as_os_str().is_empty()
                && !kovaaks_game_input.trim().is_empty()
            {
                guard.kovaaks_game_dir = PathBuf::from(kovaaks_game_input.trim());
            }
            if guard.sensitivity_meta.is_none() {
                guard.sensitivity_meta = cached_sensitivity_meta.clone();
            }
            if guard.fov_deg <= 0.0 && settings.fov_deg.is_finite() && settings.fov_deg > 0.0 {
                guard.fov_deg = settings.fov_deg;
            }
        }
        let mut coach_export_page = CoachExportPage::default();
        coach_export_page.reload_state(&data_save_dir);

        let mut tab_replay = ReplayTab::new();
        tab_replay.apply_settings(&settings, effective_game_dir.as_deref());

        let nav_collapsed = settings.nav_collapsed;
        let right_drawer_collapsed = settings.history_right_drawer_collapsed;
        let initial_perf_curve =
            crate::gui::official_detail::PerfCurveUiState::from_settings(&settings);
        // An export already present at construction belongs to history.
        let last_seen_exported_path = shared_state.lock().ok()
            .and_then(|state| state.latest_exported_session.clone());
        let mut app = Self {
            shared_state,
            data_root,
            data_save_dir,
            sessions_dir: effective_sessions_dir,
            settings,
            settings_path_input,
            kovaaks_game_input,
            detected_kovaaks_dir,
            dpi_input,
            sens_input,
            sens_scale_input,
            fov_input,
            settings_base_cm,
            settings_sens_warning: None,
            grip_style_input,
            mouse_model_input,
            mouse_weight_input,
            mousepad_surface_input,
            mousepad_glide_input,
            hw_autosave_notice: None,
            detected_sens,
            cached_sensitivity_meta,
            auto_start_enabled,
            start_menu_pinned,
            active_page: PrimaryNavPage::History,
            last_rendered_page: PrimaryNavPage::History,
            page_switch: None,
            sleep_preview_open: false,
            sleep_preview_trigger: egui::Id::NULL,
            html_export_feedback: None,
            history_verdict: None,
            pending_replay_shot: None,
            pending_replay_window: None,
            pending_shot_jump: None,
            overview_state: OverviewUiState {
                daily_goal: initial_daily_goal,
                ..OverviewUiState::default()
            },
            rating_state: RatingUiState::default(),
            sens_lab_state: SensLabState::default(),
            coach_export_page,
            updater: AppUpdater::default(),
            folder_picker_result: Arc::new(Mutex::new(None)),
            folder_picker_busy: false,
            folder_picker_target: FolderPickerTarget::SettingsSave,
            settings_feedback: None,
            onboarding: OnboardingState::default(),
            hidden_in_tray: false,
            monitor,
            lang,
            ui_mode: initial_ui_mode,
            applied_font_scale: initial_font_scale,
            font_scale_slider_val: initial_font_scale,
            font_scale_synced_once: false,
            time_scope: ScenarioTimeScope::CurrentRun,
            custom_date_start: String::new(),
            custom_date_end: String::new(),
            aggregated_view: None,
            aggregated_cache_key: None,
            sessions: Vec::new(),
            search_query: String::new(),
            selected_date_filter: None,
            sidebar_calendar_month: None,
            selected_scenario_filter: None,
            selected_category_filter: None,
            selected_session_path: None,
            last_seen_exported_path,
            refresh_after_challenge: false,
            current_report: None,
            load_error: None,
            current_replay: None,
            replay_error: None,
            compare_session_path: None,
            compare_report: None,
            compare_replay: None,
            show_compare_detail_table: false,
            replay_compact_header_override: None,
            active_tab: ActiveTabId::Heatmap,
            selected_shot_id: None,
            tab_heatmap: HeatmapTab::default(),
            tab_polar: Polar8WayTab::default(),
            tab_reaction: ReactionFittsTab::default(),
            tab_mechanics: MechanicsFatigueTab::default(),
            tab_timeline: TimelineInspectorTab::default(),
            tab_progression: ProgressionTab::default(),
            tab_replay,
            settings_section: SettingsSection::All,
            storage_panel: crate::gui::storage_panel::StoragePanelState::default(),
            official_history: OfficialHistoryManager::default(),
            history_shell: HistoryShellState {
                perf_curve: initial_perf_curve,
                right_drawer_collapsed,
                ..HistoryShellState::default()
            },
            history_rows: Vec::new(),
            sector_bests: Default::default(),
            score_sectors: Default::default(),
            score_review: Default::default(),
            celebration: Default::default(),
            nav_collapsed,
        };

        app.refresh_sessions();
        if app.history_shell.selected_run_id.is_none() {
            if let Some(first_path) = app.sessions.first().map(|s| s.path.clone()) {
                app.select_history_run(RunId::Telemetry(first_path));
            }
        }
        if should_auto_open_onboarding(&app.settings, settings_existed, app.sessions.len()) {
            app.open_onboarding_guide(true);
        } else if !app.settings.onboarding_completed {
            app.settings.onboarding_completed = true;
            if settings_existed {
                let _ = save_app_settings(&app.data_root, &app.settings);
            }
        }
        app
    }

    fn open_onboarding_guide(&mut self, first_run_default_follow: bool) {
        // 避免与 Order::Foreground 的二级弹窗叠层，打开引导时先清理瞬态子弹窗
        self.coach_export_page.reset_transient_ui();
        self.onboarding = OnboardingState {
            open: true,
            step: 0,
            lang: self.lang,
            ui_mode: self.ui_mode,
            save_dir_input: self.settings.data_save_dir.clone(),
            game_dir_input: self.kovaaks_game_input.clone(),
            dpi_input: if self.settings.mouse_dpi > 0 {
                self.settings.mouse_dpi.to_string()
            } else {
                "800".to_string()
            },
            fov_deg: self.settings.fov_deg,
            grip_style: if self.grip_style_input.trim().is_empty() {
                "relaxed_claw".to_string()
            } else {
                self.grip_style_input.clone()
            },
            follow_kovaaks: if first_run_default_follow {
                true
            } else {
                self.auto_start_enabled
            },
            pin_start_menu_done: self.start_menu_pinned,
            feedback: None,
        };
    }

    fn complete_onboarding(&mut self, apply_draft: bool) {
        if apply_draft {
            self.lang = self.onboarding.lang;
            self.persist_lang_setting();
            self.ui_mode = self.onboarding.ui_mode;
            self.persist_ui_mode_setting();

            let save_trimmed = self.onboarding.save_dir_input.trim();
            if save_trimmed != self.settings.data_save_dir.trim() {
                if save_trimmed.is_empty() {
                    let default_dir = self.data_root.join("output");
                    self.apply_new_data_save_dir(default_dir, true);
                } else {
                    self.apply_new_data_save_dir(PathBuf::from(save_trimmed), false);
                }
            }

            let game_trimmed = self.onboarding.game_dir_input.trim();
            if game_trimmed != self.settings.kovaaks_game_dir.trim() {
                let opt = if game_trimmed.is_empty() {
                    None
                } else {
                    Some(PathBuf::from(game_trimmed))
                };
                self.apply_kovaaks_game_dir(opt);
            }

            if let Ok(dpi) = self.onboarding.dpi_input.trim().parse::<u32>() {
                if dpi > 0 {
                    self.dpi_input = dpi.to_string();
                }
            }
            self.grip_style_input = self.onboarding.grip_style.clone();
            self.auto_save_hardware_settings(false);

            if self.onboarding.follow_kovaaks != self.auto_start_enabled {
                self.toggle_windows_autostart(self.onboarding.follow_kovaaks);
            }
        }
        self.settings.onboarding_completed = true;
        let _ = save_app_settings(&self.data_root, &self.settings);
        self.onboarding.open = false;
    }

    fn persist_lang_setting(&mut self) {
        let code = match self.lang {
            UiLang::Zh => "zh",
            UiLang::En => "en",
        };
        if self.settings.ui_lang != code {
            self.settings.ui_lang = code.to_string();
            let _ = save_app_settings(&self.data_root, &self.settings);
        }
    }

    fn persist_ui_mode_setting(&mut self) {
        if self.settings.ui_mode != self.ui_mode {
            self.settings.ui_mode = self.ui_mode;
            let _ = save_app_settings(&self.data_root, &self.settings);
        }
    }

    /// 将规范化后的字体/界面缩放倍率应用到 `egui::Context`，并在变更时持久化至 `telemetry_settings.json`
    fn apply_ui_font_scale(&mut self, ctx: &egui::Context, scale: f32) {
        let norm = normalize_ui_font_scale(scale);
        ctx.set_zoom_factor(norm);
        self.applied_font_scale = norm;
        self.font_scale_slider_val = norm;
        if (self.settings.ui_font_scale - norm).abs() > 0.001 {
            self.settings.ui_font_scale = norm;
            let _ = save_app_settings(&self.data_root, &self.settings);
        }
    }

    /// 切换并应用新的对局数据保存目录，自动生成 `AI Coach` 文件夹与开源本地 Agent 工具链
    fn apply_new_data_save_dir(&mut self, new_save_dir: PathBuf, is_reset_default: bool) {
        let new_sessions_dir = sessions_dir_for_save_dir(&new_save_dir);
        if let Err(err) = fs::create_dir_all(&new_sessions_dir) {
            self.settings_feedback = Some((
                true,
                format!(
                    "{}: {}",
                    tr(
                        self.lang,
                        "创建对局数据目录失败",
                        "Failed to create sessions folder"
                    ),
                    err
                ),
            ));
            return;
        }

        // 持久化成功后再同步界面与采集器；写入失败时，沿用原目录和原有设置。
        let mut next = self.settings.clone();
        next.data_save_dir = if is_reset_default {
            String::new()
        } else {
            new_save_dir.to_string_lossy().into_owned()
        };
        if let Err(err) = save_app_settings(&self.data_root, &next) {
            self.settings_feedback = Some((true, err));
            return;
        }

        self.settings = next;
        self.data_save_dir = new_save_dir.clone();
        self.sessions_dir = new_sessions_dir.clone();
        self.settings_path_input = new_save_dir.to_string_lossy().into_owned();
        if let Ok(mut guard) = self.shared_state.lock() {
            guard.active_sessions_dir = new_sessions_dir;
        }
        let scaffold_res = scaffold_ai_coach_workspace(&new_save_dir);
        self.selected_session_path = None;
        self.current_report = None;
        self.load_error = None;
        self.aggregated_view = None;
        self.aggregated_cache_key = None;
        self.selected_date_filter = None;
        self.sidebar_calendar_month = None;
        self.selected_scenario_filter = None;
        self.selected_category_filter = None;
        self.rating_state.clear_cache();
        self.storage_panel.mark_dirty();
        // 旧目录的选中/项目键一律作废，由 refresh_sessions 内的选中收敛统一重选
        self.history_shell.selected_run_id = None;
        self.history_shell.active_scenario_key = None;
        self.history_shell.official_degraded_tab = None;
        self.history_shell.perf_curve.chip_hover_sec = None;
        self.history_shell.scenario_popup_open = false;
        self.tab_replay.reset_session();
        self.current_replay = None;
        self.replay_error = None;
        self.clear_compare_session();

        self.refresh_sessions();

        match scaffold_res {
            Ok(rep) => {
                self.settings_feedback = Some((
                    false,
                    match self.lang {
                        UiLang::Zh => format!(
                            "已应用保存路径，并生成 AI Coach 工作区：{}（新建 {} 项，刷新 {} 项，保留 {} 项）",
                            rep.ai_coach_dir.display(),
                            rep.created_files.len(),
                            rep.updated_files.len(),
                            rep.preserved_files.len()
                        ),
                        UiLang::En => format!(
                            "Saved path updated & AI Coach workspace ready: {} (created {}, updated {}, kept {})",
                            rep.ai_coach_dir.display(),
                            rep.created_files.len(),
                            rep.updated_files.len(),
                            rep.preserved_files.len()
                        ),
                    },
                ));
            }
            Err(err) => {
                self.settings_feedback = Some((true, err));
            }
        }
    }

    fn effective_kovaaks_game_dir(&self) -> Option<PathBuf> {
        let trimmed = self.settings.kovaaks_game_dir.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
        if let Some(ref dir) = self.detected_kovaaks_dir {
            return Some(dir.clone());
        }
        self.shared_state
            .lock()
            .ok()
            .and_then(|st| st.resolved_game_dir.clone())
    }

    fn apply_kovaaks_game_dir(&mut self, custom_dir: Option<PathBuf>) {
        if let Some(ref p) = custom_dir {
            if !is_valid_kovaaks_game_dir(p) {
                self.settings_feedback = Some((
                    true,
                    tr(
                        self.lang,
                        "所选目录未包含 performances 或 stats 子目录，请选择 FPSAimTrainer 目录。",
                        "Selected directory does not contain 'performances' or 'stats'; please select the FPSAimTrainer folder.",
                    )
                    .to_string(),
                ));
                return;
            }
        }
        self.settings.kovaaks_game_dir = custom_dir
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.kovaaks_game_input = self.settings.kovaaks_game_dir.clone();
        if self.settings.kovaaks_game_dir.is_empty() {
            self.detected_kovaaks_dir = detect_kovaaks_game_dir();
        }
        if let Err(err) = save_app_settings(&self.data_root, &self.settings) {
            self.settings_feedback = Some((true, err));
            return;
        }
        let eff_game = self.effective_kovaaks_game_dir();
        self.detected_sens = detect_kovaaks_sensitivity(eff_game.as_deref());
        self.cached_sensitivity_meta =
            resolve_effective_sensitivity_meta(&self.settings, self.detected_sens.as_ref());
        if let Some(ref meta) = self.cached_sensitivity_meta {
            if meta.source != "manual_settings" {
                self.sens_input = format!("{:.4}", meta.horizontal_sens);
                self.sens_scale_input = meta.sens_scale.clone();
                if !(self.settings.fov_deg.is_finite()
                    && (60.0..=140.0).contains(&self.settings.fov_deg))
                {
                    let sc_enum = SensScale::from_config_str(&meta.sens_scale);
                    self.fov_input = sc_enum
                        .default_fov()
                        .map(|f| format!("{:.0}", f))
                        .unwrap_or_else(|| "103".to_string());
                }
            }
        }
        self.settings_base_cm = self
            .cached_sensitivity_meta
            .as_ref()
            .map(|m| m.cm_per_360 as f64)
            .filter(|&c| c.is_finite() && c > 0.0);
        self.settings_sens_warning = None;
        if let Some(ref meta) = self.cached_sensitivity_meta {
            self.sens_lab_state.apply_live_sensitivity(
                meta,
                self.settings.fov_deg,
                self.settings_base_cm,
            );
        }
        if let Ok(mut guard) = self.shared_state.lock() {
            guard.kovaaks_game_dir = custom_dir.clone().unwrap_or_default();
            guard.sensitivity_meta = self.cached_sensitivity_meta.clone();
            guard.fov_deg = self.settings.fov_deg;
        }
        if ai_coach_dir_for_save_dir(&self.data_save_dir).is_dir() {
            let _ = sync_hardware_profile_to_ai_coach(
                &self.data_save_dir,
                &self.settings,
                self.detected_sens.as_ref(),
            );
        }
        self.trigger_official_scan();
        self.rebuild_history_rows();
        self.settings_feedback = Some((
            false,
            tr(
                self.lang,
                "已更新 KovaaK's 游戏目录配置（实时生效，已同步灵敏度与 AI Coach 档案）。",
                "Updated KovaaK's game directory (active immediately; sensitivity & AI Coach profile synced).",
            )
            .to_string(),
        ));
    }

    fn refresh_detected_sensitivity(&mut self) {
        let eff_game = self.effective_kovaaks_game_dir();
        self.detected_sens = detect_kovaaks_sensitivity(eff_game.as_deref());
        if let Some(ref d) = self.detected_sens {
            self.sens_input = format!("{:.4}", d.horizontal_sens);
            self.sens_scale_input = d.sens_scale.clone();
            self.settings.horizontal_sens = 0.0;
            self.settings.manual_sens_is_zero = false;
            self.settings.sens_scale = d.sens_scale.clone();
            if !(self.settings.fov_deg.is_finite()
                && (60.0..=140.0).contains(&self.settings.fov_deg))
            {
                let sc_enum = SensScale::from_config_str(&d.sens_scale);
                self.fov_input = sc_enum
                    .default_fov()
                    .map(|f| format!("{:.0}", f))
                    .unwrap_or_else(|| "103".to_string());
            }
            if let Some(k_dpi) = d.dpi.filter(|&v| (100..=32000).contains(&v)) {
                self.dpi_input = k_dpi.to_string();
                self.settings.mouse_dpi = k_dpi;
            }
            let _ = save_app_settings(&self.data_root, &self.settings);
            self.cached_sensitivity_meta =
                resolve_effective_sensitivity_meta(&self.settings, self.detected_sens.as_ref());
            self.settings_base_cm = self
                .cached_sensitivity_meta
                .as_ref()
                .map(|m| m.cm_per_360 as f64)
                .filter(|&c| c.is_finite() && c > 0.0);
            self.settings_sens_warning = None;
            if let Some(ref meta) = self.cached_sensitivity_meta {
                self.sens_lab_state.apply_live_sensitivity(
                    meta,
                    self.settings.fov_deg,
                    self.settings_base_cm,
                );
            }
            if let Ok(mut g) = self.shared_state.lock() {
                g.sensitivity_meta = self.cached_sensitivity_meta.clone();
                g.fov_deg = self.settings.fov_deg;
            }
            let extra = self
                .cached_sensitivity_meta
                .as_ref()
                .map(|m| format!(" · {} DPI · {:.2} cm/360°", m.dpi, m.cm_per_360))
                .unwrap_or_default();
            self.settings_feedback = Some((
                false,
                match self.lang {
                    UiLang::Zh => format!(
                        "已自动读取 KovaaK's 灵敏度：{:.4}（{}{}，来自 {}）",
                        d.horizontal_sens,
                        scale_display_name(&d.sens_scale),
                        extra,
                        d.source_path.display()
                    ),
                    UiLang::En => format!(
                        "Detected KovaaK's sens: {:.4} ({}{}) from {}",
                        d.horizontal_sens,
                        scale_display_name(&d.sens_scale),
                        extra,
                        d.source_path.display()
                    ),
                },
            ));
        } else {
            self.settings_feedback = Some((
                true,
                tr(
                    self.lang,
                    "未找到 KovaaK's 本地 PrimaryUserSettings.json / weaponsettings.ini，请确认游戏目录或手动填写。",
                    "Could not find PrimaryUserSettings.json or weaponsettings.ini; verify game dir or enter manually.",
                )
                .to_string(),
            ));
        }
    }

    /// 静默自动持久化硬件与灵敏度设置（每次有效修改即时写入 `telemetry_settings.json`，无需手动再点保存）。
    /// 当仅改动 DPI/外设而未手动改灵敏度文本时，保持 `horizontal_sens == 0.0` 以继续自动跟踪 KovaaK's 配置。
    fn auto_save_hardware_settings(&mut self, sens_edited: bool) {
        if let Ok(parsed_dpi) = self.dpi_input.trim().parse::<u32>() {
            if (100..=32000).contains(&parsed_dpi) {
                self.settings.mouse_dpi = parsed_dpi;
            }
        }
        let cur_scale = SensScale::from_config_str(&self.sens_scale_input);
        if sens_edited {
            let parsed_sens_opt = self
                .sens_input
                .trim()
                .parse::<f32>()
                .ok()
                .filter(|v| {
                    v.is_finite() && (*v > 0.0 || (cur_scale.allows_zero_sens() && *v == 0.0))
                });
            self.settings.horizontal_sens = parsed_sens_opt.unwrap_or(0.0);
            self.settings.manual_sens_is_zero =
                matches!(parsed_sens_opt, Some(v) if v == 0.0 && cur_scale.allows_zero_sens());
        } else if !cur_scale.allows_zero_sens() {
            self.settings.manual_sens_is_zero = false;
        }
        self.settings.sens_scale = normalize_sens_scale(&self.sens_scale_input).to_string();
        if let Ok(fov) = self.fov_input.trim().parse::<f32>() {
            if fov.is_finite() && (60.0..=140.0).contains(&fov) {
                self.settings.fov_deg = fov;
            }
        }
        self.settings.grip_style = self.grip_style_input.clone();
        self.settings.mouse_model = self.mouse_model_input.trim().to_string();
        if self.mouse_weight_input.trim().is_empty() {
            self.settings.mouse_weight_g = 0;
        } else if let Ok(w) = self.mouse_weight_input.trim().parse::<u16>() {
            if (10..=500).contains(&w) {
                self.settings.mouse_weight_g = w;
            }
        }
        self.settings.mousepad_surface =
            normalize_mousepad_surface(&self.mousepad_surface_input).to_string();
        self.settings.mousepad_type = {
            let norm = normalize_mousepad_glide(&self.mousepad_glide_input);
            if !norm.is_empty() {
                norm.to_string()
            } else {
                self.mousepad_glide_input.trim().to_string()
            }
        };

        if save_app_settings(&self.data_root, &self.settings).is_ok() {
            self.cached_sensitivity_meta =
                resolve_effective_sensitivity_meta(&self.settings, self.detected_sens.as_ref());
            if let Some(ref meta) = self.cached_sensitivity_meta {
                self.sens_lab_state.apply_live_sensitivity(
                    meta,
                    self.settings.fov_deg,
                    self.settings_base_cm,
                );
            }
            if let Ok(mut g) = self.shared_state.lock() {
                g.sensitivity_meta = self.cached_sensitivity_meta.clone();
                g.fov_deg = self.settings.fov_deg;
            }
            if ai_coach_dir_for_save_dir(&self.data_save_dir).is_dir() {
                let _ = sync_hardware_profile_to_ai_coach(
                    &self.data_save_dir,
                    &self.settings,
                    self.detected_sens.as_ref(),
                );
            }
            self.hw_autosave_notice =
                Some(tr(self.lang, "已自动保存", "Auto-saved").to_string());
        }
    }

    fn apply_hardware_profile_and_sync(&mut self) {
        // 控件实际修改时已由 auto_save_hardware_settings 解析。同步只使用已确认的设置，
        // 不能把自动读取后用于展示的灵敏度（含合法的 0）再解析成手动覆盖。
        if let Err(err) = save_app_settings(&self.data_root, &self.settings) {
            self.settings_feedback = Some((true, err));
            return;
        }
        self.cached_sensitivity_meta =
            resolve_effective_sensitivity_meta(&self.settings, self.detected_sens.as_ref());
        if let Some(ref meta) = self.cached_sensitivity_meta {
            self.sens_lab_state.apply_live_sensitivity(
                meta,
                self.settings.fov_deg,
                self.settings_base_cm,
            );
        }
        if let Ok(mut g) = self.shared_state.lock() {
            g.sensitivity_meta = self.cached_sensitivity_meta.clone();
            g.fov_deg = self.settings.fov_deg;
        }
        match sync_hardware_profile_to_ai_coach(
            &self.data_save_dir,
            &self.settings,
            self.detected_sens.as_ref(),
        ) {
            Ok(()) => {
                self.hw_autosave_notice =
                    Some(tr(self.lang, "已保存并同步", "Saved & Synced").to_string());
                let cm_note = self
                    .cached_sensitivity_meta
                    .as_ref()
                    .map(|m| format!(" ({:.2} cm/360°)", m.cm_per_360))
                    .unwrap_or_default();
                self.settings_feedback = Some((
                    false,
                    match self.lang {
                        UiLang::Zh => format!(
                            "已保存硬件与握法档案{}，并同步纯客观参数至 AI Coach/memory/player_profile.md。",
                            cm_note
                        ),
                        UiLang::En => format!(
                            "Saved gear/grip profile{} and synced objective metadata to AI Coach.",
                            cm_note
                        ),
                    },
                ));
            }
            Err(err) => self.settings_feedback = Some((true, err)),
        }
    }

    /// 消费灵敏度教练页回传的同步状态，统一更新设置页字段、落盘配置与全局缓存（不回写覆写 `sens_lab_state` 文本缓冲）。
    fn apply_sens_profile_from_lab(&mut self, sync: SensProfileSync) {
        let Some(s) = sync.horizontal_sens else {
            // 换算失败（例如新比例最慢上限低于当前物理基准）：
            // 绝不把新比例写入设置页输入框或落盘，避免后续无关硬件字段自动保存形成错配组合。
            self.settings_sens_warning = self.sens_lab_state.conversion_warning.clone();
            return;
        };

        self.dpi_input = sync.dpi.to_string();
        self.sens_scale_input = sync.scale.as_key().to_string();
        self.fov_input = sync.fov_deg.to_string();
        self.settings_base_cm = Some(sync.base_cm);

        self.settings.mouse_dpi = sync.dpi;
        self.settings.sens_scale = sync.scale.as_key().to_string();
        if sync.scale.requires_fov()
            && sync.fov_deg.is_finite()
            && (60.0..=140.0).contains(&sync.fov_deg)
        {
            self.settings.fov_deg = sync.fov_deg;
        }
        self.sens_input = format_sens_for_scale(sync.scale, s as f64);
        self.settings.horizontal_sens = s;
        self.settings.manual_sens_is_zero = s == 0.0 && sync.scale.allows_zero_sens();
        self.settings_sens_warning = None;

        if save_app_settings(&self.data_root, &self.settings).is_ok() {
            self.cached_sensitivity_meta =
                resolve_effective_sensitivity_meta(&self.settings, self.detected_sens.as_ref());
            if let Ok(mut g) = self.shared_state.lock() {
                g.sensitivity_meta = self.cached_sensitivity_meta.clone();
                g.fov_deg = self.settings.fov_deg;
            }
            if ai_coach_dir_for_save_dir(&self.data_save_dir).is_dir() {
                let _ = sync_hardware_profile_to_ai_coach(
                    &self.data_save_dir,
                    &self.settings,
                    self.detected_sens.as_ref(),
                );
            }
            self.hw_autosave_notice =
                Some(tr(self.lang, "已自动保存", "Auto-saved").to_string());
        }
    }

    fn toggle_windows_autostart(&mut self, enabled: bool) {
        let Ok(exe) = std::env::current_exe() else {
            self.settings_feedback = Some((
                true,
                tr(
                    self.lang,
                    "无法定位当前可执行文件路径",
                    "Cannot resolve current executable path",
                )
                .to_string(),
            ));
            return;
        };
        match set_windows_autostart(&exe, enabled) {
            Ok(()) => {
                self.auto_start_enabled = enabled;
                self.settings.auto_start_with_windows = enabled;
                self.monitor
                    .follow_kovaaks_enabled
                    .store(enabled, Ordering::Release);
                let _ = save_app_settings(&self.data_root, &self.settings);
                self.settings_feedback = Some((
                    false,
                    if enabled {
                        tr(
                            self.lang,
                            "已启用「跟随 KovaaK's 自动启动」：无需配置 Steam 启动项，平时将在托盘零显卡占用待机，检测到 KovaaK's 启动即自动弹出。",
                            "Enabled Follow KovaaK's auto-launch (--monitor): zero-GPU tray standby, pops up automatically when KovaaK's starts.",
                        )
                    } else {
                        tr(
                            self.lang,
                            "已关闭「跟随 KovaaK's 自动启动」；关闭窗口将直接退出程序。",
                            "Disabled Follow KovaaK's auto-launch; closing the window exits the app.",
                        )
                    }
                    .to_string(),
                ));
            }
            Err(err) => {
                self.auto_start_enabled = query_windows_autostart_enabled(&exe);
                self.settings_feedback = Some((true, err));
            }
        }
    }

    fn update_windows_start_menu_pin(&mut self, enabled: bool) {
        let Ok(exe) = std::env::current_exe() else {
            self.settings_feedback = Some((
                true,
                tr(
                    self.lang,
                    "无法定位当前可执行文件路径",
                    "Cannot resolve current executable path",
                )
                .to_string(),
            ));
            return;
        };
        match set_windows_start_menu_shortcut(&exe, &self.data_root, enabled) {
            Ok(Some(lnk_path)) => {
                self.start_menu_pinned = true;
                self.settings_feedback = Some((
                    false,
                    match self.lang {
                        UiLang::Zh => format!(
                            "已将程序图标添加并固定到「开始」菜单（{}）！按 Win 键即可直接启动；若 Windows 11 需置顶到开始屏幕首屏磁贴，可点右侧「打开快捷方式位置」右键固定。",
                            lnk_path.display()
                        ),
                        UiLang::En => format!(
                            "Pinned shortcut to Windows Start Menu ({})! Press Win key to launch.",
                            lnk_path.display()
                        ),
                    },
                ));
            }
            Ok(None) => {
                self.start_menu_pinned = false;
                self.settings_feedback = Some((
                    false,
                    tr(
                        self.lang,
                        "已从 Windows「开始」菜单移除快捷方式。",
                        "Removed shortcut from Windows Start Menu.",
                    )
                    .to_string(),
                ));
            }
            Err(err) => {
                self.start_menu_pinned = query_windows_start_menu_pinned();
                self.settings_feedback = Some((true, err));
            }
        }
    }

    fn refresh_sessions(&mut self) {
        let mut entries = Vec::new();
        scan_sessions_recursive_one_level(&self.sessions_dir, &mut entries);
        // 兼容用户选择已有直接存放日期目录/JSON的自定义路径（跳过 ai coach 目录）
        if entries.is_empty() && self.data_save_dir != self.sessions_dir {
            if let Ok(rd) = fs::read_dir(&self.data_save_dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
                    if name.eq_ignore_ascii_case("AI Coach")
                        || name.eq_ignore_ascii_case("sessions")
                    {
                        continue;
                    }
                    if p.is_dir() {
                        scan_sessions_recursive_one_level(&p, &mut entries);
                    }
                }
            }
        }
        // 任务包 C：按统一解析出的 Unix 毫秒时间戳 epoch_ms 降序排列（最新在最前），
        // 彻底解决新 ISO-8601 字符串 ("2026-11-22T...") 与旧毫秒数字串 ("1795372990000") 混排错乱问题。
        entries.sort_by(|a, b| {
            b.epoch_ms
                .cmp(&a.epoch_ms)
                .then_with(|| b.modified_epoch_secs.cmp(&a.modified_epoch_secs))
                .then_with(|| b.file_name.cmp(&a.file_name))
        });
        if let Some(ref selected_day) = self.selected_date_filter {
            if !entries.iter().any(|e| &e.date_day == selected_day) {
                self.selected_date_filter = None;
            }
        }
        if let Some(ref selected_scen) = self.selected_scenario_filter {
            if !entries
                .iter()
                .any(|e| e.scenario_name.trim() == selected_scen.trim())
            {
                self.selected_scenario_filter = None;
            }
        }
        self.sessions = entries;
        self.aggregated_cache_key = None;
        self.coach_export_page.reload_state(&self.data_save_dir);
        self.rebuild_history_rows();
        self.trigger_official_scan();
    }

    fn trigger_official_scan(&mut self) {
        if self.settings.include_official_history {
            let game_dir = self.effective_kovaaks_game_dir();
            self.official_history.start_scan(game_dir.as_deref());
        } else {
            self.official_history.clear();
        }
    }

    fn rebuild_history_rows(&mut self) {
        let official: &[crate::gui::official_history::OfficialRunRecord] =
            if self.settings.include_official_history {
                &self.official_history.records
            } else {
                &[]
            };
        self.history_rows = merge_history_rows(&self.sessions, official);
        self.history_shell.f1_reveal.invalidate_rank();
        self.score_review = Default::default();
        (self.sector_bests, self.score_sectors) =
            super::sector_best::for_history(&self.history_rows, &self.sessions, official);
        // 概览页只读官方活跃统计与历史列表共用同一份去重结果，天然不会重复计数
        self.overview_state.official_activity =
            OfficialActivitySummary::from_rows(&self.history_rows, today_days_local());
        if self.history_shell.active_scenario_key.is_none() {
            if let Some(first) = self.history_rows.first() {
                self.history_shell.active_scenario_key = Some(first.scenario_key.clone());
            }
        }
        self.reconcile_history_selection();
    }

    /// 行集合变化后统一校验「选中局 / 项目键 / 已加载报告」三者一致：
    /// 空列表整体清零；选中失效时按「已加载局 → 同项目 → 首条」回退并原子重选。
    fn reconcile_history_selection(&mut self) {
        if self.history_rows.is_empty() {
            self.history_shell.selected_run_id = None;
            self.history_shell.active_scenario_key = None;
            self.history_shell.official_degraded_tab = None;
            self.history_shell.perf_curve.chip_hover_sec = None;
            self.tab_replay.reset_session();
            self.selected_session_path = None;
            self.current_report = None;
            self.current_replay = None;
            self.replay_error = None;
            self.load_error = None;
            self.aggregated_view = None;
            self.aggregated_cache_key = None;
            self.history_verdict = None;
            self.selected_shot_id = None;
            self.clear_compare_session();
            return;
        }
        if let Some(id) = self.history_shell.selected_run_id.clone() {
            if let Some(row) = self.history_rows.iter().find(|r| r.id == id) {
                self.history_shell.active_scenario_key = Some(row.scenario_key.clone());
                let needs_load = match &id {
                    RunId::Telemetry(p) => {
                        self.selected_session_path.as_ref() != Some(p)
                            || self.current_report.is_none()
                    }
                    RunId::Official(_) => false,
                };
                if needs_load {
                    self.select_history_run(id);
                }
                return;
            }
        }
        // 选中已失效：按优先级挑选回退局
        let by_loaded = self.selected_session_path.as_ref().and_then(|p| {
            self.history_rows
                .iter()
                .find(|r| matches!(&r.id, RunId::Telemetry(rp) if rp == p))
                .map(|r| r.id.clone())
        });
        let by_scenario = self
            .history_shell
            .active_scenario_key
            .as_ref()
            .and_then(|key| {
                let same: Vec<&HistoryRunRow> = self
                    .history_rows
                    .iter()
                    .filter(|r| &r.scenario_key == key)
                    .collect();
                same.iter()
                    .find(|r| matches!(r.id, RunId::Telemetry(_)))
                    .or_else(|| same.first())
                    .map(|r| r.id.clone())
            });
        let first_any = self
            .history_rows
            .iter()
            .find(|r| matches!(r.id, RunId::Telemetry(_)))
            .or_else(|| self.history_rows.first())
            .map(|r| r.id.clone());
        if let Some(fallback) = by_loaded.or(by_scenario).or(first_any) {
            self.select_history_run(fallback);
        }
    }

    /// 原子切换当前选中的历史对局（本地遥测 vs 官方历史），切到官方局时彻底清零遥测/回放残留状态。
    fn select_history_run(&mut self, id: RunId) {
        if self.history_shell.selected_run_id.as_ref() != Some(&id) {
            self.celebration.cancel();
        }
        self.history_shell.official_degraded_tab = None;
        self.history_shell.perf_curve.chip_hover_sec = None;
        self.pending_replay_window = None;
        self.tab_replay.reset_session();
        let preferred_win = if super::sector_best::WINDOW_SIZES
            .contains(&(self.settings.sector_best_window_sec as usize))
        {
            self.settings.sector_best_window_sec as usize
        } else {
            super::sector_best::DEFAULT_WINDOW_SEC
        };
        if let Some(hl) = self
            .sector_bests
            .get(&id)
            .and_then(|h| h.best_or_preferred(preferred_win))
        {
            self.history_shell.perf_curve.window_sec = hl.window_sec;
        } else {
            self.history_shell.perf_curve.window_sec = preferred_win;
        }
        match id {
            RunId::Telemetry(path) => {
                self.history_shell.selected_run_id = Some(RunId::Telemetry(path.clone()));
                self.load_session(&path);
                if let Some(ref rep) = self.current_report {
                    self.history_shell.active_scenario_key =
                        Some(normalize_scenario_key(&rep.session_meta.scenario_name));
                }
            }
            RunId::Official(stem) => {
                let target_id = RunId::Official(stem);
                self.history_shell.selected_run_id = Some(target_id.clone());
                if let Some(row) = self.history_rows.iter().find(|r| r.id == target_id) {
                    self.history_shell.active_scenario_key = Some(row.scenario_key.clone());
                }
                self.selected_session_path = None;
                self.current_report = None;
                self.load_error = None;
                self.current_replay = None;
                self.replay_error = None;
                self.compare_session_path = None;
                self.compare_report = None;
                self.compare_replay = None;
                self.show_compare_detail_table = false;
                self.history_verdict = None;
                self.selected_shot_id = None;
                self.aggregated_view = None;
                self.aggregated_cache_key = None;
            }
        }
    }

    fn apply_history_shell_action(&mut self, action: HistoryShellAction) {
        match action {
            HistoryShellAction::SelectRun(id) => self.select_history_run(id),
            HistoryShellAction::JumpToLatestComplete(scen_key) => {
                if let Some(row) = find_latest_complete_run_for_scenario(&self.history_rows, &scen_key)
                {
                    let id = row.id.clone();
                    self.select_history_run(id);
                }
            }
            HistoryShellAction::SwitchTab(tab) => {
                if matches!(self.history_shell.selected_run_id, Some(RunId::Official(_))) {
                    self.history_shell.official_degraded_tab = Some(tab);
                } else {
                    self.active_tab = tab;
                }
            }
            HistoryShellAction::ReturnToPerfCurve => {
                self.history_shell.official_degraded_tab = None;
            }
            HistoryShellAction::SetTrendDateRange(range) => {
                self.history_shell.trend_date_range = range;
            }
            HistoryShellAction::ToggleTrendMa => {
                self.history_shell.trend_show_ma = !self.history_shell.trend_show_ma;
            }
            HistoryShellAction::SelectScenario(scen_key) => {
                self.history_shell.active_scenario_key = Some(scen_key.clone());
                if let Some(latest) = self
                    .history_rows
                    .iter()
                    .find(|r| r.scenario_key == scen_key)
                    .map(|r| r.id.clone())
                {
                    self.select_history_run(latest);
                }
            }
            HistoryShellAction::ReplayF1Reveal => {
                self.history_shell.f1_reveal.replay();
            }
        }
    }

    fn load_session(&mut self, path: &Path) {
        let prev_scen_key = self
            .current_report
            .as_ref()
            .map(|r| normalize_scenario_key(&r.session_meta.scenario_name))
            .unwrap_or_default();
        self.history_verdict = None;
        self.pending_replay_shot = None;
        self.pending_replay_window = None;
        self.selected_session_path = Some(path.to_path_buf());
        self.selected_shot_id = None;
        self.aggregated_cache_key = None;
        match fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<AiCoachSessionReport>(&raw) {
                Ok(mut report) => {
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
                    let new_scen_key = normalize_scenario_key(&report.session_meta.scenario_name);
                    if new_scen_key != prev_scen_key || self.custom_date_start.is_empty() {
                        self.init_custom_date_bounds_for_scenario(
                            &report.session_meta.scenario_name,
                        );
                    }
                    if new_scen_key != prev_scen_key {
                        self.clear_compare_session();
                    }
                    crate::gui::data::restore_fov_grid(&mut report);
                    self.current_report = Some(report);
                    self.load_error = None;
                    // 任务包 G：按主报告的 `replay_file` 相对路径读取同目录回放侧车
                    let (replay, replay_err) = self.read_replay_sidecar(path);
                    self.current_replay = replay;
                    self.replay_error = replay_err;
                    if let (Some(rep), Some(seq)) =
                        (self.current_report.as_mut(), self.current_replay.as_ref())
                    {
                        if rep.smoothness_and_mechanics.avg_angular_velocity_deg_s <= 0.05 {
                            if let Some((avg_spd, max_spd)) =
                                crate::gui::data::resolve_crosshair_angular_speed_deg_s(
                                    rep,
                                    Some(seq),
                                )
                            {
                                rep.smoothness_and_mechanics.avg_angular_velocity_deg_s = avg_spd;
                                rep.smoothness_and_mechanics.max_angular_velocity_deg_s = max_spd;
                            }
                        }
                        if rep.tracking_analysis.max_on_target_streak_ms <= 0.0 {
                            if let Some(streak_ms) =
                                crate::gui::data::resolve_max_on_target_streak_ms(rep, Some(seq))
                            {
                                rep.tracking_analysis.max_on_target_streak_ms = streak_ms;
                                if let Some(ent) =
                                    self.sessions.iter_mut().find(|e| e.path.as_path() == path)
                                {
                                    ent.max_on_target_streak_ms = streak_ms;
                                }
                            }
                        }
                    }
                }
                Err(err) => {
                    self.current_report = None;
                    self.current_replay = None;
                    self.replay_error = None;
                    self.load_error = Some(format!(
                        "{} ({}): {}",
                        tr(self.lang, "JSON 解析失败", "JSON parse failed"),
                        path.display(),
                        err
                    ));
                }
            },
            Err(err) => {
                self.current_report = None;
                self.current_replay = None;
                self.replay_error = None;
                self.load_error = Some(format!(
                    "{} ({}): {}",
                    tr(self.lang, "文件读取失败", "File read failed"),
                    path.display(),
                    err
                ));
            }
        }
    }

    /// 读取当前对局的回放侧车并重建为可查询序列。
    ///
    /// 主报告 `replay_file` 为 `None`（旧会话 / 录制关闭）时返回 `(None, None)`，
    /// 面板只显示「本局无回放」说明，不会把缺失当成错误。
    fn read_replay_sidecar(&self, session_path: &Path) -> (Option<ReplaySequence>, Option<String>) {
        let Some(report) = self.current_report.as_ref() else {
            return (None, None);
        };
        let game_dir = self.effective_kovaaks_game_dir();
        let (mut replay, err) = load_replay_sidecar(session_path, report, self.lang);
        if let Some(seq) = replay.as_mut() {
            apply_scenario_map_to_sequence(seq, game_dir.as_deref());
        }
        (replay, err)
    }

    /// 清空当前选定的同项目对比对局
    fn clear_compare_session(&mut self) {
        self.compare_session_path = None;
        self.compare_report = None;
        self.compare_replay = None;
    }

    /// 加载指定的同项目历史对局作为对比基准（自动自愈旧版伪击杀并回填回放侧车准心移速）
    fn load_compare_session(&mut self, path: &Path) {
        if self.history_rows.iter().any(|row| {
            matches!(&row.id, RunId::Telemetry(p) if p == path) && row.evidence.had_pause
        }) {
            self.clear_compare_session();
            return;
        }
        let Ok(raw) = fs::read_to_string(path) else {
            self.clear_compare_session();
            return;
        };
        let Ok(mut report) = serde_json::from_str::<AiCoachSessionReport>(&raw) else {
            self.clear_compare_session();
            return;
        };
        if report.session_meta.integrity_check.pause_detected {
            self.clear_compare_session();
            return;
        }
        crate::gui::data::restore_fov_grid(&mut report);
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
        let (mut replay, _) = load_replay_sidecar(path, &report, self.lang);
        if let Some(seq) = replay.as_mut() {
            let game_dir = self.effective_kovaaks_game_dir();
            apply_scenario_map_to_sequence(seq, game_dir.as_deref());
        }
        if report.smoothness_and_mechanics.avg_angular_velocity_deg_s <= 0.05 {
            if let Some((avg_spd, max_spd)) =
                crate::gui::data::resolve_crosshair_angular_speed_deg_s(&report, replay.as_ref())
            {
                report.smoothness_and_mechanics.avg_angular_velocity_deg_s = avg_spd;
                report.smoothness_and_mechanics.max_angular_velocity_deg_s = max_spd;
            }
        }
        if report.tracking_analysis.max_on_target_streak_ms <= 0.0 {
            if let Some(streak_ms) =
                crate::gui::data::resolve_max_on_target_streak_ms(&report, replay.as_ref())
            {
                report.tracking_analysis.max_on_target_streak_ms = streak_ms;
            }
        }
        self.compare_session_path = Some(path.to_path_buf());
        self.compare_report = Some(report);
        self.compare_replay = replay;
    }

    /// 为指定练习项目初始化默认的自定义起止日期（取该场景最早与最新日期）
    fn init_custom_date_bounds_for_scenario(&mut self, scenario_name: &str) {
        let all = filter_same_scenario_entries(
            &self.sessions,
            scenario_name,
            ScenarioTimeScope::AllTime,
            0,
            "",
            "",
        );
        if let (Some(first), Some(last)) = (all.first(), all.last()) {
            if !first.date_day.is_empty() {
                self.custom_date_start = first.date_day.clone();
            }
            if !last.date_day.is_empty() {
                self.custom_date_end = last.date_day.clone();
            }
        }
    }

    /// 按需构建并缓存「同练习项目多局聚合」视图（缓存键未变时 0 磁盘 I/O）
    fn ensure_aggregated_view(&mut self) {
        if self.time_scope == ScenarioTimeScope::CurrentRun {
            return;
        }
        let Some(ref cur) = self.current_report else {
            self.aggregated_view = None;
            return;
        };
        let scen = &cur.session_meta.scenario_name;
        let scen_key = normalize_scenario_key(scen);
        let anchor_ms = self
            .sessions
            .iter()
            .filter(|s| normalize_scenario_key(&s.scenario_name) == scen_key)
            .map(|s| s.epoch_ms)
            .max()
            .unwrap_or(0);
        let latest_all = self.sessions.first().map(|s| s.epoch_ms).unwrap_or(0);
        let cache_key = format!(
            "{}|{:?}|{}|{}|{}|{}",
            scen_key,
            self.time_scope,
            self.custom_date_start.trim(),
            self.custom_date_end.trim(),
            self.sessions.len(),
            latest_all
        );
        if self.aggregated_cache_key.as_ref() == Some(&cache_key) {
            return;
        }

        let matched = filter_same_scenario_entries(
            &self.sessions,
            scen,
            self.time_scope,
            anchor_ms,
            &self.custom_date_start,
            &self.custom_date_end,
        );
        let mut backfilled: Vec<(PathBuf, f32)> = Vec::new();
        self.history_verdict = None;
        self.aggregated_view = if matched.is_empty() {
            None
        } else {
            load_and_aggregate_same_scenario(&matched, scen, &mut backfilled)
        };
        // 把侧车回填出的连击峰值写回 `sessions` 内存缓存：实现「单次懒回填、终身复用」，
        // 否则每次切换 1D/7D/30D/AllTime 都会重复解析同一份 `.replay.json`，
        // 且左侧历史列表与「历史进化」折线在用户点开该局之前一直显示 `—`。
        for (path, streak) in backfilled {
            if let Some(orig) = self.sessions.iter_mut().find(|s| s.path == path) {
                if orig.max_on_target_streak_ms <= 0.0 {
                    orig.max_on_target_streak_ms = streak;
                }
            }
        }
        self.aggregated_cache_key = Some(cache_key);
    }

    fn check_auto_exported_session(&mut self, latest_exported: Option<PathBuf>) {
        if let Some(path) = latest_exported {
            if self.last_seen_exported_path.as_ref() != Some(&path) && path.exists() {
                self.last_seen_exported_path = Some(path.clone());
                let fresh = !self.sessions.iter().any(|s| s.path == path);
                self.refresh_after_challenge = false;
                self.refresh_sessions();
                let id = RunId::Telemetry(path);
                self.select_history_run(id.clone());
                if fresh && self.active_page == PrimaryNavPage::History && self.settings.enable_animations {
                    self.celebration.live_export(id);
                }
            }
        }
    }

    /// 历史记录一级页面的**生产渲染入口**（`update` 分派与无头回归测试共用同一条链路）。
    ///
    /// 仅做页面绘制与交互意图收集：切 Tab / 载入其它对局 / 跳转评分页一律通过出参回传，
    /// 由调用方在 `update` 末尾统一原子提交，避免子视图直接篡改一级页面路由。
    fn render_history_page(
        &mut self,
        ctx: &egui::Context,
        requested_tab: &mut Option<ActiveTabId>,
        requested_session: &mut Option<PathBuf>,
        requested_rating_page: &mut bool,
    ) {
        let lang = self.lang;
        let foreground = super::motion::foreground(ctx);
        self.history_shell.sync_stage_selection();
        if matches!(self.history_shell.selected_run_id, Some(RunId::Official(_))) {
            self.time_scope = ScenarioTimeScope::CurrentRun;
        }

        let mut shell_action: Option<HistoryShellAction> = None;
        let active_scen_key = self
            .history_shell
            .active_scenario_key
            .clone()
            .or_else(|| {
                self.current_report
                    .as_ref()
                    .map(|r| normalize_scenario_key(&r.session_meta.scenario_name))
            })
            .or_else(|| self.history_rows.first().map(|r| r.scenario_key.clone()))
            .unwrap_or_default();
        let dual_pb = compute_dual_pb(&self.history_rows, &active_scen_key);
        let docked_drawer = should_dock_right_drawer(ctx.available_rect().width());

        if docked_drawer {
            super::history_shell::show_docked_drawer(
                ctx,
                self.history_shell.right_drawer_collapsed,
                |ui| {
                    render_history_right_drawer(
                        ui,
                        lang,
                        &self.history_rows,
                        &dual_pb,
                        &mut self.history_shell,
                        &mut shell_action,
                    );
                },
            );
        } else if self.history_shell.narrow_drawer_open {
            let avail = ctx.available_rect();
            let overlay_w = (avail.width() - 24.0).clamp(240.0, 320.0);
            let overlay_h = (avail.height() - 24.0).max(260.0);
            egui::Area::new(egui::Id::new("history_narrow_drawer_overlay"))
                .order(egui::Order::Foreground)
                .anchor(egui::Align2::RIGHT_TOP, Vec2::new(-10.0, 12.0))
                .show(ctx, |ui| {
                    egui::Frame::none()
                        .fill(palette::BG_PANEL)
                        .stroke(Stroke::new(1.0, palette::BORDER_STRONG))
                        .rounding(Rounding::same(8.0))
                        .inner_margin(Margin::symmetric(10.0, 10.0))
                        .show(ui, |ui| {
                            ui.set_width(overlay_w);
                            ui.set_max_height(overlay_h);
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(tr(lang, "对局记录列表", "Runs List"))
                                        .size(type_scale::CAPTION)
                                        .bold()
                                        .color(palette::TEXT_PRIMARY),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button("×").clicked() {
                                        self.history_shell.narrow_drawer_open = false;
                                    }
                                });
                            });
                            ui.add_space(4.0);
                            render_history_right_drawer(
                                ui,
                                lang,
                                &self.history_rows,
                                &dual_pb,
                                &mut self.history_shell,
                                &mut shell_action,
                            );
                        });
                });
        }

        let selected_row = self
            .history_shell
            .selected_run_id
            .as_ref()
            .and_then(|id| self.history_rows.iter().find(|r| &r.id == id))
            .cloned();
        let selected_is_paused = selected_row.as_ref().is_some_and(|r| r.evidence.had_pause)
            || self.current_report.as_ref().is_some_and(|r| r.session_meta.integrity_check.pause_detected);
        // A later official scan may identify pause evidence for an already-loaded comparison.
        if selected_is_paused || self.compare_session_path.as_ref().is_some_and(|path| {
            self.history_rows.iter().any(|row| {
                matches!(&row.id, RunId::Telemetry(p) if p == path) && row.evidence.had_pause
            })
        }) {
            self.clear_compare_session();
        }
        let weak_official_link = selected_row.as_ref().is_some_and(|r| {
            r.capabilities.perf_curve
                == Err(super::official_history::FeatureUnavailableReason::UnverifiedOfficialLink)
        });
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(palette::BG_ROOT)
                    .inner_margin(Margin::symmetric(14.0, 10.0)),
            )
            .show(ctx, |ui| {
                // 触发器在历史列表为空时也必须渲染，保证任何状态下页面都有一个可切换的项目名。
                let active_scen_display = self
                    .history_rows
                    .iter()
                    .find(|r| r.scenario_key == active_scen_key)
                    .map(|r| r.scenario_name.clone())
                    .unwrap_or_else(|| active_scen_key.clone());
                let official_scanning = self.official_history.is_scanning();
                let compare_allowed = !selected_is_paused && self.current_report.as_ref().is_some_and(|r| {
                    selected_row.as_ref().map_or_else(
                        || !is_backfill_coordinate_system(&r.accuracy_heatmap.coordinate_system),
                        |row| row.capabilities.compare.is_ok(),
                    )
                });
                self.history_commands(
                    ui,
                    &active_scen_display,
                    docked_drawer,
                    compare_allowed,
                    requested_session,
                );
                let is_agg_mode = self.time_scope != ScenarioTimeScope::CurrentRun;
                let score_selection = selected_row
                    .as_ref()
                    .filter(|_| !is_agg_mode && !weak_official_link && !selected_is_paused)
                    .and_then(|r| Some((&r.id, self.score_sectors.get(&r.id)?)));
                let review = self.score_review.selected(score_selection);
                let replay_compact_header = self.active_tab == ActiveTabId::Replay
                    && self
                        .replay_compact_header_override
                        .unwrap_or_else(|| ctx.screen_rect().height() < 920.0);
                // The live selection may await its paired .perf scan before a review exists.
                let celebration = if foreground
                    && (replay_compact_header || is_agg_mode || selected_is_paused || self.current_report.is_none())
                {
                    self.celebration.cancel();
                    None
                } else {
                    self.celebration.frame(
                        selected_row.as_ref().map(|r| &r.id),
                        review.as_deref(),
                        super::motion::animations_enabled(ctx),
                        foreground,
                        ctx.input(|i| i.time),
                    )
                };
                if let Some(frame) = celebration {
                    let remaining = Duration::from_secs_f32(frame.duration - frame.elapsed);
                    ctx.request_repaint_after(Duration::from_millis(16).min(remaining));
                }
                self.history_shell.perf_curve.score_review_pending = self.score_review.pending();
                if foreground && self.history_shell.perf_curve.score_review_pending {
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                }
                let selected_official_row = selected_row
                    .as_ref()
                    .filter(|r| matches!(r.id, RunId::Official(_)))
                    .cloned();
                let merged_telemetry_perf_path = selected_row
                    .as_ref()
                    .filter(|r| matches!(r.id, RunId::Telemetry(_)))
                    .and_then(|r| r.chart_perf_path().map(Path::to_path_buf));
                let official_perf_res = selected_official_row
                    .as_ref()
                    .and_then(|row| row.evidence.perf_path.as_deref())
                    .or_else(|| {
                        merged_telemetry_perf_path
                            .as_deref()
                            .filter(|_| !is_agg_mode)
                    })
                    .map(|p| self.official_history.load_perf_timeline(p));

                let prior_accuracy = if self.history_shell.perf_curve.extra.prior_accuracy && !is_agg_mode && !selected_is_paused
                {
                    selected_row
                        .as_ref()
                        .and_then(|r| r.chart_perf_path())
                        .and_then(|p| self.official_history.prior_accuracy(p))
                } else {
                    None
                };
                let review = review.as_deref();
                let celebration = celebration.as_ref();
                let f1_active = !replay_compact_header && !is_agg_mode && !selected_is_paused && selected_row.is_some();
                let f1_is_pb: Option<bool> = if let Some(r) = review {
                    Some(r.overall_pb.is_some() || r.all_purple)
                } else if self.history_shell.perf_curve.score_review_pending {
                    None
                } else {
                    Some(false)
                };
                let f1_started = self.history_shell.f1_reveal.sync_run(
                    selected_row.as_ref().filter(|_| f1_active).map(|r| &r.id),
                    self.settings.f1_reveal_trigger,
                    super::motion::animations_enabled(ctx),
                    f1_is_pb,
                    foreground,
                );
                let f1_score_known = review.is_some() || selected_official_row.as_ref().map_or_else(
                    || {
                        self.current_report
                            .as_ref()
                            .and_then(|r| super::data::measured_score(&r.session_meta.integrity_check))
                            .is_some()
                    },
                    |row| !row.is_empty_run && row.score.is_finite(),
                );
                let f1_final_score: Option<f64> = if let Some(r) = review {
                    Some(r.actual)
                } else if let Some(row) = selected_official_row.as_ref() {
                    f1_score_known.then_some(f64::from(row.score))
                } else {
                    self.current_report
                        .as_ref()
                        .and_then(|r| super::data::measured_score(&r.session_meta.integrity_check))
                        .map(f64::from)
                };
                let (f1_rank, f1_rank_total) = selected_row.as_ref()
                    .filter(|_| f1_active)
                    .and_then(|row| self.history_shell.f1_reveal.scenario_rank(
                        row, f1_final_score?, &self.history_rows))
                    .unzip();
                // The all-history podium can include this run or a later one.
                // Only the verified comparison cohort can establish the pre-run PB.
                let f1_pb_score = review.and_then(|r| r.prior_pb_splits[2]);
                let f1_duration_sec: Option<f64> = review
                    .map(|r| r.sectors[2].end as f64)
                    .filter(|&d| d > 0.0)
                    .or_else(|| {
                        official_perf_res
                            .as_ref()
                            .and_then(|res| res.as_ref().ok())
                            .map(|d| d.summary.duration_sec)
                            .filter(|d| d.is_finite() && *d > 0.0)
                    })
                    .or_else(|| {
                        selected_row
                            .as_ref()
                            .and_then(|r| r.duration_sec)
                            .filter(|d| d.is_finite() && *d > 0.0)
                    });
                let f1_inputs = if let Some(r) = review {
                    let d = (r.sectors[2].end as f64).max(1.0);
                    let s0 = r.sectors[0].observed.then_some(r.sectors[0].current);
                    let s1 = s0.filter(|_| r.sectors[1].observed).map(|v| v + r.sectors[1].current);
                    let s2 = Some(r.actual);
                    super::f1_reveal::F1RevealInputs {
                        duration_sec: d,
                        sector_ends_sec: [
                            r.sectors[0].end as f64,
                            r.sectors[1].end as f64,
                            d,
                        ],
                        sector_cum_scores: [s0, s1, s2],
                        pb_cum_scores: r.prior_pb_splits,
                        verdicts: std::array::from_fn(|i| {
                            super::f1_reveal::F1Verdict::from_sector(
                                r.sectors[i].observed,
                                r.sectors[i].is_pb,
                                r.sectors[i].pace,
                            )
                        }),
                    }
                } else {
                    super::f1_reveal::F1RevealInputs::fallback(
                        f1_final_score,
                        f1_duration_sec,
                        f1_pb_score,
                        [super::f1_reveal::F1Verdict::Muted; 3],
                    )
                };
                let f1_frame = f1_active.then(|| {
                    let dt = if f1_started {
                        0.
                    } else {
                        ctx.input(|i| i.stable_dt).min(0.05)
                    };
                    let frame = self.history_shell.f1_reveal.advance_and_sample(
                        dt,
                        &f1_inputs,
                        self.settings.f1_roll_secs,
                        self.settings.f1_hold_secs,
                        self.settings.f1_sector_bar_mode,
                        foreground,
                    );
                    if foreground && !frame.finished {
                        ctx.request_repaint();
                    }
                    frame
                });
                let f1_scenario_name = selected_row
                    .as_ref()
                    .map(|r| r.scenario_name.as_str())
                    .unwrap_or(&active_scen_display);
                let f1_meta = super::f1_reveal::F1CardMeta {
                    rank: f1_rank,
                    rank_total: f1_rank_total,
                    scenario_name: f1_scenario_name,
                    duration_sec: f1_duration_sec,
                    pb_score: f1_pb_score,
                    score_known: f1_score_known,
                    can_replay: foreground && super::motion::animations_enabled(ctx) && f1_active,
                };
                let f1_pair = f1_frame.as_ref().map(|f| (&f1_meta, f));
                if self.settings.history_right_drawer_collapsed
                    != self.history_shell.right_drawer_collapsed
                {
                    self.settings.history_right_drawer_collapsed =
                        self.history_shell.right_drawer_collapsed;
                    if let Err(err) = save_app_settings(&self.data_root, &self.settings) {
                        self.settings_feedback = Some((true, err));
                    }
                    ctx.request_repaint();
                }
                render_scenario_popup(
                    ui,
                    lang,
                    &self.history_rows,
                    &mut self.history_shell,
                    &mut shell_action,
                    official_scanning,
                );
                ui.add_space(4.0);
                let page_scroll_viewport_h = ui.available_height().max(260.0);
                egui::ScrollArea::vertical()
                    .id_source("history_page_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if let Some(ref off_row) = selected_official_row {
                            render_official_summary_header(
                                ui,
                                lang,
                                off_row,
                                &dual_pb,
                                self.history_shell.official_degraded_tab,
                                f1_pair,
                                &mut shell_action,
                            );
                            ui.add_space(8.0);
                            if self.history_shell.official_degraded_tab.is_some() {
                                render_official_degradation_card(
                                    ui,
                                    lang,
                                    &self.history_rows,
                                    off_row,
                                    &off_row.capabilities,
                                    &mut shell_action,
                                );
                            } else {
                                let curve_action = history_stage(
                                    ui,
                                    lang,
                                    &mut self.history_shell,
                                    &self.history_rows,
                                    &active_scen_key,
                                    &dual_pb,
                                    &mut shell_action,
                                    Some(off_row),
                                    None,
                                    review.is_some(),
                                    |ui, row, state, focus| {
                                        super::official_detail::render_metrics(
                                            ui,
                                            lang,
                                            row,
                                            official_perf_res.as_ref(),
                                            state,
                                            None,
                                            review,
                                            false,
                                            true,
                                            None,
                                            f1_frame.as_ref(),
                                            super::official_detail::References {
                                                prior: prior_accuracy.as_deref(),
                                                view: None,
                                                local_counts: None,
                                            },
                                            focus,
                                        )
                                    },
                                );
                                if curve_action.settings_changed || curve_action.window_changed {
                                    if curve_action.settings_changed {
                                        self.history_shell
                                            .perf_curve
                                            .apply_to_settings(&mut self.settings);
                                    }
                                    if curve_action.window_changed {
                                        self.history_shell
                                            .perf_curve
                                            .apply_window_to_settings(&mut self.settings);
                                    }
                                    let _ = save_app_settings(&self.data_root, &self.settings);
                                }
                            }
                            return;
                        }

                        if let Some(err) = &self.load_error {
                            render_error_banner(ui, err, lang);
                            return;
                        }

                        let Some(scen_name) = self
                            .current_report
                            .as_ref()
                            .map(|r| r.session_meta.scenario_name.clone())
                        else {
                            let (game_connected, diag_opt) = self
                                .shared_state
                                .lock()
                                .ok()
                                .map(|st| {
                                    (
                                        !matches!(st.status, CollectorStatus::WaitingForGame),
                                        st.collector_diagnostic.clone(),
                                    )
                                })
                                .unwrap_or((false, None));
                            let game_dir_ok = self
                                .effective_kovaaks_game_dir()
                                .as_deref()
                                .map(is_valid_kovaaks_game_dir)
                                .unwrap_or(false);
                            let diag_hint = diag_opt
                                .as_ref()
                                .map(|d| collector_diagnostic_text(d, lang).1);
                            let empty_ctx = EmptyStateContext {
                                sessions_dir: &self.sessions_dir,
                                game_connected,
                                game_dir_ok,
                                diagnostic_hint: diag_hint.as_deref(),
                            };
                            match render_empty_state(ui, &empty_ctx, lang) {
                                Some(EmptyStateAction::OpenOnboarding) => {
                                    self.open_onboarding_guide(false);
                                }
                                Some(EmptyStateAction::OpenSettings) => {
                                    self.active_page = PrimaryNavPage::Settings;
                                }
                                Some(EmptyStateAction::RefreshList) => {
                                    self.refresh_sessions();
                                }
                                None => {}
                            }
                            return;
                        };

                        // 场景元信息栏
                        let current_run_highlights = if !is_agg_mode && !selected_is_paused {
                            selected_row
                                .as_ref()
                                .and_then(|r| self.sector_bests.get(&r.id))
                                .cloned()
                        } else {
                            None
                        };
                        if self.time_scope != ScenarioTimeScope::CurrentRun && self.aggregated_view.is_none() {
                            render_empty_scope_notice(
                                ui,
                                lang,
                                &scen_name,
                                self.time_scope,
                                &mut self.time_scope,
                                &mut self.aggregated_cache_key,
                            );
                            return;
                        }

                        let active_agg = if self.time_scope != ScenarioTimeScope::CurrentRun {
                            self.aggregated_view.as_ref()
                        } else {
                            None
                        };

                        let Some(base_report) = self.current_report.as_ref() else {
                            return;
                        };
                        let report = active_agg.map(|v| &v.report).unwrap_or(base_report);
                        let agg_run_count = active_agg.map(|v| v.run_count).unwrap_or(1);
                        let cur_replay_for_kpi = if active_agg.is_none() {
                            self.current_replay.as_ref()
                        } else {
                            None
                        };

                        let is_single_incomplete = is_single_run_incomplete(active_agg.is_some(), report)
                            || (active_agg.is_none() && selected_is_paused);
                        if !is_single_incomplete {
                            let key = format!(
                                "{:?}|{:?}|{}",
                                self.time_scope, self.aggregated_cache_key, self.grip_style_input
                            );
                            if !self
                                .history_verdict
                                .as_ref()
                                .is_some_and(|(l, k, _)| *l == lang && *k == key)
                            {
                                let insights = crate::gui::local_insights::compute_local_session_insights(
                                    report,
                                    self.cached_sensitivity_meta.as_ref(),
                                    &self.grip_style_input,
                                    lang,
                                );
                                self.history_verdict = Some((lang, key, insights));
                            }
                        }
                        // 顶部核心数据：大字体或小屏回放时默认收起为单行紧凑摘要，腾出完整的 16:9 回放画布高度
                        if replay_compact_header {
                            ui.horizontal(|ui| {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .small_button(tr(lang, "展开顶部指标", "Expand KPIs"))
                                        .clicked()
                                    {
                                        self.replay_compact_header_override = Some(false);
                                    }
                                    let mut label = format!(
                                        "Score {}  ·  Acc {}  ·  {} {}",
                                        super::data::measured_score(&report.session_meta.integrity_check).map_or_else(|| "—".into(), |v| format!("{v:.1}")),
                                        super::data::evidenced_accuracy(report).map_or_else(|| "—".into(), |v| format!("{v:.1}%")),
                                        report.overall_summary.kills_total,
                                        tr(lang, "击杀", "kills")
                                    );
                                    if let Some(c) = &self.compare_report {
                                        label.push_str(&format!(
                                            "  ·  vs {}",
                                            super::data::measured_score(&c.session_meta.integrity_check).map_or_else(|| "—".into(), |v| format!("{v:.1}"))
                                        ));
                                    }
                                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                        ui.add(egui::Label::new(RichText::new(&label).size(12.)).truncate())
                                            .on_hover_text(label);
                                    });
                                });
                            });
                        } else {
                            let highlights = current_run_highlights.as_ref().filter(|_| {
                                review.is_none() && !self.history_shell.perf_curve.score_review_pending
                            });
                            let window = self.history_shell.perf_curve.window_sec;
                            render_session_header_bar(
                                ui,
                                report,
                                lang,
                                active_agg,
                                highlights,
                                window,
                                &mut self.history_shell.metadata_modal_open,
                                selected_is_paused && active_agg.is_none(),
                            );
                            let a = render_global_kpi_ribbon(
                                ui,
                                report,
                                cur_replay_for_kpi,
                                lang,
                                active_agg,
                                (self.compare_report.as_ref(), self.compare_replay.as_ref()),
                                review,
                                celebration,
                                self.history_verdict
                                    .as_ref()
                                    .filter(|_| !is_single_incomplete)
                                    .map(|(_, _, v)| v),
                                highlights.and_then(|h| h.get(window)),
                                if active_agg.is_none() { f1_pair } else { None },
                                selected_is_paused && active_agg.is_none(),
                            );
                            if a.replay_f1 {
                                self.history_shell.f1_reveal.replay();
                                ctx.request_repaint();
                            }
                            if a.go_rating {
                                self.active_page = PrimaryNavPage::Rating;
                                if active_agg.is_none() {
                                    self.rating_state.scope = crate::gui::pages::RatingTimeScope::SingleSession;
                                }
                            }
                            if let Some(id) = a.jump_to_replay_shot {
                                self.pending_replay_shot = Some(id);
                            }
                            if let Some(win) = a.jump_to_replay_window {
                                self.pending_replay_window = Some(win);
                            }
                            if let Some(jump) = a.jump_to_shot {
                                self.pending_shot_jump = Some(jump);
                            }
                            if let Some(cmp_rep) = self.compare_report.as_ref() {
                                let base_metrics =
                                    crate::gui::comparison_insights::CompareMetrics::from_report(cmp_rep);
                                let cur_metrics =
                                    crate::gui::comparison_insights::CompareMetrics::from_report(report);
                                let conclusions =
                                    crate::gui::comparison_insights::generate_preset_conclusions_i18n(
                                        &base_metrics,
                                        &cur_metrics,
                                        lang,
                                    );
                                let cur_ts = format_timestamp_short(&report.session_meta.timestamp_utc);
                                let cmp_ts = format_timestamp_short(&cmp_rep.session_meta.timestamp_utc);
                                let cmp_subtitle = if lang == UiLang::Zh {
                                    format!(
                                        "{} ({}) vs 对比基准 ({})",
                                        if active_agg.is_some() {
                                            "当前聚合均值"
                                        } else {
                                            "当前对局"
                                        },
                                        cur_ts,
                                        cmp_ts
                                    )
                                } else {
                                    format!(
                                        "{} ({}) vs Baseline ({})",
                                        if active_agg.is_some() {
                                            "Aggregated Mean"
                                        } else {
                                            "Current Run"
                                        },
                                        cur_ts,
                                        cmp_ts
                                    )
                                };
                                ui.add_space(8.0);
                                crate::gui::comparison_insights::render_conclusions_card(
                                    ui,
                                    &conclusions,
                                    lang,
                                    Some(&cmp_subtitle),
                                    "history_h2h_comparison_insights_scroll",
                                );
                            }
                            if self.show_compare_detail_table {
                                if let Some(cmp_rep) = self.compare_report.as_ref() {
                                    ui.add_space(8.0);
                                    render_head_to_head_comparison_panel(
                                        ui,
                                        lang,
                                        report,
                                        cur_replay_for_kpi,
                                        cmp_rep,
                                        self.compare_replay.as_ref(),
                                        active_agg.is_some(),
                                    );
                                }
                            }
                            if self.active_tab == ActiveTabId::Replay {
                                ui.horizontal(|ui| {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui
                                            .small_button(tr(
                                                lang,
                                                "收起顶部指标以放大回放",
                                                "Compact Header for Replay",
                                            ))
                                            .clicked()
                                        {
                                            self.replay_compact_header_override = Some(true);
                                        }
                                    });
                                });
                            }
                            ui.add_space(10.0);
                        }

                        if !replay_compact_header && !self.history_rows.is_empty() {
                            let curve_action = history_stage(
                                ui,
                                lang,
                                &mut self.history_shell,
                                &self.history_rows,
                                &active_scen_key,
                                &dual_pb,
                                &mut shell_action,
                                selected_row.as_ref().filter(|_| !is_agg_mode),
                                current_run_highlights.as_ref(),
                                review.is_some(),
                                |ui, perf_row, state, focus| {
                                    let can_replay_win = self
                                        .current_replay
                                        .as_ref()
                                        .filter(|r| r.is_playable())
                                        .zip(self.current_report.as_ref())
                                        .is_some_and(|(r, rep)| {
                                            current_run_highlights
                                                .as_ref()
                                                .and_then(|h| h.get(state.window_sec))
                                                .is_some_and(|hl| {
                                                    r.window_time_ms(hl.start_sec as u32, hl.end_sec as u32, rep)
                                                        .is_some()
                                                })
                                        });
                                    let view = if state.extra.view_speed {
                                        self.selected_session_path
                                            .as_deref()
                                            .zip(self.current_report.as_ref())
                                            .zip(self.current_replay.as_ref())
                                            .zip(official_perf_res.as_ref().and_then(|p| p.as_ref().ok()))
                                            .and_then(|(((path, rep), r), d)| {
                                                let record = self
                                                    .official_history
                                                    .chart_record(perf_row.chart_perf_path()?)?;
                                                super::official_detail::view_speed::for_score_clock(
                                                    perf_row,
                                                    path,
                                                    rep,
                                                    r,
                                                    d,
                                                    std::slice::from_ref(record),
                                                )
                                            })
                                    } else {
                                        None
                                    };
                                    let local_counts = self
                                        .selected_session_path
                                        .as_deref()
                                        .zip(self.current_report.as_ref())
                                        .zip(self.current_replay.as_ref())
                                        .and_then(|((path, rep), r)| {
                                            r.count_timeline.as_ref()?;
                                            let record = self
                                                .official_history
                                                .chart_record(perf_row.chart_perf_path()?)?;
                                            Some(super::official_detail::local_counts::LocalCountContext {
                                                loaded_path: path,
                                                report: rep,
                                                replay: r,
                                                record,
                                            })
                                        });
                                    super::official_detail::render_metrics(
                                        ui,
                                        lang,
                                        perf_row,
                                        official_perf_res.as_ref(),
                                        state,
                                        current_run_highlights.as_ref(),
                                        review,
                                        can_replay_win,
                                        false,
                                        celebration,
                                        if active_agg.is_none() { f1_frame.as_ref() } else { None },
                                        super::official_detail::References {
                                            prior: prior_accuracy.as_deref(),
                                            view,
                                            local_counts,
                                        },
                                        focus,
                                    )
                                },
                            );
                            if let Some(win) = curve_action.replay_window {
                                self.pending_replay_window = Some(win);
                            }
                            if curve_action.settings_changed || curve_action.window_changed {
                                if curve_action.settings_changed {
                                    self.history_shell
                                        .perf_curve
                                        .apply_to_settings(&mut self.settings);
                                }
                                if curve_action.window_changed {
                                    self.history_shell
                                        .perf_curve
                                        .apply_window_to_settings(&mut self.settings);
                                }
                                let _ = save_app_settings(&self.data_root, &self.settings);
                            }
                            ui.add_space(10.0);
                        }

                        // 功能标签栏（支持中英文瞬时切换；「回放」为最后一页）
                        // 简洁模式只保留 Heatmap / Replay 两个入口，
                        // 逐发时序与高阶图表入口（Polar8Way / ReactionFitts / MechanicsFatigue）仅在专业模式显示。
                        let is_simple_mode = self.ui_mode.is_simple();
                        if is_simple_mode
                            && !matches!(self.active_tab, ActiveTabId::Heatmap | ActiveTabId::Replay)
                        {
                            self.active_tab = ActiveTabId::Heatmap;
                        }
                        let tab_titles: Vec<(ActiveTabId, &str)> = if is_simple_mode {
                            vec![
                                (
                                    ActiveTabId::Heatmap,
                                    tr(lang, "热力图 & 结论", "Heatmap & Insights"),
                                ),
                                (ActiveTabId::Replay, tr(lang, "回放", "Replay")),
                            ]
                        } else {
                            vec![
                                (
                                    ActiveTabId::Heatmap,
                                    tr(lang, "热力图 & 结论", "Heatmap & Insights"),
                                ),
                                (
                                    ActiveTabId::Polar8Way,
                                    tr(lang, "八方向雷达", "8-Way Polar"),
                                ),
                                (
                                    ActiveTabId::ReactionFitts,
                                    tr(lang, "反应 & 动力学", "Reaction & Kinetics"),
                                ),
                                (
                                    ActiveTabId::MechanicsFatigue,
                                    tr(lang, "平滑 & 疲劳", "Smoothness & Fatigue"),
                                ),
                                (
                                    ActiveTabId::TimelineInspector,
                                    tr(lang, "逐发时序", "Shot Timeline"),
                                ),
                                (
                                    ActiveTabId::Progression,
                                    tr(lang, "历史进化", "Progression"),
                                ),
                                (ActiveTabId::Replay, tr(lang, "回放", "Replay")),
                            ]
                        };
                        render_tab_bar(
                            ui, &mut self.active_tab, &tab_titles, report, active_agg,
                            cur_replay_for_kpi, lang,
                        );
                        ui.add_space(10.0);

                        // 标签页主体
                        let insights_for_tab = if !is_single_incomplete {
                            self.history_verdict.as_ref().map(|(_, _, ins)| ins)
                        } else {
                            None
                        };
                        let mut ctx_state = TabSharedContext {
                            selected_shot_id: &mut self.selected_shot_id,
                            requested_replay_shot: &mut self.pending_replay_shot,
                            requested_replay_window: &mut self.pending_replay_window,
                            requested_tab,
                            requested_session_path: requested_session,
                            current_session_path: self.selected_session_path.as_deref(),
                            all_sessions: &self.sessions,
                            lang,
                            is_simple_mode,
                            insights: insights_for_tab,
                            requested_rating_page,
                            requested_shot_jump: &mut self.pending_shot_jump,
                            is_aggregated_view: active_agg.is_some(),
                            aggregated_run_count: agg_run_count,
                            replay: self.current_replay.as_ref(),
                            replay_error: self.replay_error.as_deref(),
                            compare_report: self.compare_report.as_ref(),
                            compare_replay: self.compare_replay.as_ref(),
                        };

                        match self.active_tab {
                            ActiveTabId::Heatmap => self.tab_heatmap.ui(ui, report, &mut ctx_state),
                            ActiveTabId::Polar8Way => self.tab_polar.ui(ui, report, &mut ctx_state),
                            ActiveTabId::ReactionFitts => self.tab_reaction.ui(ui, report, &mut ctx_state),
                            ActiveTabId::MechanicsFatigue => self.tab_mechanics.ui(ui, report, &mut ctx_state),
                            ActiveTabId::TimelineInspector => self.tab_timeline.ui(ui, report, &mut ctx_state),
                            ActiveTabId::Progression => self.tab_progression.ui(ui, report, &mut ctx_state),
                            ActiveTabId::Replay => {
                                self.tab_replay
                                    .set_viewport_height_hint(Some(page_scroll_viewport_h));
                                self.tab_replay.ui(ui, report, &mut ctx_state);
                                if self.tab_replay.sync_to_settings(&mut self.settings) {
                                    let _ = save_app_settings(&self.data_root, &self.settings);
                                }
                            }
                        }
                    });
            });
        if let Some(action) = shell_action {
            self.apply_history_shell_action(action);
        }
    }
}

fn render_sleep_mask(
    lang: UiLang,
    preview_trigger: egui::Id,
    ctx: &egui::Context,
    mem_hz: u32,
    raw_hz: u32,
    live: Option<(f32, u32, u32)>,
) -> bool {
    use super::motion::{animations_enabled, panel_reveal, MotionTokens};
    let mut exit_preview = false;
    let preview = live.is_none();
    let animated = super::motion::foreground(ctx) && animations_enabled(ctx);
    // 真实挑战只保留 500 ms 读数刷新，不启动逐帧动画。
    ctx.request_repaint_after(Duration::from_millis(if preview && animated {
        33
    } else {
        500
    }));
    let alpha = if preview {
        panel_reveal(
            ctx,
            egui::Id::new("sleep-preview"),
            preview_trigger,
            MotionTokens::SLEEP_FADE_SEC,
        )
        .0
    } else {
        1.
    };
    let pulse = if animated {
        ctx.input(|i| (i.time * std::f64::consts::FRAC_PI_2).sin() as f32 * 0.5 + 0.5)
    } else {
        0.5
    };
    egui::CentralPanel::default()
        .frame(egui::Frame::none().fill(Color32::from_rgb(10, 11, 14)))
        .show(ctx, |ui| {
            ui.multiply_opacity(alpha);
            ui.add_space(
                ((ui.available_height() - if preview { 164. } else { 122. }) * 0.5).max(0.),
            );
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 12.;
                let (dot, _) = ui.allocate_exact_size(Vec2::splat(24.), Sense::hover());
                ui.painter().circle_filled(
                    dot.center(),
                    8. + 4. * pulse,
                    palette::tint(palette::GREEN, (18. + 24. * pulse) as u8),
                );
                ui.painter().circle_filled(dot.center(), 5., palette::GREEN);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "游戏挑战进行中 · UI 已进入静默休眠",
                        "Challenge in progress · UI asleep",
                    ))
                    .size(type_scale::PAGE_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new(format!(
                        "{} {mem_hz} Hz    ·    Raw Input {raw_hz} Hz",
                        tr(lang, "内存采样", "Memory"),
                    ))
                    .size(type_scale::BODY)
                    .monospace()
                    .color(palette::TEXT_SECONDARY),
                );
                let readings = match live {
                    Some((elapsed, shots, hits)) => {
                        let acc = if shots > 0 {
                            format!(" ({:.1}%)", 100. * hits as f32 / shots as f32)
                        } else {
                            String::new()
                        };
                        format!(
                            "{} {elapsed:.1}s    ·    {} {hits}/{shots}{acc}",
                            tr(lang, "耗时", "Elapsed"),
                            tr(lang, "命中", "Hits")
                        )
                    }
                    None => tr(
                        lang,
                        "模拟预览 · 耗时 — · 命中 —",
                        "Preview · Elapsed — · Hits —",
                    )
                    .to_owned(),
                };
                ui.label(
                    RichText::new(readings)
                        .size(type_scale::BODY)
                        .color(palette::TEXT_SECONDARY),
                );
                if preview
                    && ui
                        .add(
                            egui::Button::new(
                                RichText::new(tr(
                                    lang,
                                    "退出模拟并返回分析界面",
                                    "Exit preview and return to analysis",
                                ))
                                .bold()
                                .color(palette::on_accent_text()),
                            )
                            .fill(palette::accent())
                            .rounding(6.),
                        )
                        .clicked()
                {
                    exit_preview = true;
                    ctx.request_repaint();
                }
            });
        });
    exit_preview
}

#[cfg(test)]
#[test]
fn motion_sleep_preview_is_the_only_mask_with_an_exit_button() {
    let ctx = egui::Context::default();
    configure_visuals_and_fonts(&ctx);
    for i in 0..6 {
        let preview = i == 5;
        let input = egui::RawInput {
            time: Some(i as f64),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            super::motion::sync_context_config(ctx, !preview);
            let live = (!preview).then_some((9.5, 10, 8));
            assert!(!render_sleep_mask(
                UiLang::Zh,
                egui::Id::NULL,
                ctx,
                500,
                1000,
                live
            ));
        });
        let has_text = |needle: &str| {
            out.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text().contains(needle))
        })
        };
        assert_eq!(has_text("退出模拟并返回分析界面"), preview);
        assert_eq!(has_text("8/10 (80.0%)"), !preview);
        if i >= 2 {
            let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            assert!(
                delay >= Duration::from_millis(450) && delay <= Duration::from_millis(500),
                "{delay:?}"
            );
        }
    }
}

impl eframe::App for KovaaksCoachApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update_ui(ctx);
    }
}

impl KovaaksCoachApp {
    /// Shared native/headless update entry; background policy is tested on this path.
    fn update_ui(&mut self, ctx: &egui::Context) {
        super::motion::sync_context_config(ctx, self.settings.enable_animations);
        let (minimized, focused) = super::motion::window_activity(ctx);
        // Also freeze playback on the frame that handles a tray hide or close.
        let initially_foreground = focused && !self.hidden_in_tray
            && !ctx.input(|i| i.viewport().close_requested());
        self.celebration.set_foreground(initially_foreground, ctx.input(|i| i.time));
        if !initially_foreground {
            self.tab_replay.pause_for_background();
        }
        if super::exit::handle(
            ctx,
            &self.monitor.shutdown,
            self.monitor.follow_kovaaks_enabled.load(Ordering::Acquire),
            &mut self.hidden_in_tray,
            self.lang,
        ) {
            return;
        }
        let wake_req = self
            .monitor
            .show_window_request
            .swap(SHOW_REQ_NONE, Ordering::AcqRel);
        if wake_req != SHOW_REQ_NONE {
            self.hidden_in_tray = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            if wake_req == SHOW_REQ_FOREGROUND {
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        let hidden = self.hidden_in_tray || minimized;
        let foreground = !hidden && focused;
        if foreground != initially_foreground {
            self.celebration.set_foreground(foreground, ctx.input(|i| i.time));
        }

        // 首帧确保将持久化的字体缩放倍率写入 egui::Context；之后同步 Ctrl + / Ctrl - / Ctrl 0 快捷键缩放
        if !self.font_scale_synced_once {
            ctx.set_zoom_factor(self.applied_font_scale);
            self.font_scale_synced_once = true;
        } else {
            let current_zoom = ctx.zoom_factor();
            if (current_zoom - self.applied_font_scale).abs() > 0.005 {
                let clamped = normalize_ui_font_scale(current_zoom);
                self.apply_ui_font_scale(ctx, clamped);
            }
        }

        let (status, mem_hz, raw_hz, latest_exported) = {
            match self.shared_state.lock() {
                Ok(guard) => (
                    guard.status.clone(),
                    guard.memory_hz,
                    guard.raw_input_hz,
                    guard.latest_exported_session.clone(),
                ),
                Err(_) => (CollectorStatus::WaitingForGame, 0, 0, None),
            }
        };

        // 真实挑战优先于预览，暂停分析页重绘，仅低频更新读数。
        if let CollectorStatus::InChallenge {
            elapsed_sec,
            shots,
            hits,
        } = status
        {
            self.celebration.cancel();
            // Consume the previous run's delayed export without disk work or live playback.
            if latest_exported.is_some() && latest_exported != self.last_seen_exported_path {
                self.last_seen_exported_path = latest_exported;
                self.refresh_after_challenge = true;
            }
            // 进入对局休眠模式时清理 AI 教练页的二级说明/确认子弹窗状态，
            // 避免对局结束后子弹窗带着旧状态重新出现。
            self.coach_export_page.reset_transient_ui();
            self.sleep_preview_open = false;
            if hidden {
                ctx.request_repaint_after(Duration::from_millis(1000));
                return;
            }
            render_sleep_mask(
                self.lang,
                self.sleep_preview_trigger,
                ctx,
                mem_hz,
                raw_hz,
                Some((elapsed_sec, shots, hits)),
            );
            return;
        }
        if self.sleep_preview_open && !hidden {
            if render_sleep_mask(
                self.lang,
                self.sleep_preview_trigger,
                ctx,
                mem_hz,
                raw_hz,
                None,
            ) {
                self.sleep_preview_open = false;
            }
            return;
        }

        // 轮询 GitHub 自动更新后台结果与重启请求
        if self.updater.schedule_pending_restart(&self.data_root, &mut self.settings) {
            self.monitor.shutdown.request();
            ctx.request_repaint();
            return;
        }
        if foreground && self.updater.is_busy() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }

        // 轮询原生文件夹选择对话框异步结果
        if self.folder_picker_busy {
            if foreground {
                ctx.request_repaint_after(Duration::from_millis(120));
            }
            let picked = self
                .folder_picker_result
                .lock()
                .ok()
                .and_then(|mut g| g.take());
            if let Some(res) = picked {
                self.folder_picker_busy = false;
                let target = self.folder_picker_target;
                self.folder_picker_target = FolderPickerTarget::SettingsSave;
                match res {
                    Ok(Some(chosen)) => match target {
                        FolderPickerTarget::SettingsSave => {
                            self.apply_new_data_save_dir(chosen, false);
                        }
                        FolderPickerTarget::OnboardingSave => {
                            self.onboarding.save_dir_input =
                                chosen.to_string_lossy().into_owned();
                            self.onboarding.feedback = None;
                        }
                        FolderPickerTarget::OnboardingGame => {
                            self.onboarding.game_dir_input =
                                chosen.to_string_lossy().into_owned();
                            self.onboarding.feedback = None;
                        }
                    },
                    Ok(None) => {}
                    Err(err) => {
                        if self.onboarding.open {
                            self.onboarding.feedback = Some((true, err));
                        } else {
                            self.settings_feedback = Some((true, err));
                        }
                    }
                }
            }
        }

        // 非对局状态：低频检查后台新导出报告、官方历史扫描结果并按需更新同项目聚合视图
        if self.official_history.poll_updates() {
            super::official_detail::invalidate_selected_metrics(ctx);
            self.rebuild_history_rows();
        }
        self.check_auto_exported_session(latest_exported);
        if std::mem::take(&mut self.refresh_after_challenge) {
            self.refresh_sessions();
        }
        ctx.request_repaint_after(Duration::from_millis(1000));
        if hidden {
            return;
        }
        if self.active_page == PrimaryNavPage::History {
            self.ensure_aggregated_view();
        }

        // 1. 一级导航与采集状态
        let pending_count = self
            .coach_export_page
            .count_pending_unexported(&self.sessions);
        if self.active_page == PrimaryNavPage::AiCoach
            && self.nav_ai_coach_badge_count(pending_count) > 0
        {
            self.mark_ai_coach_badge_seen();
        }
        self.render_primary_nav_rail(ctx, &status, mem_hz, raw_hz, pending_count);
        if foreground && self.active_page != PrimaryNavPage::History {
            self.celebration.cancel();
        }

        // 2. 分派当前一级页面
        let mut requested_tab: Option<ActiveTabId> = None;
        let mut requested_session: Option<PathBuf> = None;
        let mut requested_rating_page = false;

        let page_rect = ctx.available_rect();
        if self.last_rendered_page != self.active_page {
            self.last_rendered_page = self.active_page;
            self.page_switch = Some(egui::Id::new(ctx.frame_nr()));
        }
        match self.active_page {
            PrimaryNavPage::Overview => {
                let active_rx = self.coach_export_page.active_prescription().cloned();
                let actions = render_overview_page(
                    ctx,
                    self.lang,
                    &self.sessions,
                    self.selected_session_path.as_deref(),
                    self.current_report.as_ref(),
                    self.cached_sensitivity_meta.as_ref(),
                    &self.grip_style_input,
                    &self.data_save_dir,
                    pending_count,
                    &mut self.overview_state,
                    &mut self.html_export_feedback,
                    AppUiMode::Professional,
                    active_rx.as_ref(),
                );
                self.apply_page_nav_actions(actions, &mut requested_session);
            }
            PrimaryNavPage::Rating => {
                let actions = render_rating_page(
                    ctx,
                    self.lang,
                    &self.sessions,
                    self.selected_session_path.as_deref(),
                    self.current_report.as_ref(),
                    self.cached_sensitivity_meta.as_ref(),
                    &self.grip_style_input,
                    &self.data_save_dir,
                    self.current_replay.as_ref(),
                    &mut self.rating_state,
                    &mut self.html_export_feedback,
                );
                self.apply_page_nav_actions(actions, &mut requested_session);
            }
            PrimaryNavPage::SensLab => {
                let cur_dpi = self
                    .dpi_input
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|&d| (100..=32000).contains(&d))
                    .unwrap_or({
                        if self.settings.mouse_dpi > 0 {
                            self.settings.mouse_dpi
                        } else {
                            800
                        }
                    });
                let parsed_weight = self
                    .mouse_weight_input
                    .trim()
                    .parse::<u16>()
                    .ok()
                    .filter(|w| (10..=500).contains(w))
                    .unwrap_or(self.settings.mouse_weight_g);
                let mouse_sum = format_mouse_summary(&self.mouse_model_input, parsed_weight);
                let pad_sum = format_mousepad_summary(
                    &self.mousepad_surface_input,
                    &self.mousepad_glide_input,
                );
                let sens_actions = render_sens_lab_page(
                    ctx,
                    self.lang,
                    &self.data_save_dir,
                    &self.sessions,
                    self.cached_sensitivity_meta.as_ref(),
                    cur_dpi,
                    &self.sens_scale_input,
                    self.settings.fov_deg,
                    &self.grip_style_input,
                    &mouse_sum,
                    &pad_sum,
                    &self.mousepad_surface_input,
                    &self.mousepad_glide_input,
                    &mut self.sens_lab_state,
                );
                if let Some(sync) = sens_actions.synced_profile {
                    self.apply_sens_profile_from_lab(sync);
                }
            }
            PrimaryNavPage::Settings => {
                self.render_settings_page(ctx);
            }
            PrimaryNavPage::AiCoach => {
                match self.coach_export_page.render_page(
                    ctx,
                    self.lang,
                    &self.data_save_dir,
                    &self.sessions,
                ) {
                    CoachPageAction::None => {}
                    CoachPageAction::OpenSettings => {
                        self.coach_export_page.reset_transient_ui();
                        self.active_page = PrimaryNavPage::Settings;
                    }
                    CoachPageAction::OpenSession(path) => {
                        self.coach_export_page.reset_transient_ui();
                        self.active_page = PrimaryNavPage::History;
                        requested_session = Some(path);
                    }
                    CoachPageAction::SessionsDeleted => {
                        let mut selected_deleted = false;
                        if let Some(ref sel) = self.selected_session_path {
                            if !sel.exists() {
                                selected_deleted = true;
                                self.selected_session_path = None;
                                self.current_report = None;
                                self.current_replay = None;
                                self.replay_error = None;
                            }
                        }
                        if let Some(ref cmp_sel) = self.compare_session_path {
                            if !cmp_sel.exists() {
                                self.clear_compare_session();
                            }
                        }
                        self.aggregated_cache_key = None;
                        self.aggregated_view = None;
                        self.storage_panel.mark_dirty();
                        self.refresh_sessions();
                        if selected_deleted {
                            // 回退选局由 refresh_sessions 内的选中收敛统一完成
                            self.history_shell.perf_curve.chip_hover_sec = None;
                        }
                        self.coach_export_page.reload_state(&self.data_save_dir);
                    }
                }
            }
            PrimaryNavPage::History => {
                self.render_history_page(
                    ctx,
                    &mut requested_tab,
                    &mut requested_session,
                    &mut requested_rating_page,
                );
            }
        }

        if let Some(trigger) = self.page_switch.filter(|_| foreground) {
            // 各一级页自行创建 CentralPanel。仅在绘制层叠加轻淡遮色，布局与点击热区始终不动。
            let (alpha, _) = super::motion::panel_reveal(
                ctx,
                egui::Id::new("primary-page"),
                trigger,
                super::motion::MotionTokens::PAGE_SWITCH_SEC,
            );
            if alpha >= 1. {
                self.page_switch = None;
            } else {
                ctx.layer_painter(egui::LayerId::background()).rect_filled(
                    page_rect,
                    0.,
                    palette::tint(palette::BG_ROOT, (52. * (1. - alpha)) as u8),
                );
            }
        }
        if requested_rating_page {
            self.active_page = PrimaryNavPage::Rating;
            if self.time_scope == ScenarioTimeScope::CurrentRun {
                self.rating_state.scope = crate::gui::pages::RatingTimeScope::SingleSession;
            }
        }
        if let Some(tab) = requested_tab {
            self.active_tab = tab;
        }
        if let Some(path) = requested_session {
            self.select_history_run(RunId::Telemetry(path));
        }
        if self.pending_replay_shot.is_some() || self.pending_replay_window.is_some() {
            self.active_page = PrimaryNavPage::History;
            self.active_tab = ActiveTabId::Replay;
            self.time_scope = ScenarioTimeScope::CurrentRun;
            self.tab_replay.compare_sync_enabled = false;
            ctx.request_repaint();
        }
        if let Some((shot_id, axis_hint)) = self.pending_shot_jump.take() {
            let active_rep = self
                .aggregated_view
                .as_ref()
                .filter(|_| self.time_scope != ScenarioTimeScope::CurrentRun)
                .map(|v| &v.report)
                .or(self.current_report.as_ref());
            if let Some(rep) = active_rep {
                self.ui_mode = AppUiMode::Professional;
                self.active_tab = ActiveTabId::TimelineInspector;
                self.selected_shot_id = Some(shot_id);
                self.tab_timeline.focus_shot(shot_id, axis_hint, rep);
            }
        }

        if foreground && self.active_page != PrimaryNavPage::History {
            self.celebration.cancel();
        }

        if self.active_page != self.last_rendered_page {
            ctx.request_repaint();
        }

        // 3. 初次上手引导向导弹窗
        if self.onboarding.open {
            let auto_game_dir = self.detected_kovaaks_dir.clone().or_else(|| {
                self.shared_state
                    .lock()
                    .ok()
                    .and_then(|st| st.resolved_game_dir.clone())
            });
            match render_onboarding_modal(
                ctx,
                &mut self.onboarding,
                auto_game_dir.as_ref(),
                self.detected_sens.as_ref(),
            ) {
                OnboardingAction::None => {}
                OnboardingAction::BrowseSaveDir => {
                    if !self.folder_picker_busy {
                        self.folder_picker_busy = true;
                        self.folder_picker_target = FolderPickerTarget::OnboardingSave;
                        if let Ok(mut g) = self.folder_picker_result.lock() {
                            *g = None;
                        }
                        let initial = PathBuf::from(self.onboarding.save_dir_input.trim());
                        let initial_opt = if initial.is_dir() {
                            Some(initial)
                        } else {
                            Some(self.data_save_dir.clone())
                        };
                        spawn_windows_folder_picker(initial_opt, self.folder_picker_result.clone());
                    }
                }
                OnboardingAction::BrowseGameDir => {
                    if !self.folder_picker_busy {
                        self.folder_picker_busy = true;
                        self.folder_picker_target = FolderPickerTarget::OnboardingGame;
                        if let Ok(mut g) = self.folder_picker_result.lock() {
                            *g = None;
                        }
                        let initial = PathBuf::from(self.onboarding.game_dir_input.trim());
                        let initial_opt = if initial.is_dir() {
                            Some(initial)
                        } else {
                            auto_game_dir.clone()
                        };
                        spawn_windows_folder_picker(initial_opt, self.folder_picker_result.clone());
                    }
                }
                OnboardingAction::PinStartMenu => {
                    self.update_windows_start_menu_pin(true);
                    self.onboarding.pin_start_menu_done = self.start_menu_pinned;
                    if let Some((is_err, msg)) = &self.settings_feedback {
                        self.onboarding.feedback = Some((*is_err, msg.clone()));
                    }
                }
                OnboardingAction::Skip => {
                    self.complete_onboarding(false);
                }
                OnboardingAction::Finish => {
                    self.complete_onboarding(true);
                }
            }
        }
    }
}

// ============================================================================
// 一级左侧导航栏、软件设置页、历史对局边栏、顶部元信息与 6 卡片 KPI 仪表带
// ============================================================================

impl KovaaksCoachApp {
    /// 计算左侧一级导航栏「AI 教练」图标实际显示的未读角标局数。
    fn nav_ai_coach_badge_count(&self, raw_pending_count: usize) -> usize {
        if self.settings.ai_coach_badge_seen_ms > 0 {
            self.coach_export_page
                .count_nav_badge_pending(&self.sessions, self.settings.ai_coach_badge_seen_ms)
        } else {
            raw_pending_count
        }
    }

    /// 将当前待导出对局标记为已读（点进 AI 教练页时调用，更新水位时间戳，不删除任何对局）。
    fn mark_ai_coach_badge_seen(&mut self) {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let latest_pending_ms = self
            .coach_export_page
            .latest_pending_epoch_ms(&self.sessions);
        let watermark = compute_badge_clear_watermark_ms(now_ms, latest_pending_ms);
        if self.settings.ai_coach_badge_seen_ms != watermark {
            self.settings.ai_coach_badge_seen_ms = watermark;
            let _ = save_app_settings(&self.data_root, &self.settings);
        }
    }

    /// 打开 AI 教练页面：刷新账本并立即将左上角未读蓝点数字清零。
    pub(super) fn open_ai_coach_page(&mut self) {
        self.coach_export_page.reload_state(&self.data_save_dir);
        self.mark_ai_coach_badge_seen();
        self.active_page = PrimaryNavPage::AiCoach;
    }

    /// 处理「概览」或「评分」页回传的跨页跳转与发号回放定位请求
    fn apply_page_nav_actions(
        &mut self,
        actions: PageNavActions,
        requested_session: &mut Option<PathBuf>,
    ) {
        if let Some(p) = actions.select_session_path {
            *requested_session = Some(p);
        }
        if actions.go_history {
            self.active_page = PrimaryNavPage::History;
        }
        if actions.go_rating {
            self.active_page = PrimaryNavPage::Rating;
        }
        if actions.go_settings {
            self.active_page = PrimaryNavPage::Settings;
        }
        if actions.go_ai_coach {
            self.open_ai_coach_page();
        }
        if let Some(id) = actions.jump_to_replay_shot {
            self.pending_replay_shot = Some(id);
        }
        if let Some((shot_id, axis_hint)) = actions.jump_to_shot {
            self.time_scope = ScenarioTimeScope::CurrentRun;
            self.active_page = PrimaryNavPage::History;
            self.pending_shot_jump = Some((shot_id, axis_hint));
        }
        // 概览页训练日历调过每日目标局数：立即落盘，下次启动沿用
        if actions.daily_goal_changed {
            let goal = (self.overview_state.daily_goal.clamp(1, 200)) as u32;
            if self.settings.daily_goal_runs != goal {
                self.settings.daily_goal_runs = goal;
                let _ = save_app_settings(&self.data_root, &self.settings);
            }
        }
    }

    /// 一级导航栏，收放过程保持图标中心与各行点击区域对齐。
    fn render_primary_nav_rail(
        &mut self,
        ctx: &egui::Context,
        status: &CollectorStatus,
        mem_hz: u32,
        raw_hz: u32,
        pending_count: usize,
    ) {
        let lang = self.lang;
        let nav_badge_count = self.nav_ai_coach_badge_count(pending_count);

        use crate::gui::nav_icons::{
            badge_label, collapsed_nav_button, expanded_nav_button_fade, nav_toggle_button,
            NavIcon, NAV_TOGGLE_SIZE, NAV_WIDTH_COLLAPSED, NAV_WIDTH_EXPANDED,
        };
        let nav_width = super::motion::animate_value(
            ctx,
            egui::Id::new("primary-rail-width"),
            if self.nav_collapsed {
                NAV_WIDTH_COLLAPSED
            } else {
                NAV_WIDTH_EXPANDED
            },
            super::motion::MotionTokens::RAIL_COLLAPSE_SEC,
        );
        let collapsed = nav_width <= NAV_WIDTH_COLLAPSED;
        let text_alpha = super::motion::ease_out_expo(egui::remap_clamp(
            nav_width,
            108.0..=NAV_WIDTH_EXPANDED,
            0.0..=1.0,
        ));
        egui::SidePanel::left("primary_nav_menu")
            .resizable(false)
            .show_separator_line(false)
            .exact_width(nav_width)
            .frame(
                egui::Frame::none()
                    .fill(palette::BG_RAIL)
                    .inner_margin(Margin::symmetric(8., 12.)),
            )
            .show(ctx, |ui| {
                crate::gui::widgets::paint_panel_edge_hairline(ui, false, Vec2::new(8., 12.));
                let (_, header) =
                    ui.allocate_space(Vec2::new(ui.available_width(), NAV_TOGGLE_SIZE));
                let toggle_bounds = Rect::from_center_size(
                    Pos2::new(header.right() - 20., header.center().y),
                    Vec2::splat(NAV_TOGGLE_SIZE),
                );
                let mut toggle =
                    ui.child_ui(toggle_bounds, Layout::left_to_right(Align::Center), None);
                if nav_toggle_button(&mut toggle, lang).clicked() {
                    self.nav_collapsed = !self.nav_collapsed;
                    self.settings.nav_collapsed = self.nav_collapsed;
                    if let Err(err) = save_app_settings(&self.data_root, &self.settings) {
                        self.settings_feedback = Some((true, err));
                    }
                    ctx.request_repaint();
                }
                if text_alpha > 0. {
                    let mut clip = header;
                    clip.max.x = toggle_bounds.left() - 3.;
                    let mut painter = ui.painter().with_clip_rect(clip);
                    painter.multiply_opacity(text_alpha);
                    let center = Pos2::new(header.left() + 14., header.center().y);
                    crate::gui::widgets::paint_crosshair_brand_mark(
                        &painter,
                        Rect::from_center_size(center, Vec2::splat(18.)),
                        palette::BRAND_BLUE,
                    );
                    let name = painter.text(
                        center + Vec2::new(14., 0.),
                        Align2::LEFT_CENTER,
                        "KOVAAK'S",
                        super::theme::semibold_font(ctx, 12.5),
                        palette::TEXT_PRIMARY,
                    );
                    let tag = Rect::from_center_size(
                        Pos2::new(name.right() + 18., center.y),
                        Vec2::new(24., 16.),
                    );
                    painter.rect(
                        tag,
                        3.,
                        palette::BG_CARD_ALT,
                        Stroke::new(1., palette::BORDER),
                    );
                    painter.text(
                        tag.center(),
                        Align2::CENTER_CENTER,
                        "R3",
                        super::theme::semibold_font(ctx, 10.),
                        palette::TEXT_SECONDARY,
                    );
                }
                ui.add_space(6.);
                let (diag, export_err) = self
                    .shared_state
                    .lock()
                    .ok()
                    .map(|st| (st.collector_diagnostic.clone(), st.export_error.clone()))
                    .unwrap_or_default();
                let alert = if export_err.is_some() {
                    Some(palette::RED)
                } else {
                    diag.as_ref().map(|_| palette::AMBER)
                };
                let compact_alert = alert.filter(|_| nav_width < NAV_WIDTH_EXPANDED);
                if render_collector_status_badge(ui, status, mem_hz, raw_hz, lang, compact_alert)
                    .clicked()
                {
                    if compact_alert.is_some() {
                        self.coach_export_page.reset_transient_ui();
                        self.active_page = PrimaryNavPage::Settings;
                    } else {
                        self.open_sleep_preview(ctx);
                    }
                }
                if nav_width >= NAV_WIDTH_EXPANDED {
                    if let Some(diag) = diag {
                        if render_collector_diagnostic_banner(ui, &diag, lang) {
                            self.coach_export_page.reset_transient_ui();
                            self.active_page = PrimaryNavPage::Settings;
                        }
                    }
                    if let Some(error) = export_err {
                        ui.label(
                            RichText::new(format!(
                                "{}: {error}",
                                tr(lang, "对局保存异常", "Session export issue")
                            ))
                            .size(type_scale::FOOTNOTE)
                            .color(palette::RED),
                        );
                    }
                }
                ui.add_space(8.);
                ui.spacing_mut().item_spacing.y = 3.;
                let nav_button = |ui: &mut egui::Ui, icon, label: &str, active, count: usize| {
                    if collapsed {
                        collapsed_nav_button(ui, icon, active, label, (count > 0).then_some(count))
                    } else {
                        expanded_nav_button_fade(
                            ui,
                            icon,
                            label,
                            active,
                            badge_label(count).as_deref(),
                            text_alpha,
                        )
                    }
                };
                for (page, icon, label, count) in [
                    (
                        PrimaryNavPage::History,
                        NavIcon::History,
                        tr(lang, "历史记录", "History"),
                        0,
                    ),
                    (
                        PrimaryNavPage::Overview,
                        NavIcon::Overview,
                        tr(lang, "概览", "Overview"),
                        0,
                    ),
                    (
                        PrimaryNavPage::Rating,
                        NavIcon::Rating,
                        tr(lang, "评分", "Rating"),
                        0,
                    ),
                    (
                        PrimaryNavPage::SensLab,
                        NavIcon::SensLab,
                        tr(lang, "灵敏度教练", "Sens Coach"),
                        0,
                    ),
                    (
                        PrimaryNavPage::AiCoach,
                        NavIcon::AiCoach,
                        tr(lang, "AI 教练", "AI Coach"),
                        nav_badge_count,
                    ),
                ] {
                    if nav_button(ui, icon, label, self.active_page == page, count).clicked() {
                        if page == PrimaryNavPage::AiCoach {
                            self.open_ai_coach_page();
                        } else {
                            self.coach_export_page.reset_transient_ui();
                            self.active_page = page;
                        }
                    }
                }
                let is_settings = self.active_page == PrimaryNavPage::Settings;
                let mut settings_clicked = false;
                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    if self.auto_start_enabled && nav_width >= NAV_WIDTH_EXPANDED {
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(lang, "退出托盘", "Quit"))
                                            .size(10.5)
                                            .color(palette::TEXT_MUTED),
                                    )
                                    .frame(false),
                                )
                                .on_hover_text(tr(
                                    lang,
                                    "彻底退出软件（停止后台托盘监听）",
                                    "Quit application completely",
                                ))
                                .clicked()
                            {
                                self.monitor.shutdown.request();
                                ctx.request_repaint();
                            }
                        });
                        ui.add_space(4.0);
                    }
                    if nav_button(
                        ui,
                        NavIcon::Settings,
                        tr(lang, "设置", "Settings"),
                        is_settings,
                        0,
                    )
                    .clicked()
                    {
                        settings_clicked = true;
                    }
                    ui.add_space(8.0);
                    crate::gui::widgets::hairline_h(ui);
                });
                if settings_clicked {
                    self.coach_export_page.reset_transient_ui();
                    self.active_page = PrimaryNavPage::Settings;
                }
            });
    }
}
#[cfg(test)]
mod tests;
