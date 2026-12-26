//! Post-round projections on witnessed whole source intervals. No interpolation,
//! per-shot reconstruction, collection, or changes to official results.
use crate::collector::perf_watcher::{PerfDecodedRun, TickCoverage};

const EPS: f64 = 1e-7;
const TARGET: u64 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CountQuality {
    Observed,
    LowSample,
    NoFire,
    Missing,
    InvalidCounts,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct CountPoint {
    pub(crate) t: f64,
    pub(crate) accuracy: Option<f64>,
    pub(crate) rate: Option<f64>,
    pub(crate) rate_t: f64,
    pub(crate) hits: u64,
    pub(crate) shots: u64,
    pub(crate) start_s: f64,
    pub(crate) end_s: f64,
    pub(crate) rate_start_s: f64,
    pub(crate) rate_end_s: f64,
    pub(crate) cell_lo: f64,
    pub(crate) cell_hi: f64,
    pub(crate) is_merged_span: bool,
    pub(crate) window_uses_merged: bool,
    pub(crate) is_opening_blind: bool,
    pub(crate) quality: CountQuality,
}

impl CountPoint {
    fn gap(lo: f64, hi: f64) -> Self {
        let t = 0.5 * (lo + hi);
        Self {
            t,
            rate_t: t,
            accuracy: None,
            rate: None,
            hits: 0,
            shots: 0,
            start_s: lo,
            end_s: hi,
            rate_start_s: lo,
            rate_end_s: hi,
            cell_lo: lo,
            cell_hi: hi,
            is_merged_span: false,
            window_uses_merged: false,
            is_opening_blind: false,
            quality: CountQuality::Missing,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Cell {
    lo: f64,
    hi: f64,
    fired: u32,
    hits: u32,
    is_merged: bool,
}

#[derive(Default, Clone, Copy)]
struct Sum {
    fired: u64,
    hits: u64,
    invalid_hits: usize,
}

impl Sum {
    fn add(self, c: Cell) -> Self {
        Self {
            fired: self.fired + u64::from(c.fired),
            hits: self.hits + u64::from(c.hits),
            invalid_hits: self.invalid_hits + usize::from(c.hits > c.fired),
        }
    }
    fn difference(self, prev: Self) -> Self {
        Self {
            fired: self.fired - prev.fired,
            hits: self.hits - prev.hits,
            invalid_hits: self.invalid_hits - prev.invalid_hits,
        }
    }
}

/// Closest whole-cell edge (later on exact ties); no prorating counts from a
/// native packet. Clamp/shift the entire window at recorded boundaries.
fn nearest(edges: &[f64], x: f64) -> usize {
    let upper = edges.partition_point(|v| *v < x - EPS).min(edges.len() - 1);
    if upper > 0 && (x - edges[upper - 1]).abs() < (edges[upper] - x).abs() - EPS {
        upper - 1
    } else {
        upper
    }
}

fn fixed(edges: &[f64], k: usize, t: f64, width: f64) -> (usize, usize) {
    let end = edges[edges.len() - 1];
    let start = (t - width * 0.5).min(end - width).max(edges[0]);
    (
        nearest(edges, start).min(k),
        nearest(edges, start + width).max(k + 1),
    )
}

fn balanced(edges: &[f64], prefix: &[Sum], k: usize, t: f64) -> (usize, usize) {
    let base = fixed(edges, k, t, 3.);
    if prefix[base.1].fired - prefix[base.0].fired >= TARGET {
        return base;
    }
    let (mut l, mut r) = (k, k + 1);
    while edges[r] - edges[l] + EPS < 3. || prefix[r].fired - prefix[l].fired < TARGET {
        let left = l > 0 && edges[r] - edges[l - 1] <= 4. + EPS;
        let right = r + 1 < edges.len() && edges[r + 1] - edges[l] <= 4. + EPS;
        match (left, right) {
            (false, false) => break,
            (true, false) => l -= 1,
            (false, true) => r += 1,
            (true, true) => {
                let (dl, dr) = (t - edges[l - 1], edges[r + 1] - t);
                if (dl - dr).abs() < EPS && edges[r + 1] - edges[l - 1] <= 4. + EPS {
                    l -= 1;
                    r += 1;
                } else if dl <= dr {
                    l -= 1;
                } else {
                    r += 1;
                }
            }
        }
    }
    (l, r)
}

// Break *before* projecting: missing time is never an observed 0, and counts
// from independent contiguous spans are never pooled. O(n log n), O(n) space
// for native .perf (at most one regular bucket per second plus a closing span).
fn append_run(
    out: &mut Vec<CountPoint>,
    cells: &[Cell],
    complete_start: bool,
    complete_end: bool,
    hit_totals_ok: bool,
) {
    if cells.is_empty() {
        return;
    }
    let mut edges = Vec::with_capacity(cells.len() + 1);
    let mut prefix = Vec::with_capacity(cells.len() + 1);
    edges.push(cells[0].lo);
    prefix.push(Sum::default());
    let mut sum = Sum::default();
    for &c in cells {
        sum = sum.add(c);
        edges.push(c.hi);
        prefix.push(sum);
    }
    let mut idle = vec![false; cells.len()];
    let mut i = 0;
    while i < cells.len() {
        if cells[i].fired != 0 {
            i += 1;
            continue;
        }
        let j = i + cells[i..].iter().take_while(|c| c.fired == 0).count();
        let witnessed_idle = edges[j] - edges[i] + EPS >= 1.5;
        for idx in i..j {
            idle[idx] = witnessed_idle || cells[idx].hi - cells[idx].lo + EPS >= 0.5;
        }
        i = j;
    }
    let short_at_hole = |l: usize, r: usize, expected: f64| {
        edges[r] - edges[l] + EPS < expected
            && ((l == 0 && !complete_start) || (r == cells.len() && !complete_end))
    };
    for (k, c) in cells.iter().enumerate() {
        let t = 0.5 * (c.lo + c.hi);
        let (l, r) = balanced(&edges, &prefix, k, t);
        let pooled = prefix[r].difference(prefix[l]);
        let (rl, rr) = if idle[k] || c.is_merged {
            (k, k + 1)
        } else {
            fixed(&edges, k, t, 1.)
        };
        let rate = if idle[k] {
            Some(0.)
        } else if short_at_hole(rl, rr, 1.) {
            None
        } else {
            Some((prefix[rr].fired - prefix[rl].fired) as f64 / (edges[rr] - edges[rl]))
        };
        let quality = if !hit_totals_ok || c.hits > c.fired {
            CountQuality::InvalidCounts
        } else if idle[k] {
            CountQuality::NoFire
        } else if short_at_hole(l, r, 3.) {
            CountQuality::Missing
        } else if pooled.invalid_hits > 0 {
            CountQuality::InvalidCounts
        } else if pooled.fired == 0 {
            CountQuality::NoFire
        } else if pooled.fired < TARGET {
            CountQuality::LowSample
        } else {
            CountQuality::Observed
        };
        let accuracy = match quality {
            CountQuality::Observed | CountQuality::LowSample => {
                Some(100. * pooled.hits as f64 / pooled.fired as f64)
            }
            _ => None,
        };
        out.push(CountPoint {
            t,
            rate_t: t,
            accuracy,
            rate,
            hits: pooled.hits,
            shots: pooled.fired,
            start_s: edges[l],
            end_s: edges[r],
            rate_start_s: edges[rl],
            rate_end_s: edges[rr],
            cell_lo: c.lo,
            cell_hi: c.hi,
            is_merged_span: c.is_merged,
            window_uses_merged: cells[l..r].iter().any(|x| x.is_merged),
            is_opening_blind: false,
            quality,
        });
    }
}

/// Only accept observed source intervals. Compare native ledger counts and official
/// totals independently of score; one bad hit ledger does not invalidate firing.
fn witnessed_cells(decoded: &PerfDecodedRun, verified_t: Option<f64>) -> Option<(Vec<Cell>, bool)> {
    let s = &decoded.summary;
    if !s.perf_file_matched
        || decoded.chart_clock.paused || decoded.summary.has_pause()
        || s.pauses
            .is_some_and(|(n, seconds)| n != 0 || !seconds.is_finite() || seconds != 0.)
    {
        return None;
    }
    let (fires, hits) = decoded.timeline.iter().fold((0_u64, 0_u64), |(f, h), b| {
        (f + u64::from(b.shots_fired), h + u64::from(b.shots_hit))
    });
    if decoded.chart_clock.fired_conflict || fires != u64::from(s.official_shots_fired) {
        return None;
    }
    let hits_ok = !decoded.chart_clock.hits_conflict && hits == u64::from(s.official_shots_hit);
    let t = verified_t.filter(|v| v.is_finite() && *v > 0.);
    let mut cells = Vec::with_capacity(decoded.chart_clock.bins.len());
    let mut previous = 0.;
    let mut skipped_unverified_tail = false;
    for b in decoded.chart_clock.bins.iter() {
        let lo = b.start_s;
        let hi = if b.needs_verified_end {
            // No fraction may infer its own duration: independent final timing
            // needs to certify that this actual snapshot closes the match.
            let Some(end) = decoded.chart_clock.verified_end_s else {
                skipped_unverified_tail = true;
                continue;
            };
            if !end.is_finite() || (end - b.end_s).abs() > 0.12 {
                skipped_unverified_tail = true;
                continue;
            }
            end
        } else {
            b.end_s
        };
        if !lo.is_finite()
            || !hi.is_finite()
            || lo < 0.
            || hi <= lo
            || lo + EPS < previous
            || hi - lo > 1.0 + EPS
            || t.is_some_and(|limit| hi - limit > EPS)
        {
            return None;
        }
        cells.push(Cell {
            lo,
            hi,
            fired: b.fired,
            hits: b.hits,
            is_merged: false,
        });
        previous = hi;
    }
    // G1–G7 fail-closed merge gate for isolated 2s reconciled count candidates.
    // G6 checks exact full-ledger closure across 1s bins, any verified fractional
    // tail bin already included in `cells`, and the 2s merged candidates.
    let e = &decoded.chart_clock;
    if !e.merged_count_candidates.is_empty()
        && !skipped_unverified_tail
        && !e.has_multi_tick_gap
        && e.counts_reconciled_no_pause
        && hits_ok
        && (decoded.tick_coverage == TickCoverage::Reconciled
            || (decoded.tick_coverage == TickCoverage::Independent && e.verified_end_s.is_some()))
    {
        let all_valid = e.merged_count_candidates.iter().all(|c| {
            c.start_s.is_finite()
                && c.end_s.is_finite()
                && (c.end_s - c.start_s - 2.0).abs() <= EPS
                && c.start_s >= 0.0
                && t.is_none_or(|limit| c.end_s - limit <= EPS)
                && c.hits <= c.fired
        });
        if all_valid {
            let mut candidate_cells = cells.clone();
            for c in e.merged_count_candidates.iter() {
                candidate_cells.push(Cell {
                    lo: c.start_s,
                    hi: c.end_s,
                    fired: c.fired,
                    hits: c.hits,
                    is_merged: true,
                });
            }
            candidate_cells.sort_by(|a, b| a.lo.total_cmp(&b.lo));
            let non_overlapping = candidate_cells
                .windows(2)
                .all(|w| w[0].hi <= w[1].lo + EPS);
            let merged_sum = candidate_cells.iter().fold(Sum::default(), |a, &c| a.add(c));
            if non_overlapping
                && merged_sum.invalid_hits == 0
                && merged_sum.fired == u64::from(s.official_shots_fired)
                && merged_sum.hits == u64::from(s.official_shots_hit)
            {
                cells = candidate_cells;
            }
        }
    }
    Some((cells, hits_ok))
}

/// Cumulative accuracy at genuine interval *endpoints*, not local-window midpoints.
/// A missing interval destroys the prefix; an independently certified final total
/// may still be shown as a single isolated point, never joined across that hole.
pub(crate) fn cumulative(decoded: &PerfDecodedRun) -> Vec<(f64, Option<f64>)> {
    let end = decoded
        .chart_clock
        .verified_end_s
        .filter(|v| v.is_finite() && *v > 0.);
    let Some((cells, true)) = witnessed_cells(decoded, end) else {
        return Vec::new();
    };
    let total_f = u64::from(decoded.summary.official_shots_fired);
    let total_h = u64::from(decoded.summary.official_shots_hit);
    if total_f == 0 || total_h > total_f {
        return Vec::new();
    }
    let known = cells.iter().fold(Sum::default(), |a, &c| a.add(c));
    if known.invalid_hits > 0
        || known.fired > total_f
        || known.hits > total_h
        || total_h - known.hits > total_f - known.fired
    {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(cells.len() + 2);
    let mut sum = Sum::default();
    let mut cursor = 0.;
    for &c in &cells {
        if (c.lo - cursor).abs() > EPS {
            break;
        }
        sum = sum.add(c);
        out.push((
            c.hi,
            (sum.fired > 0).then(|| 100. * sum.hits as f64 / sum.fired as f64),
        ));
        cursor = c.hi;
    }
    if let Some(t) = end {
        if (cursor - t).abs() <= EPS {
            if sum.fired != total_f || sum.hits != total_h {
                return Vec::new();
            }
        } else {
            // Recover any contiguous exact suffix backwards from the verified final totals.
            let mut right = vec![(t, Some(100. * total_h as f64 / total_f as f64))];
            let mut r_cursor = t;
            let mut r_fired = total_f;
            let mut r_hits = total_h;
            for &c in cells.iter().rev() {
                if c.lo <= cursor + EPS || (c.hi - r_cursor).abs() > EPS {
                    break;
                }
                let cf = u64::from(c.fired);
                let ch = u64::from(c.hits);
                if r_fired < cf || r_hits < ch {
                    break;
                }
                let nf = r_fired - cf;
                let nh = r_hits - ch;
                if nf < sum.fired || nh < sum.hits || nh - sum.hits > nf - sum.fired {
                    break;
                }
                r_fired = nf;
                r_hits = nh;
                r_cursor = c.lo;
                right.push((
                    r_cursor,
                    (r_fired > 0).then(|| 100. * r_hits as f64 / r_fired as f64),
                ));
            }
            right.reverse();
            out.push(((cursor + r_cursor) * 0.5, None));
            out.extend(right);
        }
    }
    out
}

/// Count official local windows only once, on their source clock.
pub(crate) fn series(decoded: &PerfDecodedRun, verified_t: Option<f64>) -> Vec<CountPoint> {
    let t = verified_t.filter(|v| v.is_finite() && *v > 0.);
    let Some((cells, hits_ok)) = witnessed_cells(decoded, t) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut start = 0;
    let mut previous = 0.;
    for (i, c) in cells.iter().enumerate() {
        if c.lo > previous + EPS {
            let run = &cells[start..i];
            append_run(
                &mut out,
                run,
                run.first().is_some_and(|c| c.lo <= EPS),
                false,
                hits_ok,
            );
            out.push(CountPoint::gap(previous, c.lo));
            start = i;
        }
        previous = c.hi;
    }
    let run = &cells[start..];
    append_run(
        &mut out,
        run,
        run.first().is_some_and(|c| c.lo <= EPS),
        t.is_some_and(|limit| (limit - previous).abs() <= EPS),
        hits_ok,
    );
    if !out.is_empty() {
        if let Some(end) = t.filter(|limit| *limit > previous + EPS) {
            out.push(CountPoint::gap(previous, end));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn equal(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-7, "{a} ≠ {b}");
    }
    fn regular(shots: &[u32], hits: &[u32]) -> Vec<Cell> {
        shots
            .iter()
            .zip(hits)
            .enumerate()
            .map(|(i, (&fired, &hits))| Cell {
                lo: i as f64,
                hi: (i + 1) as f64,
                fired,
                hits,
                is_merged: false,
            })
            .collect()
    }
    fn points(cells: &[Cell]) -> Vec<CountPoint> {
        let mut out = Vec::new();
        append_run(&mut out, cells, true, true, true);
        out
    }

    #[test]
    fn weights_shots_not_percentages_and_shifts_entire_edge_window() {
        let p = points(&regular(&[1, 15, 5, 15, 5], &[1, 0, 5, 15, 0]));
        equal(p[0].accuracy.unwrap(), 100. * 6. / 21.);
        assert_eq!((p[0].start_s, p[0].end_s), (0., 3.));
        assert_eq!((p[4].start_s, p[4].end_s), (2., 5.));
        assert_eq!(p.len(), 5);
        equal(p[0].t, 0.5);
    }

    #[test]
    fn sparse_clicks_expand_to_four_seconds_and_mark_low_sample() {
        let p = points(&regular(&[1; 8], &[1, 0, 1, 1, 1, 0, 1, 1]));
        assert!(p
            .iter()
            .all(|v| v.quality == CountQuality::LowSample && v.shots == 4));
        for x in p {
            equal(x.end_s - x.start_s, 4.);
        }
    }

    #[test]
    fn gaming_miss_zero_and_no_shots_gap_are_not_interchangeable() {
        let p = points(&regular(&[12, 0, 0, 12, 12], &[0; 5]));
        assert_eq!(p[0].accuracy, Some(0.));
        assert_eq!(p[1].quality, CountQuality::NoFire);
        assert_eq!(p[1].accuracy, None);
        assert_eq!(p[1].rate, Some(0.));
        assert_eq!((p[1].rate_start_s, p[1].rate_end_s), (1., 2.));
    }

    #[test]
    fn impossible_bucket_hit_ratio_does_not_invent_shots_or_break_fire_rate() {
        let p = points(&regular(&[5, 5, 5, 5], &[0, 6, 0, 0]));
        assert_eq!(p[1].quality, CountQuality::InvalidCounts);
        assert_eq!(p[1].accuracy, None);
        assert_eq!(p[1].rate, Some(5.));
        // Even a pooled ratio <=100% does not repair asynchronous per-bucket evidence.
        assert_eq!(p[0].accuracy, None);
    }

    #[test]
    fn no_look_across_a_gap_for_a_short_window() {
        let mut p = Vec::new();
        append_run(&mut p, &regular(&[4, 4], &[1, 2]), true, false, true);
        assert!(p.iter().all(|v| v.quality == CountQuality::Missing
            && v.accuracy.is_none()
            && v.rate == Some(4.)));
    }

    #[test]
    fn confirmed_short_round_can_use_real_full_span_and_fractional_rate() {
        let p = points(&[Cell {
            lo: 0.,
            hi: 0.7,
            fired: 4,
            hits: 2,
            is_merged: false,
        }]);
        equal(p[0].rate.unwrap(), 4. / 0.7);
        equal(p[0].accuracy.unwrap(), 50.);
        equal(p[0].rate_t, 0.35);
        equal(p[0].end_s, 0.7);
    }

    #[test]
    fn mismatch_of_only_hits_hides_accuracy_without_hiding_fire_rate() {
        let mut p = Vec::new();
        append_run(&mut p, &regular(&[20; 6], &[10; 6]), true, true, false);
        assert!(p.iter().all(|v| v.quality == CountQuality::InvalidCounts
            && v.accuracy.is_none()
            && v.rate == Some(20.)));
    }

    #[test]
    fn curve_ratios_are_always_backed_by_the_reported_counts() {
        let b = regular(&[9, 1, 4, 19, 2, 7], &[2, 1, 1, 17, 0, 4]);
        let b = points(&b);
        for p in &b {
            equal(p.accuracy.unwrap(), 100. * p.hits as f64 / p.shots as f64);
            assert!((0.0..=100.0).contains(&p.accuracy.unwrap()));
        }
    }

    #[test]
    fn no_wrap_for_large_valid_counts() {
        let p = points(&regular(&[u32::MAX; 4], &[u32::MAX; 4]));
        assert_eq!(p[0].shots, 3 * u64::from(u32::MAX));
        assert_eq!(p[0].accuracy, Some(100.));
    }

    #[test]
    fn accepted_phase1_fixture_golden() {
        // Synthetic shared numeric oracle, not a user's private record.
        let b = regular(&[2, 1, 3, 2, 12, 20, 2], &[1, 1, 1, 2, 9, 5, 0]);
        let p = points(&b);
        let expected = [
            (0., 4., 8, 5),
            (0., 4., 8, 5),
            (0., 4., 8, 5),
            (2., 5., 17, 12),
            (3., 6., 34, 16),
            (4., 7., 34, 14),
            (4., 7., 34, 14),
        ];
        for (v, (a, b, n, h)) in p.iter().zip(expected) {
            assert_eq!((v.start_s, v.end_s, v.shots, v.hits), (a, b, n, h));
        }
    }
    fn decoded(cells: &[Cell]) -> PerfDecodedRun {
        use crate::collector::perf_watcher::{chart_clock::PerfChartBin, PerfSecondBucket};
        let mut d = PerfDecodedRun::default();
        d.summary.perf_file_matched = true;
        d.chart_clock.bins = cells
            .iter()
            .map(|c| PerfChartBin {
                start_s: c.lo,
                end_s: c.hi,
                fired: c.fired,
                hits: c.hits,
                needs_verified_end: c.hi.fract() != 0.,
                ..Default::default()
            })
            .collect::<Vec<_>>()
            .into();
        for c in cells {
            d.timeline.push(PerfSecondBucket {
                sec: c.lo.floor() as u32,
                shots_fired: c.fired,
                shots_hit: c.hits,
                ..Default::default()
            });
            d.summary.official_shots_fired += c.fired;
            d.summary.official_shots_hit += c.hits;
        }
        d
    }

    #[test]
    fn unverified_tail_omitted_without_losing_preceding_cells() {
        let mut b = regular(&[4; 3], &[2; 3]);
        b.push(Cell {
            lo: 3.,
            hi: 3.7,
            fired: 12,
            hits: 6,
            is_merged: false,
        });
        let mut d = decoded(&b);
        assert_eq!(series(&d, None).len(), 3);
        d.chart_clock.verified_end_s = Some(3.7);
        let p = series(&d, Some(3.7));
        assert_eq!(p.len(), 4);
        equal(p.last().unwrap().t, 3.35);
        assert_eq!(p.last().unwrap().accuracy, Some(50.));
    }

    #[test]
    fn adapter_breaks_missing_spans_and_refuses_overlapping_sources() {
        let mut b = regular(&[10; 9], &[5; 9]);
        b.remove(4);
        // A visible raw zero is not a new timing witness: the chart-clock source omitted it.
        let d = decoded(&b);
        let p = series(&d, Some(9.));
        let gap = p
            .iter()
            .find(|p| p.quality == CountQuality::Missing)
            .unwrap();
        assert_eq!(
            (gap.start_s, gap.end_s, gap.accuracy, gap.rate),
            (4., 5., None, None)
        );
        assert!(p
            .iter()
            .filter(|x| x.accuracy.is_some())
            .all(|x| x.end_s <= 4. || x.start_s >= 5.));
        b.insert(2, b[1]);
        assert!(series(&decoded(&b), Some(9.)).is_empty());
    }

    #[test]
    fn adapter_treats_reported_pauses_and_uncertified_totals_as_unknown() {
        let b = regular(&[8; 4], &[4; 4]);
        let mut d = decoded(&b);
        d.summary.official_shots_fired += 1;
        assert!(series(&d, Some(4.)).is_empty());
        d.summary.official_shots_fired -= 1;
        d.summary.official_shots_hit += 1;
        assert!(series(&d, Some(4.))
            .iter()
            .all(|p| p.accuracy.is_none() && p.rate == Some(8.)));
        d.summary.pauses = Some((1, 0.1));
        assert!(series(&d, Some(4.)).is_empty());
        d.summary.pauses = None;
        d.chart_clock.paused = true;
        assert!(series(&d, Some(4.)).is_empty());
    }
    #[test]
    fn independent_stats_conflicts_guard_only_the_affected_channel() {
        let mut d = decoded(&regular(&[20; 4], &[12; 4]));
        d.chart_clock.hits_conflict = true;
        let v = series(&d, Some(4.));
        assert_eq!(v.len(), 4);
        assert!(v
            .iter()
            .all(|x| x.rate == Some(20.) && x.accuracy.is_none()));
        d.chart_clock.hits_conflict = false;
        d.chart_clock.fired_conflict = true;
        assert!(series(&d, Some(4.)).is_empty());
    }
    #[test]
    fn cumulative_uses_ratio_of_counts_at_end_and_cannot_move_earlier_points() {
        let d = decoded(&regular(&[0, 1, 9, 0], &[0, 0, 9, 0]));
        assert_eq!(
            cumulative(&d),
            [(1., None), (2., Some(0.)), (3., Some(90.)), (4., Some(90.))]
        );
    }
    #[test]
    fn cumulative_gaps_break_the_path_and_only_proved_final_totals_can_resume() {
        let mut c = regular(&[2; 5], &[1; 5]);
        c.remove(1);
        let mut d = decoded(&c);
        assert_eq!(cumulative(&d), [(1., Some(50.))]);
        d.chart_clock.verified_end_s = Some(5.);
        assert_eq!(
            cumulative(&d),
            [
                (1., Some(50.)),
                (1.5, None),
                (2., Some(50.)),
                (3., Some(50.)),
                (4., Some(50.)),
                (5., Some(50.)),
            ]
        );
        d.chart_clock.hits_conflict = true;
        assert!(cumulative(&d).is_empty());
    }
    #[test]
    fn cumulative_needs_feasible_balances_and_never_fakes_a_zero_or_fills_after_pause() {
        let mut d = decoded(&regular(&[0, 0], &[0, 0]));
        d.chart_clock.verified_end_s = Some(2.);
        assert!(cumulative(&d).is_empty());
        let mut d = decoded(&regular(&[2, 2], &[0, 0]));
        d.timeline[1].shots_hit = 3;
        d.summary.official_shots_hit = 3; // missing three hits could not fit zero missing shots
        assert!(cumulative(&d).is_empty());
        let mut d = decoded(&regular(&[3; 3], &[3; 3]));
        d.summary.official_shots_fired += 1; // unplaced extra shot: no guessed prefix
        assert!(cumulative(&d).is_empty());
        d.summary.official_shots_fired -= 1;
        d.chart_clock.paused = true;
        assert!(cumulative(&d).is_empty());
    }
    #[test]
    fn fractional_cumulative_endpoint_is_not_a_rounded_bucket() {
        let c = [
            Cell {
                lo: 0.,
                hi: 1.,
                fired: 8,
                hits: 4,
                is_merged: false,
            },
            Cell {
                lo: 1.,
                hi: 1.7,
                fired: 2,
                hits: 2,
                is_merged: false,
            },
        ];
        let mut d = decoded(&c);
        assert_eq!(cumulative(&d), [(1., Some(50.))]);
        d.chart_clock.verified_end_s = Some(1.7);
        assert_eq!(cumulative(&d), [(1., Some(50.)), (1.7, Some(60.))]);
    }

    fn reconciled_decoded_from_ticks(
        bins: &[(f64, f64, u32, u32, bool)],
        merged: &[(f64, f64, u32, u32)],
        has_multi_tick_gap: bool,
        end_s: f64,
        official_fired: u32,
        official_hits: u32,
    ) -> PerfDecodedRun {
        use crate::collector::perf_watcher::{
            chart_clock::{PerfChartBin, PerfMergedCountCandidate},
            PerfSecondBucket,
        };
        let mut d = PerfDecodedRun::default();
        d.summary.perf_file_matched = true;
        d.summary.official_shots_fired = official_fired;
        d.summary.official_shots_hit = official_hits;
        d.chart_clock.bins = bins
            .iter()
            .map(|&(lo, hi, fired, hits, needs_verified_end)| PerfChartBin {
                start_s: lo,
                end_s: hi,
                fired,
                hits,
                needs_verified_end,
                ..Default::default()
            })
            .collect::<Vec<_>>()
            .into();
        d.chart_clock.merged_count_candidates = merged
            .iter()
            .map(|&(start_s, end_s, fired, hits)| PerfMergedCountCandidate {
                start_s,
                end_s,
                fired,
                hits,
                score_delta: None,
            })
            .collect::<Vec<_>>()
            .into();
        d.chart_clock.has_multi_tick_gap = has_multi_tick_gap;
        d.chart_clock.verified_end_s = Some(end_s);
        d.chart_clock.counts_reconciled_no_pause = true;
        d.tick_coverage = TickCoverage::Reconciled;
        for &(lo, _, f, h, _) in bins {
            d.timeline.push(PerfSecondBucket {
                sec: lo.floor() as u32,
                shots_fired: f,
                shots_hit: h,
                ..Default::default()
            });
        }
        for &(_, hi, f, h) in merged {
            d.timeline.push(PerfSecondBucket {
                sec: (hi - 1.0).floor() as u32,
                shots_fired: f,
                shots_hit: h,
                ..Default::default()
            });
        }
        d
    }

    #[test]
    fn t1_true_drop_unverified_and_multi_tick_gaps_never_merge() {
        let bins = [
            (0.0, 1.0, 5, 4, false),
            (3.0, 4.0, 5, 5, false),
            (4.0, 5.0, 5, 4, false),
        ];
        let merged = [(1.0, 3.0, 8, 6)];
        // (a) Ledger off by 1 shot (true drop inside missing second)
        let d_off = reconciled_decoded_from_ticks(&bins, &merged, false, 5.0, 24, 19);
        assert!(series(&d_off, Some(5.0)).is_empty());
        // (b) Consecutive 2-second missing ticks with exact totals
        let multi_bins = [(0.0, 1.0, 5, 4, false), (4.0, 5.0, 5, 4, false)];
        let d_multi = reconciled_decoded_from_ticks(
            &multi_bins,
            &[(1.0, 3.0, 10, 8)],
            true,
            5.0,
            20,
            16,
        );
        let p_multi = series(&d_multi, Some(5.0));
        assert!(p_multi.iter().all(|p| !p.is_merged_span));
        assert!(p_multi.iter().any(|p| p.quality == CountQuality::Missing && p.cell_lo == 1.0 && p.cell_hi == 4.0));
        // (c) Isolated missing tick without CSV reconciliation
        let mut d_unv = reconciled_decoded_from_ticks(&bins, &merged, false, 5.0, 23, 19);
        d_unv.chart_clock.counts_reconciled_no_pause = false;
        let p_unv = series(&d_unv, Some(5.0));
        assert!(p_unv.iter().all(|p| !p.is_merged_span));
        assert!(p_unv.iter().any(|p| p.quality == CountQuality::Missing));
        d_unv.chart_clock.counts_reconciled_no_pause = true;
        d_unv.tick_coverage = TickCoverage::Unverified;
        let p_unv2 = series(&d_unv, Some(5.0));
        assert!(p_unv2.iter().all(|p| !p.is_merged_span));
        assert!(p_unv2.iter().any(|p| p.quality == CountQuality::Missing));
    }

    #[test]
    fn t2_isolated_missing_tick_merges_handles_fractional_tail_and_recovers_suffix() {
        // (a) 60s run missing tick 25s (merged into 26s): [24.0, 26.0] merged span
        let mut bins = Vec::new();
        let mut total_f = 0;
        let mut total_h = 0;
        for sec in 1..=60 {
            if sec == 25 || sec == 26 {
                continue;
            }
            bins.push((sec as f64 - 1.0, sec as f64, 5, 4, false));
            total_f += 5;
            total_h += 4;
        }
        let merged = [(24.0, 26.0, 10, 8)];
        total_f += 10;
        total_h += 8;
        let d = reconciled_decoded_from_ticks(&bins, &merged, false, 60.0, total_f, total_h);
        let pts = series(&d, Some(60.0));
        assert!(pts.iter().all(|p| p.quality != CountQuality::Missing));
        let merged_pt = pts
            .iter()
            .find(|p| (p.cell_lo - 24.0).abs() < 1e-6 && (p.cell_hi - 26.0).abs() < 1e-6)
            .expect("merged [24, 26] span");
        assert!(merged_pt.is_merged_span);
        assert!(merged_pt.window_uses_merged);
        equal(merged_pt.rate.unwrap(), 5.0);
        assert!(pts.iter().any(|p| !p.is_merged_span && p.window_uses_merged));
        let cum = cumulative(&d);
        assert!(cum.iter().any(|&(t, v)| (t - 26.0).abs() < 1e-6 && v.is_some()));
        assert!(cum.iter().all(|&(t, _)| (t - 25.0).abs() > 1e-6));

        // (b) Fractional-end run (5.7s) with isolated interior missing tick 2s:
        // G6 includes verified fractional tail [5.0, 5.7]; skipping tail rejects merge.
        let fbins = [
            (0.0, 1.0, 4, 2, false),
            (3.0, 4.0, 4, 2, false),
            (4.0, 5.0, 4, 2, false),
            (5.0, 5.7, 5, 5, true),
        ];
        let fmerged = [(1.0, 3.0, 8, 6)];
        let mut df = reconciled_decoded_from_ticks(&fbins, &fmerged, false, 5.7, 25, 17);
        let pf = series(&df, Some(5.7));
        assert!(pf.iter().any(|p| p.is_merged_span && p.cell_lo == 1.0 && p.cell_hi == 3.0));
        assert!(pf.iter().all(|p| p.quality != CountQuality::Missing));
        df.chart_clock.verified_end_s = None;
        let pf_skip = series(&df, None);
        assert!(pf_skip.iter().all(|p| !p.is_merged_span));

        // (c) Consecutive 2-second gap [2, 4] with unknown shots inside gap recovers suffix.
        let mut cs = regular(&[2; 7], &[1; 7]);
        cs.remove(3);
        cs.remove(2);
        let mut ds = decoded(&cs);
        ds.timeline.push(crate::collector::perf_watcher::PerfSecondBucket {
            sec: 2,
            shots_fired: 3,
            shots_hit: 1,
            ..Default::default()
        });
        ds.summary.official_shots_fired += 3;
        ds.summary.official_shots_hit += 1;
        ds.chart_clock.verified_end_s = Some(7.0);
        let cum_s = cumulative(&ds);
        assert_eq!(cum_s[0], (1., Some(50.)));
        assert_eq!(cum_s[1], (2., Some(50.)));
        assert_eq!(cum_s[2], (3., None));
        equal(cum_s[3].0, 4.);
        equal(cum_s[3].1.unwrap(), 100. * 3. / 7.);
        equal(cum_s.last().unwrap().0, 7.);
        equal(cum_s.last().unwrap().1.unwrap(), 100. * 6. / 13.);
    }
}
