#![allow(float_literal_f32_fallback)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use eframe::egui::{
    self, Align, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Layout,
    Margin, Pos2, Rect, RichText, Rounding, Sense, Shape, Stroke, Vec2,
};
use serde::Deserialize;

use crate::gui::coach_panel::AiCoachPanel;
use crate::types::{
    AiCoachSessionReport, DirectionalSectorStats, FatigueSegment, ShotEventRecord,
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

#[derive(Debug, Clone)]
pub struct AppSharedState {
    pub status: CollectorStatus,
    pub memory_hz: u32,
    pub raw_input_hz: u32,
    pub latest_exported_session: Option<PathBuf>,
}

impl Default for AppSharedState {
    fn default() -> Self {
        Self {
            status: CollectorStatus::WaitingForGame,
            memory_hz: 0,
            raw_input_hz: 0,
            latest_exported_session: None,
        }
    }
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
// 调色板与视觉常量（暗黑电竞遥测风格）
// ============================================================================

mod palette {
    use eframe::egui::Color32;

    pub const BG_ROOT: Color32 = Color32::from_rgb(13, 17, 23);
    pub const BG_PANEL: Color32 = Color32::from_rgb(20, 25, 34);
    pub const BG_CARD: Color32 = Color32::from_rgb(26, 32, 44);
    pub const BG_CARD_ALT: Color32 = Color32::from_rgb(31, 39, 53);
    pub const BORDER: Color32 = Color32::from_rgb(46, 56, 74);
    pub const BORDER_ACCENT: Color32 = Color32::from_rgb(56, 189, 248);

    pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(236, 242, 248);
    pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(148, 163, 184);
    pub const TEXT_MUTED: Color32 = Color32::from_rgb(100, 116, 139);

    pub const CYAN: Color32 = Color32::from_rgb(56, 189, 248);
    pub const GREEN: Color32 = Color32::from_rgb(34, 197, 94);
    pub const RED: Color32 = Color32::from_rgb(239, 68, 68);
    pub const AMBER: Color32 = Color32::from_rgb(245, 158, 11);
    pub const GOLD: Color32 = Color32::from_rgb(250, 204, 21);
    pub const VIOLET: Color32 = Color32::from_rgb(168, 85, 247);
    pub const ORANGE: Color32 = Color32::from_rgb(249, 115, 22);
    pub const TEAL: Color32 = Color32::from_rgb(20, 184, 166);
}

// ============================================================================
// 轻量级历史对局元数据预解析结构体（避免扫描列表时全量解析 shot_events）
// ============================================================================

#[derive(Debug, Clone)]
struct SessionSummaryEntry {
    path: PathBuf,
    file_name: String,
    scenario_name: String,
    scenario_hash: String,
    timestamp_utc: String,
    epoch_ms: u64,
    date_label: String,
    coordinate_system: String,
    is_backfill: bool,
    is_synthetic: bool,
    is_empty_run: bool,
    official_score: f32,
    accuracy_pct: f32,
    kills_total: u32,
    avg_ttk_ms: f32,
    on_target_initial_pct: f32,
    overshoot_pct: f32,
    ldlj: f32,
    path_eff_pct: f32,
    modified_epoch_secs: u64,
}

#[derive(Deserialize)]
struct LightReportHeader {
    session_meta: LightSessionMeta,
    overall_summary: LightOverallSummary,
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
// 跨标签页共享上下文与枚举选项
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTabId {
    Heatmap = 0,
    Polar8Way = 1,
    ReactionFitts = 2,
    MechanicsFatigue = 3,
    TimelineInspector = 4,
    Progression = 5,
    AiCoachBrief = 6,
}

pub struct TabSharedContext<'a> {
    selected_shot_id: &'a mut Option<u32>,
    requested_tab: &'a mut Option<ActiveTabId>,
    requested_session_path: &'a mut Option<PathBuf>,
    current_session_path: Option<&'a Path>,
    all_sessions: &'a [SessionSummaryEntry],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PolarMetric {
    Accuracy,
    Overshoot,
    Undershoot,
    PeakVel,
    PathEff,
    SampleCount,
}

impl PolarMetric {
    fn label(self) -> &'static str {
        match self {
            Self::Accuracy => "命中率 (%)",
            Self::Overshoot => "过冲率 (%)",
            Self::Undershoot => "不足率 (%)",
            Self::PeakVel => "峰值角速度 (°/s)",
            Self::PathEff => "路径效率 (%)",
            Self::SampleCount => "样本分布 (发)",
        }
    }

    fn color(self) -> Color32 {
        match self {
            Self::Accuracy => palette::GREEN,
            Self::Overshoot => palette::RED,
            Self::Undershoot => palette::AMBER,
            Self::PeakVel => palette::CYAN,
            Self::PathEff => palette::VIOLET,
            Self::SampleCount => palette::TEAL,
        }
    }

    fn extract(self, s: &DirectionalSectorStats) -> f32 {
        match self {
            Self::Accuracy => s.acc_pct,
            Self::Overshoot => s.overshoot_pct,
            Self::Undershoot => s.undershoot_pct,
            Self::PeakVel => s.avg_peak_vel,
            Self::PathEff => s.path_eff * 100.0,
            Self::SampleCount => s.count as f32,
        }
    }

    fn fixed_max(self) -> Option<f32> {
        match self {
            Self::Accuracy | Self::Overshoot | Self::Undershoot | Self::PathEff => Some(100.0),
            Self::PeakVel | Self::SampleCount => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FittsYAxis {
    LandingRatio,
    FlickPlusMicroMs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimelineYAxis {
    TotalTimeMs,
    RadialError,
    LandingRatio,
    PreClickDrift,
    FlickAngleDeg,
}

impl TimelineYAxis {
    fn label(self) -> &'static str {
        match self {
            Self::TotalTimeMs => "四段总耗时 (ms)",
            Self::RadialError => "径向误差 r_norm (R)",
            Self::LandingRatio => "着陆比 (ratio)",
            Self::PreClickDrift => "点击前12ms漂移 (R)",
            Self::FlickAngleDeg => "拉枪幅度 (°)",
        }
    }

    fn extract(self, s: &ShotEventRecord) -> f32 {
        match self {
            Self::TotalTimeMs => {
                s.ttfm_ms + s.primary_flick_ms + s.micro_corr_ms + s.trigger_delay_ms
            }
            Self::RadialError => s.r_norm,
            Self::LandingRatio => s.landing_ratio,
            Self::PreClickDrift => s.pre_click_drift_norm,
            Self::FlickAngleDeg => s.flick_angle_deg,
        }
    }

    fn reference_line(self) -> Option<(f32, &'static str, Color32)> {
        match self {
            Self::TotalTimeMs => None,
            Self::RadialError => Some((1.0, "命中边界 r=1.0R", palette::AMBER)),
            Self::LandingRatio => Some((1.0, "理想着陆 1.0", palette::CYAN)),
            Self::PreClickDrift => Some((0.15, "牵拉警戒 0.15R", palette::RED)),
            Self::FlickAngleDeg => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShotFilter {
    All,
    HitsOnly,
    MissesOnly,
    OvershootOnly,
    UndershootOnly,
    HighClickDrift,
}

impl ShotFilter {
    fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::HitsOnly => "仅命中",
            Self::MissesOnly => "仅脱靶",
            Self::OvershootOnly => "仅过冲",
            Self::UndershootOnly => "仅不足",
            Self::HighClickDrift => "点击漂移 >0.15R",
        }
    }

    fn matches(self, s: &ShotEventRecord) -> bool {
        match self {
            Self::All => true,
            Self::HitsOnly => s.is_hit,
            Self::MissesOnly => !s.is_hit,
            Self::OvershootOnly => s.landing_type.eq_ignore_ascii_case("OVERSHOOT"),
            Self::UndershootOnly => s.landing_type.eq_ignore_ascii_case("UNDERSHOOT"),
            Self::HighClickDrift => s.pre_click_drift_norm > 0.15,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShotSort {
    ByIdAsc,
    ByTotalTimeDesc,
    ByRadialErrorDesc,
    ByFlickAngleDesc,
}

impl ShotSort {
    fn label(self) -> &'static str {
        match self {
            Self::ByIdAsc => "按序号",
            Self::ByTotalTimeDesc => "按总耗时降序",
            Self::ByRadialErrorDesc => "按脱靶误差降序",
            Self::ByFlickAngleDesc => "按拉枪角度降序",
        }
    }
}

// ============================================================================
// 主应用结构体 KovaaksCoachApp
// ============================================================================

pub struct KovaaksCoachApp {
    shared_state: Arc<Mutex<AppSharedState>>,
    sessions_dir: PathBuf,

    sessions: Vec<SessionSummaryEntry>,
    search_query: String,
    selected_session_path: Option<PathBuf>,
    last_seen_exported_path: Option<PathBuf>,

    current_report: Option<AiCoachSessionReport>,
    load_error: Option<String>,

    active_tab: ActiveTabId,
    selected_shot_id: Option<u32>,

    tab_heatmap: HeatmapTab,
    tab_polar: Polar8WayTab,
    tab_reaction: ReactionFittsTab,
    tab_mechanics: MechanicsFatigueTab,
    tab_timeline: TimelineInspectorTab,
    tab_progression: ProgressionTab,
    tab_coach: AiCoachPanel,
}

impl KovaaksCoachApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        shared_state: Arc<Mutex<AppSharedState>>,
        sessions_dir: PathBuf,
    ) -> Self {
        configure_visuals_and_fonts(&cc.egui_ctx);

        let mut app = Self {
            shared_state,
            sessions_dir,
            sessions: Vec::new(),
            search_query: String::new(),
            selected_session_path: None,
            last_seen_exported_path: None,
            current_report: None,
            load_error: None,
            active_tab: ActiveTabId::Heatmap,
            selected_shot_id: None,
            tab_heatmap: HeatmapTab::default(),
            tab_polar: Polar8WayTab::default(),
            tab_reaction: ReactionFittsTab::default(),
            tab_mechanics: MechanicsFatigueTab::default(),
            tab_timeline: TimelineInspectorTab::default(),
            tab_progression: ProgressionTab::default(),
            tab_coach: AiCoachPanel::default(),
        };

        app.refresh_sessions();
        if let Some(first_path) = app.sessions.first().map(|s| s.path.clone()) {
            app.load_session(&first_path);
        }
        app
    }

    fn refresh_sessions(&mut self) {
        let mut entries = Vec::new();
        scan_sessions_recursive_one_level(&self.sessions_dir, &mut entries);
        // 任务包 C：按统一解析出的 Unix 毫秒时间戳 epoch_ms 降序排列（最新在最前），
        // 彻底解决新 ISO-8601 字符串 ("2026-11-22T...") 与旧毫秒数字串 ("1795372990000") 混排错乱问题。
        entries.sort_by(|a, b| {
            b.epoch_ms
                .cmp(&a.epoch_ms)
                .then_with(|| b.modified_epoch_secs.cmp(&a.modified_epoch_secs))
                .then_with(|| b.file_name.cmp(&a.file_name))
        });
        self.sessions = entries;
    }

    fn load_session(&mut self, path: &Path) {
        self.selected_session_path = Some(path.to_path_buf());
        self.selected_shot_id = None;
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
                    self.current_report = Some(report);
                    self.load_error = None;
                }
                Err(err) => {
                    self.current_report = None;
                    self.load_error = Some(format!(
                        "JSON 解析失败 ({}): {}",
                        path.display(),
                        err
                    ));
                }
            },
            Err(err) => {
                self.current_report = None;
                self.load_error = Some(format!(
                    "文件读取失败 ({}): {}",
                    path.display(),
                    err
                ));
            }
        }
    }

    fn check_auto_exported_session(&mut self, latest_exported: Option<PathBuf>) {
        if let Some(path) = latest_exported {
            if self.last_seen_exported_path.as_ref() != Some(&path) && path.exists() {
                self.last_seen_exported_path = Some(path.clone());
                self.refresh_sessions();
                self.load_session(&path);
            }
        }
    }
}

impl eframe::App for KovaaksCoachApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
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
            ctx.request_repaint_after(Duration::from_millis(500));
            egui::CentralPanel::default()
                .frame(egui::Frame::none().fill(palette::BG_ROOT))
                .show(ctx, |ui| {
                    ui.centered_and_justified(|ui| {
                        egui::Frame::none()
                            .fill(palette::BG_CARD)
                            .stroke(Stroke::new(1.5, palette::CYAN))
                            .rounding(Rounding::same(12.0))
                            .inner_margin(Margin::symmetric(36.0, 28.0))
                            .show(ui, |ui| {
                                ui.vertical_centered(|ui| {
                                    ui.label(
                                        RichText::new("● 对局遥测采集中 — 零掉帧休眠模式")
                                            .size(20.0)
                                            .strong()
                                            .color(palette::CYAN),
                                    );
                                    ui.add_space(10.0);
                                    ui.label(
                                        RichText::new("已暂停所有图表与面板重绘，保障游戏帧率零干扰")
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
                                            "耗时 {:.1}s   |   开火 {}   |   命中 {} ({:.1}%)",
                                            elapsed_sec, shots, hits, acc
                                        ))
                                        .size(16.0)
                                        .strong()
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

        // 非对局状态：低频检查后台新导出报告
        self.check_auto_exported_session(latest_exported);
        ctx.request_repaint_after(Duration::from_millis(1000));

        // 左侧历史对局边栏
        self.render_left_sidebar(ctx, &status, mem_hz, raw_hz);

        // 主视图
        let mut requested_tab: Option<ActiveTabId> = None;
        let mut requested_session: Option<PathBuf> = None;

        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(palette::BG_ROOT)
                    .inner_margin(Margin::symmetric(16.0, 12.0)),
            )
            .show(ctx, |ui| {
                if let Some(err) = &self.load_error {
                    render_error_banner(ui, err);
                    return;
                }

                let Some(report) = self.current_report.as_ref() else {
                    render_empty_state(ui, &self.sessions_dir);
                    return;
                };

                // 场景元信息栏（附带回填/合成/光束计数徽章与 AI Coach 简报快捷触发按钮）
                render_session_header_bar(ui, report, &mut requested_tab);
                ui.add_space(8.0);

                // 顶部 6 卡片全局 KPI 横幅
                render_global_kpi_ribbon(ui, report);
                ui.add_space(10.0);

                // 7 大功能标签栏（6 维度遥测 + AI Coach 简报与长期画像中心）
                let tab_titles: [(ActiveTabId, &str); 7] = [
                    (ActiveTabId::Heatmap, self.tab_heatmap.name()),
                    (ActiveTabId::Polar8Way, self.tab_polar.name()),
                    (ActiveTabId::ReactionFitts, self.tab_reaction.name()),
                    (ActiveTabId::MechanicsFatigue, self.tab_mechanics.name()),
                    (ActiveTabId::TimelineInspector, self.tab_timeline.name()),
                    (ActiveTabId::Progression, self.tab_progression.name()),
                    (ActiveTabId::AiCoachBrief, "7. AI Coach 简报 & 画像"),
                ];
                render_tab_bar(ui, &mut self.active_tab, &tab_titles);
                ui.add_space(8.0);

                // 标签页主体
                let mut ctx_state = TabSharedContext {
                    selected_shot_id: &mut self.selected_shot_id,
                    requested_tab: &mut requested_tab,
                    requested_session_path: &mut requested_session,
                    current_session_path: self.selected_session_path.as_deref(),
                    all_sessions: &self.sessions,
                };

                egui::ScrollArea::vertical()
                    .id_source("main_tab_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.active_tab {
                        ActiveTabId::Heatmap => self.tab_heatmap.ui(ui, report, &mut ctx_state),
                        ActiveTabId::Polar8Way => self.tab_polar.ui(ui, report, &mut ctx_state),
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
                        ActiveTabId::AiCoachBrief => {
                            self.tab_coach
                                .ui(ui, &report.session_meta.scenario_name, &self.sessions_dir)
                        }
                    });
            });

        if let Some(tab) = requested_tab {
            self.active_tab = tab;
        }
        if let Some(path) = requested_session {
            self.load_session(&path);
        }
    }
}

// ============================================================================
// 左侧边栏、顶部元信息与 6 卡片全局 KPI 仪表带
// ============================================================================

impl KovaaksCoachApp {
    fn render_left_sidebar(
        &mut self,
        ctx: &egui::Context,
        status: &CollectorStatus,
        mem_hz: u32,
        raw_hz: u32,
    ) {
        let mut clicked_path: Option<PathBuf> = None;

        egui::SidePanel::left("sessions_sidebar")
            .resizable(true)
            .default_width(305.0)
            .min_width(250.0)
            .max_width(420.0)
            .frame(
                egui::Frame::none()
                    .fill(palette::BG_PANEL)
                    .stroke(Stroke::new(1.0, palette::BORDER))
                    .inner_margin(Margin::symmetric(12.0, 12.0)),
            )
            .show(ctx, |ui| {
                // 标题与采集器状态徽章
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("KOVAAK'S TELEMETRY")
                            .size(15.0)
                            .strong()
                            .color(palette::CYAN),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button(RichText::new("刷新").color(palette::TEXT_PRIMARY))
                            .clicked()
                        {
                            self.refresh_sessions();
                        }
                    });
                });

                ui.add_space(6.0);
                render_collector_status_badge(ui, status, mem_hz, raw_hz);
                ui.add_space(10.0);

                // 场景搜索过滤框
                ui.horizontal(|ui| {
                    ui.label(RichText::new("筛选:").size(12.0).color(palette::TEXT_SECONDARY));
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .hint_text("输入场景名 / 日期 / 文件名...")
                            .desired_width(f32::INFINITY),
                    );
                    if !self.search_query.is_empty() && resp.lost_focus() {
                        // 保持过滤状态
                    }
                });

                let query_lower = self.search_query.trim().to_lowercase();
                let filtered_count = self
                    .sessions
                    .iter()
                    .filter(|s| matches_query(s, &query_lower))
                    .count();

                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "历史对局 ({}/{})",
                        filtered_count,
                        self.sessions.len()
                    ))
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                );
                ui.add_space(6.0);

                // 历史对局卡片列表
                egui::ScrollArea::vertical()
                    .id_source("sidebar_session_list")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for entry in &self.sessions {
                            if !matches_query(entry, &query_lower) {
                                continue;
                            }
                            let is_selected = self
                                .selected_session_path
                                .as_deref()
                                .map(|p| p == entry.path.as_path())
                                .unwrap_or(false);

                            let fill = if is_selected {
                                Color32::from_rgb(28, 44, 64)
                            } else {
                                palette::BG_CARD
                            };
                            let border = if is_selected {
                                Stroke::new(1.5, palette::CYAN)
                            } else {
                                Stroke::new(1.0, palette::BORDER)
                            };

                            let frame_resp = egui::Frame::none()
                                .fill(fill)
                                .stroke(border)
                                .rounding(Rounding::same(8.0))
                                .inner_margin(Margin::symmetric(10.0, 8.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        RichText::new(&entry.scenario_name)
                                            .size(13.0)
                                            .strong()
                                            .color(if is_selected {
                                                palette::TEXT_PRIMARY
                                            } else {
                                                Color32::from_rgb(220, 228, 238)
                                            }),
                                    );
                                    ui.add_space(4.0);

                                    // Score / Acc% / TTK 彩色徽章
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        render_mini_pill(
                                            ui,
                                            &format!("Score {:.0}", entry.official_score),
                                            palette::GOLD,
                                        );
                                        let acc_color = if entry.accuracy_pct >= 85.0 {
                                            palette::GREEN
                                        } else if entry.accuracy_pct >= 65.0 {
                                            palette::CYAN
                                        } else {
                                            palette::AMBER
                                        };
                                        render_mini_pill(
                                            ui,
                                            &format!("Acc {:.1}%", entry.accuracy_pct),
                                            acc_color,
                                        );
                                        // 0 击杀局无 TTK 样本，避免误读为「0ms 击杀」
                                        let ttk_badge =
                                            if ttk_sample_valid(entry.avg_ttk_ms, entry.kills_total)
                                            {
                                                format!("TTK {:.0}ms", entry.avg_ttk_ms)
                                            } else {
                                                "TTK —".to_string()
                                            };
                                        render_mini_pill(ui, &ttk_badge, palette::VIOLET);
                                        if entry.is_backfill {
                                            render_mini_pill(ui, "Raw回填", palette::AMBER);
                                        } else if entry.is_synthetic {
                                            render_mini_pill(ui, "合成演示", palette::ORANGE);
                                        } else if entry.is_empty_run {
                                            render_mini_pill(ui, "0发空局", palette::TEXT_MUTED);
                                        }
                                    });

                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(&entry.date_label)
                                                .size(10.5)
                                                .color(palette::TEXT_SECONDARY),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.label(
                                                RichText::new(truncate_str(&entry.file_name, 22))
                                                    .size(10.0)
                                                    .color(palette::TEXT_MUTED),
                                            );
                                        });
                                    });
                                })
                                .response
                                .interact(Sense::click())
                                .on_hover_text(format!(
                                    "场景 hash: {}\n时间戳: {}\n坐标口径: {}\n文件: {}",
                                    entry.scenario_hash,
                                    entry.timestamp_utc,
                                    entry.coordinate_system,
                                    entry.file_name
                                ));

                            if frame_resp.clicked() {
                                clicked_path = Some(entry.path.clone());
                            }
                            if frame_resp.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }

                            ui.add_space(6.0);
                        }
                    });
            });

        if let Some(path) = clicked_path {
            self.load_session(&path);
        }
    }
}

fn render_tab_bar(
    ui: &mut egui::Ui,
    active_tab: &mut ActiveTabId,
    tabs: &[(ActiveTabId, &str)],
) {
    egui::Frame::none()
        .fill(palette::BG_PANEL)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(6.0, 5.0))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                for &(id, title) in tabs {
                    let selected = *active_tab == id;
                    let is_coach_tab = id == ActiveTabId::AiCoachBrief;
                    let active_fill = if is_coach_tab {
                        palette::GOLD
                    } else {
                        palette::CYAN
                    };
                    let btn = egui::Button::new(
                        RichText::new(title)
                            .size(12.5)
                            .strong()
                            .color(if selected {
                                Color32::from_rgb(10, 14, 20)
                            } else if is_coach_tab {
                                palette::GOLD
                            } else {
                                palette::TEXT_SECONDARY
                            }),
                    )
                    .fill(if selected {
                        active_fill
                    } else {
                        palette::BG_CARD
                    })
                    .stroke(if selected {
                        Stroke::new(1.0, active_fill)
                    } else if is_coach_tab {
                        Stroke::new(1.0, palette::GOLD.linear_multiply(0.6))
                    } else {
                        Stroke::new(1.0, palette::BORDER)
                    })
                    .rounding(Rounding::same(6.0));

                    if ui.add(btn).clicked() {
                        *active_tab = id;
                    }
                }
            });
        });
}

fn render_collector_status_badge(
    ui: &mut egui::Ui,
    status: &CollectorStatus,
    mem_hz: u32,
    raw_hz: u32,
) {
    let (label, color) = match status {
        CollectorStatus::WaitingForGame => ("等待 KovaaK's 启动", palette::TEXT_MUTED),
        CollectorStatus::IdleInMenu => ("游戏已连接 • 菜单待机", palette::GREEN),
        CollectorStatus::InChallenge { .. } => ("对局采集中", palette::CYAN),
        CollectorStatus::Exporting => ("正在导出遥测报告...", palette::AMBER),
    };

    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, color.linear_multiply(0.55)))
        .rounding(Rounding::same(6.0))
        .inner_margin(Margin::symmetric(8.0, 6.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new("●").size(11.0).color(color));
                ui.label(RichText::new(label).size(12.0).strong().color(color));
            });
            ui.label(
                RichText::new(format!(
                    "Mem: {} Hz   •   RawInput: {} Hz",
                    mem_hz, raw_hz
                ))
                .size(10.5)
                .color(palette::TEXT_MUTED),
            );
        });
}

fn render_session_header_bar(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    requested_tab: &mut Option<ActiveTabId>,
) {
    let meta = &report.session_meta;
    let ic = &meta.integrity_check;
    let coord = &report.accuracy_heatmap.coordinate_system;
    let is_backfill = is_backfill_coordinate_system(coord);
    let is_synth = is_synthetic_scenario_hash(&meta.scenario_hash);
    let is_beam_batched = is_beam_batched_session(report);

    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(&meta.scenario_name)
                .size(18.0)
                .strong()
                .color(palette::TEXT_PRIMARY),
        );
        ui.add_space(6.0);
        render_mini_pill(
            ui,
            if ic.perf_file_matched {
                "官方成绩已对齐"
            } else {
                "未匹配官方成绩文件"
            },
            if ic.perf_file_matched {
                palette::GREEN
            } else {
                palette::AMBER
            },
        );
        if is_backfill {
            render_mini_pill(ui, "RawInput 历史回填 (无3D靶点)", palette::AMBER);
        } else if is_valid_3d_coordinate_system(coord) {
            render_mini_pill(ui, "500Hz 3D 靶面遥测", palette::GREEN);
        }
        if is_synth {
            render_mini_pill(ui, "合成/演示数据", palette::ORANGE);
        }
        if is_beam_batched {
            render_mini_pill(
                ui,
                &format!(
                    "光束 ~50Hz 批采样 ({} 批 / 官方 {} tick)",
                    report.shot_events.len(),
                    ic.official_shots_fired
                ),
                palette::CYAN,
            );
        }
        render_mini_pill(
            ui,
            &format!("时长 {:.1}s", meta.duration_sec),
            palette::TEXT_SECONDARY,
        );
        render_mini_pill(
            ui,
            &format!("FOV {:.1}°", meta.fov_horizontal),
            palette::TEXT_SECONDARY,
        );
        render_mini_pill(
            ui,
            &format!(
                "采样 {:.0}Hz / Raw {:.0}Hz",
                meta.sampling_rate_hz, meta.raw_input_rate_hz
            ),
            palette::CYAN,
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .button(
                    RichText::new("🤖 AI Coach 诊断简报")
                        .size(11.5)
                        .strong()
                        .color(palette::GOLD),
                )
                .clicked()
            {
                *requested_tab = Some(ActiveTabId::AiCoachBrief);
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "{}  •  v{}",
                    format_timestamp_short(&meta.timestamp_utc),
                    report.schema_version
                ))
                .size(11.0)
                .color(palette::TEXT_MUTED),
            );
        });
    });
}

fn render_global_kpi_ribbon(ui: &mut egui::Ui, report: &AiCoachSessionReport) {
    let ic = &report.session_meta.integrity_check;
    let sum = &report.overall_summary;
    let fk = &report.flick_kinetics;
    let ilc = &fk.initial_landing_classification_pct;
    let sw = &report.target_switching;
    let sm = &report.smoothness_and_mechanics;

    ui.columns(6, |cols| {
        // 1. Official Score & Kills
        render_kpi_card(
            &mut cols[0],
            "Official Score",
            &format!("{:.1}", ic.official_score),
            &format!("Kills: {}  •  官方命中 {}/{}", sum.kills_total, ic.official_shots_hit, ic.official_shots_fired),
            palette::GOLD,
        );

        // 2. Accuracy
        let acc_color = if sum.accuracy_pct >= 85.0 {
            palette::GREEN
        } else if sum.accuracy_pct >= 65.0 {
            palette::CYAN
        } else {
            palette::AMBER
        };
        let acc_sub = if is_beam_batched_session(report)
            && ic.telemetry_shots_fired < ic.official_shots_fired / 2
        {
            format!(
                "光束批采样 {}/{} (~50Hz)",
                ic.telemetry_shots_hit, ic.telemetry_shots_fired
            )
        } else {
            format!(
                "遥测 {}/{} 发",
                ic.telemetry_shots_hit, ic.telemetry_shots_fired
            )
        };
        render_kpi_card(
            &mut cols[1],
            "Accuracy",
            &format!("{:.1}%", sum.accuracy_pct),
            &acc_sub,
            acc_color,
        );

        // 3. TTK (Avg / Med / P90)：0 击杀局无样本，显示「—」而不是 0ms
        let ttk_valid = ttk_sample_valid(sum.avg_ttk_ms, sum.kills_total);
        let ttk_head = if ttk_valid {
            format!("{:.0} ms", sum.avg_ttk_ms)
        } else {
            "—".to_string()
        };
        let ttk_sub = if ttk_valid {
            format!("Med {:.0}  •  P90 {:.0} ms", sum.median_ttk_ms, sum.p90_ttk_ms)
        } else {
            format!("本局 {} 击杀 · 无 TTK 样本", sum.kills_total)
        };
        render_kpi_card(
            &mut cols[2],
            "TTK (Avg / Med / P90)",
            &ttk_head,
            &ttk_sub,
            palette::CYAN,
        );

        // 4. Initial On-Target
        let ont_color = if ilc.on_target_initial >= 55.0 {
            palette::GREEN
        } else if ilc.on_target_initial >= 35.0 {
            palette::AMBER
        } else {
            palette::RED
        };
        render_kpi_card(
            &mut cols[3],
            "Initial On-Target",
            &format!("{:.1}%", ilc.on_target_initial),
            &format!("过冲 {:.1}%  •  不足 {:.1}%", ilc.overshoot, ilc.undershoot),
            ont_color,
        );

        // 5. Switch Path Efficiency
        let eff_pct = sw.avg_path_efficiency_ratio * 100.0;
        render_kpi_card(
            &mut cols[4],
            "Switch Path Efficiency",
            &format!("{:.1}%", eff_pct),
            &format!("停火迟滞 {:.0} ms", sw.avg_overkill_stop_delay_ms),
            palette::VIOLET,
        );

        // 6. Mechanics & Tremor
        let click_misses = sm.click_disturbance.click_tension_induced_misses_count;
        let mech_color = if sm.high_freq_tremor_8_25hz_power_ratio > 0.18 || click_misses >= 5 {
            palette::RED
        } else if click_misses >= 2 {
            palette::AMBER
        } else {
            palette::TEAL
        };
        render_kpi_card(
            &mut cols[5],
            "Mechanics & Tremor",
            &format!("LDLJ {:.2}", sm.log_dimensionless_jerk_avg),
            &format!("点击牵拉空枪 {} 次", click_misses),
            mech_color,
        );
    });
}

fn render_kpi_card(
    ui: &mut egui::Ui,
    title: &str,
    big_value: &str,
    sub_text: &str,
    accent: Color32,
) {
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(10.0, 8.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(68.0);
            ui.horizontal(|ui| {
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::new(4.0, 12.0), Sense::hover());
                ui.painter()
                    .rect_filled(dot_rect, Rounding::same(2.0), accent);
                ui.label(
                    RichText::new(title)
                        .size(11.0)
                        .color(palette::TEXT_SECONDARY),
                );
            });
            ui.add_space(2.0);
            ui.label(RichText::new(big_value).size(19.0).strong().color(accent));
            ui.label(
                RichText::new(sub_text)
                    .size(10.5)
                    .color(palette::TEXT_MUTED),
            );
        });
}

// ============================================================================
// Tab 1: 靶面热力图、五环分布与四象限分析 (Heatmap & Spatial Distribution)
// ============================================================================

struct HeatmapTab {
    show_sigma_ellipse: bool,
    color_by_landing_type: bool,
    show_direction_tails: bool,
    zoom_level: f32,
    shot_filter: ShotFilter,
    decimate_large_tracking: bool,
}

impl Default for HeatmapTab {
    fn default() -> Self {
        Self {
            show_sigma_ellipse: true,
            color_by_landing_type: false,
            show_direction_tails: false,
            zoom_level: 1.0,
            shot_filter: ShotFilter::All,
            decimate_large_tracking: true,
        }
    }
}

impl TelemetryTab for HeatmapTab {
    fn name(&self) -> &'static str {
        "1. Heatmap & Spatial"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let coord = &report.accuracy_heatmap.coordinate_system;
        let is_backfill = is_backfill_coordinate_system(coord);
        if is_backfill {
            render_backfill_warning_banner(
                ui,
                "当前会话为纯 RawInput 历史录制离线回填 (backfilled_rawinput_only_no_3d_target_pos)",
                "因离线回填缺少 UE4 实时 3D 靶标世界坐标，所有 shot_events 的 (u_norm, v_norm, r_norm) 均为 (0.0, 0.0, 0.0) 占位。已自动拦截靶面散点与五环/四象限渲染，避免误判为 100% 靶心命中！请切换至 Tab 3 / Tab 4 / Tab 5 查看真实鼠标轨迹解算的拉枪、反应与平滑度指标，或在 Tab 7 查看 AI Coach 降级诊断简报。",
            );
            ui.add_space(8.0);
        }

        ui.columns(2, |cols| {
            // 左侧：Aimlabs 风格双层靶面热力图 + 8 扇区脱靶玫瑰环
            render_section_card(&mut cols[0], "双层靶面落点热力图 & 8 扇区脱靶玫瑰环", |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.show_sigma_ellipse, "显示 1σ 散布椭圆");
                    ui.checkbox(&mut self.color_by_landing_type, "按着陆类型着色");
                    ui.checkbox(&mut self.show_direction_tails, "显示拉枪方向短尾迹");
                    if report.shot_events.len() > 800 {
                        ui.checkbox(&mut self.decimate_large_tracking, "大样本智能抽稀 (60fps)");
                    }
                });

                ui.add_space(4.0);
                // 缩放与落点筛选控制栏
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("视图缩放:").size(11.5).color(palette::TEXT_SECONDARY));
                    ui.add(
                        egui::Slider::new(&mut self.zoom_level, 0.75..=2.25)
                            .text("x")
                            .fixed_decimals(2),
                    );
                    if (self.zoom_level - 1.0).abs() > 1e-2 && ui.small_button("重置缩放").clicked() {
                        self.zoom_level = 1.0;
                    }
                    ui.add_space(6.0);
                    ui.label(RichText::new("筛选:").size(11.5).color(palette::TEXT_SECONDARY));
                    for f in [
                        ShotFilter::All,
                        ShotFilter::HitsOnly,
                        ShotFilter::MissesOnly,
                        ShotFilter::OvershootOnly,
                        ShotFilter::UndershootOnly,
                    ] {
                        ui.selectable_value(&mut self.shot_filter, f, f.label());
                    }
                });

                ui.add_space(4.0);
                // 图例
                ui.horizontal_wrapped(|ui| {
                    if self.color_by_landing_type {
                        render_legend_dot(ui, palette::GREEN, "一步到位 (ON_TARGET)");
                        render_legend_dot(ui, palette::RED, "过冲 (OVERSHOOT)");
                        render_legend_dot(ui, palette::AMBER, "不足 (UNDERSHOOT)");
                    } else {
                        render_legend_dot(ui, palette::GREEN, "命中 (r≤1.0R)");
                        render_legend_dot(ui, palette::RED, "脱靶 (r>1.0R)");
                    }
                    render_legend_dot(ui, palette::CYAN, "命中质心");
                    render_legend_dot(ui, palette::ORANGE, "脱靶质心");
                });
                ui.add_space(6.0);

                self.draw_target_heatmap(ui, report, ctx_state);
            });

            // 右侧：五层径向环分布 + 四象限热区矩阵 + 质心偏移诊断卡
            cols[1].vertical(|ui| {
                render_section_card(ui, "五层径向环分布 (Radial Zone Distribution)", |ui| {
                    draw_radial_zone_bars(ui, report);
                });

                ui.add_space(10.0);

                render_section_card(ui, "四象限落点热区矩阵 (Quadrant Distribution)", |ui| {
                    draw_quadrant_matrix(ui, report);
                });

                ui.add_space(10.0);

                render_section_card(ui, "质心偏移与散布诊断 (Centroid & Spread)", |ui| {
                    draw_centroid_diagnosis(ui, report);
                });
            });
        });
    }
}

impl HeatmapTab {
    fn draw_target_heatmap(
        &self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let avail = ui.available_width().clamp(320.0, 560.0);
        let size = Vec2::splat(avail);
        let (response, painter) = ui.allocate_painter(size, Sense::click());
        let rect = response.rect;
        let center = rect.center();

        // 背景板
        painter.rect_filled(rect, Rounding::same(8.0), Color32::from_rgb(14, 18, 26));
        painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

        if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
            painter.text(
                center,
                Align2::CENTER_CENTER,
                "RawInput 离线回填会话 — 无 3D 靶面落点坐标\n(已拦截全零 (0.0, 0.0) 伪靶心散点渲染)",
                FontId::proportional(14.5),
                palette::AMBER,
            );
            return;
        }
        if report.shot_events.is_empty() {
            painter.text(
                center,
                Align2::CENTER_CENTER,
                "本局无有效开火落点记录 (0 发)",
                FontId::proportional(14.0),
                palette::TEXT_MUTED,
            );
            return;
        }

        // 半径映射：支持用户交互缩放 zoom_level
        let max_px = avail * 0.45;
        let r_rose_outer = max_px;
        let r_rose_inner = max_px * 0.84;
        let r_outer_miss = max_px * 0.80;
        let r_unit = (r_outer_miss / 2.5) * self.zoom_level.clamp(0.75, 2.25);

        // 1. 绘制 8 扇区脱靶玫瑰环 (读取 accuracy_heatmap.miss_direction_rose_deg)
        let rose = &report.accuracy_heatmap.miss_direction_rose_deg;
        let rose_sectors: [(f32, f32, &str); 8] = [
            (0.0, rose.e_0, "E"),
            (45.0, rose.ne_45, "NE"),
            (90.0, rose.n_90, "N"),
            (135.0, rose.nw_135, "NW"),
            (180.0, rose.w_180, "W"),
            (225.0, rose.sw_225, "SW"),
            (270.0, rose.s_270, "S"),
            (315.0, rose.se_315, "SE"),
        ];
        let rose_max = rose_sectors
            .iter()
            .map(|(_, v, _)| *v)
            .fold(1.0_f32, f32::max);

        for &(deg_center, pct, dir_name) in &rose_sectors {
            let intensity = (pct / rose_max).clamp(0.0, 1.0);
            let wedge_outer = r_rose_inner + (r_rose_outer - r_rose_inner) * (0.22 + 0.78 * intensity);
            let fill = lerp_color(
                Color32::from_rgba_unmultiplied(45, 58, 80, 90),
                Color32::from_rgba_unmultiplied(239, 68, 68, 200),
                intensity,
            );
            draw_annular_sector(
                &painter,
                center,
                r_rose_inner,
                wedge_outer,
                deg_center - 20.5,
                deg_center + 20.5,
                fill,
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 30)),
            );

            // 扇区外标
            let rad = deg_center.to_radians();
            let label_r = r_rose_outer + 11.0;
            let lp = Pos2::new(center.x + rad.cos() * label_r, center.y - rad.sin() * label_r);
            painter.text(
                lp,
                Align2::CENTER_CENTER,
                format!("{} {:.0}%", dir_name, pct),
                FontId::proportional(9.5),
                if intensity > 0.65 {
                    palette::RED
                } else {
                    palette::TEXT_MUTED
                },
            );
        }

        // 2. 绘制外圈脱靶区域 (r <= 2.5) 与靶面内圈 (r <= 1.0)
        painter.circle_filled(
            center,
            r_outer_miss,
            Color32::from_rgba_unmultiplied(24, 30, 42, 220),
        );
        painter.circle_stroke(
            center,
            r_outer_miss,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(100, 116, 139, 100)),
        );
        // r = 1.5 近距脱靶虚线环
        draw_dashed_circle(
            &painter,
            center,
            r_unit * 1.5,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(245, 158, 11, 95)),
            48,
        );

        // 靶面主体 r = 1.0
        painter.circle_filled(
            center,
            r_unit,
            Color32::from_rgba_unmultiplied(34, 197, 94, 24),
        );
        painter.circle_stroke(center, r_unit, Stroke::new(1.6, palette::GREEN));
        painter.circle_stroke(
            center,
            r_unit * 0.66,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(56, 189, 248, 80)),
        );
        painter.circle_stroke(
            center,
            r_unit * 0.33,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(56, 189, 248, 120)),
        );

        // 十字坐标轴
        let axis_stroke = Stroke::new(0.8, Color32::from_rgba_unmultiplied(148, 163, 184, 65));
        painter.line_segment(
            [
                Pos2::new(center.x - r_outer_miss, center.y),
                Pos2::new(center.x + r_outer_miss, center.y),
            ],
            axis_stroke,
        );
        painter.line_segment(
            [
                Pos2::new(center.x, center.y - r_outer_miss),
                Pos2::new(center.x, center.y + r_outer_miss),
            ],
            axis_stroke,
        );

        // 环标文字
        painter.text(
            Pos2::new(center.x + r_unit + 4.0, center.y - 6.0),
            Align2::LEFT_BOTTOM,
            "1.0R",
            FontId::proportional(9.5),
            palette::GREEN,
        );
        painter.text(
            Pos2::new(center.x + r_unit * 1.5 + 3.0, center.y - 6.0),
            Align2::LEFT_BOTTOM,
            "1.5R",
            FontId::proportional(9.0),
            palette::AMBER,
        );

        // 3. 绘制 1σ 散布椭圆（以 hit_centroid 为中心，spread_std 为半轴）
        if self.show_sigma_ellipse {
            let hc = &report.accuracy_heatmap.hit_centroid;
            let std = &report.accuracy_heatmap.spread_std;
            let ell_center = Pos2::new(center.x + hc.u * r_unit, center.y - hc.v * r_unit);
            let rx = (std.u_std * r_unit).max(2.0);
            let ry = (std.v_std * r_unit).max(2.0);
            draw_dashed_ellipse(
                &painter,
                ell_center,
                rx,
                ry,
                Stroke::new(1.5, palette::CYAN),
                56,
            );
        }

        // 4. 绘制所有子弹散点 + 可选拉枪方向短尾迹
        let hover_pos = response.hover_pos();
        let mut hovered_shot: Option<&ShotEventRecord> = None;
        let mut best_hover_dist = 10.0_f32;
        let mut clicked_shot_id: Option<u32> = None;

        let total_events = report.shot_events.len();
        let stride = if self.decimate_large_tracking && total_events > 900 {
            (total_events / 750).max(1)
        } else {
            1
        };

        for (idx, shot) in report.shot_events.iter().enumerate() {
            if !self.shot_filter.matches(shot) {
                continue;
            }
            let is_selected = *ctx_state.selected_shot_id == Some(shot.shot_id);
            if stride > 1 && idx % stride != 0 && !is_selected {
                continue;
            }
            // 将落点约束在 r <= 2.45 内以便外圈可见
            let r_raw = (shot.u_norm * shot.u_norm + shot.v_norm * shot.v_norm).sqrt();
            let (u_draw, v_draw) = if r_raw > 2.45 && r_raw > 0.0 {
                let scale = 2.45 / r_raw;
                (shot.u_norm * scale, shot.v_norm * scale)
            } else {
                (shot.u_norm, shot.v_norm)
            };

            let pt = Pos2::new(center.x + u_draw * r_unit, center.y - v_draw * r_unit);

            let dot_color = if self.color_by_landing_type {
                landing_type_color(&shot.landing_type)
            } else if shot.is_hit {
                palette::GREEN
            } else {
                palette::RED
            };

            if self.show_direction_tails {
                if let Some((dx, dy)) = direction_sector_unit_vec(&shot.direction_sector) {
                    // 指向来向的短尾线（与拉枪方向相反）
                    let tail_len = 13.0;
                    let tail_end = Pos2::new(pt.x - dx * tail_len, pt.y + dy * tail_len);
                    painter.line_segment(
                        [tail_end, pt],
                        Stroke::new(1.2, dot_color.linear_multiply(0.55)),
                    );
                }
            }

            let is_selected = *ctx_state.selected_shot_id == Some(shot.shot_id);
            let radius = if is_selected { 5.8 } else { 3.3 };

            painter.circle_filled(pt, radius, dot_color.linear_multiply(0.92));
            if is_selected {
                painter.circle_stroke(pt, radius + 3.2, Stroke::new(2.0, palette::GOLD));
            }

            if let Some(hp) = hover_pos {
                let d = hp.distance(pt);
                if d < best_hover_dist {
                    best_hover_dist = d;
                    hovered_shot = Some(shot);
                }
            }
        }

        // 点击选中最近子弹
        if response.clicked() {
            if let Some(shot) = hovered_shot {
                clicked_shot_id = Some(shot.shot_id);
            }
        }
        if let Some(id) = clicked_shot_id {
            *ctx_state.selected_shot_id = Some(id);
        }

        // 5. 绘制命中质心 (青色十字) 与脱靶质心 (橙色菱形)
        let hc = &report.accuracy_heatmap.hit_centroid;
        let hc_pos = Pos2::new(
            center.x + hc.u.clamp(-2.4, 2.4) * r_unit,
            center.y - hc.v.clamp(-2.4, 2.4) * r_unit,
        );
        draw_cross_marker(&painter, hc_pos, 6.5, Stroke::new(2.0, palette::CYAN));

        let mc = &report.accuracy_heatmap.miss_centroid;
        let mc_pos = Pos2::new(
            center.x + mc.u.clamp(-2.4, 2.4) * r_unit,
            center.y - mc.v.clamp(-2.4, 2.4) * r_unit,
        );
        draw_diamond_marker(&painter, mc_pos, 6.0, palette::ORANGE);

        // 悬停提示
        if let Some(shot) = hovered_shot {
            response.on_hover_ui_at_pointer(|ui| {
                render_shot_tooltip(ui, shot);
            });
        }
    }
}

fn draw_radial_zone_bars(ui: &mut egui::Ui, report: &AiCoachSessionReport) {
    if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
        ui.label(
            RichText::new("⚠ RawInput 离线回填会话无 3D 靶点坐标，径向五环占比不可用（原始 JSON 中 bullseye=100% 为全零坐标占位，切勿作为真实靶心率）。")
                .size(11.5)
                .color(palette::AMBER),
        );
        return;
    }
    let rz = &report.accuracy_heatmap.radial_zone_pct;
    let zones: [(&str, f32, Color32); 5] = [
        ("靶心 (0 ~ 0.33R)", rz.bullseye_0_to_0_33, palette::CYAN),
        ("内环 (0.33 ~ 0.66R)", rz.inner_ring_0_33_to_0_66, palette::GREEN),
        ("边缘 (0.66 ~ 1.0R)", rz.outer_edge_0_66_to_1_0, palette::TEAL),
        ("近距脱靶 (1.0 ~ 1.5R)", rz.near_miss_1_0_to_1_5, palette::AMBER),
        ("远距脱靶 (> 1.5R)", rz.far_miss_gt_1_5, palette::RED),
    ];

    for (label, pct, color) in zones {
        ui.horizontal(|ui| {
            ui.add_sized(
                [140.0, 18.0],
                egui::Label::new(RichText::new(label).size(11.5).color(palette::TEXT_SECONDARY)),
            );
            let bar_w = (ui.available_width() - 52.0).max(60.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 14.0), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(rect, Rounding::same(4.0), palette::BG_ROOT);
            let frac = (pct / 100.0).clamp(0.0, 1.0);
            let fill_rect = Rect::from_min_size(rect.min, Vec2::new(rect.width() * frac, rect.height()));
            painter.rect_filled(fill_rect, Rounding::same(4.0), color);
            ui.label(
                RichText::new(format!("{:.1}%", pct))
                    .size(11.5)
                    .strong()
                    .color(color),
            );
        });
        ui.add_space(4.0);
    }
}

fn draw_quadrant_matrix(ui: &mut egui::Ui, report: &AiCoachSessionReport) {
    if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
        ui.label(
            RichText::new("⚠ RawInput 离线回填会话无 3D 靶点坐标，四象限分布不可用（原始 JSON 中右上象限=100% 为 (0,0) 边界归类占位）。")
                .size(11.5)
                .color(palette::AMBER),
        );
        return;
    }
    let q = &report.accuracy_heatmap.quadrant_distribution_pct;
    let max_q = q
        .top_left
        .max(q.top_right)
        .max(q.bottom_left)
        .max(q.bottom_right)
        .max(1.0);

    let cells: [[(&str, f32); 2]; 2] = [
        [("左上 (TL)", q.top_left), ("右上 (TR)", q.top_right)],
        [("左下 (BL)", q.bottom_left), ("右下 (BR)", q.bottom_right)],
    ];

    for row in cells {
        ui.columns(2, |cols| {
            for (idx, (name, pct)) in row.iter().enumerate() {
                let intensity = (*pct / max_q).clamp(0.0, 1.0);
                let bg = lerp_color(
                    Color32::from_rgb(22, 30, 44),
                    Color32::from_rgb(30, 88, 128),
                    intensity,
                );
                egui::Frame::none()
                    .fill(bg)
                    .stroke(Stroke::new(
                        1.0,
                        if intensity > 0.85 {
                            palette::CYAN
                        } else {
                            palette::BORDER
                        },
                    ))
                    .rounding(Rounding::same(6.0))
                    .inner_margin(Margin::symmetric(10.0, 8.0))
                    .show(&mut cols[idx], |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(*name)
                                    .size(11.5)
                                    .color(palette::TEXT_SECONDARY),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!("{:.1}%", pct))
                                        .size(15.0)
                                        .strong()
                                        .color(palette::TEXT_PRIMARY),
                                );
                            });
                        });
                    });
            }
        });
        ui.add_space(6.0);
    }
}

fn draw_centroid_diagnosis(ui: &mut egui::Ui, report: &AiCoachSessionReport) {
    let hm = &report.accuracy_heatmap;
    let hc = &hm.hit_centroid;
    let mc = &hm.miss_centroid;
    let std = &hm.spread_std;

    egui::Grid::new("centroid_metrics_grid")
        .num_columns(3)
        .spacing([14.0, 6.0])
        .show(ui, |ui| {
            ui.label(RichText::new("命中质心 (u, v)").size(11.5).color(palette::TEXT_SECONDARY));
            ui.label(
                RichText::new(format!("({:+.3}, {:+.3})", hc.u, hc.v))
                    .size(12.5)
                    .strong()
                    .color(palette::CYAN),
            );
            ui.label(
                RichText::new(describe_offset_quadrant(hc.u, hc.v, 0.08))
                    .size(11.5)
                    .color(palette::TEXT_MUTED),
            );
            ui.end_row();

            ui.label(RichText::new("脱靶质心 (u, v)").size(11.5).color(palette::TEXT_SECONDARY));
            ui.label(
                RichText::new(format!("({:+.3}, {:+.3})", mc.u, mc.v))
                    .size(12.5)
                    .strong()
                    .color(palette::ORANGE),
            );
            ui.label(
                RichText::new(describe_offset_quadrant(mc.u, mc.v, 0.15))
                    .size(11.5)
                    .color(palette::AMBER),
            );
            ui.end_row();

            ui.label(RichText::new("1σ 散布标准差").size(11.5).color(palette::TEXT_SECONDARY));
            ui.label(
                RichText::new(format!("σu = {:.3}   σv = {:.3}", std.u_std, std.v_std))
                    .size(12.5)
                    .strong()
                    .color(palette::TEXT_PRIMARY),
            );
            let anisotropy_note = if std.u_std > std.v_std * 1.25 {
                "水平散布偏宽"
            } else if std.v_std > std.u_std * 1.25 {
                "垂直散布偏宽"
            } else {
                "水平/垂直散布均衡"
            };
            ui.label(RichText::new(anisotropy_note).size(11.5).color(palette::TEXT_MUTED));
            ui.end_row();
        });

    ui.add_space(6.0);
    let diag_text = build_spatial_diagnosis_text(report);
    egui::Frame::none()
        .fill(palette::BG_ROOT)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(6.0))
        .inner_margin(Margin::symmetric(10.0, 7.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!("诊断: {}", diag_text))
                    .size(11.5)
                    .color(palette::TEXT_PRIMARY),
            );
            ui.label(
                RichText::new(format!("坐标系: {}", hm.coordinate_system))
                    .size(10.0)
                    .color(palette::TEXT_MUTED),
            );
        });
}

// ============================================================================
// Tab 2: 八方向极坐标雷达与各向异性矩阵 (8-Way Polar & Anisotropy Matrix)
// ============================================================================

struct Polar8WayTab {
    selected_metric: PolarMetric,
    overlay_over_under: bool,
}

impl Default for Polar8WayTab {
    fn default() -> Self {
        Self {
            selected_metric: PolarMetric::Accuracy,
            overlay_over_under: false,
        }
    }
}

impl TelemetryTab for Polar8WayTab {
    fn name(&self) -> &'static str {
        "2. 8-Way Polar & Matrix"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        _ctx_state: &mut TabSharedContext<'_>,
    ) {
        if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
            render_backfill_warning_banner(
                ui,
                "RawInput 离线回填模式说明 (8 方向极坐标与各向异性矩阵)",
                "本局无 3D 靶面落点 (u_norm/v_norm=0)，但 8 方向拉枪扇区、峰值角速度、路径直度效率与过冲/不足率均由真实 1000Hz/125Hz RawInput 鼠标轨迹与官方命中事件解算，可正常参考。",
            );
            ui.add_space(8.0);
        }
        let aniso = &report.directional_anisotropy_8way;
        let sectors: [(&str, f32, &DirectionalSectorStats); 8] = [
            ("E", 0.0, &aniso.e),
            ("NE", 45.0, &aniso.ne),
            ("N", 90.0, &aniso.n),
            ("NW", 135.0, &aniso.nw),
            ("W", 180.0, &aniso.w),
            ("SW", 225.0, &aniso.sw),
            ("S", 270.0, &aniso.s),
            ("SE", 315.0, &aniso.se),
        ];

        ui.columns(2, |cols| {
            // 左侧：八方向极坐标雷达图
            render_section_card(&mut cols[0], "八方向极坐标雷达图 (8-Way Polar Radar)", |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(
                        &mut self.overlay_over_under,
                        "双层叠加对比 (Overshoot% 红 vs Undershoot% 琥珀)",
                    );
                });
                ui.add_space(4.0);

                if !self.overlay_over_under {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                        for m in [
                            PolarMetric::Accuracy,
                            PolarMetric::Overshoot,
                            PolarMetric::Undershoot,
                            PolarMetric::PeakVel,
                            PolarMetric::PathEff,
                            PolarMetric::SampleCount,
                        ] {
                            let active = self.selected_metric == m;
                            if ui
                                .selectable_label(
                                    active,
                                    RichText::new(m.label()).size(11.5).color(if active {
                                        m.color()
                                    } else {
                                        palette::TEXT_SECONDARY
                                    }),
                                )
                                .clicked()
                            {
                                self.selected_metric = m;
                            }
                        }
                    });
                } else {
                    ui.horizontal(|ui| {
                        render_legend_dot(ui, palette::RED, "过冲率 Overshoot%");
                        render_legend_dot(ui, palette::AMBER, "不足率 Undershoot%");
                    });
                }

                ui.add_space(6.0);
                self.draw_polar_radar(ui, &sectors);
            });

            // 右侧：八方向全指标对比矩阵表 & 弱项诊断
            cols[1].vertical(|ui| {
                render_section_card(ui, "八方向全指标对比矩阵 (Directional Anisotropy Matrix)", |ui| {
                    draw_anisotropy_table(ui, &sectors);
                });

                ui.add_space(10.0);

                render_section_card(ui, "各向异性弱项自动诊断", |ui| {
                    draw_anisotropy_diagnosis(ui, &sectors);
                });
            });
        });
    }
}

impl Polar8WayTab {
    fn draw_polar_radar(
        &self,
        ui: &mut egui::Ui,
        sectors: &[(&str, f32, &DirectionalSectorStats); 8],
    ) {
        let avail = ui.available_width().clamp(300.0, 520.0);
        let (response, painter) = ui.allocate_painter(Vec2::splat(avail), Sense::hover());
        let rect = response.rect;
        let center = rect.center();
        let radius = avail * 0.36;

        painter.rect_filled(rect, Rounding::same(8.0), Color32::from_rgb(14, 18, 26));
        painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

        // 4 层同心网格环
        let grid_stroke = Stroke::new(0.8, Color32::from_rgba_unmultiplied(100, 116, 139, 75));
        for ring in 1..=4 {
            let r = radius * (ring as f32 / 4.0);
            painter.circle_stroke(center, r, grid_stroke);
        }

        // 8 条放射轴与方向名
        for &(name, deg, _) in sectors {
            let rad = deg.to_radians();
            let end = Pos2::new(center.x + rad.cos() * radius, center.y - rad.sin() * radius);
            painter.line_segment([center, end], grid_stroke);

            let lbl_pos = Pos2::new(
                center.x + rad.cos() * (radius + 20.0),
                center.y - rad.sin() * (radius + 20.0),
            );
            painter.text(
                lbl_pos,
                Align2::CENTER_CENTER,
                name,
                FontId::proportional(12.0),
                palette::TEXT_PRIMARY,
            );
        }

        if self.overlay_over_under {
            let max_val = sectors
                .iter()
                .map(|(_, _, s)| s.overshoot_pct.max(s.undershoot_pct))
                .fold(20.0_f32, f32::max)
                .min(100.0);
            let scale_max = ((max_val / 10.0).ceil() * 10.0).clamp(20.0, 100.0);

            draw_radar_ring_scale_labels(&painter, center, radius, scale_max, "%");

            let over_vals: [f32; 8] = std::array::from_fn(|i| sectors[i].2.overshoot_pct);
            let under_vals: [f32; 8] = std::array::from_fn(|i| sectors[i].2.undershoot_pct);

            draw_radar_polygon(&painter, center, radius, scale_max, &over_vals, palette::RED);
            draw_radar_polygon(&painter, center, radius, scale_max, &under_vals, palette::AMBER);
        } else {
            let vals: [f32; 8] =
                std::array::from_fn(|i| self.selected_metric.extract(sectors[i].2));
            let scale_max = self.selected_metric.fixed_max().unwrap_or_else(|| {
                let m = vals.iter().copied().fold(1.0_f32, f32::max);
                (m * 1.15).max(1.0)
            });
            let unit = match self.selected_metric {
                PolarMetric::PeakVel => "°/s",
                PolarMetric::SampleCount => "",
                _ => "%",
            };
            draw_radar_ring_scale_labels(&painter, center, radius, scale_max, unit);
            draw_radar_polygon(
                &painter,
                center,
                radius,
                scale_max,
                &vals,
                self.selected_metric.color(),
            );
        }

        // 悬停最近方向提示
        if let Some(hp) = response.hover_pos() {
            let v = hp - center;
            if v.length() > 10.0 && v.length() <= radius + 35.0 {
                let mut deg = (-v.y).atan2(v.x).to_degrees();
                if deg < 0.0 {
                    deg += 360.0;
                }
                let idx = (((deg + 22.5) / 45.0).floor() as usize) % 8;
                let (dir_name, _, st) = sectors[idx];
                response.on_hover_ui_at_pointer(|ui| {
                    ui.label(
                        RichText::new(format!("方向 {}  (样本 {} 发)", dir_name, st.count))
                            .strong()
                            .color(palette::CYAN),
                    );
                    ui.label(format!("命中率: {:.1}%", st.acc_pct));
                    ui.label(format!(
                        "过冲: {:.1}%  |  不足: {:.1}%",
                        st.overshoot_pct, st.undershoot_pct
                    ));
                    ui.label(format!("峰值角速度: {:.1} °/s", st.avg_peak_vel));
                    ui.label(format!("路径直度效率: {:.1}%", st.path_eff * 100.0));
                });
            }
        }
    }
}

fn draw_radar_ring_scale_labels(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    scale_max: f32,
    unit: &str,
) {
    for ring in [2, 4] {
        let frac = ring as f32 / 4.0;
        let val = scale_max * frac;
        let p = Pos2::new(center.x + 4.0, center.y - radius * frac);
        painter.text(
            p,
            Align2::LEFT_BOTTOM,
            format!("{:.0}{}", val, unit),
            FontId::proportional(9.5),
            palette::TEXT_MUTED,
        );
    }
}

fn draw_radar_polygon(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    scale_max: f32,
    values: &[f32; 8],
    color: Color32,
) {
    let mut pts = [Pos2::ZERO; 8];
    for i in 0..8 {
        let deg = (i as f32) * 45.0;
        let rad = deg.to_radians();
        let norm = (values[i] / scale_max.max(1e-5)).clamp(0.0, 1.0);
        let r = radius * norm;
        pts[i] = Pos2::new(center.x + rad.cos() * r, center.y - rad.sin() * r);
    }

    // 用扇形三角剖分绘制半透明填充，避免凹多边形渲染异常
    let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 46);
    for i in 0..8 {
        let next = (i + 1) % 8;
        painter.add(Shape::convex_polygon(
            vec![center, pts[i], pts[next]],
            fill,
            Stroke::NONE,
        ));
    }

    // 轮廓线与顶点圆点
    for i in 0..8 {
        let next = (i + 1) % 8;
        painter.line_segment([pts[i], pts[next]], Stroke::new(2.0, color));
    }
    for p in pts {
        painter.circle_filled(p, 3.8, color);
        painter.circle_stroke(p, 3.8, Stroke::new(1.0, palette::BG_ROOT));
    }
}

fn draw_anisotropy_table(
    ui: &mut egui::Ui,
    sectors: &[(&str, f32, &DirectionalSectorStats); 8],
) {
    let min_acc_idx = sectors
        .iter()
        .enumerate()
        .filter(|(_, (_, _, s))| s.count > 0)
        .min_by(|a, b| a.1 .2.acc_pct.total_cmp(&b.1 .2.acc_pct))
        .map(|(i, _)| i);

    let max_over_idx = sectors
        .iter()
        .enumerate()
        .filter(|(_, (_, _, s))| s.count > 0)
        .max_by(|a, b| a.1 .2.overshoot_pct.total_cmp(&b.1 .2.overshoot_pct))
        .map(|(i, _)| i);

    egui::Grid::new("anisotropy_matrix_grid")
        .striped(true)
        .spacing([12.0, 7.0])
        .show(ui, |ui| {
            for h in [
                "方向",
                "样本数",
                "命中率",
                "过冲率",
                "不足率",
                "峰值速度(°/s)",
                "路径效率",
            ] {
                ui.label(RichText::new(h).size(11.5).strong().color(palette::CYAN));
            }
            ui.end_row();

            for (idx, (dir, _, st)) in sectors.iter().enumerate() {
                let is_worst_acc = min_acc_idx == Some(idx);
                let is_worst_over = max_over_idx == Some(idx);

                let dir_label = if is_worst_acc && is_worst_over {
                    format!("{} [!]", dir)
                } else if is_worst_acc {
                    format!("{} ↓", dir)
                } else if is_worst_over {
                    format!("{} ↑", dir)
                } else {
                    (*dir).to_string()
                };

                ui.label(
                    RichText::new(dir_label).strong().color(if is_worst_acc {
                        palette::RED
                    } else if is_worst_over {
                        palette::AMBER
                    } else {
                        palette::TEXT_PRIMARY
                    }),
                );

                ui.label(RichText::new(format!("{}", st.count)).color(palette::TEXT_SECONDARY));

                let acc_color = if is_worst_acc {
                    palette::RED
                } else if st.acc_pct >= 85.0 {
                    palette::GREEN
                } else {
                    palette::TEXT_PRIMARY
                };
                ui.label(
                    RichText::new(format!("{:.1}%", st.acc_pct))
                        .strong()
                        .color(acc_color),
                );

                let over_color = if is_worst_over {
                    palette::RED
                } else if st.overshoot_pct >= 35.0 {
                    palette::AMBER
                } else {
                    palette::TEXT_SECONDARY
                };
                ui.label(
                    RichText::new(format!("{:.1}%", st.overshoot_pct))
                        .strong()
                        .color(over_color),
                );

                ui.label(
                    RichText::new(format!("{:.1}%", st.undershoot_pct))
                        .color(palette::TEXT_SECONDARY),
                );
                ui.label(
                    RichText::new(format!("{:.0}", st.avg_peak_vel)).color(palette::CYAN),
                );
                ui.label(
                    RichText::new(format!("{:.1}%", st.path_eff * 100.0))
                        .color(palette::VIOLET),
                );
                ui.end_row();
            }
        });
}

fn draw_anisotropy_diagnosis(
    ui: &mut egui::Ui,
    sectors: &[(&str, f32, &DirectionalSectorStats); 8],
) {
    let valid: Vec<_> = sectors.iter().filter(|(_, _, s)| s.count > 0).collect();
    if valid.is_empty() {
        ui.label(RichText::new("暂无足够的方向样本数据。").color(palette::TEXT_MUTED));
        return;
    }

    let worst_acc = valid
        .iter()
        .min_by(|a, b| a.2.acc_pct.total_cmp(&b.2.acc_pct))
        .unwrap();
    let best_acc = valid
        .iter()
        .max_by(|a, b| a.2.acc_pct.total_cmp(&b.2.acc_pct))
        .unwrap();
    let worst_over = valid
        .iter()
        .max_by(|a, b| a.2.overshoot_pct.total_cmp(&b.2.overshoot_pct))
        .unwrap();
    let worst_eff = valid
        .iter()
        .min_by(|a, b| a.2.path_eff.total_cmp(&b.2.path_eff))
        .unwrap();

    ui.label(
        RichText::new(format!(
            "• 命中率最弱扇区：{} ({:.1}%, 样本 {} 发)，较最强方向 {} ({:.1}%) 低 {:.1} 个百分点。",
            worst_acc.0,
            worst_acc.2.acc_pct,
            worst_acc.2.count,
            best_acc.0,
            best_acc.2.acc_pct,
            best_acc.2.acc_pct - worst_acc.2.acc_pct
        ))
        .size(12.0)
        .color(palette::RED),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new(format!(
            "• 过冲最高发扇区：{} (过冲率 {:.1}%，峰值角速度 {:.0}°/s)。建议针对该方向练习减速刹车。",
            worst_over.0, worst_over.2.overshoot_pct, worst_over.2.avg_peak_vel
        ))
        .size(12.0)
        .color(palette::AMBER),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new(format!(
            "• 路径弯曲最明显方向：{} (路径直度 {:.1}%)。",
            worst_eff.0,
            worst_eff.2.path_eff * 100.0
        ))
        .size(12.0)
        .color(palette::TEXT_SECONDARY),
    );
}

// ============================================================================
// Tab 3: 反应漏斗、拉枪动力学与 Fitts's Law 散点图 (Reaction Funnel & Flick Kinetics)
// ============================================================================

struct ReactionFittsTab {
    fitts_y_axis: FittsYAxis,
}

impl Default for ReactionFittsTab {
    fn default() -> Self {
        Self {
            fitts_y_axis: FittsYAxis::LandingRatio,
        }
    }
}

impl TelemetryTab for ReactionFittsTab {
    fn name(&self) -> &'static str {
        "3. Reaction & Fitts's Law"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        // 区块 1：TTK 四段式反应漏斗堆叠条形图 + 均值/中位/P90 卡片
        render_section_card(ui, "区块 1：TTK 四段式反应漏斗 (Reaction Time Funnel)", |ui| {
            draw_reaction_funnel_section(ui, report);
        });

        ui.add_space(10.0);

        // 区块 2：拉枪动力学 KPI 与着陆分类占比条
        render_section_card(ui, "区块 2：拉枪动力学与着陆分类 (Flick Kinetics)", |ui| {
            draw_flick_kinetics_section(ui, report);
        });

        ui.add_space(10.0);

        // 区块 3：Fitts's Law 二维散点分析图
        render_section_card(ui, "区块 3：Fitts's Law 二维散点分析 (点击散点可定位子弹)", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("纵轴指标:").size(12.0).color(palette::TEXT_SECONDARY));
                ui.selectable_value(
                    &mut self.fitts_y_axis,
                    FittsYAxis::LandingRatio,
                    "着陆比例 (landing_ratio)",
                );
                ui.selectable_value(
                    &mut self.fitts_y_axis,
                    FittsYAxis::FlickPlusMicroMs,
                    "拉枪+微调总耗时 (ms)",
                );
                if let Some(sid) = *ctx_state.selected_shot_id {
                    ui.add_space(12.0);
                    render_mini_pill(ui, &format!("已选中 #{}", sid), palette::GOLD);
                    if ui.small_button("在热力图查看").clicked() {
                        *ctx_state.requested_tab = Some(ActiveTabId::Heatmap);
                    }
                    if ui.small_button("在明细表查看").clicked() {
                        *ctx_state.requested_tab = Some(ActiveTabId::TimelineInspector);
                    }
                }
            });
            ui.add_space(6.0);
            self.draw_fitts_scatter(ui, report, ctx_state);
        });
    }
}

fn draw_reaction_funnel_section(ui: &mut egui::Ui, report: &AiCoachSessionReport) {
    let f = &report.reaction_time_funnel_ms;
    let sum = &report.overall_summary;

    let segments: [(&str, f32, Color32); 4] = [
        ("视觉确认 TTFM", f.ttfm_visual_confirmation_avg, palette::CYAN),
        ("主拉枪位移", f.primary_flick_transit_avg, palette::GREEN),
        ("微调修正", f.micro_correction_avg, palette::VIOLET),
        ("扳机确认延迟", f.trigger_confirmation_delay_avg, palette::AMBER),
    ];
    let total = (f.ttfm_visual_confirmation_avg
        + f.primary_flick_transit_avg
        + f.micro_correction_avg
        + f.trigger_confirmation_delay_avg)
        .max(1e-3);

    // 堆叠条形图
    let bar_w = ui.available_width().max(260.0);
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 34.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(bar_rect, Rounding::same(6.0), palette::BG_ROOT);

    let mut cur_x = bar_rect.min.x;
    for (name, ms, color) in segments {
        let frac = (ms / total).clamp(0.0, 1.0);
        let seg_w = bar_rect.width() * frac;
        let seg_rect = Rect::from_min_size(Pos2::new(cur_x, bar_rect.min.y), Vec2::new(seg_w, bar_rect.height()));
        painter.rect_filled(seg_rect, Rounding::same(2.0), color);
        if seg_w >= 62.0 {
            painter.text(
                seg_rect.center(),
                Align2::CENTER_CENTER,
                format!("{:.0}ms ({:.0}%)", ms, frac * 100.0),
                FontId::proportional(11.0),
                Color32::from_rgb(10, 14, 20),
            );
        }
        cur_x += seg_w;
        let _ = name;
    }

    ui.add_space(6.0);
    // 图例与四段精确数值
    ui.horizontal_wrapped(|ui| {
        for (name, ms, color) in segments {
            let pct = (ms / total) * 100.0;
            render_legend_dot(ui, color, &format!("{}: {:.1} ms ({:.1}%)", name, ms, pct));
            ui.add_space(8.0);
        }
    });

    ui.add_space(8.0);
    // TTFS & TTK 均值/中位/P90 卡片
    ui.columns(4, |cols| {
        render_kpi_card(
            &mut cols[0],
            "Total TTFS Avg",
            &format!("{:.1} ms", f.total_ttfs_avg),
            "四段漏斗合计均值",
            palette::CYAN,
        );
        // 0 击杀局（连续跟靶 / 无击杀场景）TTK 无样本，三张卡统一显示「—」并注明原因
        let ttk_valid = ttk_sample_valid(sum.avg_ttk_ms, sum.kills_total);
        let avg_head = if ttk_valid {
            format!("{:.1} ms", sum.avg_ttk_ms)
        } else {
            "—".to_string()
        };
        let med_head = if ttk_valid {
            format!("{:.1} ms", sum.median_ttk_ms)
        } else {
            "—".to_string()
        };
        let p90_head = if ttk_valid {
            format!("{:.1} ms", sum.p90_ttk_ms)
        } else {
            "—".to_string()
        };
        let ttk_note = if ttk_valid {
            "全局平均击杀耗时"
        } else {
            "本局 0 击杀 · 无 TTK 样本"
        };
        render_kpi_card(&mut cols[1], "Avg TTK", &avg_head, ttk_note, palette::GREEN);
        render_kpi_card(
            &mut cols[2],
            "Median TTK",
            &med_head,
            if ttk_valid { "中位击杀耗时 (P50)" } else { "无击杀样本" },
            palette::VIOLET,
        );
        render_kpi_card(
            &mut cols[3],
            "P90 TTK",
            &p90_head,
            if ttk_valid { "长尾 90 分位耗时" } else { "无击杀样本" },
            palette::AMBER,
        );
    });
}

fn draw_flick_kinetics_section(ui: &mut egui::Ui, report: &AiCoachSessionReport) {
    let fk = &report.flick_kinetics;
    let ilc = &fk.initial_landing_classification_pct;

    ui.columns(4, |cols| {
        render_kpi_card(
            &mut cols[0],
            "已分析拉枪总数",
            &format!("{}", fk.total_flicks_analyzed),
            "有效拉枪事件样本",
            palette::TEXT_PRIMARY,
        );
        render_kpi_card(
            &mut cols[1],
            "平均拉枪角度",
            &format!("{:.2}°", fk.avg_flick_angle_deg),
            "目标切换空间角",
            palette::CYAN,
        );
        render_kpi_card(
            &mut cols[2],
            "平均峰值角速度",
            &format!("{:.0} °/s", fk.avg_peak_angular_velocity_deg_s),
            "爆发甩枪角速率",
            palette::GOLD,
        );
        render_kpi_card(
            &mut cols[3],
            "平均微调耗时",
            &format!("{:.1} ms", fk.avg_micro_correction_duration_ms),
            "着陆后精细修正时间",
            palette::VIOLET,
        );
    });

    ui.add_space(8.0);
    // 着陆分类占比条
    let total_ilc = (ilc.on_target_initial + ilc.overshoot + ilc.undershoot).max(1e-3);
    let bar_w = ui.available_width().max(260.0);
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 26.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(bar_rect, Rounding::same(6.0), palette::BG_ROOT);

    let parts = [
        ("一步到位", ilc.on_target_initial, palette::GREEN),
        ("过冲", ilc.overshoot, palette::RED),
        ("不足", ilc.undershoot, palette::AMBER),
    ];
    let mut x = bar_rect.min.x;
    for (name, pct, color) in parts {
        let w = bar_rect.width() * (pct / total_ilc).clamp(0.0, 1.0);
        let r = Rect::from_min_size(Pos2::new(x, bar_rect.min.y), Vec2::new(w, bar_rect.height()));
        painter.rect_filled(r, Rounding::same(2.0), color);
        if w >= 68.0 {
            painter.text(
                r.center(),
                Align2::CENTER_CENTER,
                format!("{} {:.1}%", name, pct),
                FontId::proportional(11.0),
                Color32::from_rgb(10, 14, 20),
            );
        }
        x += w;
    }

    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!(
                "平均过冲幅度: {:.2}°",
                fk.avg_overshoot_magnitude_deg
            ))
            .size(12.0)
            .strong()
            .color(palette::RED),
        );
        ui.add_space(18.0);
        ui.label(
            RichText::new(format!(
                "平均不足幅度: {:.2}°",
                fk.avg_undershoot_magnitude_deg
            ))
            .size(12.0)
            .strong()
            .color(palette::AMBER),
        );
    });
}

impl ReactionFittsTab {
    fn draw_fitts_scatter(
        &self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let width = ui.available_width().max(320.0);
        let height = 270.0;
        let (response, painter) = ui.allocate_painter(Vec2::new(width, height), Sense::click());
        let rect = response.rect;

        painter.rect_filled(rect, Rounding::same(8.0), Color32::from_rgb(14, 18, 26));
        painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

        let plot_rect = Rect::from_min_max(
            Pos2::new(rect.min.x + 54.0, rect.min.y + 18.0),
            Pos2::new(rect.max.x - 18.0, rect.max.y - 34.0),
        );

        if report.shot_events.is_empty() {
            painter.text(
                plot_rect.center(),
                Align2::CENTER_CENTER,
                "暂无逐发事件数据",
                FontId::proportional(13.0),
                palette::TEXT_MUTED,
            );
            return;
        }

        let x_max = report
            .shot_events
            .iter()
            .map(|s| s.flick_angle_deg)
            .fold(10.0_f32, f32::max)
            * 1.08;
        let x_min = 0.0_f32;

        let (y_min, y_max) = match self.fitts_y_axis {
            FittsYAxis::LandingRatio => {
                let raw_max = report
                    .shot_events
                    .iter()
                    .map(|s| s.landing_ratio)
                    .fold(1.5_f32, f32::max);
                (0.0_f32, (raw_max * 1.1).clamp(1.6, 3.0))
            }
            FittsYAxis::FlickPlusMicroMs => {
                let raw_max = report
                    .shot_events
                    .iter()
                    .map(|s| s.primary_flick_ms + s.micro_corr_ms)
                    .fold(100.0_f32, f32::max);
                (0.0_f32, raw_max * 1.12)
            }
        };

        let to_screen = |xv: f32, yv: f32| -> Pos2 {
            let tx = ((xv - x_min) / (x_max - x_min).max(1e-4)).clamp(0.0, 1.0);
            let ty = ((yv - y_min) / (y_max - y_min).max(1e-4)).clamp(0.0, 1.0);
            Pos2::new(
                plot_rect.min.x + tx * plot_rect.width(),
                plot_rect.max.y - ty * plot_rect.height(),
            )
        };

        // 若为 LandingRatio 模式，着色过冲区 (>1.0) 与不足区 (<1.0)
        if self.fitts_y_axis == FittsYAxis::LandingRatio {
            let y1 = to_screen(0.0, 1.0).y;
            let over_rect = Rect::from_min_max(plot_rect.min, Pos2::new(plot_rect.max.x, y1));
            let under_rect = Rect::from_min_max(Pos2::new(plot_rect.min.x, y1), plot_rect.max);
            painter.rect_filled(
                over_rect,
                Rounding::ZERO,
                Color32::from_rgba_unmultiplied(239, 68, 68, 16),
            );
            painter.rect_filled(
                under_rect,
                Rounding::ZERO,
                Color32::from_rgba_unmultiplied(245, 158, 11, 14),
            );
        }

        // 网格线与刻度
        draw_cartesian_grid(
            &painter,
            plot_rect,
            x_min,
            x_max,
            y_min,
            y_max,
            "拉枪角度 (°)",
            match self.fitts_y_axis {
                FittsYAxis::LandingRatio => "着陆比",
                FittsYAxis::FlickPlusMicroMs => "耗时 (ms)",
            },
        );

        // 1.0 理想基准线或线性趋势线
        if self.fitts_y_axis == FittsYAxis::LandingRatio {
            let y1 = to_screen(0.0, 1.0).y;
            draw_dashed_line(
                &painter,
                Pos2::new(plot_rect.min.x, y1),
                Pos2::new(plot_rect.max.x, y1),
                Stroke::new(1.5, palette::CYAN),
                6.0,
                4.0,
            );
            painter.text(
                Pos2::new(plot_rect.max.x - 4.0, y1 - 4.0),
                Align2::RIGHT_BOTTOM,
                "理想着陆 1.0 (上方过冲 / 下方不足)",
                FontId::proportional(10.0),
                palette::CYAN,
            );
        } else {
            // 简单最小二乘线性回归趋势线
            let pts: Vec<(f32, f32)> = report
                .shot_events
                .iter()
                .map(|s| (s.flick_angle_deg, s.primary_flick_ms + s.micro_corr_ms))
                .collect();
            if let Some((slope, intercept)) = linear_regression(&pts) {
                let p0 = to_screen(x_min, intercept + slope * x_min);
                let p1 = to_screen(x_max, intercept + slope * x_max);
                draw_dashed_line(
                    &painter,
                    p0,
                    p1,
                    Stroke::new(1.4, palette::CYAN),
                    6.0,
                    4.0,
                );
                painter.text(
                    Pos2::new(plot_rect.max.x - 4.0, plot_rect.min.y + 4.0),
                    Align2::RIGHT_TOP,
                    format!("线性趋势: {:.1} ms/° + {:.0} ms", slope, intercept),
                    FontId::proportional(10.0),
                    palette::CYAN,
                );
            }
        }

        // 散点绘制与交互
        let hover_pos = response.hover_pos();
        let mut hovered_shot: Option<&ShotEventRecord> = None;
        let mut best_dist = 10.0_f32;

        for shot in &report.shot_events {
            let xv = shot.flick_angle_deg;
            let yv = match self.fitts_y_axis {
                FittsYAxis::LandingRatio => shot.landing_ratio,
                FittsYAxis::FlickPlusMicroMs => shot.primary_flick_ms + shot.micro_corr_ms,
            };
            let pt = to_screen(xv, yv);
            let is_selected = *ctx_state.selected_shot_id == Some(shot.shot_id);
            let color = if self.fitts_y_axis == FittsYAxis::LandingRatio {
                landing_type_color(&shot.landing_type)
            } else if shot.is_hit {
                palette::GREEN
            } else {
                palette::RED
            };

            let r = if is_selected { 5.8 } else { 3.5 };
            painter.circle_filled(pt, r, color.linear_multiply(0.9));
            if is_selected {
                painter.circle_stroke(pt, r + 3.0, Stroke::new(2.0, palette::GOLD));
            }

            if let Some(hp) = hover_pos {
                let d = hp.distance(pt);
                if d < best_dist {
                    best_dist = d;
                    hovered_shot = Some(shot);
                }
            }
        }

        if response.clicked() {
            if let Some(shot) = hovered_shot {
                *ctx_state.selected_shot_id = Some(shot.shot_id);
            }
        }
        if let Some(shot) = hovered_shot {
            response.on_hover_ui_at_pointer(|ui| {
                render_shot_tooltip(ui, shot);
            });
        }
    }
}

// ============================================================================
// Tab 4: 转火、平滑度、点击牵拉罗盘与跟靶/疲劳曲线 (Switching, Mechanics & Fatigue)
// ============================================================================

#[derive(Default)]
struct MechanicsFatigueTab;

impl TelemetryTab for MechanicsFatigueTab {
    fn name(&self) -> &'static str {
        "4. Switching, Mechanics & Fatigue"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        _ctx_state: &mut TabSharedContext<'_>,
    ) {
        // 区块 1：转火效率三要素卡片 (target_switching)
        render_section_card(ui, "区块 1：转火效率三要素 (Target Switching)", |ui| {
            let sw = &report.target_switching;
            ui.columns(3, |cols| {
                let eff_pct = sw.avg_path_efficiency_ratio * 100.0;
                render_kpi_card(
                    &mut cols[0],
                    "路径直度效率 (Path Efficiency)",
                    &format!("{:.1}%", eff_pct),
                    &format!("原始比值 {:.3} (越接近 100% 越笔直)", sw.avg_path_efficiency_ratio),
                    if eff_pct >= 88.0 {
                        palette::GREEN
                    } else if eff_pct >= 78.0 {
                        palette::CYAN
                    } else {
                        palette::AMBER
                    },
                );
                render_kpi_card(
                    &mut cols[1],
                    "停火转移迟滞 (Overkill Stop Delay)",
                    &format!("{:.1} ms", sw.avg_overkill_stop_delay_ms),
                    "击杀后停止多余开火并切靶的耗时",
                    if sw.avg_overkill_stop_delay_ms <= 60.0 {
                        palette::GREEN
                    } else if sw.avg_overkill_stop_delay_ms <= 120.0 {
                        palette::AMBER
                    } else {
                        palette::RED
                    },
                );
                render_kpi_card(
                    &mut cols[2],
                    "最近邻目标路由最优率",
                    &format!("{:.1}%", sw.nearest_neighbor_selection_optimality_pct),
                    "优先选择最近目标的决策比例",
                    palette::VIOLET,
                );
            });
        });

        ui.add_space(10.0);

        // 区块 2：平滑度、生理震颤与点击瞬间肌肉牵拉罗盘
        render_section_card(
            ui,
            "区块 2：平滑度、高频震颤与点击前 12ms 肌肉牵拉罗盘 (Smoothness & Click Disturbance)",
            |ui| {
                let sm = &report.smoothness_and_mechanics;
                let cd = &sm.click_disturbance;
                let tremor_alert = sm.high_freq_tremor_8_25hz_power_ratio > 0.18;

                ui.columns(2, |cols| {
                    cols[0].vertical(|ui| {
                        render_kpi_card(
                            ui,
                            "对数无量纲急动度 (LDLJ)",
                            &format!("{:.3}", sm.log_dimensionless_jerk_avg),
                            "数值越接近 0 表示轨迹越平滑流畅",
                            palette::CYAN,
                        );
                        ui.add_space(8.0);
                        render_kpi_card(
                            ui,
                            "稳态速度变异系数 (Velocity CV)",
                            &format!("{:.3}", sm.velocity_cv_steady),
                            "越低表示匀速段速度控制越稳定",
                            palette::TEAL,
                        );
                        ui.add_space(8.0);
                        render_kpi_card(
                            ui,
                            "8-25Hz 高频生理震颤功率比",
                            &format!("{:.3}", sm.high_freq_tremor_8_25hz_power_ratio),
                            if tremor_alert {
                                "⚠ 超过 0.18 预警阈值！建议检查握鼠张力或垫面摩擦"
                            } else {
                                "处于正常范围 (≤ 0.18)"
                            },
                            if tremor_alert {
                                palette::RED
                            } else {
                                palette::GREEN
                            },
                        );
                    });

                    // 右侧：自绘「点击前 12ms 肌肉牵拉矢量罗盘」
                    cols[1].vertical(|ui| {
                        draw_click_pull_compass(
                            ui,
                            &cd.dominant_pull_direction,
                            cd.avg_pre_click_12ms_drift_norm,
                            cd.click_tension_induced_misses_count,
                        );
                    });
                });
            },
        );

        ui.add_space(10.0);

        // 区块 3：跟靶同步动力学 (tracking_analysis)
        render_section_card(ui, "区块 3：跟靶同步动力学 (Tracking Analysis)", |ui| {
            draw_tracking_analysis_section(ui, report);
        });

        ui.add_space(10.0);

        // 区块 4：局内分段疲劳走势 (intra_run_fatigue_segments)
        render_section_card(ui, "区块 4：局内分段疲劳走势 (Intra-Run Fatigue Segments)", |ui| {
            draw_fatigue_segments_section(ui, &report.intra_run_fatigue_segments);
        });
    }
}

fn draw_click_pull_compass(
    ui: &mut egui::Ui,
    dominant_dir: &str,
    avg_drift_norm: f32,
    tension_misses: u32,
) {
    ui.horizontal(|ui| {
        let compass_size = 195.0;
        let (resp, painter) = ui.allocate_painter(Vec2::splat(compass_size), Sense::hover());
        let rect = resp.rect;
        let center = rect.center();
        let radius = compass_size * 0.39;

        painter.rect_filled(rect, Rounding::same(8.0), Color32::from_rgb(14, 18, 26));
        painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

        // 刻度环
        painter.circle_stroke(center, radius, Stroke::new(1.2, palette::BORDER));
        painter.circle_stroke(
            center,
            radius * 0.5,
            Stroke::new(0.9, Color32::from_rgba_unmultiplied(100, 116, 139, 80)),
        );
        // 0.15R 警戒环（满量程按 0.30R 映射）
        draw_dashed_circle(
            &painter,
            center,
            radius * 0.5,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(239, 68, 68, 120)),
            36,
        );

        // 十字准星
        let cross = Stroke::new(0.9, Color32::from_rgba_unmultiplied(148, 163, 184, 70));
        painter.line_segment(
            [Pos2::new(center.x - radius, center.y), Pos2::new(center.x + radius, center.y)],
            cross,
        );
        painter.line_segment(
            [Pos2::new(center.x, center.y - radius), Pos2::new(center.x, center.y + radius)],
            cross,
        );

        // 方位标签
        for (lbl, dx, dy) in [("N", 0.0, -1.0), ("S", 0.0, 1.0), ("E", 1.0, 0.0), ("W", -1.0, 0.0)] {
            painter.text(
                Pos2::new(center.x + dx * (radius + 11.0), center.y + dy * (radius + 11.0)),
                Align2::CENTER_CENTER,
                lbl,
                FontId::proportional(10.0),
                palette::TEXT_MUTED,
            );
        }

        // 绘制牵拉矢量箭头
        if let Some((ux, uy)) = parse_pull_direction_vec(dominant_dir) {
            let norm_mag = (avg_drift_norm / 0.30).clamp(0.18, 1.0);
            let arrow_len = radius * norm_mag;
            // uy 向上为正 -> 屏幕 y 向下，故取 -uy
            let tip = Pos2::new(center.x + ux * arrow_len, center.y - uy * arrow_len);
            let vec_color = if avg_drift_norm > 0.15 {
                palette::RED
            } else if avg_drift_norm > 0.08 {
                palette::AMBER
            } else {
                palette::CYAN
            };
            draw_arrow(&painter, center, tip, Stroke::new(2.6, vec_color), 8.5);
        }
        painter.circle_filled(center, 3.5, palette::TEXT_PRIMARY);

        ui.add_space(10.0);
        ui.vertical(|ui| {
            ui.label(
                RichText::new("点击前 12ms 牵拉诊断")
                    .size(13.0)
                    .strong()
                    .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!("主导牵拉方向: {}", dominant_dir))
                    .size(12.0)
                    .strong()
                    .color(palette::AMBER),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!("平均点击漂移: {:.3} R", avg_drift_norm))
                    .size(12.0)
                    .color(if avg_drift_norm > 0.15 {
                        palette::RED
                    } else {
                        palette::CYAN
                    }),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!("牵拉致空枪次数: {} 次", tension_misses))
                    .size(12.5)
                    .strong()
                    .color(if tension_misses > 0 {
                        palette::RED
                    } else {
                        palette::GREEN
                    }),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(
                    "提示：点击瞬间手掌或食指发力易导致准星偏离靶心，虚线圆代表 0.15R 警戒线。",
                )
                .size(10.5)
                .color(palette::TEXT_MUTED),
            );
        });
    });
}

fn draw_tracking_analysis_section(ui: &mut egui::Ui, report: &AiCoachSessionReport) {
    let tr = &report.tracking_analysis;
    if !tr.applicable {
        egui::Frame::none()
            .fill(palette::BG_ROOT)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(6.0))
            .inner_margin(Margin::symmetric(14.0, 12.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("当前为点击/甩枪类场景，未触发持续 >300ms 的移动跟靶段")
                        .size(12.5)
                        .color(palette::TEXT_MUTED),
                );
            });
        return;
    }

    // 速度增益仪表条 (范围 0.5 ~ 1.5，中心 1.0 为完美同步)
    ui.label(
        RichText::new(format!(
            "速度增益 (Velocity Gain Mean): {:.3}  {}",
            tr.velocity_gain_mean,
            match tr.velocity_gain_p25_p75 {
                Some([p25, p75]) => format!("[P25–P75: {:.3} ~ {:.3}]", p25, p75),
                None => String::new(),
            }
        ))
        .size(12.5)
        .strong()
        .color(palette::CYAN),
    );
    ui.add_space(4.0);

    let bar_w = ui.available_width().max(260.0);
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 28.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(bar_rect, Rounding::same(6.0), palette::BG_ROOT);
    painter.rect_stroke(bar_rect, Rounding::same(6.0), Stroke::new(1.0, palette::BORDER));

    let map_gain = |g: f32| -> f32 {
        let t = ((g - 0.5) / 1.0).clamp(0.0, 1.0);
        bar_rect.min.x + t * bar_rect.width()
    };

    // P25-P75 四分位区间带
    if let Some([p25, p75]) = tr.velocity_gain_p25_p75 {
        let x0 = map_gain(p25);
        let x1 = map_gain(p75);
        let iqr_rect = Rect::from_min_max(
            Pos2::new(x0.min(x1), bar_rect.min.y + 4.0),
            Pos2::new(x0.max(x1), bar_rect.max.y - 4.0),
        );
        painter.rect_filled(
            iqr_rect,
            Rounding::same(4.0),
            Color32::from_rgba_unmultiplied(56, 189, 248, 80),
        );
    }

    // 1.0 理想参考线
    let x_ideal = map_gain(1.0);
    painter.line_segment(
        [Pos2::new(x_ideal, bar_rect.min.y), Pos2::new(x_ideal, bar_rect.max.y)],
        Stroke::new(1.5, palette::GREEN),
    );

    // Mean 指针
    let x_mean = map_gain(tr.velocity_gain_mean);
    painter.circle_filled(Pos2::new(x_mean, bar_rect.center().y), 6.0, palette::GOLD);
    painter.text(
        Pos2::new(bar_rect.min.x + 6.0, bar_rect.center().y),
        Align2::LEFT_CENTER,
        "0.5 (滞后)",
        FontId::proportional(10.0),
        palette::TEXT_MUTED,
    );
    painter.text(
        Pos2::new(bar_rect.max.x - 6.0, bar_rect.center().y),
        Align2::RIGHT_CENTER,
        "1.5 (超前)",
        FontId::proportional(10.0),
        palette::TEXT_MUTED,
    );

    ui.add_space(8.0);
    ui.columns(3, |cols| {
        render_kpi_card(
            &mut cols[0],
            "折返反应延迟",
            &format!("{:.1} ms", tr.reversal_reaction_latency_ms_avg),
            "目标变向后的平均反应时间",
            palette::AMBER,
        );
        render_kpi_card(
            &mut cols[1],
            "稳态跟靶 RMSE",
            &format!("{:.3}°", tr.steady_state_rmse_deg),
            "匀速段均方根误差角",
            palette::CYAN,
        );
        render_kpi_card(
            &mut cols[2],
            "靶上保持率 (Time on Target)",
            &format!("{:.1}%", tr.time_on_target_pct),
            "准星停留在靶面内的时间占比",
            palette::GREEN,
        );
    });
}

fn draw_fatigue_segments_section(ui: &mut egui::Ui, segments: &[FatigueSegment]) {
    if segments.is_empty() {
        ui.label(RichText::new("暂无局内分段疲劳数据。").color(palette::TEXT_MUTED));
        return;
    }

    let labels: Vec<String> = segments
        .iter()
        .map(|s| format!("{:.0}-{:.0}s", s.window_sec[0], s.window_sec[1]))
        .collect();

    let acc_vals: Vec<f32> = segments.iter().map(|s| s.acc_pct).collect();
    let ttk_vals: Vec<f32> = segments.iter().map(|s| s.avg_ttk_ms).collect();
    let ttfm_vals: Vec<f32> = segments.iter().map(|s| s.ttfm_ms).collect();
    let ldlj_vals: Vec<f32> = segments.iter().map(|s| s.ldlj).collect();

    ui.columns(4, |cols| {
        draw_mini_line_chart(
            &mut cols[0],
            "命中率 acc_pct (%)",
            &labels,
            &acc_vals,
            palette::GREEN,
            "%",
            None,
        );
        draw_mini_line_chart(
            &mut cols[1],
            "平均 TTK (ms)",
            &labels,
            &ttk_vals,
            palette::CYAN,
            "ms",
            None,
        );
        draw_mini_line_chart(
            &mut cols[2],
            "视觉确认 TTFM (ms)",
            &labels,
            &ttfm_vals,
            palette::AMBER,
            "ms",
            None,
        );
        draw_mini_line_chart(
            &mut cols[3],
            "平滑度 LDLJ",
            &labels,
            &ldlj_vals,
            palette::VIOLET,
            "",
            None,
        );
    });
}

// ============================================================================
// Tab 5: 局内 60s 逐发时序波形图与全字段详情表 (Timeline & Shot Inspector)
// ============================================================================

struct TimelineInspectorTab {
    y_axis: TimelineYAxis,
    filter: ShotFilter,
    sort: ShotSort,
    time_window_sec: [f32; 2],
    decimate_waveform: bool,
}

impl Default for TimelineInspectorTab {
    fn default() -> Self {
        Self {
            y_axis: TimelineYAxis::TotalTimeMs,
            filter: ShotFilter::All,
            sort: ShotSort::ByIdAsc,
            time_window_sec: [0.0, 60.0],
            decimate_waveform: true,
        }
    }
}

impl TelemetryTab for TimelineInspectorTab {
    fn name(&self) -> &'static str {
        "5. Timeline & Inspector"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        // 上半部：局内 60 秒逐发时序图（支持时间区间缩放与大体积 Tracking 会话自适应抽稀）
        render_section_card(ui, "局内逐发时序波形图 (Shot-by-Shot Timeline)", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("纵轴指标:").size(12.0).color(palette::TEXT_SECONDARY));
                for mode in [
                    TimelineYAxis::TotalTimeMs,
                    TimelineYAxis::RadialError,
                    TimelineYAxis::LandingRatio,
                    TimelineYAxis::PreClickDrift,
                    TimelineYAxis::FlickAngleDeg,
                ] {
                    ui.selectable_value(&mut self.y_axis, mode, mode.label());
                }
                if report.shot_events.len() > 800 {
                    ui.add_space(8.0);
                    ui.checkbox(&mut self.decimate_waveform, "大样本包络抽稀渲染");
                }
            });
            ui.add_space(4.0);
            let max_dur = (report.session_meta.duration_sec as f32).max(10.0);
            if self.time_window_sec[1] > max_dur + 5.0 || self.time_window_sec[1] <= self.time_window_sec[0] {
                self.time_window_sec = [0.0, max_dur];
            }
            let start_t = self.time_window_sec[0];
            let end_min = (start_t + 1.0).min(max_dur);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("时间轴缩放窗口 (s):").size(11.5).color(palette::TEXT_SECONDARY));
                ui.add(
                    egui::Slider::new(&mut self.time_window_sec[0], 0.0..=(max_dur - 2.0).max(1.0))
                        .text("起点")
                        .fixed_decimals(1),
                );
                ui.add(
                    egui::Slider::new(&mut self.time_window_sec[1], end_min..=max_dur)
                        .text("终点")
                        .fixed_decimals(1),
                );
                if ui.small_button("全时段").clicked() {
                    self.time_window_sec = [0.0, max_dur];
                }
                if max_dur >= 60.0 {
                    if ui.small_button("前20s").clicked() {
                        self.time_window_sec = [0.0, 20.0];
                    }
                    if ui.small_button("中20s").clicked() {
                        self.time_window_sec = [20.0, 40.0];
                    }
                    if ui.small_button("后20s").clicked() {
                        self.time_window_sec = [40.0, max_dur];
                    }
                }
            });
            ui.add_space(6.0);
            self.draw_timeline_chart(ui, report, ctx_state);
        });

        ui.add_space(10.0);

        // 下半部：全字段逐发详情表
        render_section_card(ui, "全字段逐发详情表 (Shot Events Inspector)", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("筛选:").size(12.0).color(palette::TEXT_SECONDARY));
                for f in [
                    ShotFilter::All,
                    ShotFilter::HitsOnly,
                    ShotFilter::MissesOnly,
                    ShotFilter::OvershootOnly,
                    ShotFilter::UndershootOnly,
                    ShotFilter::HighClickDrift,
                ] {
                    ui.selectable_value(&mut self.filter, f, f.label());
                }
                ui.add_space(14.0);
                ui.label(RichText::new("排序:").size(12.0).color(palette::TEXT_SECONDARY));
                for s in [
                    ShotSort::ByIdAsc,
                    ShotSort::ByTotalTimeDesc,
                    ShotSort::ByRadialErrorDesc,
                    ShotSort::ByFlickAngleDesc,
                ] {
                    ui.selectable_value(&mut self.sort, s, s.label());
                }
            });
            ui.add_space(6.0);

            let mut rows: Vec<&ShotEventRecord> = report
                .shot_events
                .iter()
                .filter(|s| self.filter.matches(s))
                .collect();

            match self.sort {
                ShotSort::ByIdAsc => rows.sort_by_key(|s| s.shot_id),
                ShotSort::ByTotalTimeDesc => rows.sort_by(|a, b| {
                    let ta = a.ttfm_ms + a.primary_flick_ms + a.micro_corr_ms + a.trigger_delay_ms;
                    let tb = b.ttfm_ms + b.primary_flick_ms + b.micro_corr_ms + b.trigger_delay_ms;
                    tb.total_cmp(&ta)
                }),
                ShotSort::ByRadialErrorDesc => {
                    rows.sort_by(|a, b| b.r_norm.total_cmp(&a.r_norm))
                }
                ShotSort::ByFlickAngleDesc => {
                    rows.sort_by(|a, b| b.flick_angle_deg.total_cmp(&a.flick_angle_deg))
                }
            }

            ui.label(
                RichText::new(format!(
                    "匹配 {} / {} 发记录",
                    rows.len(),
                    report.shot_events.len()
                ))
                .size(11.0)
                .color(palette::TEXT_MUTED),
            );
            ui.add_space(4.0);

            egui::ScrollArea::both()
                .id_source("shot_events_table_scroll")
                .max_height(340.0)
                .show(ui, |ui| {
                    egui::Grid::new("shot_events_detail_grid")
                        .striped(true)
                        .spacing([10.0, 5.0])
                        .show(ui, |ui| {
                            for h in [
                                "#",
                                "时间(s)",
                                "结果",
                                "(u, v, r)",
                                "靶距/半径(cm)",
                                "拉枪角(°)",
                                "方向",
                                "着陆类型(比例)",
                                "TTFM",
                                "主拉枪",
                                "微调",
                                "扳机",
                                "总耗时",
                                "路径效率",
                                "点击漂移",
                                "定位",
                            ] {
                                ui.label(
                                    RichText::new(h).size(11.0).strong().color(palette::CYAN),
                                );
                            }
                            ui.end_row();

                            for shot in rows.iter().copied().take(600) {
                                let is_sel = *ctx_state.selected_shot_id == Some(shot.shot_id);
                                let total_ms = shot.ttfm_ms
                                    + shot.primary_flick_ms
                                    + shot.micro_corr_ms
                                    + shot.trigger_delay_ms;

                                let id_color = if is_sel {
                                    palette::GOLD
                                } else {
                                    palette::TEXT_PRIMARY
                                };
                                ui.label(
                                    RichText::new(if is_sel {
                                        format!("▶ {}", shot.shot_id)
                                    } else {
                                        format!("{}", shot.shot_id)
                                    })
                                    .strong()
                                    .color(id_color),
                                );

                                ui.label(format!("{:.2}", shot.t_ms / 1000.0));

                                ui.label(
                                    RichText::new(if shot.is_hit { "HIT" } else { "MISS" })
                                        .strong()
                                        .color(if shot.is_hit {
                                            palette::GREEN
                                        } else {
                                            palette::RED
                                        }),
                                );

                                ui.label(format!(
                                    "({:+.2}, {:+.2}, {:.2})",
                                    shot.u_norm, shot.v_norm, shot.r_norm
                                ));
                                ui.label(format!(
                                    "{:.0}/{:.1}",
                                    shot.target_dist_cm, shot.target_radius_cm
                                ));
                                ui.label(format!("{:.1}°", shot.flick_angle_deg));
                                ui.label(&shot.direction_sector);

                                ui.label(
                                    RichText::new(format!(
                                        "{} ({:.2})",
                                        short_landing_label(&shot.landing_type),
                                        shot.landing_ratio
                                    ))
                                    .color(landing_type_color(&shot.landing_type)),
                                );

                                ui.label(format!("{:.0}", shot.ttfm_ms));
                                ui.label(format!("{:.0}", shot.primary_flick_ms));
                                ui.label(format!("{:.0}", shot.micro_corr_ms));
                                ui.label(format!("{:.0}", shot.trigger_delay_ms));
                                ui.label(
                                    RichText::new(format!("{:.0}ms", total_ms))
                                        .strong()
                                        .color(palette::TEXT_PRIMARY),
                                );
                                ui.label(format!("{:.1}%", shot.path_eff * 100.0));
                                ui.label(
                                    RichText::new(format!("{:.3}R", shot.pre_click_drift_norm))
                                        .color(if shot.pre_click_drift_norm > 0.15 {
                                            palette::RED
                                        } else {
                                            palette::TEXT_SECONDARY
                                        }),
                                );

                                if ui.small_button("定位").clicked() {
                                    *ctx_state.selected_shot_id = Some(shot.shot_id);
                                    *ctx_state.requested_tab = Some(ActiveTabId::Heatmap);
                                }
                                ui.end_row();
                            }
                        });
                });
        });
    }
}

impl TimelineInspectorTab {
    fn draw_timeline_chart(
        &self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let width = ui.available_width().max(320.0);
        let height = 220.0;
        let (response, painter) = ui.allocate_painter(Vec2::new(width, height), Sense::click());
        let rect = response.rect;

        painter.rect_filled(rect, Rounding::same(8.0), Color32::from_rgb(14, 18, 26));
        painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

        let plot_rect = Rect::from_min_max(
            Pos2::new(rect.min.x + 54.0, rect.min.y + 16.0),
            Pos2::new(rect.max.x - 18.0, rect.max.y - 32.0),
        );

        if report.shot_events.is_empty() {
            painter.text(
                plot_rect.center(),
                Align2::CENTER_CENTER,
                "暂无逐发事件数据",
                FontId::proportional(13.0),
                palette::TEXT_MUTED,
            );
            return;
        }

        let full_dur = (report.session_meta.duration_sec as f32)
            .max(
                report
                    .shot_events
                    .iter()
                    .map(|s| (s.t_ms / 1000.0) as f32)
                    .fold(10.0_f32, f32::max),
            )
            .max(1.0);
        let x_min = self.time_window_sec[0].clamp(0.0, full_dur - 0.5);
        let x_max = self.time_window_sec[1].clamp(x_min + 0.5, full_dur);

        // 仅收集当前时间窗口且符合筛选条件的事件
        let mut window_shots: Vec<&ShotEventRecord> = report
            .shot_events
            .iter()
            .filter(|s| {
                let ts = (s.t_ms / 1000.0) as f32;
                ts >= x_min && ts <= x_max && self.filter.matches(s)
            })
            .collect();
        window_shots.sort_by(|a, b| a.t_ms.total_cmp(&b.t_ms));

        let mut y_max = window_shots
            .iter()
            .map(|s| self.y_axis.extract(s))
            .fold(0.5_f32, f32::max)
            * 1.12;
        if let Some((ref_v, _, _)) = self.y_axis.reference_line() {
            y_max = y_max.max(ref_v * 1.25);
        }
        let y_min = 0.0_f32;

        let to_screen = |t_sec: f32, yv: f32| -> Pos2 {
            let tx = ((t_sec - x_min) / (x_max - x_min).max(1e-4)).clamp(0.0, 1.0);
            let ty = ((yv - y_min) / (y_max - y_min).max(1e-4)).clamp(0.0, 1.0);
            Pos2::new(
                plot_rect.min.x + tx * plot_rect.width(),
                plot_rect.max.y - ty * plot_rect.height(),
            )
        };

        draw_cartesian_grid(
            &painter,
            plot_rect,
            x_min,
            x_max,
            y_min,
            y_max,
            "对局时间 (s)",
            self.y_axis.label(),
        );

        // 连续跟靶 / 无击杀场景（光束武器逐 tick 间隔 ~10ms/20ms 或低耗时）自动提示：避免被误读为单发点击反应耗时
        if matches!(self.y_axis, TimelineYAxis::TotalTimeMs) && !window_shots.is_empty() {
            let mut totals: Vec<f32> = window_shots.iter().map(|s| self.y_axis.extract(s)).collect();
            totals.sort_by(|a, b| a.total_cmp(b));
            let med = totals[totals.len() / 2];
            if (report.tracking_analysis.applicable && med < 35.0) || med < 5.0 {
                painter.text(
                    Pos2::new(plot_rect.min.x + 8.0, plot_rect.min.y + 6.0),
                    Align2::LEFT_TOP,
                    format!(
                        "连续跟靶/光束武器：逐 tick 间隔中位 {:.1} ms（非单发点击反应耗时）· 建议切换 r_norm / 拉枪幅度纵轴",
                        med
                    ),
                    FontId::proportional(10.0),
                    palette::TEXT_MUTED,
                );
            }
        }

        // 阈值参考线
        if let Some((ref_v, ref_lbl, ref_col)) = self.y_axis.reference_line() {
            let y_ref = to_screen(x_min, ref_v).y;
            draw_dashed_line(
                &painter,
                Pos2::new(plot_rect.min.x, y_ref),
                Pos2::new(plot_rect.max.x, y_ref),
                Stroke::new(1.4, ref_col),
                6.0,
                4.0,
            );
            painter.text(
                Pos2::new(plot_rect.max.x - 4.0, y_ref - 4.0),
                Align2::RIGHT_BOTTOM,
                ref_lbl,
                FontId::proportional(10.0),
                ref_col,
            );
        }

        // 大体积 Tracking 会话（如 Whisphere 3003 条、SmoothBot 4788 条）自适应抽稀预算
        let n_win = window_shots.len();
        let stride = if self.decimate_waveform && n_win > 600 {
            (n_win / 500).max(1)
        } else {
            1
        };

        let mut prev_pt: Option<Pos2> = None;
        for (idx, shot) in window_shots.iter().enumerate() {
            let is_sel = *ctx_state.selected_shot_id == Some(shot.shot_id);
            if stride > 1 && idx % stride != 0 && !is_sel {
                continue;
            }
            let pt = to_screen((shot.t_ms / 1000.0) as f32, self.y_axis.extract(shot));
            if let Some(pp) = prev_pt {
                painter.line_segment(
                    [pp, pt],
                    Stroke::new(1.1, Color32::from_rgba_unmultiplied(148, 163, 184, 95)),
                );
            }
            prev_pt = Some(pt);
        }

        // 散点与交互
        let hover_pos = response.hover_pos();
        let mut hovered_shot: Option<&ShotEventRecord> = None;
        let mut best_dist = 10.0_f32;

        for (idx, shot) in window_shots.iter().enumerate() {
            let is_sel = *ctx_state.selected_shot_id == Some(shot.shot_id);
            if stride > 1 && idx % stride != 0 && !is_sel {
                continue;
            }
            let pt = to_screen((shot.t_ms / 1000.0) as f32, self.y_axis.extract(shot));
            let col = if shot.is_hit {
                palette::GREEN
            } else {
                palette::RED
            };
            let r = if is_sel { 5.6 } else { 3.3 };
            painter.circle_filled(pt, r, col);
            if is_sel {
                painter.circle_stroke(pt, r + 3.0, Stroke::new(2.0, palette::GOLD));
            }

            if let Some(hp) = hover_pos {
                let d = hp.distance(pt);
                if d < best_dist {
                    best_dist = d;
                    hovered_shot = Some(shot);
                }
            }
        }

        if response.clicked() {
            if let Some(shot) = hovered_shot {
                *ctx_state.selected_shot_id = Some(shot.shot_id);
            }
        }
        if let Some(shot) = hovered_shot {
            response.on_hover_ui_at_pointer(|ui| {
                render_shot_tooltip(ui, shot);
            });
        }
    }
}

// ============================================================================
// Tab 6: 同场景跨局历史进化走势 (Cross-Session Progression)
// ============================================================================

struct ProgressionTab {
    exclude_synthetic_and_empty: bool,
    include_backfill_sessions: bool,
    max_history_runs: usize,
}

impl Default for ProgressionTab {
    fn default() -> Self {
        Self {
            exclude_synthetic_and_empty: true,
            include_backfill_sessions: true,
            max_history_runs: 20,
        }
    }
}

impl TelemetryTab for ProgressionTab {
    fn name(&self) -> &'static str {
        "6. Cross-Session Progression"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let scenario = &report.session_meta.scenario_name;
        let base_scenario = scenario.replace("(Live Capture)", "").trim().to_string();

        ui.horizontal_wrapped(|ui| {
            ui.checkbox(
                &mut self.exclude_synthetic_and_empty,
                "排除 0 发空局与合成演示数据 (live_telemetry_verify / a8f9d2c1e4b5)",
            );
            ui.checkbox(
                &mut self.include_backfill_sessions,
                "包含 RawInput 历史回填会话",
            );
            ui.add_space(8.0);
            ui.label(RichText::new("窗口局数:").size(11.5).color(palette::TEXT_SECONDARY));
            for n in [10usize, 20, 35, 50] {
                if ui
                    .selectable_label(self.max_history_runs == n, format!("近{}局", n))
                    .clicked()
                {
                    self.max_history_runs = n;
                }
            }
        });
        ui.add_space(6.0);

        // 筛选同场景对局（ctx_state.all_sessions 已按 epoch_ms 降序，取最近 N 局后按 epoch_ms 升序排列）
        let mut matched: Vec<&SessionSummaryEntry> = ctx_state
            .all_sessions
            .iter()
            .filter(|s| {
                let s_clean = s.scenario_name.replace("(Live Capture)", "");
                let same_scen = s.scenario_name == *scenario
                    || (!base_scenario.is_empty() && s_clean.trim().eq_ignore_ascii_case(&base_scenario));
                if !same_scen {
                    return false;
                }
                // 若当前选中的就是该文件，始终保留以便在图中高亮定位
                let is_cur = ctx_state
                    .current_session_path
                    .map(|p| p == s.path.as_path())
                    .unwrap_or(false);
                if is_cur {
                    return true;
                }
                if self.exclude_synthetic_and_empty && (s.is_synthetic || s.is_empty_run) {
                    return false;
                }
                if !self.include_backfill_sessions && s.is_backfill {
                    return false;
                }
                true
            })
            .take(self.max_history_runs)
            .collect();
        matched.sort_by(|a, b| {
            a.epoch_ms
                .cmp(&b.epoch_ms)
                .then_with(|| a.modified_epoch_secs.cmp(&b.modified_epoch_secs))
                .then_with(|| a.file_name.cmp(&b.file_name))
        });

        if matched.is_empty() {
            render_section_card(ui, "同场景跨局历史进化走势", |ui| {
                ui.label(
                    RichText::new("尚未扫描到同场景的历史对局文件。")
                        .color(palette::TEXT_MUTED),
                );
            });
            return;
        }

        let current_idx = ctx_state.current_session_path.and_then(|cur| {
            matched
                .iter()
                .position(|s| s.path.as_path() == cur)
        });

        // 顶部：本局 vs 同场景历史均值 vs 历史最佳 (PB) 对比表
        // 均值 / PB 必须排除当前局自身，否则「较均值变化」会被本局稀释
        let mut history_excl: Vec<&SessionSummaryEntry> = matched
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != current_idx)
            .map(|(_, s)| *s)
            .collect();
        if history_excl.is_empty() {
            history_excl = matched.clone();
        }
        render_section_card(
            ui,
            &format!(
                "本局 vs 同场景历史均值 (不含本局) vs 历史最佳 (PB)  —  {} (历史 {} 局)",
                scenario,
                history_excl.len()
            ),
            |ui| {
                draw_progression_comparison_table(ui, report, &history_excl);
            },
        );

        ui.add_space(10.0);

        // 下方：4 张跨局进化折线图（2x2），横轴使用标准化后的 MM-DD HH:MM 时间标签
        let labels: Vec<String> = matched
            .iter()
            .enumerate()
            .map(|(i, s)| format!("#{} {}", i + 1, short_mm_dd_hh_mm(&s.date_label)))
            .collect();

        let scores: Vec<f32> = matched.iter().map(|s| s.official_score).collect();
        let accs: Vec<f32> = matched.iter().map(|s| s.accuracy_pct).collect();
        let ttks: Vec<f32> = matched.iter().map(|s| s.avg_ttk_ms).collect();
        let ont_vals: Vec<f32> = matched.iter().map(|s| s.on_target_initial_pct).collect();
        let over_vals: Vec<f32> = matched.iter().map(|s| s.overshoot_pct).collect();

        let mut clicked_idx: Option<usize> = None;

        ui.columns(2, |cols| {
            render_section_card(&mut cols[0], "① 官方分数 (Official Score) 进化走势", |ui| {
                if let Some(i) = draw_progression_chart(
                    ui,
                    &labels,
                    &scores,
                    None,
                    palette::GOLD,
                    palette::RED,
                    "",
                    current_idx,
                    &matched,
                ) {
                    clicked_idx = Some(i);
                }
            });
            render_section_card(&mut cols[1], "② 命中率 (Accuracy %) 进化走势", |ui| {
                if let Some(i) = draw_progression_chart(
                    ui,
                    &labels,
                    &accs,
                    None,
                    palette::GREEN,
                    palette::RED,
                    "%",
                    current_idx,
                    &matched,
                ) {
                    clicked_idx = Some(i);
                }
            });
        });

        ui.add_space(10.0);

        ui.columns(2, |cols| {
            render_section_card(&mut cols[0], "③ 平均 TTK (Avg TTK ms) 进化走势", |ui| {
                if let Some(i) = draw_progression_chart(
                    ui,
                    &labels,
                    &ttks,
                    None,
                    palette::CYAN,
                    palette::RED,
                    "ms",
                    current_idx,
                    &matched,
                ) {
                    clicked_idx = Some(i);
                }
                if matched
                    .iter()
                    .any(|s| !ttk_sample_valid(s.avg_ttk_ms, s.kills_total))
                {
                    ui.label(
                        RichText::new("※ 0 ms 点 = 该局 0 击杀（无 TTK 样本），不代表 0ms 击杀")
                            .size(10.0)
                            .color(palette::TEXT_MUTED),
                    );
                }
            });
            render_section_card(
                &mut cols[1],
                "④ 一步到位率 (绿) vs 过冲率 (红) 进化走势",
                |ui| {
                    if let Some(i) = draw_progression_chart(
                        ui,
                        &labels,
                        &ont_vals,
                        Some(&over_vals),
                        palette::GREEN,
                        palette::RED,
                        "%",
                        current_idx,
                        &matched,
                    ) {
                        clicked_idx = Some(i);
                    }
                },
            );
        });

        if let Some(idx) = clicked_idx {
            if let Some(entry) = matched.get(idx) {
                *ctx_state.requested_session_path = Some(entry.path.clone());
            }
        }
    }
}

fn draw_progression_comparison_table(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    history: &[&SessionSummaryEntry],
) {
    let n = history.len() as f32;
    let avg_score = history.iter().map(|s| s.official_score).sum::<f32>() / n;
    let pb_score = history
        .iter()
        .map(|s| s.official_score)
        .fold(f32::NEG_INFINITY, f32::max);

    let avg_acc = history.iter().map(|s| s.accuracy_pct).sum::<f32>() / n;
    let pb_acc = history
        .iter()
        .map(|s| s.accuracy_pct)
        .fold(f32::NEG_INFINITY, f32::max);

    // TTK 仅统计含击杀样本的对局：0 击杀局（avg_ttk_ms == 0.0）不得计入均值 / PB
    let ttk_hist = history_ttk_values(history);
    let avg_ttk = if ttk_hist.is_empty() {
        f32::NAN
    } else {
        ttk_hist.iter().sum::<f32>() / ttk_hist.len() as f32
    };
    let pb_ttk = ttk_hist.iter().copied().fold(f32::INFINITY, f32::min);

    let avg_over = history.iter().map(|s| s.overshoot_pct).sum::<f32>() / n;
    let pb_over = history
        .iter()
        .map(|s| s.overshoot_pct)
        .fold(f32::INFINITY, f32::min);

    let avg_ont = history.iter().map(|s| s.on_target_initial_pct).sum::<f32>() / n;
    let pb_ont = history
        .iter()
        .map(|s| s.on_target_initial_pct)
        .fold(f32::NEG_INFINITY, f32::max);

    let avg_ldlj = history.iter().map(|s| s.ldlj).sum::<f32>() / n;
    let pb_ldlj = history
        .iter()
        .map(|s| s.ldlj)
        .fold(f32::NEG_INFINITY, f32::max);

    let avg_eff = history.iter().map(|s| s.path_eff_pct).sum::<f32>() / n;
    let pb_eff = history
        .iter()
        .map(|s| s.path_eff_pct)
        .fold(f32::NEG_INFINITY, f32::max);

    let cur_score = report.session_meta.integrity_check.official_score;
    let cur_acc = report.overall_summary.accuracy_pct;
    let cur_ttk = report.overall_summary.avg_ttk_ms;
    let cur_over = report
        .flick_kinetics
        .initial_landing_classification_pct
        .overshoot;
    let cur_ont = report
        .flick_kinetics
        .initial_landing_classification_pct
        .on_target_initial;
    let cur_ldlj = report.smoothness_and_mechanics.log_dimensionless_jerk_avg;
    let cur_eff = report.target_switching.avg_path_efficiency_ratio * 100.0;

    let cur_ttk_ok = ttk_sample_valid(
        report.overall_summary.avg_ttk_ms,
        report.overall_summary.kills_total,
    );

    // (指标名, 本局, 均值, PB, 单位, 越高越好, 是否有有效样本)
    let rows: [(&str, f32, f32, f32, &str, bool, bool); 7] = [
        ("Official Score", cur_score, avg_score, pb_score, "", true, true),
        ("Accuracy", cur_acc, avg_acc, pb_acc, "%", true, true),
        (
            "Avg TTK",
            cur_ttk,
            avg_ttk,
            pb_ttk,
            " ms",
            false,
            cur_ttk_ok && !ttk_hist.is_empty(),
        ),
        ("Overshoot", cur_over, avg_over, pb_over, "%", false, true),
        ("On-Target Initial", cur_ont, avg_ont, pb_ont, "%", true, true),
        ("LDLJ (平滑度)", cur_ldlj, avg_ldlj, pb_ldlj, "", true, true),
        ("Path Efficiency", cur_eff, avg_eff, pb_eff, "%", true, true),
    ];

    egui::Grid::new("progression_pb_table")
        .striped(true)
        .spacing([22.0, 6.0])
        .show(ui, |ui| {
            for h in ["核心指标", "本局表现", "历史均值", "较均值变化", "历史最佳 (PB)"] {
                ui.label(RichText::new(h).size(11.5).strong().color(palette::CYAN));
            }
            ui.end_row();

            for (name, cur, avg, pb, unit, higher_is_better, available) in rows {
                if !available {
                    // 无有效击杀样本：全部显示「—」，既不参与均值，也不参与 PB 判定
                    ui.label(RichText::new(name).strong().color(palette::TEXT_PRIMARY));
                    ui.label(RichText::new("—").strong().color(palette::TEXT_MUTED));
                    ui.label(RichText::new("—（0 击杀局不计入）").color(palette::TEXT_MUTED));
                    ui.label(RichText::new("—").color(palette::TEXT_MUTED));
                    ui.label(RichText::new("—").strong().color(palette::TEXT_MUTED));
                    ui.end_row();
                    continue;
                }
                let delta = cur - avg;
                let improved = if higher_is_better {
                    delta >= 0.0
                } else {
                    delta <= 0.0
                };
                let is_pb = if higher_is_better {
                    cur >= pb - 1e-4
                } else {
                    cur <= pb + 1e-4
                };

                ui.label(RichText::new(name).strong().color(palette::TEXT_PRIMARY));
                ui.label(
                    RichText::new(format!("{:.2}{}", cur, unit))
                        .strong()
                        .color(if is_pb {
                            palette::GOLD
                        } else {
                            palette::TEXT_PRIMARY
                        }),
                );
                ui.label(
                    RichText::new(format!("{:.2}{}", avg, unit)).color(palette::TEXT_SECONDARY),
                );
                ui.label(
                    RichText::new(format!("{:+.2}{}", delta, unit))
                        .strong()
                        .color(if improved { palette::GREEN } else { palette::RED }),
                );
                ui.label(
                    RichText::new(if is_pb {
                        format!("{:.2}{} ★PB", pb, unit)
                    } else {
                        format!("{:.2}{}", pb, unit)
                    })
                    .strong()
                    .color(palette::GOLD),
                );
                ui.end_row();
            }
        });

        if history
            .iter()
            .any(|s| !ttk_sample_valid(s.avg_ttk_ms, s.kills_total))
        {
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "TTK 有效样本：本局 {}，历史 {}/{} 局；0 击杀局不计入均值与 PB。",
                    if cur_ttk_ok { "有效" } else { "无（0 击杀）" },
                    ttk_hist.len(),
                    history.len()
                ))
                .size(10.5)
                .color(palette::TEXT_MUTED),
            );
        }
}

#[allow(clippy::too_many_arguments)]
fn draw_progression_chart(
    ui: &mut egui::Ui,
    labels: &[String],
    series_a: &[f32],
    series_b: Option<&[f32]>,
    color_a: Color32,
    color_b: Color32,
    unit: &str,
    current_idx: Option<usize>,
    sessions: &[&SessionSummaryEntry],
) -> Option<usize> {
    let width = ui.available_width().max(240.0);
    let height = 185.0;
    let (response, painter) = ui.allocate_painter(Vec2::new(width, height), Sense::click());
    let rect = response.rect;

    painter.rect_filled(rect, Rounding::same(6.0), Color32::from_rgb(14, 18, 26));
    painter.rect_stroke(rect, Rounding::same(6.0), Stroke::new(1.0, palette::BORDER));

    let plot = Rect::from_min_max(
        Pos2::new(rect.min.x + 48.0, rect.min.y + 14.0),
        Pos2::new(rect.max.x - 16.0, rect.max.y - 26.0),
    );

    if series_a.is_empty() {
        return None;
    }

    let mut v_min = series_a.iter().copied().fold(f32::INFINITY, f32::min);
    let mut v_max = series_a.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    if let Some(sb) = series_b {
        for &v in sb {
            v_min = v_min.min(v);
            v_max = v_max.max(v);
        }
    }
    let span = (v_max - v_min).max(1.0);
    let y_min = v_min - span * 0.12;
    let y_max = v_max + span * 0.14;

    let count = series_a.len();
    let map_pt = |idx: usize, val: f32| -> Pos2 {
        let tx = if count <= 1 {
            0.5
        } else {
            idx as f32 / (count - 1) as f32
        };
        let ty = ((val - y_min) / (y_max - y_min).max(1e-4)).clamp(0.0, 1.0);
        Pos2::new(
            plot.min.x + tx * plot.width(),
            plot.max.y - ty * plot.height(),
        )
    };

    // 水平参考网格
    let grid_stroke = Stroke::new(0.7, Color32::from_rgba_unmultiplied(100, 116, 139, 55));
    for step in 0..=3 {
        let frac = step as f32 / 3.0;
        let y = plot.max.y - frac * plot.height();
        painter.line_segment([Pos2::new(plot.min.x, y), Pos2::new(plot.max.x, y)], grid_stroke);
        let val = y_min + frac * (y_max - y_min);
        painter.text(
            Pos2::new(plot.min.x - 4.0, y),
            Align2::RIGHT_CENTER,
            format!("{:.0}{}", val, unit),
            FontId::proportional(9.5),
            palette::TEXT_MUTED,
        );
    }

    // 绘制曲线 B（如过冲率）
    if let Some(sb) = series_b {
        for i in 0..sb.len().saturating_sub(1) {
            painter.line_segment(
                [map_pt(i, sb[i]), map_pt(i + 1, sb[i + 1])],
                Stroke::new(1.8, color_b),
            );
        }
        for (i, &val) in sb.iter().enumerate() {
            let p = map_pt(i, val);
            let is_cur = current_idx == Some(i);
            painter.circle_filled(p, if is_cur { 5.0 } else { 3.0 }, color_b);
            if is_cur {
                painter.circle_stroke(p, 7.5, Stroke::new(1.8, palette::GOLD));
            }
        }
    }

    // 绘制曲线 A
    for i in 0..series_a.len().saturating_sub(1) {
        painter.line_segment(
            [map_pt(i, series_a[i]), map_pt(i + 1, series_a[i + 1])],
            Stroke::new(2.2, color_a),
        );
    }

    let hover_pos = response.hover_pos();
    let mut hovered_idx: Option<usize> = None;
    let mut best_dx = 14.0_f32;

    for (i, &val) in series_a.iter().enumerate() {
        let p = map_pt(i, val);
        let is_cur = current_idx == Some(i);
        if is_cur {
            painter.circle_filled(
                p,
                9.5,
                Color32::from_rgba_unmultiplied(250, 204, 21, 55),
            );
            painter.circle_filled(p, 5.5, palette::GOLD);
            painter.circle_stroke(p, 6.5, Stroke::new(1.5, palette::BG_ROOT));
        } else {
            painter.circle_filled(p, 3.4, color_a);
        }

        if let Some(hp) = hover_pos {
            let dx = (hp.x - p.x).abs();
            if dx < best_dx && hp.y >= plot.min.y - 10.0 && hp.y <= plot.max.y + 10.0 {
                best_dx = dx;
                hovered_idx = Some(i);
            }
        }
    }

    // 首尾 X 轴标签
    if let Some(first) = labels.first() {
        painter.text(
            Pos2::new(plot.min.x, plot.max.y + 6.0),
            Align2::LEFT_TOP,
            first,
            FontId::proportional(9.5),
            palette::TEXT_MUTED,
        );
    }
    if labels.len() > 1 {
        if let Some(last) = labels.last() {
            painter.text(
                Pos2::new(plot.max.x, plot.max.y + 6.0),
                Align2::RIGHT_TOP,
                last,
                FontId::proportional(9.5),
                palette::TEXT_MUTED,
            );
        }
    }

    if let Some(idx) = hovered_idx {
        let s = sessions[idx];
        let clicked = response.clicked();
        response.on_hover_ui_at_pointer(|ui| {
            ui.label(
                RichText::new(format!("{}  ({})", labels[idx], s.date_label))
                    .strong()
                    .color(palette::GOLD),
            );
            ui.label(format!(
                "Score: {:.1}  |  Kills: {}  |  Acc: {:.1}%",
                s.official_score, s.kills_total, s.accuracy_pct
            ));
            ui.label(if ttk_sample_valid(s.avg_ttk_ms, s.kills_total) {
                format!("Avg TTK: {:.1} ms", s.avg_ttk_ms)
            } else {
                "Avg TTK: —（0 击杀无样本）".to_string()
            });
            ui.label(format!(
                "一步到位: {:.1}%  |  过冲: {:.1}%",
                s.on_target_initial_pct, s.overshoot_pct
            ));
            ui.label(
                RichText::new("点击切换查看该对局")
                    .size(10.5)
                    .color(palette::CYAN),
            );
        });
        if clicked {
            return Some(idx);
        }
    }

    None
}

// ============================================================================
// 通用原生 2D 矢量绘图与 UI 辅助函数
// ============================================================================

fn draw_mini_line_chart(
    ui: &mut egui::Ui,
    title: &str,
    labels: &[String],
    values: &[f32],
    color: Color32,
    unit: &str,
    highlight_idx: Option<usize>,
) {
    egui::Frame::none()
        .fill(palette::BG_ROOT)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(6.0))
        .inner_margin(Margin::symmetric(8.0, 6.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).size(11.5).strong().color(color));
            ui.add_space(4.0);

            let w = ui.available_width().max(120.0);
            let h = 115.0;
            let (resp, painter) = ui.allocate_painter(Vec2::new(w, h), Sense::hover());
            let rect = resp.rect;
            let plot = Rect::from_min_max(
                Pos2::new(rect.min.x + 14.0, rect.min.y + 18.0),
                Pos2::new(rect.max.x - 14.0, rect.max.y - 20.0),
            );

            if values.is_empty() {
                return;
            }

            let v_min = values.iter().copied().fold(f32::INFINITY, f32::min);
            let v_max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let span = (v_max - v_min).max(1.0);
            let y_min = v_min - span * 0.2;
            let y_max = v_max + span * 0.25;

            let n = values.len();
            let map_p = |i: usize, v: f32| -> Pos2 {
                let tx = if n <= 1 {
                    0.5
                } else {
                    i as f32 / (n - 1) as f32
                };
                let ty = ((v - y_min) / (y_max - y_min).max(1e-4)).clamp(0.0, 1.0);
                Pos2::new(
                    plot.min.x + tx * plot.width(),
                    plot.max.y - ty * plot.height(),
                )
            };

            // 折线
            for i in 0..n.saturating_sub(1) {
                painter.line_segment(
                    [map_p(i, values[i]), map_p(i + 1, values[i + 1])],
                    Stroke::new(2.0, color),
                );
            }

            // 点、数值与 X 轴分段标签
            for i in 0..n {
                let p = map_p(i, values[i]);
                let is_hi = highlight_idx == Some(i);
                painter.circle_filled(p, if is_hi { 5.0 } else { 3.5 }, if is_hi { palette::GOLD } else { color });
                painter.text(
                    Pos2::new(p.x, p.y - 7.0),
                    Align2::CENTER_BOTTOM,
                    format!("{:.1}{}", values[i], unit),
                    FontId::proportional(9.5),
                    palette::TEXT_PRIMARY,
                );
                if let Some(lbl) = labels.get(i) {
                    painter.text(
                        Pos2::new(p.x, plot.max.y + 4.0),
                        Align2::CENTER_TOP,
                        lbl,
                        FontId::proportional(9.5),
                        palette::TEXT_MUTED,
                    );
                }
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn draw_cartesian_grid(
    painter: &egui::Painter,
    plot: Rect,
    x_min: f32,
    x_max: f32,
    y_min: f32,
    y_max: f32,
    x_label: &str,
    y_label: &str,
) {
    let grid_stroke = Stroke::new(0.7, Color32::from_rgba_unmultiplied(100, 116, 139, 55));
    let axis_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(148, 163, 184, 120));

    for i in 0..=4 {
        let f = i as f32 / 4.0;
        let y = plot.max.y - f * plot.height();
        painter.line_segment([Pos2::new(plot.min.x, y), Pos2::new(plot.max.x, y)], grid_stroke);
        let yv = y_min + f * (y_max - y_min);
        painter.text(
            Pos2::new(plot.min.x - 5.0, y),
            Align2::RIGHT_CENTER,
            if (y_max - y_min) <= 4.0 {
                format!("{:.2}", yv)
            } else {
                format!("{:.0}", yv)
            },
            FontId::proportional(9.5),
            palette::TEXT_MUTED,
        );

        let x = plot.min.x + f * plot.width();
        painter.line_segment([Pos2::new(x, plot.min.y), Pos2::new(x, plot.max.y)], grid_stroke);
        let xv = x_min + f * (x_max - x_min);
        painter.text(
            Pos2::new(x, plot.max.y + 4.0),
            Align2::CENTER_TOP,
            format!("{:.0}", xv),
            FontId::proportional(9.5),
            palette::TEXT_MUTED,
        );
    }

    painter.line_segment(
        [Pos2::new(plot.min.x, plot.max.y), Pos2::new(plot.max.x, plot.max.y)],
        axis_stroke,
    );
    painter.line_segment(
        [Pos2::new(plot.min.x, plot.min.y), Pos2::new(plot.min.x, plot.max.y)],
        axis_stroke,
    );

    painter.text(
        Pos2::new(plot.center().x, plot.max.y + 18.0),
        Align2::CENTER_TOP,
        x_label,
        FontId::proportional(10.0),
        palette::TEXT_SECONDARY,
    );
    painter.text(
        Pos2::new(plot.min.x + 4.0, plot.min.y - 12.0),
        Align2::LEFT_TOP,
        y_label,
        FontId::proportional(10.0),
        palette::TEXT_SECONDARY,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_annular_sector(
    painter: &egui::Painter,
    center: Pos2,
    r_inner: f32,
    r_outer: f32,
    start_deg: f32,
    end_deg: f32,
    fill: Color32,
    stroke: Stroke,
) {
    let steps = 8usize;
    let mut inner_pts = Vec::with_capacity(steps + 1);
    let mut outer_pts = Vec::with_capacity(steps + 1);

    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let rad = (start_deg + (end_deg - start_deg) * t).to_radians();
        let (c, s) = (rad.cos(), rad.sin());
        inner_pts.push(Pos2::new(center.x + c * r_inner, center.y - s * r_inner));
        outer_pts.push(Pos2::new(center.x + c * r_outer, center.y - s * r_outer));
    }

    for i in 0..steps {
        painter.add(Shape::convex_polygon(
            vec![inner_pts[i], outer_pts[i], outer_pts[i + 1], inner_pts[i + 1]],
            fill,
            Stroke::NONE,
        ));
    }

    for i in 0..steps {
        painter.line_segment([outer_pts[i], outer_pts[i + 1]], stroke);
        painter.line_segment([inner_pts[i], inner_pts[i + 1]], stroke);
    }
    painter.line_segment([inner_pts[0], outer_pts[0]], stroke);
    painter.line_segment([inner_pts[steps], outer_pts[steps]], stroke);
}

fn draw_dashed_line(
    painter: &egui::Painter,
    start: Pos2,
    end: Pos2,
    stroke: Stroke,
    dash_len: f32,
    gap_len: f32,
) {
    let delta = end - start;
    let total_len = delta.length();
    if total_len < 1e-3 {
        return;
    }
    let dir = delta / total_len;
    let mut d = 0.0;
    while d < total_len {
        let seg_end = (d + dash_len).min(total_len);
        painter.line_segment([start + dir * d, start + dir * seg_end], stroke);
        d += dash_len + gap_len;
    }
}

fn draw_dashed_circle(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    stroke: Stroke,
    segments: usize,
) {
    draw_dashed_ellipse(painter, center, radius, radius, stroke, segments);
}

fn draw_dashed_ellipse(
    painter: &egui::Painter,
    center: Pos2,
    rx: f32,
    ry: f32,
    stroke: Stroke,
    segments: usize,
) {
    let n = segments.max(12);
    for i in (0..n).step_by(2) {
        let a0 = (i as f32 / n as f32) * std::f32::consts::TAU;
        let a1 = ((i + 1) as f32 / n as f32) * std::f32::consts::TAU;
        let p0 = Pos2::new(center.x + a0.cos() * rx, center.y - a0.sin() * ry);
        let p1 = Pos2::new(center.x + a1.cos() * rx, center.y - a1.sin() * ry);
        painter.line_segment([p0, p1], stroke);
    }
}

fn draw_cross_marker(painter: &egui::Painter, center: Pos2, half: f32, stroke: Stroke) {
    painter.line_segment(
        [Pos2::new(center.x - half, center.y), Pos2::new(center.x + half, center.y)],
        stroke,
    );
    painter.line_segment(
        [Pos2::new(center.x, center.y - half), Pos2::new(center.x, center.y + half)],
        stroke,
    );
}

fn draw_diamond_marker(painter: &egui::Painter, center: Pos2, r: f32, color: Color32) {
    let pts = vec![
        Pos2::new(center.x, center.y - r),
        Pos2::new(center.x + r, center.y),
        Pos2::new(center.x, center.y + r),
        Pos2::new(center.x - r, center.y),
    ];
    painter.add(Shape::convex_polygon(
        pts,
        color,
        Stroke::new(1.0, palette::BG_ROOT),
    ));
}

fn draw_arrow(
    painter: &egui::Painter,
    origin: Pos2,
    tip: Pos2,
    stroke: Stroke,
    head_len: f32,
) {
    painter.line_segment([origin, tip], stroke);
    let vec = tip - origin;
    let len = vec.length();
    if len < 2.0 {
        return;
    }
    let dir = vec / len;
    let perp = Vec2::new(-dir.y, dir.x);
    let left = tip - dir * head_len + perp * (head_len * 0.55);
    let right = tip - dir * head_len - perp * (head_len * 0.55);
    painter.line_segment([tip, left], stroke);
    painter.line_segment([tip, right], stroke);
}

fn render_section_card(
    ui: &mut egui::Ui,
    title: &str,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(12.0, 10.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(title)
                    .size(13.5)
                    .strong()
                    .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            add_contents(ui);
        });
}

fn render_mini_pill(ui: &mut egui::Ui, text: &str, color: Color32) {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 28);
    egui::Frame::none()
        .fill(bg)
        .stroke(Stroke::new(0.8, Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 110)))
        .rounding(Rounding::same(4.0))
        .inner_margin(Margin::symmetric(6.0, 2.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(10.5).strong().color(color));
        });
}

fn render_legend_dot(ui: &mut egui::Ui, color: Color32, text: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let (r, _) = ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 4.0, color);
        ui.label(RichText::new(text).size(11.0).color(palette::TEXT_SECONDARY));
    });
}

fn render_shot_tooltip(ui: &mut egui::Ui, shot: &ShotEventRecord) {
    let total_ms = shot.ttfm_ms + shot.primary_flick_ms + shot.micro_corr_ms + shot.trigger_delay_ms;
    ui.label(
        RichText::new(format!(
            "Shot #{}  •  {:.2}s  •  {}",
            shot.shot_id,
            shot.t_ms / 1000.0,
            if shot.is_hit { "HIT" } else { "MISS" }
        ))
        .strong()
        .color(if shot.is_hit {
            palette::GREEN
        } else {
            palette::RED
        }),
    );
    ui.label(format!(
        "落点: (u={:+.2}, v={:+.2}, r={:.2}R)  方向: {}",
        shot.u_norm, shot.v_norm, shot.r_norm, shot.direction_sector
    ));
    ui.label(format!(
        "拉枪角: {:.1}°  •  着陆: {} ({:.2})",
        shot.flick_angle_deg, shot.landing_type, shot.landing_ratio
    ));
    ui.label(format!(
        "耗时: {:.0}ms (TTFM {:.0} + 主拉 {:.0} + 微调 {:.0} + 扳机 {:.0})",
        total_ms, shot.ttfm_ms, shot.primary_flick_ms, shot.micro_corr_ms, shot.trigger_delay_ms
    ));
    ui.label(format!(
        "路径效率: {:.1}%  •  点击漂移: {:.3}R",
        shot.path_eff * 100.0,
        shot.pre_click_drift_norm
    ));
}

fn render_error_banner(ui: &mut egui::Ui, err: &str) {
    egui::Frame::none()
        .fill(Color32::from_rgb(55, 22, 26))
        .stroke(Stroke::new(1.0, palette::RED))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::same(14.0))
        .show(ui, |ui| {
            ui.label(RichText::new("报告加载失败").size(15.0).strong().color(palette::RED));
            ui.add_space(4.0);
            ui.label(RichText::new(err).color(palette::TEXT_PRIMARY));
        });
}

fn render_empty_state(ui: &mut egui::Ui, sessions_dir: &Path) {
    ui.centered_and_justified(|ui| {
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("暂无可展示的 KovaaK's 遥测报告")
                    .size(18.0)
                    .strong()
                    .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!("扫描目录: {}", sessions_dir.display()))
                    .size(12.0)
                    .color(palette::TEXT_MUTED),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new("完成一局训练后将自动导出并加载分析报告，或在左侧边栏点击“刷新”。")
                    .size(12.0)
                    .color(palette::TEXT_SECONDARY),
            );
        });
    });
}

// ============================================================================
// 数据计算、文件扫描与字体初始化辅助函数
// ============================================================================

fn scan_sessions_recursive_one_level(root: &Path, out: &mut Vec<SessionSummaryEntry>) {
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
fn ttk_sample_valid(avg_ttk_ms: f32, kills_total: u32) -> bool {
    kills_total > 0 && avg_ttk_ms > 0.0
}

/// 结合总开火数判定 TTK 样本有效性（额外拦截高射速连续光束跟靶局的历史伪击杀样本）。
fn ttk_sample_valid_with_shots(avg_ttk_ms: f32, kills_total: u32, shots_fired: u32) -> bool {
    ttk_sample_valid(avg_ttk_ms, kills_total)
        && !is_legacy_beam_false_kill_sample(shots_fired, kills_total, avg_ttk_ms)
}

/// 从历史列表中提取具备有效击杀样本的 TTK 序列（用于均值 / PB / 走势图）
fn history_ttk_values(history: &[&SessionSummaryEntry]) -> Vec<f32> {
    history
        .iter()
        .filter(|s| ttk_sample_valid(s.avg_ttk_ms, s.kills_total))
        .map(|s| s.avg_ttk_ms)
        .collect()
}

/// 判定当前报告是否为连续光束武器 ~50Hz 批量计数会话
fn is_beam_batched_session(report: &AiCoachSessionReport) -> bool {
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

    Some(SessionSummaryEntry {
        path: path.to_path_buf(),
        file_name,
        scenario_name: hdr.session_meta.scenario_name,
        scenario_hash: hdr.session_meta.scenario_hash,
        timestamp_utc: hdr.session_meta.timestamp_utc,
        epoch_ms,
        date_label,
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

fn matches_query(entry: &SessionSummaryEntry, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    entry.scenario_name.to_lowercase().contains(query_lower)
        || entry.file_name.to_lowercase().contains(query_lower)
        || entry.date_label.to_lowercase().contains(query_lower)
}

fn format_timestamp_short(ts: &str) -> String {
    // 兼容旧毫秒数字串 ("1795372990000") 与新 ISO-8601 ("2026-11-22T18:43:10Z")，统一输出 "YYYY-MM-DD HH:MM"
    if let Some(ms) = parse_timestamp_utc_to_epoch_ms(ts) {
        return format_epoch_ms_short_utc(ms);
    }
    let cleaned = ts.replace('T', " ");
    cleaned.chars().take(16).collect()
}

fn short_mm_dd_hh_mm(date_label: &str) -> String {
    let chars: Vec<char> = date_label.chars().collect();
    if chars.len() >= 16 {
        chars[5..16].iter().collect()
    } else if chars.len() >= 10 {
        chars[5..10].iter().collect()
    } else {
        date_label.to_string()
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}...", collected)
    } else {
        collected
    }
}

fn landing_type_color(landing_type: &str) -> Color32 {
    if landing_type.eq_ignore_ascii_case("ON_TARGET_INITIAL")
        || landing_type.eq_ignore_ascii_case("ON_TARGET")
    {
        palette::GREEN
    } else if landing_type.eq_ignore_ascii_case("OVERSHOOT") {
        palette::RED
    } else if landing_type.eq_ignore_ascii_case("UNDERSHOOT") {
        palette::AMBER
    } else {
        palette::CYAN
    }
}

fn short_landing_label(landing_type: &str) -> &'static str {
    if landing_type.eq_ignore_ascii_case("ON_TARGET_INITIAL")
        || landing_type.eq_ignore_ascii_case("ON_TARGET")
    {
        "一步到位"
    } else if landing_type.eq_ignore_ascii_case("OVERSHOOT") {
        "过冲"
    } else if landing_type.eq_ignore_ascii_case("UNDERSHOOT") {
        "不足"
    } else {
        "其他"
    }
}

fn render_backfill_warning_banner(ui: &mut egui::Ui, title: &str, desc: &str) {
    egui::Frame::none()
        .fill(Color32::from_rgb(48, 34, 16))
        .stroke(Stroke::new(1.5, palette::AMBER))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(14.0, 10.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!("⚠ {}", title))
                    .size(13.5)
                    .strong()
                    .color(palette::AMBER),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(desc)
                    .size(11.8)
                    .color(palette::TEXT_PRIMARY),
            );
        });
}

fn direction_sector_unit_vec(sector: &str) -> Option<(f32, f32)> {
    let s = sector.trim().to_uppercase();
    let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
    match s.as_str() {
        "E" => Some((1.0, 0.0)),
        "NE" => Some((inv_sqrt2, inv_sqrt2)),
        "N" => Some((0.0, 1.0)),
        "NW" => Some((-inv_sqrt2, inv_sqrt2)),
        "W" => Some((-1.0, 0.0)),
        "SW" => Some((-inv_sqrt2, -inv_sqrt2)),
        "S" => Some((0.0, -1.0)),
        "SE" => Some((inv_sqrt2, -inv_sqrt2)),
        _ => None,
    }
}

fn parse_pull_direction_vec(dir: &str) -> Option<(f32, f32)> {
    let s = dir.trim().to_lowercase();
    let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
    match s.as_str() {
        "e" | "right" => Some((1.0, 0.0)),
        "ne" | "top_right" | "up_right" => Some((inv_sqrt2, inv_sqrt2)),
        "n" | "up" | "top" => Some((0.0, 1.0)),
        "nw" | "top_left" | "up_left" => Some((-inv_sqrt2, inv_sqrt2)),
        "w" | "left" => Some((-1.0, 0.0)),
        "sw" | "bottom_left" | "down_left" => Some((-inv_sqrt2, -inv_sqrt2)),
        "s" | "down" | "bottom" => Some((0.0, -1.0)),
        "se" | "bottom_right" | "down_right" => Some((inv_sqrt2, -inv_sqrt2)),
        _ => None,
    }
}

fn describe_offset_quadrant(u: f32, v: f32, threshold: f32) -> &'static str {
    if u.abs() < threshold && v.abs() < threshold {
        return "居中稳定";
    }
    match (u >= 0.0, v >= 0.0) {
        (true, true) => "偏向右上象限",
        (false, true) => "偏向左上象限",
        (false, false) => "偏向左下象限",
        (true, false) => "偏向右下象限",
    }
}

fn build_spatial_diagnosis_text(report: &AiCoachSessionReport) -> String {
    let hm = &report.accuracy_heatmap;
    if is_backfill_coordinate_system(&hm.coordinate_system) {
        return "RawInput 离线回填会话无 3D 靶点空间坐标，质心与散点不可用；请查看反应漏斗、拉枪动力学与平滑度面板。".to_string();
    }
    if report.shot_events.is_empty() {
        return "本局无开火落点记录 (0 发)。".to_string();
    }
    let mc = &hm.miss_centroid;
    let hc = &hm.hit_centroid;
    let q = &hm.quadrant_distribution_pct;

    let quads = [
        ("右上象限", q.top_right),
        ("左上象限", q.top_left),
        ("左下象限", q.bottom_left),
        ("右下象限", q.bottom_right),
    ];
    let top_q = quads
        .iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap();

    let miss_mag = (mc.u * mc.u + mc.v * mc.v).sqrt();
    let hit_mag = (hc.u * hc.u + hc.v * hc.v).sqrt();

    if miss_mag > 0.35 {
        format!(
            "脱靶质心显著{} (偏移 {:.2}R)，且 {} 占比最高 ({:.1}%)。",
            describe_offset_quadrant(mc.u, mc.v, 0.15),
            miss_mag,
            top_q.0,
            top_q.1
        )
    } else if hit_mag > 0.20 {
        format!(
            "命中质心轻度{} (偏移 {:.2}R)，建议微调瞄准基线。",
            describe_offset_quadrant(hc.u, hc.v, 0.08),
            hit_mag
        )
    } else {
        format!(
            "落点质心整体居中均衡，最高热区位于 {} ({:.1}%)。",
            top_q.0, top_q.1
        )
    }
}

fn linear_regression(points: &[(f32, f32)]) -> Option<(f32, f32)> {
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

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let lerp_u8 = |c0: u8, c1: u8| -> u8 {
        (c0 as f32 + (c1 as f32 - c0 as f32) * t).round().clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(
        lerp_u8(a.r(), b.r()),
        lerp_u8(a.g(), b.g()),
        lerp_u8(a.b(), b.b()),
        lerp_u8(a.a(), b.a()),
    )
}

fn configure_visuals_and_fonts(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = palette::BG_ROOT;
    visuals.window_fill = palette::BG_PANEL;
    visuals.extreme_bg_color = palette::BG_ROOT;
    visuals.faint_bg_color = palette::BG_CARD_ALT;
    visuals.widgets.noninteractive.bg_fill = palette::BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette::BORDER);
    visuals.widgets.inactive.bg_fill = palette::BG_CARD;
    visuals.widgets.hovered.bg_fill = palette::BG_CARD_ALT;
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(56, 189, 248, 70);
    visuals.selection.stroke = Stroke::new(1.0, palette::BORDER_ACCENT);
    ctx.set_visuals(visuals);

    // 尝试加载系统常见中文字体，若不存在则静默回退默认字体
    let candidate_fonts = [
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\simhei.ttf",
        "C:\\Windows\\Fonts\\simsun.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/System/Library/Fonts/PingFang.ttc",
    ];
    for font_path in candidate_fonts {
        if let Ok(bytes) = fs::read(font_path) {
            let mut fonts = FontDefinitions::default();
            fonts
                .font_data
                .insert("cjk_fallback".to_owned(), FontData::from_owned(bytes));
            if let Some(vec) = fonts.families.get_mut(&FontFamily::Proportional) {
                vec.insert(0, "cjk_fallback".to_owned());
            }
            if let Some(vec) = fonts.families.get_mut(&FontFamily::Monospace) {
                vec.push("cjk_fallback".to_owned());
            }
            ctx.set_fonts(fonts);
            break;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_mixed_timestamps_and_chronological_sort() {
        // 1. 旧数字毫秒字符串（A 修复前导出，如 1wall_6targets_small_1795372743.json）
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
            coordinate_system: String::new(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            official_score: 0.0,
            accuracy_pct: 0.0,
            kills_total: kills,
            avg_ttk_ms: ttk,
            on_target_initial_pct: 0.0,
            overshoot_pct: 0.0,
            ldlj: 0.0,
            path_eff_pct: 0.0,
            modified_epoch_secs: 0,
        };
        let a = mk(250.19, 2);
        let b = mk(0.0, 0);
        let c = mk(80.0, 3);
        let hist: Vec<&SessionSummaryEntry> = vec![&a, &b, &c];
        // 0 击杀局（b）被剔除，仅保留 250.19 与 80.0
        assert_eq!(history_ttk_values(&hist), vec![250.19, 80.0]);
        let vals = history_ttk_values(&hist);
        let avg = vals.iter().sum::<f32>() / vals.len() as f32;
        assert!((avg - 165.095).abs() < 1e-3, "均值应为 165.095，实际 {}", avg);
        let pb = vals.iter().copied().fold(f32::INFINITY, f32::min);
        assert!((pb - 80.0).abs() < 1e-6, "PB 应为 80.0，实际 {}", pb);
    }
}