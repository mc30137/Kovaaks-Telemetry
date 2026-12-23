//! Offline estimates on the native replay clock. Partial windows never span a break.
const HALF_MS: u32 = 40;
const STEP_MS: u32 = 50;
const AMBIGUOUS_DEG: f64 = 45.0;

#[derive(Clone, Copy, Debug)]
pub(crate) struct ViewPoint {
    pub(crate) t_ms: u32,
    pub(crate) mean: f32,
    pub(crate) peak: f32,
    pub(crate) start_ms: f32,
    pub(crate) end_ms: f32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Jump {
    pub(crate) start_ms: u32,
    pub(crate) end_ms: u32,
    pub(crate) observed_deg_s: f32,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct ViewSpeed {
    pub(crate) segments: Vec<Vec<ViewPoint>>,
    pub(crate) jumps: Vec<Jump>,
    pub(crate) max_mean: f32,
    pub(crate) p98_mean: f32,
    pub(super) start_utc_ms: i64,
    pub(super) kill_ms: Vec<u32>,
}

impl ViewSpeed {
    /// No extrapolation at the ends or across missing evidence, even with a nearby sample.
    pub(crate) fn nearest(&self, t_ms: u32) -> Option<&ViewPoint> {
        let i = self
            .segments
            .partition_point(|s| s.last().is_none_or(|p| p.t_ms < t_ms));
        let run = self.segments.get(i)?;
        if t_ms < run.first()?.t_ms {
            return None;
        }
        let j = run.partition_point(|p| p.t_ms < t_ms);
        run.get(j.saturating_sub(1))
            .into_iter()
            .chain(run.get(j))
            .min_by_key(|p| p.t_ms.abs_diff(t_ms))
    }
}
#[derive(Clone, Copy)]
pub(super) struct Pose {
    pub t: u32,
    pub pitch: i16,
    pub yaw: i16,
    // False for encoded bridge/invalid rows; invalidity applies on both sides.
    pub valid: bool,
}

fn vector(p: Pose) -> [f64; 3] {
    let (sp, cp) = (f64::from(p.pitch) * 0.01).to_radians().sin_cos();
    let (sy, cy) = (f64::from(p.yaw) * 0.01).to_radians().sin_cos();
    [cp * cy, cp * sy, sp]
}
fn angle(x: [f64; 3], y: [f64; 3]) -> f64 {
    let cross = [
        x[1] * y[2] - x[2] * y[1],
        x[2] * y[0] - x[0] * y[2],
        x[0] * y[1] - x[1] * y[0],
    ];
    let norm = cross[0].hypot(cross[1]).hypot(cross[2]);
    let dot = x[0] * y[0] + x[1] * y[1] + x[2] * y[2];
    norm.atan2(dot.clamp(-1., 1.)).to_degrees()
}
#[derive(Clone, Copy)]
struct Interval {
    a: u32,
    b: u32,
    rate: f64,
}
fn emit(run: &[Interval], out: &mut Vec<Vec<ViewPoint>>) {
    let (Some(first), Some(last)) = (run.first(), run.last()) else {
        return;
    };
    let mut samples = Vec::new();
    // Iterate only contiguous *observed* spans. A corrupted huge duration never allocates a dense grid.
    let Some(mut t) = first
        .a
        .checked_add(STEP_MS - 1)
        .and_then(|a| (a / STEP_MS).checked_mul(STEP_MS))
    else {
        return;
    };
    let mut i = 0;
    while t <= last.b {
        let l = t.saturating_sub(HALF_MS).max(first.a);
        let r = t.saturating_add(HALF_MS).min(last.b);
        if r.saturating_sub(l) >= HALF_MS {
            while i < run.len() && run[i].b <= l {
                i += 1;
            }
            let (mut sum, mut peak) = (0., 0.0_f64);
            for v in &run[i..] {
                if v.a >= r {
                    break;
                }
                let ms = v.b.min(r) - v.a.max(l);
                sum += v.rate * f64::from(ms);
                peak = peak.max(v.rate);
            }
            samples.push(ViewPoint {
                t_ms: t,
                mean: (sum / f64::from(r - l)) as f32,
                peak: peak as f32,
                start_ms: l as f32,
                end_ms: r as f32,
            });
        }
        let Some(next) = t.checked_add(STEP_MS) else {
            break;
        };
        t = next;
    }
    if !samples.is_empty() {
        out.push(samples);
    }
}
pub(super) fn estimate(source: impl IntoIterator<Item = Pose>) -> ViewSpeed {
    let mut a: Vec<Pose> = Vec::new();
    for mut f in source {
        f.valid &= f.pitch.unsigned_abs() <= 9000 && f.yaw.unsigned_abs() <= 18000;
        if let Some(p) = a.last_mut() {
            if p.t > f.t {
                return ViewSpeed::default();
            }
            if p.t == f.t {
                let equiv = p.pitch == f.pitch
                    && (p.yaw == f.yaw
                        || p.pitch.unsigned_abs() == 9000
                        || (p.yaw.unsigned_abs() == 18000 && f.yaw.unsigned_abs() == 18000));
                p.valid = p.valid && f.valid && equiv;
                continue;
            }
        }
        a.push(f);
    }
    let mut dt: Vec<_> = a
        .windows(2)
        .map(|w| w[1].t - w[0].t)
        .filter(|&t| (1..100).contains(&t))
        .collect();
    let mid = dt.len().saturating_sub(1) / 2;
    let nominal = if dt.is_empty() {
        8
    } else {
        *dt.select_nth_unstable(mid).1
    };
    let max_gap = (5 * nominal).clamp(20, 100);
    let mut out = ViewSpeed::default();
    let mut run = Vec::new();
    let mut prev = None;
    for p in a {
        let current = p.valid.then(|| vector(p));
        if let (Some((t, v)), Some(w)) = (prev, current) {
            let elapsed = p.t - t;
            if elapsed <= max_gap {
                let arc = angle(v, w);
                let rate = arc * 1000. / f64::from(elapsed);
                if arc <= AMBIGUOUS_DEG {
                    run.push(Interval { a: t, b: p.t, rate });
                    prev = Some((p.t, w));
                    continue;
                }
                out.jumps.push(Jump {
                    start_ms: t,
                    end_ms: p.t,
                    observed_deg_s: rate as f32,
                });
            }
        }
        emit(&run, &mut out.segments);
        run.clear();
        prev = current.map(|v| (p.t, v));
    }
    emit(&run, &mut out.segments);
    // Never let a valid one-sided half-window touching an unverified snap masquerade as a centered point.
    // Gaps on the other hand get their actual (shorter) window bounds.
    if !out.jumps.is_empty() {
        let mut j = 0;
        for r in &mut out.segments {
            r.retain(|p| {
                let a = p.t_ms.saturating_sub(HALF_MS);
                let b = p.t_ms.saturating_add(HALF_MS);
                while j < out.jumps.len() && out.jumps[j].end_ms <= a {
                    j += 1;
                }
                j >= out.jumps.len() || out.jumps[j].start_ms >= b
            });
        }
        out.segments.retain(|r| !r.is_empty());
    }
    let mut levels: Vec<_> = out.segments.iter().flatten().map(|p| p.mean).collect();
    if !levels.is_empty() {
        out.max_mean = levels.iter().copied().fold(0.0_f32, f32::max);
        let idx = (levels.len() - 1) * 98 / 100;
        out.p98_mean = *levels.select_nth_unstable_by(idx, f32::total_cmp).1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn pose(t: u32, pitch: i16, yaw: i16) -> Pose {
        Pose {
            t,
            pitch,
            yaw,
            valid: true,
        }
    }
    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-4, "{a} vs {b}");
    }
    fn zeros() -> Vec<Pose> {
        (0..=100).map(|i| pose(i * 8, 0, 0)).collect()
    }
    fn at(v: &ViewSpeed, t: u32) -> Option<&ViewPoint> {
        v.segments.iter().flatten().find(|p| p.t_ms == t)
    }
    #[test]
    fn antipodes_wrap_zenith_and_compound() {
        let sep = |p, y, u, v| angle(vector(pose(0, p, y)), vector(pose(1, u, v)));
        near(sep(0, 17900, 0, -17900), 2.);
        near(sep(9000, 0, 9000, 16000), 0.);
        near(sep(0, 0, 0, 18000), 180.);
        near(sep(4500, 0, 4500, 9000), 60.);
    }
    #[test]
    fn unequal_intervals_are_time_weighted() {
        let mut ts = vec![0u32];
        for i in 0..100 {
            ts.push(ts.last().copied().unwrap() + 6 + (i * 17) % 7);
        }
        let x = estimate(ts.iter().map(|&t| pose(t, 0, (t * 15) as i16)));
        for p in x.segments.iter().flatten() {
            near(p.mean.into(), 150.);
            near(p.peak.into(), 150.);
        }
        near(at(&x, 0).unwrap().end_ms.into(), 40.);
    }
    #[test]
    fn zero_missing_and_pause_distinct() {
        let mut z = zeros();
        z.retain(|p| p.t < 240 || p.t > 480);
        let x = estimate(z);
        near(at(&x, 150).unwrap().mean.into(), 0.);
        assert!(at(&x, 400).is_none());
        assert_eq!(x.segments.len(), 2);
    }
    #[test]
    fn conflicting_stamp_invalidates_both_sides() {
        let mut z = zeros();
        z.insert(51, pose(400, 0, 900));
        let x = estimate(z);
        assert!(at(&x, 400).is_none());
        assert_eq!(x.segments.len(), 2);
    }
    #[test]
    fn same_stamp_around_yaw_boundary_is_equivalent() {
        let mut z = zeros();
        for p in &mut z {
            p.yaw = 18000;
        }
        z.insert(51, pose(400, 0, -18000));
        let x = estimate(z);
        assert_eq!(x.segments.len(), 1);
        near(at(&x, 400).unwrap().mean.into(), 0.);
    }
    #[test]
    fn invalid_and_reversed_inputs_do_not_close_a_gap() {
        let mut z = zeros();
        z[50].pitch = 10000;
        let x = estimate(z);
        assert!(at(&x, 400).is_none());
        let x = estimate([pose(50, 0, 0), pose(40, 0, 0)]);
        assert!(x.segments.is_empty());
    }
    #[test]
    fn large_snap_is_flagged_not_clamped() {
        let mut z = zeros();
        for p in &mut z[50..] {
            p.yaw = 9000;
        }
        let x = estimate(z);
        assert_eq!(x.jumps.len(), 1);
        near(x.jumps[0].observed_deg_s.into(), 11250.);
        assert!(at(&x, 400).is_none());
        near(at(&x, 600).unwrap().mean.into(), 0.);
    }
    #[test]
    fn invalid_bridge_with_short_residual_does_not_become_a_flick() {
        let mut z = zeros();
        z.push(Pose {
            valid: false,
            ..pose(66335, 0, 0)
        });
        z.push(pose(66339, 0, 6000));
        for i in 1..15 {
            z.push(pose(66339 + i * 8, 0, 6000));
        }
        let x = estimate(z);
        assert!(x.jumps.is_empty());
        assert!(x.segments.iter().flatten().all(|p| p.peak == 0.));
    }
    #[test]
    fn preserve_peak_in_readout_not_smoothed_line() {
        let mut z = zeros();
        for p in &mut z[50..] {
            p.yaw = 800;
        }
        let x = estimate(z);
        let p = at(&x, 400).unwrap();
        near(p.mean.into(), 100.);
        near(p.peak.into(), 1000.);
    }
    #[test]
    fn nearest_and_axis_from_certified_points_only() {
        let mut z = zeros();
        z.retain(|p| p.t < 240 || p.t > 480);
        let x = estimate(z);
        assert!(x.nearest(400).is_none());
        assert_eq!(x.nearest(68).unwrap().t_ms, 50);
        assert!(x.nearest(1000).is_none());
        assert_eq!(x.max_mean, 0.);
        assert_eq!(x.p98_mean, 0.);
    }
    #[test]
    fn untrusted_long_elapsed_time_cost_scales_with_samples() {
        let x = estimate([
            pose(0, 0, 0),
            pose(u32::MAX - 2, 0, 0),
            pose(u32::MAX - 1, 0, 0),
        ]);
        assert!(x.segments.is_empty());
    }
}
