use kovaaks_telemetry::collector::perf_watcher::parse_iso8601_epoch_ms;
use kovaaks_telemetry::gui::data::parse_timestamp_utc_to_epoch_ms;
use kovaaks_telemetry::types::{SessionReplayData, REPLAY_SCHEMA_VERSION};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;

#[derive(Debug, Deserialize)]
struct TimestampFixture {
    version: u32,
    cases: Vec<TimestampCase>,
}

#[derive(Debug, Deserialize)]
struct TimestampCase {
    id: String,
    input: String,
    perf_ms: Option<u64>,
    report_ms: Option<u64>,
}

#[test]
fn timestamp_contract_matches_fixture() {
    let fixture: TimestampFixture =
        serde_json::from_str(include_str!("fixtures/contracts/timestamps_v1.json"))
            .expect("timestamps_v1.json must be valid JSON");
    assert_eq!(fixture.version, 1);
    assert!(
        (40..=64).contains(&fixture.cases.len()),
        "expected 40-64 contract cases, got {}",
        fixture.cases.len()
    );

    let mut seen_ids = HashSet::new();
    for case in &fixture.cases {
        assert!(
            seen_ids.insert(case.id.as_str()),
            "duplicate case id: {}",
            case.id
        );
        assert_eq!(
            parse_iso8601_epoch_ms(&case.input),
            case.perf_ms,
            "perf_ms mismatch for case {}",
            case.id
        );
        assert_eq!(
            parse_timestamp_utc_to_epoch_ms(&case.input),
            case.report_ms,
            "report_ms mismatch for case {}",
            case.id
        );
    }
}

#[test]
fn timestamp_source_specific_formats() {
    let epoch = Some(1_700_000_000_000);
    for (input, perf, report) in [
        (
            "2023-01-01T00:00:00Z",
            Some(1_672_531_200_000),
            Some(1_672_531_200_000),
        ),
        ("2023-11-14 22:13:20", epoch, epoch),
        ("1", None, Some(1000)),
        ("2023-11-14T22:13:20+0000", epoch, None),
        ("2023-11-14T22:13:20-00", epoch, None),
        ("2023-11-14T22:13z", None, Some(1_699_999_980_000)),
        ("2023-11-14T23:13+01:00", None, Some(1_699_999_980_000)),
        (
            "2016-12-31T23:59:60Z",
            Some(1_483_228_800_000),
            Some(1_483_228_800_000),
        ),
    ] {
        assert_eq!(parse_iso8601_epoch_ms(input), perf, "{input}");
        assert_eq!(parse_timestamp_utc_to_epoch_ms(input), report, "{input}");
    }
}

#[test]
fn timestamp_rejects_malformed_fields_and_negative_utc() {
    for input in [
        "2023-11-14T22:13.5Z",
        "2023-11-14T22:13:20.Z",
        "2023-11-14T22:13:20+24:00",
        "2023-11-14T22:13:20-00:60",
        "2023-11-14T22:13:20+00x00",
        "2023-11-14T22:13:20+0:00",
        "2023-11-14T22:13:20+00:00Z",
        "1970-01-01T00:00:00+00:01",
    ] {
        assert_eq!(parse_iso8601_epoch_ms(input), None, "{input}");
        assert_eq!(parse_timestamp_utc_to_epoch_ms(input), None, "{input}");
    }
}

#[derive(Debug, Deserialize)]
struct ReplayFixture {
    version: u32,
    cases: Vec<ReplayCase>,
}

#[derive(Debug, Deserialize)]
struct ReplayCase {
    id: String,
    scenario_name: String,
    timestamp_utc: String,
    replay_file: String,
    sidecar: ReplaySidecar,
    accepted: bool,
    expected_source: String,
}

#[derive(Debug, Deserialize)]
struct ReplaySidecar {
    replay_version: String,
    scenario_name: String,
    session_start_utc_ms: Value,
    duration_ms: u32,
    frame_count: u32,
}

fn replay_sidecar_json(case: &ReplayCase) -> Value {
    let frames = (0..case.sidecar.frame_count)
        .map(|_| json!([8, 0, 0, 0, [], []]))
        .collect::<Vec<_>>();
    json!({
        "replay_version": case.sidecar.replay_version,
        "scenario_name": case.sidecar.scenario_name,
        "session_start_utc_ms": case.sidecar.session_start_utc_ms,
        "duration_ms": case.sidecar.duration_ms,
        "base_interval_ms": 8,
        "cam_origin_cm": [0, 0, 0],
        "cam_keys": [[0, [0, 0, 0]]],
        "target_catalog": [],
        "frames": frames,
        "events": [],
    })
}

#[test]
fn replay_identity_contract_matches_fixture() {
    let fixture: ReplayFixture =
        serde_json::from_str(include_str!("fixtures/contracts/replay_identity_v1.json"))
            .expect("replay_identity_v1.json must be valid JSON");
    assert_eq!(fixture.version, 1);

    let mut seen_ids = HashSet::new();
    for case in &fixture.cases {
        assert!(
            seen_ids.insert(case.id.as_str()),
            "duplicate case id: {}",
            case.id
        );

        let report_start = parse_timestamp_utc_to_epoch_ms(&case.timestamp_utc)
            .unwrap_or_else(|| panic!("timestamp_utc must parse for case {}", case.id));
        let sidecar_start = case
            .sidecar
            .session_start_utc_ms
            .as_i64()
            .and_then(|v| u64::try_from(v).ok());
        let filename_ok = case.replay_file.ends_with(".replay.json")
            && !case.replay_file.contains(['/', '\\', ':'])
            && !case.replay_file.contains("..");
        let accepted = filename_ok
            && case.sidecar.replay_version == REPLAY_SCHEMA_VERSION
            && !case.scenario_name.is_empty()
            && case.sidecar.scenario_name == case.scenario_name
            && sidecar_start == Some(report_start)
            && case.sidecar.frame_count >= 2
            && case.sidecar.duration_ms > 0;
        assert_eq!(
            accepted, case.accepted,
            "accepted mismatch for case {}",
            case.id
        );
        let expected_source = if case.accepted {
            "same_dir"
        } else {
            "rejected"
        };
        assert_eq!(
            case.expected_source, expected_source,
            "expected_source mismatch for case {}",
            case.id
        );

        // SessionReplayData 反序列化边界：非整数起点（bool/浮点）必须失败；
        // 结构类型正确但语义非法的侧车可正常反序列化，由校验层拒绝。
        let value = replay_sidecar_json(case);
        let parsed = serde_json::from_value::<SessionReplayData>(value);
        if case.sidecar.session_start_utc_ms.is_i64() {
            let replay = parsed.unwrap_or_else(|err| {
                panic!(
                    "case {} should deserialize as SessionReplayData: {err}",
                    case.id
                )
            });
            assert_eq!(
                replay.replay_version, case.sidecar.replay_version,
                "replay_version mismatch for case {}",
                case.id
            );
            assert_eq!(
                replay.scenario_name, case.sidecar.scenario_name,
                "scenario_name mismatch for case {}",
                case.id
            );
            assert_eq!(
                u64::try_from(replay.session_start_utc_ms).ok(),
                sidecar_start,
                "session_start_utc_ms mismatch for case {}",
                case.id
            );
            assert_eq!(
                replay.duration_ms, case.sidecar.duration_ms,
                "duration_ms mismatch for case {}",
                case.id
            );
            assert_eq!(
                replay.frames.len(),
                case.sidecar.frame_count as usize,
                "frame_count mismatch for case {}",
                case.id
            );
        } else {
            assert!(
                parsed.is_err(),
                "case {} must reject non-integer session_start_utc_ms during deserialization",
                case.id
            );
        }
    }
}
