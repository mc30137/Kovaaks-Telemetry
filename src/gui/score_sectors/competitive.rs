//! Strict same-phase scoring. Every feature uses [a,b) against exactly [a,b).
use super::*;
use std::cmp::Ordering as Cmp;

fn check_stop(c: &AtomicBool) -> bool {
    c.load(Ordering::Relaxed)
}
fn q(v: &mut [f64], p: f64) -> f64 {
    let i = ((v.len() as f64 * p).ceil() as usize)
        .saturating_sub(1)
        .min(v.len() - 1);
    *v.select_nth_unstable_by(i, f64::total_cmp).1
}
struct Support {
    edge: Vec<bool>,
    two: Vec<usize>,
    limit: Vec<usize>,
}
impl Support {
    // Each individual reference window is itself strictly aligned, with unknown
    // seconds excluded for that reference; local pace is independent of absolute time-of-day.
    fn new(cur: &ScoreTrace, past: &[(u64, ScoreTrace)]) -> Self {
        let d = cur.seconds();
        let mut signal = vec![0.; d + 1];
        let mut edge = vec![false; d];
        for i in 0..d {
            let (mut sum, mut n, mut pos) = (0., 0, 0);
            for (_, r) in past {
                if !r.covers(i, i + 1) {
                    continue;
                }
                let v = r.delta(i, i + 1);
                sum += v;
                n += 1;
                if v > 0. {
                    pos += 1
                }
            }
            signal[i + 1] = signal[i] + if n > 0 { pos as f64 / n as f64 } else { 0. };
            edge[i] = cur.covers(i, i + 1)
                && n >= MIN_PRIOR
                && greater(cur.delta(i, i + 1), 0.)
                && greater(cur.delta(i, i + 1), sum / n as f64);
        }
        let (mut two, mut limit) = (vec![d + 1; d], vec![d; d]);
        let mut j = 0;
        for a in 0..d {
            j = j.max(a + 1);
            while j <= d && signal[j] - signal[a] < 2. - 1e-10 {
                j += 1
            }
            two[a] = j;
            if j <= d {
                let mut n = 0;
                let mut sum = 0.;
                for (_, r) in past {
                    if r.covers(a, j) {
                        n += 1;
                        sum += r.delta(a, j)
                    }
                }
                if n < MIN_PRIOR || !greater(cur.delta(a, j), sum / n as f64) {
                    limit[a] = j - 1
                }
            }
        }
        for a in (0..d - 1).rev() {
            limit[a] = limit[a].min(limit[a + 1])
        }
        Self { edge, two, limit }
    }
    fn admits(&self, a: usize, b: usize) -> bool {
        self.edge[a] && self.edge[b - 1] && (b == a + 1 || (self.two[a] <= b && b <= self.limit[a]))
    }
}
type Run = (u64, ScoreTrace);
/// Guard for expensive multiscale inference only; exact record comparisons never
/// use this limit. A Bonferroni empirical-rank bound is valid but less sensitive.
const SPLIT_WORK: usize = 8_000_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Calibration {
    Insufficient,
    Split,
    Bonferroni,
}
struct Exceptional<'a> {
    past: Vec<&'a ScoreTrace>,
    partial: Vec<&'a ScoreTrace>,
    gate: f64,
    mode: Calibration,
    d: usize,
    thresholds: Vec<(f64, f64, f64)>, // training P95, spread, empirical all-prior P95
}
impl<'a> Exceptional<'a> {
    fn index(d: usize, a: usize, b: usize) -> usize {
        a * (2 * d - a + 1) / 2 + b - a - 1
    }
    fn new(past: &'a [Run], d: usize, stop: &AtomicBool) -> Option<Self> {
        let (full, partial): (Vec<_>, Vec<_>) =
            past.iter().map(|(_, r)| r).partition(|r| r.covers(0, d));
        let n = full.len();
        let m = d * (d + 1) / 2;
        let mode = if n < 40 {
            Calibration::Insufficient
        } else if m.saturating_mul(past.len()) > SPLIT_WORK {
            Calibration::Bonferroni
        } else {
            Calibration::Split
        };
        let mut out = Self {
            past: full,
            partial,
            gate: f64::INFINITY,
            mode,
            d,
            thresholds: vec![],
        };
        if mode != Calibration::Split {
            return Some(out);
        }
        let split = n / 2;
        let mut cal = vec![f64::NEG_INFINITY; n - split];
        let mut v = Vec::with_capacity(n);
        out.thresholds.reserve_exact(m);
        for a in 0..d {
            if check_stop(stop) {
                return None;
            }
            for b in a + 1..=d {
                v.clear();
                v.extend(out.past[..split].iter().map(|r| r.delta(a, b)));
                let center = q(&mut v, 0.95);
                let scale = (center - q(&mut v, 0.5)).max(0.005);
                for (k, r) in out.past[split..].iter().enumerate() {
                    let x = r.delta(a, b);
                    cal[k] = cal[k].max((x - center) / scale);
                    v.push(x);
                }
                let p95 = q(&mut v, 0.95);
                out.thresholds.push((center, scale, p95));
            }
        }
        let i = cal.len() - (cal.len() + 1) / 20;
        out.gate = *cal.select_nth_unstable_by(i, f64::total_cmp).1;
        Some(out)
    }
    fn possible(&self) -> bool {
        match self.mode {
            Calibration::Split => true,
            Calibration::Insufficient => false,
            Calibration::Bonferroni => self.past.len() + 1 >= 20 * (self.d * (self.d + 1) / 2),
        }
    }
    fn reference(&self, a: usize, b: usize, score: f64) -> Option<(f64, usize)> {
        let full_p95 = match self.mode {
            Calibration::Split => {
                let (c, scale, p95) = self.thresholds[Self::index(self.d, a, b)];
                greater(score, p95.max(c + self.gate * scale)).then_some(p95)
            }
            Calibration::Bonferroni if self.possible() => {
                let mut values: Vec<_> = self.past.iter().map(|r| r.delta(a, b)).collect();
                let rank = 1 + values.iter().filter(|&&v| !greater(score, v)).count();
                let m = self.d * (self.d + 1) / 2;
                let p95 = q(&mut values, 0.95);
                (rank.saturating_mul(20 * m) <= self.past.len() + 1 && greater(score, p95))
                    .then_some(p95)
            }
            _ => None,
        }?;
        // Split calibration is trained on whole, exchangeable scans. A record
        // with a gap elsewhere still contributes its real local score to this P95.
        let mut additions = self.partial.iter().filter(|r| r.covers(a, b)).peekable();
        if additions.peek().is_none() {
            return Some((full_p95, self.past.len()));
        }
        let mut scores: Vec<_> = self
            .past
            .iter()
            .map(|r| r.delta(a, b))
            .chain(additions.map(|r| r.delta(a, b)))
            .collect();
        let n = scores.len();
        let p95 = q(&mut scores, 0.95);
        greater(score, p95).then_some((p95, n))
    }
}
pub(super) fn record(
    values: impl Iterator<Item = (u64, f64)>,
    allow_age: bool,
) -> Option<(f64, Option<Record>)> {
    let mut best: Option<(f64, u64, usize)> = None;
    let mut count = 0;
    for (i, (t, x)) in values.enumerate() {
        count = i + 1;
        if best.is_none_or(|(v, _, _)| x > v) {
            best = Some((x, t, i))
        }
    }
    best.map(|(v, t, i)| {
        (
            v,
            allow_age.then_some(Record {
                previous: v,
                at: t,
                attempts: count - i - 1,
            }),
        )
    })
}

fn aligned_score(trace: &ScoreTrace, a: usize, b: usize) -> f64 {
    if a == 0 && b == trace.seconds() {
        trace.official_score
    } else {
        trace.delta(a, b)
    }
}

fn group_candidate(
    cur: &Run,
    past: &[Run],
    kind: HighlightKind,
    a: usize,
    b: usize,
) -> Option<Highlight> {
    let mut n = 0;
    let mut old = None;
    for (at, r) in past {
        if !r.covers(a, b) {
            continue;
        }
        n += 1;
        let score = aligned_score(r, a, b);
        if old.is_none_or(|(v, _, _)| score > v) {
            old = Some((score, *at, n))
        }
    }
    let (previous, at, origin) = old?;
    let current = aligned_score(&cur.1, a, b);
    if n < MIN_PRIOR || !greater(current, previous) {
        return None;
    }
    Some(Highlight {
        kind,
        start: a,
        end: b,
        score: current,
        reference: previous,
        at: cur.0,
        source: (n == past.len()).then_some(Record {
            previous,
            at,
            attempts: n - origin,
        }),
        n,
    })
}
fn pick(dst: &mut Option<Highlight>, candidate: Highlight) {
    let improvement = candidate.score - candidate.reference;
    if dst
        .as_ref()
        .is_none_or(|v| greater(improvement, v.score - v.reference))
    {
        *dst = Some(candidate)
    }
}
pub(super) fn local_highlights(
    runs: &[Run],
    recent_start: usize,
    stop: &AtomicBool,
    overall_pb: bool,
) -> Option<(Vec<Highlight>, Calibration)> {
    let (cur, prior) = runs.split_last()?;
    let d = cur.1.seconds();
    let mut winners: [Option<Highlight>; 3] = [None, None, None];
    if prior.len() < MIN_PRIOR {
        return Some((vec![], Calibration::Insufficient));
    }

    let rec = prior.get(recent_start..).unwrap_or(&[]);
    let with_recent = recent_start > 0 && rec.len() >= MIN_PRIOR;
    let cal = Exceptional::new(prior, d, stop)?;
    let support = cal.possible().then(|| Support::new(&cur.1, prior));
    for len in (1..=d).rev() {
        let mut picks: [Option<Highlight>; 3] = [None, None, None];
        for a in 0..=d - len {
            if check_stop(stop) {
                return None;
            }
            let b = a + len;
            if !cur.1.covers(a, b) {
                continue;
            }

            // Overall already owns this exact result. Continue searching all
            // shorter aligned spans, leaving recent and P95 searches untouched.
            if winners[0].is_none() && !(overall_pb && len == d) {
                if let Some(h) = group_candidate(cur, prior, HighlightKind::AllTime, a, b) {
                    pick(&mut picks[0], h)
                }
            }
            if winners[1].is_none() && with_recent {
                if let Some(h) = group_candidate(cur, rec, HighlightKind::Recent, a, b) {
                    pick(&mut picks[1], h)
                }
            }
            if winners[2].is_none() && support.as_ref().is_some_and(|s| s.admits(a, b)) {
                let score = cur.1.delta(a, b);
                if let Some((reference, n)) = cal.reference(a, b, score) {
                    pick(
                        &mut picks[2],
                        Highlight {
                            kind: HighlightKind::Exceptional,
                            start: a,
                            end: b,
                            score,
                            reference,
                            at: cur.0,
                            source: None,
                            n,
                        },
                    )
                }
            }
        }
        for (w, p) in winners.iter_mut().zip(picks) {
            if w.is_none() {
                *w = p
            }
        }
        if winners[0].is_some()
            && (!with_recent || winners[1].is_some())
            && (!cal.possible() || winners[2].is_some())
        {
            break;
        }
    }
    Some((winners.into_iter().flatten().collect(), cal.mode))
}

/// A lower prefix can fail the length-dependent share gate. Test every proper
/// interval before maximizing excess, using O(1) prefix differences per pair.
pub(super) fn winning_sector(cur: &ScoreTrace, old: &ScoreTrace) -> Option<WinningSector> {
    let d = cur.seconds();
    if d < 2 || old.seconds() != d || !cur.covers(0, d) || !old.covers(0, d) {
        return None;
    }
    let score = cur.official_score;
    let previous = old.official_score;
    if !greater(score, previous) {
        return None;
    }
    let total_pb_margin = score - previous;
    let mut best_excess = 0.;
    let mut best = None;
    for start in 0..d {
        for end in start + 1..=d {
            let len = end - start;
            if len == d {
                continue;
            }
            let current_pts = cur.delta(start, end);
            let prior_pb_pts = old.delta(start, end);
            let advantage = current_pts - prior_pb_pts;
            let excess = advantage - len as f64 * total_pb_margin / d as f64;
            let share = advantage / total_pb_margin;
            if excess > best_excess && share >= (1.5 * len as f64 / d as f64).max(0.35) {
                best_excess = excess;
                best = Some(WinningSector {
                    start,
                    end,
                    current_pts,
                    prior_pb_pts,
                    advantage,
                    total_pb_margin,
                    share,
                });
            }
        }
    }
    best
}

/// As-of champion: champion and runner-up use the *same* [a,b).
pub(super) fn champion(runs: &[Run], stop: &AtomicBool) -> Option<Stint> {
    let d = runs.first()?.1.seconds();
    if runs.len() <= MIN_PRIOR {
        return None;
    }

    for l in (1..=d).rev() {
        let mut pick: Option<Stint> = None;
        for a in 0..=d - l {
            if check_stop(stop) {
                return None;
            }
            let b = a + l;
            let (mut best, mut second, mut idx, mut n) =
                (f64::NEG_INFINITY, f64::NEG_INFINITY, 0, 0);
            for (i, (_, r)) in runs.iter().enumerate() {
                if !r.covers(a, b) {
                    continue;
                }
                n += 1;
                let x = aligned_score(r, a, b);
                if x > best {
                    second = best;
                    best = x;
                    idx = i
                } else {
                    second = second.max(x)
                }
            }
            if n <= MIN_PRIOR || !greater(best, second) {
                continue;
            }
            let lead = best - second;
            if pick.is_none_or(|p| {
                greater(lead, p.lead)
                    || (!greater(p.lead, lead) && (runs[idx].0, a) < (p.at, p.start))
            }) {
                pick = Some(Stint {
                    start: a,
                    end: b,
                    at: runs[idx].0,
                    score: best,
                    lead,
                });
            }
        }
        if pick.is_some() {
            return pick;
        }
    }
    None
}
fn rank(h: &Highlight) -> u8 {
    match h.kind {
        HighlightKind::Overall => 8,
        HighlightKind::AllTime => 7,
        HighlightKind::Fixed(_) => 6,
        HighlightKind::Recent => 5,
        HighlightKind::Exceptional => 4,
        HighlightKind::Progress(_) => 3,
        HighlightKind::Bottleneck => 0,
    }
}
pub(super) fn select(mut candidates: Vec<Highlight>) -> Vec<Highlight> {
    candidates.sort_by(|a, b| {
        rank(b)
            .cmp(&rank(a))
            .then((b.end - b.start).cmp(&(a.end - a.start)))
            .then_with(|| {
                let lift =
                    |h: &Highlight| (h.score - h.reference).abs() / h.reference.abs().max(1.);
                lift(b).partial_cmp(&lift(a)).unwrap_or(Cmp::Equal)
            })
    });
    let mut selected: Vec<Highlight> = Vec::new();
    for h in candidates {
        if selected.iter().any(|s| {
            if matches!(h.kind, HighlightKind::Progress(_))
                || matches!(s.kind, HighlightKind::Progress(_))
            {
                // Routine summary rates are one family: strongest improvement gets the slot.
                return matches!(h.kind, HighlightKind::Progress(_))
                    && matches!(s.kind, HighlightKind::Progress(_));
            }
            let common = s.end.min(h.end).saturating_sub(s.start.max(h.start));
            let union = h.end.max(s.end) - h.start.min(s.start);
            4 * common >= 3 * union
        }) {
            continue;
        }
        selected.push(h);
        if selected.len() == 3 {
            break;
        }
    }
    selected
}

#[cfg(test)]
mod partial_tests {
    use super::*;
    #[test]
    fn winning_sector_filters_before_maximizing_excess() {
        let old = test_trace(&[0.; 4]);
        let win = winning_sector(&test_trace(&[6., 8., 3., 3.]), &old).unwrap();
        assert_eq!((win.start, win.end, win.advantage), (1, 2, 8.));
        assert!(winning_sector(&test_trace(&[1.; 4]), &old).is_none());
        let mut gap = test_trace(&[6., 8., 3., 3.]);
        Arc::make_mut(&mut gap.covered)[3] = false;
        assert!(winning_sector(&gap, &old).is_none());
        let negative = test_trace(&[-1.; 4]);
        let small = test_trace(&[-1., -0.999999, -1., -1.]);
        let win = winning_sector(&small, &negative).unwrap();
        assert_eq!((win.start, win.end), (1, 2));
        assert!((win.total_pb_margin - 1e-6).abs() < 1e-12);
    }

    #[test]
    fn winning_sector_matches_direct_signed_interval_sums() {
        // Five signed advantage levels over five seconds. Compare scaled
        // integers so the oracle uses neither trace prefixes nor float ratios.
        let old = test_trace(&[-2.; 5]);
        for mut code in 0..5_i32.pow(5) {
            let adv: [i32; 5] = std::array::from_fn(|_| {
                let x = code % 5 - 2;
                code /= 5;
                x
            });
            let margin = adv.iter().sum::<i32>();
            let mut expected = None;
            let mut best = 0;
            if margin > 0 {
                for a in 0..5 {
                    for b in a + 1..=5 {
                        let len = (b - a) as i32;
                        let gain = adv[a..b].iter().sum::<i32>();
                        let excess = 5 * gain - len * margin;
                        if len < 5 && excess > best
                            && 10 * gain >= 3 * len * margin && 20 * gain >= 7 * margin
                        {
                            best = excess;
                            expected = Some((a, b));
                        }
                    }
                }
            }
            let cur = test_trace(&adv.map(|x| f64::from(x - 2)));
            let actual = winning_sector(&cur, &old).map(|w| (w.start, w.end));
            assert_eq!(actual, expected, "advantages={adv:?}");
        }
    }

    #[test]
    fn partial_challenges_contribute_their_real_aligned_points_to_p95() {
        let mut runs: Vec<_> = (0..40).map(|i| (i, test_trace(&[1., 1., 1.]))).collect();
        for i in 40..45 {
            let mut t = test_trace(&[0., 30., 1.]);
            Arc::make_mut(&mut t.covered)[0] = false;
            runs.push((i, t));
        }
        let c = Exceptional::new(&runs, 3, &AtomicBool::new(false)).unwrap();
        assert!(c.reference(1, 2, 20.).is_none());
        assert_eq!(c.reference(1, 2, 31.), Some((30., 45)));
        assert_eq!(c.reference(0, 1, 2.), Some((1., 40)));
    }
}
