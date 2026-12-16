//! QA-BUG-010 复现探针：托盘右键菜单打开期间消息重入 tray_wnd_proc 导致 RefCell 重借 panic → 进程 abort。
//!
//! 仅使用公开托盘入口 `spawn_system_tray`，模拟用户右键托盘图标并投递 WM_TIMER/菜单消息。
use kovaaks_telemetry::gui::app::MonitorControl;
use kovaaks_telemetry::gui::tray::spawn_system_tray;
use std::os::windows::ffi::OsStringExt;
use std::sync::atomic::Ordering;
use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowThreadProcessId, PostMessageW, SendMessageTimeoutW,
    SMTO_ABORTIFHUNG, WM_CANCELMODE, WM_RBUTTONUP, WM_TIMER,
};

#[link(name = "user32")]
extern "system" {
    fn EndMenu() -> BOOL;
}

fn find_own_tray_hwnd() -> isize {
    struct SearchCtx {
        target_pid: u32,
        found: isize,
    }
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam as *mut SearchCtx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == ctx.target_pid {
            let mut buf = [0u16; 64];
            let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if len > 0 {
                let cls = std::ffi::OsString::from_wide(&buf[..len as usize]);
                if cls.to_string_lossy() == "KovaaksTelemetryTrayHost" {
                    ctx.found = hwnd;
                    return 0;
                }
            }
        }
        1
    }
    let mut ctx = SearchCtx {
        target_pid: std::process::id(),
        found: 0,
    };
    unsafe {
        EnumWindows(Some(enum_cb), &mut ctx as *mut SearchCtx as LPARAM);
    }
    ctx.found
}

#[test]
fn qa_bug_010_tray_context_menu_reentrancy_aborts() {
    let monitor = MonitorControl::default();
    monitor
        .follow_kovaaks_enabled
        .store(true, Ordering::Release);
    let tray = spawn_system_tray(std::sync::Arc::new(monitor), "KovaaK_QA_Tray_Show_Event");
    let mut hwnd = 0isize;
    for _ in 0..100 {
        hwnd = find_own_tray_hwnd();
        if hwnd != 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_ne!(hwnd, 0, "tray host window not created for current pid");
    println!("[probe] tray hwnd={hwnd}");

    let helper = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(80));
        unsafe {
            PostMessageW(hwnd, WM_TIMER, 1, 0);
            PostMessageW(hwnd, 0x8000 + 0x42, 0, WM_RBUTTONUP as isize);
        }
        // 取消可能残留的菜单模态循环，不向真实桌面注入全局键盘事件
        std::thread::sleep(std::time::Duration::from_millis(200));
        unsafe {
            PostMessageW(hwnd, WM_CANCELMODE, 0, 0);
            let _ = EndMenu();
        }
    });

    println!("[probe] SendMessageTimeoutW WM_TRAY_CALLBACK WM_RBUTTONUP");
    let mut result = 0usize;
    let r = unsafe {
        SendMessageTimeoutW(
            hwnd,
            0x8000 + 0x42,
            0,
            WM_RBUTTONUP as isize,
            SMTO_ABORTIFHUNG,
            1500,
            &mut result,
        )
    };
    println!("[probe] SendMessageTimeoutW ok={r} result={result}");
    let _ = helper.join();
    unsafe {
        PostMessageW(hwnd, WM_CANCELMODE, 0, 0);
        let _ = EndMenu();
    }
    tray.shutdown();
    println!("[probe] survived without panic");
}
