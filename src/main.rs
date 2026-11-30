#![windows_subsystem = "windows"]

use kovaaks_telemetry::collector::memory_sampler::{MemorySampler, QpcClock};
use kovaaks_telemetry::collector::perf_watcher::{
    detect_kovaaks_game_dir, format_epoch_ms_iso8601, insert_round_sorted, parse_iso8601_epoch_ms,
    perf_end_epoch_ms, pick_frames_for_perf, prune_expired_rounds, select_round_index_for_perf,
    span_shots, split_frames_at_reset, stash_matches_perf, CompletedRoundFrames, CounterDropGuard,
    CounterDropOutcome, PerfWatcher,
};
use kovaaks_telemetry::collector::raw_input::{spawn_raw_input_thread, RawInputAccumulator};
use kovaaks_telemetry::collector::sensitivity::{
    compute_cm_per_360, detect_kovaaks_sensitivity, estimate_empirical_yaw_from_frames,
};
use kovaaks_telemetry::exporter::ai_coach_schema::analyze_session;
use kovaaks_telemetry::gui::settings::{load_app_settings, resolve_effective_sensitivity_meta};
use kovaaks_telemetry::gui::{launch_gui, AppSharedState, CollectorStatus};
use kovaaks_telemetry::process::attach::ProcessHandle;
use kovaaks_telemetry::process::scanner::scan_ue4_globals;
use kovaaks_telemetry::process::ue4_reflection::{OffsetRegistry, Ue4Reflector};
use kovaaks_telemetry::replay_recorder::build_replay_json_with_target_duration;
use kovaaks_telemetry::types::{OfficialPerfSummary, SensitivityMeta};
use std::collections::VecDeque;
use std::fs;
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
const SW_SHOWMINNOACTIVE: i32 = 7;
const SW_RESTORE: i32 = 9;
const MAIN_WINDOW_TITLE: &str = "KovaaK's Aim Telemetry Coach\0";

type DwmSetWindowAttributeFn = unsafe extern "system" fn(isize, u32, *const i32, u32) -> i32;

/// 动态加载 `dwmapi.dll` 为主窗口启用 Windows 10/11 原生深色标题栏，
/// 避免在 `x86_64-pc-windows-gnu` 下直接静态链接 `dwmapi` 触发工具链问题。
fn enable_dark_title_bar(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    let dll_name: Vec<u16> = "dwmapi.dll\0".encode_utf16().collect();
    let hmod = unsafe { LoadLibraryW(dll_name.as_ptr()) };
    if hmod == 0 {
        return;
    }
    let proc_addr = unsafe { GetProcAddress(hmod, b"DwmSetWindowAttribute\0".as_ptr()) };
    if proc_addr != 0 {
        let func: DwmSetWindowAttributeFn =
            unsafe { std::mem::transmute::<usize, DwmSetWindowAttributeFn>(proc_addr as usize) };
        let use_dark: i32 = 1;
        // 20 = DWMWA_USE_IMMERSIVE_DARK_MODE (Win10 20H1+/Win11), 19 = 旧版 Win10
        let hr = unsafe { func(hwnd, 20, &use_dark, std::mem::size_of::<i32>() as u32) };
        if hr != 0 {
            let _ = unsafe { func(hwnd, 19, &use_dark, std::mem::size_of::<i32>() as u32) };
        }
    }
    unsafe {
        FreeLibrary(hmod);
    }
}

/// 当单实例已存在且用户再次打开程序时，向后台实例发送唤醒信号并将其窗口还原至前台。
fn signal_existing_instance_to_show() {
    let ev_name: Vec<u16> = SHOW_WINDOW_EVENT_NAME.encode_utf16().collect();
    let ev = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, ev_name.as_ptr()) };
    if ev != 0 {
        unsafe {
            SetEvent(ev);
            CloseHandle(ev);
        }
    }
    let title: Vec<u16> = MAIN_WINDOW_TITLE.encode_utf16().collect();
    let hwnd = unsafe { FindWindowW(null(), title.as_ptr()) };
    if hwnd != 0 {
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
            unsafe { CloseHandle(self.0) };
        }
    }
}

fn acquire_single_instance() -> Option<SingleInstanceGuard> {
    let name: Vec<u16> = TELEMETRY_MUTEX_NAME.encode_utf16().collect();
    let handle = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
    if handle != 0 && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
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
            if i >= 500 && i < 27_500 {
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

    #[test]
    fn test_standalone_distribution_fallbacks() {
        let dir = temp_root("dist");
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

/// 只读探测当前 `weaponsettings.ini` 对应的物理 `cm/360°`（供开局/终局变更比对使用，绝不写盘）。
fn probe_live_ini_cm360(game_dir: Option<&Path>, dpi: u32) -> Option<(f32, f32, String)> {
    let det = detect_kovaaks_sensitivity(game_dir)?;
    let cm = compute_cm_per_360(dpi, det.horizontal_sens, &det.sens_scale)?;
    Some((cm, det.horizontal_sens, det.sens_scale))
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
    if frames.len() < 8 {
        return None;
    }
    let base_shots = frames.first()?.shots_fired_total;
    let first_shot_idx = frames
        .iter()
        .position(|f| f.shots_fired_total > base_shots);
    // 0 发局（纯观战/未开火）没有首枪可回溯，仍从末尾反向寻找最后一个回合断点，
    // 只保留最后一段连续活跃窗口；若找不到断点则交给 target_duration 裁剪兜底。
    let scan_limit = first_shot_idx.unwrap_or(frames.len() - 1);
    let total_span_ms = frames.last()?.timestamp_ms - frames.first()?.timestamp_ms;
    let first_cam_nonzero = frames.first()?.cam_pos.iter().any(|v| v.abs() >= 0.5);
    let already_within_target = target_duration_ms
        .filter(|v| *v >= 500)
        .map(|target| total_span_ms <= target as f64 + 500.0 && first_cam_nonzero)
        .unwrap_or(false);

    let scan_header = !already_within_target
        && first_shot_idx
            .map(|i| frames[i].timestamp_ms > 2_500.0)
            .unwrap_or(true);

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

    // 尾部：最后一个有效开火之后 >1.5s 的帧没有复盘价值（结算画面/菜单）。
    // 0 发局没有尾部开火可判，只由 target_duration 兜底。
    let max_shots = frames
        .iter()
        .map(|f| f.shots_fired_total)
        .max()
        .unwrap_or(base_shots);
    let tail_end_idx = if max_shots > base_shots {
        let last_shot_idx = frames
            .iter()
            .rposition(|f| f.shots_fired_total == max_shots)
            .unwrap_or(frames.len() - 1);
        let first_max_idx = frames
            .iter()
            .position(|f| f.shots_fired_total == max_shots)
            .unwrap_or(frames.len() - 1);
        let last_frame_t = frames.last()?.timestamp_ms;
        let last_shot_t = frames[last_shot_idx].timestamp_ms;
        if last_frame_t - last_shot_t > 1_500.0 {
            (first_max_idx + 125).min(frames.len())
        } else {
            frames.len()
        }
    } else {
        frames.len()
    };

    let mut start_idx = header_cut_idx.min(tail_end_idx.saturating_sub(2));
    let end_t = frames[tail_end_idx - 1].timestamp_ms;
    let start_t = frames[start_idx].timestamp_ms;

    // 官方时长优先：从尾部反推起点，避免 1000s 场景预算把整段菜单都留下。
    if let Some(target_ms) = target_duration_ms.filter(|v| *v >= 500) {
        let target = target_ms as f64;
        if end_t - start_t > target {
            let cutoff_t = end_t - target;
            let cut = frames[..tail_end_idx].partition_point(|f| f.timestamp_ms < cutoff_t);
            start_idx = start_idx.max(cut).min(tail_end_idx.saturating_sub(2));
        }
    }

    if start_idx == 0 && tail_end_idx == frames.len() {
        return None;
    }

    let new_start_t = frames[start_idx].timestamp_ms;
    let mut out = Vec::with_capacity(tail_end_idx - start_idx);
    for f in &frames[start_idx..tail_end_idx] {
        let mut frame = *f;
        frame.timestamp_ms = (frame.timestamp_ms - new_start_t).max(0.0);
        out.push(frame);
    }
    Some(out)
}

fn save_session_report_json(
    sessions_dir: &Path,
    frames: &[kovaaks_telemetry::types::WorldFrameSnapshot],
    perf: Option<&OfficialPerfSummary>,
    sensitivity_meta: Option<&SensitivityMeta>,
    game_dir: Option<&Path>,
    challenge_start_cm360: Option<f32>,
    record_replay: bool,
) -> Option<PathBuf> {
    let t0 = Instant::now();
    // 任务包 J：先把菜单预览/结算尾帧裁掉，再做分析与回放导出。
    // `Stats.csv` 的实际回合时长已在 watcher 层写回 `perf.duration_sec`，
    // 这里把它作为目标时长；若视频帧窗更短则保留帧窗长度，由侧车记录差异。
    let target_ms = perf
        .map(|p| (p.duration_sec.max(0.0) * 1000.0).round() as u32)
        .filter(|v| *v >= 500);
    let trimmed_frames = trim_frames_to_actual_round(frames, target_ms);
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
    // 仅注入纯客观灵敏度硬件元数据（DPI / 灵敏度 / cm/360° / 实测回归 R²），绝不写入任何主观评分
    let base_dpi = sensitivity_meta
        .map(|s| s.dpi)
        .filter(|&d| (100..=32000).contains(&d))
        .unwrap_or(800);
    let end_ini = probe_live_ini_cm360(game_dir, base_dpi);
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
    let empirical = estimate_empirical_yaw_from_frames(effective_frames, base_dpi);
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
    if let Some(ref mut m) = final_sens {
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

    let now_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Group by date folder (UTC date from epoch)
    let days = now_epoch / 86400;
    let date_folder = format_epoch_date(days);
    let dir = sessions_dir.join(date_folder);
    let _ = fs::create_dir_all(&dir);

    let scen = sanitize_filename(&report.session_meta.scenario_name);
    let file_stem = format!("{}_{}", scen, now_epoch);
    let out_path = dir.join(format!("{}.json", file_stem));
    let replay_name = format!("{}.replay.json", file_stem);

    // 任务包 G：回放侧车与主报告同目录、同 stem；主报告只存相对文件名，保持 <50 KB 与
    // `schema_version = "1.0.0"` 兼容（旧消费端忽略未知字段）。
    let replay_payload: Option<(String, usize)> = if record_replay {
        let start_utc_ms = parse_iso8601_epoch_ms(&report.session_meta.timestamp_utc)
            .map(|v| v as i64)
            .unwrap_or_else(|| {
                (now_epoch as i64)
                    .saturating_sub((report.session_meta.duration_sec * 1000.0) as i64)
            });
        build_replay_json_with_target_duration(
            effective_frames,
            &report.session_meta.scenario_name,
            start_utc_ms,
            report.is_beam_tracking_session,
            target_ms,
        )
    } else {
        None
    };
    if replay_payload.is_some() {
        report.replay_file = Some(replay_name.clone());
    }

    let json_str = serde_json::to_string(&report).ok()?;
    fs::write(&out_path, &json_str).ok()?;

    let mut replay_size_kb = 0.0;
    if let Some((replay_json, replay_bytes)) = replay_payload {
        let replay_path = dir.join(&replay_name);
        if fs::write(&replay_path, &replay_json).is_ok() {
            replay_size_kb = replay_bytes as f64 / 1024.0;
        } else {
            // 侧车落盘失败时摘掉引用，避免主报告指向不存在的文件
            report.replay_file = None;
            if let Ok(fallback_json) = serde_json::to_string(&report) {
                let _ = fs::write(&out_path, fallback_json);
            }
        }
    }

    println!(
        "[Exporter] Saved {} ({:.1} KB, replay {:.1} KB) in {:.2} ms",
        out_path.display(),
        json_str.len() as f64 / 1024.0,
        replay_size_kb,
        t0.elapsed().as_secs_f64() * 1000.0
    );
    Some(out_path)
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

fn format_epoch_date(days_since_1970: u64) -> String {
    // Civil date from days since 1970-01-01 (Howard Hinnant algorithm)
    let z = days_since_1970 as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{:04}-{:02}-{:02}", year, m, d)
}

/// 对账诊断日志（任务包 A / 瓶颈 1）：追加写入 output/telemetry_reconcile.log。
/// windows_subsystem 下 println 输出不可见，关键边界事件落盘便于实机快速重开复盘。
/// 仅在状态跳变时写入（计数器重置、Bot 断流/恢复、perf 到达、帧窗决策、偏差告警），
/// 不做每帧写入，避免影响 500Hz 采样循环。
fn reconcile_log(data_root: &Path, msg: &str) {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let dir = data_root.join("output");
    let _ = fs::create_dir_all(&dir);
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("telemetry_reconcile.log"))
    {
        use std::io::Write;
        let _ = writeln!(f, "[{}] {}", format_epoch_ms_iso8601(now_ms), msg);
    }
}

fn spawn_collector_daemon(shared_state: Arc<Mutex<AppSharedState>>, data_root: PathBuf) {
    thread::Builder::new()
        .name("kovaaks-collector-500hz".to_string())
        .spawn(move || {
            let raw_acc = Arc::new(RawInputAccumulator::default());
            let _raw_thread = spawn_raw_input_thread(raw_acc.clone());
            let custom_game_dir = shared_state
                .lock()
                .ok()
                .map(|g| g.kovaaks_game_dir.clone())
                .filter(|p| !p.as_os_str().is_empty());
            let detected_game_dir = custom_game_dir.or_else(detect_kovaaks_game_dir);
            let mut perf_watcher = PerfWatcher::from_game_dir(detected_game_dir.as_deref());

            let timer = unsafe {
                CreateWaitableTimerExW(
                    null(),
                    null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS,
                )
            };

            loop {
                if let Ok(mut st) = shared_state.lock() {
                    st.status = CollectorStatus::WaitingForGame;
                }

                let proc = match ProcessHandle::attach() {
                    Ok(p) => p,
                    Err(_) => {
                        thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                };

                let globals = match scan_ue4_globals(&proc) {
                    Ok(g) => g,
                    Err(_) => {
                        thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                };

                let mut reflector = Ue4Reflector::new(globals);
                let cache_path = data_root.join("offsets_cache.json");
                let reg: OffsetRegistry = if cache_path.exists() {
                    fs::read_to_string(&cache_path)
                        .ok()
                        .and_then(|s| serde_json::from_str(&s).ok())
                        .unwrap_or_else(|| {
                            reflector.build_offset_registry(&proc).unwrap_or_default()
                        })
                } else {
                    match reflector.build_offset_registry(&proc) {
                        Ok(r) => {
                            let _ = fs::write(
                                &cache_path,
                                serde_json::to_string_pretty(&r).unwrap_or_default(),
                            );
                            r
                        }
                        Err(_) => {
                            thread::sleep(Duration::from_secs(2));
                            continue;
                        }
                    }
                };

                let mut sampler = MemorySampler::new(globals, reg);
                let daemon_start_ticks = sampler.clock.now_ticks();
                // 墙钟锚点（任务包 H）：帧的 `timestamp_ms` 是「启动以来的单调毫秒」，
                // 叠加该锚点即可换算为 Unix epoch 毫秒，供 `.perf` 与帧窗做时间轴配对。
                let daemon_start_epoch_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let mut last_perf_poll_ticks = daemon_start_ticks;
                let mut last_ui_sync_ticks = daemon_start_ticks;
                let mut last_activity_ticks: Option<i64> = None;
                let mut challenge_start_ticks: Option<i64> = None;
                // 开局 weaponsettings.ini 物理 cm/360° 快照，用于终局比对是否局中修改过灵敏度
                let mut challenge_start_cm360: Option<f32> = None;
                let mut prev_shots_fired: u32 = 0;
                let mut prev_cam_rot: [f32; 3] = [0.0; 3];
                let mut has_prev_rot = false;
                // 暂存队列（任务包 A）：快速重开可能连续产生多个待对账回合，用队列替代单一 Option。
                // 任务包 H：元素升级为「帧 + 墙钟时间窗 + 计数器跨度」的结构化候选，
                // 使 `.perf` 到达时可按「时间邻近 + 开火数亲和度」择取，而不是盲目取队首。
                let mut pending_completed_frames: VecDeque<CompletedRoundFrames> = VecDeque::new();
                // 计数器回落确认状态机（任务包 H）：回落需持续 30ms 才判定为真实重置，
                // 期间恢复则判定为单帧误读，避免把同一局切碎成数十帧的短窗。
                let mut counter_drop_guard = CounterDropGuard::default();
                let mut prev_bots_count = 0u8;

                while proc.is_alive() {
                    let now_ticks = sampler.clock.now_ticks();
                    let mono_ms = sampler.clock.ticks_to_ms(now_ticks - daemon_start_ticks);

                    let mut cur_bots_count = 0u8;
                    let mut cur_shots_fired = 0u32;
                    let mut cur_shots_hit = 0u32;

                    if let Some(frame) =
                        sampler.sample_single_frame(&proc, &mut reflector, &raw_acc, mono_ms)
                    {
                        cur_bots_count = frame.active_bots_count;
                        cur_shots_fired = frame.shots_fired_total;
                        cur_shots_hit = frame.shots_hit_total;

                        // 计数器回落可能是「真实的回合重置」，也可能是单帧误读抖动。
                        // 任务包 H：交由 CounterDropGuard 判定——回落持续超过确认窗口才切分回合，
                        // 期间恢复则判定为抖动并保持本回合完整（对应 4.6 的 45 帧短窗截断现象）。
                        match counter_drop_guard.observe(
                            frame.timestamp_ms,
                            frame.shots_fired_total,
                            prev_shots_fired,
                        ) {
                            CounterDropOutcome::Idle | CounterDropOutcome::Pending => {}
                            CounterDropOutcome::Recovered { prev_value } => {
                                reconcile_log(
                                    &data_root,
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
                                if !sampler.ring_buffer.is_empty() {
                                    let drained = sampler.ring_buffer.drain_to_vec();
                                    // 只把「严格早于回落发生时刻」的帧归入上一回合；reset_t_ms 自身是计数器
                                    // 已回落的那一帧（shots_fired_total 已归零），与后续帧同属新回合，
                                    // 按原顺序推回环形缓冲，避免上一回合末尾混入 0 值且避免新回合丢开局帧。
                                    let (completed, next_round) =
                                        split_frames_at_reset(drained, reset_t_ms);
                                    let next_round_len = next_round.len();
                                    for f in next_round {
                                        sampler.ring_buffer.push(f);
                                    }
                                    if !completed.is_empty() {
                                        let candidate = CompletedRoundFrames::new(
                                            now_ticks,
                                            completed,
                                            daemon_start_epoch_ms,
                                        );
                                        let candidate_frames = candidate.frames.len();
                                        let candidate_span = candidate.counter_fired_span;
                                        reconcile_log(
                                            &data_root,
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
                                            reconcile_log(&data_root, "暂存队列超过上限 3，丢弃最旧回合");
                                        }
                                    } else {
                                        reconcile_log(
                                            &data_root,
                                            &format!(
                                                "计数器重置 {}→{}：无有效帧可暂存（回填新回合 {} 帧）",
                                                prev_value, frame.shots_fired_total, next_round_len
                                            ),
                                        );
                                    }
                                }
                                challenge_start_ticks = Some(now_ticks);
                                let cur_dpi = shared_state
                                    .lock()
                                    .ok()
                                    .and_then(|st| st.sensitivity_meta.as_ref().map(|s| s.dpi))
                                    .unwrap_or(800);
                                challenge_start_cm360 =
                                    probe_live_ini_cm360(detected_game_dir.as_deref(), cur_dpi)
                                        .map(|x| x.0);
                            }
                        }

                        // Bot 断流/恢复诊断（瓶颈 1 根因排查）：遥测帧仅在 active_bots_count>0
                        // 时入缓冲，中途 Bot 句柄丢失会造成帧窗截断（如 57/64 vs 97/105 案例），
                        // 这里记录跳变便于实机定位上游采样问题。
                        if prev_bots_count > 0 && cur_bots_count == 0 {
                            reconcile_log(
                                &data_root,
                                &format!(
                                    "Bot 断流：{}→0（当前累计开火 {}，ring {} 帧）",
                                    prev_bots_count,
                                    cur_shots_fired,
                                    sampler.ring_buffer.len()
                                ),
                            );
                        } else if prev_bots_count == 0 && cur_bots_count > 0 {
                            reconcile_log(
                                &data_root,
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
                        let shots_changed = frame.shots_fired_total != prev_shots_fired;
                        if frame.active_bots_count > 0 && (rot_moved || shots_changed) {
                            last_activity_ticks = Some(now_ticks);
                        }
                        prev_cam_rot = frame.cam_rot;
                        has_prev_rot = true;
                        prev_shots_fired = frame.shots_fired_total;

                        if frame.active_bots_count > 0 {
                            if challenge_start_ticks.is_none() {
                                challenge_start_ticks = Some(now_ticks);
                                let cur_dpi = shared_state
                                    .lock()
                                    .ok()
                                    .and_then(|st| st.sensitivity_meta.as_ref().map(|s| s.dpi))
                                    .unwrap_or(800);
                                challenge_start_cm360 =
                                    probe_live_ini_cm360(detected_game_dir.as_deref(), cur_dpi)
                                        .map(|x| x.0);
                            }
                            sampler.ring_buffer.push(frame);
                        } else {
                            challenge_start_ticks = None;
                        }
                    }

                    // Update UI status every ~250ms (wake UI immediately when challenge pauses/ends or Alt-Tabbed)
                    if sampler.clock.ticks_to_ms(now_ticks - last_ui_sync_ticks) >= 250.0 {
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
                        }
                    }

                    // Poll for newly completed .perf / Stats.csv every ~250ms based on monotonic QPC clock
                    if sampler.clock.ticks_to_ms(now_ticks - last_perf_poll_ticks) >= 250.0 {
                        last_perf_poll_ticks = now_ticks;
                        // 任务包 A：poll_new_summary 现按时间顺序返回全部新回合，逐个对账导出，
                        // 快速重开时不再丢弃较早回合的 .perf。
                        for perf_summary in perf_watcher.poll_new_summary() {
                            if let Ok(mut st) = shared_state.lock() {
                                st.status = CollectorStatus::Exporting;
                            }
                            reconcile_log(
                                &data_root,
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
                                    &data_root,
                                    &format!(
                                        "暂存队列淘汰过期回合 {} 个（剩余 {}）",
                                        pruned,
                                        pending_completed_frames.len()
                                    ),
                                );
                            }
                            let perf_end = perf_end_epoch_ms(&perf_summary);
                            let selected_idx = {
                                let candidates = pending_completed_frames.make_contiguous();
                                select_round_index_for_perf(
                                    candidates,
                                    perf_summary.official_shots_fired,
                                    perf_end,
                                    now_epoch_ms,
                                )
                            };
                            if !pending_completed_frames.is_empty() {
                                let spans: Vec<String> = pending_completed_frames
                                    .iter()
                                    .map(|c| format!("span={}", c.counter_fired_span))
                                    .collect();
                                let chosen = match selected_idx {
                                    Some(i) => format!(
                                        "第 {} 个候选（span={}）",
                                        i + 1,
                                        pending_completed_frames[i].counter_fired_span
                                    ),
                                    None => "无（改用 ring）".to_string(),
                                };
                                reconcile_log(
                                    &data_root,
                                    &format!(
                                        "帧窗配对：候选 {} 个（{}，官方 {}）→ 选择 {}",
                                        pending_completed_frames.len(),
                                        spans.join(" / "),
                                        perf_summary.official_shots_fired,
                                        chosen
                                    ),
                                );
                            }

                            let selected =
                                selected_idx.and_then(|i| pending_completed_frames.remove(i));
                            let mut frames = if let Some(candidate) = selected {
                                let age_ms =
                                    sampler.clock.ticks_to_ms(now_ticks - candidate.queued_ticks);
                                let queued_ticks = candidate.queued_ticks;
                                let stashed = candidate.frames;
                                if stash_matches_perf(
                                    &stashed,
                                    age_ms,
                                    perf_summary.official_shots_fired,
                                ) {
                                    reconcile_log(
                                        &data_root,
                                        &format!(
                                            "帧窗决策：stash 直接匹配（{} 帧，年龄 {:.0}ms）",
                                            stashed.len(),
                                            age_ms
                                        ),
                                    );
                                    stashed
                                } else {
                                    // stash 未直接匹配：排空 ring 后交由纯函数决策
                                    // （连续合并 / ring 匹配 / stash 最优 / 过期丢弃）。
                                    let ring_frames = sampler.ring_buffer.drain_to_vec();
                                    let pick = pick_frames_for_perf(
                                        Some((age_ms, stashed)),
                                        ring_frames,
                                        perf_summary.official_shots_fired,
                                    );
                                    // 未选用的 ring 帧按原顺序推回缓冲，留给下一回合
                                    for f in pick.ring_leftover {
                                        sampler.ring_buffer.push(f);
                                    }
                                    // 未采用的本候选回填队列，等待后续到达的 .perf 配对
                                    match pick.unused_stash {
                                        Some(unused) if !unused.is_empty() => {
                                            let refill = CompletedRoundFrames::new(
                                                queued_ticks,
                                                unused,
                                                daemon_start_epoch_ms,
                                            );
                                            let refill_span = refill.counter_fired_span;
                                            insert_round_sorted(
                                                &mut pending_completed_frames,
                                                refill,
                                            );
                                            // 回填同样受队列上限约束，防止无限增长
                                            while pending_completed_frames.len() > 3 {
                                                pending_completed_frames.pop_front();
                                                reconcile_log(
                                                    &data_root,
                                                    "暂存队列超过上限 3，丢弃最旧回合",
                                                );
                                            }
                                            reconcile_log(
                                                &data_root,
                                                &format!(
                                                    "帧窗决策：{}，候选 span={} 回填队列（导出 {} 帧，span={}，官方 {}）",
                                                    pick.reason,
                                                    refill_span,
                                                    pick.frames.len(),
                                                    span_shots(&pick.frames),
                                                    perf_summary.official_shots_fired
                                                ),
                                            );
                                        }
                                        _ => {
                                            reconcile_log(
                                                &data_root,
                                                &format!(
                                                    "帧窗决策：{}（导出 {} 帧，span={}，官方 {}）",
                                                    pick.reason,
                                                    pick.frames.len(),
                                                    span_shots(&pick.frames),
                                                    perf_summary.official_shots_fired
                                                ),
                                            );
                                        }
                                    }
                                    pick.frames
                                }
                            } else {
                                let drained = sampler.ring_buffer.drain_to_vec();
                                // 若当前正处于 30ms 回落确认窗口内（下一局已开局归零、但尚未 Confirmed），
                                // 须把 `>= pending_t` 的新回合帧按原序推回缓冲并复位状态机，避免上一局尾部混入 0 计数帧。
                                if let Some(pending_t) = counter_drop_guard.pending_reset_t_ms() {
                                    let (completed, next_round) =
                                        split_frames_at_reset(drained, pending_t);
                                    for f in next_round {
                                        sampler.ring_buffer.push(f);
                                    }
                                    counter_drop_guard.clear();
                                    completed
                                } else {
                                    drained
                                }
                            };

                            // Slice to challenge duration and normalize timestamps to start at 0.0ms
                            if frames.len() >= 2 {
                                let target_dur_ms = if perf_summary.duration_sec > 0.0 {
                                    perf_summary.duration_sec * 1000.0
                                } else {
                                    60_000.0
                                };
                                if let Some(first_max_idx) = frames
                                    .iter()
                                    .rposition(|f| f.shots_fired_total > 0)
                                    .and_then(|last_idx| {
                                        let max_shots = frames[last_idx].shots_fired_total;
                                        frames
                                            .iter()
                                            .position(|f| f.shots_fired_total == max_shots)
                                    })
                                {
                                    let t_max = frames[first_max_idx].timestamp_ms;
                                    let t_last = frames[frames.len() - 1].timestamp_ms;
                                    if t_last - t_max > 1500.0 {
                                        let end_idx = (first_max_idx + 125).min(frames.len());
                                        frames.truncate(end_idx);
                                    }
                                }
                                if let Some(last_t) = frames.last().map(|f| f.timestamp_ms) {
                                    // 精确按 `.perf` 官方时长裁齐帧窗：不再额外保留 250ms 头部宽容度，
                                    // 使回放侧车 duration_ms 与官方 60.0s / 30.0s 的偏差稳定在 ±16ms 内。
                                    let cutoff_t = last_t - target_dur_ms;
                                    if let Some(start_idx) =
                                        frames.iter().position(|f| f.timestamp_ms >= cutoff_t)
                                    {
                                        if start_idx > 0 {
                                            frames.drain(0..start_idx);
                                        }
                                    }
                                }
                                if let Some(t0) = frames.first().map(|f| f.timestamp_ms) {
                                    for f in &mut frames {
                                        f.timestamp_ms -= t0;
                                    }
                                }
                            }

                            challenge_start_ticks = None;
                            last_activity_ticks = None;
                            let run_start_cm = challenge_start_cm360.take();

                            // 对账偏差告警：切片后遥测开火增量与官方偏差超过 ±1 时落盘记录，
                            // 便于实机快速重开验收时定位残余边界问题。
                            let tel_span = span_shots(&frames);
                            if tel_span.abs_diff(perf_summary.official_shots_fired) > 1 {
                                reconcile_log(
                                    &data_root,
                                    &format!(
                                        "对账偏差告警：遥测 span={} vs 官方 {}（{}）",
                                        tel_span,
                                        perf_summary.official_shots_fired,
                                        perf_summary.scenario_name
                                    ),
                                );
                            }

                            if !frames.is_empty() {
                                let target_sessions_dir =
                                    resolve_active_sessions_dir(&shared_state, &data_root);
                                let sens_meta = shared_state
                                    .lock()
                                    .ok()
                                    .and_then(|st| st.sensitivity_meta.clone());
                                if let Some(saved_path) = save_session_report_json(
                                    &target_sessions_dir,
                                    &frames,
                                    Some(&perf_summary),
                                    sens_meta.as_ref(),
                                    detected_game_dir.as_deref(),
                                    run_start_cm,
                                    true,
                                ) {
                                    reconcile_log(
                                        &data_root,
                                        &format!("导出完成：{}", saved_path.display()),
                                    );
                                    if let Ok(mut st) = shared_state.lock() {
                                        st.latest_exported_session = Some(saved_path);
                                        st.status = CollectorStatus::IdleInMenu;
                                    }
                                }
                            } else if let Ok(mut st) = shared_state.lock() {
                                st.status = CollectorStatus::IdleInMenu;
                            }
                        }
                    }

                    // 2.0ms (500Hz) high-resolution wait
                    if timer != 0 {
                        let wait_100ns: i64 = -19_000; // 1.9ms
                        unsafe {
                            SetWaitableTimer(timer, &wait_100ns, 0, None, null(), 0);
                            WaitForSingleObject(timer, 3);
                        }
                    } else {
                        thread::sleep(Duration::from_millis(2));
                    }
                }
            }
        })
        .expect("Failed to spawn collector daemon");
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
    let reg: OffsetRegistry = if cache_path.exists() {
        serde_json::from_str(&fs::read_to_string(&cache_path).unwrap()).unwrap()
    } else {
        reflector.build_offset_registry(&proc).unwrap()
    };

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
    if let Some(path) =
        save_session_report_json(&live_sessions_dir, &frames, Some(&perf), None, None, None, false)
    {
        println!(
            "[OK] Live session exported to: {}\n  Frames: {}, Avg Tick Read: {:.2} μs, Avg Jitter: {:.4} ms",
            path.display(),
            stats.frames_captured,
            stats.avg_tick_read_us,
            stats.avg_interval_jitter_ms
        );
    }
}

/// 监听窗口创建与二次启动唤醒事件：
/// 1. 首次找到窗口后自动设置原生深色标题栏，并根据 `start_minimized` 决定正常显示或最小化驻留；
/// 2. 通过 `SHOW_WINDOW_EVENT_NAME` 阻塞等待用户二次双击唤醒信号，收到后立刻恢复到前台。
fn spawn_window_show_enforcer(start_minimized: bool) {
    thread::Builder::new()
        .name("kovaaks-window-show".to_string())
        .spawn(move || {
            let ev_name: Vec<u16> = SHOW_WINDOW_EVENT_NAME.encode_utf16().collect();
            let show_ev = unsafe { CreateEventW(null(), 0, 0, ev_name.as_ptr()) };
            let title: Vec<u16> = MAIN_WINDOW_TITLE.encode_utf16().collect();

            for _ in 0..35 {
                thread::sleep(Duration::from_millis(100));
                let hwnd = unsafe { FindWindowW(null(), title.as_ptr()) };
                if hwnd != 0 {
                    enable_dark_title_bar(hwnd);
                    unsafe {
                        if start_minimized {
                            ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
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
                    let wait = unsafe { WaitForSingleObject(show_ev, INFINITE_WAIT) };
                    if wait != 0 {
                        break;
                    }
                    let hwnd = unsafe { FindWindowW(null(), title.as_ptr()) };
                    if hwnd != 0 {
                        enable_dark_title_bar(hwnd);
                        unsafe {
                            ShowWindow(hwnd, SW_RESTORE);
                            ShowWindow(hwnd, SW_SHOWNORMAL);
                            SetForegroundWindow(hwnd);
                        }
                    }
                }
                unsafe {
                    CloseHandle(show_ev);
                }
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
            ..Default::default()
        }));
        spawn_collector_daemon(shared_state.clone(), data_root.clone());

        if headless {
            println!("=== KovaaK's Route 3 Telemetry Daemon running (--launch --headless) ===");
            let code = child.wait().map(|s| s.code().unwrap_or(0)).unwrap_or(0);
            std::process::exit(code);
        } else {
            spawn_window_show_enforcer(start_minimized);
            if let Err(e) = launch_gui(shared_state, sessions_dir) {
                eprintln!("[GUI Error] {}", e);
            }
            let code = child.wait().map(|s| s.code().unwrap_or(0)).unwrap_or(0);
            std::process::exit(code);
        }
    }

    let Some(_guard) = acquire_single_instance() else {
        if !start_minimized {
            signal_existing_instance_to_show();
        }
        println!("KovaaK's Route 3 Telemetry Engine is already running.");
        return;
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
        ..Default::default()
    }));
    spawn_collector_daemon(shared_state.clone(), data_root);

    if headless {
        println!("=== KovaaK's Route 3 Telemetry Daemon running in Headless Mode ===");
        loop {
            thread::sleep(Duration::from_secs(10));
        }
    }

    spawn_window_show_enforcer(start_minimized);
    if let Err(e) = launch_gui(shared_state, sessions_dir) {
        eprintln!("[GUI Error] {}", e);
    }
}
