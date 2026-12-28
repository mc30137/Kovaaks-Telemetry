//! Local display only. No score trace, resampling of official bins or live producer.
use super::{
    local_counts::{CountSeriesSource, LocalCountContext},
    metric_model::Model,
};
use crate::collector::perf_watcher::PerfDecodedRun;
use crate::gui::score_sectors::scores_match;
use crate::types::LocalScorePreview;

const SCHEMA: u16 = 1;
const OFFLINE_CUMULATIVE: u8 = 1;
const OBSERVED: u8 = 1;
const HEARTBEAT_MS: u32 = 1_000;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Rejection {
    Unsupported,
    Identity,
    Clock,
    InvalidSegment,
    Score,
}

/// Ordered, disconnected observations in official seconds and actual points.
/// Only metric_plot converts the values to equivalent scores.
#[derive(Debug)]
pub(super) struct PreviewGeometry {
    pub segments: Vec<Vec<(f64, f64)>>,
}

/// The prototype only has a synthetic source. The input is a dense stream of
/// actual observations, never interpolated from sparse official increments.
#[cfg(test)]
fn encode(
    samples: impl IntoIterator<Item = (u32, f64)>,
    start: i64,
    hash: &str,
    hz: u16,
) -> Result<LocalScorePreview, Rejection> {
    use crate::types::{LocalScorePoint, LocalScoreSegment};
    if !(2..=1000).contains(&hz) {
        return Err(Rejection::Unsupported);
    }
    let max_step = 2 * 1000u32.div_ceil(u32::from(hz));
    let mut out = LocalScorePreview {
        schema_version: SCHEMA,
        source_kind: OFFLINE_CUMULATIVE,
        session_start_utc_ms: start,
        scenario_hash: hash.into(),
        nominal_source_hz: hz,
        ..Default::default()
    };
    let mut previous: Option<LocalScorePoint> = None;
    let mut segment = LocalScoreSegment::default();
    let finish = |mut s: LocalScoreSegment, last: LocalScorePoint| {
        s.end_ms = last.t_ms;
        if s.points.last().is_none_or(|p| p.t_ms != last.t_ms) {
            s.points.push(last);
        }
        s
    };
    for (t_ms, score) in samples {
        if !score.is_finite() {
            return Err(Rejection::Score);
        }
        if let Some(last) = previous {
            if t_ms <= last.t_ms {
                return Err(Rejection::InvalidSegment);
            }
            if t_ms - last.t_ms > max_step {
                out.invalid_spans.push([last.t_ms + 1, t_ms - 1]);
                out.segments.push(finish(segment, last));
                segment = LocalScoreSegment {
                    start_ms: t_ms,
                    ..Default::default()
                };
            }
        } else {
            if t_ms != 0 {
                return Err(Rejection::Clock);
            }
            out.opening_score = Some(score);
        }
        let point = LocalScorePoint {
            t_ms,
            score,
            flags: OBSERVED,
        };
        if segment
            .points
            .last()
            .is_none_or(|p| p.score != score || t_ms - p.t_ms >= HEARTBEAT_MS)
        {
            segment.points.push(point);
        }
        previous = Some(point);
    }
    let last = previous.ok_or(Rejection::InvalidSegment)?;
    out.segments.push(finish(segment, last));
    out.duration_ms = last.t_ms;
    out.final_observed_score = Some(last.score);
    Ok(out)
}

/// Reuse the already certified P2 clock (including its sign); never fit an
/// offset to the score. A sidecar cannot certify its own source semantics.
pub(super) fn decode(
    preview: &LocalScorePreview,
    ctx: LocalCountContext<'_>,
    decoded: &PerfDecodedRun,
    model: &Model,
) -> Result<PreviewGeometry, Rejection> {
    use Rejection::*;
    if preview.schema_version != SCHEMA
        || preview.source_kind != OFFLINE_CUMULATIVE
        || !(2..=1000).contains(&preview.nominal_source_hz)
    {
        return Err(Unsupported);
    }
    let CountSeriesSource::LocalHighRes { offset_ms, .. } = model.count_source else {
        return Err(Clock);
    };
    let timeline = ctx.replay.count_timeline.as_deref().ok_or(Clock)?;
    let hash = &preview.scenario_hash;
    if hash.trim().is_empty()
        || *hash != ctx.report.session_meta.scenario_hash
        || *hash != decoded.summary.scenario_hash
        || *hash != ctx.record.summary.scenario_hash
        || preview.session_start_utc_ms <= 0
        || preview.session_start_utc_ms != timeline.clock.session_start_utc_ms
    {
        return Err(Identity);
    }
    let duration = model.duration.ok_or(Clock)?;
    let offset = f64::from(offset_ms);
    let end = preview.duration_ms;
    if end == 0
        || end != timeline.duration_ms
        || preview.trim_head_ms != timeline.clock.trim_head_ms
        || (f64::from(end) + offset - duration * 1000.).abs() > 120.
        || model.score.len() < 2
    {
        return Err(Clock);
    }
    let official = f64::from(decoded.summary.official_score);
    let final_score = preview.final_observed_score.ok_or(Score)?;
    if preview.opening_score != Some(0.)
        || !final_score.is_finite()
        || !scores_match(final_score, official)
        || !model
            .exact_at(duration)
            .is_some_and(|v| scores_match(v, final_score))
    {
        return Err(Score);
    }
    let gaps = &preview.invalid_spans;
    if gaps.iter().any(|&[a, b]| a > b || b > end)
        || gaps.windows(2).any(|w| w[0][1] >= w[1][0])
        || preview.segments.first().is_none_or(|s| s.start_ms != 0)
        || preview.segments.last().is_none_or(|s| s.end_ms != end)
        || preview
            .segments
            .windows(2)
            .any(|w| w[0].end_ms >= w[1].start_ms)
    {
        return Err(InvalidSegment);
    }
    let mut segments = Vec::new();
    let max_step = 2 * 1000u32.div_ceil(u32::from(preview.nominal_source_hz));
    for s in &preview.segments {
        let points = &s.points;
        let gap = gaps.partition_point(|span| span[1] < s.start_ms);
        if s.start_ms > s.end_ms
            || gaps.get(gap).is_some_and(|span| span[0] <= s.end_ms)
            || points.first().is_none_or(|p| p.t_ms != s.start_ms)
            || points.last().is_none_or(|p| p.t_ms != s.end_ms)
            || points.iter().any(|p| {
                p.flags != OBSERVED || super::spm::equivalent_score(p.score, duration).is_none()
            })
            || points
                .windows(2)
                .any(|w| w[1].t_ms <= w[0].t_ms || w[1].t_ms - w[0].t_ms > HEARTBEAT_MS + max_step)
        {
            return Err(InvalidSegment);
        }
        // Score changes are right-continuous within a witnessed segment only.
        // Check all shared boundaries, including those between two heartbeats.
        let aligned = |ms| (f64::from(ms) + offset) / 1000.;
        let left = aligned(s.start_ms);
        let right = aligned(s.end_ms);
        let first = model.score.partition_point(|k| k.t < left - 1e-8);
        for k in model.score[first..]
            .iter()
            .take_while(|k| k.t <= right + 1e-8)
        {
            let i = points.partition_point(|p| aligned(p.t_ms) <= k.t + 1e-8);
            if i == 0 || !scores_match(points[i - 1].score, k.actual) {
                return Err(Score);
            }
        }
        let mut run = Vec::new();
        let mut edge = first;
        for p in points {
            let t = aligned(p.t_ms);
            if (p.t_ms == 0 && p.score != 0.)
                || (p.t_ms == end && p.score != final_score)
                || (t < 0. && p.score != 0.)
                || (t > duration && p.score != final_score)
            {
                return Err(Score);
            }
            // A missing or merged official interval is never filled by this layer.
            while edge < model.score.len() && model.score[edge].t <= t + 1e-8 {
                if !model.score[edge].join && !run.is_empty() {
                    segments.push(std::mem::take(&mut run));
                }
                edge += 1;
            }
            if model.at(t).is_some() {
                run.push((t, p.score));
            }
        }
        if !run.is_empty() {
            segments.push(run);
        }
    }
    if segments.is_empty() {
        return Err(Clock);
    }
    Ok(PreviewGeometry { segments })
}

#[cfg(test)]
mod tests {
    use super::super::{
        curve_data::{
            fixtures::{bucket, decoded_with},
            preview_columns,
        },
        metric_plot, performance_pace_color,
        tests::mk_row,
        PerfCurveUiState,
    };
    use super::*;
    use crate::collector::perf_watcher::{HistoryCsvProof, PerfMergedCountCandidate, TickCoverage};
    use crate::gui::{
        celebration::{CelebrationController, CelebrationMode},
        official_history::{
            official_stem_tag20, DisplaySourceBadge, HistoryRunRow, OfficialRunRecord, RunId,
        },
        replay_math::ReplaySequence,
        score_sectors::{self, Review, ScoreTrace},
    };
    use crate::types::{
        AiCoachSessionReport, CountDeltaTuple, LocalCountSegment, LocalCountTimeline,
        LocalReplaySidecar, SessionReplayData, COUNT_TIMELINE_SCHEMA_VERSION,
    };
    use std::{
        collections::HashMap,
        path::PathBuf,
        sync::Arc,
        time::{Duration, Instant},
    };

    const START: i64 = 100_001_000;
    const HASH: &str = "offline-fixture";
    const SECS: u32 = 20;

    fn preview(seconds: u32) -> LocalScorePreview {
        encode(
            (0..=seconds * 1000)
                .step_by(2)
                .map(|ms| (ms, f64::from(ms / 1000) * 5.)),
            START,
            HASH,
            500,
        )
        .unwrap()
    }

    struct Fixture {
        row: HistoryRunRow,
        path: PathBuf,
        report: AiCoachSessionReport,
        replay: ReplaySequence,
        raw: SessionReplayData,
        decoded: PerfDecodedRun,
        record: OfficialRunRecord,
    }

    impl Fixture {
        fn new(seconds: u32) -> Self {
            let end = seconds * 1000;
            let stem = "Offline - Challenge - #1";
            let tag = official_stem_tag20(stem);
            let path = PathBuf::from(format!("scene_{tag}_100001.json"));
            let name = "Offline";
            let mut decoded = decoded_with(
                (0..seconds).map(|i| bucket(i, 1, 1, 0, 5.)).collect(),
                seconds as f64,
                1.,
            );
            decoded.score_coverage = vec![true; seconds as usize];
            decoded.score_budget = Some(seconds as usize);
            decoded.summary.scenario_name = name.into();
            decoded.summary.scenario_hash = HASH.into();
            decoded.summary.pauses = Some((0, 0.));
            decoded.summary.official_kills = 3;
            decoded.summary.official_kills_verified = true;
            let kills = vec![500, end / 2, end - 500];
            decoded.summary.csv_kill_timestamps_ms = kills.iter().copied().map(f64::from).collect();
            let mut row = mk_row(
                RunId::Telemetry(path.clone()),
                name,
                START as u64,
                decoded.summary.official_score,
                DisplaySourceBadge::Complete,
            );
            row.evidence.telemetry_path = Some(path.clone());
            row.evidence.perf_path = Some("offline.perf".into());
            row.evidence.csv_path = Some("offline.csv".into());
            row.duration_sec = Some(seconds as f64);
            row.kills_total = Some(3);
            let record = OfficialRunRecord {
                stem: stem.into(),
                stem_tag20: tag,
                epoch_ms: START as u64,
                verified_sectors: 0,
                score_trace: None,
                scenario_name: name.into(),
                scenario_key: row.scenario_key.clone(),
                perf_path: row.evidence.perf_path.clone(),
                csv_path: row.evidence.csv_path.clone(),
                summary: decoded.summary.clone(),
            };
            let mut report = AiCoachSessionReport::default();
            report.session_meta.scenario_name = name.into();
            report.session_meta.scenario_hash = HASH.into();
            report.session_meta.timestamp_utc = "1970-01-02T03:46:41Z".into();
            report.session_meta.duration_sec = seconds as f64;
            report.session_meta.integrity_check.perf_file_matched = true;
            report.replay_file = Some(path.with_extension("replay.json").to_str().unwrap().into());
            let mut tl = LocalCountTimeline {
                schema_version: COUNT_TIMELINE_SCHEMA_VERSION,
                source_hz: 500,
                duration_ms: end,
                segments: vec![LocalCountSegment {
                    end_ms: end,
                    samples: (0..=seconds)
                        .map(|i| CountDeltaTuple((i * 1000).saturating_sub(100), i, i, 0))
                        .chain([CountDeltaTuple(end, seconds, seconds, 0)])
                        .collect(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            tl.clock.session_start_utc_ms = START;
            tl.clock.kill_timestamps_ms = kills;
            tl.clock.total_fired = seconds;
            tl.clock.total_hit = seconds;
            let raw = SessionReplayData {
                session_start_utc_ms: START,
                scenario_name: name.into(),
                duration_ms: end.min(160_000),
                is_truncated_window: end > 160_000,
                source_start_ms: end.checked_sub(160_000),
                count_timeline: Some(tl),
                ..Default::default()
            };
            let replay = ReplaySequence::build(&raw);
            Self {
                row,
                path,
                report,
                replay,
                raw,
                decoded,
                record,
            }
        }
        fn ctx(&self) -> LocalCountContext<'_> {
            LocalCountContext {
                loaded_path: &self.path,
                replay: &self.replay,
                record: &self.record,
                report: &self.report,
            }
        }
        fn model(&self, p: Option<&LocalScorePreview>) -> Model {
            let sidecar = LocalReplaySidecar {
                replay: self.raw.clone(),
                local_score_preview: p.cloned(),
            };
            self.model_for_sidecar(&sidecar)
        }
        fn model_for_sidecar(&self, sidecar: &LocalReplaySidecar) -> Model {
            Model::build_with_preview(&self.decoded, &self.row, Some(self.ctx()), Some(sidecar))
        }
        fn accepted(&self, p: &LocalScorePreview) -> bool {
            self.model(Some(p)).preview.is_some()
        }
    }

    #[test]
    fn h01_old_replay_has_no_preview() {
        let f = Fixture::new(SECS);
        let old = serde_json::to_value(&f.raw).unwrap();
        let mut loaded: LocalReplaySidecar = serde_json::from_value(old.clone()).unwrap();
        assert!(loaded.local_score_preview.is_none());
        assert_eq!(serde_json::to_value(&loaded).unwrap(), old);
        loaded.local_score_preview = Some(preview(SECS));
        let mut value = serde_json::to_value(loaded).unwrap();
        let roundtrip: LocalReplaySidecar = serde_json::from_value(value.clone()).unwrap();
        assert!(f.model_for_sidecar(&roundtrip).preview.is_some());
        value["local_score_preview"]["segments"][0]["points"][0]
            .as_object_mut()
            .unwrap()
            .remove("score");
        assert!(serde_json::from_value::<LocalReplaySidecar>(value)
            .unwrap()
            .local_score_preview
            .is_none());
    }

    #[test]
    fn h02_unknown_schema_falls_back() {
        let f = Fixture::new(SECS);
        let mut p = preview(SECS);
        for (schema, kind) in [(0, 1), (2, 1), (1, 0), (1, 2)] {
            p.schema_version = schema;
            p.source_kind = kind;
            assert!(!f.accepted(&p));
        }
        let mut old = serde_json::to_value(SessionReplayData::default()).unwrap();
        old["local_score_preview"] =
            serde_json::json!({"schema_version":9,"segments":"new format"});
        assert!(serde_json::from_value::<LocalReplaySidecar>(old)
            .unwrap()
            .local_score_preview
            .is_none());
    }

    #[test]
    fn h03_final_and_shared_boundary_must_match() {
        let mut f = Fixture::new(SECS);
        let mut p = preview(SECS);
        assert_eq!(f.row.score, 100.);
        assert!(f.accepted(&p));
        p.segments[0].points.last_mut().unwrap().score = 99.;
        p.final_observed_score = Some(99.);
        assert!(!f.accepted(&p));
        let mut p = preview(SECS);
        p.segments[0].points[4].score = 21.;
        assert!(!f.accepted(&p));
        p = preview(SECS);
        p.opening_score = None;
        assert!(!f.accepted(&p));
        f.decoded.chart_clock.score_clock_ok = false;
        assert!(!f.accepted(&preview(SECS)));
    }

    #[test]
    fn h04_signed_changes_and_heartbeats_survive() {
        let p = encode(
            (0..=20_000).step_by(2).map(|ms| {
                (
                    ms,
                    match ms {
                        200..400 => 15.,
                        400..600 => -2.,
                        _ => f64::from(ms / 1000) * 5.,
                    },
                )
            }),
            START,
            HASH,
            500,
        )
        .unwrap();
        let g = Fixture::new(SECS).model(Some(&p)).preview.unwrap();
        assert_eq!(
            &g.segments[0][..4],
            &[(0., 0.), (0.2, 15.), (0.4, -2.), (0.6, 0.)]
        );
        let flat = encode((0..=2500).step_by(2).map(|t| (t, 0.)), START, HASH, 500).unwrap();
        assert_eq!(
            flat.segments[0]
                .points
                .iter()
                .map(|p| p.t_ms)
                .collect::<Vec<_>>(),
            [0, 1000, 2000, 2500]
        );
    }

    #[test]
    fn h05_invalid_numbers_or_order_fail_closed() {
        let f = Fixture::new(SECS);
        for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut p = preview(SECS);
            p.segments[0].points[1].score = v;
            assert!(!f.accepted(&p));
            assert!(encode([(0, 0.), (2, v)], START, HASH, 500).is_err());
        }
        for t in [999, 1000] {
            let mut p = preview(SECS);
            p.segments[0].points[2].t_ms = t;
            assert!(!f.accepted(&p));
        }
        assert!(encode([(0, 0.), (4, 2.), (2, 1.)], START, HASH, 500).is_err());
    }

    #[test]
    fn h06_identity_and_certified_clock_only() {
        let mut f = Fixture::new(SECS);
        let mut p = preview(SECS);
        p.scenario_hash.push('x');
        assert!(!f.accepted(&p));
        p = preview(SECS);
        p.session_start_utc_ms += 1;
        assert!(!f.accepted(&p));
        p = preview(SECS);
        p.trim_head_ms = 1;
        assert!(!f.accepted(&p));
        for t in &mut f.record.summary.csv_kill_timestamps_ms {
            *t += 40.;
        }
        assert!(!f.accepted(&preview(SECS)));
        let shifted = encode(
            (0..=20_000)
                .step_by(2)
                .map(|t| (t, f64::from((t + 40) / 1000) * 5.)),
            START,
            HASH,
            500,
        )
        .unwrap();
        let g = f.model(Some(&shifted)).preview.unwrap();
        assert_eq!(g.segments[0][0], (0.04, 0.));
        f.record.summary.csv_kill_timestamps_ms[0] += 500.;
        assert!(!f.accepted(&shifted));
    }

    #[test]
    fn h07_gaps_never_join() {
        let f = Fixture::new(SECS);
        let mut p = encode(
            (0..=20_000)
                .step_by(2)
                .filter(|t| !(500..1500).contains(t))
                .map(|t| (t, f64::from(t / 1000) * 5.)),
            START,
            HASH,
            500,
        )
        .unwrap();
        let g = f.model(Some(&p)).preview.unwrap();
        assert_eq!(g.segments.len(), 2);
        assert_eq!(g.segments[0].last(), Some(&(0.498, 0.)));
        assert_eq!(g.segments[1][0], (1.5, 5.));
        p.invalid_spans.push([1700, 1800]);
        assert!(!f.accepted(&p));
    }

    #[test]
    fn h08_merged_pair_keeps_only_official_endpoints() {
        let mut f = Fixture::new(SECS);
        f.decoded.tick_coverage = TickCoverage::Reconciled;
        let clock = &mut f.decoded.chart_clock;
        clock.counts_reconciled_no_pause = true;
        clock.bins = clock.bins[2..].into();
        clock.merged_count_candidates = vec![PerfMergedCountCandidate {
            start_s: 0.,
            end_s: 2.,
            score_delta: Some(10.),
            fired: 2,
            hits: 2,
        }]
        .into();
        let model = f.model(Some(&preview(SECS)));
        assert_eq!(model.exact_at(0.), Some(0.));
        assert!(model.at(1.).is_none());
        assert_eq!(model.exact_at(2.), Some(10.));
        let g = model.preview.unwrap();
        assert_eq!(g.segments[0], [(0., 0.)]);
        assert_eq!(g.segments[1][0], (2., 10.));
    }

    // Enter through the same public selection and async calculation as the UI.
    fn review(f: &Fixture, prior: &ScoreTrace, future: bool) -> Arc<Review> {
        let proof = HistoryCsvProof {
            has_score_clock: true,
            end_seconds: Some(SECS as f64),
            ..Default::default()
        };
        let current = ScoreTrace::verified(&f.decoded, &proof, f.row.score).unwrap();
        let ids: Vec<_> = (0..10)
            .map(|i| RunId::Official(format!("prior-{i}")))
            .collect();
        let mut group: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| (1 + i as u64, id, prior))
            .collect();
        group.push((11, &f.row.id, &current));
        let next = RunId::Official("later".into());
        let huge = score_sectors::test_trace(&[999.; SECS as usize]);
        if future {
            group.push((12, &next, &huge));
        }
        let mut selections = HashMap::new();
        score_sectors::collect(group, &mut selections);
        let mut cache = score_sectors::Cache::default();
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(result) = cache.selected(Some((&f.row.id, &selections[&f.row.id]))) {
                return result;
            }
            assert!(
                cache.pending() && Instant::now() < until,
                "review unavailable"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[derive(Debug, PartialEq)]
    struct Snapshot {
        // Review derives Debug recursively, including private fields, origins,
        // historical progress, calibration, highlights and all three sectors.
        review: String,
        colors: Vec<eframe::egui::Color32>,
        celebration: Option<CelebrationMode>,
        official_chart: String,
    }

    fn snapshot(f: &Fixture, p: Option<&LocalScorePreview>, future: bool) -> Snapshot {
        let m = f.model(p);
        let r = review(f, &score_sectors::test_trace(&[4.; SECS as usize]), future);
        let mut controller = CelebrationController::default();
        controller.live_export(f.row.id.clone());
        Snapshot {
            review: format!("{r:?}"),
            colors: r.local_pace.iter().map(performance_pace_color).collect(),
            celebration: controller
                .frame(Some(&f.row.id), Some(&r), true, true, 0.)
                .map(|v| v.mode),
            official_chart: format!(
                "{:?}",
                (
                    &m.score,
                    m.thirds(),
                    &m.spm,
                    m.bounds,
                    &m.count_source,
                    &m.counts,
                    &m.cumulative
                )
            ),
        }
    }

    fn spike(v: f64) -> LocalScorePreview {
        encode(
            (0..=20_000).step_by(2).map(|t| {
                (
                    t,
                    match t {
                        502 => v,
                        506 => -v,
                        _ => f64::from(t / 1000) * 5.,
                    },
                )
            }),
            START,
            HASH,
            500,
        )
        .unwrap()
    }

    #[test]
    fn h09_subsecond_peak_cannot_become_a_record() {
        let f = Fixture::new(SECS);
        let p = spike(1e9);
        let g = f.model(Some(&p)).preview.unwrap();
        let col = preview_columns(&g.segments[0], 20., 1.);
        assert_eq!(col, [(0., 0.), (0.502, 1e9), (0.506, -1e9), (20., 100.)]);
        let expected = snapshot(&f, None, false);
        assert_eq!(expected.celebration, Some(CelebrationMode::AllPurple));
        assert!(!expected.colors.is_empty());
        assert_eq!(expected, snapshot(&f, Some(&p), false));
    }

    #[test]
    fn h10_missing_history_seconds_remain_ineligible() {
        let f = Fixture::new(SECS);
        assert!(f.accepted(&spike(999.)));
        let mut d = f.decoded.clone();
        d.score_coverage[3] = false;
        d.timeline[3].score_delta = 0.;
        d.summary.official_score = 95.;
        let prior = ScoreTrace::verified(
            &d,
            &HistoryCsvProof {
                has_score_clock: true,
                end_seconds: Some(20.),
                ..Default::default()
            },
            95.,
        )
        .unwrap();
        let r = review(&f, &prior, false);
        assert_eq!(r.sectors[0].prior_n, 0);
        assert!(!r.sectors[0].is_pb && r.sectors[0].record.is_none());
        assert!(r.longest.is_none() && r.record_stint.is_none());
    }

    #[test]
    fn h11_equal_scores_are_not_new_records() {
        let f = Fixture::new(SECS);
        assert!(f.accepted(&spike(999.)));
        let r = review(&f, &score_sectors::test_trace(&[5.; SECS as usize]), false);
        assert!(r.overall_pb.is_none() && !r.all_purple);
        assert!(r.sectors.iter().all(|s| !s.is_pb && s.record.is_none()));
    }

    #[test]
    fn h12_future_runs_do_not_change_selected_history() {
        let f = Fixture::new(SECS);
        let p = spike(999.);
        assert_eq!(snapshot(&f, Some(&p), false), snapshot(&f, Some(&p), true));
    }

    #[test]
    fn h13_removing_or_replacing_arbitrary_preview_preserves_full_review() {
        let f = Fixture::new(SECS);
        let official_review_without_preview = snapshot(&f, None, false);
        for i in 0..24 {
            let mut p = spike(f64::from(i * 7919 % 10007) - 5000.);
            match i % 4 {
                1 => p.schema_version = 0,
                2 => p.segments.clear(),
                3 => p.final_observed_score = Some(f64::NAN),
                _ => {}
            }
            assert_eq!(f.accepted(&p), i % 4 == 0);
            let official_review_with_arbitrary_preview = snapshot(&f, Some(&p), false);
            assert_eq!(
                official_review_without_preview,
                official_review_with_arbitrary_preview
            );
        }
        assert_eq!(official_review_without_preview, snapshot(&f, None, false));
    }

    #[test]
    fn h14_full_clock_outlives_truncated_replay() {
        let f = Fixture::new(180);
        assert!(f.replay.is_truncated_window);
        assert_eq!(f.replay.duration_ms, 160_000);
        let g = f.model(Some(&preview(180))).preview.unwrap();
        assert_eq!(g.segments[0].first(), Some(&(0., 0.)));
        assert_eq!(g.segments[0].last(), Some(&(180., 900.)));
        assert!(!f.accepted(&preview(160)));
    }

    #[test]
    fn h15_disabled_and_rejected_leave_official_ui_unchanged() {
        use crate::gui::i18n::UiLang;
        use eframe::egui;
        let f = Fixture::new(SECS);
        let baseline = Model::build(&f.decoded, &f.row, Some(f.ctx()));
        let mut bad = preview(SECS);
        bad.scenario_hash.clear();
        let render = |m: &Model| {
            let ctx = egui::Context::default();
            let state = PerfCurveUiState::default();
            let refs = metric_plot::References::default();
            let out = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    metric_plot::source_note(ui, UiLang::En, &state, m, refs);
                    metric_plot::paint(
                        ui.painter(),
                        ui.available_rect_before_wrap(),
                        20.,
                        m,
                        refs,
                        &state,
                        None,
                    );
                });
            });
            (
                format!("{:?}", out.shapes),
                metric_plot::hover(UiLang::En, &state, m, refs, 10.),
            )
        };
        assert!(baseline.preview.is_none());
        let original = render(&baseline);
        assert_eq!(original, render(&f.model(None)));
        assert_eq!(original, render(&f.model(Some(&bad))));
        let enabled = render(&f.model(Some(&preview(SECS))));
        assert_ne!(original.0, enabled.0);
        assert_eq!(original.1, enabled.1);
    }

    #[test]
    fn h16_no_process_access_or_permission_dependency() {
        // Static guard only: exercising process APIs in a test would violate
        // the offline boundary. Neither the sampler nor attachment sees a switch.
        for src in [
            include_str!("../../collector/memory_sampler.rs"),
            include_str!("../../process/attach.rs"),
        ] {
            assert!(!src.contains("score_preview") && !src.contains("LocalScorePreview"));
        }
        for src in [
            include_str!("score_preview.rs"),
            include_str!("metric_model.rs"),
            include_str!("metric_plot.rs"),
            include_str!("curve_data.rs"),
        ] {
            let production = src.split("mod tests {").next().unwrap();
            for forbidden in [
                "ReadProcessMemory",
                "OpenProcess",
                "PROCESS_VM_",
                "PROCESS_QUERY_",
                "crate::process",
                "ProcessHandle",
                ".read_val",
            ] {
                assert!(!production.contains(forbidden), "{forbidden}");
            }
        }
    }
}
