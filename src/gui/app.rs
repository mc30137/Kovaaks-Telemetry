//! 主应用壳层：共享采集状态、历史对局侧边栏、场景元信息栏与 7-Tab 调度（`src/gui/app.rs`）。
//!
//! 自任务包 F 起，本文件只保留 `KovaaksCoachApp` 外壳与全局布局；具体 Tab 绘制见
//! `src/gui/tabs/`，公共绘图组件见 `src/gui/widgets.rs`，历史数据解析见 `src/gui/data.rs`。

#![allow(float_literal_f32_fallback)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{
    self, Align, Color32, Layout, Margin, RichText, Rounding, Sense, Stroke, Vec2,
};

use crate::gui::coach_panel::AiCoachPanel;
use crate::gui::data::{
    collect_available_dates, format_timestamp_short, has_shot_events, is_beam_batched_session,
    is_beam_tick_session, is_continuous_beam_tracking, is_legacy_beam_false_kill_sample,
    kpi_metric_mode, matches_session_filters, opening_baseline_compensation,
    scan_sessions_recursive_one_level, ttk_sample_valid, KpiMetricMode, ScenarioCategory,
    SessionSummaryEntry,
};
use crate::gui::tabs::{
    ActiveTabId, HeatmapTab, MechanicsFatigueTab, Polar8WayTab, ProgressionTab,
    ReactionFittsTab, TimelineInspectorTab,
};
use crate::gui::theme::{configure_visuals_and_fonts, palette};
use crate::gui::widgets::{
    render_empty_state, render_error_banner, render_kpi_card, render_mini_pill, truncate_str,
};
use crate::types::AiCoachSessionReport;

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

/// 跨标签页共享上下文：承载「选中子弹」「请求切换 Tab」「请求加载其它对局」三类交互。
///
/// 该类型出现在公开 trait [`TelemetryTab`] 的方法签名中，因此本身保持 `pub`；
/// 字段仅对 `gui` 内部可见，外部 crate 无法构造，不影响公开 API 稳定性。
pub struct TabSharedContext<'a> {
    pub(crate) selected_shot_id: &'a mut Option<u32>,
    pub(crate) requested_tab: &'a mut Option<ActiveTabId>,
    pub(crate) requested_session_path: &'a mut Option<PathBuf>,
    pub(crate) current_session_path: Option<&'a Path>,
    pub(crate) all_sessions: &'a [SessionSummaryEntry],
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
// 主应用结构体 KovaaksCoachApp
// ============================================================================

pub struct KovaaksCoachApp {
    shared_state: Arc<Mutex<AppSharedState>>,
    sessions_dir: PathBuf,

    sessions: Vec<SessionSummaryEntry>,
    search_query: String,
    /// 按日期筛选（`None` = 全部日期，`Some("YYYY-MM-DD")` = 仅显示该日对局）
    selected_date_filter: Option<String>,
    /// 按项目类型筛选（`None` = 全部类型，`Some(cat)` = 跟枪 / 静态 / 目标选择 / 其他）
    selected_category_filter: Option<ScenarioCategory>,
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
            selected_date_filter: None,
            selected_category_filter: None,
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
        if let Some(ref selected_day) = self.selected_date_filter {
            if !entries.iter().any(|e| &e.date_day == selected_day) {
                self.selected_date_filter = None;
            }
        }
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
                    ui.label(RichText::new("搜索:").size(12.0).color(palette::TEXT_SECONDARY));
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .hint_text("输入场景名 / 日期 / 文件名...")
                            .desired_width(f32::INFINITY),
                    );
                    if !self.search_query.is_empty() && resp.lost_focus() {
                        // 保持过滤状态
                    }
                });

                ui.add_space(6.0);

                // 按日期筛选下拉框（按日期降序展示各日局数）
                let available_dates = collect_available_dates(&self.sessions);
                let selected_date_text = match self.selected_date_filter.as_deref() {
                    Some(day) => {
                        let cnt = available_dates
                            .iter()
                            .find(|(d, _)| d == day)
                            .map(|(_, c)| *c)
                            .unwrap_or(0);
                        format!("{} ({}局)", day, cnt)
                    }
                    None => format!("全部日期 ({}局)", self.sessions.len()),
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new("日期:").size(12.0).color(palette::TEXT_SECONDARY));
                    egui::ComboBox::from_id_source("sidebar_date_filter")
                        .selected_text(selected_date_text)
                        .width(ui.available_width())
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.selected_date_filter,
                                None,
                                format!("全部日期 ({}局)", self.sessions.len()),
                            );
                            for (day, count) in &available_dates {
                                ui.selectable_value(
                                    &mut self.selected_date_filter,
                                    Some(day.clone()),
                                    format!("{} ({}局)", day, count),
                                );
                            }
                        });
                });

                ui.add_space(6.0);

                // 按项目类型筛选药丸栏（全部 / 跟枪 / 静态 / 目标选择 / 其他）
                let query_lower = self.search_query.trim().to_lowercase();
                let selected_date_ref = self.selected_date_filter.as_deref();
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    let all_in_date_query = self
                        .sessions
                        .iter()
                        .filter(|s| matches_session_filters(s, &query_lower, selected_date_ref, None))
                        .count();
                    let all_active = self.selected_category_filter.is_none();
                    if render_category_filter_chip(
                        ui,
                        &format!("全部 {}", all_in_date_query),
                        all_active,
                        palette::CYAN,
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
                                matches_session_filters(
                                    s,
                                    &query_lower,
                                    selected_date_ref,
                                    Some(cat),
                                )
                            })
                            .count();
                        let active = self.selected_category_filter == Some(cat);
                        let resp = render_category_filter_chip(
                            ui,
                            &format!("{} {}", cat.label(), cat_cnt),
                            active,
                            category_accent_color(cat),
                        )
                        .on_hover_text(cat.hint());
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
                        matches_session_filters(
                            s,
                            &query_lower,
                            selected_date_ref,
                            selected_category,
                        )
                    })
                    .count();
                let has_active_filter = !query_lower.is_empty()
                    || self.selected_date_filter.is_some()
                    || self.selected_category_filter.is_some();

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "历史对局 ({}/{})",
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
                                    RichText::new("重置筛选").size(10.5).color(palette::AMBER),
                                )
                                .clicked()
                            {
                                self.search_query.clear();
                                self.selected_date_filter = None;
                                self.selected_category_filter = None;
                            }
                        });
                    }
                });
                ui.add_space(6.0);

                // 历史对局卡片列表
                let selected_date_ref = self.selected_date_filter.as_deref();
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
                                    RichText::new("当前筛选条件下暂无匹配对局")
                                        .size(12.0)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("可切换日期 / 项目类型或点击「重置筛选」")
                                        .size(10.5)
                                        .color(palette::TEXT_MUTED),
                                );
                            });
                            return;
                        }
                        for entry in &self.sessions {
                            if !matches_session_filters(
                                entry,
                                &query_lower,
                                selected_date_ref,
                                selected_category,
                            ) {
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

                                    // 项目类型 / Score / Acc% / TTK 彩色徽章
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        render_mini_pill(
                                            ui,
                                            entry.category.label(),
                                            category_accent_color(entry.category),
                                        );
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
                                    "项目类型: {}\n场景 hash: {}\n时间戳: {}\n坐标口径: {}\n文件: {}",
                                    entry.category.label(),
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

/// 项目类型对应的主题强调色
fn category_accent_color(cat: ScenarioCategory) -> Color32 {
    match cat {
        ScenarioCategory::Tracking => palette::CYAN,
        ScenarioCategory::Static => palette::GREEN,
        ScenarioCategory::TargetSwitching => palette::VIOLET,
        ScenarioCategory::Other => palette::AMBER,
    }
}

/// 渲染侧边栏项目类型筛选药丸按钮
fn render_category_filter_chip(
    ui: &mut egui::Ui,
    text: &str,
    active: bool,
    accent: Color32,
) -> egui::Response {
    let btn = egui::Button::new(
        RichText::new(text)
            .size(11.0)
            .strong()
            .color(if active {
                Color32::from_rgb(10, 14, 20)
            } else {
                accent
            }),
    )
    .fill(if active {
        accent
    } else {
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 24)
    })
    .stroke(Stroke::new(
        1.0,
        if active {
            accent
        } else {
            accent.linear_multiply(0.55)
        },
    ))
    .rounding(Rounding::same(5.0))
    .min_size(Vec2::new(0.0, 22.0));
    ui.add(btn)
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
    // 任务包 F：光束逐 tick 会话在 Tab 3 / Tab 4 自动隐藏点击口径，
    // 连续跟靶另外切换为跟靶同步动力学；此处给出全局徽章，任意 Tab 下都能识别当前口径。
    let is_beam_tick = is_beam_tick_session(report);
    let is_tracking_session = is_continuous_beam_tracking(report);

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
        if is_tracking_session {
            render_mini_pill(ui, "连续光束跟靶 · Tab3/Tab4 已切跟靶口径", palette::TEAL);
        } else if is_beam_tick {
            render_mini_pill(ui, "光束逐 tick · Tab3/Tab4 已隐藏点击口径", palette::TEAL);
        } else if !has_shot_events(report) {
            // 解算层抑制了逐发事件（任务包 E 的光束口径）或武器句柄未挂载：明确标注，
            // 避免 Tab 1 / Tab 5 的「0 发」被误读为本局没开火。
            render_mini_pill(ui, "解算层未产出逐发事件", palette::AMBER);
        }
        // 任务包 E：开局挂载盲窗的计数器基线补偿。telemetry_shots_fired 已包含该增量，
        // 不标注会让用户误以为遥测多发或对账口径不一致。
        if let Some((comp_fired, comp_hit)) = opening_baseline_compensation(report) {
            render_mini_pill(
                ui,
                &format!("含开局盲窗基线补偿 +{} 发", comp_fired),
                palette::AMBER,
            )
            .on_hover_text(format!(
                "挑战开始瞬间武器 / Bot 句柄尚未挂载，首帧计数器已包含的开火数无法被帧窗口增量覆盖。\n\
                 任务包 E 采样层以首帧计数器基线补偿：+{} 发开火 / +{} 发命中（官方 {} 发）。\n\
                 因此 Accuracy 卡中的「遥测 {}/{} 发」已包含这部分补偿，并非重复计数。",
                comp_fired,
                comp_hit,
                ic.official_shots_fired,
                ic.telemetry_shots_hit,
                ic.telemetry_shots_fired
            ));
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

/// 全局 6 卡片 KPI 横幅。
///
/// 任务包 F2：按 [`KpiMetricMode`] 分三种口径渲染，避免在光束会话下展示无物理意义的
/// 「Initial On-Target 0.0%」「点击牵拉空枪 0 次」「路径效率 0.0%」。
/// 真实点击 / 甩枪局完全保持原有 6 卡字段。
fn render_global_kpi_ribbon(ui: &mut egui::Ui, report: &AiCoachSessionReport) {
    let mode = kpi_metric_mode(report);
    let ic = &report.session_meta.integrity_check;
    let sum = &report.overall_summary;
    let fk = &report.flick_kinetics;
    let ilc = &fk.initial_landing_classification_pct;
    let sw = &report.target_switching;
    let sm = &report.smoothness_and_mechanics;
    let tr = &report.tracking_analysis;

    ui.columns(6, |cols| {
        // 1. Official Score & Kills（三种口径一致）
        render_kpi_card(
            &mut cols[0],
            "Official Score",
            &format!("{:.1}", ic.official_score),
            &format!("Kills: {}  •  官方命中 {}/{}", sum.kills_total, ic.official_shots_hit, ic.official_shots_fired),
            palette::GOLD,
        );

        // 2. Accuracy（三种口径一致）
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

        // 4 ~ 6 按会话口径分流
        match mode {
            KpiMetricMode::Click => {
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
                let mech_color = if sm.high_freq_tremor_8_25hz_power_ratio > 0.18
                    || click_misses >= 5
                {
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
            }
            KpiMetricMode::BeamTracking => {
                // 4. 跟靶在靶率与速度增益：替代初始着陆分类（光束 tick 口径下无意义）
                let tot_color = if tr.time_on_target_pct >= 50.0 {
                    palette::GREEN
                } else if tr.time_on_target_pct >= 25.0 {
                    palette::CYAN
                } else {
                    palette::AMBER
                };
                let gain_sub = match tr.velocity_gain_p25_p75 {
                    Some([p25, p75]) => format!(
                        "Gain {:.3}  [P25–P75 {:.3}~{:.3}]",
                        tr.velocity_gain_mean, p25, p75
                    ),
                    None => format!("速度增益 Gain {:.3}", tr.velocity_gain_mean),
                };
                render_kpi_card(
                    &mut cols[3],
                    "Tracking On-Target / Gain",
                    &format!("{:.1}%", tr.time_on_target_pct),
                    &gain_sub,
                    tot_color,
                );

                // 5. 路径效率：光束口径下解算层可能不提供（0.0），此时显示「—」而非 0.0%
                let eff_pct = sw.avg_path_efficiency_ratio * 100.0;
                let (eff_head, eff_sub) = if sw.avg_path_efficiency_ratio > 0.0 {
                    (format!("{:.1}%", eff_pct), "转火路径直度".to_string())
                } else {
                    ("—".to_string(), "光束口径未提供路径效率".to_string())
                };
                render_kpi_card(
                    &mut cols[4],
                    "Switch Path Efficiency",
                    &eff_head,
                    &eff_sub,
                    palette::VIOLET,
                );

                // 6. 平滑度与震颤：去除「点击牵拉空枪」字样
                let tremor = sm.high_freq_tremor_8_25hz_power_ratio;
                let mech_color = if tremor > 0.18 {
                    palette::RED
                } else if tremor > 0.10 {
                    palette::AMBER
                } else {
                    palette::TEAL
                };
                render_kpi_card(
                    &mut cols[5],
                    "Mechanics & Tremor",
                    &format!("LDLJ {:.2}", sm.log_dimensionless_jerk_avg),
                    &format!("8-25Hz 震颤比 {:.3}", tremor),
                    mech_color,
                );
            }
            KpiMetricMode::BeamSwitching => {
                // 4. 过杀停火延迟：与武器模式无关，光束转火下唯一可信的转火指标
                let overkill = sw.avg_overkill_stop_delay_ms;
                let ok_color = if overkill <= 60.0 {
                    palette::GREEN
                } else if overkill <= 120.0 {
                    palette::AMBER
                } else {
                    palette::RED
                };
                render_kpi_card(
                    &mut cols[3],
                    "过杀停火延迟",
                    &format!("{:.0} ms", overkill),
                    "击杀后停止多余开火并切靶的耗时",
                    ok_color,
                );

                // 5. 轨迹平滑度（LDLJ）：替代无意义的路径效率
                render_kpi_card(
                    &mut cols[4],
                    "轨迹平滑度 (LDLJ)",
                    &format!("{:.2}", sm.log_dimensionless_jerk_avg),
                    &format!("速度变异系数 {:.3}", sm.velocity_cv_steady),
                    palette::CYAN,
                );

                // 6. 生理震颤：替代点击前牵拉计数
                let tremor = sm.high_freq_tremor_8_25hz_power_ratio;
                let tremor_color = if tremor > 0.18 {
                    palette::RED
                } else if tremor > 0.10 {
                    palette::AMBER
                } else {
                    palette::GREEN
                };
                render_kpi_card(
                    &mut cols[5],
                    "8-25Hz 生理震颤比",
                    &format!("{:.3}", tremor),
                    if tremor > 0.18 {
                        "⚠ 超过 0.18 预警阈值"
                    } else {
                        "处于正常范围 (≤ 0.18)"
                    },
                    tremor_color,
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::data::{
        classify_scenario_category, collect_available_dates, extract_date_day, has_shot_events,
        has_smoothness_metrics, history_ttk_values, is_beam_tick_session,
        is_continuous_beam_tracking, kpi_metric_mode, matches_session_filters,
        opening_baseline_compensation, ttk_sample_valid_with_shots, KpiMetricMode,
        ScenarioCategory,
    };
    use crate::types::ShotEventRecord;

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
            date_day: String::new(),
            category: ScenarioCategory::Tracking,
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
            classify_scenario_category("ww5t Voltaic Slightly Larger", false, false, 127, 142, 420.0),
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
            official_score: 0.0,
            accuracy_pct: 0.0,
            kills_total: 0,
            avg_ttk_ms: 0.0,
            on_target_initial_pct: 0.0,
            overshoot_pct: 0.0,
            ldlj: 0.0,
            path_eff_pct: 0.0,
            modified_epoch_secs: 0,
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
        assert!(sessions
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
            == 0);
    }
}
