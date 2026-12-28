use super::{aggregate::point, anchors::Scene};
use crate::diagnosis::stats::quantile;
use std::collections::BTreeMap;

// Fixed xorshift64* stream in deterministic map/day order. No system clock or UI state.
pub(super) struct Sampler(u64);
impl Sampler {
    pub fn index(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let bits = self.0.wrapping_mul(2685821657736338717);
        ((bits as u128 * n as u128) >> 64) as usize
    }
}

/// Resample dates, not per-map blocks. A single sampled date has the same
/// multiplicity across all maps/rulesets, including dates used for calibration.
/// Stratify by the original date role (historical/current/both), preserving
/// overall availability of each role without treating synchronized maps as
/// independent observations.
pub(super) fn interval(
    scenes: &[Scene<'_>],
    end: i64,
    half_life: f64,
    cancelled: &impl Fn() -> bool,
) -> Option<Option<(f64, f64)>> {
    let mut roles = BTreeMap::<i64, u8>::new();
    for scene in scenes {
        for (d, _) in &scene.history {
            *roles.entry(*d).or_default() |= 1;
        }
        for (d, _) in &scene.current {
            *roles.entry(*d).or_default() |= 2;
        }
    }
    let mut strata = [Vec::new(), Vec::new(), Vec::new()];
    for (day, role) in roles {
        strata[usize::from(role - 1)].push(day);
    }
    let mut sampler = Sampler(0x5261_7469_6e67_0002);
    let mut scores = Vec::with_capacity(1000);
    // A missing map/calibration in a resample is not a new observation of
    // that map. Redraw to retain the target; if sparse coverage makes this
    // impractical, abstain instead of reporting a conditional handful of fits.
    for _ in 0..4000 {
        if cancelled() {
            return None;
        }
        let mut counts = BTreeMap::new();
        for days in &strata {
            for _ in days {
                *counts.entry(days[sampler.index(days.len())]).or_default() += 1;
            }
        }
        if let Some(p) = point(scenes, end, half_life, Some(&counts)) {
            scores.push(p.score);
        }
        if scores.len() == 1000 {
            return Some(quantile(&scores, 0.025).zip(quantile(&scores, 0.975)));
        }
    }
    Some(None)
}
