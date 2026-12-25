//! Settlement-only rate estimates from signed score increments. The source intervals
//! determine the timing resolution: sampling the display every 50 ms adds no events.
use crate::collector::perf_watcher::PerfDecodedRun;
use crate::gui::official_history::HistoryRunRow;
use crate::gui::score_sectors::scores_match;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScoreBin {
    pub start_s: f64,
    pub end_s: f64,
    pub delta: Option<f64>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct SpmPoint {
    pub value: f64,
    pub start_s: f64,
    pub end_s: f64,
}

pub(crate) fn equivalent_score(actual: f64, duration_s: f64) -> Option<f64> {
    let value = actual * (60.0 / duration_s);
    (duration_s.is_finite() && duration_s > 0.0 && value.is_finite()).then_some(value)
}

pub(crate) struct SpmSeries {
    duration: f64,
    bins: Vec<ScoreBin>,
}

impl SpmSeries {
    /// Ascending, nonoverlapping source bins. An explicit None or an absent interval
    /// is a gap; never bridge it. A duplicate packet must not count twice.
    pub(crate) fn try_new(duration: f64, bins: &[ScoreBin]) -> Option<Self> {
        if !duration.is_finite() || duration <= 0.0 {
            return None;
        }
        let mut b: Vec<ScoreBin> = Vec::with_capacity(bins.len());
        for &x in bins {
            if !x.start_s.is_finite()
                || !x.end_s.is_finite()
                || x.start_s < 0.0
                || x.end_s <= x.start_s
                || x.end_s > duration
                || x.delta.is_some_and(|d| !d.is_finite())
            {
                return None;
            }
            if let Some(last) = b.last() {
                if *last == x {
                    continue;
                }
                if x.start_s < last.end_s {
                    return None;
                }
            }
            b.push(x);
        }
        Some(Self { duration, bins: b })
    }

    /// C1: triangular kernel with a 2s radius and mirrored physical endpoints.
    /// Integrate the original bucket rate directly over the kernel: no discrete
    /// differentiation, interpolation overshoot, double normalization or lost point mass.
    pub(crate) fn at(&self, t: f64) -> Option<SpmPoint> {
        if !t.is_finite() || !(0.0..=self.duration).contains(&t) {
            return None;
        }
        let short = self.duration <= 3.0;
        let (a, b) = if short {
            (0.0, self.duration)
        } else {
            ((t - 2.0).max(0.0), (t + 2.0).min(self.duration))
        };
        let mut cursor = a;
        let mut y = 0.0;
        let ix = self.bins.partition_point(|x| x.end_s <= a);
        for x in self.bins[ix..].iter().take_while(|x| x.start_s < b) {
            if x.start_s > cursor {
                return None;
            }
            let lo = x.start_s.max(a);
            let hi = x.end_s.min(b);
            let width = x.end_s - x.start_s;
            let d = x.delta?;
            if short {
                y += d / self.duration;
            } else {
                let mut w = tri_weight(lo, hi, t);
                if t < 2.0 {
                    w += tri_weight(lo, hi, -t);
                }
                if self.duration - t < 2.0 {
                    w += tri_weight(lo, hi, 2.0 * self.duration - t);
                }
                y += (w / width) * d;
            }
            cursor = hi;
        }
        let value = y * 60.0;
        (cursor >= b && value.is_finite()).then_some(SpmPoint {
            value,
            start_s: a,
            end_s: b,
        })
    }
}

// Integral via trapezoids on each linear half of K(x)=max(0,1-|x|/2)/2.
// Unlike subtracting two large second primitives this does not lose late-session
// precision after a large burst. Only bins touching [t-2,t+2] are visited.
fn tri_weight(a: f64, b: f64, c: f64) -> f64 {
    let l = a.max(c - 2.0);
    let r = b.min(c + 2.0);
    if r <= l {
        return 0.0;
    }
    let k = |x: f64| (1.0 - ((x - c) * 0.5).abs()).max(0.0) * 0.5;
    let m = c.clamp(l, r);
    ((m - l) * (k(l) + k(m)) + (r - m) * (k(m) + k(r))) * 0.5
}

/// The clock is separately certified at index time against the paired CSV. Neither
/// the legacy 60s fallback nor the timestamp of the last kill proves a duration.
pub(crate) fn official_clock_and_bins(
    decoded: &PerfDecodedRun,
    row: &HistoryRunRow,
) -> Option<(f64, Vec<ScoreBin>)> {
    let ev = &decoded.chart_clock;
    let duration = ev.verified_end_s?;
    if row.is_synthetic
        || ev.paused || decoded.summary.has_pause() || row.evidence.had_pause
        || !row.score.is_finite()
        || !decoded.summary.official_score.is_finite()
        || !decoded.summary.perf_file_matched
        || !ev.score_clock_ok
        || !scores_match(
            f64::from(decoded.summary.official_score),
            f64::from(row.score),
        )
    {
        return None;
    }
    let bins = ev
        .bins
        .iter()
        .map(|s| ScoreBin {
            start_s: s.start_s,
            end_s: s.end_s,
            delta: Some(s.score_delta),
        })
        .collect();
    Some((duration, bins))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bins(ds: &[f64], dt: f64) -> Vec<ScoreBin> {
        ds.iter()
            .enumerate()
            .map(|(i, d)| ScoreBin {
                start_s: i as f64 * dt,
                end_s: (i + 1) as f64 * dt,
                delta: Some(*d),
            })
            .collect()
    }
    fn near(x: f64, y: f64) {
        assert!((x - y).abs() < 1e-6, "{x} != {y}")
    }
    #[test]
    fn same_scale_and_signed_short_round() {
        for (t, d) in [(30., 500.), (60., 1000.), (120., 2000.)] {
            near(equivalent_score(d, t).unwrap(), 1000.);
            let a = SpmSeries::try_new(t, &bins(&[d], t)).unwrap();
            for x in [0., t * 0.43, t] {
                near(a.at(x).unwrap().value, 1000.)
            }
        }
        near(equivalent_score(800., 60.).unwrap() / 1200., 2. / 3.);
        let short = SpmSeries::try_new(2., &bins(&[-3., 1.], 1.)).unwrap();
        for x in [0., 0.2, 2.] {
            near(short.at(x).unwrap().value, -60.)
        }
    }
    #[test]
    fn does_not_extrapolate_or_fill_gaps() {
        let mut xs = bins(&[0.; 10], 1.);
        xs[4].delta = None;
        xs.remove(5);
        let s = SpmSeries::try_new(10., &xs).unwrap();
        for t in [0., 1., 9., 10.] {
            near(s.at(t).unwrap().value, 0.)
        }
        for t in [-1., 3., 4., 5., 6.5, 7.9, 11., f64::NAN] {
            assert!(s.at(t).is_none())
        }
    }
    #[test]
    fn analytic_edge_spike_and_integral() {
        let mut xs = bins(&[0.; 10], 1.);
        xs[0].delta = Some(10.);
        xs[9].delta = Some(-4.);
        let s = SpmSeries::try_new(10., &xs).unwrap();
        near(s.at(0.).unwrap().value, 450.);
        near(s.at(10.).unwrap().value, -180.);
        let area: f64 = (0..1000)
            .map(|i| {
                let t = i as f64 / 100.;
                (s.at(t).unwrap().value + s.at(t + 0.01).unwrap().value) / 12000.
            })
            .sum();
        near(area, 6.);
    }
    #[test]
    fn bad_bounds_and_duplicate_policy() {
        let mut xs = bins(&[1., 2.], 1.);
        xs.insert(0, xs[0]);
        assert!(SpmSeries::try_new(2., &xs).is_some());
        xs[0].delta = Some(99.);
        assert!(SpmSeries::try_new(2., &xs).is_none());
        assert!(equivalent_score(2., f64::INFINITY).is_none());
        assert!(equivalent_score(f64::NAN, 1.).is_none());
    }
    #[test]
    fn noninteger_finish_keeps_its_true_duration() {
        let xs = [
            ScoreBin {
                start_s: 0.,
                end_s: 6.,
                delta: Some(6.),
            },
            ScoreBin {
                start_s: 6.,
                end_s: 6.714,
                delta: Some(0.714),
            },
        ];
        let s = SpmSeries::try_new(6.714, &xs).unwrap();
        near(s.at(6.714).unwrap().value, 60.);
        assert!(s.at(7.).is_none());
    }

    // Optional replay gate: the public phase-I manifest and the 31 external
    // .perf/CSV pairs are kept outside the repository. No private recordings.
    #[test]
    #[ignore = "set KVK_PUBLIC_PERF_DIR to the phase-I curated fixture directory"]
    fn public_score_replay() {
        use crate::collector::perf_watcher::{parse_perf_protobuf_with_timeline, read_history_csv};
        let root = std::path::PathBuf::from(
            std::env::var_os("KVK_PUBLIC_PERF_DIR")
                .expect("provide phase-I public fixture directory"),
        );
        let doc = std::fs::read(root.join("manifest.json")).unwrap();
        let suite: Vec<serde_json::Value> = serde_json::from_slice(&doc).unwrap();
        assert_eq!(suite.len(), 31);
        let (mut usable, mut complete) = (0, 0);
        let mut highest = 0.0_f64;
        for r in &suite {
            let path = |k: &str| root.join(r[k]["file"].as_str().unwrap());
            let d = parse_perf_protobuf_with_timeline(&path("p")).unwrap();
            let mut csv = d.summary.clone();
            let proof = read_history_csv(&path("s"), &mut csv, d.minute_clock).unwrap();
            let Some(t) = d.chart_clock.verified_end(&proof) else {
                continue;
            };
            assert!(proof.chart_score_matches);
            usable += 1;
            let b = d
                .chart_clock
                .bins
                .iter()
                .map(|r| ScoreBin {
                    start_s: r.start_s,
                    end_s: r.end_s,
                    delta: Some(r.score_delta),
                })
                .collect::<Vec<_>>();
            let curve = SpmSeries::try_new(t, &b).unwrap();
            let mut prev_t = 0.;
            let mut prev = curve.at(0.);
            let mut area = 0.;
            let mut ok = prev.is_some();
            let mut peak = f64::NEG_INFINITY;
            for i in 1..=(20. * t).ceil() as usize {
                let now = (i as f64 / 20.).min(t);
                let p = curve.at(now);
                if let (Some(a), Some(b)) = (prev, p) {
                    area += (a.value + b.value) * (now - prev_t) / 120.;
                    peak = peak.max(a.value).max(b.value);
                } else {
                    ok = false;
                }
                prev_t = now;
                prev = p;
            }
            if r["id"].as_str() == Some("pub-20") {
                near(
                    equivalent_score(f64::from(csv.official_score), t).unwrap(),
                    744.,
                );
                near(peak, 902.7);
            }
            if ok {
                complete += 1;
                let official = f64::from(csv.official_score);
                highest = highest.max(100. * (area - official).abs() / official.abs().max(1.));
            }
        }
        assert_eq!((usable, complete), (26, 21));
        assert!(highest < 0.000002, "worst score integral error {highest}%");
    }
}
