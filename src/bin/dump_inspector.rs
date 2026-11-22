use kovaaks_telemetry::collector::memory_sampler::MemorySampler;
use kovaaks_telemetry::collector::perf_watcher::{
    parse_perf_protobuf, DEFAULT_KOVAAK_PERF_DIR,
};
use kovaaks_telemetry::collector::raw_input::{spawn_raw_input_thread, RawInputAccumulator};
use kovaaks_telemetry::process::attach::ProcessHandle;
use kovaaks_telemetry::process::scanner::scan_ue4_globals;
use kovaaks_telemetry::process::ue4_reflection::{OffsetRegistry, Ue4Reflector};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

fn test_latest_perf_file() {
    let dir = Path::new(DEFAULT_KOVAAK_PERF_DIR);
    if let Ok(rd) = fs::read_dir(dir) {
        let mut files: Vec<_> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .map(|s| s.ends_with(".perf"))
                    .unwrap_or(false)
            })
            .collect();
        files.sort();
        if let Some(latest) = files.last() {
            if let Ok(summary) = parse_perf_protobuf(latest) {
                println!(
                    "[OK] Latest .perf ({:?}): Scenario={:?} ShotsFired={} ShotsHit={} Kills={} Score={:.1}",
                    latest.file_name().unwrap_or_default(),
                    summary.scenario_name,
                    summary.official_shots_fired,
                    summary.official_shots_hit,
                    summary.official_kills,
                    summary.official_score
                );
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let once_mode = args.iter().any(|a| a == "--once");
    let force_rebuild = args.iter().any(|a| a == "--dump-sdk");

    println!("=== KovaaK's Route 3 Telemetry Engine - Milestone 1 & 2 Live Inspector ===");
    test_latest_perf_file();

    let proc = match ProcessHandle::attach() {
        Ok(p) => p,
        Err(e) => {
            println!("[Status] KovaaK's is not currently running ({}).", e);
            return;
        }
    };

    println!(
        "[OK] Attached to FPSAimTrainer-Win64-Shipping.exe (PID={}, Base=0x{:X})",
        proc.pid, proc.base_address
    );

    let t0 = Instant::now();
    let globals = scan_ue4_globals(&proc).expect("AOB scan failed");
    println!(
        "[OK] AOB Scan ({:.1} ms): GWorld=0x{:X}, GNames=0x{:X}, GObjects=0x{:X}",
        t0.elapsed().as_secs_f64() * 1000.0,
        globals.gworld_rva,
        globals.gnames_rva,
        globals.guobject_objects_rva
    );

    let mut reflector = Ue4Reflector::new(globals);
    let cache_path = Path::new("offsets_cache.json");
    let reg: OffsetRegistry = if !force_rebuild && cache_path.exists() {
        let s = fs::read_to_string(cache_path).expect("Failed to read offsets_cache.json");
        serde_json::from_str(&s).expect("Failed to parse offsets_cache.json")
    } else {
        let r = reflector
            .build_offset_registry(&proc)
            .expect("Failed to build OffsetRegistry");
        let _ = fs::write(
            cache_path,
            serde_json::to_string_pretty(&r).unwrap_or_default(),
        );
        r
    };

    let mut sampler = MemorySampler::new(globals, reg);
    let raw_input = Arc::new(RawInputAccumulator::default());
    let _raw_thread = spawn_raw_input_thread(raw_input.clone());

    if once_mode {
        // Print 5 frames @ 10Hz + run a 1.0s 500Hz live memory sampling benchmark
        for step in 0..5 {
            if let Some(frame) =
                sampler.sample_single_frame(&proc, &mut reflector, &raw_input, (step * 100) as f64)
            {
                println!(
                    "\n[Live Snapshot #{}] CamPos=({:.1}, {:.1}, {:.1}) | Rot(Pitch={:.2}°, Yaw={:.2}°) | FOV={:.1}° | Shots={}/{} (Dmg={:.1}) | ActiveBots={}",
                    step + 1,
                    frame.cam_pos[0],
                    frame.cam_pos[1],
                    frame.cam_pos[2],
                    frame.cam_rot[0],
                    frame.cam_rot[1],
                    frame.cam_fov,
                    frame.shots_hit_total,
                    frame.shots_fired_total,
                    frame.damage_total,
                    frame.active_bots_count
                );
                for b_idx in 0..(frame.active_bots_count as usize) {
                    let b = &frame.bots[b_idx];
                    println!(
                        "  Bot[{}] id=0x{:X} Pos=({:7.1}, {:7.1}, {:7.1}) Vel=({:6.1}, {:6.1}, {:6.1}) R={:.1}cm H={:.1}cm HP={:.1}/{:.1}",
                        b_idx,
                        b.actor_id,
                        b.pos[0],
                        b.pos[1],
                        b.pos[2],
                        b.vel[0],
                        b.vel[1],
                        b.vel[2],
                        b.radius,
                        b.half_height,
                        b.health,
                        b.max_health
                    );
                }
            }
            thread::sleep(Duration::from_millis(100));
        }

        println!("\n=== Running 1.0s (500 Frames) Live 500Hz Memory Sampling Benchmark ===");
        let stats = sampler.record_500hz_window(&proc, &mut reflector, &raw_input, 1.0);
        println!(
            "[OK] Captured {} frames in {:.2} ms:\n  Single Tick Read Latency: Avg = {:.2} μs (< 50.00 μs required), Max = {:.2} μs\n  Sampling Interval Jitter: Avg = {:.4} ms (< 0.3000 ms required), Max = {:.4} ms",
            stats.frames_captured,
            stats.duration_ms,
            stats.avg_tick_read_us,
            stats.max_tick_read_us,
            stats.avg_interval_jitter_ms,
            stats.max_interval_jitter_ms
        );
        return;
    }

    println!("\n=== Starting 10Hz Live Telemetry Monitor (Press Ctrl+C to stop) ===");
    let t_start = sampler.clock.now_ticks();
    loop {
        if !proc.is_alive() {
            println!("\n[Exit] KovaaK's process terminated.");
            break;
        }
        let now_ms = sampler.clock.ticks_to_ms(sampler.clock.now_ticks() - t_start);
        if let Some(frame) = sampler.sample_single_frame(&proc, &mut reflector, &raw_input, now_ms)
        {
            print!(
                "\r[10Hz] Pos=({:7.1},{:7.1},{:7.1}) | Pitch={:6.2}° Yaw={:7.2}° | Shots={}/{} | Bots={}",
                frame.cam_pos[0],
                frame.cam_pos[1],
                frame.cam_pos[2],
                frame.cam_rot[0],
                frame.cam_rot[1],
                frame.shots_hit_total,
                frame.shots_fired_total,
                frame.active_bots_count
            );
            if frame.active_bots_count > 0 {
                let b0 = &frame.bots[0];
                print!(
                    " | Bot[0]=({:7.1},{:7.1},{:7.1} R={:.1} HP={:.0})   ",
                    b0.pos[0], b0.pos[1], b0.pos[2], b0.radius, b0.health
                );
            }
            use std::io::Write;
            let _ = std::io::stdout().flush();
        }
        thread::sleep(Duration::from_millis(100));
    }
}
