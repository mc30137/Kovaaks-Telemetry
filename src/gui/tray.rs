//! 零依赖 Windows 系统托盘模块（`src/gui/tray.rs`）。
//!
//! 不引入任何第三方托盘 crate，直接通过 Win32 API（`LoadLibraryW("shell32.dll")` +
//! `Shell_NotifyIconW`）在独立消息泵线程上托管托盘图标：
//! - 仅当 `MonitorControl::follow_kovaaks_enabled` 为 `true` 时显示托盘图标（跟随开关实时同步）；
//! - 左键单击/双击托盘图标：唤醒并前置主窗口；
//! - 右键菜单：「打开主界面」与「完全退出」。

#[cfg(windows)]
mod win_impl {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::ptr::null;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
        GetMessageW, PostMessageW, RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow,
        SetTimer, TranslateMessage, CW_USEDEFAULT, HICON, HMENU, IDI_APPLICATION, MSG, WM_CLOSE,
        WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER,
        WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
    };

    use crate::gui::app::{MonitorControl, SHOW_REQ_FOREGROUND};

    const WM_TRAY_CALLBACK: u32 = 0x8000 + 0x42; // WM_APP + 0x42
    const WM_CONTEXTMENU: u32 = 0x007B;
    const TRAY_TIMER_ID: usize = 1;
    const TRAY_ICON_ID: u32 = 1;

    const NIM_ADD: u32 = 0x0000_0000;
    const NIM_DELETE: u32 = 0x0000_0002;
    const NIF_MESSAGE: u32 = 0x0000_0001;
    const NIF_ICON: u32 = 0x0000_0002;
    const NIF_TIP: u32 = 0x0000_0004;

    const MF_STRING: u32 = 0x0000_0000;
    const TPM_RIGHTALIGN: u32 = 0x0008;
    const TPM_BOTTOMALIGN: u32 = 0x0020;
    const TPM_RIGHTBUTTON: u32 = 0x0002;

    const MENU_CMD_SHOW: usize = 1001;
    const MENU_CMD_QUIT: usize = 1002;

    const EVENT_MODIFY_STATE: u32 = 0x0002;

    #[repr(C)]
    pub(crate) struct NotifyIconDataW {
        cb_size: u32,
        h_wnd: HWND,
        u_id: u32,
        u_flags: u32,
        u_callback_message: u32,
        h_icon: HICON,
        sz_tip: [u16; 128],
        dw_state: u32,
        dw_state_mask: u32,
        sz_info: [u16; 256],
        u_timeout_or_version: u32,
        sz_info_title: [u16; 64],
        dw_info_flags: u32,
        guid_item: [u8; 16],
        h_balloon_icon: HICON,
    }

    // SAFETY: The system ABI takes a DWORD and a pointer to a C-layout notification record and returns BOOL.
    type ShellNotifyIconWFn = unsafe extern "system" fn(u32, *const NotifyIconDataW) -> i32;

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryW(lpLibFileName: *const u16) -> isize;
        fn GetProcAddress(hModule: isize, lpProcName: *const u8) -> isize;
        fn FreeLibrary(hLibModule: isize) -> i32;
        fn OpenEventW(dwDesiredAccess: u32, bInheritHandle: i32, lpName: *const u16) -> isize;
        fn SetEvent(hEvent: isize) -> i32;
        fn CloseHandle(hObject: isize) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn LoadIconW(hInstance: isize, lpIconName: *const u16) -> HICON;
        fn CreatePopupMenu() -> HMENU;
        fn AppendMenuW(hMenu: HMENU, uFlags: u32, uIDNewItem: usize, lpNewItem: *const u16) -> i32;
        fn TrackPopupMenu(
            hMenu: HMENU,
            uFlags: u32,
            x: i32,
            y: i32,
            nReserved: i32,
            hWnd: HWND,
            prcRect: *const c_void,
        ) -> i32;
        fn DestroyMenu(hMenu: HMENU) -> i32;
    }

    struct TrayThreadState {
        monitor: Arc<MonitorControl>,
        show_event_name: &'static str,
        shell_notify: Option<ShellNotifyIconWFn>,
        hicon: HICON,
        icon_added: bool,
        taskbar_created_msg: u32,
    }

    fn signal_show_event(show_event_name: &str) {
        let ev_name: Vec<u16> = show_event_name.encode_utf16().collect();
        // SAFETY: The caller must supply a trailing NUL as SHOW_WINDOW_EVENT_NAME does. The UTF-16 buffer lives through lookup.
        let ev = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, ev_name.as_ptr()) };
        if ev != 0 {
            // SAFETY: The owned event has modify access. Close it once even if signaling fails.
            unsafe {
                SetEvent(ev);
                CloseHandle(ev);
            }
        }
    }

    fn make_nid(hwnd: HWND, hicon: HICON) -> NotifyIconDataW {
        // SAFETY: All fields accept zero. Writing at most 127 UTF-16 units leaves the last tip slot NUL.
        let mut nid: NotifyIconDataW = unsafe { zeroed() };
        nid.cb_size = size_of::<NotifyIconDataW>() as u32;
        nid.h_wnd = hwnd;
        nid.u_id = TRAY_ICON_ID;
        nid.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.u_callback_message = WM_TRAY_CALLBACK;
        nid.h_icon = hicon;
        let tip = "KovaaK's Aim Telemetry Coach";
        for (idx, ch) in tip.encode_utf16().take(127).enumerate() {
            nid.sz_tip[idx] = ch;
        }
        nid
    }

    fn sync_tray_icon(state: &mut TrayThreadState, hwnd: HWND, want_visible: bool) {
        let Some(notify) = state.shell_notify else {
            return;
        };
        if want_visible && !state.icon_added {
            let nid = make_nid(hwnd, state.hicon);
            // SAFETY: The DLL stays loaded. The aligned C record carries its exact size and NUL-terminated tip
            // SAFETY: through the synchronous call. Only success marks the icon added.
            if unsafe { notify(NIM_ADD, &nid) } != 0 {
                state.icon_added = true;
            }
        } else if !want_visible && state.icon_added {
            let nid = make_nid(hwnd, state.hicon);
            // SAFETY: The loaded export borrows the sized, aligned record for this call. Deletion transfers no handle ownership.
            unsafe {
                notify(NIM_DELETE, &nid);
            }
            state.icon_added = false;
        }
    }

    fn show_context_menu(hwnd: HWND) {
        // SAFETY: The tray thread borrows hwnd and destroys its menu after tracking even on API failure.
        // SAFETY: Both UTF-16 labels include NUL and outlive tracking. The aligned POINT starts at zero
        // SAFETY: in case cursor lookup fails, and the optional rectangle is null.
        unsafe {
            let hmenu = CreatePopupMenu();
            if hmenu == 0 {
                return;
            }
            let open_label: Vec<u16> = "打开主界面 (Open)\0".encode_utf16().collect();
            let quit_label: Vec<u16> = "完全退出 (Quit)\0".encode_utf16().collect();
            AppendMenuW(hmenu, MF_STRING, MENU_CMD_SHOW, open_label.as_ptr());
            AppendMenuW(hmenu, MF_STRING, MENU_CMD_QUIT, quit_label.as_ptr());

            let mut pt: POINT = zeroed();
            GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd);
            TrackPopupMenu(
                hmenu,
                TPM_RIGHTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                0,
                hwnd,
                null(),
            );
            DestroyMenu(hmenu);
        }
    }

    thread_local! {
        static TRAY_STATE: std::cell::RefCell<Option<TrayThreadState>> = const { std::cell::RefCell::new(None) };
    }

    enum DeferredTrayAction {
        None,
        ShowMenu,
        Destroy,
    }

    // SAFETY: Win32 dispatches this system callback on the window owner thread. Forward unhandled arguments intact.
    // SAFETY: Reentrant calls use try_borrow_mut. Menu tracking and window destruction run after releasing the borrow.
    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let mut handled = false;
        let mut result: LRESULT = 0;
        let mut deferred = DeferredTrayAction::None;

        TRAY_STATE.with(|cell| {
            let Ok(mut borrow) = cell.try_borrow_mut() else {
                return;
            };
            let Some(state) = borrow.as_mut() else {
                return;
            };

            if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
                state.icon_added = false;
                let want = state.monitor.follow_kovaaks_enabled.load(Ordering::Acquire);
                sync_tray_icon(state, hwnd, want);
                handled = true;
                return;
            }

            match msg {
                WM_TIMER if wparam == TRAY_TIMER_ID => {
                    let want = state.monitor.follow_kovaaks_enabled.load(Ordering::Acquire);
                    sync_tray_icon(state, hwnd, want);
                    handled = true;
                }
                WM_TRAY_CALLBACK => {
                    let ev = (lparam as u32) & 0xFFFF;
                    if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                        state
                            .monitor
                            .show_window_request
                            .store(SHOW_REQ_FOREGROUND, Ordering::Release);
                        signal_show_event(state.show_event_name);
                        handled = true;
                    } else if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                        deferred = DeferredTrayAction::ShowMenu;
                        handled = true;
                    }
                }
                WM_COMMAND => {
                    let cmd_id = wparam & 0xFFFF;
                    if cmd_id == MENU_CMD_SHOW {
                        state
                            .monitor
                            .show_window_request
                            .store(SHOW_REQ_FOREGROUND, Ordering::Release);
                        signal_show_event(state.show_event_name);
                        handled = true;
                    } else if cmd_id == MENU_CMD_QUIT {
                        state.monitor.shutdown.request();
                        signal_show_event(state.show_event_name);
                        handled = true;
                    }
                }
                WM_CLOSE => {
                    sync_tray_icon(state, hwnd, false);
                    deferred = DeferredTrayAction::Destroy;
                    handled = true;
                }
                WM_DESTROY => {
                    sync_tray_icon(state, hwnd, false);
                    result = 0;
                    handled = true;
                }
                _ => {}
            }
        });

        // 释放 TRAY_STATE 的 RefMut 借用后再执行会同步/模态派发窗口消息的 Win32 API，
        // 避免重入 tray_wnd_proc 时触发 RefCell panic 导致 extern "system" 进程中止。
        match deferred {
            DeferredTrayAction::None => {}
            DeferredTrayAction::ShowMenu => show_context_menu(hwnd),
            DeferredTrayAction::Destroy => {
                DestroyWindow(hwnd);
            }
        }

        if handled {
            return result;
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    /// 后台系统托盘托管句柄，退出时自动清理图标与消息窗口。
    pub struct SystemTrayHandle {
        hwnd: Arc<AtomicIsize>,
        closed: Arc<AtomicBool>,
    }

    impl SystemTrayHandle {
        pub fn shutdown(&self) {
            if !self.closed.swap(true, Ordering::AcqRel) {
                let h = self.hwnd.load(Ordering::Acquire);
                if h != 0 {
                    // SAFETY: The atomic HWND is borrowed and may be stale. WM_CLOSE posts no pointers and leaves destruction
                    // SAFETY: to the owner thread. Drop shares this best-effort shutdown path.
                    unsafe {
                        PostMessageW(h as HWND, WM_CLOSE, 0, 0);
                    }
                }
            }
        }
    }

    impl Drop for SystemTrayHandle {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    /// 启动系统托盘消息线程（零外部依赖，复用内嵌 ID=1 D1 图标）。
    pub fn spawn_system_tray(
        monitor: Arc<MonitorControl>,
        show_event_name: &'static str,
    ) -> SystemTrayHandle {
        let hwnd_slot = Arc::new(AtomicIsize::new(0));
        let closed = Arc::new(AtomicBool::new(false));
        let hwnd_clone = hwnd_slot.clone();
        let closed_clone = closed.clone();

        let _ = thread::Builder::new()
            .name("kovaaks-tray".to_string())
            // SAFETY: This thread owns the window and timer until destruction or thread exit. Only the HWND is published atomically.
            // SAFETY: UTF-16 names and the byte export name include NUL and outlive their calls. Icon IDs are integer resources.
            // SAFETY: The executable module and shared icons are borrowed. Only a nonnull shell export with the system ABI is used.
            // SAFETY: Zero is valid for WNDCLASSEXW and MSG. Both are aligned, cbSize is exact and only positive reads dispatch.
            // SAFETY: TLS is installed before callbacks and removed before releasing the DLL reference even if window creation fails.
            .spawn(move || unsafe {
                let shell_dll: Vec<u16> = "shell32.dll\0".encode_utf16().collect();
                let hshell = LoadLibraryW(shell_dll.as_ptr());
                let shell_notify = if hshell != 0 {
                    let proc_addr = GetProcAddress(hshell, c"Shell_NotifyIconW".as_ptr().cast());
                    if proc_addr != 0 {
                        Some(std::mem::transmute::<usize, ShellNotifyIconWFn>(
                            proc_addr as usize,
                        ))
                    } else {
                        None
                    }
                } else {
                    None
                };

                let hinstance = GetModuleHandleW(null());
                // 优先加载 build.rs 嵌入的 RT_GROUP_ICON(ID=1) D1 图标，回退系统默认图标
                let mut hicon = LoadIconW(hinstance, std::ptr::without_provenance::<u16>(1));
                if hicon == 0 {
                    hicon = LoadIconW(0, IDI_APPLICATION);
                }

                let taskbar_msg_name: Vec<u16> = "TaskbarCreated\0".encode_utf16().collect();
                let taskbar_created_msg = RegisterWindowMessageW(taskbar_msg_name.as_ptr());

                TRAY_STATE.with(|cell| {
                    *cell.borrow_mut() = Some(TrayThreadState {
                        monitor: monitor.clone(),
                        show_event_name,
                        shell_notify,
                        hicon,
                        icon_added: false,
                        taskbar_created_msg,
                    });
                });

                let class_name: Vec<u16> = "KovaaksTelemetryTrayHost\0".encode_utf16().collect();
                let mut wc: WNDCLASSEXW = zeroed();
                wc.cbSize = size_of::<WNDCLASSEXW>() as u32;
                wc.lpfnWndProc = Some(tray_wnd_proc);
                wc.hInstance = hinstance;
                wc.lpszClassName = class_name.as_ptr();
                RegisterClassExW(&wc);

                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    class_name.as_ptr(),
                    WS_OVERLAPPEDWINDOW,
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    0,
                    0,
                    0,
                    0,
                    hinstance,
                    null(),
                );

                if hwnd != 0 {
                    hwnd_clone.store(hwnd as isize, Ordering::Release);
                    if closed_clone.load(Ordering::Acquire) {
                        PostMessageW(hwnd, WM_CLOSE, 0, 0);
                    } else {
                        TRAY_STATE.with(|cell| {
                            if let Some(st) = cell.borrow_mut().as_mut() {
                                let want = st.monitor.follow_kovaaks_enabled.load(Ordering::Acquire);
                                sync_tray_icon(st, hwnd, want);
                            }
                        });
                        SetTimer(hwnd, TRAY_TIMER_ID, 500, None);

                        let mut msg: MSG = zeroed();
                        while !closed_clone.load(Ordering::Acquire)
                            && GetMessageW(&mut msg, hwnd, 0, 0) > 0
                        {
                            TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                            if msg.message == WM_DESTROY {
                                break;
                            }
                        }
                    }
                }

                TRAY_STATE.with(|cell| {
                    if let Some(mut st) = cell.borrow_mut().take() {
                        if hwnd != 0 {
                            sync_tray_icon(&mut st, hwnd, false);
                        }
                    }
                });
                if hshell != 0 {
                    FreeLibrary(hshell);
                }
            });

        SystemTrayHandle {
            hwnd: hwnd_slot,
            closed,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::NotifyIconDataW;

        #[test]
        fn test_notify_icon_data_w_size_is_976() {
            assert_eq!(std::mem::size_of::<NotifyIconDataW>(), 976);
        }
    }
}

#[cfg(not(windows))]
mod win_impl {
    use std::sync::Arc;

    use crate::gui::app::MonitorControl;

    pub struct SystemTrayHandle;

    impl SystemTrayHandle {
        pub fn shutdown(&self) {}
    }

    pub fn spawn_system_tray(
        _monitor: Arc<MonitorControl>,
        _show_event_name: &'static str,
    ) -> SystemTrayHandle {
        SystemTrayHandle
    }
}

pub use win_impl::{spawn_system_tray, SystemTrayHandle};
