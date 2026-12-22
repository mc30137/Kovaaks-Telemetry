//! Differential same-clock oracle. Never use an optimized prefix or a historical
//! maximum at another position to construct the expected result.
use super::{competitive::local_highlights, test_trace, HighlightKind};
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
fn got(rows: &[Vec<f64>], recent: usize) -> Vec<super::Highlight> {
    let runs: Vec<_> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| (i as u64, test_trace(r)))
        .collect();
    local_highlights(&runs, recent, &AtomicBool::new(false))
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
    let h = local_highlights(&tr, 3, &AtomicBool::new(false)).unwrap().0;
    assert!(
        h.iter().all(|v| v.end <= 5),
        "current missing tick in winning interval: {h:?}"
    );
    assert_eq!(ranges(&h, HighlightKind::AllTime), Some((4, 5, 7., 1.)));
    let cancel = AtomicBool::new(true);
    assert!(local_highlights(&tr, 3, &cancel).is_none());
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
            .map(|_| (0..d).map(|_| next(&mut rng) % 7 != 0).collect())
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
        let result = local_highlights(&tr, 4, &AtomicBool::new(false)).unwrap().0;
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

/// Optional end-to-end model diagnostic on synthetic chronological games (no disk or UI).
/// Initialization, conditional/merged achievements and all quiet runs remain in the denominator.
#[test]
#[ignore]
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
