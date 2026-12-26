//! Aligned short-window gains for the selected run. No cumulative or sector comparisons.
use super::{AtomicBool, Ordering, Pace, ScoreTrace, MIN_PRIOR};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocalPaceReason {
    CurrentUncovered,
    InsufficientHistory,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct LocalPacePoint {
    pub sec: usize,
    pub win_start: usize,
    pub win_end: usize,
    pub current: Option<f64>,
    pub mean: Option<f64>,
    pub margin: f64,
    pub prior_n: usize,
    pub pace: Option<Pace>,
    pub insufficient: Option<LocalPaceReason>,
}

fn median(values: &mut [f64]) -> f64 {
    let n = values.len();
    let (lower, mid, _) = values.select_nth_unstable_by(n / 2, f64::total_cmp);
    if n % 2 == 1 {
        *mid
    } else {
        (lower.iter().copied().fold(f64::NEG_INFINITY, f64::max) + *mid) * 0.5
    }
}

fn baseline(samples: &mut [f64], unit_floor: f64) -> (f64, f64) {
    let n = samples.len() as f64;
    let mean = samples.iter().sum::<f64>() / n;
    let mean_abs = samples.iter().map(|v| v.abs()).sum::<f64>() / n;
    let center = median(samples);
    let mut sum_sq = 0.;
    for v in samples.iter_mut() {
        sum_sq += (*v - mean).powi(2);
        *v = (*v - center).abs();
    }
    let mad = median(samples);
    let sigma = if mad == 0. {
        (sum_sq / (n - 1.)).sqrt()
    } else {
        1.4826 * mad
    };
    (mean, (0.5 * sigma).max(0.05 * mean_abs).max(unit_floor))
}

// 仅在本局已对账且恰有一个缺失端点时，向内收缩一秒。
// 仍需真实端点、至少三秒；历史参照只使用同一实际区间，不因结果或样本数择窗。
fn observed_window(cur: &ScoreTrace, a: usize, b: usize) -> (usize, usize) {
    if cur.covers(a, b) || !cur.reconciled_ticks() || b - a < 4 {
        return (a, b);
    }
    let left_missing = a > 0 && !cur.covered[a - 1];
    let right_missing = !cur.covered[b - 1];
    let candidate = match (left_missing, right_missing) {
        (true, false) if (a == 1 || cur.covered[a - 2]) && cur.covered[a] => (a + 1, b),
        (false, true) if b < cur.seconds() && cur.covered[b - 2] && cur.covered[b] => {
            (a, b - 1)
        }
        _ => return (a, b),
    };
    if cur.covers(candidate.0, candidate.1) {
        candidate
    } else {
        (a, b)
    }
}

pub(super) fn compute(
    runs: &[(u64, ScoreTrace)],
    cancel: &AtomicBool,
) -> Option<Vec<LocalPacePoint>> {
    let ((_, cur), prior) = runs.split_last()?;
    let d = cur.seconds();
    let mut points = Vec::with_capacity(d);
    let mut samples = Vec::with_capacity(prior.len());
    for sec in 0..d {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let (a, b) = observed_window(cur, sec.saturating_sub(2), (sec + 3).min(d));
        samples.clear();
        let (mut integer, mut saw_unit) = (true, false);
        for (_, r) in prior {
            if r.seconds() >= b && r.covers(a, b) {
                samples.push(r.delta(a, b));
                integer &= r.integer_points;
                saw_unit |= r.saw_unit;
            }
        }
        let prior_n = samples.len();
        let current = cur.covers(a, b).then(|| cur.delta(a, b));
        let mut point = LocalPacePoint {
            sec,
            win_start: a,
            win_end: b,
            current,
            mean: None,
            margin: 0.,
            prior_n,
            pace: None,
            insufficient: None,
        };
        if prior_n >= MIN_PRIOR {
            let floor = if integer && saw_unit { 0.5 } else { 0.005 };
            let (mean, margin) = baseline(&mut samples, floor);
            point.mean = Some(mean);
            point.margin = margin;
            point.pace = current.map(|v| {
                if v > mean + margin + 1e-9 {
                    Pace::Above
                } else if v < mean - margin - 1e-9 {
                    Pace::Below
                } else {
                    Pace::Near
                }
            });
        }
        point.insufficient = if current.is_none() {
            Some(LocalPaceReason::CurrentUncovered)
        } else if prior_n < MIN_PRIOR {
            Some(LocalPaceReason::InsufficientHistory)
        } else {
            None
        };
        points.push(point);
    }
    smooth(&mut points);
    Some(points)
}

pub(super) fn smooth(points: &mut [LocalPacePoint]) {
    // Only damp a marginal isolated deviation back to neutral. Neighbours must
    // never promote an at-average (or opposite-direction) window to a result
    // unsupported by its own aligned score. Always use the original neighbours.
    let mut left = None;
    for i in 0..points.len().saturating_sub(1) {
        let p = points[i];
        if left == Some(Pace::Near) && points[i + 1].pace == Some(Pace::Near) {
            if let (Some(Pace::Above | Pace::Below), Some(v), Some(mean)) =
                (p.pace, p.current, p.mean)
            {
                if (v - mean).abs() <= 1.35 * p.margin {
                    points[i].pace = Some(Pace::Near);
                }
            }
        }
        left = p.pace;
    }
}
