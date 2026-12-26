//! Differential same-clock oracle. Never use an optimized prefix or a historical
//! maximum at another position to construct the expected result.
use super::{competitive, test_trace, HighlightKind};
use std::sync::atomic::AtomicBool;

fn next(rng: &mut u64) -> u64 {
    *rng = rng
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *rng >> 32
}
type Range = (usize, usize, f64, f64);
fn exceeds(x: f64, y: f64) -> bool {
    x - y > 16. * f64::EPSILON * 1_f64.max(x.abs()).max(y.abs())
}
fn literal(past: &[Vec<f64>], current: &[f64]) -> Option<Range> {
    let d = current.len();
    let n = past.len();
    if n < 3 {
        return None;
    }
    for len in (1..=d).rev() {
        let mut best: Option<Range> = None;
        for a in 0..=d - len {
            let b = a + len;
            let score: f64 = current[a..b].iter().sum();
            let prior = past
                .iter()
                .map(|r| r[a..b].iter().sum::<f64>())
                .fold(f64::NEG_INFINITY, f64::max);
            if !exceeds(score, prior) {
                continue;
            }
            if best.is_none_or(|(_, _, x, h)| score - prior > x - h) {
                best = Some((a, b, score, prior));
            }
        }
        if best.is_some() {
            return best;
        }
    }
    None
}
// Exercise the unfiltered same-clock search here. Production Overall dedup is checked separately.
fn got(rows: &[Vec<f64>], recent: usize) -> Vec<super::Highlight> {
    let runs: Vec<_> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| (i as u64, test_trace(r)))
        .collect();
    competitive::local_highlights(&runs, recent, &AtomicBool::new(false), false)
        .unwrap()
        .0
}
fn ranges(h: &[super::Highlight], kind: HighlightKind) -> Option<Range> {
    h.iter()
        .find(|h| h.kind == kind)
        .map(|h| (h.start, h.end, h.score, h.reference))
}

#[test]
fn strict_start_middle_finish_use_different_real_references() {
    let past = vec![vec![12., 12., 2., 2., 1., 1.]; 6];
    for (now, expected) in [
        (vec![13., 13., -40., -40., -40., -40.], (0, 2, 26., 24.)),
        (vec![-40., -40., 6., 7., -40., -40.], (2, 4, 13., 4.)),
        (vec![-40., -40., -40., -40., 7., 8.], (4, 6, 15., 2.)),
    ] {
        let mut rows = past.clone();
        rows.push(now);
        // Last two seconds scoring 15 beats THEIR previous 2, even though a
        // historical two-second start scored 24. No cross-position substitution.
        assert_eq!(
            ranges(&got(&rows, 3), HighlightKind::AllTime),
            Some(expected)
        );
    }
    let mut rows = vec![vec![10., 1., 100., 1., 8., 1.]; 6];
    rows.push(vec![13., -200., -200., -200., 14., -200.]);
    // Both are isolated 1s PBs; the +6 gain beats +3, not the raw 100 outlier.
    assert_eq!(
        ranges(&got(&rows, 3), HighlightKind::AllTime),
        Some((4, 5, 14., 8.))
    );
    // Same-source increments, unlike cross-file reconstruction, must preserve
    // a real +1 even at 100,000 and genuine improvements between negative totals.
    for (old, new) in [(100000., 100001.), (-5., -4.)] {
        let mut r = vec![vec![old, 0., 0.]; 5];
        r.push(vec![new, 0., 0.]);
        assert_eq!(
            ranges(&got(&r, 2), HighlightKind::AllTime),
            Some((0, 3, new, old))
        );
    }
    let tied = vec![vec![5., 2., 1.]; 8];
    assert_eq!(ranges(&got(&tied, 3), HighlightKind::AllTime), None);
}

#[test]
fn strict_local_reference_excludes_current_and_gaps_never_fabricate_zeros() {
    let r = vec![vec![5., 5., 1., 1., 1., 1.]; 6];
    let cur = vec![-40., -40., -40., -40., 7., 8.];
    let mut tr: Vec<_> = r
        .iter()
        .enumerate()
        .map(|(i, r)| (i as u64, test_trace(r)))
        .collect();
    let mut now = test_trace(&cur);
    std::sync::Arc::make_mut(&mut now.covered)[5] = false;
    tr.push((6, now));
    let h = competitive::local_highlights(&tr, 3, &AtomicBool::new(false), false)
        .unwrap()
        .0;
    assert!(
        h.iter().all(|v| v.end <= 5),
        "current missing tick in winning interval: {h:?}"
    );
    assert_eq!(ranges(&h, HighlightKind::AllTime), Some((4, 5, 7., 1.)));
    let cancel = AtomicBool::new(true);
    assert!(competitive::local_highlights(&tr, 3, &cancel, false).is_none());
}

#[test]
fn strict_history_and_recent_match_direct_enumeration_in_2000_games() {
    let mut rng = 620071;
    for _ in 0..2000 {
        let d = 3 + (next(&mut rng) % 12) as usize;
        let n = 6 + (next(&mut rng) % 5) as usize;
        let v: Vec<Vec<_>> = (0..=n)
            .map(|_| {
                (0..d)
                    .map(|_| ((next(&mut rng) % 36) as i64 - 11) as f64 / 4.)
                    .collect()
            })
            .collect();
        let result = got(&v, n - 3);
        for (k, start) in [(HighlightKind::AllTime, 0), (HighlightKind::Recent, n - 3)] {
            assert_eq!(
                ranges(&result, k),
                literal(&v[start..n], &v[n]),
                "kind={k:?} runs={v:?}"
            );
        }
    }
}

#[test]
fn signed_and_gap_aware_aligned_records_match_brute_force_in_800_random_games() {
    let mut rng = 620555;
    for _ in 0..800 {
        let d = 3 + (next(&mut rng) % 9) as usize;
        let n = 8;
        let rows: Vec<Vec<_>> = (0..=n)
            .map(|_| {
                (0..d)
                    .map(|_| ((next(&mut rng) % 19) as i64 - 15) as f64 / 4.)
                    .collect()
            })
            .collect();
        let masks: Vec<Vec<_>> = (0..=n)
            .map(|_| (0..d).map(|_| !next(&mut rng).is_multiple_of(7)).collect())
            .collect();
        let tr: Vec<_> = rows
            .iter()
            .zip(&masks)
            .enumerate()
            .map(|(i, (row, mask))| {
                let mut tr = test_trace(row);
                tr.covered = mask.clone().into();
                (i as u64, tr)
            })
            .collect();
        let result = competitive::local_highlights(&tr, 4, &AtomicBool::new(false), false)
            .unwrap()
            .0;
        for (kind, first) in [(HighlightKind::AllTime, 0), (HighlightKind::Recent, 4)] {
            let mut expected = None;
            for len in (1..=d).rev() {
                for a in 0..=d - len {
                    let b = a + len;
                    if !masks[n][a..b].iter().all(|x| *x) {
                        continue;
                    }
                    let past: Vec<f64> = (first..n)
                        .filter(|i| masks[*i][a..b].iter().all(|x| *x))
                        .map(|i| rows[i][a..b].iter().sum())
                        .collect();
                    if past.len() < 3 {
                        continue;
                    }
                    let h = past.into_iter().fold(f64::NEG_INFINITY, f64::max);
                    let x = rows[n][a..b].iter().sum();
                    if exceeds(x, h)
                        && expected.is_none_or(|(_, _, other, prev)| x - h > other - prev)
                    {
                        expected = Some((a, b, x, h));
                    }
                }
                if expected.is_some() {
                    break;
                }
            }
            assert_eq!(
                ranges(&result, kind),
                expected,
                "kind={kind:?} masks={masks:?} scores={rows:?}"
            );
        }
    }
}

/// Independent P95: one SAME-CLOCK increment per prior, then a split conformal
/// family test across all windows. Positive test fixtures make the sustain span
/// exactly two seconds everywhere without relying on any production helper.
#[test]
fn aligned_p95_matches_a_literal_split_family_oracle_on_160_cohorts() {
    fn rank(mut vals: Vec<f64>, p: f64) -> f64 {
        vals.sort_by(f64::total_cmp);
        vals[(p * vals.len() as f64).ceil() as usize - 1]
    }
    let mut state = 9078;
    let mut wins = 0;
    for sim in 0..160 {
        let d = 5 + (next(&mut state) % 8) as usize;
        let n = 40 + (next(&mut state) % 31) as usize;
        let mut rows: Vec<Vec<f64>> = (0..=n)
            .map(|_| {
                (0..d)
                    .map(|a| 4. + (3 * (d - a)) as f64 + (next(&mut state) % 16) as f64 / 4.)
                    .collect()
            })
            .collect();
        if sim % 3 == 0 {
            for x in &mut rows[n][d / 2..] {
                *x += 5.;
            }
        }
        let tr = n / 2;
        let cal_n = n - tr;
        let mut calibration = vec![f64::NEG_INFINITY; cal_n];
        let mut thresholds = vec![];
        for l in (1..=d).rev() {
            for a in 0..=d - l {
                let b = a + l;
                let increments: Vec<f64> = rows[..n].iter().map(|r| r[a..b].iter().sum()).collect();
                let center = rank(increments[..tr].to_vec(), 0.95);
                let scale = (center - rank(increments[..tr].to_vec(), 0.5)).max(0.005);
                for (j, &x) in increments[tr..].iter().enumerate() {
                    calibration[j] = calibration[j].max((x - center) / scale);
                }
                thresholds.push((a, b, rank(increments, 0.95), center, scale));
            }
        }
        calibration.sort_by(f64::total_cmp);
        let crit = calibration[cal_n - (cal_n + 1) / 20];
        let means: Vec<_> = (0..d)
            .map(|s| rows[..n].iter().map(|r| r[s]).sum::<f64>() / n as f64)
            .collect();
        let mut expected: Option<Range> = None;
        for (a, b, q95, center, scale) in thresholds {
            let x = rows[n][a..b].iter().sum::<f64>();
            if !exceeds(x, q95.max(center + scale * crit))
                || !exceeds(rows[n][a], means[a])
                || !exceeds(rows[n][b - 1], means[b - 1])
            {
                continue;
            }
            if !(a..b - 1).all(|s| exceeds(rows[n][s] + rows[n][s + 1], means[s] + means[s + 1])) {
                continue;
            }
            if expected.is_none_or(|(i, j, v, old)| {
                b - a > j - i || (b - a == j - i && exceeds(x - q95, v - old))
            }) {
                expected = Some((a, b, x, q95));
            }
        }
        let h = got(&rows, n - 5);
        assert_eq!(
            ranges(&h, HighlightKind::Exceptional),
            expected,
            "cohort {sim}"
        );
        wins += usize::from(expected.is_some());
    }
    assert!(
        wins > 20 && wins < 140,
        "nontrivial differential expected: {wins}"
    );
}

#[test]
fn overall_owns_full_distance_and_shorter_records_survive() {
    let mut runs: Vec<_> = (0..4).map(|i| (i, test_trace(&[1.; 9]))).collect();
    runs.push((5, test_trace(&[2.; 9])));
    let stop = AtomicBool::new(false);
    let h = competitive::local_highlights(&runs, 0, &stop, true)
        .unwrap()
        .0;
    assert_eq!(ranges(&h, HighlightKind::AllTime), Some((0, 8, 16., 8.)));
    let r = super::review(&runs, &stop).unwrap();
    assert!(r
        .highlights
        .iter()
        .any(|h| h.kind == HighlightKind::Overall));
    assert!(!r
        .highlights
        .iter()
        .any(|h| h.kind == HighlightKind::AllTime && h.end - h.start == 9));
    assert!(r.winning_sector.is_none());
    assert_eq!(r.longest.unwrap().end, 9);
    let local = r.record_stint.unwrap();
    assert_eq!((local.kind, local.start, local.end), (HighlightKind::AllTime, 0, 8));
    // A two-second local breakthrough survives the established overlap limit.
    runs[0].1 = test_trace(&[-3., 0., 0., 0., 12., 0., 0., 0., 0.]);
    runs[1].1 = test_trace(&[0., 0., 0., 0., 12., 0., 0., 0., -3.]);
    // These references cover every proper span through the center. Add a
    // one-second gain away from the center for a separate local record.
    runs[4].1 = test_trace(&[3., 0., 0., 0., 7., 0., 0., 0., 0.]);
    let r = super::review(&runs, &stop).unwrap();
    assert_eq!(
        ranges(&r.highlights, HighlightKind::AllTime),
        Some((0, 2, 3., 2.))
    );
    // A total PB need not beat the other runs over any shorter span.
    runs[0].1 = test_trace(&[-10., 0., 0., 0., 19., 0., 0., 0., 0.]);
    runs[1].1 = test_trace(&[0., 0., 0., 0., 19., 0., 0., 0., -10.]);
    runs[4].1 = test_trace(&[0., 0., 0., 0., 10., 0., 0., 0., 0.]);
    let r = super::review(&runs, &stop).unwrap();
    assert!(r.overall_pb.is_some());
    assert!(r.record_stint.is_none());
    assert!(!r
        .highlights
        .iter()
        .any(|h| h.kind == HighlightKind::AllTime));
}

#[test]
fn record_stint_requires_all_time_even_with_recent_or_overall_success() {
    let stop = AtomicBool::new(false);
    let now = 70 * 86_400_000;
    let mut runs = vec![(1, test_trace(&[10.; 9]))];
    runs.extend((1..=4).map(|i| (now + i, test_trace(&[1.; 9]))));
    runs.push((now + 5, test_trace(&[2.; 9])));
    let r = super::review(&runs, &stop).unwrap();
    assert!(ranges(&r.highlights, HighlightKind::Recent).is_some());
    assert!(r.record_stint.is_none());
    runs.last_mut().unwrap().1 = test_trace(&[0., 0., 0., 0., 0., 0., 0., 0., 11.]);
    let h = super::review(&runs, &stop).unwrap().record_stint.unwrap();
    assert_eq!((h.kind, h.start, h.end), (HighlightKind::AllTime, 8, 9));
    let single = (1..=4)
        .map(|i| (i, test_trace(&[i as f64])))
        .collect::<Vec<_>>();
    let r = super::review(&single, &stop).unwrap();
    assert!(r.overall_pb.is_some() && r.record_stint.is_none());
}

#[test]
fn local_pace_uses_only_covered_aligned_gains_and_clips_edges() {
    use super::{local_pace::LocalPaceReason::*, Pace};
    let mut runs = (0..5)
        .map(|i| (i, test_trace(&[1.; 9])))
        .collect::<Vec<_>>();
    runs[0].1 = test_trace(&[40.; 9]);
    std::sync::Arc::make_mut(&mut runs[0].1.covered)[4] = false;
    runs[4].1 = test_trace(&[100., 1., 1., 1., -1., 1., 1., 1., 1.]);
    let stop = AtomicBool::new(false);
    let p = super::review(&runs, &stop).unwrap().local_pace;
    assert_eq!((p[0].win_start, p[0].win_end), (0, 3));
    assert_eq!((p[8].win_start, p[8].win_end), (6, 9));
    let mid = p[4];
    assert_eq!(
        (mid.sec, mid.win_start, mid.win_end, mid.prior_n),
        (4, 2, 7, 3)
    );
    assert_eq!(
        (mid.current, mid.mean, mid.margin),
        (Some(3.), Some(5.), 0.5)
    );
    assert_eq!(mid.pace, Some(Pace::Below));
    runs.remove(1);
    runs.last_mut().unwrap().1 = test_trace(&[1.; 9]);
    std::sync::Arc::make_mut(&mut runs.last_mut().unwrap().1.covered)[0] = false;
    let p = super::review(&runs, &stop).unwrap().local_pace;
    assert_eq!(
        (p[0].insufficient, p[0].current),
        (Some(CurrentUncovered), None)
    );
    assert_eq!(
        (p[4].insufficient, p[4].pace),
        (Some(InsufficientHistory), None)
    );
    assert_eq!(p[4].prior_n, 2);
}

#[test]
fn reconciled_pace_single_endpoint_retreat_uses_same_signed_window() {
    use super::{local_pace, local_pace::LocalPaceReason::*, Pace, TickCoverage};
    let stop = AtomicBool::new(false);
    let current = |missing: &[usize], sparse| {
        let mut points = [2.; 60];
        points[0] = 0.;
        points[1] = -20.; // 不允许把合并分值当成单独一秒。
        let mut t = test_trace(&points);
        for &i in missing {
            std::sync::Arc::make_mut(&mut t.covered)[i] = false;
        }
        t.sparse = sparse;
        t
    };
    let mut runs = (0..3).map(|i| (i, test_trace(&[1.; 60]))).collect::<Vec<_>>();
    runs.push((3, current(&[0], TickCoverage::Reconciled)));
    assert!(!runs[3].1.covers(1, 6));
    let r = super::review(&runs, &stop).unwrap();
    let p = r.local_pace[3];
    assert_eq!((p.win_start, p.win_end, p.prior_n), (2, 6, 3));
    assert_eq!((p.current, p.mean, p.pace), (Some(8.), Some(4.), Some(Pace::Above)));
    assert_eq!(r.sectors[0].current, runs[3].1.delta(0,20));
    assert!(r.sectors.iter().all(|s| s.observed));
    assert_eq!((r.local_pace[2].win_start, r.local_pace[2].win_end), (0, 5));
    for (missing, kind, sec, expected, reason) in [
        (vec![5], TickCoverage::Reconciled, 3, (1, 5), None),
        (vec![55], TickCoverage::Reconciled, 58, (57, 60), None),
        (vec![0, 5], TickCoverage::Reconciled, 3, (1, 6), Some(CurrentUncovered)),
        (vec![0, 1], TickCoverage::Unverified, 3, (1, 6), Some(CurrentUncovered)),
        (vec![0], TickCoverage::Unverified, 3, (1, 6), Some(CurrentUncovered)),
        (vec![59], TickCoverage::Unverified, 58, (56, 60), Some(CurrentUncovered)),
    ] {
        runs[3].1 = current(&missing, kind);
        let p = local_pace::compute(&runs, &stop).unwrap()[sec];
        assert_eq!((p.win_start, p.win_end), expected, "{missing:?} sec={sec}");
        assert_eq!(p.insufficient, reason);
    }
    // 历史样本不足不尝试第二次择窗。
    runs[3].1 = current(&[0], TickCoverage::Reconciled);
    runs[0].1 = current(&[1], TickCoverage::Reconciled);
    let p = local_pace::compute(&runs, &stop).unwrap()[3];
    assert_eq!((p.win_start, p.win_end, p.prior_n, p.insufficient), (2, 6, 2, Some(InsufficientHistory)));
    assert!(p.pace.is_none());
}

#[test]
fn reconciled_pace_repairs_only_certified_endpoints_across_duration_and_gap_grid() {
    use super::{local_pace, TickCoverage};
    let stop = AtomicBool::new(false);
    let mut n = 0;
    let mut recovered = 0;
    for d in [3, 4, 5, 12, 40, 60, 180] {
        for k in 0..d-1 {
            let mut cur = test_trace(&vec![1.; d]);
            std::sync::Arc::make_mut(&mut cur.covered)[k] = false;
            cur.sparse = TickCoverage::Reconciled;
            let mut runs = (0..3).map(|i| (i, test_trace(&vec![1.; d]))).collect::<Vec<_>>();
            runs.push((3, cur.clone()));
            for p in local_pace::compute(&runs, &stop).unwrap() {
                n += 1;
                let a = p.sec.saturating_sub(2);
                let b = (p.sec + 3).min(d);
                if cur.covers(a, b) {
                    assert_eq!((p.win_start, p.win_end), (a, b));
                } else if p.current.is_some() {
                    recovered += 1;
                    assert!(p.win_start >= a && p.win_end <= b && p.win_end-p.win_start >= 3);
                    assert_eq!(p.win_end-p.win_start, b-a-1);
                    assert!(cur.covers(p.win_start,p.win_end));
                    assert_eq!(p.current,p.mean);
                    assert_eq!(p.pace,Some(super::Pace::Near));
                }
            }
        }
    }
    eprintln!("window grid n={n}, recovered={recovered}");
    assert!(recovered > 0);
}

#[test]
fn local_pace_mad_sample_sd_and_floors() {
    use super::Pace::*;
    let point = |v: &[f64]| {
        let runs = v
            .iter()
            .enumerate()
            .map(|(i, x)| (i as u64, test_trace(&[*x])))
            .collect::<Vec<_>>();
        super::local_pace::compute(&runs, &AtomicBool::new(false)).unwrap()[0]
    };
    let p = point(&[1., 2., 3., 4., 3.]);
    assert_eq!((p.win_start, p.win_end), (0, 1));
    assert!((p.margin - 0.7413).abs() < 1e-10);
    assert!((point(&[1., 1., 4., 3.]).margin - 3f64.sqrt() / 2.).abs() < 1e-10);
    assert_eq!(point(&[-100.; 4]).margin, 5.);
    assert_eq!(point(&[0.01; 4]).margin, 0.005);
    assert_eq!(point(&[1., 1., 1., 1.5000000001]).pace, Some(Near));
    assert_eq!(point(&[1., 1., 1., 1.50001]).pace, Some(Above));
    assert_eq!(point(&[1., 1., 1., 0.49]).pace, Some(Below));
}

#[test]
fn local_pace_smooths_only_mild_isolated_valid_flips() {
    use super::{local_pace, Pace::*};
    let runs = (0..4)
        .map(|i| (i, test_trace(&[1.; 11])))
        .collect::<Vec<_>>();
    let mut p = local_pace::compute(&runs, &AtomicBool::new(false)).unwrap();
    for i in [1, 3, 5, 6, 9] {
        p[i].pace = Some(Above);
        p[i].current = Some(p[i].mean.unwrap() + p[i].margin * if i == 3 { 1.36 } else { 1.3 });
    }
    p[8].pace = None;
    local_pace::smooth(&mut p);
    assert_eq!(p[1].pace, Some(Near));
    assert_eq!(p[8].pace, None);
    for i in [3, 5, 6, 9] {
        assert_eq!(p[i].pace, Some(Above));
    }
}

#[test]
fn neutral_window_between_two_fast_or_two_slow_windows_stays_neutral() {
    use super::{local_pace, Pace::*};
    for (side_score, expected_side) in [(2., Above), (0., Below)] {
        let mut runs: Vec<_> = (0..3).map(|i| (i, test_trace(&[1.; 10]))).collect();
        let mut current = [1.; 10];
        current[1] = side_score;
        current[7] = side_score;
        runs.push((3, test_trace(&current)));
        let p = local_pace::compute(&runs, &AtomicBool::new(false)).unwrap();
        assert_eq!((p[4].win_start, p[4].win_end), (2, 7));
        assert_eq!((p[4].current, p[4].mean), (Some(5.), Some(5.)));
        assert_eq!((p[3].pace, p[4].pace, p[5].pace),
                   (Some(expected_side), Some(Near), Some(expected_side)));
    }
}

#[test]
fn winning_sector_follows_real_original_pb_and_requires_coverage() {
    let stop = AtomicBool::new(false);
    let mut runs = vec![
        (1, test_trace(&[2.; 10])),
        (2, test_trace(&[1.; 10])),
        (3, test_trace(&[20., 0., 0., 0., 0., 0., 0., 0., 0., 0.])),
        (4, test_trace(&[2., 2., 2., 6., 5., 2., 2., 2., 2., 1.])),
    ];
    let r = super::review(&runs, &stop).unwrap();
    let w = r.winning_sector.unwrap();
    assert_eq!((w.start, w.end), (3, 5));
    assert_eq!(
        (
            w.current_pts,
            w.prior_pb_pts,
            w.advantage,
            w.total_pb_margin
        ),
        (11., 4., 7., 6.)
    );
    assert_eq!(w.share, 7. / 6.);
    assert_eq!(r.overall_pb.unwrap().record.unwrap().attempts, 2);
    for i in [0, 3] {
        let mut partial = runs.clone();
        partial[i].1.gap_prefix = Default::default();
        std::sync::Arc::make_mut(&mut partial[i].1.covered)[8] = false;
        assert!(super::review(&partial, &stop)
            .unwrap()
            .winning_sector
            .is_none());
    }
    runs[3].1 = test_trace(&[2.; 10]);
    let tie = super::review(&runs, &stop).unwrap();
    assert!(tie.overall_pb.is_none() && tie.winning_sector.is_none());
    assert!(competitive::winning_sector(&test_trace(&[4.]), &test_trace(&[1.])).is_none());
}

#[test]
fn all_purple_needs_three_observed_strict_records_even_before_min_prior() {
    let stop = AtomicBool::new(false);
    let mut runs = vec![
        (1, test_trace(&[1., 1., 1.])),
        (2, test_trace(&[2., 2., 2.])),
    ];
    let first = super::review(&runs[..1], &stop).unwrap();
    assert!(!first.all_purple && first.overall_pb.is_none());
    let r = super::review(&runs, &stop).unwrap();
    assert!(r.all_purple && r.highlights.is_empty());
    assert_eq!(r.overall_pb.unwrap().prior_n, 1);
    assert!(r.sectors.iter().all(|s| s.is_pb && s.record.is_none()));
    for i in 0..3 {
        let mut values = [2.; 3];
        values[i] = 1.;
        runs[1].1 = test_trace(&values);
        let tie = super::review(&runs, &stop).unwrap();
        assert!(!tie.all_purple && !tie.sectors[i].is_pb);
        runs[1].1 = test_trace(&[2.; 3]);
        for j in [0, 1] {
            let mut gap = runs.clone();
            gap[j].1.gap_prefix = Default::default();
            std::sync::Arc::make_mut(&mut gap[j].1.covered)[i] = false;
            let r = super::review(&gap, &stop).unwrap();
            assert!(!r.all_purple && !r.sectors[i].is_pb);
        }
    }
}

/// Optional end-to-end model diagnostic on synthetic chronological games (no disk or UI).
/// Initialization, conditional/merged achievements and all quiet runs remain in the denominator.
#[test]
#[ignore = "合成长序列反馈预算离线诊断，按需使用 --ignored --nocapture 运行"]
fn chronological_feedback_budget() {
    use super::{review, HighlightKind};
    use std::{collections::BTreeMap, hint::black_box, time::Instant};
    let stop = AtomicBool::new(false);
    let mut seed = 123829;
    let mut runs = vec![];
    let mut kinds = BTreeMap::new();
    let mut lengths = vec![];
    let mut empty = 0;
    let mut printed = 0;
    let mut historic_count = 0;
    let mut recent_count = 0;
    let mut exceptional_count = 0;
    for i in 0..180 {
        // Distinct simulated periods: practice, plateau, decline, then stable improvement.
        let rate: f64 = if i < 35 {
            8. + (i as f64) * 0.06
        } else if i < 100 {
            10.
        } else if i < 120 {
            7.
        } else {
            11.
        };
        let mut carry = 0.;
        let vals: Vec<_> = (0..60)
            .map(|s| {
                let z = (next(&mut seed) % 1000) as f64 / 1000. - 0.5;
                carry = 0.55 * carry + z * 5.;
                ((rate
                    + carry
                    + if i % 23 == 16 && (21..33).contains(&s) {
                        3.2
                    } else {
                        0.
                    })
                    * 10.)
                    .round()
                    / 10.
            })
            .collect();
        runs.push((
            1_700_000_000_000 + (i as u64) * 14_400_000,
            test_trace(&vals),
        ));
        let r = review(&runs, &stop).unwrap();
        assert!(r.highlights.len() <= 3);
        if r.highlights.is_empty() {
            empty += 1
        }
        if let Some(s) = r.displayed_record() {
            lengths.push(s.end - s.start)
        }
        for h in &r.highlights {
            let label = match h.kind {
                HighlightKind::Overall => "overall",
                HighlightKind::AllTime => "all_time",
                HighlightKind::Recent => "recent",
                HighlightKind::Exceptional => "exceptional",
                HighlightKind::Fixed(_) => "fixed",
                HighlightKind::Progress(_) => "progress",
                HighlightKind::Bottleneck => "bottleneck",
            };
            *kinds.entry(label).or_insert(0usize) += 1;
            match h.kind {
                HighlightKind::AllTime | HighlightKind::Overall => historic_count += 1,
                HighlightKind::Recent => recent_count += 1,
                HighlightKind::Exceptional => exceptional_count += 1,
                _ => {}
            }
        }
        if printed < 3 && i >= 40 && !r.highlights.is_empty() {
            eprintln!(
                "SIM_EXAMPLE run={} prior={} actual={:.1} theory_before={:?} {:?}",
                i + 1,
                r.prior,
                r.actual,
                r.theory_before,
                r.highlights
            );
            printed += 1;
        }
    }
    lengths.sort_unstable();
    eprintln!("SIM_REPLAY n={} visible_counts={kinds:?} no_feedback={} hist_shown={historic_count} recent_shown={recent_count} excellent_shown={exceptional_count} n_shown_hist={} one_sec={} median_len={:?}",runs.len(),empty,lengths.len(),lengths.iter().filter(|&&l|l==1).count(),lengths.get(lengths.len()/2));
    for (n, d) in [(100, 60), (1000, 60), (128, 300), (8, 3600)] {
        let runs: Vec<_> = (0..n)
            .map(|i| {
                let vals: Vec<_> = (0..d)
                    .map(|_| (next(&mut seed) % 101) as f64 / 4. - 3.)
                    .collect();
                (1_700_000_000_000 + i as u64 * 90_000, test_trace(&vals))
            })
            .collect();
        let t = Instant::now();
        let result = review(&runs, &stop).unwrap();
        let cold = t.elapsed().as_micros();
        let t = Instant::now();
        black_box(review(&runs, &stop).unwrap());
        eprintln!(
            "FULL_REVIEW n={n} d={d} cold_us={cold} warm_us={} highlights={}",
            t.elapsed().as_micros(),
            result.highlights.len()
        );
    }
}

#[test]
fn winning_sector_and_all_time_stint_can_share_the_exact_59_second_span() {
    let mut old = vec![10.; 60];
    old[59] = 100.;
    let mut new = vec![11.; 60];
    new[59] = 50.;
    let runs = vec![(1, test_trace(&old)), (2, test_trace(&old)),
                    (3, test_trace(&old)), (4, test_trace(&new))];
    let r = super::review(&runs, &AtomicBool::new(false)).unwrap();
    let record = r.record_stint.unwrap();
    let win = r.winning_sector.unwrap();
    assert_eq!((record.start, record.end), (0, 59));
    assert_eq!((win.start, win.end), (record.start, record.end));
    assert_eq!((win.advantage, win.total_pb_margin), (59., 9.));
}
