//! 复用历史页真实配对夹具；额外一局为自产的 60 s 双靶、500 Hz 回放和合成官方记录。
//! 官方分数为稀疏阶跃，侧车的本地计数与视角速度均须通过正式时钟检查。
use super::*;
use crate::gui::official_detail::{local_counts, view_speed};
use crate::types::{BotSnapshot, WorldFrameSnapshot};

fn paired_replay(root: &Path) -> (PathBuf, String) {
    use crate::collector::perf_watcher::{format_epoch_ms_iso8601, tests::build_sector_perf};
    use crate::gui::official_history::official_stem_tag20;

    let paths = paired_history_fixtures(root, false);
    let mut report: AiCoachSessionReport =
        serde_json::from_slice(&fs::read(&paths[5]).unwrap()).unwrap();
    let stem = "Pasu - Challenge - 2025.12.10-12.01.00";
    let epoch = 1_765_400_480_000;
    let tag = official_stem_tag20(stem);
    let path = root
        .join("sessions")
        .join(format!("Pasu_{tag}_{epoch}.json"));
    let side = path.with_extension("replay.json");
    let perf = build_sector_perf(epoch, 3, 10., 25);
    fs::write(
        root.join("performances")
            .join(format!("{stem} Performance.perf")),
        perf,
    )
    .unwrap();
    let csv = concat!(
        "Scenario,Pasu\nHash,v1\nScore,10\nKills,3\nHit Count,3\nMiss Count,5\n",
        "Challenge Start,12:00:00.000\nPause Count,0\nPause Duration,0\nTime Remaining,0\n",
        "Fight Time,60\n\nKill #,Timestamp,Target\n",
        "1,12:00:03.000,Bot\n2,12:00:30.000,Bot\n3,12:00:57.000,Bot\n"
    );
    fs::write(root.join("stats").join(format!("{stem} Stats.csv")), csv).unwrap();
    report.session_meta.timestamp_utc = format_epoch_ms_iso8601(epoch);
    report.overall_summary.accuracy_pct = 37.5;
    report.replay_file = Some(side.file_name().unwrap().to_string_lossy().into_owned());
    let shots = [3, 10, 20, 30, 35, 40, 47, 57];
    let hits = [3, 30, 57];
    report.shot_events = shots
        .iter()
        .enumerate()
        .map(|(i, &s)| ShotEventRecord {
            shot_id: i as u32 + 1,
            t_ms: f64::from(s) * 1000.,
            is_hit: hits.contains(&s),
            ..Default::default()
        })
        .collect();
    let frames = (0..=30_000)
        .map(|i| {
            let hit = hits.iter().filter(|&&s| i >= s * 500).count() as u32;
            let mut f = WorldFrameSnapshot {
                timestamp_ms: i as f64 * 2.,
                cam_rot: [0., 15. * (i as f32 * 0.005).sin(), 0.],
                cam_fov: 90.,
                weapon_actor_id: 1,
                shots_fired_total: shots.iter().filter(|&&s| i >= s * 500).count() as u32,
                shots_hit_total: hit,
                damage_total: hit as f32 * 100.,
                active_bots_count: 2,
                ..Default::default()
            };
            for (j, bot) in f.bots.iter_mut().take(2).enumerate() {
                let killed = j == 0 && hits.iter().any(|s| i == s * 500);
                *bot = BotSnapshot {
                    actor_id: j as u64 + 10,
                    pos: [2000., 300. * (i as f32 * 0.002 + 3. * j as f32).sin(), 0.],
                    radius: 55.,
                    half_height: 55.,
                    health: if killed { 0. } else { 100. },
                    max_health: 100.,
                    ..Default::default()
                };
            }
            f
        })
        .collect::<Vec<_>>();
    let (replay, _) =
        crate::replay_recorder::build_replay_json_for_report(&frames, &report, epoch as i64)
            .unwrap();
    fs::write(&side, &replay).unwrap();
    fs::write(&path, serde_json::to_vec(&report).unwrap()).unwrap();
    (path, replay)
}

fn verify(app: &mut KovaaksCoachApp, path: &Path) {
    let id = RunId::Telemetry(path.to_owned());
    assert!(app.score_sectors.contains_key(&id));
    let row = app.history_rows.iter().find(|r| r.id == id).unwrap();
    let perf = row.chart_perf_path().unwrap();
    let decoded = app.official_history.load_perf_timeline(perf).unwrap();
    let record = app.official_history.chart_record(perf).unwrap();
    let report = app.current_report.as_ref().unwrap();
    let replay = app.current_replay.as_ref().unwrap();
    assert!(replay.is_playable() && replay.duration_ms == 60_000);
    let view_ok = view_speed::for_score_clock(
        row,
        path,
        report,
        replay,
        &decoded,
        std::slice::from_ref(record),
    )
    .is_some();
    let context = local_counts::LocalCountContext {
        loaded_path: path,
        report,
        replay,
        record,
    };
    let projected = local_counts::verify_and_project(
        row,
        &decoded,
        context,
        replay.count_timeline.as_ref().unwrap(),
    )
    .expect("本地计数必须通过正式核验");
    assert!(view_ok, "视角速度必须通过正式时钟核验");
    assert!(projected.counts.len() >= 600);
}

fn playback(b: &mut Bench, m: &mut Metrics) {
    b.app.settings.enable_animations = false;
    b.app.active_tab = ActiveTabId::Replay;
    b.frames(m, "replay_paused_ms", 48);
    // 仅向无头 egui 上下文投递按键事件，不调用系统输入 API。
    b.update(
        [true, false]
            .map(|pressed| egui::Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
            .to_vec(),
    );
    for name in ["replay_1x_ms", "replay_025x_ms"] {
        if name == "replay_025x_ms" {
            b.app.pending_replay_window = Some((20, 30));
        }
        b.frames(m, name, 96);
        let out = b.update(vec![]);
        let mut hits = vec![];
        b7_collect_text(&out.shapes, "暂停", true, &mut hits);
        assert!(!hits.is_empty(), "回放未处于播放态");
        assert!(b.app.pending_replay_window.is_none());
    }
}

pub(super) fn measure(out: &Path) -> String {
    let temp = StagingTempDir::with_prefix("kt-charts-").unwrap();
    let root = temp.path();
    let (path, replay) = paired_replay(root);
    let mut m = Metrics::new();
    let mut b = Bench::new(root, &root.join("sessions"), &mut m);
    b.app.settings.include_official_history = true;
    b.app.official_history.start_scan(Some(root));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !b.app.official_history.poll_updates() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    b.app.rebuild_history_rows();
    b.app.select_history_run(RunId::Telemetry(path.clone()));
    verify(&mut b.app, &path);
    b.frame();
    while b.app.history_shell.perf_curve.score_review_pending {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        b.frame();
    }
    b.frames(&mut m, "record_ms", 72);
    let state = &mut b.app.history_shell.perf_curve;
    state.show_cumulative_acc = true;
    state.extra.spm = true;
    state.extra.fire_rate = true;
    state.extra.view_speed = true;
    state.extra.prior_accuracy = true;
    b.frames(&mut m, "multi_metric_ms", 72);
    b.app.settings.enable_animations = true;
    b.app.history_shell.f1_reveal.replay();
    b.frames(&mut m, "multi_reveal_ms", 96);
    let clock = &b.app.history_shell.f1_reveal.clock;
    assert!(!clock.settled && clock.elapsed > 1.);
    playback(&mut b, &mut m);
    save(
        out,
        "history_charts",
        m,
        json!({
            "sessions": b.app.sessions.len(), "replay_bytes": replay.len(), "raw_frames": 30001,
            "replay_frames": b.app.current_replay.unwrap().frames.len(),
            "clock_verified": true, "local_counts": true
        }),
    );
    replay
}
