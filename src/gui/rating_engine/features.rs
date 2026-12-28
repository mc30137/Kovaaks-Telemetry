use super::{eligibility, AbilityAxis, AiCoachSessionReport};
use crate::diagnosis::{gate::resolve_mechanism_profile, MechanismProfile};
use crate::gui::data::{classify_scenario_category, has_tracking_gain, ScenarioCategory};

#[derive(Clone, Copy, Debug)]
pub(super) struct Sample {
    pub axis: AbilityAxis,
    pub values: [Option<f64>; 4],
    pub quality: f64,
}

impl Sample {
    pub fn mask(&self) -> u16 {
        self.values
            .iter()
            .enumerate()
            .fold(0, |m, (i, v)| m | (u16::from(v.is_some()) << i))
    }
}

impl AbilityAxis {
    // Slot order follows extract(). Signed scale floors encode the direction of improvement.
    pub(super) fn spec(self) -> ([f64; 4], [f64; 4]) {
        match self {
            Self::StaticClick => ([35., 25., 25., 15.], [3., 0.05, 3., -15.]),
            Self::DynamicClick => ([35., 30., 20., 15.], [3., 0.05, -15., 3.]),
            Self::PrecisionTracking => ([40., 25., 20., 15.], [3., -0.15, -0.03, -0.05]),
            Self::ReactiveTracking => ([35., 30., 20., 15.], [-15., -15., -3., 3.]),
            Self::DiscreteSwitch => ([35., 25., 25., 15.], [0.05, 0.025, 3., -15.]),
            Self::BeamSwitch => ([40., 30., 20., 10.], [0.05, 3., -15., 0.25]),
        }
    }
    pub(super) fn coverage(self, mask: u16) -> f64 {
        self.spec()
            .0
            .iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .map(|(_, w)| w)
            .sum::<f64>()
            / 100.
    }
    pub(super) fn usable(self, mask: u16) -> bool {
        let required = match self {
            Self::PrecisionTracking => 1,
            Self::DiscreteSwitch => 7, // kills, true cross-target path and accuracy
            _ => 3,
        };
        mask & required == required && mask.count_ones() >= 2 && self.coverage(mask) >= 0.70
    }
}

fn pct(v: f32) -> Option<f64> {
    (0.0..=100.).contains(&v).then_some(v as f64)
}
fn positive(v: f32) -> Option<f64> {
    (v.is_finite() && v > 0.).then_some(v as f64)
}
fn nonnegative(v: f32) -> Option<f64> {
    (v.is_finite() && v >= 0.).then_some(v as f64)
}

pub(super) fn gain_error(t: &crate::types::TrackingAnalysis) -> Option<f64> {
    (has_tracking_gain(t)
        && t.velocity_gain_mean.is_finite()
        && t.velocity_gain_p25_p75
            .is_none_or(|[p, q]| p.is_finite() && q.is_finite() && p <= q))
    .then(|| (t.velocity_gain_mean as f64 - 1.).abs())
}

pub(super) fn extract(r: &AiCoachSessionReport) -> Vec<Sample> {
    use AbilityAxis::*;
    let m = &r.session_meta;
    let c = &m.integrity_check;
    let t = &r.tracking_analysis;
    let f = &r.flick_kinetics;
    let kills = r.overall_summary.kills_total;
    let shots = c.telemetry_shots_fired;
    let hits = c.telemetry_shots_hit;
    let acc = pct(r.overall_summary.accuracy_pct)
        .filter(|a| (*a - 100. * hits as f64 / shots as f64).abs() <= 0.05);
    let kpm = (60. * kills as f64 / m.duration_sec).ln_1p();
    let observed = positive(t.observed_ms)
        .map(|ms| ms / 1000.)
        .filter(|&s| t.applicable && s <= m.duration_sec + 1.);
    let mut out = Vec::with_capacity(2);
    let mut add = |axis: AbilityAxis, values: [Option<f64>; 4], ratio: f64| {
        let sample = Sample {
            axis,
            values,
            quality: ratio.min(1.).sqrt(),
        };
        if axis.usable(sample.mask()) && values.iter().flatten().all(|v| v.is_finite()) {
            out.push(sample);
        }
    };
    let mechanism = resolve_mechanism_profile(r, None);
    // No event count for stop delay in this schema. Positive means at least one
    // measured delay. Never interpret the empty accumulator's zero as a perfect stop.
    let stop = positive(r.target_switching.avg_overkill_stop_delay_ms);
    match mechanism {
        MechanismProfile::ContinuousTracking => {
            if let Some(sec) = observed.filter(|&s| s >= 15.) {
                let cross = positive(t.cross_track_observed_sec)
                    .filter(|&s| s <= sec + 1.)
                    .and_then(|_| nonnegative(t.cross_track_rmse_r));
                add(
                    PrecisionTracking,
                    [
                        pct(t.time_on_target_pct),
                        nonnegative(t.steady_state_rmse_deg),
                        gain_error(t),
                        cross,
                    ],
                    sec / 45.,
                );
            }
            if observed.is_some()
                && t.reactive_count >= 8
                && t.reactive_count <= t.reversal_count
                && t.reacquisition_count >= 5
                && t.directional_reacquisition_count <= t.reacquisition_count
                && t.recovery_overshoot_count <= t.directional_reacquisition_count
            {
                let overshoot = (t.directional_reacquisition_count > 0).then(|| {
                    100. * t.recovery_overshoot_count as f64
                        / t.directional_reacquisition_count as f64
                });
                add(
                    ReactiveTracking,
                    [
                        positive(t.reversal_reaction_latency_ms_avg).filter(|v| *v >= 75.),
                        positive(t.avg_reacquisition_ms).filter(|v| (8.0..=2500.).contains(v)),
                        overshoot,
                        pct(t.time_on_target_pct),
                    ],
                    t.reactive_count as f64 / 20.,
                );
            }
        }
        MechanismProfile::BeamSwitching => {
            let confirmed = classify_scenario_category(
                &m.scenario_name,
                t.applicable,
                true,
                kills,
                shots,
                r.overall_summary.avg_ttk_ms,
            ) == ScenarioCategory::TargetSwitching;
            let span = c.analyzed_frame_span_sec.or(observed);
            if confirmed
                && kills >= 2
                && !crate::gui::data::is_legacy_beam_false_kill_sample(
                    shots,
                    kills,
                    r.overall_summary.avg_ttk_ms,
                )
                && m.duration_sec >= 15.
                && span.is_some_and(|s| s.is_finite() && s >= 15.)
            {
                let jerk = r.smoothness_and_mechanics.log_dimensionless_jerk_avg;
                // Kills prove repeated target completions, not the exact switch count.
                // Bound the proxy at half the nominal evidence while counts are absent.
                add(
                    BeamSwitch,
                    [
                        Some(kpm),
                        acc,
                        stop,
                        (jerk.is_finite() && jerk != 0.).then_some(jerk as f64),
                    ],
                    ((kills - 1) as f64 / 30.).min(0.5),
                );
            }
        }
        MechanismProfile::OfficialScoreOnly => {}
        _ => {
            // The analyzer falls back to *all* actions if none reach 0.5 degrees.
            // Do not credit synthetic landing_ratio=1 on tiny motions.
            let n = f.total_flicks_analyzed;
            if n < 20
                || n > shots
                || !f.avg_flick_angle_deg.is_finite()
                || f.avg_flick_angle_deg < 0.5
                || (!r.shot_events.is_empty()
                    && r.shot_events
                        .iter()
                        .filter(|s| s.flick_angle_deg.is_finite() && s.flick_angle_deg >= 0.5)
                        .count()
                        < 20)
            {
                return out;
            }
            if mechanism == MechanismProfile::TargetSwitching {
                let path =
                    positive(r.target_switching.avg_path_efficiency_ratio).filter(|&v| v <= 1.);
                // A positive cross-target path certifies at least one switch.
                add(
                    DiscreteSwitch,
                    [Some(kpm), path, acc, stop.filter(|_| kills > 0)],
                    1. / 30.,
                );
            } else if shots >= 40 {
                let p = f.initial_landing_classification_pct;
                let landing = pct(p.on_target_initial).filter(|_| {
                    pct(p.overshoot).is_some()
                        && pct(p.undershoot).is_some()
                        && (p.on_target_initial + p.overshoot + p.undershoot - 100.).abs() < 0.1
                });
                let funnel = r.reaction_time_funnel_ms;
                let ttfs = positive(funnel.total_ttfs_avg);
                let rate = Some((hits as f64 / m.duration_sec).ln_1p());
                if mechanism == MechanismProfile::StaticClick {
                    let micro = ttfs.and_then(|total| {
                        nonnegative(funnel.micro_correction_avg).filter(|v| *v <= total)
                    });
                    add(StaticClick, [acc, rate, landing, micro], n as f64 / 100.);
                } else if eligibility::dynamic(&m.scenario_name) {
                    add(DynamicClick, [acc, rate, ttfs, landing], n as f64 / 100.);
                }
            }
        }
    }
    out
}
