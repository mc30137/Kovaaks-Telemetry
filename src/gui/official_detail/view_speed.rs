//! Read-only angular analysis. Replay-local speed is always separate from the official clock
//! unless independent event clocks, exact file identity and a complete unpaused run agree.
use std::path::Path;

use crate::collector::perf_watcher::PerfDecodedRun;
use crate::gui::data::{normalize_scenario_key, parse_timestamp_utc_to_epoch_ms};
use crate::gui::official_history::{HistoryRunRow, OfficialRunRecord, RunId};
use crate::gui::replay_math::ReplaySequence;
use crate::replay_recorder::MAX_REPLAY_FRAMES;
use crate::types::{AiCoachSessionReport, SessionReplayData, REPLAY_SCHEMA_VERSION};

mod signal;
pub(crate) use signal::ViewSpeed;
use signal::{estimate, Pose};

pub(crate) fn from_replay(r: &SessionReplayData) -> ViewSpeed {
    if r.replay_version != REPLAY_SCHEMA_VERSION || r.frames.len() > MAX_REPLAY_FRAMES {
        return ViewSpeed::default();
    }
    let mut t = 0_u32;
    let mut a = Vec::with_capacity(r.frames.len());
    for f in &r.frames {
        let dt = f.dt_ms();
        let Some(next) = t.checked_add(u32::from(dt)) else {
            return ViewSpeed::default();
        };
        t = next;
        a.push(Pose {
            t,
            pitch: f.1,
            yaw: f.2,
            valid: dt != u16::MAX,
        });
    }
    if t != r.duration_ms {
        return ViewSpeed::default();
    }
    let mut trace = estimate(a);
    trace.start_utc_ms = r.session_start_utc_ms;
    // Capture timestamps, before replay display may heuristically move event markers onto frames.
    trace.kill_ms = r
        .events
        .iter()
        .filter(|e| e.event_kind == 2)
        .map(|e| e.t_offset_ms)
        .collect();
    trace
}

// Three or more independently observed kills spanning most of the run, all paired in order.
// The chart grid is 50 ms: a larger clock mismatch is not silently accepted/rescaled.
fn same_clock(a: &[u32], b: &[f64], t: f64) -> bool {
    a.len() >= 3
        && a.len() == b.len()
        && a.windows(2).all(|w| w[0] < w[1])
        && b.windows(2).all(|w| w[0] < w[1])
        && a.iter().zip(b).all(|(&x, &y)| {
            y.is_finite()
                && y >= 0.
                && y <= t
                && f64::from(x) <= t
                && (f64::from(x) - y).abs() <= 50.
        })
        && f64::from(a[0]) <= 0.15 * t
        && f64::from(a[a.len() - 1]) >= 0.85 * t
}

pub(crate) fn for_score_clock<'a>(
    row: &HistoryRunRow,
    loaded_path: &Path,
    report: &AiCoachSessionReport,
    replay: &'a ReplaySequence,
    decoded: &PerfDecodedRun,
    records: &[OfficialRunRecord],
) -> Option<&'a ViewSpeed> {
    let meta = &report.session_meta;
    let ic = &meta.integrity_check;
    let curve = &replay.view_speed;
    let key = normalize_scenario_key(&meta.scenario_name);
    let path = row.evidence.perf_path.as_deref()?;
    if !matches!(&row.id, RunId::Telemetry(p) if p==loaded_path)
        || row.evidence.telemetry_path.as_deref() != Some(loaded_path)
        || !row.badge.is_complete()
        || row.is_synthetic
        || row.is_empty_run
        || replay.is_truncated_window
        || replay.source_start_ms.unwrap_or(0) != 0
        || curve.segments.is_empty()
        || !ic.perf_file_matched
        || ic.frame_analysis_unavailable()
        || ic.duration_unverified
        || !decoded.has_timed_events
        || (decoded.time_scale - 1.0).abs() > 1e-6
        || !decoded.time_scale.is_finite()
        || key.is_empty()
        || row.scenario_key != key
        || normalize_scenario_key(&replay.scenario_name) != key
        || normalize_scenario_key(&decoded.summary.scenario_name) != key
    {
        return None;
    }
    let epoch = i64::try_from(parse_timestamp_utc_to_epoch_ms(&meta.timestamp_utc)?).ok()?;
    if epoch <= 0 || epoch != curve.start_utc_ms {
        return None;
    }
    let report_stem = loaded_path.file_stem()?.to_str()?;
    if report.replay_file.as_deref() != Some(format!("{report_stem}.replay.json").as_str()) {
        return None;
    }
    let mut matching = records
        .iter()
        .filter(|r| r.perf_path.as_deref() == Some(path));
    let rec = matching.next()?;
    if matching.next().is_some()
        || rec.csv_path.is_none()
        || row.evidence.csv_path != rec.csv_path
        || rec.scenario_key != key
        || rec.stem_tag20.len() != 20
        || !report_stem
            .rsplit_once('_')?
            .0
            .ends_with(&format!("_{}", rec.stem_tag20))
    {
        return None;
    }
    let official = &rec.summary;
    // Same current official clock certificate as score/SPM; a stale CSV pair cannot enable the overlay.
    let t = decoded.chart_clock.verified_end_s? * 1000.;
    if !decoded.chart_clock.score_clock_ok
        || decoded.chart_clock.paused
        || !decoded.summary.perf_file_matched
        || !t.is_finite()
        || t < 1000.
        || !official.duration_sec.is_finite()
        || (official.duration_sec * 1000. - t).abs() > 50.
        || !meta.scenario_hash.is_empty()
            && !decoded.summary.scenario_hash.is_empty()
            && meta.scenario_hash != decoded.summary.scenario_hash
        || !decoded.summary.official_score.is_finite()
        || !official.official_score.is_finite()
        || !ic.official_score.is_finite()
        || (decoded.summary.official_score - official.official_score).abs() > 0.001
        || (ic.official_score - official.official_score).abs() > 0.001
        || !official.perf_file_matched
        || official.pauses != Some((0, 0.))
        || !meta.duration_sec.is_finite()
        || (meta.duration_sec * 1000. - t).abs() > 50.
        || (f64::from(replay.duration_ms) - t).abs() > 50.
        || !official.official_kills_verified
        || official.official_kills as usize != curve.kill_ms.len()
        || !same_clock(&curve.kill_ms, &official.csv_kill_timestamps_ms, t)
    {
        return None;
    }
    Some(curve)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::official_history::{
        compute_capabilities, official_stem_tag20, DisplaySourceBadge, RunEvidence,
    };
    use crate::types::{ReplayCombatEvent, ReplayFrameTuple};
    use std::path::PathBuf;
    fn fixture() -> (
        HistoryRunRow,
        PathBuf,
        AiCoachSessionReport,
        ReplaySequence,
        PerfDecodedRun,
        Vec<OfficialRunRecord>,
    ) {
        let tag = official_stem_tag20("synthetic - Challenge - #1");
        let p = PathBuf::from(format!("scene_{tag}_100001.json"));
        let meta = RunEvidence {
            telemetry_path: Some(p.clone()),
            perf_path: Some("one.perf".into()),
            csv_path: Some("one.csv".into()),
            has_replay_sidecar: true,
            had_pause: false,
        };
        let badge = DisplaySourceBadge::Complete;
        let name = "Synthetic";
        let row = HistoryRunRow {
            id: RunId::Telemetry(p.clone()),
            scenario_name: name.into(),
            scenario_key: normalize_scenario_key(name),
            epoch_ms: 100001000,
            date_label: String::new(),
            date_day: String::new(),
            score: 3.,
            accuracy_pct: Some(100.),
            kills_total: Some(3),
            avg_ttk_ms: None,
            duration_sec: Some(2.),
            cm_per_360: None,
            is_empty_run: false,
            is_synthetic: false,
            badge,
            capabilities: compute_capabilities(badge, &meta),
            evidence: meta,
            telemetry_index: Some(0),
        };
        let mut report = AiCoachSessionReport::default();
        report.session_meta.scenario_name = name.into();
        report.session_meta.duration_sec = 2.;
        report.session_meta.timestamp_utc = "1970-01-02T03:46:41Z".into();
        report.session_meta.integrity_check.perf_file_matched = true;
        report.session_meta.integrity_check.official_score = 3.;
        report.replay_file = Some(format!(
            "{}.replay.json",
            p.file_stem().unwrap().to_str().unwrap()
        ));
        let raw = SessionReplayData {
            scenario_name: name.into(),
            session_start_utc_ms: 100001000,
            duration_ms: 2000,
            frames: (0..=250)
                .map(|i| ReplayFrameTuple(if i == 0 { 0 } else { 8 }, 0, 0, 0, vec![], vec![]))
                .collect(),
            events: [100, 900, 1900]
                .map(|t_offset_ms| ReplayCombatEvent {
                    t_offset_ms,
                    event_kind: 2,
                    target_uid: 1,
                    plane_du_mm: 0,
                    plane_dv_mm: 0,
                    pitch_centi_deg: 0,
                    yaw_centi_deg: 0,
                })
                .to_vec(),
            ..Default::default()
        };
        let seq = ReplaySequence::build(&raw);
        assert_eq!(seq.view_speed.kill_ms, [100, 900, 1900]);
        let mut decoded = PerfDecodedRun {
            time_scale: 1.,
            has_timed_events: true,
            ..Default::default()
        };
        decoded.chart_clock.verified_end_s = Some(2.);
        decoded.chart_clock.score_clock_ok = true;
        decoded.summary.scenario_name = name.into();
        decoded.summary.duration_sec = 2.;
        decoded.summary.official_score = 3.;
        decoded.summary.official_kills_verified = true;
        decoded.summary.perf_file_matched = true;
        decoded.summary.official_kills = 3;
        decoded.summary.pauses = Some((0, 0.));
        decoded.summary.csv_kill_timestamps_ms = vec![105., 912., 1904.];
        let records = vec![OfficialRunRecord {
            verified_sectors: 0,
            score_trace: None,
            stem: "synthetic - Challenge - #1".into(),
            stem_tag20: tag,
            scenario_name: name.into(),
            scenario_key: row.scenario_key.clone(),
            epoch_ms: 100001000,
            summary: decoded.summary.clone(),
            perf_path: row.evidence.perf_path.clone(),
            csv_path: row.evidence.csv_path.clone(),
        }];
        (row, p, report, seq, decoded, records)
    }
    #[test]
    fn verified_identity_time_and_distributed_anchors_enable_overlay() {
        let (row, p, r, s, d, rec) = fixture();
        assert!(for_score_clock(&row, &p, &r, &s, &d, &rec).is_some());
    }
    #[test]
    fn weak_or_stale_selection_never_reuses_same_scenario_curve() {
        let (row, p, mut r, s, d, mut rec) = fixture();
        let ok = |p: &Path, r: &AiCoachSessionReport, rec: &[OfficialRunRecord]| {
            for_score_clock(&row, p, r, &s, &d, rec).is_some()
        };
        assert!(!ok(Path::new("different.json"), &r, &rec));
        r.replay_file = Some("other.replay.json".into());
        assert!(!ok(&p, &r, &rec));
        r.replay_file = Some(format!(
            "{}.replay.json",
            p.file_stem().unwrap().to_str().unwrap()
        ));
        let dup = vec![rec[0].clone(), rec[0].clone()];
        assert!(!ok(&p, &r, &dup));
        rec[0].stem_tag20 = "differenttag00000000".into();
        assert!(!ok(&p, &r, &rec));
    }
    #[test]
    fn pause_unverified_clock_and_truncation_fail_closed() {
        let (row, p, r, mut s, mut d, mut rec) = fixture();
        rec[0].summary.pauses = None;
        assert!(for_score_clock(&row, &p, &r, &s, &d, &rec).is_none());
        rec[0].summary.pauses = Some((1, 0.9));
        assert!(for_score_clock(&row, &p, &r, &s, &d, &rec).is_none());
        rec[0].summary.pauses = Some((0, 0.));
        d.time_scale = 0.75;
        assert!(for_score_clock(&row, &p, &r, &s, &d, &rec).is_none());
        d.time_scale = 1.;
        d.chart_clock.verified_end_s = None;
        assert!(for_score_clock(&row, &p, &r, &s, &d, &rec).is_none());
        d.chart_clock.verified_end_s = Some(2.);
        s.is_truncated_window = true;
        assert!(for_score_clock(&row, &p, &r, &s, &d, &rec).is_none());
        assert!(!s.view_speed.segments.is_empty());
    }
    #[test]
    fn anchors_without_distribution_or_with_clock_drift_not_enough() {
        assert!(!same_clock(&[20, 30, 45], &[20., 30., 45.], 2000.));
        assert!(!same_clock(&[100, 900, 1900], &[100., 900., 1960.], 2000.));
        assert!(!same_clock(&[100, 100, 1900], &[100., 100., 1900.], 2000.));
        assert!(!same_clock(
            &[100, 900, 1900],
            &[100., f64::NAN, 1900.],
            2000.
        ));
    }
    #[test]
    fn unsupported_or_malformed_timeline_never_substitutes_zeros() {
        let mut data = SessionReplayData {
            replay_version: "future".into(),
            duration_ms: 1000,
            ..Default::default()
        };
        assert!(from_replay(&data).segments.is_empty());
        data.replay_version = REPLAY_SCHEMA_VERSION.into();
        assert!(from_replay(&data).segments.is_empty());
    }
}
