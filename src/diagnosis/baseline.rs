//! 个人历史同期可比基线构建器（严格同场景、同哈希、同配置、通过门槛、排除当前局）。

use crate::gui::data::{is_beam_tick_session, normalize_scenario_key};
use crate::types::AiCoachSessionReport;

use super::gate::{
    evaluate_quality_gate, is_discrete_click_mechanism, resolve_mechanism_profile,
};
use super::schema::{DiagnosisConfig, GateStatus, HistoryComparisonSummary, MechanismProfile};
use super::stats::{active_fire_rate_from_times, iqr, median, percentile_rank};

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
}

/// 个人历史同期可比基线集合
#[derive(Debug, Clone)]
pub struct HistoryBaseline {
    pub comparable_count: usize,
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
}

impl HistoryBaseline {
    /// 生成面向 UI 与报告顶部的轻量历史对比摘要
    pub fn to_summary(&self) -> HistoryComparisonSummary {
        let score_median = median(&self.scores);
        let score_iqr = iqr(&self.scores);
        let score_delta_pct = score_median
            .filter(|m| *m > 1e-6 && self.current.score.is_finite())
            .map(|m| (self.current.score - m) / m * 100.0);
        let score_percentile_rank = if self.baseline_ready {
            percentile_rank(self.current.score, &self.scores)
        } else {
            None
        };
        let accuracy_delta_pp = median(&self.accuracies).map(|m| self.current.accuracy_pct - m);
        let fire_rate_delta_pct = match (self.current.active_fire_rate, median(&self.fire_rates)) {
            (Some(c), Some(m)) if m > 1e-6 => Some((c - m) / m * 100.0),
            _ => None,
        };
        let tracking_tot_delta_pp =
            match (self.current.tracking_tot_pct, median(&self.tracking_tots)) {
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

fn is_same_session(a: &AiCoachSessionReport, b: &AiCoachSessionReport) -> bool {
    if std::ptr::eq(a, b) {
        return true;
    }
    let am = &a.session_meta;
    let bm = &b.session_meta;
    !am.timestamp_utc.is_empty()
        && am.timestamp_utc == bm.timestamp_utc
        && am.scenario_hash == bm.scenario_hash
        && (am.integrity_check.official_score - bm.integrity_check.official_score).abs() < 1e-3
        && (am.duration_sec - bm.duration_sec).abs() < 0.05
}

fn is_comparable(
    current: &AiCoachSessionReport,
    candidate: &AiCoachSessionReport,
    mechanism: MechanismProfile,
    config: &DiagnosisConfig,
) -> bool {
    if is_same_session(current, candidate) {
        return false;
    }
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
    if let (Some(sc), Some(sh)) = (cm.sensitivity.as_ref(), hm.sensitivity.as_ref()) {
        if sc.cm_per_360 > 0.0
            && sh.cm_per_360 > 0.0
            && (sc.cm_per_360 - sh.cm_per_360).abs() > config.cm360_tol
        {
            return false;
        }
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
    ) = if discrete {
        let mut shots: Vec<_> = report.shot_events.iter().collect();
        shots.sort_by(|a, b| a.t_ms.total_cmp(&b.t_ms));
        let times: Vec<f64> = shots.iter().map(|s| s.t_ms).collect();
        let rate = active_fire_rate_from_times(&times);

        let open_end_ms = (dur * 0.25).min(config.opening_window_max_sec) * 1000.0;
        let open_shots: Vec<_> = shots.iter().filter(|s| s.t_ms <= open_end_ms).collect();
        let rest_shots: Vec<_> = shots.iter().filter(|s| s.t_ms > open_end_ms).collect();
        let open_diff = if report.session_meta.integrity_check.opening_baseline_compensated_fired <= 2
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

        let half_diff = if shots.len() >= config.half_min_shots * 2 {
            let mid = shots.len() / 2;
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
        let micro: Vec<f64> = shots
            .iter()
            .map(|s| s.micro_corr_ms as f64)
            .filter(|v| *v >= 0.0 && v.is_finite())
            .collect();
        let trig: Vec<f64> = shots
            .iter()
            .map(|s| s.trigger_delay_ms as f64)
            .filter(|v| *v >= 0.0 && v.is_finite())
            .collect();
        let total: Vec<f64> = shots
            .iter()
            .map(|s| (s.ttfm_ms + s.primary_flick_ms + s.micro_corr_ms + s.trigger_delay_ms) as f64)
            .filter(|v| *v > 0.0 && v.is_finite())
            .collect();
        let peff: Vec<f64> = shots
            .iter()
            .map(|s| s.path_eff as f64)
            .filter(|v| *v > 0.0 && *v <= 1.0 && v.is_finite())
            .collect();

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
        )
    } else {
        let rate = if dur > 1.0 && report.session_meta.integrity_check.official_shots_fired > 0 {
            Some(report.session_meta.integrity_check.official_shots_fired as f64 / dur)
        } else {
            None
        };
        (rate, None, None, None, None, None, None, None, None)
    };

    let il = report.flick_kinetics.initial_landing_classification_pct;
    let has_landing = discrete && report.flick_kinetics.total_flicks_analyzed >= 15;
    let overkill_ms = if report.target_switching.avg_overkill_stop_delay_ms > 0.0
        && report.overall_summary.kills_total >= 15
    {
        Some(report.target_switching.avg_overkill_stop_delay_ms as f64)
    } else {
        None
    };

    let ta = &report.tracking_analysis;
    let tracking_tot_pct = if ta.applicable && ta.time_on_target_pct > 0.0 {
        Some(ta.time_on_target_pct as f64)
    } else {
        None
    };
    let core_share_pct = if ta.applicable
        && ta.observed_ms >= config.tracking_min_observed_ms
        && (ta.core_tracking_pct + ta.edge_tracking_pct) >= 15.0
    {
        Some(100.0 * ta.core_tracking_pct as f64 / (ta.core_tracking_pct + ta.edge_tracking_pct) as f64)
    } else {
        None
    };
    let velocity_gain_mean = if ta.applicable && ta.velocity_gain_mean > 0.05 {
        Some(ta.velocity_gain_mean as f64)
    } else {
        None
    };
    let avg_reacquisition_ms = if ta.applicable
        && ta.reacquisition_count >= config.tracking_min_reacq_count
        && ta.avg_reacquisition_ms > 0.0
    {
        Some(ta.avg_reacquisition_ms as f64)
    } else {
        None
    };
    let reversal_latency_ms = if ta.applicable
        && ta.reversal_count >= config.tracking_min_reversal_count
        && ta.reversal_reaction_latency_ms_avg > 0.0
    {
        Some(ta.reversal_reaction_latency_ms_avg as f64)
    } else {
        None
    };
    let max_on_target_streak_ms = if ta.applicable && ta.max_on_target_streak_ms > 0.0 {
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
        overshoot_pct: has_landing.then_some(il.overshoot as f64),
        undershoot_pct: has_landing.then_some(il.undershoot as f64),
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
    }
}

/// 构造本局对应的个人历史同期可比基线
pub fn build_history_baseline(
    report: &AiCoachSessionReport,
    history_reports: &[&AiCoachSessionReport],
    mechanism: MechanismProfile,
    config: &DiagnosisConfig,
) -> HistoryBaseline {
    let current = extract_run_features(report, mechanism, config);
    let mut bl = HistoryBaseline {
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
    };

    for &cand in history_reports {
        if !is_comparable(report, cand, mechanism, config) {
            continue;
        }
        bl.comparable_count += 1;
        let f = extract_run_features(cand, mechanism, config);
        if f.score.is_finite() {
            bl.scores.push(f.score);
        }
        if f.accuracy_pct.is_finite() {
            bl.accuracies.push(f.accuracy_pct);
        }
        if let Some(v) = f.active_fire_rate {
            bl.fire_rates.push(v);
        }
        if let Some(v) = f.kills_per_min {
            bl.kills_per_min.push(v);
        }
        if let Some(v) = f.open_minus_rest_pp {
            bl.open_minus_rest_pp.push(v);
        }
        if let Some(v) = f.h2_minus_h1_pp {
            bl.h2_minus_h1_pp.push(v);
        }
        if let Some(v) = f.overshoot_pct {
            bl.overshoots.push(v);
        }
        if let Some(v) = f.undershoot_pct {
            bl.undershoots.push(v);
        }
        if let Some(v) = f.micro_corr_median_ms {
            bl.micro_corr_ms.push(v);
        }
        if let Some(v) = f.ttfm_median_ms {
            bl.ttfm_ms.push(v);
        }
        if let Some(v) = f.primary_flick_median_ms {
            bl.primary_flick_ms.push(v);
        }
        if let Some(v) = f.trigger_delay_median_ms {
            bl.trigger_delay_ms.push(v);
        }
        if let Some(v) = f.total_ttfs_median_ms {
            bl.total_ttfs_ms.push(v);
        }
        if let Some(v) = f.path_eff_median {
            bl.path_effs.push(v);
        }
        if let Some(v) = f.overkill_ms {
            bl.overkill_ms.push(v);
        }
        if let Some(v) = f.tracking_tot_pct {
            bl.tracking_tots.push(v);
        }
        if let Some(v) = f.core_share_pct {
            bl.core_shares.push(v);
        }
        if let Some(v) = f.velocity_gain_mean {
            bl.velocity_gains.push(v);
        }
        if let Some(v) = f.avg_reacquisition_ms {
            bl.reacquisition_ms.push(v);
        }
        if let Some(v) = f.reversal_latency_ms {
            bl.reversal_latencies_ms.push(v);
        }
        if let Some(v) = f.max_on_target_streak_ms {
            bl.max_streaks_ms.push(v);
        }
    }

    bl.baseline_ready = bl.comparable_count >= config.min_baseline_runs;
    bl
}
