//! Display-only monotone interpolation of one contiguous run of uniform one-second
//! anchors. Callers handle breaks and irregular endpoints; hovered values remain native.
pub(super) fn curve(anchors: &[[f32; 2]], steps: usize) -> Vec<[f32; 2]> {
    if anchors.len() < 3 || steps <= 1 {
        return anchors.to_vec();
    }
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
    use super::curve;
    fn points(ys: &[f32]) -> Vec<[f32; 2]> {
        ys.iter()
            .enumerate()
            .map(|(i, &y)| [i as f32 + 0.5, y])
            .collect()
    }
    #[test]
    fn interpolation_never_moves_knots_or_overshoots_even_near_extrema() {
        let vals = [0., 0.0001, 20., 53., 99.9999, 100.];
        for &a in &vals {
            for &b in &vals {
                for &c in &vals {
                    for &d in &vals {
                        let raw = points(&[a, b, c, d]);
                        let line = curve(&raw, 8);
                        assert_eq!(line.len(), 25);
                        for (i, w) in raw.windows(2).enumerate() {
                            let segment = &line[i * 8..=(i + 1) * 8];
                            assert_eq!(segment[0], w[0]);
                            assert_eq!(segment[8], w[1]);
                            for p in segment.windows(2) {
                                assert!(p[0][0] < p[1][0]);
                                assert!(if w[0][1] <= w[1][1] {
                                    p[0][1] <= p[1][1]
                                } else {
                                    p[0][1] >= p[1][1]
                                });
                            }
                        }
                    }
                }
            }
        }
        assert!(curve(&points(&[0., 100., 0.]), 8)[4][1] > 50.);
    }
    #[test]
    fn trivial_runs_and_low_resolution_need_no_interpolation() {
        for v in [vec![], vec![[1., 25.]], points(&[10., 40.])] {
            assert_eq!(curve(&v, 8), v);
        }
        let v = points(&[40., 20., 30.]);
        for n in [0, 1] {
            assert_eq!(curve(&v, n), v);
        }
    }
}
