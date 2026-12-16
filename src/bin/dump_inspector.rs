use kovaaks_telemetry::collector::memory_sampler::MemorySampler;
use kovaaks_telemetry::collector::perf_watcher::{
    parse_perf_protobuf, DEFAULT_KOVAAK_PERF_DIR,
};
use kovaaks_telemetry::collector::raw_input::{spawn_raw_input_thread, RawInputAccumulator};
use kovaaks_telemetry::process::attach::ProcessHandle;
use kovaaks_telemetry::process::scanner::scan_ue4_globals;
use kovaaks_telemetry::process::ue4_reflection::{load_or_rebuild_offset_registry, Ue4Reflector};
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
                    "[OK] Latest .perf ({:?}): Scenario={:?} ShotsFired={} ShotsHit={} Kills={} Score={:.1} TS={}",
                    latest.file_name().unwrap_or_default(),
                    summary.scenario_name,
                    summary.official_shots_fired,
                    summary.official_shots_hit,
                    summary.official_kills,
                    summary.official_score,
                    summary.timestamp_utc
                );
            }
        }
    }
}

/// 详细打印单个 Bot 在 MetaCharacter 上的各个候选碰撞体子组件指针、类名与 CharacterProfileNative 包围盒参数
fn dump_bot_subcomponents_detail(
    proc: &ProcessHandle,
    reflector: &mut Ue4Reflector,
    sampler: &MemorySampler,
    bot_addr: u64,
) {
    let slots: [(&str, u32); 10] = [
        ("BodyBB", sampler.pawn_body_bb_off),
        ("ProjBB", sampler.pawn_proj_bb_off),
        ("CurrentHead", sampler.pawn_current_head_off),
        ("CurrentBody", sampler.pawn_current_body_off),
        ("CylBody", sampler.pawn_cyl_body_off),
        ("PCylBody", sampler.pawn_pcyl_body_off),
        ("SphereBody", sampler.pawn_sphere_body_off),
        ("PSphereBody", sampler.pawn_psphere_body_off),
        ("CubeBody", sampler.pawn_cube_body_off),
        ("PCubeBody", sampler.pawn_pcube_body_off),
    ];

    for (name, off) in slots {
        let ptr: u64 = proc.read_val(bot_addr + off as u64).unwrap_or(0);
        if ptr != 0 {
            let cls = reflector.get_class_name(proc, ptr);
            let scale: [f32; 3] = proc
                .read_val(ptr + sampler.registry.scene_relative_scale_3d as u64)
                .unwrap_or([1.0, 1.0, 1.0]);
            let r_or_ext: [f32; 3] = proc
                .read_val(ptr + sampler.registry.capsule_half_height as u64)
                .unwrap_or([0.0; 3]);
            println!(
                "      SubComp {:12} (+0x{:04X}) = 0x{:X} ({}) | Scale=({:.2}, {:.2}, {:.2}) | Raw@+0x460=({:.1}, {:.1}, {:.1})",
                name,
                off,
                ptr,
                cls,
                scale[0],
                scale[1],
                scale[2],
                r_or_ext[0],
                r_or_ext[1],
                r_or_ext[2]
            );
        }
    }

    // 打印 CharacterProfileNative::CharBoundingBox (+0x00E0, 28 字节 = 7 个 f32/i32)
    let prof_base = bot_addr + sampler.pawn_profile_native_off as u64;
    let char_bb_floats: [f32; 7] = proc.read_val(prof_base + 0x00E0).unwrap_or([0.0; 7]);
    let char_bb_ints: [i32; 7] = proc.read_val(prof_base + 0x00E0).unwrap_or([0; 7]);
    println!(
        "      CharBoundingBox (@Profile+0xE0): ints={:?} | floats=({:.1}, {:.1}, {:.1}, {:.1}, {:.1}, {:.1}, {:.1})",
        char_bb_ints,
        char_bb_floats[0],
        char_bb_floats[1],
        char_bb_floats[2],
        char_bb_floats[3],
        char_bb_floats[4],
        char_bb_floats[5],
        char_bb_floats[6]
    );
}

/// 打印当前武器挂载状态与本局累计计数器首读值，用于实机取证「开局挂载盲窗缺口」：
/// 武器句柄挂载瞬间读到的 `ShotsFiredThisSession` 即游戏侧绝对累计值，可与官方 `.perf` 对账偏差互相印证。
fn dump_weapon_mount_diagnostic(proc: &ProcessHandle, sampler: &MemorySampler) {
    let d = sampler.inspect_weapon_mount_diagnostic(proc);
    println!("\n=== Weapon Mount / Counter First-Read Diagnostics ===");
    println!(
        "  WeaponActor=0x{:X} | ShotsFired={} ShotsHit={} Damage={:.1} | StartupFastScan={}",
        d.weapon_actor,
        d.shots_fired_total,
        d.shots_hit_total,
        d.damage_total,
        sampler.startup_fast_scan_active()
    );
    if d.weapon_actor == 0 {
        println!("  [Warn] 武器句柄尚未挂载：本帧 shots_fired_total 恒为 0，开局盲窗仍开放");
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
    let (reg, rebuilt, write_warn) =
        load_or_rebuild_offset_registry(&proc, &mut reflector, cache_path, force_rebuild)
            .expect("Failed to load or build OffsetRegistry");
    if let Some(warn) = write_warn {
        eprintln!("[WARN] {}", warn);
    }
    if rebuilt {
        println!(
            "[OK] Rebuilt offsets_cache.json ({} classes indexed): RelativeScale3D=0x{:X}, CapsuleR=0x{:X}, SphereR=0x{:X}, BoxExtent=0x{:X}",
            reg.class_properties.len(),
            reg.scene_relative_scale_3d,
            reg.capsule_radius,
            reg.sphere_radius,
            reg.box_extent
        );
        if force_rebuild && !once_mode {
            return;
        }
    } else {
        println!(
            "[OK] Loaded offsets_cache.json ({} classes indexed, PE fingerprint matched)",
            reg.class_properties.len()
        );
    }

    let mut sampler = MemorySampler::new(globals, reg);
    let raw_input = Arc::new(RawInputAccumulator::default());
    let _raw_thread = spawn_raw_input_thread(raw_input.clone());

    if once_mode {
        // 1. 输出当前场景所有 Bot 的碰撞体拓扑诊断
        let diags = sampler.inspect_active_bots_diagnostics(&proc, &mut reflector);
        println!(
            "\n=== Active Bot Collider Topology Diagnostics ({} Bots Registered) ===",
            diags.len()
        );
        for (idx, d) in diags.iter().enumerate() {
            println!(
                "  Bot[{}] Actor=0x{:X} ({}) | RootComp=0x{:X} ({}) RootScale=({:.2},{:.2},{:.2})",
                idx,
                d.actor_addr,
                d.actor_class,
                d.root_comp_addr,
                d.root_comp_class,
                d.root_scale_3d[0],
                d.root_scale_3d[1],
                d.root_scale_3d[2]
            );
            println!(
                "      ActiveCollider: [{}] 0x{:X} ({}) Kind={:?} RawDims=({:.1},{:.1},{:.1}) Scale=({:.2},{:.2},{:.2}) => EffR={:.2}cm EffH={:.2}cm | HP={:.1}/{:.1}",
                d.active_collider_source,
                d.active_collider_addr,
                d.active_collider_class,
                d.shape_kind,
                d.raw_dims[0],
                d.raw_dims[1],
                d.raw_dims[2],
                d.relative_scale_3d[0],
                d.relative_scale_3d[1],
                d.relative_scale_3d[2],
                d.effective_radius,
                d.effective_half_height,
                d.health,
                d.max_health
            );
            dump_bot_subcomponents_detail(&proc, &mut reflector, &sampler, d.actor_addr);
        }

        // 2. 打印武器挂载与计数器首读诊断（开局盲窗缺口取证）
        dump_weapon_mount_diagnostic(&proc, &sampler);

        // 3. 打印 5 帧 @ 10Hz 实时快照 + 执行 1.0s 500Hz 采样基准测试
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
                for (b_idx, b) in frame
                    .bots
                    .iter()
                    .take(frame.active_bots_count as usize)
                    .enumerate()
                {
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
            "[OK] Captured {} frames in {:.2} ms:\n  Single Tick Read Latency: Avg = {:.2} μs (< 100.00 μs required), Max = {:.2} μs\n  Sampling Interval Jitter: Avg = {:.4} ms (< 0.3000 ms required), Max = {:.4} ms",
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