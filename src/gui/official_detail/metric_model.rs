//! Read-only chart model. Build once per selected certified source; never derive new packets.
use super::{counts, spm};
use crate::collector::perf_watcher::{
    PerfChartBin, PerfDecodedRun, PerfMergedCountCandidate, TickCoverage,
};
use crate::gui::official_history::HistoryRunRow;
use eframe::egui;
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
pub(super) struct ScoreKnot {
    pub t: f64,
    pub actual: f64,
    pub join: bool,
}
#[derive(Default)]
pub(super) struct Model {
    pub duration: Option<f64>,
    pub score: Vec<ScoreKnot>,
    pub spm: Vec<(f64, Option<spm::SpmPoint>)>,
    pub counts: Vec<counts::CountPoint>,
    pub cumulative: Vec<(f64, Option<f64>)>,
    pub bounds: (f32, f32),
    pub rate_max: f32,
    pub rate_p98: f32,
    pub count_merged_spans: usize,
}
impl Model {
    pub fn build(d: &PerfDecodedRun, r: &HistoryRunRow) -> Self {
        let verified = spm::official_clock_and_bins(d, r);
        let e = &d.chart_clock;
        let duration = e.verified_end_s.filter(|v| {
            v.is_finite() && *v > 0.0 && !e.paused && d.summary.perf_file_matched && !r.is_synthetic
        });
        let counts = counts::series(d, d.chart_clock.verified_end_s);
        let count_merged_spans = counts.iter().filter(|p| p.is_merged_span).count();
        let rate_max = counts.iter().filter_map(|p| p.rate).fold(1f64, f64::max) as f32;
        let mut rates = counts.iter().filter_map(|v| v.rate).collect::<Vec<_>>();
        rates.sort_by(f64::total_cmp);
        let rate_p98 = rates
            .get((rates.len().saturating_sub(1) * 98) / 100)
            .copied()
            .unwrap_or(1.) as f32;
        let mut out = Self {
            duration,
            counts,
            cumulative: counts::cumulative(d),
            rate_max,
            rate_p98,
            count_merged_spans,
            bounds: (0., 1.),
            ..Self::default()
        };
        if let Some((t, bins)) = verified {
            if let Some(s) = spm::SpmSeries::try_new(t, &bins) {
                // A complete chart never needs unbounded display-resolution storage.
                let n = (t * 20.).ceil().clamp(1., 12_000.) as usize;
                out.spm = (0..=n)
                    .map(|i| {
                        let x = if i == n {
                            t
                        } else {
                            (i as f64 / 20.).max(i as f64 * t / n as f64).min(t)
                        };
                        (x, s.at(x))
                    })
                    .collect();
                let mut acc = 0.;
                let mut end = 0.;
                out.score.push(ScoreKnot {
                    t: 0.,
                    actual: 0.,
                    join: false,
                });
                for bin in &bins {
                    let Some(delta) = bin.delta else { break };
                    if (bin.start_s - end).abs() > 1e-7 {
                        break;
                    }
                    acc += delta;
                    end = bin.end_s;
                    out.score.push(ScoreKnot {
                        t: end,
                        actual: acc,
                        join: true,
                    });
                }
                if end < t - 1e-7 {
                    // The verified final total anchors the contiguous suffix backwards.
                    // Never draw across the unknown middle, even if its net score was zero.
                    let mut right = vec![ScoreKnot {
                        t,
                        actual: f64::from(r.score),
                        join: true,
                    }];
                    let mut edge = t;
                    let mut val = f64::from(r.score);
                    for b in bins.iter().rev() {
                        if b.end_s <= end || (b.end_s - edge).abs() > 1e-7 {
                            break;
                        }
                        let Some(delta) = b.delta else { break };
                        edge = b.start_s;
                        val -= delta;
                        right.push(ScoreKnot {
                            t: edge,
                            actual: val,
                            join: true,
                        });
                    }
                    right.last_mut().unwrap().join = false;
                    out.score.extend(right.into_iter().rev());
                }
                let (mut lo, mut hi) = (0f32, 0f32);
                for v in out
                    .score
                    .iter()
                    .filter_map(|p| spm::equivalent_score(p.actual, t))
                    .chain(out.spm.iter().filter_map(|p| p.1.map(|x| x.value)))
                {
                    lo = lo.min(v as f32);
                    hi = hi.max(v as f32);
                }
                out.bounds = super::curve_data::nice_score_bounds(lo, hi);
            }
        }
        out
    }
    /// Only actual score knots count as timer boundaries. A gap's total is not a
    /// known measurement of either subinterval; never prorate by time.
    pub fn exact_at(&self, t: f64) -> Option<f64> {
        self.at(t)
            .filter(|k| (k.t - t).abs() <= 1e-7)
            .map(|k| k.actual)
    }
    pub fn thirds(&self) -> Option<[(f64, f64, Option<f64>); 3]> {
        let t = self.duration?;
        Some(std::array::from_fn(|i| {
            let a = t * (i as f64 / 3.);
            let b = t * ((i + 1) as f64 / 3.);
            (
                a,
                b,
                self.exact_at(a).zip(self.exact_at(b)).map(|(x, y)| y - x),
            )
        }))
    }
    pub fn at(&self, t: f64) -> Option<ScoreKnot> {
        if !t.is_finite() || t < 0. || self.duration.is_none_or(|d| t > d + 1e-7) {
            return None;
        }
        let i = self
            .score
            .partition_point(|p| p.t <= t + 1e-8)
            .checked_sub(1)?;
        let p = self.score[i];
        if self.score.get(i + 1).is_some_and(|n| !n.join) && t > p.t + 1e-7 {
            None
        } else {
            Some(p)
        }
    }
}
#[derive(Clone, PartialEq, Eq)]
struct TimingEvidence {
    end: Option<u64>,
    score_clock: bool,
    synthetic: bool,
    row_score: u32,
    official_score: u32,
    matched: bool,
    paused: bool,
    fire_conflict: bool,
    hit_conflict: bool,
    fired: u32,
    hits: u32,
    tick_coverage: TickCoverage,
    counts_reconciled_no_pause: bool,
}
#[derive(Clone)]
struct Memo {
    id: egui::Id,
    bins: Arc<[PerfChartBin]>,
    merged_candidates: Arc<[PerfMergedCountCandidate]>,
    flags: TimingEvidence,
    result: Arc<Model>,
}
pub(super) fn cached(ui: &egui::Ui, d: &PerfDecodedRun, r: &HistoryRunRow) -> Arc<Model> {
    let k = egui::Id::new("settlement-metrics/selected/v2");
    let id = egui::Id::new(&r.id);
    let e = &d.chart_clock;
    let s = &d.summary;
    let flags = TimingEvidence {
        end: e.verified_end_s.map(f64::to_bits),
        score_clock: e.score_clock_ok,
        synthetic: r.is_synthetic,
        row_score: r.score.to_bits(),
        official_score: s.official_score.to_bits(),
        matched: s.perf_file_matched,
        paused: e.paused,
        fire_conflict: e.fired_conflict,
        hit_conflict: e.hits_conflict,
        fired: s.official_shots_fired,
        hits: s.official_shots_hit,
        tick_coverage: d.tick_coverage,
        counts_reconciled_no_pause: e.counts_reconciled_no_pause,
    };
    if let Some(c) = ui.ctx().data(|a| a.get_temp::<Memo>(k)) {
        if c.id == id
            && c.flags == flags
            && Arc::ptr_eq(&c.bins, &e.bins)
            && Arc::ptr_eq(&c.merged_candidates, &e.merged_count_candidates)
        {
            return c.result;
        }
    }
    let result = Arc::new(Model::build(d, r));
    ui.ctx().data_mut(|a| {
        a.insert_temp(
            k,
            Memo {
                id,
                bins: e.bins.clone(),
                merged_candidates: e.merged_count_candidates.clone(),
                flags,
                result: result.clone(),
            },
        )
    });
    result
}
