//! 仅供 qa/perf.py 调用。私有 Win32 桌面上运行真实 eframe + Glow + App，
//! 不切换输入桌面，不调用产品 main、注册表写入、托盘图标或游戏采集。
use eframe::{egui, glow, glow::HasContext, App};
use kovaaks_telemetry::gui::{
    settings::{save_app_settings, AppSettings},
    window_restore::{self, MAIN_WINDOW_TITLE},
    AppSharedState, CollectorStatus, KovaaksCoachApp,
};
use kovaaks_telemetry::temp_util::StagingTempDir;
use serde_json::json;
use std::io::{self, BufRead};
use std::sync::{atomic::Ordering, Arc, Mutex};
use std::time::Instant;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IsIconic, IsWindowVisible, PostMessageW, ShowWindowAsync, SW_SHOWNOACTIVATE, WM_CLOSE,
};

#[link(name = "user32")]
extern "system" {
    fn GetThreadDesktop(tid: u32) -> isize;
    fn GetUserObjectInformationW(
        handle: isize,
        index: i32,
        buf: *mut u16,
        bytes: u32,
        needed: *mut u32,
    ) -> i32;
}

fn check_desktop() {
    let expected = std::env::args().nth(2).expect("use qa/perf.py");
    assert!(expected.starts_with("KTPerf-"));
    let mut buf = [0u16; 128];
    let mut len = 0;
    // SAFETY: 只查询当前线程桌面名称，缓冲区容量以字节传入。严禁回落到用户桌面。
    unsafe {
        let desk = GetThreadDesktop(windows_sys::Win32::System::Threading::GetCurrentThreadId());
        assert_ne!(
            GetUserObjectInformationW(desk, 2, buf.as_mut_ptr(), 256, &mut len),
            0
        );
    }
    assert_eq!(
        String::from_utf16(&buf[..len as usize / 2 - 1]).unwrap(),
        expected
    );
}

#[derive(Default)]
struct Probe {
    command: String,
    hwnd: isize,
    focused: Option<bool>,
    simulated: bool,
    size: [f32; 2],
    scale: f32,
    predicted_ms: f32,
    frames: Vec<(f64, f64)>,
}

fn controller(ctx: egui::Context, state: Arc<Mutex<Probe>>) {
    check_desktop();
    for cmd in io::stdin().lock().lines().map_while(Result::ok) {
        let mut s = state.lock().unwrap();
        if cmd == "poll" {
            // SAFETY: 只查询本次 GUI 初始化时找到的本进程窗口。
            let (visible, minimized) =
                unsafe { (IsWindowVisible(s.hwnd) != 0, IsIconic(s.hwnd) != 0) };
            println!(
                "KT {}",
                json!({"visible":visible,"minimized":minimized,"focus":s.focused,
                "simulated":s.simulated,"size":s.size,"scale":s.scale,"predicted_ms":s.predicted_ms,"frames":std::mem::take(&mut s.frames)})
            );
            continue;
        }
        if matches!(cmd.as_str(), "restore" | "stop") && s.hwnd != 0 {
            // SAFETY: 最小化后事件循环可能不再绘制，控制线程向自己的窗口提交还原请求。
            unsafe {
                ShowWindowAsync(s.hwnd, SW_SHOWNOACTIVATE);
            }
        }
        if cmd == "stop" {
            break;
        }
        s.command = cmd;
        drop(s);
        ctx.request_repaint();
    }
    state.lock().unwrap().command = "stop".into();
    ctx.request_repaint();
}

struct Window {
    app: KovaaksCoachApp,
    shared: Arc<Mutex<AppSharedState>>,
    probe: Arc<Mutex<Probe>>,
    start: Instant,
    refresh_ms: u64,
    simulate_focus: bool,
}

impl Window {
    fn apply(&mut self, hwnd: isize, cmd: &str, ctx: &egui::Context) {
        self.simulate_focus = matches!(cmd, "refresh" | "refresh33" | "idle" | "challenge");
        self.refresh_ms = match cmd {
            "refresh" => 16,
            "refresh33" => 33,
            _ => 0,
        };
        match cmd {
            "stop" => self.shared.lock().unwrap().monitor.shutdown.request(),
            "challenge" => {
                self.shared.lock().unwrap().status = CollectorStatus::InChallenge {
                    elapsed_sec: 20.,
                    shots: 30,
                    hits: 27,
                };
            }
            "refresh" | "refresh33" | "idle" | "background" => {
                self.shared.lock().unwrap().status = CollectorStatus::WaitingForGame;
            }
            "minimized" => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
            "restore" => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false)),
            "tray" => {
                self.shared
                    .lock()
                    .unwrap()
                    .monitor
                    .follow_kovaaks_enabled
                    .store(true, Ordering::Release);
                // SAFETY: 向自己的窗口提交正常关闭请求，走产品隐藏逻辑。
                assert_ne!(unsafe { PostMessageW(hwnd, WM_CLOSE, 0, 0) }, 0);
            }
            _ => panic!("unknown command"),
        }
    }
}

impl App for Window {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let mut s = self.probe.lock().unwrap();
        if s.hwnd == 0 {
            s.hwnd = window_restore::find_own_main_window();
            assert_ne!(s.hwnd, 0);
        }
        let hwnd = s.hwnd;
        let cmd = std::mem::take(&mut s.command);
        drop(s);
        if !cmd.is_empty() {
            self.apply(hwnd, &cmd, ctx);
        }
        // 隔离桌面没有真实前台；仅为指定工况模拟产品读到的焦点，保留原始值作核验。
        let native = ctx.input(|i| i.viewport().focused);
        if self.simulate_focus {
            ctx.input_mut(|i| {
                i.raw.viewports.get_mut(&i.raw.viewport_id).unwrap().focused = Some(true);
            });
        }
        let t = Instant::now();
        self.app.update(ctx, frame);
        let us = t.elapsed().as_secs_f64() * 1e6;
        if self.refresh_ms > 0 {
            ctx.request_repaint_after(std::time::Duration::from_millis(self.refresh_ms));
        }
        let mut s = self.probe.lock().unwrap();
        s.focused = native;
        s.simulated = self.simulate_focus;
        s.scale = ctx.pixels_per_point();
        s.predicted_ms = ctx.input(|i| i.predicted_dt) * 1000.;
        s.size = ctx.screen_rect().size().into();
        s.frames
            .push((t.duration_since(self.start).as_secs_f64(), us));
    }
}

fn main() {
    assert_eq!(
        std::env::args().nth(1).as_deref(),
        Some("--private-desktop")
    );
    let start = Instant::now();
    check_desktop();
    let root = StagingTempDir::with_prefix("kt-window-").unwrap();
    let sessions = std::env::var_os("KT_PERF_SESSIONS")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| root.path().join("output/sessions"));
    let game = root.path().join("empty");
    std::fs::create_dir(&game).unwrap();
    save_app_settings(
        root.path(),
        &AppSettings {
            onboarding_completed: true,
            include_official_history: false,
            enable_animations: true,
            kovaaks_game_dir: game.to_str().unwrap().into(),
            ..Default::default()
        },
    )
    .unwrap();
    let shared = Arc::new(Mutex::new(AppSharedState {
        data_root: root.path().into(),
        ..Default::default()
    }));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1360., 840.])
            .with_min_inner_size([960., 620.]),
        vsync: true,
        ..Default::default()
    };
    eframe::run_native(MAIN_WINDOW_TITLE, options, Box::new(move |cc| {
        // SAFETY: eframe 已激活本线程 OpenGL 上下文。
        let gpu = unsafe {cc.gl.as_ref().unwrap().get_parameter_string(glow::RENDERER)};
        let init = Instant::now();
        let app = KovaaksCoachApp::new(cc,shared.clone(),sessions);
        println!("KT {}",json!({"renderer":gpu,"init_ms":init.elapsed().as_secs_f64()*1e3,"ready_ms":start.elapsed().as_secs_f64()*1e3}));
        let probe = Arc::new(Mutex::new(Probe::default()));
        let side = probe.clone();
        let ctx = cc.egui_ctx.clone();
        std::thread::spawn(move||controller(ctx,side));
        Ok(Box::new(Window {app,shared,probe,start,refresh_ms:0,simulate_focus:false}))
    })).unwrap();
}
