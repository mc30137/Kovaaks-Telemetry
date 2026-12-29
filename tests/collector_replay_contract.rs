//! Synthetic frame windows only. Exercise the same typed JSON as the disk readers.
use kovaaks_telemetry::collector::ring_buffer::FrameRingBuffer;
use kovaaks_telemetry::exporter::ai_coach_schema::sanitize_report_non_finite;
use kovaaks_telemetry::replay_recorder::{
    build_local_count_timeline, build_replay_json_for_report,
    build_replay_json_with_target_duration, build_session_replay, quantize_angle, to_compact_json,
    MAX_REPLAY_FRAMES,
};
use kovaaks_telemetry::types::SessionReplayData;
use kovaaks_telemetry::{
    analyze_session, AiCoachSessionReport, BotSnapshot, OfficialPerfSummary, WorldFrameSnapshot,
};

fn frame(t: u32, fired: u32) -> WorldFrameSnapshot {
    let mut f = WorldFrameSnapshot {
        timestamp_ms: t as f64,
        shots_fired_total: fired,
        weapon_actor_id: 1,
        active_bots_count: 1,
        ..Default::default()
    };
    f.bots[0] = BotSnapshot {
        actor_id: 7,
        pos: [1000., 0., 0.],
        radius: 30.,
        half_height: 30.,
        health: 100.,
        max_health: 100.,
        ..Default::default()
    };
    f
}

#[test]
fn zero_capacity_discards_frames_in_both_modes() {
    let mut ring = FrameRingBuffer::with_capacity(0);
    for retain in [false, true] {
        if retain {
            ring.retain_started_rounds();
        }
        ring.push(frame(0, 1));
        assert!(ring.is_empty());
        assert!(ring.drain_to_vec().is_empty());
    }
}

#[test]
fn reset_on_first_wrap_preserves_started_round_until_drain() {
    let mut ring = FrameRingBuffer::with_capacity(2);
    ring.retain_started_rounds();
    for f in [frame(0, 0), frame(2, 1), frame(4, 0), frame(6, 0)] {
        ring.push(f);
    }
    let times = |r: &mut FrameRingBuffer| {
        r.drain_to_vec()
            .iter()
            .map(|f| f.timestamp_ms)
            .collect::<Vec<_>>()
    };
    assert_eq!(times(&mut ring), [0., 2., 4., 6.]);
    for t in 7..12 {
        ring.push(frame(t, 0));
    }
    assert_eq!(times(&mut ring), [10., 11.]);
}

#[test]
fn invalid_optional_clock_evidence_does_not_break_report_roundtrip() {
    let mut report = AiCoachSessionReport::default();
    let ic = &mut report.session_meta.integrity_check;
    ic.official_pauses = Some((1, f64::NAN));
    ic.analyzed_frame_span_sec = Some(f64::INFINITY);
    sanitize_report_non_finite(&mut report);
    let json = serde_json::to_string(&report).unwrap();
    let decoded: AiCoachSessionReport = serde_json::from_str(&json).unwrap();
    let ic = decoded.session_meta.integrity_check;
    assert!(ic.has_pause());
    assert!(ic.official_pauses.is_none());
    assert!(ic.analyzed_frame_span_sec.is_none());
    assert!(!json.contains("analyzed_frame_span_sec"));
}

#[test]
fn counter_overflow_cannot_masquerade_as_exact_official_match() {
    let frames = [frame(0, 0), frame(8, u32::MAX), frame(16, 0), frame(24, 1)];
    let perf = OfficialPerfSummary {
        perf_file_matched: true,
        official_shots_fired: u32::MAX,
        ..Default::default()
    };
    let check =
        |f: &[WorldFrameSnapshot]| analyze_session(f, Some(&perf)).session_meta.integrity_check;
    assert!(!check(&frames[..2]).incomplete_frames());
    assert!(check(&frames).incomplete_frames());
}

#[test]
fn unrepresentable_timeline_is_omitted_without_losing_replay() {
    let frames = [frame(0, 0), frame(8, u32::MAX), frame(16, 0), frame(24, 1)];
    let timeline = |base| build_local_count_timeline(&frames[..2], 0, true, (base, 0), 0);
    assert_eq!(timeline(0).unwrap().clock.total_fired, u32::MAX);
    assert!(timeline(1).is_none());
    let replay = build_session_replay(&frames, "test", 0, false).unwrap();
    assert!(replay.count_timeline.is_none());
    assert_eq!(replay.frames.len(), 4);
}

#[test]
fn segment_ids_never_alias_when_weapon_changes_exhaust_u16() {
    let n = usize::from(u16::MAX) + 1;
    let frames: Vec<_> = (0..=n)
        .map(|i| WorldFrameSnapshot {
            timestamp_ms: 2. * i as f64,
            weapon_actor_id: 1 + (i % 2) as u64,
            ..Default::default()
        })
        .collect();
    let timeline = build_local_count_timeline(&frames[..n], 0, true, (0, 0), 0).unwrap();
    assert_eq!(timeline.segments.last().unwrap().segment_id, u16::MAX);
    assert!(build_local_count_timeline(&frames, 0, true, (0, 0), 0).is_none());
}

#[test]
fn discarded_prefix_events_do_not_consume_the_visible_event_budget() {
    // 1,201 misses in the discarded prefix, then a single miss at the visible endpoint.
    let n = MAX_REPLAY_FRAMES + 1_202;
    let frames: Vec<_> = (0..n)
        .map(|i| frame(i as u32 * 8, i.min(1_201) as u32 + u32::from(i == n - 1)))
        .collect();
    let replay = build_session_replay(&frames, "test", 0, false).unwrap();
    assert_eq!(replay.source_start_ms, Some(1_202 * 8));
    assert_eq!(replay.events.len(), 1);
    assert_eq!(replay.events[0].t_offset_ms, replay.duration_ms);
    assert_eq!(replay.count_timeline.unwrap().clock.total_fired, 1_202);
}

#[test]
fn replay_rejects_unreadable_geometry_and_corrupt_json() {
    let frames = [frame(0, 0), frame(8, 1)];
    let mut replay = build_session_replay(&frames, "test", 0, false).unwrap();
    let json = to_compact_json(&replay).unwrap();
    for end in [0, json.len() / 2, json.len() - 1] {
        assert!(serde_json::from_str::<SessionReplayData>(&json[..end]).is_err());
    }
    let mut corrupt = serde_json::to_value(&replay).unwrap();
    corrupt["frames"][1][0] = 65_536.into();
    assert!(serde_json::from_value::<SessionReplayData>(corrupt).is_err());
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        replay.target_catalog[0].radius_cm = bad;
        assert!(to_compact_json(&replay).is_none());
        let mut bad_frames = frames;
        bad_frames[0].bots[0].half_height = bad;
        assert!(build_session_replay(&bad_frames, "test", 0, false).is_none());
    }
}

#[test]
fn quantized_extremes_preserve_direction() {
    let mut frames = [frame(0, 0), frame(8, 0)];
    frames[0].bots[0].pos = [f32::MAX, f32::MIN, 0.];
    frames[1].bots[0].pos = [f32::MIN, f32::MAX, 0.];
    frames[0].cam_pos[0] = f32::MIN;
    frames[1].cam_pos[0] = f32::MAX;
    let replay = build_session_replay(&frames, "test", 0, true).unwrap();
    assert_eq!(replay.frames[1].5, [(1, i16::MIN, i16::MAX, 0)]);
    assert_eq!(replay.cam_keys.len(), 2);
    for bad in [f32::NAN, -1., f32::INFINITY] {
        assert_eq!(quantize_angle(5., bad), 0);
    }
}

#[test]
fn invalid_frame_clocks_cannot_become_replay_or_count_anchors() {
    for bad in [f64::NAN, f64::INFINITY, -1., 20., u32::MAX as f64 + 1.] {
        let mut frames = [frame(0, 0), frame(8, 1), frame(16, 2)];
        frames[1].timestamp_ms = bad;
        assert!(build_session_replay(&frames, "test", 0, true).is_none());
        assert!(build_local_count_timeline(&frames, 0, true, (0, 0), 0).is_none());
    }
}

#[test]
fn filtered_opening_keeps_camera_origin_and_requires_two_frames() {
    let mut frames = [frame(0, 0), frame(8, 0), frame(16, 0)];
    frames[0].active_bots_count = 0;
    assert!(build_session_replay(&frames[..2], "test", 0, false).is_none());
    let replay = build_session_replay(&frames, "test", 0, false).unwrap();
    assert_eq!(replay.cam_keys[0], (0, replay.cam_origin_cm));
    assert_eq!(replay.frames[0].dt_ms(), 8);
}

#[test]
fn report_replay_start_must_match_after_timezone_conversion() {
    let frames = [frame(0, 0), frame(8, 1)];
    let mut report = analyze_session(&frames, None);
    report.session_meta.timestamp_utc = "1969-12-31T23:00:00.001-01:00".into();
    let (json, bytes) = build_replay_json_for_report(&frames, &report, 1).unwrap();
    assert_eq!(json.len(), bytes);
    let replay: SessionReplayData = serde_json::from_str(&json).unwrap();
    assert_eq!(replay.count_timeline.unwrap().clock.session_start_utc_ms, 1);
    for mismatch in [-1, 0, 2] {
        assert!(build_replay_json_for_report(&frames, &report, mismatch).is_none());
    }
    report.session_meta.timestamp_utc = "-1".into();
    assert!(build_replay_json_for_report(&frames, &report, 1).is_none());
    report.session_meta.timestamp_utc.clear();
    assert!(build_replay_json_for_report(&frames, &report, 1).is_some());
    report.session_meta.scenario_name.clear();
    assert!(build_replay_json_for_report(&frames, &report, 1).is_none());
    assert!(build_session_replay(&frames, "", 1, false).is_some());
}

#[test]
fn padding_uses_full_source_clock_and_respects_frame_budget() {
    let frames: Vec<_> = (0..=MAX_REPLAY_FRAMES)
        .map(|i| frame(i as u32 * 8, 0))
        .collect();
    let end = frames.last().unwrap().timestamp_ms as u32;
    for target in [end, end + 2000, end + 2001] {
        let (json, _) =
            build_replay_json_with_target_duration(&frames, "test", 0, true, Some(target)).unwrap();
        let replay: SessionReplayData = serde_json::from_str(&json).unwrap();
        let duration: u32 = replay.frames.iter().map(|f| u32::from(f.dt_ms())).sum();
        assert_eq!(duration, replay.duration_ms);
        assert_eq!(
            replay.source_start_ms.unwrap() + duration,
            if target > end + 2000 { end } else { target }
        );
        assert_eq!(replay.frames.len(), MAX_REPLAY_FRAMES);
        assert_eq!(replay.frames[0].4, [1]);
        assert_eq!(replay.count_timeline.unwrap().duration_ms, end);
    }
}
