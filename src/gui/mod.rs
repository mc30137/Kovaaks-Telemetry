//! KovaaK's 瞄准遥测引擎原生桌面可视化模块 (`eframe` / `egui`)。
//!
//! 对外暴露共享状态类型 [`CollectorStatus`]、[`AppSharedState`]，以及启动桌面窗口的入口函数 [`launch_gui`]。

pub(crate) mod aimlabs_heatmap;
pub mod app;
pub(crate) mod coach_export;
pub mod comparison_insights;
pub mod data;
pub(crate) mod glossary;
pub(crate) mod html_report;
pub(crate) mod i18n;
pub(crate) mod local_insights;
pub(crate) mod pages;
pub mod sens_lab;
pub(crate) mod replay_math;
pub(crate) mod replay_panel;
pub mod settings;
#[cfg(test)]
pub(crate) mod screenshot;
#[cfg(test)]
pub(crate) mod screenshot_gallery;
pub(crate) mod storage_panel;
pub(crate) mod tabs;
pub(crate) mod theme;
pub(crate) mod updater;
pub(crate) mod widgets;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub use app::{
    format_epoch_ms_short_utc, is_backfill_coordinate_system, is_synthetic_scenario_hash,
    is_valid_3d_coordinate_system, parse_timestamp_utc_to_epoch_ms, AppSharedState,
    CollectorStatus, KovaaksCoachApp, TelemetryTab,
};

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
            .with_inner_size([1360.0, 840.0])
            .with_min_inner_size([960.0, 620.0])
            .with_visible(true)
            .with_active(true),
        // 降低空闲时的 GPU 唤醒开销，配合 InChallenge 500ms 休眠确保对局 0 掉帧
        vsync: true,
        ..Default::default()
    };

    eframe::run_native(
        "KovaaK's Aim Telemetry Coach",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(KovaaksCoachApp::new(
                cc,
                shared_state,
                sessions_dir,
            )))
        }),
    )
}