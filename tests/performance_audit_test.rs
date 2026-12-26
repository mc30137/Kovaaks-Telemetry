//! Reproducible CPU-only component timings; never interpret as game FPS.
//! Windows: cargo test --locked --release --test performance_audit_test -- --ignored --nocapture --test-threads=1
use kovaaks_telemetry::collector::ring_buffer::FrameRingBuffer;
use kovaaks_telemetry::exporter::ai_coach_schema::analyze_session;
use kovaaks_telemetry::replay_recorder::build_replay_json_for_report;
use kovaaks_telemetry::types::{
    BotSnapshot, OfficialPerfSummary, SessionReplayData, WorldFrameSnapshot,
};
use std::hint::black_box;
use std::time::Instant;

fn summary(label: &str, units: usize, mut samples: Vec<f64>) {
    if let Some(dir) = std::env::var_os("KT_PERF_DIR") {
        let case = format!("component_{label}");
        let dest = std::path::PathBuf::from(dir).join(format!("{case}.json"));
        let file = std::fs::File::create_new(dest).unwrap();
        let row = serde_json::json!({"case":case, "metrics":{"elapsed_us": samples}, "meta":{"units":units}});
        serde_json::to_writer(file, &row).unwrap();
    }
    samples.sort_by(f64::total_cmp);
    let q = |p: f64| samples[((p * samples.len() as f64).ceil() as usize).saturating_sub(1)];
    println!(
        "AUDIT_PERF {label} units={units} n={} mean_us={:.3} p95_us={:.3} p99_us={:.3} max_us={:.3}",
        samples.len(), samples.iter().sum::<f64>() / samples.len() as f64,
        q(0.95), q(0.99), samples[samples.len()-1]
    );
}

#[test]
#[ignore = "component benchmark, not a correctness gate or game frame-rate claim"]
fn measure_500hz_component_costs() {
    let n = 30_001usize;
    let frame_template = WorldFrameSnapshot {
        weapon_actor_id: 1,
        active_bots_count: 2,
        cam_fov: 103.0,
        ..Default::default()
    };
    let frames = (0..n)
        .map(|i| {
            let mut f = frame_template;
            f.timestamp_ms = i as f64 * 2.0;
            f.cam_rot[1] = (i as f32 * 0.12).sin() * 22.0;
            f.shots_fired_total = (i / 250) as u32;
            f.shots_hit_total = f.shots_fired_total * 9 / 10;
            f.damage_total = f.shots_hit_total as f32 * 10.0;
            for (j, bot) in f.bots.iter_mut().take(2).enumerate() {
                *bot = BotSnapshot {
                    actor_id: (900 + j) as u64,
                    pos: [
                        8000.0,
                        j as f32 * 150.0 + (i as f32 * 0.01).sin() * 100.0,
                        0.0,
                    ],
                    radius: 60.0,
                    half_height: 60.0,
                    health: 100.0,
                    max_health: 100.0,
                    ..Default::default()
                };
            }
            f
        })
        .collect::<Vec<_>>();
    let last = frames.last().unwrap();
    let perf = OfficialPerfSummary {
        perf_file_matched: true,
        scenario_name: "synthetic performance audit".into(),
        scenario_hash: "audit_bench".into(),
        timestamp_utc: "2026-01-01T00:00:00Z".into(),
        duration_sec: 60.0,
        official_shots_fired: last.shots_fired_total,
        official_shots_hit: last.shots_hit_total,
        official_kills_verified: true,
        official_score: last.shots_hit_total as f32 * 10.0,
        ..Default::default()
    };
    println!(
        "AUDIT_MEMORY frame_bytes={} ring_60000_payload_bytes={} fixture_payload_bytes={}",
        std::mem::size_of::<WorldFrameSnapshot>(),
        60_000 * std::mem::size_of::<WorldFrameSnapshot>(),
        n * std::mem::size_of::<WorldFrameSnapshot>()
    );
    let mut ring = FrameRingBuffer::with_capacity(60_000);
    let mut push = Vec::new();
    let mut drain = Vec::new();
    for i in 0..66 {
        let t = Instant::now();
        for &frame in &frames {
            ring.push(black_box(frame));
        }
        let push_us = t.elapsed().as_secs_f64() * 1e6;
        let t = Instant::now();
        let recovered = ring.drain_to_vec();
        let drain_us = t.elapsed().as_secs_f64() * 1e6;
        assert_eq!(recovered.len(), n);
        black_box(recovered);
        if i >= 2 {
            push.push(push_us);
            drain.push(drain_us);
        }
    }
    summary("ring_push_batch", n, push);
    summary("ring_drain_batch", n, drain);
    let report = analyze_session(&frames, Some(&perf));
    let (json, bytes) = build_replay_json_for_report(&frames, &report, 0).unwrap();
    println!("AUDIT_MEMORY synthetic_replay_json_bytes={bytes}");
    let mut analyze = Vec::new();
    let mut export = Vec::new();
    let mut decode = Vec::new();
    for i in 0..34 {
        let t = Instant::now();
        black_box(analyze_session(black_box(&frames), Some(&perf)));
        let a = t.elapsed().as_secs_f64() * 1e6;
        let t = Instant::now();
        black_box(build_replay_json_for_report(black_box(&frames), &report, 0).unwrap());
        let e = t.elapsed().as_secs_f64() * 1e6;
        let t = Instant::now();
        let replay: SessionReplayData = serde_json::from_str(black_box(&json)).unwrap();
        black_box(replay);
        let d = t.elapsed().as_secs_f64() * 1e6;
        if i >= 2 {
            analyze.push(a);
            export.push(e);
            decode.push(d);
        }
    }
    summary("analyze_report", n, analyze);
    summary("replay_build_json", n, export);
    summary("replay_json_decode", bytes, decode);
}
