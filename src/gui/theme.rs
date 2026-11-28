//! 统一暗黑电竞调色板与 `egui` 视觉 / 中文字体初始化（`src/gui/theme.rs`）。
//!
//! 视觉基调对齐 Aimlabs Pro 数据看板：哑光曜石黑灰层级、细腻 1px 描边、
//! 签名薄荷青主强调色、电光天蓝辅助色与高对比白底激活胶囊。

#![allow(float_literal_f32_fallback)]

use std::fs;

use eframe::egui::{self, *};

// ============================================================================
// 调色板与视觉常量（Aimlabs Pro 哑光曜石黑灰体系）
// ============================================================================

pub(crate) mod palette {
    use eframe::egui::Color32;

    /// 最底层画布 / 应用主背景 `#0B0D10`
    pub const BG_ROOT: Color32 = Color32::from_rgb(11, 13, 16);
    /// 侧边栏与顶栏容器背景 `#101217`
    pub const BG_PANEL: Color32 = Color32::from_rgb(16, 18, 23);
    /// 标准卡片底色 `#14171D`
    pub const BG_CARD: Color32 = Color32::from_rgb(20, 23, 29);
    /// 悬停态 / 次级容器 / 胶囊内嵌底色 `#1C2029`
    pub const BG_CARD_ALT: Color32 = Color32::from_rgb(28, 32, 41);
    /// 纯暗图表画布底色 `#0D0F13`
    pub const BG_CANVAS: Color32 = Color32::from_rgb(13, 15, 19);

    /// 标准细腻 1px 描边 `#262B37`
    pub const BORDER: Color32 = Color32::from_rgb(38, 43, 55);
    /// 强调态分隔 / 悬浮描边 `#384052`
    pub const BORDER_STRONG: Color32 = Color32::from_rgb(56, 64, 82);
    /// 选中与主题聚焦描边（Aimlabs 薄荷青 `#2DD4BF`）
    pub const BORDER_ACCENT: Color32 = Color32::from_rgb(45, 212, 191);

    pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(241, 245, 249);
    pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(148, 159, 178);
    pub const TEXT_MUTED: Color32 = Color32::from_rgb(95, 106, 124);
    /// 亮色主按钮 / 白底激活胶囊上的深炭黑文字
    pub const TEXT_DARK: Color32 = Color32::from_rgb(11, 13, 16);

    /// 主强调色：Aimlabs 薄荷青 `#2DD4BF`
    pub const CYAN: Color32 = Color32::from_rgb(45, 212, 191);
    /// 辅助亮蓝：球外脱靶光斑 / 辅助曲线 `#38BDF8`
    pub const SKY: Color32 = Color32::from_rgb(56, 189, 248);
    /// 品红霓虹：热力图核心热点 / 均值虚线 `#F452C4`
    #[allow(dead_code)]
    pub const MAGENTA: Color32 = Color32::from_rgb(244, 82, 196);
    pub const GREEN: Color32 = Color32::from_rgb(52, 211, 153);
    pub const RED: Color32 = Color32::from_rgb(248, 113, 113);
    pub const AMBER: Color32 = Color32::from_rgb(251, 191, 36);
    pub const GOLD: Color32 = Color32::from_rgb(245, 183, 49);
    pub const VIOLET: Color32 = Color32::from_rgb(167, 139, 250);
    pub const ORANGE: Color32 = Color32::from_rgb(251, 146, 60);
    pub const TEAL: Color32 = Color32::from_rgb(20, 184, 166);
}

pub(crate) fn configure_visuals_and_fonts(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = palette::BG_ROOT;
    visuals.window_fill = palette::BG_PANEL;
    visuals.window_rounding = Rounding::same(12.0);
    visuals.window_stroke = Stroke::new(1.0, palette::BORDER_STRONG);
    visuals.extreme_bg_color = palette::BG_CANVAS;
    visuals.faint_bg_color = palette::BG_CARD_ALT;

    let ctrl_rounding = Rounding::same(8.0);
    visuals.widgets.noninteractive.bg_fill = palette::BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette::BORDER);
    visuals.widgets.noninteractive.rounding = ctrl_rounding;

    visuals.widgets.inactive.bg_fill = palette::BG_CARD;
    visuals.widgets.inactive.weak_bg_fill = palette::BG_CARD;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, palette::BORDER);
    visuals.widgets.inactive.rounding = ctrl_rounding;

    visuals.widgets.hovered.bg_fill = palette::BG_CARD_ALT;
    visuals.widgets.hovered.weak_bg_fill = palette::BG_CARD_ALT;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, palette::BORDER_STRONG);
    visuals.widgets.hovered.rounding = ctrl_rounding;

    visuals.widgets.active.bg_fill = palette::BG_CARD_ALT;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, palette::BORDER_ACCENT);
    visuals.widgets.active.rounding = ctrl_rounding;

    visuals.widgets.open.bg_fill = palette::BG_CARD_ALT;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, palette::BORDER_STRONG);
    visuals.widgets.open.rounding = ctrl_rounding;

    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(45, 212, 191, 55);
    visuals.selection.stroke = Stroke::new(1.0, palette::BORDER_ACCENT);
    ctx.set_visuals(visuals);

    ctx.style_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style.spacing.button_padding = Vec2::new(10.0, 5.0);
        style.spacing.window_margin = Margin::same(14.0);
    });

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
