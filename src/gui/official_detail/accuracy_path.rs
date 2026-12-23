//! Display geometry only. Tooltip values, scores and comparisons stay at real anchors.

/// Each input is (bucket second, observed percentage, independent single-second bucket).
/// Each output path contains [fractional second, percent] vertices; a length-one path
/// is a marker. Missing/invalid observations split paths. An aggregate with a valid
/// endpoint can be marked, but neither neighbor may be joined to that endpoint.
/// Inputs are in display order; a jump, duplicate or reversed second starts a new path.
/// Pass zero pixels/second for original polylines with no interpolation.
pub(super) fn display_runs(
    samples: impl IntoIterator<Item = (u32, Option<f32>, bool)>,
    pixels_per_second: f32,
) -> Vec<Vec<[f32; 2]>> {
    // In a compact 60s plot one second is only ~4 screen units. Keep at
    // least one interior vertex there, but leave sub-2-unit spans straight.
    let steps = if pixels_per_second.is_finite() {
        (pixels_per_second / 2.).ceil().clamp(1., 8.) as usize
    } else {
        1
    };
    let mut paths: Vec<Vec<[f32; 2]>> = Vec::new();
    let mut next_second = None;
    for (sec, value, independent) in samples {
        let Some(y) = value.filter(|v| (0.0..=100.0).contains(v)) else {
            next_second = None;
            continue;
        };
        let p = [sec as f32, y];
        if independent && next_second == Some(sec) {
            // next_second is only set after a valid point was put in a path.
            paths.last_mut().unwrap().push(p);
        } else {
            paths.push(vec![p]);
        }
        next_second = if independent {
            sec.checked_add(1)
        } else {
            None
        };
    }
    if steps > 1 {
        for path in &mut paths {
            if path.len() > 2 {
                *path = curve(path, steps);
            }
        }
    }
    paths
}

fn curve(anchors: &[[f32; 2]], steps: usize) -> Vec<[f32; 2]> {
    let mut out = Vec::with_capacity(1 + (anchors.len() - 1) * steps);
    out.push(anchors[0]);
    let delta = |i: usize| f64::from(anchors[i + 1][1]) - f64::from(anchors[i][1]);
    let mut m0 = delta(0);
    for (i, pair) in anchors.windows(2).enumerate() {
        let dy = delta(i);
        let m1 = if i + 2 == anchors.len() {
            dy // One-sided secant at a path endpoint.
        } else {
            let next = delta(i + 1);
            // Uniform one-second knots: harmonic mean tangents, zero at extrema.
            // Each tangent has the secant's sign and is at most twice its magnitude.
            if dy * next <= 0. {
                0.
            } else {
                2. * dy * next / (dy + next)
            }
        };
        for k in 1..steps {
            let t = k as f64 / steps as f64;
            let r = 1. - t;
            let y = f64::from(pair[0][1]) + t * (t * (3. - 2. * t) * dy + r * (r * m0 - t * m1));
            out.push([pair[0][0] + t as f32, y as f32]);
        }
        out.push(pair[1]); // Preserve the actual endpoint bit-for-bit.
        m0 = m1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::display_runs;

    fn points(v: &[f32]) -> impl Iterator<Item = (u32, Option<f32>, bool)> + '_ {
        v.iter()
            .enumerate()
            .map(|(i, &a)| (i as u32, Some(a), true))
    }

    #[test]
    fn monotone_on_each_interval_and_hits_raw_extremes_exactly() {
        // Enumerate ramps, plateaus, reversals and nearly equal percentages.
        let vals = [0., 0.0001, 20., 53., 99.9999, 100.];
        for &a in &vals {
            for &b in &vals {
                for &c in &vals {
                    for &d in &vals {
                        let v = [a, b, c, d];
                        let runs = display_runs(points(&v), 90.);
                        let p = &runs[0];
                        assert_eq!(p.len(), 25);
                        for i in 0..3 {
                            assert_eq!(p[i * 8], [i as f32, v[i]]);
                            assert_eq!(p[(i + 1) * 8], [(i + 1) as f32, v[i + 1]]);
                            for edge in p[i * 8..=(i + 1) * 8].windows(2) {
                                assert!(edge[0][0] < edge[1][0]);
                                let (y0, y1) = (edge[0][1], edge[1][1]);
                                if v[i] <= v[i + 1] {
                                    assert!(y0 <= y1)
                                } else {
                                    assert!(y0 >= y1)
                                }
                            }
                        }
                    }
                }
            }
        }
        let p = display_runs(points(&[0., 100., 0.]), 40.);
        assert!(p[0][4][1] > 50.); // Smooth at the peak, not a densified straight line.
    }

    #[test]
    fn gaps_and_aggregation_split_both_sides_and_preserve_singletons() {
        let pts = [
            (0, Some(20.), true),
            (1, None, true),
            (2, Some(40.), true),
            (3, Some(75.), false),
            (4, Some(50.), true),
            (5, Some(60.), true),
            (7, Some(30.), true),
            (7, Some(85.), true),
            (6, Some(20.), true),
        ];
        let paths = display_runs(pts, 40.);
        assert_eq!(
            paths,
            vec![
                vec![[0., 20.]],
                vec![[2., 40.]],
                vec![[3., 75.]],
                vec![[4., 50.], [5., 60.]],
                vec![[7., 30.]],
                vec![[7., 85.]],
                vec![[6., 20.]],
            ]
        );
        let invalid = [0., f32::NAN, 25., 100.01, 40., -0.01, 75., f32::INFINITY];
        let paths = display_runs(points(&invalid), 90.);
        assert_eq!(
            paths,
            vec![
                vec![[0., 0.]],
                vec![[2., 25.]],
                vec![[4., 40.]],
                vec![[6., 75.]]
            ]
        );
        assert!(display_runs(points(&[]), 100.).is_empty());
    }

    #[test]
    fn full_minute_retains_a_visible_bend_on_narrow_and_wide_plots() {
        let v: Vec<f32> = (0..60)
            .map(|sec| if sec % 2 == 0 { 0. } else { 100. })
            .collect();
        // Effective plot widths, after margins / axes (not whole window widths).
        for (plot_width, steps) in [(225., 2), (265., 3), (650., 6)] {
            let runs = display_runs(points(&v), plot_width / 59.);
            let run = &runs[0];
            assert_eq!(run.len(), 1 + 59 * steps);
            // Merely subdividing a straight edge would have y == 100 * x here.
            assert!(run[1][1] > 100. * run[1][0] + 1.);
            for (sec, &raw) in v.iter().enumerate() {
                assert_eq!(run[sec * steps], [sec as f32, raw]);
            }
        }
    }

    #[test]
    fn pixel_budget_stays_linear_and_zero_keeps_exact_polyline() {
        let n = 65_000;
        let v: Vec<f32> = (0..n).map(|i| (i % 101) as f32).collect();
        for (px, steps) in [
            (0., 1),
            (-1., 1),
            (f32::NAN, 1),
            (2., 1),
            (4., 2),
            (10., 5),
            (2000., 8),
        ] {
            let p = display_runs(points(&v), px);
            assert_eq!(p.len(), 1);
            assert_eq!(p[0].len(), 1 + (n - 1) * steps);
            for (i, &y) in v.iter().enumerate() {
                assert_eq!(p[0][i * steps], [i as f32, y]);
            }
        }
    }
}
