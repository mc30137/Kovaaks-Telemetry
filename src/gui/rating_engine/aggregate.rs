use super::{anchors::Scene, confidence, AbilityEstimate, EstimateStatus};
use std::collections::BTreeMap;

pub(super) fn decay(age: i64, half_life: f64) -> f64 {
    (-(age as f64) / half_life).exp2()
}

fn effective(weights: impl Iterator<Item = f64>) -> f64 {
    let (sum, sq) = weights.fold((0., 0.), |(s, q), w| (s + w, q + w * w));
    if sq > 0. {
        sum * sum / sq
    } else {
        0.
    }
}

fn weighted_median(values: &mut [(f64, f64)], sum: f64) -> f64 {
    values.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    // The total and the sorted prefix accumulate positive weights in different
    // orders. Allow their rounding error at the half-mass boundary.
    let half = sum / 2.;
    let tolerance = f64::EPSILON * values.len() as f64 * sum;
    let mut cumulative = 0.;
    for (i, &(z, q)) in values.iter().enumerate() {
        cumulative += q;
        if (cumulative - half).abs() <= tolerance && i + 1 < values.len() {
            return (z + values[i + 1].0) / 2.;
        }
        if cumulative > half {
            return z;
        }
    }
    values.last().unwrap().0
}

fn combine(mut estimates: Vec<(f64, f64)>) -> f64 {
    estimates.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
    let cap = match estimates.len() {
        1 => 1.,
        2 => 0.5,
        _ => 0.4,
    };
    let mut mass = 1.;
    let mut remaining = estimates.iter().map(|v| v.1).sum::<f64>();
    let mut combined = 0.;
    for (z, weight) in estimates {
        let share = (mass * weight / remaining).min(cap);
        combined += share * z;
        remaining -= weight;
        mass -= share;
    }
    (50. + 15. * combined).clamp(0., 100.)
}

pub(super) struct Point {
    pub score: f64,
    effective_days: f64,
    days: usize,
    speed_guard: bool,
}

// Standardize separate rules against their own histories before merging the
// same map/day. FOV and hash changes cannot manufacture extra independent maps.
pub(super) fn point(
    scenes: &[Scene<'_>],
    end: i64,
    half_life: f64,
    counts: Option<&BTreeMap<i64, usize>>,
) -> Option<Point> {
    type MapDays<'a> = BTreeMap<&'a str, BTreeMap<i64, Vec<(f64, f64)>>>;
    let mut maps = MapDays::new();
    let mut speed_guard = false;
    for scene in scenes {
        let copies = |d: &i64| counts.map_or(1, |c| c.get(d).copied().unwrap_or(0));
        let history: Vec<_> = scene.history.iter()
            .flat_map(|(d, runs)| std::iter::repeat_n(runs.as_slice(), copies(d)))
            .collect();
        if history.is_empty() {
            return None;
        }
        let anchor = scene.fit(&history);
        let days = maps.entry(scene.name).or_default();
        for (day, runs) in &scene.current {
            let block = days.entry(*day).or_default();
            for s in runs {
                let (z, guard) = anchor.standardize(s);
                speed_guard |= guard;
                block.push((z, s.quality * anchor.coverage));
            }
        }
    }
    let mut all_days = BTreeMap::<i64, f64>::new();
    let mut estimates = Vec::new();
    for days in maps.values_mut() {
        let blocks: Vec<_> = days
            .iter_mut()
            .map(|(&d, values)| {
                let q = values.iter().map(|v| v.1).sum::<f64>();
                let weight = (q / 2.).min(1.) * decay(end - d, half_life);
                *all_days.entry(d).or_default() += weight;
                (d, weighted_median(values, q), weight)
            })
            .collect();
        let sample: Vec<_> = blocks.iter()
            .flat_map(|&(d, z, w)| {
                let n = counts.map_or(1, |c| c.get(&d).copied().unwrap_or(0));
                std::iter::repeat_n((z, w), n)
            }).collect();
        // A bootstrap draw with no evidence for a map cannot estimate the
        // same target. Do not silently drop it or invent a neutral score.
        if sample.is_empty() {
            return None;
        }
        let n = effective(sample.iter().map(|v| v.1));
        let weight = sample.iter().map(|v| v.1).sum::<f64>();
        if n > 0. {
            let mean = sample.iter().map(|v| v.0 * v.1).sum::<f64>() / weight;
            estimates.push((mean * n / (n + 4.), n.sqrt().min(3.)));
        }
    }
    Some(Point {
        score: combine(estimates),
        effective_days: effective(all_days.values().copied()),
        days: all_days.len(),
        speed_guard,
    })
}

pub(super) fn estimate(
    a: &mut AbilityEstimate,
    scenes: &[Scene<'_>],
    end: i64,
    half_life: f64,
    cancelled: &impl Fn() -> bool,
) -> Option<()> {
    let p = point(scenes, end, half_life, None)?;
    a.speed_guard = p.speed_guard;
    a.effective_days = p.effective_days;
    a.distinct_scenarios = scenes
        .iter()
        .map(|s| s.name)
        .collect::<std::collections::BTreeSet<_>>()
        .len();
    for scene in scenes {
        let runs = scene.current.iter().map(|(_, v)| v.len()).sum::<usize>();
        a.distinct_runs += runs;
        a.coverage += runs as f64 * a.axis.coverage(scene.mask);
    }
    a.coverage /= a.distinct_runs as f64;
    let single =
        a.distinct_scenarios == 1 && a.distinct_runs >= 5 && p.days >= 3 && a.effective_days > 0.;
    let preliminary =
        a.distinct_scenarios >= 2 && a.distinct_runs >= 10 && p.days >= 5 && a.effective_days >= 4.;
    if !single && !preliminary {
        return Some(());
    }
    if a.effective_days >= 5. {
        a.ci95 = confidence::interval(scenes, end, half_life, cancelled)?;
        if a.ci95.is_none() {
            a.status = EstimateStatus::Unstable;
            return Some(());
        }
    }
    let width = a.ci95.map(|(lo, hi)| hi - lo);
    if width.is_some_and(|w| w > 30.) {
        a.status = EstimateStatus::Unstable;
        return Some(());
    }
    a.score = Some(p.score);
    a.status = if single {
        EstimateStatus::Scene
    } else if a.distinct_scenarios >= 3
        && a.distinct_runs >= 20
        && p.days >= 8
        && a.effective_days >= 6.
        && width.is_some_and(|w| w <= 20.)
    {
        EstimateStatus::Stable
    } else {
        EstimateStatus::Preliminary
    };
    Some(())
}
