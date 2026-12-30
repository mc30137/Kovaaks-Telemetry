//! 本局自动诊断卡片与按需缓存组件（Warm Matte Obsidian 设计语言）。
//!
//! 严格遵循纯视图契约：不持有或写入 `&mut KovaaksCoachApp`，
//! 仅消费 `&DiagnosisReport` + `DiagnosisJumpContext` 并返回轻量跳转动作 [`DiagnosisCardAction`]。

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, Margin, RichText, Stroke};

use crate::collector::perf_watcher::PerfDecodedRun;
use crate::diagnosis::{
    baseline::{earlier_epoch, HistoryBaseline}, diagnose_with_prior, gate::resolve_mechanism_profile,
    DiagnosisConfig, DiagnosisFinding, DiagnosisInput, DiagnosisLang, DiagnosisReport,
    EpistemicLevel, FindingPolarity, GateStatus, TimeRangeSec,
};
use crate::gui::data::{normalize_scenario_key, scenario_key_matches, SessionSummaryEntry};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::replay_math::ReplaySequence;
use crate::gui::theme::{palette, semibold_font, type_scale, RichTextExt};
use crate::gui::widgets::{hairline_h, paint_left_accent_bar};
use crate::types::AiCoachSessionReport;

// Bound synchronous JSON reads per UI update, not the number of valid prior runs.
const READS_PER_UPDATE: usize = 4;

struct PendingHistory {
    paths: std::vec::IntoIter<PathBuf>,
    baseline: HistoryBaseline,
}

/// 卡片交互回传动作（仅在对应位置真实可定位时才会触发）
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiagnosisCardAction {
    pub jump_to_replay_window: Option<(u32, u32)>,
    pub jump_to_replay_shot: Option<u32>,
    pub jump_to_timeline_shot: Option<u32>,
}

/// 诚实跳转能力上下文（用于校验回放区间 / 枪号是否真实可定位）
pub struct DiagnosisJumpContext<'a> {
    pub report: &'a AiCoachSessionReport,
    pub replay: Option<&'a ReplaySequence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SessionFileStamp {
    pub len: u64,
    pub modified_nanos: Option<u128>,
}

impl SessionFileStamp {
    pub(crate) fn from_path(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        let modified_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos());
        Some(Self {
            len: meta.len(),
            modified_nanos,
        })
    }
}

pub(crate) fn hash_file_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// 仅在 `refresh_sessions()` 中调用，严禁每帧扫描磁盘。
pub(crate) fn compute_sessions_index_signature(sessions: &[SessionSummaryEntry]) -> u64 {
    let mut hasher = DefaultHasher::new();
    sessions.len().hash(&mut hasher);
    for s in sessions {
        s.path.hash(&mut hasher);
        if let Some(stamp) = SessionFileStamp::from_path(&s.path) {
            true.hash(&mut hasher);
            stamp.len.hash(&mut hasher);
            stamp.modified_nanos.hash(&mut hasher);
        } else {
            false.hash(&mut hasher);
        }
        s.scenario_name.hash(&mut hasher);
        s.scenario_hash.hash(&mut hasher);
        s.epoch_ms.hash(&mut hasher);
        s.official_score.to_bits().hash(&mut hasher);
        s.accuracy_pct.to_bits().hash(&mut hasher);
        s.kills_total.hash(&mut hasher);
        s.is_backfill.hash(&mut hasher);
        s.is_synthetic.hash(&mut hasher);
        s.is_empty_run.hash(&mut hasher);
        s.is_incomplete.hash(&mut hasher);
        s.had_pause.hash(&mut hasher);
        s.modified_epoch_secs.hash(&mut hasher);
        s.duration_sec.to_bits().hash(&mut hasher);
        s.cm_per_360.map(f32::to_bits).hash(&mut hasher);
        s.overshoot_pct.to_bits().hash(&mut hasher);
        s.on_target_initial_pct.to_bits().hash(&mut hasher);
        s.ldlj.to_bits().hash(&mut hasher);
        s.path_eff_pct.to_bits().hash(&mut hasher);
        s.max_on_target_streak_ms.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

/// 纯内存指纹：覆盖影响诊断结论的全部当前局字段，零堆分配、零磁盘 I/O。
fn current_report_fingerprint(report: &AiCoachSessionReport) -> u64 {
    let mut h = DefaultHasher::new();
    let m = &report.session_meta;
    m.scenario_name.hash(&mut h);
    m.scenario_hash.hash(&mut h);
    m.timestamp_utc.hash(&mut h);
    m.duration_sec.to_bits().hash(&mut h);
    m.scenario_budget_sec.to_bits().hash(&mut h);
    m.fov_horizontal.to_bits().hash(&mut h);
    let ic = &m.integrity_check;
    ic.incomplete_frame_data.hash(&mut h);
    ic.perf_file_matched.hash(&mut h);
    ic.official_shots_fired.hash(&mut h);
    ic.telemetry_shots_fired.hash(&mut h);
    ic.official_shots_hit.hash(&mut h);
    ic.telemetry_shots_hit.hash(&mut h);
    ic.official_score.to_bits().hash(&mut h);
    ic.opening_baseline_compensated_fired.hash(&mut h);
    ic.opening_baseline_compensated_hit.hash(&mut h);
    ic.duration_unverified.hash(&mut h);
    ic.pause_detected.hash(&mut h);
    ic.official_pauses.map(|(c, d)| (c, d.to_bits())).hash(&mut h);
    ic.analyzed_frame_span_sec.map(f64::to_bits).hash(&mut h);
    if let Some(sens) = &m.sensitivity {
        true.hash(&mut h);
        sens.dpi.hash(&mut h);
        sens.cm_per_360.to_bits().hash(&mut h);
        sens.mid_run_changed.hash(&mut h);
        sens.wrist_arc_suspected.hash(&mut h);
        sens.accel_suspected.hash(&mut h);
    } else {
        false.hash(&mut h);
    }
    let ov = &report.overall_summary;
    ov.accuracy_pct.to_bits().hash(&mut h);
    ov.kills_total.hash(&mut h);
    ov.avg_ttk_ms.to_bits().hash(&mut h);
    ov.median_ttk_ms.to_bits().hash(&mut h);
    ov.p90_ttk_ms.to_bits().hash(&mut h);
    report.accuracy_heatmap.coordinate_system.hash(&mut h);
    let fk = &report.flick_kinetics;
    let mb = &fk.miss_timing_breakdown;
    mb.total_misses_analyzed.hash(&mut h);
    mb.early_click_pct.to_bits().hash(&mut h);
    mb.late_click_pct.to_bits().hash(&mut h);
    mb.trajectory_miss_pct.to_bits().hash(&mut h);
    mb.avg_early_lead_ms.to_bits().hash(&mut h);
    mb.avg_late_lag_ms.to_bits().hash(&mut h);
    fk.total_flicks_analyzed.hash(&mut h);
    fk.avg_flick_angle_deg.to_bits().hash(&mut h);
    fk.avg_peak_angular_velocity_deg_s.to_bits().hash(&mut h);
    fk.initial_landing_classification_pct.on_target_initial.to_bits().hash(&mut h);
    fk.initial_landing_classification_pct.overshoot.to_bits().hash(&mut h);
    fk.initial_landing_classification_pct.undershoot.to_bits().hash(&mut h);
    fk.avg_overshoot_magnitude_deg.to_bits().hash(&mut h);
    fk.avg_undershoot_magnitude_deg.to_bits().hash(&mut h);
    fk.avg_micro_correction_duration_ms.to_bits().hash(&mut h);
    let rt = &report.reaction_time_funnel_ms;
    rt.ttfm_visual_confirmation_avg.to_bits().hash(&mut h);
    rt.primary_flick_transit_avg.to_bits().hash(&mut h);
    rt.micro_correction_avg.to_bits().hash(&mut h);
    rt.trigger_confirmation_delay_avg.to_bits().hash(&mut h);
    rt.total_ttfs_avg.to_bits().hash(&mut h);
    let trk = &report.tracking_analysis;
    trk.applicable.hash(&mut h);
    trk.core_tracking_pct.to_bits().hash(&mut h);
    trk.edge_tracking_pct.to_bits().hash(&mut h);
    trk.exits_by_position.hash(&mut h);
    trk.leading_exit_pct.to_bits().hash(&mut h);
    trk.lagging_exit_pct.to_bits().hash(&mut h);
    trk.avg_reacquisition_ms.to_bits().hash(&mut h);
    trk.anticipation_reversal_pct.to_bits().hash(&mut h);
    trk.observed_ms.to_bits().hash(&mut h);
    trk.exit_count.hash(&mut h);
    trk.reacquisition_count.hash(&mut h);
    trk.reversal_count.hash(&mut h);
    trk.reactive_count.hash(&mut h);
    trk.velocity_gain_mean.to_bits().hash(&mut h);
    trk.velocity_gain_p25_p75
        .map(|[a, b]| (a.to_bits(), b.to_bits()))
        .hash(&mut h);
    trk.reversal_reaction_latency_ms_avg.to_bits().hash(&mut h);
    trk.steady_state_rmse_deg.to_bits().hash(&mut h);
    trk.time_on_target_pct.to_bits().hash(&mut h);
    trk.max_on_target_streak_ms.to_bits().hash(&mut h);
    trk.steady_tracking_sec.to_bits().hash(&mut h);
    trk.unprompted_reversal_count.hash(&mut h);
    trk.unprompted_reversal_off_target_ms.to_bits().hash(&mut h);
    trk.unprompted_reversal_timestamps_ms.len().hash(&mut h);
    for ts in &trk.unprompted_reversal_timestamps_ms {
        ts.to_bits().hash(&mut h);
    }
    trk.steady_center_crossings.hash(&mut h);
    trk.cross_track_observed_sec.to_bits().hash(&mut h);
    trk.cross_track_rmse_r.to_bits().hash(&mut h);
    trk.directional_reacquisition_count.hash(&mut h);
    trk.recovery_overshoot_count.hash(&mut h);
    let sm = &report.smoothness_and_mechanics;
    sm.log_dimensionless_jerk_avg.to_bits().hash(&mut h);
    sm.velocity_cv_steady.to_bits().hash(&mut h);
    sm.high_freq_tremor_8_25hz_power_ratio.to_bits().hash(&mut h);
    sm.click_disturbance.avg_pre_click_12ms_drift_norm.to_bits().hash(&mut h);
    sm.click_disturbance.click_tension_induced_misses_count.hash(&mut h);
    sm.click_disturbance.dominant_pull_direction.hash(&mut h);
    sm.avg_angular_velocity_deg_s.to_bits().hash(&mut h);
    sm.max_angular_velocity_deg_s.to_bits().hash(&mut h);
    let sw = &report.target_switching;
    sw.avg_path_efficiency_ratio.to_bits().hash(&mut h);
    sw.avg_overkill_stop_delay_ms.to_bits().hash(&mut h);
    sw.nearest_neighbor_selection_optimality_pct.to_bits().hash(&mut h);
    let d = &report.directional_anisotropy_8way;
    for sec in [d.e, d.ne, d.n, d.nw, d.w, d.sw, d.s, d.se] {
        sec.count.hash(&mut h);
        sec.acc_pct.to_bits().hash(&mut h);
        sec.overshoot_pct.to_bits().hash(&mut h);
        sec.undershoot_pct.to_bits().hash(&mut h);
        sec.avg_peak_vel.to_bits().hash(&mut h);
        sec.path_eff.to_bits().hash(&mut h);
    }
    report.intra_run_fatigue_segments.len().hash(&mut h);
    for seg in &report.intra_run_fatigue_segments {
        seg.window_sec[0].to_bits().hash(&mut h);
        seg.window_sec[1].to_bits().hash(&mut h);
        seg.acc_pct.to_bits().hash(&mut h);
        seg.avg_ttk_ms.to_bits().hash(&mut h);
        seg.ldlj.to_bits().hash(&mut h);
        seg.ttfm_ms.to_bits().hash(&mut h);
    }
    report.is_beam_tracking_session.hash(&mut h);
    report.shot_events.len().hash(&mut h);
    for s in &report.shot_events {
        s.shot_id.hash(&mut h);
        s.t_ms.to_bits().hash(&mut h);
        s.is_hit.hash(&mut h);
        s.miss_timing_kind.hash(&mut h);
        s.shot_angular_speed_deg_s.to_bits().hash(&mut h);
        s.flick_angle_deg.to_bits().hash(&mut h);
        s.direction_sector.hash(&mut h);
        s.ttfm_ms.to_bits().hash(&mut h);
        s.primary_flick_ms.to_bits().hash(&mut h);
        s.micro_corr_ms.to_bits().hash(&mut h);
        s.trigger_delay_ms.to_bits().hash(&mut h);
        s.landing_type.hash(&mut h);
        s.path_eff.to_bits().hash(&mut h);
    }
    h.finish()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiagnosisCacheKey {
    session_path: Option<PathBuf>,
    timestamp_utc: String,
    scenario_hash: String,
    current_report_fingerprint: u64,
    index_generation: u64,
    index_len: usize,
    history_fingerprint: u64,
    perf_ready: bool,
}

/// 本局诊断按需缓存：仅在切换对局、历史集合变更或 `.perf` 就绪态变化时重算；
/// 中英文切换零重算（`DiagnosisReport` 原生携带双语）。
#[derive(Default)]
pub struct SessionDiagnosisCache {
    cached_key: Option<DiagnosisCacheKey>,
    cached_report: Option<DiagnosisReport>,
    pending: Option<PendingHistory>,
}

impl SessionDiagnosisCache {
    /// 切局、删局或切换数据目录时主动失效
    pub fn invalidate(&mut self) {
        self.cached_key = None;
        self.cached_report = None;
        self.pending = None;
    }

    fn compute_history_fingerprint(
        scenario_key: &str,
        current_path: Option<&Path>,
        sessions: &[SessionSummaryEntry],
    ) -> u64 {
        let mut hasher = DefaultHasher::new();
        for s in sessions {
            if !scenario_key_matches(&s.scenario_name, scenario_key) {
                continue;
            }
            if current_path.is_some_and(|p| s.path == p) {
                continue;
            }
            s.path.hash(&mut hasher);
            s.scenario_hash.hash(&mut hasher);
            s.epoch_ms.hash(&mut hasher);
            s.official_score.to_bits().hash(&mut hasher);
            s.accuracy_pct.to_bits().hash(&mut hasher);
            s.kills_total.hash(&mut hasher);
            s.is_backfill.hash(&mut hasher);
            s.is_synthetic.hash(&mut hasher);
            s.is_empty_run.hash(&mut hasher);
            s.is_incomplete.hash(&mut hasher);
            s.had_pause.hash(&mut hasher);
            s.modified_epoch_secs.hash(&mut hasher);
            s.duration_sec.to_bits().hash(&mut hasher);
            s.cm_per_360.map(f32::to_bits).hash(&mut hasher);
            s.overshoot_pct.to_bits().hash(&mut hasher);
            s.on_target_initial_pct.to_bits().hash(&mut hasher);
            s.ldlj.to_bits().hash(&mut hasher);
            s.path_eff_pct.to_bits().hash(&mut hasher);
            s.max_on_target_streak_ms.to_bits().hash(&mut hasher);
        }
        hasher.finish()
    }

    /// None 表示仍在逐页核对，不能把未完成扫描显示为基线不足。
    /// comparable_runs 只计通过完整筛选且去重的历史局，不计已读文件数。
    pub(crate) fn get_or_compute(
        &mut self,
        report: &AiCoachSessionReport,
        session_path: Option<&Path>,
        sessions: &[SessionSummaryEntry],
        perf_run: Option<&PerfDecodedRun>,
        index_generation: u64,
    ) -> Option<&DiagnosisReport> {
        let meta = &report.session_meta;
        let fingerprint = current_report_fingerprint(report);
        let same_input = self.cached_key.as_ref().is_some_and(|key| {
            key.index_generation == index_generation
                && key.index_len == sessions.len()
                && key.current_report_fingerprint == fingerprint
                && key.session_path.as_deref() == session_path
                && key.timestamp_utc == meta.timestamp_utc
                && key.scenario_hash == meta.scenario_hash
                && key.perf_ready == perf_run.is_some()
        });
        // refresh_sessions 对路径、顺序、文件属性或内容变化递增代际。中间页只消费
        // 已冻结的路径；末页发布前和成品命中时仍核对摘要（包括同代侧车回填）。
        let middle_page = same_input && index_generation != 0
            && self.pending.as_ref().is_some_and(|p| p.paths.len() > READS_PER_UPDATE);
        let mut restart = None;
        if !middle_page {
            let scenario_key = normalize_scenario_key(&meta.scenario_name);
            let history = Self::compute_history_fingerprint(&scenario_key, session_path, sessions);
            if !same_input || self.cached_key.as_ref().is_none_or(|k| k.history_fingerprint != history) {
                restart = Some((scenario_key, history));
            } else if self.pending.is_none() {
                return self.cached_report.as_ref();
            }
        }
        let config = DiagnosisConfig::default();
        let mechanism = resolve_mechanism_profile(report, perf_run);
        if let Some((scenario_key, history_fingerprint)) = restart {
            let paths = sessions
                .iter()
                .filter(|s| {
                    scenario_key_matches(&s.scenario_name, &scenario_key)
                        && !session_path.is_some_and(|p| s.path == p)
                        && earlier_epoch(&report.session_meta.timestamp_utc, &s.timestamp_utc)
                            .is_some()
                        // 只排除由轻量报告头已能确定不满足 is_comparable 的局。
                        // 空候选 hash、未知机制/参数等仍交给完整 JSON 验证。
                        && !report.session_meta.scenario_hash.is_empty()
                        && (s.scenario_hash.is_empty()
                            || s.scenario_hash == report.session_meta.scenario_hash)
                        && !s.is_backfill
                        && !s.is_synthetic
                        && !s.is_empty_run
                        && !s.is_incomplete
                        && !s.had_pause
                })
                .map(|s| s.path.clone())
                .collect::<Vec<_>>()
                .into_iter();
            self.cached_key = Some(DiagnosisCacheKey {
                session_path: session_path.map(Path::to_path_buf),
                timestamp_utc: meta.timestamp_utc.clone(),
                scenario_hash: meta.scenario_hash.clone(),
                current_report_fingerprint: fingerprint,
                index_generation,
                index_len: sessions.len(),
                history_fingerprint,
                perf_ready: perf_run.is_some(),
            });
            self.cached_report = None;
            self.pending = Some(PendingHistory {
                paths,
                baseline: HistoryBaseline::empty(report, mechanism, &config),
            });
        }
        if let Some(pending) = self.pending.as_mut() {
            for path in pending.paths.by_ref().take(READS_PER_UPDATE) {
                if let Some(prior) = fs::read(&path)
                    .ok()
                    .and_then(|raw| serde_json::from_slice::<AiCoachSessionReport>(&raw).ok())
                {
                    pending
                        .baseline
                        .consider(report, &prior, mechanism, &config);
                }
            }
            if pending.paths.len() != 0 {
                return None;
            }
            let prior = self.pending.take().expect("pending scan").baseline;
            self.cached_report = Some(diagnose_with_prior(
                &DiagnosisInput {
                    report,
                    history_reports: &[],
                    perf_run,
                    prior_perf_runs: &[],
                },
                &config,
                |_| prior,
            ));
        }
        self.cached_report.as_ref()
    }
}

fn to_diag_lang(lang: UiLang) -> DiagnosisLang {
    match lang {
        UiLang::Zh => DiagnosisLang::Zh,
        UiLang::En => DiagnosisLang::En,
    }
}

fn epistemic_badge(level: EpistemicLevel, lang: UiLang) -> (&'static str, Color32) {
    match level {
        EpistemicLevel::DirectObservation => (tr(lang, "直接观测", "Observed"), palette::GREEN),
        EpistemicLevel::StatisticalInference => (
            tr(lang, "统计推断", "Inferred"),
            palette::ACC_CYAN,
        ),
        EpistemicLevel::CannotDetermine => (tr(lang, "无法判断", "Uncertain"), palette::AMBER),
    }
}

fn render_pill(ui: &mut egui::Ui, text: &str, fill: Color32, fg: Color32) {
    egui::Frame::none()
        .fill(fill)
        .rounding(4.0)
        .inner_margin(Margin::symmetric(6.0, 2.0))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .font(semibold_font(ui.ctx(), type_scale::FOOTNOTE))
                    .color(fg),
            );
        });
}

fn range_to_secs(range: TimeRangeSec) -> Option<(u32, u32)> {
    if !range.start_sec.is_finite() || !range.end_sec.is_finite() {
        return None;
    }
    let s = range.start_sec.max(0.0).floor() as u32;
    let e = range.end_sec.max(0.0).ceil() as u32;
    (e > s).then_some((s, e))
}

fn render_finding_block(
    ui: &mut egui::Ui,
    finding: &DiagnosisFinding,
    idx: usize,
    lang: UiLang,
    dlang: DiagnosisLang,
    jump_ctx: Option<&DiagnosisJumpContext<'_>>,
    action: &mut DiagnosisCardAction,
) {
    let accent = match finding.polarity {
        FindingPolarity::Issue => palette::ORANGE,
        FindingPolarity::Strength => palette::GREEN,
        FindingPolarity::Context => palette::ACC_CYAN,
    };
    let (ep_label, ep_color) = epistemic_badge(finding.epistemic, lang);

    let frame_resp = egui::Frame::none()
        .fill(palette::BG_CARD_ALT)
        .stroke(Stroke::new(1.0_f32, palette::BORDER_SUBTLE))
        .rounding(6.0)
        .inner_margin(Margin::symmetric(11.0, 8.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                render_pill(ui, ep_label, palette::tint(ep_color, 44), ep_color);
                ui.label(
                    RichText::new(finding.headline.get(dlang))
                        .size(13.0)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
            });
            ui.add_space(3.0);
            ui.label(
                RichText::new(finding.observation.get(dlang))
                    .size(12.0)
                    .color(palette::TEXT_SECONDARY),
            );

            if let Some(sug) = &finding.suggestion {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "{}{}",
                        tr(lang, "下一步建议：", "Next step: "),
                        sug.drill_action.get(dlang)
                    ))
                    .size(11.5)
                    .color(palette::TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new(format!(
                        "{}{}",
                        tr(lang, "如何验证：", "How to verify: "),
                        sug.verification_method.get(dlang)
                    ))
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                );
            }

            // 诚实跳转按钮：仅当回放侧车或逐发事件中真实存在可定位目标时才显示
            let first_range = finding
                .time_ranges
                .first()
                .copied()
                .or_else(|| finding.evidence.iter().find_map(|e| e.time_range));
            let first_shot = finding
                .evidence
                .iter()
                .find_map(|e| e.example_shot_ids.first().copied());

            let verified_win = jump_ctx.and_then(|jc| {
                let (s, e) = range_to_secs(first_range?)?;
                let rp = jc.replay?;
                (rp.is_playable() && rp.window_time_ms(s, e, jc.report).is_some())
                    .then_some((s, e))
            });
            let verified_replay_shot = jump_ctx.and_then(|jc| {
                let id = first_shot?;
                let rp = jc.replay?;
                (rp.is_playable() && rp.shot_time_ms(id, jc.report).is_some()).then_some(id)
            });
            let verified_timeline_shot = jump_ctx.and_then(|jc| {
                let id = first_shot?;
                jc.report
                    .shot_events
                    .iter()
                    .any(|s| s.shot_id == id)
                    .then_some(id)
            });

            if verified_win.is_some()
                || verified_replay_shot.is_some()
                || verified_timeline_shot.is_some()
            {
                ui.add_space(5.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                    if let Some((s, e)) = verified_win {
                        let label = format!(
                            "{} {s}–{e}s",
                            tr(lang, "慢放该区间", "Replay window")
                        );
                        if ui.small_button(label).clicked() {
                            action.jump_to_replay_window = Some((s, e));
                        }
                    }
                    if let Some(id) = verified_replay_shot {
                        let label = format!("{} #{id}", tr(lang, "回放问题枪", "Replay shot"));
                        if ui.small_button(label).clicked() {
                            action.jump_to_replay_shot = Some(id);
                        }
                    }
                    if let Some(id) = verified_timeline_shot {
                        let label = format!("{} #{id}", tr(lang, "逐发时序", "Timeline"));
                        if ui.small_button(label).clicked() {
                            action.jump_to_timeline_shot = Some(id);
                        }
                    }
                });
            }

            // 可展开的原始证据与审慎说明（默认折叠，避免把统计术语直接堆给玩家）
            if !finding.evidence.is_empty() || !finding.possible_factors.is_empty() {
                ui.add_space(4.0);
                egui::CollapsingHeader::new(
                    RichText::new(tr(lang, "查看原始证据与说明", "Evidence & details"))
                        .size(11.0)
                        .color(palette::TEXT_MUTED),
                )
                .id_source(("diag_evidence", idx, format!("{:?}", finding.code)))
                .show(ui, |ui| {
                    for ev in &finding.evidence {
                        let base_txt = ev
                            .baseline_value
                            .map(|b| format!(" / {} {b:.2} {}", tr(lang, "基线", "base"), ev.unit))
                            .unwrap_or_default();
                        let span_txt = ev
                            .time_range
                            .map(|r| format!(" · {:.1}–{:.1}s", r.start_sec, r.end_sec))
                            .unwrap_or_default();
                        ui.label(
                            RichText::new(format!(
                                "• {}：{:.2} {}{base_txt}（n={}{span_txt}）",
                                ev.label.get(dlang),
                                ev.observed_value,
                                ev.unit,
                                ev.sample_size
                            ))
                            .size(11.0)
                            .color(palette::TEXT_SECONDARY),
                        );
                    }
                    for factor in &finding.possible_factors {
                        ui.label(
                            RichText::new(format!(
                                "• {}：{}",
                                tr(lang, "其他可能", "Note"),
                                factor.get(dlang)
                            ))
                            .size(10.5)
                            .color(palette::TEXT_MUTED),
                        );
                    }
                });
            }
        });
    paint_left_accent_bar(ui, frame_resp.response.rect, accent);
}

/// 渲染多局聚合模式下的轻量提示条（避免将聚合均值误作单局诊断）
pub fn render_aggregated_diagnosis_notice(ui: &mut egui::Ui, run_count: usize, lang: UiLang) {
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0_f32, palette::BORDER_SUBTLE))
        .rounding(6.0)
        .inner_margin(Margin::symmetric(12.0, 8.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(match lang {
                    UiLang::Zh => format!(
                        "当前为 {run_count} 局聚合视图；本局自动诊断仅针对单局对局，切换回“当前对局”即可查看。"
                    ),
                    UiLang::En => format!(
                        "Viewing {run_count}-run aggregate; session diagnosis applies to single runs. Switch to Current Run to view."
                    ),
                })
                .size(11.5)
                .color(palette::TEXT_MUTED),
            );
        });
}

/// 渲染正式接入历史对局页面的本局自动诊断卡片
pub fn render_session_diagnosis_card(
    ui: &mut egui::Ui,
    report: &DiagnosisReport,
    lang: UiLang,
    jump_ctx: Option<&DiagnosisJumpContext<'_>>,
) -> DiagnosisCardAction {
    let dlang = to_diag_lang(lang);
    let mut action = DiagnosisCardAction::default();

    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0_f32, palette::BORDER))
        .rounding(8.0)
        .inner_margin(Margin::symmetric(14.0, 11.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 4.0);
                ui.label(
                    RichText::new(tr(lang, "本局自动诊断", "Session Diagnosis"))
                        .font(semibold_font(ui.ctx(), type_scale::BODY))
                        .color(palette::TEXT_PRIMARY),
                );
                let (status_label, status_color) = match report.gate.status {
                    GateStatus::Trusted => (tr(lang, "可参考", "Trusted"), palette::GREEN),
                    GateStatus::LimitedEvidence => (
                        tr(lang, "部分受限", "Limited"),
                        palette::AMBER,
                    ),
                    GateStatus::Abstained => (tr(lang, "暂不诊断", "Abstained"), palette::RED),
                };
                render_pill(
                    ui,
                    status_label,
                    status_color,
                    palette::contrast_text_on(status_color),
                );
                if let Some(hc) = &report.history_comparison {
                    let hint = match lang {
                        UiLang::Zh if hc.baseline_ready => {
                            format!("已对比 {} 局同配置历史", hc.comparable_runs)
                        }
                        UiLang::Zh => {
                            format!("历史可比局 {}（满 5 局启用对比）", hc.comparable_runs)
                        }
                        UiLang::En if hc.baseline_ready => {
                            format!("Compared with {} prior runs", hc.comparable_runs)
                        }
                        UiLang::En => {
                            format!("{} comparable runs (needs 5)", hc.comparable_runs)
                        }
                    };
                    ui.label(
                        RichText::new(hint)
                            .size(11.0)
                            .color(palette::TEXT_MUTED),
                    );
                }
            });

            ui.add_space(4.0);
            ui.label(
                RichText::new(report.summary_line.get(dlang))
                    .size(12.5)
                    .color(palette::TEXT_SECONDARY),
            );

            if report.gate.status == GateStatus::Abstained {
                ui.add_space(5.0);
                for reason in &report.gate.reasons {
                    ui.label(
                        RichText::new(format!("• {}", reason.get(dlang)))
                            .size(11.5)
                            .color(palette::AMBER),
                    );
                }
                return;
            }

            if !report.primary_findings.is_empty() {
                ui.add_space(7.0);
                hairline_h(ui);
                ui.add_space(7.0);
                for (idx, finding) in report.primary_findings.iter().enumerate() {
                    render_finding_block(ui, finding, idx, lang, dlang, jump_ctx, &mut action);
                    ui.add_space(6.0);
                }
            }

            if !report.strengths.is_empty() {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(tr(lang, "值得保留的优点", "Verified Strengths"))
                        .font(semibold_font(ui.ctx(), type_scale::FOOTNOTE))
                        .color(palette::GREEN),
                );
                ui.add_space(4.0);
                for (idx, strength) in report.strengths.iter().enumerate() {
                    render_finding_block(
                        ui,
                        strength,
                        100 + idx,
                        lang,
                        dlang,
                        jump_ctx,
                        &mut action,
                    );
                    ui.add_space(5.0);
                }
            }

            if !report.abstentions.is_empty() || !report.gate.reasons.is_empty() {
                egui::CollapsingHeader::new(
                    RichText::new(format!(
                        "{} ({})",
                        tr(lang, "因数据或样本不足暂未评估", "Skipped topics (limited data)"),
                        report.abstentions.len()
                    ))
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                )
                .id_source("session_diagnosis_abstentions")
                .show(ui, |ui| {
                    for rs in &report.gate.reasons {
                        ui.label(
                            RichText::new(format!("• {}", rs.get(dlang)))
                                .size(11.0)
                                .color(palette::AMBER),
                        );
                    }
                    for ab in &report.abstentions {
                        ui.label(
                            RichText::new(format!("• {}", ab.reason.get(dlang)))
                                .size(11.0)
                                .color(palette::TEXT_MUTED),
                        );
                    }
                });
            }
        });

    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnosis::{
        AbstentionNotice, ActionSuggestion, BilingualText, DiagnosisCode, FindingSeverity,
        HistoryComparisonSummary, MechanismProfile, MetricTrace, QualityGateResult,
        DIAGNOSIS_SCHEMA_VERSION,
    };
    use crate::types::ShotEventRecord;

    fn sample_diagnosis_report(status: GateStatus) -> DiagnosisReport {
        DiagnosisReport {
            schema_version: DIAGNOSIS_SCHEMA_VERSION.to_string(),
            scenario_name: "1wall 6targets small".to_string(),
            mechanism: MechanismProfile::StaticClick,
            gate: QualityGateResult {
                status,
                reasons: match status {
                    GateStatus::Abstained => vec![BilingualText::new(
                        "本局检测到中途暂停，时间轴与节奏指标不可比。",
                        "A mid-run pause was detected; timing metrics are not comparable.",
                    )],
                    GateStatus::LimitedEvidence => vec![BilingualText::new(
                        "旧版报告缺少开火帧角速度字段，将跳过局内速度-命中分层检验。",
                        "Legacy report lacks shot angular speed; intra-run speed-accuracy skipped.",
                    )],
                    GateStatus::Trusted => Vec::new(),
                },
                available_signals: vec!["shot_events".to_string()],
                missing_signals: Vec::new(),
            },
            primary_findings: if status == GateStatus::Abstained {
                Vec::new()
            } else {
                vec![
                    DiagnosisFinding {
                        code: DiagnosisCode::EarlyClickDominance,
                        polarity: FindingPolarity::Issue,
                        severity: FindingSeverity::High,
                        epistemic: EpistemicLevel::DirectObservation,
                        priority_score: 72.0,
                        headline: BilingualText::new(
                            "脱靶多发生在准星尚未进入目标时",
                            "Most analyzed misses clicked before entering the target",
                        ),
                        observation: BilingualText::new(
                            "在可分析的 18 次空枪中，44% 在开火后 60 ms 内才到达靶面（平均早按 28 ms）。",
                            "Across 18 classified misses, 44% crossed target within 60 ms after firing (avg 28 ms early).",
                        ),
                        possible_factors: Vec::new(),
                        suggestion: Some(ActionSuggestion {
                            drill_action: BilingualText::new(
                                "练习“准星进靶确认后再击发”，先用稍大目标建立同步感。",
                                "Confirm the crosshair inside the target before clicking.",
                            ),
                            verification_method: BilingualText::new(
                                "复测 5 局观察早按空枪占比是否下降。",
                                "Track early-click miss share over the next 5 runs.",
                            ),
                        }),
                        evidence: vec![MetricTrace {
                            metric_key: "early_click_pct".to_string(),
                            label: BilingualText::new("早按空枪占比", "Early-click miss share"),
                            observed_value: 44.4,
                            baseline_value: None,
                            unit: "%".to_string(),
                            sample_size: 18,
                            time_range: None,
                            example_shot_ids: vec![7],
                        }],
                        time_ranges: Vec::new(),
                    },
                    DiagnosisFinding {
                        code: DiagnosisCode::SecondHalfAccuracyDrop,
                        polarity: FindingPolarity::Issue,
                        severity: FindingSeverity::Medium,
                        epistemic: EpistemicLevel::StatisticalInference,
                        priority_score: 58.0,
                        headline: BilingualText::new(
                            "后半程命中率明显低于前半程",
                            "Second-half accuracy dropped below the first half",
                        ),
                        observation: BilingualText::new(
                            "后半程（30–60s）命中率 78.0%，比前半程低 12.0 个百分点。",
                            "Second-half accuracy (30–60s) was 78.0%, down 12.0 pp.",
                        ),
                        possible_factors: vec![BilingualText::new(
                            "仅凭表现无法确认原因；可能涉及节奏变化或目标刷新差异。",
                            "Performance data alone cannot prove the cause.",
                        )],
                        suggestion: Some(ActionSuggestion {
                            drill_action: BilingualText::new(
                                "把练习拆成 30 秒短组并穿插短暂休息。",
                                "Split practice into shorter 30s sets with brief breaks.",
                            ),
                            verification_method: BilingualText::new(
                                "连续对比 5 局前后半程命中率差值。",
                                "Track the half-to-half gap across 5 runs.",
                            ),
                        }),
                        evidence: vec![MetricTrace {
                            metric_key: "half_acc_diff_pp".to_string(),
                            label: BilingualText::new("前后半程差", "Half diff"),
                            observed_value: -12.0,
                            baseline_value: Some(-1.0),
                            unit: "pp".to_string(),
                            sample_size: 50,
                            time_range: Some(TimeRangeSec {
                                start_sec: 30.0,
                                end_sec: 60.0,
                            }),
                            example_shot_ids: Vec::new(),
                        }],
                        time_ranges: vec![TimeRangeSec {
                            start_sec: 30.0,
                            end_sec: 60.0,
                        }],
                    },
                ]
            },
            strengths: if status == GateStatus::Trusted {
                vec![DiagnosisFinding {
                    code: DiagnosisCode::HistoricalStrength,
                    polarity: FindingPolarity::Strength,
                    severity: FindingSeverity::Low,
                    epistemic: EpistemicLevel::DirectObservation,
                    priority_score: 52.0,
                    headline: BilingualText::new(
                        "高于个人近期常见水平（+4.8%）",
                        "Above your usual comparable score (+4.8%)",
                    ),
                    observation: BilingualText::new(
                        "本局得分 875.0，超过同配置 32 局历史中位数 835.0。",
                        "Score 875.0 topped your median (835.0) across 32 comparable runs.",
                    ),
                    possible_factors: Vec::new(),
                    suggestion: None,
                    evidence: Vec::new(),
                    time_ranges: Vec::new(),
                }]
            } else {
                Vec::new()
            },
            secondary_findings: Vec::new(),
            abstentions: if status == GateStatus::LimitedEvidence {
                vec![AbstentionNotice {
                    topic: "speed_accuracy_intra".to_string(),
                    reason: BilingualText::new(
                        "旧版报告缺少开火帧角速度字段，已跳过局内速度-命中分层检验。",
                        "Legacy report lacks shot angular speed.",
                    ),
                }]
            } else {
                Vec::new()
            },
            history_comparison: if status == GateStatus::Abstained {
                None
            } else {
                Some(HistoryComparisonSummary {
                    comparable_runs: 32,
                    baseline_ready: true,
                    score_median: Some(835.0),
                    score_iqr: Some(40.0),
                    score_delta_pct: Some(4.8),
                    score_percentile_rank: Some(78.0),
                    accuracy_delta_pp: Some(1.5),
                    fire_rate_delta_pct: Some(2.0),
                    tracking_tot_delta_pp: None,
                })
            },
            score_attribution: None,
            summary_line: match status {
                GateStatus::Abstained => BilingualText::new(
                    "本局数据未通过完整性检查，已主动弃权，请以官方基础成绩为准。",
                    "Data quality checks did not pass; diagnosis abstained.",
                ),
                _ => BilingualText::new(
                    "优先关注：脱靶多发生在准星尚未进入目标时。",
                    "Top focus: Most analyzed misses clicked before entering the target.",
                ),
            },
        }
    }

    fn make_session_report_with_shot(id: u32) -> AiCoachSessionReport {
        let mut r = AiCoachSessionReport {
            schema_version: "1.0.0".to_string(),
            ..Default::default()
        };
        r.session_meta.scenario_name = "1wall 6targets small".to_string();
        r.session_meta.scenario_hash = "h1".to_string();
        r.session_meta.timestamp_utc = "2026-12-25T05:00:00Z".to_string();
        r.session_meta.duration_sec = 60.0;
        r.shot_events.push(ShotEventRecord {
            shot_id: id,
            t_ms: 4200.0,
            is_hit: false,
            ..Default::default()
        });
        r
    }

    #[test]
    fn honest_jump_buttons_hidden_without_replay_or_shot_evidence() {
        let ctx = egui::Context::default();
        let diag = sample_diagnosis_report(GateStatus::Trusted);
        let empty_report = AiCoachSessionReport::default();
        let jctx = DiagnosisJumpContext {
            report: &empty_report,
            replay: None,
        };
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 800.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = render_session_diagnosis_card(ui, &diag, UiLang::Zh, Some(&jctx));
                });
            },
        );
        let all_text: String = out
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(!all_text.contains("慢放该区间"), "无回放侧车时严禁虚构区间跳转");
        assert!(!all_text.contains("回放问题枪"), "无回放侧车时严禁虚构回放按钮");
        assert!(!all_text.contains("逐发时序"), "无对应枪号时严禁虚构时序按钮");
    }

    #[test]
    fn clicking_timeline_button_when_shot_exists_returns_action() {
        let ctx = egui::Context::default();
        let diag = sample_diagnosis_report(GateStatus::Trusted);
        let rep = make_session_report_with_shot(7);
        let jctx = DiagnosisJumpContext {
            report: &rep,
            replay: None,
        };
        let mut target: Option<egui::Rect> = None;
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 800.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = render_session_diagnosis_card(ui, &diag, UiLang::Zh, Some(&jctx));
                });
            },
        );
        for clipped in &out.shapes {
            if let egui::Shape::Text(t) = &clipped.shape {
                if t.galley.text().contains("逐发时序") {
                    target = Some(t.visual_bounding_rect());
                }
            }
        }
        let pos = target.expect("存在真实枪号 #7 时应显示逐发时序按钮").center();
        let mut action = DiagnosisCardAction::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 800.0),
                )),
                events: vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = render_session_diagnosis_card(ui, &diag, UiLang::Zh, Some(&jctx));
                });
            },
        );
        assert_eq!(action.jump_to_timeline_shot, Some(7));
        assert_eq!(action.jump_to_replay_shot, None);
    }

    fn collect_rendered_text(out: &egui::FullOutput) -> String {
        out.shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn find_first_text_rect(out: &egui::FullOutput, needle: &str) -> Option<egui::Rect> {
        out.shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.galley.text().contains(needle) => {
                    Some(t.visual_bounding_rect())
                }
                _ => None,
            })
            .min_by(|a, b| a.min.y.total_cmp(&b.min.y))
    }

    fn run_card_frame(
        ctx: &egui::Context,
        size: egui::Vec2,
        time: f64,
        events: Vec<egui::Event>,
        mut render_fn: impl FnMut(&mut egui::Ui) -> DiagnosisCardAction,
    ) -> (egui::FullOutput, DiagnosisCardAction) {
        let mut action = DiagnosisCardAction::default();
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::none()
                            .fill(palette::BG_ROOT)
                            .inner_margin(Margin::same(16.0)),
                    )
                    .show(ctx, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            action = render_fn(ui);
                        });
                    });
            },
        );
        (out, action)
    }

    fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    fn make_matching_playable_replay_and_report() -> (AiCoachSessionReport, ReplaySequence) {
        use crate::types::{
            replay_collider_kind, ReplayCombatEvent, ReplayFrameTuple, ReplayTargetMeta,
            SessionReplayData, REPLAY_SCHEMA_VERSION,
        };
        let mut rep = AiCoachSessionReport {
            schema_version: "1.0.0".to_string(),
            ..Default::default()
        };
        rep.session_meta.scenario_name = "1wall 6targets small".to_string();
        rep.session_meta.scenario_hash = "h1".to_string();
        rep.session_meta.timestamp_utc = "2026-12-25T05:00:00Z".to_string();
        rep.session_meta.duration_sec = 60.0;
        rep.session_meta.integrity_check.perf_file_matched = true;
        rep.session_meta.integrity_check.official_shots_fired = 10;
        rep.session_meta.integrity_check.telemetry_shots_fired = 10;
        rep.session_meta.integrity_check.official_shots_hit = 6;
        rep.session_meta.integrity_check.telemetry_shots_hit = 6;

        let shot_times: [(u32, f64, bool); 10] = [
            (1, 1_000.0, true),
            (2, 3_000.0, true),
            (3, 5_000.0, false),
            (4, 7_500.0, true),
            (5, 9_800.0, false),
            (6, 12_000.0, true),
            (7, 14_200.0, false),
            (8, 16_500.0, true),
            (9, 25_000.0, false),
            (10, 42_000.0, true),
        ];
        let mut events = Vec::new();
        for (id, t_ms, is_hit) in shot_times {
            rep.shot_events.push(ShotEventRecord {
                shot_id: id,
                t_ms,
                is_hit,
                ..Default::default()
            });
            events.push(ReplayCombatEvent {
                t_offset_ms: t_ms as u32,
                event_kind: u8::from(is_hit),
                target_uid: 1,
                plane_du_mm: 0,
                plane_dv_mm: 0,
                pitch_centi_deg: 0,
                yaw_centi_deg: 0,
            });
        }

        let seq = ReplaySequence::build(&SessionReplayData {
            source_start_ms: None,
            replay_version: REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: "1wall 6targets small".to_string(),
            session_start_utc_ms: 0,
            duration_ms: 60_000,
            base_interval_ms: 8,
            cam_origin_cm: [0, 0, 100],
            cam_keys: vec![(0, [0, 0, 100])],
            target_catalog: vec![ReplayTargetMeta {
                target_uid: 1,
                collider_kind: replay_collider_kind::SPHERE,
                radius_cm: 40.0,
                half_height_cm: 40.0,
                anchor_pos_cm: [1000, 0, 100],
            }],
            frames: vec![
                ReplayFrameTuple(0, 0, 0, 1, vec![1], vec![]),
                ReplayFrameTuple(30_000, 0, 0, 1, vec![], vec![]),
                ReplayFrameTuple(30_000, 0, 0, 1, vec![], vec![]),
            ],
            events,
            is_truncated_window: false,
            map_boxes: vec![],
            count_timeline: None,
        });
        assert!(seq.is_playable());
        assert_eq!(seq.shot_time_ms(7, &rep), Some(14_200.0));
        assert_eq!(seq.window_time_ms(30, 60, &rep), Some((30_000.0, 60_000.0)));
        (rep, seq)
    }

    #[test]
    fn scenario_key_match_is_identical_to_full_normalization() {
        let names = [
            "", "  ", "Aim", " AIM ", "aIm", "AIM\t", "Aim(Live Capture)",
            "A(Live Capture)IM", "(Live Capture)(Live Capture) Aim",
            "AIM(live capture)", "Aim(Live Capture)other", "ÄIM", "äim",
            "\u{2003}Aim\u{2003}", "İ", "i\u{307}", "Σ", "σ", "ς",
            "中 文 (Live Capture)", "非 ASCII",
        ];
        for name in names {
            for other in names {
                let key = normalize_scenario_key(other);
                assert_eq!(scenario_key_matches(name, &key), normalize_scenario_key(name) == key,
                    "name={name:?}, other={other:?}");
            }
        }
    }

    /// Reproducible CPU-only warm-cache benchmark (not an egui frame or game FPS test).
    #[test]
    #[ignore = "performance audit; run explicitly with --ignored --nocapture --test-threads=1"]
    fn measure_diagnosis_cache_audit56() {
        use crate::gui::data::scan_sessions_recursive_one_level;
        use std::hint::black_box;
        use std::time::Instant;

        let dir = crate::temp_util::StagingTempDir::with_prefix("audit56-bench-").unwrap();
        let mut report = make_session_report_with_shot(1);
        report.schema_version = "1.0.0".to_owned();
        let template = dir.path().join("template.json");
        fs::write(&template, serde_json::to_vec(&report).unwrap()).unwrap();
        let mut indexed = Vec::new();
        scan_sessions_recursive_one_level(dir.path(), &mut indexed);
        let seed = indexed.into_iter().next().expect("synthetic metadata");
        let scenario = report.session_meta.scenario_name.clone();
        let variants = [
            scenario.clone(),
            scenario.to_uppercase(),
            format!(" {} ", scenario),
            "unrelated scenario x".to_owned(),
            "another unrelated scenario y".to_owned(),
            "different scenario z".to_owned(),
            "unrelated (Live Capture)".to_owned(),
            "非 ASCII 场景 Δ".to_owned(),
        ];
        for n in [1_000usize, 10_000] {
            let sessions = (0..n).map(|i| {
                let mut item = seed.clone();
                item.path = dir.path().join(format!("history_{i:06}.json"));
                item.scenario_name = variants[i % variants.len()].clone();
                item.timestamp_utc = report.session_meta.timestamp_utc.clone();
                item
            }).collect::<Vec<_>>();
            let mut cache = SessionDiagnosisCache::default();
            // Same-time metadata is rejected before I/O; benchmark is about
            // warm lookup across a large existing index, not hypothetical disk speed.
            assert!(cache.get_or_compute(&report, None, &sessions, None, 1).is_some());
            for _ in 0..50 {
                black_box(cache.get_or_compute(&report, None, &sessions, None, 1));
            }
            let mut times = Vec::with_capacity(512);
            for _ in 0..512 {
                let t = Instant::now();
                black_box(cache.get_or_compute(black_box(&report), None, black_box(&sessions), None, 1));
                times.push(t.elapsed().as_secs_f64() * 1e6);
            }
            if let Some(dir) = std::env::var_os("KT_PERF_DIR") {
                let case = format!("diagnosis_{n}");
                let dest = std::path::PathBuf::from(dir).join(format!("{case}.json"));
                let file = std::fs::File::create_new(dest).unwrap();
                let row = serde_json::json!({"case":case, "metrics":{"lookup_us": times}, "meta":{"rows":n}});
                serde_json::to_writer(file, &row).unwrap();
            }
            times.sort_by(f64::total_cmp);
            let quantile = |q: f64| times[((q * times.len() as f64).ceil() as usize).saturating_sub(1)];
            println!("AUDIT_PERF warm_diagnosis_cache n={n} samples={} mean_us={:.3} p95_us={:.3} p99_us={:.3} max_us={:.3}",
                times.len(), times.iter().sum::<f64>() / times.len() as f64,
                quantile(0.95), quantile(0.99), times[times.len()-1]);
        }
    }

    #[test]
    fn cache_hits_same_key_and_invalidates_on_change() {
        let mut cache = SessionDiagnosisCache::default();
        let rep = make_session_report_with_shot(1);
        let p = PathBuf::from("a.json");
        let _ = cache.get_or_compute(&rep, Some(&p), &[], None, 1);
        let key1 = cache.cached_key.clone().unwrap();
        assert!(cache.pending.is_none());
        let _ = cache.get_or_compute(&rep, Some(&p), &[], None, 1);
        assert_eq!(cache.cached_key.as_ref(), Some(&key1));

        // Same path, same timestamp, same hash, different report evidence -> invalidates.
        let mut rep_modified = rep.clone();
        rep_modified.flick_kinetics.miss_timing_breakdown.total_misses_analyzed = 12;
        rep_modified.flick_kinetics.miss_timing_breakdown.early_click_pct = 58.0;
        let _ = cache.get_or_compute(&rep_modified, Some(&p), &[], None, 1);
        assert_ne!(cache.cached_key.as_ref(), Some(&key1));

        // Index generation bump alone invalidates cache even with unchanged in-memory report.
        let key2 = cache.cached_key.clone().unwrap();
        let _ = cache.get_or_compute(&rep_modified, Some(&p), &[], None, 2);
        assert_ne!(cache.cached_key.as_ref(), Some(&key2));

        let p2 = PathBuf::from("b.json");
        let _ = cache.get_or_compute(&rep, Some(&p2), &[], None, 2);
        assert_ne!(cache.cached_key.as_ref(), Some(&key1));

        cache.invalidate();
        assert!(cache.cached_key.is_none());
        assert!(cache.cached_report.is_none());
    }

    #[test]
    fn paginated_cache_hits_without_reread_and_refreshes_on_same_path_overwrite() {
        use crate::gui::data::scan_sessions_recursive_one_level;
        use crate::types::MissTimingBreakdown;

        let dir = crate::temp_util::StagingTempDir::with_prefix("kvk-diag-gen-").unwrap();
        let make_valid = |ts: &str, early_pct: f32| {
            let mut r = AiCoachSessionReport {
                schema_version: "1.0.0".to_string(),
                ..Default::default()
            };
            r.session_meta.scenario_name = "1wall 6targets small".to_string();
            r.session_meta.scenario_hash = "h1".to_string();
            r.session_meta.timestamp_utc = ts.to_string();
            r.session_meta.duration_sec = 60.0;
            r.session_meta.fov_horizontal = 103.0;
            r.session_meta.sensitivity = Some(crate::types::SensitivityMeta {
                dpi: 800,
                cm_per_360: 35.0,
                ..Default::default()
            });
            r.session_meta.integrity_check.perf_file_matched = true;
            r.session_meta.integrity_check.official_shots_fired = 40;
            r.session_meta.integrity_check.telemetry_shots_fired = 40;
            r.session_meta.integrity_check.official_shots_hit = 20;
            r.session_meta.integrity_check.telemetry_shots_hit = 20;
            r.session_meta.integrity_check.official_score = 800.0;
            r.accuracy_heatmap.coordinate_system =
                "view_aligned_target_plane_normalized_uv".to_string();
            r.shot_events = (0..40u32)
                .map(|i| {
                    let is_hit = i % 2 == 0;
                    ShotEventRecord {
                        shot_id: i + 1,
                        t_ms: 1000.0 + i as f64 * 1400.0,
                        is_hit,
                        flick_angle_deg: 10.0,
                        direction_sector: "E".to_string(),
                        path_eff: 0.9,
                        miss_timing_kind: if !is_hit && early_pct >= 50.0 {
                            if i < 24 {
                                "EARLY_CLICK"
                            } else {
                                "TRAJECTORY_MISS"
                            }
                        } else if !is_hit {
                            "TRAJECTORY_MISS"
                        } else {
                            ""
                        }
                        .to_string(),
                        ..Default::default()
                    }
                })
                .collect();
            if early_pct >= 50.0 {
                r.flick_kinetics.miss_timing_breakdown = MissTimingBreakdown {
                    total_misses_analyzed: 20,
                    early_click_pct: early_pct,
                    trajectory_miss_pct: 100.0 - early_pct,
                    avg_early_lead_ms: 25.0,
                    ..Default::default()
                };
            }
            r
        };

        // 6 comparable prior files (> READS_PER_UPDATE=4) + 1 excluded backfill file.
        let prior0_path = dir.path().join("prior_0.json");
        for i in 0..6 {
            let p = dir.path().join(format!("prior_{i}.json"));
            let r = make_valid(&format!("2026-12-24T12:0{i}:00Z"), 0.0);
            fs::write(&p, serde_json::to_vec(&r).unwrap()).unwrap();
        }
        let mut backfill = make_valid("2026-12-24T11:00:00Z", 0.0);
        backfill.accuracy_heatmap.coordinate_system =
            "backfilled_rawinput_only_no_3d_target_pos".to_string();
        fs::write(
            dir.path().join("backfill.json"),
            serde_json::to_vec(&backfill).unwrap(),
        )
        .unwrap();

        let cur_path = dir.path().join("current.json");
        let cur_v1 = make_valid("2026-12-25T12:00:00Z", 0.0);
        fs::write(&cur_path, serde_json::to_vec(&cur_v1).unwrap()).unwrap();

        let mut entries = Vec::new();
        scan_sessions_recursive_one_level(dir.path(), &mut entries);
        let sig1 = compute_sessions_index_signature(&entries);

        let mut cache = SessionDiagnosisCache::default();
        assert!(
            cache
                .get_or_compute(&cur_v1, Some(&cur_path), &entries, None, 1)
                .is_none(),
            "first call with 6 comparable prior runs must paginate (READS_PER_UPDATE=4)"
        );
        let d1 = cache
            .get_or_compute(&cur_v1, Some(&cur_path), &entries, None, 1)
            .expect("second call finishes remaining 2 prior runs");
        assert_eq!(d1.history_comparison.as_ref().unwrap().comparable_runs, 6);
        assert!(
            !d1.primary_findings
                .iter()
                .any(|f| f.code == DiagnosisCode::EarlyClickDominance)
        );
        // Unchanged call hits cache immediately without reopening PendingHistory.
        assert!(cache.pending.is_none());
        assert!(cache
            .get_or_compute(&cur_v1, Some(&cur_path), &entries, None, 1)
            .is_some());

        // Overwrite current file in-place (same path, timestamp_utc, scenario_hash; new evidence).
        let cur_v2 = make_valid("2026-12-25T12:00:00Z", 60.0);
        fs::write(&cur_path, serde_json::to_vec(&cur_v2).unwrap()).unwrap();
        let mut entries2 = Vec::new();
        scan_sessions_recursive_one_level(dir.path(), &mut entries2);
        let sig2 = compute_sessions_index_signature(&entries2);
        assert_ne!(sig1, sig2, "in-place current file overwrite must change index signature");

        assert!(
            cache
                .get_or_compute(&cur_v2, Some(&cur_path), &entries2, None, 2)
                .is_none(),
            "invalidated cache must restart paginated scan"
        );
        let d2 = cache
            .get_or_compute(&cur_v2, Some(&cur_path), &entries2, None, 2)
            .expect("second page finishes");
        assert_eq!(d2.history_comparison.as_ref().unwrap().comparable_runs, 6);
        assert!(
            d2.primary_findings
                .iter()
                .any(|f| f.code == DiagnosisCode::EarlyClickDominance),
            "overwritten current file must emit updated EarlyClickDominance finding"
        );

        // Overwrite a prior history file in-place (same path/timestamp, changed score).
        let mut prior0_v2 = make_valid("2026-12-24T12:00:00Z", 0.0);
        prior0_v2.session_meta.integrity_check.official_score = 950.0;
        fs::write(&prior0_path, serde_json::to_vec(&prior0_v2).unwrap()).unwrap();
        let mut entries3 = Vec::new();
        scan_sessions_recursive_one_level(dir.path(), &mut entries3);
        let sig3 = compute_sessions_index_signature(&entries3);
        assert_ne!(sig2, sig3, "prior file overwrite must change index signature");
        assert!(cache
            .get_or_compute(&cur_v2, Some(&cur_path), &entries3, None, 3)
            .is_none());
        let d3 = cache
            .get_or_compute(&cur_v2, Some(&cur_path), &entries3, None, 3)
            .unwrap();
        assert_eq!(d3.history_comparison.as_ref().unwrap().comparable_runs, 6);
    }

    #[test]
    fn clicking_collapsing_header_really_expands_numeric_evidence_and_sample_size() {
        for (lang, header_needle, label_needle) in [
            (UiLang::Zh, "查看原始证据与说明", "早按空枪占比"),
            (UiLang::En, "Evidence & details", "Early-click miss share"),
        ] {
            let ctx = egui::Context::default();
            let diag = sample_diagnosis_report(GateStatus::Trusted);
            let (rep, seq) = make_matching_playable_replay_and_report();
            let jctx = DiagnosisJumpContext {
                report: &rep,
                replay: Some(&seq),
            };
            let size = egui::vec2(1040.0, 620.0);

            let (out0, _) = run_card_frame(&ctx, size, 0.0, Vec::new(), |ui| {
                render_session_diagnosis_card(ui, &diag, lang, Some(&jctx))
            });
            let text0 = collect_rendered_text(&out0);
            assert!(
                !text0.contains("44.40") && !text0.contains("n=18"),
                "evidence must start collapsed for {lang:?}"
            );
            let header_pos = find_first_text_rect(&out0, header_needle)
                .unwrap_or_else(|| panic!("missing collapsing header '{header_needle}'"))
                .center();

            let _ = run_card_frame(&ctx, size, 0.1, click_events(header_pos), |ui| {
                render_session_diagnosis_card(ui, &diag, lang, Some(&jctx))
            });
            let _ = run_card_frame(&ctx, size, 1.0, Vec::new(), |ui| {
                render_session_diagnosis_card(ui, &diag, lang, Some(&jctx))
            });
            let (out3, _) = run_card_frame(&ctx, size, 1.5, Vec::new(), |ui| {
                render_session_diagnosis_card(ui, &diag, lang, Some(&jctx))
            });
            let text3 = collect_rendered_text(&out3);
            assert!(
                text3.contains("44.40") && text3.contains("n=18") && text3.contains(label_needle),
                "expanded evidence missing numeric values for {lang:?}: {text3}"
            );
        }
    }

    #[test]
    fn playable_replay_jump_buttons_trigger_exact_shot_and_window_actions() {
        let ctx = egui::Context::default();
        let diag = sample_diagnosis_report(GateStatus::Trusted);
        let (rep, seq) = make_matching_playable_replay_and_report();
        let jctx = DiagnosisJumpContext {
            report: &rep,
            replay: Some(&seq),
        };
        let size = egui::vec2(1040.0, 620.0);

        let (out0, _) = run_card_frame(&ctx, size, 0.0, Vec::new(), |ui| {
            render_session_diagnosis_card(ui, &diag, UiLang::Zh, Some(&jctx))
        });
        let text0 = collect_rendered_text(&out0);
        assert!(text0.contains("回放问题枪 #7"));
        assert!(text0.contains("慢放该区间 30–60s"));
        assert!(text0.contains("逐发时序 #7"));

        // Click replay shot button #7.
        let shot_pos = find_first_text_rect(&out0, "回放问题枪 #7")
            .expect("missing replay shot button")
            .center();
        let (_, act_shot) = run_card_frame(&ctx, size, 0.1, click_events(shot_pos), |ui| {
            render_session_diagnosis_card(ui, &diag, UiLang::Zh, Some(&jctx))
        });
        assert_eq!(act_shot.jump_to_replay_shot, Some(7));
        assert_eq!(act_shot.jump_to_replay_window, None);
        assert_eq!(act_shot.jump_to_timeline_shot, None);
        // Verify resolved replay seek time is strictly shot #7 (14200ms), not #6 (12000) or #8 (16500).
        assert_eq!(seq.shot_time_ms(7, &rep), Some(14_200.0));
        assert_ne!(seq.shot_time_ms(6, &rep), seq.shot_time_ms(7, &rep));
        assert_ne!(seq.shot_time_ms(8, &rep), seq.shot_time_ms(7, &rep));

        // Click replay window button 30–60s.
        let win_pos = find_first_text_rect(&out0, "慢放该区间 30–60s")
            .expect("missing replay window button")
            .center();
        let (_, act_win) = run_card_frame(&ctx, size, 0.2, click_events(win_pos), |ui| {
            render_session_diagnosis_card(ui, &diag, UiLang::Zh, Some(&jctx))
        });
        assert_eq!(act_win.jump_to_replay_window, Some((30, 60)));
        assert_eq!(act_win.jump_to_replay_shot, None);
        assert_eq!(seq.window_time_ms(30, 60, &rep), Some((30_000.0, 60_000.0)));

        // Click timeline shot button #7.
        let tl_pos = find_first_text_rect(&out0, "逐发时序 #7")
            .expect("missing timeline shot button")
            .center();
        let (_, act_tl) = run_card_frame(&ctx, size, 0.3, click_events(tl_pos), |ui| {
            render_session_diagnosis_card(ui, &diag, UiLang::Zh, Some(&jctx))
        });
        assert_eq!(act_tl.jump_to_timeline_shot, Some(7));
    }

    #[test]
    fn non_continuous_or_truncated_sidecar_without_report_id_hides_replay_shot_button() {
        let ctx = egui::Context::default();
        let diag = sample_diagnosis_report(GateStatus::Trusted);
        let (mut rep, mut seq) = make_matching_playable_replay_and_report();
        // Remove shot_id #7 from report.shot_events so shot_time_ms would only work via unsafe fallback.
        rep.shot_events.retain(|s| s.shot_id != 7);
        seq.is_truncated_window = true;
        let jctx_trunc = DiagnosisJumpContext {
            report: &rep,
            replay: Some(&seq),
        };
        let (out_trunc, _) = run_card_frame(
            &ctx,
            egui::vec2(1040.0, 620.0),
            0.0,
            Vec::new(),
            |ui| render_session_diagnosis_card(ui, &diag, UiLang::Zh, Some(&jctx_trunc)),
        );
        assert!(
            !collect_rendered_text(&out_trunc).contains("回放问题枪"),
            "truncated sidecar without report shot_id must hide replay shot button"
        );

        // Non-truncated sidecar with missing shot event (non-continuous count).
        let (mut rep2, mut seq2) = make_matching_playable_replay_and_report();
        rep2.shot_events.clear();
        seq2.events.pop(); // 9 events instead of report's 10
        let jctx_gap = DiagnosisJumpContext {
            report: &rep2,
            replay: Some(&seq2),
        };
        let (out_gap, _) = run_card_frame(
            &ctx,
            egui::vec2(1040.0, 620.0),
            0.0,
            Vec::new(),
            |ui| render_session_diagnosis_card(ui, &diag, UiLang::Zh, Some(&jctx_gap)),
        );
        assert!(
            !collect_rendered_text(&out_gap).contains("回放问题枪"),
            "non-continuous sidecar without report shot_id must hide replay shot button"
        );
    }

    /// 真实原生 egui 无头截图导出（设置 KOVAAKS_DIAG_SHOT_DIR 后通过 `-- --ignored` 运行）
    #[test]
    #[ignore]
    fn capture_session_diagnosis_screenshots_from_env() {
        let out_dir = PathBuf::from(
            std::env::var("KOVAAKS_DIAG_SHOT_DIR").expect("请设置 KOVAAKS_DIAG_SHOT_DIR"),
        );
        let (matching_rep, matching_seq) = make_matching_playable_replay_and_report();
        let legacy_rep = make_session_report_with_shot(7);
        let render = |name: &str,
                      size: egui::Vec2,
                      ppp: f32,
                      lang: UiLang,
                      status: GateStatus,
                      expand_first: bool,
                      with_replay: bool| {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(ppp);
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let diag = sample_diagnosis_report(status);
            let jctx = DiagnosisJumpContext {
                report: if with_replay { &matching_rep } else { &legacy_rep },
                replay: with_replay.then_some(&matching_seq),
            };
            let (out0, _) = run_card_frame(&ctx, size, 0.0, Vec::new(), |ui| {
                render_session_diagnosis_card(ui, &diag, lang, Some(&jctx))
            });
            let final_out = if expand_first {
                let needle = match lang {
                    UiLang::Zh => "查看原始证据与说明",
                    UiLang::En => "Evidence & details",
                };
                let pos = find_first_text_rect(&out0, needle)
                    .unwrap_or_else(|| panic!("{name}: 找不到折叠标题 {needle}"))
                    .center();
                let _ = run_card_frame(&ctx, size, 0.1, click_events(pos), |ui| {
                    render_session_diagnosis_card(ui, &diag, lang, Some(&jctx))
                });
                let _ = run_card_frame(&ctx, size, 1.0, Vec::new(), |ui| {
                    render_session_diagnosis_card(ui, &diag, lang, Some(&jctx))
                });
                let (out3, _) = run_card_frame(&ctx, size, 1.5, Vec::new(), |ui| {
                    render_session_diagnosis_card(ui, &diag, lang, Some(&jctx))
                });
                let expanded_text = collect_rendered_text(&out3);
                assert!(
                    expanded_text.contains("44.40") && expanded_text.contains("n=18"),
                    "{name}: 真实点击展开后必须渲染出 44.40 与 n=18"
                );
                out3
            } else {
                let _ = run_card_frame(&ctx, size, 0.1, Vec::new(), |ui| {
                    render_session_diagnosis_card(ui, &diag, lang, Some(&jctx))
                });
                let (out2, _) = run_card_frame(&ctx, size, 0.2, Vec::new(), |ui| {
                    render_session_diagnosis_card(ui, &diag, lang, Some(&jctx))
                });
                out2
            };
            crate::gui::screenshot::render_to_png(
                &ctx,
                final_out,
                size,
                ppp,
                palette::BG_ROOT,
                &out_dir.join(name),
            )
            .unwrap_or_else(|e| panic!("写出 {name} 失败: {e}"));
        };

        render("1_history_diagnosis_zh_desktop.png", egui::vec2(1040.0, 620.0), 1.0, UiLang::Zh, GateStatus::Trusted, true, true);
        render("2_history_diagnosis_zh_narrow_135.png", egui::vec2(640.0, 680.0), 1.35, UiLang::Zh, GateStatus::Trusted, false, true);
        render("3_history_diagnosis_en_desktop.png", egui::vec2(1040.0, 620.0), 1.0, UiLang::En, GateStatus::Trusted, true, true);
        render("4_history_diagnosis_limited_legacy.png", egui::vec2(960.0, 560.0), 1.0, UiLang::Zh, GateStatus::LimitedEvidence, false, false);
        render("5_history_diagnosis_abstained.png", egui::vec2(920.0, 320.0), 1.0, UiLang::Zh, GateStatus::Abstained, false, false);
        println!("diag_screenshots_written={}", out_dir.display());
    }
}
