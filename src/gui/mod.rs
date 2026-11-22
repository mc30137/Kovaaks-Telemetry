//! KovaaK's 瞄准遥测引擎原生桌面可视化模块 (`eframe` / `egui`)。
//!
//! 对外暴露共享状态类型 [`CollectorStatus`]、[`AppSharedState`]，以及启动桌面窗口的入口函数 [`launch_gui`]。

pub mod app;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub use app::{AppSharedState, CollectorStatus, KovaaksCoachApp, TelemetryTab};

/// 启动 KovaaK's 瞄准遥测原生桌面窗口（需在主线程调用）。
///
/// # 参数
/// - `shared_state`: 与后台 500Hz Memory / 1000Hz RawInput 采集线程共享的状态句柄。
/// - `sessions_dir`: 历史对局 JSON 存放目录，默认为 `output/sessions`。
pub fn launch_gui(
    shared_state: Arc<Mutex<AppSharedState>>,
    sessions_dir: impl Into<PathBuf>,
) -> eframe::Result<()> {
    let sessions_dir = sessions_dir.into();

    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("KovaaK's Aim Telemetry Coach")
            .with_inner_size([1440.0, 900.0])
            .with_min_inner_size([1080.0, 680.0])
            .with_visible(true)
            .with_active(true),
        // 降低空闲时的 GPU 唤醒开销，配合 InChallenge 500ms 休眠确保对局 0 掉帧
        vsync: true,
        ..Default::default()
    };

    eframe::run_native(
        "KovaaK's Aim Telemetry Coach",
        native_options,
        // 注：此处为 eframe 0.28 签名（返回 Result）。若使用 eframe 0.27，请改为 `Box::new(|cc| Box::new(...))`
        Box::new(move |cc| {
            Ok(Box::new(KovaaksCoachApp::new(
                cc,
                shared_state,
                sessions_dir,
            )))
        }),
    )
}