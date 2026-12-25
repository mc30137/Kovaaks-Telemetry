#![windows_subsystem = "windows"]

use kovaaks_telemetry::collector::memory_sampler::{MemorySampler, QpcClock};
use kovaaks_telemetry::collector::perf_watcher::{
    detect_kovaaks_game_dir, format_epoch_ms_iso8601, game_dir_from_exe_path, insert_round_sorted,
    is_usable_csv_duration, is_valid_kovaaks_game_dir, parse_iso8601_epoch_ms, perf_end_epoch_ms,
    prune_expired_rounds, select_round_index_for_perf, span_shots, split_frames_at_reset,
    CompletedRoundFrames, CounterDropGuard, CounterDropOutcome, PerfWatcher,
};
use kovaaks_telemetry::collector::raw_input::{spawn_raw_input_thread, RawInputAccumulator};
use kovaaks_telemetry::collector::sensitivity::{
    compute_cm_per_360_with_fov, detect_kovaaks_sensitivity, estimate_empirical_yaw_from_frames,
    SensScale,
};
use kovaaks_telemetry::exporter;
use exporter::ai_coach_schema::analyze_session;
use kovaaks_telemetry::gui::settings::{
    load_app_settings, resolve_effective_sensitivity_meta, sync_windows_autostart_monitor,
};
use kovaaks_telemetry::gui::{
    launch_gui_with_options, AppSharedState, CollectorDiagnostic, CollectorStatus, MonitorControl,
    SHOW_REQ_FOREGROUND, SHOW_REQ_NO_ACTIVATE,
};
use kovaaks_telemetry::process::attach::{AttachError, ProcessHandle};
use kovaaks_telemetry::process::scanner::scan_ue4_globals;
use kovaaks_telemetry::process::ue4_reflection::{
    load_or_rebuild_offset_registry, OffsetRegistry, Ue4Reflector,
};
use kovaaks_telemetry::replay_recorder::build_replay_json_for_report_with_trim;
use kovaaks_telemetry::types::{OfficialPerfSummary, SensitivityMeta};
mod round_delivery;
use round_delivery::{Collector, Scan};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::ptr::null;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows_sys::Win32::System::Threading::{
    SetWaitableTimer, WaitForSingleObject, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, SetForegroundWindow, ShowWindow, SW_SHOWNORMAL,
};

#[link(name = "kernel32")]
extern "system" {
    fn CreateWaitableTimerExW(
        lpTimerAttributes: *const std::ffi::c_void,
        lpTimerName: *const u16,
        dwFlags: u32,
        dwDesiredAccess: u32,
    ) -> isize;
    fn CreateMutexW(
        lpMutexAttributes: *const std::ffi::c_void,
        bInitialOwner: i32,
        lpName: *const u16,
    ) -> HANDLE;
    fn CreateEventW(
        lpEventAttributes: *const std::ffi::c_void,
        bManualReset: i32,
        bInitialState: i32,
        lpName: *const u16,
    ) -> HANDLE;
    fn OpenEventW(dwDesiredAccess: u32, bInheritHandle: i32, lpName: *const u16) -> HANDLE;
    fn SetEvent(hEvent: HANDLE) -> i32;
    fn LoadLibraryW(lpLibFileName: *const u16) -> isize;
    fn GetProcAddress(hModule: isize, lpProcName: *const u8) -> isize;
    fn FreeLibrary(hLibModule: isize) -> i32;
}

const TIMER_ALL_ACCESS: u32 = 0x1F0003;
const TELEMETRY_MUTEX_NAME: &str = "Local\\KovaaksRoute3TelemetryMutex\0";
const SHOW_WINDOW_EVENT_NAME: &str = "Local\\KovaaksRoute3ShowWindowEvent\0";
const EVENT_MODIFY_STATE: u32 = 0x0002;
const INFINITE_WAIT: u32 = 0xFFFF_FFFF;
const SW_SHOWNOACTIVATE: i32 = 4;
const SW_SHOWMINNOACTIVE: i32 = 7;
const SW_RESTORE: i32 = 9;
const MAIN_WINDOW_TITLE: &str = "KovaaK's Aim Telemetry Coach\0";

// SAFETY: The system ABI uses pointer-sized HWND, DWORD attributes and sizes, and a pointer to BOOL data.
type DwmSetWindowAttributeFn = unsafe extern "system" fn(isize, u32, *const i32, u32) -> i32;

/// 动态加载 `dwmapi.dll` 为主窗口启用 Windows 10/11 原生深色标题栏，
/// 避免在 `x86_64-pc-windows-gnu` 下直接静态链接 `dwmapi` 触发工具链问题。
fn enable_dark_title_bar(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    let dll_name: Vec<u16> = "dwmapi.dll\0".encode_utf16().collect();
    // SAFETY: The UTF-16 DLL name includes NUL and lives through loading. A successful reference is freed below.
    let hmod = unsafe { LoadLibraryW(dll_name.as_ptr()) };
    if hmod == 0 {
        return;
    }
    // SAFETY: The module remains loaded and the static export name is NUL-terminated. Check for null before use.
    let proc_addr = unsafe { GetProcAddress(hmod, c"DwmSetWindowAttribute".as_ptr().cast()) };
    if proc_addr != 0 {
        let func: DwmSetWindowAttributeFn =
            // SAFETY: The nonzero DWM export has the declared system ABI on x64 and is called only before FreeLibrary.
            unsafe { std::mem::transmute::<usize, DwmSetWindowAttributeFn>(proc_addr as usize) };
        let use_dark: i32 = 1;
        // 20 = DWMWA_USE_IMMERSIVE_DARK_MODE (Win10 20H1+/Win11), 19 = 旧版 Win10
        // SAFETY: The borrowed HWND and aligned BOOL-sized i32 are passed synchronously with the exact byte count.
        let hr = unsafe { func(hwnd, 20, &use_dark, std::mem::size_of::<i32>() as u32) };
        if hr != 0 {
            // SAFETY: The legacy attribute uses the same live BOOL buffer and size. The module is still loaded.
            let _ = unsafe { func(hwnd, 19, &use_dark, std::mem::size_of::<i32>() as u32) };
        }
    }
    // SAFETY: Release the single load reference after the last possible call, including lookup failure.
    unsafe {
        FreeLibrary(hmod);
    }
}

/// 当单实例已存在且用户再次打开程序时，向后台实例发送唤醒信号并将其窗口还原至前台。
fn signal_existing_instance_to_show() {
    let ev_name: Vec<u16> = SHOW_WINDOW_EVENT_NAME.encode_utf16().collect();
    // SAFETY: The NUL-terminated UTF-16 name lives through lookup. Only success yields an owned event handle.
    let ev = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, ev_name.as_ptr()) };
    if ev != 0 {
        // SAFETY: This handle has modify access and is closed once even if signaling fails.
        unsafe {
            SetEvent(ev);
            CloseHandle(ev);
        }
    }
    let title: Vec<u16> = MAIN_WINDOW_TITLE.encode_utf16().collect();
    // SAFETY: Null class matches any class. The NUL-terminated UTF-16 title lives through lookup. The HWND is borrowed.
    let hwnd = unsafe { FindWindowW(null(), title.as_ptr()) };
    if hwnd != 0 {
        // SAFETY: The nonzero HWND is borrowed across threads. These calls pass no Rust pointers and may race window teardown.
        unsafe {
            ShowWindow(hwnd, SW_RESTORE);
            ShowWindow(hwnd, SW_SHOWNORMAL);
            SetForegroundWindow(hwnd);
        }
    }
}

struct SingleInstanceGuard(HANDLE);

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: The guard exclusively owns this nonzero mutex handle and closes it once without acquiring the mutex.
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    let name: Vec<u16> = TELEMETRY_MUTEX_NAME.encode_utf16().collect();
    // SAFETY: Null selects default security. The UTF-16 name includes NUL. A new handle goes to the guard for Drop.
    let handle = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
    // SAFETY: Check this thread's last error immediately after a successful CreateMutexW.
    if handle != 0 && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        // SAFETY: Opening an existing mutex still yields a separate handle. Close it before returning without a guard.
        unsafe { CloseHandle(handle) };
        return None;
    }
    Some(SingleInstanceGuard(handle))
}

fn resolve_data_root() -> PathBuf {
    let exe = std::env::current_exe().ok();
    resolve_data_root_from(Path::new("."), exe.as_deref())
}

/// 数据根目录解析（纯函数，便于单测）。
///
/// 优先级（防止 `target/release/output` 等残留目录劫持项目根目录，
/// 否则直接双击 exe 时会把历史会话读写到错误位置）：
/// 1. exe 位于 `<repo>/target/<profile>/` 且 `<repo>/Cargo.toml` 存在 → `<repo>`；
/// 2. 工作目录存在 `Cargo.toml` → 工作目录；
/// 3. exe 同目录存在 `Cargo.toml` 或 `output`（独立分发）→ exe 目录；
/// 4. 工作目录存在 `output` → 工作目录；
/// 5. 回退 exe 目录或当前目录。
fn resolve_data_root_from(cwd: &Path, exe_path: Option<&Path>) -> PathBuf {
    let exe_dir = exe_path.and_then(|p| p.parent());
    if let Some(repo_dir) = exe_dir.and_then(|d| d.parent()).and_then(|p| p.parent()) {
        if repo_dir.join("Cargo.toml").exists() {
            return repo_dir.to_path_buf();
        }
    }
    if cwd.join("Cargo.toml").exists() {
        return cwd.to_path_buf();
    }
    if let Some(d) = exe_dir {
        if d.join("Cargo.toml").exists() || d.join("output").exists() {
            return d.to_path_buf();
        }
    }
    if cwd.join("output").exists() {
        return cwd.to_path_buf();
    }
    exe_dir
        .map(|d| d.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_prefers_report_while_archive_uses_perf() {
        let times = resolve_archive_and_replay_timestamps(
            Some("2023-11-14T22:13:20.123Z"),
            "2023-11-14T22:13:21.456Z",
            60.0,
            1_700_000_060_789,
        );
        assert_eq!(times, (1_700_000_000, 1_700_000_001_456));
    }

    #[test]
    fn replay_uses_perf_start_without_subtracting_duration() {
        let times = resolve_archive_and_replay_timestamps(
            Some("2023-11-14T22:13:20.123Z"),
            "invalid",
            60.0,
            1_700_000_060_789,
        );
        assert_eq!(times, (1_700_000_000, 1_700_000_000_123));
    }

    #[test]
    fn replay_fallback_keeps_wall_clock_in_milliseconds() {
        let now_ms = 1_700_000_060_789;
        for (duration_sec, expected_ms) in [
            (60.0, 1_700_000_000_789),
            (0.0016, 1_700_000_060_787),
            (f64::NAN, 1_700_000_060_789),
            (f64::INFINITY, 1_700_000_060_789),
            (-5.0, 1_700_000_060_789),
            (0.0, 1_700_000_060_789),
        ] {
            let (archive_sec, start_ms) =
                resolve_archive_and_replay_timestamps(None, "", duration_sec, now_ms);
            assert_eq!(archive_sec, 1_700_000_060);
            assert!((1_700_000_000_000..1_701_000_000_000).contains(&start_ms));
            assert_eq!(start_ms, expected_ms, "duration_sec={duration_sec}");
        }
    }

    #[test]
    fn replay_fallback_clamps_start_at_epoch() {
        assert_eq!(
            resolve_archive_and_replay_timestamps(Some("invalid"), "invalid", 60.0, 2_500),
            (2, 0)
        );
    }

    #[test]
    fn trim_keeps_zero_baseline_at_first_shot_camera_jump() {
        use kovaaks_telemetry::types::WorldFrameSnapshot;

        let frames: Vec<_> = (0..12).map(|i| WorldFrameSnapshot {
            timestamp_ms: i as f64 * 2.0,
            weapon_counter_valid: true,
            weapon_actor_id: 1,
            cam_pos: if i < 4 { [0.0; 3] } else { [200.0, 0.0, 0.0] },
            active_bots_count: u8::from(i >= 4),
            shots_fired_total: u32::from(i >= 4) + u32::from(i >= 8),
            ..Default::default()
        }).collect();
        let trimmed = trim_frames_to_actual_round(&frames, None).expect("应裁去菜单帧");
        assert_eq!(trimmed.len(), frames.len() - 3);
        assert_eq!(trimmed[0].shots_fired_total, 0);
        assert_eq!(span_shots(&trimmed), 2);
    }

    #[test]
    fn prepare_ignores_invalid_menu_counter_and_keeps_round_tail() {
        use kovaaks_telemetry::types::WorldFrameSnapshot;

        let mut frames: Vec<_> = [0, 2, 4, 4998, 5000, 5500, 6000, 6248, 7000]
            .into_iter().map(|t| WorldFrameSnapshot {
                timestamp_ms: t as f64,
                weapon_counter_valid: t != 2,
                weapon_actor_id: 1,
                shots_fired_total: if t == 2 { 0 } else { 4 + u32::from(t >= 5000) },
                ..Default::default()
            }).collect();
        prepare_round_frames(&mut frames, 1.0);
        let times: Vec<_> = frames.iter().map(|f| f.timestamp_ms).collect();
        assert_eq!(times, vec![0.0, 2.0, 502.0, 1002.0, 1250.0]);
        assert_eq!(span_shots(&frames), 1);
    }

    #[test]
    fn prepare_does_not_pin_stale_menu_baseline_across_long_invalid_gap() {
        use kovaaks_telemetry::types::WorldFrameSnapshot;

        // 0ms 有一帧有效菜单基线，中间 20..4998ms 为无效计数帧，5000ms 首枪、6000ms 结束（官方 1.0s）
        let mut frames = Vec::new();
        for t_ms in (0..=6000).step_by(20) {
            let valid = t_ms == 0 || t_ms >= 5000;
            let fired = if t_ms >= 5000 { 1 } else { 0 };
            frames.push(WorldFrameSnapshot {
                timestamp_ms: t_ms as f64,
                weapon_counter_valid: valid,
                weapon_actor_id: 1,
                shots_fired_total: fired,
                ..Default::default()
            });
        }
        prepare_round_frames(&mut frames, 1.0);
        let dur_sec = (frames.last().unwrap().timestamp_ms - frames.first().unwrap().timestamp_ms) / 1000.0;
        assert!(
            dur_sec <= 1.3,
            "隔了 5s 无效菜单段后不得把 0s 基线锁成回合头，实际跨度 {dur_sec:.2}s"
        );
    }

    fn temp_root(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "kw_root_{}_{}_{}",
            tag,
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn test_target_release_output_does_not_hijack_repo_root() {
        let repo = temp_root("repo");
        fs::write(repo.join("Cargo.toml"), "").unwrap();
        let rel = repo.join("target").join("release");
        fs::create_dir_all(rel.join("output")).unwrap();
        let exe = rel.join("kovaaks-telemetry.exe");
        // 工作目录 = target/release 且其下存在残留 output 目录
        assert_eq!(resolve_data_root_from(&rel, Some(&exe)), repo);
    }

    #[test]
    fn test_trim_removes_menu_preview_and_empty_countdown() {
        use kovaaks_telemetry::types::{BotSnapshot, WorldFrameSnapshot};

        fn frame(t: f64, active: u8, cam_z: f32, shots: u32) -> WorldFrameSnapshot {
            let mut bots = [BotSnapshot::default(); 16];
            for (i, b) in bots.iter_mut().enumerate().take(active as usize) {
                *b = BotSnapshot {
                    actor_id: 100 + i as u64,
                    pos: [1200.0, i as f32 * 100.0, 90.0],
                    radius: 85.0,
                    half_height: 100.0,
                    collider_kind: 1,
                    health: 100.0,
                    max_health: 100.0,
                    ..Default::default()
                };
            }
            WorldFrameSnapshot {
                timestamp_ms: t,
                cam_pos: [0.0, 0.0, cam_z],
                cam_rot: [0.0, 90.0, 0.0],
                cam_fov: 103.0,
                active_bots_count: active,
                shots_fired_total: shots,
                bots,
                ..Default::default()
            }
        }

        let mut frames = Vec::with_capacity(68_500);
        // 0–63s：赛前菜单/靶场预览（3 个盒体靶，0 发，相机在世界原点）。
        for i in 0..31_500 {
            frames.push(frame(i as f64 * 2.0, 3, 0.0, 0));
        }
        // 63–65s：空靶倒计时，相机已切到正式回合位置。
        for i in 31_500..32_500 {
            frames.push(frame(i as f64 * 2.0, 0, 369.0, 0));
        }
        // 65–137s：72s 正式回合（1 个 R85/H100 胶囊靶）。
        for i in 32_500_usize..68_500 {
            let shots = i.saturating_sub(32_500) as u32 / 100;
            frames.push(frame(i as f64 * 2.0, 1, 369.0, shots));
        }

        let trimmed = trim_frames_to_actual_round(&frames, Some(72_000)).expect("应裁剪菜单与尾帧");
        let span = trimmed.last().unwrap().timestamp_ms - trimmed.first().unwrap().timestamp_ms;
        assert!(
            (span - 72_000.0).abs() < 1.0,
            "裁剪后应精确覆盖 72s 正式回合，实际 {span}ms"
        );
        assert_eq!(trimmed.first().unwrap().timestamp_ms, 0.0);
        let first_active = trimmed
            .iter()
            .find(|f| f.active_bots_count > 0)
            .expect("正式回合必须保留存活靶");
        assert_eq!(first_active.bots[0].collider_kind, 1);
        assert_eq!(first_active.bots[0].radius, 85.0);
        assert_eq!(first_active.bots[0].half_height, 100.0);
        assert!(
            first_active.timestamp_ms < 2_001.0,
            "65s 空靶倒计时应剩余 ≤2s，实际首个存活帧 t={}",
            first_active.timestamp_ms
        );
    }

    #[test]
    fn test_trim_early_first_shot_still_respects_actual_duration() {
        use kovaaks_telemetry::types::WorldFrameSnapshot;

        // 正式回合从 0s 开始、1s 即首发，但帧窗比官方 50s 多出 10s 结算/菜单尾。
        let mut frames = Vec::with_capacity(30_000);
        for i in 0..30_000usize {
            let mut f = WorldFrameSnapshot {
                timestamp_ms: i as f64 * 2.0,
                active_bots_count: 1,
                shots_fired_total: 0,
                ..Default::default()
            };
            if (500..27_500).contains(&i) {
                f.shots_fired_total = (i - 500) as u32 / 100 + 1;
            } else if i >= 27_500 {
                f.shots_fired_total = 270;
            }
            frames.push(f);
        }
        let trimmed = trim_frames_to_actual_round(&frames, Some(50_000)).expect("应按官方时长裁尾");
        let span = trimmed.last().unwrap().timestamp_ms - trimmed.first().unwrap().timestamp_ms;
        assert!(
            (span - 50_000.0).abs() < 5.0,
            "首发早于 2.5s 时仍须按 50s 官方时长裁剪，实际 {span}ms"
        );
        assert_eq!(trimmed.first().unwrap().timestamp_ms, 0.0);
        assert!(
            trimmed[0].shots_fired_total > 0,
            "裁剪起点应在首发之后，证明尾部/时长逻辑生效"
        );
    }

    /// P1-1 反例 C：按官方时长从尾部反推起点时，若首枪跳变前的帧仍落在回合跨度内，
    /// 必须保留它，否则切片首帧已是 `shots_fired_total = 1`，`span_shots` 会少算 1 发。
    #[test]
    fn test_trim_keeps_pre_first_shot_frame_on_target_rewind() {
        use kovaaks_telemetry::types::WorldFrameSnapshot;

        // 0–62s 帧窗：1s 首枪、61s 末枪，官方时长 60s，因此需要从尾部反推起点。
        let frames: Vec<_> = (0..31_001usize)
            .map(|i| {
                let t = i as f64 * 2.0;
                WorldFrameSnapshot {
                    timestamp_ms: t,
                    active_bots_count: 1,
                    shots_fired_total: u32::from(t >= 1_000.0) + u32::from(t >= 61_000.0),
                    ..Default::default()
                }
            })
            .collect();

        let trimmed = trim_frames_to_actual_round(&frames, Some(60_000)).expect("应按时长裁头");
        assert_eq!(
            trimmed[0].shots_fired_total, 0,
            "首枪前的那一帧必须保留，否则开火跨度会少算 1 发"
        );
        assert_eq!(span_shots(&trimmed), 2, "0→2 的两次开火跳变都必须落在帧窗内");
        assert_eq!(trimmed[0].timestamp_ms, 0.0);
    }

    #[test]
    fn test_standalone_distribution_fallbacks() {        let dir = temp_root("dist");
        let exe = dir.join("kovaaks-telemetry.exe");
        // 无任何标记：回退 exe 目录
        assert_eq!(resolve_data_root_from(&dir, Some(&exe)), dir);
        // exe 同目录有 output：使用 exe 目录（工作目录取一个无标记的独立临时目录）
        fs::create_dir_all(dir.join("output")).unwrap();
        let other_cwd = temp_root("cwd");
        assert_eq!(resolve_data_root_from(&other_cwd, Some(&exe)), dir);
    }
}

fn sanitize_filename(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ' ' {
            out.push(if c == ' ' { '_' } else { c });
        }
    }
    if out.is_empty() {
        "Session".to_string()
    } else {
        out
    }
}

/// 只读探测当前 `PrimaryUserSettings.json` / `weaponsettings.ini` 对应的物理 `cm/360°`
/// （供开局/终局变更比对与 auto 模式结算使用，绝不写盘）。
/// `fov_deg` 在 `60..=140` 内时按用户设置 FOV 换算 FOV 联动比例，否则回退目标比例默认 FOV。
fn probe_live_ini_cm360_with_fov(
    game_dir: Option<&Path>,
    dpi: u32,
    fov_deg: Option<f32>,
) -> Option<(f32, f32, String)> {
    let det = detect_kovaaks_sensitivity(game_dir)?;
    let sc = SensScale::from_config_str(&det.sens_scale);
    let eff_fov = fov_deg
        .filter(|f| f.is_finite() && (60.0..=140.0).contains(f))
        .unwrap_or_else(|| sc.default_fov().unwrap_or(103.0) as f32);
    let cm = compute_cm_per_360_with_fov(dpi, det.horizontal_sens, &det.sens_scale, eff_fov)?;
    Some((cm, det.horizontal_sens, det.sens_scale))
}

/// 兼容旧签名：未显式提供 FOV 时按比例默认 FOV 探测。
#[allow(dead_code)]
fn probe_live_ini_cm360(game_dir: Option<&Path>, dpi: u32) -> Option<(f32, f32, String)> {
    probe_live_ini_cm360_with_fov(game_dir, dpi, None)
}

/// 依次配对有效计数帧，跳过已知的武器实例切换；实例编号为零表示未知。
fn valid_counter_pairs(
    frames: &[kovaaks_telemetry::WorldFrameSnapshot],
) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut previous: Option<usize> = None;
    frames.iter().enumerate().filter_map(move |(i, f)| {
        if !f.weapon_counter_valid {
            return None;
        }
        let prev = previous.replace(i)?;
        let actor = frames[prev].weapon_actor_id;
        (actor == 0 || f.weapon_actor_id == 0 || actor == f.weapon_actor_id).then_some((prev, i))
    })
}

/// 把帧窗收敛到真正的正式回合：
///
/// 1. 首个开火出现在首帧 2.5s 之后就视为「帧窗包含赛前菜单/靶场预览」。
///    从首帧向首发反向扫描，取最近的相机跳变（`[0,0,0] → 非零` 或位移 >100cm）
///    或 >250ms 的空靶窗口作为回合头；
/// 2. 末发之后若还有 >1.5s 无新增开火，截断到最后一个有效计数帧 +250ms；
/// 3. 若目标官方时长（`.perf`/`Stats.csv`）短于当前帧窗，再用目标时长从尾部反推起点，
///    保证不会把 1000s 场景预算当成实际回合长度。
///
/// 返回 `None` 表示无需裁剪（调用方继续使用原切片，避免无意义拷贝）。
/// 时间戳归零到新首帧，计数器与健康值保持不变。
pub fn trim_frames_to_actual_round(
    frames: &[kovaaks_telemetry::types::WorldFrameSnapshot],
    target_duration_ms: Option<u32>,
) -> Option<Vec<kovaaks_telemetry::types::WorldFrameSnapshot>> {
    trim_frames_to_actual_round_with_head_ms(frames, target_duration_ms).map(|(v, _)| v)
}

pub fn trim_frames_to_actual_round_with_head_ms(
    frames: &[kovaaks_telemetry::types::WorldFrameSnapshot],
    target_duration_ms: Option<u32>,
) -> Option<(Vec<kovaaks_telemetry::types::WorldFrameSnapshot>, u32)> {
    if frames.len() < 8 {
        return None;
    }
    let mut first_change_idx = None;
    let mut last_change_idx = None;
    let mut first_shot_idx = None;
    for (a, b) in valid_counter_pairs(frames) {
        let fired = frames[b].shots_fired_total > frames[a].shots_fired_total;
        if fired {
            first_shot_idx.get_or_insert(b);
        }
        if fired || frames[b].shots_hit_total > frames[a].shots_hit_total {
            first_change_idx.get_or_insert(a);
            last_change_idx = Some(b);
        }
    }
    // 0 发局（纯观战/未开火）没有首枪可回溯，仍从末尾反向寻找最后一个回合断点，
    // 只保留最后一段连续活跃窗口；若找不到断点则交给 target_duration 裁剪兜底。
    let scan_limit = first_shot_idx.unwrap_or(frames.len() - 1);
    let total_span_ms = frames.last()?.timestamp_ms - frames.first()?.timestamp_ms;
    let first_cam_nonzero = frames.first()?.cam_pos.iter().any(|v| v.abs() >= 0.5);
    let already_within_target = target_duration_ms
        .filter(|v| *v >= 500)
        .map(|target| total_span_ms <= target as f64 + 500.0 && first_cam_nonzero)
        .unwrap_or(false);

    // 首帧仍在世界原点（`cam_pos == [0,0,0]`）时，帧窗头部必然残留局前菜单预览：
    // `prepare_round_frames` 已把时间戳整体归零，首枪时间戳会被压到 `<= 2.5s`，
    // 若仍按「首枪是否晚于 2.5s」判定就会漏扫头部，把 `[0,0,0]` 原点帧与相机瞬移一起留下。
    // 因此首帧仍在原点时无条件扫描头部，只有首帧已在有效世界坐标时才允许跳过。
    let scan_header = !first_cam_nonzero
        || (!already_within_target
            && first_shot_idx
                .map(|i| frames[i].timestamp_ms > 2_500.0)
                .unwrap_or(true));

    // 反向寻找最近的赛前断点。优先相机跳变，其次是「空靶倒计时 → 首个存活靶」。
    let mut header_cut_idx = 0usize;
    if scan_header {
        let mut empty_run_spawn_idx: Option<usize> = None;
        let mut empty_run_end_t: Option<f64> = None;
        for i in (1..=scan_limit).rev() {
            let cur = &frames[i];
            let prev = &frames[i - 1];
            let gap_ms = cur.timestamp_ms - prev.timestamp_ms;

            // 两个存活帧之间出现 >250ms 断档，通常意味着菜单/切场景：从此帧重新开始。
            if gap_ms >= 250.0 && cur.active_bots_count > 0 && prev.active_bots_count > 0 {
                header_cut_idx = i;
                break;
            }

            let prev_zero = prev.cam_pos.iter().all(|v| v.abs() < 0.5);
            let cur_zero = cur.cam_pos.iter().all(|v| v.abs() < 0.5);
            let dx = (cur.cam_pos[0] - prev.cam_pos[0]) as f64;
            let dy = (cur.cam_pos[1] - prev.cam_pos[1]) as f64;
            let dz = (cur.cam_pos[2] - prev.cam_pos[2]) as f64;
            let cam_jump = (prev_zero && !cur_zero) || (dx * dx + dy * dy + dz * dz).sqrt() > 100.0;
            if cam_jump {
                header_cut_idx = i;
                break;
            }

            // 反向扫描空靶段：记录空靶段结束后的首个存活帧，等跨过空靶段起点后回切到该帧。
            if prev.active_bots_count == 0 {
                if empty_run_end_t.is_none() {
                    empty_run_end_t = Some(cur.timestamp_ms);
                    empty_run_spawn_idx = Some(i);
                }
            } else if let Some(end_t) = empty_run_end_t {
                if end_t - cur.timestamp_ms >= 250.0 {
                    header_cut_idx = empty_run_spawn_idx.unwrap_or(i).min(scan_limit);
                    break;
                }
                empty_run_end_t = None;
                empty_run_spawn_idx = None;
            }
        }
    }

    if let (Some(fc), Some(shot)) = (first_change_idx, first_shot_idx) {
        // 首枪与相机跳变同帧时，只回退到紧邻的同武器基准帧。
        if header_cut_idx == shot && fc + 1 == shot
            && frames[shot].timestamp_ms - frames[fc].timestamp_ms < 250.0
        {
            header_cut_idx = fc;
        }
    }

    // 用最终计数平台的起点和最后存活靶定位结算，命中可以晚于最后一次开火。
    let final_frame = frames.iter().rfind(|f| f.weapon_counter_valid)?;
    let final_counts = (final_frame.shots_fired_total, final_frame.shots_hit_total);
    let last_different = frames.iter().rposition(|f| {
        f.weapon_counter_valid && (f.shots_fired_total, f.shots_hit_total) != final_counts
    });
    let mut tail_end_idx = frames.len();
    if let Some(i) = last_different {
        let plateau = frames[i + 1..].iter().find(|f| f.weapon_counter_valid)?;
        let last_active = frames.iter().rfind(|f| f.active_bots_count > 0);
        let anchor = last_active.map_or(plateau.timestamp_ms, |f| {
            f.timestamp_ms.max(plateau.timestamp_ms)
        });
        tail_end_idx = frames.partition_point(|f| f.timestamp_ms <= anchor + 500.0);
    }

    let mut start_idx = header_cut_idx.min(tail_end_idx.saturating_sub(2));
    let end_t = frames[tail_end_idx - 1].timestamp_ms;
    let start_t = frames[start_idx].timestamp_ms;

    // 头部裁剪不得越过首次开火/命中变化点；存在采集断档（如未确认暂停）时保留双侧开火上下文
    let had_gap = frames.iter().any(|f| f.capture_gap);

    // 官方时长优先：从尾部反推起点，避免 1000s 场景预算把整段菜单都留下。
    if let Some(target_ms) = target_duration_ms.filter(|v| *v >= 500) {
        let target = target_ms as f64;
        if end_t - start_t > target {
            let cutoff_t = end_t - target;
            let cut = frames[..tail_end_idx].partition_point(|f| f.timestamp_ms < cutoff_t);
            let mut next_start = start_idx.max(cut).min(tail_end_idx.saturating_sub(2));
            if let Some(fc) = first_change_idx {
                // 保护首次开火跳变的前一帧（计数器仍为 0 的那帧），否则切片首帧已是
                // `shots_fired_total = 1`，会让 `span_shots` 少算 1 发。
                // - 存在采集断档（`had_gap`）时必须保留双侧开火上下文；
                // - 否则仅当首枪跳变位于已裁头之后，且回推后帧窗仍覆盖整段回合（含 1.5s 容差）时才保留，
                //   避免把赛前菜单预览重新拉回局内。
                if had_gap
                    || (fc >= header_cut_idx
                        && (end_t - frames[fc].timestamp_ms) <= target + 1_500.0)
                {
                    next_start = next_start.min(fc);
                }
            }
            start_idx = next_start;
        }

        // 保首枪把左端拉回 `cutoff_t` 左侧后，多出来的时长全部堆在右端的结算等待帧上
        // （尾部停火 `<= 1.5s` 时不会触发上面的尾部裁剪）。若不放从右端收紧，切片总跨度会突破
        // `目标时长 + 1.0s`，被 `analyze_session` 的时长上界校验误判为残局。
        // 收紧下界不早于最后一次开火/命中计数变化帧，绝不切掉任何真实计数变化。
        let cur_start_t = frames[start_idx].timestamp_ms;
        let cur_end_t = frames[tail_end_idx - 1].timestamp_ms;
        if !had_gap && cur_end_t - cur_start_t > target {
            let desired_end_t = cur_start_t + target;
            let min_tail_idx = last_change_idx.map_or(start_idx + 2, |idx| idx + 1);
            let cap_idx = frames[..tail_end_idx]
                .partition_point(|f| f.timestamp_ms <= desired_end_t)
                .max(min_tail_idx)
                .min(tail_end_idx);
            if cap_idx > start_idx + 1 {
                tail_end_idx = cap_idx;
            }
        }
    }

    if start_idx == 0 && tail_end_idx == frames.len() {
        return None;
    }

    let new_start_t = frames[start_idx].timestamp_ms;
    let trim_head_ms = (new_start_t - frames[0].timestamp_ms).max(0.0).round() as u32;
    let mut out = Vec::with_capacity(tail_end_idx - start_idx);
    for f in &frames[start_idx..tail_end_idx] {
        let mut frame = *f;
        frame.timestamp_ms = (frame.timestamp_ms - new_start_t).max(0.0);
        out.push(frame);
    }
    if had_gap {
        if let Some(first) = out.first_mut() {
            first.capture_gap = true;
        }
    }
    Some((out, trim_head_ms))
}

/// 从候选静止段中挑选与官方 `Pause Count` 数量一致、且总时长最接近 `Pause Duration` 的子集。
///
/// 赛前菜单、靶场预览与结算画面同样会产生 `>= 500ms` 的静止段，使候选段数多于官方暂停数。
/// 旧实现「数量不等即放弃折叠并标记缺帧」会把「菜单静止 + 一次真实暂停」的正常局误判为
/// 损坏数据，因此这里按子集时长匹配：优先只用局内静止段（`prefer_in_round`），
/// 找不到再退回全部候选；超过容差才返回 `None` 交由调用方标记缺帧。
fn select_matching_pause_spans(
    span_ms: &[f64],
    count: usize,
    target_ms: f64,
    tolerance_ms: f64,
    in_round_span_from: usize,
    prefer_in_round: bool,
) -> Option<Vec<usize>> {
    if count == 0 || span_ms.len() < count {
        return None;
    }
    let candidates: Vec<usize> = (0..span_ms.len())
        .filter(|&i| !prefer_in_round || i >= in_round_span_from)
        .collect();
    if candidates.len() < count {
        return None;
    }

    /// 组合枚举（候选段通常 < 10 段、count <= 3），超出预算即停止，避免病态输入卡住导出线程。
    fn walk(
        from: usize,
        chosen: &mut Vec<usize>,
        (count, target_ms): (usize, f64),
        candidates: &[usize],
        span_ms: &[f64],
        best: &mut Option<(f64, Vec<usize>)>,
        budget: &mut usize,
    ) {
        if *budget == 0 {
            return;
        }
        if chosen.len() == count {
            *budget -= 1;
            let sum: f64 = chosen.iter().map(|&c| span_ms[candidates[c]]).sum();
            let err = (sum - target_ms).abs();
            // 使用 `<=` 让更靠后的（局内）组合在误差相同时胜出
            if best.as_ref().map(|(b, _)| err <= *b).unwrap_or(true) {
                *best = Some((err, chosen.clone()));
            }
            return;
        }
        let need = count - chosen.len();
        if candidates.len() < from + need {
            return;
        }
        for c in from..candidates.len() {
            chosen.push(c);
            walk(
                c + 1,
                chosen,
                (count, target_ms),
                candidates,
                span_ms,
                best,
                budget,
            );
            chosen.pop();
            if *budget == 0 {
                return;
            }
        }
    }

    let mut best: Option<(f64, Vec<usize>)> = None;
    let mut budget = 20_000usize;
    walk(
        0,
        &mut Vec::new(),
        (count, target_ms),
        &candidates,
        span_ms,
        &mut best,
        &mut budget,
    );
    let (err, chosen) = best?;
    if err > tolerance_ms {
        return None;
    }
    Some(chosen.into_iter().map(|c| candidates[c]).collect())
}

/// 仅在静止区间的数量与总时长均与官方 `Stats.csv` 暂停记录一致时折叠暂停时间并扣除暂停期鼠标事件；
/// 若数量或时长对不上，保留原始帧（暂停时间未对齐不等于真实采样断档）。
fn remove_confirmed_pauses(
    frames: &mut Vec<kovaaks_telemetry::WorldFrameSnapshot>,
    pauses: Option<(usize, f64)>,
) -> bool {
    let Some((count, seconds)) = pauses else {
        return false;
    };
    if count == 0 || !seconds.is_finite() || seconds <= 0.0 || frames.len() < 2 {
        return false;
    }
    let had_gap = frames.iter().any(|f| f.capture_gap);
    // 纯菜单静止段：既无存活靶子、又无任何开火记录、且相机仍停在世界原点。
    // 这类段（开局前菜单 / 靶场预览）时长常与真实暂停接近，一旦被折叠进「已确认暂停」，
    // 就会放过局内真正的暂停且不标记 `capture_gap`，因此直接排除在候选之外。
    let is_pure_menu_origin_span = |a: usize, b: usize| -> bool {
        frames[a].shots_fired_total == 0
            && frames[b].shots_fired_total == 0
            && frames[a].shots_hit_total == 0
            && frames[b].shots_hit_total == 0
            && frames[a].active_bots_count == 0
            && frames[b].active_bots_count == 0
            && frames[a].cam_pos.iter().all(|v| v.abs() < 0.5)
            && frames[b].cam_pos.iter().all(|v| v.abs() < 0.5)
    };
    let mut spans = Vec::new();
    let mut start = 0;
    for end in 1..=frames.len() {
        if end < frames.len() {
            let a = &frames[end - 1];
            let b = &frames[end];
            if a.cam_pos == b.cam_pos
                && a.cam_rot == b.cam_rot
                && a.cam_fov == b.cam_fov
                && a.shots_fired_total == b.shots_fired_total
                && a.shots_hit_total == b.shots_hit_total
                && a.damage_total == b.damage_total
                && a.active_bots_count == b.active_bots_count
                && a.bots == b.bots
            {
                continue;
            }
        }
        if frames[end - 1].timestamp_ms - frames[start].timestamp_ms >= 500.0
            && !is_pure_menu_origin_span(start, end - 1)
        {
            spans.push((start, end - 1));
        }
        start = end;
    }
    let span_ms: Vec<f64> = spans
        .iter()
        .map(|&(a, b)| frames[b].timestamp_ms - frames[a].timestamp_ms)
        .collect();
    // 局内起始段索引：首个开火/命中计数变化点之前的静止段视为赛前菜单预览
    let in_round_span_from = frames
        .windows(2)
        .position(|w| {
            w[0].shots_fired_total != w[1].shots_fired_total
                || w[0].shots_hit_total != w[1].shots_hit_total
        })
        .map(|fc| {
            spans
                .iter()
                .position(|&(a, _)| a >= fc)
                .unwrap_or(spans.len())
        })
        .unwrap_or(0);
    let target_ms = seconds * 1000.0;
    let tolerance_ms = 100.0 * count as f64;
    let selected = if spans.len() == count {
        Some((0..spans.len()).collect::<Vec<_>>())
    } else {
        select_matching_pause_spans(&span_ms, count, target_ms, tolerance_ms, in_round_span_from, true)
            .or_else(|| {
                select_matching_pause_spans(&span_ms, count, target_ms, tolerance_ms, 0, false)
            })
    };
    let Some(selected) = selected else {
        return false;
    };
    let elapsed: f64 = selected.iter().map(|&i| span_ms[i]).sum();
    if (elapsed - target_ms).abs() > tolerance_ms {
        return false;
    }
    let spans: Vec<(usize, usize)> = selected.into_iter().map(|i| spans[i]).collect();
    let mut next = spans.into_iter().peekable();
    let mut skipped_ms = 0.0;
    let mut skipped_events = 0_u64;
    let mut keep = 0;
    for i in 0..frames.len() {
        if let Some(&(a, b)) = next.peek() {
            if i == a {
                let duration = frames[b].timestamp_ms - frames[a].timestamp_ms;
                let events = frames[b]
                    .raw_input_events
                    .saturating_sub(frames[a].raw_input_events);
                let mut first = frames[a];
                first.timestamp_ms -= skipped_ms;
                first.raw_input_events = first.raw_input_events.saturating_sub(skipped_events);
                frames[keep] = first;
                keep += 1;
                skipped_ms += duration;
                skipped_events += events;
                continue;
            }
            if i > a && i <= b {
                if i == b {
                    next.next();
                }
                continue;
            }
        }
        let mut frame = frames[i];
        frame.timestamp_ms -= skipped_ms;
        frame.raw_input_events = frame.raw_input_events.saturating_sub(skipped_events);
        frames[keep] = frame;
        keep += 1;
    }
    frames.truncate(keep);
    if let Some(first) = frames.first_mut() {
        first.capture_gap |= had_gap;
    }
    true
}

/// 保留名义回合时间窗，并保护其之外观测到的首次/末次开火或命中计数变化不被截断。
///
/// 注意：尾部长度的锚点是**首次开火**（而非缓冲区首帧）。缓冲区首帧可能是赛前菜单/靶场预览，
/// 以它为锚点会把「首帧 + duration」当成回合终点，从而误砍局末仍在跟枪但未开火的帧。
fn prepare_round_frames(
    frames: &mut Vec<kovaaks_telemetry::WorldFrameSnapshot>,
    duration_sec: f64,
) {
    let Some(first) = frames.first() else { return };
    let start = first.timestamp_ms;
    let incomplete = frames.iter().any(|f| f.capture_gap);
    if duration_sec > 0.0 {
        let mut first_change_idx = None;
        let mut last_change_idx = None;
        for (a, b) in valid_counter_pairs(frames) {
            if frames[a].shots_fired_total != frames[b].shots_fired_total
                || frames[a].shots_hit_total != frames[b].shots_hit_total
            {
                if first_change_idx.is_none() {
                    // 仅当基线帧紧邻首枪（<250ms）时才保护基线帧，避免中间隔了数秒无效菜单帧时
                    // 把 0s 菜单基线锁死成回合起点导致超时长。
                    let anchor = if frames[b].timestamp_ms - frames[a].timestamp_ms < 250.0 {
                        a
                    } else {
                        b
                    };
                    first_change_idx = Some(anchor);
                }
                last_change_idx = Some(b);
            }
        }
        let first_change_t = first_change_idx.map(|i| frames[i].timestamp_ms).unwrap_or(start);
        if let Some(last_change) = last_change_idx {
            let end = (first_change_t + duration_sec * 1000.0 + 250.0)
                .max(frames[last_change].timestamp_ms + 250.0);
            frames.truncate(frames.partition_point(|f| f.timestamp_ms <= end));
        }
        if let Some(last) = frames.last() {
            let cutoff = last.timestamp_ms - duration_sec * 1000.0 - 250.0;
            let mut drain = frames.partition_point(|f| f.timestamp_ms < cutoff);
            if let Some(first_change) = first_change_idx {
                drain = drain.min(first_change);
            }
            frames.drain(..drain);
        }
    }
    if let Some(first) = frames.first_mut() {
        first.capture_gap |= incomplete;
    }
    if let Some(t0) = frames.first().map(|f| f.timestamp_ms) {
        for f in frames {
            f.timestamp_ms -= t0;
        }
    }
}

/// 待确认期间先把高水位写入环形缓冲，保留原始低读数，确认重置后再还原新回合。
/// 这样恢复抖动只需丢弃短段记录，即使上一局已溢写到磁盘也无需重读整局。
#[derive(Default)]
struct FrameCounters {
    guard: CounterDropGuard,
    actor: Option<u64>,
    trusted: (u32, u32, f32),
    pending_samples: Vec<(f64, (u32, u32, f32))>,
}

impl FrameCounters {
    fn observe(&mut self, f: &mut kovaaks_telemetry::WorldFrameSnapshot) -> CounterDropOutcome {
        if (f.weapon_actor_id != 0 || f.weapon_counter_valid)
            && self.actor != Some(f.weapon_actor_id)
        {
            self.guard.clear();
            self.pending_samples.clear();
            self.actor = Some(f.weapon_actor_id);
            self.trusted = (0, 0, 0.0);
            if f.weapon_counter_valid {
                self.trusted = (f.shots_fired_total, f.shots_hit_total, f.damage_total);
                return CounterDropOutcome::Idle;
            }
        }
        if !f.weapon_counter_valid {
            (f.shots_fired_total, f.shots_hit_total, f.damage_total) = self.trusted;
            return CounterDropOutcome::Idle;
        }
        let measured = (f.shots_fired_total, f.shots_hit_total, f.damage_total);
        let outcome = self.guard.observe_counts(
            f.timestamp_ms,
            (measured.0, measured.1),
            (self.trusted.0, self.trusted.1),
        );
        match outcome {
            CounterDropOutcome::Pending => {
                self.pending_samples.push((f.timestamp_ms, measured));
                (f.shots_fired_total, f.shots_hit_total, f.damage_total) = self.trusted;
                f.weapon_counter_valid = false;
            }
            CounterDropOutcome::Recovered { .. } => {
                self.pending_samples.clear();
                self.trusted = measured;
            }
            _ => self.trusted = measured,
        }
        outcome
    }

    fn restore_confirmed(&mut self, frames: &mut [kovaaks_telemetry::WorldFrameSnapshot]) {
        let mut samples = self.pending_samples.drain(..).peekable();
        let mut held = None;
        for f in frames {
            while samples.peek().is_some_and(|(t, _)| *t <= f.timestamp_ms) {
                let (t, counts) = samples.next().unwrap();
                held = Some(counts);
                f.weapon_counter_valid = t == f.timestamp_ms;
            }
            if let Some(counts) = held {
                (f.shots_fired_total, f.shots_hit_total, f.damage_total) = counts;
            }
        }
    }
}

fn keep_round_frame(
    f: &kovaaks_telemetry::WorldFrameSnapshot,
    started: bool,
    changed: bool,
    last_progress_ms: &mut f64,
) -> bool {
    if f.active_bots_count > 0 {
        *last_progress_ms = f.timestamp_ms;
        return true;
    }
    if !started
        || f.weapon_actor_id == 0
        || !f.cam_fov.is_finite()
        || f.cam_fov <= 0.0
        || !f.cam_pos.iter().chain(&f.cam_rot).all(|v| v.is_finite())
    {
        return false;
    }
    if changed {
        *last_progress_ms = f.timestamp_ms;
    }
    f.timestamp_ms - *last_progress_ms <= 10_000.0
}

/// 返回选中的帧窗并保留其开局灵敏度，实时帧窗落选时原样交还缓冲。
fn take_round_for_perf(
    queue: &mut VecDeque<CompletedRoundFrames>,
    live: CompletedRoundFrames,
    perf: &OfficialPerfSummary,
    now: u64,
) -> (
    Option<CompletedRoundFrames>,
    Vec<kovaaks_telemetry::WorldFrameSnapshot>,
    bool,
) {
    let fired = perf.official_shots_fired;
    let hit = perf.official_shots_hit;
    let end = perf_end_epoch_ms(perf);
    let live_idx = queue.len();
    // 尚未开始的下一局既不能参加本次配对，也不能被当作上一局的续段合并。
    let has_live = !live.frames.is_empty() && !live.starts_after_perf(end);
    let spare = if has_live {
        queue.push_back(live);
        Vec::new()
    } else {
        live.frames
    };
    let Some(best) = select_round_index_for_perf(queue.make_contiguous(), (fired, hit), end, now)
    else {
        return (None, spare, false);
    };
    if has_live {
        let live = &queue[live_idx];
        let best_rank = queue[best].pairing_rank(fired, Some(hit), end, now);
        let live_rank = live.pairing_rank(fired, Some(hit), end, now);
        let join = queue
            .iter()
            .take(live_idx)
            .enumerate()
            .filter_map(|(i, c)| {
                let diff = c.continuation_error(live, fired, hit)?;
                let rank = (live_rank.0, 2 * diff, live_rank.2, live_rank.3);
                (rank < best_rank).then_some((rank, std::cmp::Reverse(c.window_end_epoch_ms), i))
            })
            .min();
        if let Some((_, _, i)) = join {
            let live = queue.pop_back().unwrap();
            let mut first = queue.remove(i).unwrap();
            first.queued_ticks = live.queued_ticks;
            first.window_end_epoch_ms = live.window_end_epoch_ms;
            first.last_fired = live.last_fired;
            first.last_hit = live.last_hit;
            first.counter_fired_span = first.last_fired - first.first_fired;
            first.counter_hit_span = first.last_hit - first.first_hit;
            first.frames.extend(live.frames);
            return (Some(first), Vec::new(), true);
        }
        if best == live_idx {
            return (queue.pop_back(), Vec::new(), true);
        }
        let unused = queue.pop_back().unwrap().frames;
        return (queue.remove(best), unused, false);
    }
    (queue.remove(best), spare, false)
}

fn defer_perf(guard: &CounterDropGuard, elapsed_ms: f64) -> bool {
    guard.is_pending() && elapsed_ms < 60.0
}

struct RoundExport {
    dir: PathBuf,
    frames: Vec<kovaaks_telemetry::WorldFrameSnapshot>,
    summary: OfficialPerfSummary,
    round_id: String,
    sensitivity: Option<SensitivityMeta>,
    game_dir: Option<PathBuf>,
    start_cm: Option<f32>,
}

fn export_rounds(
    rx: std::sync::mpsc::Receiver<RoundExport>,
    state: Arc<Mutex<AppSharedState>>,
) {
    for mut job in rx {
        let folded = remove_confirmed_pauses(&mut job.frames, job.summary.pauses);
        job.summary.pause_time_removed = folded;
        // Failed pause alignment must preserve the wall-clock capture for review.
        let duration_sec = job.summary.duration_sec + if folded {
            0.0
        } else {
            job.summary.pauses
                .filter(|(n, seconds)| *n > 0 && seconds.is_finite() && *seconds > 0.0)
                .map_or(0.0, |(_, seconds)| seconds)
        };
        prepare_round_frames(&mut job.frames, duration_sec);
        let span = span_shots(&job.frames);
        if span.abs_diff(job.summary.official_shots_fired) > 1 {
            append_reconcile_log(
                &job.dir,
                &format!(
                    "对账偏差告警：遥测 span={} vs 官方 {}（{}）",
                    span, job.summary.official_shots_fired, job.summary.scenario_name
                ),
            );
        }
        let base_dpi = job
            .sensitivity
            .as_ref()
            .map(|s| s.dpi)
            .filter(|&d| (100..=32000).contains(&d))
            .unwrap_or(800);
        let cur_fov = state
            .lock()
            .ok()
            .map(|st| st.fov_deg)
            .filter(|f| f.is_finite() && (60.0..=140.0).contains(f));
        let end_ini = probe_live_ini_cm360_with_fov(job.game_dir.as_deref(), base_dpi, cur_fov);
        let result = save_session_report_json(
            &job.dir,
            &job.frames,
            Some(&job.summary),
            RoundSensitivity {
                sensitivity_meta: job.sensitivity.as_ref(),
                end_ini,
                challenge_start_cm360: job.start_cm,
            },
            Some(&job.round_id),
            true,
        );
        match result {
            Ok((path, replay_error)) => {
                let warning = replay_error.map(|err| format!("主报告已保存，回放写入失败：{err}"));
                let relative = path.strip_prefix(&job.dir).unwrap_or(&path);
                append_reconcile_log(
                    &job.dir,
                    &format!("{}：{}", warning.as_deref().unwrap_or("导出完成"), relative.display()),
                );
                if let Ok(mut st) = state.lock() {
                    st.latest_exported_session = Some(path);
                    st.export_error = warning;
                    if matches!(st.status, CollectorStatus::Exporting) {
                        st.status = CollectorStatus::IdleInMenu;
                    }
                }
            }
            Err(err) => {
                append_reconcile_log(&job.dir, &format!("导出失败：{err}"));
                if let Ok(mut st) = state.lock() {
                    st.export_error = Some(err.to_string());
                    if matches!(st.status, CollectorStatus::Exporting) {
                        st.status = CollectorStatus::IdleInMenu;
                    }
                }
            }
        }
    }
}

/// 同一局的设置快照与首尾读数，避免在不同导出入口混用。
#[derive(Default)]
struct RoundSensitivity<'a> {
    sensitivity_meta: Option<&'a SensitivityMeta>,
    end_ini: Option<(f32, f32, String)>,
    challenge_start_cm360: Option<f32>,
}

fn resolve_archive_and_replay_timestamps(
    perf_ts: Option<&str>,
    report_ts: &str,
    duration_sec: f64,
    now_ms: u64,
) -> (u64, i64) {
    let perf_start_ms = perf_ts.and_then(parse_iso8601_epoch_ms);
    let archive_epoch_sec = perf_start_ms.unwrap_or(now_ms) / 1000;
    // 报告和 .perf 都记录开局时间，只有用结束墙钟兜底时才需减去局长。
    let replay_start_utc_ms = parse_iso8601_epoch_ms(report_ts)
        .or(perf_start_ms)
        .map(|v| v as i64)
        .unwrap_or_else(|| {
            let dur_ms = if duration_sec.is_finite() && duration_sec > 0.0 {
                (duration_sec * 1000.0).round() as i64
            } else {
                0
            };
            (now_ms as i64).saturating_sub(dur_ms).max(0)
        });
    (archive_epoch_sec, replay_start_utc_ms)
}

/// 主报告写入失败才返回 Err；回放失败单独告警，不丢弃已经生成的分析。
fn save_session_report_json(
    sessions_dir: &Path,
    frames: &[kovaaks_telemetry::types::WorldFrameSnapshot],
    perf: Option<&OfficialPerfSummary>,
    sensitivity: RoundSensitivity<'_>,
    round_id: Option<&str>,
    record_replay: bool,
) -> io::Result<(PathBuf, Option<io::Error>)> {
    let RoundSensitivity {
        sensitivity_meta,
        end_ini,
        challenge_start_cm360,
    } = sensitivity;
    let t0 = Instant::now();
    // 任务包 J：先把菜单预览/结算尾帧裁掉，再做分析与回放导出。
    // `Stats.csv` 的实际回合时长已在 watcher 层写回 `perf.duration_sec`，
    // 这里把它作为目标时长；若视频帧窗更短则保留帧窗长度，由侧车记录差异。
    let target_ms = perf
        .map(|p| (p.duration_sec.max(0.0) * 1000.0).round() as u32)
        .filter(|v| *v >= 500);
    let trimmed = if perf.is_some_and(OfficialPerfSummary::has_pause) {
        None
    } else {
        trim_frames_to_actual_round_with_head_ms(frames, target_ms)
    };
    let trim_head_ms = trimmed.as_ref().map_or(0, |(_, h)| *h);
    let trimmed_frames = trimmed.map(|(v, _)| v);
    let effective_frames = trimmed_frames.as_deref().unwrap_or(frames);
    if let Some(t) = trimmed_frames.as_ref() {
        if let (Some(first), Some(last)) = (t.first(), t.last()) {
            eprintln!(
                "[Trim] round window 0..{:.1}s ({} frames, first shots={}, last shots={})",
                (last.timestamp_ms - first.timestamp_ms) / 1000.0,
                t.len(),
                first.shots_fired_total,
                last.shots_fired_total
            );
        }
    }
    let mut report = analyze_session(effective_frames, perf);
    report.session_meta.integrity_check.duration_unverified = perf.is_some_and(|p| {
        p.duration_sec.max(p.scenario_budget_sec) > 300.0
            && !is_usable_csv_duration(p.csv_wall_duration_sec)
            && !is_usable_csv_duration(p.csv_fight_time_sec)
    });
    // 仅注入纯客观灵敏度硬件元数据（DPI / 灵敏度 / cm/360° / 实测回归 R²），绝不写入任何主观评分
    let base_dpi = sensitivity_meta
        .map(|s| s.dpi)
        .filter(|&d| (100..=32000).contains(&d))
        .unwrap_or(800);
    let mut final_sens: Option<SensitivityMeta> = match (sensitivity_meta, &end_ini) {
        (Some(base), Some((end_cm, end_h, end_scale))) if base.source != "manual_settings" => {
            // 自动读取模式：每次结算前重新只读抓取最新 weaponsettings.ini，
            // 确保用户在灵敏度实验室切换梯度后无需重启即可准确归桶。
            let mut m = base.clone();
            m.horizontal_sens = (*end_h * 10000.0).round() / 10000.0;
            m.sens_scale = end_scale.clone();
            m.cm_per_360 = *end_cm;
            m.source = "auto_weaponsettings_ini".to_string();
            Some(m)
        }
        (Some(base), _) => Some(base.clone()),
        (None, Some((end_cm, end_h, end_scale))) => Some(SensitivityMeta {
            dpi: base_dpi,
            horizontal_sens: (*end_h * 10000.0).round() / 10000.0,
            sens_scale: end_scale.clone(),
            cm_per_360: *end_cm,
            source: "auto_weaponsettings_ini".to_string(),
            ..Default::default()
        }),
        (None, None) => None,
    };

    // 开局与终局 weaponsettings.ini 交叉校验：偏差 > 0.05 cm 标记 mid_run_changed
    let mid_run_changed = match (challenge_start_cm360, end_ini.as_ref().map(|x| x.0)) {
        (Some(s_cm), Some(e_cm)) => (s_cm - e_cm).abs() > 0.05,
        _ => false,
    };

    // 实测 Yaw 增益线性回归：结合 1000Hz RawInput ΔX 与 500Hz 视角 ΔYaw 反推真实物理 cm/360° 与 R²
    let empirical = (!report.session_meta.integrity_check.pause_detected)
        .then(|| estimate_empirical_yaw_from_frames(effective_frames, base_dpi)).flatten();
    if final_sens.is_none() {
        if let Some(emp) = empirical {
            final_sens = Some(SensitivityMeta {
                dpi: base_dpi,
                horizontal_sens: 0.0,
                sens_scale: "cm360".to_string(),
                cm_per_360: ((emp.effective_cm_per_360 * 100.0).round() / 100.0) as f32,
                source: "empirical_yaw_regression".to_string(),
                ..Default::default()
            });
        }
    }
    let pitch = (!report.session_meta.integrity_check.pause_detected)
        .then(|| kovaaks_telemetry::collector::sensitivity::estimate_empirical_pitch_from_frames(
            effective_frames,
            base_dpi,
        )).flatten();
    let angle = report.session_meta.sensitivity.take();
    if final_sens.is_none() && (angle.is_some() || pitch.is_some()) {
        final_sens = Some(SensitivityMeta {
            dpi: base_dpi,
            ..Default::default()
        });
    }
    if let Some(ref mut m) = final_sens {
        if let Some(a) = angle {
            m.empirical_sensor_angle_deg = a.empirical_sensor_angle_deg;
            m.sensor_angle_sample_count = a.sensor_angle_sample_count;
            m.sensor_angle_east_median_deg = a.sensor_angle_east_median_deg;
            m.sensor_angle_west_median_deg = a.sensor_angle_west_median_deg;
            m.wrist_arc_suspected = a.wrist_arc_suspected;
        }
        if let Some(p) = pitch {
            m.empirical_pitch_cm_per_360 = p.effective_cm_per_360 as f32;
            m.empirical_pitch_r2 = p.r_squared as f32;
        }
        m.mid_run_changed = mid_run_changed;
        if let Some(emp) = empirical {
            m.empirical_cm_per_360 = ((emp.effective_cm_per_360 * 100.0).round() / 100.0) as f32;
            m.empirical_yaw_r2 = ((emp.r_squared * 10000.0).round() / 10000.0) as f32;
            m.accel_suspected = emp.accel_suspected;
        }
    }
    if let Some(sens) = final_sens {
        report.session_meta.sensitivity = Some(sens);
    }

    let (archive_epoch_sec, replay_start_utc_ms) = resolve_archive_and_replay_timestamps(
        perf.map(|p| p.timestamp_utc.as_str()),
        &report.session_meta.timestamp_utc,
        report.session_meta.duration_sec,
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64,
    );
    // 按本机系统时区自然日归档到 `sessions/YYYY-MM-DD/`
    let date_folder = kovaaks_telemetry::gui::data::format_epoch_ms_date_local(
        archive_epoch_sec.saturating_mul(1000),
    );
    let dir = sessions_dir.join(date_folder);
    fs::create_dir_all(&dir)?;

    let mut temp = kovaaks_telemetry::temp_util::AtomicTempFile::new_in(&dir)?;
    let tag = match round_id {
        Some(id) => format!("{:x}", Sha256::digest(id.as_bytes()))[..20].to_owned(),
        None => temp
            .path()
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "session".to_string()),
    };
    let scen = sanitize_filename(&report.session_meta.scenario_name);
    let file_stem = format!("{scen}_{tag}_{archive_epoch_sec}");
    let out_path = dir.join(format!("{}.json", file_stem));
    if round_id.is_some() && out_path.exists() {
        return Ok((out_path, None));
    }
    let replay_name = format!("{}.replay.json", file_stem);

    // 任务包 G：回放侧车与主报告同目录、同 stem；主报告只存相对文件名，保持 <50 KB 与
    // `schema_version = "1.0.0"` 兼容（旧消费端忽略未知字段）。
    let replay_payload: Option<(String, usize)> = if record_replay && !effective_frames.is_empty() {
        build_replay_json_for_report_with_trim(
            effective_frames,
            &report,
            replay_start_utc_ms,
            trim_head_ms,
        )
    } else {
        None
    };

    let mut replay_size_kb = 0.0;
    let mut replay_error = None;
    if let Some((replay_json, replay_bytes)) = replay_payload {
        let replay_path = dir.join(&replay_name);
        let write_replay = (|| -> io::Result<()> {
            let mut rtmp = kovaaks_telemetry::temp_util::AtomicTempFile::new_in(&dir)?;
            rtmp.file_mut().write_all(replay_json.as_bytes())?;
            rtmp.file_mut().flush()?;
            // 同名文件可能是其他内容；不能在写入失败时把它记为本局回放。
            rtmp.persist_noclobber(&replay_path)
        })();
        match write_replay {
            Ok(()) => {
                report.replay_file = Some(replay_name);
                replay_size_kb = replay_bytes as f64 / 1024.0;
            }
            Err(err) => replay_error = Some(err),
        }
    }

    {
        let mut writer = io::BufWriter::new(temp.file_mut());
        crate::exporter::ai_coach_schema::sanitize_report_non_finite(&mut report);
        serde_json::to_writer(&mut writer, &report)?;
        writer.flush()?;
    }
    let len = temp.file().metadata()?.len();
    match temp.persist_noclobber(&out_path) {
        Ok(()) => {}
        Err(e) if round_id.is_some() && e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }

    println!(
        "[Exporter] Saved {} ({:.1} KB, replay {:.1} KB) in {:.2} ms",
        out_path.display(),
        len as f64 / 1024.0,
        replay_size_kb,
        t0.elapsed().as_secs_f64() * 1000.0
    );
    Ok((out_path, replay_error))
}

/// 读取当前生效的会话保存目录（随软件设置页更改动态生效，避免重启采集线程）
fn resolve_active_sessions_dir(
    shared_state: &Arc<Mutex<AppSharedState>>,
    data_root: &Path,
) -> PathBuf {
    if let Ok(st) = shared_state.lock() {
        if !st.active_sessions_dir.as_os_str().is_empty() {
            return st.active_sessions_dir.clone();
        }
    }
    data_root.join("output").join("sessions")
}

/// 采集和退出日志跟随当前保存目录。采样线程不为日志等待界面释放锁。
fn reconcile_log(state: &Mutex<AppSharedState>, msg: &str) {
    if let Some(dir) = state.try_lock().ok().map(|st| st.active_sessions_dir.clone()) {
        append_reconcile_log(&dir, msg);
    }
}

/// 导出任务使用入队时的目录快照，避免切换目录后把上一局日志写入新目录。
/// windows_subsystem 下 println 输出不可见，关键边界事件落盘便于实机快速重开复盘。
/// 仅在状态跳变时写入（计数器重置、Bot 断流/恢复、perf 到达、帧窗决策、偏差告警），
/// 不做每帧写入，避免影响 500Hz 采样循环。
fn append_reconcile_log(sessions_dir: &Path, msg: &str) {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let Some(dir) = sessions_dir.parent() else { return };
    let _ = fs::create_dir_all(dir);
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("telemetry_reconcile.log"))
    {
        use std::io::Write;
        let _ = writeln!(f, "[{}] {}", format_epoch_ms_iso8601(now_ms), msg);
    }
}

fn spawn_collector_daemon(shared_state: Arc<Mutex<AppSharedState>>, data_root: PathBuf) -> Collector {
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

fn run_500hz_timer_benchmark() {
    println!("=== Milestone 2: 500Hz High-Resolution Timer & 1000Hz RawInput Benchmark (1.0s) ===");
    let raw_acc = Arc::new(RawInputAccumulator::default());
    let _raw_handle = spawn_raw_input_thread(raw_acc.clone());
    thread::sleep(Duration::from_millis(30));
    println!(
        "[OK] 1000Hz WM_INPUT RawInput thread active (running={})",
        raw_acc.running.load(Ordering::Acquire)
    );

    let clock = QpcClock::new();
    // SAFETY: Null requests default security and no name. The benchmark skips a null timer and closes a valid one below.
    let timer = unsafe {
        CreateWaitableTimerExW(
            null(),
            null(),
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS,
        )
    };

    let target_frames = 500usize;
    let start_ticks = clock.now_ticks();
    let mut prev_ms = 0.0f64;
    let mut sum_jitter = 0.0f64;
    let mut max_jitter = 0.0f64;

    for idx in 0..target_frames {
        let now_ms = clock.ticks_to_ms(clock.now_ticks() - start_ticks);
        if idx > 0 {
            let dt = now_ms - prev_ms;
            let jitter = (dt - 2.0).abs();
            sum_jitter += jitter;
            if jitter > max_jitter {
                max_jitter = jitter;
            }
        }
        prev_ms = now_ms;
        let _ = raw_acc.consume_frame_delta();

        let next_target_ms = ((idx + 1) as f64) * 2.0;
        loop {
            let cur_ms = clock.ticks_to_ms(clock.now_ticks() - start_ticks);
            let rem_ms = next_target_ms - cur_ms;
            if rem_ms <= 0.0 {
                break;
            }
            if rem_ms > 0.45 && timer != 0 {
                let wait_100ns = -(((rem_ms - 0.30) * 10_000.0) as i64);
                if wait_100ns < 0 {
                    // SAFETY: The local timer stays open. Win32 reads the aligned i64 synchronously with no callback
                    // SAFETY: and the bounded wait returns control to the clock check even on failure.
                    unsafe {
                        SetWaitableTimer(timer, &wait_100ns, 0, None, null(), 0);
                        WaitForSingleObject(timer, 2);
                    }
                }
            } else {
                std::hint::spin_loop();
            }
        }
    }

    if timer != 0 {
        // SAFETY: Only this thread uses the valid timer and all waits have returned before this single close.
        unsafe { CloseHandle(timer) };
    }
    let total_ms = clock.ticks_to_ms(clock.now_ticks() - start_ticks);
    let avg_jitter = sum_jitter / ((target_frames - 1) as f64);
    println!(
        "[OK] 500 Frames completed in {:.2} ms (Target: 1000.00 ms)\n  Avg Interval Jitter = {:.4} ms (< 0.3000 ms required)\n  Max Interval Jitter = {:.4} ms\n  RawInput Events Captured = {}",
        total_ms,
        avg_jitter,
        max_jitter,
        raw_acc.total_events.load(Ordering::Relaxed)
    );
}

/// Capture a live or synthetic session and export to `output/sessions/` to verify Milestone 4 end-to-end.
fn run_live_capture_and_export_test(data_root: &Path, seconds: f64) {
    println!(
        "=== Capturing {:.1}s Live 500Hz Session from KovaaK's and Exporting JSON ===",
        seconds
    );
    let proc = ProcessHandle::attach().expect("KovaaK's must be running");
    let globals = scan_ue4_globals(&proc).expect("AOB scan failed");
    let mut reflector = Ue4Reflector::new(globals);
    let cache_path = data_root.join("offsets_cache.json");
    let (reg, _, _) = load_or_rebuild_offset_registry(&proc, &mut reflector, &cache_path, false)
        .expect("Failed to load or build OffsetRegistry");

    let mut sampler = MemorySampler::new(globals, reg);
    let raw_acc = Arc::new(RawInputAccumulator::default());
    let _raw_thread = spawn_raw_input_thread(raw_acc.clone());

    let stats = sampler.record_500hz_window(&proc, &mut reflector, &raw_acc, seconds);
    let frames = sampler.ring_buffer.drain_to_vec();
    let last_shots = frames.last().map(|f| f.shots_fired_total).unwrap_or(0);
    let last_hits = frames.last().map(|f| f.shots_hit_total).unwrap_or(0);

    let perf = OfficialPerfSummary {
        perf_file_matched: true,
        scenario_name: "1wall 6targets small (Live Capture)".to_string(),
        scenario_hash: "live_telemetry_verify".to_string(),
        timestamp_utc: "2026-11-22T07:42:00Z".to_string(),
        duration_sec: seconds,
        official_shots_fired: last_shots,
        official_shots_hit: last_hits,
        official_kills: last_hits,
        official_score: last_hits as f32 * 10.0,
        ..Default::default()
    };

    let live_sessions_dir = data_root.join("output").join("sessions");
    let live_fov = {
        let s = load_app_settings(data_root);
        (s.fov_deg.is_finite() && (60.0..=140.0).contains(&s.fov_deg)).then_some(s.fov_deg)
    };
    match save_session_report_json(
        &live_sessions_dir,
        &frames,
        Some(&perf),
        RoundSensitivity {
            end_ini: probe_live_ini_cm360_with_fov(None, 800, live_fov),
            ..Default::default()
        },
        None,
        false,
    ) {
        Ok((path, _)) => {
            println!(
                "[OK] Live session exported to: {}\n  Frames: {}, Avg Tick Read: {:.2} μs, Avg Jitter: {:.4} ms",
                path.display(),
                stats.frames_captured,
                stats.avg_tick_read_us,
                stats.avg_interval_jitter_ms
            );
        }
        Err(err) => eprintln!("Export failed: {err}"),
    }
}

/// 纯逻辑：仅在 KovaaK's 由「未运行」跃迁为「运行中」时触发自动唤醒显示，避免用户手动关窗后每 3 秒反复弹出。
fn kovaaks_watcher_should_show(prev_running: bool, cur_running: bool) -> bool {
    !prev_running && cur_running
}

/// 监听窗口创建与二次启动/托盘唤醒事件：
/// 1. 首次找到窗口后自动设置原生深色标题栏，并根据 `start_minimized` / `activate_on_start` 决定显示方式；
/// 2. 通过 `SHOW_WINDOW_EVENT_NAME` 阻塞等待用户二次双击或托盘点击唤醒信号，收到后立刻恢复到前台。
fn spawn_window_show_enforcer(
    activate_on_start: bool,
    start_minimized: bool,
    monitor: Arc<MonitorControl>,
) {
    thread::Builder::new()
        .name("kovaaks-window-show".to_string())
        .spawn(move || {
            let ev_name: Vec<u16> = SHOW_WINDOW_EVENT_NAME.encode_utf16().collect();
            // SAFETY: Null selects default security. The NUL-terminated UTF-16 name lives through creation.
            // SAFETY: Only a nonzero handle is waited on and closed after the loop.
            let show_ev = unsafe { CreateEventW(null(), 0, 0, ev_name.as_ptr()) };
            let title: Vec<u16> = MAIN_WINDOW_TITLE.encode_utf16().collect();

            for _ in 0..35 {
                thread::sleep(Duration::from_millis(100));
                // SAFETY: Null class matches any class. The NUL-terminated UTF-16 title lives through lookup. The HWND is borrowed.
                let hwnd = unsafe { FindWindowW(null(), title.as_ptr()) };
                if hwnd != 0 {
                    enable_dark_title_bar(hwnd);
                    // SAFETY: The nonzero HWND is borrowed across threads. These calls pass no Rust pointers and may race window teardown.
                    unsafe {
                        if start_minimized {
                            ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
                        } else if !activate_on_start {
                            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        } else {
                            ShowWindow(hwnd, SW_SHOWNORMAL);
                            SetForegroundWindow(hwnd);
                        }
                    }
                    break;
                }
            }

            if show_ev != 0 {
                loop {
                    // SAFETY: Only this worker owns this handle. It closes it after waiting ends, including on wait failure.
                    let wait = unsafe { WaitForSingleObject(show_ev, INFINITE_WAIT) };
                    if wait != 0 {
                        break;
                    }
                    if monitor.shutdown.requested() {
                        break;
                    }
                    if monitor.show_window_request.load(Ordering::Acquire) == 0 {
                        monitor
                            .show_window_request
                            .store(SHOW_REQ_FOREGROUND, Ordering::Release);
                    }
                    // SAFETY: Null class matches any class. The NUL-terminated UTF-16 title lives through lookup. The HWND is borrowed.
                    let hwnd = unsafe { FindWindowW(null(), title.as_ptr()) };
                    if hwnd != 0 {
                        enable_dark_title_bar(hwnd);
                        // SAFETY: The nonzero HWND is borrowed across threads. These calls pass no Rust pointers and may race window teardown.
                        unsafe {
                            ShowWindow(hwnd, SW_RESTORE);
                            ShowWindow(hwnd, SW_SHOWNORMAL);
                            SetForegroundWindow(hwnd);
                        }
                    }
                }
                // SAFETY: The worker has left the wait loop and can release its event handle once.
                unsafe {
                    CloseHandle(show_ev);
                }
            }
        })
        .ok();
}

/// 启动前零 GPU 占用待机循环（`--monitor` 模式）：
/// 在创建 OpenGL / `eframe` 窗口之前仅监听 `SHOW_WINDOW_EVENT` 与 KovaaK's 进程出现，
/// 返回 `true` 表示用户主动点击托盘/双击唤醒（需前台激活），`false` 表示检测到 KovaaK's 启动（不抢焦点显示）。
fn wait_in_monitor_standby(monitor: &MonitorControl) -> bool {
    let ev_name: Vec<u16> = SHOW_WINDOW_EVENT_NAME.encode_utf16().collect();
    // SAFETY: Null selects default security. The NUL-terminated UTF-16 name lives through creation.
    // SAFETY: Only a nonzero handle is waited on and closed after the loop.
    let show_ev = unsafe { CreateEventW(null(), 0, 0, ev_name.as_ptr()) };
    let mut last_probe = Instant::now() - Duration::from_secs(3);
    let mut activate_on_start = false;

    loop {
        if monitor.shutdown.requested() {
            break;
        }
        let req = monitor.show_window_request.swap(0, Ordering::AcqRel);
        if req == SHOW_REQ_FOREGROUND {
            activate_on_start = true;
            break;
        }
        if show_ev != 0 {
            // SAFETY: The local handle stays open throughout the timed wait. Only a signaled result triggers activation.
            let wait = unsafe { WaitForSingleObject(show_ev, 200) };
            if wait == 0 {
                if monitor.shutdown.requested() {
                    break;
                }
                activate_on_start = true;
                break;
            }
        } else {
            thread::sleep(Duration::from_millis(200));
        }
        if last_probe.elapsed() >= Duration::from_secs(3) {
            last_probe = Instant::now();
            if ProcessHandle::is_kovaaks_running() {
                activate_on_start = false;
                break;
            }
        }
    }

    if show_ev != 0 {
        // SAFETY: All loop exits converge here with no pending wait. Close the local event handle once.
        unsafe {
            CloseHandle(show_ev);
        }
    }
    activate_on_start
}

/// 后台 KovaaK's 进程监控线程（每 3 秒轻量枚举进程快照，零读取游戏内存）：
/// 当开启「跟随 KovaaK's 自动启动」且游戏从「未运行」变为「运行中」时，通知隐藏在托盘的主窗口无焦点显现。
fn spawn_kovaaks_process_watcher(monitor: Arc<MonitorControl>) {
    thread::Builder::new()
        .name("kovaaks-proc-watch".to_string())
        .spawn(move || {
            let mut prev_running = ProcessHandle::is_kovaaks_running();
            let title: Vec<u16> = MAIN_WINDOW_TITLE.encode_utf16().collect();
            loop {
                thread::sleep(Duration::from_secs(3));
                if monitor.shutdown.requested() {
                    break;
                }
                let cur_running = ProcessHandle::is_kovaaks_running();
                if monitor.follow_kovaaks_enabled.load(Ordering::Acquire)
                    && kovaaks_watcher_should_show(prev_running, cur_running)
                {
                    monitor
                        .show_window_request
                        .store(SHOW_REQ_NO_ACTIVATE, Ordering::Release);
                    // SAFETY: Null class matches any class. The NUL-terminated UTF-16 title lives through lookup. The HWND is borrowed.
                    let hwnd = unsafe { FindWindowW(null(), title.as_ptr()) };
                    if hwnd != 0 {
                        // SAFETY: The nonzero HWND is borrowed across threads. These calls pass no Rust pointers and may race window teardown.
                        unsafe {
                            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        }
                    }
                }
                prev_running = cur_running;
            }
        })
        .ok();
}

fn spawn_launched_command(launch_args: &[String]) -> Result<Child, i32> {
    Command::new(&launch_args[0])
        .args(&launch_args[1..])
        .spawn()
        .map_err(|e| {
            eprintln!("[Launch Error] Failed to execute '{}': {}", launch_args[0], e);
            1
        })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let launch_pos = args.iter().position(|a| a == "--launch");
    let own_args = match launch_pos {
        Some(pos) => &args[..pos],
        None => &args[..],
    };

    if own_args.iter().any(|a| a == "--bench-timer") {
        run_500hz_timer_benchmark();
        return;
    }

    let data_root = resolve_data_root();
    if own_args.iter().any(|a| a == "--capture-live") {
        run_live_capture_and_export_test(&data_root, 2.0);
        return;
    }

    let headless = own_args.iter().any(|a| a == "--headless");
    let start_minimized = own_args.iter().any(|a| a == "--minimized");
    let start_monitor = own_args.iter().any(|a| a == "--monitor");

    if let Some(pos) = launch_pos {
        let launch_args = &args[pos + 1..];
        if launch_args.is_empty() {
            eprintln!(
                "Usage: kovaaks-telemetry.exe --launch <exe> [args...]\nSteam Launch Options: \"<path-to>\\kovaaks-telemetry.exe\" --launch %command%"
            );
            std::process::exit(1);
        }

        let Some(_guard) = acquire_single_instance() else {
            if !headless && !start_minimized {
                signal_existing_instance_to_show();
            }
            let code = Command::new(&launch_args[0])
                .args(&launch_args[1..])
                .status()
                .map(|s| s.code().unwrap_or(0))
                .unwrap_or(1);
            std::process::exit(code);
        };

        let mut child = match spawn_launched_command(launch_args) {
            Ok(c) => c,
            Err(code) => std::process::exit(code),
        };

        let app_settings = load_app_settings(&data_root);
        let save_dir =
            kovaaks_telemetry::gui::settings::resolve_data_save_dir(&data_root, &app_settings);
        let sessions_dir = kovaaks_telemetry::gui::settings::sessions_dir_for_save_dir(&save_dir);
        let _ = fs::create_dir_all(&sessions_dir);
        if !app_settings.data_save_dir.trim().is_empty() {
            let _ = kovaaks_telemetry::gui::settings::scaffold_ai_coach_workspace(&save_dir);
        }
        let kovaaks_game_dir = if app_settings.kovaaks_game_dir.trim().is_empty() {
            PathBuf::new()
        } else {
            PathBuf::from(app_settings.kovaaks_game_dir.trim())
        };
        let detected_sens = detect_kovaaks_sensitivity(if kovaaks_game_dir.as_os_str().is_empty() {
            None
        } else {
            Some(kovaaks_game_dir.as_path())
        });
        let sensitivity_meta =
            resolve_effective_sensitivity_meta(&app_settings, detected_sens.as_ref());
        let shared_state = Arc::new(Mutex::new(AppSharedState {
            data_root: data_root.clone(),
            active_sessions_dir: sessions_dir.clone(),
            kovaaks_game_dir,
            sensitivity_meta,
            fov_deg: app_settings.fov_deg,
            ..Default::default()
        }));
        let collector = spawn_collector_daemon(shared_state.clone(), data_root.clone());

        if headless {
            println!("=== KovaaK's Route 3 Telemetry Daemon running (--launch --headless) ===");
            let code = child.wait().map(|s| s.code().unwrap_or(0)).unwrap_or(0);
            collector.finish();
            std::process::exit(code);
        } else {
            let monitor = shared_state
                .lock()
                .map(|g| g.monitor.clone())
                .unwrap_or_default();
            // 兼容启动时若用户在设置里开启跟随，关闭窗口仍需有托盘入口可恢复。
            let tray = kovaaks_telemetry::gui::tray::spawn_system_tray(
                monitor.clone(), SHOW_WINDOW_EVENT_NAME,
            );
            spawn_window_show_enforcer(true, start_minimized, monitor);
            if let Err(e) = launch_gui_with_options(shared_state, sessions_dir, true) {
                eprintln!("[GUI Error] {}", e);
            }
            // 用户主动关闭 GUI 后仅限时等待遥测收尾，绝不阻塞在 child.wait()：
            // 1. eframe 默认 run_and_return 会在主线程保留 winit 隐藏消息窗口，主线程阻塞在
            //    child.wait() 停止泵消息会导致 Windows/UIA 判定假死未响应，且锁死单实例互斥锁；
            // 2. drop(child) 仅关闭进程句柄，不会影响正在运行的 KovaaK's 游戏进程。
            drop(child);
            tray.shutdown();
            collector.finish();
            drop(_guard);
            std::process::exit(0);
        }
    }

    let Some(_guard) = acquire_single_instance() else {
        if !start_minimized && !start_monitor {
            signal_existing_instance_to_show();
        }
        println!("KovaaK's Route 3 Telemetry Engine is already running.");
        return;
    };

    let app_settings = load_app_settings(&data_root);
    if let Ok(exe) = std::env::current_exe() {
        let _ = sync_windows_autostart_monitor(&exe, app_settings.auto_start_with_windows);
    }
    let save_dir =
        kovaaks_telemetry::gui::settings::resolve_data_save_dir(&data_root, &app_settings);
    let sessions_dir = kovaaks_telemetry::gui::settings::sessions_dir_for_save_dir(&save_dir);
    let _ = fs::create_dir_all(&sessions_dir);
    if !app_settings.data_save_dir.trim().is_empty() {
        let _ = kovaaks_telemetry::gui::settings::scaffold_ai_coach_workspace(&save_dir);
    }
    let kovaaks_game_dir = if app_settings.kovaaks_game_dir.trim().is_empty() {
        PathBuf::new()
    } else {
        PathBuf::from(app_settings.kovaaks_game_dir.trim())
    };
    let detected_sens = detect_kovaaks_sensitivity(if kovaaks_game_dir.as_os_str().is_empty() {
        None
    } else {
        Some(kovaaks_game_dir.as_path())
    });
    let sensitivity_meta =
        resolve_effective_sensitivity_meta(&app_settings, detected_sens.as_ref());
    let monitor = Arc::new(MonitorControl::default());
    monitor
        .follow_kovaaks_enabled
        .store(app_settings.auto_start_with_windows, Ordering::Release);
    let shared_state = Arc::new(Mutex::new(AppSharedState {
        data_root: data_root.clone(),
        active_sessions_dir: sessions_dir.clone(),
        kovaaks_game_dir,
        sensitivity_meta,
        fov_deg: app_settings.fov_deg,
        monitor: monitor.clone(),
        ..Default::default()
    }));
    let collector = spawn_collector_daemon(shared_state.clone(), data_root);

    if headless {
        println!("=== KovaaK's Route 3 Telemetry Daemon running in Headless Mode ===");
        loop {
            thread::sleep(Duration::from_secs(10));
        }
    }

    let tray = kovaaks_telemetry::gui::tray::spawn_system_tray(
        monitor.clone(),
        SHOW_WINDOW_EVENT_NAME,
    );

    // 若从旧版/手动 `--monitor` 启动，但用户已关闭「跟随 KovaaK's 自动启动」，则立即打开窗口，避免留下无头幽灵进程
    let enter_standby = start_monitor && app_settings.auto_start_with_windows;
    let activate_on_start = if enter_standby {
        let activate = wait_in_monitor_standby(&monitor);
        if monitor.shutdown.requested() {
            tray.shutdown();
            collector.finish();
            drop(_guard);
            std::process::exit(0);
        }
        activate
    } else {
        true
    };

    spawn_kovaaks_process_watcher(monitor.clone());
    spawn_window_show_enforcer(activate_on_start, start_minimized, monitor);
    if let Err(e) = launch_gui_with_options(shared_state, sessions_dir, activate_on_start) {
        eprintln!("[GUI Error] {}", e);
    }
    tray.shutdown();
    collector.finish();
    drop(_guard);
    std::process::exit(0);
}

#[cfg(test)]
mod round_export_tests {
    use super::*;
    use kovaaks_telemetry::WorldFrameSnapshot;

    #[test]
    fn trimming_keeps_shots_on_both_sides_of_a_pause() {
        let mut frames: Vec<_> = [0.0, 2.0, 4.0, 344_000.0, 344_002.0]
            .into_iter()
            .enumerate()
            .map(|(i, t)| WorldFrameSnapshot {
                timestamp_ms: t,
                shots_fired_total: (i > 0) as u32 + (i > 3) as u32,
                ..Default::default()
            })
            .collect();
        prepare_round_frames(&mut frames, 60.0);
        assert_eq!(span_shots(&frames), 2);
        assert_eq!(frames[0].timestamp_ms, 0.0);
    }

    #[test]
    fn confirmed_freeze_removes_pause_time_and_menu_input() {        let make = || {
            [0.0, 2.0, 4.0, 344_004.0, 344_006.0]
                .into_iter()
                .enumerate()
                .map(|(i, t)| WorldFrameSnapshot {
                    timestamp_ms: t,
                    shots_fired_total: (i > 1) as u32 + (i > 3) as u32,
                    raw_input_events: [0, 1, 2, 502, 503][i],
                    ..Default::default()
                })
                .collect::<Vec<_>>()
        };
        let mut frames = make();
        remove_confirmed_pauses(&mut frames, Some((1, 344.0)));
        assert_eq!(frames.len(), 4);
        assert_eq!(frames.last().unwrap().timestamp_ms, 6.0);
        assert_eq!(frames.last().unwrap().raw_input_events, 3);
        assert_eq!(span_shots(&frames), 2);
        let mut ambiguous = make();
        assert!(!remove_confirmed_pauses(&mut ambiguous, Some((2, 344.0))));
        assert_eq!(ambiguous.len(), 5);
        assert!(!ambiguous[0].capture_gap);
        ambiguous[0].capture_gap = true;
        assert!(!remove_confirmed_pauses(&mut ambiguous, Some((2, 344.0))));
        assert!(ambiguous[0].capture_gap);
    }

    #[test]
    fn export_job_keeps_report_and_reports_a_replay_conflict_in_its_save_root() {
        let root = kovaaks_telemetry::temp_util::StagingTempDir::with_prefix("kw-replay-").unwrap();
        let dir = root.path().join("custom/sessions");
        let summary = OfficialPerfSummary {
            scenario_name: "Demo".into(),
            timestamp_utc: "2026-11-20T00:00:00Z".into(),
            duration_sec: 1.0,
            official_shots_fired: 1,
            ..Default::default()
        };
        let (path, _) = save_session_report_json(
            &dir,
            &[],
            Some(&summary),
            RoundSensitivity::default(),
            Some("demo"),
            false,
        )
        .unwrap();
        // 模拟同名侧车已被其他内容占用，主报告尚未写入。测试仅使用私有临时目录。
        fs::remove_file(&path).unwrap();
        let replay = path.with_extension("replay.json");
        fs::write(&replay, "keep").unwrap();
        let state = Arc::new(Mutex::new(AppSharedState {
            active_sessions_dir: root.path().join("other/sessions"),
            ..Default::default()
        }));
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(RoundExport {
            dir,
            frames: (0..=500)
                .map(|i| WorldFrameSnapshot {
                    cam_pos: [1.0; 3],
                    active_bots_count: 1,
                    ..sample(i as f64 * 2.0, 1, u32::from(i >= 100), 0)
                })
                .collect(),
            summary,
            round_id: "demo".into(),
            sensitivity: None,
            game_dir: Some(root.path().to_path_buf()),
            start_cm: None,
        })
        .unwrap();
        drop(tx);
        export_rounds(rx, state.clone());
        reconcile_log(&state, "退出");
        let saved = state.lock().unwrap();
        assert_eq!(saved.latest_exported_session.as_ref(), Some(&path));
        let report: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(fs::read_to_string(replay).unwrap(), "keep");
        assert!(report["replay_file"].is_null());
        assert!(saved.export_error.is_some());
        let log = fs::read_to_string(root.path().join("custom/telemetry_reconcile.log")).unwrap();
        assert!(log.contains("回放") && !log.contains(root.path().to_str().unwrap()));
        let current = fs::read_to_string(root.path().join("other/telemetry_reconcile.log")).unwrap();
        assert!(current.contains("退出") && !current.contains("回放"));
        assert!(!root.path().join("output/telemetry_reconcile.log").exists());
    }

    #[test]
    fn same_second_exports_are_distinct_and_retry_is_idempotent() {
        let dir = kovaaks_telemetry::temp_util::StagingTempDir::with_prefix("kw-export-test-")
            .unwrap();
        let perf = OfficialPerfSummary {
            scenario_name: "demo".into(),
            timestamp_utc: "2026-11-20T00:00:00Z".into(),
            official_shots_fired: 3,
            ..Default::default()
        };
        let save = |id| {
            save_session_report_json(
                dir.path(),
                &[],
                Some(&perf),
                RoundSensitivity::default(),
                Some(id),
                false,
            )
            .unwrap()
            .0
        };
        let first = save("round-a");
        let second = save("round-b");
        assert_ne!(first, second);
        assert_eq!(first, save("round-a"));
        for path in [first, second] {
            let report: serde_json::Value =
                serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
            assert_eq!(
                report["session_meta"]["integrity_check"]["incomplete_frame_data"],
                true
            );
        }
    }

    /// 构造「赛前菜单静止 → 正式回合 → 局中暂停 → 恢复」的帧序列（2ms/帧）。
    fn menu_and_paused_round_frames() -> Vec<WorldFrameSnapshot> {
        let mut frames = Vec::new();
        // 0~1000ms：赛前菜单，相机完全静止（会产生一段 1000ms 的静止段）
        for i in 0..=500 {
            frames.push(WorldFrameSnapshot {
                timestamp_ms: i as f64 * 2.0,
                shots_fired_total: 0,
                ..Default::default()
            });
        }
        // 1002~3000ms：正式回合，相机移动；2000ms 打出第一枪
        let mut i = 0;
        while 1002.0 + i as f64 * 2.0 <= 3000.0 {
            let t = 1002.0 + i as f64 * 2.0;
            frames.push(WorldFrameSnapshot {
                timestamp_ms: t,
                cam_pos: [t as f32, 0.0, 0.0],
                active_bots_count: 1,
                shots_fired_total: u32::from(t >= 2000.0),
                ..Default::default()
            });
            i += 1;
        }
        // 3002~8000ms：暂停（相机与计数器完全冻结，约 5.0s）
        let mut i = 0;
        while 3002.0 + i as f64 * 2.0 <= 8000.0 {
            frames.push(WorldFrameSnapshot {
                timestamp_ms: 3002.0 + i as f64 * 2.0,
                cam_pos: [3000.0, 0.0, 0.0],
                active_bots_count: 1,
                shots_fired_total: 1,
                ..Default::default()
            });
            i += 1;
        }
        // 8002~10000ms：恢复战斗
        let mut i = 0;
        while 8002.0 + i as f64 * 2.0 <= 10_000.0 {
            let t = 8002.0 + i as f64 * 2.0;
            frames.push(WorldFrameSnapshot {
                timestamp_ms: t,
                cam_pos: [t as f32, 0.0, 0.0],
                active_bots_count: 1,
                shots_fired_total: 1 + u32::from(t >= 9000.0),
                ..Default::default()
            });
            i += 1;
        }
        frames
    }

    /// P1-1 反例 A：赛前菜单的静止段不应让「局中 1 次 5s 暂停」折叠失败，
    /// 更不能因此把整局误标为 `incomplete_frame_data`。
    #[test]
    fn menu_static_span_does_not_block_pause_folding() {
        let mut frames = menu_and_paused_round_frames();
        remove_confirmed_pauses(&mut frames, Some((1, 5.0)));
        assert!(
            frames.iter().all(|f| !f.capture_gap),
            "菜单静止段不得触发缺帧标记"
        );
        // 暂停的 ~4998ms 已被折叠：末帧时间戳从 10000ms 收敛到 ~5002ms
        let last = frames.last().unwrap().timestamp_ms;
        assert!(
            (last - 5002.0).abs() <= 4.0,
            "暂停时间应从帧序列中消失，末帧时间戳应约为 5002ms，得到 {last}"
        );
        assert_eq!(span_shots(&frames), 2, "折叠暂停不得影响开火计数跨度");
    }

    /// P1-1 反例 B：缓冲区首帧是赛前菜单时，回合尾部不能以「首帧 + duration」为锚点截断，
    /// 否则局末仍在跟枪但未开火的帧会被整段砍掉。
    #[test]
    fn prepare_round_frames_keeps_trailing_tracking_after_last_shot() {
        let mut frames = Vec::new();
        // 0~5000ms：赛前菜单预览（未开火）
        for i in 0..=2500 {
            frames.push(WorldFrameSnapshot {
                timestamp_ms: i as f64 * 2.0,
                ..Default::default()
            });
        }
        // 5000~65000ms：60s 正式回合；5500ms 首枪、63000ms 末枪，之后 2s 继续跟枪但不开火
        let mut i = 0;
        while 5000.0 + i as f64 * 2.0 <= 65_000.0 {
            let t = 5000.0 + i as f64 * 2.0;
            frames.push(WorldFrameSnapshot {
                timestamp_ms: t,
                cam_pos: [t as f32, 0.0, 0.0],
                active_bots_count: 1,
                shots_fired_total: u32::from(t >= 5500.0) + u32::from(t >= 63_000.0),
                ..Default::default()
            });
            i += 1;
        }

        prepare_round_frames(&mut frames, 60.0);
        let last = frames.last().unwrap().timestamp_ms;
        assert!(
            (last - 60_250.0).abs() < 1.0,
            "局末未开火的跟枪帧必须保留（帧窗应约 60.25s），得到 {last}"
        );
        assert_eq!(span_shots(&frames), 2, "首末两次开火都必须留在帧窗内");
        assert_eq!(frames[0].timestamp_ms, 0.0);
    }

    /// P0-B 反例：`t = 98ms` 早开火 + 尾部 `1.3s` 结算等待帧（未触发 1.5s 尾裁剪）时，
    /// 首枪保护把左端拉回 `98ms`，若右端不收紧，切片跨度会变成 `61.1s`，
    /// 被 `analyze_session` 的 `duration_sec_telemetry > 官方时长 + 1.0s` 上界校验误杀成残局。
    #[test]
    fn trim_frames_early_first_shot_with_1300ms_scoreboard_tail_stays_within_target_duration() {
        let mut frames = Vec::with_capacity(3061);
        for i in 0..=3060u32 {
            let t = i as f64 * 20.0; // 0..61,200ms
            let fired = if t < 98.0 {
                0
            } else if t <= 59_900.0 {
                1 + ((t - 98.0) / 200.0) as u32
            } else {
                300
            };
            frames.push(WorldFrameSnapshot {
                timestamp_ms: t,
                cam_pos: [100.0, 200.0, 300.0],
                shots_fired_total: fired,
                shots_hit_total: fired / 2,
                active_bots_count: 1,
                ..Default::default()
            });
        }

        let trimmed = trim_frames_to_actual_round(&frames, Some(60_000)).expect("应按时长收紧帧窗");
        let first_t = trimmed.first().unwrap().timestamp_ms;
        let last_t = trimmed.last().unwrap().timestamp_ms;
        let span_sec = (last_t - first_t) / 1000.0;

        assert!(
            first_t <= 100.0,
            "首枪约在 98ms，保护后切片首帧不应越过它，得到 first_t={first_t}"
        );
        assert!(
            span_sec <= 60.5,
            "切片跨度不得超过 60.0s + 1.0s（实际 {span_sec}s），否则 analyze_session 会误判残局"
        );
        assert_eq!(
            trimmed.last().unwrap().shots_fired_total, 300,
            "尾部收紧不得切掉任何开火计数变化帧"
        );
    }

    fn sample(ms: f64, actor: u64, fired: u32, hit: u32) -> WorldFrameSnapshot {
        WorldFrameSnapshot {
            timestamp_ms: ms,
            weapon_actor_id: actor,
            shots_fired_total: fired,
            shots_hit_total: hit,
            ..Default::default()
        }
    }

    #[test]
    fn recovered_low_counts_keep_ring_monotone_and_switch_rebases() {
        for (fired, hit) in [(0, 0), (5601, 0)] {
            let mut counters = FrameCounters::default();
            counters.observe(&mut sample(0.0, 1, 5601, 4500));
            let mut low = sample(2.0, 1, fired, hit);
            assert_eq!(counters.observe(&mut low), CounterDropOutcome::Pending);
            assert_eq!((low.shots_fired_total, low.shots_hit_total), (5601, 4500));
            assert!(!low.weapon_counter_valid);
            let mut invalid = sample(60.0, 1, 0, 0);
            invalid.weapon_counter_valid = false;
            assert_eq!(counters.observe(&mut invalid), CounterDropOutcome::Idle);
            assert!(counters.guard.is_pending());
            assert!(matches!(
                counters.observe(&mut sample(62.0, 1, 5602, 4501)),
                CounterDropOutcome::Recovered { .. }
            ));
            assert!(!defer_perf(&counters.guard, 2.0));
            assert_eq!(
                counters.observe(&mut sample(64.0, 2, 0, 0)),
                CounterDropOutcome::Idle
            );
        }
    }

    #[test]
    fn confirmed_drop_restores_measured_new_round_samples() {
        let mut counters = FrameCounters::default();
        counters.observe(&mut sample(0.0, 1, 100, 80));
        let mut next = [
            sample(2.0, 1, 0, 0),
            sample(4.0, 1, 1, 1),
            sample(6.0, 1, 0, 0),
        ];
        next[2].weapon_counter_valid = false;
        for f in &mut next {
            counters.observe(f);
        }
        assert!(matches!(
            counters.observe(&mut sample(32.0, 1, 2, 1)),
            CounterDropOutcome::Confirmed { .. }
        ));
        counters.restore_confirmed(&mut next);
        assert_eq!(
            next.map(|f| (
                f.shots_fired_total,
                f.shots_hit_total,
                f.weapon_counter_valid
            )),
            [(0, 0, true), (1, 1, true), (1, 1, false)]
        );
    }

    #[test]
    fn final_hit_on_empty_target_frame_and_idle_timeout() {
        let mut last = 0.0;
        let mut frame = sample(0.0, 1, 16260, 6399);
        assert!(!keep_round_frame(&frame, false, true, &mut last));
        frame.active_bots_count = 1;
        assert!(keep_round_frame(&frame, false, false, &mut last));
        let mut kill = sample(200.0, 1, 16261, 6400);
        assert!(keep_round_frame(&kill, true, true, &mut last));
        kill.timestamp_ms = 10_201.0;
        assert!(!keep_round_frame(&kill, true, false, &mut last));
    }

    #[test]
    fn delayed_result_cannot_take_a_future_round() {
        let future = |actor| {
            CompletedRoundFrames::new(
                0,
                vec![sample(17_000.0, actor, 0, 0), sample(21_000.0, actor, 4, 1)],
                0,
            )
        };
        let perf = OfficialPerfSummary {
            official_shots_fired: 60,
            official_shots_hit: 50,
            wall_end_epoch_ms: Some(10_000),
            ..Default::default()
        };
        for mut queue in [VecDeque::new(), VecDeque::from([future(1)])] {
            let count = queue.len();
            let (picked, spare, used_live) =
                take_round_for_perf(&mut queue, future(2), &perf, 21_000);
            assert!(picked.is_none() && !used_live);
            assert_eq!(queue.len(), count);
            assert_eq!(span_shots(&spare), 4);
        }
        let old = CompletedRoundFrames::new(
            0,
            vec![sample(0.0, 1, 0, 0), sample(10_000.0, 1, 60, 50)],
            0,
        );
        let mut queue = VecDeque::from([old]);
        let (picked, spare, used_live) = take_round_for_perf(&mut queue, future(2), &perf, 21_000);
        assert_eq!(picked.unwrap().counter_fired_span, 60);
        assert!(!used_live && queue.is_empty());
        assert_eq!(span_shots(&spare), 4);
    }

    #[test]
    fn hits_disambiguate_live_and_stashed_rounds_in_both_directions() {
        for (hit, choose_live) in [(60, true), (80, false)] {
            let mut queue = VecDeque::from([CompletedRoundFrames::new(
                0,
                vec![sample(0.0, 1, 0, 0), sample(100.0, 1, 100, 80)],
                0,
            )]);
            let live = CompletedRoundFrames::new(
                0,
                vec![sample(200.0, 2, 0, 0), sample(300.0, 2, 100, 60)],
                0,
            );
            let perf = OfficialPerfSummary {
                official_shots_fired: 100,
                official_shots_hit: hit,
                wall_end_epoch_ms: Some(250),
                ..Default::default()
            };
            let (chosen, spare, used_live) = take_round_for_perf(&mut queue, live, &perf, 400);
            assert_eq!(chosen.unwrap().counter_hit_span, hit);
            assert_eq!(used_live, choose_live);
            assert_eq!(spare.is_empty(), choose_live);
            assert_eq!(queue.len(), usize::from(choose_live));
        }
    }

    #[test]
    fn continuous_fragments_beat_a_live_opening_baseline_estimate() {
        let mut queue = VecDeque::from([CompletedRoundFrames::new(
            0,
            vec![sample(0.0, 1, 0, 0), sample(100.0, 1, 50, 30)],
            0,
        )]);
        let live = CompletedRoundFrames::new(
            0,
            vec![sample(102.0, 1, 50, 30), sample(200.0, 1, 100, 60)],
            0,
        );
        let perf = OfficialPerfSummary {
            official_shots_fired: 100,
            official_shots_hit: 60,
            wall_end_epoch_ms: Some(200),
            ..Default::default()
        };
        let (chosen, spare, used_live) = take_round_for_perf(&mut queue, live, &perf, 250);
        let c = chosen.unwrap();
        assert_eq!(
            (c.frames.len(), c.counter_fired_span, c.counter_hit_span),
            (4, 100, 60)
        );
        assert!(queue.is_empty() && spare.is_empty() && used_live);
    }

    #[test]
    fn long_scoreboard_tail_preserves_first_shot_and_delayed_last_hit() {
        let frames: Vec<_> = (0..=250)
            .map(|i| {
                let mut f = sample(f64::from(i * 100), 1, u32::from(i >= 1), u32::from(i >= 98));
                f.active_bots_count = u8::from(i < 97);
                f.cam_pos[2] = 100.0;
                f
            })
            .collect();
        let trimmed = trim_frames_to_actual_round(&frames, Some(10_000)).unwrap();
        assert_eq!(trimmed[0].shots_fired_total, 0);
        let end = trimmed.last().unwrap();
        assert_eq!((end.shots_fired_total, end.shots_hit_total), (1, 1));
        assert!(end.timestamp_ms <= 10_300.0);
    }

    #[test]
    fn test_kovaaks_watcher_transition() {
        assert!(!kovaaks_watcher_should_show(false, false));
        assert!(kovaaks_watcher_should_show(false, true));
        assert!(!kovaaks_watcher_should_show(true, true));
        assert!(!kovaaks_watcher_should_show(true, false));
    }

    /// 成绩先于回落确认到达时保留确认窗口；超时也只导出回落前的帧。
    #[test]
    fn reconcile_selected_stash_splits_pending_reset_tail_before_picking() {
        let mk = |t: f64, fired: u32| WorldFrameSnapshot {
            timestamp_ms: t,
            shots_fired_total: fired,
            active_bots_count: 1,
            ..Default::default()
        };
        let old_aborted_stash: Vec<_> =
            (0..20).map(|i| mk(i as f64 * 2.0, (i * 34) / 19)).collect();
        let mut drained_ring: Vec<_> = (0..100)
            .map(|i| mk(10_000.0 + i as f64 * 2.0, (i * 105) / 99))
            .collect();
        // 模拟回合刚结束、计数器归零 6 帧（12ms < 30ms）
        let reset_t = 10_200.0;
        for j in 0..6 {
            drained_ring.push(mk(reset_t + j as f64 * 2.0, 0));
        }

        let mut guard = CounterDropGuard::default();
        assert_eq!(guard.observe(reset_t, 0, 105), CounterDropOutcome::Pending);

        assert!(defer_perf(&guard, 12.0));
        assert!(!defer_perf(&guard, 60.0));
        let (live, next) = split_frames_at_reset(drained_ring, guard.pending_reset_t_ms().unwrap());
        let mut queue = VecDeque::from([CompletedRoundFrames::new(0, old_aborted_stash, 0)]);
        let perf = OfficialPerfSummary {
            official_shots_fired: 105,
            ..Default::default()
        };
        let (chosen, leftover, used_live) = take_round_for_perf(
            &mut queue,
            CompletedRoundFrames::new(0, live, 0),
            &perf,
            10_240,
        );
        assert!(used_live && leftover.is_empty());
        assert_eq!(span_shots(&chosen.unwrap().frames), 105);
        assert_eq!(queue[0].counter_fired_span, 34);
        assert_eq!(next.len(), 6);
        assert!(guard.is_pending());
        assert!(matches!(
            guard.observe(reset_t + 30.0, 0, 0),
            CounterDropOutcome::Confirmed { .. }
        ));
    }
}

#[cfg(test)]
mod audit_qa_probes {
    use super::*;

    /// QA-BUG-013：`probe_live_ini_cm360` 固定使用比例默认 FOV，不读取 `settings.fov_deg`；
    /// auto 模式结算时 `save_session_report_json` 会用该值覆盖 `final_sens.cm_per_360`，
    /// 与 `resolve_effective_sensitivity_meta`（使用用户设置 FOV）产出的 cm 不一致。
    #[test]
    fn qa_bug_013_live_ini_cm360_must_use_effective_fov() {
        let dir = std::env::temp_dir().join(format!("kw_qa_fov_{}", std::process::id()));
        let sg = dir.join("Saved").join("SaveGames");
        std::fs::create_dir_all(&sg).unwrap();
        std::fs::write(
            sg.join("weaponsettings.ini"),
            "[WeaponSettings]\nHorizontalSens=40.000000\nSensScale=PUBG\n",
        )
        .unwrap();
        let s = kovaaks_telemetry::gui::settings::AppSettings {
            mouse_dpi: 800,
            horizontal_sens: 0.0,
            sens_scale: "pubg".to_string(),
            fov_deg: 100.0,
            ..Default::default()
        };
        let detected = detect_kovaaks_sensitivity(Some(&dir));
        println!("[QA-BUG-013] detected={:?}", detected);
        let meta = resolve_effective_sensitivity_meta(&s, detected.as_ref()).unwrap();
        let probe = probe_live_ini_cm360_with_fov(Some(&dir), 800, Some(s.fov_deg)).expect("应探测到 ini");
        println!(
            "[QA-BUG-013] resolve cm(fov=100)={} vs probe_live_ini_cm360 cm(default fov)={}",
            meta.cm_per_360, probe.0
        );
        assert!(
            (meta.cm_per_360 - probe.0).abs() < 0.05,
            "auto 模式落盘会用 probe cm={} 覆盖 resolve cm={}（FOV 口径不一致）",
            probe.0,
            meta.cm_per_360
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
