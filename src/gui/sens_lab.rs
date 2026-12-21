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
    let wide = ui.available_width() >= 540.0;
    let render_toggle = |ui: &mut egui::Ui,
                         round_started_ms: &mut Option<u64>,
                         feedback: &mut Option<(bool, String, Option<PathBuf>)>,
                         button_tooltip: &str|
     -> bool {
        let active = round_started_ms.is_some();
        let label = if active {
            tr(lang, "恢复全部历史", "Show All History")
        } else {
            tr(lang, "开始本轮实验", "Start New Round")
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
            true
        } else {
            false
        }
    };
    let active = round_started_ms.is_some();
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
    let render_hint = |ui: &mut egui::Ui| {
        let hint = RichText::new(status.clone()).size(11.5).color(status_color);
        ui.add(Label::new(hint).wrap())
            .on_hover_text(button_tooltip);
    };
    if wide {
        // 宽屏下让提示只在按钮右侧折行，避免第二行回到最左边覆盖较高的按钮。
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr(lang, "样本范围:", "Sample Scope:"))
                    .size(11.5)
                    .color(palette::TEXT_SECONDARY),
            );
            changed |= render_toggle(ui, round_started_ms, feedback, button_tooltip);
            render_hint(ui);
        });
    } else {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr(lang, "样本范围:", "Sample Scope:"))
                    .size(11.5)
                    .color(palette::TEXT_SECONDARY),
            );
            changed |= render_toggle(ui, round_started_ms, feedback, button_tooltip);
        });
        ui.add_space(2.0);
        render_hint(ui);
    }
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
                    let all_valid_len = all_valid_runs.len();
                    let cfg_profile = &mut state.profile;
                    let cfg_scale = &mut state.scale;
                    let cfg_scenario = &mut state.scenario_filter;
                    let cfg_sens_text = &mut state.in_game_sens_text;
                    let cfg_fov_text = &mut state.fov_text;
                    let cfg_dpi_text = &mut state.dpi_text;
                    let cfg_base_cm_text = &mut state.base_cm_text;
                    let cfg_round_started_ms = &mut state.round_started_ms;
                    let cfg_feedback = &mut state.feedback;
                    let cfg_conversion_warning = &mut state.conversion_warning;
                    let need_fov = cfg_scale.requires_fov();
                    egui::Frame::none()
                        .fill(palette::BG_CARD)
                        .stroke(Stroke::new(1.0, palette::BORDER))
                        .rounding(Rounding::same(12.0))
                        .inner_margin(Margin::symmetric(14.0, 10.0))
                        .show(ui, |ui| {
                            // 显式响应式行排布：避免 egui horizontal_wrapped 在折行边界造成 ComboBox/TextEdit 重叠或裁切
                            let avail_w = ui.available_width();
                            let combo_max_w = (avail_w - 110.0).clamp(110.0, 210.0);
                            let sc_label = if cfg_scenario.is_empty() {
                                format!(
                                    "{} ({})",
                                    tr(lang, "全部有效场景", "All Scenarios"),
                                    all_valid_len
                                )
                            } else {
                                cfg_scenario.clone()
                            };
                            let draw_profile = |ui: &mut egui::Ui, profile: &mut TargetGameProfile, w: f32| {
                                ui.label(
                                    RichText::new(tr(lang, "游戏侧重:", "Profile:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                egui::ComboBox::from_id_source("sens_lab_profile_combo")
                                    .selected_text(profile.label(lang))
                                    .width(w)
                                    .show_ui(ui, |ui| {
                                        for p in TargetGameProfile::ALL {
                                            ui.selectable_value(profile, p, p.label(lang));
                                        }
                                    });
                            };
                            let draw_scale = |ui: &mut egui::Ui,
                                              scale: &mut SensScale,
                                              pending: &mut Option<PendingCalcEdit>,
                                              w: f32| {
                                ui.label(
                                    RichText::new(tr(lang, "换算比例:", "Scale:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                let prev_scale = *scale;
                                egui::ComboBox::from_id_source("sens_lab_scale_combo")
                                    .selected_text(scale.display_name())
                                    .width(w)
                                    .height(320.0)
                                    .show_ui(ui, |ui| {
                                        for sc in SensScale::ALL_SELECTABLE {
                                            ui.selectable_value(scale, sc, sc.display_name());
                                        }
                                    });
                                if *scale != prev_scale {
                                    *pending = Some(PendingCalcEdit::Scale(prev_scale, *scale));
                                }
                            };
                            let draw_scenario = |ui: &mut egui::Ui, scenario_filter: &mut String, w: f32| {
                                ui.label(
                                    RichText::new(tr(lang, "分析场景:", "Scenario:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                // ComboBox::width 只保证最小宽度；先按当行实际宽度截断长场景名。
                                let w = w.min(ui.available_width());
                                let spacing = ui.spacing();
                                let text_width = (w
                                    - 2.0 * spacing.button_padding.x
                                    - spacing.icon_width
                                    - spacing.icon_spacing)
                                    .max(0.0);
                                let selected = egui::WidgetText::from(sc_label.as_str()).into_galley(
                                    ui,
                                    Some(egui::TextWrapMode::Truncate),
                                    text_width,
                                    egui::TextStyle::Button,
                                );
                                egui::ComboBox::from_id_source("sens_lab_scenario_combo")
                                    .selected_text(selected)
                                    .width(w)
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            scenario_filter,
                                            String::new(),
                                            tr(lang, "全部有效场景", "All Scenarios"),
                                        );
                                        for (sc, cnt) in &scenario_names {
                                            ui.selectable_value(
                                                scenario_filter,
                                                sc.clone(),
                                                format!("{} ({})", sc, cnt),
                                            );
                                        }
                                    })
                                    .response
                                    .on_hover_text(sc_label.as_str());
                            };

                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                            if avail_w >= 920.0 {
                                let w = ((avail_w - 280.0) / 3.0).clamp(150.0, 210.0);
                                ui.horizontal(|ui| {
                                    draw_profile(ui, cfg_profile, w);
                                    ui.add_space(6.0);
                                    draw_scale(ui, cfg_scale, &mut pending_edit, w);
                                    ui.add_space(6.0);
                                    draw_scenario(ui, cfg_scenario, w);
                                });
                            } else if avail_w >= 580.0 {
                                let w2 = ((avail_w - 190.0) / 2.0).clamp(140.0, 210.0);
                                ui.horizontal(|ui| {
                                    draw_profile(ui, cfg_profile, w2);
                                    ui.add_space(6.0);
                                    draw_scale(ui, cfg_scale, &mut pending_edit, w2);
                                });
                                ui.horizontal(|ui| {
                                    draw_scenario(ui, cfg_scenario, w2.min(combo_max_w));
                                });
                            } else {
                                ui.horizontal(|ui| {
                                    draw_profile(ui, cfg_profile, combo_max_w);
                                });
                                ui.horizontal(|ui| {
                                    draw_scale(ui, cfg_scale, &mut pending_edit, combo_max_w);
                                });
                                ui.horizontal(|ui| {
                                    draw_scenario(ui, cfg_scenario, combo_max_w);
                                });
                            }

                            let live_cm = current_sens
                                .filter(|c| c.cm_per_360 > 1.0)
                                .map(|c| c.cm_per_360);
                            let draw_sens = |ui: &mut egui::Ui,
                                             sens_text: &mut String,
                                             fov_text: &mut String,
                                             pending: &mut Option<PendingCalcEdit>| {
                                ui.label(
                                    RichText::new(tr(lang, "游戏内灵敏度:", "In-Game Sens:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                let sens_resp = ui.add(
                                    egui::TextEdit::singleline(sens_text)
                                        .hint_text("0.35")
                                        .desired_width(72.0),
                                );
                                if sens_resp.changed() {
                                    *pending = Some(PendingCalcEdit::InGameSens);
                                }
                                if need_fov {
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new("FOV:")
                                            .size(11.5)
                                            .color(palette::TEXT_SECONDARY),
                                    );
                                    let fov_resp = ui.add(
                                        egui::TextEdit::singleline(fov_text)
                                            .hint_text("103")
                                            .desired_width(46.0),
                                    );
                                    ui.label(
                                        RichText::new("°")
                                            .size(11.5)
                                            .color(palette::TEXT_MUTED),
                                    );
                                    if fov_resp.changed() {
                                        *pending = Some(PendingCalcEdit::Fov);
                                    }
                                }
                            };
                            let draw_dpi = |ui: &mut egui::Ui,
                                            dpi_text: &mut String,
                                            pending: &mut Option<PendingCalcEdit>| {
                                ui.label(
                                    RichText::new("DPI:")
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                let dpi_resp = ui.add(
                                    egui::TextEdit::singleline(dpi_text)
                                        .desired_width(54.0),
                                );
                                if dpi_resp.changed() {
                                    *pending = Some(PendingCalcEdit::Dpi);
                                }
                            };
                            let draw_base_cm = |ui: &mut egui::Ui,
                                                base_cm_text: &mut String,
                                                pending: &mut Option<PendingCalcEdit>,
                                                inline_use_live: bool| {
                                ui.label(
                                    RichText::new(tr(lang, "基准 cm/360°:", "Base cm/360°:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                let cm_resp = ui.add(
                                    egui::TextEdit::singleline(base_cm_text)
                                        .desired_width(58.0),
                                );
                                if cm_resp.changed() {
                                    *pending = Some(PendingCalcEdit::BaseCm);
                                }
                                if inline_use_live {
                                    if let Some(cm) = live_cm {
                                        if ui
                                            .small_button(format!(
                                                "{} ({:.1}cm)",
                                                tr(lang, "填入当前", "Use Live"),
                                                cm
                                            ))
                                            .clicked()
                                        {
                                            *pending = Some(PendingCalcEdit::UseLive);
                                        }
                                    }
                                }
                            };

                            let one_row_need = 480.0
                                + if need_fov { 120.0 } else { 0.0 }
                                + if live_cm.is_some() { 150.0 } else { 0.0 };
                            if avail_w >= one_row_need {
                                ui.horizontal(|ui| {
                                    draw_sens(ui, cfg_sens_text, cfg_fov_text, &mut pending_edit);
                                    ui.add_space(6.0);
                                    draw_dpi(ui, cfg_dpi_text, &mut pending_edit);
                                    ui.add_space(6.0);
                                    draw_base_cm(ui, cfg_base_cm_text, &mut pending_edit, true);
                                });
                            } else if avail_w >= 460.0 {
                                ui.horizontal(|ui| {
                                    draw_sens(ui, cfg_sens_text, cfg_fov_text, &mut pending_edit);
                                    ui.add_space(6.0);
                                    draw_dpi(ui, cfg_dpi_text, &mut pending_edit);
                                });
                                ui.horizontal(|ui| {
                                    draw_base_cm(ui, cfg_base_cm_text, &mut pending_edit, true);
                                });
                            } else {
                                ui.horizontal(|ui| {
                                    draw_sens(ui, cfg_sens_text, cfg_fov_text, &mut pending_edit);
                                });
                                ui.horizontal(|ui| {
                                    draw_dpi(ui, cfg_dpi_text, &mut pending_edit);
                                });
                                let inline_btn = avail_w >= 340.0;
                                ui.horizontal(|ui| {
                                    draw_base_cm(ui, cfg_base_cm_text, &mut pending_edit, inline_btn);
                                });
                                if !inline_btn {
                                    if let Some(cm) = live_cm {
                                        ui.horizontal(|ui| {
                                            if ui
                                                .small_button(format!(
                                                    "{} ({:.1}cm)",
                                                    tr(lang, "填入当前", "Use Live"),
                                                    cm
                                                ))
                                                .clicked()
                                            {
                                                pending_edit = Some(PendingCalcEdit::UseLive);
                                            }
                                        });
                                    }
                                }
                            }

                            ui.add_space(4.0);
                            ui.separator();
                            ui.add_space(2.0);
                            if render_round_scope(ui, lang, cfg_round_started_ms, cfg_feedback) {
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

                            if let Some(ref warn) = *cfg_conversion_warning {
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
mod tests;
