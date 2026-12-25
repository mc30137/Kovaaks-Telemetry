//! 任务包 B2：官方 `.perf` / `Stats.csv` 解析边界测试夹具（生产公开接口层）。
//!
//! 去重挂载、排序稳定性与增量扫描口径在 `src/gui/official_history.rs` 的单元测试中覆盖
//! （这些类型为 `pub(crate)`，只能经 `cargo test --lib` 访问）；本文件固定住 `official_history`
//! 消费的解析契约，防止后续 UI 重构在「正常 60s 局」「0.75 SlowMo 变速局」「零开火秒」
//! 「损坏文件」与「无 `.perf` 伴随的纯 CSV」上放松校验或引入 panic。

use std::path::Path;

use kovaaks_telemetry::collector::perf_watcher::{
    parse_perf_protobuf, parse_perf_protobuf_with_timeline, parse_stats_csv_standalone,
};
use kovaaks_telemetry::temp_util::StagingTempDir;

// ---- protobuf 编码辅助（仅夹具使用，与 `performance.proto` v1 的字段编号一致） ----

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut byte = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn put_varint_field(out: &mut Vec<u8>, field: u32, v: u64) {
    put_varint(out, u64::from(field) << 3);
    put_varint(out, v);
}

fn put_bytes_field(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    put_varint(out, (u64::from(field) << 3) | 2);
    put_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn put_fixed32_field(out: &mut Vec<u8>, field: u32, value: f32) {
    put_varint(out, (u64::from(field) << 3) | 5);
    out.extend_from_slice(&value.to_le_bytes());
}

/// 事件元组：`(事件源相对秒, 开火, 命中, 未命中, 击杀, 得分增量)`。
type Event = (f32, u32, u32, u32, u32, f32);

/// 构造完整 `.perf` 字节流：头部（场景名/时间戳/预算与时间缩放）+ 逐事件消息。
fn build_perf(scenario: &str, duration_in_game_sec: f32, time_scale: f32, events: &[Event]) -> Vec<u8> {
    let mut header = Vec::new();
    put_bytes_field(&mut header, 1, scenario.as_bytes());
    put_varint_field(&mut header, 3, 1_765_360_800_000);
    let mut params = Vec::new();
    put_fixed32_field(&mut params, 1, duration_in_game_sec);
    put_fixed32_field(&mut params, 10, time_scale);
    put_bytes_field(&mut header, 5, &params);

    let mut blob = Vec::new();
    put_bytes_field(&mut blob, 1, &header);
    for &(rel_sec, fired, hit, missed, kills, score) in events {
        let mut ev = Vec::new();
        put_fixed32_field(&mut ev, 1, rel_sec);
        for (field, count) in [(2u32, fired), (3, hit), (4, missed), (8, kills)] {
            if count > 0 {
                let mut payload = Vec::new();
                put_varint_field(&mut payload, 1, u64::from(count));
                put_bytes_field(&mut ev, field, &payload);
            }
        }
        if score != 0.0 {
            let mut payload = Vec::new();
            put_fixed32_field(&mut payload, 1, score);
            put_bytes_field(&mut ev, 7, &payload);
        }
        put_bytes_field(&mut blob, 2, &ev);
    }
    blob
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn perf_timeline_buckets_normal_60s_run_by_wall_clock_second() {
    let dir = StagingTempDir::with_prefix("kw-b2-normal-").unwrap();
    let path = write(
        dir.path(),
        "normal.perf",
        &build_perf(
            "1wall 6targets small",
            60.0,
            1.0,
            &[
                (0.0, 3, 2, 1, 0, 5.0),
                (12.0, 4, 4, 0, 1, 20.0),
                (59.9, 3, 0, 3, 0, 0.0),
            ],
        ),
    );

    let decoded = parse_perf_protobuf_with_timeline(&path).unwrap();
    assert!((decoded.summary.duration_sec - 60.0).abs() < 1e-4);
    assert!((decoded.time_scale - 1.0).abs() < 1e-6);
    assert!(decoded.has_timed_events);
    assert_eq!(decoded.timeline.len(), 60, "标轴必须按实际有效时长逐秒展开");

    assert_eq!(decoded.timeline[0].shots_fired, 3);
    assert_eq!(decoded.timeline[0].shots_hit, 2);
    assert_eq!(decoded.timeline[0].shots_missed, 1);
    assert!((decoded.timeline[0].accuracy_pct.unwrap() - 66.666_67).abs() < 1e-3);

    assert_eq!(decoded.timeline[12].shots_fired, 4);
    assert_eq!(decoded.timeline[12].kills, 1);
    assert!((decoded.timeline[12].score_delta - 20.0).abs() < 1e-4);

    // 59.9s 事件必须落在最后一秒：开火 3 发全未命中 -> 命中率 0%，而非缺值
    assert_eq!(decoded.timeline[59].shots_missed, 3);
    assert_eq!(decoded.timeline[59].accuracy_pct, Some(0.0));

    for bucket in &decoded.timeline {
        if bucket.shots_fired == 0 {
            assert_eq!(bucket.accuracy_pct, None, "零开火秒的命中率必须为 None");
            assert_eq!(bucket.kills, 0);
            assert_eq!(bucket.score_delta, 0.0);
        } else {
            assert!(bucket.accuracy_pct.is_some());
        }
    }

    // 汇总口径与逐秒桶之和一致
    let fired: u32 = decoded.timeline.iter().map(|b| b.shots_fired).sum();
    let score: f32 = decoded.timeline.iter().map(|b| b.score_delta).sum();
    assert_eq!(fired, decoded.summary.official_shots_fired);
    assert_eq!(decoded.summary.official_shots_fired, 10);
    assert_eq!(decoded.summary.official_shots_hit, 6);
    assert_eq!(decoded.summary.official_kills, 1);
    assert!((score - decoded.summary.official_score).abs() < 1e-4);
}

#[test]
fn perf_timeline_maps_075_slowmo_game_seconds_onto_wall_clock_axis() {
    let dir = StagingTempDir::with_prefix("kw-b2-slowmo-").unwrap();
    // 75% SlowMo：`.perf` 预算存的是 45s（60s × 0.75），墙钟真实时长仍为 60s
    let path = write(
        dir.path(),
        "slowmo.perf",
        &build_perf(
            "1wall 6targets small",
            45.0,
            0.75,
            &[(0.75, 2, 1, 0, 0, 10.0), (44.25, 0, 0, 0, 1, 0.0)],
        ),
    );

    let decoded = parse_perf_protobuf_with_timeline(&path).unwrap();
    assert!((decoded.summary.duration_sec - 60.0).abs() < 1e-4);
    assert!((decoded.time_scale - 0.75).abs() < 1e-6);
    assert_eq!(decoded.timeline.len(), 60, "变速局标轴必须按墙钟 60s 展开而非 45s");

    // 游戏内 0.75s -> 墙钟 1.0s
    assert_eq!(decoded.timeline[0].shots_fired, 0);
    assert_eq!(decoded.timeline[0].accuracy_pct, None);
    assert_eq!(decoded.timeline[1].shots_fired, 2);
    assert_eq!(decoded.timeline[1].shots_hit, 1);
    assert_eq!(decoded.timeline[1].accuracy_pct, Some(50.0));
    // 游戏内 44.25s -> 墙钟 59.0s
    assert_eq!(decoded.timeline[59].kills, 1);
    assert_eq!(decoded.timeline[58].kills, 0);
}

#[test]
fn scaled_header_does_not_rescale_a_wall_clock_tick_stream_or_fill_true_gaps() {
    let dir = StagingTempDir::with_prefix("kw-wall-ticks-").unwrap();
    for scale in [0.8_f32, 0.9, 1.0] {
        for omitted in [None, Some(21)] {
            let events: Vec<Event> = (1..=60)
                .filter(|&tick| Some(tick) != omitted)
                .map(|tick| {
                    let jitter = if tick % 4 == 0 { 0.001 } else { -0.007 };
                    (tick as f32 + jitter, 2, 1, 1, 0, 1.0)
                })
                .collect();
            let path = write(dir.path(), "wall.perf", &build_perf("wall ticks", 60.0 * scale, scale, &events));
            let run = parse_perf_protobuf_with_timeline(&path).unwrap();
            assert!((run.summary.duration_sec - 60.0).abs() < 0.001);
            assert_eq!(run.timeline.len(), 60);
            for (index, bucket) in run.timeline.iter().enumerate() {
                assert_eq!(bucket.sec, index as u32);
                let active = Some(index as i32 + 1) != omitted;
                assert_eq!(bucket.shots_fired, if active { 2 } else { 0 });
                assert_eq!(bucket.accuracy_pct, active.then_some(50.0));
            }
        }
    }
}

#[test]
fn exact_or_late_wall_ticks_align_only_when_the_entire_budget_grid_was_observed() {
    let dir = StagingTempDir::with_prefix("kw-tick-grid-").unwrap();
    for scale in [0.8_f32, 1.] {
        for jitter in [0., 0.001] {
            for complete in [false, true] {
                let events: Vec<Event> = (1..=60)
                    .filter(|tick| complete || *tick != 15)
                    .map(|tick| (tick as f32 + jitter, 1, 1, 0, 0, 1.))
                    .collect();
                let path = write(dir.path(), "grid.perf",
                    &build_perf("grid", 60. * scale, scale, &events));
                let run = parse_perf_protobuf_with_timeline(&path).unwrap();
                if complete {
                    assert_eq!(run.timeline.len(), 60);
                    assert!(run.timeline.iter().all(|b| b.shots_fired == 1));
                } else {
                    // Exact-looking event times without a complete grid are ambiguous;
                    // retain standard [start,end) indexing rather than inventing a tick.
                    assert_eq!(run.timeline[0].shots_fired, 0);
                    assert_eq!(run.timeline[15].shots_fired, 0);
                }
            }
        }
    }
}

#[test]
fn incomplete_wall_stream_is_not_stretched_to_a_complete_minute() {
    let dir = StagingTempDir::with_prefix("kw-partial-wall-").unwrap();
    let path = write(dir.path(), "partial.perf", &build_perf("partial", 48., 0.8,
        &[(0.20, 1, 1, 0, 0, 1.), (47.99, 1, 1, 0, 0, 1.)]));
    let run = parse_perf_protobuf_with_timeline(&path).unwrap();
    assert_eq!(run.timeline.len(), 48);
    assert_eq!(run.timeline[47].shots_fired, 1);
}

#[test]
fn perf_reports_no_timeline_when_events_carry_no_relative_seconds() {
    let dir = StagingTempDir::with_prefix("kw-b2-notimeline-").unwrap();
    // 无 f1 相对秒的事件：只累计汇总，不得编造逐秒曲线
    let mut header = Vec::new();
    put_bytes_field(&mut header, 1, b"Air Pure");
    let mut params = Vec::new();
    put_fixed32_field(&mut params, 1, 60.0);
    put_bytes_field(&mut header, 5, &params);
    let mut blob = Vec::new();
    put_bytes_field(&mut blob, 1, &header);
    let mut ev = Vec::new();
    let mut fired = Vec::new();
    put_varint_field(&mut fired, 1, 7);
    put_bytes_field(&mut ev, 2, &fired);
    put_bytes_field(&mut blob, 2, &ev);
    let path = write(dir.path(), "no_time.perf", &blob);

    let decoded = parse_perf_protobuf_with_timeline(&path).unwrap();
    assert!(!decoded.has_timed_events);
    assert!(decoded.timeline.is_empty(), "缺失相对秒时不得绘制假零值曲线");
    assert_eq!(decoded.summary.official_shots_fired, 7);
}

#[test]
fn corrupt_perf_inputs_return_err_without_panicking() {
    let dir = StagingTempDir::with_prefix("kw-b2-corrupt-").unwrap();
    let cases: &[(&str, &[u8])] = &[
        ("empty.perf", b""),
        // field 1 / wire 2 声明 127 字节负载，实际只剩 1 字节
        ("truncated.perf", &[0x0A, 0x7F, 0x01]),
        // wire type 3（已废弃的 start-group）不受支持
        ("wire_type.perf", &[0x0B]),
        // 顶层 field 2 是 varint 而非事件子消息
        ("event_type.perf", &[0x10, 0x01]),
        // 随机垃圾字节
        ("garbage.perf", &[0xFF, 0xFF, 0x00, 0x99, 0xFE]),
    ];

    for (name, bytes) in cases {
        let path = write(dir.path(), name, bytes);
        assert!(
            parse_perf_protobuf(&path).is_err(),
            "{name} 必须返回 Err 而不是 panic 或伪造成绩"
        );
        assert!(
            parse_perf_protobuf_with_timeline(&path).is_err(),
            "{name} 的逐秒曲线解码同样必须返回 Err"
        );
    }

    // 缺少场景名但结构完整：同样按「不完整头部」拒收
    let mut header_only = Vec::new();
    let mut params = Vec::new();
    put_fixed32_field(&mut params, 1, 60.0);
    let mut header = Vec::new();
    put_bytes_field(&mut header, 5, &params);
    put_bytes_field(&mut header_only, 1, &header);
    let path = write(dir.path(), "no_scenario.perf", &header_only);
    assert!(parse_perf_protobuf(&path).is_err());
}

#[test]
fn csv_only_record_with_non_utf8_bytes_parses_without_perf_companion() {
    let dir = StagingTempDir::with_prefix("kw-b2-csv-").unwrap();
    let mut raw = Vec::new();
    raw.extend_from_slice(b"\xEF\xBB\xBFScenario,Custom ");
    raw.extend_from_slice(&[0xFF, 0xFE, 0x80]);
    raw.extend_from_slice(
        b"\nScore,120.5\n\
Kills,12\n\
Hit Count,24\n\
Miss Count,6\n\
Pause Count,1\n\
Pause Duration,2.5\n\
Challenge Start,10:00:00.000\n\
Challenge End,10:01:05.000\n\
Fight Time,00:00:57.500\n",
    );
    let csv = write(dir.path(), "csv-only Stats.csv", &raw);

    let summary = parse_stats_csv_standalone(&csv).unwrap();
    assert!(!summary.perf_file_matched);
    assert!(summary.scenario_name.starts_with("Custom "), "非法字节必须容错解码而非整局拒收");
    assert!((summary.official_score - 120.5).abs() < 1e-4);
    assert_eq!(summary.official_shots_fired, 30);
    assert_eq!(summary.official_shots_hit, 24);
    assert_eq!(summary.official_kills, 12);
    assert_eq!(summary.pauses, Some((1, 2.5)));
    // 墙钟 65s 扣除暂停 2.5s = 62.5s
    assert!((summary.csv_wall_duration_sec - 62.5).abs() < 1e-6);
    assert!((summary.csv_fight_time_sec - 57.5).abs() < 1e-6);
}

#[test]
fn csv_without_score_or_scenario_is_rejected() {
    let dir = StagingTempDir::with_prefix("kw-b2-csv-bad-").unwrap();

    let no_score = write(
        dir.path(),
        "no_score Stats.csv",
        b"Scenario,Pasu\nKills,3\nHit Count,3\nMiss Count,1\nFight Time,60.0\n",
    );
    assert!(parse_stats_csv_standalone(&no_score).is_err(), "缺少 Score 不得视为合法成绩");

    let no_scenario = write(
        dir.path(),
        "no_scenario Stats.csv",
        b"Score,90.0\nKills,3\nHit Count,3\nMiss Count,1\nFight Time,60.0\n",
    );
    assert!(parse_stats_csv_standalone(&no_scenario).is_err(), "缺少场景名不得视为合法成绩");

    let no_counts = write(
        dir.path(),
        "no_counts Stats.csv",
        b"Scenario,Pasu\nScore,90.0\nFight Time,60.0\n",
    );
    assert!(
        parse_stats_csv_standalone(&no_counts).is_err(),
        "纯 CSV 记录缺少可对账的开火/命中数时必须拒收"
    );
}

// --- 第五阶段独立审计：只追加验证，不更改生产解析逻辑。 ---

#[test]
fn audit_signed_score_and_count_bins_match_independent_oracle() {
    // 各局有重复秒桶、明确零开火秒及正负分；事件不置于边界以避开不同时间栅格解释。
    let dir = StagingTempDir::with_prefix("audit56-score-oracle-").unwrap();
    {
        let scale=1.0f32;
        for seed in 1..=16_u64 {
            let mut x=seed;
            let mut expected=[(0u32,0u32,0u32,0i32);60];
            let mut events=Vec::new();
            for i in 0..90 {
                x^=x<<13;x^=x>>7;x^=x<<17;
                // 整局不会呈规则整秒 tick。墙钟分布由生成器直接指定。
                let b=if i==0 {59} else {(x%60) as usize};
                let f=1+(x%5) as u32; let h=(x.rotate_left(11)%(u64::from(f)+1)) as u32;
                let score=if i%7==0 { -3 } else { 5 };
                expected[b].0+=f;expected[b].1+=h;expected[b].2+=f-h;expected[b].3+=score;
                events.push(((b as f32+0.37)*scale,f,h,f-h,0,score as f32));
            }
            events.sort_by(|a,b| a.0.total_cmp(&b.0));
            let path=write(dir.path(),"oracle.perf",&build_perf("synthetic oracle",60.0*scale,scale,&events));
            let d=parse_perf_protobuf_with_timeline(&path).unwrap();
            assert_eq!(d.timeline.len(),60);
            for (b,expect) in d.timeline.iter().zip(expected) {
                assert_eq!((b.shots_fired,b.shots_hit,b.shots_missed), (expect.0,expect.1,expect.2));
                assert_eq!(b.score_delta,expect.3 as f32);
                assert_eq!(b.accuracy_pct.is_none(),expect.0==0);
            }
            assert_eq!(d.summary.official_shots_fired,expected.iter().map(|b|b.0).sum::<u32>());
            assert_eq!(d.summary.official_shots_hit,expected.iter().map(|b|b.1).sum::<u32>());
            assert_eq!(d.summary.official_score,expected.iter().map(|b|b.3).sum::<i32>() as f32);
        }
    }
}

#[test]
fn audit_csv_fight_time_does_not_contradict_observed_full_perf_tail() {
    use kovaaks_telemetry::collector::perf_watcher::PerfWatcher;
    let dir=StagingTempDir::with_prefix("audit56-csv-tail-").unwrap();
    let mut watcher=PerfWatcher::with_dirs(dir.path().into(),dir.path().into(),std::time::Duration::ZERO);
    let p=write(dir.path(),"tail Performance.perf",&build_perf("synthetic normal",60.,1.,&[
        (0.1,1,1,0,1,5.),(47.5,1,1,0,1,5.),(59.9,1,0,1,0,-1.)
    ]));
    let decoded=parse_perf_protobuf_with_timeline(&p).unwrap();
    assert_eq!(decoded.summary.duration_sec,60.);
    assert_eq!(decoded.timeline[59].shots_fired,1);
    assert!(decoded.observed_last_wall_sec>59.8);
    let _csv=write(dir.path(),"tail Stats.csv",b"Scenario,synthetic normal\nScore,9\nChallenge Start,12:00:00\nFight Time,48.5\nPause Count,0\nPause Duration,0\nTime Remaining,0.0\nKills,2\nHit Count,2\nMiss Count,1\n\nKill #,Timestamp,Target\n1,12:00:00.100,A\n2,12:00:47.500,A\n");
    let rounds=watcher.poll_new_summary();
    assert_eq!(rounds.len(),1);
    let summary=&rounds[0];
    println!("AUDIT csv duration={} budget={} independent_last_wall={} last_bucket_fired={}",summary.duration_sec,summary.scenario_budget_sec,decoded.observed_last_wall_sec,decoded.timeline[59].shots_fired);
    assert!(summary.duration_sec>=decoded.observed_last_wall_sec,"不能把已经观察到的尾部开火放到有效局长之外");
}

#[test]
fn audit_completed_timer_guard_does_not_override_other_csv_clock_evidence() {
    use kovaaks_telemetry::collector::perf_watcher::PerfWatcher;
    let dir=StagingTempDir::with_prefix("audit56-csv-guard-").unwrap();
    let standard="Scenario,synthetic normal\nScore,9\nChallenge Start,12:00:00\nFight Time,48.5\nPause Count,0\nPause Duration,0\nTime Remaining,0.0\nKills,2\nHit Count,2\nMiss Count,1\n\nKill #,Timestamp,Target\n1,12:00:00.100,A\n2,12:00:47.500,A\n";
    let variants=[
        ("positive",standard.to_owned(),60.,60.),
        ("no_tail",standard.to_owned(),60.,48.5),
        ("not_completed",standard.replace("Time Remaining,0.0","Time Remaining,10.0"),60.,48.5),
        ("unknown_completion",standard.replace("Time Remaining,0.0\n",""),60.,48.5),
        ("pause",standard.replace("Pause Count,0\nPause Duration,0","Pause Count,1\nPause Duration,2"),60.,48.5),
        ("counter_conflict",standard.replace("Hit Count,2","Hit Count,1"),60.,48.5),
        ("score_conflict",standard.replace("Score,9","Score,99"),60.,48.5),
        ("explicit_end",standard.replace("Fight Time,48.5","Challenge End,12:00:49\nFight Time,48.5"),60.,49.),
        ("long_budget",standard.to_owned(),1000.,48.5),
    ];
    for (name,csv_text,budget,expect) in variants {
        let mut watcher=PerfWatcher::with_dirs(dir.path().into(),dir.path().into(),std::time::Duration::ZERO);
        let last=if name=="no_tail" || name=="long_budget" {48.0} else {59.9};
        let _perf=write(dir.path(),&format!("{name} Performance.perf"),&build_perf("synthetic normal",budget,1.,&[
            (0.1,1,1,0,1,5.),(47.5,1,1,0,1,5.),(last,1,0,1,0,-1.),
        ]));
        let _csv=write(dir.path(),&format!("{name} Stats.csv"),csv_text.as_bytes());
        let rounds=watcher.poll_new_summary();
        assert_eq!(rounds.len(),1);
        assert_eq!(rounds[0].duration_sec,expect,"{name}");
    }
}
