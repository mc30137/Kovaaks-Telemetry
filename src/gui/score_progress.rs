//! Prior-only rolling windows and reproducible, inspectable progress feedback.
//! Input is one verified, strictly ordered scoring cohort ending at the viewed run.
use super::ScoreTrace;

const DAY: u64 = 86_400_000;
const MIN_N: usize = 20;
const MIN_REFERENCE: usize = 10;
const CHECKPOINT: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MetricKind {
    PeakHold,
    Floor,
    Stability,
    RepeatRate,
    Realization,
}

#[derive(Debug, Clone)]
pub(crate) struct Metric {
    pub kind: MetricKind,
    pub before: f64,
    pub after: f64,
    /// Frozen score/speed threshold or denominator, with units defined by the kind.
    pub reference: Option<f64>,
    /// Actual evidence count; zero for metrics with no frozen reference.
    pub reference_count: usize,
    /// Supported improvement in this pair of windows, independent of cadence.
    pub improved: bool,
    /// One new verified trend at a deterministic checkpoint, not every new game.
    pub announce: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GapPattern {
    Occasional,
    Mixed,
    Persistent,
}
#[derive(Debug, Clone)]
pub(crate) struct Bottleneck {
    pub sector: usize,
    pub target: f64,
    pub score: f64,
    pub gap: f64,
    pub pattern: GapPattern,
    pub repeated: usize,
    pub reference_count: usize,
}
#[derive(Debug, Clone, Default)]
pub(crate) struct ProgressReport {
    pub target_n: usize,
    pub recent_count: usize,
    pub per_window: usize,
    pub reference_count: usize,
    /// Earlier mean, recent mean, earlier sample SD and recent sample SD.
    pub stability_guard: Option<(f64, f64, f64, f64)>,
    /// Index a is the frozen positive 95% pace (points/s) for exactly [a,a+5).
    pub peak_pace_by_start: Vec<Option<f64>>,
    pub metrics: Vec<Metric>,
    pub bottleneck: Option<Bottleneck>,
}

type Run = (u64, ScoreTrace);
fn since(runs: &[Run], now: u64, days: u64) -> usize {
    runs.partition_point(|r| r.0 < now.saturating_sub(days * DAY))
}
fn target(prior: &[Run], now: u64) -> usize {
    // round(7 * games_in_28_days / 28); input count is nonnegative.
    ((prior.len() - since(prior, now, 28) + 2) / 4).clamp(MIN_N, 100)
}
pub(super) fn recent_start(runs: &[Run]) -> usize {
    let Some(((now, _), earlier)) = runs.split_last() else {
        return 0;
    };
    let prior = &earlier[..earlier.partition_point(|r| r.0 < *now)];
    since(prior, *now, 56).max(prior.len().saturating_sub(target(prior, *now)))
}

// Linear interpolation between adjacent ranks, including singleton/constant series.
fn q(v: &[f64], p: f64) -> f64 {
    let mut s = v.to_vec();
    s.sort_unstable_by(f64::total_cmp);
    let index = p * (s.len() - 1) as f64;
    let (i, j) = (index.floor() as usize, index.ceil() as usize);
    s[i] + (s[j] - s[i]) * index.fract()
}
fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}
fn mad(v: &[f64]) -> f64 {
    let m = q(v, 0.5);
    q(&v.iter().map(|x| (x - m).abs()).collect::<Vec<_>>(), 0.5)
}
fn sd(v: &[f64]) -> f64 {
    let m = mean(v);
    (v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / (v.len() - 1) as f64).sqrt()
}
fn sect(r: &ScoreTrace, i: usize) -> f64 {
    let n = r.seconds();
    r.delta(i * n / 3, (i + 1) * n / 3)
}
// Each window covers five observed seconds. Permit ONE interior failed window, but
// only count through an actual qualifying endpoint. No gap stitching or padded tails.
fn hold(r: &ScoreTrace, pace_by_start: &[Option<f64>]) -> f64 {
    let mut first_good = None;
    let mut miss = None;
    let mut longest = 0;
    for (a, &threshold) in pace_by_start
        .iter()
        .take(r.seconds().saturating_sub(4))
        .enumerate()
    {
        let Some(threshold) = threshold else {
            // An undefined/nonpositive historical benchmark is missing evidence,
            // not a weak second that can be bridged.
            first_good = None;
            miss = None;
            continue;
        };
        if r.delta(a, a + 5) >= threshold * 5.0 - threshold.abs() * 1e-10 {
            let start = *first_good.get_or_insert(a);
            longest = longest.max(a - start + 5);
        } else if first_good.is_some() {
            if let Some(prev) = miss {
                if prev + 1 == a {
                    first_good = None;
                    miss = None;
                    continue;
                }
                first_good = Some(prev + 1);
            }
            miss = Some(a)
        }
    }
    longest as f64
}

// Pre-period records are deliberately frozen before BOTH comparison windows. A
// future PB, or a new theoretical maximum during either window, cannot change one
// side only. New marks above 100% of a former reference are not clipped.
#[derive(Default)]
struct Anchors {
    pb: Option<f64>,
    pace_by_start: Vec<Option<f64>>,
    theoretical: Option<f64>,
    full: usize,
}
fn anchors(calibration: &[Run]) -> Anchors {
    if calibration.len() < MIN_REFERENCE {
        return Anchors::default();
    }
    let mut best = [f64::NEG_INFINITY; 3];
    let mut slot_peaks = vec![f64::NEG_INFINITY; calibration[0].1.seconds().saturating_sub(4)];
    let mut pb = f64::NEG_INFINITY;
    let mut full = 0;
    for (_, r) in calibration {
        let d = r.seconds();
        pb = pb.max(r.delta(0, d));
        if d < 3 || !r.fully_sampled() {
            continue;
        }
        full += 1;
        for (i, v) in best.iter_mut().enumerate() {
            *v = v.max(sect(r, i));
        }
        // No roll or shift to chase peaks. Each run contributes only the score
        // from the same [a,a+5) to that position's frozen performance threshold.
        for (a, v) in slot_peaks.iter_mut().enumerate() {
            *v = v.max(r.delta(a, a + 5));
        }
    }
    let th = best.iter().sum::<f64>();
    Anchors {
        full,
        pb: (pb > 0.).then_some(pb * 0.95),
        pace_by_start: if full >= MIN_REFERENCE {
            slot_peaks
                .into_iter()
                .map(|v| (v > 0. && v.is_finite()).then_some(0.95 * v / 5.))
                .collect()
        } else {
            Vec::new()
        },
        theoretical: (full >= MIN_REFERENCE && th > 0. && th.is_finite()).then_some(th),
    }
}
fn measurement(k: MetricKind, v: &[f64], reference: Option<f64>) -> Option<f64> {
    if v.is_empty() { return None; }
    Some(match k {
        MetricKind::Floor => q(v, 0.1),
        MetricKind::Stability => mad(v),
        MetricKind::RepeatRate => {
            let threshold = reference.filter(|r| r.is_finite() && *r > 0.)?;
            100. * v.iter().filter(|x| **x >= threshold).count() as f64 / v.len() as f64
        }
        MetricKind::Realization => 100. * q(v, 0.5) / reference.filter(|r| r.is_finite() && *r > 0.)?,
        MetricKind::PeakHold => q(v, 0.5),
    })
}
fn metric(k: MetricKind, x: &[f64], y: &[f64], anchor: Option<(f64, usize)>) -> Option<Metric> {
    if x.len() < 5 || x.len() != y.len() { return None; }
    let reference = anchor.map(|(v, _)| v);
    use MetricKind::*;
    let a = measurement(k, x, reference)?;
    let b = measurement(k, y, reference)?;
    let practical = match k {
        PeakHold => b - a >= 2.0_f64.max(a * 0.1),
        Floor => b - a > 0.005_f64.max(q(x, 0.5).abs() * 0.02).max(mad(x) * 0.5),
        Stability => {
            a > 0.
                && b <= a * 0.8
                && mean(y) >= mean(x) - 0.005_f64.max(mean(x).abs() * 0.01)
                && sd(y) <= 1.05 * sd(x)
        }
        RepeatRate => {
            // Conservative nonoverlap of 95% Wilson score intervals, also require
            // 10 percentage points. It is a noise guard, not a causal significance claim.
            let bound = |p: f64, sign: f64| {
                let p = p / 100.;
                let n = x.len() as f64;
                let z = 1.96_f64;
                (p + z * z / (2. * n) + sign * z * ((p * (1. - p) + z * z / (4. * n)) / n).sqrt())
                    / (1. + z * z / n)
            };
            b - a >= 10. && bound(b, -1.) > bound(a, 1.)
        }
        Realization => b - a > 2.0_f64.max(50. * mad(x) / reference?),
    };
    // A single lucky/bad game (or a short burst within one block) cannot generate
    // an improvement: all five chronological sub-comparisons must agree in sign.
    let replicated = practical
        && (0..5).all(|block| {
            let (l, h) = (block * x.len() / 5, (block + 1) * x.len() / 5);
            let (a, b) = (
                measurement(k, &x[l..h], reference),
                measurement(k, &y[l..h], reference),
            );
            let (Some(a), Some(b)) = (a, b) else { return false; };
            if k == Stability {
                b < a
            } else {
                b > a
            }
        });
    Some(Metric {
        kind: k,
        before: a,
        after: b,
        reference,
        reference_count: anchor.map_or(0, |(_, n)| n),
        improved: replicated,
        announce: false,
    })
}
fn describe(prior: &[Run], now: u64, start: usize) -> ProgressReport {
    let count = prior.len();
    let recent_count = count - start.min(count);
    let n = recent_count.min((count - since(prior, now, 112)) / 2);
    let mut out = ProgressReport {
        target_n: target(prior, now),
        recent_count,
        ..Default::default()
    };
    if n < MIN_N {
        return out;
    }
    let (cal, windows) = prior.split_at(count - 2 * n);
    out.per_window = n;
    out.reference_count = cal.len();
    let totals: Vec<_> = windows
        .iter()
        .map(|(_, r)| r.delta(0, r.seconds()))
        .collect();
    let (old, new) = totals.split_at(n);
    out.stability_guard = Some((mean(old), mean(new), sd(old), sd(new)));
    let ref_ = anchors(cal);
    use MetricKind::*;
    if ref_.pace_by_start.iter().any(Option::is_some) {
        // Partial samples artificially shorten runs, a biased comparison. Other
        // metrics may still use these verified *whole-game totals*.
        if windows.iter().all(|(_, r)| r.fully_sampled()) {
            let h: Vec<_> = windows
                .iter()
                .map(|(_, r)| hold(r, &ref_.pace_by_start))
                .collect();
            if let Some(mut m) = metric(PeakHold, &h[..n], &h[n..], None) {
                m.reference_count = ref_.full;
                out.metrics.push(m);
            }
            out.peak_pace_by_start = ref_.pace_by_start;
        }
    }
    out.metrics.extend(metric(Floor, old, new, None));
    out.metrics.extend(metric(Stability, old, new, None));
    if let Some(pb) = ref_.pb {
        out.metrics
            .extend(metric(RepeatRate, old, new, Some((pb, cal.len()))));
    }
    if let Some(th) = ref_.theoretical {
        out.metrics
            .extend(metric(Realization, old, new, Some((th, ref_.full))));
    }
    out
}
fn bottleneck(recent: &[Run], current: &ScoreTrace) -> Option<Bottleneck> {
    // Hold out five prior games for the repetition check so they cannot alter the
    // P90/median landmarks against which their own deficits are measured.
    let (ref_rows, probe) = recent.split_at(recent.len().checked_sub(5)?);
    if ref_rows.len() < MIN_N || current.seconds() < 3 || !current.fully_sampled() {
        return None;
    }
    let full: Vec<_> = ref_rows
        .iter()
        .map(|r| &r.1)
        .filter(|r| r.fully_sampled())
        .collect();
    if full.len() < MIN_N || probe.iter().any(|(_, r)| !r.fully_sampled()) {
        return None;
    }
    let mut target = [0.; 3];
    let mut middle = [0.; 3];
    for i in 0..3 {
        let v: Vec<_> = full.iter().map(|r| sect(r, i)).collect();
        target[i] = q(&v, 0.90);
        middle[i] = q(&v, 0.50);
    }
    // Merely being below P90 is normal. A focus segment must have an actual
    // deficit, fall below its own median and be uniquely the largest shortfall.
    let weakest = |r: &ScoreTrace| {
        let gaps: [f64; 3] = std::array::from_fn(|i| target[i] - sect(r, i));
        let i = (0..3).max_by(|a, b| gaps[*a].total_cmp(&gaps[*b])).unwrap();
        let guard = 0.005_f64.max(target[i].abs() * 0.02);
        (gaps[i] > guard
            && sect(r, i) < middle[i]
            && (0..3).all(|j| i == j || gaps[i] - gaps[j] > guard))
        .then_some(i)
    };
    let i = weakest(current)?;
    let repetitions = probe.iter().filter(|(_, r)| weakest(r) == Some(i)).count();
    Some(Bottleneck {
        sector: i,
        score: sect(current, i),
        target: target[i],
        gap: target[i] - sect(current, i),
        repeated: repetitions,
        reference_count: full.len(),
        pattern: match repetitions {
            0..=1 => GapPattern::Occasional,
            4..=5 => GapPattern::Persistent,
            _ => GapPattern::Mixed,
        },
    })
}

/// `recent` is the shared `recent_start(runs)` used for the single-run records.
/// `quiet_prior` is a conservative, capped count of immediately preceding
/// comparable runs with no high-value record. The caller suppresses advice if
/// the current game already has an achievement.
pub(super) fn evaluate(runs: &[Run], recent: usize, quiet_prior: usize) -> ProgressReport {
    let Some(((now, current), earlier)) = runs.split_last() else {
        return ProgressReport::default();
    };
    let prior = &earlier[..earlier.partition_point(|r| r.0 < *now)];
    let start = recent.min(prior.len());
    let mut out = describe(prior, *now, start);
    if prior.len().is_multiple_of(CHECKPOINT) && out.metrics.iter().any(|m| m.improved) {
        // Check only once per ten comparable games. Suppress an already-active
        // trend even across the next scheduled check, without writing user state.
        let prev = prior.len().saturating_sub(CHECKPOINT);
        let prev_report = prior.get(prev).map(|r| {
            let end = &prior[..=prev];
            describe(&prior[..prev], r.0, recent_start(end))
        });
        for m in &mut out.metrics {
            m.announce = m.improved
                && !prev_report
                    .as_ref()
                    .is_some_and(|p| p.metrics.iter().any(|o| o.kind == m.kind && o.improved));
        }
    }
    if quiet_prior >= 4 && prior.len().is_multiple_of(8) {
        // N can be just 20. Fetch up to five older games for the disjoint
        // repetition probe, but keep the same 56-day recency limit.
        let r = start.saturating_sub(5).max(since(prior, *now, 56));
        out.bottleneck = bottleneck(&prior[r..], current);
    }
    out
}

/// Plateau prompts must not follow another long-term achievement either. There
/// is at most one trend checkpoint among the four prior games being inspected.
pub(super) fn announced_at_checkpoint(runs: &[Run]) -> bool {
    let count = runs.len().saturating_sub(1);
    count >= 2 * MIN_N
        && count.is_multiple_of(CHECKPOINT)
        && evaluate(runs, recent_start(runs), 0)
            .metrics
            .iter()
            .any(|m| m.announce)
}

#[cfg(test)]
mod tests {
    use super::super::test_trace;
    use super::*;
    #[test]
    fn 缺少可比基准时不生成复现率或兑现率() {
        let sample = [2.0; 20];
        for kind in [MetricKind::RepeatRate, MetricKind::Realization] {
            for reference in [None, Some((0.0, 20)), Some((f64::NAN, 20))] {
                assert!(metric(kind, &sample, &sample, reference).is_none());
            }
        }
        assert!(metric(MetricKind::Floor, &sample, &sample, None).is_some());
    }

    fn history(values: &[f64]) -> Vec<Run> {
        values
            .iter()
            .enumerate()
            .map(|(i, v)| {
                (
                    (1_800_000_000_000 + i as u64 * 60_000),
                    test_trace(&[*v / 16.; 16]),
                )
            })
            .collect()
    }
    fn kind(report: &ProgressReport, k: MetricKind) -> &Metric {
        report.metrics.iter().find(|m| m.kind == k).unwrap()
    }
    #[test]
    fn rolling_window_excludes_viewed_run_and_stale_history() {
        let mut r = history(&vec![12.; 241]);
        assert_eq!(recent_start(&r), 180);
        assert_eq!(evaluate(&r, recent_start(&r), 0).target_n, 60);
        let n = r.len();
        r[n - 1].0 += 57 * DAY;
        assert_eq!(recent_start(&r), n - 1);
        let o = evaluate(&r, recent_start(&r), 0);
        assert!(o.metrics.is_empty());
        assert_eq!(o.target_n, 20);
        assert_eq!(recent_start(&history(&vec![1.; 1001])), 900);
    }
    #[test]
    fn adjacent_equal_windows_and_current_does_not_enter_any_baseline() {
        let mut v = vec![100.; 10];
        v.extend([80.; 20]);
        v.extend([105.; 20]);
        v.push(99999.);
        let r = history(&v);
        let p = evaluate(&r, recent_start(&r), 0);
        assert_eq!(
            (p.recent_count, p.per_window, p.reference_count),
            (20, 20, 10)
        );
        assert_eq!(
            (
                kind(&p, MetricKind::Floor).before,
                kind(&p, MetricKind::Floor).after
            ),
            (80., 105.)
        );
        let rate = kind(&p, MetricKind::RepeatRate);
        assert_eq!(
            (rate.before, rate.after, rate.reference),
            (0., 100., Some(95.))
        );
        let pct = kind(&p, MetricKind::Realization);
        assert!((pct.reference.unwrap() - 100.).abs() < 1e-8 && (pct.after - 105.).abs() < 1e-8);
        assert!(pct.improved && rate.improved);
    }
    #[test]
    fn one_outlier_does_not_produce_progress_and_short_history_degrades() {
        let mut v = vec![100.; 51];
        v[30] = 1.;
        v[43] = 1_000.;
        let r = history(&v);
        let p = evaluate(&r, recent_start(&r), 0);
        assert!(p.metrics.iter().all(|m| !m.improved && !m.announce));
        for n in [1, 20, 40] {
            let r = &r[..n];
            assert!(evaluate(r, recent_start(r), 0).metrics.is_empty());
        }
        let r = &r[..41];
        let early = evaluate(r, recent_start(r), 0);
        assert!(early
            .metrics
            .iter()
            .all(|m| matches!(m.kind, MetricKind::Floor | MetricKind::Stability)));
    }
    #[test]
    fn stable_but_meaningfully_slower_is_not_improved() {
        let mut v = vec![100.; 10];
        v.extend((0..20).map(|i| if i % 2 == 0 { 80. } else { 120. }));
        v.extend([75.; 21]);
        let r = history(&v);
        let out = evaluate(&r, recent_start(&r), 0);
        assert!(!kind(&out, MetricKind::Stability).improved);
        let zero = history(&[0.; 52]);
        let o = evaluate(&zero, recent_start(&zero), 0);
        assert!(o.metrics.iter().all(|m| !matches!(
            m.kind,
            MetricKind::RepeatRate | MetricKind::Realization | MetricKind::PeakHold
        )));
    }
    #[test]
    fn five_second_peak_hold_bridges_one_bad_window_not_long_gaps() {
        // Changes in opposite ends of a five-second sum produce exactly one
        // below-threshold window at start=1, then independent peak stretches.
        let trace = test_trace(&[12., 10., 10., 10., 10., 8., 12., 10., 10., 10.]);
        assert_eq!(hold(&trace, &[Some(10.); 6]), 10.);
        let gapped = test_trace(&[
            10., 10., 10., 10., 10., 0., 0., 0., 0., 0., 10., 10., 10., 10., 10.,
        ]);
        assert_eq!(hold(&gapped, &[Some(10.); 11]), 5.);
        assert_eq!(hold(&test_trace(&[1., 1., 1., 1.]), &[]), 0.);
    }
    #[test]
    fn checkpoint_dedup_is_deterministic() {
        let v: Vec<_> = (0..71).map(|i| 100. + i as f64 * 3.).collect();
        let r = history(&v);
        let prior = &r[..41];
        let p = evaluate(prior, recent_start(prior), 0);
        assert!(kind(&p, MetricKind::Floor).announce);
        assert!(announced_at_checkpoint(prior));
        assert!(!announced_at_checkpoint(&r[..42]));
        for n in [42, 49, 51, 61, 71] {
            let rows = &r[..n];
            let p = evaluate(rows, recent_start(rows), 0);
            let m = kind(&p, MetricKind::Floor);
            assert!(m.improved && !m.announce);
        }
    }
    #[test]
    fn bottleneck_is_real_gap_replicated_and_throttled() {
        let row = |i: usize, weak: bool| {
            (
                1_800_000_000_000 + i as u64 * 1000,
                test_trace(&if weak {
                    [10., 10., 3., 3., 10., 10.]
                } else {
                    [10.; 6]
                }),
            )
        };
        let make = |repeat: bool| {
            (0..=32)
                .map(|i| row(i, i == 32 || (repeat && i >= 27)))
                .collect::<Vec<_>>()
        };
        for (hist, pattern, reps) in [
            (make(false), GapPattern::Occasional, 0),
            (make(true), GapPattern::Persistent, 5),
        ] {
            let r = recent_start(&hist);
            let out = evaluate(&hist, r, 4);
            let g = out.bottleneck.unwrap();
            assert_eq!(
                (g.sector, g.target, g.score, g.gap, g.pattern, g.repeated),
                (1, 20., 6., 14., pattern, reps)
            );
            assert!(evaluate(&hist, r, 3).bottleneck.is_none());
            assert!(evaluate(&hist[..32], recent_start(&hist[..32]), 9)
                .bottleneck
                .is_none());
        }
    }
    #[test]
    fn incomplete_anchor_can_prove_a_total_but_not_peak_speed_or_three_segments() {
        let mut r = history(&[100.; 52]);
        r[0].1.covered = vec![false; 16].into();
        let o = evaluate(&r, recent_start(&r), 0);
        assert_eq!(o.reference_count, 11);
        assert_eq!(kind(&o, MetricKind::RepeatRate).reference_count, 11);
        assert_eq!(kind(&o, MetricKind::PeakHold).reference_count, 10);
        assert_eq!(kind(&o, MetricKind::Realization).reference_count, 10);
        assert_eq!(o.stability_guard, Some((100., 100., 0., 0.)));
        r[30].1.covered = vec![false; 16].into();
        r[30].1.gap_prefix = Default::default(); // simulate a newly parsed track
        let o = evaluate(&r, recent_start(&r), 0);
        assert!(o.metrics.iter().all(|m| m.kind != MetricKind::PeakHold));
        assert!(o.metrics.iter().any(|m| m.kind == MetricKind::Floor));
    }
    /// The quick gate uses six streams per scenario. Set KVK_PROGRESS_SIM_COHORTS=100
    /// and run `cargo test --lib seeded_progress_audit -- --nocapture` for full calibration.
    #[test]
    fn seeded_progress_audit() {
        let cohorts = std::env::var("KVK_PROGRESS_SIM_COHORTS")
            .ok()
            .and_then(|x| x.parse::<usize>().ok())
            .unwrap_or(6)
            .clamp(6, 1000);
        let kinds = [
            MetricKind::PeakHold,
            MetricKind::Floor,
            MetricKind::Stability,
            MetricKind::RepeatRate,
            MetricKind::Realization,
        ];
        for mode in 0..4 {
            let mut state = 76033221_u64;
            let mut uniform = || {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                (state >> 11) as f64 / (1_u64 << 53) as f64
            };
            let (mut games, mut new_trend) = (0usize, 0usize);
            let mut by_kind = [0; 5];
            for _ in 0..cohorts {
                let mut runs = Vec::new();
                let mut ar = 0.;
                for i in 0usize..201 {
                    let z = (0..12).map(|_| uniform()).sum::<f64>() - 6.;
                    let total = match mode {
                        0 => 100. + 12. * z, // stationary IID
                        1 => {
                            ar = 0.85 * ar + (1. - 0.85_f64.powi(2)).sqrt() * z;
                            100. + 12. * ar
                        } // stationary AR(1)
                        2 => 100. + 12. * z + if i >= 100 { 30. } else { 0. }, // genuine level shift
                        _ => 100. + (if i >= 100 { 5. } else { 16. }) * z, // genuine stability shift
                    };
                    let mut v: Vec<f64> = (0..15)
                        .map(|_| total / 15. + (uniform() - 0.5) * 1.5)
                        .collect();
                    v.push(total - v.iter().sum::<f64>());
                    runs.push((1_800_000_000_000 + i as u64 * DAY / 4, test_trace(&v)));
                    if i < 40 {
                        continue;
                    }
                    games += 1;
                    if !i.is_multiple_of(CHECKPOINT) {
                        continue;
                    }
                    let report = evaluate(&runs, recent_start(&runs), 0);
                    let mut any = false;
                    for m in report.metrics.iter().filter(|m| m.announce) {
                        let k = kinds.iter().position(|kind| *kind == m.kind).unwrap();
                        by_kind[k] += 1;
                        any = true;
                    }
                    new_trend += usize::from(any);
                }
            }
            eprintln!("progress simulation: mode={mode} eligible={games}, new={new_trend}, by_kind={by_kind:?}");
            if mode <= 1 {
                assert!(
                    new_trend * 100 <= 3 * games,
                    "too many announcements on stationary synthetic input"
                );
            }
            if mode == 2 {
                assert!(by_kind[1] + by_kind[3] + by_kind[4] > 0);
            }
            if mode == 3 {
                assert!(by_kind[2] > 0);
            }
        }
    }
    #[test]
    fn peak_hold_respects_different_opening_middle_and_closing_rates() {
        // Training stages have different difficulty: 20, 10, then 2 pts/s.
        let stages: Vec<_> = [20., 10., 2.].into_iter().flat_map(|x| [x; 5]).collect();
        let offset = |stage: usize| {
            let v: Vec<_> = stages
                .iter()
                .enumerate()
                .map(|(i, x)| if i / 5 == stage { *x } else { 0. })
                .collect();
            test_trace(&v)
        };
        let cal: Vec<_> = (0..10).map(|i| (i, test_trace(&stages))).collect();
        let p = anchors(&cal).pace_by_start;
        for &(i, want) in &[(0, 19.), (5, 9.5), (10, 1.9)] {
            assert!((p[i].unwrap() - want).abs() < 1e-9);
        }
        // The middle also qualifies at [6,11): 40 against .95*(40+2)=39.9.
        assert_eq!([0, 1, 2].map(|i| hold(&offset(i), &p)), [5., 6., 5.]);
        assert_eq!(hold(&test_trace(&stages), &p), 15.);
        let mut g = p.clone();
        g[5] = None;
        assert_eq!(hold(&test_trace(&stages), &g), 9.); // unavailable interval splits the hold
        let low: Vec<_> = (0..10)
            .map(|i| (i, test_trace(&[30., 1., 0., 0., 0., 0., 0., -1., -2.])))
            .collect();
        let p = anchors(&low).pace_by_start;
        assert_eq!(p[2..], [None, None, None]); // zero or negative historical reference: never free success
    }
    #[test]
    fn negative_scores_keep_quantiles_but_do_not_fake_positive_ratios() {
        let r = history(&[-5.; 51]);
        let o = evaluate(&r, recent_start(&r), 0);
        assert!((kind(&o, MetricKind::Floor).before + 5.).abs() < 1e-8);
        assert!(!o
            .metrics
            .iter()
            .any(|m| matches!(m.kind, MetricKind::Realization | MetricKind::RepeatRate)));
    }
}
