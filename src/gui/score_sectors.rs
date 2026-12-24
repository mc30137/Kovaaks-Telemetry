//! Official point increments only. One background scan supplies compact prefixes;
//! the comparatively expensive historical record search runs only for the selected row.
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, OnceLock,
    },
};

use super::{official_history::RunId, sector_best::MIN_PRIOR};
use crate::collector::perf_watcher::{HistoryCsvProof, PerfDecodedRun, TickCoverage};

mod competitive;
pub(crate) mod local_pace;
pub(super) use competitive::Calibration;
#[cfg(test)]
mod oracle_tests;
#[path = "score_progress.rs"]
pub(crate) mod progress;

pub(super) fn scores_match(a: f64, b: f64) -> bool {
    (a - b).abs() <= 0.0001_f64.max(a.abs().max(b.abs()) * 1e-5)
}
/// Shared by ranked highlights and their final presentation. Both intervals are [start,end).
pub(super) fn same_stint(a: (usize, usize), b: (usize, usize)) -> bool {
    let common = a.1.min(b.1).saturating_sub(a.0.max(b.0));
    let union = a.1.max(b.1).saturating_sub(a.0.min(b.0));
    common > 0 && 4 * common >= 3 * union
}

fn greater(a: f64, b: f64) -> bool {
    a > b && (a - b) > 16. * f64::EPSILON * a.abs().max(b.abs()).max(1.)
}

#[derive(Debug, Clone)]
pub(crate) struct ScoreTrace {
    // Reconciled increments can still differ from settlement by f32 rounding.
    official_score: f64,
    prefix: Arc<[f64]>,
    covered: Arc<[bool]>,
    sparse: TickCoverage,
    recorded_score: bool,
    gap_prefix: Arc<OnceLock<Box<[u32]>>>,
    integer_points: bool,
    saw_unit: bool,
    pub(super) scale: u32,
}
impl ScoreTrace {
    pub(super) fn seconds(&self) -> usize {
        self.prefix.len() - 1
    }
    pub(super) fn delta(&self, a: usize, b: usize) -> f64 {
        self.prefix[b] - self.prefix[a]
    }
    // A reconciled pair of merged native ticks can prove a total, not how its
    // points were split inside. Continuous-pace consumers require every tick.
    pub(super) fn fully_sampled(&self) -> bool {
        self.gaps()[self.seconds()] == 0
    }
    pub(super) fn covers(&self, a: usize, b: usize) -> bool {
        self.sparse.covers(&self.covered, a, b, || {
            let gaps = self.gaps();
            gaps[a] == gaps[b]
        })
    }
    pub(super) fn reconciled_ticks(&self) -> bool {
        self.sparse == TickCoverage::Reconciled
    }
    fn gaps(&self) -> &[u32] {
        self.gap_prefix.get_or_init(|| {
            let mut gaps = Vec::with_capacity(self.covered.len() + 1);
            let mut n = 0;
            gaps.push(n);
            for &covered in self.covered.iter() {
                n += u32::from(!covered);
                gaps.push(n);
            }
            gaps.into_boxed_slice()
        })
    }
    pub(super) fn verified(
        decoded: &PerfDecodedRun,
        csv: &HistoryCsvProof,
        final_score: f32,
    ) -> Option<Self> {
        let d = decoded.score_budget?;
        // A supplied contradictory end is never overridden by a complete-looking stream.
        let near_finish = (f64::from(decoded.score_last_tick) - d as f64).abs() <= 0.10;
        if !csv.has_score_clock
            || csv.time_remaining.is_some_and(|r| r != 0.)
            || !csv.end_seconds.map_or(
                decoded.complete_score_ticks
                    || (near_finish
                        && csv.file_elapsed.is_some_and(|t| {
                            // Filename resolution is 1s. Its clock must independently bracket the finish.
                            (d as f64 - 1.0..=d as f64 + 1.0).contains(&t)
                        })),
                |s| (s - d as f64).abs() <= 0.1,
            )
            || !scores_match(decoded.summary.official_score.into(), final_score.into())
            || decoded.timeline.is_empty()
            || decoded.timeline.len() > d
        {
            return None;
        }
        let mut prefix = vec![0.0; d + 1];
        let covered = &decoded.score_coverage;
        if covered.len() != d {
            return None;
        }
        let mut integer_points = true;
        let mut saw_unit = false;
        for (i, b) in decoded.timeline.iter().enumerate() {
            if b.sec as usize != i || !b.score_delta.is_finite() {
                return None;
            }
            integer_points &= b.score_delta.fract() == 0.;
            saw_unit |= b.score_delta.abs() == 1.;
            prefix[i + 1] = f64::from(b.score_delta);
        }
        for i in 0..d {
            prefix[i + 1] += prefix[i];
        }
        if !scores_match(prefix[d], final_score.into()) {
            return None;
        }
        Some(Self {
            official_score: f64::from(final_score),
            gap_prefix: Default::default(),
            prefix: prefix.into(),
            covered: covered.as_slice().into(),
            sparse: if !covered.contains(&false) {
                TickCoverage::Independent
            } else if decoded.tick_coverage != TickCoverage::Independent && csv.reconciled_counts_no_pause
                && near_finish && covered.last() == Some(&true)
                && !covered.windows(2).any(|v| v == [false, false])
                && decoded.timeline.iter().map(|v| u64::from(v.shots_fired)).sum::<u64>()
                    == u64::from(decoded.summary.official_shots_fired)
                && decoded.timeline.iter().map(|v| u64::from(v.shots_hit)).sum::<u64>()
                    == u64::from(decoded.summary.official_shots_hit)
            {
                TickCoverage::Reconciled
            } else {
                TickCoverage::Unverified
            },
            recorded_score: decoded.recorded_score,
            integer_points,
            saw_unit,
            scale: decoded.time_scale.to_bits(),
        })
    }
}
#[derive(Debug, Clone)]
pub(crate) struct Selection {
    runs: Arc<[(u64, ScoreTrace)]>,
    end: usize,
}
pub(super) fn collect(
    mut group: Vec<(u64, &RunId, &ScoreTrace)>,
    out: &mut HashMap<RunId, Selection>,
) {
    group.sort_unstable_by_key(|r| r.0);
    let unique: Vec<_> = group
        .chunk_by(|a, b| a.0 == b.0)
        .filter(|rows| rows.len() == 1)
        .map(|rows| rows[0])
        .collect();
    let runs: Arc<[_]> = unique
        .iter()
        .map(|(ts, _, trace)| (*ts, (*trace).clone()))
        .collect();
    // An all-miss zero can enter a known score-stream cohort, but an unknown
    // export format with no score events cannot claim an all-zero record.
    let mut known_stream = false;
    for (i, (_, id, trace)) in unique.into_iter().enumerate() {
        known_stream |= trace.recorded_score;
        if !known_stream {
            continue;
        }
        out.insert(
            id.clone(),
            Selection {
                runs: runs.clone(),
                end: i + 1,
            },
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pace {
    Below,
    Near,
    Above,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sector {
    pub is_pb: bool,
    pub observed: bool,
    pub prior_n: usize,
    pub start: usize,
    pub end: usize,
    pub current: f64,
    pub best: f64,
    pub best_at: u64,
    pub mean: Option<f64>,
    pub margin: f64,
    pub record: Option<Record>,
    pub pace: Option<Pace>,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stint {
    pub start: usize,
    pub end: usize,
    pub score: f64,
    pub lead: f64,
    pub at: u64,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Record {
    pub previous: f64,
    pub at: u64,
    pub attempts: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HighlightKind {
    AllTime,
    Recent,
    Exceptional,
    Overall,
    Fixed(usize),
    Progress(usize),
    Bottleneck,
}
#[derive(Clone, Debug)]
pub(crate) struct Highlight {
    pub kind: HighlightKind,
    pub start: usize,
    pub end: usize,
    pub score: f64,
    pub reference: f64,
    pub at: u64,
    pub source: Option<Record>,
    pub n: usize,
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct OverallPbSummary {
    pub score: f64,
    pub previous: f64,
    pub margin: f64,
    pub record: Option<Record>,
    pub prior_n: usize,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WinningSector {
    pub start: usize,
    pub end: usize,
    pub current_pts: f64,
    pub prior_pb_pts: f64,
    pub advantage: f64,
    pub total_pb_margin: f64,
    pub share: f64,
}

#[derive(Clone, Debug)]
pub(crate) struct Review {
    /// Cumulative checkpoints of the *same* strictly earlier, same-rule PB run.
    pub prior_pb_splits: [Option<f64>; 3],
    pub record_stint: Option<Highlight>,
    pub local_pace: Vec<local_pace::LocalPacePoint>,
    pub overall_pb: Option<OverallPbSummary>,
    pub all_purple: bool,
    pub winning_sector: Option<WinningSector>,
    pub sectors: [Sector; 3],
    pub actual: f64,
    pub theory_before: Option<f64>,
    pub recent_n: usize,
    pub highlights: Vec<Highlight>,
    pub calibration: Calibration,
    pub progress: progress::ProgressReport,
    pub prior: usize,
    pub longest: Option<Stint>,
}
impl Review {
    #[cfg(test)]
    fn displayed_record(&self) -> Option<Stint> {
        let h = self
            .highlights
            .iter()
            .find(|h| matches!(h.kind, HighlightKind::AllTime | HighlightKind::Overall))?;
        Some(Stint {
            start: h.start,
            end: h.end,
            score: h.score,
            lead: h.score - h.reference,
            at: h.at,
        })
    }
    pub fn composite_after(&self) -> Option<f64> {
        self.sectors
            .iter()
            .all(|s| s.observed || s.prior_n > 0)
            .then(|| self.theoretical())
    }
    pub fn theoretical(&self) -> f64 {
        self.sectors.iter().map(|s| s.best).sum()
    }
}

fn thirds(runs: &[(u64, ScoreTrace)]) -> [Sector; 3] {
    let current = &runs.last().unwrap().1;
    let prior = runs.len() - 1;
    let d = current.seconds();
    std::array::from_fn(|i| {
        let (a, b) = (i * d / 3, (i + 1) * d / 3);
        let observed = current.covers(a, b);
        let mut prior_n = 0;
        let current = current.delta(a, b);
        let mut best = f64::NEG_INFINITY;
        let mut at = 0;
        let mut total = 0.;
        let mut magnitude = 0.;
        for (j, (ts, r)) in runs.iter().enumerate() {
            if !r.covers(a, b) {
                continue;
            }
            let v = r.delta(a, b);
            if v > best {
                best = v;
                at = *ts;
            }
            if j < prior {
                prior_n += 1;
                total += v;
                magnitude += v.abs();
            }
        }
        let mean = (observed && prior_n >= MIN_PRIOR).then(|| total / prior_n as f64);
        let empirically_unit = runs[..prior].iter().all(|(_, r)| r.integer_points)
            && runs[..prior].iter().any(|(_, r)| r.saw_unit);
        let margin = if prior_n == 0 {
            0.
        } else {
            (0.05 * magnitude / prior_n as f64).max(if empirically_unit { 0.5 } else { 0.005 })
        };
        let pace = mean.map(|avg| {
            if current > avg + margin + 1e-9 {
                Pace::Above
            } else if current < avg - margin - 1e-9 {
                Pace::Below
            } else {
                Pace::Near
            }
        });
        let previous = competitive::record(
            runs[..prior]
                .iter()
                .filter(|(_, r)| r.covers(a, b))
                .map(|(at, r)| (*at, r.delta(a, b))),
            true,
        );
        let is_pb = observed && previous.is_some_and(|(v, _)| greater(current, v));
        let record = previous
            .filter(|_| is_pb && prior_n >= MIN_PRIOR)
            .and_then(|(_, r)| r);
        Sector {
            is_pb,
            observed,
            prior_n,
            record,
            start: a,
            end: b,
            current,
            best,
            best_at: at,
            mean,
            margin,
            pace,
        }
    })
}
struct Events {
    overall_pb: Option<OverallPbSummary>,
    sectors: [Sector; 3],
    candidates: Vec<Highlight>,
    theory_before: Option<f64>,
    calibration: Calibration,
}
fn events(runs: &[(u64, ScoreTrace)], recent: usize, cancel: &AtomicBool) -> Option<Events> {
    let (ts, cur) = runs.last()?;
    let prior = runs.len() - 1;
    let d = cur.seconds();
    let sectors = thirds(runs);
    let theory_before = sectors
        .iter()
        .map(|s| {
            runs[..prior]
                .iter()
                .filter(|(_, r)| r.covers(s.start, s.end))
                .map(|(_, r)| r.delta(s.start, s.end))
                .reduce(f64::max)
        })
        .sum::<Option<f64>>();
    let score = cur.official_score;
    let overall_pb =
        competitive::record(runs[..prior].iter().map(|(t, r)| (*t, r.official_score)), true)
            .filter(|(old, _)| greater(score, *old))
            .map(|(previous, record)| OverallPbSummary {
                score,
                previous,
                margin: score - previous,
                record,
                prior_n: prior,
            });
    let (mut out, calibration) =
        competitive::local_highlights(runs, recent, cancel, overall_pb.is_some())?;
    if prior >= MIN_PRIOR {
        if let Some(pb) = overall_pb {
            out.push(Highlight {
                kind: HighlightKind::Overall,
                start: 0,
                end: d,
                score,
                reference: pb.previous,
                at: *ts,
                source: pb.record,
                n: prior,
            });
        }
        for (i, s) in sectors.iter().enumerate() {
            if let Some(source) = s.record {
                out.push(Highlight {
                    kind: HighlightKind::Fixed(i),
                    start: s.start,
                    end: s.end,
                    score: s.current,
                    reference: source.previous,
                    at: *ts,
                    source: (s.prior_n == prior).then_some(source),
                    n: s.prior_n,
                });
            }
        }
    }
    Some(Events {
        overall_pb,
        sectors,
        candidates: out,
        theory_before,
        calibration,
    })
}
fn review(runs: &[(u64, ScoreTrace)], cancel: &AtomicBool) -> Option<Review> {
    let (ts, cur) = runs.last()?;
    let stop = || cancel.load(Ordering::Relaxed);
    if stop() {
        return None;
    }
    let prior = runs.len() - 1;
    let d = cur.seconds();
    let recent = progress::recent_start(runs);
    let Events {
        overall_pb,
        sectors,
        mut candidates,
        theory_before,
        calibration,
    } = events(runs, recent, cancel)?;
    // Keep the aligned winner before display ranking can merge overlapping events.
    let record_stint = candidates
        .iter()
        .find(|h| h.kind == HighlightKind::AllTime && (h.start, h.end) != (0, d))
        .cloned();
    let longest = competitive::champion(runs, cancel);
    // Only ask whether earlier runs were quiet when a low-frequency plateau prompt
    // could actually show. No recursion into old reviews or ever-growing event ledger.
    let mut quiet_prior = 0;
    if candidates.is_empty() && prior >= MIN_PRIOR + 4 && prior.is_multiple_of(8) {
        for n in (1..=prior).rev().take(4) {
            if stop() {
                return None;
            }
            let slice = &runs[..n];
            if n <= MIN_PRIOR
                || !events(slice, progress::recent_start(slice), cancel)?
                    .candidates
                    .is_empty()
                || progress::announced_at_checkpoint(slice)
            {
                break;
            }
            quiet_prior += 1;
        }
    }
    let progress = progress::evaluate(runs, recent, quiet_prior);
    for (i, m) in progress
        .metrics
        .iter()
        .enumerate()
        .filter(|(_, m)| m.announce)
    {
        candidates.push(Highlight {
            kind: HighlightKind::Progress(i),
            start: 0,
            end: d,
            score: m.after,
            reference: m.before,
            at: *ts,
            source: None,
            n: prior - recent,
        });
    }
    if candidates.is_empty() {
        if let Some(b) = &progress.bottleneck {
            let s = &sectors[b.sector];
            candidates.push(Highlight {
                kind: HighlightKind::Bottleneck,
                start: s.start,
                end: s.end,
                score: b.score,
                reference: b.target,
                at: *ts,
                source: None,
                n: prior - recent,
            });
        }
    }
    if stop() {
        return None;
    }
    // 'record' keeps the first strict winner on ties. Use that exact run, even
    // if a later tied trace would have better coverage.
    let winning_sector = overall_pb.and_then(|pb| {
        let origin = prior.checked_sub(pb.record?.attempts + 1)?;
        competitive::winning_sector(cur, &runs[origin].1)
    });
    // Earliest tied record holder wins; never use another run to fill its missing split.
    let holder = runs[..prior].iter().reduce(|old, new|
        if new.1.official_score > old.1.official_score { new } else { old });
    let prior_pb_splits = std::array::from_fn(|i| {
        let (_, r) = holder?;
        if i == 2 { Some(r.official_score) } else {
            let end = sectors[i].end;
            r.covers(0, end).then(|| r.delta(0, end))
        }
    });
    Some(Review {
        prior_pb_splits,
        record_stint,
        local_pace: local_pace::compute(runs, cancel)?,
        overall_pb,
        all_purple: sectors.iter().all(|s| s.is_pb),
        winning_sector,
        sectors,
        prior,
        actual: cur.official_score,
        theory_before,
        recent_n: prior - recent,
        longest,
        highlights: competitive::select(candidates),
        calibration,
        progress,
    })
}

#[derive(Default)]
pub(super) struct Cache {
    selected: Option<RunId>,
    pending: Option<(Arc<AtomicBool>, mpsc::Receiver<Review>)>,
    value: Option<Arc<Review>>,
}
impl Drop for Cache {
    fn drop(&mut self) {
        if let Some((cancel, _)) = &self.pending {
            cancel.store(true, Ordering::Relaxed)
        }
    }
}
impl Cache {
    pub(super) fn selected(&mut self, row: Option<(&RunId, &Selection)>) -> Option<Arc<Review>> {
        if self.selected.as_ref() != row.map(|(id, _)| id) {
            *self = Self::default();
            if let Some((id, sel)) = row {
                self.selected = Some(id.clone());
                let sel = sel.clone();
                let cancel = Arc::new(AtomicBool::new(false));
                let stop = cancel.clone();
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    if let Some(v) = review(&sel.runs[..sel.end], &stop) {
                        let _ = tx.send(v);
                    }
                });
                self.pending = Some((cancel, rx));
            }
        }
        if let Some((_, rx)) = &self.pending {
            match rx.try_recv() {
                Ok(v) => {
                    self.value = Some(Arc::new(v));
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                }
                Err(mpsc::TryRecvError::Empty) => (),
            }
        }
        self.value.clone()
    }
    pub(super) fn pending(&self) -> bool {
        self.pending.is_some()
    }
}

#[cfg(test)]
pub(super) fn test_trace(v: &[f64]) -> ScoreTrace {
    let mut p = vec![0.];
    for x in v {
        p.push(p.last().unwrap() + x);
    }
    ScoreTrace {
        official_score: *p.last().unwrap(),
        prefix: p.into(),
        covered: vec![true; v.len()].into(),
        sparse: TickCoverage::Independent,
        recorded_score: true,
        gap_prefix: Default::default(),
        integer_points: v.iter().all(|v| v.fract() == 0.),
        saw_unit: v.iter().any(|v| v.abs() == 1.),
        scale: 1f32.to_bits(),
    }
}
#[cfg(test)]
mod tests {
    use super::test_trace as t;
    use super::*;
    #[test]
    fn equal_settlements_ignore_bucket_rounding_and_keep_first_origin() {
        use crate::collector::perf_watcher::PerfSecondBucket;
        let trace = |points: [f32; 3], score: f32| {
            let mut decoded = PerfDecodedRun {
                score_budget: Some(3),
                score_coverage: vec![true; 3],
                recorded_score: true,
                timeline: points.into_iter().enumerate().map(|(i, score_delta)| {
                    PerfSecondBucket { sec: i as u32, score_delta, ..Default::default() }
                }).collect(),
                ..Default::default()
            };
            decoded.summary.official_score = score;
            let csv = HistoryCsvProof {
                has_score_clock: true, end_seconds: Some(3.), ..Default::default()
            };
            ScoreTrace::verified(&decoded, &csv, score).unwrap()
        };
        let a = trace([0.1, 0.9, 1.], 2.);
        let b = trace([0.5, 0.5, 1.], 2.);
        assert!(a.delta(0, 3) < b.delta(0, 3));
        let stop = AtomicBool::new(false);
        for n in [1, MIN_PRIOR] {
            let mut runs: Vec<_> = (1..=n).map(|i| (i as u64, a.clone())).collect();
            runs.push((10, b.clone()));
            let r = review(&runs, &stop).unwrap();
            assert!(r.overall_pb.is_none() && r.winning_sector.is_none());
            assert!(!r.highlights.iter().any(|h| h.kind == HighlightKind::Overall
                || (h.kind == HighlightKind::AllTime && (h.start, h.end) == (0, 3))));
            runs.push((11, trace([0.1, 0.9, 2.], 3.)));
            let r = review(&runs, &stop).unwrap();
            let pb = r.overall_pb.unwrap();
            assert_eq!((pb.score, pb.previous, pb.margin), (3., 2., 1.));
            assert_eq!(pb.record.unwrap().at, 1);
            assert_eq!(r.winning_sector.unwrap().total_pb_margin, 1.);
        }
    }

    #[test]
    fn zero_remaining_is_neutral_and_conflicting_explicit_end_wins() {
        use crate::collector::perf_watcher::PerfSecondBucket;
        let mut d = PerfDecodedRun {
            score_budget: Some(6),
            score_coverage: vec![true; 6],
            timeline: vec![PerfSecondBucket {
                score_delta: 3.,
                ..Default::default()
            }],
            time_scale: 1.,
            recorded_score: true,
            ..Default::default()
        };
        d.summary.official_score = 3.;
        let mut c = HistoryCsvProof {
            has_score_clock: true,
            time_remaining: Some(0.),
            ..Default::default()
        };
        assert!(ScoreTrace::verified(&d, &c, 3.).is_none());
        c.file_elapsed = Some(6.);
        assert!(ScoreTrace::verified(&d, &c, 3.).is_none());
        // A reliable movement-only final tick plus independently matched native
        // end filename can certify completion without creating a false shot.
        d.score_last_tick = 5.98;
        assert!(ScoreTrace::verified(&d, &c, 3.).is_some());
        c.end_seconds = Some(3.);
        assert!(ScoreTrace::verified(&d, &c, 3.).is_none());
        c.end_seconds = Some(6.);
        assert!(ScoreTrace::verified(&d, &c, 4.).is_none());
        c.time_remaining = Some(0.25);
        assert!(ScoreTrace::verified(&d, &c, 3.).is_none());
    }
    #[test]
    fn broadcast_pb_uses_one_prior_run_even_if_current_is_a_later_non_record() {
        let r = go(&[vec![15., 35., 40.], vec![80., 0., 0.], vec![30., 30., 30.]]);
        assert_eq!(r.prior_pb_splits, [Some(15.), Some(50.), Some(90.)]);
        let first = go(&[vec![15., 35., 40.]]);
        assert_eq!(first.prior_pb_splits, [None; 3]);
    }
    fn go(v: &[Vec<f64>]) -> Review {
        let runs = v
            .iter()
            .enumerate()
            .map(|(i, v)| (i as u64, t(v)))
            .collect::<Vec<_>>();
        review(&runs, &AtomicBool::new(false)).unwrap()
    }
    #[test]
    fn longest_strict_record_counts_the_actual_net_result_including_quiet_seconds() {
        let prior = vec![1.; 60];
        let mut runs = vec![prior.clone(); 4];
        runs[3].fill(0.);
        runs[3][32] = 9.;
        let w = go(&runs).displayed_record().unwrap();
        assert_eq!((w.start, w.end), (25, 33)); // nine points beat eight, but tie nine
        runs[3].fill(1.2);
        let w = go(&runs).longest.unwrap();
        assert_eq!((w.start, w.end), (0, 60));
        runs[3].fill(0.);
        runs[3][12..30].fill(1.25);
        let w = go(&runs).longest.unwrap();
        assert_eq!((w.start, w.end), (8, 30)); // 22.5 beats 22, but not 23
        for (j, r) in runs.iter_mut().enumerate() {
            for (i, v) in r.iter_mut().enumerate() {
                *v = if i % 4 == 0 {
                    if j == 3 {
                        2.
                    } else {
                        1.
                    }
                } else {
                    0.
                };
            }
        }
        let w = go(&runs).displayed_record().unwrap();
        assert_eq!((w.start, w.end), (0, 60)); // an actual overall PB is a full-race record
        assert!(go(&[prior.clone(), prior.clone(), prior.clone(), prior])
            .longest
            .is_none());
    }
    #[test]
    fn same_source_records_distinguish_one_point_at_large_totals_from_roundoff() {
        assert!(greater(100_001., 100_000.));
        assert!(greater(-99_999., -100_000.));
        assert!(!greater(100_000.0_f64.next_up(), 100_000.));
    }
    #[test]
    fn whole_run_record_is_real_not_per_second_frankenstein() {
        let a: Vec<_> = (0..60).map(|i| if i % 2 == 0 { 3. } else { 0. }).collect();
        let b: Vec<_> = (0..60).map(|i| if i % 2 == 0 { 0. } else { 3. }).collect();
        let r = go(&[a.clone(), b, vec![0.; 60], vec![2.1; 60]]);
        let w = r.displayed_record().unwrap();
        assert_eq!((w.start, w.end), (0, 60));
        assert!((w.lead - 36.).abs() < 1e-8);
        assert!((r.theoretical() - 126.).abs() < 1e-8);
    }
    #[test]
    fn champion_can_be_first_but_a_new_one_second_record_is_still_celebrated() {
        let mut late = vec![0.; 60];
        late[17] = 7.;
        let old = vec![6.; 60];
        let r = go(&[old, vec![1.; 60], vec![1.; 60], late]);
        let w = r.longest.unwrap();
        assert_eq!((w.at, w.start, w.end), (0, 0, 60));
        let w = r.displayed_record().unwrap();
        assert_eq!((w.at, w.start, w.end), (3, 17, 18));
        let lone = go(&[vec![5.; 60]]);
        assert!(lone.longest.is_none());
        assert!(lone.sectors[0].pace.is_none());
    }
    #[test]
    fn comparison_and_thirds_keep_signed_points_and_real_sources() {
        let r = go(&[
            vec![30., -4., 10.],
            vec![30., -2., 10.],
            vec![30., -3., 10.],
            vec![20., -3., 20.],
        ]);
        assert_eq!(r.sectors.map(|s| s.best), [30., -2., 20.]);
        assert_eq!(r.sectors.map(|s| s.best_at), [0, 1, 3]);
        assert_eq!(r.theoretical(), 48.);
        assert_eq!(
            r.sectors.map(|s| s.pace),
            [Some(Pace::Below), Some(Pace::Near), Some(Pace::Above)]
        );
        let odd = go(&[vec![1.; 8]]);
        assert_eq!(
            odd.sectors.map(|s| (s.start, s.end)),
            [(0, 2), (2, 5), (5, 8)]
        );
        assert_eq!(odd.theoretical(), 8.);
    }
    #[test]
    fn a_missing_competitor_second_never_manufactures_a_record() {
        let mut a = t(&[1.; 9]);
        Arc::make_mut(&mut a.covered)[4] = false;
        let mut c = vec![0.; 9];
        c[4] = 7.;
        let rows = [(0, a), (1, t(&[1.; 9])), (2, t(&[1.; 9])), (3, t(&c))];
        let r = review(&rows, &AtomicBool::new(false)).unwrap();
        assert!(r.displayed_record().is_none());
    }
    #[test]
    fn ties_and_future_rows_neither_contaminate_colors_nor_supply_a_record() {
        let ids = (0..6)
            .map(|i| RunId::Official(i.to_string()))
            .collect::<Vec<_>>();
        let data = (0..6).map(|i| t(&[i as f64 + 1.; 9])).collect::<Vec<_>>();
        let mut h = HashMap::new();
        collect(
            [0, 1, 2, 3, 3, 5]
                .into_iter()
                .enumerate()
                .map(|(i, at)| (at, &ids[i], &data[i]))
                .collect(),
            &mut h,
        );
        assert!(!h.contains_key(&ids[3]) && !h.contains_key(&ids[4]));
        let v = &h[&ids[1]];
        let result = review(&v.runs[..v.end], &AtomicBool::new(false)).unwrap();
        assert_eq!(result.prior, 1);
        assert_eq!(result.theoretical(), 18.);
        assert!(result.sectors[0].pace.is_none());
        assert!(review(&v.runs[..v.end], &AtomicBool::new(true)).is_none());
    }
}
