use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RIDEV_INPUTSINK, RID_INPUT, RIM_TYPEMOUSE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    RegisterClassExW, TranslateMessage, HWND_MESSAGE, MSG, RI_MOUSE_LEFT_BUTTON_DOWN,
    RI_MOUSE_LEFT_BUTTON_UP, WM_DESTROY, WM_INPUT, WNDCLASSEXW,
};

const MOUSE_MOVE_ABSOLUTE: u16 = 0x0001;

#[repr(C)]
#[derive(Copy, Clone)]
struct RawMouseButtons {
    us_button_flags: u16,
    us_button_data: u16,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct RawMouse {
    us_flags: u16,
    _pad: u16,
    buttons: RawMouseButtons,
    ul_raw_buttons: u32,
    l_last_x: i32,
    l_last_y: i32,
    ul_extra_information: u32,
}

#[repr(C)]
#[derive(Copy, Clone)]
struct RawInputMousePacket {
    header: RAWINPUTHEADER,
    mouse: RawMouse,
}

/// Lock-free atomic accumulator shared between the 1000Hz `WM_INPUT` thread and 500Hz sampler thread.
pub struct RawInputAccumulator {
    pub acc_dx: AtomicI32,
    pub acc_dy: AtomicI32,
    pub lmb_pressed: AtomicBool,
    pub total_events: AtomicU64,
    pub running: AtomicBool,
}

impl Default for RawInputAccumulator {
    fn default() -> Self {
        Self {
            acc_dx: AtomicI32::new(0),
            acc_dy: AtomicI32::new(0),
            lmb_pressed: AtomicBool::new(false),
            total_events: AtomicU64::new(0),
            running: AtomicBool::new(false),
        }
    }
}

impl RawInputAccumulator {
    /// Atomically consume accumulated `(dx, dy)` for the current 2ms frame window and read `lmb_pressed`.
    #[inline]
    pub fn consume_frame_delta(&self) -> (i32, i32, bool) {
        let dx = self.acc_dx.swap(0, Ordering::AcqRel);
        let dy = self.acc_dy.swap(0, Ordering::AcqRel);
        let lmb = self.lmb_pressed.load(Ordering::Acquire);
        (dx, dy, lmb)
    }
}

/// 供窗口过程读取的累加器指针：由 RawInput 线程入口写入、所有退出路径清空；
/// 指向的 `Arc<RawInputAccumulator>` 由该线程闭包持有，生命周期覆盖整个消息循环。
static GLOBAL_ACCUMULATOR: AtomicPtr<RawInputAccumulator> = AtomicPtr::new(null_mut());

// SAFETY: 仅由 Win32 消息循环以系统约定的签名回调；`WM_INPUT` 的 `lparam` 为有效 `HRAWINPUT`；
// 读取包体前已校验 `sz >= size_of::<RawInputMousePacket>()`，并用 `read_unaligned` 避免 `[u8; 128]` 对齐为 1 造成的未对齐引用；
// `GLOBAL_ACCUMULATOR` 非空时必指向仍存活的累加器（见 `spawn_raw_input_thread`）。
unsafe extern "system" fn raw_input_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_INPUT {
        let mut buf = [0u8; 128];
        let mut sz = buf.len() as u32;
        let res = GetRawInputData(
            lparam as HRAWINPUT,
            RID_INPUT,
            buf.as_mut_ptr() as *mut c_void,
            &mut sz,
            size_of::<RAWINPUTHEADER>() as u32,
        );
        if res != u32::MAX && (sz as usize) >= size_of::<RawInputMousePacket>() {
            let pkt = std::ptr::read_unaligned(buf.as_ptr() as *const RawInputMousePacket);
            if pkt.header.dwType == RIM_TYPEMOUSE {
                let acc_ptr = GLOBAL_ACCUMULATOR.load(Ordering::Acquire);
                if !acc_ptr.is_null() {
                    let acc = &*acc_ptr;
                    let bf = pkt.mouse.buttons.us_button_flags;
                    if (bf & (RI_MOUSE_LEFT_BUTTON_DOWN as u16)) != 0 {
                        acc.lmb_pressed.store(true, Ordering::Release);
                    }
                    if (bf & (RI_MOUSE_LEFT_BUTTON_UP as u16)) != 0 {
                        acc.lmb_pressed.store(false, Ordering::Release);
                    }
                    if (pkt.mouse.us_flags & MOUSE_MOVE_ABSOLUTE) == 0 {
                        let dx = pkt.mouse.l_last_x;
                        let dy = pkt.mouse.l_last_y;
                        if dx != 0 {
                            acc.acc_dx.fetch_add(dx, Ordering::Relaxed);
                        }
                        if dy != 0 {
                            acc.acc_dy.fetch_add(dy, Ordering::Relaxed);
                        }
                    }
                    acc.total_events.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        return 0;
    } else if msg == WM_DESTROY {
        return 0;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub fn spawn_raw_input_thread(acc: Arc<RawInputAccumulator>) -> thread::JoinHandle<()> {
    acc.running.store(true, Ordering::Release);
    thread::Builder::new()
        .name("kovaaks-rawinput-1000hz".to_string())
        // SAFETY: 线程内创建并独占一个仅消息窗口，窗口过程只在本线程分发；`acc`（`Arc`）被闭包持有直到线程结束，
        // 且 `GLOBAL_ACCUMULATOR` 在每条退出路径上先于闭包返回被清空；窗口在返回前一律 `DestroyWindow`。
        .spawn(move || unsafe {
            GLOBAL_ACCUMULATOR.store(Arc::as_ptr(&acc) as *mut RawInputAccumulator, Ordering::Release);
            let hinstance = GetModuleHandleW(null());
            let class_name: Vec<u16> = "KovaaksTelemetryRawInputSink\0".encode_utf16().collect();

            let mut wc: WNDCLASSEXW = zeroed();
            wc.cbSize = size_of::<WNDCLASSEXW>() as u32;
            wc.lpfnWndProc = Some(raw_input_wnd_proc);
            wc.hInstance = hinstance;
            wc.lpszClassName = class_name.as_ptr();

            RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                class_name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                0,
                hinstance,
                null(),
            );
            if hwnd == 0 {
                GLOBAL_ACCUMULATOR.store(null_mut(), Ordering::Release);
                acc.running.store(false, Ordering::Release);
                return;
            }

            let rid = RAWINPUTDEVICE {
                usUsagePage: 0x01,
                usUsage: 0x02, // Mouse
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: hwnd,
            };
            if RegisterRawInputDevices(&rid, 1, size_of::<RAWINPUTDEVICE>() as u32) == 0 {
                DestroyWindow(hwnd);
                GLOBAL_ACCUMULATOR.store(null_mut(), Ordering::Release);
                acc.running.store(false, Ordering::Release);
                return;
            }

            let mut msg: MSG = zeroed();
            while acc.running.load(Ordering::Acquire) {
                let ret = GetMessageW(&mut msg, hwnd, 0, 0);
                if ret <= 0 {
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            DestroyWindow(hwnd);
            GLOBAL_ACCUMULATOR.store(null_mut(), Ordering::Release);
            acc.running.store(false, Ordering::Release);
        })
        .expect("Failed to spawn RawInput thread")
}
