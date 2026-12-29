//! 500 Hz 合成帧，配对成绩只写入独立临时目录。
#[path = "support/perf.rs"]
mod perf;

use kovaaks_telemetry::{
    analytics::switching_analyzer::detect_kills,
    analyze_session,
    collector::perf_watcher::{
        parse_perf_protobuf_with_timeline, parse_stats_csv_standalone, select_round_index_for_perf,
        split_frames_at_reset, CompletedRoundFrames, PerfWatcher,
    },
    math::projection_3d::detect_and_project_shots,
    replay_recorder::build_replay_json_for_report,
    temp_util::StagingTempDir,
    types::SessionReplayData,
    AiCoachSessionReport, BotSnapshot, OfficialPerfSummary, WorldFrameSnapshot,
};
use perf::{build_perf, Event};
use std::{fs, time::Duration};

fn bot(actor_id: u64, y: f32, z: f32) -> BotSnapshot {
    BotSnapshot {
        actor_id,
        pos: [1000., y, z],
        radius: 25.,
        half_height: 25.,
        health: 100.,
        max_health: 100.,
        ..Default::default()
    }
}

fn frames(end: u32, mut counts: impl FnMut(u32) -> (u32, u32)) -> Vec<WorldFrameSnapshot> {
    (0..=end)
        .step_by(2)
        .map(|t| {
            let (fired, hit) = counts(t);
            let mut f = WorldFrameSnapshot {
                timestamp_ms: t as f64,
                weapon_actor_id: 1,
                active_bots_count: 1,
                shots_fired_total: fired,
                shots_hit_total: hit,
                raw_input_events: u64::from(t / 2),
                ..Default::default()
            };
            f.bots[0] = bot(10, 0., 0.);
            f
        })
        .collect()
}

fn replay(input: &[WorldFrameSnapshot], report: &AiCoachSessionReport) -> SessionReplayData {
    let (json, _) = build_replay_json_for_report(input, report, 1765360800000).unwrap();
    serde_json::from_str(&json).unwrap()
}

fn watcher(dir: &StagingTempDir) -> PerfWatcher {
    PerfWatcher::with_dirs(dir.path().into(), dir.path().into(), Duration::ZERO)
}

#[test]
fn static_restart_pause_first_frame_and_late_attach() {
    let dir = StagingTempDir::with_prefix("kw-static-").unwrap();
    let mut score_feed = watcher(&dir);
    for (run, score) in [("01", 120.), ("02", 140.)] {
        let events = [
            (0., 1, 1, 0, 1, 10.),
            (3., 10, 8, 2, 8, 90.),
            (6., 1, 1, 0, 1, score - 100.),
        ];
        fs::write(
            dir.path().join(format!("{run} Performance.perf")),
            build_perf("1wall 6targets", 6., 1., &events),
        )
        .unwrap();
    }
    fs::write(dir.path().join("02 Stats.csv"),"Scenario,1wall 6targets\nScore,140\nKills,10\nHit Count,10\nMiss Count,2\nPause Count,1\nPause Duration,1.0\n").unwrap();
    let history = score_feed.poll_new_rounds();
    assert_eq!(history.len(), 2);
    assert!(score_feed.poll_new_rounds().is_empty());
    let counts = |t: u32| {
        let n = if t == 6000 { 12 } else { 1 + (t / 500).min(10) };
        (n, n - u32::from(n >= 4) - u32::from(n >= 8))
    };
    // t=0 时计数已为 1，绝对读数不是一次可定位增量。保留官方首枪与末枪。
    let input = frames(6000, counts);
    let first = analyze_session(&input, Some(&history[0].1));
    let ic = &first.session_meta.integrity_check;
    assert_eq!(
        (
            ic.official_score,
            ic.official_shots_fired,
            ic.official_shots_hit
        ),
        (120., 12, 10)
    );
    assert_eq!((ic.telemetry_shots_fired, ic.telemetry_shots_hit), (11, 9));
    assert_eq!(first.shot_events.first().unwrap().t_ms, 500.);
    assert_eq!(first.shot_events.last().unwrap().t_ms, 6000.);
    assert!(ic.incomplete_frames());
    // 首帧有零基线，首个增量来自下一次实读。
    let mut complete = input;
    complete[0].shots_fired_total = 0;
    complete[0].shots_hit_total = 0;
    let full = analyze_session(&complete, Some(&history[0].1));
    assert!(!full
        .session_meta
        .integrity_check
        .frame_analysis_unavailable());
    assert_eq!(full.shot_events.first().unwrap().t_ms, 2.);
    assert_eq!(full.shot_events.len(), 12);
    let late = analyze_session(&complete[1500..], Some(&history[0].1));
    assert!(late.session_meta.integrity_check.incomplete_frames());
    assert_eq!(late.session_meta.integrity_check.official_score, 120.);
    let paused = frames(7000, |t| {
        if t == 0 {
            (0, 0)
        } else {
            counts(t - t.saturating_sub(3000).min(1000))
        }
    });
    let paused = analyze_session(&paused, Some(&history[1].1));
    let ic = &paused.session_meta.integrity_check;
    assert_eq!(
        (
            ic.official_score,
            ic.telemetry_shots_fired,
            ic.telemetry_shots_hit
        ),
        (140., 12, 10)
    );
    assert!(ic.has_pause() && ic.frame_analysis_unavailable());
    assert!(!ic.incomplete_frames());
}

#[test]
fn jumping_targets_switch_and_reused_actor_with_batched_hits() {
    let mut input = frames(2000, |t| {
        let n = u32::from(t >= 400)
            + u32::from(t >= 800)
            + u32::from(t >= 1200)
            + 2 * u32::from(t >= 1600);
        (n, n)
    });
    for f in &mut input {
        let t = f.timestamp_ms as u32;
        let z = 20. * (t as f32 * 0.01).sin();
        let a = bot(10, if t < 402 { 0. } else { 100. }, z);
        let b = bot(20, 15., z);
        f.active_bots_count = 2;
        f.bots[0] = a;
        f.bots[1] = b;
        f.cam_rot[1] = if (802..=1200).contains(&t) { 5.71 } else { 0. };
        // 死亡后一帧原地址重生，后续有独立的受击证据。
        if t == 400 || t == 1200 {
            f.bots[0].health = 0.;
        }
        if t == 800 {
            f.bots[1].health = 0.;
        }
    }
    let shots = detect_and_project_shots(&input);
    let kills = detect_kills(&input, &shots);
    assert_eq!(
        kills
            .iter()
            .map(|k| (k.actor_id, k.timestamp_ms as u32))
            .collect::<Vec<_>>(),
        [(10, 400), (20, 800), (10, 1200)]
    );
    assert!(kills.iter().all(|k| k.confirmed));
    assert_eq!(
        shots
            .iter()
            .take(3)
            .map(|s| s.projection.actor_id)
            .collect::<Vec<_>>(),
        [10, 20, 10]
    );
    let perf = OfficialPerfSummary {
        perf_file_matched: true,
        scenario_name: "Pasu".into(),
        official_shots_fired: 5,
        official_shots_hit: 5,
        official_kills: 3,
        duration_sec: 2.,
        ..Default::default()
    };
    let report = analyze_session(&input, Some(&perf));
    let ic = &report.session_meta.integrity_check;
    assert_eq!(
        (
            ic.telemetry_shots_fired,
            ic.telemetry_shots_hit,
            report.overall_summary.kills_total
        ),
        (5, 5, 3)
    );
    // 最后一个窗口只证明 +2，不给两发指定目标。
    let timeline = replay(&input, &report).count_timeline.unwrap();
    assert_eq!(
        (timeline.clock.total_fired, timeline.clock.total_hit),
        (5, 5)
    );
}

#[test]
fn tracking_stop_resume_and_scaled_official_clocks() {
    for (scenario, scale, reactive) in [("SmoothBot", 0.75, false), ("Reactive", 0.85, true)] {
        let dir = StagingTempDir::with_prefix("kw-scale-").unwrap();
        let mut feed = watcher(&dir);
        let mut input = frames(10000, |t| {
            let n = (t.min(4000) + t.saturating_sub(5000)) / 10;
            (n, n / 2)
        });
        for f in &mut input {
            let phase = f.timestamp_ms as f32 / 300.;
            f.bots[0].pos[1] = if reactive {
                60. * phase.sin().asin()
            } else {
                60. * phase.sin()
            };
            f.cam_rot[1] = (f.bots[0].pos[1] / 1000.).atan().to_degrees();
        }
        // 当前格式按墙钟每秒末写入，只有头部预算使用游戏内秒。
        let events: Vec<Event> = (1..=10)
            .map(|s| {
                let n = if s == 5 { 0 } else { 100 };
                (s as f32, n, n / 2, n / 2, 0, n as f32)
            })
            .collect();
        let path = dir.path().join("01 Performance.perf");
        fs::write(&path, build_perf(scenario, 10. * scale, scale, &events)).unwrap();
        let csv = dir.path().join("01 Stats.csv");
        fs::write(&csv,format!("Scenario,{scenario}\nScore,900\nKills,0\nHit Count,450\nMiss Count,450\nChallenge Start,10:00:00.000\nChallenge End,10:00:10.000\n")).unwrap();
        let csv = parse_stats_csv_standalone(&csv).unwrap();
        let perf = parse_perf_protobuf_with_timeline(&path).unwrap();
        assert_eq!(
            perf.timeline.iter().map(|b| b.shots_fired).sum::<u32>(),
            900
        );
        assert_eq!(perf.timeline.iter().map(|b| b.shots_hit).sum::<u32>(), 450);
        assert_eq!(perf.timeline[4].accuracy_pct, None);
        assert_eq!(
            (perf.timeline[5].shots_fired, perf.timeline[5].shots_hit),
            (100, 50)
        );
        let rounds = feed.poll_new_rounds();
        assert_eq!(rounds.len(), 1);
        assert!(feed.poll_new_rounds().is_empty());
        for p in [&csv, &perf.summary, &rounds[0].1] {
            assert_eq!(
                (
                    p.official_shots_fired,
                    p.official_shots_hit,
                    p.official_score
                ),
                (900, 450, 900.)
            );
        }
        assert!((csv.csv_wall_duration_sec - perf.summary.duration_sec).abs() < 0.001);
        assert!((perf.time_scale - scale).abs() < 0.001);
        let report = analyze_session(&input, Some(&rounds[0].1));
        assert!(report.is_beam_tracking_session && report.shot_events.is_empty());
        assert!(!report
            .session_meta
            .integrity_check
            .frame_analysis_unavailable());
        let side = replay(&input, &report);
        assert!(side.events.iter().all(|e| e.event_kind >= 2));
        let tl = side.count_timeline.unwrap();
        assert!(tl.is_beam_tracking);
        assert_eq!(
            (
                tl.clock.total_fired,
                tl.clock.total_hit,
                tl.duration_ms,
                tl.source_hz
            ),
            (900, 450, 10000, 500)
        );
        let at = |t| {
            tl.segments[0]
                .samples
                .iter()
                .rev()
                .find(|p| p.0 <= t)
                .map(|p| (p.1, p.2))
        };
        assert_eq!(at(4000), Some((400, 200)));
        assert_eq!(at(5000), Some((400, 200)));
        assert_eq!(at(5020), Some((402, 201)));
    }
}

#[test]
fn mixed_swap_reset_and_quick_restart_with_aborted_tail() {
    use kovaaks_telemetry::gui::{
        app::{MonitorControl, SHOW_REQ_NONE, SHOW_REQ_NO_ACTIVATE},
        window_restore::handle_wake_and_viewport_guard,
    };
    use std::sync::atomic::Ordering;
    // 无原生窗口，模拟隐藏期间两局结算。残缺尾文件不能生成额外一局。
    let dir = StagingTempDir::with_prefix("kw-wake-").unwrap();
    let mut feed = watcher(&dir);
    let ctx = eframe::egui::Context::default();
    let monitor = MonitorControl::default();
    let mut hidden = true;
    let mut last_repair = None;
    for (id, duration, fired, hit, score) in [("01", 10., 510, 254, 777.), ("02", 6., 12, 6, 99.)] {
        let blob = build_perf(
            "Mixed",
            duration,
            1.,
            &[(duration, fired, hit, fired - hit, 0, score)],
        );
        fs::write(dir.path().join(format!("{id} Performance.perf")), blob).unwrap();
    }
    fs::write(dir.path().join("03 Performance.perf"), [10, 50, 1]).unwrap();
    let history = feed.poll_new_rounds();
    assert_eq!(history.len(), 2);
    monitor
        .show_window_request
        .store(SHOW_REQ_NO_ACTIVATE, Ordering::Release);
    for _ in 0..2 {
        let _ = ctx.run(Default::default(), |ctx| {
            handle_wake_and_viewport_guard(ctx, &monitor, &mut hidden, &mut last_repair);
        });
        assert!(!hidden);
        assert_eq!(
            monitor.show_window_request.load(Ordering::Acquire),
            SHOW_REQ_NONE
        );
        assert!(feed.poll_new_rounds().is_empty());
    }
    let mut input = frames(10000, |t| {
        let n = match t {
            0..=5000 => t / 10,
            5001..=7500 => (t - 5000) / 500,
            _ => (t - 7500) / 500,
        };
        (n, n / 2)
    });
    for f in &mut input {
        if f.timestamp_ms == 1000. {
            f.bots[0].health = 0.;
        }
        f.lmb_pressed = (1000.0..1100.0).contains(&f.timestamp_ms);
        if f.timestamp_ms > 5000. {
            f.weapon_actor_id = 2;
        }
    }
    let mut second = frames(6000, |t| (t / 500, t / 1000));
    for f in &mut second {
        f.timestamp_ms += 10020.;
    }
    input.extend(second);
    let (first, second) = split_frames_at_reset(input, 10020.);
    let mut queue = vec![
        CompletedRoundFrames::new(0, first, 0),
        CompletedRoundFrames::new(1, second, 0),
    ];
    assert_eq!(
        (queue[0].counter_fired_span, queue[0].counter_hit_span),
        (510, 254)
    );
    assert_eq!(queue[0].continuation_error(&queue[1], 510, 254), None);
    assert_eq!(
        select_round_index_for_perf(&queue, (510, 254), Some(10000), 16020),
        Some(0)
    );
    let first = queue.remove(0);
    let perf = &history[0].1;
    assert_eq!(perf.official_score, 777.);
    let report = analyze_session(&first.frames, Some(perf));
    let ic = &report.session_meta.integrity_check;
    assert!(ic.mixed_weapon_mechanism && !ic.incomplete_frames());
    assert_eq!(
        (ic.telemetry_shots_fired, ic.telemetry_shots_hit),
        (510, 254)
    );
    assert_eq!(report.target_switching.avg_overkill_stop_delay_ms, 0.);
    let with_kill = OfficialPerfSummary {
        official_kills: 1,
        ..perf.clone()
    };
    let switching = analyze_session(&first.frames, Some(&with_kill));
    assert_eq!(switching.target_switching.avg_overkill_stop_delay_ms, 100.);
    assert_eq!(switching.target_switching.avg_path_efficiency_ratio, 0.);
    let side = replay(&first.frames, &report);
    assert!(side.events.iter().all(|e| e.event_kind >= 2));
    let tl = side.count_timeline.unwrap();
    assert_eq!(
        (tl.clock.total_fired, tl.clock.total_hit, tl.segments.len()),
        (510, 254, 3)
    );
    assert!(!tl.is_beam_tracking);
    assert_eq!(tl.duration_ms, 10000);
    assert_eq!(
        select_round_index_for_perf(&queue, (12, 6), Some(16020), 16020),
        Some(0)
    );
    let second = queue.remove(0);
    let next = &history[1].1;
    assert_eq!(next.official_score, 99.);
    let complete = analyze_session(&second.frames, Some(next));
    assert!(!complete.session_meta.integrity_check.incomplete_frames());
    assert_eq!(complete.shot_events.len(), 12);
    let aborted = analyze_session(&second.frames[..1001], Some(next));
    assert!(aborted.session_meta.integrity_check.incomplete_frames());
    assert_eq!(
        aborted.session_meta.integrity_check.telemetry_shots_fired,
        4
    );
    assert_eq!(
        select_round_index_for_perf(&queue, (12, 6), Some(16020), 16020),
        None
    );
}
