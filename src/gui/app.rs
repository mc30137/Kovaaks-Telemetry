//! 主应用壳层：共享采集状态、历史对局侧边栏、场景元信息栏与 7-Tab 调度（`src/gui/app.rs`）。
//!
//! 自任务包 F 起，本文件只保留 `KovaaksCoachApp` 外壳与全局布局；具体 Tab 绘制见
//! `src/gui/tabs/`，公共绘图组件见 `src/gui/widgets.rs`，历史数据解析见 `src/gui/data.rs`。

#![allow(float_literal_f32_fallback)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
    render_history_trend_strip, render_in_run_perf_curve, render_official_degradation_card,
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
    effective_daily_goal_runs, effective_ui_font_scale, effective_ui_mode, format_mouse_summary,
    format_mousepad_summary, inspect_ai_coach_workspace, is_manual_zero_sens, load_app_settings,
    normalize_mousepad_glide, normalize_mousepad_surface, normalize_ui_font_scale,
    open_folder_in_explorer, open_folder_or_select_file, query_windows_autostart_enabled,
    query_windows_start_menu_pinned, resolve_data_save_dir, resolve_effective_sensitivity_meta,
    save_app_settings, scaffold_ai_coach_workspace, sessions_dir_for_save_dir,
    set_windows_autostart, set_windows_start_menu_shortcut, should_auto_open_onboarding,
    spawn_windows_folder_picker, sync_hardware_profile_to_ai_coach,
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
    render_empty_state, render_error_banner, render_kpi_card_with_compare_row, render_mini_pill,
    render_section_card, render_segmented_pill_bar, render_segmented_tab_bar, show_inset,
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

/// 设置页顶部分区筛选胶囊（v2：简洁模式已下线，设置项按 4 组专业分区重排）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsSection {
    All,
    /// 常规与外观：语言、字体缩放、配色预设
    General,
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
    html_export_feedback: Option<(bool, String, Option<PathBuf>)>,
    history_verdict: Option<(
        UiLang,
        String,
        crate::gui::local_insights::LocalSessionInsights,
    )>,
    pending_replay_shot: Option<u32>,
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
            format!("{:.0}", settings.fov_deg)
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
            html_export_feedback: None,
            history_verdict: None,
            pending_replay_shot: None,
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
            last_seen_exported_path: None,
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
            history_shell: HistoryShellState::default(),
            history_rows: Vec::new(),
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

        let scaffold_res = scaffold_ai_coach_workspace(&new_save_dir);
        self.data_save_dir = new_save_dir.clone();
        self.sessions_dir = new_sessions_dir.clone();
        self.settings.data_save_dir = if is_reset_default {
            String::new()
        } else {
            new_save_dir.to_string_lossy().into_owned()
        };
        self.settings_path_input = new_save_dir.to_string_lossy().into_owned();

        if let Err(err) = save_app_settings(&self.data_root, &self.settings) {
            self.settings_feedback = Some((true, err));
            return;
        }

        if let Ok(mut guard) = self.shared_state.lock() {
            guard.active_sessions_dir = new_sessions_dir;
        }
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
        self.history_shell.show_telemetry_perf_curve = false;
        self.history_shell.scenario_popup_open = false;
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
        let parsed_dpi = self
            .dpi_input
            .trim()
            .parse::<u32>()
            .unwrap_or(800)
            .clamp(100, 32000);
        let cur_scale = SensScale::from_config_str(&self.sens_scale_input);
        let parsed_sens_opt = self
            .sens_input
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|v| {
                v.is_finite() && (*v > 0.0 || (cur_scale.allows_zero_sens() && *v == 0.0))
            });
        let parsed_sens = parsed_sens_opt.unwrap_or(0.0);

        self.settings.mouse_dpi = parsed_dpi;
        self.dpi_input = parsed_dpi.to_string();
        self.settings.horizontal_sens = parsed_sens;
        self.settings.manual_sens_is_zero =
            matches!(parsed_sens_opt, Some(v) if v == 0.0 && cur_scale.allows_zero_sens());
        self.settings.sens_scale = normalize_sens_scale(&self.sens_scale_input).to_string();
        if let Ok(fov) = self.fov_input.trim().parse::<f32>() {
            if fov.is_finite() && (60.0..=140.0).contains(&fov) {
                self.settings.fov_deg = fov;
            }
        }
        self.settings.grip_style = self.grip_style_input.clone();
        self.settings.mouse_model = self.mouse_model_input.trim().to_string();
        self.settings.mouse_weight_g = self
            .mouse_weight_input
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|w| (10..=500).contains(w))
            .unwrap_or(0);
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
        self.hw_autosave_notice =
            Some(tr(self.lang, "已保存并同步", "Saved & Synced").to_string());
        match sync_hardware_profile_to_ai_coach(
            &self.data_save_dir,
            &self.settings,
            self.detected_sens.as_ref(),
        ) {
            Ok(()) => {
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
        self.fov_input = format!("{:.0}", sync.fov_deg);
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
            self.history_shell.show_telemetry_perf_curve = false;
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
        self.history_shell.official_degraded_tab = None;
        self.history_shell.show_telemetry_perf_curve = false;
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
        let Ok(raw) = fs::read_to_string(path) else {
            self.clear_compare_session();
            return;
        };
        let Ok(mut report) = serde_json::from_str::<AiCoachSessionReport>(&raw) else {
            self.clear_compare_session();
            return;
        };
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
                self.refresh_sessions();
                self.select_history_run(RunId::Telemetry(path));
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
        let is_agg_mode = self.time_scope != ScenarioTimeScope::CurrentRun;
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
            egui::SidePanel::right("history_right_drawer")
                .resizable(true)
                .default_width(318.0)
                .min_width(276.0)
                .max_width(360.0)
                .frame(
                    egui::Frame::none()
                        .fill(palette::BG_PANEL)
                        .stroke(Stroke::NONE)
                        .inner_margin(Margin::symmetric(12.0, 12.0)),
                )
                .show(ctx, |ui| {
                    // 抽屉左缘绘制 1px 极细发丝分隔线（与原型 .drawer 对齐）
                    crate::gui::widgets::paint_panel_edge_hairline(
                        ui,
                        true,
                        Vec2::new(12.0, 12.0),
                    );
                    render_history_right_drawer(
                        ui,
                        lang,
                        &self.history_rows,
                        &dual_pb,
                        &mut self.history_shell,
                        &mut shell_action,
                    );
                });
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
                        .rounding(Rounding::same(10.0))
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
        let selected_official_row = selected_row
            .as_ref()
            .filter(|r| matches!(r.id, RunId::Official(_)))
            .cloned();
        let merged_telemetry_perf_path = selected_row
            .as_ref()
            .filter(|r| matches!(r.id, RunId::Telemetry(_)) && r.capabilities.perf_curve.is_ok())
            .and_then(|r| r.evidence.perf_path.clone());
        let official_perf_res = selected_official_row
            .as_ref()
            .and_then(|row| row.evidence.perf_path.as_deref())
            .or_else(|| {
                merged_telemetry_perf_path
                    .as_deref()
                    .filter(|_| self.history_shell.show_telemetry_perf_curve)
            })
            .map(|p| self.official_history.load_perf_timeline(p));

        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(palette::BG_ROOT)
                    .inner_margin(Margin::symmetric(14.0, 10.0)),
            )
            .show(ctx, |ui| {
                // 项目名唯一入口 + 趋势控件同处一行（与原型一致的单行布局，不额外占用垂直空间）；
                // 触发器在历史列表为空时也必须渲染，保证任何状态下页面都有一个可切换的项目名。
                let active_scen_display = self
                    .history_rows
                    .iter()
                    .find(|r| r.scenario_key == active_scen_key)
                    .map(|r| r.scenario_name.clone())
                    .unwrap_or_else(|| active_scen_key.clone());
                let official_scanning = self.official_history.is_scanning();
                let has_rows = !self.history_rows.is_empty();
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    render_scenario_trigger(ui, lang, &mut self.history_shell, &active_scen_display);
                    if has_rows {
                        render_history_top_controls(
                            ui,
                            lang,
                            &mut self.history_shell,
                            docked_drawer,
                            official_scanning,
                        );
                    }
                });
                render_scenario_popup(
                    ui,
                    lang,
                    &self.history_rows,
                    &mut self.history_shell,
                    &mut shell_action,
                    official_scanning,
                );
                ui.add_space(4.0);
                crate::gui::widgets::hairline_h(ui);
                ui.add_space(4.0);

                // 仅项目和趋势控件吸顶。回放画布按滚动区外的有限视口定高。
                let page_scroll_viewport_h = ui.available_height().max(260.0);
                egui::ScrollArea::vertical()
                    .id_source("history_page_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if has_rows {
                            render_history_trend_strip(
                                ui,
                                lang,
                                &self.history_rows,
                                &active_scen_key,
                                &dual_pb,
                                &self.history_shell,
                                &mut shell_action,
                            );
                            ui.add_space(4.0);
                            crate::gui::widgets::hairline_h(ui);
                            ui.add_space(4.0);
                        }

                        if let Some(ref off_row) = selected_official_row {
                            render_official_summary_header(
                                ui,
                                lang,
                                off_row,
                                &dual_pb,
                                self.history_shell.official_degraded_tab,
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
                                render_in_run_perf_curve(
                                    ui,
                                    lang,
                                    off_row,
                                    official_perf_res.as_ref(),
                                );
                            }
                            return;
                        }

                        if let Some(perf_row) = selected_row
                            .as_ref()
                            .filter(|_| merged_telemetry_perf_path.is_some())
                        {
                            ui.horizontal(|ui| {
                                let btn_lbl = if self.history_shell.show_telemetry_perf_curve {
                                    tr(lang, "← 返回 7-Tab 遥测", "← Back to 7-Tab Telemetry")
                                } else {
                                    tr(lang, "📈 查看局内 .perf 曲线", "📈 View In-Run .perf Curve")
                                };
                                if ui.small_button(btn_lbl).clicked() {
                                    self.history_shell.show_telemetry_perf_curve =
                                        !self.history_shell.show_telemetry_perf_curve;
                                }
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "已关联官方 .perf 逐秒记录",
                                        "Matched official .perf per-second log",
                                    ))
                                    .size(type_scale::FOOTNOTE)
                                    .color(palette::TEXT_MUTED),
                                );
                            });
                            ui.add_space(4.0);
                            if self.history_shell.show_telemetry_perf_curve {
                                render_in_run_perf_curve(
                                    ui,
                                    lang,
                                    perf_row,
                                    official_perf_res.as_ref(),
                                );
                                return;
                            }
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
                        if let Some(base_report) = self.current_report.as_ref() {
                            let header_report = self
                                .aggregated_view
                                .as_ref()
                                .filter(|_| is_agg_mode)
                                .map(|v| &v.report)
                                .unwrap_or(base_report);
                            render_session_header_bar(
                                ui,
                                header_report,
                                lang,
                                if is_agg_mode {
                                    self.aggregated_view.as_ref()
                                } else {
                                    None
                                },
                            );
                        }
                        ui.add_space(6.0);

                        // 同练习项目数据范围切换栏（默认当前对局，可选 1天 / 1周 / 1月 / 1年 / 全部时间 / 自定义）
                        let avail_dates = collect_available_dates(&self.sessions);
                        let prev_scope = self.time_scope;
                        let prev_s = self.custom_date_start.clone();
                        let prev_e = self.custom_date_end.clone();
                        render_time_scope_bar(
                            ui,
                            lang,
                            &mut self.time_scope,
                            &mut self.custom_date_start,
                            &mut self.custom_date_end,
                            &avail_dates,
                            self.aggregated_view.as_ref(),
                            &mut self.aggregated_cache_key,
                        );
                        if self.time_scope != prev_scope
                            || self.custom_date_start != prev_s
                            || self.custom_date_end != prev_e
                        {
                            if self.time_scope == ScenarioTimeScope::CustomDateRange
                                && self.custom_date_start.is_empty()
                            {
                                self.init_custom_date_bounds_for_scenario(&scen_name);
                            }
                            self.aggregated_cache_key = None;
                            self.ensure_aggregated_view();
                        }
                        ui.add_space(8.0);

                        // 若选定了非当前对局的时间范围但该范围内无匹配局，展示引导卡。
                        // 先用短借用完成判定，避免后续对比栏需要 `&mut self` 时与
                        // `aggregated_view` 的长期不可变借用冲突。
                        if self.time_scope != ScenarioTimeScope::CurrentRun
                            && self.aggregated_view.is_none()
                        {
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

                        let replay_compact_header = self.active_tab == ActiveTabId::Replay
                            && self
                                .replay_compact_header_override
                                .unwrap_or_else(|| ctx.screen_rect().height() < 920.0);

                        // 同项目对局对比栏（支持选择同项目任意一局，或一键选择该项目历史最高记录 PB）
                        let mut pending_compare_load: Option<PathBuf> = None;
                        let mut pending_compare_clear = false;
                        let mut pending_open_dual_replay = false;
                        let can_compare_replay = self
                            .current_replay
                            .as_ref()
                            .map(|r| r.is_playable())
                            .unwrap_or(false)
                            && self
                                .compare_replay
                                .as_ref()
                                .map(|r| r.is_playable())
                                .unwrap_or(false);
                        let dual_replay_active = self.active_tab == ActiveTabId::Replay
                            && self.tab_replay.compare_sync_enabled
                            && can_compare_replay;
                        let compare_allowed = selected_row.as_ref().map_or_else(
                            || {
                                self.current_report.as_ref().is_some_and(|r| {
                                    !crate::gui::data::is_backfill_coordinate_system(
                                        &r.accuracy_heatmap.coordinate_system,
                                    )
                                })
                            },
                            |r| r.capabilities.compare.is_ok(),
                        );
                        if !compare_allowed && self.compare_session_path.is_some() {
                            self.clear_compare_session();
                        }
                        if !replay_compact_header && compare_allowed {
                            render_session_comparison_bar(
                                ui,
                                lang,
                                !self.ui_mode.is_simple(),
                                &scen_name,
                                &self.sessions,
                                self.selected_session_path.as_deref(),
                                self.compare_session_path.as_deref(),
                                self.compare_report.as_ref(),
                                can_compare_replay,
                                dual_replay_active,
                                &mut self.show_compare_detail_table,
                                &mut pending_compare_load,
                                &mut pending_compare_clear,
                                &mut pending_open_dual_replay,
                                requested_session,
                            );
                            if pending_compare_clear {
                                self.clear_compare_session();
                            }
                            if let Some(cmp_path) = pending_compare_load {
                                self.load_compare_session(&cmp_path);
                            }
                            if pending_open_dual_replay {
                                self.time_scope = ScenarioTimeScope::CurrentRun;
                                self.aggregated_cache_key = None;
                                self.active_tab = ActiveTabId::Replay;
                                self.tab_replay.compare_sync_enabled = true;
                            }
                            ui.add_space(8.0);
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

                        let is_single_incomplete =
                            is_single_run_incomplete(active_agg.is_some(), report);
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
                                let insights =
                                    crate::gui::local_insights::compute_local_session_insights(
                                        report,
                                        self.cached_sensitivity_meta.as_ref(),
                                        &self.grip_style_input,
                                        lang,
                                    );
                                self.history_verdict = Some((lang, key, insights));
                            }
                            if !matches!(self.active_tab, ActiveTabId::Replay)
                            {
                                if let Some((_, _, ins)) = &self.history_verdict {
                                    let a = render_history_top_verdict_banner(
                                        ui,
                                        ins,
                                        lang,
                                        active_agg.is_none(),
                                        cur_replay_for_kpi,
                                        report,
                                        self.ui_mode.is_simple(),
                                    );
                                    if a.go_rating {
                                        self.active_page = PrimaryNavPage::Rating;
                                        if active_agg.is_none() {
                                            self.rating_state.scope =
                                                crate::gui::pages::RatingTimeScope::SingleSession;
                                        }
                                    }
                                    if let Some(id) = a.jump_to_replay_shot {
                                        self.pending_replay_shot = Some(id);
                                    }
                                    if let Some(jump) = a.jump_to_shot {
                                        self.pending_shot_jump = Some(jump);
                                    }
                                }
                            }
                        }
                        // 顶部核心数据：大字体或小屏回放时默认收起为单行紧凑摘要，腾出完整的 16:9 回放画布高度
                        if replay_compact_header {
                            egui::Frame::none()
                                .fill(palette::BG_CARD)
                                .stroke(Stroke::new(1.0, palette::BORDER))
                                .rounding(Rounding::same(8.0))
                                .inner_margin(Margin::symmetric(10.0, 5.0))
                                .show(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "Score {:.1}  ·  Acc {:.1}%  ·  Kills {}  ·  Avg {:.0}°/s",
                                                report.session_meta.integrity_check.official_score,
                                                report.overall_summary.accuracy_pct,
                                                report.overall_summary.kills_total,
                                                report.smoothness_and_mechanics.avg_angular_velocity_deg_s
                                            ))
                                            .size(type_scale::CAPTION)
                                            .color(palette::TEXT_SECONDARY),
                                        );
                                        if let Some(cmp_rep) = self.compare_report.as_ref() {
                                            render_mini_pill(
                                                ui,
                                                &format!(
                                                    "vs {:.1}",
                                                    cmp_rep.session_meta.integrity_check.official_score
                                                ),
                                                palette::GOLD,
                                            );
                                        }
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if ui
                                                    .small_button(tr(
                                                        lang,
                                                        "展开顶部指标",
                                                        "Expand KPIs",
                                                    ))
                                                    .clicked()
                                                {
                                                    self.replay_compact_header_override =
                                                        Some(false);
                                                }
                                            },
                                        );
                                    });
                                });
                            ui.add_space(6.0);
                        } else {
                            // 顶部核心数据：专业模式默认展开全部运动学 KPI；
                            // 简洁模式默认只显示 4 项核心指标，并提供「展开其余指标」开关。
                            render_global_kpi_ribbon(
                                ui,
                                report,
                                cur_replay_for_kpi,
                                lang,
                                active_agg,
                                (self.compare_report.as_ref(), self.compare_replay.as_ref()),
                                self.ui_mode.is_simple(),
                            );
                            if let Some(cmp_rep) = self.compare_report.as_ref() {
                                let base_metrics =
                                    crate::gui::comparison_insights::CompareMetrics::from_report(
                                        cmp_rep,
                                    );
                                let cur_metrics =
                                    crate::gui::comparison_insights::CompareMetrics::from_report(
                                        report,
                                    );
                                let conclusions =
                                    crate::gui::comparison_insights::generate_preset_conclusions_i18n(
                                        &base_metrics,
                                        &cur_metrics,
                                        lang,
                                    );
                                let cur_ts =
                                    format_timestamp_short(&report.session_meta.timestamp_utc);
                                let cmp_ts =
                                    format_timestamp_short(&cmp_rep.session_meta.timestamp_utc);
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
                            if self.show_compare_detail_table && !self.ui_mode.is_simple() {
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
                                    ui.with_layout(
                                        Layout::right_to_left(Align::Center),
                                        |ui| {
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
                                        },
                                    );
                                });
                            }
                            ui.add_space(10.0);
                        }

                        // 功能标签栏（支持中英文瞬时切换；「回放」为最后一页）
                        // 简洁模式只保留 Heatmap / Replay 两个入口，
                        // 逐发时序与高阶图表入口（Polar8Way / ReactionFitts / MechanicsFatigue）仅在专业模式显示。
                        let is_simple_mode = self.ui_mode.is_simple();
                        if is_simple_mode
                            && !matches!(
                                self.active_tab,
                                ActiveTabId::Heatmap | ActiveTabId::Replay
                            )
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
                        render_tab_bar(ui, &mut self.active_tab, &tab_titles);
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
                            ActiveTabId::Heatmap => {
                                self.tab_heatmap.ui(ui, report, &mut ctx_state)
                            }
                            ActiveTabId::Polar8Way => {
                                self.tab_polar.ui(ui, report, &mut ctx_state)
                            }
                            ActiveTabId::ReactionFitts => {
                                self.tab_reaction.ui(ui, report, &mut ctx_state)
                            }
                            ActiveTabId::MechanicsFatigue => {
                                self.tab_mechanics.ui(ui, report, &mut ctx_state)
                            }
                            ActiveTabId::TimelineInspector => {
                                self.tab_timeline.ui(ui, report, &mut ctx_state)
                            }
                            ActiveTabId::Progression => {
                                self.tab_progression.ui(ui, report, &mut ctx_state)
                            }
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

impl eframe::App for KovaaksCoachApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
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
        if self.hidden_in_tray {
            ctx.request_repaint_after(Duration::from_millis(350));
            return;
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

        // 对局中强制进入零掉帧休眠渲染（仅渲染极简静态提示，500ms 刷新一次）
        if let CollectorStatus::InChallenge {
            elapsed_sec,
            shots,
            hits,
        } = status
        {
            // 进入对局休眠模式时清理 AI 教练页的二级说明/确认子弹窗状态，
            // 避免对局结束后子弹窗带着旧状态重新出现。
            self.coach_export_page.reset_transient_ui();
            let lang = self.lang;
            ctx.request_repaint_after(Duration::from_millis(500));
            egui::CentralPanel::default()
                .frame(egui::Frame::none().fill(palette::BG_ROOT))
                .show(ctx, |ui| {
                    ui.centered_and_justified(|ui| {
                        egui::Frame::none()
                            .fill(palette::BG_CARD)
                            .stroke(Stroke::new(1.5, palette::accent()))
                            .rounding(Rounding::same(12.0))
                            .inner_margin(Margin::symmetric(36.0, 28.0))
                            .show(ui, |ui| {
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        RichText::new(tr(
                                            lang,
                                            "● 对局遥测采集中 — 零掉帧休眠模式",
                                            "● Telemetry Recording — Zero-Drop Sleep Mode",
                                        ))
                                        .size(20.0)
                                        .bold()
                                        .color(palette::accent()),
                                    );
                                    ui.add_space(10.0);
                                    ui.label(
                                        RichText::new(tr(
                                            lang,
                                            "已暂停所有图表与面板重绘，保障游戏帧率零干扰",
                                            "UI charts suspended for zero in-game frame interference",
                                        ))
                                        .size(13.0)
                                        .color(palette::TEXT_SECONDARY),
                                    );
                                    ui.add_space(16.0);
                                    let acc = if shots > 0 {
                                        (hits as f32 / shots as f32) * 100.0
                                    } else {
                                        0.0
                                    };
                                    ui.label(
                                        RichText::new(format!(
                                            "{} {:.1}s   |   {} {}   |   {} {} ({:.1}%)",
                                            tr(lang, "耗时", "Elapsed"),
                                            elapsed_sec,
                                            tr(lang, "开火", "Shots"),
                                            shots,
                                            tr(lang, "命中", "Hits"),
                                            hits,
                                            acc
                                        ))
                                        .size(16.0)
                                        .bold()
                                        .color(palette::TEXT_PRIMARY),
                                    );
                                    ui.add_space(8.0);
                                    ui.label(
                                        RichText::new(format!(
                                            "Memory: {} Hz   •   Raw Input: {} Hz",
                                            mem_hz, raw_hz
                                        ))
                                        .size(12.0)
                                        .color(palette::TEXT_MUTED),
                                    );
                                });
                            });
                    });
                });
            return;
        }

        // 轮询 GitHub 自动更新后台结果与重启请求
        if self.updater.schedule_pending_restart(&self.data_root, &mut self.settings) {
            self.monitor.shutdown.request();
            ctx.request_repaint();
            return;
        }
        if self.updater.is_busy() {
            ctx.request_repaint_after(Duration::from_millis(120));
        }

        // 轮询原生文件夹选择对话框异步结果
        if self.folder_picker_busy {
            ctx.request_repaint_after(Duration::from_millis(120));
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
            self.rebuild_history_rows();
        }
        self.check_auto_exported_session(latest_exported);
        if self.active_page == PrimaryNavPage::History {
            self.ensure_aggregated_view();
        }
        ctx.request_repaint_after(Duration::from_millis(1000));

        // 1. 最左侧：一级导航菜单（概览 / 评分 / 历史记录 / AI 教练 + 底部齿轮设置 & 语言切换）
        self.render_primary_nav_rail(ctx, &status, mem_hz, raw_hz);

        // 2. 分派当前一级页面
        let mut requested_tab: Option<ActiveTabId> = None;
        let mut requested_session: Option<PathBuf> = None;
        let mut requested_rating_page = false;

        match self.active_page {
            PrimaryNavPage::Overview => {
                let pending_count = self
                    .coach_export_page
                    .count_pending_unexported(&self.sessions);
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
                            self.history_shell.show_telemetry_perf_curve = false;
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
        if self.pending_replay_shot.is_some() {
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
            self.coach_export_page.reload_state(&self.data_save_dir);
            self.active_page = PrimaryNavPage::AiCoach;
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

    /// 最左侧一级导航栏（上方功能菜单：概览 / 评分 / 历史记录 / AI 教练；下方独立工具区：齿轮设置 / 中英切换）
    fn render_primary_nav_rail(
        &mut self,
        ctx: &egui::Context,
        status: &CollectorStatus,
        mem_hz: u32,
        raw_hz: u32,
    ) {
        let lang = self.lang;
        let pending_count = self
            .coach_export_page
            .count_pending_unexported(&self.sessions);

        let nav_width = if self.nav_collapsed {
            crate::gui::nav_icons::NAV_WIDTH_COLLAPSED
        } else {
            crate::gui::nav_icons::NAV_WIDTH_EXPANDED
        };
        egui::SidePanel::left("primary_nav_menu")
            .resizable(false)
            .exact_width(nav_width)
            .frame(
                egui::Frame::none()
                    .fill(palette::BG_PANEL)
                    .stroke(Stroke::NONE)
                    .inner_margin(Margin::symmetric(if self.nav_collapsed { 7.0 } else { 10.0 }, 12.0)),
            )
            .show(ctx, |ui| {
                // 左侧导航栏右缘绘制 1px 极细发丝分隔线（与原型视觉对齐）
                crate::gui::widgets::paint_panel_edge_hairline(
                    ui,
                    false,
                    Vec2::new(if self.nav_collapsed { 7.0 } else { 10.0 }, 12.0),
                );

                // 折叠键：展开 / 折叠两态共用同一枚手绘汉堡按钮（对齐原型 `.icon-btn`），
                // 展开态靠品牌行右对齐、折叠态居中。
                let toggle_resp = if self.nav_collapsed {
                    ui.horizontal(|ui| {
                        let pad = ((ui.available_width() - crate::gui::nav_icons::NAV_TOGGLE_SIZE)
                            * 0.5)
                            .max(0.0);
                        ui.add_space(pad);
                        crate::gui::nav_icons::nav_toggle_button(ui, lang)
                    })
                    .inner
                } else {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("KOVAAK'S")
                                .size(13.0)
                                .bold()
                                .color(palette::TEXT_PRIMARY),
                        );
                        // 紧凑型 R3 软胶囊徽标
                        egui::Frame::none()
                            .fill(palette::accent_soft(28))
                            .stroke(Stroke::new(1.0, palette::border_accent()))
                            .rounding(Rounding::same(4.0))
                            .inner_margin(Margin::symmetric(4.0, 1.0))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("R3")
                                        .size(9.5)
                                        .bold()
                                        .color(palette::accent()),
                                );
                            });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            crate::gui::nav_icons::nav_toggle_button(ui, lang)
                        })
                        .inner
                    })
                    .inner
                };
                if toggle_resp.clicked() {
                    self.nav_collapsed = !self.nav_collapsed;
                    self.settings.nav_collapsed = self.nav_collapsed;
                    let _ = save_app_settings(&self.data_root, &self.settings);
                }
                ui.add_space(10.0);
                let (diag_opt, export_err_opt) = self
                    .shared_state
                    .lock()
                    .ok()
                    .map(|st| (st.collector_diagnostic.clone(), st.export_error.clone()))
                    .unwrap_or((None, None));
                if self.nav_collapsed {
                    let dot_color = if export_err_opt.is_some() {
                        palette::RED
                    } else if diag_opt.is_some() {
                        palette::AMBER
                    } else {
                        match status {
                            CollectorStatus::InChallenge { .. } => palette::accent(),
                            CollectorStatus::IdleInMenu => palette::GREEN,
                            CollectorStatus::Exporting => palette::AMBER,
                            CollectorStatus::WaitingForGame => palette::TEXT_MUTED,
                        }
                    };
                    let state_name = match status {
                        CollectorStatus::InChallenge { .. } => tr(lang, "采集中", "Live"),
                        CollectorStatus::IdleInMenu => tr(lang, "已连接", "Connected"),
                        CollectorStatus::Exporting => tr(lang, "导出中", "Saving"),
                        CollectorStatus::WaitingForGame => tr(lang, "等待游戏", "Waiting"),
                    };
                    let mut tip = format!("{} · Mem {}Hz · Raw {}Hz", state_name, mem_hz, raw_hz);
                    if diag_opt.is_some() || export_err_opt.is_some() {
                        tip.push('\n');
                        if let Some(err) = export_err_opt.as_deref() {
                            tip.push_str(&format!(
                                "{}: {}\n",
                                tr(lang, "对局保存失败", "Session export failed"),
                                err
                            ));
                        }
                        tip.push_str(tr(lang, "点击前往设置查看诊断", "Click to open Settings for diagnostics"));
                    }
                    ui.horizontal(|ui| {
                        let pad = ((ui.available_width() - 32.0) * 0.5).max(0.0);
                        ui.add_space(pad);
                        let (pill_rect, dot_resp) =
                            ui.allocate_exact_size(Vec2::new(32.0, 24.0), Sense::click());
                        ui.painter().rect_filled(
                            pill_rect,
                            Rounding::same(7.0),
                            palette::BG_CARD,
                        );
                        ui.painter().rect_stroke(
                            pill_rect,
                            Rounding::same(7.0),
                            Stroke::new(1.0, palette::BORDER),
                        );
                        ui.painter().circle_filled(
                            pill_rect.center(),
                            6.5,
                            palette::tint(dot_color, 44),
                        );
                        ui.painter()
                            .circle_filled(pill_rect.center(), 3.6, dot_color);
                        let resp = dot_resp.on_hover_text(tip);
                        if resp.clicked() && (diag_opt.is_some() || export_err_opt.is_some()) {
                            self.coach_export_page.reset_transient_ui();
                            self.active_page = PrimaryNavPage::Settings;
                        }
                    });
                } else {
                    render_collector_status_badge(ui, status, mem_hz, raw_hz, lang);
                    if let Some(diag) = diag_opt {
                        ui.add_space(4.0);
                        if render_collector_diagnostic_banner(ui, &diag, lang) {
                            self.coach_export_page.reset_transient_ui();
                            self.active_page = PrimaryNavPage::Settings;
                        }
                    }
                    if let Some(error) = export_err_opt {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "{}: {error}",
                                tr(lang, "对局保存失败", "Session export failed")
                            ))
                            .size(type_scale::FOOTNOTE)
                            .color(palette::RED),
                        );
                    }
                }
                ui.add_space(12.0);

                if self.nav_collapsed {
                    use crate::gui::nav_icons::{collapsed_nav_button, NavIcon};
                    let nav_items = [
                        (
                            PrimaryNavPage::History,
                            NavIcon::History,
                            tr(lang, "历史记录", "History"),
                            None,
                        ),
                        (
                            PrimaryNavPage::Overview,
                            NavIcon::Overview,
                            tr(lang, "概览", "Overview"),
                            None,
                        ),
                        (
                            PrimaryNavPage::Rating,
                            NavIcon::Rating,
                            tr(lang, "评分", "Rating"),
                            None,
                        ),
                        (
                            PrimaryNavPage::SensLab,
                            NavIcon::SensLab,
                            tr(lang, "灵敏度教练", "Sens Coach"),
                            None,
                        ),
                        (
                            PrimaryNavPage::AiCoach,
                            NavIcon::AiCoach,
                            tr(lang, "AI 教练", "AI Coach"),
                            (pending_count > 0).then_some(pending_count),
                        ),
                    ];
                    for (page, icon, tip, badge) in nav_items {
                        let active = self.active_page == page;
                        // 页面路由与历史状态处理保持原样，仅把字母胶囊换成线性矢量图标
                        if collapsed_nav_button(ui, icon, active, tip, badge).clicked() {
                            if page == PrimaryNavPage::AiCoach {
                                self.coach_export_page.reload_state(&self.data_save_dir);
                            } else {
                                self.coach_export_page.reset_transient_ui();
                            }
                            self.active_page = page;
                        }
                        ui.add_space(4.0);
                    }
                    let is_settings = self.active_page == PrimaryNavPage::Settings;
                    ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                        if collapsed_nav_button(
                            ui,
                            NavIcon::Settings,
                            is_settings,
                            tr(lang, "设置", "Settings"),
                            None,
                        )
                        .clicked()
                        {
                            self.coach_export_page.reset_transient_ui();
                            self.active_page = PrimaryNavPage::Settings;
                        }
                    });
                    return;
                }

                use crate::gui::nav_icons::{expanded_nav_button, NavIcon};

                // 1. 历史记录（默认启动页面，放第一项）
                let is_history = self.active_page == PrimaryNavPage::History;
                if expanded_nav_button(
                    ui,
                    NavIcon::History,
                    tr(lang, "历史记录", "History"),
                    is_history,
                    None,
                )
                .clicked()
                {
                    self.coach_export_page.reset_transient_ui();
                    self.active_page = PrimaryNavPage::History;
                }
                ui.add_space(2.0);

                // 2. 概览（图表为主 Bento 仪表盘）
                let is_overview = self.active_page == PrimaryNavPage::Overview;
                if expanded_nav_button(
                    ui,
                    NavIcon::Overview,
                    tr(lang, "概览", "Overview"),
                    is_overview,
                    None,
                )
                .clicked()
                {
                    self.coach_export_page.reset_transient_ui();
                    self.active_page = PrimaryNavPage::Overview;
                }
                ui.add_space(2.0);

                // 3. 评分（应用内六维评分与手部紧张度）
                let is_rating = self.active_page == PrimaryNavPage::Rating;
                if expanded_nav_button(
                    ui,
                    NavIcon::Rating,
                    tr(lang, "评分", "Rating"),
                    is_rating,
                    None,
                )
                .clicked()
                {
                    self.coach_export_page.reset_transient_ui();
                    self.active_page = PrimaryNavPage::Rating;
                }
                ui.add_space(2.0);

                // 4. 灵敏度教练（静默历史评估 + 多梯度拟合 + 纯客观 AI 裁判包）
                let is_sens_lab = self.active_page == PrimaryNavPage::SensLab;
                if expanded_nav_button(
                    ui,
                    NavIcon::SensLab,
                    tr(lang, "灵敏度教练", "Sens Coach"),
                    is_sens_lab,
                    None,
                )
                .clicked()
                {
                    self.coach_export_page.reset_transient_ui();
                    self.active_page = PrimaryNavPage::SensLab;
                }
                ui.add_space(2.0);

                // 5. AI 教练（类历史记录双栏页面：左侧勾选边栏 + 右侧练习清单与导出工作台）
                let is_ai_coach = self.active_page == PrimaryNavPage::AiCoach;
                let badge_text = crate::gui::nav_icons::badge_label(pending_count);
                if expanded_nav_button(
                    ui,
                    NavIcon::AiCoach,
                    tr(lang, "AI 教练", "AI Coach"),
                    is_ai_coach,
                    badge_text.as_deref(),
                )
                .clicked()
                {
                    self.coach_export_page.reload_state(&self.data_save_dir);
                    self.active_page = PrimaryNavPage::AiCoach;
                }

                // 底部独立工具区：与上方功能菜单分隔开；设置按钮置底
                let is_settings = self.active_page == PrimaryNavPage::Settings;
                // 底部独立工具区：极简置底「设置」，仅在托盘自启模式下保留低调「退出」入口
                // （保存目录、检查更新、语言切换与完整诊断均集中于设置页）
                let mut settings_clicked = false;
                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    if self.auto_start_enabled {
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
                    if expanded_nav_button(
                        ui,
                        NavIcon::Settings,
                        tr(lang, "设置", "Settings"),
                        is_settings,
                        None,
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

    /// 分区小标题（在「全部」视图下为各模块分组增加清晰视觉边界）
    fn render_settings_group_title(ui: &mut egui::Ui, title: &str) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let (bar, _) = ui.allocate_exact_size(Vec2::new(3.0, 14.0), Sense::hover());
            ui.painter().rect_filled(bar, Rounding::same(1.5), palette::accent());
            ui.label(
                RichText::new(title)
                    .size(13.0)
                    .bold()
                    .color(palette::TEXT_SECONDARY),
            );
        });
        ui.add_space(6.0);
    }

    /// 设置页内容列的最大逻辑宽度：超宽窗口下居中留白，避免设置控件被拉成超长横条
    const SETTINGS_CONTENT_MAX_WIDTH: f32 = 760.0;

    /// 在滚动区内建立居中、限宽（`SETTINGS_CONTENT_MAX_WIDTH`）的内容列
    ///
    /// 窗口宽度不足时自动占满可用宽度；只约束横向，纵向仍由 `ScrollArea` 自然增长。
    fn settings_centered_column(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
        let full_w = ui.available_width();
        let col_w = full_w.min(Self::SETTINGS_CONTENT_MAX_WIDTH);
        let pad = ((full_w - col_w) * 0.5).max(0.0);
        ui.horizontal_top(|ui| {
            if pad > 0.5 {
                ui.add_space(pad);
            }
            ui.vertical(|ui| {
                // 仅设上限：卡片自身仍以 `available_width()` 填满该列
                ui.set_max_width(col_w);
                add_contents(ui);
            });
        });
    }

    /// 软件设置页面：按「常规与外观 → 游戏与外设 → 数据与存储 → AI 教练与更新」4 组居中限宽卡片展示
    fn render_settings_page(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let mut reopen_guide = false;
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(palette::BG_ROOT)
                    .inner_margin(Margin::symmetric(24.0, 20.0)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_source("settings_page_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // v2：全部设置项收进居中的 760px 限宽列
                        Self::settings_centered_column(ui, |ui| {
                            // ---------------- 页头 ----------------
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(tr(lang, "软件设置", "Settings"))
                                        .size(22.0)
                                        .bold()
                                        .color(palette::TEXT_PRIMARY),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(tr(
                                                    lang,
                                                    "重新运行新手引导",
                                                    "Setup Guide",
                                                ))
                                                .size(type_scale::CAPTION)
                                                .bold()
                                                .color(palette::TEXT_PRIMARY),
                                            )
                                            .fill(palette::BG_CARD)
                                            .stroke(Stroke::new(1.0, palette::BORDER))
                                            .rounding(Rounding::same(8.0)),
                                        )
                                        .clicked()
                                    {
                                        reopen_guide = true;
                                    }
                                });
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(tr(
                                    lang,
                                    "按分类管理界面偏好、KovaaK's 目录与启动、客观外设灵敏度、官方历史只读开关、本地存储清理及 AI Coach 工作区。",
                                    "Manage UI preferences, KovaaK's paths & launch, objective gear/sens profile, read-only official history, storage cleanup, and AI Coach workspace.",
                                ))
                                .size(12.5)
                                .color(palette::TEXT_SECONDARY),
                            );
                            ui.add_space(10.0);

                            // 顶部分区筛选胶囊栏（全部 + 4 组专业分区）
                            render_segmented_pill_bar(
                                ui,
                                &mut self.settings_section,
                                &[
                                    (SettingsSection::All, tr(lang, "全部", "All")),
                                    (SettingsSection::General, tr(lang, "常规与外观", "General")),
                                    (
                                        SettingsSection::GameGear,
                                        tr(lang, "游戏与外设", "Game & Gear"),
                                    ),
                                    (
                                        SettingsSection::DataStorage,
                                        tr(lang, "数据与存储", "Data & Storage"),
                                    ),
                                    (
                                        SettingsSection::AiAndUpdate,
                                        tr(lang, "AI 教练与更新", "AI & Update"),
                                    ),
                                ],
                            );
                            ui.add_space(14.0);

                            let active_sec = self.settings_section;
                            let show_all = active_sec == SettingsSection::All;
                            let show_sec = |target: SettingsSection| -> bool {
                                show_all || active_sec == target
                            };

                            // 1. 常规与外观：界面语言、字体缩放、配色预设
                            if show_sec(SettingsSection::General) {
                                if show_all {
                                    Self::render_settings_group_title(
                                        ui,
                                        tr(lang, "常规与外观", "General & Appearance"),
                                    );
                                }
                                self.render_settings_general_card(ui);
                                ui.add_space(12.0);
                            }

                            // 2. 游戏与外设：KovaaK's 目录、启动方式、硬件/握法/灵敏度档案
                            if show_sec(SettingsSection::GameGear) {
                                if show_all {
                                    Self::render_settings_group_title(
                                        ui,
                                        tr(lang, "游戏与外设", "Game, Gear & Launch"),
                                    );
                                }
                                self.render_settings_game_dir_card(ui);
                                ui.add_space(10.0);
                                self.render_settings_launch_card(ui);
                                ui.add_space(10.0);
                                self.render_settings_gear_sens_card(ui);
                                ui.add_space(12.0);
                            }

                            // 3. 数据与存储：保存目录迁移、官方历史只读开关、存储空间管理
                            if show_sec(SettingsSection::DataStorage) {
                                if show_all {
                                    Self::render_settings_group_title(
                                        ui,
                                        tr(lang, "数据、历史与存储", "Data, History & Storage"),
                                    );
                                }
                                self.render_settings_data_folder_card(ui);
                                ui.add_space(10.0);
                                self.render_settings_official_history_card(ui);
                                ui.add_space(10.0);
                                self.render_settings_storage_section(ui);
                                ui.add_space(12.0);
                            }

                            // 4. AI 教练与更新
                            if show_sec(SettingsSection::AiAndUpdate) {
                                if show_all {
                                    Self::render_settings_group_title(
                                        ui,
                                        tr(lang, "AI 教练与软件更新", "AI Coach & Updates"),
                                    );
                                }
                                self.render_settings_ai_coach_card(ui);
                                ui.add_space(10.0);
                                self.render_settings_updater_card(ui, ctx);
                            }
                        });
                    });
            });
        if reopen_guide {
            self.open_onboarding_guide(false);
        }
    }

    /// 卡片：KovaaK's 官方历史（`.perf` / `Stats.csv`）只读接入开关
    ///
    /// 该开关只影响历史页 / 概览页的**展示**：官方记录绝不进入应用内评分、
    /// 灵敏度拟合、AI 教练导出包与删除链（v2 架构裁决 2：类型级隔离）。
    fn render_settings_official_history_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let scanning = self.official_history.is_scanning();
        let record_count = self.official_history.records.len();
        let mut enabled = self.settings.include_official_history;
        let mut changed = false;

        render_section_card(
            ui,
            tr(
                lang,
                "KovaaK's 官方历史记录（只读）",
                "KovaaK's Official History (Read-only)",
            ),
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .checkbox(
                            &mut enabled,
                            tr(
                                lang,
                                "读取官方 performances / stats 目录中的 .perf 与 Stats.csv",
                                "Read .perf & Stats.csv from official performances / stats folders",
                            ),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    let (status_txt, status_col) = if !enabled {
                        (tr(lang, "已关闭", "Off").to_string(), palette::TEXT_MUTED)
                    } else if scanning {
                        (
                            tr(lang, "后台扫描中…", "Scanning…").to_string(),
                            palette::AMBER,
                        )
                    } else if record_count == 0 {
                        (
                            tr(lang, "未发现官方记录", "No official runs found").to_string(),
                            palette::TEXT_MUTED,
                        )
                    } else {
                        (
                            match lang {
                                UiLang::Zh => format!("已索引 {record_count} 局"),
                                UiLang::En => format!("{record_count} runs indexed"),
                            },
                            palette::GREEN,
                        )
                    };
                    render_mini_pill(ui, &status_txt, status_col);
                });
                ui.add_space(6.0);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "官方记录只用于历史页趋势、历史列表与概览活跃统计；不会写入应用内评分、灵敏度拟合、AI 教练导出包，也不参与导出台账与删除链。",
                        "Official runs are used only for History trends, the run list, and Overview activity stats; they never enter in-app Rating, sensitivity fitting, AI Coach exports, the ledger, or deletion.",
                    ))
                    .size(type_scale::FOOTNOTE)
                    .color(palette::TEXT_MUTED),
                );
            },
        );

        if changed {
            self.settings.include_official_history = enabled;
            let _ = save_app_settings(&self.data_root, &self.settings);
            self.trigger_official_scan();
            self.rebuild_history_rows();
        }
    }

    /// 卡片：界面模式与语言（合并原本分散在两处的通用外观偏好）
    fn render_settings_general_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        render_section_card(
            ui,
            tr(lang, "界面语言与缩放", "Language & Scaling"),
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "界面语言:", "UI Language:"))
                            .size(type_scale::BODY)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                    if render_segmented_pill_bar(
                        ui,
                        &mut self.lang,
                        &[(UiLang::Zh, "中文"), (UiLang::En, "EN")],
                    ) {
                        self.persist_lang_setting();
                    }
                });

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);
                self.render_settings_font_scale_controls(ui);
            },
        );

        // 卡片：主题配色（多套内置预设 + 用户自定义取色器）
        self.render_settings_accent_card(ui);
    }

    /// 卡片内字体大小与界面缩放调节区（预设胶囊 + 步进按钮 + 松手生效滑块 + 重置）
    fn render_settings_font_scale_controls(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let current_pct = (self.applied_font_scale * 100.0).round() as i32;
        let mut pending_apply: Option<f32> = None;

        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr(lang, "字体大小:", "Font Size:"))
                    .size(type_scale::BODY)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            render_mini_pill(ui, &format!("{}%", current_pct), palette::accent());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let can_reset = (self.applied_font_scale - DEFAULT_UI_FONT_SCALE).abs() > 0.005;
                let reset_btn = egui::Button::new(
                    RichText::new(tr(lang, "重置 100%", "Reset 100%"))
                        .size(type_scale::CAPTION)
                        .color(if can_reset {
                            palette::TEXT_PRIMARY
                        } else {
                            palette::TEXT_MUTED
                        }),
                )
                .fill(palette::BG_CARD_ALT)
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(6.0));
                if ui.add_enabled(can_reset, reset_btn).clicked() {
                    pending_apply = Some(DEFAULT_UI_FONT_SCALE);
                }
            });
        });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            for &(scale, zh_lbl, en_lbl) in UI_FONT_SCALE_PRESETS {
                let active = (self.applied_font_scale - scale).abs() <= 0.015;
                let btn = egui::Button::new(
                    RichText::new(tr(lang, zh_lbl, en_lbl))
                        .size(type_scale::CAPTION)
                        .color(if active {
                            palette::TEXT_DARK
                        } else {
                            palette::TEXT_PRIMARY
                        }),
                )
                .fill(if active {
                    palette::accent()
                } else {
                    palette::BG_CARD_ALT
                })
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(7.0));
                if ui.add(btn).clicked() && !active {
                    pending_apply = Some(scale);
                }
            }
        });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let can_dec = self.applied_font_scale > MIN_UI_FONT_SCALE + 0.005;
            if ui
                .add_enabled(
                    can_dec,
                    egui::Button::new(
                        RichText::new("-5%")
                            .size(type_scale::CAPTION)
                            .color(palette::TEXT_PRIMARY),
                    )
                    .fill(palette::BG_CARD_ALT)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(6.0)),
                )
                .clicked()
            {
                pending_apply = Some(self.applied_font_scale - UI_FONT_SCALE_STEP);
            }

            let slider_resp = ui.add(
                egui::Slider::new(
                    &mut self.font_scale_slider_val,
                    MIN_UI_FONT_SCALE..=MAX_UI_FONT_SCALE,
                )
                .step_by(UI_FONT_SCALE_STEP as f64)
                .show_value(true)
                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
            );
            if slider_resp.drag_stopped() || (!slider_resp.dragged() && slider_resp.changed()) {
                pending_apply = Some(self.font_scale_slider_val);
            }

            let can_inc = self.applied_font_scale < MAX_UI_FONT_SCALE - 0.005;
            if ui
                .add_enabled(
                    can_inc,
                    egui::Button::new(
                        RichText::new("+5%")
                            .size(type_scale::CAPTION)
                            .color(palette::TEXT_PRIMARY),
                    )
                    .fill(palette::BG_CARD_ALT)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(6.0)),
                )
                .clicked()
            {
                pending_apply = Some(self.applied_font_scale + UI_FONT_SCALE_STEP);
            }

            if slider_resp.dragged() {
                ui.label(
                    RichText::new(tr(lang, "松开鼠标生效", "Release to apply"))
                        .size(type_scale::FOOTNOTE)
                        .color(palette::AMBER),
                );
            }
        });

        ui.add_space(4.0);
        ui.label(
            RichText::new(tr(
                lang,
                "等比放大全部文字、表格与卡片，保持清晰不裁剪；任意页面也支持 Ctrl + / Ctrl - / Ctrl 0 快捷缩放。",
                "Scales all text, tables, and cards crisply without clipping. Also supports Ctrl + / Ctrl - / Ctrl 0 anywhere.",
            ))
            .size(type_scale::FOOTNOTE)
            .color(palette::TEXT_MUTED),
        );

        if let Some(target_scale) = pending_apply {
            self.apply_ui_font_scale(ui.ctx(), target_scale);
        }
    }

    /// 卡片：主题配色预设与自定义取色器。
    ///
    /// 纯视觉层配置：只写入 `telemetry_settings.json`，
    /// **严禁**进入对局导出 JSON 或任何客观数据包（双层客观隔离红线）。
    fn render_settings_accent_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let zh = lang == UiLang::Zh;
        let mut preset = self.settings.accent_preset;
        let mut custom_accent = self
            .settings
            .custom_accent_rgb
            .unwrap_or_else(|| AccentPreset::AppleBlue.accent_rgb());
        let mut custom_secondary = self
            .settings
            .custom_secondary_rgb
            .unwrap_or_else(|| AccentPreset::AppleBlue.secondary_rgb());
        let mut changed = false;

        render_section_card(ui, tr(lang, "主题配色", "Theme Accent"), |ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "配色只影响界面强调色与图表辅助色，不改变任何指标数值、解算口径或导出数据。",
                    "Accent colors affect UI emphasis and chart secondary colors only. No metric, algorithm or exported data is changed.",
                ))
                .size(type_scale::BODY)
                .color(palette::TEXT_SECONDARY),
            );
            ui.add_space(10.0);

            // 预设列表：每项一枚色卡 + 名称 + 一句话说明
            for p in AccentPreset::ALL {
                let active = preset == p;
                let (rect, resp) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), 44.0),
                    Sense::click(),
                );
                let painter = ui.painter();
                let rounding = Rounding::same(INSET_ROUNDING);
                if active {
                    painter.rect_filled(rect, rounding, palette::accent_soft(34));
                    painter.rect_stroke(
                        rect,
                        rounding,
                        Stroke::new(1.0, palette::border_accent()),
                    );
                } else if resp.hovered() {
                    painter.rect_filled(
                        rect,
                        rounding,
                        palette::tint(Color32::WHITE, 12),
                    );
                }
                let sw_a = if p == AccentPreset::Custom {
                    custom_accent
                } else {
                    p.accent_rgb()
                };
                let sw_b = if p == AccentPreset::Custom {
                    custom_secondary
                } else {
                    p.secondary_rgb()
                };
                let sw = Rect::from_min_max(
                    Pos2::new(rect.min.x + 12.0, rect.center().y - 9.0),
                    Pos2::new(rect.min.x + 30.0, rect.center().y + 9.0),
                );
                painter.rect_filled(
                    Rect::from_min_max(sw.min, Pos2::new(sw.center().x, sw.max.y)),
                    Rounding::same(5.0),
                    Color32::from_rgb(sw_a[0], sw_a[1], sw_a[2]),
                );
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(sw.center().x, sw.min.y), sw.max),
                    Rounding::same(5.0),
                    Color32::from_rgb(sw_b[0], sw_b[1], sw_b[2]),
                );
                painter.rect_stroke(sw, Rounding::same(5.0), Stroke::new(1.0, palette::BORDER_STRONG));
                let text_right = if active {
                    rect.max.x - 74.0
                } else {
                    rect.max.x - 12.0
                };
                let text_painter = painter.with_clip_rect(
                    Rect::from_min_max(rect.min, Pos2::new(text_right, rect.max.y))
                        .intersect(painter.clip_rect()),
                );
                text_painter.text(
                    Pos2::new(rect.min.x + 42.0, rect.min.y + 15.0),
                    Align2::LEFT_CENTER,
                    p.label_i18n(zh),
                    crate::gui::theme::semibold_font(ui.ctx(), type_scale::BODY),
                    if active {
                        palette::TEXT_PRIMARY
                    } else {
                        palette::TEXT_SECONDARY
                    },
                );
                text_painter.text(
                    Pos2::new(rect.min.x + 42.0, rect.min.y + 31.0),
                    Align2::LEFT_CENTER,
                    p.hint_i18n(zh),
                    egui::FontId::proportional(type_scale::FOOTNOTE),
                    palette::TEXT_MUTED,
                );
                let resp = resp.on_hover_text(p.hint_i18n(zh));
                if active {
                    let active_lbl = tr(lang, "已启用", "Active");
                    let badge_rect = Rect::from_min_max(
                        Pos2::new(rect.max.x - 62.0, rect.center().y - 10.0),
                        Pos2::new(rect.max.x - 10.0, rect.center().y + 10.0),
                    );
                    painter.rect_filled(
                        badge_rect,
                        Rounding::same(99.0),
                        palette::accent_soft(32),
                    );
                    painter.text(
                        badge_rect.center(),
                        Align2::CENTER_CENTER,
                        active_lbl,
                        crate::gui::theme::semibold_font(ui.ctx(), type_scale::FOOTNOTE),
                        palette::accent(),
                    );
                }
                if resp.clicked() && !active {
                    preset = p;
                    changed = true;
                }
                ui.add_space(2.0);
            }

            // 自定义取色器（仅 Custom 预设生效）
            if preset == AccentPreset::Custom {
                ui.add_space(8.0);
                show_inset(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr(lang, "主强调色:", "Accent:"))
                                .size(type_scale::BODY)
                                .color(palette::TEXT_PRIMARY),
                        );
                        if ui.color_edit_button_srgb(&mut custom_accent).changed() {
                            changed = true;
                        }
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(tr(lang, "图表辅助色:", "Chart Secondary:"))
                                .size(type_scale::BODY)
                                .color(palette::TEXT_PRIMARY),
                        );
                        if ui.color_edit_button_srgb(&mut custom_secondary).changed() {
                            changed = true;
                        }
                    });
                });
            }
        });

        if changed {
            self.settings.accent_preset = preset;
            self.settings.custom_accent_rgb = Some(custom_accent);
            self.settings.custom_secondary_rgb = Some(custom_secondary);
            apply_accent_preset(&self.settings);
            apply_visuals(ui.ctx());
            let _ = save_app_settings(&self.data_root, &self.settings);
        }
    }

    /// 卡片：KovaaK's 游戏目录（跨设备自动探测 / 手动覆盖）
    fn render_settings_game_dir_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let runtime_dir = self
            .shared_state
            .lock()
            .ok()
            .and_then(|st| st.resolved_game_dir.clone());
        let effective_auto_dir = self.detected_kovaaks_dir.clone().or(runtime_dir);
        let custom_trim = self.kovaaks_game_input.trim();
        let active_candidate = if !custom_trim.is_empty() {
            Some(PathBuf::from(custom_trim))
        } else {
            effective_auto_dir.clone()
        };
        let path_ok = active_candidate
            .as_deref()
            .map(is_valid_kovaaks_game_dir)
            .unwrap_or(false);

        render_section_card(
            ui,
            tr(lang, "KovaaK's 游戏目录", "KovaaK's Game Path"),
            |ui| {
                let detected_text = effective_auto_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| {
                        tr(
                            lang,
                            "未自动探测到（可下方手动填写 FPSAimTrainer 路径）",
                            "Not auto-detected (enter path manually below)",
                        )
                        .to_string()
                    });
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{}: {}",
                            tr(lang, "自动探测位置", "Auto-Detected Path"),
                            detected_text
                        ))
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                    );
                    if path_ok {
                        render_mini_pill(
                            ui,
                            tr(lang, "已命中 performances/stats", "performances/stats OK"),
                            palette::GREEN,
                        );
                    } else {
                        render_mini_pill(
                            ui,
                            tr(lang, "未定位到目录", "Path Not Found"),
                            palette::AMBER,
                        );
                    }
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "自定义游戏目录(可选):",
                            "Custom Game Dir (Opt):",
                        ))
                        .size(12.0)
                        .color(palette::TEXT_PRIMARY),
                    );
                    let game_w = (ui.available_width() - 250.0).clamp(180.0, 420.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.kovaaks_game_input)
                            .hint_text(r"C:\Program Files (x86)\Steam\steamapps\common\FPSAimTrainer\FPSAimTrainer")
                            .desired_width(game_w),
                    );
                    if ui
                        .button(tr(lang, "保存游戏目录", "Apply Game Dir"))
                        .clicked()
                    {
                        let t = self.kovaaks_game_input.trim();
                        let opt = if t.is_empty() {
                            None
                        } else {
                            Some(PathBuf::from(t))
                        };
                        self.apply_kovaaks_game_dir(opt);
                    }
                    if ui
                        .button(tr(lang, "重置为自动探测", "Use Auto-Detect"))
                        .clicked()
                    {
                        self.apply_kovaaks_game_dir(None);
                    }
                });
                // 官方历史开关已统一收进「数据与存储」分组的独立卡片，此处不再重复渲染
            },
        );
    }

    /// 卡片：启动方式（推荐跟随 KovaaK's 启动；Windows 开机自启为可选）
    fn render_settings_launch_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        render_section_card(
            ui,
            tr(
                lang,
                "启动方式（推荐跟随 KovaaK's 启动）",
                "Launch Mode (Recommended: Follow KovaaK's Launch)",
            ),
            |ui| {
                let exe_path = std::env::current_exe()
                    .unwrap_or_else(|_| PathBuf::from("kovaaks-telemetry.exe"));
                let launch_opt = build_steam_launch_option(&exe_path);

                ui.horizontal_wrapped(|ui| {
                    let mut checked = self.auto_start_enabled;
                    if ui
                        .checkbox(
                            &mut checked,
                            RichText::new(tr(
                                lang,
                                "跟随 KovaaK's 自动启动（免配 Steam 启动项，推荐）",
                                "Auto-Launch with KovaaK's (No Steam Launch Options, Recommended)",
                            ))
                            .size(type_scale::BODY)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                        )
                        .changed()
                    {
                        self.toggle_windows_autostart(checked);
                    }
                    render_mini_pill(
                        ui,
                        tr(lang, "需跟随 Windows 启动", "Requires Windows Startup"),
                        palette::AMBER,
                    );
                    if self.auto_start_enabled {
                        render_mini_pill(
                            ui,
                            tr(lang, "托盘监听已开启", "Tray Monitor Active"),
                            palette::GREEN,
                        );
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(lang, "完全退出软件", "Quit App"))
                                        .size(type_scale::CAPTION)
                                        .color(palette::TEXT_SECONDARY),
                                )
                                .fill(palette::BG_ROOT)
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(8.0)),
                            )
                            .clicked()
                        {
                            self.monitor.shutdown.request();
                            ui.ctx().request_repaint();
                        }
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "登录 Windows 后在托盘待机，启动 KovaaK's 时自动显示。点 × 收到托盘，选择「完全退出软件」可结束监听。若曾配置 Steam 启动项，请移除其中的遥测命令，保留其他游戏参数。",
                        "Starts in the tray at Windows sign-in and opens with KovaaK's. Close hides to tray. Choose Quit to stop monitoring. Remove the telemetry command from Steam launch options, keeping other game arguments.",
                    ))
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                );

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                egui::CollapsingHeader::new(
                    RichText::new(tr(
                        lang,
                        "高级 / 备选：通过 Steam 启动项跟随启动 (--launch %command%)",
                        "Advanced / Legacy: Steam Launch Option (--launch %command%)",
                    ))
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_SECONDARY),
                )
                .default_open(false)
                .show(ui, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        let mut readonly_cmd = launch_opt.clone();
                        let cmd_w = (ui.available_width() - 190.0).clamp(220.0, 540.0);
                        ui.add(
                            egui::TextEdit::singleline(&mut readonly_cmd)
                                .desired_width(cmd_w)
                                .interactive(false),
                        );
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(
                                        lang,
                                        "复制 Steam 启动项",
                                        "Copy Steam Launch Option",
                                    ))
                                    .bold()
                                    .color(palette::TEXT_DARK),
                                )
                                .fill(palette::accent())
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(8.0)),
                            )
                            .clicked()
                        {
                            ui.ctx().copy_text(launch_opt.clone());
                            self.settings_feedback = Some((
                                false,
                                tr(
                                    lang,
                                    "已复制 Steam 启动选项！请在 Steam 库右键 KovaaK's → 属性 → 通用 → 启动选项中粘贴。",
                                    "Copied Steam launch option! Paste it into Steam -> KovaaK's Properties -> Launch Options.",
                                )
                                .to_string(),
                            ));
                        }
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "兼容模式。将命令粘贴到 Steam 的游戏启动选项后，只要遥测软件还开着，Steam 就可能继续显示游戏正在运行。想在游戏退出后继续复盘，建议使用上方独立跟随模式。",
                            "Legacy mode. Steam may show the game as running while telemetry remains open. Use independent auto-launch above to review sessions after closing the game.",
                        ))
                        .size(11.0)
                        .color(palette::TEXT_MUTED),
                    );
                });

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "Windows「开始」屏幕与开始菜单:",
                            "Windows Start Screen & Start Menu:",
                        ))
                        .size(type_scale::BODY)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                    );
                    if self.start_menu_pinned {
                        render_mini_pill(
                            ui,
                            tr(lang, "已添加到开始菜单", "Added to Start Menu"),
                            palette::GREEN,
                        );
                    } else {
                        render_mini_pill(
                            ui,
                            tr(lang, "未固定", "Not Pinned"),
                            palette::TEXT_MUTED,
                        );
                    }

                    let pin_btn_label = if self.start_menu_pinned {
                        tr(lang, "刷新“开始”屏幕图标", "Refresh Start Icon")
                    } else {
                        tr(lang, "固定到“开始”屏幕", "Pin to Start Screen")
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(pin_btn_label)
                                    .size(type_scale::CAPTION)
                                    .bold()
                                    .color(palette::TEXT_DARK),
                            )
                            .fill(palette::accent())
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(8.0)),
                        )
                        .clicked()
                    {
                        self.update_windows_start_menu_pin(true);
                    }

                    if self.start_menu_pinned {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(
                                        lang,
                                        "打开快捷方式位置",
                                        "Reveal Shortcut",
                                    ))
                                    .size(type_scale::CAPTION)
                                    .color(palette::TEXT_PRIMARY),
                                )
                                .fill(palette::BG_CARD_ALT)
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(8.0)),
                            )
                            .clicked()
                        {
                            if let Some(prog_dir) = windows_start_menu_programs_dir() {
                                let lnk = windows_start_menu_shortcut_path();
                                if let Err(err) =
                                    open_folder_or_select_file(&prog_dir, lnk.as_deref())
                                {
                                    self.settings_feedback = Some((true, err));
                                }
                            }
                        }

                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(
                                        lang,
                                        "从“开始”菜单移除",
                                        "Remove from Start",
                                    ))
                                    .size(type_scale::CAPTION)
                                    .color(palette::TEXT_SECONDARY),
                                )
                                .fill(palette::BG_ROOT)
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(8.0)),
                            )
                            .clicked()
                        {
                            self.update_windows_start_menu_pin(false);
                        }
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "在当前用户的 Windows「开始」菜单创建带最新应用图标的快捷方式（支持按 Win 键搜索启动），并自动请求固定到「开始」屏幕磁贴区。",
                        "Creates a Start Menu shortcut with the latest app icon (searchable via Win key) and pins it to the Start screen.",
                    ))
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                );
            },
        );
    }

    /// 下拉框先修改候选值，只有换算成功后才提交比例、FOV 和灵敏度。
    /// 超出对应游戏的可用范围时，保留旧输入，防止后续外设自动保存覆写有效配置。
    fn try_settings_scale_change(
        &mut self,
        new_scale: SensScale,
        dpi: u32,
        anchor_cm: Option<f64>,
    ) -> bool {
        let prev = SensScale::from_config_str(&self.sens_scale_input);
        let current_fov = self.fov_input.trim().parse::<f64>().ok()
            .filter(|f| f.is_finite() && (60.0..=140.0).contains(f));
        let reset_fov = new_scale.requires_fov() && (!prev.requires_fov() || current_fov.is_none());
        let fallback = new_scale.default_fov().unwrap_or(103.0);
        let fov = if reset_fov { fallback } else { current_fov.unwrap_or(fallback) };
        if let Some(cm) = anchor_cm {
            let Some(sens) = from_cm_per_360_with_fov(new_scale, cm, dpi as f64, fov) else {
                let limit = max_cm_per_360_for_scale(new_scale, dpi as f64, fov)
                    .map(|max| format!(" (max {max:.2} cm/360°)"))
                    .unwrap_or_default();
                self.settings_sens_warning = Some(format!(
                    "{} @ {dpi} DPI: {cm:.2} cm/360°{} — {}",
                    new_scale.display_name(),
                    limit,
                    tr(self.lang, "超出范围，已保留原设置", "Out of range; previous settings kept"),
                ));
                return false;
            };
            self.sens_input = format_sens_for_scale(new_scale, sens);
            self.settings_base_cm = Some(cm);
        }
        if reset_fov {
            self.fov_input = format!("{fov:.0}");
        }
        self.sens_scale_input = new_scale.as_key().to_string();
        self.settings_sens_warning = None;
        true
    }

    /// 卡片：鼠标灵敏度（自动读取 KovaaK's）、8 种握法与客观外设档案
    fn render_settings_gear_sens_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        render_section_card(
            ui,
            tr(
                lang,
                "鼠标灵敏度、握法与外设档案（纯客观同步至 AI Coach）",
                "Sensitivity, Grip & Gear Profile (Objective Sync to AI Coach)",
            ),
            |ui| {
                let detected_txt = match &self.detected_sens {
                    Some(d) => match lang {
                        UiLang::Zh => format!(
                            "已自动读取 KovaaK's: {:.4} ({}) · {}",
                            d.horizontal_sens,
                            scale_display_name(&d.sens_scale),
                            d.source_path.display()
                        ),
                        UiLang::En => format!(
                            "Detected KovaaK's: {:.4} ({}) from {}",
                            d.horizontal_sens,
                            scale_display_name(&d.sens_scale),
                            d.source_path.display()
                        ),
                    },
                    None => tr(
                        lang,
                        "未在默认目录检测到 weaponsettings.ini（可点击重新读取或下方手动填写）",
                        "weaponsettings.ini not found (click Re-Detect or fill manually)",
                    )
                    .to_string(),
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(detected_txt)
                            .size(11.5)
                            .color(palette::TEXT_SECONDARY),
                    );
                    if ui
                        .button(tr(lang, "自动读取 KovaaK's 灵敏度", "Auto-Detect Sens"))
                        .clicked()
                    {
                        self.refresh_detected_sensitivity();
                    }
                });
                ui.add_space(8.0);

                let mut hw_changed = false;
                let mut sens_edited = false;

                let cur_scale_enum = SensScale::from_config_str(&self.sens_scale_input);
                let cur_dpi_val = self
                    .dpi_input
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|&d| (100..=32000).contains(&d))
                    .unwrap_or(800);
                let cur_fov_val = self
                    .fov_input
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|&f| f.is_finite() && (60.0..=140.0).contains(&f))
                    .unwrap_or_else(|| cur_scale_enum.default_fov().unwrap_or(103.0));
                let anchor_cm = self.settings_base_cm.or_else(|| {
                    let s_val = self.sens_input.trim().parse::<f64>().ok()?;
                    to_cm_per_360_with_fov(cur_scale_enum, s_val, cur_dpi_val as f64, cur_fov_val)
                });

                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("DPI:").size(12.0).color(palette::TEXT_PRIMARY));
                    let dpi_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.dpi_input)
                            .hint_text("800")
                            .desired_width(68.0),
                    );
                    if dpi_resp.changed() {
                        if let Ok(new_dpi) = self.dpi_input.trim().parse::<u32>() {
                            if (100..=32000).contains(&new_dpi) {
                                hw_changed = true;
                                if let Some(cm) = anchor_cm {
                                    self.settings_base_cm = Some(cm);
                                    if let Some(new_s) = from_cm_per_360_with_fov(
                                        cur_scale_enum,
                                        cm,
                                        new_dpi as f64,
                                        cur_fov_val,
                                    ) {
                                        self.sens_input =
                                            format_sens_for_scale(cur_scale_enum, new_s);
                                        self.settings_sens_warning = None;
                                    } else {
                                        self.sens_input.clear();
                                        self.settings_sens_warning = Some(
                                            max_cm_per_360_for_scale(
                                                cur_scale_enum,
                                                new_dpi as f64,
                                                cur_fov_val,
                                            )
                                            .map(|m| {
                                                format!(
                                                    "{} 在 {} DPI 下最慢仅支持 {:.2} cm/360°",
                                                    cur_scale_enum.display_name(),
                                                    new_dpi,
                                                    m
                                                )
                                            })
                                            .unwrap_or_default(),
                                        );
                                    }
                                    sens_edited = true;
                                }
                            }
                        }
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(tr(lang, "游戏灵敏度:", "Sens:"))
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                    );
                    let sens_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.sens_input)
                            .hint_text("1.24")
                            .desired_width(78.0),
                    );
                    if sens_resp.changed() {
                        hw_changed = true;
                        sens_edited = true;
                        if let Ok(v) = self.sens_input.trim().parse::<f64>() {
                            if let Some(cm) = to_cm_per_360_with_fov(
                                cur_scale_enum,
                                v,
                                cur_dpi_val as f64,
                                cur_fov_val,
                            ) {
                                self.settings_base_cm = Some(cm);
                                self.settings_sens_warning = None;
                            }
                        }
                    }
                    ui.add_space(6.0);
                    let mut candidate = cur_scale_enum;
                    egui::ComboBox::from_id_source("settings_sens_scale_combo")
                        .selected_text(scale_display_name(&self.sens_scale_input))
                        .width(215.0)
                        .height(320.0)
                        .show_ui(ui, |ui| {
                            for sc in SensScale::ALL_SELECTABLE {
                                ui.selectable_value(&mut candidate, sc, sc.display_name());
                            }
                        });
                    if candidate != cur_scale_enum
                        && self.try_settings_scale_change(candidate, cur_dpi_val, anchor_cm)
                    {
                        hw_changed = true;
                        sens_edited |= anchor_cm.is_some();
                    }

                    let eff_scale = SensScale::from_config_str(&self.sens_scale_input);
                    if eff_scale.requires_fov() {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("FOV:")
                                .size(12.0)
                                .color(palette::TEXT_PRIMARY),
                        );
                        let fov_resp = ui.add(
                            egui::TextEdit::singleline(&mut self.fov_input)
                                .hint_text("103")
                                .desired_width(48.0),
                        );
                        ui.label(RichText::new("°").size(12.0).color(palette::TEXT_MUTED));
                        if fov_resp.changed() {
                            if let Ok(new_fov) = self.fov_input.trim().parse::<f64>() {
                                if new_fov.is_finite() && (60.0..=140.0).contains(&new_fov) {
                                    hw_changed = true;
                                    if let Some(cm) = anchor_cm {
                                        self.settings_base_cm = Some(cm);
                                        if let Some(new_s) = from_cm_per_360_with_fov(
                                            eff_scale,
                                            cm,
                                            cur_dpi_val as f64,
                                            new_fov,
                                        ) {
                                            self.sens_input =
                                                format_sens_for_scale(eff_scale, new_s);
                                            self.settings_sens_warning = None;
                                        } else {
                                            self.sens_input.clear();
                                        }
                                        sens_edited = true;
                                    }
                                }
                            }
                        }
                    }

                    let live_dpi = self.dpi_input.trim().parse::<u32>().unwrap_or(800);
                    let live_sens = self.sens_input.trim().parse::<f32>().unwrap_or(-1.0);
                    let live_fov = self
                        .fov_input
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|f| f.is_finite() && (60.0..=140.0).contains(f))
                        .unwrap_or_else(|| eff_scale.default_fov().unwrap_or(103.0) as f32);
                    if let Some(cm) = compute_cm_per_360_with_fov(
                        live_dpi,
                        live_sens,
                        &self.sens_scale_input,
                        live_fov,
                    ) {
                        render_mini_pill(ui, &format!("≈ {:.2} cm/360°", cm), palette::accent());
                        if !eff_scale.is_physical_unit() && live_dpi > 0 && live_sens > 0.0 {
                            render_mini_pill(
                                ui,
                                &format!("eDPI {:.0}", live_dpi as f32 * live_sens),
                                palette::TEAL,
                            );
                        }
                    }
                });
                if let Some(ref warn) = self.settings_sens_warning {
                    ui.add_space(4.0);
                    ui.label(RichText::new(warn).size(11.0).color(palette::AMBER));
                }

                ui.add_space(4.0);
                egui::CollapsingHeader::new(
                    RichText::new(tr(
                        lang,
                        "？找不到你的游戏？查看如何直接提取或换算 cm/360°",
                        "? Game not listed? How to extract or convert cm/360°",
                    ))
                    .size(11.0)
                    .color(palette::TEXT_SECONDARY),
                )
                .id_source("settings_cm360_help_header")
                .default_open(false)
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "1. 最省事（让 KovaaK's 帮你换算）：部分含 FOV 非线性缩放的游戏（如 PUBG、战地系列、GTA 5 等）在不同 FOV 下偏航系数不固定，容易算错；你可以在 KovaaK's 主设置里填好该游戏灵敏度后，点击上方「自动读取 KovaaK's 灵敏度」，程序会直接同步你的真实 DPI 与灵敏度。",
                            "1. Easiest: games with FOV-dependent scaling (PUBG, Battlefield, GTA 5) have no single constant yaw ratio. Set it in KovaaK's and click Auto-Detect above.",
                        ))
                        .size(11.0)
                        .color(palette::TEXT_SECONDARY),
                    );
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "2. 手动填入通用物理值：用在线灵敏度换算器，或用尺子实测鼠标水平移动多少厘米刚好让游戏内角色转身 360°，然后在比例下拉选择「cm/360°（通用物理灵敏度）」并填入测得的厘米数即可（所有训练与 AI 分析均以物理 cm/360° 为最终标准）。",
                            "2. Manual universal value: convert via a sensitivity calculator or measure horizontal cm per 360° in-game, select 'cm/360°', and enter that number directly.",
                        ))
                        .size(11.0)
                        .color(palette::TEXT_MUTED),
                    );
                });

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "惯用握法:", "Grip Style:"))
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                    );
                    let selected_grip = crate::gui::settings::find_grip_preset(&self.grip_style_input);
                    let grip_lbl = if lang == UiLang::Zh {
                        selected_grip.zh_name
                    } else {
                        selected_grip.en_name
                    };
                    let prev_grip = self.grip_style_input.clone();
                    egui::ComboBox::from_id_source("settings_grip_combo")
                        .selected_text(grip_lbl)
                        .width(240.0)
                        .show_ui(ui, |ui| {
                            for g in GRIP_PRESETS {
                                let lbl = if lang == UiLang::Zh {
                                    g.zh_name
                                } else {
                                    g.en_name
                                };
                                ui.selectable_value(
                                    &mut self.grip_style_input,
                                    g.key.to_string(),
                                    lbl,
                                );
                            }
                        });
                    if self.grip_style_input != prev_grip {
                        hw_changed = true;
                    }
                    ui.label(
                        RichText::new(if lang == UiLang::Zh {
                            selected_grip.zh_brief
                        } else {
                            selected_grip.en_brief
                        })
                        .size(11.0)
                        .color(palette::TEXT_MUTED),
                    );
                });

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "鼠标型号:", "Mouse Model:"))
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                    );
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.mouse_model_input)
                                .hint_text("GPX2 / OP1 8k")
                                .desired_width(150.0),
                        )
                        .changed()
                    {
                        hw_changed = true;
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(tr(lang, "鼠标重量:", "Weight:"))
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                    );
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.mouse_weight_input)
                                .hint_text("60")
                                .desired_width(52.0),
                        )
                        .changed()
                    {
                        hw_changed = true;
                    }
                    ui.label(
                        RichText::new("g")
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                    );
                });

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "鼠标垫类型:", "Mousepad Surface:"))
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                    );
                    let surf_disp = match self.mousepad_surface_input.as_str() {
                        "soft" => tr(lang, "软垫（布垫等）", "Soft (Cloth)"),
                        "hard" => tr(lang, "硬垫（玻璃垫/树脂垫等）", "Hard (Glass/Resin)"),
                        _ => tr(lang, "请选择类型", "Select Surface"),
                    };
                    let prev_surf = self.mousepad_surface_input.clone();
                    egui::ComboBox::from_id_source("settings_mousepad_surface_combo")
                        .selected_text(surf_disp)
                        .width(195.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.mousepad_surface_input,
                                String::new(),
                                tr(lang, "未选择", "Unset"),
                            );
                            ui.selectable_value(
                                &mut self.mousepad_surface_input,
                                "soft".to_string(),
                                tr(lang, "软垫（布垫等）", "Soft (Cloth)"),
                            );
                            ui.selectable_value(
                                &mut self.mousepad_surface_input,
                                "hard".to_string(),
                                tr(lang, "硬垫（玻璃垫/树脂垫等）", "Hard (Glass/Resin)"),
                            );
                        });
                    if self.mousepad_surface_input != prev_surf {
                        hw_changed = true;
                        if !self.mousepad_surface_input.is_empty()
                            && normalize_mousepad_glide(&self.mousepad_glide_input).is_empty()
                        {
                            self.mousepad_glide_input = "balanced".to_string();
                        }
                    }

                    if !self.mousepad_surface_input.is_empty()
                        || !self.mousepad_glide_input.trim().is_empty()
                    {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(tr(lang, "滑度阻尼:", "Glide:"))
                                .size(12.0)
                                .color(palette::TEXT_PRIMARY),
                        );
                        let glide_disp = match normalize_mousepad_glide(&self.mousepad_glide_input) {
                            "control" => tr(lang, "控制 (Control)", "Control"),
                            "balanced" => tr(lang, "均衡 (Balanced)", "Balanced"),
                            "speed" => tr(lang, "速度 (Speed)", "Speed"),
                            _ => tr(lang, "请选择滑度", "Select Glide"),
                        };
                        let prev_glide = self.mousepad_glide_input.clone();
                        egui::ComboBox::from_id_source("settings_mousepad_glide_combo")
                            .selected_text(glide_disp)
                            .width(140.0)
                            .show_ui(ui, |ui| {
                                for (k, zh, en) in [
                                    ("control", "控制 (Control)", "Control"),
                                    ("balanced", "均衡 (Balanced)", "Balanced"),
                                    ("speed", "速度 (Speed)", "Speed"),
                                ] {
                                    ui.selectable_value(
                                        &mut self.mousepad_glide_input,
                                        k.to_string(),
                                        tr(lang, zh, en),
                                    );
                                }
                            });
                        if self.mousepad_glide_input != prev_glide {
                            hw_changed = true;
                        }
                    }

                    ui.add_space(10.0);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(tr(
                                    lang,
                                    "立即同步至 AI Coach 档案",
                                    "Sync to AI Coach Profile",
                                ))
                                .bold()
                                .color(palette::TEXT_DARK),
                            )
                            .fill(palette::accent())
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(8.0)),
                        )
                        .clicked()
                    {
                        self.apply_hardware_profile_and_sync();
                    }
                    if let Some(ref note) = self.hw_autosave_notice {
                        ui.label(
                            RichText::new(note)
                                .size(11.5)
                                .color(palette::GREEN),
                        );
                    }
                });

                if hw_changed {
                    self.auto_save_hardware_settings(sens_edited);
                }
            },
        );
    }

    /// 卡片：对局数据保存目录配置
    fn render_settings_data_folder_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        render_section_card(
            ui,
            tr(
                lang,
                "对局数据保存路径 & AI Coach 自动生成",
                "Session Data Folder & AI Coach Workspace Setup",
            ),
            |ui| {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "选择对局数据保存文件夹后，系统将在该文件夹下自动创建 sessions/ 与 AI Coach/，写入 AGENTS.md、CLAUDE.md、DATA_SCHEMA.md、ac_brief.py 等全套本地教练工具及 state/coach_state.json（已有的记忆与分析状态会自动保留）。",
                        "Selecting a folder creates sessions/ and AI Coach/, deploying AGENTS.md, CLAUDE.md, DATA_SCHEMA.md, ac_brief.py, and state/coach_state.json (existing memory & state are always preserved).",
                    ))
                    .size(12.0)
                    .color(palette::TEXT_SECONDARY),
                );
                ui.add_space(10.0);

                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "保存根目录:", "Save Root:"))
                            .size(12.5)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                    let input_w = (ui.available_width() - 160.0).clamp(200.0, 480.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings_path_input)
                            .hint_text(r"D:\KovaaksData")
                            .desired_width(input_w),
                    );

                    let pick_btn = egui::Button::new(
                        RichText::new(if self.folder_picker_busy {
                            tr(lang, "等待选择中...", "Choosing...")
                        } else {
                            tr(lang, "选择文件夹...", "Browse Folder...")
                        })
                        .bold()
                        .color(palette::TEXT_DARK),
                    )
                    .fill(palette::accent())
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(8.0))
                    .min_size(Vec2::new(112.0, 28.0));

                    if ui
                        .add_enabled(!self.folder_picker_busy, pick_btn)
                        .clicked()
                    {
                        self.folder_picker_busy = true;
                        if let Ok(mut g) = self.folder_picker_result.lock() {
                            *g = None;
                        }
                        spawn_windows_folder_picker(
                            Some(self.data_save_dir.clone()),
                            self.folder_picker_result.clone(),
                        );
                    }
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            !self.settings_path_input.trim().is_empty(),
                            egui::Button::new(tr(lang, "应用路径", "Apply Path")),
                        )
                        .clicked()
                    {
                        let target = PathBuf::from(self.settings_path_input.trim());
                        self.apply_new_data_save_dir(target, false);
                    }

                    if ui
                        .button(tr(lang, "恢复默认路径", "Reset Default"))
                        .clicked()
                    {
                        let default_dir = self.data_root.join("output");
                        self.apply_new_data_save_dir(default_dir, true);
                    }

                    if ui.button(tr(lang, "打开目录", "Open Folder")).clicked() {
                        if let Err(err) = open_folder_in_explorer(&self.data_save_dir) {
                            self.settings_feedback = Some((true, err));
                        }
                    }
                });

                ui.add_space(10.0);
                egui::Grid::new("settings_paths_preview")
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(tr(lang, "对局 JSON 目录:", "Sessions JSON Dir:"))
                                .size(11.5)
                                .color(palette::TEXT_SECONDARY),
                        );
                        ui.label(
                            RichText::new(self.sessions_dir.to_string_lossy().as_ref())
                                .monospace()
                                .size(11.5)
                                .color(palette::TEXT_PRIMARY),
                        );
                        ui.end_row();

                        ui.label(
                            RichText::new(tr(lang, "AI Coach 目录:", "AI Coach Dir:"))
                                .size(11.5)
                                .color(palette::TEXT_SECONDARY),
                        );
                        ui.label(
                            RichText::new(
                                ai_coach_dir_for_save_dir(&self.data_save_dir)
                                    .to_string_lossy()
                                    .as_ref(),
                            )
                            .monospace()
                            .size(11.5)
                            .color(palette::accent()),
                        );
                        ui.end_row();
                    });

                if let Some((is_err, ref msg)) = self.settings_feedback {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(msg)
                            .size(12.0)
                            .bold()
                            .color(if is_err { palette::RED } else { palette::GREEN }),
                    );
                }
            },
        );
    }

    /// 卡片：存储空间管理（并在清理对局/回放文件后同步刷新会话缓存与选中状态）
    fn render_settings_storage_section(&mut self, ui: &mut egui::Ui) {
        let outcome = crate::gui::storage_panel::render_storage_management_card(
            ui,
            self.lang,
            &self.data_save_dir,
            &self.sessions,
            &mut self.storage_panel,
        );
        if outcome.touched_sessions_or_replays {
            let deleted_replay = outcome.deleted_paths.iter().any(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.ends_with(".replay.json"))
                    .unwrap_or(false)
            });

            let mut selected_deleted = false;
            if let Some(ref sel) = self.selected_session_path {
                if !sel.exists() {
                    selected_deleted = true;
                    self.selected_session_path = None;
                    self.current_report = None;
                    self.current_replay = None;
                    self.replay_error = None;
                } else if deleted_replay {
                    let (rep, err) = self.read_replay_sidecar(sel);
                    self.current_replay = rep;
                    self.replay_error = err;
                }
            }
            if let Some(ref cmp_sel) = self.compare_session_path {
                if !cmp_sel.exists() {
                    self.clear_compare_session();
                } else if deleted_replay {
                    let cmp_path = cmp_sel.clone();
                    self.load_compare_session(&cmp_path);
                }
            }

            self.aggregated_cache_key = None;
            self.aggregated_view = None;
            self.refresh_sessions();
            if selected_deleted {
                // 回退选局由 refresh_sessions 内的选中收敛统一完成
                self.history_shell.show_telemetry_perf_curve = false;
            }
        }
    }

    /// 卡片：AI Coach 本地 Agent 文件完整性检查与快捷操作
    fn render_settings_ai_coach_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        render_section_card(
            ui,
            tr(
                lang,
                "本地 AI Coach Agent 文件状态检查",
                "Local AI Coach Agent Files Checklist",
            ),
            |ui| {
                let checks = inspect_ai_coach_workspace(&self.data_save_dir);
                let grid_cols = ((ui.available_width() / 205.0).floor() as usize).clamp(2, 4);
                egui::Grid::new("ai_coach_files_grid")
                    .num_columns(grid_cols)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        for (idx, (name, exists)) in checks.into_iter().enumerate() {
                            render_mini_pill(
                                ui,
                                &format!(
                                    "{} · {}",
                                    if exists {
                                        tr(lang, "就绪", "OK")
                                    } else {
                                        tr(lang, "缺失", "Missing")
                                    },
                                    name
                                ),
                                if exists {
                                    palette::GREEN
                                } else {
                                    palette::AMBER
                                },
                            );
                            if (idx + 1) % grid_cols == 0 {
                                ui.end_row();
                            }
                        }
                    });
                ui.add_space(8.0);
                // 使用说明：以上文件由外部 AI 编程 harness 读取，
                // 必须先在该 harness 内把 AI Coach 文件夹选为工作目录才会被自动加载。
                ui.label(
                    RichText::new(tr(
                        lang,
                        "用法：在 Claude Code / Codex / Cursor 等 harness 中把本程序生成的 AI Coach 文件夹选为工作目录（或直接在该文件夹内启动会话），Agent 会自动读取 AGENTS.md / CLAUDE.md 的引导；打完新对局后再点「生成 / 更新 Agent 引导文件」刷新数据即可。",
                        "Usage: in your harness (Claude Code / Codex / Cursor) select the AI Coach folder generated here as the workspace root, or launch the session inside that folder — the agent then reads AGENTS.md / CLAUDE.md automatically. Refresh with 'Generate / Refresh Agent Docs' after new sessions.",
                    ))
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                );
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(tr(
                                    lang,
                                    "生成 / 更新 Agent 引导文件",
                                    "Generate / Refresh Agent Docs",
                                ))
                                .bold()
                                .color(palette::TEXT_PRIMARY),
                            )
                            .fill(palette::BG_CARD_ALT)
                            .stroke(Stroke::new(1.0, palette::accent()))
                            .rounding(Rounding::same(8.0)),
                        )
                        .clicked()
                    {
                        match scaffold_ai_coach_workspace(&self.data_save_dir) {
                            Ok(rep) => {
                                self.coach_export_page.reload_state(&self.data_save_dir);
                                self.storage_panel.mark_dirty();
                                self.settings_feedback = Some((
                                    false,
                                    match lang {
                                        UiLang::Zh => format!(
                                            "已就绪 {}：新建 {} 项，刷新 {} 项，保留 {} 项（已有分析记录不受影响）",
                                            rep.ai_coach_dir.display(),
                                            rep.created_files.len(),
                                            rep.updated_files.len(),
                                            rep.preserved_files.len()
                                        ),
                                        UiLang::En => format!(
                                            "Workspace ready at {}: created {}, updated {}, kept {}",
                                            rep.ai_coach_dir.display(),
                                            rep.created_files.len(),
                                            rep.updated_files.len(),
                                            rep.preserved_files.len()
                                        ),
                                    },
                                ));
                            }
                            Err(err) => self.settings_feedback = Some((true, err)),
                        }
                    }

                    if ui
                        .button(tr(lang, "打开 AI Coach 文件夹", "Open AI Coach Folder"))
                        .clicked()
                    {
                        let dir = ai_coach_dir_for_save_dir(&self.data_save_dir);
                        if let Err(err) = open_folder_in_explorer(&dir) {
                            self.settings_feedback = Some((true, err));
                        }
                    }

                    if ui
                        .button(tr(lang, "前往 AI 教练导出页面", "Open AI Coach Export"))
                        .clicked()
                    {
                        self.coach_export_page.reload_state(&self.data_save_dir);
                        self.active_page = PrimaryNavPage::AiCoach;
                    }
                });
            },
        );
    }

    /// 卡片：检查更新与 GitHub 一键自动更新
    fn render_settings_updater_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let lang = self.lang;
        render_section_card(
            ui,
            tr(
                lang,
                "软件版本与检查更新（GitHub 一键自动升级）",
                "App Version & Auto-Update (GitHub Releases)",
            ),
            |ui| {
                let pkg_tag = current_pkg_version_tag();
                let eff_tag = effective_local_version_tag(&self.settings);
                let cur_ver_display = if !eff_tag.eq_ignore_ascii_case(&pkg_tag) {
                    format!("{}（Release {}）", pkg_tag, eff_tag)
                } else {
                    pkg_tag
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{}: {}",
                            tr(lang, "当前版本", "Current Version"),
                            cur_ver_display
                        ))
                        .size(12.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(format!("·  {}", RELEASES_PAGE_URL))
                            .size(11.0)
                            .color(palette::TEXT_MUTED),
                    );
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "一键更新仅替换程序本身（.exe），绝不会覆盖个人对局数据、配置或 AI Coach 记忆目录。",
                        "One-click update replaces executables only; your sessions, settings, and AI Coach memory are untouched.",
                    ))
                    .size(11.0)
                    .color(palette::TEXT_SECONDARY),
                );
                ui.add_space(8.0);

                let upd_status = self.updater.status_snapshot();
                let busy = self.updater.is_busy();
                ui.horizontal_wrapped(|ui| {
                    let check_btn = egui::Button::new(
                        RichText::new(if matches!(upd_status, UpdateStatus::Checking) {
                            tr(lang, "正在检查 GitHub 最新版本...", "Checking GitHub...")
                        } else {
                            tr(lang, "检查更新", "Check for Updates")
                        })
                        .bold()
                        .color(palette::TEXT_DARK),
                    )
                    .fill(if busy { palette::TEXT_MUTED } else { palette::accent() })
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(8.0))
                    .min_size(Vec2::new(110.0, 28.0));
                    if ui.add_enabled(!busy, check_btn).clicked() {
                        self.updater.start_check(ctx.clone(), &self.settings, lang);
                    }

                    if ui
                        .button(tr(
                            lang,
                            "在浏览器打开 GitHub Releases",
                            "Open GitHub Releases",
                        ))
                        .clicked()
                    {
                        if let Err(err) = open_releases_page_in_browser() {
                            self.settings_feedback = Some((true, err));
                        }
                    }
                });

                ui.add_space(8.0);
                match upd_status {
                    UpdateStatus::Idle => {}
                    UpdateStatus::Checking => {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "正在连接 GitHub Releases 获取最新版本标签与安装包...",
                                "Connecting to GitHub Releases...",
                            ))
                            .size(11.5)
                            .color(palette::chart_secondary()),
                        );
                    }
                    UpdateStatus::UpToDate {
                        local_tag,
                        remote_tag,
                    } => {
                        ui.label(
                            RichText::new(match lang {
                                UiLang::Zh => format!(
                                    "当前已是最新版本（本地 {} / GitHub 最新 {}）",
                                    local_tag, remote_tag
                                ),
                                UiLang::En => format!(
                                    "Up to date (Local {} / GitHub {})",
                                    local_tag, remote_tag
                                ),
                            })
                            .size(12.0)
                            .bold()
                            .color(palette::GREEN),
                        );
                    }
                    UpdateStatus::UpdateAvailable {
                        local_tag,
                        remote_tag,
                        asset_name,
                        download_url,
                        size_bytes,
                        is_zip,
                    } => {
                        let size_txt = size_bytes
                            .map(|b| format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)))
                            .unwrap_or_else(|| "—".to_string());
                        egui::Frame::none()
                            .fill(palette::BG_CARD_ALT)
                            .stroke(Stroke::new(1.0, palette::GREEN))
                            .rounding(Rounding::same(8.0))
                            .inner_margin(Margin::symmetric(12.0, 8.0))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(match lang {
                                            UiLang::Zh => format!(
                                                "发现新版本 {}（当前 {}）· 附件: {} ({})",
                                                remote_tag, local_tag, asset_name, size_txt
                                            ),
                                            UiLang::En => format!(
                                                "New version {} available (current {}) · {} ({})",
                                                remote_tag, local_tag, asset_name, size_txt
                                            ),
                                        })
                                        .size(12.0)
                                        .bold()
                                        .color(palette::TEXT_PRIMARY),
                                    );
                                    let upd_btn = egui::Button::new(
                                        RichText::new(tr(
                                            lang,
                                            "一键下载并自动更新",
                                            "One-Click Update & Restart",
                                        ))
                                        .bold()
                                        .color(palette::TEXT_DARK),
                                    )
                                    .fill(palette::GREEN)
                                    .stroke(Stroke::NONE)
                                    .rounding(Rounding::same(8.0))
                                    .min_size(Vec2::new(148.0, 28.0));
                                    if ui.add(upd_btn).clicked() {
                                        self.updater.start_one_click_update(
                                            ctx.clone(),
                                            UpdateDownload {
                                                remote_tag,
                                                asset_name,
                                                download_url,
                                                is_zip,
                                            },
                                            lang,
                                        );
                                    }
                                });
                            });
                    }
                    UpdateStatus::RemoteOlderNote {
                        local_tag,
                        remote_tag,
                        asset_name,
                        download_url,
                        size_bytes,
                        is_zip,
                    } => {
                        let size_txt = size_bytes
                            .map(|b| format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)))
                            .unwrap_or_else(|| "—".to_string());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(match lang {
                                    UiLang::Zh => format!(
                                        "当前程序 ({}) 版本号不低于 GitHub 最新 Release ({}) · 可选安装包: {} ({})",
                                        local_tag, remote_tag, asset_name, size_txt
                                    ),
                                    UiLang::En => format!(
                                        "Current build ({}) is already >= GitHub Release ({}) · {} ({})",
                                        local_tag, remote_tag, asset_name, size_txt
                                    ),
                                })
                                .size(11.5)
                                .color(palette::TEXT_SECONDARY),
                            );
                            if ui
                                .small_button(tr(
                                    lang,
                                    "下载并安装该 Release",
                                    "Install This Release",
                                ))
                                .clicked()
                            {
                                self.updater.start_one_click_update(
                                    ctx.clone(),
                                    UpdateDownload { remote_tag, asset_name, download_url, is_zip },
                                    lang,
                                );
                            }
                        });
                    }
                    UpdateStatus::Downloading {
                        remote_tag,
                        asset_name,
                    } => {
                        ui.label(
                            RichText::new(match lang {
                                UiLang::Zh => format!(
                                    "正在从 GitHub 下载 {} ({}) 并校验解压，完成后将自动重启软件...",
                                    remote_tag, asset_name
                                ),
                                UiLang::En => format!(
                                    "Downloading {} ({}) and staging update...",
                                    remote_tag, asset_name
                                ),
                            })
                            .size(12.0)
                            .bold()
                            .color(palette::AMBER),
                        );
                    }
                    UpdateStatus::ReadyToRestart { remote_tag } => {
                        ui.label(
                            RichText::new(match lang {
                                UiLang::Zh => format!(
                                    "更新包 {} 准备就绪，正在关闭并重启新版程序...",
                                    remote_tag
                                ),
                                UiLang::En => format!(
                                    "Update {} staged; restarting application...",
                                    remote_tag
                                ),
                            })
                            .size(12.0)
                            .bold()
                            .color(palette::GREEN),
                        );
                    }
                    UpdateStatus::Error(err) => {
                        ui.label(
                            RichText::new(err)
                                .size(11.5)
                                .bold()
                                .color(palette::RED),
                        );
                    }
                }
            },
        );
    }

    #[allow(dead_code)]
    fn render_left_sidebar(&mut self, ctx: &egui::Context) {
        let mut clicked_path: Option<PathBuf> = None;
        let lang = self.lang;

        egui::SidePanel::left("sessions_sidebar")
            .resizable(true)
            .default_width(252.0)
            .min_width(205.0)
            .max_width(360.0)
            .frame(
                egui::Frame::none()
                    .fill(palette::BG_PANEL)
                    .stroke(Stroke::NONE)
                    .inner_margin(Margin::symmetric(12.0, 12.0)),
            )
            .show(ctx, |ui| {
                // 二级边栏标题：历史对局 + 刷新
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "历史对局记录", "Session History"))
                            .size(type_scale::PAGE_TITLE)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button(
                                RichText::new(tr(lang, "刷新", "Refresh"))
                                    .color(palette::TEXT_PRIMARY),
                            )
                            .clicked()
                        {
                            self.refresh_sessions();
                        }
                    });
                });

                ui.add_space(8.0);

                // 场景搜索过滤框
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "搜索:", "Search:"))
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                    );
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .hint_text(tr(
                                lang,
                                "输入场景名 / 日期 / 文件名...",
                                "Scenario / date / file...",
                            ))
                            .desired_width(f32::INFINITY),
                    );
                    if !self.search_query.is_empty() && resp.lost_focus() {
                        // 保持过滤状态
                    }
                });

                ui.add_space(6.0);

                // 按日期筛选（日历选择器：可筛选日期用青绿色高亮标记，带局数展示）
                let available_dates = collect_available_dates(&self.sessions);
                let run_unit = tr(lang, "局", " runs");
                let selected_date_text = match self.selected_date_filter.as_deref() {
                    Some(day) => {
                        let cnt = available_dates
                            .iter()
                            .find(|(d, _)| d == day)
                            .map(|(_, c)| *c)
                            .unwrap_or(0);
                        format!("{} ({}{})", day, cnt, run_unit)
                    }
                    None => format!(
                        "{} ({}{})",
                        tr(lang, "全部日期", "All Dates"),
                        self.sessions.len(),
                        run_unit
                    ),
                };
                let calendar_popup_id = ui.make_persistent_id("sidebar_date_calendar_popup");
                let mut date_btn_resp_opt: Option<egui::Response> = None;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "日期:", "Date:"))
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                    );
                    let clear_reserve = if self.selected_date_filter.is_some() {
                        26.0
                    } else {
                        0.0
                    };
                    let btn_w = (ui.available_width() - clear_reserve).max(90.0);
                    let is_filtered = self.selected_date_filter.is_some();
                    let (btn_rect, resp) =
                        ui.allocate_exact_size(Vec2::new(btn_w, 24.0), egui::Sense::click());
                    if ui.is_rect_visible(btn_rect) {
                        let bg = if is_filtered {
                            palette::accent_soft(if resp.hovered() { 54 } else { 38 })
                        } else if resp.hovered() {
                            palette::BG_RAISED
                        } else {
                            palette::BG_CARD_ALT
                        };
                        let fg = if is_filtered {
                            palette::accent()
                        } else {
                            palette::TEXT_PRIMARY
                        };
                        ui.painter().rect_filled(btn_rect, Rounding::same(7.0), bg);
                        if resp.has_focus() {
                            ui.painter().rect_stroke(
                                btn_rect,
                                Rounding::same(7.0),
                                Stroke::new(1.0, palette::border_accent()),
                            );
                        }
                        let font = egui::FontId::proportional(type_scale::CAPTION);
                        let max_lbl_w = (btn_rect.width() - 26.0).max(24.0);
                        let mut lbl = selected_date_text.clone();
                        let mut g = ui.painter().layout_no_wrap(lbl.clone(), font.clone(), fg);
                        while g.size().x > max_lbl_w && lbl.chars().count() > 1 {
                            lbl = lbl.trim_end_matches('…').to_string();
                            lbl.pop();
                            lbl.push('…');
                            g = ui.painter().layout_no_wrap(lbl.clone(), font.clone(), fg);
                        }
                        ui.painter().galley(
                            Pos2::new(
                                btn_rect.left() + 8.0,
                                btn_rect.center().y - g.size().y * 0.5,
                            ),
                            g,
                            fg,
                        );
                        crate::gui::widgets::paint_caret_down(
                            ui.painter(),
                            Pos2::new(btn_rect.right() - 11.0, btn_rect.center().y),
                            7.5,
                            fg,
                        );
                    }
                    if resp.clicked() {
                        if self.sidebar_calendar_month.is_none() {
                            let seed_day = self
                                .selected_date_filter
                                .as_deref()
                                .and_then(parse_ymd_days)
                                .or_else(|| {
                                    available_dates.first().and_then(|(d, _)| parse_ymd_days(d))
                                })
                                .unwrap_or_else(today_days_local);
                            let (sy, sm, _) = civil_from_days(seed_day);
                            self.sidebar_calendar_month = Some((sy, sm));
                        }
                        ui.memory_mut(|mem| mem.toggle_popup(calendar_popup_id));
                    }
                    date_btn_resp_opt = Some(resp);
                    if self.selected_date_filter.is_some()
                        && ui
                            .small_button("×")
                            .on_hover_text(tr(lang, "清除日期筛选", "Clear date filter"))
                            .clicked()
                    {
                        self.selected_date_filter = None;
                        ui.memory_mut(|mem| mem.close_popup());
                    }
                });

                if let Some(ref anchor_resp) = date_btn_resp_opt {
                    egui::popup_below_widget(
                        ui,
                        calendar_popup_id,
                        anchor_resp,
                        egui::PopupCloseBehavior::CloseOnClickOutside,
                        |ui| {
                            render_sidebar_calendar_popup(
                                ui,
                                lang,
                                &available_dates,
                                &mut self.selected_date_filter,
                                &mut self.sidebar_calendar_month,
                            );
                        },
                    );
                }

                ui.add_space(6.0);

                // 按练习项目筛选下拉框（按每个项目最近游玩时间降序：最新打的排在最上方）
                let available_scenarios = collect_available_scenarios_by_recency(&self.sessions);
                let selected_scen_text = match self.selected_scenario_filter.as_deref() {
                    Some(scen) => {
                        let cnt = available_scenarios
                            .iter()
                            .find(|(name, _)| name == scen)
                            .map(|(_, c)| *c)
                            .unwrap_or(0);
                        format!("{} ({}{})", scen, cnt, run_unit)
                    }
                    None => format!(
                        "{} ({}{})",
                        tr(lang, "全部项目", "All Scenarios"),
                        self.sessions.len(),
                        run_unit
                    ),
                };
                let prev_scenario = self.selected_scenario_filter.clone();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "项目:", "Scenario:"))
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                    );
                    egui::ComboBox::from_id_source("sidebar_scenario_filter")
                        .selected_text(selected_scen_text)
                        .width(ui.available_width())
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.selected_scenario_filter,
                                None,
                                format!(
                                    "{} ({}{})",
                                    tr(lang, "全部项目", "All Scenarios"),
                                    self.sessions.len(),
                                    run_unit
                                ),
                            );
                            for (scen, count) in &available_scenarios {
                                ui.selectable_value(
                                    &mut self.selected_scenario_filter,
                                    Some(scen.clone()),
                                    format!("{} ({}{})", scen, count, run_unit),
                                );
                            }
                        });
                });
                if self.selected_scenario_filter != prev_scenario {
                    if let (Some(ref scen), Some(cat)) = (
                        &self.selected_scenario_filter,
                        self.selected_category_filter,
                    ) {
                        let has_match = self
                            .sessions
                            .iter()
                            .any(|s| s.scenario_name.trim() == scen.trim() && s.category == cat);
                        if !has_match {
                            self.selected_category_filter = None;
                        }
                    }
                }

                ui.add_space(6.0);

                // 按项目类型筛选药丸栏（全部 / 跟枪 / 静态 / 目标选择 / 其他）
                let query_lower = self.search_query.trim().to_lowercase();
                let selected_date_ref = self.selected_date_filter.as_deref();
                let selected_scen_ref = self.selected_scenario_filter.as_deref();
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    let all_in_date_query = self
                        .sessions
                        .iter()
                        .filter(|s| {
                            matches_session_filters_with_scenario(
                                s,
                                &query_lower,
                                selected_date_ref,
                                selected_scen_ref,
                                None,
                            )
                        })
                        .count();
                    let all_active = self.selected_category_filter.is_none();
                    if render_category_filter_chip(
                        ui,
                        &format!("{} {}", tr(lang, "全部", "All"), all_in_date_query),
                        all_active,
                        palette::accent(),
                    )
                    .clicked()
                    {
                        self.selected_category_filter = None;
                    }
                    for cat in ScenarioCategory::ALL {
                        let cat_cnt = self
                            .sessions
                            .iter()
                            .filter(|s| {
                                matches_session_filters_with_scenario(
                                    s,
                                    &query_lower,
                                    selected_date_ref,
                                    selected_scen_ref,
                                    Some(cat),
                                )
                            })
                            .count();
                        let active = self.selected_category_filter == Some(cat);
                        let resp = render_category_filter_chip(
                            ui,
                            &format!("{} {}", cat.label_i18n(lang), cat_cnt),
                            active,
                            category_accent_color(cat),
                        )
                        .on_hover_text(cat.hint_i18n(lang));
                        if resp.clicked() {
                            self.selected_category_filter = if active { None } else { Some(cat) };
                        }
                    }
                });

                let selected_category = self.selected_category_filter;
                let filtered_count = self
                    .sessions
                    .iter()
                    .filter(|s| {
                        matches_session_filters_with_scenario(
                            s,
                            &query_lower,
                            selected_date_ref,
                            selected_scen_ref,
                            selected_category,
                        )
                    })
                    .count();
                let has_active_filter = !query_lower.is_empty()
                    || self.selected_date_filter.is_some()
                    || self.selected_scenario_filter.is_some()
                    || self.selected_category_filter.is_some();

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} ({}/{})",
                            tr(lang, "历史对局", "Sessions"),
                            filtered_count,
                            self.sessions.len()
                        ))
                        .size(11.0)
                        .color(palette::TEXT_MUTED),
                    );
                    if has_active_filter {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .small_button(
                                    RichText::new(tr(lang, "重置筛选", "Reset"))
                                        .size(10.5)
                                        .color(palette::AMBER),
                                )
                                .clicked()
                            {
                                self.search_query.clear();
                                self.selected_date_filter = None;
                                self.selected_scenario_filter = None;
                                self.selected_category_filter = None;
                            }
                        });
                    }
                });
                ui.add_space(6.0);

                // 历史对局卡片列表
                let selected_date_ref = self.selected_date_filter.as_deref();
                let selected_scen_ref = self.selected_scenario_filter.as_deref();
                let selected_category = self.selected_category_filter;
                let query_lower = self.search_query.trim().to_lowercase();
                egui::ScrollArea::vertical()
                    .id_source("sidebar_session_list")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if filtered_count == 0 && !self.sessions.is_empty() {
                            ui.add_space(16.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "当前筛选条件下暂无匹配对局",
                                        "No matching sessions for active filters",
                                    ))
                                    .size(12.0)
                                    .color(palette::TEXT_SECONDARY),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "可切换日期 / 项目 / 项目类型或点击「重置筛选」",
                                        "Change date / scenario / category or click Reset",
                                    ))
                                    .size(10.5)
                                    .color(palette::TEXT_MUTED),
                                );
                            });
                            return;
                        }
                        for entry in &self.sessions {
                            if !matches_session_filters_with_scenario(
                                entry,
                                &query_lower,
                                selected_date_ref,
                                selected_scen_ref,
                                selected_category,
                            ) {
                                continue;
                            }
                            let is_selected = self
                                .selected_session_path
                                .as_deref()
                                .map(|p| p == entry.path.as_path())
                                .unwrap_or(false);

                            // 指标行：1 枚类别彩色小圆点 + 纯净次级灰指标（Score · Acc · TTK）
                            let third_metric =
                                if entry.category == ScenarioCategory::Tracking {
                                    if entry.max_on_target_streak_ms > 0.0 {
                                        format!(
                                            "{} {}",
                                            tr(lang, "最长在靶", "Streak"),
                                            crate::gui::data::format_streak_duration(
                                                entry.max_on_target_streak_ms
                                            )
                                        )
                                    } else {
                                        tr(lang, "最长在靶 —", "Streak —").to_string()
                                    }
                                } else if ttk_sample_valid(entry.avg_ttk_ms, entry.kills_total) {
                                    format!("TTK {:.0}ms", entry.avg_ttk_ms)
                                } else {
                                    "TTK —".to_string()
                                };
                            let metrics_line = format!(
                                "{}   ·   Score {:.0}   ·   Acc {:.1}%   ·   {}",
                                entry.category.label_i18n(lang),
                                entry.official_score,
                                entry.accuracy_pct,
                                third_metric
                            );
                            let flag = if entry.is_backfill {
                                Some((tr(lang, "Raw回填", "Backfill"), palette::AMBER))
                            } else if entry.is_synthetic {
                                Some((tr(lang, "合成演示", "Synthetic"), palette::ORANGE))
                            } else if entry.is_empty_run {
                                Some((tr(lang, "0发空局", "Empty"), palette::TEXT_MUTED))
                            } else {
                                None
                            };

                            let frame_resp = render_session_list_row(
                                ui,
                                entry.path.as_os_str().to_string_lossy().as_ref(),
                                &entry.scenario_name,
                                category_accent_color(entry.category),
                                &metrics_line,
                                &entry.date_label,
                                &entry.file_name,
                                flag,
                                is_selected,
                            );

                            let frame_resp = frame_resp.on_hover_text({
                                let ts_display = if entry.timestamp_utc.is_empty() {
                                    entry.date_label.clone()
                                } else {
                                    format!("{} (UTC: {})", entry.date_label, entry.timestamp_utc)
                                };
                                format!(
                                    "{}: {}\n{} hash: {}\n{}: {}\n{}: {}\n{}: {}",
                                    tr(lang, "项目类型", "Category"),
                                    entry.category.label_i18n(lang),
                                    tr(lang, "场景", "Scenario"),
                                    entry.scenario_hash,
                                    tr(lang, "时间戳", "Timestamp"),
                                    ts_display,
                                    tr(lang, "坐标口径", "Coord"),
                                    entry.coordinate_system,
                                    tr(lang, "文件", "File"),
                                    entry.file_name
                                )
                            });

                            if frame_resp.clicked() {
                                clicked_path = Some(entry.path.clone());
                            }
                            if frame_resp.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }

                            ui.add_space(2.0);
                        }
                    });
            });

        if let Some(path) = clicked_path {
            self.load_session(&path);
        }
    }
}

/// 历史对局列表行（Apple 化）。
///
/// - 默认**无描边、无底色**，仅悬停时浮现 5% 白色圆角底；
/// - 选中态给柔和强调色圆角高亮 + 左侧胶囊指示条（约 120ms 淡入淡出）；
/// - 第 1 行：场景名（Semibold）；仅异常状态才追加一枚克制的文字小标；
/// - 第 2 行：1 枚类别彩色小圆点 + 纯净次级灰指标行（Score · Acc · TTK）；
/// - 第 3 行：日期（左）+ 文件名（右），弱化到脚注灰。
///
/// 抽出为独立函数，供侧边栏列表与设计系统截图画廊共用，保证两处视觉完全一致。
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_session_list_row(
    ui: &mut egui::Ui,
    anim_key: &str,
    title: &str,
    category_color: Color32,
    metrics_line: &str,
    date_label: &str,
    file_name: &str,
    flag: Option<(&str, Color32)>,
    is_selected: bool,
) -> egui::Response {
    let anim_id = ui.make_persistent_id(("graphite_session_row", anim_key));
    let t = ui.ctx().animate_bool_with_time(anim_id, is_selected, 0.12);

    let row_w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(row_w, 64.0), Sense::click());
    let rounding = Rounding::same(8.0);
    let painter = ui.painter().with_clip_rect(rect);

    if resp.hovered() && !is_selected {
        painter.rect_filled(
            rect,
            rounding,
            palette::tint(Color32::WHITE, 12),
        );
    }
    if t > 0.002 {
        painter.rect_filled(
            rect,
            rounding,
            palette::accent_soft((52.0 * t).round().clamp(0.0, 255.0) as u8),
        );
        let half = 11.0 * t;
        let bar = Rect::from_min_max(
            Pos2::new(rect.min.x + 4.0, rect.center().y - half),
            Pos2::new(rect.min.x + 7.0, rect.center().y + half),
        );
        painter.rect_filled(bar, Rounding::same(1.5), palette::accent());
    }

    let inner_left = rect.min.x + 13.0;

    painter.text(
        Pos2::new(inner_left, rect.min.y + 15.0),
        Align2::LEFT_CENTER,
        truncate_str(title, 30),
        crate::gui::theme::semibold_font(ui.ctx(), type_scale::BODY),
        palette::TEXT_PRIMARY,
    );
    if let Some((flag_text, flag_col)) = flag {
        painter.text(
            Pos2::new(rect.max.x - 10.0, rect.min.y + 15.0),
            Align2::RIGHT_CENTER,
            flag_text,
            crate::gui::theme::semibold_font(ui.ctx(), type_scale::FOOTNOTE),
            flag_col,
        );
    }

    let y2 = rect.min.y + 34.0;
    painter.circle_filled(Pos2::new(inner_left + 3.0, y2), 3.0, category_color);
    painter.text(
        Pos2::new(inner_left + 11.0, y2),
        Align2::LEFT_CENTER,
        metrics_line,
        egui::FontId::proportional(type_scale::FOOTNOTE),
        palette::TEXT_SECONDARY,
    );

    let y3 = rect.min.y + 51.0;
    painter.text(
        Pos2::new(inner_left, y3),
        Align2::LEFT_CENTER,
        date_label,
        egui::FontId::proportional(type_scale::FOOTNOTE),
        palette::TEXT_MUTED,
    );
    painter.text(
        Pos2::new(rect.max.x - 10.0, y3),
        Align2::RIGHT_CENTER,
        truncate_str(file_name, 22),
        egui::FontId::proportional(type_scale::FOOTNOTE),
        palette::TEXT_MUTED,
    );

    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// 项目类型对应的主题强调色
pub(crate) fn category_accent_color(cat: ScenarioCategory) -> Color32 {
    match cat {
        ScenarioCategory::Tracking => palette::accent(),
        ScenarioCategory::Static => palette::GREEN,
        ScenarioCategory::TargetSwitching => palette::VIOLET,
        ScenarioCategory::Other => palette::AMBER,
    }
}

/// 渲染侧边栏项目类型筛选药丸按钮（Apple 化：无描边，激活态为柔和强调色底 + 强调色文字）
pub(crate) fn render_category_filter_chip(
    ui: &mut egui::Ui,
    text: &str,
    active: bool,
    accent: Color32,
) -> egui::Response {
    let btn = egui::Button::new(
        RichText::new(text)
            .size(type_scale::FOOTNOTE)
            .bold()
            .color(if active {
                accent
            } else {
                palette::TEXT_SECONDARY
            }),
    )
    .fill(if active {
        palette::tint(accent, 52)
    } else {
        palette::BG_CARD_ALT
    })
    .stroke(Stroke::NONE)
    .rounding(Rounding::same(11.0))
    .min_size(Vec2::new(0.0, 22.0));
    ui.add(btn)
}

/// 顶部 7-Tab 切换栏：直接复用 Apple 分段滑块组件（不再手写第二套逻辑）。
fn render_tab_bar(ui: &mut egui::Ui, active_tab: &mut ActiveTabId, tabs: &[(ActiveTabId, &str)]) {
    render_segmented_tab_bar(ui, active_tab, tabs);
}

fn render_collector_status_badge(
    ui: &mut egui::Ui,
    status: &CollectorStatus,
    mem_hz: u32,
    raw_hz: u32,
    lang: UiLang,
) {
    let (label, color) = match status {
        CollectorStatus::WaitingForGame => (
            tr(lang, "等待游戏", "Waiting"),
            palette::TEXT_MUTED,
        ),
        CollectorStatus::IdleInMenu => (
            tr(lang, "已连接", "Connected"),
            palette::GREEN,
        ),
        CollectorStatus::InChallenge { .. } => {
            (tr(lang, "采集中", "Live"), palette::accent())
        }
        CollectorStatus::Exporting => (
            tr(lang, "导出中", "Saving"),
            palette::AMBER,
        ),
    };

    let resp = egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(8.0, 5.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                ui.painter().circle_filled(
                    dot_rect.center(),
                    4.5,
                    palette::tint(color, 44),
                );
                ui.painter().circle_filled(dot_rect.center(), 2.8, color);
                ui.add(
                    egui::Label::new(
                        RichText::new(label)
                            .size(11.5)
                            .bold()
                            .color(if matches!(status, CollectorStatus::WaitingForGame) {
                                palette::TEXT_SECONDARY
                            } else {
                                color
                            }),
                    )
                    .truncate(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{mem_hz}Hz"))
                            .size(10.5)
                            .monospace()
                            .color(palette::TEXT_MUTED),
                    );
                });
            });
        })
        .response;
    resp.on_hover_text(format!("Mem: {} Hz • RawInput: {} Hz", mem_hz, raw_hz));
}

fn collector_diagnostic_text(
    diag: &CollectorDiagnostic,
    lang: UiLang,
) -> (&'static str, String, Color32) {
    match diag {
        CollectorDiagnostic::AttachAccessDenied { pid } => (
            tr(lang, "读取权限被拒绝", "Process Access Denied"),
            if lang == UiLang::Zh {
                format!(
                    "无法读取游戏进程 (PID {})：请检查 KovaaK's/Steam 是否以管理员身份运行，或被安全软件拦截。",
                    pid
                )
            } else {
                format!(
                    "Cannot read game (PID {}): check if KovaaK's/Steam runs as Admin or is blocked by AV.",
                    pid
                )
            },
            palette::RED,
        ),
        CollectorDiagnostic::AttachFailed(err) => (
            tr(lang, "进程连接失败", "Attach Failed"),
            err.clone(),
            palette::RED,
        ),
        CollectorDiagnostic::AobScanFailed(detail) => (
            tr(lang, "游戏特征扫描失败", "AOB Scan Failed"),
            if lang == UiLang::Zh {
                format!(
                    "未定位到 UE4 内存入口（{}），可能是游戏刚更新或内存读取受限。",
                    detail
                )
            } else {
                format!(
                    "UE4 globals not found ({}); game may have updated or memory read is blocked.",
                    detail
                )
            },
            palette::RED,
        ),
        CollectorDiagnostic::ReflectionFailed(detail) => (
            tr(lang, "偏移反射未就绪", "Reflection Incomplete"),
            if lang == UiLang::Zh {
                format!(
                    "UE4 关键类反射未完成（{}），若游戏刚启动请稍候 2 秒自动重试。",
                    detail
                )
            } else {
                format!(
                    "UE4 class reflection incomplete ({}); auto-retrying in 2s if game is still loading.",
                    detail
                )
            },
            palette::RED,
        ),
        CollectorDiagnostic::ReadStalled {
            consecutive_failures,
        } => (
            tr(lang, "内存采样断流 (0 Hz)", "Memory Sampling Stalled (0 Hz)"),
            if lang == UiLang::Zh {
                format!(
                    "已连接游戏进程，但连续 {} 次未能读取到有效相机/控制器数据，正在自动刷新偏移缓存。",
                    consecutive_failures
                )
            } else {
                format!(
                    "Attached to game, but failed to read camera/controller for {} ticks; auto-rebuilding offset cache.",
                    consecutive_failures
                )
            },
            palette::RED,
        ),
        CollectorDiagnostic::GameDirMissing => (
            tr(lang, "未找到游戏结算目录", "Game Path Missing"),
            tr(
                lang,
                "500Hz 实时内存正常，但未找到 performances/stats；请到「设置 → KovaaK's 游戏目录」手动指定以保存结算报告。",
                "500Hz memory OK, but performances/stats not found. Set KovaaK's Game Path in Settings to save reports.",
            )
            .to_string(),
            palette::AMBER,
        ),
    }
}

fn render_collector_diagnostic_banner(
    ui: &mut egui::Ui,
    diag: &CollectorDiagnostic,
    lang: UiLang,
) -> bool {
    let (title, hint, color) = collector_diagnostic_text(diag, lang);
    let sub = tr(
        lang,
        "悬停查看详情 · 点击前往设置",
        "Hover details · Click Settings",
    );

    let resp = egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, color))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(8.0, 5.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(title)
                    .size(type_scale::FOOTNOTE)
                    .bold()
                    .color(color),
            );
            ui.label(
                RichText::new(sub)
                    .size(10.0)
                    .color(palette::TEXT_SECONDARY),
            );
        })
        .response
        .interact(egui::Sense::click())
        .on_hover_text(hint);
    resp.clicked()
}

/// 场景元信息栏：只渲染状态徽章与时间 / 时长 / 采样率行。
///
/// **不得再画项目名**：历史页项目名的唯一入口是 `history_shell::render_scenario_trigger`。
fn render_session_header_bar(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    lang: UiLang,
    agg_opt: Option<&AggregatedSessionView>,
) {
    let cur_lang = lang;
    let meta = &report.session_meta;
    let ic = &meta.integrity_check;
    let coord = &report.accuracy_heatmap.coordinate_system;
    let is_backfill = is_backfill_coordinate_system(coord);
    let is_synth = is_synthetic_scenario_hash(&meta.scenario_hash);
    let is_beam_batched = is_beam_batched_session(report);
    let is_beam_tick = is_beam_tick_session(report);
    let is_tracking_session = is_continuous_beam_tracking(report);

    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.horizontal_wrapped(|ui| {
                if let Some(agg) = agg_opt {
                    render_mini_pill(
                        ui,
                        &if cur_lang == UiLang::Zh {
                            format!("{} 局聚合视图", agg.run_count)
                        } else {
                            format!("Aggregated {} Runs", agg.run_count)
                        },
                        palette::accent(),
                    );
                }
                render_mini_pill(
                    ui,
                    if ic.perf_file_matched {
                        tr(cur_lang, "官方对齐", "Official Aligned")
                    } else {
                        tr(cur_lang, "未匹配官方成绩", "Unmatched Perf")
                    },
                    if ic.perf_file_matched {
                        palette::GREEN
                    } else {
                        palette::AMBER
                    },
                )
                .on_hover_ui(|ui| {
                    ui.set_max_width(320.0);
                    ui.label(
                        RichText::new(crate::gui::glossary::texts::PERF_ALIGNMENT)
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                    );
                });
                crate::gui::glossary::help_marker(
                    ui,
                    crate::gui::glossary::texts::PERF_ALIGNMENT,
                );
                if is_backfill {
                    render_mini_pill(
                        ui,
                        tr(cur_lang, "RawInput 回填", "RawInput Backfill"),
                        palette::AMBER,
                    );
                } else if is_valid_3d_coordinate_system(coord) {
                    render_mini_pill(
                        ui,
                        tr(cur_lang, "3D 靶面遥测", "3D Target Telemetry"),
                        palette::accent(),
                    );
                }
                if is_synth {
                    render_mini_pill(
                        ui,
                        tr(cur_lang, "合成数据", "Synthetic"),
                        palette::ORANGE,
                    );
                }
                if is_tracking_session {
                    render_mini_pill(
                        ui,
                        tr(cur_lang, "连续跟靶口径", "Tracking Mode"),
                        palette::TEAL,
                    );
                } else if is_beam_tick {
                    render_mini_pill(
                        ui,
                        tr(cur_lang, "光束转火口径", "Beam Switching Mode"),
                        palette::TEAL,
                    );
                } else if !has_shot_events(report) {
                    render_mini_pill(
                        ui,
                        tr(cur_lang, "未产出逐发事件", "No Click Events"),
                        palette::AMBER,
                    );
                }
                if is_beam_batched {
                    render_mini_pill(
                        ui,
                        &format!(
                            "~50Hz ({}/{})",
                            report.shot_events.len(),
                            ic.official_shots_fired
                        ),
                        palette::chart_secondary(),
                    );
                }
                if let Some((comp_fired, comp_hit)) = opening_baseline_compensation(report) {
                    render_mini_pill(
                        ui,
                        &format!("{}+{}", tr(cur_lang, "开局补偿 ", "Startup +"), comp_fired),
                        palette::AMBER,
                    )
                    .on_hover_text(if cur_lang == UiLang::Zh {
                        format!(
                            "挑战开始瞬间武器 / Bot 句柄尚未挂载，任务包 E 以首帧计数器基线补偿 +{} 发开火 / +{} 发命中（官方 {} 发）。",
                            comp_fired, comp_hit, ic.official_shots_fired
                        )
                    } else {
                        format!(
                            "Opening mount blind-window compensation: +{} fired / +{} hit (Official {}).",
                            comp_fired, comp_hit, ic.official_shots_fired
                        )
                    });
                }
                // 逐帧数据不完整（仅官方成绩 / 暂停未对齐 / 计数器对不上）时显式提示：
                // 否则用户会疑惑「这局有分数，为什么没有热力球、也不进 7D 聚合」。
                // 仅限单局视图：1D/7D/30D/AllTime 聚合视图把回填局与无 `.perf` 局的官方计数
                // 合并到一条报告，`official_shots_fired != telemetry_shots_fired` 是聚合口径的
                // 正常结果，不能据此给整个聚合视图挂「不完整」红牌。
                if agg_opt.is_none() && ic.incomplete_frames() && !is_backfill {
                    render_mini_pill(
                        ui,
                        tr(
                            cur_lang,
                            "逐帧数据不完整（仅保留官方成绩）",
                            "Incomplete Frames (Official Score Only)",
                        ),
                        palette::RED,
                    )
                    .on_hover_text(crate::gui::review_charts::describe_incomplete_frame_reason(
                        report, cur_lang,
                    ));
                }
            });
            ui.add_space(2.0);
            let time_span_text = if let Some(agg) = agg_opt {
                if !agg.date_start.is_empty() {
                    format!("{} ~ {}", agg.date_start, agg.date_end)
                } else {
                    format_timestamp_short(&meta.timestamp_utc)
                }
            } else {
                format_timestamp_short(&meta.timestamp_utc)
            };
            let legacy_budget =
                (meta.duration_sec - 1000.0).abs() < 0.5 && report.replay_file.is_some();
            let duration_text = if meta.scenario_budget_sec > meta.duration_sec + 5.0 {
                format!(
                    "{:.1}s（{} {:.0}s）",
                    meta.duration_sec,
                    tr(cur_lang, "场景预算", "budget"),
                    meta.scenario_budget_sec
                )
            } else if legacy_budget {
                // 旧存档只把 `.perf` 的 1000s 预算写进 duration_sec；实际回合长度
                // 已由旧侧车 GUI 自愈裁剪，这里明确标成预算，不能再写“总时长”。
                format!(
                    "{:.0}s（{}{}）",
                    meta.duration_sec,
                    tr(cur_lang, "旧存档场景预算，", "legacy scenario budget; "),
                    tr(cur_lang, "实际时长见回放", "see replay for actual duration")
                )
            } else {
                format!("{:.1}s", meta.duration_sec)
            };
            let duration_label = if legacy_budget {
                tr(cur_lang, "场景预算", "Budget")
            } else {
                tr(cur_lang, "总时长", "Duration")
            };
            ui.label(
                RichText::new(format!(
                    "{}  •  {} {}  •  FOV {:.1}°  •  {:.0}Hz / Raw {:.0}Hz  •  v{}",
                    time_span_text,
                    duration_label,
                    duration_text,
                    meta.fov_horizontal,
                    meta.sampling_rate_hz,
                    meta.raw_input_rate_hz,
                    report.schema_version
                ))
                .size(11.0)
                .color(palette::TEXT_MUTED),
            );
        });
    });
}

/// 同练习项目数据范围切换栏（默认当前对局，可选 1天 / 1周 / 1月 / 1年 / 全部时间 / 自定义）
#[allow(clippy::too_many_arguments)]
fn render_time_scope_bar(
    ui: &mut egui::Ui,
    lang: UiLang,
    time_scope: &mut ScenarioTimeScope,
    custom_start: &mut String,
    custom_end: &mut String,
    available_dates: &[(String, usize)],
    agg_view: Option<&AggregatedSessionView>,
    cache_key: &mut Option<String>,
) {
    let options: [(ScenarioTimeScope, &str); 7] = [
        (
            ScenarioTimeScope::CurrentRun,
            ScenarioTimeScope::CurrentRun.label_i18n(lang),
        ),
        (
            ScenarioTimeScope::Last1Day,
            ScenarioTimeScope::Last1Day.label_i18n(lang),
        ),
        (
            ScenarioTimeScope::Last1Week,
            ScenarioTimeScope::Last1Week.label_i18n(lang),
        ),
        (
            ScenarioTimeScope::Last1Month,
            ScenarioTimeScope::Last1Month.label_i18n(lang),
        ),
        (
            ScenarioTimeScope::Last1Year,
            ScenarioTimeScope::Last1Year.label_i18n(lang),
        ),
        (
            ScenarioTimeScope::AllTime,
            ScenarioTimeScope::AllTime.label_i18n(lang),
        ),
        (
            ScenarioTimeScope::CustomDateRange,
            ScenarioTimeScope::CustomDateRange.label_i18n(lang),
        ),
    ];

    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(tr(lang, "数据范围:", "Data Scope:"))
                .size(11.5)
                .color(palette::TEXT_SECONDARY),
        );
        render_segmented_pill_bar(ui, time_scope, &options);

        if *time_scope != ScenarioTimeScope::CurrentRun {
            if let Some(agg) = agg_view {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let msg = if lang == UiLang::Zh {
                        format!(
                            "已合并同项目 {} 局 ({} 局有效3D)  •  {} ~ {}",
                            agg.run_count, agg.valid_3d_runs, agg.date_start, agg.date_end
                        )
                    } else {
                        format!(
                            "Merged {} runs ({} 3D)  •  {} ~ {}",
                            agg.run_count, agg.valid_3d_runs, agg.date_start, agg.date_end
                        )
                    };
                    render_mini_pill(ui, &msg, palette::accent());
                });
            }
        }
    });

    if *time_scope == ScenarioTimeScope::CustomDateRange {
        ui.add_space(4.0);
        egui::Frame::none()
            .fill(palette::BG_PANEL)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(10.0))
            .inner_margin(Margin::symmetric(10.0, 6.0))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "自定义起止日期:", "Custom Dates:"))
                            .size(11.5)
                            .color(palette::TEXT_SECONDARY),
                    );
                    ui.add(
                        egui::TextEdit::singleline(custom_start)
                            .hint_text("YYYY-MM-DD")
                            .desired_width(96.0),
                    );
                    if !available_dates.is_empty() {
                        egui::ComboBox::from_id_source("custom_start_day_pick")
                            .selected_text(tr(lang, "选", "Pick"))
                            .width(56.0)
                            .show_ui(ui, |ui| {
                                for (day, cnt) in available_dates {
                                    if ui
                                        .selectable_label(
                                            custom_start == day,
                                            format!("{} ({})", day, cnt),
                                        )
                                        .clicked()
                                    {
                                        *custom_start = day.clone();
                                        *cache_key = None;
                                    }
                                }
                            });
                    }
                    ui.label(RichText::new("~").color(palette::TEXT_MUTED));
                    ui.add(
                        egui::TextEdit::singleline(custom_end)
                            .hint_text("YYYY-MM-DD")
                            .desired_width(96.0),
                    );
                    if !available_dates.is_empty() {
                        egui::ComboBox::from_id_source("custom_end_day_pick")
                            .selected_text(tr(lang, "选", "Pick"))
                            .width(56.0)
                            .show_ui(ui, |ui| {
                                for (day, cnt) in available_dates {
                                    if ui
                                        .selectable_label(
                                            custom_end == day,
                                            format!("{} ({})", day, cnt),
                                        )
                                        .clicked()
                                    {
                                        *custom_end = day.clone();
                                        *cache_key = None;
                                    }
                                }
                            });
                    }
                    if ui
                        .small_button(RichText::new(tr(lang, "应用", "Apply")).color(palette::accent()))
                        .clicked()
                    {
                        *cache_key = None;
                    }
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "（留空一端表示不限最早/最晚）",
                            "(Leave blank for open start/end)",
                        ))
                        .size(10.5)
                        .color(palette::TEXT_MUTED),
                    );
                });
            });
    }
}

/// 当选择的时间范围内没有任何同练习项目对局时的引导空态卡
fn render_empty_scope_notice(
    ui: &mut egui::Ui,
    lang: UiLang,
    scenario_name: &str,
    cur_scope: ScenarioTimeScope,
    time_scope: &mut ScenarioTimeScope,
    cache_key: &mut Option<String>,
) {
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(20.0, 22.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(if lang == UiLang::Zh {
                        format!(
                            "在「{}」范围内暂无「{}」的有效对局",
                            cur_scope.label_i18n(lang),
                            scenario_name
                        )
                    } else {
                        format!(
                            "No valid runs for \"{}\" in {}",
                            scenario_name,
                            cur_scope.label_i18n(lang)
                        )
                    })
                    .size(15.0)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui
                        .button(tr(lang, "切到「全部时间」", "Switch to All Time"))
                        .clicked()
                    {
                        *time_scope = ScenarioTimeScope::AllTime;
                        *cache_key = None;
                    }
                    if ui
                        .button(tr(lang, "返回「当前对局」", "Back to Current Run"))
                        .clicked()
                    {
                        *time_scope = ScenarioTimeScope::CurrentRun;
                        *cache_key = None;
                    }
                });
            });
        });
}

/// 同练习项目对局对比控制栏（支持选择同项目任意一局进行对比，并可一键选择该项目历史最高记录 PB）。
#[allow(clippy::too_many_arguments)]
fn render_session_comparison_bar(
    ui: &mut egui::Ui,
    lang: UiLang,
    allow_detail_table: bool,
    scenario_name: &str,
    sessions: &[SessionSummaryEntry],
    current_session_path: Option<&Path>,
    compare_session_path: Option<&Path>,
    compare_report: Option<&AiCoachSessionReport>,
    can_compare_replay: bool,
    dual_replay_active: bool,
    show_detail_table: &mut bool,
    pending_compare_load: &mut Option<PathBuf>,
    pending_compare_clear: &mut bool,
    pending_open_dual_replay: &mut bool,
    requested_session_jump: &mut Option<PathBuf>,
) {
    let candidates =
        crate::gui::data::collect_same_scenario_comparison_candidates(sessions, scenario_name);
    let pb_entry = crate::gui::data::find_same_scenario_pb_entry(sessions, scenario_name);

    egui::Frame::none()
        .fill(palette::BG_PANEL)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(10.0))
        .inner_margin(Margin::symmetric(10.0, 6.0))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(tr(lang, "对局对比:", "Compare Run:"))
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                );

                let selected_summary = compare_session_path.and_then(|cp| {
                    candidates
                        .iter()
                        .copied()
                        .find(|e| e.path.as_path() == cp)
                });
                let combo_text = if let Some(ent) = selected_summary {
                    let is_pb = pb_entry
                        .map(|pb| pb.path == ent.path)
                        .unwrap_or(false);
                    let pb_tag = if is_pb { " ★PB" } else { "" };
                    format!(
                        "{} · {:.1} ({:.1}%){}",
                        ent.date_label, ent.official_score, ent.accuracy_pct, pb_tag
                    )
                } else if let Some(rep) = compare_report {
                    format!(
                        "{} · {:.1} ({:.1}%)",
                        format_timestamp_short(&rep.session_meta.timestamp_utc),
                        rep.session_meta.integrity_check.official_score,
                        rep.overall_summary.accuracy_pct
                    )
                } else {
                    tr(lang, "选择同项目对局进行对比…", "Select same-scenario run…").to_string()
                };

                egui::ComboBox::from_id_source("history_same_scenario_compare_pick")
                    .selected_text(combo_text)
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(
                                compare_session_path.is_none(),
                                tr(lang, "— 关闭对局对比 —", "— Disable Comparison —"),
                            )
                            .clicked()
                        {
                            *pending_compare_clear = true;
                        }
                        for (idx, ent) in candidates.iter().enumerate() {
                            let is_cur = current_session_path
                                .map(|p| p == ent.path.as_path())
                                .unwrap_or(false);
                            let is_pb = pb_entry
                                .map(|pb| pb.path == ent.path)
                                .unwrap_or(false);
                            let is_selected = compare_session_path
                                .map(|p| p == ent.path.as_path())
                                .unwrap_or(false);
                            let ttk_txt = if ent.category == ScenarioCategory::Tracking {
                                if ent.max_on_target_streak_ms > 0.0 {
                                    format!(
                                        " · {} {}",
                                        tr(lang, "最长在靶", "Streak"),
                                        crate::gui::data::format_streak_duration(
                                            ent.max_on_target_streak_ms
                                        )
                                    )
                                } else {
                                    String::new()
                                }
                            } else if ttk_sample_valid(ent.avg_ttk_ms, ent.kills_total) {
                                format!(" · TTK {:.0}ms", ent.avg_ttk_ms)
                            } else {
                                String::new()
                            };
                            let cur_tag = if is_cur {
                                tr(lang, " [当前局]", " [Current]")
                            } else {
                                ""
                            };
                            let pb_tag = if is_pb { " ★PB" } else { "" };
                            let row_label = format!(
                                "#{} {} · Score {:.1} · Acc {:.1}%{}{}{}",
                                idx + 1,
                                ent.date_label,
                                ent.official_score,
                                ent.accuracy_pct,
                                ttk_txt,
                                pb_tag,
                                cur_tag
                            );
                            if ui.selectable_label(is_selected, row_label).clicked() {
                                *pending_compare_load = Some(ent.path.clone());
                            }
                        }
                    });

                // 一键选择该项目的历史最高记录 (PB)
                if let Some(pb) = pb_entry {
                    let is_pb_selected = compare_session_path
                        .map(|p| p == pb.path.as_path())
                        .unwrap_or(false);
                    let is_cur_already_pb = current_session_path
                        .map(|p| p == pb.path.as_path())
                        .unwrap_or(false);
                    let pb_btn_label = if lang == UiLang::Zh {
                        format!("★ 历史最高记录 (PB {:.1})", pb.official_score)
                    } else {
                        format!("★ Personal Best (PB {:.1})", pb.official_score)
                    };
                    let pb_btn = egui::Button::new(
                        RichText::new(pb_btn_label)
                            .size(11.5)
                            .bold()
                            .color(if is_pb_selected {
                                palette::TEXT_DARK
                            } else {
                                palette::GOLD
                            }),
                    )
                    .fill(if is_pb_selected {
                        palette::GOLD
                    } else {
                        palette::tint(palette::GOLD, 22)
                    })
                    .stroke(Stroke::new(1.0, palette::GOLD))
                    .rounding(Rounding::same(12.0));

                    if ui
                        .add(pb_btn)
                        .on_hover_text(if is_cur_already_pb {
                            tr(
                                lang,
                                "当前查看的对局已是该项目历史最高分；点击仍可将其设为对比基准或与聚合均值对比",
                                "Current run is already the scenario Personal Best; click to pin it as comparison target",
                            )
                        } else {
                            tr(
                                lang,
                                "一键加载该项目历史最高分对局进行全指标对比",
                                "One-click compare against the scenario's highest-score run",
                            )
                        })
                        .clicked()
                    {
                        *pending_compare_load = Some(pb.path.clone());
                    }
                    if is_cur_already_pb {
                        render_mini_pill(
                            ui,
                            tr(lang, "本局即 PB", "Current is PB"),
                            palette::GOLD,
                        );
                    }
                }

                if compare_report.is_some() {
                    let dual_btn = egui::Button::new(
                        RichText::new(tr(lang, "▶ 双局回放对比", "▶ Compare Replays"))
                            .size(11.5)
                            .bold()
                            .color(if !can_compare_replay {
                                palette::TEXT_MUTED
                            } else if dual_replay_active {
                                palette::TEXT_DARK
                            } else {
                                palette::accent()
                            }),
                    )
                    .fill(if dual_replay_active && can_compare_replay {
                        palette::accent()
                    } else {
                        palette::accent_soft(if can_compare_replay { 22 } else { 8 })
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if can_compare_replay {
                            palette::accent()
                        } else {
                            palette::BORDER
                        },
                    ))
                    .rounding(Rounding::same(12.0));
                    if ui
                        .add_enabled(can_compare_replay, dual_btn)
                        .on_hover_text(if can_compare_replay {
                            tr(
                                lang,
                                "进入回放页并排同步播放当前对局与对比对局",
                                "Open Replay tab and play both runs side by side in sync",
                            )
                        } else {
                            tr(
                                lang,
                                "当前局或对比局缺少 .replay.json 回放侧车，无法双局同播",
                                "Current or compared run lacks a .replay.json sidecar",
                            )
                        })
                        .clicked()
                    {
                        *pending_open_dual_replay = true;
                    }
                    if allow_detail_table {
                        let detail_lbl = if *show_detail_table {
                            tr(lang, "收起对比明细 ▲", "Hide Details ▲")
                        } else {
                            tr(lang, "展开全维对比 ▼", "Full Comparison ▼")
                        };
                        if ui
                            .button(RichText::new(detail_lbl).size(11.5).color(palette::accent()))
                            .clicked()
                        {
                            *show_detail_table = !*show_detail_table;
                        }
                    }
                    if let Some(cp) = compare_session_path {
                        let is_same_as_cur = current_session_path
                            .map(|p| p == cp)
                            .unwrap_or(false);
                        if !is_same_as_cur
                            && ui
                                .button(
                                    RichText::new(tr(lang, "跳转至对比局", "Jump to Target"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                )
                                .clicked()
                        {
                            *requested_session_jump = Some(cp.to_path_buf());
                        }
                    }
                    if ui
                        .button(
                            RichText::new(tr(lang, "清除对比", "Clear"))
                                .size(11.5)
                                .color(palette::TEXT_MUTED),
                        )
                        .clicked()
                    {
                        *pending_compare_clear = true;
                    }
                }
            });
        });
}

/// 格式化 KPI 卡片底部的对比差值行 `(文本, 颜色)`。
fn format_kpi_compare_delta(
    lang: UiLang,
    cur_val: f32,
    cmp_val: f32,
    unit: &str,
    higher_is_better: Option<bool>,
    decimals: usize,
) -> (String, Color32) {
    let diff = cur_val - cmp_val;
    let color = match higher_is_better {
        Some(true) => {
            if diff > 1e-3 {
                palette::GREEN
            } else if diff < -1e-3 {
                palette::RED
            } else {
                palette::TEXT_SECONDARY
            }
        }
        Some(false) => {
            if diff < -1e-3 {
                palette::GREEN
            } else if diff > 1e-3 {
                palette::RED
            } else {
                palette::TEXT_SECONDARY
            }
        }
        None => palette::chart_secondary(),
    };
    let prefix = tr(lang, "对比", "vs");
    let text = match decimals {
        0 => format!("{prefix} {:+.0}{unit} ({:.0}{unit})", diff, cmp_val),
        1 => format!("{prefix} {:+.1}{unit} ({:.1}{unit})", diff, cmp_val),
        2 => format!("{prefix} {:+.2}{unit} ({:.2}{unit})", diff, cmp_val),
        _ => format!("{prefix} {:+.3}{unit} ({:.3}{unit})", diff, cmp_val),
    };
    (text, color)
}

/// 展开式「当前对局 vs 对比对局」全维度并排对比表。
fn render_head_to_head_comparison_panel(
    ui: &mut egui::Ui,
    lang: UiLang,
    cur_report: &AiCoachSessionReport,
    cur_replay: Option<&ReplaySequence>,
    cmp_report: &AiCoachSessionReport,
    cmp_replay: Option<&ReplaySequence>,
    is_agg_mode: bool,
) {
    let cur_ts = format_timestamp_short(&cur_report.session_meta.timestamp_utc);
    let cmp_ts = format_timestamp_short(&cmp_report.session_meta.timestamp_utc);
    let title = if lang == UiLang::Zh {
        format!(
            "同项目对局全维对比  —  {} ({})  vs  对比基准 ({})",
            if is_agg_mode {
                "当前聚合均值"
            } else {
                "当前对局"
            },
            cur_ts,
            cmp_ts
        )
    } else {
        format!(
            "Head-to-Head Comparison  —  {} ({})  vs  Target ({})",
            if is_agg_mode {
                "Aggregated Mean"
            } else {
                "Current Run"
            },
            cur_ts,
            cmp_ts
        )
    };

    render_section_card(ui, &title, |ui| {
        let cur_spd =
            crate::gui::data::resolve_crosshair_angular_speed_deg_s(cur_report, cur_replay);
        let cmp_spd =
            crate::gui::data::resolve_crosshair_angular_speed_deg_s(cmp_report, cmp_replay);
        let cur_ttk_ok = ttk_sample_valid(
            cur_report.overall_summary.avg_ttk_ms,
            cur_report.overall_summary.kills_total,
        );
        let cmp_ttk_ok = ttk_sample_valid(
            cmp_report.overall_summary.avg_ttk_ms,
            cmp_report.overall_summary.kills_total,
        );
        let is_tracking = kpi_metric_mode(cur_report) == KpiMetricMode::BeamTracking;
        let cur_streak =
            crate::gui::data::resolve_max_on_target_streak_ms(cur_report, cur_replay);
        let cmp_streak =
            crate::gui::data::resolve_max_on_target_streak_ms(cmp_report, cmp_replay);

        // (指标名, 当前值, 对比值, 单位, 精度, Some(true)=越高越好 / Some(false)=越低越好 / None=中性, 是否有效)
        type ComparisonRow<'a> = (&'a str, f32, f32, &'a str, usize, Option<bool>, bool);
        let rows: Vec<ComparisonRow<'_>> = vec![
            (
                tr(lang, "官方分数 (Score)", "Official Score"),
                cur_report.session_meta.integrity_check.official_score,
                cmp_report.session_meta.integrity_check.official_score,
                "",
                1,
                Some(true),
                true,
            ),
            (
                tr(lang, "命中率 (Accuracy)", "Accuracy"),
                cur_report.overall_summary.accuracy_pct,
                cmp_report.overall_summary.accuracy_pct,
                "%",
                1,
                Some(true),
                true,
            ),
            (
                tr(lang, "总击杀 (Kills)", "Total Kills"),
                cur_report.overall_summary.kills_total as f32,
                cmp_report.overall_summary.kills_total as f32,
                "",
                0,
                Some(true),
                true,
            ),
            (
                tr(lang, "平均 TTK (Avg TTK)", "Avg TTK"),
                cur_report.overall_summary.avg_ttk_ms,
                cmp_report.overall_summary.avg_ttk_ms,
                " ms",
                0,
                Some(false),
                !is_tracking && cur_ttk_ok && cmp_ttk_ok,
            ),
            (
                tr(lang, "最长不脱靶时间 (Max Streak)", "Max On-Target Streak"),
                cur_streak.unwrap_or(0.0) / 1000.0,
                cmp_streak.unwrap_or(0.0) / 1000.0,
                " s",
                2,
                Some(true),
                is_tracking && cur_streak.is_some() && cmp_streak.is_some(),
            ),
            (
                tr(lang, "准心平均移速 (Avg Speed)", "Crosshair Avg Speed"),
                cur_spd.map(|(a, _)| a).unwrap_or(0.0),
                cmp_spd.map(|(a, _)| a).unwrap_or(0.0),
                " °/s",
                0,
                None,
                cur_spd.is_some() && cmp_spd.is_some(),
            ),
            (
                tr(lang, "准心最高移速 (Max Speed)", "Crosshair Max Speed"),
                cur_spd.map(|(_, m)| m).unwrap_or(0.0),
                cmp_spd.map(|(_, m)| m).unwrap_or(0.0),
                " °/s",
                0,
                None,
                cur_spd.is_some() && cmp_spd.is_some(),
            ),
            (
                tr(
                    lang,
                    "首次落点在靶 (Initial On-Target)",
                    "Initial On-Target",
                ),
                cur_report
                    .flick_kinetics
                    .initial_landing_classification_pct
                    .on_target_initial,
                cmp_report
                    .flick_kinetics
                    .initial_landing_classification_pct
                    .on_target_initial,
                "%",
                1,
                Some(true),
                !is_beam_tick_session(cur_report) && !is_beam_tick_session(cmp_report),
            ),
            (
                tr(lang, "过冲率 (Overshoot)", "Overshoot"),
                cur_report
                    .flick_kinetics
                    .initial_landing_classification_pct
                    .overshoot,
                cmp_report
                    .flick_kinetics
                    .initial_landing_classification_pct
                    .overshoot,
                "%",
                1,
                Some(false),
                !is_beam_tick_session(cur_report) && !is_beam_tick_session(cmp_report),
            ),
            (
                tr(lang, "在靶保持率 (Time on Target)", "Time on Target"),
                cur_report.tracking_analysis.time_on_target_pct,
                cmp_report.tracking_analysis.time_on_target_pct,
                "%",
                1,
                Some(true),
                cur_report.tracking_analysis.applicable && cmp_report.tracking_analysis.applicable,
            ),
            (
                tr(lang, "转火路径效率 (Switch Path Eff)", "Switch Path Eff"),
                cur_report.target_switching.avg_path_efficiency_ratio * 100.0,
                cmp_report.target_switching.avg_path_efficiency_ratio * 100.0,
                "%",
                1,
                Some(true),
                !is_tracking
                    && cur_report.target_switching.avg_path_efficiency_ratio > 0.0
                    && cmp_report.target_switching.avg_path_efficiency_ratio > 0.0,
            ),
            (
                tr(lang, "过杀停火延迟 (Overkill Delay)", "Overkill Stop Delay"),
                cur_report.target_switching.avg_overkill_stop_delay_ms,
                cmp_report.target_switching.avg_overkill_stop_delay_ms,
                " ms",
                0,
                Some(false),
                cur_report.overall_summary.kills_total > 0
                    && cmp_report.overall_summary.kills_total > 0,
            ),
            (
                tr(lang, "平滑度 (LDLJ)", "Smoothness (LDLJ)"),
                cur_report
                    .smoothness_and_mechanics
                    .log_dimensionless_jerk_avg,
                cmp_report
                    .smoothness_and_mechanics
                    .log_dimensionless_jerk_avg,
                "",
                2,
                Some(true),
                has_smoothness_metrics(cur_report) && has_smoothness_metrics(cmp_report),
            ),
            (
                tr(lang, "8-25Hz 生理震颤比", "8-25Hz Tremor Ratio"),
                cur_report
                    .smoothness_and_mechanics
                    .high_freq_tremor_8_25hz_power_ratio,
                cmp_report
                    .smoothness_and_mechanics
                    .high_freq_tremor_8_25hz_power_ratio,
                "",
                3,
                Some(false),
                has_smoothness_metrics(cur_report) && has_smoothness_metrics(cmp_report),
            ),
        ];

        egui::Grid::new("history_head_to_head_compare_grid")
            .striped(true)
            .spacing([24.0, 6.0])
            .show(ui, |ui| {
                for hdr in [
                    tr(lang, "对比维度", "Metric"),
                    if is_agg_mode {
                        tr(lang, "当前聚合均值", "Current Mean")
                    } else {
                        tr(lang, "当前对局", "Current Run")
                    },
                    tr(lang, "对比对局", "Compared Run"),
                    tr(lang, "绝对差值 (Δ)", "Delta (Δ)"),
                    tr(lang, "相对变化 (%)", "Rel Change (%)"),
                ] {
                    ui.label(RichText::new(hdr).size(11.5).bold().color(palette::accent()));
                }
                ui.end_row();

                for (name, cur_v, cmp_v, unit, dec, polarity, avail) in rows {
                    if !avail {
                        continue;
                    }
                    let diff = cur_v - cmp_v;
                    let rel_pct = if cmp_v.abs() > 1e-4 {
                        Some((diff / cmp_v.abs()) * 100.0)
                    } else {
                        None
                    };
                    let col = match polarity {
                        Some(true) => {
                            if diff > 1e-3 {
                                palette::GREEN
                            } else if diff < -1e-3 {
                                palette::RED
                            } else {
                                palette::TEXT_SECONDARY
                            }
                        }
                        Some(false) => {
                            if diff < -1e-3 {
                                palette::GREEN
                            } else if diff > 1e-3 {
                                palette::RED
                            } else {
                                palette::TEXT_SECONDARY
                            }
                        }
                        None => palette::chart_secondary(),
                    };
                    let fmt_v = |v: f32| match dec {
                        0 => format!("{:.0}{unit}", v),
                        1 => format!("{:.1}{unit}", v),
                        2 => format!("{:.2}{unit}", v),
                        _ => format!("{:.3}{unit}", v),
                    };
                    let fmt_d = |v: f32| match dec {
                        0 => format!("{:+.0}{unit}", v),
                        1 => format!("{:+.1}{unit}", v),
                        2 => format!("{:+.2}{unit}", v),
                        _ => format!("{:+.3}{unit}", v),
                    };

                    ui.label(RichText::new(name).bold().color(palette::TEXT_PRIMARY));
                    ui.label(
                        RichText::new(fmt_v(cur_v))
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                    ui.label(RichText::new(fmt_v(cmp_v)).color(palette::TEXT_SECONDARY));
                    ui.label(RichText::new(fmt_d(diff)).bold().color(col));
                    ui.label(
                        RichText::new(
                            rel_pct
                                .map(|p| format!("{:+.1}%", p))
                                .unwrap_or_else(|| "—".to_string()),
                        )
                        .color(col),
                    );
                    ui.end_row();
                }
            });
    });
}

/// 根据 KPI 卡片总数与可用宽度决定每行卡片数，避免窗口化模式下单行挤入过多窄卡导致文字拥挤。
fn kpi_ribbon_row_splits(card_count: usize, available_width: f32) -> &'static [usize] {
    match card_count {
        6 => {
            if available_width >= 1140.0 {
                &[6]
            } else if available_width >= 560.0 {
                &[3, 3]
            } else {
                &[2, 2, 2]
            }
        }
        7 => {
            if available_width >= 1320.0 {
                &[7]
            } else if available_width >= 720.0 {
                &[4, 3]
            } else {
                &[3, 2, 2]
            }
        }
        _ => &[],
    }
}

fn render_history_top_verdict_banner(
    ui: &mut egui::Ui,
    ins: &crate::gui::local_insights::LocalSessionInsights,
    lang: UiLang,
    single: bool,
    replay: Option<&ReplaySequence>,
    report: &AiCoachSessionReport,
    simple: bool,
) -> PageNavActions {
    let mut actions = PageNavActions::default();
    let grade_color = crate::gui::pages::score_accent(ins.overall_score);
    let banner_color = if ins.issues.first().is_some_and(|i| i.severity == "high") {
        palette::AMBER
    } else if !ins.issues.is_empty() {
        palette::accent()
    } else {
        grade_color
    };

    crate::gui::widgets::show_tinted_notice(ui, banner_color, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;

        // 第一行：总评徽章 + 模式胶囊 + 15.5pt 头号结论大标题 + 指标胶囊
        ui.horizontal_wrapped(|ui| {
            crate::gui::widgets::render_mini_pill(
                ui,
                &format!(
                    "{} {} · {}/100",
                    tr(lang, "总评", "Grade"),
                    ins.overall_grade,
                    ins.overall_score
                ),
                grade_color,
            );
            crate::gui::widgets::render_mini_pill(ui, &ins.mode_label, palette::accent());

            if let Some(issue) = ins.issues.first() {
                ui.label(
                    RichText::new(format!("▲ {}", issue.title))
                        .size(15.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                crate::gui::widgets::render_mini_pill(ui, &issue.metric, banner_color);
                ui.label(
                    RichText::new(&issue.detail)
                        .size(12.5)
                        .color(palette::TEXT_SECONDARY),
                );
            } else if let Some(hi) = ins.highlights.first() {
                ui.label(
                    RichText::new(format!("◆ {}", hi.title))
                        .size(15.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                crate::gui::widgets::render_mini_pill(ui, &hi.badge, palette::GREEN);
                ui.label(
                    RichText::new(&hi.detail)
                        .size(12.5)
                        .color(palette::TEXT_SECONDARY),
                );
            }
        });

        // 第二行：下局唯一动作重点 + 问题发一键 0.25× 慢放按钮 + 六维评分详情
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("💡 {}", ins.next_session_goal))
                    .size(13.0)
                    .bold()
                    .color(palette::accent()),
            );

            if let Some(issue) = ins.issues.first().filter(|_| single) {
                for &id in issue.example_shots.iter().take(3) {
                    let playable = replay.is_some_and(|s| s.shot_time_ms(id, report).is_some());
                    let label = if playable {
                        tr(lang, "▶ 0.25× 慢放问题枪", "▶ 0.25× Slow-mo")
                    } else if simple {
                        tr(lang, "专业模式 · 查看问题枪", "Pro timeline")
                    } else {
                        tr(lang, "查看问题枪", "Inspect shot")
                    };
                    if ui
                        .button(
                            RichText::new(format!("{label} #{id}"))
                                .size(11.5)
                                .bold()
                                .color(palette::AMBER),
                        )
                        .clicked()
                    {
                        if playable {
                            actions.jump_to_replay_shot = Some(id);
                        } else {
                            actions.jump_to_shot = Some((id, issue.focus_axis));
                        }
                    }
                }
            }
            if ui
                .button(RichText::new(tr(lang, "六维评分详情 →", "Rating details →")).size(11.5).bold())
                .clicked()
            {
                actions.go_rating = true;
            }
        });

        // 第三行：v1.3.4 高阶诊断指标置顶摘要胶囊（旧存档诚实降级展示，不伪造新指标）
        let is_beam = crate::gui::data::is_beam_tick_session(report);
        ui.horizontal_wrapped(|ui| {
            if !is_beam {
                let b = &report.flick_kinetics.miss_timing_breakdown;
                if b.total_misses_analyzed > 0 {
                    crate::gui::widgets::render_mini_pill(
                        ui,
                        &format!(
                            "{}: {} {:.0}% · {} {:.0}% · {} {:.0}%",
                            tr(lang, "空枪死因", "Miss Timing"),
                            tr(lang, "早按抢射", "Early"),
                            b.early_click_pct,
                            tr(lang, "晚按滑过", "Late"),
                            b.late_click_pct,
                            tr(lang, "轨迹偏离", "Off-path"),
                            b.trajectory_miss_pct,
                        ),
                        palette::AMBER,
                    );
                }
                if let Some(g) = report
                    .accuracy_heatmap
                    .fov_zone_grid
                    .as_ref()
                    .filter(|g| g.cells.len() == 15)
                {
                    if g.center_ttfm_ms > 0.0 && g.peripheral_ttfm_ms > 0.0 {
                        let diff = g.peripheral_ttfm_ms - g.center_ttfm_ms;
                        crate::gui::widgets::render_mini_pill(
                            ui,
                            &format!(
                                "{}: {:.0}ms vs {:.0}ms ({:+.0}ms)",
                                tr(lang, "视野中央 vs 外缘初动", "FOV Center vs Edge TTFM"),
                                g.center_ttfm_ms,
                                g.peripheral_ttfm_ms,
                                diff
                            ),
                            if diff >= 35.0 {
                                palette::AMBER
                            } else {
                                palette::TEAL
                            },
                        );
                    }
                }
                if let Some(sens) = report
                    .session_meta
                    .sensitivity
                    .as_ref()
                    .filter(|s| s.sensor_angle_sample_count >= 6)
                {
                    let grip_txt = if sens.wrist_arc_suspected {
                        tr(lang, "握鼠轨迹: 手腕画弧", "Grip: Wrist Arc").to_string()
                    } else if sens.empirical_sensor_angle_deg.abs() >= 1.8 {
                        format!(
                            "{}: {:+.1}° ({}: {:+.1}°)",
                            tr(lang, "握鼠偏角", "Grip Tilt"),
                            sens.empirical_sensor_angle_deg,
                            tr(lang, "建议驱动补偿", "Driver Offset"),
                            -sens.empirical_sensor_angle_deg
                        )
                    } else {
                        tr(lang, "握鼠偏角: 端正 (<1.8°)", "Grip Tilt: Neutral").to_string()
                    };
                    crate::gui::widgets::render_mini_pill(ui, &grip_txt, palette::accent());
                }
            } else if report.tracking_analysis.applicable {
                let t = &report.tracking_analysis;
                if t.core_tracking_pct + t.edge_tracking_pct > 0.0 {
                    crate::gui::widgets::render_mini_pill(
                        ui,
                        &format!(
                            "{}: {:.1}% / {}: {:.1}%",
                            tr(lang, "靶心锁定", "Core Hold"),
                            t.core_tracking_pct,
                            tr(lang, "靶边擦边", "Edge Hold"),
                            t.edge_tracking_pct
                        ),
                        palette::GREEN,
                    );
                    if t.reacquisition_count > 0 {
                        crate::gui::widgets::render_mini_pill(
                            ui,
                            &format!(
                                "{}: {:.0}ms ({} {:.0}% / {} {:.0}%)",
                                tr(lang, "脱靶追回", "Recovery"),
                                t.avg_reacquisition_ms,
                                tr(lang, "超前滑出", "Lead"),
                                t.leading_exit_pct,
                                tr(lang, "掉队", "Lag"),
                                t.lagging_exit_pct
                            ),
                            if t.avg_reacquisition_ms >= 250.0 {
                                palette::AMBER
                            } else {
                                palette::TEAL
                            },
                        );
                    }
                    if t.reversal_count > 0 {
                        crate::gui::widgets::render_mini_pill(
                            ui,
                            &format!(
                                "{}: {:.0}%",
                                tr(lang, "折返预判抢拉率", "Early Turn Guess"),
                                t.anticipation_reversal_pct
                            ),
                            if t.anticipation_reversal_pct >= 25.0 {
                                palette::AMBER
                            } else {
                                palette::accent()
                            },
                        );
                    }
                } else if t.time_on_target_pct > 0.0 {
                    crate::gui::widgets::render_mini_pill(
                        ui,
                        &format!(
                            "{}: {:.1}%",
                            tr(lang, "在靶率", "On-Target"),
                            t.time_on_target_pct
                        ),
                        palette::GREEN,
                    );
                    if t.velocity_gain_mean > 0.0 {
                        crate::gui::widgets::render_mini_pill(
                            ui,
                            &format!(
                                "{}: {:.2}",
                                tr(lang, "速度增益", "Vel Gain"),
                                t.velocity_gain_mean
                            ),
                            palette::TEAL,
                        );
                    }
                    crate::gui::widgets::render_mini_pill(
                        ui,
                        tr(
                            lang,
                            "旧版存档 · 需 v1.3.4 新局采集靶心/重捕明细",
                            "Legacy save · v1.3.4 run needed for core/recovery",
                        ),
                        palette::TEXT_MUTED,
                    );
                }
            }
        });
    });
    ui.add_space(8.0);
    actions
}

/// 仅对单局视图检查逐帧数据完整性；`1D/7D/30D/AllTime` 聚合视图已把回填局与无 `.perf` 局的
/// 官方计数合并到同一份报告，`official_shots_fired != telemetry_shots_fired` 属于正常聚合口径，
/// 不能因此屏蔽综合评级或弹出「本局帧数据不完整」。
#[inline]
pub(crate) fn is_single_run_incomplete(is_aggregated: bool, report: &AiCoachSessionReport) -> bool {
    !is_aggregated && report.session_meta.integrity_check.incomplete_frames()
}

fn render_global_kpi_ribbon(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    replay: Option<&ReplaySequence>,
    lang: UiLang,
    agg_opt: Option<&AggregatedSessionView>,
    (compare_report, compare_replay): (Option<&AiCoachSessionReport>, Option<&ReplaySequence>),
    collapse_secondary: bool,
) {
    let mode = kpi_metric_mode(report);
    let ic = &report.session_meta.integrity_check;
    let sum = &report.overall_summary;
    let fk = &report.flick_kinetics;
    let ilc = &fk.initial_landing_classification_pct;
    let sw = &report.target_switching;
    let sm = &report.smoothness_and_mechanics;
    let tr_data = &report.tracking_analysis;

    // 1. Official Score / Avg Score
    let (score_title, score_sub) = if let Some(agg) = agg_opt {
        (
            tr(lang, "平均分数 (Avg Score)", "Avg Score"),
            if lang == UiLang::Zh {
                format!(
                    "{} 局 · PB {:.1} · 总击杀 {}",
                    agg.run_count, agg.best_score, sum.kills_total
                )
            } else {
                format!(
                    "{} runs · PB {:.1} · Kills {}",
                    agg.run_count, agg.best_score, sum.kills_total
                )
            },
        )
    } else {
        (
            tr(lang, "官方分数 (Score)", "Official Score"),
            if lang == UiLang::Zh {
                format!(
                    "Kills: {}  •  官方命中 {}/{}",
                    sum.kills_total, ic.official_shots_hit, ic.official_shots_fired
                )
            } else {
                format!(
                    "Kills: {}  •  Hits {}/{}",
                    sum.kills_total, ic.official_shots_hit, ic.official_shots_fired
                )
            },
        )
    };
    let cmp_delta_1 = compare_report.map(|cmp| {
        format_kpi_compare_delta(
            lang,
            ic.official_score,
            cmp.session_meta.integrity_check.official_score,
            "",
            Some(true),
            1,
        )
    });
    let card1 = (
        score_title,
        format!("{:.1}", ic.official_score),
        score_sub,
        palette::GOLD,
        cmp_delta_1,
        None,
    );

    // 2. Accuracy
    let acc_color = if sum.accuracy_pct >= 85.0 {
        palette::GREEN
    } else if sum.accuracy_pct >= 65.0 {
        palette::accent()
    } else {
        palette::AMBER
    };
    let acc_sub = if is_beam_batched_session(report)
        && ic.telemetry_shots_fired < ic.official_shots_fired / 2
    {
        format!(
            "{} {}/{} (~50Hz)",
            tr(lang, "光束批采样", "Beam Batch"),
            ic.telemetry_shots_hit,
            ic.telemetry_shots_fired
        )
    } else if agg_opt.is_some() && ic.official_shots_fired > 0 {
        format!(
            "{} {}/{}",
            tr(lang, "累计官方", "Total Hits"),
            ic.official_shots_hit,
            ic.official_shots_fired
        )
    } else {
        format!(
            "{} {}/{}",
            tr(lang, "遥测", "Telemetry"),
            ic.telemetry_shots_hit,
            ic.telemetry_shots_fired
        )
    };
    let cmp_delta_2 = compare_report.map(|cmp| {
        format_kpi_compare_delta(
            lang,
            sum.accuracy_pct,
            cmp.overall_summary.accuracy_pct,
            "%",
            Some(true),
            1,
        )
    });
    let card2 = (
        tr(lang, "命中率 (Accuracy)", "Accuracy"),
        format!("{:.1}%", sum.accuracy_pct),
        acc_sub,
        acc_color,
        cmp_delta_2,
        None,
    );

    // 3. 跟枪项目展示「最长不脱靶时间」，其他项目展示 TTK (Avg / Med / P90)
    let card3 = if mode == KpiMetricMode::BeamTracking {
        let cur_streak = crate::gui::data::resolve_max_on_target_streak_ms(report, replay);
        let cmp_streak = compare_report.and_then(|cmp| {
            crate::gui::data::resolve_max_on_target_streak_ms(cmp, compare_replay)
        });
        let streak_head = cur_streak
            .map(crate::gui::data::format_streak_duration)
            .unwrap_or_else(|| "—".to_string());
        let streak_sub = if cur_streak.is_some() {
            tr(lang, "单次连续锁靶最久时长", "Longest continuous lock").to_string()
        } else {
            tr(lang, "旧存档无连续在靶数据", "No streak data (legacy)").to_string()
        };
        let cmp_delta_3 = match (cur_streak, cmp_streak) {
            (Some(c), Some(b)) => Some(format_kpi_compare_delta(
                lang,
                c / 1000.0,
                b / 1000.0,
                " s",
                Some(true),
                2,
            )),
            _ => None,
        };
        (
            tr(lang, "最长不脱靶时间", "Max On-Target Streak"),
            streak_head,
            streak_sub,
            palette::accent(),
            cmp_delta_3,
            Some(crate::gui::glossary::texts::MAX_ON_TARGET_STREAK),
        )
    } else {
        let ttk_valid = ttk_sample_valid(sum.avg_ttk_ms, sum.kills_total);
        let ttk_head = if ttk_valid {
            format!("{:.0} ms", sum.avg_ttk_ms)
        } else {
            "—".to_string()
        };
        let ttk_sub = if ttk_valid {
            format!(
                "Med {:.0}  •  P90 {:.0} ms",
                sum.median_ttk_ms, sum.p90_ttk_ms
            )
        } else if lang == UiLang::Zh {
            format!("{} 击杀 · 无 TTK 样本", sum.kills_total)
        } else {
            format!("{} kills · No TTK", sum.kills_total)
        };
        let cmp_delta_3 = compare_report.and_then(|cmp| {
            if ttk_valid
                && ttk_sample_valid(
                    cmp.overall_summary.avg_ttk_ms,
                    cmp.overall_summary.kills_total,
                )
            {
                Some(format_kpi_compare_delta(
                    lang,
                    sum.avg_ttk_ms,
                    cmp.overall_summary.avg_ttk_ms,
                    " ms",
                    Some(false),
                    0,
                ))
            } else {
                None
            }
        });
        (
            "TTK (Avg / Med / P90)",
            ttk_head,
            ttk_sub,
            palette::accent(),
            cmp_delta_3,
            Some(crate::gui::glossary::texts::TTK_FUNNEL),
        )
    };

    // 4 ~ 6 按会话口径分流（连续跟靶删除「转火路径效率」，共 6 张核心卡）
    let mid_cards = match mode {
        KpiMetricMode::Click => {
            let ont_color = if ilc.on_target_initial >= 55.0 {
                palette::GREEN
            } else if ilc.on_target_initial >= 35.0 {
                palette::AMBER
            } else {
                palette::RED
            };
            let cmp_d4 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    ilc.on_target_initial,
                    cmp.flick_kinetics
                        .initial_landing_classification_pct
                        .on_target_initial,
                    "%",
                    Some(true),
                    1,
                )
            });
            let c4 = (
                tr(lang, "首发落点在靶 (On-Target)", "Initial On-Target"),
                format!("{:.1}%", ilc.on_target_initial),
                format!(
                    "{} {:.1}%  •  {} {:.1}%",
                    tr(lang, "过冲", "Over"),
                    ilc.overshoot,
                    tr(lang, "不足", "Under"),
                    ilc.undershoot
                ),
                if ilc.overshoot > 30.0 {
                    palette::AMBER
                } else {
                    ont_color
                },
                cmp_d4,
                Some(crate::gui::glossary::texts::INITIAL_ACQUISITION),
            );

            let eff_pct = sw.avg_path_efficiency_ratio * 100.0;
            let cmp_d5 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    eff_pct,
                    cmp.target_switching.avg_path_efficiency_ratio * 100.0,
                    "%",
                    Some(true),
                    1,
                )
            });
            let c5 = (
                tr(lang, "转火路径效率", "Switch Path Eff"),
                format!("{:.1}%", eff_pct),
                format!(
                    "{} {:.0} ms",
                    tr(lang, "停火迟滞", "Stop Delay"),
                    sw.avg_overkill_stop_delay_ms
                ),
                if sw.avg_overkill_stop_delay_ms > 60.0 {
                    palette::AMBER
                } else {
                    palette::TEXT_SECONDARY
                },
                cmp_d5,
                Some(crate::gui::glossary::texts::PATH_EFFICIENCY),
            );

            let click_misses = sm.click_disturbance.click_tension_induced_misses_count;
            let mech_color = if sm.high_freq_tremor_8_25hz_power_ratio > 0.18 || click_misses >= 5 {
                palette::RED
            } else if click_misses >= 2 || sm.click_disturbance.avg_pre_click_12ms_drift_norm > 0.15
            {
                palette::AMBER
            } else {
                palette::TEAL
            };
            let cmp_d6 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    sm.log_dimensionless_jerk_avg,
                    cmp.smoothness_and_mechanics.log_dimensionless_jerk_avg,
                    "",
                    Some(true),
                    2,
                )
            });
            let c6 = (
                tr(lang, "平滑度 (LDLJ)", "Smoothness (LDLJ)"),
                format!("{:.2}", sm.log_dimensionless_jerk_avg),
                format!(
                    "{} {}",
                    tr(lang, "点击牵拉空枪", "Pull Misses"),
                    click_misses
                ),
                mech_color,
                cmp_d6,
                Some(crate::gui::glossary::texts::JERK),
            );
            vec![c4, c5, c6]
        }
        KpiMetricMode::BeamTracking => {
            let tot_color = if tr_data.time_on_target_pct >= 50.0 {
                palette::GREEN
            } else if tr_data.time_on_target_pct >= 25.0 {
                palette::accent()
            } else {
                palette::AMBER
            };
            let gain_sub = match tr_data.velocity_gain_p25_p75 {
                Some([p25, p75]) => format!(
                    "Gain {:.3}  [{:.2}~{:.2}]",
                    tr_data.velocity_gain_mean, p25, p75
                ),
                None => format!(
                    "{} {:.3}",
                    tr(lang, "速度增益", "Gain"),
                    tr_data.velocity_gain_mean
                ),
            };
            let cmp_d4 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    tr_data.time_on_target_pct,
                    cmp.tracking_analysis.time_on_target_pct,
                    "%",
                    Some(true),
                    1,
                )
            });
            let c4 = (
                tr(lang, "在靶保持率 / 增益", "Time on Target / Gain"),
                format!("{:.1}%", tr_data.time_on_target_pct),
                gain_sub,
                tot_color,
                cmp_d4,
                Some(crate::gui::glossary::texts::TIME_ON_TARGET_AND_GAIN),
            );

            let tremor = sm.high_freq_tremor_8_25hz_power_ratio;
            let mech_color = if tremor > 0.18 {
                palette::RED
            } else if tremor > 0.10 {
                palette::AMBER
            } else {
                palette::TEAL
            };
            let cmp_d6 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    sm.log_dimensionless_jerk_avg,
                    cmp.smoothness_and_mechanics.log_dimensionless_jerk_avg,
                    "",
                    Some(true),
                    2,
                )
            });
            let c6 = (
                tr(lang, "平滑度 (LDLJ)", "Smoothness (LDLJ)"),
                format!("{:.2}", sm.log_dimensionless_jerk_avg),
                format!("{} {:.3}", tr(lang, "8-25Hz 震颤", "Tremor"), tremor),
                mech_color,
                cmp_d6,
                Some(crate::gui::glossary::texts::JERK),
            );
            vec![c4, c6]
        }
        KpiMetricMode::BeamSwitching => {
            let overkill = sw.avg_overkill_stop_delay_ms;
            let ok_color = if overkill <= 60.0 {
                palette::GREEN
            } else if overkill <= 120.0 {
                palette::AMBER
            } else {
                palette::RED
            };
            let cmp_d4 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    overkill,
                    cmp.target_switching.avg_overkill_stop_delay_ms,
                    " ms",
                    Some(false),
                    0,
                )
            });
            let c4 = (
                tr(lang, "过杀停火延迟", "Overkill Stop Delay"),
                format!("{:.0} ms", overkill),
                tr(lang, "击杀后停火切靶耗时", "Post-kill stop delay").to_string(),
                ok_color,
                cmp_d4,
                None,
            );

            let cmp_d5 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    sm.log_dimensionless_jerk_avg,
                    cmp.smoothness_and_mechanics.log_dimensionless_jerk_avg,
                    "",
                    Some(true),
                    2,
                )
            });
            let c5 = (
                tr(lang, "轨迹平滑度 (LDLJ)", "Smoothness (LDLJ)"),
                format!("{:.2}", sm.log_dimensionless_jerk_avg),
                format!(
                    "{} {:.3}",
                    tr(lang, "速度 CV", "Vel CV"),
                    sm.velocity_cv_steady
                ),
                palette::accent(),
                cmp_d5,
                Some(crate::gui::glossary::texts::JERK),
            );

            let tremor = sm.high_freq_tremor_8_25hz_power_ratio;
            let tremor_color = if tremor > 0.18 {
                palette::RED
            } else if tremor > 0.10 {
                palette::AMBER
            } else {
                palette::GREEN
            };
            let cmp_d6 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    tremor,
                    cmp.smoothness_and_mechanics
                        .high_freq_tremor_8_25hz_power_ratio,
                    "",
                    Some(false),
                    3,
                )
            });
            let c6 = (
                tr(lang, "8-25Hz 震颤比", "8-25Hz Tremor"),
                format!("{:.3}", tremor),
                if tremor > 0.18 {
                    tr(lang, "⚠ 超过 0.18 预警", "⚠ > 0.18 alert")
                } else {
                    tr(lang, "正常 (≤ 0.18)", "Normal (≤ 0.18)")
                }
                .to_string(),
                tremor_color,
                cmp_d6,
                Some(crate::gui::glossary::texts::TREMOR),
            );
            vec![c4, c5, c6]
        }
    };

    // 7. 准心移动速度（主数字展示平均速度，下方小字展示最高速度）
    let cur_speed = crate::gui::data::resolve_crosshair_angular_speed_deg_s(report, replay);
    let cmp_speed = compare_report.and_then(|cmp| {
        crate::gui::data::resolve_crosshair_angular_speed_deg_s(cmp, compare_replay)
    });
    let (speed_head, speed_sub) = match cur_speed {
        Some((avg_deg_s, max_deg_s)) => (
            format!("{:.0} °/s", avg_deg_s),
            format!("{} {:.0} °/s", tr(lang, "最高速度", "Max Speed"), max_deg_s),
        ),
        None => (
            "—".to_string(),
            tr(lang, "最高速度 —", "Max Speed —").to_string(),
        ),
    };
    let cmp_delta_7 = match (cur_speed, cmp_speed) {
        (Some((cur_avg, cur_max)), Some((cmp_avg, cmp_max))) => {
            let d_avg = cur_avg - cmp_avg;
            let d_max = cur_max - cmp_max;
            let txt = if lang == UiLang::Zh {
                format!("对比 均{:+.0} / 峰{:+.0} °/s", d_avg, d_max)
            } else {
                format!("vs Avg{:+.0} / Max{:+.0} °/s", d_avg, d_max)
            };
            Some((txt, palette::chart_secondary()))
        }
        _ => None,
    };
    let card7 = (
        tr(lang, "准心移动速度", "Crosshair Speed"),
        speed_head,
        speed_sub,
        palette::chart_secondary(),
        cmp_delta_7,
        None,
    );

    let mut cards = vec![card1, card2, card3];
    cards.extend(mid_cards);
    cards.push(card7);
    for (_, _, _, color, _, _) in &mut cards {
        if *color != palette::RED && *color != palette::AMBER {
            *color = palette::TEXT_SECONDARY;
        }
    }

    let has_compare_row = compare_report.is_some();
    type KpiRow<'a> = (
        &'a str,
        String,
        String,
        Color32,
        Option<(String, Color32)>,
        Option<&'static str>,
    );
    let render_slice = |ui: &mut egui::Ui, slice: &[KpiRow<'_>]| {
        ui.columns(slice.len(), |cols| {
            for (idx, (title, val, sub, color, delta, help)) in slice.iter().enumerate() {
                render_kpi_card_with_compare_row(
                    &mut cols[idx],
                    title,
                    (val, sub),
                    *color,
                    delta.as_ref().map(|(s, c)| (s.as_str(), *c)),
                    *help,
                    has_compare_row,
                );
            }
        });
    };

    let expand_id = ui.make_persistent_id("history_kpi_expand_all_7");
    // 专业模式默认展开全部运动学指标；仅简洁模式提供「展开其余指标」折叠开关。
    let mut show_all_kpis = ui.data(|d| d.get_temp::<bool>(expand_id).unwrap_or(false));
    let visible_cards = if !collapse_secondary
        || show_all_kpis
        || has_compare_row
        || cards.len() <= 4
    {
        &cards[..]
    } else {
        &cards[..4]
    };

    let splits = if visible_cards.len() == 4 {
        if ui.available_width() >= 680.0 {
            &[4][..]
        } else {
            &[2, 2][..]
        }
    } else {
        kpi_ribbon_row_splits(visible_cards.len(), ui.available_width())
    };
    if splits.is_empty() {
        if !visible_cards.is_empty() {
            render_slice(ui, visible_cards);
        }
    } else {
        let mut offset = 0usize;
        for (row_idx, &count) in splits.iter().enumerate() {
            if row_idx > 0 {
                ui.add_space(8.0);
            }
            let end = (offset + count).min(visible_cards.len());
            if offset < end {
                render_slice(ui, &visible_cards[offset..end]);
            }
            offset = end;
        }
    }
    if collapse_secondary && !has_compare_row && cards.len() > 4 {
        let hidden_cnt = cards.len() - 4;
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let toggle_txt = if show_all_kpis {
                tr(
                    lang,
                    "▼ 收起次要运动学卡片（仅保留 4 项核心指标）",
                    "▼ Collapse secondary KPI cards (keep 4 core metrics)",
                )
                .to_string()
            } else {
                match lang {
                    UiLang::Zh => format!("▶ 展开其余 {hidden_cnt} 项运动学指标（平滑度 / 准心移速等）"),
                    UiLang::En => format!("▶ Show {hidden_cnt} more kinematics KPIs"),
                }
            };
            if ui.small_button(toggle_txt).clicked() {
                show_all_kpis = !show_all_kpis;
            }
        });
        ui.data_mut(|d| d.insert_temp(expand_id, show_all_kpis));
    }
}

/// 历史侧栏「按日期筛选」弹出日历面板：有训练记录的可筛选日期用青绿色高亮着色并标注局数
fn render_sidebar_calendar_popup(
    ui: &mut egui::Ui,
    lang: UiLang,
    available_dates: &[(String, usize)],
    selected_date_filter: &mut Option<String>,
    calendar_month: &mut Option<(i64, u32)>,
) {
    let today = today_days_local();
    let (cur_y, cur_m, _) = civil_from_days(today);
    let (view_y, view_m) = calendar_month.unwrap_or((cur_y, cur_m));

    let mut day_counts: std::collections::BTreeMap<i64, usize> = std::collections::BTreeMap::new();
    for (day_str, cnt) in available_dates {
        if let Some(d) = parse_ymd_days(day_str) {
            *day_counts.entry(d).or_insert(0) += *cnt;
        }
    }
    let selected_day_abs = selected_date_filter.as_deref().and_then(parse_ymd_days);

    let month_first = parse_ymd_days(&format!("{:04}-{:02}-01", view_y, view_m)).unwrap_or(today);
    let month_len = days_in_month(view_y, view_m) as i64;
    let offset = weekday_mon0(month_first) as i64;
    let n_rows = ((offset + month_len + 6) / 7).max(1);

    let mut month_runs = 0usize;
    let mut month_active_days = 0usize;
    for d in month_first..month_first + month_len {
        let cnt = day_counts.get(&d).copied().unwrap_or(0);
        if cnt > 0 {
            month_runs += cnt;
            month_active_days += 1;
        }
    }

    ui.set_min_width(260.0);
    ui.set_max_width(284.0);

    // 顶栏：翻月与快捷操作
    ui.horizontal(|ui| {
        if ui
            .small_button("‹")
            .on_hover_text(tr(lang, "上一个月", "Previous month"))
            .clicked()
        {
            *calendar_month = Some(if view_m == 1 {
                (view_y - 1, 12)
            } else {
                (view_y, view_m - 1)
            });
        }
        ui.label(
            RichText::new(match lang {
                UiLang::Zh => format!("{} 年 {} 月", view_y, view_m),
                UiLang::En => format!("{:04}-{:02}", view_y, view_m),
            })
            .size(12.5)
            .bold()
            .color(palette::TEXT_PRIMARY),
        );
        if ui
            .small_button("›")
            .on_hover_text(tr(lang, "下一个月", "Next month"))
            .clicked()
        {
            *calendar_month = Some(if view_m == 12 {
                (view_y + 1, 1)
            } else {
                (view_y, view_m + 1)
            });
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .small_button(tr(lang, "全部", "All"))
                .on_hover_text(tr(lang, "清除日期筛选，查看全部对局", "Clear date filter"))
                .clicked()
            {
                *selected_date_filter = None;
                ui.memory_mut(|mem| mem.close_popup());
            }
            if (view_y, view_m) != (cur_y, cur_m)
                && ui
                    .small_button(tr(lang, "本月", "Today"))
                    .on_hover_text(tr(lang, "回到当前月份", "Jump to current month"))
                    .clicked()
            {
                *calendar_month = Some((cur_y, cur_m));
            }
        });
    });

    ui.add_space(4.0);

    // 7 列日历网格
    let gap = 3.0_f32;
    let cell_w = 34.0_f32;
    let cell_h = 32.0_f32;
    let header_h = 16.0_f32;
    let grid_w = cell_w * 7.0 + gap * 6.0;
    let grid_h = header_h + n_rows as f32 * cell_h + (n_rows as f32 - 1.0) * gap;
    let (resp, painter) = ui.allocate_painter(Vec2::new(grid_w, grid_h), Sense::click());
    let rect = resp.rect;

    let weekdays = match lang {
        UiLang::Zh => ["一", "二", "三", "四", "五", "六", "日"],
        UiLang::En => ["M", "T", "W", "T", "F", "S", "S"],
    };
    let col_x = |c: i64| rect.min.x + c as f32 * (cell_w + gap);
    for (c, lbl) in weekdays.iter().enumerate() {
        painter.text(
            Pos2::new(col_x(c as i64) + cell_w * 0.5, rect.min.y + 7.0),
            egui::Align2::CENTER_CENTER,
            *lbl,
            egui::FontId::proportional(10.0),
            palette::TEXT_MUTED,
        );
    }

    let hover = resp.hover_pos();
    let clicked_pos = if resp.clicked() {
        resp.interact_pointer_pos().or(hover)
    } else {
        None
    };

    for d in 1..=month_len {
        let idx = offset + d - 1;
        let r = idx / 7;
        let c = idx % 7;
        let cell = egui::Rect::from_min_size(
            Pos2::new(col_x(c), rect.min.y + header_h + r as f32 * (cell_h + gap)),
            Vec2::new(cell_w, cell_h),
        );
        let day_abs = month_first + d - 1;
        let runs = day_counts.get(&day_abs).copied().unwrap_or(0);
        let is_selected = selected_day_abs == Some(day_abs);
        let is_today = day_abs == today;

        // 配色：可筛选日期（runs > 0）用青绿色梯度高亮标记；已选中日期为亮青色；无记录日期为暗灰不可选
        let (fill_col, border_stroke, day_txt_col) = if is_selected {
            (
                palette::accent(),
                Stroke::new(1.5, palette::TEXT_PRIMARY),
                palette::TEXT_DARK,
            )
        } else if runs > 0 {
            let t = (runs as f32 / 12.0).clamp(0.25, 1.0);
            let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
            let emerald = Color32::from_rgb(
                mix(22, palette::GREEN.r()),
                mix(92, palette::GREEN.g()),
                mix(78, palette::GREEN.b()),
            );
            (
                emerald,
                Stroke::new(
                    1.0,
                    if is_today {
                        palette::AMBER
                    } else {
                        palette::TEAL
                    },
                ),
                if t >= 0.55 {
                    palette::TEXT_DARK
                } else {
                    palette::TEXT_PRIMARY
                },
            )
        } else if is_today {
            (
                palette::BG_CANVAS,
                Stroke::new(1.0, palette::border_accent()),
                palette::TEXT_SECONDARY,
            )
        } else {
            (
                palette::BG_CANVAS,
                Stroke::new(0.6, palette::tint(Color32::from_rgb(148, 159, 178), 25)),
                palette::TEXT_MUTED,
            )
        };

        painter.rect_filled(cell, Rounding::same(5.0), fill_col);
        painter.rect_stroke(cell, Rounding::same(5.0), border_stroke);

        painter.text(
            Pos2::new(
                cell.center().x,
                cell.min.y + if runs > 0 { 9.5 } else { cell_h * 0.5 },
            ),
            egui::Align2::CENTER_CENTER,
            format!("{}", d),
            egui::FontId::proportional(11.0),
            day_txt_col,
        );
        if runs > 0 {
            let chip_c = Pos2::new(cell.center().x, cell.min.y + 23.0);
            let chip_rect = egui::Rect::from_center_size(chip_c, Vec2::new(cell_w - 4.0, 12.0));
            painter.rect_filled(
                chip_rect,
                Rounding::same(3.0),
                Color32::from_rgba_premultiplied(8, 10, 14, 195),
            );
            painter.text(
                chip_c,
                egui::Align2::CENTER_CENTER,
                match lang {
                    UiLang::Zh => format!("{}局", runs),
                    UiLang::En => format!("{}r", runs),
                },
                egui::FontId::proportional(9.0),
                palette::accent(),
            );
        }

        if let Some(hp) = hover {
            if cell.contains(hp) && runs > 0 {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                painter.rect_stroke(
                    cell,
                    Rounding::same(5.0),
                    Stroke::new(1.5, palette::TEXT_PRIMARY),
                );
                let day_key = format_day_key(day_abs);
                let tip = match lang {
                    UiLang::Zh => format!("{} · {} 局记录\n点击筛选该日（再次点击取消）", day_key, runs),
                    UiLang::En => format!("{} · {} runs\nClick to filter (click again to clear)", day_key, runs),
                };
                resp.clone().on_hover_text(tip);
            }
        }
        if let Some(cp) = clicked_pos {
            if cell.contains(cp) && runs > 0 {
                let day_key = format_day_key(day_abs);
                if selected_date_filter.as_deref() == Some(day_key.as_str()) {
                    *selected_date_filter = None;
                } else {
                    *selected_date_filter = Some(day_key);
                }
                ui.memory_mut(|mem| mem.close_popup());
            }
        }
    }

    ui.add_space(6.0);
    // 底栏图例与当月统计
    ui.horizontal_wrapped(|ui| {
        let (s1, p1) = ui.allocate_painter(Vec2::splat(9.0), Sense::hover());
        p1.rect_filled(s1.rect, Rounding::same(2.0), palette::GREEN);
        ui.label(
            RichText::new(tr(lang, "可筛选日期", "Has Runs"))
                .size(10.0)
                .color(palette::TEXT_SECONDARY),
        );
        let (s2, p2) = ui.allocate_painter(Vec2::splat(9.0), Sense::hover());
        p2.rect_filled(s2.rect, Rounding::same(2.0), palette::accent());
        ui.label(
            RichText::new(tr(lang, "已选中", "Selected"))
                .size(10.0)
                .color(palette::TEXT_SECONDARY),
        );
        ui.label(
            RichText::new(match lang {
                UiLang::Zh => format!("· 当月 {} 天 / {} 局", month_active_days, month_runs),
                UiLang::En => format!("· {}d / {} runs", month_active_days, month_runs),
            })
            .size(10.0)
            .color(palette::TEXT_MUTED),
        );
    });

    if month_runs == 0 {
        if let Some((latest_day, _)) = available_dates.first() {
            if let Some(d_abs) = parse_ymd_days(latest_day) {
                let (ly, lm, _) = civil_from_days(d_abs);
                ui.add_space(4.0);
                if ui
                    .small_button(match lang {
                        UiLang::Zh => format!("跳至最近有记录月份 ({:04}-{:02})", ly, lm),
                        UiLang::En => format!("Jump to latest ({:04}-{:02})", ly, lm),
                    })
                    .clicked()
                {
                    *calendar_month = Some((ly, lm));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::data::{
        aggregate_same_scenario_reports, classify_scenario_category, collect_available_dates,
        collect_available_scenarios_by_recency, extract_date_day, filter_same_scenario_entries,
        has_shot_events, has_smoothness_metrics, history_ttk_values, is_beam_tick_session,
        is_continuous_beam_tracking, kpi_metric_mode, matches_session_filters,
        matches_session_filters_with_scenario, opening_baseline_compensation,
        ttk_sample_valid_with_shots, KpiMetricMode, ScenarioCategory, ScenarioTimeScope,
    };
    use crate::gui::tabs::ShotFilter;
    use crate::types::{
        OverallSummary, ShotEventRecord, TrackingAnalysis, TrackingDirectional8Way,
        TrackingDirectionalSectorStats, TrackingHeatmapGrid,
    };

    #[test]
    fn test_parse_mixed_timestamps_and_chronological_sort() {
        // 1. 旧数字毫秒字符串（A 修复前导出，如 1wall_6targets_small_EXAMPLE_EPOCH.json）
        let ts_legacy_ms = "1795372990000";
        let ms1 = parse_timestamp_utc_to_epoch_ms(ts_legacy_ms).expect("应解析旧毫秒数字串");
        assert_eq!(ms1, 1_795_372_990_000);
        assert_eq!(format_epoch_ms_short_utc(ms1), "2026-11-22 18:43");

        // 2. 新 ISO-8601 UTC 字符串（A 修复后导出）
        let ts_iso = "2026-11-22T18:43:10Z";
        let ms2 = parse_timestamp_utc_to_epoch_ms(ts_iso).expect("应解析 ISO-8601 UTC");
        assert_eq!(ms2, 1_795_372_990_000);

        // 3. 回填会话 ISO-8601（2026-11-22T18:23:34Z，早于 18:43:10Z）
        let ts_backfill = "2026-11-22T18:23:34Z";
        let ms_bf = parse_timestamp_utc_to_epoch_ms(ts_backfill).expect("应解析回填 ISO");
        assert!(
            ms_bf < ms1,
            "18:23:34Z ({}) 必须在 1795372990000 / 18:43:10Z ({}) 之前",
            ms_bf,
            ms1
        );

        // 4. 秒级数字兜底（< 1e11）
        let ms_sec = parse_timestamp_utc_to_epoch_ms("1795372990").expect("应解析秒级数字串");
        assert_eq!(ms_sec, 1_795_372_990_000);
    }

    #[test]
    fn test_coordinate_system_and_synthetic_detection() {
        assert!(is_valid_3d_coordinate_system(
            "view_aligned_target_plane_normalized_uv"
        ));
        assert!(is_valid_3d_coordinate_system(
            "target_centric_normalized_radius_1"
        ));
        assert!(!is_valid_3d_coordinate_system(
            "backfilled_rawinput_only_no_3d_target_pos"
        ));
        assert!(is_backfill_coordinate_system(
            "backfilled_rawinput_only_no_3d_target_pos"
        ));
        assert!(is_synthetic_scenario_hash("live_telemetry_verify"));
        assert!(is_synthetic_scenario_hash("a8f9d2c1e4b5"));
        assert!(!is_synthetic_scenario_hash(
            "7378a811f430b6072d052a75896afb98"
        ));
    }

    #[test]
    fn test_ttk_sample_valid_rejects_zero_kill_runs() {
        // 连续跟靶 / 无击杀场景整局 0 击杀：即使历史值 250ms 也不得视为有效 TTK 样本
        assert!(!ttk_sample_valid(0.0, 0));
        assert!(!ttk_sample_valid(250.19, 0));
        assert!(!ttk_sample_valid(0.0, 5));
        // 正常击杀局
        assert!(ttk_sample_valid(250.19, 5));
        assert!(ttk_sample_valid(80.0, 3));
        // 历史高射速光束跟靶伪击杀局（shots_fired >= 2000 && kills_total <= 2 && avg_ttk_ms < 500.0）
        assert!(is_legacy_beam_false_kill_sample(5400, 1, 249.7));
        assert!(is_legacy_beam_false_kill_sample(5200, 2, 250.19));
        assert!(!ttk_sample_valid_with_shots(249.7, 1, 5400));
        assert!(!ttk_sample_valid_with_shots(250.19, 2, 5200));
        // 常规点射或真击杀跟靶局（如 SmoothBot 12 杀 TTK ~2600ms，或点射 105 发 97 杀）不受影响
        assert!(ttk_sample_valid_with_shots(2600.0, 12, 4788));
        assert!(ttk_sample_valid_with_shots(249.7, 2, 120));
    }

    #[test]
    fn test_history_ttk_values_skips_zero_samples() {
        let mk = |ttk: f32, kills: u32| SessionSummaryEntry {
            path: PathBuf::new(),
            file_name: String::new(),
            scenario_name: "VT Controlsphere Viscose Easier".to_string(),
            scenario_hash: String::new(),
            timestamp_utc: String::new(),
            epoch_ms: 0,
            date_label: String::new(),
            date_day: String::new(),
            category: ScenarioCategory::Tracking,
            coordinate_system: String::new(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: false,
            official_score: 0.0,
            accuracy_pct: 0.0,
            kills_total: kills,
            avg_ttk_ms: ttk,
            on_target_initial_pct: 0.0,
            overshoot_pct: 0.0,
            ldlj: 0.0,
            path_eff_pct: 0.0,
            max_on_target_streak_ms: 0.0,
            modified_epoch_secs: 0,
            duration_sec: 60.0,
            cm_per_360: None,
        };
        let a = mk(250.19, 2);
        let b = mk(0.0, 0);
        let c = mk(80.0, 3);
        let hist: Vec<&SessionSummaryEntry> = vec![&a, &b, &c];
        // 0 击杀局（b）被剔除，仅保留 250.19 与 80.0
        assert_eq!(history_ttk_values(&hist), vec![250.19, 80.0]);
        let vals = history_ttk_values(&hist);
        let avg = vals.iter().sum::<f32>() / vals.len() as f32;
        assert!(
            (avg - 165.095).abs() < 1e-3,
            "均值应为 165.095，实际 {}",
            avg
        );
        let pb = vals.iter().copied().fold(f32::INFINITY, f32::min);
        assert!((pb - 80.0).abs() < 1e-6, "PB 应为 80.0，实际 {}", pb);
    }

    /// 构造用于「连续光束跟靶视图自适应」判定测试的合成报告。
    fn make_tracking_report(
        applicable: bool,
        official_shots: u32,
        event_count: usize,
        per_event_total_ms: f32,
    ) -> AiCoachSessionReport {
        let mut report = AiCoachSessionReport::default();
        report.tracking_analysis.applicable = applicable;
        report.session_meta.integrity_check.official_shots_fired = official_shots;
        report.shot_events = (0..event_count)
            .map(|i| ShotEventRecord {
                shot_id: i as u32,
                ttfm_ms: per_event_total_ms * 0.4,
                primary_flick_ms: per_event_total_ms * 0.3,
                micro_corr_ms: per_event_total_ms * 0.2,
                trigger_delay_ms: per_event_total_ms * 0.1,
                ..Default::default()
            })
            .collect();
        report
    }

    #[test]
    fn test_beam_tick_and_continuous_tracking_view_switch() {
        // 非光束的普通点击 / 甩枪场景：事件量大也不得判为光束 tick，更不得切换视图
        let click_run = make_tracking_report(false, 5000, 1200, 20.0);
        assert!(is_beam_tick_session(&click_run));
        assert!(!is_continuous_beam_tracking(&click_run));

        // 光束转火 / 点射（如 StaticSwitchingVox）：逐 tick 伪造事件但无持续跟靶段，
        // 应隐藏点击口径，但不得声称可展示跟靶同步动力学
        let beam_switching = make_tracking_report(false, 3533, 3531, 10.2);
        assert!(is_beam_tick_session(&beam_switching));
        assert!(!is_continuous_beam_tracking(&beam_switching));

        // 权威信号：跟靶可分析 + 光束批采样（事件数远小于官方 tick 数）
        let beam_batched = make_tracking_report(true, 5400, 120, 20.0);
        assert!(is_beam_tick_session(&beam_batched));
        assert!(is_continuous_beam_tracking(&beam_batched));

        // 无官方 .perf 匹配时退化启发式：样本充足且逐 tick 间隔中位数 < 35ms
        let no_perf_beam = make_tracking_report(true, 0, 400, 20.0);
        assert!(is_continuous_beam_tracking(&no_perf_beam));

        // 真实点击式跟靶（如 SmoothBot 真实点击局 / Pasu 点射）：单发耗时远大于 35ms
        let real_click_tracking = make_tracking_report(true, 0, 400, 260.0);
        assert!(!is_beam_tick_session(&real_click_tracking));
        assert!(!is_continuous_beam_tracking(&real_click_tracking));

        // 样本不足时不做判定，避免误判
        let sparse = make_tracking_report(true, 0, 50, 20.0);
        assert!(!is_beam_tick_session(&sparse));
        assert!(!is_continuous_beam_tracking(&sparse));
    }

    /// 任务包 E 起，光束会话在解算层就不产出逐发事件，`shot_events` 为空数组。
    /// 此时逐 tick 判据必然失效，必须由 `has_shot_events` 兜底，否则 Tab 3 会退回点击口径
    /// 渲染一张全零反应漏斗（2026-11-24 实机截图即为此现象）。
    #[test]
    fn test_suppressed_shot_events_fall_back_to_non_click_view() {
        // 光束跟靶局：事件被解算层抑制，但 tracking.applicable 仍为真 -> 仍展示跟靶同步动力学
        let suppressed_tracking = make_tracking_report(true, 3597, 0, 0.0);
        assert!(!is_beam_tick_session(&suppressed_tracking));
        assert!(is_continuous_beam_tracking(&suppressed_tracking));
        assert!(!has_shot_events(&suppressed_tracking));
        // 解算层抑制逐发事件时仍可能保留平滑度；默认报告全 0 视为不可用
        assert!(!has_smoothness_metrics(&suppressed_tracking));

        let mut with_smoothness = make_tracking_report(true, 3597, 0, 0.0);
        with_smoothness
            .smoothness_and_mechanics
            .log_dimensionless_jerk_avg = -14.686;
        assert!(has_smoothness_metrics(&with_smoothness));

        // 零事件且无跟靶段（武器句柄未挂载 / 光束转火）：不得声称可展示跟靶动力学
        let suppressed_switching = make_tracking_report(false, 121, 0, 0.0);
        assert!(!is_continuous_beam_tracking(&suppressed_switching));
        assert!(!has_shot_events(&suppressed_switching));

        // 有逐发事件的常规会话不受影响
        let normal = make_tracking_report(false, 102, 102, 560.0);
        assert!(has_shot_events(&normal));
        assert!(!is_continuous_beam_tracking(&normal));
    }

    /// 任务包 F2：权威字段 `is_beam_tracking_session`（`#[serde(default)]`）的接入与旧 JSON 兼容。
    ///
    /// 用「序列化 -> 删除字段 -> 反序列化」模拟两代格式，避免测试依赖具体的 `output/sessions` 文件。
    #[test]
    fn test_beam_flag_serde_compat_and_kpi_mode() {
        let mut report = AiCoachSessionReport::default();
        report.tracking_analysis.applicable = true;
        report.tracking_analysis.velocity_gain_mean = 0.971;
        report.tracking_analysis.time_on_target_pct = 23.7;
        report.is_beam_tracking_session = true;
        report
            .session_meta
            .integrity_check
            .opening_baseline_compensated_fired = 314;
        report
            .session_meta
            .integrity_check
            .opening_baseline_compensated_hit = 60;

        // —— 新格式（任务包 E）：显式携带权威字段 ——
        let json = serde_json::to_string(&report).expect("报告应可序列化");
        let parsed: AiCoachSessionReport = serde_json::from_str(&json).expect("新格式应可反序列化");
        assert!(parsed.is_beam_tracking_session);
        // 0 条逐发事件时逐 tick 启发式必然失效，必须靠权威字段判为光束口径
        assert!(!has_shot_events(&parsed));
        assert!(is_beam_tick_session(&parsed));
        assert!(is_continuous_beam_tracking(&parsed));
        assert_eq!(kpi_metric_mode(&parsed), KpiMetricMode::BeamTracking);
        assert_eq!(opening_baseline_compensation(&parsed), Some((314, 60)));

        // —— 旧格式（2026-11-22 / 2026-11-24 之前导出）：字段缺失，反序列化为 false ——
        let legacy_json = json.replace(",\"is_beam_tracking_session\":true", "");
        assert!(!legacy_json.contains("is_beam_tracking_session"));
        let legacy: AiCoachSessionReport =
            serde_json::from_str(&legacy_json).expect("旧格式应可反序列化");
        assert!(!legacy.is_beam_tracking_session);
        // 无逐发事件 + applicable，仍按既有兜底落到跟靶口径（历史样本行为不退化）
        assert!(is_continuous_beam_tracking(&legacy));
        assert_eq!(kpi_metric_mode(&legacy), KpiMetricMode::BeamTracking);
        // 补偿字段同样兼容旧格式
        assert_eq!(opening_baseline_compensation(&legacy), Some((314, 60)));
    }

    /// 任务包 F2：三种 KPI 横幅口径的解析。
    #[test]
    fn test_kpi_metric_mode_resolution() {
        // 真实点击 / 甩枪局：保持原始 6 卡点击口径
        let click = make_tracking_report(false, 102, 102, 560.0);
        assert!(!click.is_beam_tracking_session);
        assert_eq!(kpi_metric_mode(&click), KpiMetricMode::Click);
        // 无开局补偿时不显示补偿徽章
        assert_eq!(opening_baseline_compensation(&click), None);

        // 旧格式光束转火（无权威字段）：靠逐 tick 启发式判为光束转火口径
        let switching = make_tracking_report(false, 3533, 3531, 10.2);
        assert!(!switching.is_beam_tracking_session);
        assert_eq!(kpi_metric_mode(&switching), KpiMetricMode::BeamSwitching);

        // 新格式光束转火（权威字段 true，但无持续跟靶段）：同为光束转火口径
        let mut declared_switching = make_tracking_report(false, 3597, 0, 0.0);
        declared_switching.is_beam_tracking_session = true;
        assert_eq!(
            kpi_metric_mode(&declared_switching),
            KpiMetricMode::BeamSwitching
        );

        // 新格式连续跟靶（权威字段 true + applicable）：跟靶口径
        let mut declared_tracking = make_tracking_report(true, 5601, 0, 0.0);
        declared_tracking.is_beam_tracking_session = true;
        assert_eq!(
            kpi_metric_mode(&declared_tracking),
            KpiMetricMode::BeamTracking
        );
    }

    #[test]
    fn test_classify_scenario_category_all_four_buckets() {
        // 1. 跟枪（Tracking）
        assert_eq!(
            classify_scenario_category("SmoothBot Perfected Easier", true, true, 12, 5300, 2600.0),
            ScenarioCategory::Tracking
        );
        assert_eq!(
            classify_scenario_category("VT Controlsphere Viscose Easier", true, true, 0, 5949, 0.0),
            ScenarioCategory::Tracking
        );
        assert_eq!(
            classify_scenario_category("Whisphere Viscose Easier", true, true, 0, 29730, 0.0),
            ScenarioCategory::Tracking
        );
        assert_eq!(
            classify_scenario_category("Air Angelic 4 Voltaic", true, true, 0, 4000, 0.0),
            ScenarioCategory::Tracking
        );

        // 2. 静态（Static）
        assert_eq!(
            classify_scenario_category("1wall 6targets small", false, false, 95, 102, 580.0),
            ScenarioCategory::Static
        );
        assert_eq!(
            classify_scenario_category(
                "ww5t Voltaic Slightly Larger",
                false,
                false,
                127,
                142,
                420.0
            ),
            ScenarioCategory::Static
        );
        assert_eq!(
            classify_scenario_category("Tile Frenzy", false, false, 93, 95, 310.0),
            ScenarioCategory::Static
        );
        assert_eq!(
            classify_scenario_category("Tile Frenzy Mini", false, false, 110, 115, 290.0),
            ScenarioCategory::Static
        );
        // 6sphere 固定球不得被误判为跟枪
        assert_eq!(
            classify_scenario_category("1w6sphere Extra Small", false, false, 80, 95, 650.0),
            ScenarioCategory::Static
        );

        // 3. 目标选择（Target Switching）—— 优先于 Static（StaticSwitchingVox 同时含 static 与 switch）
        assert_eq!(
            classify_scenario_category("StaticSwitchingVox", false, true, 108, 3533, 280.0),
            ScenarioCategory::TargetSwitching
        );
        assert_eq!(
            classify_scenario_category("voxTargetSwitch 30%", false, true, 90, 3200, 320.0),
            ScenarioCategory::TargetSwitching
        );
        assert_eq!(
            classify_scenario_category("kinTS Voltaic", false, true, 85, 2900, 340.0),
            ScenarioCategory::TargetSwitching
        );
        assert_eq!(
            classify_scenario_category("Pokeball Frenzy Auto 1w4ts", false, true, 95, 2800, 350.0),
            ScenarioCategory::TargetSwitching
        );

        // 4. 其他（动态点射如 Pasu、Bounce、Popcorn 及未知自定义场景）
        assert_eq!(
            classify_scenario_category("Pasu Voltaic Reload Easier", true, false, 70, 100, 520.0),
            ScenarioCategory::Other
        );
        assert_eq!(
            classify_scenario_category("VT Pasu Novice S5", true, false, 90, 120, 480.0),
            ScenarioCategory::Other
        );
        assert_eq!(
            classify_scenario_category("eth Pasu Micro Easier", false, false, 107, 121, 450.0),
            ScenarioCategory::Other
        );
        assert_eq!(
            classify_scenario_category("My Custom Warmup", false, false, 10, 12, 900.0),
            ScenarioCategory::Other
        );

        // 5. 未知场景名按遥测特征兜底
        assert_eq!(
            classify_scenario_category("Unknown Scenario X", true, true, 0, 5000, 0.0),
            ScenarioCategory::Tracking
        );
        assert_eq!(
            classify_scenario_category("Unknown Scenario Y", false, true, 80, 3000, 310.0),
            ScenarioCategory::TargetSwitching
        );
    }

    #[test]
    fn test_session_date_and_category_filtering() {
        let mk = |name: &str, date_label: &str, cat: ScenarioCategory| SessionSummaryEntry {
            path: PathBuf::from(format!("{}.json", name)),
            file_name: format!("{}.json", name),
            scenario_name: name.to_string(),
            scenario_hash: String::new(),
            timestamp_utc: String::new(),
            epoch_ms: 0,
            date_label: date_label.to_string(),
            date_day: extract_date_day(date_label),
            category: cat,
            coordinate_system: String::new(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: false,
            official_score: 0.0,
            accuracy_pct: 0.0,
            kills_total: 0,
            avg_ttk_ms: 0.0,
            on_target_initial_pct: 0.0,
            overshoot_pct: 0.0,
            ldlj: 0.0,
            path_eff_pct: 0.0,
            max_on_target_streak_ms: 0.0,
            modified_epoch_secs: 0,
            duration_sec: 60.0,
            cm_per_360: None,
        };

        let sessions = vec![
            mk("Tile Frenzy", "2026-11-28 07:30", ScenarioCategory::Static),
            mk(
                "Whisphere Viscose Easier",
                "2026-11-28 07:45",
                ScenarioCategory::Tracking,
            ),
            mk(
                "StaticSwitchingVox",
                "2026-11-24 14:20",
                ScenarioCategory::TargetSwitching,
            ),
            mk(
                "VT Pasu Novice S5",
                "2026-11-24 15:00",
                ScenarioCategory::Other,
            ),
            mk(
                "1wall 6targets small",
                "2026-11-22 18:43",
                ScenarioCategory::Static,
            ),
        ];

        // 日期列表按降序聚合
        let dates = collect_available_dates(&sessions);
        assert_eq!(
            dates,
            vec![
                ("2026-11-28".to_string(), 2),
                ("2026-11-24".to_string(), 2),
                ("2026-11-22".to_string(), 1),
            ]
        );

        // 仅按日期筛选
        let day28: Vec<&str> = sessions
            .iter()
            .filter(|s| matches_session_filters(s, "", Some("2026-11-28"), None))
            .map(|s| s.scenario_name.as_str())
            .collect();
        assert_eq!(day28, vec!["Tile Frenzy", "Whisphere Viscose Easier"]);

        // 仅按项目类型筛选
        let static_runs: Vec<&str> = sessions
            .iter()
            .filter(|s| matches_session_filters(s, "", None, Some(ScenarioCategory::Static)))
            .map(|s| s.scenario_name.as_str())
            .collect();
        assert_eq!(static_runs, vec!["Tile Frenzy", "1wall 6targets small"]);

        // 日期 + 项目类型 + 关键词组合筛选
        let combo: Vec<&str> = sessions
            .iter()
            .filter(|s| {
                matches_session_filters(
                    s,
                    "vox",
                    Some("2026-11-24"),
                    Some(ScenarioCategory::TargetSwitching),
                )
            })
            .map(|s| s.scenario_name.as_str())
            .collect();
        assert_eq!(combo, vec!["StaticSwitchingVox"]);

        // 不匹配组合返回空
        assert!(
            sessions
                .iter()
                .filter(|s| {
                    matches_session_filters(
                        s,
                        "",
                        Some("2026-11-22"),
                        Some(ScenarioCategory::Tracking),
                    )
                })
                .count()
                == 0
        );
    }

    #[test]
    fn test_scenario_filter_orders_by_most_recent_and_matches_exact() {
        let mk_timed = |name: &str, epoch_ms: u64, date_label: &str, cat: ScenarioCategory| {
            SessionSummaryEntry {
                path: PathBuf::from(format!("{}_{}.json", name, epoch_ms)),
                file_name: format!("{}_{}.json", name, epoch_ms),
                scenario_name: name.to_string(),
                scenario_hash: String::new(),
                timestamp_utc: String::new(),
                epoch_ms,
                date_label: date_label.to_string(),
                date_day: extract_date_day(date_label),
                category: cat,
                coordinate_system: String::new(),
                is_backfill: false,
                is_synthetic: false,
                is_empty_run: false,
                is_incomplete: false,
                official_score: 0.0,
                accuracy_pct: 0.0,
                kills_total: 0,
                avg_ttk_ms: 0.0,
                on_target_initial_pct: 0.0,
                overshoot_pct: 0.0,
                ldlj: 0.0,
                path_eff_pct: 0.0,
                max_on_target_streak_ms: 0.0,
                modified_epoch_secs: 0,
                duration_sec: 60.0,
                cm_per_360: None,
            }
        };

        let sessions = vec![
            // 最新打过（只有 1 局，但时间最新 -> 必须排在最上方 index 0）
            mk_timed(
                "Tile Frenzy Mini",
                1_795_900_900_000,
                "2026-11-29 00:40",
                ScenarioCategory::Static,
            ),
            // 其次最近（2 局）
            mk_timed(
                "Whisphere Viscose Easier",
                1_795_900_500_000,
                "2026-11-28 23:10",
                ScenarioCategory::Tracking,
            ),
            mk_timed(
                "Whisphere Viscose Easier",
                1_795_800_100_000,
                "2026-11-27 18:00",
                ScenarioCategory::Tracking,
            ),
            // 较早项目，即使名字更通用也必须精确区分 Tile Frenzy vs Tile Frenzy Mini
            mk_timed(
                "Tile Frenzy",
                1_795_850_000_000,
                "2026-11-28 10:00",
                ScenarioCategory::Static,
            ),
            mk_timed(
                "Tile Frenzy",
                1_795_700_000_000,
                "2026-11-26 12:00",
                ScenarioCategory::Static,
            ),
        ];

        // 1. 下拉列表必须按“最近一局时间”降序排列：Tile Frenzy Mini -> Whisphere -> Tile Frenzy
        let ordered = collect_available_scenarios_by_recency(&sessions);
        assert_eq!(
            ordered,
            vec![
                ("Tile Frenzy Mini".to_string(), 1),
                ("Whisphere Viscose Easier".to_string(), 2),
                ("Tile Frenzy".to_string(), 2),
            ]
        );

        // 2. 项目筛选必须精确匹配，不把 "Tile Frenzy Mini" 混入 "Tile Frenzy"
        let exact_tf: Vec<u64> = sessions
            .iter()
            .filter(|s| {
                matches_session_filters_with_scenario(s, "", None, Some("Tile Frenzy"), None)
            })
            .map(|s| s.epoch_ms)
            .collect();
        assert_eq!(exact_tf, vec![1_795_850_000_000, 1_795_700_000_000]);

        // 3. 项目 + 日期 + 类型 + 关键词组合筛选
        let combo: Vec<&str> = sessions
            .iter()
            .filter(|s| {
                matches_session_filters_with_scenario(
                    s,
                    "whisphere",
                    Some("2026-11-28"),
                    Some("Whisphere Viscose Easier"),
                    Some(ScenarioCategory::Tracking),
                )
            })
            .map(|s| s.date_label.as_str())
            .collect();
        assert_eq!(combo, vec!["2026-11-28 23:10"]);
    }

    #[test]
    fn test_filter_same_scenario_time_scopes_and_custom_range() {
        const DAY_MS: u64 = 86_400_000;
        let anchor_ms = 1_795_891_200_000_u64; // 锚点参考时间
        let mk_entry =
            |name: &str, day: &str, offset_days: u64, is_synthetic: bool, is_empty_run: bool| {
                SessionSummaryEntry {
                    path: PathBuf::from(format!("{}_{}_{}.json", name, day, offset_days)),
                    file_name: format!("{}_{}.json", day, offset_days),
                    scenario_name: name.to_string(),
                    scenario_hash: "abc123".to_string(),
                    timestamp_utc: format!("{}T12:00:00Z", day),
                    epoch_ms: anchor_ms.saturating_sub(offset_days * DAY_MS),
                    date_label: format!("{} 12:00", day),
                    date_day: day.to_string(),
                    category: ScenarioCategory::Static,
                    coordinate_system: "view_aligned_target_plane_normalized_uv".to_string(),
                    is_backfill: false,
                    is_synthetic,
                    is_empty_run,
                    is_incomplete: false,
                    official_score: 100.0,
                    accuracy_pct: 90.0,
                    kills_total: 80,
                    avg_ttk_ms: 400.0,
                    on_target_initial_pct: 70.0,
                    overshoot_pct: 15.0,
                    ldlj: -4.0,
                    path_eff_pct: 92.0,
                    max_on_target_streak_ms: 0.0,
                    modified_epoch_secs: 0,
                    duration_sec: 60.0,
                    cm_per_360: None,
                }
            };

        let entries = vec![
            mk_entry("1wall 6targets small", "2026-11-28", 0, false, false),
            mk_entry(
                "1wall 6targets small (Live Capture)",
                "2026-11-24",
                4,
                false,
                false,
            ),
            mk_entry("1wall 6targets small", "2026-11-10", 18, false, false),
            mk_entry("1wall 6targets small", "2026-08-01", 119, false, false),
            mk_entry("1wall 6targets small", "2025-05-01", 576, false, false),
            // 合成局 / 0发空局 / 其他项目必须被剔除
            mk_entry("1wall 6targets small", "2026-11-28", 0, true, false),
            mk_entry("1wall 6targets small", "2026-11-28", 0, false, true),
            mk_entry("Smoothbot Voltaic Easy", "2026-11-28", 0, false, false),
        ];

        assert_eq!(
            filter_same_scenario_entries(
                &entries,
                "1wall 6targets small",
                ScenarioTimeScope::Last1Day,
                anchor_ms,
                "",
                "",
            )
            .len(),
            1
        );
        assert_eq!(
            filter_same_scenario_entries(
                &entries,
                "1wall 6targets small",
                ScenarioTimeScope::Last1Week,
                anchor_ms,
                "",
                "",
            )
            .len(),
            2
        );
        assert_eq!(
            filter_same_scenario_entries(
                &entries,
                "1wall 6targets small",
                ScenarioTimeScope::Last1Month,
                anchor_ms,
                "",
                "",
            )
            .len(),
            3
        );
        assert_eq!(
            filter_same_scenario_entries(
                &entries,
                "1wall 6targets small",
                ScenarioTimeScope::Last1Year,
                anchor_ms,
                "",
                "",
            )
            .len(),
            4
        );
        assert_eq!(
            filter_same_scenario_entries(
                &entries,
                "1wall 6targets small",
                ScenarioTimeScope::AllTime,
                anchor_ms,
                "",
                "",
            )
            .len(),
            5
        );

        // 自定义区间支持起止日期反写自动交换，以及单边开区间
        let swapped = filter_same_scenario_entries(
            &entries,
            "1wall 6targets small",
            ScenarioTimeScope::CustomDateRange,
            anchor_ms,
            "2026-11-28",
            "2026-11-10",
        );
        assert_eq!(swapped.len(), 3);
        assert_eq!(swapped[0].date_day, "2026-11-10");
        assert_eq!(swapped[2].date_day, "2026-11-28");

        let open_start = filter_same_scenario_entries(
            &entries,
            "1wall 6targets small",
            ScenarioTimeScope::CustomDateRange,
            anchor_ms,
            "",
            "2026-11-10",
        );
        assert_eq!(open_start.len(), 3);
    }

    #[test]
    fn test_aggregate_same_scenario_click_and_tracking_reports() {
        // 1) 点击类报告 + 离线回填报告：回填报告不得污染 3D 靶面落点与射弹事件
        let mut r_click_1 = AiCoachSessionReport::default();
        r_click_1.session_meta.scenario_name = "1wall 6targets small".to_string();
        r_click_1.session_meta.timestamp_utc = "2026-11-22T18:00:00Z".to_string();
        r_click_1.session_meta.duration_sec = 60.0;
        r_click_1.session_meta.integrity_check.perf_file_matched = true;
        r_click_1.session_meta.integrity_check.official_score = 100.0;
        r_click_1.session_meta.integrity_check.official_shots_fired = 10;
        r_click_1.session_meta.integrity_check.telemetry_shots_fired = 10;
        r_click_1.session_meta.integrity_check.official_shots_hit = 9;
        r_click_1.session_meta.integrity_check.telemetry_shots_hit = 9;
        r_click_1.overall_summary = OverallSummary {
            accuracy_pct: 90.0,
            kills_total: 9,
            avg_ttk_ms: 420.0,
            median_ttk_ms: 410.0,
            p90_ttk_ms: 480.0,
        };
        r_click_1.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();
        r_click_1
            .accuracy_heatmap
            .radial_zone_pct
            .bullseye_0_to_0_33 = 60.0;
        r_click_1.flick_kinetics.total_flicks_analyzed = 1;
        r_click_1.shot_events.push(ShotEventRecord {
            shot_id: 1,
            t_ms: 1200.0,
            is_hit: true,
            u_norm: 0.2,
            v_norm: -0.1,
            r_norm: 0.2236,
            landing_type: "ON_TARGET_INITIAL".to_string(),
            ..Default::default()
        });

        let mut r_backfill = AiCoachSessionReport::default();
        r_backfill.session_meta.scenario_name = "1wall 6targets small".to_string();
        r_backfill.session_meta.timestamp_utc = "2026-11-23T12:00:00Z".to_string();
        r_backfill.session_meta.duration_sec = 60.0;
        r_backfill.session_meta.integrity_check.perf_file_matched = true;
        r_backfill.session_meta.integrity_check.official_score = 120.0;
        r_backfill.session_meta.integrity_check.official_shots_fired = 10;
        r_backfill.session_meta.integrity_check.official_shots_hit = 8;
        r_backfill.overall_summary.accuracy_pct = 80.0;
        r_backfill.overall_summary.kills_total = 8;
        r_backfill.accuracy_heatmap.coordinate_system =
            "backfilled_rawinput_only_no_3d_target_pos".to_string();
        r_backfill
            .accuracy_heatmap
            .radial_zone_pct
            .bullseye_0_to_0_33 = 100.0;
        r_backfill.shot_events.push(ShotEventRecord {
            shot_id: 1,
            t_ms: 800.0,
            is_hit: true,
            u_norm: 0.0,
            v_norm: 0.0,
            r_norm: 0.0,
            ..Default::default()
        });

        let mut r_incomplete = r_click_1.clone();
        r_incomplete.session_meta.integrity_check.incomplete_frame_data = true;
        let click_agg = aggregate_same_scenario_reports(
            &[r_click_1, r_backfill, r_incomplete],
            "1wall 6targets small",
        )
        .expect("点击类聚合应成功");
        assert_eq!(click_agg.run_count, 2);
        assert_eq!(click_agg.valid_3d_runs, 1);
        assert!((click_agg.best_score - 120.0).abs() < 1e-4);
        assert!((click_agg.min_score - 100.0).abs() < 1e-4);
        assert!(
            (click_agg
                .report
                .accuracy_heatmap
                .radial_zone_pct
                .bullseye_0_to_0_33
                - 60.0)
                .abs()
                < 1e-3,
            "回填局不应污染 3D 五环靶心率"
        );
        assert_eq!(click_agg.report.shot_events.len(), 1);

        // 2) 跟枪类报告：新版 24x24 密度网格 + 旧版带 shot_events 跟枪合并 + 八方向加权
        let mut t1 = AiCoachSessionReport::default();
        t1.session_meta.scenario_name = "Smoothbot Voltaic Easy".to_string();
        t1.session_meta.timestamp_utc = "2026-11-28T10:00:00Z".to_string();
        t1.session_meta.duration_sec = 60.0;
        t1.is_beam_tracking_session = true;
        t1.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();
        t1.accuracy_heatmap.tracking_density_grid = Some(TrackingHeatmapGrid {
            grid_size: 24,
            extent_r: 2.5,
            total_samples: 100,
            in_bounds_samples: 100,
            cells: vec![1; 24 * 24],
        });
        t1.tracking_analysis = TrackingAnalysis {
            applicable: true,
            velocity_gain_mean: 1.0,
            velocity_gain_p25_p75: Some([0.9, 1.1]),
            reversal_reaction_latency_ms_avg: 180.0,
            steady_state_rmse_deg: 1.2,
            time_on_target_pct: 60.0,
            max_on_target_streak_ms: 0.0,
            directional_8way: Some(TrackingDirectional8Way {
                e: TrackingDirectionalSectorStats {
                    sample_frames: 50,
                    duration_sec: 5.0,
                    time_on_target_pct: 80.0,
                    velocity_gain_mean: 1.0,
                    rmse_deg: 1.0,
                    avg_target_speed_deg_s: 20.0,
                    lag_pct: 10.0,
                    lead_pct: 10.0,
                },
                ..Default::default()
            }),
            ..Default::default()
        };

        let mut t2_legacy = AiCoachSessionReport::default();
        t2_legacy.session_meta.scenario_name = "Smoothbot Voltaic Easy".to_string();
        t2_legacy.session_meta.timestamp_utc = "2026-11-24T10:00:00Z".to_string();
        t2_legacy.session_meta.duration_sec = 60.0;
        t2_legacy.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();
        t2_legacy.tracking_analysis = TrackingAnalysis {
            applicable: true,
            velocity_gain_mean: 0.9,
            velocity_gain_p25_p75: None,
            reversal_reaction_latency_ms_avg: 200.0,
            steady_state_rmse_deg: 1.6,
            time_on_target_pct: 40.0,
            max_on_target_streak_ms: 0.0,
            directional_8way: Some(TrackingDirectional8Way {
                e: TrackingDirectionalSectorStats {
                    sample_frames: 50,
                    duration_sec: 5.0,
                    time_on_target_pct: 40.0,
                    velocity_gain_mean: 0.8,
                    rmse_deg: 2.0,
                    avg_target_speed_deg_s: 20.0,
                    lag_pct: 40.0,
                    lead_pct: 5.0,
                },
                ..Default::default()
            }),
            ..Default::default()
        };
        t2_legacy.shot_events.push(ShotEventRecord {
            shot_id: 1,
            t_ms: 500.0,
            is_hit: true,
            u_norm: 0.0,
            v_norm: 0.0,
            r_norm: 0.0,
            ..Default::default()
        });

        let track_agg = aggregate_same_scenario_reports(&[t2_legacy, t1], "Smoothbot Voltaic Easy")
            .expect("跟枪类聚合应成功");
        assert!(track_agg.report.is_beam_tracking_session);
        assert!(
            track_agg.report.shot_events.is_empty(),
            "跟枪聚合不保留 tick shot_events"
        );
        let grid = track_agg
            .report
            .accuracy_heatmap
            .tracking_density_grid
            .as_ref()
            .expect("应合并并栅格化 24x24 密度网格");
        assert_eq!(grid.total_samples, 101);
        let dir8 = track_agg
            .report
            .tracking_analysis
            .directional_8way
            .as_ref()
            .expect("应聚合跟枪八方向数据");
        assert!((dir8.e.time_on_target_pct - 60.0).abs() < 1e-3);
        assert!((dir8.e.velocity_gain_mean - 0.9).abs() < 1e-3);
    }

    #[test]
    fn test_i18n_tr_switches_cleanly() {
        assert_eq!(tr(UiLang::Zh, "中文标题", "English Title"), "中文标题");
        assert_eq!(tr(UiLang::En, "中文标题", "English Title"), "English Title");
        assert_eq!(ScenarioCategory::Tracking.label_i18n(UiLang::Zh), "跟枪");
        assert_eq!(
            ScenarioCategory::Tracking.label_i18n(UiLang::En),
            "Tracking"
        );
        assert_eq!(
            ScenarioTimeScope::CurrentRun.label_i18n(UiLang::Zh),
            "当前对局"
        );
        assert_eq!(
            ScenarioTimeScope::CurrentRun.label_i18n(UiLang::En),
            "Current Run"
        );
        assert_eq!(
            ScenarioTimeScope::CustomDateRange.label_i18n(UiLang::En),
            "Custom"
        );
        assert_eq!(ShotFilter::HitsOnly.label_i18n(UiLang::En), "Hits");
    }

    /// 侧车相对路径解析、缺失报错与「无侧车」三态必须稳定（GUI 回放加载链路的硬约束）。
    #[test]
    fn test_load_replay_sidecar_resolves_relative_file() {
        use crate::types::{BotSnapshot, WorldFrameSnapshot};

        let dir = std::env::temp_dir().join(format!(
            "kovaaks_replay_link_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_micros())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建临时目录");

        let mut frames = Vec::new();
        for i in 0..12u32 {
            let mut bots = [BotSnapshot::default(); 16];
            bots[0] = BotSnapshot {
                actor_id: 1,
                pos: [1200.0, 0.0, 90.0],
                vel: [0.0; 3],
                radius: 40.0,
                half_height: 40.0,
                collider_kind: 0,
                health: 100.0,
                max_health: 100.0,
            };
            frames.push(WorldFrameSnapshot {
                timestamp_ms: i as f64 * 2.0,
                cam_pos: [0.0, 0.0, 100.0],
                cam_rot: [0.0, 90.0, 0.0],
                cam_fov: 103.0,
                mouse_dx: 0,
                mouse_dy: 0,
                lmb_pressed: false,
                shots_fired_total: 0,
                shots_hit_total: 0,
                damage_total: 0.0,
                active_bots_count: 1,
                bots,
                ..Default::default()
            });
        }

        let (sidecar_json, _) =
            crate::replay_recorder::build_replay_json(&frames, "ReplayLink", 0, false)
                .expect("应生成侧车 JSON");

        let mut report = AiCoachSessionReport::default();
        report.session_meta.scenario_name = "ReplayLink".to_string();
        report.replay_file = Some("ReplayLink_1.replay.json".to_string());

        let main_path = dir.join("ReplayLink_1.json");
        std::fs::write(&main_path, serde_json::to_string(&report).unwrap()).expect("写主报告");
        std::fs::write(dir.join("ReplayLink_1.replay.json"), &sidecar_json).expect("写侧车");

        let (seq, err) = load_replay_sidecar(&main_path, &report, UiLang::Zh);
        let seq = seq.expect("应加载回放序列");
        assert!(err.is_none(), "{err:?}");
        assert!(seq.is_playable());
        assert_eq!(seq.scenario_name, "ReplayLink");
        assert!(seq.frames.len() >= 2);

        // 侧车被删除 → 明确报错、不 panic
        std::fs::remove_file(dir.join("ReplayLink_1.replay.json")).unwrap();
        let (seq2, err2) = load_replay_sidecar(&main_path, &report, UiLang::Zh);
        assert!(seq2.is_none());
        assert!(err2.is_some(), "侧车缺失应给出可读错误");

        // 主报告没有 replay_file → 正常「无回放」，不报错
        report.replay_file = None;
        let (seq3, err3) = load_replay_sidecar(&main_path, &report, UiLang::Zh);
        assert!(seq3.is_none());
        assert!(err3.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 端到端回归（QA-BUG-003 返工）：生产链路 `app.rs` → `ReplaySequence` 必须把
    /// `.sce` 解析状态显式落到 `map_status`，新版 JSON `[Map Data]` **不得静默降级**。
    #[test]
    fn test_apply_scenario_map_exposes_status_end_to_end() {
        use crate::collector::sce_map_loader::ScenarioMapStatus;
        use crate::types::ReplayMapBox;

        let base = std::env::temp_dir().join(format!(
            "kovaaks_map_status_e2e_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_micros())
                .unwrap_or(0)
        ));
        let game_dir = base.join("FPSAimTrainer");
        let scenarios = game_dir.join("Saved").join("SaveGames").join("Scenarios");
        std::fs::create_dir_all(&scenarios).expect("创建场景目录");
        std::fs::write(
            scenarios.join("E2eJsonMap.sce"),
            "[Header]\nversion 8\n[Map Data]\n{\n  \"materialSets\": [],\n  \"objects\": []\n}\n",
        )
        .expect("写入新版 JSON .sce");
        std::fs::write(
            scenarios.join("E2eLegacyMap.sce"),
            "[Header]\nversion 8\n[Map Data]\nbrush\nvertices\n-200 -200 0\n200 -200 0\n\
             200 200 0\n-200 200 0\nfaces\n",
        )
        .expect("写入旧版 .sce");

        // 新版 JSON：几何为空但必须显式标记 UnsupportedFormat（不得静默降级）
        let mut json_seq = ReplaySequence {
            scenario_name: "E2eJsonMap".to_string(),
            ..Default::default()
        };
        apply_scenario_map_to_sequence(&mut json_seq, Some(&game_dir));
        assert_eq!(
            json_seq.map_status,
            Some(ScenarioMapStatus::UnsupportedFormat),
            "生产链路必须把新版 JSON [Map Data] 显式暴露为 UnsupportedFormat"
        );
        assert!(json_seq.map_boxes.is_empty());
        assert!(
            json_seq.map_is_degraded(),
            "新版 JSON 场景必须被回放页判定为显式降级"
        );

        // 旧版 brush：几何与 Parsed 状态同时落地
        let mut legacy_seq = ReplaySequence {
            scenario_name: "E2eLegacyMap".to_string(),
            ..Default::default()
        };
        apply_scenario_map_to_sequence(&mut legacy_seq, Some(&game_dir));
        assert_eq!(legacy_seq.map_status, Some(ScenarioMapStatus::Parsed));
        assert_eq!(legacy_seq.map_boxes.len(), 1);
        assert!(!legacy_seq.map_is_degraded());

        // 场景文件缺失：必须显式 NotFound，而不是被当成「没有几何」
        let mut missing_seq = ReplaySequence {
            scenario_name: "E2eNoSuchMap".to_string(),
            ..Default::default()
        };
        apply_scenario_map_to_sequence(&mut missing_seq, Some(&game_dir));
        assert_eq!(missing_seq.map_status, Some(ScenarioMapStatus::NotFound));

        // 侧车自带几何时不得被场景探测覆盖
        let mut preset = ReplaySequence {
            scenario_name: "E2eJsonMap".to_string(),
            map_boxes: vec![ReplayMapBox {
                min_cm: [0, 0, 0],
                max_cm: [10, 10, 10],
                surface_kind: 3,
            }],
            ..Default::default()
        };
        apply_scenario_map_to_sequence(&mut preset, Some(&game_dir));
        assert_eq!(
            preset.map_boxes.len(),
            1,
            "侧车自带几何时不得重复探测 / 覆盖"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 新版报告带 `primary_target_aspect` 时，即使场景名命中 `tile`，侧车全 Sphere
    /// 也必须保持实测 Sphere，不能被旧档场景名启发式误升级为 BOX。
    #[test]
    fn test_new_sphere_report_is_not_upgraded_to_box() {
        use crate::types::{replay_collider_kind, BotSnapshot, WorldFrameSnapshot};

        let dir = std::env::temp_dir().join(format!(
            "kovaaks_new_sphere_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_micros())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建临时目录");

        let mut frames = Vec::new();
        for i in 0..24u32 {
            let mut bots = [BotSnapshot::default(); 16];
            bots[0] = BotSnapshot {
                actor_id: 7002,
                pos: [1200.0, 0.0, 90.0],
                vel: [0.0; 3],
                radius: 60.0,
                half_height: 64.0,
                collider_kind: replay_collider_kind::SPHERE,
                health: 1.0,
                max_health: 1.0,
            };
            frames.push(WorldFrameSnapshot {
                timestamp_ms: i as f64 * 2.0,
                cam_pos: [0.0, 0.0, 100.0],
                cam_rot: [0.0, 90.0, 0.0],
                cam_fov: 103.0,
                mouse_dx: 0,
                mouse_dy: 0,
                lmb_pressed: false,
                shots_fired_total: 0,
                shots_hit_total: 0,
                damage_total: 0.0,
                active_bots_count: 1,
                bots,
                ..Default::default()
            });
        }
        let (sidecar_json, _) =
            crate::replay_recorder::build_replay_json(&frames, "Tile Frenzy", 0, false)
                .expect("应生成侧车");
        let main_path = dir.join("Tile_Frenzy_new.json");
        let sidecar_path = dir.join("Tile_Frenzy_new.replay.json");

        let mut report = AiCoachSessionReport::default();
        report.session_meta.scenario_name = "Tile Frenzy".to_string();
        report.accuracy_heatmap.primary_collider_kind = replay_collider_kind::SPHERE;
        report.accuracy_heatmap.primary_target_aspect = 1.0;
        report.replay_file = Some("Tile_Frenzy_new.replay.json".to_string());
        std::fs::write(&main_path, serde_json::to_string(&report).unwrap()).unwrap();
        std::fs::write(&sidecar_path, sidecar_json).unwrap();

        let (seq, err) = load_replay_sidecar(&main_path, &report, UiLang::Zh);
        let seq = seq.expect("新版球体侧车应可加载");
        assert!(err.is_none(), "{err:?}");
        assert_eq!(
            seq.catalog[0].collider_kind,
            replay_collider_kind::SPHERE,
            "新版实测 Sphere 不得被场景名误升级为 BOX"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 旧 `Tile Frenzy` 存档的侧车 catalog 全是 SPHERE(0)，加载时必须按场景名自动升级为 BOX(2)。
    #[test]
    fn test_legacy_tile_frenzy_sidecar_auto_upgrades_to_box() {
        use crate::types::{replay_collider_kind, BotSnapshot, WorldFrameSnapshot};

        let dir = std::env::temp_dir().join(format!(
            "kovaaks_tile_upgrade_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_micros())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建临时目录");

        let mut frames = Vec::new();
        for i in 0..24u32 {
            let mut bots = [BotSnapshot::default(); 16];
            // 旧采集器缺省 collider_kind=0：模拟 2026-11-29 实机 Tile Frenzy 侧车。
            bots[0] = BotSnapshot {
                actor_id: 7001,
                pos: [1200.0, 0.0, 90.0],
                vel: [0.0; 3],
                radius: 100.0,
                half_height: 100.0,
                collider_kind: replay_collider_kind::SPHERE,
                health: 100.0,
                max_health: 100.0,
            };
            frames.push(WorldFrameSnapshot {
                timestamp_ms: i as f64 * 2.0,
                cam_pos: [0.0, 0.0, 100.0],
                cam_rot: [0.0, 90.0, 0.0],
                cam_fov: 103.0,
                mouse_dx: 0,
                mouse_dy: 0,
                lmb_pressed: false,
                shots_fired_total: 0,
                shots_hit_total: 0,
                damage_total: 0.0,
                active_bots_count: 1,
                bots,
                ..Default::default()
            });
        }
        let (sidecar_json, _) =
            crate::replay_recorder::build_replay_json(&frames, "Tile Frenzy", 0, false)
                .expect("应生成侧车");
        let main_path = dir.join("Tile_Frenzy_legacy.json");
        let sidecar_path = dir.join("Tile_Frenzy_legacy.replay.json");

        let mut report = AiCoachSessionReport::default();
        report.session_meta.scenario_name = "Tile Frenzy".to_string();
        report.replay_file = Some("Tile_Frenzy_legacy.replay.json".to_string());
        std::fs::write(&main_path, serde_json::to_string(&report).unwrap()).unwrap();
        std::fs::write(&sidecar_path, sidecar_json).unwrap();

        let (seq, err) = load_replay_sidecar(&main_path, &report, UiLang::Zh);
        let seq = seq.expect("旧侧车应可加载");
        assert!(err.is_none(), "{err:?}");
        assert!(seq.is_playable());
        assert_eq!(seq.catalog.len(), 1);
        assert_eq!(
            seq.catalog[0].collider_kind,
            replay_collider_kind::BOX,
            "Tile Frenzy 旧侧车必须自动升级为 BOX"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_kpi_ribbon_row_splits_responsive() {
        assert_eq!(kpi_ribbon_row_splits(6, 1470.0), &[6]);
        assert_eq!(kpi_ribbon_row_splits(6, 910.0), &[3, 3]);
        assert_eq!(kpi_ribbon_row_splits(6, 510.0), &[2, 2, 2]);

        assert_eq!(kpi_ribbon_row_splits(7, 1470.0), &[7]);
        assert_eq!(kpi_ribbon_row_splits(7, 910.0), &[4, 3]);
        assert_eq!(kpi_ribbon_row_splits(7, 510.0), &[3, 2, 2]);
    }

    #[test]
    fn test_ui_font_scale_apply_updates_zoom_and_persists_settings() {
        let dir = std::env::temp_dir().join("kovaaks_app_font_scale_ui_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        let mut applied = DEFAULT_UI_FONT_SCALE;
        let mut slider_val = DEFAULT_UI_FONT_SCALE;
        let mut settings = AppSettings::default();

        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
                ..Default::default()
            },
            |ctx| {
                let norm = normalize_ui_font_scale(1.25);
                ctx.set_zoom_factor(norm);
                applied = norm;
                slider_val = norm;
                settings.ui_font_scale = norm;
                let _ = save_app_settings(&dir, &settings);

                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        render_mini_pill(ui, &format!("{}%", (applied * 100.0).round() as i32), palette::accent());
                        ui.add(
                            egui::Slider::new(&mut slider_val, MIN_UI_FONT_SCALE..=MAX_UI_FONT_SCALE)
                                .step_by(UI_FONT_SCALE_STEP as f64),
                        );
                    });
                });
            },
        );
        assert!(!out.shapes.is_empty());
        // egui::Context::set_zoom_factor 在下一帧 begin_frame 时生效到 ctx.zoom_factor()
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
                ..Default::default()
            },
            |_| {},
        );
        assert!((ctx.zoom_factor() - 1.25).abs() < 1e-4);
        let reloaded = load_app_settings(&dir);
        assert!((effective_ui_font_scale(&reloaded) - 1.25).abs() < 1e-4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_aggregated_view_exempts_mixed_backfill_from_incomplete_grading_block() {
        let mut r_full = AiCoachSessionReport::default();
        r_full.session_meta.scenario_name = "1wall 6targets small".to_string();
        r_full.session_meta.timestamp_utc = "2026-12-01T10:00:00Z".to_string();
        r_full.session_meta.duration_sec = 60.0;
        r_full.session_meta.integrity_check.perf_file_matched = true;
        r_full.session_meta.integrity_check.official_shots_fired = 100;
        r_full.session_meta.integrity_check.telemetry_shots_fired = 100;
        r_full.session_meta.integrity_check.official_shots_hit = 95;
        r_full.session_meta.integrity_check.telemetry_shots_hit = 95;
        r_full.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();

        let mut r_backfill = AiCoachSessionReport::default();
        r_backfill.session_meta.scenario_name = "1wall 6targets small".to_string();
        r_backfill.session_meta.timestamp_utc = "2026-12-02T10:00:00Z".to_string();
        r_backfill.session_meta.duration_sec = 60.0;
        r_backfill.session_meta.integrity_check.perf_file_matched = true;
        r_backfill.session_meta.integrity_check.official_shots_fired = 105;
        r_backfill.session_meta.integrity_check.telemetry_shots_fired = 0;
        r_backfill.session_meta.integrity_check.official_shots_hit = 98;
        r_backfill.session_meta.integrity_check.telemetry_shots_hit = 0;
        r_backfill.accuracy_heatmap.coordinate_system =
            "backfilled_rawinput_only_no_3d_target_pos".to_string();

        assert!(!is_single_run_incomplete(false, &r_full));
        assert!(is_single_run_incomplete(false, &r_backfill));

        let agg = aggregate_same_scenario_reports(&[r_full, r_backfill], "1wall 6targets small")
            .expect("含回填局的同场景聚合应成功");
        assert!(agg.report.session_meta.integrity_check.incomplete_frames());
        assert!(
            !is_single_run_incomplete(true, &agg.report),
            "聚合视图混入回填局/无perf局导致计数不等时，不得误判单局不完整而屏蔽综合评级"
        );
    }

    #[test]
    fn test_select_history_run_clears_telemetry_and_replay_on_official_switch() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-app-sel-").unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let report_path = sessions_dir.join("demo_session.json");
        let mut rep = AiCoachSessionReport::default();
        rep.session_meta.scenario_name = "1wall 6targets small".to_string();
        rep.session_meta.timestamp_utc = "2026-12-10T10:00:00Z".to_string();
        std::fs::write(&report_path, serde_json::to_string(&rep).unwrap()).unwrap();

        let shared = Arc::new(Mutex::new(AppSharedState::default()));
        let mut app = KovaaksCoachApp::new_with_ctx(
            &egui::Context::default(),
            shared,
            sessions_dir,
        );
        app.select_history_run(RunId::Telemetry(report_path.clone()));
        assert!(app.current_report.is_some());

        // 切换到官方 .perf 局时必须原子清空上一局报告与回放残留
        app.select_history_run(RunId::Official("off_perf_stem".to_string()));
        assert!(app.current_report.is_none());
        assert!(app.current_replay.is_none());
        assert!(app.selected_session_path.is_none());
        assert!(app.compare_report.is_none());
        assert_eq!(
            app.history_shell.selected_run_id,
            Some(RunId::Official("off_perf_stem".to_string()))
        );

        // 再切换到官方 CSV 局后切回本地遥测局
        app.select_history_run(RunId::Official("off_csv_stem".to_string()));
        assert!(app.current_report.is_none());
        app.select_history_run(RunId::Telemetry(report_path));
        assert!(app.current_report.is_some());
    }

    #[test]
    fn test_settings_page_cards_stay_centered_within_760px_column() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-app-settings-").unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let shared = Arc::new(Mutex::new(AppSharedState::default()));
        let ctx = egui::Context::default();
        let mut app = KovaaksCoachApp::new_with_ctx(&ctx, shared, sessions_dir);
        app.settings_section = SettingsSection::All;

        for screen_w in [1360.0_f32, 900.0] {
            let screen = Vec2::new(screen_w, 1800.0);
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen)),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                app.render_settings_page(ctx);
            });

            let mut card_widths: Vec<f32> = Vec::new();
            for sh in &out.shapes {
                if let egui::epaint::Shape::Rect(r) = &sh.shape {
                    // `BG_CARD` 且有一定高度才是真正的设置卡片（排除高光/胶囊等装饰矩形）
                    if r.fill == palette::BG_CARD && r.rect.height() > 40.0 {
                        card_widths.push(r.rect.width());
                        let expect_w = (screen_w - 48.0).min(760.0);
                        assert!(
                            (r.rect.width() - expect_w).abs() <= 1.5,
                            "设置卡片宽度应贴合 760 限宽列: got {} expect {} (screen {screen_w})",
                            r.rect.width(),
                            expect_w
                        );
                        let offset = (r.rect.center().x - screen_w * 0.5).abs();
                        assert!(
                            offset <= 2.0,
                            "设置卡片未居中: 偏移 {offset}px (screen {screen_w})"
                        );
                    }
                }
            }
            assert!(
                card_widths.len() >= 6,
                "全部模式下应渲染出全部设置卡片，实际 {} 张 (screen {screen_w})",
                card_widths.len()
            );
        }
    }

    // ========================================================================
    // 包 B7：生产入口无头回归（`render_primary_nav_rail` + `render_history_page`）
    //
    // 与 `screenshot_gallery` 的拼装假壳不同，这里直接驱动 `update()` 实际调用的
    // 两个方法：左侧一级导航栏与历史记录一级页面，并在每帧结束后按 `update()` 末尾
    // 的同一语义提交页面请求，从而覆盖「真实布局 + 真实交互 + 真实状态迁移」。
    // ========================================================================

    /// 画布中一处命中的文本：`(中心点, 文本包围盒, 该文本所属裁剪矩形)`。
    type TextHit = (Pos2, Rect, Rect);

    fn b7_walk_text(
        shape: &egui::Shape,
        needle: &str,
        exact: bool,
        clip: Rect,
        out: &mut Vec<TextHit>,
    ) {
        match shape {
            egui::Shape::Vec(items) => {
                for item in items {
                    b7_walk_text(item, needle, exact, clip, out);
                }
            }
            egui::Shape::Text(text) => {
                let hay = text.galley.text();
                let hit = if exact {
                    hay == needle
                } else {
                    hay.contains(needle)
                };
                if hit {
                    let rect = text.galley.rect.translate(text.pos.to_vec2());
                    out.push((rect.center(), rect, clip));
                }
            }
            _ => {}
        }
    }

    /// 递归收集 `FullOutput` 中命中 `needle` 的所有文本位置（`exact` 控制全等/包含匹配）。
    fn b7_collect_text(
        shapes: &[egui::epaint::ClippedShape],
        needle: &str,
        exact: bool,
        out: &mut Vec<TextHit>,
    ) {
        for clipped in shapes {
            b7_walk_text(&clipped.shape, needle, exact, clipped.clip_rect, out);
        }
    }

    /// 递归收集所有非透明填充矩形：`(矩形, 填充色)`。
    fn b7_collect_filled_rects(shape: &egui::Shape, out: &mut Vec<(Rect, Color32)>) {
        match shape {
            egui::Shape::Vec(items) => {
                for item in items {
                    b7_collect_filled_rects(item, out);
                }
            }
            egui::Shape::Rect(r)
                if r.fill.a() > 0 && r.rect.width() > 0.0 && r.rect.height() > 0.0 =>
            {
                out.push((r.rect, r.fill));
            }
            _ => {}
        }
    }

    /// 零内容形状判定：egui 对空文本、空网格、空路径会产出 `[[inf, inf] - [NaN, NaN]]`
    /// 的包围盒，它们不参与任何布局，不能当成真实绘制内容。
    fn b7_is_empty_shape(shape: &egui::Shape) -> bool {
        match shape {
            egui::Shape::Vec(items) => items.iter().all(b7_is_empty_shape),
            egui::Shape::Mesh(mesh) => mesh.vertices.is_empty(),
            egui::Shape::Text(text) => {
                // 空字符串文本的 `galley.mesh_bounds` 为 `Rect::NOTHING`，属正常占位。
                text.galley.text().is_empty()
                    || text.galley.mesh_bounds == Rect::NOTHING
                    || text.galley.mesh_bounds.width() <= 0.0
            }
            egui::Shape::Path(path) => path.points.len() < 2,
            egui::Shape::Noop => true,
            _ => false,
        }
    }

    /// 写一局最小可渲染的合成遥测报告；`with_replay` 为真时同时落盘可播放的回放侧车。
    fn b7_write_session(dir: &Path, scenario: &str, accuracy: f32, with_replay: bool) -> PathBuf {
        let mut report = AiCoachSessionReport::default();
        report.session_meta.scenario_name = scenario.to_string();
        report.session_meta.timestamp_utc = "2026-12-10T10:00:00Z".to_string();
        report.session_meta.duration_sec = 60.0;
        report.session_meta.integrity_check.perf_file_matched = true;
        report.session_meta.integrity_check.official_shots_fired = 100;
        report.session_meta.integrity_check.telemetry_shots_fired = 100;
        report.session_meta.integrity_check.official_shots_hit = 82;
        report.session_meta.integrity_check.telemetry_shots_hit = 82;
        report.overall_summary.accuracy_pct = accuracy;
        report.overall_summary.kills_total = 30;
        report.overall_summary.avg_ttk_ms = 400.0;
        report.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();

        let file_name = format!("{}_b7.json", scenario.replace(' ', "_"));
        let main_path = dir.join(&file_name);
        if with_replay {
            use crate::types::{BotSnapshot, WorldFrameSnapshot};
            let mut frames = Vec::new();
            for i in 0..24u32 {
                let mut bots = [BotSnapshot::default(); 16];
                bots[0] = BotSnapshot {
                    actor_id: 1,
                    pos: [1200.0, 0.0, 90.0],
                    vel: [0.0; 3],
                    radius: 40.0,
                    half_height: 40.0,
                    collider_kind: 0,
                    health: 100.0,
                    max_health: 100.0,
                };
                frames.push(WorldFrameSnapshot {
                    timestamp_ms: i as f64 * 16.0,
                    cam_pos: [0.0, 0.0, 100.0],
                    cam_rot: [0.0, 90.0, 0.0],
                    cam_fov: 103.0,
                    lmb_pressed: i % 4 == 0,
                    shots_fired_total: i / 4,
                    active_bots_count: 1,
                    bots,
                    ..Default::default()
                });
            }
            let (sidecar_json, _) =
                crate::replay_recorder::build_replay_json(&frames, scenario, 0, false)
                    .expect("应生成回放侧车 JSON");
            let sidecar_name = format!("{file_name}.replay.json");
            std::fs::write(dir.join(&sidecar_name), sidecar_json).expect("写回放侧车");
            report.replay_file = Some(format!(
                "{}.replay.json",
                main_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
            ));
        }
        std::fs::write(&main_path, serde_json::to_string(&report).unwrap()).expect("写主报告");
        main_path
    }

    /// 构造一行历史列表数据（与 `history_shell` 单测同一口径，能力矩阵走生产 `compute_capabilities`）。
    fn b7_mk_row(id: RunId, scenario_name: &str, epoch_ms: u64, score: f32) -> HistoryRunRow {
        use crate::gui::official_history::{compute_capabilities, DisplaySourceBadge, RunEvidence};
        let badge = match &id {
            RunId::Telemetry(_) => DisplaySourceBadge::Complete,
            RunId::Official(stem) => {
                if stem.ends_with("csv") {
                    DisplaySourceBadge::OfficialCsv
                } else {
                    DisplaySourceBadge::OfficialPerf
                }
            }
        };
        let evidence = RunEvidence {
            telemetry_path: match &id {
                RunId::Telemetry(path) => Some(path.clone()),
                _ => None,
            },
            perf_path: match &id {
                RunId::Official(_) if badge == DisplaySourceBadge::OfficialPerf => {
                    Some(PathBuf::from("off.perf"))
                }
                _ => None,
            },
            csv_path: match &id {
                RunId::Official(_) if badge == DisplaySourceBadge::OfficialCsv => {
                    Some(PathBuf::from("off.csv"))
                }
                _ => None,
            },
            has_replay_sidecar: matches!(&id, RunId::Telemetry(_)),
        };
        HistoryRunRow {
            id,
            scenario_name: scenario_name.to_string(),
            scenario_key: normalize_scenario_key(scenario_name),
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

    /// 生产入口无头壳：真实的 `egui::Context` + 真实的 `KovaaksCoachApp`。
    struct B7Harness {
        ctx: egui::Context,
        app: Box<KovaaksCoachApp>,
        /// 逻辑屏幕尺寸（物理像素 ÷ 字体缩放），与生产 `RawInput::screen_rect` 口径一致。
        screen: Vec2,
    }

    impl B7Harness {
        fn new(
            sessions_dir: PathBuf,
            screen_px: Vec2,
            zoom: f32,
            lang: UiLang,
            nav_collapsed: bool,
        ) -> Self {
            let ctx = egui::Context::default();
            let shared = Arc::new(Mutex::new(AppSharedState::default()));
            let mut app = KovaaksCoachApp::new_with_ctx(&ctx, shared, sessions_dir);
            // 官方历史扫描线程一律不消费，避免测试期间读到本机真实官方记录。
            app.official_history.clear();
            app.settings.include_official_history = false;
            app.lang = lang;
            app.nav_collapsed = nav_collapsed;
            // `new_with_ctx` 会按设置把 zoom 重置回 1.0，缩放必须在建壳之后再设置。
            ctx.set_zoom_factor(zoom);
            let mut harness = Self {
                ctx,
                app: Box::new(app),
                screen: Vec2::new(screen_px.x / zoom, screen_px.y / zoom),
            };
            // egui 的缩放切换帧会用「上一帧 screen_rect × 比例」覆盖首帧输入，
            // 先空跑一帧把该帧消耗掉，后续帧才是真实窗口尺寸。
            harness.frame(Vec::new());
            harness
        }

        /// 切换字体缩放后必须先过一帧，避免 egui 缩放切换帧把 screen_rect 放大。
        fn set_zoom(&mut self, zoom: f32, screen_px: Vec2) {
            self.ctx.set_zoom_factor(zoom);
            self.screen = Vec2::new(screen_px.x / zoom, screen_px.y / zoom);
            self.frame(Vec::new());
        }

        /// 渲染一帧生产链路：左侧一级导航栏 → 历史记录一级页面 → 提交页面请求。
        fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
            let ctx = self.ctx.clone();
            let app = &mut self.app;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                app.render_primary_nav_rail(ctx, &CollectorStatus::WaitingForGame, 0, 0);
                let mut requested_tab: Option<ActiveTabId> = None;
                let mut requested_session: Option<PathBuf> = None;
                let mut requested_rating_page = false;
                app.render_history_page(
                    ctx,
                    &mut requested_tab,
                    &mut requested_session,
                    &mut requested_rating_page,
                );
                // 与 `update()` 末尾完全一致：页面请求在绘制结束后统一原子提交。
                if let Some(tab) = requested_tab {
                    app.active_tab = tab;
                }
                if let Some(path) = requested_session {
                    app.select_history_run(RunId::Telemetry(path));
                }
                if requested_rating_page {
                    app.active_page = PrimaryNavPage::Rating;
                }
            })
        }

        fn texts(&mut self, needle: &str) -> Vec<TextHit> {
            self.find_texts(needle, false)
        }

        fn find_texts(&mut self, needle: &str, exact: bool) -> Vec<TextHit> {
            let out = self.frame(Vec::new());
            let mut hits = Vec::new();
            b7_collect_text(&out.shapes, needle, exact, &mut hits);
            hits
        }

        fn text_present(&mut self, needle: &str) -> bool {
            !self.texts(needle).is_empty()
        }

        /// 生产点击：先聚焦定位唯一文本，再发指针按下与释放两帧，走 egui 真实命中测试。
        fn click_text(&mut self, needle: &str) -> Pos2 {
            self.click_text_where(needle, false, |_| true, "")
        }

        /// 全等文本点击：避免「回放」被抽屉能力说明里的「3D 回放」等长文本抢先命中。
        fn click_text_exact(&mut self, needle: &str) -> Pos2 {
            self.click_text_where(needle, true, |_| true, "")
        }

        /// 按「全等文本 + 区域约束」定位并点击：用于抽屉列表里的行分数
        /// （同一分数也会出现在抽屉顶部 KPI 的 PB 大数字里，必须按位置区分）。
        fn click_row_score(&mut self, needle: &str) -> Pos2 {
            let min_x = self.screen.x - 380.0;
            let min_y = 160.0;
            self.click_text_where(
                needle,
                true,
                |r| r.center().x >= min_x && r.center().y >= min_y,
                &format!("(x >= {min_x}, y >= {min_y})"),
            )
        }

        fn click_text_where(
            &mut self,
            needle: &str,
            exact: bool,
            keep: impl Fn(&Rect) -> bool,
            region_tag: &str,
        ) -> Pos2 {
            let mut hits = self.find_texts(needle, exact);
            hits.retain(|(_, rect, _)| keep(rect));
            assert_eq!(
                hits.len(),
                1,
                "文本「{needle}」{region_tag} 应唯一命中 1 处，实际 {} 处：{:?}",
                hits.len(),
                hits.iter().map(|(c, r, _)| (*c, *r)).collect::<Vec<_>>()
            );
            let (center, _, clip) = hits[0];
            assert!(
                clip.contains(center),
                "文本「{needle}」被裁剪到可视区外，无法点击：center={center:?} clip={clip:?}"
            );
            self.frame(vec![egui::Event::PointerMoved(center)]);
            self.frame(vec![egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            }]);
            self.frame(vec![egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }]);
            center
        }
    }

    /// 组装一份同时含「完整遥测 / 官方 .perf / 官方 CSV / 另一局完整遥测」的历史列表。
    fn b7_seed_history(app: &mut KovaaksCoachApp, first: &Path, second: &Path) {
        app.history_rows = vec![
            b7_mk_row(RunId::Telemetry(first.to_path_buf()), "Pasu", 4_000, 524.0),
            b7_mk_row(
                RunId::Official("pasu_off_perf".to_string()),
                "Pasu",
                3_000,
                262.0,
            ),
            b7_mk_row(
                RunId::Official("pasu_off_csv".to_string()),
                "Pasu",
                2_000,
                393.0,
            ),
            b7_mk_row(RunId::Telemetry(second.to_path_buf()), "Pasu", 1_000, 131.0),
        ];
        app.history_shell.active_scenario_key = Some(normalize_scenario_key("Pasu"));
        app.history_shell.selected_run_id = Some(RunId::Telemetry(first.to_path_buf()));
        app.active_page = PrimaryNavPage::History;
        app.active_tab = ActiveTabId::Heatmap;
        app.time_scope = ScenarioTimeScope::CurrentRun;
        app.select_history_run(RunId::Telemetry(first.to_path_buf()));
    }

    #[test]
    fn test_history_page_headless_window_zoom_nav_lang_matrix() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-b7-matrix-").unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let first = b7_write_session(&sessions_dir, "Pasu", 82.0, true);
        let second = b7_write_session(&sessions_dir, "Pasu 2", 80.0, false);

        let mut harness = B7Harness::new(
            sessions_dir.clone(),
            Vec2::new(1360.0, 840.0),
            1.0,
            UiLang::Zh,
            false,
        );
        b7_seed_history(&mut harness.app, &first, &second);

        // 生产 `should_dock_right_drawer` 阈值：中央可用逻辑宽度 >= 680pt 才常驻右栏。
        let combos = [
            (Vec2::new(1360.0, 840.0), 1.0),
            (Vec2::new(900.0, 760.0), 1.0),
            (Vec2::new(1360.0, 840.0), 1.35),
            (Vec2::new(900.0, 760.0), 1.35),
        ];

        for &(screen_px, zoom) in &combos {
            for &nav_collapsed in &[false, true] {
                for &lang in &[UiLang::Zh, UiLang::En] {
                    harness.app.lang = lang;
                    harness.app.nav_collapsed = nav_collapsed;
                    harness.set_zoom(zoom, screen_px);

                    let out = harness.frame(Vec::new());
                    let tag = format!(
                        "{}×{} zoom={zoom} nav_collapsed={nav_collapsed} lang={lang:?}",
                        screen_px.x, screen_px.y
                    );
                    // 0) 无头壳的屏幕尺寸必须与真实窗口一致，否则后面的几何断言都会失真。
                    let runtime_screen = harness.ctx.input(|i| i.screen_rect());
                    assert!(
                        (runtime_screen.width() - harness.screen.x).abs() <= 1.0
                            && (runtime_screen.height() - harness.screen.y).abs() <= 1.0,
                        "[{tag}] egui 实际 screen_rect 与注入窗口不符: {runtime_screen:?} vs {:?}",
                        harness.screen
                    );

                    // 1) 几何健全性：不允许出现 NaN 矩形，也不允许**可见内容**横向溢出窗口。
                    // 以「形状包围盒 ∩ 所属裁剪矩形」作为可见范围：滚动区/截断标签被裁掉的部分不算溢出。
                    for clipped in &out.shapes {
                        let rect = clipped.shape.visual_bounding_rect();
                        // 空 `Shape::Vec` / 空网格 / 空文本会返回 `Rect::NOTHING`，属正常占位，跳过。
                        if rect == Rect::NOTHING {
                            continue;
                        }
                        if !rect.min.x.is_finite() || !rect.max.x.is_finite() {
                            assert!(
                                b7_is_empty_shape(&clipped.shape),
                                "[{tag}] 非空形状出现 NaN/inf 包围盒: {rect:?}"
                            );
                            continue;
                        }
                        let visible = rect.intersect(clipped.clip_rect);
                        if !visible.is_positive() {
                            continue;
                        }
                        assert!(
                            visible.max.x <= harness.screen.x + 2.0,
                            "[{tag}] 可见内容横向溢出窗口右边界: max_x={} screen={}",
                            visible.max.x,
                            harness.screen.x
                        );
                        assert!(
                            visible.min.x >= -2.0,
                            "[{tag}] 可见内容横向溢出窗口左边界: min_x={}",
                            visible.min.x
                        );
                    }

                    // 2) 右侧抽屉常驻/折叠必须与生产阈值一致。
                    // 用抽屉内独有的「全部最近（时间流）」分段芯片判定，避免与窄窗顶部「记录列表/Runs」按钮撞名。
                    let nav_width = if nav_collapsed {
                        crate::gui::nav_icons::NAV_WIDTH_COLLAPSED
                    } else {
                        crate::gui::nav_icons::NAV_WIDTH_EXPANDED
                    };
                    let central = harness.screen.x - nav_width;
                    let docked = should_dock_right_drawer(central);
                    let drawer_marker = if lang == UiLang::Zh {
                        "全部最近（时间流）"
                    } else {
                        "All Recent"
                    };
                    assert_eq!(
                        harness.text_present(drawer_marker),
                        docked,
                        "[{tag}] 右侧抽屉常驻状态与阈值不符（central={central}）"
                    );

                    // 3) 折叠态隐藏文字标签、展开态显示，且图标位始终存在。
                    let nav_label = if lang == UiLang::Zh {
                        "灵敏度教练"
                    } else {
                        "Sens Coach"
                    };
                    assert_eq!(
                        harness.text_present(nav_label),
                        !nav_collapsed,
                        "[{tag}] 折叠/展开左侧导航的文字标签状态错误"
                    );

                    // 4) 中英文实时切换：顶部趋势口径开关按语言渲染（始终位于页面顶部，不受滚动裁剪影响）。
                    let trend_toggle = if lang == UiLang::Zh {
                        "趋势含官方历史"
                    } else {
                        "Trend: All Sources"
                    };
                    assert!(
                        harness.text_present(trend_toggle),
                        "[{tag}] 未渲染出对应语言的活动文案「{trend_toggle}」"
                    );
                    let other_lang_toggle = if lang == UiLang::Zh {
                        "Trend: All Sources"
                    } else {
                        "趋势含官方历史"
                    };
                    assert!(
                        !harness.text_present(other_lang_toggle),
                        "[{tag}] 界面上残留了另一语言的文案「{other_lang_toggle}」"
                    );

                    // 5) 项目名唯一入口：中央栏（左侧导航以右、右侧抽屉以左）内，
                    // 活动项目名只允许由顶部触发器渲染一次，局头与官方摘要卡不得再画。
                    let central_right = if docked {
                        harness.screen.x - 360.0
                    } else {
                        harness.screen.x
                    };
                    let name_hits = harness
                        .find_texts("Pasu", true)
                        .into_iter()
                        .filter(|(_, rect, clip)| {
                            rect.intersect(*clip).is_positive()
                                && rect.center().x > nav_width
                                && rect.center().x < central_right
                        })
                        .count();
                    assert_eq!(
                        name_hits, 1,
                        "[{tag}] 中央栏项目名应只出现 1 次（顶部触发器），实际 {name_hits} 次"
                    );
                }
            }
        }
    }

    #[test]
    fn test_dir_switch_and_delete_all_reconcile_history_scenario_title() {
        let root_a = crate::temp_util::StagingTempDir::with_prefix("kw-recon-a-").unwrap();
        let root_b = crate::temp_util::StagingTempDir::with_prefix("kw-recon-b-").unwrap();
        let root_c = crate::temp_util::StagingTempDir::with_prefix("kw-recon-c-").unwrap();
        let sessions_a = root_a.path().join("sessions");
        let sessions_b = root_b.path().join("sessions");
        std::fs::create_dir_all(&sessions_a).unwrap();
        std::fs::create_dir_all(&sessions_b).unwrap();
        b7_write_session(&sessions_a, "AlphaScenario", 80.0, false);
        let beta = b7_write_session(&sessions_b, "BetaScenario", 85.0, false);

        let mut harness = B7Harness::new(
            sessions_a,
            Vec2::new(1360.0, 840.0),
            1.0,
            UiLang::Zh,
            false,
        );
        assert_eq!(
            harness.app.history_shell.active_scenario_key,
            Some(normalize_scenario_key("AlphaScenario"))
        );
        assert!(harness.text_present("AlphaScenario"));

        // 切到只含另一项目的目录：标题键、报告、选中局必须同属新项目。
        harness
            .app
            .apply_new_data_save_dir(root_b.path().to_path_buf(), false);
        assert_eq!(
            harness.app.history_shell.active_scenario_key,
            Some(normalize_scenario_key("BetaScenario")),
            "切目录后项目键不得滞留旧项目"
        );
        assert_eq!(
            harness
                .app
                .current_report
                .as_ref()
                .map(|r| r.session_meta.scenario_name.as_str()),
            Some("BetaScenario")
        );
        assert_eq!(
            harness.app.history_shell.selected_run_id,
            Some(RunId::Telemetry(beta))
        );
        assert!(harness.text_present("BetaScenario"));
        assert!(!harness.text_present("AlphaScenario"));

        // 切到空目录：选中/项目键/报告全部清零，标题回落占位。
        harness
            .app
            .apply_new_data_save_dir(root_c.path().to_path_buf(), false);
        assert!(harness.app.history_rows.is_empty());
        assert!(harness.app.history_shell.active_scenario_key.is_none());
        assert!(harness.app.history_shell.selected_run_id.is_none());
        assert!(harness.app.current_report.is_none());
        assert!(harness.text_present("选择练习项目"));
        assert!(!harness.text_present("BetaScenario"));
    }

    #[test]
    fn test_history_page_click_path_clears_telemetry_on_official_switch() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-b7-click-").unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let first = b7_write_session(&sessions_dir, "Pasu", 82.0, true);
        let second = b7_write_session(&sessions_dir, "Pasu 2", 80.0, false);

        let mut harness = B7Harness::new(
            sessions_dir,
            Vec2::new(1360.0, 840.0),
            1.0,
            UiLang::Zh,
            false,
        );
        b7_seed_history(&mut harness.app, &first, &second);
        assert!(harness.app.current_report.is_some());
        assert!(
            harness.app.current_replay.is_some(),
            "带侧车的完整局应加载出回放序列"
        );

        // ① 真实点击官方 .perf 局：遥测报告与回放必须当场清零。
        harness.click_row_score("262.0");
        assert_eq!(
            harness.app.history_shell.selected_run_id,
            Some(RunId::Official("pasu_off_perf".to_string())),
            "点击官方 .perf 行后未原子切到该局"
        );
        assert!(
            harness.app.current_report.is_none(),
            "切到官方 .perf 局后 current_report 必须立即清零"
        );
        assert!(
            harness.app.current_replay.is_none(),
            "切到官方 .perf 局后 current_replay 必须立即清零"
        );
        assert!(harness.app.selected_session_path.is_none());

        // ② 再点官方 CSV 局：仍不得残留任何遥测状态。
        harness.click_row_score("393.0");
        assert_eq!(
            harness.app.history_shell.selected_run_id,
            Some(RunId::Official("pasu_off_csv".to_string()))
        );
        assert!(harness.app.current_report.is_none());
        assert!(harness.app.current_replay.is_none());

        // ③ 点回完整遥测局：报告与回放必须恢复。
        harness.click_row_score("524.0");
        assert_eq!(
            harness.app.history_shell.selected_run_id,
            Some(RunId::Telemetry(first.clone()))
        );
        assert!(harness.app.current_report.is_some());
        assert!(harness.app.current_replay.is_some());
        assert_eq!(
            harness.app.selected_session_path.as_deref(),
            Some(first.as_path())
        );
    }

    #[test]
    fn test_official_run_muted_tab_click_opens_degradation_card() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-b7-degrade-").unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let first = b7_write_session(&sessions_dir, "Pasu", 82.0, true);
        let second = b7_write_session(&sessions_dir, "Pasu 2", 80.0, false);

        let mut harness = B7Harness::new(
            sessions_dir,
            Vec2::new(1360.0, 840.0),
            1.0,
            UiLang::Zh,
            false,
        );
        b7_seed_history(&mut harness.app, &first, &second);

        // 先进入官方 .perf 局。
        harness.click_row_score("262.0");
        assert!(matches!(
            harness.app.history_shell.selected_run_id,
            Some(RunId::Official(_))
        ));
        assert!(harness.app.history_shell.official_degraded_tab.is_none());

        // 置灰页签严禁 `add_enabled(false)`：必须保持可点击并打开诚实降级说明。
        harness.click_text_exact("回放");
        assert_eq!(
            harness.app.history_shell.official_degraded_tab,
            Some(ActiveTabId::Replay),
            "点击置灰「回放」页签必须落到降级说明卡，而不是切换真实 Tab"
        );
        assert_eq!(harness.app.active_tab, ActiveTabId::Heatmap);
        assert!(
            harness.text_present("该页签在官方记录下不可用"),
            "降级说明卡未渲染"
        );
        assert!(
            harness.text_present("返回局内曲线"),
            "降级说明卡应提供「返回局内曲线」（该官方局具备逐秒曲线能力位）"
        );
        assert!(
            harness.text_present("跳到本项目最近完整局"),
            "同项目存在完整采集局时应提供跳入口"
        );

        // 再点「返回局内曲线」：回到局内曲线/摘要视图。
        harness.click_text("返回局内曲线");
        assert!(harness.app.history_shell.official_degraded_tab.is_none());
        assert!(
            !harness.text_present("该页签在官方记录下不可用"),
            "返回曲线后不应残留降级说明卡"
        );
    }

    /// 保留每个填充矩形所属的裁剪区，避免把屏外画布算作可见内容。
    fn b7_filled_rects(out: &egui::FullOutput) -> impl Iterator<Item = (Rect, Color32, Rect)> + '_ {
        out.shapes.iter().flat_map(|clipped| {
            let mut rects = Vec::new();
            b7_collect_filled_rects(&clipped.shape, &mut rects);
            rects
                .into_iter()
                .map(move |(rect, color)| (rect, color, clipped.clip_rect))
        })
    }

    fn b7_visible_text(out: &egui::FullOutput, label: &str) -> Option<Rect> {
        let mut hits = Vec::new();
        b7_collect_text(&out.shapes, label, true, &mut hits);
        hits.into_iter()
            .map(|(_, rect, clip)| rect.intersect(clip))
            .filter(|r| r.is_positive() && r.left() > crate::gui::nav_icons::NAV_WIDTH_EXPANDED)
            .min_by(|a, b| a.left().total_cmp(&b.left()))
    }

    fn b7_scroll_upper_half(harness: &mut B7Harness) -> egui::FullOutput {
        let screen = harness.screen;
        harness.frame(vec![
            egui::Event::PointerMoved(Pos2::new(screen.x * 0.45, screen.y * 0.35)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -160.0),
                modifiers: egui::Modifiers::default(),
            },
        ])
    }

    #[test]
    fn test_history_page_upper_half_scrolls_under_large_font() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-b7-scroll-").unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let first = b7_write_session(&sessions_dir, "Pasu", 82.0, true);
        let second = b7_write_session(&sessions_dir, "Pasu 2", 80.0, false);

        // 趋势标题较早滚出裁剪区，用仍可见的趋势画布下沿测量位移。
        let trend_bottom = |out: &egui::FullOutput| {
            b7_filled_rects(out)
                .find(|(r, color, _)| {
                    *color == palette::BG_CANVAS && (r.height() - 176.0).abs() < 1.0
                })
                .map(|(r, _, clip)| r.intersect(clip))
                .filter(|r| r.is_positive())
                .map(|r| r.bottom())
        };
        // 热力球画布为正方形，趋势图与抽屉中的条带不会命中。
        let heatmap_height = |out: &egui::FullOutput| {
            b7_filled_rects(out)
                .filter(|(r, color, _)| {
                    *color == palette::BG_CANVAS
                        && r.width() >= 240.0
                        && (r.width() - r.height()).abs() < 1.0
                })
                .map(|(r, _, clip)| r.intersect(clip))
                .filter(|r| r.is_positive())
                .map(|r| r.height())
                .fold(0.0, f32::max)
        };
        for (size, zoom) in [
            (Vec2::new(1360.0, 840.0), 1.25),
            (Vec2::new(1360.0, 840.0), 1.35),
            (Vec2::new(900.0, 760.0), 1.35),
        ] {
            let mut harness = B7Harness::new(sessions_dir.clone(), size, zoom, UiLang::Zh, false);
            b7_seed_history(&mut harness.app, &first, &second);
            let before = harness.frame(Vec::new());
            let trigger = b7_visible_text(&before, "Pasu").expect("顶部应显示项目触发器");
            let trend = b7_visible_text(&before, "同项目近期趋势").expect("首屏应显示趋势标题");
            let initial_bottom = trend_bottom(&before).expect("首屏应显示趋势画布");
            assert!(trigger.top() < 60.0 && trigger.bottom() < trend.top());
            assert!(heatmap_height(&before) < 100.0);

            let mut moved_up = false;
            let mut best = 0.0_f32;
            for _ in 0..24 {
                let out = b7_scroll_upper_half(&mut harness);
                moved_up |= trend_bottom(&out).is_some_and(|y| initial_bottom - y > 60.0);
                best = best.max(heatmap_height(&out));
                if best >= 250.0 {
                    let pinned = b7_visible_text(&out, "Pasu").expect("滚动后项目触发器应吸顶");
                    assert!((pinned.top() - trigger.top()).abs() < 1.0);
                    assert!(b7_visible_text(&out, "同项目近期趋势").is_none());
                    break;
                }
            }
            assert!(moved_up, "{size:?} × {zoom} 趋势画布未明显上移");
            assert!(
                best >= 250.0,
                "{size:?} × {zoom} 上半区滚动后热力图仅露出 {best} 点"
            );
        }
    }

    #[test]
    fn test_history_official_run_scrolls_from_upper_half_under_large_font() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-b7-off-scroll-").unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let first = b7_write_session(&sessions_dir, "Pasu", 82.0, true);
        let second = b7_write_session(&sessions_dir, "Pasu 2", 80.0, false);
        let mut harness = B7Harness::new(
            sessions_dir,
            Vec2::new(1360.0, 840.0),
            1.35,
            UiLang::Zh,
            false,
        );
        b7_seed_history(&mut harness.app, &first, &second);

        // 合成项目头与带时间戳的开火、命中事件，确保走真实曲线分支而非缺文件提示。
        let path = dir.path().join("pasu_off_perf.perf");
        let mut blob = b"\x0a\x0d\x0a\x04Pasu\x2a\x05\x0d".to_vec();
        blob.extend_from_slice(&60.0_f32.to_le_bytes());
        for t in [0.5_f32, 10.5] {
            blob.extend_from_slice(b"\x12\x0d\x0d");
            blob.extend_from_slice(&t.to_le_bytes());
            blob.extend_from_slice(b"\x12\x02\x08\x02\x1a\x02\x08\x01");
        }
        std::fs::write(&path, blob).unwrap();
        harness.app.history_rows[1].evidence.perf_path = Some(path);
        harness.click_row_score("262.0");
        assert_eq!(
            harness.app.history_shell.selected_run_id,
            Some(RunId::Official("pasu_off_perf".into()))
        );

        // 局内曲线高 188 点，排除上方高 176 点的趋势图。
        let curve_height = |out: &egui::FullOutput| {
            b7_filled_rects(out)
                .find(|(r, color, _)| {
                    *color == palette::BG_CANVAS && (r.height() - 188.0).abs() < 1.0
                })
                .map_or(0.0, |(r, _, clip)| r.intersect(clip).height().max(0.0))
        };
        let before = harness.frame(Vec::new());
        let trend = b7_visible_text(&before, "同项目近期趋势").expect("官方局应显示趋势");
        let badge = b7_visible_text(&before, "官方 .perf 记录").expect("首屏应显示官方摘要头");
        assert!(trend.bottom() < badge.top());
        assert!(curve_height(&before) < 100.0);
        let mut out = before;
        for _ in 0..12 {
            out = b7_scroll_upper_half(&mut harness);
        }
        assert!(b7_visible_text(&out, "同项目近期趋势").is_none());
        assert!(
            b7_visible_text(&out, "官方 .perf 记录").is_none(),
            "官方摘要头应滚出视口"
        );
        assert!(curve_height(&out) >= 180.0, "局内曲线应进入可见区");
    }

    #[test]
    fn test_replay_viewport_usable_in_narrow_window_with_large_font() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-b7-replay-").unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let first = b7_write_session(&sessions_dir, "Pasu", 82.0, true);
        let second = b7_write_session(&sessions_dir, "Pasu 2", 80.0, false);

        // 窄窗 + 1.35x 字体缩放：900×760 物理像素 → 666×563 逻辑点。
        let mut harness = B7Harness::new(
            sessions_dir,
            Vec2::new(900.0, 760.0),
            1.35,
            UiLang::Zh,
            false,
        );
        b7_seed_history(&mut harness.app, &first, &second);

        // 真实切到回放页（Tab 点击链已由历史页壳层单测与 B3 覆盖，这里聚焦回放视口几何）。
        harness.app.active_tab = ActiveTabId::Replay;
        assert_eq!(
            harness.app.active_tab,
            ActiveTabId::Replay,
            "点击 Tab 栏「回放」应切到回放页"
        );

        // 页签随正文滚动，窄窗首屏可能还看不到它；在页签可见的同一帧检查画布位置。
        let mut out = harness.frame(Vec::new());
        let screen = harness.screen;
        for _ in 0..12 {
            if b7_visible_text(&out, "回放").is_some() {
                break;
            }
            out = b7_scroll_upper_half(&mut harness);
        }
        let tab_bottom = b7_visible_text(&out, "回放")
            .expect("窄窗大字体下应能滚动到回放页签")
            .bottom();

        let canvas_of = |out: &egui::FullOutput| {
            b7_filled_rects(out)
                .filter(|(r, color, _)| {
                    // 排除趋势卡片背景、整页背景与页签窄条。
                    *color != palette::BG_CARD
                        && r.width() >= screen.x * 0.5
                        && r.width() <= screen.x + 1.0
                        && r.height() >= 200.0
                        && r.height() <= screen.y * 0.85
                })
                .max_by(|a, b| {
                    (a.0.width() * a.0.height()).total_cmp(&(b.0.width() * b.0.height()))
                })
                .map(|(r, _, clip)| (r, clip))
        };

        let (canvas, _) = canvas_of(&out).expect("窄窗大字体下应渲染出回放画布");
        assert!(
            canvas.top() >= tab_bottom - 0.5,
            "回放画布与 Tab 栏重叠: canvas_top={} tab_bottom={tab_bottom}",
            canvas.top()
        );
        assert!(
            canvas.width() >= screen.x - crate::gui::nav_icons::NAV_WIDTH_EXPANDED - 60.0,
            "回放画布宽度未铺满中央区域: {} (screen {})",
            canvas.width(),
            screen.x
        );
        assert!(
            canvas.height() >= 250.0,
            "回放画布高度过小: {}",
            canvas.height()
        );

        // 页面是纵向滚动容器：把画布滚动到首屏内，验证「高度/宽度可用且完整可见」。
        let mut visible_canvas = None;
        for _ in 0..120 {
            let out = harness.frame(vec![
                egui::Event::PointerMoved(Pos2::new(screen.x * 0.5, screen.y - 12.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, -160.0),
                    modifiers: egui::Modifiers::default(),
                },
            ]);
            if let Some((rect, clip_rect)) = canvas_of(&out) {
                let visible = rect.intersect(clip_rect);
                if rect.top() >= 0.0 && rect.bottom() <= screen.y + 1.0 && visible.height() >= 250.0
                {
                    visible_canvas = Some(visible);
                    break;
                }
            }
        }
        let visible = visible_canvas.expect("滚动后回放画布应完整进入窗口可视区");
        assert!(
            visible.width() >= screen.x - crate::gui::nav_icons::NAV_WIDTH_EXPANDED - 60.0
                && visible.height() >= 250.0,
            "滚动到位后的回放视口尺寸不可用: {visible:?} (screen {screen:?})"
        );
    }

    #[test]
    fn test_auto_export_while_viewing_official_switches_atomically_to_telemetry() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-p01-").unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let exported = b7_write_session(&sessions_dir, "1wall 6targets small", 91.5, false);

        let mut harness = B7Harness::new(
            sessions_dir,
            Vec2::new(1360.0, 840.0),
            1.0,
            UiLang::Zh,
            false,
        );
        harness
            .app
            .select_history_run(RunId::Official("off_perf_1".into()));
        assert!(harness.app.current_report.is_none());

        harness.app.check_auto_exported_session(Some(exported.clone()));
        assert_eq!(
            harness.app.history_shell.selected_run_id,
            Some(RunId::Telemetry(exported.clone()))
        );
        assert!(harness.app.current_report.is_some());
        assert_eq!(
            harness.app.selected_session_path.as_deref(),
            Some(exported.as_path())
        );
    }

    #[test]
    fn test_merged_telemetry_with_perf_exposes_and_renders_in_run_curve() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-p02-").unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let p = b7_write_session(&sessions_dir, "Pasu", 84.0, true);

        let perf_path = dir.path().join("demo.perf");
        let mut header = Vec::new();
        header.push((1 << 3) | 2);
        let scen = b"Pasu";
        header.push(scen.len() as u8);
        header.extend_from_slice(scen);
        let mut blob = Vec::new();
        blob.push((1 << 3) | 2);
        blob.push(header.len() as u8);
        blob.extend_from_slice(&header);
        std::fs::write(&perf_path, &blob).unwrap();

        let mut harness = B7Harness::new(
            sessions_dir,
            Vec2::new(1360.0, 840.0),
            1.0,
            UiLang::Zh,
            false,
        );
        let mut row = b7_mk_row(RunId::Telemetry(p.clone()), "Pasu", 1_765_400_000_000, 105.0);
        row.evidence.perf_path = Some(perf_path);
        row.capabilities =
            crate::gui::official_history::compute_capabilities(row.badge, &row.evidence);
        harness.app.history_rows = vec![row];
        harness.app.select_history_run(RunId::Telemetry(p));

        let _ = harness.frame(vec![]);
        assert!(harness.text_present("查看局内 .perf 曲线"));
        harness.click_text("查看局内 .perf 曲线");
        let _ = harness.frame(vec![]);
        assert!(harness.app.history_shell.show_telemetry_perf_curve);
        assert!(harness.text_present("返回 7-Tab 遥测"));
    }

    #[test]
    fn test_narrow_drawer_overlay_opens_and_closes_without_crushing_canvas() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-p15-").unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let p = b7_write_session(&sessions_dir, "1wall 6targets small", 88.0, false);

        let mut harness = B7Harness::new(
            sessions_dir,
            Vec2::new(900.0, 760.0),
            1.35,
            UiLang::Zh,
            false,
        );
        harness.app.history_rows = vec![b7_mk_row(
            RunId::Telemetry(p.clone()),
            "1wall 6targets small",
            1_765_400_000_000,
            100.0,
        )];
        harness.app.select_history_run(RunId::Telemetry(p));

        let _ = harness.frame(vec![]);
        assert!(!harness.app.history_shell.narrow_drawer_open);
        harness.click_text("记录列表");
        let _ = harness.frame(vec![]);
        assert!(harness.app.history_shell.narrow_drawer_open);
        assert!(harness.text_present("对局记录列表"));
        harness.click_text_exact("×");
        let _ = harness.frame(vec![]);
        assert!(!harness.app.history_shell.narrow_drawer_open);
    }

    #[test]
    fn settings_rejects_impossible_scale_before_it_can_be_saved() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("settings-scale-").unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        save_app_settings(dir.path(), &AppSettings {
            mouse_dpi: 800,
            horizontal_sens: 35.0,
            sens_scale: SensScale::CmPer360.as_key().to_string(),
            ..Default::default()
        }).unwrap();
        let mut app = KovaaksCoachApp::new_with_ctx(
            &egui::Context::default(),
            Arc::new(Mutex::new(AppSharedState::default())),
            sessions_dir,
        );
        let old_sens = app.sens_input.clone();
        let old_fov = app.fov_input.clone();
        assert!(!app.try_settings_scale_change(SensScale::Gta5, 800, Some(35.0)));
        assert!(app.settings_sens_warning.is_some());
        assert_eq!(app.sens_scale_input, SensScale::CmPer360.as_key());
        assert_eq!(app.sens_input, old_sens);
        assert_eq!(app.fov_input, old_fov);
        app.auto_save_hardware_settings(false);
        let reloaded = load_app_settings(dir.path());
        assert_eq!(reloaded.sens_scale, SensScale::CmPer360.as_key());
        assert_eq!(reloaded.horizontal_sens, 35.0);
        assert!(app.try_settings_scale_change(SensScale::Pubg, 800, Some(35.0)));
        assert_eq!(app.fov_input, "90");
        assert!(app.settings_sens_warning.is_none());
    }

    /// QA-BUG-012：SensLab 换算失败（新比例最慢上限低于当前物理基准）时回传 `horizontal_sens=None`，
    /// 但 `apply_sens_profile_from_lab` 仍落盘新 `sens_scale` 且保留旧 `settings.horizontal_sens`，
    /// 产生「旧灵敏度套新比例」的错误 manual meta 推送给 shared_state / AI Coach 同步。
    #[test]
    fn qa_bug_012_sens_lab_failed_conversion_must_not_persist_stale_sens() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-qa-sens-").unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let settings = AppSettings {
            mouse_dpi: 800,
            horizontal_sens: 0.35,
            sens_scale: "valorant".to_string(),
            ..Default::default()
        };
        save_app_settings(dir.path(), &settings).unwrap();
        let shared = Arc::new(Mutex::new(AppSharedState::default()));
        let mut app = KovaaksCoachApp::new_with_ctx(
            &egui::Context::default(),
            shared,
            sessions_dir,
        );
        app.detected_sens = None;
        assert_eq!(app.settings.horizontal_sens, 0.35);

        let mut lab = SensLabState::default();
        lab.dpi_text = "800".to_string();
        lab.scale = SensScale::Valorant;
        lab.base_cm = 35.0;
        let sync = lab
            .on_scale_changed(SensScale::Gta5, 800)
            .expect("应返回同步包");
        println!(
            "[QA-BUG-012] lab warning={:?} sync={:?}",
            lab.conversion_warning, sync
        );
        assert!(sync.horizontal_sens.is_none(), "35cm 超出 GTA5@800DPI 最慢 34.84cm");
        app.sens_lab_state = lab;
        app.apply_sens_profile_from_lab(sync);
        // 换算失败后修改无关外设字段并自动保存，不得把失败目标比例写回磁盘
        app.grip_style_input = "palm".to_string();
        app.auto_save_hardware_settings(false);

        let reloaded = load_app_settings(dir.path());
        println!(
            "[QA-BUG-012] persisted scale={} sens={} sens_input={:?} meta={:?}",
            reloaded.sens_scale,
            reloaded.horizontal_sens,
            app.sens_input,
            app.cached_sensitivity_meta
                .as_ref()
                .map(|m| (m.source.clone(), m.sens_scale.clone(), m.horizontal_sens, m.cm_per_360))
        );
        assert_eq!(reloaded.sens_scale, "valorant");
        assert!((reloaded.horizontal_sens - 0.35).abs() < 1e-6);
        assert!(
            app.cached_sensitivity_meta
                .as_ref()
                .is_none_or(|m| m.sens_scale == "valorant"),
            "换算失败却产出旧灵敏度套新比例的错误 manual meta: {:?}",
            app.cached_sensitivity_meta
                .as_ref()
                .map(|m| (m.source.as_str(), m.sens_scale.as_str(), m.horizontal_sens, m.cm_per_360))
        );
    }

    /// QA-BUG-014：自动读取 KovaaK's（或更换游戏目录）把比例切为 FOV 联动游戏后，
    /// `fov_input` 仍显示旧比例的默认值（如 103），与实际生效 meta 使用的默认 FOV（PUBG=90）不一致；
    /// 后续任意硬件字段改动会把错误 FOV 静默落盘并改变换算结果。
    #[test]
    fn qa_bug_014_auto_detect_fov_input_must_match_effective_fov() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-qa-fov-").unwrap();
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let fake_game = dir.path().join("FPSAimTrainer");
        let sg = fake_game.join("Saved").join("SaveGames");
        std::fs::create_dir_all(&sg).unwrap();
        std::fs::write(
            sg.join("PrimaryUserSettings.json"),
            r#"{"floatSettings":{"EFloatSettingId::XSens":40.0},"stringSettings":{"EStringSettingId::SensScaleString":"PUBG"},"integerSettings":{"EIntegerSettingId::DPI":800}}"#,
        )
        .unwrap();

        let shared = Arc::new(Mutex::new(AppSharedState::default()));
        let mut app = KovaaksCoachApp::new_with_ctx(
            &egui::Context::default(),
            shared,
            sessions_dir,
        );
        app.detected_sens = None;
        // 初始为 Valorant（非 FOV 联动），fov_input 初始化为默认 103
        println!("[QA-BUG-014] before: scale_input={} fov_input={}", app.sens_scale_input, app.fov_input);
        app.settings.kovaaks_game_dir = fake_game.to_string_lossy().into_owned();
        app.refresh_detected_sensitivity();
        println!(
            "[QA-BUG-014] after: scale_input={} fov_input={} meta={:?}",
            app.sens_scale_input,
            app.fov_input,
            app.cached_sensitivity_meta
                .as_ref()
                .map(|m| (m.sens_scale.clone(), m.cm_per_360))
        );
        assert_eq!(app.sens_scale_input, "pubg", "应读取到 PUBG 比例");
        assert_eq!(
            app.fov_input, "90",
            "自动读取切到 PUBG 后 FOV 输入框仍为过期的 103，而生效 meta 用 PUBG 默认 90 计算"
        );
    }
}
