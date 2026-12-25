//! 窗口、托盘和采集器共用一次退出请求与同一截止时间。
use super::i18n::{tr, UiLang};
use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::thread::Thread;
use std::time::{Duration, Instant};

const SHOW_AFTER: Duration = Duration::from_millis(500);
const MAX_WAIT: Duration = Duration::from_secs(10);

#[derive(Debug, Default)]
pub struct Shutdown {
    start: OnceLock<Instant>,
    worker: OnceLock<Thread>,
    finished: AtomicBool,
}

impl Shutdown {
    pub fn register(&self, worker: Thread) {
        self.worker.set(worker).expect("每个实例只有一个采集线程");
        if self.requested() {
            self.request();
        }
    }

    pub fn request(&self) {
        self.start.get_or_init(Instant::now);
        if let Some(worker) = self.worker.get() {
            worker.unpark();
        }
    }

    pub fn requested(&self) -> bool {
        self.start.get().is_some()
    }

    pub fn complete(&self) {
        self.finished.store(true, Ordering::Release);
    }

    pub fn elapsed(&self) -> Duration {
        self.start.get().map_or(Duration::ZERO, Instant::elapsed)
    }

    pub fn timed_out(&self) -> bool {
        self.elapsed() >= MAX_WAIT
    }

    fn done(&self) -> bool {
        self.worker.get().is_none() || self.finished.load(Ordering::Acquire)
    }
}

#[derive(Debug, PartialEq)]
enum Action {
    Continue,
    Hide,
    Wait,
    Show,
    Close,
}

fn action(close: bool, follow: bool, requested: bool, done: bool, elapsed: Duration) -> Action {
    if !requested {
        if !close {
            return Action::Continue;
        }
        if follow {
            return Action::Hide;
        }
    }
    if done || elapsed >= MAX_WAIT {
        Action::Close
    } else if elapsed >= SHOW_AFTER {
        Action::Show
    } else {
        Action::Wait
    }
}

/// 返回 true 时本帧不再处理页面交互。短等待期间继续绘制原页面，避免闪白。
pub(super) fn handle(
    ctx: &egui::Context,
    shutdown: &Shutdown,
    follow: bool,
    hidden: &mut bool,
    lang: UiLang,
) -> bool {
    let close = ctx.input(|i| i.viewport().close_requested());
    if close && !follow && !shutdown.requested() {
        shutdown.request();
    }
    let next = action(
        close,
        follow,
        shutdown.requested(),
        shutdown.done(),
        shutdown.elapsed(),
    );
    if close && next != Action::Close {
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
    }
    match next {
        Action::Continue => false,
        Action::Hide => {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            *hidden = true;
            true
        }
        Action::Close => {
            if !close {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            true
        }
        Action::Wait | Action::Show => {
            let (minimized, foreground) = super::motion::window_activity(ctx);
            ctx.request_repaint_after(Duration::from_millis(if !*hidden && foreground {
                16
            } else {
                1000
            }));
            if next == Action::Show {
                if !*hidden && !minimized {
                    saving_panel(ctx, lang);
                }
                true
            } else {
                false
            }
        }
    }
}

pub(super) fn saving_panel(ctx: &egui::Context, lang: UiLang) -> egui::Rect {
    egui::CentralPanel::default()
        .show(ctx, |ui| {
            let size = egui::vec2(360.0, 160.0).min(ui.available_size());
            let panel = egui::Rect::from_center_size(ui.max_rect().center(), size);
            ui.allocate_ui_at_rect(panel, |ui| {
                egui::Frame::window(ui.style())
                    .inner_margin(20.0)
                    .show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.set_min_size(size - egui::vec2(40.0, 40.0));
                            ui.add_space(8.0);
                            if super::motion::foreground(ctx) {
                                ui.spinner();
                            }
                            ui.add_space(8.0);
                            ui.heading(tr(lang, "正在保存对局数据", "Saving session data"));
                            ui.add_space(6.0);
                            ui.label(tr(
                                lang,
                                "正在核对最后一局，完成后将自动退出。",
                                "Checking the last session. The app will close automatically.",
                            ));
                        });
                    })
                    .response
                    .rect
            })
            .inner
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_close_waits_for_writer_but_tray_hide_keeps_collector_alive() {
        let ctx = egui::Context::default();
        let shutdown = Shutdown::default();
        shutdown.register(std::thread::current());
        let mut hidden = false;
        let mut frame = |close, follow| {
            let mut input = egui::RawInput::default();
            if close {
                input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .events
                    .push(egui::ViewportEvent::Close);
            }
            let out = ctx.run(input, |ctx| {
                handle(ctx, &shutdown, follow, &mut hidden, UiLang::Zh);
            });
            out.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .clone()
        };
        let hide = frame(true, true);
        assert!(hide.contains(&egui::ViewportCommand::CancelClose));
        assert!(hide.contains(&egui::ViewportCommand::Visible(false)));
        assert!(!shutdown.requested());
        let waiting = frame(true, false);
        assert!(waiting.contains(&egui::ViewportCommand::CancelClose));
        assert!(shutdown.requested());
        shutdown.complete();
        assert!(frame(false, false).contains(&egui::ViewportCommand::Close));
    }

    #[test]
    fn tray_hide_and_explicit_quit_are_distinct() {
        assert_eq!(
            action(true, true, false, false, Duration::ZERO),
            Action::Hide
        );
        assert_eq!(
            action(false, true, false, false, Duration::ZERO),
            Action::Continue
        );
        assert_eq!(action(false, true, true, false, SHOW_AFTER), Action::Show);
        assert_eq!(action(true, true, true, true, SHOW_AFTER), Action::Close);
    }

    #[test]
    fn prompt_only_for_slow_shutdown_and_no_second_deadline() {
        assert_eq!(
            action(true, false, false, true, Duration::ZERO),
            Action::Close
        );
        assert_eq!(
            action(true, false, true, false, Duration::from_millis(499)),
            Action::Wait
        );
        assert_eq!(action(false, false, true, false, SHOW_AFTER), Action::Show);
        assert_eq!(action(true, false, true, false, MAX_WAIT), Action::Close);
        let quit = Shutdown::default();
        quit.request();
        let first = *quit.start.get().unwrap();
        quit.request();
        assert_eq!(*quit.start.get().unwrap(), first);
    }
}
