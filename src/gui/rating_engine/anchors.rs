use super::{features::Sample, AbilityAxis, AbilityEstimate, AnchorKey, Days, EstimateStatus};
use crate::diagnosis::stats::{iqr, mad, median};

#[derive(Clone, Copy, Debug)]
pub(super) struct Scale {
    center: f64,
    signed_scale: f64,
}

impl Scale {
    pub fn fit(values: &[f64], floor: f64) -> Option<Self> {
        let spread = (1.4826 * mad(values)?)
            .max(iqr(values)? / 1.349)
            .max(floor.abs());
        Some(Self {
            center: median(values)?,
            signed_scale: spread.copysign(floor),
        })
    }
    pub fn z(self, x: f64) -> f64 {
        ((x - self.center) / self.signed_scale).clamp(-3., 3.)
    }
}

pub(super) struct Scene<'a> {
    pub name: &'a str,
    pub axis: AbilityAxis,
    pub history: Vec<Vec<Sample>>,
    pub current: Vec<(i64, Vec<Sample>)>,
    pub mask: u16,
}

impl Scene<'_> {
    pub fn fit(&self, history: &[&[Sample]]) -> Anchor {
        let floors = self.axis.spec().1;
        let scales = std::array::from_fn(|i| {
            if self.mask & (1 << i) == 0 {
                return None;
            }
            let values: Vec<_> = history
                .iter()
                .flat_map(|day| day.iter())
                .filter_map(|s| s.values[i])
                .collect();
            Scale::fit(&values, floors[i])
        });
        Anchor {
            scales,
            coverage: self.axis.coverage(self.mask),
        }
    }
}

pub(super) struct Anchor {
    scales: [Option<Scale>; 4],
    pub coverage: f64,
}

impl Anchor {
    pub fn standardize(&self, s: &Sample) -> (f64, bool) {
        let z: [Option<f64>; 4] = std::array::from_fn(|i| Some(self.scales[i]?.z(s.values[i]?)));
        let weights = s.axis.spec().0;
        let score = z
            .iter()
            .zip(weights)
            .filter_map(|(v, w)| v.map(|x| x * w))
            .sum::<f64>()
            / (100. * self.coverage);
        let guarded = match s.axis {
            AbilityAxis::StaticClick | AbilityAxis::DynamicClick => (z[0], z[1]),
            AbilityAxis::DiscreteSwitch => (z[2], z[0]),
            _ => (None, None),
        };
        if matches!(guarded, (Some(acc), Some(speed)) if acc > 0. && speed < -1.5) {
            (score.min(0.), true)
        } else {
            (score, false)
        }
    }
}

fn matches_mask(s: &Sample, mask: u16) -> bool {
    s.mask() & mask == mask
}

fn historical(days: &Days, start: i64, mask: u16) -> Option<Vec<(i64, Vec<Sample>)>> {
    let blocks: Vec<_> = days
        .range(start - 90..start)
        .filter_map(|(&d, runs)| {
            let runs: Vec<_> = runs
                .values()
                .filter(|s| matches_mask(s, mask))
                .take(4)
                .copied()
                .collect();
            (!runs.is_empty()).then_some((d, runs))
        })
        .collect();
    (blocks.len() >= 4 && blocks.iter().map(|(_, runs)| runs.len()).sum::<usize>() >= 12)
        .then_some(blocks)
}

pub(super) fn prepare<'a>(
    key: &'a AnchorKey,
    days: &Days,
    range: Option<(i64, i64)>,
    a: &mut AbilityEstimate,
) -> Option<Scene<'a>> {
    let end = range.map_or_else(|| *days.last_key_value().unwrap().0, |r| r.1);
    if !days
        .keys()
        .any(|&d| range.is_none_or(|(lo, hi)| d >= lo && d <= hi))
    {
        return None;
    }
    a.status = EstimateStatus::Observation;
    let masks: Vec<_> = (1..16).filter(|&mask| a.axis.usable(mask)).collect();
    let start = match range {
        Some((lo, _)) => lo,
        None => days.keys().skip(3).map(|d| d + 1).find(|&start| {
            masks
                .iter()
                .any(|&mask| historical(days, start, mask).is_some())
        })?,
    };
    if start > end {
        return None;
    }
    // One common evidence mask per ruleset. Maximize comparable runs, then coverage.
    // Selection uses presence only, never the observed performance.
    let (mask, history, _) = masks
        .into_iter()
        .filter_map(|mask| {
            let history = historical(days, start, mask)?;
            let n = days
                .range(start..=end)
                .flat_map(|(_, runs)| runs.values())
                .filter(|s| matches_mask(s, mask))
                .count();
            (n > 0).then_some((mask, history, n))
        })
        .max_by(|x, y| {
            x.2.cmp(&y.2)
                .then_with(|| a.axis.coverage(x.0).total_cmp(&a.axis.coverage(y.0)))
        })?;
    let current = days
        .range(start..=end)
        .filter_map(|(&day, runs)| {
            let samples: Vec<_> = runs
                .values()
                .filter(|s| matches_mask(s, mask))
                .copied()
                .collect();
            (!samples.is_empty()).then_some((day, samples))
        })
        .collect();
    let first = history[0].0;
    let last = history.last()?.0;
    a.calibration = Some(
        a.calibration
            .map_or((first, last), |(lo, hi)| (lo.min(first), hi.max(last))),
    );
    Some(Scene {
        name: &key.name,
        axis: a.axis,
        history: history.into_iter().map(|(_, r)| r).collect(),
        current,
        mask,
    })
}
