//! 个人历史同期可比基线构建器（严格同场景、同哈希、同配置、通过门槛、排除当前局）。

use std::collections::HashSet;

use crate::gui::data::{
    is_beam_tick_session, normalize_scenario_key, parse_timestamp_utc_to_epoch_ms,
};
use crate::types::{AiCoachSessionReport, ShotEventRecord};

use super::gate::{
    evaluate_quality_gate, is_discrete_click_mechanism, ordered_shots, resolve_mechanism_profile,
};
use super::schema::{DiagnosisConfig, GateStatus, HistoryComparisonSummary, MechanismProfile};
use super::stats::{
    active_fire_rate_from_times, iqr, median, median_inter_shot_interval_ms, percentile_rank,
};

/// 有限步长滑动窗计算单局最佳命中速率（发/秒）及其时间区间，供 `PeakPerformanceStretch` 与历史高光分布对齐
pub fn best_grid_hit_window(
    shots: &[&ShotEventRecord],
    duration_sec: f64,
) -> Option<(f64, f64, usize, usize, f64, f64, usize)> {
    if shots.len() < 24 || duration_sec < 20.0 || !valid_shot_times(shots, duration_sec) {
        return None;
    }
    let win_sec = if duration_sec < 40.0 { 7.0 } else { 10.0 };
    let step_sec = win_sec * 0.5;
    let max_start = (duration_sec - win_sec).max(0.0);
    // 只枚举有样本的窗口，避免极长时长导致空窗循环甚至浮点步长失效。
    // 窗口含两端，正好落在网格点上的一发最多属于三个窗口。校正仍计入所有空窗。
    let last = ((max_start + 0.05) / step_sec).floor() as usize;
    let grid_count = last.checked_add(1)?;
    let mut windows = std::collections::BTreeMap::new();
    for s in shots {
        let slot = (s.t_ms / (step_sec * 1000.0)) as usize;
        for index in slot.saturating_sub(2)..=slot.min(last) {
            let start = index as f64 * step_sec;
            if s.t_ms >= start * 1000.0 && s.t_ms <= (start + win_sec) * 1000.0 {
                let (count, hits) = windows.entry(index).or_insert((0usize, 0usize));
                *count += 1;
                *hits += usize::from(s.is_hit);
            }
        }
    }
    let mut best: Option<(f64, f64, usize, usize, f64, f64)> = None;
    for (index, (count, hits)) in windows {
        let t0 = index as f64 * step_sec * 1000.0;
        if count >= 8 {
            let hps = hits as f64 / win_sec;
            let acc = 100.0 * hits as f64 / count as f64;
            if best.is_none_or(|b| hps > b.4 || ((hps - b.4).abs() < 1e-6 && acc > b.1)) {
                best = Some((t0, acc, hits, count, hps, win_sec));
            }
        }
    }
    best.map(|(t0, acc, hits, count, hps, ws)| (t0, acc, hits, count, hps, ws, grid_count))
}

/// 单局提取出的轻量可比特征向量
#[derive(Debug, Clone)]
pub struct RunFeatures {
    pub score: f64,
    pub accuracy_pct: f64,
    pub active_fire_rate: Option<f64>,
    pub kills_per_min: Option<f64>,
    pub open_minus_rest_pp: Option<f64>,
    pub h2_minus_h1_pp: Option<f64>,
    pub overshoot_pct: Option<f64>,
    pub undershoot_pct: Option<f64>,
    pub micro_corr_median_ms: Option<f64>,
    pub ttfm_median_ms: Option<f64>,
    pub primary_flick_median_ms: Option<f64>,
    pub trigger_delay_median_ms: Option<f64>,
    pub total_ttfs_median_ms: Option<f64>,
    pub path_eff_median: Option<f64>,
    pub overkill_ms: Option<f64>,
    pub tracking_tot_pct: Option<f64>,
    pub core_share_pct: Option<f64>,
    pub velocity_gain_mean: Option<f64>,
    pub avg_reacquisition_ms: Option<f64>,
    pub reversal_latency_ms: Option<f64>,
    pub max_on_target_streak_ms: Option<f64>,
    pub peak_window_hps: Option<f64>,
    pub flick_angle_median_deg: Option<f64>,
    pub h2_over_h1_isi_ratio: Option<f64>,
}

/// 个人历史同期可比基线集合
#[derive(Debug, Clone)]
pub struct HistoryBaseline {
    pub comparable_count: usize,
    pub(super) min_metric_runs: usize,
    seen_runs: HashSet<(u64, u32, u64)>,
    /// Paired whole-run rates and accuracies from reconciled official counts.
    pub score_rates: Vec<f64>,
    pub score_accs: Vec<f64>,
    pub baseline_ready: bool,
    pub current: RunFeatures,
    pub scores: Vec<f64>,
    pub accuracies: Vec<f64>,
    pub fire_rates: Vec<f64>,
    pub kills_per_min: Vec<f64>,
    pub open_minus_rest_pp: Vec<f64>,
    pub h2_minus_h1_pp: Vec<f64>,
    pub overshoots: Vec<f64>,
    pub undershoots: Vec<f64>,
    pub micro_corr_ms: Vec<f64>,
    pub ttfm_ms: Vec<f64>,
    pub primary_flick_ms: Vec<f64>,
    pub trigger_delay_ms: Vec<f64>,
    pub total_ttfs_ms: Vec<f64>,
    pub path_effs: Vec<f64>,
    pub overkill_ms: Vec<f64>,
    pub tracking_tots: Vec<f64>,
    pub core_shares: Vec<f64>,
    pub velocity_gains: Vec<f64>,
    pub reacquisition_ms: Vec<f64>,
    pub reversal_latencies_ms: Vec<f64>,
    pub max_streaks_ms: Vec<f64>,
    pub peak_window_hps: Vec<f64>,
    pub flick_angle_medians: Vec<f64>,
}

impl HistoryBaseline {
    /// Each metric has its own finite, qualifying runs; overall sample size is not evidence for it.
    pub(super) fn metric_median(&self, values: &[f64]) -> Option<f64> {
        (values.len() >= self.min_metric_runs).then(|| median(values)).flatten()
    }

    /// 生成面向 UI 与报告顶部的轻量历史对比摘要
    pub fn to_summary(&self) -> HistoryComparisonSummary {
        let score_median = self.metric_median(&self.scores);
        let score_iqr = score_median.and_then(|_| iqr(&self.scores));
        let score_delta_pct = score_median
            .filter(|m| *m > 1e-6 && self.current.score.is_finite())
            .map(|m| (self.current.score - m) / m * 100.0);
        let score_percentile_rank = if score_median.is_some() {
            percentile_rank(self.current.score, &self.scores)
        } else {
            None
        };
        let accuracy_delta_pp = self.metric_median(&self.accuracies)
            .map(|m| self.current.accuracy_pct - m).filter(|v| v.is_finite());
        let fire_rate_delta_pct = match (self.current.active_fire_rate, self.metric_median(&self.fire_rates)) {
            (Some(c), Some(m)) if m > 1e-6 => Some((c - m) / m * 100.0),
            _ => None,
        };
        let tracking_tot_delta_pp =
            match (self.current.tracking_tot_pct, self.metric_median(&self.tracking_tots)) {
                (Some(c), Some(m)) => Some(c - m),
                _ => None,
            };
        HistoryComparisonSummary {
            comparable_runs: self.comparable_count,
            baseline_ready: self.baseline_ready,
            score_median,
            score_iqr,
            score_delta_pct,
            score_percentile_rank,
            accuracy_delta_pp,
            fire_rate_delta_pct,
            tracking_tot_delta_pp,
        }
    }
}

/// Use only timestamps from the actual records, never the filesystem modification time.
pub(crate) fn earlier_epoch(current: &str, candidate: &str) -> Option<u64> {
    let end = parse_timestamp_utc_to_epoch_ms(current)?;
    parse_timestamp_utc_to_epoch_ms(candidate).filter(|&t| t < end)
}

pub(super) fn whole_run_accuracy_rate(report: &AiCoachSessionReport) -> Option<(f64, f64)> {
    let meta = &report.session_meta;
    let ic = &meta.integrity_check;
    let n = ic.official_shots_fired;
    (n > 0
        && ic.official_shots_hit <= n
        && meta.duration_sec.is_finite()
        && meta.duration_sec > 0.0)
        .then(|| {
            (
                100.0 * f64::from(ic.official_shots_hit) / f64::from(n),
                f64::from(n) / meta.duration_sec,
            )
        })
}

pub(super) fn valid_shot_times(shots: &[&ShotEventRecord], duration: f64) -> bool {
    let end = duration * 1000.0;
    // 只容忍局末 50ms 内的采样/官方时长对账抖动；中点仍由有效局长决定，
    // 不以最后一发延伸局长。明显越界、非法时间及非单调输入仍不可比较。
    const TAIL_CLOCK_JITTER_MS: f64 = 50.0;
    end.is_finite() && end > 0.0
        && shots.iter().all(|s| (0.0..=end + TAIL_CLOCK_JITTER_MS).contains(&s.t_ms))
}

/// The cut is the midpoint of effective game time. A shot exactly at the cut belongs to H2.
pub(super) fn time_half_index(
    shots: &[&ShotEventRecord],
    duration: f64,
    min: usize,
) -> Option<usize> {
    if !valid_shot_times(shots, duration) || shots.windows(2).any(|w| w[0].t_ms > w[1].t_ms) {
        return None;
    }
    let mid = shots.partition_point(|s| s.t_ms < duration * 1000.0 * 0.5);
    (mid > 0 && mid < shots.len() && mid >= min && shots.len() - mid >= min).then_some(mid)
}

fn is_comparable(
    current: &AiCoachSessionReport,
    candidate: &AiCoachSessionReport,
    mechanism: MechanismProfile,
    config: &DiagnosisConfig,
) -> bool {
    let cm = &current.session_meta;
    let hm = &candidate.session_meta;
    if normalize_scenario_key(&cm.scenario_name) != normalize_scenario_key(&hm.scenario_name) {
        return false;
    }
    if cm.scenario_hash.is_empty() || cm.scenario_hash != hm.scenario_hash {
        return false;
    }
    let cand_mech = resolve_mechanism_profile(candidate, None);
    if cand_mech != mechanism {
        return false;
    }
    let cand_gate = evaluate_quality_gate(candidate, cand_mech, None, config);
    if cand_gate.status == GateStatus::Abstained {
        return false;
    }
    let dur_tol = (cm.duration_sec * config.duration_rel_tol).max(config.duration_abs_tol_sec);
    if (cm.duration_sec - hm.duration_sec).abs() > dur_tol {
        return false;
    }
    // Match the UI exclusions on the report itself, including legacy backfills.
    if crate::gui::data::is_backfill_coordinate_system(&candidate.accuracy_heatmap.coordinate_system)
        || hm.integrity_check.official_shots_fired.max(hm.integrity_check.telemetry_shots_fired) == 0
    {
        return false;
    }
    // 防灵敏度混杂：当前局有实测 cm/360 时，候选局必须同样具备且在容差内
    let cur_cm = cm
        .sensitivity
        .as_ref()
        .map(|s| s.cm_per_360)
        .filter(|v| *v > 0.0 && v.is_finite());
    let cand_cm = hm
        .sensitivity
        .as_ref()
        .map(|s| s.cm_per_360)
        .filter(|v| *v > 0.0 && v.is_finite());
    match (cur_cm, cand_cm) {
        (Some(c), Some(h)) if (c - h).abs() > config.cm360_tol => return false,
        (Some(_), None) | (None, Some(_)) => return false,
        _ => {}
    }
    !(cm.fov_horizontal > 0.0
        && hm.fov_horizontal > 0.0
        && (cm.fov_horizontal - hm.fov_horizontal).abs() > config.fov_tol_deg)
}

/// 提取单局客观特征向量（仅使用已验证且非零有效的信号）
pub fn extract_run_features(
    report: &AiCoachSessionReport,
    mechanism: MechanismProfile,
    config: &DiagnosisConfig,
) -> RunFeatures {
    let score = report.session_meta.integrity_check.official_score as f64;
    let accuracy_pct = report.overall_summary.accuracy_pct as f64;
    let dur = report.session_meta.duration_sec;
    let kills_per_min = if report.overall_summary.kills_total > 0 && dur > 1.0 {
        Some(report.overall_summary.kills_total as f64 * 60.0 / dur)
    } else {
        None
    };

    let is_beam = is_beam_tick_session(report);
    let discrete = is_discrete_click_mechanism(mechanism) && !is_beam && !report.shot_events.is_empty();

    let (
        active_fire_rate,
        open_minus_rest_pp,
        h2_minus_h1_pp,
        ttfm_median_ms,
        primary_flick_median_ms,
        micro_corr_median_ms,
        trigger_delay_median_ms,
        total_ttfs_median_ms,
        path_eff_median,
        peak_window_hps,
        flick_angle_median_deg,
        h2_over_h1_isi_ratio,
    ) = if discrete {
        let shots = ordered_shots(report);
        let times: Vec<f64> = shots.iter().map(|s| s.t_ms).collect();
        let valid_times = valid_shot_times(&shots, dur);
        let rate = active_fire_rate_from_times(&times).filter(|_| valid_times);

        let open_end_ms = (dur * 0.25).min(config.opening_window_max_sec) * 1000.0;
        let open_shots: Vec<_> = shots.iter().filter(|s| s.t_ms <= open_end_ms).collect();
        let rest_shots: Vec<_> = shots.iter().filter(|s| s.t_ms > open_end_ms).collect();
        let open_diff = if valid_times && !open_shots.is_empty() && !rest_shots.is_empty()
            && report.session_meta.integrity_check.opening_baseline_compensated_fired <= 2
            && open_shots.len() >= config.opening_min_shots
            && rest_shots.len() >= config.opening_min_rest_shots
        {
            let oa = 100.0 * open_shots.iter().filter(|s| s.is_hit).count() as f64
                / open_shots.len() as f64;
            let ra = 100.0 * rest_shots.iter().filter(|s| s.is_hit).count() as f64
                / rest_shots.len() as f64;
            Some(oa - ra)
        } else {
            None
        };

        let half_index = time_half_index(&shots, dur, config.half_min_shots);
        let half_diff = if let Some(mid) = half_index {
            let (h1, h2) = shots.split_at(mid);
            let a1 = 100.0 * h1.iter().filter(|s| s.is_hit).count() as f64 / h1.len() as f64;
            let a2 = 100.0 * h2.iter().filter(|s| s.is_hit).count() as f64 / h2.len() as f64;
            Some(a2 - a1)
        } else {
            None
        };

        let ttfm: Vec<f64> = shots
            .iter()
            .map(|s| s.ttfm_ms as f64)
            .filter(|v| *v > 0.0 && v.is_finite())
            .collect();
        let prim: Vec<f64> = shots
            .iter()
            .map(|s| s.primary_flick_ms as f64)
            .filter(|v| *v > 0.0 && v.is_finite())
            .collect();
        let segmented = |s: &&&ShotEventRecord| {
            [s.ttfm_ms, s.primary_flick_ms, s.micro_corr_ms, s.trigger_delay_ms]
                .iter().any(|v| v.is_finite() && *v > 0.0)
        };
        let micro: Vec<f64> = shots
            .iter()
            .filter(segmented)
            .map(|s| s.micro_corr_ms as f64)
            .filter(|v| *v >= 0.0 && v.is_finite())
            .collect();
        let trig: Vec<f64> = shots
            .iter()
            .filter(segmented)
            .map(|s| s.trigger_delay_ms as f64)
            .filter(|v| *v >= 0.0 && v.is_finite())
            .collect();
        let total: Vec<f64> = shots
            .iter()
            .filter(segmented)
            .filter(|s| [s.ttfm_ms, s.primary_flick_ms, s.micro_corr_ms, s.trigger_delay_ms].iter().all(|v| v.is_finite() && *v >= 0.0))
            .map(|s| (s.ttfm_ms + s.primary_flick_ms + s.micro_corr_ms + s.trigger_delay_ms) as f64)
            .filter(|v| *v > 0.0 && v.is_finite())
            .collect();
        let peff: Vec<f64> = shots
            .iter()
            .map(|s| s.path_eff as f64)
            .filter(|v| *v > 0.0 && *v <= 1.0 && v.is_finite())
            .collect();
        let angles: Vec<f64> = shots
            .iter()
            .map(|s| s.flick_angle_deg as f64)
            .filter(|v| *v >= 0.5 && v.is_finite())
            .collect();
        let peak_hps = best_grid_hit_window(&shots, dur).map(|b| b.4);
        let h2_over_h1_isi = if let Some(mid) = half_index {
            match (
                median_inter_shot_interval_ms(&times[..mid]),
                median_inter_shot_interval_ms(&times[mid..]),
            ) {
                (Some(i1), Some(i2)) if i1 > 10.0 => Some(i2 / i1),
                _ => None,
            }
        } else {
            None
        };

        (
            rate,
            open_diff,
            half_diff,
            median(&ttfm),
            median(&prim),
            median(&micro),
            median(&trig),
            median(&total),
            if peff.len() >= 15 { median(&peff) } else { None },
            peak_hps,
            if angles.len() >= 15 { median(&angles) } else { None },
            h2_over_h1_isi,
        )
    } else {
        let rate = if dur > 1.0 && report.session_meta.integrity_check.official_shots_fired > 0 {
            Some(report.session_meta.integrity_check.official_shots_fired as f64 / dur)
        } else {
            None
        };
        (rate, None, None, None, None, None, None, None, None, None, None, None)
    };

    let il = report.flick_kinetics.initial_landing_classification_pct;
    let has_landing = discrete && report.flick_kinetics.total_flicks_analyzed >= 15;
    let overkill_ms = if report.target_switching.avg_overkill_stop_delay_ms.is_finite()
        && report.target_switching.avg_overkill_stop_delay_ms > 0.0
        && report.overall_summary.kills_total >= 15
    {
        Some(report.target_switching.avg_overkill_stop_delay_ms as f64)
    } else {
        None
    };

    let ta = &report.tracking_analysis;
    let tracking = ta.applicable && matches!(mechanism,
        MechanismProfile::ContinuousTracking | MechanismProfile::BeamSwitching);
    let tracking_tot_pct = if tracking && ta.time_on_target_pct > 0.0 && ta.time_on_target_pct <= 100.0 {
        Some(ta.time_on_target_pct as f64)
    } else {
        None
    };
    let core_share_pct = if tracking && ta.observed_ms.is_finite()
        && ta.observed_ms >= config.tracking_min_observed_ms
        && (0.0..=100.0).contains(&ta.core_tracking_pct)
        && (0.0..=100.0).contains(&ta.edge_tracking_pct)
        && (ta.core_tracking_pct + ta.edge_tracking_pct) >= 15.0
    {
        Some(100.0 * ta.core_tracking_pct as f64 / (ta.core_tracking_pct + ta.edge_tracking_pct) as f64)
    } else {
        None
    };
    let velocity_gain_mean = if tracking && ta.velocity_gain_mean.is_finite() && ta.velocity_gain_mean > 0.05 {
        Some(ta.velocity_gain_mean as f64)
    } else {
        None
    };
    let avg_reacquisition_ms = if tracking && ta.avg_reacquisition_ms.is_finite()
        && ta.reacquisition_count >= config.tracking_min_reacq_count
        && ta.avg_reacquisition_ms > 0.0
    {
        Some(ta.avg_reacquisition_ms as f64)
    } else {
        None
    };
    let reversal_latency_ms = if tracking && ta.reversal_reaction_latency_ms_avg.is_finite()
        && ta.reversal_count >= config.tracking_min_reversal_count
        && ta.reversal_reaction_latency_ms_avg > 0.0
    {
        Some(ta.reversal_reaction_latency_ms_avg as f64)
    } else {
        None
    };
    let max_on_target_streak_ms = if tracking && ta.max_on_target_streak_ms.is_finite() && ta.max_on_target_streak_ms > 0.0 {
        Some(ta.max_on_target_streak_ms as f64)
    } else {
        None
    };

    RunFeatures {
        score,
        accuracy_pct,
        active_fire_rate,
        kills_per_min,
        open_minus_rest_pp,
        h2_minus_h1_pp,
        overshoot_pct: (has_landing && (0.0..=100.0).contains(&il.overshoot)).then_some(il.overshoot as f64),
        undershoot_pct: (has_landing && (0.0..=100.0).contains(&il.undershoot)).then_some(il.undershoot as f64),
        micro_corr_median_ms,
        ttfm_median_ms,
        primary_flick_median_ms,
        trigger_delay_median_ms,
        total_ttfs_median_ms,
        path_eff_median,
        overkill_ms,
        tracking_tot_pct,
        core_share_pct,
        velocity_gain_mean,
        avg_reacquisition_ms,
        reversal_latency_ms,
        max_on_target_streak_ms,
        peak_window_hps,
        flick_angle_median_deg,
        h2_over_h1_isi_ratio,
    }
}

impl HistoryBaseline {
    pub(crate) fn empty(
        report: &AiCoachSessionReport, mechanism: MechanismProfile, config: &DiagnosisConfig,
    ) -> Self {
        let current = extract_run_features(report, mechanism, config);
        HistoryBaseline {
            min_metric_runs: config.min_baseline_runs.max(2),
            seen_runs: HashSet::new(),
            score_rates: Vec::new(),
            score_accs: Vec::new(),
            comparable_count: 0,
            baseline_ready: false,
            current,
            scores: Vec::new(),
            accuracies: Vec::new(),
            fire_rates: Vec::new(),
            kills_per_min: Vec::new(),
            open_minus_rest_pp: Vec::new(),
            h2_minus_h1_pp: Vec::new(),
            overshoots: Vec::new(),
            undershoots: Vec::new(),
            micro_corr_ms: Vec::new(),
            ttfm_ms: Vec::new(),
            primary_flick_ms: Vec::new(),
            trigger_delay_ms: Vec::new(),
            total_ttfs_ms: Vec::new(),
            path_effs: Vec::new(),
            overkill_ms: Vec::new(),
            tracking_tots: Vec::new(),
            core_shares: Vec::new(),
            velocity_gains: Vec::new(),
            reacquisition_ms: Vec::new(),
            reversal_latencies_ms: Vec::new(),
            max_streaks_ms: Vec::new(),
            peak_window_hps: Vec::new(),
            flick_angle_medians: Vec::new(),
        }
    }

    /// Identical disk/UI and offline path. Count only distinct, eligible reports.
    pub(crate) fn consider(&mut self, report: &AiCoachSessionReport, cand: &AiCoachSessionReport,
        mechanism: MechanismProfile, config: &DiagnosisConfig) {
        let hm = &cand.session_meta;
        let Some(epoch) = earlier_epoch(&report.session_meta.timestamp_utc, &hm.timestamp_utc) else {
            return;
        };
        if !is_comparable(report, cand, mechanism, config)
            || !self.seen_runs.insert((epoch, hm.integrity_check.official_score.to_bits(), hm.duration_sec.to_bits()))
        {
            return;
        }
        self.comparable_count += 1;
        self.baseline_ready = self.comparable_count >= self.min_metric_runs;
        if let Some((accuracy, rate)) = whole_run_accuracy_rate(cand) {
            self.score_accs.push(accuracy);
            self.score_rates.push(rate);
        }
        let f = extract_run_features(cand, mechanism, config);
        if f.score.is_finite() {
            self.scores.push(f.score);
        }
        if f.accuracy_pct.is_finite() {
            self.accuracies.push(f.accuracy_pct);
        }
        if let Some(v) = f.active_fire_rate.filter(|v| v.is_finite()) {
            self.fire_rates.push(v);
        }
        if let Some(v) = f.kills_per_min.filter(|v| v.is_finite()) {
            self.kills_per_min.push(v);
        }
        if let Some(v) = f.open_minus_rest_pp.filter(|v| v.is_finite()) {
            self.open_minus_rest_pp.push(v);
        }
        if let Some(v) = f.h2_minus_h1_pp.filter(|v| v.is_finite()) {
            self.h2_minus_h1_pp.push(v);
        }
        if let Some(v) = f.overshoot_pct.filter(|v| v.is_finite()) {
            self.overshoots.push(v);
        }
        if let Some(v) = f.undershoot_pct.filter(|v| v.is_finite()) {
            self.undershoots.push(v);
        }
        if let Some(v) = f.micro_corr_median_ms.filter(|v| v.is_finite()) {
            self.micro_corr_ms.push(v);
        }
        if let Some(v) = f.ttfm_median_ms.filter(|v| v.is_finite()) {
            self.ttfm_ms.push(v);
        }
        if let Some(v) = f.primary_flick_median_ms.filter(|v| v.is_finite()) {
            self.primary_flick_ms.push(v);
        }
        if let Some(v) = f.trigger_delay_median_ms.filter(|v| v.is_finite()) {
            self.trigger_delay_ms.push(v);
        }
        if let Some(v) = f.total_ttfs_median_ms.filter(|v| v.is_finite()) {
            self.total_ttfs_ms.push(v);
        }
        if let Some(v) = f.path_eff_median.filter(|v| v.is_finite()) {
            self.path_effs.push(v);
        }
        if let Some(v) = f.overkill_ms.filter(|v| v.is_finite()) {
            self.overkill_ms.push(v);
        }
        if let Some(v) = f.tracking_tot_pct.filter(|v| v.is_finite()) {
            self.tracking_tots.push(v);
        }
        if let Some(v) = f.core_share_pct.filter(|v| v.is_finite()) {
            self.core_shares.push(v);
        }
        if let Some(v) = f.velocity_gain_mean.filter(|v| v.is_finite()) {
            self.velocity_gains.push(v);
        }
        if let Some(v) = f.avg_reacquisition_ms.filter(|v| v.is_finite()) {
            self.reacquisition_ms.push(v);
        }
        if let Some(v) = f.reversal_latency_ms.filter(|v| v.is_finite()) {
            self.reversal_latencies_ms.push(v);
        }
        if let Some(v) = f.max_on_target_streak_ms.filter(|v| v.is_finite()) {
            self.max_streaks_ms.push(v);
        }
        if let Some(v) = f.peak_window_hps.filter(|v| v.is_finite()) {
            self.peak_window_hps.push(v);
        }
        if let Some(v) = f.flick_angle_median_deg.filter(|v| v.is_finite()) {
            self.flick_angle_medians.push(v);
        }
    }
}

pub fn build_history_baseline(
    report: &AiCoachSessionReport,
    history_reports: &[&AiCoachSessionReport],
    mechanism: MechanismProfile,
    config: &DiagnosisConfig,
) -> HistoryBaseline {
    let mut baseline = HistoryBaseline::empty(report, mechanism, config);
    for &cand in history_reports {
        baseline.consider(report, cand, mechanism, config);
    }
    baseline
}
