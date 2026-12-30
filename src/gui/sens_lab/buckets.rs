use std::collections::{BTreeMap, HashMap};

use super::{
    parse_timestamp_utc_to_epoch_ms, AiCoachSessionReport, PathBuf, RangeInclusive, SensBucketMetrics,
    SensitivityMeta, SessionSummaryEntry,
};
use crate::gui::data::{has_tracking_gain, is_backfill_coordinate_system, is_synthetic_scenario_hash};

// ============================================================================
// 真实历史对局按物理 cm/360° 聚合（±0.35 cm 聚类 + 自动剔除首局热身）
// ============================================================================

/// 轻量缓存：单局提取后的灵敏度实验特征（避免每帧重读 JSON；兼容无 sensitivity 元数据的历史 3D 对局）
#[derive(Debug, Clone, Default)]
pub(super) struct CachedSensRun {
    pub(super) scenario_hash: String,
    pub(super) fov: f32,
    pub(super) events: [usize; 3],
    pub(super) strict_micro: Option<f64>,
    pub(super) strict_events: usize,
    pub(super) tot: Option<f64>,
    pub(super) overkill: Option<f64>,
    pub(super) hits_per_sec: Option<f64>,
    pub(super) calibration: Option<SensitivityMeta>,
    /// 仅全部历史允许用文件时间兜底排序；本轮实验必须有报告记录的开局时间。
    pub(super) epoch_ms: u64,
    pub(super) has_recorded_start: bool,
    pub(super) scenario_name: String,
    /// 该局记录到的物理 cm/360°；旧版未记录灵敏度的历史 3D 局为 `None`（可供静默教练参考，不进多梯度物理桶）
    pub(super) cm_per_360: Option<f64>,
    pub(super) is_beam_tracking: bool,
    pub(super) accuracy_pct: f64,
    pub(super) official_score: f64,
    pub(super) on_target_initial_pct: f64,
    pub(super) overshoot_pct: f64,
    pub(super) undershoot_pct: f64,
    pub(super) micro_corr_ms: f64,
    pub(super) tremor_8_25hz_ratio: f64,
    pub(super) ldlj: f64,
    pub(super) click_drift_norm: f64,
    pub(super) tracking_applicable: bool,
    pub(super) tracking_gain_mean: Option<f64>,
    pub(super) tracking_rmse_deg: f64,
    pub(super) tracking_reversal_ms: f64,
    pub(super) gain_micro_under_3deg: Option<f64>,
    pub(super) gain_wrist_3_to_18deg: Option<f64>,
    pub(super) gain_arm_over_18deg: Option<f64>,
    pub(super) fatigue_acc_drift_pp: Option<f64>,
    pub(super) empirical_r2: f64,
    pub(super) accel_suspected: bool,
    pub(super) mid_run_changed: bool,
    /// 八方向扇区累计样本数（顺序 `E, NE, N, NW, W, SW, S, SE`）
    pub(super) octant_counts: [u32; 8],
    /// 八方向扇区累计命中数（`count * acc_pct / 100`），用于跨局加权汇总 weakest octant
    pub(super) octant_hits: [f32; 8],
}

impl CachedSensRun {
    pub(super) fn has_click_data(&self) -> bool {
        !self.is_beam_tracking
            && (self.overshoot_pct > 0.5 || self.undershoot_pct > 0.5 || self.on_target_initial_pct > 0.5)
    }
}

pub(super) fn median_f64(vals: &mut [f64]) -> f64 {
    crate::diagnosis::stats::median(vals).unwrap_or_default()
}

pub(super) fn extract_sens_run_from_report(
    entry: &SessionSummaryEntry,
    report: &AiCoachSessionReport,
) -> Option<CachedSensRun> {
    // 严格剔除逐帧不完整局、回填占位、合成演示与 0 发空局
    if report.session_meta.integrity_check.frame_analysis_unavailable()
        || entry.is_backfill
        || entry.is_synthetic
        || entry.is_empty_run
        || is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system)
        || is_synthetic_scenario_hash(&report.session_meta.scenario_hash)
    {
        return None;
    }
    let (cm_per_360, empirical_r2, accel_suspected, mid_run_changed) =
        if let Some(sens) = report.session_meta.sensitivity.as_ref() {
            let cm = if sens.cm_per_360.is_finite()
                && sens.cm_per_360 > 1.0
                && sens.cm_per_360 < 250.0
            {
                Some(sens.cm_per_360 as f64)
            } else if sens.empirical_cm_per_360.is_finite()
                && sens.empirical_cm_per_360 > 1.0
                && sens.empirical_cm_per_360 < 250.0
                && (0.94..=1.0).contains(&sens.empirical_yaw_r2)
            {
                Some(sens.empirical_cm_per_360 as f64)
            } else {
                None
            };
            (
                cm,
                sens.empirical_yaw_r2 as f64,
                sens.accel_suspected,
                sens.mid_run_changed,
            )
        } else {
            (None, 0.0, false, false)
        };

    // 从逐发事件提取三角度段着陆增益（<3° 手指微调 / 3–18° 手腕区 / >18° 手臂区）
    let mut strict = Vec::new();
    let mut g_micro = Vec::new();
    let mut g_wrist = Vec::new();
    let mut g_arm = Vec::new();
    // 与其余 GUI 共用含旧版时序回退的分类，不能把长局或快速点击仅凭发数判作光束。
    let is_beam_tracking = crate::gui::data::is_beam_tick_session(report);
    if !is_beam_tracking {
        for ev in &report.shot_events {
            if !ev.landing_ratio.is_finite() || ev.landing_ratio <= 0.1 || ev.landing_ratio > 3.0 {
                continue;
            }
            let ang = ev.flick_angle_deg.abs();
            if !ang.is_finite() || ang <= 0.25 { continue; }
            if ang < 3.0 {
                if ang >= 0.5 { strict.push(ev.landing_ratio as f64); }
                g_micro.push(ev.landing_ratio as f64);
            } else if ang <= 18.0 {
                g_wrist.push(ev.landing_ratio as f64);
            } else {
                g_arm.push(ev.landing_ratio as f64);
            }
        }
    }

    let fatigue_drift = if report.intra_run_fatigue_segments.len() >= 2 {
        let first = report.intra_run_fatigue_segments.first().unwrap().acc_pct;
        let last = report.intra_run_fatigue_segments.last().unwrap().acc_pct;
        if first.is_finite() && last.is_finite() {
            Some((last - first) as f64)
        } else {
            None
        }
    } else {
        None
    };

    let landing = &report.flick_kinetics.initial_landing_classification_pct;

    // 八方向扇区命中率样本（顺序 E, NE, N, NW, W, SW, S, SE），仅用于客观包的「薄弱象限」上下文
    let mut octant_counts = [0u32; 8];
    let mut octant_hits = [0f32; 8];
    {
        let da = &report.directional_anisotropy_8way;
        let sectors = [&da.e, &da.ne, &da.n, &da.nw, &da.w, &da.sw, &da.s, &da.se];
        for (i, sec) in sectors.iter().enumerate() {
            if sec.count > 0 && (0.0..=100.0).contains(&sec.acc_pct) {
                octant_counts[i] = sec.count;
                octant_hits[i] = sec.count as f32 * (sec.acc_pct / 100.0);
            }
        }
    }

    let start_ms = parse_timestamp_utc_to_epoch_ms(&report.session_meta.timestamp_utc);
    let meta = &report.session_meta;
    let integrity = &meta.integrity_check;
    let tot = report.tracking_analysis.time_on_target_pct;
    let stop = report.target_switching.avg_overkill_stop_delay_ms;
    Some(CachedSensRun {
        scenario_hash: meta.scenario_hash.clone(),
        fov: meta.fov_horizontal,
        events: [g_micro.len(),g_wrist.len(),g_arm.len()],
        strict_micro: crate::diagnosis::stats::median(&strict),
        strict_events: strict.len(),
        tot: (report.tracking_analysis.applicable && (0.0..=100.0).contains(&tot)).then_some(tot as f64),
        overkill: (!is_beam_tracking && stop.is_finite() && stop>0.0).then_some(stop as f64),
        hits_per_sec: (integrity.official_shots_fired>0 && meta.duration_sec>0.0)
            .then(||integrity.official_shots_hit as f64/meta.duration_sec),
        calibration: report.session_meta.sensitivity.clone(),
        epoch_ms: start_ms.unwrap_or(entry.epoch_ms),
        has_recorded_start: start_ms.is_some(),
        scenario_name: report.session_meta.scenario_name.clone(),
        cm_per_360,
        is_beam_tracking,
        accuracy_pct: report.overall_summary.accuracy_pct as f64,
        official_score: report.session_meta.integrity_check.official_score as f64,
        on_target_initial_pct: landing.on_target_initial as f64,
        overshoot_pct: landing.overshoot as f64,
        undershoot_pct: landing.undershoot as f64,
        micro_corr_ms: report.reaction_time_funnel_ms.micro_correction_avg as f64,
        tremor_8_25hz_ratio: report
            .smoothness_and_mechanics
            .high_freq_tremor_8_25hz_power_ratio as f64,
        ldlj: report.smoothness_and_mechanics.log_dimensionless_jerk_avg as f64,
        click_drift_norm: report
            .smoothness_and_mechanics
            .click_disturbance
            .avg_pre_click_12ms_drift_norm as f64,
        tracking_applicable: report.tracking_analysis.applicable,
        tracking_gain_mean: has_tracking_gain(&report.tracking_analysis)
            .then_some(report.tracking_analysis.velocity_gain_mean as f64),
        tracking_rmse_deg: report.tracking_analysis.steady_state_rmse_deg as f64,
        tracking_reversal_ms: report.tracking_analysis.reversal_reaction_latency_ms_avg as f64,
        gain_micro_under_3deg: (!g_micro.is_empty()).then(|| median_f64(&mut g_micro)),
        gain_wrist_3_to_18deg: (!g_wrist.is_empty()).then(|| median_f64(&mut g_wrist)),
        gain_arm_over_18deg: (!g_arm.is_empty()).then(|| median_f64(&mut g_arm)),
        fatigue_acc_drift_pp: fatigue_drift,
        empirical_r2,
        accel_suspected,
        mid_run_changed,
        octant_counts,
        octant_hits,
    })
}

#[cfg(test)]
pub(super) fn cluster_runs_into_buckets(runs: &[&CachedSensRun]) -> Vec<SensBucketMetrics> {
    super::experiment::Experiment::new(runs,None).buckets
}

pub(super) fn measure(center_cm:f64,total_runs:usize,scored_slice:&[&CachedSensRun],any_accel_suspected:bool)->SensBucketMetrics {
        let scored_runs = scored_slice.len();

        let mut accs: Vec<f64> = scored_slice.iter().map(|r| r.accuracy_pct).collect();
        let mut scores: Vec<f64> = scored_slice.iter().map(|r| r.official_score).collect();
        // 光束或无有效着陆分类的对局没有点击证据，其占位零不能拉低定位局中位数。
        let clicks: Vec<_> = scored_slice.iter().filter(|r| r.has_click_data()).collect();
        let mut on_t: Vec<f64> = clicks.iter().map(|r| r.on_target_initial_pct).collect();
        let mut over: Vec<f64> = clicks.iter().map(|r| r.overshoot_pct).collect();
        let mut under: Vec<f64> = clicks.iter().map(|r| r.undershoot_pct).collect();
        let mut micro: Vec<f64> = clicks.iter().map(|r| r.micro_corr_ms).collect();
        let mut tremor: Vec<f64> = scored_slice.iter().map(|r| r.tremor_8_25hz_ratio).collect();
        let mut ldljs: Vec<f64> = scored_slice
            .iter()
            .filter(|r| r.ldlj.abs() > 1e-4)
            .map(|r| r.ldlj)
            .collect();
        let mut drifts: Vec<f64> = clicks.iter().map(|r| r.click_drift_norm).collect();

        // 低速段可能没有达到速度增益的测量条件，但仍有真实的角误差或折返反应。
        let tr_runs: Vec<_> = scored_slice.iter().filter(|r| r.tracking_applicable).collect();
        let mut tr_gains: Vec<_> = tr_runs.iter().filter_map(|r| r.tracking_gain_mean).collect();
        let mut tr_rmses: Vec<f64> = tr_runs.iter().map(|r| r.tracking_rmse_deg).collect();
        let mut tr_revs: Vec<_> = tr_runs
            .iter()
            .map(|r| r.tracking_reversal_ms)
            .filter(|&ms| ms > 0.0)
            .collect();

        let mut g_micro: Vec<f64> = scored_slice
            .iter().filter(|r|!r.is_beam_tracking)
            .filter_map(|r| r.gain_micro_under_3deg)
            .collect();
        let mut g_wrist: Vec<f64> = scored_slice
            .iter().filter(|r|!r.is_beam_tracking)
            .filter_map(|r| r.gain_wrist_3_to_18deg)
            .collect();
        let mut g_arm: Vec<f64> = scored_slice
            .iter().filter(|r|!r.is_beam_tracking)
            .filter_map(|r| r.gain_arm_over_18deg)
            .collect();
        let mut fatigues: Vec<f64> = scored_slice
            .iter()
            .filter_map(|r| r.fatigue_acc_drift_pp)
            .collect();
        let mut r2s: Vec<f64> = scored_slice
            .iter()
            .filter(|r| r.empirical_r2 > 0.01)
            .map(|r| r.empirical_r2)
            .collect();

        let mut sc_set: BTreeMap<String, usize> = BTreeMap::new();
        for r in scored_slice {
            *sc_set.entry(r.scenario_name.clone()).or_insert(0) += 1;
        }
        let scenarios: Vec<String> = sc_set.into_keys().collect();

        SensBucketMetrics {
            cm_per_360: center_cm,
            total_runs,
            scored_runs,
            accuracy_median_pct: median_f64(&mut accs),
            score_median: median_f64(&mut scores),
            clicking_runs: clicks.len(),
            on_target_initial_pct: median_f64(&mut on_t),
            overshoot_pct: median_f64(&mut over),
            undershoot_pct: median_f64(&mut under),
            micro_corr_ms: median_f64(&mut micro),
            tremor_8_25hz_ratio: median_f64(&mut tremor),
            ldlj_smoothness: median_f64(&mut ldljs),
            click_drift_norm: median_f64(&mut drifts),
            tracking_runs: tr_runs.len(),
            tracking_gain_runs: tr_gains.len(),
            tracking_gain_mean: median_f64(&mut tr_gains),
            tracking_rmse_deg: median_f64(&mut tr_rmses),
            tracking_reversal_ms: median_f64(&mut tr_revs),
            gain_micro_under_3deg: median_f64(&mut g_micro),
            gain_wrist_3_to_18deg: median_f64(&mut g_wrist),
            gain_arm_over_18deg: median_f64(&mut g_arm),
            fatigue_acc_drift_pp: median_f64(&mut fatigues),
            empirical_r2_median: median_f64(&mut r2s),
            any_accel_suspected,
            scenarios,
        }
}

/// 先限定时间再累计场景局数；诊断、分桶、向导、拟合和客观导出共用这一批样本。
pub(super) fn select_sens_runs<'a>(
    sessions: &[SessionSummaryEntry],
    cache: &'a HashMap<PathBuf, (u64, Option<CachedSensRun>)>,
    scenario: &str,
    round: Option<RangeInclusive<u64>>,
) -> (Vec<&'a CachedSensRun>, BTreeMap<String, usize>) {
    let mut all_valid_runs: Vec<&CachedSensRun> = Vec::new();
    let mut scenario_names: BTreeMap<String, usize> = BTreeMap::new();
    for entry in sessions {
        if let Some((_,Some(run))) = cache.get(&entry.path) {
            if run.mid_run_changed || entry.is_synthetic || entry.is_backfill || entry.is_empty_run {continue;}
            // 允许先开始实验，再从练过的场景中挑选；未开局的场景显示 0。
            let count = scenario_names.entry(run.scenario_name.clone()).or_default();
            if round
                .as_ref()
                .is_some_and(|window| !run.has_recorded_start || !window.contains(&run.epoch_ms))
            {
                continue;
            }
            *count += 1;
            if scenario.is_empty() || run.scenario_name == scenario {
                all_valid_runs.push(run);
            }
        }
    }
    (all_valid_runs, scenario_names)
}
