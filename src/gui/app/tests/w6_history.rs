use super::*;
use crate::diagnosis::{diagnose_session, DiagnosisInput};
use crate::gui::data::scan_sessions_recursive_one_level;
use crate::gui::diagnosis_card::SessionDiagnosisCache;
use crate::temp_util::StagingTempDir;

fn sample(i: usize) -> AiCoachSessionReport {
    let mut r = AiCoachSessionReport::default();
    let m = &mut r.session_meta;
    m.scenario_name = "Pasu".into();
    m.scenario_hash = "revision".into();
    m.timestamp_utc = (1_765_400_000_000u64 + i as u64 * 60_000).to_string();
    m.duration_sec = 60.;
    m.fov_horizontal = 103.;
    let ic = &mut m.integrity_check;
    ic.perf_file_matched = true;
    ic.official_shots_fired = 40;
    ic.telemetry_shots_fired = 40;
    ic.official_shots_hit = 20;
    ic.telemetry_shots_hit = 20;
    ic.official_score = 100. + i as f32 / 7.;
    r.overall_summary.accuracy_pct = 50.;
    r.overall_summary.kills_total = 10;
    r.overall_summary.avg_ttk_ms = 300. + i as f32 / 9.;
    r.accuracy_heatmap.coordinate_system = "view_aligned_target_plane_normalized_uv".into();
    r.shot_events = (0..40).map(|j| ShotEventRecord {
        shot_id: j + 1,
        t_ms: 1000. + j as f64 * 1400.,
        is_hit: j % 2 == 0,
        flick_angle_deg: 10.,
        direction_sector: "E".into(),
        path_eff: 0.9,
        ..Default::default()
    }).collect();
    r
}

fn read_report(entry: &SessionSummaryEntry) -> Option<AiCoachSessionReport> {
    serde_json::from_str(&fs::read_to_string(&entry.path).ok()?).ok()
}

#[test]
fn cold_aggregate_matches_serial_reads_and_original_shot_offsets() {
    use crate::gui::data::format_epoch_ms_date_local;

    let tmp = StagingTempDir::with_prefix("kt-w6-agg-").unwrap();
    let root = tmp.path();
    let path = |i| root.join(format!("run_{i:03}.json"));
    let epoch = |i: usize| 1_765_400_000_000u64 + i as u64 * 86_400_000;
    for i in 0..85 {
        let mut r = sample(i);
        r.session_meta.timestamp_utc = epoch(i).to_string();
        r.session_meta.scenario_name = match i {
            2 => "Another".into(),
            _ if i % 2 == 0 => "  PASU (Live Capture) ".into(),
            _ => "\u{2003}pasu".into(),
        };
        r.smoothness_and_mechanics.avg_angular_velocity_deg_s = 12.5;
        r.shot_events[0].direction_sector = format!("sector-{i}");
        match i {
            0 => r.session_meta.scenario_hash = "old".into(),
            1 => r.session_meta.integrity_check.incomplete_frame_data = true,
            3 => r.session_meta.integrity_check = Default::default(),
            9 => r.shot_events[39].t_ms = 60_123.456,
            30 => r.accuracy_heatmap.coordinate_system =
                "backfilled_rawinput_only_no_3d_target_pos".into(),
            _ => {}
        }
        fs::write(path(i), serde_json::to_vec(&r).unwrap()).unwrap();
    }
    let mut index = SessionScanCache::default();
    let mut rows = vec![];
    index.refresh(root, root, &mut rows);
    let sig = index.signature(&rows);
    let matched = filter_same_scenario_entries(&rows, "Pasu", ScenarioTimeScope::AllTime, 0, "", "");
    assert_eq!(matched.len(), 83);
    assert_eq!(matched[0].path, path(0));
    assert_eq!(matched.last().unwrap().path, path(84));
    fs::write(path(4), b"bad JSON").unwrap();
    fs::remove_file(path(5)).unwrap();

    let serial: Vec<_> = matched.iter().filter_map(|s| read_report(s)).collect();
    let reference = aggregate_same_scenario_reports(&serial, "Pasu").unwrap();
    let mut backfilled = vec![];
    let actual = load_and_aggregate_same_scenario(&matched, "Pasu", &mut backfilled).unwrap();
    assert!(backfilled.is_empty());
    assert_eq!(actual.run_count, 79);
    assert_eq!(actual.excluded_incompatible_runs, 1);
    assert_eq!(actual.scored_runs, reference.scored_runs);
    assert_eq!(actual.valid_3d_runs, reference.valid_3d_runs);
    assert_eq!(actual.accuracy_hits, reference.accuracy_hits);
    assert_eq!(actual.accuracy_shots, reference.accuracy_shots);
    assert_eq!(actual.best_score.to_bits(), reference.best_score.to_bits());
    assert_eq!(actual.min_score.to_bits(), reference.min_score.to_bits());
    assert_eq!(actual.date_start, format_epoch_ms_date_local(epoch(6)));
    assert_eq!(actual.date_end, format_epoch_ms_date_local(epoch(84)));
    assert!(bincode::serialize(&actual.report).unwrap() == bincode::serialize(&reference.report).unwrap());
    assert!(serde_json::to_vec(&actual.report).unwrap() == serde_json::to_vec(&reference.report).unwrap());

    // Independent pre-optimization event concatenation; skip old, incomplete and backfill.
    let mut offset = 0.;
    let mut expected = vec![];
    for r in &serial[2..] {
        if crate::gui::data::is_backfill_coordinate_system(&r.accuracy_heatmap.coordinate_system) {
            continue;
        }
        for shot in &r.shot_events {
            let mut copy = shot.clone();
            copy.shot_id = expected.len() as u32 + 1;
            copy.t_ms = shot.t_ms + offset;
            expected.push(copy);
        }
        let last = r.shot_events.iter().map(|s| s.t_ms).fold(0., f64::max);
        offset += (r.session_meta.duration_sec * 1000.).max(last + 500.);
    }
    assert!(bincode::serialize(&actual.report.shot_events).unwrap() == bincode::serialize(&expected).unwrap());

    // A second cold call must read changed bytes even before the next header refresh.
    let mut changed = serial.last().unwrap().clone();
    changed.session_meta.integrity_check.official_score = 900.;
    fs::write(path(84), serde_json::to_vec(&changed).unwrap()).unwrap();
    let updated = load_and_aggregate_same_scenario(&matched, "Pasu", &mut backfilled).unwrap();
    assert_eq!(updated.best_score.to_bits(), 900f32.to_bits());
    fs::write(path(85), serde_json::to_vec(&sample(85)).unwrap()).unwrap();
    index.refresh(root, root, &mut rows);
    assert_ne!(sig, index.signature(&rows));
    assert_eq!(rows.len(), 84);
    let other = filter_same_scenario_entries(&rows, "Another", ScenarioTimeScope::AllTime, 0, "", "");
    let one = load_and_aggregate_same_scenario(&other, "Another", &mut backfilled).unwrap();
    assert_eq!(one.run_count, 1);
    assert_eq!(one.report.session_meta.scenario_name, "Another");
    assert!(load_and_aggregate_same_scenario(&[], "Pasu", &mut backfilled).is_none());
}

#[test]
fn legacy_streak_backfill_keeps_first_match_and_existing_values() {
    use crate::gui::data::apply_aggregate_streaks;
    use crate::types::{ReplayFrameTuple, ReplayTargetMeta, SessionReplayData};

    let tmp = StagingTempDir::with_prefix("kt-w6-replay-").unwrap();
    let dir = tmp.path();
    let replay = SessionReplayData {
        scenario_name: "Pasu".into(),
        duration_ms: 16,
        cam_keys: vec![(0, [0; 3])],
        target_catalog: vec![ReplayTargetMeta {
            target_uid: 1,
            collider_kind: crate::types::replay_collider_kind::SPHERE,
            radius_cm: 40.,
            half_height_cm: 40.,
            anchor_pos_cm: [1000, 0, 0],
        }],
        frames: vec![
            ReplayFrameTuple(0, 0, 0, 1, vec![1], vec![]),
            ReplayFrameTuple(8, 0, 0, 1, vec![], vec![]),
            ReplayFrameTuple(8, 0, 0, 1, vec![], vec![]),
        ],
        ..Default::default()
    };
    fs::write(dir.join("old.replay.json"), serde_json::to_vec(&replay).unwrap()).unwrap();
    for i in 0..3 {
        let mut r = sample(i);
        r.tracking_analysis.applicable = true;
        r.replay_file = Some("old.replay.json".into());
        fs::write(dir.join(format!("{i}.json")), serde_json::to_vec(&r).unwrap()).unwrap();
    }
    let mut rows = vec![];
    scan_sessions_recursive_one_level(dir, &mut rows);
    rows.sort_by_key(|s| s.epoch_ms);
    rows[1].max_on_target_streak_ms = 88.;
    let mut updates = vec![];
    let matched = rows.iter().collect::<Vec<_>>();
    load_and_aggregate_same_scenario(&matched, "Pasu", &mut updates).unwrap();
    assert_eq!(updates, vec![(rows[0].path.clone(), 24.), (rows[2].path.clone(), 24.)]);
    updates.push((rows[0].path.clone(), 66.));
    updates.push((rows[1].path.clone(), 77.));
    rows.push(rows[0].clone());
    apply_aggregate_streaks(&mut rows, updates);
    assert_eq!(rows.iter().map(|s| s.max_on_target_streak_ms).collect::<Vec<_>>(), [24., 88., 24., 0.]);
}

#[test]
fn paged_diagnosis_matches_full_history_after_changes() {
    let tmp = StagingTempDir::with_prefix("kt-w6-diag-").unwrap();
    let path = |i| tmp.path().join(format!("prior_{i}.json"));
    for i in 0..14 {
        fs::write(path(i), serde_json::to_vec(&sample(i)).unwrap()).unwrap();
    }
    let mut entries = vec![];
    scan_sessions_recursive_one_level(tmp.path(), &mut entries);
    assert_eq!(entries.len(), 14);
    let mut cache = SessionDiagnosisCache::default();
    let current = sample(50);
    let cur = tmp.path().join("current.json");
    let step = |cache: &mut SessionDiagnosisCache, generation, rows: &[SessionSummaryEntry]| {
        cache.get_or_compute(&current, Some(&cur), rows, None, generation).cloned()
    };
    assert!(step(&mut cache, 1, &entries).is_none());
    // A changed, already consumed report must be reread after a generation bump.
    let mut changed = read_report(&entries[0]).unwrap();
    changed.session_meta.integrity_check.official_score = 777.;
    fs::write(&entries[0].path, serde_json::to_vec(&changed).unwrap()).unwrap();
    fs::remove_file(&entries[1].path).unwrap();
    fs::write(path(20), serde_json::to_vec(&sample(20)).unwrap()).unwrap();
    entries.clear();
    scan_sessions_recursive_one_level(tmp.path(), &mut entries);
    assert_eq!(entries.len(), 14);
    fs::write(&entries[7].path, b"{").unwrap();
    let history: Vec<_> = entries.iter().filter_map(read_report).collect();
    let expected = diagnose_session(&DiagnosisInput {
        report: &current,
        history_reports: &history.iter().collect::<Vec<_>>(),
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert_eq!(expected.history_comparison.as_ref().unwrap().comparable_runs, 13);
    for _ in 0..3 {
        assert!(step(&mut cache, 2, &entries).is_none());
    }
    let actual = step(&mut cache, 2, &entries).unwrap();
    assert_eq!(bincode::serialize(&actual).unwrap(), bincode::serialize(&expected).unwrap());
    assert_eq!(step(&mut cache, 2, &entries).unwrap(), actual);
    assert!(step(&mut cache, 3, &entries).is_none());
    let other = tmp.path().join("other.json");
    assert!(cache.get_or_compute(&current, Some(&other), &entries, None, 3).is_none());
    let mut switched = current.clone();
    switched.session_meta.scenario_name = "Other".into();
    let empty = cache.get_or_compute(&switched, Some(&other), &entries, None, 3).unwrap();
    assert_eq!(empty.history_comparison.as_ref().unwrap().comparable_runs, 0);
    assert!(step(&mut cache, 3, &entries).is_none());
    assert_eq!(step(&mut cache, 4, &[]).unwrap().history_comparison.unwrap().comparable_runs, 0);
}

#[test]
fn same_generation_summary_change_cannot_publish_stale_partial_history() {
    let tmp = StagingTempDir::with_prefix("kt-w6-guard-").unwrap();
    for i in 0..12 {
        let file = tmp.path().join(format!("{i}.json"));
        fs::write(file, serde_json::to_vec(&sample(i)).unwrap()).unwrap();
    }
    let mut rows = vec![];
    scan_sessions_recursive_one_level(tmp.path(), &mut rows);
    let current = sample(20);
    let mut cache = SessionDiagnosisCache::default();
    assert!(cache.get_or_compute(&current, None, &rows, None, 1).is_none());
    rows[0].is_incomplete = true;
    // The already consumed row must be excluded before publishing, even if a
    // caller changed a summary without advancing the index generation.
    let report = (0..5).find_map(|_| {
        cache.get_or_compute(&current, None, &rows, None, 1).cloned()
    }).unwrap();
    assert_eq!(report.history_comparison.unwrap().comparable_runs, 11);
    rows[0].is_incomplete = false;
    assert!(cache.get_or_compute(&current, None, &rows, None, 1).is_none());
}
