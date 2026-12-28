//! 灵敏度教练与灵敏度实验室（`src/gui/sens_lab.rs`）。
//!
//! 双层解耦架构：
//! - **Layer 1（本地确定性生物力学分析与可视化）**：仅在应用内运行，基于 500Hz 3D 遥测指标
//!   构建多梯度（`±0.35 cm/360°` 聚合）生物力学损失函数 `L(S)`、对数空间加权二次抛物线拟合、
//!   动作幅度分段比较与交错式 5 档无盲目实验向导；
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
use crate::gui::data::SessionScanCache;
use crate::gui::i18n::{tr, UiLang};
use crate::gui::settings::{find_grip_preset, open_folder_or_select_file};
use crate::gui::theme::{palette, RichTextExt};
use crate::types::{AiCoachSessionReport, SensitivityMeta};

mod buckets;
mod cache;
mod experiment;
mod loss;
mod robust_fit;
mod confidence;
mod controls;
mod export_controls;
use controls::PendingCalcEdit;
mod ladder;
mod guide;
mod diagnosis;
mod math;
mod objective_packet;
mod cards;
mod charts;

use buckets::{extract_sens_run_from_report, select_sens_runs, CachedSensRun};
#[cfg(test)]
use buckets::cluster_runs_into_buckets;
use diagnosis::summarize_weakest_octant;
pub use diagnosis::{SilentSensDiagnosis, SilentSensVerdictLevel};
pub use math::{generate_guided_ladder, generate_guided_ladder_with_fov, GuidedSensStep, SensBucketMetrics, TargetGameProfile};
use math::CLUSTER_TOL_CM;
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
    analysis: Option<cache::Cache>,
    generation: Option<u64>,
    // Freeze the physical plan on round start. Calculator edits do not relabel recorded runs.
    anchor: Option<(u64, f64, String)>,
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
    /// 按报告路径及内容签名 缓存的单局灵敏度遥测摘要
    run_cache: HashMap<PathBuf, (u64, Option<CachedSensRun>)>,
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
            analysis: None,
            generation: None,
            anchor: None,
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
    fn refresh_cache(&mut self, sessions: &[SessionSummaryEntry], generation:u64, index:&SessionScanCache) {
        if self.generation==Some(generation){return}
        self.analysis=None;
        let mut previous=std::mem::take(&mut self.run_cache);
        for entry in sessions {
            if entry.is_backfill || entry.is_synthetic || entry.is_empty_run {
                continue;
            }
            // SessionScanCache includes the file stamp and content hash, even for same-second rewrites.
            let version=index.signature(std::slice::from_ref(entry));
            if let Some(cached)=previous.remove(&entry.path).filter(|(v,_)|*v==version){
                self.run_cache.insert(entry.path.clone(),cached);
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
            self.run_cache.insert(entry.path.clone(), (version,parsed));
        }
        self.generation=Some(generation);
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
            .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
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

/// App 的旧无头页面测试只提供列表，没有扫描索引。仍使用同一渲染与估计路径。
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_unindexed_page(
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
    _surface: &str,
    _glide: &str,
    state: &mut SensLabState,
) -> SensLabUiActions {
    let index = SessionScanCache::default();
    render_sens_lab_page(
        ctx, lang, save_dir, sessions, current_sens, default_dpi, default_scale, default_fov,
        grip_key, mouse_summary, mousepad_summary, index.signature(sessions), &index, state,
    )
}

/// 词典保留旧版本定义。只在实验室里按当前版本解释门禁和复测区间。
fn help_marker(ui: &mut egui::Ui, lang: UiLang, term: &str) {
    use crate::gui::glossary::texts;
    let text = match term {
        texts::SENS_GATING => tr(
            lang,
            "每次换档先热身。五档轮换测试顺序，五组各档覆盖全部顺位，再用不同顺序单独确认。三档即可探索候选，历史只用于探索。",
            "Warm up after each change. Rotate five steps across five passes, then confirm in a different-order pass. Three steps allow candidate exploration. History is exploratory.",
        ),
        texts::SENS_LOSS_CURVE => tr(
            lang,
            "仅比较各档共同测得的力学指标。绿色区域为通过验证的实用复测区间，统计区间见结论卡。",
            "Only shared measurements are compared. Green shows the practical retest band. See the result card for statistical uncertainty.",
        ),
        texts::SENS_CROSSOVER_TREMOR_CURVE => tr(
            lang, texts::SENS_CROSSOVER_TREMOR_CURVE,
            "Red and blue show overshoot and undershoot for steps with click data. Amber shows 8–25 Hz motion energy ratio × 200.",
        ),
        other => other,
    };
    crate::gui::glossary::help_marker(ui, text);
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
    generation: u64,
    index: &SessionScanCache,
    state: &mut SensLabState,
) -> SensLabUiActions {
    // 只有已经显式选择手动采集的用户才回写设置；自动读取时，实验基准仅用于换算与对照。
    let manual_capture = current_sens.is_some_and(|s| s.source == "manual_settings");
    let mut actions = SensLabUiActions::default();
    state.ensure_initialized(current_sens, default_dpi, default_scale, default_fov);
    state.refresh_cache(sessions,generation,index);

    let mut pending_edit: Option<PendingCalcEdit> = None;

    let dpi_val: u32 = state.effective_dpi(default_dpi);
    let fov_val: f64 = state.effective_fov();
    let base_cm = state.base_cm;

    let gear=format!("{grip_key}|{mouse_summary}|{mousepad_summary}");
    if state.anchor.as_ref().map(|a|a.0)!=state.round_started_ms {
        state.anchor=state.round_started_ms.map(|start|(start,base_cm,gear.clone()));
    }
    let anchor=state.anchor.as_ref().map_or(base_cm,|a|a.1);
    let gear_changed=state.anchor.as_ref().is_some_and(|a|a.2!=gear);
    let ladder = generate_guided_ladder_with_fov(anchor, state.scale, dpi_val as f64, fov_val);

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
                                if ui.available_width() < 320.0 { "灵敏度教练" } else { "灵敏度教练 · Sensitivity Coach" },
                                "Sensitivity Coach",
                            ))
                            .size(21.0)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                        );
                        help_marker(ui, lang, crate::gui::glossary::texts::SENS_GATING);
                        crate::gui::widgets::render_wrapped_mini_pill(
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
                    let key = cache::Key {
                        generation, round: state.round_started_ms,
                        scenario: state.scenario_filter.clone(), base: anchor, profile: state.profile,
                        versions: (experiment::CLUSTER_VERSION, 2), gear_changed,
                    };
                    if state.analysis.as_ref().is_none_or(|c| c.key != key ||
                        round.as_ref().is_some_and(|w| !c.window.contains(w.end())))
                    {
                        // Scenario counts include other scenarios, too. Expire on crossing
                        // any recorded start, even after a backwards clock adjustment.
                        let window = round.as_ref().map_or(0..u64::MAX, |w| {
                            cache::selection_window(*w.end(), state.run_cache.values()
                                .filter_map(|(_, run)| run.as_ref())
                                .filter(|r| r.has_recorded_start)
                                .map(|r| r.epoch_ms))
                        });
                        let (runs, names) = select_sens_runs(
                            sessions, &state.run_cache, &state.scenario_filter, round,
                        );
                        let targets: Vec<_> = ladder.iter().map(|s|s.target_cm_per_360).collect();
                        state.analysis = Some(cache::Cache::start(key, &runs, &targets, ctx, names, window));
                    }
                    let analysis=state.analysis.as_mut().expect("initialized for this selection");
                    analysis.poll(ctx);
                    let model=&analysis.recommendation;
                    let buckets=&analysis.exp.buckets;
                    let silent_diag=diagnosis::describe(model,buckets,anchor);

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
                            weakest_octant_summary: analysis.weakest_octant.clone(),
                        };

                        export_controls::render_export_buttons(
                            ui, ctx, lang, save_dir, &hw_ctx, buckets,
                            &mut state.feedback,
                        );
                    });

                    export_controls::render_export_feedback(ui, lang, save_dir, &state.feedback);

                    ui.add_space(10.0);

                    pending_edit = controls::render_controls(
                        ui, ctx, lang,
                        controls::FormInputs {
                            all_valid_len: analysis.exp.runs.len(), scenario_names: &analysis.scenarios,
                            current_sens, manual_capture,
                        },
                        controls::FormState {
                            cfg_profile: &mut state.profile,
                            cfg_scale: &mut state.scale,
                            cfg_scenario: &mut state.scenario_filter,
                            cfg_sens_text: &mut state.in_game_sens_text,
                            cfg_fov_text: &mut state.fov_text,
                            cfg_dpi_text: &mut state.dpi_text,
                            cfg_base_cm_text: &mut state.base_cm_text,
                            cfg_round_started_ms: &mut state.round_started_ms,
                            cfg_feedback: &mut state.feedback,
                            cfg_conversion_warning: &mut state.conversion_warning,
                        },
                    );

                    ui.add_space(12.0);

                    if analysis.key.round!=state.round_started_ms || analysis.key.profile!=state.profile
                        || analysis.key.scenario!=state.scenario_filter {
                        ctx.request_repaint();
                        return;
                    }
                    if anchor!=base_cm{
                        ui.label(format!("{} {anchor:.2} cm/360°",tr(lang,"本轮固定基准","Fixed round baseline")));
                    }
                    // ── 区块零：静默历史表现自动评估（与 Hero 共用当前档和门禁）──
                    render_sensor_calibration(ui, lang, analysis.calibration);
                    ui.add_space(8.0);
                    render_silent_diagnosis_card(
                        ui,
                        lang,
                        &silent_diag,
                        DiagnosisInputs {
                            scale: state.scale,
                            dpi: dpi_val as f64,
                            fov: fov_val,
                            mouse_summary,
                            mousepad_summary,
                        },
                    );

                    ui.add_space(12.0);

                    // ── 区块一（结论前置）：拟合结论 Hero 卡 + 当前值 / 推荐值参数对比区 ──
                    render_verdict_banner(
                        ui,
                        lang,
                        model,
                        state.scale,
                        dpi_val as f64,
                        fov_val,
                        anchor,
                    );

                    ui.add_space(12.0);

                    if !ladder.is_empty() {
                        let practice = guide::build(lang, model, &analysis.practice,
                            analysis.key.round.is_some(), &ladder, state.scale);
                        guide::render(ui, lang, &practice);
                        ui.add_space(12.0);
                    }
                    ladder::render_ladder(
                        ui, ctx, lang,
                        ladder::LadderInputs {
                            ladder: &ladder,
                            model,
                            current_sens,
                            scale: state.scale,
                        },
                        &mut state.feedback,
                    );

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
                                    .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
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
                        render_sensitivity_charts(ui, lang, buckets, model);
                    }

                    ui.add_space(12.0);

                    // ── 区块四：6 维客观测量对照矩阵 ─────────────────────────────────────
                    if crate::gui::widgets::raw_table_toggle(ui,&mut state.show_raw_table, lang) {
                        render_bucket_comparison_table(ui, lang, buckets, state.scale, dpi_val as f64, fov_val);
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
