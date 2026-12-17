//! 灵敏度教练与灵敏度实验室（`src/gui/sens_lab.rs`）。
//!
//! 双层解耦架构：
//! - **Layer 1（本地确定性生物力学分析与可视化）**：仅在应用内运行，基于 500Hz 3D 遥测指标
//!   构建多梯度（`±0.35 cm/360°` 聚合）生物力学损失函数 `L(S)`、对数空间加权二次抛物线拟合、
//!   手腕/手臂转轴断层（Pivot Fault）检测与交错式 5 档无盲目实验向导；
//! - **Layer 2（纯客观 AI 灵敏度裁判数据包导出）**：严格遵守防污染铁律，
//!   导出的 Markdown / 剪贴板数据包**只包含客观物理分组统计表、分角度段增益与硬件档案**，
//!   绝不混入本地拟合的 `optimal_cm_per_360`、`FittedSweetSpot`、`kinematic_loss` 或任何主观推荐，
//!   由外部大模型/AI 教练独立给出裁判意见与交叉复核。

#![allow(float_literal_f32_fallback)]

use std::collections::HashMap;
use std::fs;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{self, *};

use crate::collector::sensitivity::{
    format_sens_for_scale, from_cm_per_360_with_fov, max_cm_per_360_for_scale,
    to_cm_per_360_with_fov, SensScale,
};
use crate::gui::data::{format_epoch_ms_short_local, parse_timestamp_utc_to_epoch_ms, SessionSummaryEntry};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::settings::{find_grip_preset, open_folder_or_select_file};
use crate::gui::theme::{palette, RichTextExt};
use crate::types::{AiCoachSessionReport, SensitivityMeta};

mod buckets;
mod diagnosis;
mod math;
mod objective_packet;
mod cards;
mod charts;

use buckets::{cluster_runs_into_buckets, extract_sens_run_from_report, median_f64, select_sens_runs, CachedSensRun};
use diagnosis::{evaluate_current_sensitivity_from_history, summarize_weakest_octant};
pub use diagnosis::{SilentSensDiagnosis, SilentSensVerdictLevel};
pub use math::{
    compute_kinematic_loss, fit_sensitivity_curve, generate_guided_ladder,
    generate_guided_ladder_with_fov, GuidedSensStep, SensBucketMetrics, SensFitVerdict,
    TargetGameProfile,
};
#[allow(unused_imports)]
pub(crate) use math::{build_sens_hero_viewmodel, CategoryBestSlot, SensHeroViewModel};
use math::{fit_sensitivity_curve_at, CLUSTER_TOL_CM};
#[allow(unused_imports)]
use math::{next_probe, solve_3x3};
pub use objective_packet::{
    build_objective_ai_sensitivity_packet, export_objective_sensitivity_packet_to_disk,
    HardwareContextExport,
};

use cards::{
    render_sensor_calibration, render_silent_diagnosis_card, render_verdict_banner, DiagnosisInputs,
};
use charts::{render_bucket_comparison_table, render_sensitivity_charts};
// ============================================================================
// Layer 1 + Layer 2 原生 egui 灵敏度实验室页面
// ============================================================================

/// 灵敏度实验室页面状态（缓存历史 JSON 解析结果，避免 UI 每帧重读磁盘）
pub struct SensLabState {
    show_raw_table: bool,
    show_detailed_charts: bool,
    pub profile: TargetGameProfile,
    pub scale: SensScale,
    pub dpi_text: String,
    pub base_cm: f64,
    pub base_cm_text: String,
    pub in_game_sens_text: String,
    pub fov_text: String,
    pub conversion_warning: Option<String>,
    pub scenario_filter: String,
    /// 只在本次启动期间有效；恢复全部历史只撤销时间筛选，不改场景或对局。
    round_started_ms: Option<u64>,
    /// 是否已经从全局设置/自动检测初始化过默认基准值
    initialized_from_settings: bool,
    /// 按 `(文件路径, 修改时间)` 缓存的单局灵敏度遥测摘要
    run_cache: HashMap<(PathBuf, u64), Option<CachedSensRun>>,
    /// 最近一次复制或导出操作反馈 `(是否成功, 提示文本, 可选文件路径)`
    feedback: Option<(bool, String, Option<PathBuf>)>,
}

impl Default for SensLabState {
    fn default() -> Self {
        let default_scale = SensScale::Valorant;
        let default_cm = 35.0;
        let init_sens = from_cm_per_360_with_fov(default_scale, default_cm, 800.0, 103.0)
            .map(|s| format_sens_for_scale(default_scale, s))
            .unwrap_or_default();
        Self {
            show_raw_table: false,
            show_detailed_charts: true,
            profile: TargetGameProfile::HybridArena,
            scale: default_scale,
            dpi_text: "800".to_string(),
            base_cm: default_cm,
            base_cm_text: "35.00".to_string(),
            in_game_sens_text: init_sens,
            fov_text: "103".to_string(),
            conversion_warning: None,
            scenario_filter: String::new(),
            round_started_ms: None,
            initialized_from_settings: false,
            run_cache: HashMap::new(),
            feedback: None,
        }
    }
}

impl SensLabState {
    fn effective_dpi(&self, fallback: u32) -> u32 {
        self.dpi_text
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|&d| (100..=32000).contains(&d))
            .unwrap_or_else(|| fallback.clamp(100, 32000))
    }

    fn effective_fov(&self) -> f64 {
        self.fov_text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|&f| f.is_finite() && (60.0..=140.0).contains(&f))
            .unwrap_or_else(|| self.scale.default_fov().unwrap_or(103.0))
    }

    /// 保持物理 `base_cm` 不变，重算 `in_game_sens_text` 并更新超限警告。
    fn sync_in_game_sens_from_base_cm(&mut self, dpi: u32) -> Option<f32> {
        let fov = self.effective_fov();
        if let Some(gs) = from_cm_per_360_with_fov(self.scale, self.base_cm, dpi as f64, fov) {
            self.in_game_sens_text = format_sens_for_scale(self.scale, gs);
            self.conversion_warning = None;
            Some(gs as f32)
        } else {
            self.in_game_sens_text.clear();
            let max_cm = max_cm_per_360_for_scale(self.scale, dpi as f64, fov);
            self.conversion_warning = Some(match max_cm {
                Some(m) => format!(
                    "{} 在 {} DPI 下最慢仅支持 {:.2} cm/360°（当前基准 {:.2} cm 已超出范围，物理基准保持不变）",
                    self.scale.display_name(),
                    dpi,
                    m,
                    self.base_cm
                ),
                None => format!(
                    "{} 无法换算当前 {:.2} cm/360°（物理基准保持不变）",
                    self.scale.display_name(),
                    self.base_cm
                ),
            });
            None
        }
    }

    fn build_sync(&self, dpi: u32, horizontal_sens: Option<f32>) -> SensProfileSync {
        SensProfileSync {
            dpi,
            scale: self.scale,
            horizontal_sens,
            base_cm: self.base_cm,
            fov_deg: self.effective_fov() as f32,
        }
    }

    /// 切换游戏比例：严格保持物理 `base_cm` 不变，自动换算目标游戏内灵敏度。
    pub(crate) fn on_scale_changed(
        &mut self,
        new_scale: SensScale,
        fallback_dpi: u32,
    ) -> Option<SensProfileSync> {
        if new_scale == SensScale::Unknown {
            return None;
        }
        let prev_requires_fov = self.scale.requires_fov();
        self.scale = new_scale;
        if self.scale.requires_fov()
            && (!prev_requires_fov
                || self
                    .fov_text
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|f| f.is_finite() && (60.0..=140.0).contains(f))
                    .is_none())
        {
            if let Some(df) = self.scale.default_fov() {
                self.fov_text = format!("{:.0}", df);
            }
        }
        let dpi = self.effective_dpi(fallback_dpi);
        let sens = self.sync_in_game_sens_from_base_cm(dpi);
        Some(self.build_sync(dpi, sens))
    }

    /// 修改 DPI：严格保持物理 `base_cm` 不变，自动缩放游戏内灵敏度。
    pub(crate) fn on_dpi_text_changed(&mut self) -> Option<SensProfileSync> {
        let new_dpi = self
            .dpi_text
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|&d| (100..=32000).contains(&d))?;
        let sens = self.sync_in_game_sens_from_base_cm(new_dpi);
        Some(self.build_sync(new_dpi, sens))
    }

    /// 修改游戏内灵敏度：正算更新 `base_cm` 与 `base_cm_text`。
    pub(crate) fn on_in_game_sens_text_changed(
        &mut self,
        fallback_dpi: u32,
    ) -> Option<SensProfileSync> {
        let val = self.in_game_sens_text.trim().parse::<f64>().ok()?;
        let dpi = self.effective_dpi(fallback_dpi);
        let fov = self.effective_fov();
        let cm = to_cm_per_360_with_fov(self.scale, val, dpi as f64, fov)?;
        if !(cm as f32).is_finite() || !(val as f32).is_finite() {
            return None;
        }
        self.base_cm = cm;
        self.base_cm_text = format!("{:.2}", cm);
        self.conversion_warning = None;
        Some(self.build_sync(dpi, Some(val as f32)))
    }

    /// 修改基准 `cm/360°`：更新 `base_cm` 并反算 `in_game_sens_text`。
    pub(crate) fn on_base_cm_text_changed(
        &mut self,
        fallback_dpi: u32,
    ) -> Option<SensProfileSync> {
        let cm = self
            .base_cm_text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|&c| (1.0..=f32::MAX as f64).contains(&c))?;
        self.base_cm = cm;
        let dpi = self.effective_dpi(fallback_dpi);
        let sens = self.sync_in_game_sens_from_base_cm(dpi);
        Some(self.build_sync(dpi, sens))
    }

    /// 修改 FOV（仅 FOV 联动游戏）：保持物理 `base_cm` 不变，重算游戏内灵敏度。
    pub(crate) fn on_fov_text_changed(
        &mut self,
        fallback_dpi: u32,
    ) -> Option<SensProfileSync> {
        let _fov = self
            .fov_text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|&f| f.is_finite() && (60.0..=140.0).contains(&f))?;
        let dpi = self.effective_dpi(fallback_dpi);
        let sens = self.sync_in_game_sens_from_base_cm(dpi);
        Some(self.build_sync(dpi, sens))
    }

    /// 当设置页或全局探测刷新灵敏度时，同步刷新灵敏度实验室的比例、DPI、FOV、基准值与游戏内灵敏度。
    pub(crate) fn apply_live_sensitivity(
        &mut self,
        s: &SensitivityMeta,
        fov_deg: f32,
        exact_cm: Option<f64>,
    ) {
        self.initialized_from_settings = true;
        if (100..=32000).contains(&s.dpi) {
            self.dpi_text = s.dpi.to_string();
        }
        let sc = SensScale::from_config_str(&s.sens_scale);
        if sc != SensScale::Unknown {
            self.scale = sc;
        }
        if fov_deg.is_finite() && (60.0..=140.0).contains(&fov_deg) {
            self.fov_text = fov_deg.to_string();
        } else if let Some(df) = self.scale.default_fov() {
            self.fov_text = format!("{:.0}", df);
        }
        // 游戏内合法的 0 在低 DPI 下可能超过 300 cm。物理基准不受向导和拟合区间限制。
        let target_cm = [exact_cm, Some(s.cm_per_360 as f64)]
            .into_iter()
            .flatten()
            .find(|&c| c.is_finite() && c > 0.0);
        if let Some(cm) = target_cm {
            self.base_cm = cm;
            self.base_cm_text = format!("{:.2}", cm);
        }
        let eff_dpi = self.effective_dpi(s.dpi);
        if s.horizontal_sens.is_finite()
            && (s.horizontal_sens > 0.0 || (self.scale.allows_zero_sens() && s.horizontal_sens == 0.0))
        {
            self.in_game_sens_text = format_sens_for_scale(self.scale, s.horizontal_sens as f64);
            self.conversion_warning = None;
        } else {
            let _ = self.sync_in_game_sens_from_base_cm(eff_dpi);
        }
    }

    /// 首次进入页面时自动同步全局设置/检测到的 DPI、比例、FOV 与基准 `cm/360°`
    fn ensure_initialized(
        &mut self,
        current_sens: Option<&SensitivityMeta>,
        default_dpi: u32,
        default_scale: &str,
        default_fov: f32,
    ) {
        if self.initialized_from_settings {
            return;
        }
        self.initialized_from_settings = true;
        if let Some(s) = current_sens {
            self.apply_live_sensitivity(s, default_fov, None);
        } else {
            if (100..=32000).contains(&default_dpi) {
                self.dpi_text = default_dpi.to_string();
            }
            let sc = SensScale::from_config_str(default_scale);
            if sc != SensScale::Unknown {
                self.scale = sc;
            }
            if default_fov.is_finite() && (60.0..=140.0).contains(&default_fov) {
                self.fov_text = default_fov.to_string();
            } else if let Some(df) = self.scale.default_fov() {
                self.fov_text = format!("{:.0}", df);
            }
            let eff_dpi = self.effective_dpi(default_dpi);
            let _ = self.sync_in_game_sens_from_base_cm(eff_dpi);
        }
    }

    /// 增量读取并缓存历史对局中的灵敏度遥测特征
    fn refresh_cache(&mut self, sessions: &[SessionSummaryEntry]) {
        for entry in sessions {
            if entry.is_backfill || entry.is_synthetic || entry.is_empty_run {
                continue;
            }
            let key = (entry.path.clone(), entry.modified_epoch_secs);
            if self.run_cache.contains_key(&key) {
                continue;
            }
            let parsed = fs::read_to_string(&entry.path)
                .ok()
                .and_then(|raw| serde_json::from_str::<AiCoachSessionReport>(&raw).ok())
                .map(|mut rep| {
                    crate::gui::data::restore_fov_grid(&mut rep);
                    rep
                })
                .and_then(|rep| extract_sens_run_from_report(entry, &rep));
            self.run_cache.insert(key, parsed);
        }
    }
}

/// 灵敏度教练页面向主应用回传的完整灵敏度同步包（保持设置页与教练页单一真源同步）
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SensProfileSync {
    pub dpi: u32,
    pub scale: SensScale,
    pub horizontal_sens: Option<f32>,
    pub base_cm: f64,
    pub fov_deg: f32,
}

/// 灵敏度教练页面向主应用回传的用户改动
#[derive(Debug, Default, Clone)]
pub(crate) struct SensLabUiActions {
    pub synced_profile: Option<SensProfileSync>,
}

/// 读取当前本轮实验的时间窗口，供样本筛选与导出使用。
fn current_round_window(state: &SensLabState) -> Option<RangeInclusive<u64>> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    state.round_started_ms.map(|start| start..=now_ms)
}

/// 在配置控制条内渲染样本范围开关，返回本帧是否切换了轮次状态。
fn render_round_scope(
    ui: &mut egui::Ui,
    lang: UiLang,
    round_started_ms: &mut Option<u64>,
    feedback: &mut Option<(bool, String, Option<PathBuf>)>,
) -> bool {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let mut changed = false;
    // 让提示只在按钮右侧折行，避免第二行回到最左边覆盖较高的按钮。
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, "样本范围:", "Sample Scope:"))
                .size(11.5)
                .color(palette::TEXT_SECONDARY),
        );
        let active = round_started_ms.is_some();
        let label = if active {
            tr(lang, "恢复全部历史", "Show All History")
        } else {
            tr(lang, "开始本轮实验", "Start New Round")
        };
        let button_tooltip = if active {
            tr(
                lang,
                "结束本轮实验筛选，重新纳入全部历史有效对局（不会删除本轮已采集的数据）。",
                "End this round filter and include all valid historical runs again (no runs from this round are deleted).",
            )
        } else {
            tr(
                lang,
                "开启新一轮灵敏度对比实验：点击后仅统计此刻之后新开的对局（需含有效开局时间），同步作用于静默诊断、拟合结论、5 档测试向导与客观 AI 导出。\n• 建议点击后等 1 秒再开第一局。\n• 不会删除任何历史对局，随时可点「恢复全部历史」或重启恢复。",
                "Start a fresh sensitivity test round: only new runs started after clicking (with recorded start times) are counted across diagnosis, fit, 5-rung ladder, and objective AI export.\n• Wait 1 s before starting the first run.\n• History is never deleted; click 'Show All History' or restart anytime.",
            )
        };
        let btn = if active {
            egui::Button::new(
                RichText::new(label)
                    .size(11.5)
                    .bold()
                    .color(palette::accent()),
            )
            .fill(palette::accent_soft(22))
            .stroke(Stroke::new(1.0, palette::border_accent()))
            .rounding(Rounding::same(8.0))
            .min_size(Vec2::new(0.0, 26.0))
        } else {
            egui::Button::new(
                RichText::new(label)
                    .size(11.5)
                    .color(palette::TEXT_PRIMARY),
            )
            .fill(palette::BG_CARD_ALT)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(8.0))
            .min_size(Vec2::new(0.0, 26.0))
        };
        if ui
            .add_enabled(active || now_ms > 0, btn)
            .on_hover_text(button_tooltip)
            .clicked()
        {
            *round_started_ms = (!active).then_some(now_ms);
            *feedback = None;
            changed = true;
        }
        let (status, status_color) = if let Some(start) = *round_started_ms {
            let since = format_epoch_ms_short_local(start);
            (
                format!(
                    "{} {since}:{:02} · {}",
                    tr(lang, "只看本轮实验 · 开始于", "This round only · Started"),
                    start / 1000 % 60,
                    tr(
                        lang,
                        "等 1 秒再开第一局，重启恢复全部历史",
                        "Wait 1 s before the first run. Restart shows all history.",
                    ),
                ),
                palette::accent(),
            )
        } else {
            (
                tr(
                    lang,
                    "全部历史 · 点击后仅统计新开对局",
                    "All history · Counts only new runs after starting",
                )
                .to_owned(),
                palette::TEXT_SECONDARY,
            )
        };
        let hint = RichText::new(status).size(11.5).color(status_color);
        ui.add(Label::new(hint).wrap())
            .on_hover_text(button_tooltip);
    });
    changed
}

/// 渲染「灵敏度教练」主页面（左侧导航栏独立一级入口）
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_sens_lab_page(
    ctx: &egui::Context,
    lang: UiLang,
    save_dir: &Path,
    sessions: &[SessionSummaryEntry],
    current_sens: Option<&SensitivityMeta>,
    default_dpi: u32,
    default_scale: &str,
    default_fov: f32,
    grip_key: &str,
    mouse_summary: &str,
    mousepad_summary: &str,
    mousepad_surface: &str,
    mousepad_glide: &str,
    state: &mut SensLabState,
) -> SensLabUiActions {
    // 只有已经显式选择手动采集的用户才回写设置；自动读取时，实验基准仅用于换算与对照。
    let manual_capture = current_sens.is_some_and(|s| s.source == "manual_settings");
    let mut actions = SensLabUiActions::default();
    state.ensure_initialized(current_sens, default_dpi, default_scale, default_fov);
    state.refresh_cache(sessions);

    #[derive(Clone, Copy)]
    enum PendingCalcEdit {
        Scale(SensScale, SensScale),
        InGameSens,
        Fov,
        Dpi,
        BaseCm,
        UseLive,
    }
    let mut pending_edit: Option<PendingCalcEdit> = None;

    let dpi_val: u32 = state.effective_dpi(default_dpi);
    let fov_val: f64 = state.effective_fov();
    let base_cm = state.base_cm;

    let ladder = generate_guided_ladder_with_fov(base_cm, state.scale, dpi_val as f64, fov_val);

    egui::CentralPanel::default()
        .frame(
            egui::Frame::none()
                .fill(palette::BG_ROOT)
                .inner_margin(Margin::symmetric(18.0, 14.0)),
        )
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .id_source("sens_lab_main_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // ── 顶部标题栏与纯客观 AI 裁判包操作区 ─────────────────────────────
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "灵敏度教练 · Sensitivity Coach",
                                "Sensitivity Coach",
                            ))
                            .size(21.0)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                        );
                        crate::gui::glossary::help_marker(
                            ui,
                            crate::gui::glossary::texts::SENS_GATING,
                        );
                        ui.add_space(4.0);
                        crate::gui::widgets::render_mini_pill(
                            ui,
                            tr(
                                lang,
                                "仅导出客观数据 · 零主观污染",
                                "Objective AI Export Only",
                            ),
                            palette::TEXT_SECONDARY,
                        );
                    });
                    let round = current_round_window(state);
                    let (all_valid_runs, scenario_names) = select_sens_runs(
                        sessions,
                        &state.run_cache,
                        &state.scenario_filter,
                        round,
                    );
                    let silent_diag = evaluate_current_sensitivity_from_history(
                        &all_valid_runs,
                        base_cm,
                        state.profile,
                        mousepad_surface,
                        mousepad_glide,
                    );
                    let buckets = cluster_runs_into_buckets(&all_valid_runs);
                    let verdict = fit_sensitivity_curve_at(&buckets, state.profile, Some(base_cm));
                    // 只读视图模型：渲染层只消费该模型，二期替换算法提供方时无需改动 Hero 卡排版
                    let hero_vm = build_sens_hero_viewmodel(&verdict);
                    let weakest_octant = summarize_weakest_octant(&all_valid_runs);

                    ui.horizontal_wrapped(|ui| {
                        let grip_preset = find_grip_preset(grip_key);
                        let scenario = if state.scenario_filter.is_empty() {
                            "全部有效 3D 场景"
                        } else {
                            &state.scenario_filter
                        };
                        let hw_ctx = HardwareContextExport {
                            target_game_profile: state.profile.objective_tag().to_string(),
                            sens_scale_name: state.scale.display_name().to_string(),
                            dpi: dpi_val,
                            grip_style: grip_preset.zh_name.to_string(),
                            mouse_model: mouse_summary.to_string(),
                            mousepad: mousepad_summary.to_string(),
                            scenario_scope: if state.round_started_ms.is_some() {
                                let total: usize = buckets.iter().map(|b| b.total_runs).sum();
                                format!("{scenario} · 仅本轮实验 · 有效 {total} 局")
                            } else {
                                scenario.to_owned()
                            },
                            current_in_game_sens: state
                                .in_game_sens_text
                                .trim()
                                .parse::<f64>()
                                .ok()
                                .filter(|v| v.is_finite() && (*v > 0.0 || (*v == 0.0 && state.scale.allows_zero_sens())))
                                .or_else(|| {
                                    from_cm_per_360_with_fov(
                                        state.scale,
                                        base_cm,
                                        dpi_val as f64,
                                        fov_val,
                                    )
                                }),
                            effective_fov_deg: state.scale.requires_fov().then_some(fov_val),
                            current_cm_per_360: base_cm,
                            weakest_octant_summary: weakest_octant.clone(),
                        };

                        // 导出客观包到磁盘并定位文件（给网页端 AI / 本地 Agent）
                        let export_btn = egui::Button::new(
                            RichText::new(tr(
                                lang,
                                "导出客观 AI 裁判包 (.md)",
                                "Export Objective AI Packet (.md)",
                            ))
                            .size(12.0)
                            .bold()
                            .color(palette::on_accent_text()),
                        )
                        .fill(palette::accent())
                        .rounding(Rounding::same(8.0))
                        .min_size(Vec2::new(0.0, 30.0));
                        if ui.add(export_btn).on_hover_text(tr(
                            lang,
                            "【给玩家与 AI 教练用】把各档灵敏度的纯客观 3D 力学数据导出为 .md 文件并复制到剪贴板，方便发给网页端 Gemini / ChatGPT / Claude 或本地 AI 教练当你的灵敏度裁判。",
                            "For players: export pure objective 3D sensitivity data as .md and copy to clipboard for Web AI (Gemini/ChatGPT/Claude) or local AI Coach.",
                        )).clicked() {
                            let md = build_objective_ai_sensitivity_packet(&hw_ctx, &buckets);
                            match export_objective_sensitivity_packet_to_disk(save_dir, &md) {
                                Ok(path) => {
                                    ctx.copy_text(md);
                                    state.feedback = Some((
                                        true,
                                        format!(
                                            "{} ({})",
                                            tr(
                                                lang,
                                                "已导出纯客观灵敏度包并复制到剪贴板",
                                                "Objective packet exported & copied to clipboard",
                                            ),
                                            path.file_name()
                                                .and_then(|s| s.to_str())
                                                .unwrap_or("sens_audit.md")
                                        ),
                                        Some(path),
                                    ));
                                }
                                Err(e) => {
                                    state.feedback = Some((false, e, None));
                                }
                            }
                        }

                        // 仅复制纯客观 Markdown 到剪贴板
                        let copy_btn = egui::Button::new(
                            RichText::new(tr(
                                lang,
                                "复制客观包给网页 AI",
                                "Copy Packet for Web AI",
                            ))
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                        )
                        .fill(palette::BG_CARD)
                        .stroke(Stroke::new(1.0, palette::BORDER))
                        .rounding(Rounding::same(8.0))
                        .min_size(Vec2::new(0.0, 30.0));
                        if ui.add(copy_btn).on_hover_text(tr(
                            lang,
                            "【给玩家与网页 AI 用】一键复制纯客观灵敏度数据表格，直接粘贴到网页版 Gemini / ChatGPT / Claude 里，让外部大模型帮你做深度灵敏度复盘（不含本地主观推荐）。",
                            "For players: copy pure objective sensitivity table and paste directly into Web Gemini / ChatGPT / Claude for unbiased AI review.",
                        )).clicked() {
                            let md = build_objective_ai_sensitivity_packet(&hw_ctx, &buckets);
                            ctx.copy_text(md);
                            state.feedback = Some((
                                true,
                                tr(
                                    lang,
                                    "已复制纯客观灵敏度裁判数据包，可直接粘贴给网页端 Gemini / ChatGPT / Claude！",
                                    "Copied strictly objective sensitivity packet — paste directly into Web Gemini / ChatGPT / Claude!",
                                )
                                .to_string(),
                                None,
                            ));
                        }
                    });

                    // 操作反馈条（带一键定位导出文件）
                    if let Some((ok, msg, file_path)) = state.feedback.clone() {
                        ui.add_space(6.0);
                        let accent = if ok { palette::GREEN } else { palette::RED };
                        egui::Frame::none()
                            .fill(palette::BG_CARD)
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(8.0))
                            .inner_margin(Margin::symmetric(10.0, 6.0))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(&msg).size(11.5).color(accent));
                                    if let Some(p) = file_path {
                                        if ui
                                            .small_button(tr(
                                                lang,
                                                "打开导出文件位置",
                                                "Reveal Exported File",
                                            ))
                                            .clicked()
                                        {
                                            let dir = p.parent().unwrap_or(save_dir);
                                            let _ = open_folder_or_select_file(dir, Some(&p));
                                        }
                                    }
                                });
                            });
                    }

                    ui.add_space(10.0);

                    // ── 配置控制条（目标游戏侧重 / 游戏比例含卡拉彼丘 / DPI / 基准 cm / 场景筛选）──
                    egui::Frame::none()
                        .fill(palette::BG_CARD)
                        .stroke(Stroke::new(1.0, palette::BORDER))
                        .rounding(Rounding::same(12.0))
                        .inner_margin(Margin::symmetric(14.0, 10.0))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(10.0, 6.0);

                                ui.label(
                                    RichText::new(tr(lang, "游戏侧重:", "Profile:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                egui::ComboBox::from_id_source("sens_lab_profile_combo")
                                    .selected_text(state.profile.label(lang))
                                    .width(210.0)
                                    .show_ui(ui, |ui| {
                                        for p in TargetGameProfile::ALL {
                                            ui.selectable_value(
                                                &mut state.profile,
                                                p,
                                                p.label(lang),
                                            );
                                        }
                                    });

                                ui.label(
                                    RichText::new(tr(lang, "换算比例:", "Scale:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                let prev_scale = state.scale;
                                egui::ComboBox::from_id_source("sens_lab_scale_combo")
                                    .selected_text(state.scale.display_name())
                                    .width(205.0)
                                    .height(320.0)
                                    .show_ui(ui, |ui| {
                                        for sc in SensScale::ALL_SELECTABLE {
                                            ui.selectable_value(
                                                &mut state.scale,
                                                sc,
                                                sc.display_name(),
                                            );
                                        }
                                    });
                                if state.scale != prev_scale {
                                    pending_edit = Some(PendingCalcEdit::Scale(prev_scale, state.scale));
                                }

                                ui.label(
                                    RichText::new(tr(lang, "游戏内灵敏度:", "In-Game Sens:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                let sens_resp = ui.add(
                                    egui::TextEdit::singleline(&mut state.in_game_sens_text)
                                        .hint_text("0.35")
                                        .desired_width(72.0),
                                );
                                if sens_resp.changed() {
                                    pending_edit = Some(PendingCalcEdit::InGameSens);
                                }

                                if state.scale.requires_fov() {
                                    ui.label(
                                        RichText::new("FOV:")
                                            .size(11.5)
                                            .color(palette::TEXT_SECONDARY),
                                    );
                                    let fov_resp = ui.add(
                                        egui::TextEdit::singleline(&mut state.fov_text)
                                            .hint_text("103")
                                            .desired_width(46.0),
                                    );
                                    ui.label(
                                        RichText::new("°")
                                            .size(11.5)
                                            .color(palette::TEXT_MUTED),
                                    );
                                    if fov_resp.changed() {
                                        pending_edit = Some(PendingCalcEdit::Fov);
                                    }
                                }

                                ui.label(
                                    RichText::new("DPI:")
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                let dpi_resp = ui.add(
                                    egui::TextEdit::singleline(&mut state.dpi_text)
                                        .desired_width(54.0),
                                );
                                if dpi_resp.changed() {
                                    pending_edit = Some(PendingCalcEdit::Dpi);
                                }

                                ui.label(
                                    RichText::new(tr(lang, "基准 cm/360°:", "Base cm/360°:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                let cm_resp = ui.add(
                                    egui::TextEdit::singleline(&mut state.base_cm_text)
                                        .desired_width(58.0),
                                );
                                if cm_resp.changed() {
                                    pending_edit = Some(PendingCalcEdit::BaseCm);
                                }
                                if let Some(cur) = current_sens {
                                    if cur.cm_per_360 > 1.0
                                        && ui
                                            .small_button(format!(
                                                "{} ({:.1}cm)",
                                                tr(lang, "填入当前", "Use Live"),
                                                cur.cm_per_360
                                            ))
                                            .clicked()
                                        {
                                            pending_edit = Some(PendingCalcEdit::UseLive);
                                        }
                                }

                                ui.label(
                                    RichText::new(tr(lang, "分析场景:", "Scenario:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                let sc_label = if state.scenario_filter.is_empty() {
                                    format!(
                                        "{} ({})",
                                        tr(lang, "全部有效场景", "All Scenarios"),
                                        all_valid_runs.len()
                                    )
                                } else {
                                    state.scenario_filter.clone()
                                };
                                egui::ComboBox::from_id_source("sens_lab_scenario_combo")
                                    .selected_text(sc_label)
                                    .width(200.0)
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut state.scenario_filter,
                                            String::new(),
                                            tr(lang, "全部有效场景", "All Scenarios"),
                                        );
                                        for (sc, cnt) in &scenario_names {
                                            ui.selectable_value(
                                                &mut state.scenario_filter,
                                                sc.clone(),
                                                format!("{} ({})", sc, cnt),
                                            );
                                        }
                                    });
                            });

                            ui.add_space(4.0);
                            ui.separator();
                            ui.add_space(2.0);
                            if render_round_scope(ui, lang, &mut state.round_started_ms, &mut state.feedback) {
                                ctx.request_repaint();
                            }
                            ui.add_space(2.0);

                            let capture_note = if manual_capture {
                                tr(
                                    lang,
                                    "手动采集：修改基准会同步到设置。测多档前，请在「设置」中点「自动读取 KovaaK's 灵敏度」。",
                                    "Manual capture: edits update Settings. Use Auto-Detect Sens in Settings before testing multiple steps.",
                                )
                            } else if current_sens.is_some() {
                                tr(
                                    lang,
                                    "自动采集：这里只做换算。请复制到游戏中生效，软件按实际读取的灵敏度归档。",
                                    "Auto capture: paste each step into the game. Calculator edits do not override the detected sensitivity.",
                                )
                            } else {
                                tr(
                                    lang,
                                    "暂未读取到灵敏度。这里只做换算，请先在「设置」中配置采集。",
                                    "Sensitivity not detected. Configure capture in Settings before testing.",
                                )
                            };
                            ui.label(RichText::new(capture_note).size(11.0).color(palette::TEXT_MUTED));

                            if let Some(ref warn) = state.conversion_warning {
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(warn)
                                        .size(11.0)
                                        .color(palette::AMBER),
                                );
                            }

                            ui.add_space(4.0);
                            egui::CollapsingHeader::new(
                                RichText::new(tr(
                                    lang,
                                    "？没有你的游戏 / 想手动填入 cm/360°？点此查看说明",
                                    "? Game not listed / how to enter cm/360° manually",
                                ))
                                .size(11.0)
                                .color(palette::TEXT_MUTED),
                            )
                            .id_source("sens_lab_cm360_help_header")
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "• 为保证准确，仅收录有明确线性公式的游戏，且不同游戏已全部拆分为独立选项；含 FOV 非线性缩放的游戏（如 PUBG、战地系列、GTA 5 等）请勿硬套其它游戏比例。",
                                        "• Only games with exact linear formulas are listed individually. For FOV-dependent games (PUBG, Battlefield, GTA 5), do not guess another game's scale.",
                                    ))
                                    .size(11.0)
                                    .color(palette::TEXT_SECONDARY),
                                );
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "• 获取真实物理值的方法：① 在 KovaaK's 主设置填好灵敏度后去本软件「设置」点自动读取（会自动同步 DPI 与 cm/360°）；② 或用在线换算网站 / 实测鼠标水平划动转满 360° 的厘米数，然后把比例选为「cm/360°（通用物理灵敏度）」并在上方「基准 cm/360°」直接填入该数值。",
                                        "• How to get your cm/360°: (1) Set your sens & DPI in KovaaK's and click Auto-Detect in Settings; or (2) use a converter / measure cm per full 360° turn, select 'cm/360°', and type it directly into 'Base cm/360°'.",
                                    ))
                                    .size(11.0)
                                    .color(palette::TEXT_MUTED),
                                );
                            });
                        });

                    ui.add_space(12.0);

                    // ── 区块零：静默历史表现自动评估（直接判断过高/过低/合适并给修改数值建议）──
                    render_sensor_calibration(ui,lang,&all_valid_runs);
                    ui.add_space(8.0);
                    render_silent_diagnosis_card(
                        ui,
                        ctx,
                        lang,
                        &silent_diag,
                        DiagnosisInputs {
                            scale: state.scale,
                            dpi: dpi_val as f64,
                            fov: fov_val,
                            mouse_summary,
                            mousepad_summary,
                        },
                        &mut state.feedback,
                    );

                    ui.add_space(12.0);

                    // ── 区块一（结论前置）：拟合结论 Hero 卡 + 当前值 / 推荐值参数对比区 ──
                    render_verdict_banner(
                        ui,
                        lang,
                        &hero_vm,
                        &verdict,
                        &buckets,
                        state.scale,
                        dpi_val as f64,
                        fov_val,
                        base_cm,
                    );

                    ui.add_space(12.0);

                    // ── 区块二：5 档交错式实验向导（完全只读：复制数值 + 自动匹配进度）──
                    egui::Frame::none()
                        .fill(palette::BG_CARD)
                        .stroke(Stroke::new(1.0, palette::BORDER))
                        .rounding(Rounding::same(12.0))
                        .inner_margin(Margin::symmetric(14.0, 12.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "交错式 5 档测试向导（0% → -8% → +8% → -16% → +16%）",
                                        "5-Rung Interleaved Log Ladder (0% → -8% → +8% → -16% → +16%)",
                                    ))
                                    .size(14.0)
                                    .bold()
                                    .color(palette::TEXT_PRIMARY),
                                );
                            });
                            ui.add_space(8.0);

                            if ladder.is_empty() {
                                ui.label(tr(
                                    lang,
                                    "基准超出向导范围（8–120 cm/360°）。换算和导出仍使用实际基准。",
                                    "Outside the 8–120 cm/360° ladder range. Conversion and export keep the actual base.",
                                ));
                                return;
                            }
                            // 使用 columns(5) 保证每张档位卡内部垂直排布且五档等宽完整铺满容器
                            ui.columns(ladder.len(), |cols| {
                                for (idx, step) in ladder.iter().enumerate() {
                                    let col_ui = &mut cols[idx];
                                    // 与分桶、拟合使用同一物理范围及有效样本口径。
                                    let matched_bucket = buckets
                                        .iter()
                                        .find(|b| (b.cm_per_360 - step.target_cm_per_360).abs() <= CLUSTER_TOL_CM);
                                    let total = matched_bucket.map(|b| b.total_runs).unwrap_or(0);
                                    let warmup_done = total.min(step.warmup_runs_required);
                                    let scored_done = total
                                        .saturating_sub(step.warmup_runs_required)
                                        .min(matched_bucket.map_or(0, |b| b.eligible_runs(state.profile)))
                                        .min(step.scored_runs_required);
                                    let is_complete = scored_done >= step.scored_runs_required;
                                    let is_live_match = current_sens
                                        .map(|s| (s.cm_per_360 as f64 - step.target_cm_per_360).abs() <= CLUSTER_TOL_CM)
                                        .unwrap_or(false);

                                    let status_bar_col = if is_complete {
                                        palette::GREEN
                                    } else if is_live_match {
                                        palette::accent()
                                    } else {
                                        palette::BORDER
                                    };

                                    let ladder_resp = egui::Frame::none()
                                        .fill(if is_live_match {
                                            palette::accent_soft(18)
                                        } else {
                                            palette::BG_CARD_ALT
                                        })
                                        .stroke(Stroke::new(
                                            1.0,
                                            if is_live_match {
                                                palette::border_accent()
                                            } else {
                                                palette::BORDER
                                            },
                                        ))
                                        .rounding(Rounding::same(10.0))
                                        .inner_margin(Margin::symmetric(10.0, 9.0))
                                        .show(col_ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new(tr(lang, step.label_zh, step.label_en))
                                                        .size(12.0)
                                                        .bold()
                                                        .color(if is_complete {
                                                            palette::GREEN
                                                        } else {
                                                            palette::TEXT_PRIMARY
                                                        }),
                                                );
                                                if is_live_match {
                                                    ui.label(
                                                        RichText::new(tr(lang, "● 当前", "● Live"))
                                                            .size(10.0)
                                                            .color(palette::accent()),
                                                    );
                                                }
                                            });
                                            ui.add_space(4.0);
                                            ui.label(
                                                RichText::new(format!("{:.2} cm/360°", step.target_cm_per_360))
                                                    .size(15.0)
                                                    .bold()
                                                    .color(palette::accent()),
                                            );
                                            if let Some(gs) = step.target_game_sens {
                                                let gs_text = format_sens_for_scale(state.scale, gs);
                                                ui.add_space(2.0);
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{}: {}",
                                                            state.scale.as_key().to_uppercase(),
                                                            gs_text
                                                        ))
                                                        .size(11.0)
                                                        .color(palette::TEXT_SECONDARY),
                                                    );
                                                    if ui
                                                        .small_button(tr(lang, "复制", "Copy"))
                                                        .clicked()
                                                    {
                                                        ctx.copy_text(gs_text.clone());
                                                        state.feedback = Some((
                                                            true,
                                                            format!(
                                                                "{} {} ({:.2} cm/360°)",
                                                                tr(
                                                                    lang,
                                                                    "已复制游戏内灵敏度数值：",
                                                                    "Copied in-game sens value:",
                                                                ),
                                                                gs_text,
                                                                step.target_cm_per_360
                                                            ),
                                                            None,
                                                        ));
                                                    }
                                                });
                                            }
                                            ui.add_space(4.0);
                                            let prog_text = if is_complete {
                                                tr(
                                                    lang,
                                                    "热身 1/1 · 计分 2/2 · 已完成",
                                                    "Warmup 1/1 · Scored 2/2 · Done",
                                                )
                                                .to_string()
                                            } else {
                                                format!(
                                                    "{} {}/{} · {} {}/{}",
                                                    tr(lang, "热身", "Warmup"),
                                                    warmup_done,
                                                    step.warmup_runs_required,
                                                    tr(lang, "计分", "Scored"),
                                                    scored_done,
                                                    step.scored_runs_required
                                                )
                                            };
                                            ui.label(
                                                RichText::new(prog_text).size(10.5).color(
                                                    if is_complete {
                                                        palette::GREEN
                                                    } else if total > 0 {
                                                        palette::AMBER
                                                    } else {
                                                        palette::TEXT_MUTED
                                                    },
                                                ),
                                            );
                                        });

                                    if is_complete || is_live_match {
                                        let rect = ladder_resp.response.rect;
                                        let bar_rect = Rect::from_center_size(
                                            Pos2::new(rect.min.x + 1.5, rect.center().y),
                                            Vec2::new(3.0, 16.0),
                                        );
                                        col_ui
                                            .painter()
                                            .rect_filled(bar_rect, Rounding::same(1.5), status_bar_col);
                                    }
                                }
                            });
                        });

                    ui.add_space(12.0);

                    // ── 区块三：多维物理灵敏度曲线图（可折叠开关）────────────────────────
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "详细生物力学拟合曲线",
                                "Detailed Biomechanical Fit Curves",
                            ))
                            .size(13.5)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let toggle_lbl = if state.show_detailed_charts {
                                tr(lang, "收起详细曲线 ▲", "Hide Curves ▲")
                            } else {
                                tr(lang, "展开详细曲线 ▼", "Show Curves ▼")
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(toggle_lbl)
                                            .size(11.0)
                                            .color(palette::TEXT_PRIMARY),
                                    )
                                    .fill(palette::BG_CARD)
                                    .stroke(Stroke::new(1.0, palette::BORDER))
                                    .rounding(Rounding::same(7.0)),
                                )
                                .clicked()
                            {
                                state.show_detailed_charts = !state.show_detailed_charts;
                            }
                        });
                    });
                    if state.show_detailed_charts {
                        ui.add_space(6.0);
                        render_sensitivity_charts(ui, lang, &buckets, &verdict, state.profile);
                    }

                    ui.add_space(12.0);

                    // ── 区块四：6 维客观测量对照矩阵 ─────────────────────────────────────
                    if crate::gui::widgets::raw_table_toggle(ui,&mut state.show_raw_table, lang) {
                        render_bucket_comparison_table(ui, lang, &buckets, state.scale, dpi_val as f64, fov_val);
                    }
                });
        });

    if let Some(edit) = pending_edit {
        let sync = match edit {
            PendingCalcEdit::Scale(prev, sc) => {
                state.scale = prev;
                state.on_scale_changed(sc, dpi_val)
            }
            PendingCalcEdit::InGameSens => state.on_in_game_sens_text_changed(dpi_val),
            PendingCalcEdit::Fov => state.on_fov_text_changed(dpi_val),
            PendingCalcEdit::Dpi => state.on_dpi_text_changed(),
            PendingCalcEdit::BaseCm => state.on_base_cm_text_changed(dpi_val),
            PendingCalcEdit::UseLive => {
                if let Some(live) = current_sens {
                    state.apply_live_sensitivity(live, default_fov, None);
                }
                None
            }
        };
        if manual_capture {
            actions.synced_profile = sync;
        }
    }

    actions
}

// ============================================================================
// 强制单元测试（规格书第 5 节：门禁 + 二次拟合谷底 + 零污染客观 AI 包断言）
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::sensitivity::to_cm_per_360;

    fn mk_bucket(cm: f64, over: f64, under: f64, micro: f64, tremor: f64, gain: f64) -> SensBucketMetrics {
        SensBucketMetrics {
            cm_per_360: cm,
            total_runs: 3,
            scored_runs: 2,
            clicking_runs: 2,
            accuracy_median_pct: 90.0,
            score_median: 100.0,
            on_target_initial_pct: (100.0 - over - under).max(0.0),
            overshoot_pct: over,
            undershoot_pct: under,
            micro_corr_ms: micro,
            tremor_8_25hz_ratio: tremor,
            ldlj_smoothness: -14.2,
            click_drift_norm: 0.04,
            tracking_runs: 2,
            tracking_gain_runs: 2,
            tracking_gain_mean: gain,
            tracking_rmse_deg: 2.0 + (cm - 34.0).abs() * 0.12,
            tracking_reversal_ms: 165.0 + (cm - 34.0).abs() * 3.0,
            gain_micro_under_3deg: 1.0,
            gain_wrist_3_to_18deg: 1.0,
            gain_arm_over_18deg: 1.0,
            fatigue_acc_drift_pp: -1.2,
            empirical_r2_median: 0.996,
            any_accel_suspected: false,
            scenarios: vec!["1wall 6targets small".to_string()],
        }
    }

    #[test]
    fn test_quadratic_fitter_gate_and_minimum() {
        // 门禁校验：< 3 档梯度绝不可返回 FittedSweetSpot
        let two_buckets = vec![
            mk_bucket(30.0, 26.0, 12.0, 110.0, 0.06, 1.09),
            mk_bucket(38.0, 10.0, 25.0, 115.0, 0.03, 0.92),
        ];
        match fit_sensitivity_curve(&two_buckets, TargetGameProfile::HybridArena) {
            SensFitVerdict::ProbeOnly { bucket_count, .. } => {
                assert_eq!(bucket_count, 2);
            }
            SensFitVerdict::FittedSweetSpot { .. } => {
                panic!("少于 3 个灵敏度档位时必须被门禁拦截，不能输出 FittedSweetSpot");
            }
        }

        // 在对数空间围绕 34.0 cm 构造严格对称 U 型生物力学损失分布
        let center = 34.0_f64;
        let ratios = [0.82_f64, 0.91, 1.0, 1.0 / 0.91, 1.0 / 0.82];
        let five_buckets: Vec<SensBucketMetrics> = ratios
            .iter()
            .map(|&r| {
                let cm = center * r;
                let d = r.ln().abs(); // 对数距离
                let over = 10.0 + 90.0 * d * d;
                let under = 10.0 + 90.0 * d * d;
                let micro = 70.0 + 280.0 * d * d;
                let tremor = 0.025 + 0.18 * d * d;
                let gain = 1.0 + 0.65 * d * d;
                let mut b = mk_bucket(cm, over, under, micro, tremor, gain);
                b.tracking_rmse_deg = 1.6 + 6.0 * d * d;
                b.tracking_reversal_ms = 145.0 + 180.0 * d * d;
                b
            })
            .collect();

        match fit_sensitivity_curve(&five_buckets, TargetGameProfile::HybridArena) {
            SensFitVerdict::FittedSweetSpot {
                optimal_cm_per_360,
                quad_a,
                ..
            } => {
                assert!(quad_a > 0.0, "对称 U 型分布应拟合出凸抛物线");
                assert!(
                    (33.5..=34.5).contains(&optimal_cm_per_360),
                    "拟合谷底应落在 [33.5, 34.5]，实际为 {:.3}",
                    optimal_cm_per_360
                );
            }
            SensFitVerdict::ProbeOnly { .. } => {
                panic!("5 档有效梯度应成功拟合 FittedSweetSpot");
            }
        }
    }

    #[test]
    fn fit_requires_a_single_observed_valley_and_profile_evidence() {
        let steps = |errors: [f64; 5]| {
            [30.60, 32.87, 35.50, 38.59, 42.26]
                .into_iter()
                .zip(errors)
                .map(|(cm, over)| SensBucketMetrics {
                    cm_per_360: cm,
                    scored_runs: 2,
                    clicking_runs: 2,
                    overshoot_pct: over,
                    undershoot_pct: 10.0,
                    on_target_initial_pct: 90.0 - over,
                    scenarios: vec!["Static".into()],
                    ..Default::default()
                })
                .collect::<Vec<_>>()
        };
        let profile = TargetGameProfile::TacticalFlick;
        for errors in [
            [39.0, 32.0, 27.0, 23.0, 20.0], // 边界
            [25.0; 5],                       // 平坦
            [37.0, 18.0, 35.0, 21.0, 36.0], // 双谷
            [37.0, 18.0, 18.0, 22.0, 36.0], // 并列
        ] {
            let verdict = fit_sensitivity_curve(&steps(errors), profile);
            assert!(matches!(verdict, SensFitVerdict::ProbeOnly { .. }), "{verdict:?}");
        }
        let mut u = steps([42.0, 23.0, 14.0, 23.0, 42.0]);
        u.reverse(); // 不能依赖调用方的档位排序
        let SensFitVerdict::FittedSweetSpot {
            optimal_cm_per_360, band_min_cm, band_max_cm, ..
        } = fit_sensitivity_curve(&u, profile) else {
            panic!("有实测支持的单谷曲线应允许插值");
        };
        assert_eq!((band_min_cm, band_max_cm), (32.87, 38.59));
        assert!(band_min_cm < optimal_cm_per_360 && optimal_cm_per_360 < band_max_cm);
        assert!(matches!(
            fit_sensitivity_curve(&u, TargetGameProfile::PureTracking),
            SensFitVerdict::ProbeOnly { .. }
        ));
        // 一档偶然试用不应毁掉其他四档已经完成的实验，也不应虚增展示的样本量。
        u[0].clicking_runs = 1;
        assert!(matches!(
            fit_sensitivity_curve(&u, profile),
            SensFitVerdict::FittedSweetSpot { fitted_buckets: 4, scored_runs: 8, .. }
        ));
        assert!(matches!(fit_sensitivity_curve(&u[..3], profile), SensFitVerdict::ProbeOnly { .. }));
    }

    #[test]
    fn switching_scenario_or_losing_reversals_cannot_create_a_valley() {
        let mut buckets = [32.0, 35.0, 38.0].map(|cm| {
            let mut b = mk_bucket(cm, 10.0, 10.0, 40.0, 0.02, 1.0);
            b.tracking_rmse_deg = 1.0;
            b.tracking_reversal_ms = 230.0;
            b
        });
        let profile = TargetGameProfile::PureTracking;
        buckets[1].tracking_reversal_ms = 0.0;
        assert!(matches!(fit_sensitivity_curve(&buckets, profile), SensFitVerdict::ProbeOnly { .. }));
        buckets[1].tracking_reversal_ms = 150.0;
        assert!(matches!(fit_sensitivity_curve(&buckets, profile), SensFitVerdict::FittedSweetSpot { .. }));
        buckets[1].scenarios = vec!["Easier Task".into()];
        assert!(matches!(fit_sensitivity_curve(&buckets, profile), SensFitVerdict::ProbeOnly { .. }));
    }

    #[test]
    fn probe_direction_follows_current_base_not_fastest_bucket() {
        let mut pair = [
            mk_bucket(30.60, 35.0, 10.0, 80.0, 0.03, 1.0),
            mk_bucket(35.50, 35.0, 10.0, 80.0, 0.03, 1.0),
        ];
        let probe = |buckets: &[SensBucketMetrics], base| {
            let result = fit_sensitivity_curve_at(buckets, TargetGameProfile::TacticalFlick, Some(base));
            let SensFitVerdict::ProbeOnly { suggested_next_cm, .. } = result else {
                panic!("两档不能拟合");
            };
            suggested_next_cm
        };
        assert_eq!(probe(&pair, 35.5), Some(39.05));
        assert_eq!(probe(&pair, 32.0), None);
        pair[1].overshoot_pct = 5.0;
        pair[1].undershoot_pct = 30.0;
        assert_eq!(probe(&pair, 35.5), Some(31.95));
    }

    /// Hero 卡仅在有实测支持的谷底下展示估计；其他情况不把试探档位伪装成结论。
    #[test]
    fn test_sens_hero_viewmodel_separates_probe_from_fit() {
        let low = SensFitVerdict::ProbeOnly {
            bucket_count: 2,
            suggested_next_cm: Some(30.5),
            reason_zh: "样本只有 2 档".to_string(),
            reason_en: "Only 2 buckets".to_string(),
        };
        let vm_low = build_sens_hero_viewmodel(&low);
        assert!(!vm_low.has_sweet_spot, "低置信态不得标记为已拟合");
        assert!(vm_low.optimal_cm.is_none(), "低置信态不得携带谷底数值");
        assert!(vm_low.recommended_band_cm.is_none());

        let convex = SensFitVerdict::FittedSweetSpot {
            fitted_buckets: 5,
            scored_runs: 10,
            optimal_cm_per_360: 34.2,
            band_min_cm: 32.8,
            band_max_cm: 35.7,
            quad_a: 0.42,
            quad_b: -1.1,
            quad_c: 2.0,
            pivot_fault_detected: false,
            pivot_fault_delta: 0.03,
        };
        let vm_convex = build_sens_hero_viewmodel(&convex);
        assert!(vm_convex.has_sweet_spot);
        assert_eq!(vm_convex.optimal_cm, Some(34.2));
        assert_eq!(vm_convex.recommended_band_cm, Some((32.8, 35.7)));
    }

    #[test]
    fn test_objective_ai_packet_contains_zero_subjective_recommendations() {
        let hw = HardwareContextExport {
            target_game_profile: TargetGameProfile::HybridArena.objective_tag().to_string(),
            sens_scale_name: SensScale::Strinova.display_name().to_string(),
            dpi: 800,
            grip_style: "抓握 (Claw)".to_string(),
            mouse_model: "GPX2".to_string(),
            mousepad: "Artisan Zero Soft".to_string(),
            scenario_scope: "1wall 6targets small".to_string(),
            current_in_game_sens: Some(1.24),
            effective_fov_deg: None,
            current_cm_per_360: 29.51,
            weakest_octant_summary:
                "`E` 扇区（正右/东）命中率 `42.1%`（样本 120 发）为最弱象限".to_string(),
        };
        let buckets = vec![
            mk_bucket(28.0, 32.0, 10.0, 105.0, 0.085, 1.14),
            mk_bucket(34.0, 14.0, 14.0, 78.0, 0.032, 1.01),
            mk_bucket(42.0, 8.0, 30.0, 96.0, 0.022, 0.89),
        ];

        let md = build_objective_ai_sensitivity_packet(&hw, &buckets);

        // 有效 0 与缺失值必须可区分，换算时用到的 FOV 要随基准一并导出。
        let mut pubg = HardwareContextExport {
            sens_scale_name: SensScale::Pubg.display_name().to_string(),
            current_in_game_sens: Some(0.0),
            effective_fov_deg: Some(90.25),
            current_cm_per_360: to_cm_per_360_with_fov(SensScale::Pubg, 0.0, 800.0, 90.25).unwrap(),
            ..hw
        };
        let zero = build_objective_ai_sensitivity_packet(&pubg, &[]);
        assert!(zero.contains("`0.0000`") && zero.contains("90.25°"));
        assert!(!zero.contains("未检测到游戏内数值"));
        pubg.current_in_game_sens = None;
        assert!(build_objective_ai_sensitivity_packet(&pubg, &[]).contains("未检测到游戏内数值"));

        // 确认包含客观物理数据
        assert!(md.contains("28.00"));
        assert!(md.contains("34.00"));
        assert!(md.contains("42.00"));
        assert!(md.contains("Strinova"));

        // 客观上下文补全：当前基准灵敏度、八方向薄弱象限与五条审核问题
        assert!(md.contains("当前基准灵敏度"), "缺少当前基准灵敏度上下文");
        assert!(md.contains("八方向极坐标薄弱象限"), "缺少八方向薄弱象限上下文");
        assert!(md.contains("42.1%"), "应包含八方向最弱象限的具体命中率");
        assert!(md.contains("5. **最终定量处方**"), "应包含第五项定量问题");
        assert!(md.contains("证据不足"));
        assert!(!md.contains("请判定为"));

        // 严格防污染红线断言：禁止出现任何本地拟合值、损失值或主观推荐词
        for forbidden in [
            "FittedSweetSpot",
            "optimal_cm_per_360",
            "推荐灵敏度为",
            "kinematic_loss",
            "overall_score",
            "local_insights",
        ] {
            assert!(
                !md.contains(forbidden),
                "客观 AI 灵敏度数据包不得包含主观/拟合词: {}",
                forbidden
            );
        }

        // 额外验证往返换算函数已被正常链接
        let cm = to_cm_per_360(SensScale::Strinova, 1.2, 800.0).unwrap();
        assert!(cm > 40.0);
    }

    #[test]
    fn test_weakest_octant_summary_requires_volume_and_picks_min_accuracy() {
        // 样本不足（< 30 发）时不输出任何象限结论，避免误导 AI 裁判
        let sparse = CachedSensRun {
            octant_counts: [0, 0, 5, 0, 0, 0, 0, 0],
            octant_hits: [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..Default::default()
        };
        let sparse_refs: Vec<&CachedSensRun> = vec![&sparse];
        assert!(summarize_weakest_octant(&sparse_refs).is_empty());

        let one_direction = CachedSensRun {
            octant_counts: [100, 0, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        assert!(summarize_weakest_octant(&[&one_direction]).is_empty());

        // 足量样本：E 扇区命中率最低，应被判定为最弱象限
        let run = CachedSensRun {
            octant_counts: [100, 100, 100, 100, 100, 100, 100, 100],
            octant_hits: [35.0, 60.0, 66.0, 71.0, 78.0, 64.0, 59.0, 52.0],
            ..Default::default()
        };
        let refs: Vec<&CachedSensRun> = vec![&run];
        let summary = summarize_weakest_octant(&refs);
        assert!(summary.contains("`E`"), "实际摘要: {}", summary);
        assert!(summary.contains("正右/东"), "实际摘要: {}", summary);
        assert!(summary.contains("35.0%"), "实际摘要: {}", summary);
    }

    fn mk_cached_run(over: f64, under: f64, tremor: f64, gain: f64, tracking: bool) -> CachedSensRun {
        CachedSensRun {
            calibration: None,
            epoch_ms: 1_795_900_000_000,
            scenario_name: "TestScenario".to_string(),
            cm_per_360: Some(66.40),
            is_beam_tracking: tracking,
            accuracy_pct: 90.0,
            official_score: 100.0,
            on_target_initial_pct: (100.0 - over - under).max(0.0),
            overshoot_pct: over,
            undershoot_pct: under,
            micro_corr_ms: 110.0,
            tremor_8_25hz_ratio: tremor,
            ldlj: -14.0,
            click_drift_norm: if over > 25.0 { 0.13 } else { 0.04 },
            tracking_applicable: tracking,
            tracking_gain_mean: (tracking && gain > 0.0).then_some(gain),
            tracking_rmse_deg: 2.1,
            tracking_reversal_ms: 170.0,
            gain_micro_under_3deg: Some(1.0),
            gain_wrist_3_to_18deg: Some(1.0),
            gain_arm_over_18deg: Some(if under > 25.0 { 0.82 } else { 1.0 }),
            fatigue_acc_drift_pp: Some(0.0),
            empirical_r2: 0.996,
            accel_suspected: false,
            mid_run_changed: false,
            ..Default::default()
        }
    }

    #[test]
    fn fast_clicking_keeps_click_evidence_and_legacy_beams_stay_excluded() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("sens-history-").unwrap();
        let mut report = AiCoachSessionReport::default();
        report.session_meta.integrity_check.telemetry_shots_fired = 300;
        report.session_meta.integrity_check.official_shots_fired = 300;
        report.session_meta.duration_sec = 60.0;
        report.shot_events = (0..300)
            .map(|i| crate::types::ShotEventRecord {
                t_ms: f64::from(i) * 200.0,
                primary_flick_ms: 150.0,
                landing_ratio: 1.1,
                ..Default::default()
            })
            .collect();
        fs::write(dir.path().join("clicking.json"), serde_json::to_vec(&report).unwrap()).unwrap();
        let mut entries = Vec::new();
        crate::gui::data::scan_sessions_recursive_one_level(dir.path(), &mut entries);
        let entry = entries.first().unwrap();
        let click_run = extract_sens_run_from_report(entry, &report).unwrap();
        assert!(!click_run.is_beam_tracking);
        assert!(click_run.gain_micro_under_3deg.is_some());
        for ev in &mut report.shot_events {
            ev.primary_flick_ms = 15.0;
        }
        let beam_run = extract_sens_run_from_report(entry, &report).unwrap();
        assert!(beam_run.is_beam_tracking);
        assert!(beam_run.gain_micro_under_3deg.is_none());

        // 合格速度下准星静止有实测零值，低速无观测则不能把占位零当证据。
        report.tracking_analysis.applicable = true;
        report.tracking_analysis.velocity_gain_mean = 0.0;
        for (quartiles, measured) in [(None, false), (Some([0.0, 0.0]), true)] {
            report.tracking_analysis.velocity_gain_p25_p75 = quartiles;
            let mut run = extract_sens_run_from_report(entry, &report).unwrap();
            run.cm_per_360 = Some(35.5);
            let b = &cluster_runs_into_buckets(&[&run])[0];
            assert_eq!(b.has_tracking_gain(), measured);
            assert!(b.tracking_summary().starts_with(if measured { "0.00 /" } else { "— /" }));
            let d = evaluate_current_sensitivity_from_history(
                &[&run; 3], 35.5, TargetGameProfile::PureTracking, "", "",
            );
            assert_eq!(d.tracking_runs, if measured { 3 } else { 0 });
        }
    }

    #[test]
    fn beam_placeholders_do_not_dilute_click_medians() {
        let click = mk_cached_run(15.0, 5.0, 0.03, 0.0, false);
        let mut beam = mk_cached_run(0.0, 0.0, 0.02, 1.05, true);
        beam.on_target_initial_pct = 0.0;
        beam.micro_corr_ms = 0.0;
        beam.tracking_reversal_ms = 0.0;
        let mut reversal = beam.clone();
        reversal.tracking_reversal_ms = 180.0;

        let buckets = cluster_runs_into_buckets(&[&click, &click, &beam, &reversal]);
        let b = &buckets[0];
        assert_eq!((b.scored_runs, b.clicking_runs, b.tracking_runs), (3, 1, 2));
        assert_eq!((b.on_target_initial_pct, b.micro_corr_ms), (80.0, 110.0));
        assert_eq!(b.tracking_reversal_ms, 180.0);
    }

    #[test]
    fn tracking_metrics_have_independent_denominators() {
        let mut slow = mk_cached_run(0.0, 0.0, 0.03, 0.0, true);
        slow.tracking_rmse_deg = 1.8;
        slow.tracking_reversal_ms = 160.0;
        let mut fast = slow.clone();
        fast.tracking_gain_mean = Some(1.05);
        fast.tracking_rmse_deg = 2.2;
        fast.tracking_reversal_ms = 0.0;
        let buckets = cluster_runs_into_buckets(&[&slow, &slow, &fast]);
        let b = &buckets[0];
        assert_eq!((b.tracking_runs, b.tracking_gain_runs), (2, 1));
        assert_eq!(b.tracking_gain_mean, 1.05);
        assert_eq!(b.tracking_reversal_ms, 160.0);
        assert_eq!(b.tracking_rmse_deg, 2.0);
        assert_eq!(b.eligible_runs(TargetGameProfile::PureTracking), 1);
        assert_eq!(cluster_runs_into_buckets(&[&slow])[0].tracking_summary(), "— / 1.80°");
    }

    #[test]
    fn low_dpi_legal_zero_keeps_real_base_outside_ladder_range() {
        let live = SensitivityMeta {
            dpi: 400,
            horizontal_sens: 0.0,
            sens_scale: "pubg".into(),
            cm_per_360: 455.98,
            source: "manual_settings".into(),
            ..Default::default()
        };
        let mut state = SensLabState::default();
        state.apply_live_sensitivity(&live, 90.25, None);
        assert_eq!(state.base_cm_text, "455.98");
        assert!(generate_guided_ladder(state.base_cm, state.scale, 400.0).is_empty());
        let edit = state.on_in_game_sens_text_changed(400).unwrap();
        assert_eq!(edit.horizontal_sens, Some(0.0));
        assert!((edit.base_cm - 455.98).abs() < 0.005);
    }

    #[test]
    fn no_eligible_click_or_tracking_sample_cannot_produce_optimal() {
        let no_gain = mk_cached_run(0.0, 0.0, 0.0, 0.0, true);
        let d = evaluate_current_sensitivity_from_history(
            &[&no_gain; 3], 66.4, TargetGameProfile::HybridArena, "", "",
        );
        assert_eq!(d.level, SilentSensVerdictLevel::InsufficientData);
        assert_eq!((d.click_runs, d.tracking_runs), (0, 0));
        assert!(d.suggested_cm_per_360.is_none());
    }

    #[test]
    fn history_needs_actual_evidence_for_the_selected_profile() {
        let click = mk_cached_run(36.0, 9.0, 0.03, 0.0, false);
        let empty = mk_cached_run(0.0, 0.0, 0.0, 0.0, true);
        for (runs, profile) in [
            ([&click, &empty, &empty], TargetGameProfile::HybridArena),
            ([&click; 3], TargetGameProfile::PureTracking),
        ] {
            let d = evaluate_current_sensitivity_from_history(&runs, 66.4, profile, "", "");
            assert_eq!(d.level, SilentSensVerdictLevel::InsufficientData);
            assert!(d.suggested_cm_per_360.is_none());
        }
    }

    #[test]
    fn history_requires_three_runs_at_current_setting() {
        let old = mk_cached_run(36.0, 9.0, 0.03, 1.0, false);
        let mut current = old.clone();
        current.cm_per_360 = Some(50.8);
        let mut runs = vec![&old; 30];
        for n in 0..=3 {
            let d = evaluate_current_sensitivity_from_history(
                &runs,
                50.8,
                TargetGameProfile::HybridArena,
                "",
                "",
            );
            assert_eq!(d.analyzed_runs, n);
            assert_eq!(d.level == SilentSensVerdictLevel::InsufficientData, n < 3);
            runs.push(&current);
        }
    }

    #[test]
    fn mixed_click_errors_follow_the_larger_median() {
        for (over, under, evidence) in [
            (28.03, 50.76, "median undershoot"),
            (50.76, 28.03, "median overshoot"),
            (35.0, 35.0, "Both overshoot"),
        ] {
            let run = mk_cached_run(over, under, 0.03, 1.0, false);
            let d = evaluate_current_sensitivity_from_history(
                &[&run; 3],
                66.4,
                TargetGameProfile::HybridArena,
                "",
                "",
            );
            assert!(d.evidence_en.iter().any(|line| line.contains(evidence)));
        }
    }

    #[test]
    fn test_silent_sensitivity_diagnosis_detects_high_low_and_optimal() {
        // 1. 过高案例：严重过冲 + 震颤偏高 + 牵拉偏高 -> 判定 TooHigh 并建议增大 cm/360°
        let high_runs = [
            mk_cached_run(36.0, 9.0, 0.085, 1.15, false),
            mk_cached_run(33.0, 11.0, 0.075, 1.13, false),
            mk_cached_run(38.0, 8.0, 0.080, 1.16, true),
        ];
        let high_refs: Vec<&CachedSensRun> = high_runs.iter().collect();
        let d_high = evaluate_current_sensitivity_from_history(
            &high_refs,
            66.4,
            TargetGameProfile::HybridArena,
            "hard",
            "speed",
        );
        assert_eq!(d_high.level, SilentSensVerdictLevel::TooHigh);
        assert!(d_high.suggested_cm_per_360.unwrap() > 66.4);

        // 2. 过低案例：严重欠冲 + 手臂增益短 + 跟枪滞后 -> 判定 TooLow 并建议缩小 cm/360°
        let low_runs = [
            mk_cached_run(8.0, 35.0, 0.025, 0.83, false),
            mk_cached_run(9.0, 33.0, 0.030, 0.85, false),
            mk_cached_run(10.0, 32.0, 0.028, 0.84, true),
        ];
        let low_refs: Vec<&CachedSensRun> = low_runs.iter().collect();
        let d_low = evaluate_current_sensitivity_from_history(
            &low_refs,
            66.4,
            TargetGameProfile::HybridArena,
            "soft",
            "control",
        );
        assert_eq!(d_low.level, SilentSensVerdictLevel::TooLow);
        assert!(d_low.suggested_cm_per_360.unwrap() < 66.4);

        // 3. 合适案例：过冲/欠冲均衡、低震颤、跟枪同步接近 1.0 -> 判定 Optimal
        let ok_runs = [
            mk_cached_run(14.0, 13.0, 0.032, 1.01, false),
            mk_cached_run(15.0, 15.0, 0.035, 0.99, false),
            mk_cached_run(13.0, 14.0, 0.031, 1.02, true),
        ];
        let ok_refs: Vec<&CachedSensRun> = ok_runs.iter().collect();
        let d_ok = evaluate_current_sensitivity_from_history(
            &ok_refs,
            66.4,
            TargetGameProfile::HybridArena,
            "soft",
            "balanced",
        );
        assert_eq!(d_ok.level, SilentSensVerdictLevel::Optimal);
        assert!(d_ok.suggested_cm_per_360.is_none());
    }

    #[test]
    fn test_render_sensor_calibration_plain_language_and_widths() {
        let mut tilted = mk_cached_run(14.0, 14.0, 0.03, 1.0, false);
        tilted.calibration = Some(crate::types::SensitivityMeta {
            sensor_angle_east_median_deg: 3.5,
            sensor_angle_west_median_deg: 3.1,
            sensor_angle_sample_count: 14,
            empirical_cm_per_360: 42.0,
            empirical_pitch_cm_per_360: 38.0,
            ..Default::default()
        });
        let mut wrist_arc = mk_cached_run(14.0, 14.0, 0.03, 1.0, false);
        wrist_arc.calibration = Some(crate::types::SensitivityMeta {
            sensor_angle_east_median_deg: 4.0,
            sensor_angle_west_median_deg: -4.2,
            sensor_angle_sample_count: 12,
            empirical_cm_per_360: 40.0,
            empirical_pitch_cm_per_360: 40.0,
            ..Default::default()
        });
        let empty = mk_cached_run(14.0, 14.0, 0.03, 1.0, false);

        for (lang, width, runs_slice) in [
            (UiLang::Zh, 960.0, vec![&tilted]),
            (UiLang::En, 960.0, vec![&wrist_arc]),
            (UiLang::Zh, 520.0, vec![&empty]),
        ] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(width, 400.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let viewport = ui.max_rect();
                        render_sensor_calibration(ui, lang, &runs_slice);
                        assert!(
                            ui.min_rect().right() <= viewport.right() + 4.0,
                            "sensor calibration overflowed at width={width}"
                        );
                    });
                },
            );
            assert!(!out.shapes.is_empty());
        }
    }

    #[test]
    fn test_tremor_and_drift_without_overshoot_do_not_trigger_too_high_or_biased_probe() {
        // 1. 过冲/欠冲均衡，但高频震颤 + 按键牵拉偏高 -> 不得误报 TooHigh，保持 Optimal 并提示排查握持
        let mut tense_runs = [
            mk_cached_run(14.0, 14.0, 0.11, 1.00, false),
            mk_cached_run(15.0, 15.0, 0.10, 0.99, false),
            mk_cached_run(13.0, 14.0, 0.12, 1.01, true),
        ];
        for r in &mut tense_runs {
            r.click_drift_norm = 0.16;
        }
        let refs: Vec<&CachedSensRun> = tense_runs.iter().collect();
        let diag = evaluate_current_sensitivity_from_history(
            &refs,
            66.4,
            TargetGameProfile::HybridArena,
            "soft",
            "balanced",
        );
        assert_eq!(diag.level, SilentSensVerdictLevel::Optimal);
        assert!(diag.suggested_cm_per_360.is_none());
        assert!(diag.action_zh.contains("握持"));

        // 2. <3 档且过冲/欠冲均衡时，不误报「偏欠冲/滞后」
        let balanced_bucket = vec![SensBucketMetrics {
            cm_per_360: 40.0,
            total_runs: 3,
            scored_runs: 3,
            overshoot_pct: 14.0,
            undershoot_pct: 14.0,
            on_target_initial_pct: 72.0,
            tremor_8_25hz_ratio: 0.04,
            ..Default::default()
        }];
        let verdict = fit_sensitivity_curve(&balanced_bucket, TargetGameProfile::HybridArena);
        match verdict {
            SensFitVerdict::ProbeOnly {
                suggested_next_cm,
                reason_zh,
                ..
            } => {
                assert!(suggested_next_cm.is_none());
                assert!(!reason_zh.contains("偏欠冲"));
            }
            _ => panic!("expected ProbeOnly"),
        }
    }

    fn click_sens_control(
        frame: &mut impl FnMut(Vec<Event>) -> FullOutput,
        label: &str,
    ) -> FullOutput {
        frame(vec![]);
        let pos = frame(vec![])
            .shapes
            .into_iter()
            .find_map(|c| match c.shape {
                Shape::Text(t) if t.galley.text().contains(label) => {
                    let pos = t.galley.rect.translate(t.pos.to_vec2()).center();
                    assert!(c.clip_rect.contains(pos), "{label} 裁切");
                    Some(pos)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("未找到 {label}"));
        let click = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::default(),
        };
        frame(vec![Event::PointerMoved(pos)]);
        frame(vec![click(true)]);
        frame(vec![click(false)])
    }

    fn round_sessions(dir: &Path) -> Vec<SessionSummaryEntry> {
        let mut report = AiCoachSessionReport::default();
        report.session_meta.duration_sec = 60.0;
        report.session_meta.integrity_check.telemetry_shots_fired = 100;
        report.session_meta.integrity_check.official_shots_fired = 100;
        report.session_meta.sensitivity = Some(SensitivityMeta {
            cm_per_360: 35.0,
            ..Default::default()
        });
        report
            .flick_kinetics
            .initial_landing_classification_pct
            .on_target_initial = 75.0;
        for (i, (scene, stamp, acc)) in [
            ("Test", "2023-01-01T23:55:00Z", 10.0),
            ("Test", "2023-01-01T23:59:59Z", 20.0), // 同秒截断，无法证明在点击之后
            ("Test", "2023-01-01T23:59:59.500Z", 30.0), // 精确起点，本轮热身
            ("Test", "2023-01-02T00:00:00Z", 80.0), // 下一整秒
            ("Test", "2023-01-02T08:00:01+08:00", 100.0),
            ("Test", "", 40.0),
            ("Test", "invalid", 50.0),
            ("Test", "2099-01-01T00:00:00Z", 60.0),
            ("Other", "2023-01-02T00:00:00Z", 70.0),
            ("Old", "2023-01-01T23:55:00Z", 10.0),
        ]
        .into_iter()
        .enumerate()
        {
            report.session_meta.scenario_name = scene.into();
            report.session_meta.timestamp_utc = stamp.into();
            report.overall_summary.accuracy_pct = acc;
            fs::write(
                dir.join(format!("{i}.json")),
                serde_json::to_vec(&report).unwrap(),
            )
            .unwrap();
        }
        let mut sessions = vec![];
        crate::gui::data::scan_sessions_recursive_one_level(dir, &mut sessions);
        sessions
    }

    #[test]
    fn round_uses_recorded_starts_across_midnight_before_warmup_and_scenario_counts() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("sens-round-").unwrap();
        let mut sessions = round_sessions(dir.path());
        let start = parse_timestamp_utc_to_epoch_ms("2023-01-01T23:59:59.500Z").unwrap();
        // 模拟历史报告全在本轮复制过，且缺少时间戳的列表行已回退至新的文件时间。
        for entry in &mut sessions {
            entry.modified_epoch_secs = start / 1000 + 1;
            if parse_timestamp_utc_to_epoch_ms(&entry.timestamp_utc).is_none() {
                entry.epoch_ms = entry.modified_epoch_secs * 1000;
            }
        }
        let mut state = SensLabState::default();
        assert_eq!(state.round_started_ms, None);
        state.refresh_cache(&sessions);
        let (runs, counts) = select_sens_runs(
            &sessions,
            &state.run_cache,
            "Test",
            Some(start..=start + 1500),
        );
        assert_eq!((counts["Test"], counts["Other"], counts["Old"]), (3, 1, 0));
        let buckets = cluster_runs_into_buckets(&runs);
        assert_eq!((runs.len(), buckets.len()), (3, 1));
        assert_eq!(buckets[0].scored_runs, 2);
        assert_eq!(buckets[0].accuracy_median_pct, 90.0);
        assert_eq!(
            select_sens_runs(&sessions, &state.run_cache, "", None)
                .0
                .len(),
            10
        );
    }

    #[test]
    fn round_controls_filter_real_ladder_and_packet_then_restore_history() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("sens-round-ui-").unwrap();
        let sessions = round_sessions(dir.path());
        for zoom in [1.0, 1.35] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let mut state = SensLabState {
                scenario_filter: "Test".into(),
                round_started_ms: parse_timestamp_utc_to_epoch_ms("2023-01-01T23:59:59.500Z"),
                ..Default::default()
            };
            let mut frame = |events| {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        Pos2::ZERO,
                        Vec2::new(720.0, 3000.0) / zoom,
                    )),
                    events,
                    ..Default::default()
                };
                ctx.run(input, |ctx| {
                    let actions = render_sens_lab_page(
                        ctx,
                        UiLang::En,
                        dir.path(),
                        &sessions,
                        None,
                        800,
                        "cm360",
                        103.0,
                        "",
                        "",
                        "",
                        "",
                        "",
                        &mut state,
                    );
                    assert!(actions.synced_profile.is_none());
                })
            };
            let copy = "Copy Packet for Web AI";
            let ladder_done = |out: &FullOutput| {
                out.shapes.iter().any(|c| {
                    matches!(&c.shape, Shape::Text(t) if t.galley.text().contains("Scored 2/2 · Done"))
                })
            };
            let scoped = click_sens_control(&mut frame, copy);
            assert!(ladder_done(&scoped));
            let bounds = |prefix: &str| {
                scoped
                    .shapes
                    .iter()
                    .find_map(|c| match &c.shape {
                        Shape::Text(t) if t.galley.text().starts_with(prefix) => {
                            Some(t.galley.rect.translate(t.pos.to_vec2()))
                        }
                        _ => None,
                    })
                    .unwrap()
            };
            assert!(!bounds("Show All History").intersects(bounds("This round only")));
            let md = scoped.platform_output.copied_text;
            assert!(md.contains("Test · 仅本轮实验 · 有效 3 局"));
            assert!(md.contains("| 35.00 | 2 (3) | 90.0%"));
            assert!(!md.contains("2023-01"));
            click_sens_control(&mut frame, "Show All History");
            let all = click_sens_control(&mut frame, copy)
                .platform_output
                .copied_text;
            assert!(all.contains("| 35.00 | 7 (8) |"));
            assert!(!all.contains("仅本轮实验"));
            click_sens_control(&mut frame, "Start New Round");
            let fresh = click_sens_control(&mut frame, copy);
            assert!(fresh
                .platform_output
                .copied_text
                .contains("Test · 仅本轮实验 · 有效 0 局"));
            assert!(!ladder_done(&fresh));
            click_sens_control(&mut frame, "Show All History");
            assert_eq!(
                click_sens_control(&mut frame, copy)
                    .platform_output
                    .copied_text,
                all
            );
            assert_eq!(state.round_started_ms, None);
            assert_eq!(state.scenario_filter, "Test");
        }
    }

    #[test]
    fn round_button_sits_in_control_bar_and_shows_hover_tooltip() {
        for lang in [UiLang::Zh, UiLang::En] {
            for (round_started_ms, btn_label, expected_tip) in [
                (
                    None,
                    tr(lang, "开始本轮实验", "Start New Round"),
                    tr(
                        lang,
                        "开启新一轮灵敏度对比实验",
                        "Start a fresh sensitivity test round",
                    ),
                ),
                (
                    Some(1_705_869_523_512),
                    tr(lang, "恢复全部历史", "Show All History"),
                    tr(lang, "结束本轮实验筛选", "End this round filter"),
                ),
            ] {
                let ctx = egui::Context::default();
                crate::gui::theme::configure_visuals_and_fonts(&ctx);
                ctx.style_mut(|s| s.interaction.tooltip_delay = 0.0);
                let mut state = SensLabState {
                    round_started_ms,
                    ..Default::default()
                };
                let mut t = 0.0_f64;
                let mut frame = |events| {
                    t += 0.1;
                    let input = RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 900.0))),
                        time: Some(t),
                        events,
                        ..Default::default()
                    };
                    ctx.run(input, |ctx| {
                        render_sens_lab_page(
                            ctx, lang, Path::new("."), &[], None, 1600, "Quake",
                            100.0, "", "", "", "", "", &mut state,
                        );
                    })
                };
                frame(vec![]);
                let out = frame(vec![]);
                let find_text = |label: &str| {
                    out.shapes
                        .iter()
                        .find_map(|c| match &c.shape {
                            Shape::Text(t) if t.galley.text() == label => {
                                Some(t.galley.rect.translate(t.pos.to_vec2()))
                            }
                            _ => None,
                        })
                        .unwrap_or_else(|| panic!("未找到 {label}"))
                };
                let export_rect = find_text(tr(
                    lang,
                    "导出客观 AI 裁判包 (.md)",
                    "Export Objective AI Packet (.md)",
                ));
                let btn_rect = find_text(btn_label);
                assert!(
                    btn_rect.top() > export_rect.bottom(),
                    "{lang:?} {btn_label} 应位于导出按钮下方：{btn_rect:?} vs {export_rect:?}"
                );
                frame(vec![Event::PointerMoved(btn_rect.center())]);
                let hovered = frame(vec![]);
                let tip_visible = hovered.shapes.iter().any(|c| match &c.shape {
                    Shape::Text(t) => t.galley.text().contains(expected_tip),
                    _ => false,
                });
                assert!(
                    tip_visible,
                    "{lang:?} 悬停 {btn_label} 未显示预期注释：{expected_tip}"
                );
            }
        }
    }

    #[test]
    fn objective_export_buttons_fit_narrow_viewports() {
        for lang in [UiLang::Zh, UiLang::En] {
            for (width, scale) in [(1360.0, 1.0), (640.0, 1.5), (520.0, 1.35), (480.0, 1.5)] {
                let ctx = egui::Context::default();
                crate::gui::theme::configure_visuals_and_fonts(&ctx);
                crate::gui::settings::apply_ui_font_scale_for_test(&ctx, scale);
                let frame = |state: &mut SensLabState| {
                    let input = RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 620.0))),
                        ..Default::default()
                    };
                    ctx.run(input, |ctx| {
                        render_sens_lab_page(
                            ctx, lang, Path::new("."), &[], None, 1600, "Quake",
                            100.0, "", "", "", "", "", state,
                        );
                    })
                };
                for round_started_ms in [None, Some(1_705_869_523_512)] {
                    let mut state = SensLabState { round_started_ms, ..Default::default() };
                    frame(&mut state);
                    let out = frame(&mut state);
                    for label in [
                        tr(lang, "导出客观 AI 裁判包 (.md)", "Export Objective AI Packet (.md)"),
                        tr(lang, "复制客观包给网页 AI", "Copy Packet for Web AI"),
                    ] {
                        let visible = out.shapes.iter().any(|s| match &s.shape {
                            Shape::Text(t) if t.galley.text() == label => s.clip_rect
                                .expand(1.0)
                                .contains_rect(t.galley.mesh_bounds.translate(t.pos.to_vec2())),
                            _ => false,
                        });
                        assert!(visible, "{lang:?} {width}pt {scale}x 按钮 {label} 缺失或被裁切");
                    }
                }
            }
        }
    }

    #[test]
    fn use_live_fills_the_calculator_without_writing_a_manual_override() {
        let live = SensitivityMeta {
            dpi: 1600,
            horizontal_sens: 35.5,
            sens_scale: "cm360".into(),
            cm_per_360: 35.5,
            source: "auto_weaponsettings_ini".into(),
            ..Default::default()
        };
        for zoom in [1.0, 1.35] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let mut state = SensLabState {
                initialized_from_settings: true,
                ..Default::default()
            };
            let mut frame = |events| {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 850.0) / zoom)),
                    events,
                    ..Default::default()
                };
                ctx.run(input, |ctx| {
                    let actions = render_sens_lab_page(
                        ctx, UiLang::En, Path::new("."), &[], Some(&live), live.dpi, "cm360",
                        90.25, "", "", "", "", "", &mut state,
                    );
                    assert!(actions.synced_profile.is_none());
                })
            };
            click_sens_control(&mut frame, "Use Live");
            assert_eq!(state.base_cm, 35.5);
            assert_eq!(state.effective_fov(), 90.25);
        }
    }

    #[test]
    fn sens_lab_calculator_roundtrips_without_drift_and_keeps_cm_on_dpi_and_fov_changes() {
        let mut st = SensLabState {
            dpi_text: "800".into(),
            scale: SensScale::Valorant,
            in_game_sens_text: "0.35".into(),
            ..Default::default()
        };
        let sync1 = st.on_in_game_sens_text_changed(800).unwrap();
        let expected_cm = to_cm_per_360_with_fov(SensScale::Valorant, 0.35, 800.0, 103.0).unwrap();
        assert!((st.base_cm - expected_cm).abs() < 1e-6);
        assert!((sync1.base_cm - expected_cm).abs() < 1e-6);

        // 连续跨 7 款游戏（含仿射 BF6 与 FOV Splitgate）切换再切回 Valorant，base_cm 零漂移
        for sc in [
            SensScale::CounterStrike,
            SensScale::Overwatch,
            SensScale::Strinova,
            SensScale::Battlefield6,
            SensScale::Splitgate,
            SensScale::TheFinals,
            SensScale::Valorant,
        ] {
            let sync = st.on_scale_changed(sc, 800).unwrap();
            assert!((sync.base_cm - expected_cm).abs() < 1e-6);
        }
        let back_val: f64 = st.in_game_sens_text.parse().unwrap();
        assert!((back_val - 0.35).abs() < 1e-4, "back_val={back_val}");

        // 改 DPI 800 -> 1600：保持 base_cm 不变，游戏内灵敏度精确减半
        st.dpi_text = "1600".into();
        let dpi_sync = st.on_dpi_text_changed().unwrap();
        assert!((dpi_sync.base_cm - expected_cm).abs() < 1e-6);
        let half_val: f64 = st.in_game_sens_text.parse().unwrap();
        assert!((half_val - 0.175).abs() < 1e-4, "half_val={half_val}");

        // 切到 GTA 5（@1600 DPI 最慢约 17.42cm），46.65cm 超出范围：诚实警告且不破坏 base_cm
        let gta_sync = st.on_scale_changed(SensScale::Gta5, 1600).unwrap();
        assert!(gta_sync.horizontal_sens.is_none());
        assert!(st.conversion_warning.is_some());
        assert!((st.base_cm - expected_cm).abs() < 1e-6);
        // 切回 Valorant 立即恢复
        let rec_sync = st.on_scale_changed(SensScale::Valorant, 1600).unwrap();
        assert!(st.conversion_warning.is_none());
        assert!(rec_sync.horizontal_sens.is_some());

        // PUBG 改 FOV (90 -> 103)：保持 base_cm 不变，游戏内灵敏度同步更新
        st.on_scale_changed(SensScale::Pubg, 1600);
        let pubg_90: f64 = st.in_game_sens_text.parse().unwrap();
        st.fov_text = "103".into();
        let fov_sync = st.on_fov_text_changed(1600).unwrap();
        assert!((fov_sync.base_cm - expected_cm).abs() < 1e-6);
        let pubg_103: f64 = st.in_game_sens_text.parse().unwrap();
        assert!(pubg_103 < pubg_90, "增大 FOV 应降低 PUBG 灵敏度滑块以维持同 cm/360°");
    }
}
