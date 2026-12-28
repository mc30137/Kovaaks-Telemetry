//! Personal, local-only estimates. This layer consumes reports and has no export DTO.
mod aggregate;
mod anchors;
mod confidence;
mod eligibility;
mod features;
pub(crate) use eligibility::complete;
#[cfg(test)]
mod tests;

use crate::types::AiCoachSessionReport;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const MODEL_VERSION: u16 = 2;
pub(crate) const ANCHOR_VERSION: u16 = 1;
pub(crate) const HALF_LIFE_DAYS: f64 = 28.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum AbilityAxis {
    StaticClick,
    DynamicClick,
    PrecisionTracking,
    ReactiveTracking,
    DiscreteSwitch,
    BeamSwitch,
}

impl AbilityAxis {
    const ALL: [Self; 6] = [
        Self::StaticClick,
        Self::DynamicClick,
        Self::PrecisionTracking,
        Self::ReactiveTracking,
        Self::DiscreteSwitch,
        Self::BeamSwitch,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EstimateStatus {
    NoData,
    Observation,
    Scene,
    Preliminary,
    Stable,
    Unstable,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AbilityEstimate {
    pub axis: AbilityAxis,
    pub score: Option<f64>,
    pub ci95: Option<(f64, f64)>,
    pub effective_days: f64,
    pub distinct_runs: usize,
    pub distinct_scenarios: usize,
    pub coverage: f64,
    pub status: EstimateStatus,
    pub speed_guard: bool,
    pub calibration: Option<(i64, i64)>,
}

impl AbilityEstimate {
    fn empty(axis: AbilityAxis) -> Self {
        Self {
            axis,
            score: None,
            ci95: None,
            effective_days: 0.,
            distinct_runs: 0,
            distinct_scenarios: 0,
            coverage: 0.,
            status: EstimateStatus::NoData,
            speed_guard: false,
            calibration: None,
        }
    }
    pub(crate) fn qualifies(&self) -> bool {
        matches!(
            self.status,
            EstimateStatus::Preliminary | EstimateStatus::Stable
        ) && self.score.is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RatingViewModel {
    pub axes: [AbilityEstimate; 6],
    pub overall_score: Option<f64>,
    pub model_version: u16,
}

impl RatingViewModel {
    fn from_axes(axes: [AbilityEstimate; 6]) -> Self {
        let overall_score = axes
            .iter()
            .all(AbilityEstimate::qualifies)
            .then(|| axes.iter().filter_map(|a| a.score).sum::<f64>() / 6.);
        Self {
            axes,
            overall_score,
            model_version: MODEL_VERSION,
        }
    }
    pub(crate) fn single(report: &AiCoachSessionReport) -> Self {
        let mut axes = AbilityAxis::ALL.map(AbilityEstimate::empty);
        if eligibility::complete(report) {
            for sample in features::extract(report) {
                let a = &mut axes[sample.axis as usize];
                a.status = EstimateStatus::Observation;
                a.distinct_runs = 1;
                a.distinct_scenarios = 1;
                a.coverage = sample.axis.coverage(sample.mask());
            }
        }
        Self::from_axes(axes)
    }
}

// Each axis fixes a single mechanism. Split rule changes even within the same scenario.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct AnchorKey {
    axis: AbilityAxis,
    name: String,
    hash: String,
    duration_class: i64,
    budget: u64,
    fov: u32,
    rules_version: u16,
}

// Cap the earliest four qualifying runs by event time, independently of file scan order.
type Days = BTreeMap<i64, BTreeMap<u64, features::Sample>>;

#[derive(Default)]
pub(crate) struct History {
    seen: BTreeSet<(u64, String)>,
    groups: BTreeMap<AnchorKey, Days>,
}

impl History {
    pub(crate) fn push(&mut self, report: &AiCoachSessionReport) {
        use crate::gui::data::{format_epoch_ms_date_local, parse_timestamp_utc_to_epoch_ms};
        let m = &report.session_meta;
        if !eligibility::complete(report)
            || m.scenario_hash.trim().is_empty()
            || m.scenario_name.trim().is_empty()
            || !m.fov_horizontal.is_finite()
            || !m.scenario_budget_sec.is_finite()
            || m.scenario_budget_sec < 0.
        {
            return;
        }
        let Some(time) = parse_timestamp_utc_to_epoch_ms(&m.timestamp_utc).filter(|&t| t > 0)
        else {
            return;
        };
        let Some(day) = crate::gui::pages::parse_ymd_days(&format_epoch_ms_date_local(time)) else {
            return;
        };
        if !self.seen.insert((time, m.scenario_hash.trim().to_owned())) {
            return;
        }
        for sample in features::extract(report) {
            let key = AnchorKey {
                axis: sample.axis,
                name: m.scenario_name.trim().to_owned(),
                hash: m.scenario_hash.trim().to_owned(),
                duration_class: (m.duration_sec / 5.).round() as i64,
                budget: m.scenario_budget_sec.to_bits(),
                fov: m.fov_horizontal.to_bits(),
                rules_version: ANCHOR_VERSION,
            };
            self.groups
                .entry(key)
                .or_default()
                .entry(day)
                .or_default()
                .insert(time, sample);
        }
    }

    /// None selects All Time, with the first qualifying block frozen separately per scene.
    pub(crate) fn evaluate(
        &self,
        range: Option<(i64, i64)>,
        half_life: f64,
        cancelled: impl Fn() -> bool,
    ) -> Option<RatingViewModel> {
        if !half_life.is_finite() || half_life <= 0. {
            return None;
        }
        let end = range.map(|r| r.1).or_else(|| {
            self.groups
                .values()
                .filter_map(|days| days.keys().next_back().copied())
                .max()
        });
        let mut axes = AbilityAxis::ALL.map(AbilityEstimate::empty);
        if let Some(end) = end {
            for a in &mut axes {
                if cancelled() {
                    return None;
                }
                let mut scenes = Vec::new();
                let axis = a.axis;
                for (key, days) in self.groups.iter().filter(|(k, _)| k.axis == axis) {
                    if let Some(scene) = anchors::prepare(key, days, range, a) {
                        scenes.push(scene);
                    }
                }
                if !scenes.is_empty() {
                    aggregate::estimate(a, &scenes, end, half_life, &cancelled)?;
                }
            }
        }
        Some(RatingViewModel::from_axes(axes))
    }
}
