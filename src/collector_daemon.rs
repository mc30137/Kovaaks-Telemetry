//! Windows 后台采集协调与生命周期（保持只读采集路径和导出时序）。

use super::{
    defer_perf, export_rounds, keep_round_frame, reconcile_log, resolve_active_sessions_dir,
    take_round_for_perf, probe_live_ini_cm360_with_fov, RoundExport, FrameCounters,
    CreateWaitableTimerExW, TIMER_ALL_ACCESS,
};
use kovaaks_telemetry::collector::memory_sampler::MemorySampler;
use kovaaks_telemetry::collector::perf_watcher::{
    detect_kovaaks_game_dir, game_dir_from_exe_path, insert_round_sorted, is_valid_kovaaks_game_dir,
    prune_expired_rounds, split_frames_at_reset, CompletedRoundFrames, CounterDropOutcome,
};
use kovaaks_telemetry::collector::raw_input::{spawn_raw_input_thread, RawInputAccumulator};
use kovaaks_telemetry::gui::{AppSharedState, CollectorDiagnostic, CollectorStatus};
use kovaaks_telemetry::process::attach::{AttachError, ProcessHandle};
use kovaaks_telemetry::process::scanner::scan_ue4_globals;
use kovaaks_telemetry::process::ue4_reflection::{load_or_rebuild_offset_registry, OffsetRegistry, Ue4Reflector};
use crate::round_delivery::{self, Collector, Scan};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::ptr::null;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::System::Threading::{
    SetWaitableTimer, WaitForSingleObject, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
};

pub(super) fn spawn_collector_daemon(shared_state: Arc<Mutex<AppSharedState>>, data_root: PathBuf) -> Collector {
    let shutdown = shared_state.lock().unwrap_or_else(|e| e.into_inner()).monitor.shutdown.clone();
    Collector::spawn(
        shared_state.clone(),
        shutdown,
        move |stop| {
            let raw_acc = Arc::new(RawInputAccumulator::default());
            let _raw_thread = spawn_raw_input_thread(raw_acc.clone());
            let auto_detected_game_dir = detect_kovaaks_game_dir();
            let custom_game_dir = shared_state
                .lock()
                .ok()
                .map(|g| g.kovaaks_game_dir.clone())
                .filter(|p| !p.as_os_str().is_empty());
            let initial_game_dir = custom_game_dir
                .filter(|p| is_valid_kovaaks_game_dir(p))
                .or_else(|| auto_detected_game_dir.clone());
            if let Ok(mut st) = shared_state.lock() {
                st.resolved_game_dir = initial_game_dir.clone();
            }
            // 监控目录由后台扫描线程独占持有，并通过 `scan_rx` 接收设置页热更新后的目标路径，
            // 否则用户在设置页改完游戏目录后必须重启软件才能扫到新的 `.perf`。
            let (scan_tx, round_rx) = round_delivery::scanner(initial_game_dir);

            // 单槽通道加一个待重试帧窗，采样期间不阻塞等待写盘。
            let (export_tx, export_rx) = std::sync::mpsc::sync_channel::<RoundExport>(1);
            let export_state = shared_state.clone();
            let writer = thread::spawn(move || export_rounds(export_rx, export_state));

            // SAFETY: Null security and name are optional. Failure selects sleep. The worker owns the timer
            // SAFETY: but never explicitly closes it, so Windows reclaims it at process exit.
            let timer = unsafe {
                CreateWaitableTimerExW(
                    null(),
                    null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS,
                )
            };
            // 同一游戏进程生命周期内最多触发 1 次看门狗强制重反射，防止更新后引发 60MB/96MB 反射风暴（R3/R17）
            let mut force_rebuild_for_pid: Option<u32> = None;

            let mut scanner_failed = false;
            while !stop.requested() && !scanner_failed {
                if let Ok(mut st) = shared_state.lock() {
                    st.status = CollectorStatus::WaitingForGame;
                    st.memory_hz = 0;
                    st.raw_input_hz = 0;
                }

                let proc = match ProcessHandle::attach_detailed() {
                    Ok(p) => p,
                    Err(AttachError::NotRunning) => {
                        force_rebuild_for_pid = None;
                        if let Ok(mut st) = shared_state.lock() {
                            st.collector_diagnostic = None;
                        }
                        thread::park_timeout(Duration::from_secs(2));
                        continue;
                    }
                    Err(AttachError::AccessDenied { pid }) => {
                        if let Ok(mut st) = shared_state.lock() {
                            st.collector_diagnostic =
                                Some(CollectorDiagnostic::AttachAccessDenied { pid });
                        }
                        thread::park_timeout(Duration::from_secs(2));
                        continue;
                    }
                    Err(AttachError::Other(msg)) => {
                        if let Ok(mut st) = shared_state.lock() {
                            st.collector_diagnostic = Some(CollectorDiagnostic::AttachFailed(msg));
                        }
                        thread::park_timeout(Duration::from_secs(2));
                        continue;
                    }
                };

                let proc_game_dir = proc
                    .executable_path()
                    .as_deref()
                    .and_then(game_dir_from_exe_path);

                let globals = match scan_ue4_globals(&proc) {
                    Ok(g) => g,
                    Err(err) => {
                        reconcile_log(&shared_state, &format!("AOB 扫描失败：{}", err));
                        if let Ok(mut st) = shared_state.lock() {
                            st.collector_diagnostic = Some(CollectorDiagnostic::AobScanFailed(err));
                        }
                        thread::park_timeout(Duration::from_secs(2));
                        continue;
                    }
                };

                let mut reflector = Ue4Reflector::new(globals);
                let cache_path = data_root.join("offsets_cache.json");
                let force_rebuild = force_rebuild_for_pid == Some(proc.pid);
                let reg: OffsetRegistry = match load_or_rebuild_offset_registry(
                    &proc,
                    &mut reflector,
                    &cache_path,
                    force_rebuild,
                ) {
                    Ok((r, _rebuilt, write_warn)) => {
                        if let Some(warn) = write_warn {
                            reconcile_log(&shared_state, &warn);
                        }
                        r
                    }
                    Err(err) => {
                        reconcile_log(&shared_state, &format!("UE4 反射未就绪：{}", err));
                        if let Ok(mut st) = shared_state.lock() {
                            st.collector_diagnostic =
                                Some(CollectorDiagnostic::ReflectionFailed(err));
                        }
                        thread::park_timeout(Duration::from_secs(2));
                        continue;
                    }
                };

                let mut sampler = MemorySampler::new(globals, reg);
                sampler.ring_buffer.retain_started_rounds();
                let daemon_start_ticks = sampler.clock.now_ticks();
                // 墙钟锚点（任务包 H）：帧的 `timestamp_ms` 是「启动以来的单调毫秒」，
                // 叠加该锚点即可换算为 Unix epoch 毫秒，供 `.perf` 与帧窗做时间轴配对。
                let daemon_start_epoch_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let mut last_perf_poll_ticks = daemon_start_ticks;
                let mut last_ui_sync_ticks = daemon_start_ticks;
                let mut sampled_frames = 0_u32;
                let mut raw_at_sync = raw_acc.total_events.load(Ordering::Relaxed);
                let mut last_activity_ticks: Option<i64> = None;
                let mut challenge_start_ticks: Option<i64> = None;
                // 开局 weaponsettings.ini 物理 cm/360° 快照，用于终局比对是否局中修改过灵敏度
                let mut challenge_start_cm360: Option<f32> = None;
                let mut last_progress_ms = 0.0;
                let mut waiting_perfs = VecDeque::new();
                let mut prev_cam_rot: [f32; 3] = [0.0; 3];
                let mut has_prev_rot = false;
                // 暂存队列（任务包 A）：快速重开可能连续产生多个待对账回合，用队列替代单一 Option。
                // 任务包 H：元素升级为「帧 + 墙钟时间窗 + 计数器跨度」的结构化候选，
                // 使 `.perf` 到达时可按「时间邻近 + 开火数亲和度」择取，而不是盲目取队首。
                let mut pending_completed_frames: VecDeque<CompletedRoundFrames> = VecDeque::new();
                // 计数器回落确认状态机（任务包 H）：回落需持续 30ms 才判定为真实重置，
                // 期间恢复则判定为单帧误读，避免把同一局切碎成数十帧的短窗。
                let mut counters = FrameCounters::default();
                let mut prev_bots_count = 0u8;
                // 当前生效的 KovaaK's 目录：每 250ms 跟随设置页热更新，
                // 供 `weaponsettings.ini` 只读探测与导出任务使用。
                // 挂载瞬间必须优先读取 `shared_state` 的最新路径，而不是启动快照 `detected_game_dir`：
                // 否则用户在设置页改过游戏目录后，挂载后的首个 250ms 轮询前若已进入对局，
                // `probe_live_ini_cm360` 会读到旧路径（或 `None`）漏掉本局灵敏度。
                let resolve_effective_dir = |custom_dir: Option<&PathBuf>| -> Option<PathBuf> {
                    custom_dir
                        .filter(|p| is_valid_kovaaks_game_dir(p))
                        .cloned()
                        .or_else(|| proc_game_dir.clone())
                        .or_else(|| {
                            auto_detected_game_dir
                                .as_ref()
                                .filter(|p| is_valid_kovaaks_game_dir(p))
                                .cloned()
                                .or_else(detect_kovaaks_game_dir)
                        })
                };
                let initial_custom = shared_state
                    .lock()
                    .ok()
                    .map(|g| g.kovaaks_game_dir.clone())
                    .filter(|p| !p.as_os_str().is_empty());
                let mut active_game_dir = resolve_effective_dir(initial_custom.as_ref());
                let _ = scan_tx.try_send(Scan::Poll(active_game_dir.clone()));
                if let Ok(mut st) = shared_state.lock() {
                    st.resolved_game_dir = active_game_dir.clone();
                    st.collector_diagnostic = if active_game_dir.is_none() {
                        Some(CollectorDiagnostic::GameDirMissing)
                    } else {
                        None
                    };
                }

                let mut consecutive_none_frames = 0u32;
                let mut finishing = false;
                let mut scanned = false;
                let mut pending_job = None;
                let mut rebuild = false;
                loop {
                    if !finishing && (stop.requested() || rebuild || !proc.is_alive()) {
                        finishing = true;
                        // 已结算且无未配对帧窗时只做最后一次扫描；监控器内待配套的成绩仍须等满宽限期。
                        let allow_late = challenge_start_ticks.is_some()
                            || !pending_completed_frames.is_empty()
                            || counters.guard.is_pending()
                            || counters.trusted.0 > 0;
                        if scan_tx.send(Scan::Finish { allow_late }).is_err() {
                            scanner_failed = true;
                            reconcile_log(&shared_state, "扫描线程异常退出，无法完成末局扫描");
                            scanned = true;
                        }
                    }
                    let now_ticks = sampler.clock.now_ticks();
                    let mono_ms = sampler.clock.ticks_to_ms(now_ticks - daemon_start_ticks);

                    let mut cur_bots_count = 0u8;
                    let mut cur_shots_fired = 0u32;
                    let mut cur_shots_hit = 0u32;

                    let sample = if finishing {
                        None
                    } else {
                        sampler.sample_single_frame(&proc, &mut reflector, &raw_acc, mono_ms)
                    };
                    if let Some(mut frame) = sample {
                        if consecutive_none_frames > 0 {
                            consecutive_none_frames = 0;
                            if let Ok(mut st) = shared_state.lock() {
                                if matches!(
                                    st.collector_diagnostic,
                                    Some(CollectorDiagnostic::ReadStalled { .. })
                                ) {
                                    st.collector_diagnostic = if active_game_dir.is_none() {
                                        Some(CollectorDiagnostic::GameDirMissing)
                                    } else {
                                        None
                                    };
                                }
                            }
                        }
                        sampled_frames += 1;
                        cur_bots_count = frame.active_bots_count;

                        // 计数器回落可能是「真实的回合重置」，也可能是单帧误读抖动。
                        // 任务包 H：交由 CounterDropGuard 判定——回落持续超过确认窗口才切分回合，
                        // 期间恢复则判定为抖动并保持本回合完整（对应 4.6 的 45 帧短窗截断现象）。
                        let before = counters.trusted;
                        let outcome = counters.observe(&mut frame);
                        cur_shots_fired = frame.shots_fired_total;
                        cur_shots_hit = frame.shots_hit_total;
                        let shots_changed = frame.weapon_counter_valid
                            && (before.0 != frame.shots_fired_total || before.1 != frame.shots_hit_total);
                        match outcome {
                            CounterDropOutcome::Idle | CounterDropOutcome::Pending => {}
                            CounterDropOutcome::Recovered { prev_value } => {
                                reconcile_log(
                                    &shared_state,
                                    &format!(
                                        "计数器抖动（疑似误读）：{}→{} 已恢复，忽略本次回落，不切分回合",
                                        prev_value, frame.shots_fired_total
                                    ),
                                );
                            }
                            CounterDropOutcome::Confirmed {
                                reset_t_ms,
                                prev_value,
                            } => {
                                // 回落持续超过确认窗口：判定为真实重置，切分并暂存上一回合
                                let mut next_started = frame.active_bots_count > 0;
                                if !sampler.ring_buffer.is_empty() {
                                    let drained = sampler.ring_buffer.drain_to_vec();
                                    // 只把「严格早于回落发生时刻」的帧归入上一回合；reset_t_ms 自身是计数器
                                    // 已回落的那一帧（shots_fired_total 已归零），与后续帧同属新回合，
                                    // 按原顺序推回环形缓冲，避免上一回合末尾混入 0 值且避免新回合丢开局帧。
                                    let (completed, mut next_round) =
                                        split_frames_at_reset(drained, reset_t_ms);
                                    counters.restore_confirmed(&mut next_round);
                                    next_started |= next_round.iter().any(|f| f.active_bots_count > 0);
                                    let next_round_len = next_round.len();
                                    for f in next_round {
                                        sampler.ring_buffer.push(f);
                                    }
                                    if !completed.is_empty() {
                                        let mut candidate = CompletedRoundFrames::new(
                                            now_ticks,
                                            completed,
                                            daemon_start_epoch_ms,
                                        );
                                        candidate.start_cm360 = challenge_start_cm360;
                                        let candidate_frames = candidate.frames.len();
                                        let candidate_span = candidate.counter_fired_span;
                                        reconcile_log(
                                            &shared_state,
                                            &format!(
                                                "计数器重置 {}→{}：暂存 {} 帧 / 新回合回填 {} 帧（span={}，队列长度 {}）",
                                                prev_value,
                                                frame.shots_fired_total,
                                                candidate_frames,
                                                next_round_len,
                                                candidate_span,
                                                pending_completed_frames.len() + 1
                                            ),
                                        );
                                        insert_round_sorted(
                                            &mut pending_completed_frames,
                                            candidate,
                                        );
                                        // 队列上限 3：超出时丢弃窗口最早的暂存，防止无界增长
                                        while pending_completed_frames.len() > 3 {
                                            pending_completed_frames.pop_front();
                                            reconcile_log(&shared_state, "暂存队列超过上限 3，丢弃最旧回合");
                                        }
                                    } else {
                                        reconcile_log(
                                            &shared_state,
                                            &format!(
                                                "计数器重置 {}→{}：无有效帧可暂存（回填新回合 {} 帧）",
                                                prev_value, frame.shots_fired_total, next_round_len
                                            ),
                                        );
                                    }
                                }
                                counters.pending_samples.clear();
                                challenge_start_ticks = next_started.then_some(now_ticks);
                                last_progress_ms = frame.timestamp_ms;
                                let (cur_dpi, cur_fov) = shared_state
                                    .lock()
                                    .ok()
                                    .map(|st| {
                                        let dpi = st
                                            .sensitivity_meta
                                            .as_ref()
                                            .map(|s| s.dpi)
                                            .unwrap_or(800);
                                        let fov = (st.fov_deg.is_finite()
                                            && (60.0..=140.0).contains(&st.fov_deg))
                                            .then_some(st.fov_deg);
                                        (dpi, fov)
                                    })
                                    .unwrap_or((800, None));
                                challenge_start_cm360 = active_game_dir
                                    .as_deref()
                                    .and_then(|dir| {
                                        probe_live_ini_cm360_with_fov(Some(dir), cur_dpi, cur_fov)
                                    })
                                    .map(|x| x.0);
                            }
                        }

                        // 记录靶标消失与重生，保留中段空靶帧及末次计数更新。
                        if prev_bots_count > 0 && cur_bots_count == 0 {
                            reconcile_log(
                                &shared_state,
                                &format!(
                                    "Bot 断流：{}→0（当前累计开火 {}，ring {} 帧）",
                                    prev_bots_count,
                                    cur_shots_fired,
                                    sampler.ring_buffer.len()
                                ),
                            );
                        } else if prev_bots_count == 0 && cur_bots_count > 0 {
                            reconcile_log(
                                &shared_state,
                                &format!(
                                    "Bot 恢复：0→{}（当前累计开火 {}）",
                                    cur_bots_count, cur_shots_fired
                                ),
                            );
                        }
                        prev_bots_count = cur_bots_count;

                        let rot_moved = has_prev_rot
                            && ((frame.cam_rot[0] - prev_cam_rot[0]).abs() > 0.002
                                || (frame.cam_rot[1] - prev_cam_rot[1]).abs() > 0.002);
                        if frame.active_bots_count > 0 && (rot_moved || shots_changed) {
                            last_activity_ticks = Some(now_ticks);
                        }
                        prev_cam_rot = frame.cam_rot;
                        has_prev_rot = true;

                        if keep_round_frame(&frame, challenge_start_ticks.is_some(), shots_changed, &mut last_progress_ms) {
                            if challenge_start_ticks.is_none() {
                                challenge_start_ticks = Some(now_ticks);
                                let (cur_dpi, cur_fov) = shared_state
                                    .lock()
                                    .ok()
                                    .map(|st| {
                                        let dpi = st
                                            .sensitivity_meta
                                            .as_ref()
                                            .map(|s| s.dpi)
                                            .unwrap_or(800);
                                        let fov = (st.fov_deg.is_finite()
                                            && (60.0..=140.0).contains(&st.fov_deg))
                                            .then_some(st.fov_deg);
                                        (dpi, fov)
                                    })
                                    .unwrap_or((800, None));
                                challenge_start_cm360 = active_game_dir
                                    .as_deref()
                                    .and_then(|dir| {
                                        probe_live_ini_cm360_with_fov(Some(dir), cur_dpi, cur_fov)
                                    })
                                    .map(|x| x.0);
                            }
                            sampler.ring_buffer.push(frame);
                        }
                    } else if !finishing {
                        // 仅在 UWorld 非空（非切图/启动过场）时累计断流计数，达到 ~3s 时触发看门狗重反射
                        let uworld_ptr: u64 = proc.read_val(globals.gworld_addr).unwrap_or(0);
                        if uworld_ptr != 0 {
                            consecutive_none_frames = consecutive_none_frames.saturating_add(1);
                            if consecutive_none_frames >= 1500 {
                                if let Ok(mut st) = shared_state.lock() {
                                    st.collector_diagnostic =
                                        Some(CollectorDiagnostic::ReadStalled {
                                            consecutive_failures: consecutive_none_frames,
                                        });
                                }
                                if force_rebuild_for_pid != Some(proc.pid) {
                                    force_rebuild_for_pid = Some(proc.pid);
                                    reconcile_log(
                                        &shared_state,
                                        &format!(
                                            "采样断流看门狗触发：PID {} 连续 {} 次未读到有效帧，强制实时重建偏移缓存",
                                            proc.pid, consecutive_none_frames
                                        ),
                                    );
                                    rebuild = true;
                                }
                            }
                        }
                    }

                    // Update UI status every ~250ms (wake UI immediately when challenge pauses/ends or Alt-Tabbed)
                    if !finishing && sampler.clock.ticks_to_ms(now_ticks - last_ui_sync_ticks) >= 250.0 {
                        let window_s =
                            sampler.clock.ticks_to_ms(now_ticks - last_ui_sync_ticks) / 1000.0;
                        let raw_now = raw_acc.total_events.load(Ordering::Relaxed);
                        last_ui_sync_ticks = now_ticks;
                        let active_recently = last_activity_ticks
                            .map(|t| sampler.clock.ticks_to_ms(now_ticks - t) <= 1200.0)
                            .unwrap_or(false);
                        let new_status = if cur_bots_count > 0 && active_recently {
                            let elapsed_sec = challenge_start_ticks
                                .map(|t0| (sampler.clock.ticks_to_ms(now_ticks - t0) * 0.001) as f32)
                                .unwrap_or(0.0);
                            CollectorStatus::InChallenge {
                                elapsed_sec,
                                shots: cur_shots_fired,
                                hits: cur_shots_hit,
                            }
                        } else {
                            CollectorStatus::IdleInMenu
                        };
                        if let Ok(mut st) = shared_state.lock() {
                            st.status = new_status;
                            if window_s > 0.0 {
                                st.memory_hz = (f64::from(sampled_frames) / window_s).round() as u32;
                                st.raw_input_hz =
                                    (raw_now.saturating_sub(raw_at_sync) as f64 / window_s)
                                        .round() as u32;
                            }
                        }
                        sampled_frames = 0;
                        raw_at_sync = raw_now;
                    }

                    // Poll for newly completed .perf / Stats.csv every ~250ms on background scanner thread
                    if !finishing && sampler.clock.ticks_to_ms(now_ticks - last_perf_poll_ticks) >= 250.0 {
                        last_perf_poll_ticks = now_ticks;
                        // 设置页修改游戏目录后即时下发，扫描线程据此重建 watcher
                        let custom_dir = shared_state
                            .lock()
                            .ok()
                            .map(|g| g.kovaaks_game_dir.clone())
                            .filter(|p| !p.as_os_str().is_empty());
                        let latest_dir = resolve_effective_dir(custom_dir.as_ref());
                        if let Some(dir) = &latest_dir {
                            active_game_dir = Some(dir.clone());
                        } else {
                            active_game_dir = None;
                        }
                        if let Ok(mut st) = shared_state.lock() {
                            st.resolved_game_dir = latest_dir.clone();
                            // R3：250ms 目录轮询仅维护 GameDirMissing 状态，绝不覆盖 ReadStalled / Attach / AOB / Reflection 诊断
                            if matches!(
                                st.collector_diagnostic,
                                None | Some(CollectorDiagnostic::GameDirMissing)
                            ) {
                                st.collector_diagnostic = if latest_dir.is_none() {
                                    Some(CollectorDiagnostic::GameDirMissing)
                                } else {
                                    None
                                };
                            }
                        }
                        let _ = scan_tx.try_send(Scan::Poll(latest_dir));
                    }

                    while !scanned {
                        match round_rx.try_recv() {
                            Ok(Some(round)) => waiting_perfs.push_back((mono_ms, round)),
                            Ok(None) => scanned = true,
                            Err(std::sync::mpsc::TryRecvError::Empty) => break,
                            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                                reconcile_log(&shared_state, "扫描线程已断开，停止采集并提交已配对任务");
                                scanner_failed = true;
                                scanned = true;
                            }
                        }
                    }
                    loop {
                        match round_delivery::offer(&export_tx, &mut pending_job) {
                            Ok(true) => {}
                            Ok(false) => break,
                            Err(()) => {
                                reconcile_log(&shared_state, "导出线程意外退出");
                                return;
                            }
                        }
                        let Some((arrival, _)) = waiting_perfs.front() else { break };

                        if defer_perf(&counters.guard, mono_ms - *arrival) { break; }
                        let (_, (round_id, perf_summary)) = waiting_perfs.pop_front().unwrap();
                        if let Ok(mut st) = shared_state.lock() {
                            st.status = CollectorStatus::Exporting;
                        }
                        reconcile_log(
                            &shared_state,
                            &format!(
                                "perf 到达：{} 官方 {}/{} ts={}（暂存队列 {}）",
                                perf_summary.scenario_name,
                                perf_summary.official_shots_hit,
                                perf_summary.official_shots_fired,
                                perf_summary.timestamp_utc,
                                pending_completed_frames.len()
                            ),
                        );

                        // 任务包 H：先淘汰过期候选，再按「时间窗邻近 + 开火数亲和度」择取本 perf 的帧窗，
                        // 不再盲目消费队首——后者一旦遇到废局（中途退出、未生成 .perf），
                        // 会让此后每次配对整体错位一轮。
                        let now_epoch_ms = daemon_start_epoch_ms
                            .saturating_add(mono_ms.max(0.0) as u64);
                        let pruned =
                            prune_expired_rounds(&mut pending_completed_frames, now_epoch_ms);
                        if pruned > 0 {
                            reconcile_log(
                                &shared_state,
                                &format!(
                                    "暂存队列淘汰过期回合 {} 个（剩余 {}）",
                                    pruned,
                                    pending_completed_frames.len()
                                ),
                            );
                        }
                        let drained = sampler.ring_buffer.drain_to_vec();
                        // 超过宽限时仅对账回落之前的帧，待定尾段继续交给同一守卫判定。
                        let (live, pending_tail) = match counters.guard.pending_reset_t_ms() {
                            Some(t) => split_frames_at_reset(drained, t),
                            None => (drained, Vec::new()),
                        };
                        let mut live = CompletedRoundFrames::new(now_ticks, live, daemon_start_epoch_ms);
                        live.start_cm360 = challenge_start_cm360;
                        let (chosen, leftover, used_live) = take_round_for_perf(
                            &mut pending_completed_frames, live, &perf_summary, now_epoch_ms,
                        );
                        for f in leftover.into_iter().chain(pending_tail) { sampler.ring_buffer.push(f); }
                        if used_live && !counters.guard.is_pending() {
                            challenge_start_ticks = None;
                            challenge_start_cm360 = None;
                            last_activity_ticks = None;
                            counters = FrameCounters::default();
                        }
                        let run_start_cm = chosen.as_ref().and_then(|c| c.start_cm360);
                        let frames = chosen.map(|c| c.frames).unwrap_or_default();
                        let dir = resolve_active_sessions_dir(&shared_state, &data_root);
                        let sens_meta = shared_state
                            .lock()
                            .ok()
                            .and_then(|st| st.sensitivity_meta.clone());
                        let job = RoundExport {
                            dir,
                            frames,
                            summary: perf_summary,
                            round_id,
                            sensitivity: sens_meta,
                            game_dir: active_game_dir.clone(),
                            start_cm: run_start_cm,
                        };
                        pending_job = Some(job);
                    }
                    if scanned && pending_job.is_none() && waiting_perfs.is_empty() {
                        break;
                    }

                    // 2.0ms (500Hz) high-resolution wait
                    if timer != 0 {
                        let wait_100ns: i64 = -19_000; // 1.9ms
                        // SAFETY: The worker keeps the timer open. The aligned i64 is copied synchronously, no callback
                        // SAFETY: is registered and the wait is bounded even if arming fails.
                        unsafe {
                            SetWaitableTimer(timer, &wait_100ns, 0, None, null(), 0);
                            WaitForSingleObject(timer, 3);
                        }
                    } else {
                        thread::sleep(Duration::from_millis(2));
                    }
                }
            }
            drop(export_tx);
            if writer.join().is_err() {
                reconcile_log(&shared_state, "写盘线程异常退出");
            }
        },
    )
}
