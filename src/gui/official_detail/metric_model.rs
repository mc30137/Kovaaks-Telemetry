//! Read-only chart model. Build once per selected certified source; never derive new packets.
use super::{
    counts,
    local_counts::{self, CountSeriesSource, LocalCountContext},
    spm,
};
use crate::collector::perf_watcher::{
    PerfChartBin, PerfDecodedRun, PerfMergedCountCandidate, TickCoverage,
};
use crate::gui::official_history::HistoryRunRow;
use crate::types::LocalCountTimeline;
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
    pub preview: Option<super::score_preview::PreviewGeometry>,
    pub duration: Option<f64>,
    pub score: Vec<ScoreKnot>,
    pub spm: Vec<(f64, Option<spm::SpmPoint>)>,
    pub counts: Vec<counts::CountPoint>,
    pub cumulative: Vec<(f64, Option<f64>)>,
    pub bounds: (f32, f32),
    pub rate_max: f32,
    pub rate_p98: f32,
    pub count_source: CountSeriesSource,
}
impl Model {
    pub fn build(
        d: &PerfDecodedRun,
        r: &HistoryRunRow,
        local_ctx: Option<LocalCountContext<'_>>,
    ) -> Self {
        // No live source has verified cumulative score semantics.
        Self::build_with_preview(d, r, local_ctx, None)
    }

    pub(super) fn build_with_preview(
        d: &PerfDecodedRun,
        r: &HistoryRunRow,
        local_ctx: Option<LocalCountContext<'_>>,
        sidecar: Option<&crate::types::LocalReplaySidecar>,
    ) -> Self {
        let verified = spm::official_clock_and_bins(d, r);
        let e = &d.chart_clock;
        let duration = e.verified_end_s.filter(|v| {
            v.is_finite() && *v > 0.0 && !e.paused && !d.summary.has_pause() && !r.evidence.had_pause && d.summary.perf_file_matched && !r.is_synthetic
        });
        let (counts, cumulative, count_source) = match local_ctx
            .and_then(|ctx| ctx.replay.count_timeline.as_deref().map(|tl| (ctx, tl)))
        {
            Some((ctx, tl)) => match local_counts::verify_and_project(r, d, ctx, tl) {
                Ok(proj) => (proj.counts, proj.cumulative, proj.source),
                Err(reason) => {
                    eprintln!(
                        "[LocalCounts] fallback to P0 official .perf ({}): {:?}",
                        r.scenario_name, reason
                    );
                    let counts = counts::series(d, d.chart_clock.verified_end_s);
                    let merged = counts.iter().filter(|p| p.is_merged_span).count();
                    let cumulative = counts::cumulative(d);
                    let has_gap_break =
                        cumulative.windows(2).any(|w| w[0].1.is_some() && w[1].1.is_none());
                    let suffix_recovered =
                        has_gap_break && cumulative.last().is_some_and(|p| p.1.is_some());
                    (
                        counts,
                        cumulative,
                        CountSeriesSource::OfficialPerf {
                            merged_span_count: merged,
                            suffix_recovered,
                            fallback: Some(reason),
                        },
                    )
                }
            },
            None => {
                let counts = counts::series(d, d.chart_clock.verified_end_s);
                let merged = counts.iter().filter(|p| p.is_merged_span).count();
                let cumulative = counts::cumulative(d);
                let has_gap_break =
                    cumulative.windows(2).any(|w| w[0].1.is_some() && w[1].1.is_none());
                let suffix_recovered =
                    has_gap_break && cumulative.last().is_some_and(|p| p.1.is_some());
                (
                    counts,
                    cumulative,
                    CountSeriesSource::OfficialPerf {
                        merged_span_count: merged,
                        suffix_recovered,
                        fallback: None,
                    },
                )
            }
        };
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
            cumulative,
            rate_max,
            rate_p98,
            count_source,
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
                // 只恢复经过完整对账的 2s 合并区间端点；SPM 始终使用原始单秒证据。
                let merged = reconciled_score_bins(d, r, t, &bins);
                let score_bins = merged.as_deref().unwrap_or(&bins);
                for bin in score_bins {
                    let Some(delta) = bin.delta else { break };
                    if (bin.start_s - end).abs() > 1e-7 {
                        break;
                    }
                    acc += delta;
                    end = bin.end_s;
                    out.score.push(ScoreKnot {
                        t: end,
                        actual: acc,
                        join: bin.end_s - bin.start_s <= 1.0 + 1e-7,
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
        out.preview = sidecar.zip(local_ctx).and_then(|(local, ctx)| {
            let p = local.local_score_preview.as_ref()?;
            if local.replay.session_start_utc_ms != p.session_start_utc_ms
                || local.replay.scenario_name != ctx.replay.scenario_name
                || local.replay.replay_version != crate::types::REPLAY_SCHEMA_VERSION
                || local.replay.count_timeline.as_ref() != ctx.replay.count_timeline.as_deref()
            {
                return None;
            }
            super::score_preview::decode(p, ctx, d, &out).ok()
        });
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
// 多处孤立缺拍时，原图仅保留两端连续区间；已对账的合并分值可证明各实测端点。
fn reconciled_score_bins(
    decoded: &PerfDecodedRun,
    row: &HistoryRunRow,
    duration: f64,
    bins: &[spm::ScoreBin],
) -> Option<Vec<spm::ScoreBin>> {
    let e = &decoded.chart_clock;
    if decoded.tick_coverage != TickCoverage::Reconciled
        || !e.counts_reconciled_no_pause
        || e.has_multi_tick_gap
        || e.fired_conflict
        || e.hits_conflict
        || e.merged_count_candidates.is_empty()
    {
        return None;
    }
    let mut all = bins.to_vec();
    for c in e.merged_count_candidates.iter() {
        if (c.end_s - c.start_s - 2.).abs() > 1e-7 {
            return None;
        }
        all.push(spm::ScoreBin {
            start_s: c.start_s,
            end_s: c.end_s,
            delta: Some(c.score_delta?),
        });
    }
    all.sort_by(|a, b| a.start_s.total_cmp(&b.start_s));
    let mut end: f64 = 0.;
    let mut sum = 0.;
    for b in &all {
        let delta = b.delta?;
        if !b.start_s.is_finite()
            || !b.end_s.is_finite()
            || !delta.is_finite()
            || (b.start_s - end).abs() > 1e-7
            || b.end_s <= b.start_s
        {
            return None;
        }
        end = b.end_s;
        sum += delta;
    }
    ((end - duration).abs() <= 1e-7
        && crate::gui::score_sectors::scores_match(sum, f64::from(row.score))
        && crate::gui::score_sectors::scores_match(sum, f64::from(decoded.summary.official_score)))
        .then_some(all)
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
    local_replay_seq_id: Option<u64>,
    local_schema_version: u16,
    local_total_fired: u32,
    local_total_hit: u32,
    local_duration_ms: u32,
    official_kills: u32,
    csv_kills_len: usize,
}
#[derive(Clone)]
struct Memo {
    id: egui::Id,
    bins: Arc<[PerfChartBin]>,
    merged_candidates: Arc<[PerfMergedCountCandidate]>,
    local_timeline: Option<Arc<LocalCountTimeline>>,
    flags: TimingEvidence,
    result: Arc<Model>,
}
const CACHE_KEY: &str = "settlement-metrics/selected/v2";

/// CSV scan results can replace timestamps without changing their count. A
/// generation changes only when a scan publishes, never on each repaint.
pub(super) fn invalidate(ctx: &egui::Context) {
    ctx.data_mut(|d| d.remove::<Memo>(egui::Id::new(CACHE_KEY)));
}
pub(super) fn cached(
    ui: &egui::Ui,
    d: &PerfDecodedRun,
    r: &HistoryRunRow,
    local_ctx: Option<LocalCountContext<'_>>,
) -> Arc<Model> {
    let k = egui::Id::new(CACHE_KEY);
    let id = egui::Id::new(&r.id);
    let e = &d.chart_clock;
    let s = &d.summary;
    let local_tl = local_ctx.and_then(|c| c.replay.count_timeline.clone());
    let (local_replay_seq_id, local_schema_version, local_total_fired, local_total_hit, local_duration_ms, official_kills, csv_kills_len) =
        match (local_ctx, local_tl.as_deref()) {
            (Some(ctx), Some(tl)) => (
                Some(ctx.replay.sequence_id),
                tl.schema_version,
                tl.clock.total_fired,
                tl.clock.total_hit,
                tl.duration_ms,
                ctx.record.summary.official_kills,
                ctx.record.summary.csv_kill_timestamps_ms.len(),
            ),
            (Some(ctx), None) => (
                Some(ctx.replay.sequence_id),
                0,
                0,
                0,
                0,
                ctx.record.summary.official_kills,
                ctx.record.summary.csv_kill_timestamps_ms.len(),
            ),
            (None, _) => (None, 0, 0, 0, 0, s.official_kills, s.csv_kill_timestamps_ms.len()),
        };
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
        local_replay_seq_id,
        local_schema_version,
        local_total_fired,
        local_total_hit,
        local_duration_ms,
        official_kills,
        csv_kills_len,
    };
    let tl_eq = |a: &Option<Arc<LocalCountTimeline>>, b: &Option<Arc<LocalCountTimeline>>| match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
        _ => false,
    };
    if let Some(c) = ui.ctx().data(|a| a.get_temp::<Memo>(k)) {
        if c.id == id
            && c.flags == flags
            && Arc::ptr_eq(&c.bins, &e.bins)
            && Arc::ptr_eq(&c.merged_candidates, &e.merged_count_candidates)
            && tl_eq(&c.local_timeline, &local_tl)
        {
            return c.result;
        }
    }
    let result = Arc::new(Model::build(d, r, local_ctx));
    ui.ctx().data_mut(|a| {
        a.insert_temp(
            k,
            Memo {
                id,
                bins: e.bins.clone(),
                merged_candidates: e.merged_count_candidates.clone(),
                local_timeline: local_tl,
                flags,
                result: result.clone(),
            },
        )
    });
    result
}
