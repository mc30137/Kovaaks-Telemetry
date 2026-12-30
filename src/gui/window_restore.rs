//! 主窗口最小化/托盘唤醒状态守卫与异常塌缩尺寸自愈模块（`src/gui/window_restore.rs`）。
//!
//! 解决 `eframe 0.28` + `winit 0.29` 在 Windows 下的两类窗口恢复故障：
//! 1. 最小化期间 `WINDOWPLACEMENT.rcNormalPosition` 塌缩为极小矩形（如 `22×56`，即 `0×0` 客户区），
//!    导致点击任务栏图标只还原出不可见的空边框点；
//! 2. 跨线程 `ShowWindow` 或托盘唤醒未同步 `ViewportCommand::Minimized(false)`，
//!    导致 `focus_window()` 因 `is_minimized == true` 忽略前置激活请求。

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use eframe::egui;

use super::app::{MonitorControl, SHOW_REQ_FOREGROUND, SHOW_REQ_NONE};

/// 主窗口标题（单源常量，供 `ViewportBuilder`、进程内句柄查找与单实例唤醒共用）。
pub const MAIN_WINDOW_TITLE: &str = "KovaaK's Aim Telemetry Coach";
/// 带末尾 NUL 的主窗口标题，供 Win32 `FindWindowW` 使用。
pub const MAIN_WINDOW_TITLE_NUL: &str = "KovaaK's Aim Telemetry Coach\0";

/// 默认窗口客户区宽度（逻辑像素）。
pub const DEFAULT_WINDOW_INNER_W: f32 = 1360.0;
/// 默认窗口客户区高度（逻辑像素）。
pub const DEFAULT_WINDOW_INNER_H: f32 = 840.0;
/// 最小窗口客户区宽度（逻辑像素）。
pub const MIN_WINDOW_INNER_W: f32 = 960.0;
/// 最小窗口客户区高度（逻辑像素）。
pub const MIN_WINDOW_INNER_H: f32 = 620.0;

/// 判定外框塌缩的逻辑像素下限（低于最小窗口 `960×620`，不会误伤窄屏/半屏贴靠）。
const MIN_VALID_OUTER_W_LOGICAL: f32 = 480.0;
const MIN_VALID_OUTER_H_LOGICAL: f32 = 320.0;

/// 视口异常尺寸修复节流间隔，避免在过渡帧反复下发 `ViewportCommand::InnerSize`。
const SIZE_REPAIR_COOLDOWN: Duration = Duration::from_millis(300);

/// 跨平台整数窗口矩形（物理像素，右/下边为开区间）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl WindowRect {
    #[inline]
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    #[inline]
    pub const fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    #[inline]
    pub const fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    /// 计算与另一矩形的交集宽高（无交集时对应维度为 `0`）。
    #[inline]
    pub fn intersection_size(self, other: Self) -> (i32, i32) {
        let il = self.left.max(other.left);
        let it = self.top.max(other.top);
        let ir = self.right.min(other.right);
        let ib = self.bottom.min(other.bottom);
        (ir.saturating_sub(il).max(0), ib.saturating_sub(it).max(0))
    }

    #[inline]
    fn offset(self, dx: i32, dy: i32) -> Self {
        Self::new(
            self.left.saturating_add(dx),
            self.top.saturating_add(dy),
            self.right.saturating_add(dx),
            self.bottom.saturating_add(dy),
        )
    }
}

fn dpi_scale(dpi: u32) -> f32 {
    (dpi.max(96) as f32) / 96.0
}

fn min_valid_outer_size(work_area: WindowRect, dpi: u32) -> (i32, i32) {
    let scale = dpi_scale(dpi);
    let min_w = ((MIN_VALID_OUTER_W_LOGICAL * scale).round() as i32).min(work_area.width().max(1));
    let min_h = ((MIN_VALID_OUTER_H_LOGICAL * scale).round() as i32).min(work_area.height().max(1));
    (min_w, min_h)
}

/// 判断窗口外框是否已塌缩为极小值或跑出可见工作区。
pub fn is_collapsed_or_offscreen(rect: WindowRect, work_area: WindowRect, dpi: u32) -> bool {
    let (min_w, min_h) = min_valid_outer_size(work_area, dpi);
    if rect.width() < min_w || rect.height() < min_h {
        return true;
    }
    let min_vis_w = 120.min(work_area.width().max(1));
    let min_vis_h = 80.min(work_area.height().max(1));
    let (iw, ih) = rect.intersection_size(work_area);
    if iw < min_vis_w || ih < min_vis_h {
        return true;
    }
    rect.top < work_area.top.saturating_sub(16) || rect.top > work_area.bottom.saturating_sub(60)
}

fn clamp_origin_into_work_area(left: i32, top: i32, w: i32, h: i32, work_area: WindowRect) -> WindowRect {
    let max_left = work_area.right.saturating_sub(w).max(work_area.left);
    let max_top = work_area.bottom.saturating_sub(h).max(work_area.top);
    let x = left.clamp(work_area.left, max_left);
    let y = top.clamp(work_area.top, max_top);
    WindowRect::new(x, y, x.saturating_add(w), y.saturating_add(h))
}

/// 计算修复后的屏幕坐标正常矩形；若当前矩形健康则返回 `None`，避免打扰用户布局。
pub fn compute_repaired_normal_rect(
    current: WindowRect,
    work_area: WindowRect,
    last_good: Option<WindowRect>,
    dpi: u32,
) -> Option<WindowRect> {
    if !is_collapsed_or_offscreen(current, work_area, dpi) {
        return None;
    }

    let (min_w, min_h) = min_valid_outer_size(work_area, dpi);
    let work_w = work_area.width().max(1);
    let work_h = work_area.height().max(1);
    let collapsed = current.width() < min_w || current.height() < min_h;

    if collapsed {
        if let Some(good) = last_good {
            if good.width() >= min_w && good.height() >= min_h {
                let w = good.width().min(work_w);
                let h = good.height().min(work_h);
                return Some(clamp_origin_into_work_area(good.left, good.top, w, h, work_area));
            }
        }
        let scale = dpi_scale(dpi);
        let default_w = ((DEFAULT_WINDOW_INNER_W * scale).round() as i32 + 24).min(work_w);
        let default_h = ((DEFAULT_WINDOW_INNER_H * scale).round() as i32 + 60).min(work_h);
        let left = work_area
            .left
            .saturating_add(work_w.saturating_sub(default_w) / 2);
        let top = work_area
            .top
            .saturating_add(work_h.saturating_sub(default_h) / 2);
        return Some(WindowRect::new(
            left,
            top,
            left.saturating_add(default_w),
            top.saturating_add(default_h),
        ));
    }

    // 尺寸健康但跑出屏幕：保留当前宽高（钳制到工作区）并拉回工作区内。
    let w = current.width().min(work_w);
    let h = current.height().min(work_h);
    Some(clamp_origin_into_work_area(
        current.left,
        current.top,
        w,
        h,
        work_area,
    ))
}

const TRAY_MAXIMIZED: &str = "main-window-maximized-before-tray";

pub(super) fn hide_to_tray(ctx: &egui::Context) {
    // WM_SIZE 会在最小化时清除 winit 的最大化标记，保留本次隐藏前的状态。
    let maximized = ctx.input(|i| i.viewport().maximized == Some(true));
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(TRAY_MAXIMIZED), maximized));
    // QA-BUG-039：视口命令本身也会排入重绘。先让 IsIconic 为真再 SW_HIDE，
    // eframe 0.28 才会移除到期项，否则会一直 Poll 等待隐藏窗口的 WM_PAINT。
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
}

/// 统一处理托盘/二次启动唤醒请求与非最小化塌缩视口保护。
///
/// 返回 `true` 表示本帧触发了异常视口尺寸自愈，调用方可按需同步原生 `WINDOWPLACEMENT`。
pub fn handle_wake_and_viewport_guard(
    ctx: &egui::Context,
    monitor: &MonitorControl,
    hidden_in_tray: &mut bool,
    last_size_repair_at: &mut Option<Instant>,
) -> bool {
    let wake_req = monitor
        .show_window_request
        .swap(SHOW_REQ_NONE, Ordering::AcqRel);
    if wake_req != SHOW_REQ_NONE {
        let was_maximized = ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::new(TRAY_MAXIMIZED)));
        *hidden_in_tray = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        // winit 0.29 中 focus_window() 遇到最小化会直接忽略，显式发出 Minimized(false) 确保同步还原。
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        if was_maximized == Some(true) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        }
        if wake_req == SHOW_REQ_FOREGROUND {
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        // 此帧输入可能仍是最小化过渡期的零尺寸，等还原命令生效再检查。
        return false;
    }

    if *hidden_in_tray {
        return false;
    }

    let (minimized, inner_size) = ctx.input(|i| {
        let vp = i.viewport();
        (vp.minimized.unwrap_or(false), vp.inner_rect.map(|r| r.size()))
    });
    if minimized {
        return false;
    }
    let Some(size) = inner_size else {
        return false;
    };
    if size.x >= MIN_VALID_OUTER_W_LOGICAL && size.y >= MIN_VALID_OUTER_H_LOGICAL {
        return false;
    }

    let cooldown_ok = last_size_repair_at
        .as_ref()
        .is_none_or(|last| last.elapsed() >= SIZE_REPAIR_COOLDOWN);
    if !cooldown_ok {
        return false;
    }

    *last_size_repair_at = Some(Instant::now());
    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
        DEFAULT_WINDOW_INNER_W,
        DEFAULT_WINDOW_INNER_H,
    )));
    true
}

#[cfg(windows)]
mod win_impl {
    use std::mem::{size_of, zeroed};
    use std::ptr::null;
    use std::sync::{Mutex, OnceLock};

    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromRect, MonitorFromWindow, MONITORINFO,
        MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
    };
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FindWindowW, GetWindowPlacement, GetWindowRect, GetWindowTextW,
        GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
        SetForegroundWindow, SetWindowPlacement, SetWindowPos, ShowWindow, SWP_NOACTIVATE,
        SWP_NOZORDER, SW_HIDE, SW_RESTORE, SW_SHOWMAXIMIZED, SW_SHOWMINNOACTIVE, SW_SHOWNA,
        SW_SHOWNORMAL, SW_SHOWNOACTIVATE, WINDOWPLACEMENT,
    };

    use super::{
        compute_repaired_normal_rect, is_collapsed_or_offscreen, WindowRect, MAIN_WINDOW_TITLE,
        MAIN_WINDOW_TITLE_NUL,
    };

    type GetDpiForWindowFn = unsafe extern "system" fn(HWND) -> u32;

    static LAST_GOOD_NORMAL_RECT: Mutex<Option<WindowRect>> = Mutex::new(None);
    static GET_DPI_FOR_WINDOW: OnceLock<Option<GetDpiForWindowFn>> = OnceLock::new();

    #[inline]
    fn from_win_rect(r: RECT) -> WindowRect {
        WindowRect::new(r.left, r.top, r.right, r.bottom)
    }

    #[inline]
    fn to_win_rect(r: WindowRect) -> RECT {
        RECT {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }

    fn query_window_dpi(hwnd: HWND) -> u32 {
        let get_dpi = *GET_DPI_FOR_WINDOW.get_or_init(|| {
            let user32: Vec<u16> = "user32.dll\0".encode_utf16().collect();
            // SAFETY: UTF-16 模块名以 NUL 结尾且在调用期间有效；user32 在当前进程始终加载，借用模块句柄不释放。
            let hmod = unsafe { GetModuleHandleW(user32.as_ptr()) };
            if hmod == 0 {
                return None;
            }
            // SAFETY: 静态导出名以 NUL 结尾；仅在返回 Some 时按 GetDpiForWindow 系统 ABI 转换并缓存。
            let proc_addr = unsafe { GetProcAddress(hmod, c"GetDpiForWindow".as_ptr().cast()) }?;
            // SAFETY: user32.dll 导出的 GetDpiForWindow 接收 HWND 返回 UINT，与 x64 system ABI 一致。
            Some(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, GetDpiForWindowFn>(proc_addr) })
        });
        let Some(func) = get_dpi else {
            return 96;
        };
        // SAFETY: hwnd 为当前被检视的窗口句柄，失败时返回 0。
        let dpi = unsafe { func(hwnd) };
        if dpi == 0 {
            96
        } else {
            dpi
        }
    }

    fn primary_workspace_offset() -> (i32, i32) {
        let probe = RECT {
            left: 0,
            top: 0,
            right: 1,
            bottom: 1,
        };
        // SAFETY: probe 在栈上有效；MONITOR_DEFAULTTOPRIMARY 保证返回主屏句柄或 0。
        let hmon = unsafe { MonitorFromRect(&probe, MONITOR_DEFAULTTOPRIMARY) };
        if hmon == 0 {
            return (0, 0);
        }
        // SAFETY: MONITORINFO 为纯整数结构体，全零初始化后设置精确 cbSize。
        let mut mi: MONITORINFO = unsafe { zeroed() };
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        // SAFETY: hmon 有效且 mi 可写、cbSize 精确匹配。
        if unsafe { GetMonitorInfoW(hmon, &mut mi) } == 0 {
            return (0, 0);
        }
        (
            mi.rcWork.left - mi.rcMonitor.left,
            mi.rcWork.top - mi.rcMonitor.top,
        )
    }

    fn monitor_work_area_for_rect(screen_rect: WindowRect, hwnd: HWND) -> WindowRect {
        let rc = to_win_rect(screen_rect);
        // SAFETY: rc 在栈上有效；先按目标矩形就近选屏，失效时回退窗口所属或主屏。
        let mut hmon = unsafe { MonitorFromRect(&rc, MONITOR_DEFAULTTONEAREST) };
        if hmon == 0 {
            // SAFETY: hwnd 为被检查的顶层窗口句柄。
            hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY) };
        }
        if hmon == 0 {
            return WindowRect::new(0, 0, 1920, 1080);
        }
        // SAFETY: MONITORINFO 为纯整数结构体，全零初始化后设置精确 cbSize。
        let mut mi: MONITORINFO = unsafe { zeroed() };
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        // SAFETY: hmon 有效且 mi 可写、cbSize 精确匹配。
        if unsafe { GetMonitorInfoW(hmon, &mut mi) } == 0 {
            return WindowRect::new(0, 0, 1920, 1080);
        }
        from_win_rect(mi.rcWork)
    }

    /// 仅在当前进程内查找标题精确匹配的顶层主窗口句柄，避免误命中其他进程窗口。
    pub fn find_own_main_window() -> isize {
        struct SearchCtx {
            target_pid: u32,
            target_title: Vec<u16>,
            found: HWND,
        }

        // SAFETY: EnumWindows 在当前调用栈同步执行回调；lparam 指向本函数栈上的 SearchCtx。
        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let ctx = &mut *(lparam as *mut SearchCtx);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != ctx.target_pid {
                return 1;
            }
            let mut buf = [0u16; 128];
            let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if len > 0 && buf[..len as usize] == ctx.target_title[..] {
                ctx.found = hwnd;
                return 0;
            }
            1
        }

        let mut ctx = SearchCtx {
            target_pid: std::process::id(),
            target_title: MAIN_WINDOW_TITLE.encode_utf16().collect(),
            found: 0,
        };
        // SAFETY: ctx 存活至 EnumWindows 同步返回。
        unsafe {
            EnumWindows(Some(enum_cb), (&mut ctx as *mut SearchCtx) as LPARAM);
        }
        ctx.found as isize
    }

    /// 轻量校验缓存的本进程主窗口句柄是否仍然有效且标题匹配，避免周期轮询反复全桌面 EnumWindows。
    pub fn verify_own_main_window(hwnd_raw: isize) -> bool {
        if hwnd_raw == 0 {
            return false;
        }
        let hwnd = hwnd_raw as HWND;
        // SAFETY: 只读句柄有效性检查，无指针生命周期风险。
        if unsafe { IsWindow(hwnd) } == 0 {
            return false;
        }
        let mut pid = 0u32;
        // SAFETY: pid 在栈上有效。
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if pid != std::process::id() {
            return false;
        }
        let expected: Vec<u16> = MAIN_WINDOW_TITLE.encode_utf16().collect();
        let mut buf = [0u16; 128];
        // SAFETY: buf 在栈上有效，长度精确传入。
        let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        len > 0 && buf[..len as usize] == expected[..]
    }

    /// 跨进程查找主窗口句柄，供二次启动时唤醒既有单实例使用。
    pub fn find_any_main_window() -> isize {
        let title: Vec<u16> = MAIN_WINDOW_TITLE_NUL.encode_utf16().collect();
        // SAFETY: 类名为 null 匹配任意类；UTF-16 标题以 NUL 结尾且在调用期间存活。
        let hwnd = unsafe { FindWindowW(null(), title.as_ptr()) };
        hwnd as isize
    }

    /// 无全局状态版的窗口位置守卫（便于并行单测隔离验证，且不闪烁窗口）。
    ///
    /// 返回 `(是否执行了修复, 更新后的健康矩形缓存)`。
    pub(super) fn guard_window_placement_with_cache(
        hwnd_raw: isize,
        mut last_good: Option<WindowRect>,
    ) -> (bool, Option<WindowRect>) {
        if hwnd_raw == 0 {
            return (false, last_good);
        }
        let hwnd = hwnd_raw as HWND;
        // SAFETY: WINDOWPLACEMENT 为纯整数结构体，全零初始化后填入精确 length。
        let mut wp: WINDOWPLACEMENT = unsafe { zeroed() };
        wp.length = size_of::<WINDOWPLACEMENT>() as u32;
        // SAFETY: hwnd 为窗口句柄，wp 在栈上有效且 length 精确。
        if unsafe { GetWindowPlacement(hwnd, &mut wp) } == 0 {
            return (false, last_good);
        }

        let (off_x, off_y) = primary_workspace_offset();
        let screen_normal = from_win_rect(wp.rcNormalPosition).offset(off_x, off_y);
        let work_area = monitor_work_area_for_rect(screen_normal, hwnd);
        let dpi = query_window_dpi(hwnd);

        // SAFETY: 下列 Win32 查询函数只接收借用句柄，无指针生命周期风险。
        let (visible, iconic, zoomed) = unsafe {
            (
                IsWindowVisible(hwnd) != 0,
                IsIconic(hwnd) != 0,
                IsZoomed(hwnd) != 0,
            )
        };

        if let Some(repaired_screen) =
            compute_repaired_normal_rect(screen_normal, work_area, last_good, dpi)
        {
            wp.rcNormalPosition = to_win_rect(repaired_screen.offset(-off_x, -off_y));
            // Windows 对未最小化的隐藏窗口在 GetWindowPlacement 中返回 SW_SHOWNORMAL(1)，
            // 直接原样写回 SetWindowPlacement 会意外显示托盘隐藏窗口；按当前真实状态分流写回。
            let ok = if !visible {
                wp.showCmd = SW_HIDE as u32;
                // SAFETY: wp 仍有效且 length 精确；显式传入 SW_HIDE 静默更新 rcNormalPosition。
                unsafe { SetWindowPlacement(hwnd, &wp) != 0 }
            } else if iconic {
                wp.showCmd = SW_SHOWMINNOACTIVE as u32;
                // SAFETY: wp 仍有效且 length 精确；保持最小化且不抢焦点。
                unsafe { SetWindowPlacement(hwnd, &wp) != 0 }
            } else if zoomed {
                wp.showCmd = SW_SHOWMAXIMIZED as u32;
                // SAFETY: wp 仍有效且 length 精确；保持最大化并更新普通还原矩形。
                unsafe { SetWindowPlacement(hwnd, &wp) != 0 }
            } else {
                // SAFETY: 普通可见态直接复位外框尺寸与位置，不改 Z 序不抢焦点。
                unsafe {
                    SetWindowPos(
                        hwnd,
                        0,
                        repaired_screen.left,
                        repaired_screen.top,
                        repaired_screen.width(),
                        repaired_screen.height(),
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    ) != 0
                }
            };
            return (ok, last_good);
        }

        if visible && !iconic && !zoomed && wp.showCmd == SW_SHOWNORMAL as u32 {
            last_good = Some(screen_normal);
        }

        // 防御 winit 0.29 剥离 WS_MINIMIZE 导致的“可见非最小化却滞留 (-32000,-32000) 或极小框”幽灵态。
        if visible && !iconic && !zoomed {
            // SAFETY: RECT 为纯整数结构体。
            let mut live_win_rect: RECT = unsafe { zeroed() };
            // SAFETY: live_win_rect 在栈上有效。
            if unsafe { GetWindowRect(hwnd, &mut live_win_rect) } != 0 {
                let live_rect = from_win_rect(live_win_rect);
                if is_collapsed_or_offscreen(live_rect, work_area, dpi) {
                    // SAFETY: hwnd 为借用窗口句柄，将外框拉回已知健康的 screen_normal。
                    let ok = unsafe {
                        SetWindowPos(
                            hwnd,
                            0,
                            screen_normal.left,
                            screen_normal.top,
                            screen_normal.width(),
                            screen_normal.height(),
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        ) != 0
                    };
                    return (ok, last_good);
                }
            }
        }

        (false, last_good)
    }

    /// 守卫并自愈主窗口的 `WINDOWPLACEMENT.rcNormalPosition` 与实时外框矩形。
    pub fn guard_window_placement(hwnd: isize) -> bool {
        if hwnd == 0 {
            return false;
        }
        let cached = LAST_GOOD_NORMAL_RECT.lock().ok().and_then(|g| *g);
        let (repaired, updated) = guard_window_placement_with_cache(hwnd, cached);
        if updated != cached {
            if let Ok(mut guard) = LAST_GOOD_NORMAL_RECT.lock() {
                *guard = updated;
            }
        }
        repaired
    }

    /// 安全还原主窗口：先修复异常塌缩矩形，再按需还原/显示，最后复核实时外框。
    pub fn restore_main_window(hwnd_raw: isize, activate: bool) {
        if hwnd_raw == 0 {
            return;
        }
        let hwnd = hwnd_raw as HWND;
        guard_window_placement(hwnd_raw);

        // SAFETY: WINDOWPLACEMENT 为纯整数结构体，全零初始化后设置精确 length。
        let mut wp: WINDOWPLACEMENT = unsafe { zeroed() };
        wp.length = size_of::<WINDOWPLACEMENT>() as u32;
        // SAFETY: 查询窗口状态与 placement，句柄借用不转移所有权。
        let (iconic, visible, has_wp) = unsafe {
            (
                IsIconic(hwnd) != 0,
                IsWindowVisible(hwnd) != 0,
                GetWindowPlacement(hwnd, &mut wp) != 0,
            )
        };

        // SAFETY: 下列 ShowWindow / SetForegroundWindow 只接收借用句柄与整型标志，不涉及 Rust 指针。
        unsafe {
            if activate {
                if iconic {
                    // 使用 SW_RESTORE 保留 WPF_RESTORETOMAXIMIZED 语义，不把最大化窗降成普通窗。
                    ShowWindow(hwnd, SW_RESTORE);
                } else if !visible {
                    let cmd = if has_wp && wp.showCmd == SW_SHOWMAXIMIZED as u32 {
                        SW_SHOWMAXIMIZED
                    } else {
                        SW_SHOWNORMAL
                    };
                    ShowWindow(hwnd, cmd);
                }
                SetForegroundWindow(hwnd);
            } else if iconic {
                ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            } else if !visible {
                ShowWindow(hwnd, SW_SHOWNA);
            }
        }

        // 还原后复核：若仍处于可见、非最小化、非最大化却异常塌缩/离屏，则强制拉到有效矩形。
        // SAFETY: 查询窗口可见/最小化/最大化状态。
        let (visible_after, iconic_after, zoomed_after) = unsafe {
            (
                IsWindowVisible(hwnd) != 0,
                IsIconic(hwnd) != 0,
                IsZoomed(hwnd) != 0,
            )
        };
        if visible_after && !iconic_after && !zoomed_after {
            // SAFETY: RECT 与 WINDOWPLACEMENT 为纯整数结构体。
            let mut live_win_rect: RECT = unsafe { zeroed() };
            let mut wp_after: WINDOWPLACEMENT = unsafe { zeroed() };
            wp_after.length = size_of::<WINDOWPLACEMENT>() as u32;
            // SAFETY: 句柄与输出结构体均有效。
            if unsafe {
                GetWindowRect(hwnd, &mut live_win_rect) != 0
                    && GetWindowPlacement(hwnd, &mut wp_after) != 0
            } {
                let (off_x, off_y) = primary_workspace_offset();
                let screen_normal = from_win_rect(wp_after.rcNormalPosition).offset(off_x, off_y);
                let work_area = monitor_work_area_for_rect(screen_normal, hwnd);
                let dpi = query_window_dpi(hwnd);
                if is_collapsed_or_offscreen(from_win_rect(live_win_rect), work_area, dpi) {
                    let cached = LAST_GOOD_NORMAL_RECT.lock().ok().and_then(|g| *g);
                    let target =
                        compute_repaired_normal_rect(screen_normal, work_area, cached, dpi)
                            .unwrap_or(screen_normal);
                    let flags = SWP_NOZORDER | if activate { 0 } else { SWP_NOACTIVATE };
                    // SAFETY: hwnd 借用有效，target 宽高已按工作区钳制。
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            0,
                            target.left,
                            target.top,
                            target.width(),
                            target.height(),
                            flags,
                        );
                    }
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) mod test_helpers {
        use std::mem::{size_of, zeroed};
        use std::ptr::null;

        use windows_sys::Win32::Foundation::{HWND, RECT};
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetWindowPlacement, IsWindowVisible,
            SetWindowPlacement, WINDOWPLACEMENT, WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW,
        };

        use super::super::WindowRect;

        pub(crate) fn run_hidden_collapsed_placement_repair_test() {
            struct TestWindowGuard(HWND);
            impl Drop for TestWindowGuard {
                fn drop(&mut self) {
                    if self.0 != 0 {
                        // SAFETY: 销毁本次测试独占创建的隐藏窗口，防止断言失败时泄漏句柄。
                        unsafe {
                            DestroyWindow(self.0);
                        }
                    }
                }
            }

            let class_name: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let title: Vec<u16> = "KovaaksRestoreTestHidden\0".encode_utf16().collect();
            // SAFETY: STATIC 为系统预注册窗口类；WS_EX_TOOLWINDOW 且无 WS_VISIBLE，不入任务栏不闪烁不抢焦点。
            let hinst = unsafe { GetModuleHandleW(null()) };
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    class_name.as_ptr(),
                    title.as_ptr(),
                    WS_OVERLAPPEDWINDOW,
                    0,
                    0,
                    100,
                    100,
                    0,
                    0,
                    hinst,
                    null(),
                )
            };
            assert_ne!(hwnd, 0, "应能创建隐藏测试窗口");
            let _guard = TestWindowGuard(hwnd as HWND);

            // SAFETY: WINDOWPLACEMENT 为纯整数结构体，填入精确 length 后写入塌缩的 (269,260,291,316) 且保持 SW_HIDE。
            let mut wp: WINDOWPLACEMENT = unsafe { zeroed() };
            wp.length = size_of::<WINDOWPLACEMENT>() as u32;
            wp.showCmd = 0; // SW_HIDE
            wp.rcNormalPosition = RECT {
                left: 269,
                top: 260,
                right: 291,
                bottom: 316,
            };
            // SAFETY: hwnd 与 wp 均有效。
            assert_ne!(unsafe { SetWindowPlacement(hwnd as HWND, &wp) }, 0);
            // SAFETY: 调用修复前测试窗口必须不可见。
            assert_eq!(unsafe { IsWindowVisible(hwnd as HWND) }, 0, "调用前测试窗口应不可见");
            // Windows 对未最小化/最大化的隐藏窗口在 GetWindowPlacement 中规范化返回 SW_SHOWNORMAL(1)，
            // 这里记录调用前实际 showCmd，确认静默修复不会改变 showCmd 且保持窗口不可见。
            let mut before: WINDOWPLACEMENT = unsafe { zeroed() };
            before.length = size_of::<WINDOWPLACEMENT>() as u32;
            // SAFETY: hwnd 与 before 均有效。
            assert_ne!(unsafe { GetWindowPlacement(hwnd as HWND, &mut before) }, 0);

            let (repaired, _) = super::guard_window_placement_with_cache(hwnd as isize, None);
            assert!(repaired, "应检测并修复塌缩的 22x56 rcNormalPosition");

            let mut after: WINDOWPLACEMENT = unsafe { zeroed() };
            after.length = size_of::<WINDOWPLACEMENT>() as u32;
            // SAFETY: hwnd 与 after 均有效。
            assert_ne!(unsafe { GetWindowPlacement(hwnd as HWND, &mut after) }, 0);
            let rect = WindowRect::new(
                after.rcNormalPosition.left,
                after.rcNormalPosition.top,
                after.rcNormalPosition.right,
                after.rcNormalPosition.bottom,
            );
            assert!(
                rect.width() >= 480 && rect.height() >= 320,
                "修复后正常矩形应恢复有效尺寸，实际 {rect:?}"
            );
            assert_eq!(after.showCmd, before.showCmd, "静默修复期间必须保持 showCmd 不变");
            // SAFETY: 查询本次测试自建窗口在静默修复后仍保持不可见（退出作用域由 TestWindowGuard 销毁）。
            assert_eq!(unsafe { IsWindowVisible(hwnd as HWND) }, 0, "测试窗口不得变为可见");
        }
    }
}

#[cfg(not(windows))]
mod win_impl {
    pub fn find_own_main_window() -> isize {
        0
    }

    pub fn verify_own_main_window(_hwnd: isize) -> bool {
        false
    }

    pub fn find_any_main_window() -> isize {
        0
    }

    pub fn guard_window_placement(_hwnd: isize) -> bool {
        false
    }

    pub fn restore_main_window(_hwnd: isize, _activate: bool) {}
}

pub use win_impl::{
    find_any_main_window, find_own_main_window, guard_window_placement, restore_main_window,
    verify_own_main_window,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::app::SHOW_REQ_NO_ACTIVATE;

    #[test]
    fn test_collapsed_22x56_normal_rect_repairs_to_centered_default_at_150_dpi() {
        let work = WindowRect::new(0, 0, 2560, 1440);
        let collapsed = WindowRect::new(269, 260, 291, 316);
        assert!(is_collapsed_or_offscreen(collapsed, work, 144));

        let repaired = compute_repaired_normal_rect(collapsed, work, None, 144)
            .expect("22x56 塌缩矩形必须触发修复");
        // 1360 * 1.5 + 24 = 2064, 840 * 1.5 + 60 = 1320
        assert_eq!(repaired.width(), 2064);
        assert_eq!(repaired.height(), 1320);
        assert_eq!(repaired.left, (2560 - 2064) / 2);
        assert_eq!(repaired.top, (1440 - 1320) / 2);
        assert!(!is_collapsed_or_offscreen(repaired, work, 144));
    }

    #[test]
    fn test_collapsed_rect_prefers_last_good_rect_when_available() {
        let work = WindowRect::new(0, 0, 2560, 1440);
        let collapsed = WindowRect::new(269, 260, 291, 316);
        let last_good = WindowRect::new(320, 120, 2120, 1200);
        let repaired = compute_repaired_normal_rect(collapsed, work, Some(last_good), 144)
            .expect("存在健康缓存时应优先复用");
        assert_eq!(repaired, last_good);
    }

    #[test]
    fn test_healthy_and_snapped_rects_are_not_modified() {
        let primary = WindowRect::new(0, 0, 2560, 1440);
        let default_win = WindowRect::new(200, 100, 1560, 940);
        let min_win = WindowRect::new(100, 100, 1060, 720);
        let snapped_left = WindowRect::new(0, 0, 1280, 1440);
        assert_eq!(compute_repaired_normal_rect(default_win, primary, None, 96), None);
        assert_eq!(compute_repaired_normal_rect(min_win, primary, None, 96), None);
        assert_eq!(compute_repaired_normal_rect(snapped_left, primary, None, 96), None);

        let secondary = WindowRect::new(2560, 0, 4480, 1080);
        let on_secondary = WindowRect::new(2700, 100, 4060, 940);
        assert_eq!(compute_repaired_normal_rect(on_secondary, secondary, None, 96), None);
    }

    #[test]
    fn test_offscreen_rect_is_clamped_back_into_work_area() {
        let work = WindowRect::new(0, 0, 1920, 1040);
        let offscreen = WindowRect::new(-1800, -400, -440, 440);
        assert!(is_collapsed_or_offscreen(offscreen, work, 96));

        let repaired = compute_repaired_normal_rect(offscreen, work, None, 96)
            .expect("离屏矩形必须被拉回工作区");
        assert_eq!(repaired.width(), offscreen.width());
        assert_eq!(repaired.height(), offscreen.height());
        assert_eq!(repaired.left, 0);
        assert_eq!(repaired.top, 0);
        assert!(!is_collapsed_or_offscreen(repaired, work, 96));
    }

    #[test]
    fn test_small_screen_clamps_default_repair_size() {
        let small_work = WindowRect::new(0, 0, 1280, 720);
        let collapsed = WindowRect::new(10, 10, 32, 66);
        let repaired = compute_repaired_normal_rect(collapsed, small_work, None, 144)
            .expect("小屏塌缩矩形应触发修复");
        assert!(repaired.width() <= small_work.width());
        assert!(repaired.height() <= small_work.height());
        assert_eq!(repaired.left, 0);
        assert_eq!(repaired.top, 0);
    }

    #[test]
    fn tray_wake_restores_maximized_once_and_ignores_transient_zero_size() {
        use egui::ViewportCommand::{Focus, Maximized, Minimized, Visible};
        let ctx = egui::Context::default();
        let monitor = MonitorControl::default();
        let mut last_repair = None;
        for (maximized, wake) in [
            (true, SHOW_REQ_FOREGROUND),
            (false, SHOW_REQ_FOREGROUND),
            (true, SHOW_REQ_NO_ACTIVATE),
        ] {
            let mut input = egui::RawInput::default();
            let vp = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            vp.maximized = Some(maximized);
            let _ = ctx.run(input, hide_to_tray);
            let mut hidden = true;
            let mut wake_frame = |request| {
                monitor.show_window_request.store(request, Ordering::Release);
                let mut input = egui::RawInput::default();
                let vp = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
                vp.minimized = Some(false);
                vp.maximized = Some(false);
                vp.inner_rect = Some(egui::Rect::ZERO);
                let out = ctx.run(input, |ctx| {
                    assert!(!handle_wake_and_viewport_guard(
                        ctx, &monitor, &mut hidden, &mut last_repair,
                    ));
                });
                out.viewport_output[&egui::ViewportId::ROOT].commands.clone()
            };
            assert!(wake_frame(SHOW_REQ_NONE).is_empty());
            let mut expected = vec![Visible(true), Minimized(false)];
            if maximized {
                expected.push(Maximized(true));
            }
            if wake == SHOW_REQ_FOREGROUND {
                expected.push(Focus);
            }
            assert_eq!(wake_frame(wake), expected);
            assert_eq!(wake_frame(SHOW_REQ_NO_ACTIVATE), [Visible(true), Minimized(false)]);
            assert!(!hidden);
            assert!(last_repair.is_none());
        }
    }

    #[test]
    fn test_wake_request_emits_visible_unminimize_and_focus_and_collapsed_viewport_repairs_with_cooldown()
     {
        let ctx = egui::Context::default();
        let monitor = MonitorControl::default();
        let mut hidden = true;
        let mut last_repair = None;

        let run_frame = |minimized: Option<bool>,
                         inner_rect: Option<egui::Rect>,
                         monitor: &MonitorControl,
                         hidden: &mut bool,
                         last_repair: &mut Option<Instant>| {
            let mut input = egui::RawInput::default();
            let vp = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            vp.minimized = minimized;
            vp.inner_rect = inner_rect;
            let mut triggered = false;
            let out = ctx.run(input, |ctx| {
                triggered = handle_wake_and_viewport_guard(ctx, monitor, hidden, last_repair);
            });
            (
                triggered,
                out.viewport_output[&egui::ViewportId::ROOT].commands.clone(),
            )
        };

        // 1. 前台唤醒：发出 Visible(true) + Minimized(false) + Focus，并解除 hidden_in_tray。
        monitor
            .show_window_request
            .store(SHOW_REQ_FOREGROUND, Ordering::Release);
        let (repaired, cmds) = run_frame(Some(true), None, &monitor, &mut hidden, &mut last_repair);
        assert!(!repaired);
        assert!(!hidden);
        assert!(cmds.contains(&egui::ViewportCommand::Visible(true)));
        assert!(cmds.contains(&egui::ViewportCommand::Minimized(false)));
        assert!(cmds.contains(&egui::ViewportCommand::Focus));

        // 2. 无焦点唤醒：只发 Visible(true) + Minimized(false)，不抢 Focus。
        monitor
            .show_window_request
            .store(SHOW_REQ_NO_ACTIVATE, Ordering::Release);
        let (_, cmds_bg) = run_frame(Some(true), None, &monitor, &mut hidden, &mut last_repair);
        assert!(cmds_bg.contains(&egui::ViewportCommand::Visible(true)));
        assert!(cmds_bg.contains(&egui::ViewportCommand::Minimized(false)));
        assert!(!cmds_bg.contains(&egui::ViewportCommand::Focus));

        // 3. 最小化状态下即使 inner_rect 为 0x0 也不得误发 InnerSize。
        let zero = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(0.0, 0.0));
        let (repaired_min, cmds_min) =
            run_frame(Some(true), Some(zero), &monitor, &mut hidden, &mut last_repair);
        assert!(!repaired_min);
        assert!(cmds_min.is_empty());

        // 4. 非最小化且 inner_rect 塌缩：立即发 InnerSize([1360, 840])；冷却期内不重复发送。
        let (repaired_1, cmds_1) =
            run_frame(Some(false), Some(zero), &monitor, &mut hidden, &mut last_repair);
        assert!(repaired_1);
        assert!(cmds_1.contains(&egui::ViewportCommand::InnerSize(egui::vec2(
            DEFAULT_WINDOW_INNER_W,
            DEFAULT_WINDOW_INNER_H
        ))));

        let (repaired_2, cmds_2) =
            run_frame(Some(false), Some(zero), &monitor, &mut hidden, &mut last_repair);
        assert!(!repaired_2);
        assert!(cmds_2.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn test_win32_guard_repairs_collapsed_hidden_window_placement_without_showing() {
        win_impl::test_helpers::run_hidden_collapsed_placement_repair_test();
    }

    #[test]
    fn w6_extreme_virtual_desktop_coords_never_overflow() {
        let huge = WindowRect::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX);
        assert_eq!(huge.intersection_size(huge), (i32::MAX, i32::MAX));
        let neg = WindowRect::new(-3840, -2160, 0, 0);
        let zero = WindowRect::new(0, 0, 0, 0);
        assert_eq!(neg.intersection_size(zero), (0, 0));
        let collapsed = WindowRect::new(-100, -100, -90, -90);
        for work in [
            WindowRect::new(0, 0, 320, 240),
            WindowRect::new(-3840, -2160, 0, 0),
            WindowRect::new(0, 0, 3840, 2160),
            zero,
        ] {
            let repaired = compute_repaired_normal_rect(collapsed, work, None, 192);
            assert!(repaired.is_some());
        }
    }
}
