//! 统一暗黑电竞调色板与 `egui` 视觉 / 中文字体初始化（`src/gui/theme.rs`）。
//!
//! 全部 Tab 与公共绘图组件统一从此处引用颜色常量，避免多份硬编码色值漂移。

#![allow(float_literal_f32_fallback)]

use std::fs;

use eframe::egui::{self, *};

// ============================================================================
// 调色板与视觉常量（暗黑电竞遥测风格）
// ============================================================================

pub(crate) mod palette {
    use eframe::egui::Color32;

    pub const BG_ROOT: Color32 = Color32::from_rgb(13, 17, 23);
    pub const BG_PANEL: Color32 = Color32::from_rgb(20, 25, 34);
    pub const BG_CARD: Color32 = Color32::from_rgb(26, 32, 44);
    pub const BG_CARD_ALT: Color32 = Color32::from_rgb(31, 39, 53);
    pub const BORDER: Color32 = Color32::from_rgb(46, 56, 74);
    pub const BORDER_ACCENT: Color32 = Color32::from_rgb(56, 189, 248);

    pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(236, 242, 248);
    pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(148, 163, 184);
    pub const TEXT_MUTED: Color32 = Color32::from_rgb(100, 116, 139);

    pub const CYAN: Color32 = Color32::from_rgb(56, 189, 248);
    pub const GREEN: Color32 = Color32::from_rgb(34, 197, 94);
    pub const RED: Color32 = Color32::from_rgb(239, 68, 68);
    pub const AMBER: Color32 = Color32::from_rgb(245, 158, 11);
    pub const GOLD: Color32 = Color32::from_rgb(250, 204, 21);
    pub const VIOLET: Color32 = Color32::from_rgb(168, 85, 247);
    pub const ORANGE: Color32 = Color32::from_rgb(249, 115, 22);
    pub const TEAL: Color32 = Color32::from_rgb(20, 184, 166);
}

pub(crate) fn configure_visuals_and_fonts(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = palette::BG_ROOT;
    visuals.window_fill = palette::BG_PANEL;
    visuals.extreme_bg_color = palette::BG_ROOT;
    visuals.faint_bg_color = palette::BG_CARD_ALT;
    visuals.widgets.noninteractive.bg_fill = palette::BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette::BORDER);
    visuals.widgets.inactive.bg_fill = palette::BG_CARD;
    visuals.widgets.hovered.bg_fill = palette::BG_CARD_ALT;
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(56, 189, 248, 70);
    visuals.selection.stroke = Stroke::new(1.0, palette::BORDER_ACCENT);
    ctx.set_visuals(visuals);

    // 尝试加载系统常见中文字体，若不存在则静默回退默认字体
    let candidate_fonts = [
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\simhei.ttf",
        "C:\\Windows\\Fonts\\simsun.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/System/Library/Fonts/PingFang.ttc",
    ];
    for font_path in candidate_fonts {
        if let Ok(bytes) = fs::read(font_path) {
            let mut fonts = FontDefinitions::default();
            fonts
                .font_data
                .insert("cjk_fallback".to_owned(), FontData::from_owned(bytes));
            if let Some(vec) = fonts.families.get_mut(&FontFamily::Proportional) {
                vec.insert(0, "cjk_fallback".to_owned());
            }
            if let Some(vec) = fonts.families.get_mut(&FontFamily::Monospace) {
                vec.push("cjk_fallback".to_owned());
            }
            ctx.set_fonts(fonts);
            break;
        }
    }
}
