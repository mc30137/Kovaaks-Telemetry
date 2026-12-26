//! 只读采集基准：只读取本测试自己启动的静态夹具子进程，不枚举进程、不监听用户输入。
//! 实测 Windows 定时、跨进程读取、生产采样和环缓冲。未模拟游戏负载、RawInput 消息、
//! 开局切换、目录扫描、计数器回落、界面同步或异步落盘队列。
use kovaaks_telemetry::collector::memory_sampler::MemorySampler;
use kovaaks_telemetry::collector::raw_input::RawInputAccumulator;
use kovaaks_telemetry::collector::ring_buffer::{FrameRingBuffer, DEFAULT_RING_CAPACITY};
use kovaaks_telemetry::process::attach::ProcessHandle;
use kovaaks_telemetry::process::scanner::GlobalAddresses;
use kovaaks_telemetry::process::ue4_reflection::{OffsetRegistry, Ue4Reflector};
use kovaaks_telemetry::replay_recorder::build_replay_json_for_report;
use kovaaks_telemetry::types::CounterReadQuality;
use kovaaks_telemetry::{analyze_session, WorldFrameSnapshot};
use serde_json::{json, Value};
use std::fs::File;
use std::hint::black_box;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::ptr::null;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;
use std::time::Instant;
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetProcessTimes, GetThreadTimes, OpenProcess,
    SetWaitableTimer, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
    PROCESS_QUERY_INFORMATION, PROCESS_VM_READ, TIMER_ALL_ACCESS,
};

const BOTS: usize = 6;
const FIXTURE_FLAG: &str = "KT_PERF_SAMPLING_CHILD";

// 自定义测试布局，无须任何用户偏移缓存。环回指针共用一页，靶各自有独立页。
fn sampler(world: u64) -> MemorySampler {
    let globals = GlobalAddresses {
        gworld_addr: world,
        base_address: 0,
        gworld_rva: 0,
        gnames_rva: 0,
        guobject_objects_rva: 0,
        gnames_addr: 0,
        guobject_objects_addr: 0,
    };
    let registry = OffsetRegistry {
        uworld_owning_game_instance: 32,
        game_instance_local_players: 40,
        local_player_player_controller: 48,
        pc_player_camera_manager: 56,
        pc_acknowledged_pawn: 64,
        uworld_game_state: 72,
        pcm_pov_location: 80,
        actor_root_component: 32,
        scene_relative_location: 64,
        scene_component_velocity: 100,
        ..Default::default()
    };
    MemorySampler::new(globals, registry)
}

fn serve_fixture() {
    type Page = [u8; 4096];
    fn put<const N: usize>(page: &mut Page, offset: u32, value: [u8; N]) {
        let i = offset as usize;
        page[i..i + N].copy_from_slice(&value);
    }

    let s = sampler(0);
    let r = &s.registry;
    let mut pages = vec![[0u8; 4096]; BOTS + 1];
    let (world, bots) = pages.split_first_mut().unwrap();
    let base = world.as_ptr() as u64;
    for offset in [
        0,
        r.uworld_owning_game_instance,
        r.game_instance_local_players,
        r.local_player_player_controller,
        r.pc_player_camera_manager,
        r.pc_acknowledged_pawn,
        r.uworld_game_state,
        s.pawn_cached_weapons_off,
    ] {
        put(world, offset, base.to_le_bytes());
    }
    put(world, r.pcm_pov_location + 24, 103f32.to_le_bytes());
    put(world, s.pawn_cached_weapons_off + 8, 1i32.to_le_bytes());
    put(world, s.weap_shots_fired_session_off, 1i32.to_le_bytes());
    put(
        world,
        s.gamestate_characters_off,
        (base + 128).to_le_bytes(),
    );
    put(
        world,
        s.gamestate_characters_off + 8,
        (BOTS as i32).to_le_bytes(),
    );
    for (i, bot) in bots.iter_mut().enumerate() {
        let addr = (bot.as_ptr() as u64).to_le_bytes();
        put(world, 128 + 8 * i as u32, addr);
        put(bot, r.actor_root_component, addr);
        put(bot, r.scene_relative_location, 8000f32.to_le_bytes());
        put(
            bot,
            r.scene_relative_location + 4,
            (i as f32 * 150.0).to_le_bytes(),
        );
        put(bot, s.pawn_health_off, 100f32.to_le_bytes());
        put(bot, s.pawn_max_health_off, 100f32.to_le_bytes());
    }
    drop(s);
    // 地址仅在匿名管道内传递。父进程异常退出也会关闭管道，子进程随 EOF 退出。
    println!("\nKT_SCENE {base}");
    io::stdout().flush().unwrap();
    let _ = io::stdin().read(&mut [0u8]);
    black_box(pages);
}

fn start_fixture() -> (Child, ProcessHandle, MemorySampler) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "measure_daemon_sampling",
            "--nocapture",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .env(FIXTURE_FLAG, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let world = BufReader::new(child.stdout.as_mut().unwrap())
        .lines()
        .map_while(Result::ok)
        .find_map(|line| line.strip_prefix("KT_SCENE ")?.parse().ok())
        .expect("采样夹具未就绪");
    let pid = child.id();
    // SAFETY: 只打开仍由本测试持有的夹具子进程，句柄移交 ProcessHandle 在 Drop 中关闭。
    let handle = unsafe { OpenProcess(PROCESS_VM_READ | PROCESS_QUERY_INFORMATION, 0, pid) };
    assert_ne!(handle, 0, "{}", io::Error::last_os_error());
    let proc = ProcessHandle {
        pid,
        handle,
        base_address: 0,
        module_size: 0,
    };
    (child, proc, sampler(world))
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateWaitableTimerExW(
        attributes: *const std::ffi::c_void,
        name: *const u16,
        flags: u32,
        access: u32,
    ) -> HANDLE;
    fn QueryThreadCycleTime(thread: HANDLE, cycles: *mut u64) -> i32;
}

struct Timer(HANDLE);

impl Timer {
    fn new() -> Self {
        // 守护线程每帧工作后相对等 1.9ms，与 --bench-timer 和 record_500hz_window 不同。
        // 调度策略变更时须复核夹具，防止后续版本静默测到旧算法。
        let source = include_str!("../src/collector_daemon.rs");
        assert!(
            source.contains("wait_100ns: i64 = -19_000;")
                && source.contains("WaitForSingleObject(timer, 3)"),
            "守护线程等待策略已变，请核对采样基准"
        );
        // SAFETY: 默认安全属性，无名称。拒绝将低精度回退与高精度基准混合。
        let handle = unsafe {
            CreateWaitableTimerExW(
                null(),
                null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        };
        assert_ne!(handle, 0, "{}", io::Error::last_os_error());
        Self(handle)
    }

    fn timed_out(&self) -> bool {
        // SAFETY: 计时器在整个调用期间有效，无回调；相对等待值由系统同步复制。
        unsafe {
            assert_ne!(SetWaitableTimer(self.0, &-19_000i64, 0, None, null(), 0), 0);
            match WaitForSingleObject(self.0, 3) {
                WAIT_OBJECT_0 => false,
                WAIT_TIMEOUT => true,
                _ => panic!("计时器等待失败"),
            }
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        // SAFETY: 计时器由本对象独占，全部同步等待均已返回。
        unsafe { CloseHandle(self.0) };
    }
}

struct Cpu {
    thread_ms: f64,
    process_ms: f64,
    cycles: u64,
}

fn cpu() -> Cpu {
    fn ms(t: FILETIME) -> f64 {
        (((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64) as f64 / 10_000.0
    }
    let mut cycles = 0;
    let zero = FILETIME {
        dwHighDateTime: 0,
        dwLowDateTime: 0,
    };
    let [mut start, mut end, mut kernel, mut user] = [zero; 4];
    // SAFETY: 当前进程与线程伪句柄无需关闭；所有输出都指向独立、对齐的栈变量。
    unsafe {
        assert_ne!(QueryThreadCycleTime(GetCurrentThread(), &mut cycles), 0);
        assert_ne!(
            GetThreadTimes(
                GetCurrentThread(),
                &mut start,
                &mut end,
                &mut kernel,
                &mut user
            ),
            0
        );
        let thread_ms = ms(kernel) + ms(user);
        assert_ne!(
            GetProcessTimes(
                GetCurrentProcess(),
                &mut start,
                &mut end,
                &mut kernel,
                &mut user
            ),
            0
        );
        Cpu {
            thread_ms,
            process_ms: ms(kernel) + ms(user),
            cycles,
        }
    }
}

fn save(dir: &Path, case: &str, metrics: Value, meta: Value) {
    let mut file = BufWriter::new(File::create_new(dir.join(format!("{case}.json"))).unwrap());
    serde_json::to_writer(
        &mut file,
        &json!({"case":case, "metrics":metrics, "meta":meta}),
    )
    .unwrap();
    file.flush().unwrap();
}

fn valid_frame(frame: &WorldFrameSnapshot) -> bool {
    frame.active_bots_count as usize == BOTS
        && frame.shots_fired_total == 1
        && frame.weapon_counter_quality == CounterReadQuality::LiveRead
        && frame.cam_fov == 103.0
}

fn measure_phase(
    dir: &Path,
    batches: Option<&AtomicUsize>,
    s: &mut MemorySampler,
    proc: &ProcessHandle,
    timer: &Timer,
    seconds: u32,
) {
    let case = if batches.is_some() {
        "sampling_loaded"
    } else {
        "sampling_idle"
    };
    let completed = || batches.map_or(0, |b| b.load(Ordering::Relaxed));
    let mut reflector = Ue4Reflector::new(s.globals);
    let raw = RawInputAccumulator::default();
    let start = Instant::now();
    while start.elapsed().as_secs_f64() < 1.0 {
        let frame = s
            .sample_single_frame(proc, &mut reflector, &raw, 0.0)
            .expect("预热读取失败");
        assert_eq!(frame.active_bots_count as usize, BOTS);
        assert_eq!(frame.shots_fired_total, 1);
        s.ring_buffer.push(frame);
        timer.timed_out();
    }
    s.ring_buffer.clear();
    let capacity = seconds as usize * 550;
    let mut interval = Vec::with_capacity(capacity);
    let mut read = Vec::with_capacity(capacity);
    let mut work = Vec::with_capacity(capacity);
    let mut pushed = Vec::with_capacity(capacity);
    let (mut invalid, mut timeouts) = (0usize, 0usize);
    let initial = completed();
    let before = cpu();
    let start = s.clock.now_ticks();
    let mut now = start;
    while s.clock.ticks_to_ms(now - start) < f64::from(seconds) * 1000.0 {
        let timestamp = s.clock.ticks_to_ms(now - start);
        assert!(proc.is_alive());
        let t = s.clock.now_ticks();
        let sample = s.sample_single_frame(proc, &mut reflector, &raw, timestamp);
        read.push(s.clock.ticks_to_us(s.clock.now_ticks() - t));
        if let Some(frame) = sample {
            if !valid_frame(&frame) {
                invalid += 1;
            }
            s.ring_buffer.push(frame);
            pushed.push(timestamp);
        }
        work.push(s.clock.ticks_to_us(s.clock.now_ticks() - now));
        timeouts += usize::from(timer.timed_out());
        let next = s.clock.now_ticks();
        interval.push(s.clock.ticks_to_us(next - now));
        now = next;
    }
    let after = cpu();
    let export_batches = completed() - initial;
    let elapsed_ms = s.clock.ticks_to_ms(now - start);
    let drain = Instant::now();
    let retained = s.ring_buffer.drain_to_vec();
    let drain_ms = drain.elapsed().as_secs_f64() * 1e3;
    let missing = pushed.len().saturating_sub(retained.len());
    let mismatches = retained
        .iter()
        .zip(&pushed)
        .filter(|(f, t)| f.timestamp_ms != **t || f.capture_gap)
        .count()
        + retained.len().saturating_sub(pushed.len());
    let attempts = interval.len();
    let n = attempts as f64;
    let failures = attempts - pushed.len();
    let over_4ms = interval.iter().filter(|&&dt| dt > 4000.).count();
    let jitter: Vec<_> = interval.iter().map(|dt| (dt - 2000.0).abs()).collect();
    // 计时器设置、线程挂起及唤醒均在此区间内。
    let wait: Vec<_> = interval
        .iter()
        .zip(&work)
        .map(|(dt, cost)| dt - cost)
        .collect();
    save(
        dir,
        case,
        json!({
            "interval_us":interval, "jitter_us":jitter, "read_us":read, "work_us":work, "wait_us":wait,
            "attempt_hz":[n * 1e3 / elapsed_ms],
            "effective_hz":[pushed.len().saturating_sub(invalid) as f64 * 1e3 / elapsed_ms],
            "over_4ms_pct":[100.0 * over_4ms as f64 / n], "wait_timeouts":[timeouts],
            "sample_failures":[failures], "invalid_frames":[invalid], "ring_missing":[missing],
            "ring_mismatches":[mismatches], "drain_ms":[drain_ms],
            "thread_cpu_pct":[(after.thread_ms - before.thread_ms) * 100.0 / elapsed_ms],
            "process_cpu_pct":[(after.process_ms - before.process_ms) * 100.0 / elapsed_ms],
            "thread_cycles_per_tick":[(after.cycles - before.cycles) as f64 / n]
        }),
        json!({
            "elapsed_ms":elapsed_ms, "warmup_ms":1000, "bots":BOTS, "attempts":attempts,
            "pushed":pushed.len(), "retained":retained.len(), "over_4ms":over_4ms,
            "relative_wait_us":1900, "timeout_ms":3, "high_resolution_timer":true,
            "fixture":"static child process", "raw_input":"empty accumulator",
            "load_workers":usize::from(batches.is_some()), "export_batches":export_batches
        }),
    );
    // 保留失败轮原始数据，不把偏离标称频率误判为已证实的丢失。
    assert!(
        batches.is_none() || export_batches > 0,
        "测量期间未完成并行导出负荷"
    );
    assert_eq!(
        failures + invalid + missing + mismatches,
        0,
        "{case} 读取或保留失败"
    );
}

// 对照既有 dump-inspector --once 使用的绝对相位调度。内部有自旋及不同的计量边界，
// 不把两者差异全归于定时器，更不把该模式当作后台守护线程的实际表现。
fn measure_diagnostic(dir: &Path, s: &mut MemorySampler, proc: &ProcessHandle, seconds: u32) {
    let seconds = seconds.min(5);
    let attempts = seconds as usize * 500;
    let raw = Arc::new(RawInputAccumulator::default());
    let mut reflector = Ue4Reflector::new(s.globals);
    let warmup = s.record_500hz_window(proc, &mut reflector, &raw, 1.0);
    assert_eq!(warmup.frames_captured, 500);
    let before = cpu();
    let stats = s.record_500hz_window(proc, &mut reflector, &raw, f64::from(seconds));
    let after = cpu();
    let frames = s.ring_buffer.drain_to_vec();
    assert!(frames.len() > 1 && frames.len() <= attempts);
    let invalid = frames
        .iter()
        .filter(|f| !valid_frame(f) || f.capture_gap)
        .count();
    let interval: Vec<_> = frames
        .windows(2)
        .map(|pair| (pair[1].timestamp_ms - pair[0].timestamp_ms) * 1e3)
        .collect();
    let jitter: Vec<_> = interval.iter().map(|dt| (dt - 2000.0).abs()).collect();
    let over_4ms = interval.iter().filter(|&&dt| dt > 4000.).count();
    let ms = stats.duration_ms;
    save(
        dir,
        "sampling_diagnostic",
        json!({
            "interval_us":interval, "jitter_us":jitter,
            "attempt_hz":[attempts as f64 * 1e3 / ms],
            "effective_hz":[(frames.len() - invalid) as f64 * 1e3 / ms],
            "over_4ms_pct":[100.0 * over_4ms as f64 / interval.len() as f64],
            "read_mean_us":[stats.avg_tick_read_us], "read_max_us":[stats.max_tick_read_us],
            "sample_failures":[attempts - stats.frames_captured], "invalid_frames":[invalid],
            "thread_cpu_pct":[(after.thread_ms - before.thread_ms) * 100.0 / ms],
            "process_cpu_pct":[(after.process_ms - before.process_ms) * 100.0 / ms],
            "thread_cycles_per_tick":[(after.cycles - before.cycles) as f64 / attempts as f64]
        }),
        json!({
            "elapsed_ms":ms, "warmup_ms":1000, "bots":BOTS, "attempts":attempts,
            "pushed":stats.frames_captured, "retained":frames.len(), "over_4ms":over_4ms,
            "fixture":"static child process", "raw_input":"empty accumulator", "load_workers":0,
            "scheduler":"record_500hz_window", "read_includes_push":true,
            "interval_source":"consecutive frame timestamps"
        }),
    );
    assert_eq!(stats.frames_captured, attempts);
    assert_eq!(frames.len(), attempts);
    assert_eq!(invalid, 0);
    assert!(interval.iter().all(|&dt| dt > 0.0));
}

fn measure_spill(
    dir: &Path,
    ring: &mut FrameRingBuffer,
    mut frame: WorldFrameSnapshot,
    reverse: bool,
) {
    // 无定时器的边界实验，比较 120s 刚好填满和 180s 溢写后的同步排空。
    assert_eq!(DEFAULT_RING_CAPACITY, 60_000, "环容量变化，请复核边界工况");
    let mut drains = [0.0; 2];
    let mut spool = Vec::with_capacity(30_000);
    let sizes = if reverse {
        [90_000, 60_000]
    } else {
        [60_000, 90_000]
    };
    for n in sizes {
        for i in 0..n {
            frame.timestamp_ms = i as f64 * 2.0;
            if i < DEFAULT_RING_CAPACITY {
                ring.push(frame);
            } else {
                let t = Instant::now();
                ring.push(frame);
                spool.push(t.elapsed().as_secs_f64() * 1e6);
            }
        }
        let t = Instant::now();
        let frames = ring.drain_to_vec();
        drains[usize::from(n > DEFAULT_RING_CAPACITY)] = t.elapsed().as_secs_f64() * 1e3;
        assert_eq!(frames.len(), n);
        assert!(frames
            .iter()
            .enumerate()
            .all(|(i, f)| !f.capture_gap && f.timestamp_ms == 2.0 * i as f64));
    }
    save(
        dir,
        "sampling_spill",
        json!({
            "drain_120s_ms":[drains[0]], "drain_180s_ms":[drains[1]], "spill_push_us":spool
        }),
        json!({"ring_capacity":DEFAULT_RING_CAPACITY, "spilled":30000, "retained":sizes}),
    );
}

#[test]
#[ignore = "Windows 实测，须指定独立 KT_PERF_DIR"]
fn measure_daemon_sampling() {
    if std::env::var_os(FIXTURE_FLAG).is_some() {
        return serve_fixture();
    }
    let path = std::env::var_os("KT_PERF_DIR").expect("请指定 KT_PERF_DIR");
    let dir = Path::new(&path);
    assert!(dir.is_dir());
    let seconds = std::env::var("KT_PERF_SECONDS").map_or(10, |v| v.parse().unwrap());
    assert!((1..=300).contains(&seconds), "每个阶段限 1 至 300 秒");
    let round = std::env::var("KT_PERF_ROUND").map_or(1usize, |v| v.parse().unwrap());
    let reverse = round.is_multiple_of(2);
    let (mut child, proc, mut s) = start_fixture();
    let timer = Timer::new();
    s.ring_buffer.retain_started_rounds();
    let sample = s
        .sample_single_frame(
            &proc,
            &mut Ue4Reflector::new(s.globals),
            &RawInputAccumulator::default(),
            0.0,
        )
        .unwrap();
    if reverse {
        measure_diagnostic(dir, &mut s, &proc, seconds);
    }
    // 奇偶轮交换顺序。仅加载阶段加一条线程，持续执行 60 秒数据解算及回放编码。
    for loaded in [reverse, !reverse] {
        if !loaded {
            measure_phase(dir, None, &mut s, &proc, &timer, seconds);
            continue;
        }
        let frames: Vec<_> = (0..=30_000)
            .map(|i| WorldFrameSnapshot {
                timestamp_ms: 2.0 * i as f64,
                shots_fired_total: i / 250,
                shots_hit_total: i / 500,
                ..sample
            })
            .collect();
        let batches = &AtomicUsize::new(0);
        std::thread::scope(|scope| {
            // 即便采样断言失败，发送端析构也会令工作线程退出。
            let (stop, rx) = mpsc::channel::<()>();
            scope.spawn(move || {
                while matches!(rx.try_recv(), Err(TryRecvError::Empty)) {
                    let report = analyze_session(&frames, None);
                    black_box(build_replay_json_for_report(&frames, &report, 0).unwrap());
                    batches.fetch_add(1, Ordering::Relaxed);
                }
            });
            measure_phase(dir, Some(batches), &mut s, &proc, &timer, seconds);
            drop(stop);
        });
    }
    if !reverse {
        measure_diagnostic(dir, &mut s, &proc, seconds);
    }
    assert!(child.wait().unwrap().success());
    measure_spill(dir, &mut s.ring_buffer, sample, reverse);
}
