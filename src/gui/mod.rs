//! KovaaK's 瞄准遥测引擎原生桌面可视化模块 (`eframe` / `egui`)。
//!
//! 对外暴露共享状态类型 [`CollectorStatus`]、[`AppSharedState`]，以及启动桌面窗口的入口函数 [`launch_gui`]。

pub(crate) mod aimlabs_heatmap;
pub mod app;
pub(crate) mod coach_export;
pub(crate) mod coach_workspace;
pub mod comparison_insights;
pub mod data;
pub mod diagnosis_card;
mod celebration;
pub(crate) mod f1_reveal;
mod motion;
mod exit;
pub use exit::Shutdown;
pub(crate) mod glossary;
pub(crate) mod history_shell;
pub(crate) mod html_report;
pub(crate) mod i18n;
pub(crate) mod local_insights;
pub(crate) mod nav_icons;
pub(crate) mod official_detail;
pub(crate) mod official_history;
pub(crate) mod sector_best;
pub(crate) mod score_sectors;
pub(crate) mod onboarding;
pub(crate) mod pages;
pub(crate) mod rating_engine;
pub mod sens_lab;
pub(crate) mod replay_math;
pub(crate) mod replay_panel;
pub(crate) mod replay_spatial_overlay;
mod review_charts;
pub mod settings;
#[cfg(test)]
pub(crate) mod screenshot;
#[cfg(test)]
pub(crate) mod screenshot_gallery;
pub(crate) mod storage_panel;
pub(crate) mod tabs;
pub(crate) mod theme;
pub mod tray;
pub(crate) mod updater;
pub(crate) mod widgets;
pub mod window_restore;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub use app::{
    format_epoch_ms_short_utc, is_backfill_coordinate_system, is_synthetic_scenario_hash,
    is_valid_3d_coordinate_system, parse_timestamp_utc_to_epoch_ms, AppSharedState,
    CollectorDiagnostic, CollectorStatus, KovaaksCoachApp, MonitorControl, TelemetryTab,
    SHOW_REQ_FOREGROUND, SHOW_REQ_NONE, SHOW_REQ_NO_ACTIVATE,
};

/// 从编译期内嵌的 `assets/app_icon.ico` 中零依赖提取 64×64 32-bit BGRA DIB 帧并转为 RGBA，
/// 供 `ViewportBuilder::with_icon` 设置运行期窗口标题栏与任务栏图标。
pub(crate) fn load_app_window_icon() -> Option<eframe::egui::IconData> {
    const APP_ICON_ICO: &[u8] = include_bytes!("../../assets/app_icon.ico");
    if APP_ICON_ICO.len() < 6 {
        return None;
    }
    let reserved = u16::from_le_bytes([APP_ICON_ICO[0], APP_ICON_ICO[1]]);
    let ico_type = u16::from_le_bytes([APP_ICON_ICO[2], APP_ICON_ICO[3]]);
    let count = u16::from_le_bytes([APP_ICON_ICO[4], APP_ICON_ICO[5]]) as usize;
    if reserved != 0 || ico_type != 1 || APP_ICON_ICO.len() < 6 + count * 16 {
        return None;
    }

    let mut chosen: Option<(usize, usize, usize, usize)> = None;
    for i in 0..count {
        let base = 6 + i * 16;
        let w = match APP_ICON_ICO[base] {
            0 => 256usize,
            v => v as usize,
        };
        let h = match APP_ICON_ICO[base + 1] {
            0 => 256usize,
            v => v as usize,
        };
        let size = u32::from_le_bytes([
            APP_ICON_ICO[base + 8],
            APP_ICON_ICO[base + 9],
            APP_ICON_ICO[base + 10],
            APP_ICON_ICO[base + 11],
        ]) as usize;
        let offset = u32::from_le_bytes([
            APP_ICON_ICO[base + 12],
            APP_ICON_ICO[base + 13],
            APP_ICON_ICO[base + 14],
            APP_ICON_ICO[base + 15],
        ]) as usize;
        if w == 64 && h == 64 {
            chosen = Some((w, h, offset, size));
            break;
        }
    }

    let (w, h, offset, size) = chosen?;
    let pixel_bytes = w * h * 4;
    if offset + size > APP_ICON_ICO.len() || size < 40 + pixel_bytes {
        return None;
    }
    let dib = &APP_ICON_ICO[offset..offset + size];
    let header_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]) as usize;
    let bit_count = u16::from_le_bytes([dib[14], dib[15]]);
    if header_size != 40 || bit_count != 32 || dib.len() < 40 + pixel_bytes {
        return None;
    }

    let bgra = &dib[40..40 + pixel_bytes];
    let mut rgba = Vec::with_capacity(pixel_bytes);
    for y in 0..h {
        let src_row = (h - 1 - y) * w * 4;
        for x in 0..w {
            let p = src_row + x * 4;
            rgba.push(bgra[p + 2]);
            rgba.push(bgra[p + 1]);
            rgba.push(bgra[p]);
            rgba.push(bgra[p + 3]);
        }
    }

    Some(eframe::egui::IconData {
        rgba,
        width: w as u32,
        height: h as u32,
    })
}

/// 启动 KovaaK's 瞄准遥测原生桌面窗口（需在主线程调用）。
///
/// # 参数
/// - `shared_state`: 与后台 500Hz Memory / 1000Hz RawInput 采集线程共享的状态句柄。
/// - `sessions_dir`: 历史对局 JSON 存放目录，默认为 `output/sessions`。
pub fn launch_gui(
    shared_state: Arc<Mutex<AppSharedState>>,
    sessions_dir: impl Into<PathBuf>,
) -> eframe::Result<()> {
    launch_gui_with_options(shared_state, sessions_dir, true)
}

/// 启动 KovaaK's 瞄准遥测原生桌面窗口，并可控制首次显示是否抢占前台焦点。
///
/// 当跟随 KovaaK's 启动自动拉起界面时，传 `activate_on_start = false` 以避免打断游戏焦点。
pub fn launch_gui_with_options(
    shared_state: Arc<Mutex<AppSharedState>>,
    sessions_dir: impl Into<PathBuf>,
    activate_on_start: bool,
) -> eframe::Result<()> {
    let sessions_dir = sessions_dir.into();

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title(window_restore::MAIN_WINDOW_TITLE)
        .with_inner_size([
            window_restore::DEFAULT_WINDOW_INNER_W,
            window_restore::DEFAULT_WINDOW_INNER_H,
        ])
        .with_min_inner_size([
            window_restore::MIN_WINDOW_INNER_W,
            window_restore::MIN_WINDOW_INNER_H,
        ])
        .with_visible(true)
        .with_active(activate_on_start);
    if let Some(icon) = load_app_window_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let native_options = eframe::NativeOptions {
        viewport,
        // 降低空闲时的 GPU 唤醒开销，配合 InChallenge 500ms 休眠确保对局 0 掉帧
        vsync: true,
        ..Default::default()
    };

    eframe::run_native(
        window_restore::MAIN_WINDOW_TITLE,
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

#[cfg(test)]
mod tests {
    use super::load_app_window_icon;

    #[test]
    fn test_app_window_icon_ico_loads_valid_rgba() {
        let icon = load_app_window_icon().expect("应能从内嵌 app_icon.ico 解码 64x64 窗口图标");
        assert_eq!(icon.width, 64);
        assert_eq!(icon.height, 64);
        assert_eq!(icon.rgba.len(), 64 * 64 * 4);
        // 圆角外侧四角像素应为完全透明
        assert_eq!(icon.rgba[3], 0, "左上角圆角外侧应为透明");
        assert_eq!(icon.rgba[(63 * 4) + 3], 0, "右上角圆角外侧应为透明");
        // 图标中心像素应为完全不透明
        let center_alpha = icon.rgba[(32 * 64 + 32) * 4 + 3];
        assert_eq!(center_alpha, 255, "中心靶心区域应为不透明");
    }
}