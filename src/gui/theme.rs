//! macOS 石墨深灰（Graphite Dark）设计系统底座（`src/gui/theme.rs`）。
//!
//! 视觉基调对齐 macOS Sonoma 系统设置 / Xcode Instruments：
//! - **表面阶梯**：底层画布 `#0D0D0F` → 侧栏/面板 `#141416` → 一级卡片 `#1C1C1E`
//!   → 次级内嵌块 `#252528` → 抬升控件 `#3A3A3C`，完全依靠灰度明暗差区分层级。
//! - **去框线降噪**：外层卡片只用 1px 极低透明度白色发丝内描边 + 顶部 1px 反光高光，
//!   内层嵌套容器一律 `Stroke::NONE`。
//! - **动态主题色**：强调色与图表辅助色保存在无锁原子变量里，
//!   通过 `palette::accent()` / `palette::chart_secondary()` 读取，
//!   全库 1,200+ 处调用**零签名侵入**即可随用户在设置页选择的配色预设联动。
//! - **双字重排版**：额外注册系统自带的 Semibold 字族（`seguisb.ttf` / `msyhbd.ttc`），
//!   通过 [`RichTextExt::bold`] 提供真正的粗体字重（`egui 0.28` 的 `.strong()` 只改颜色不改字重）。

#![allow(float_literal_f32_fallback)]

use std::fs;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use eframe::egui::{self, *};

/// 粗体字族的注册名（见 [`RichTextExt::bold`]）。
pub(crate) const SEMIBOLD_FAMILY: &str = "graphite-semibold";

// ============================================================================
// 调色板与视觉常量（macOS 石墨深灰体系）
// ============================================================================

pub(crate) mod palette {
    use super::{AtomicBool, AtomicU32, Ordering};
    use eframe::egui::Color32;

    // ------------------------------------------------------------------
    // 表面阶梯（Elevated Surfaces）：越靠上越亮，靠明度差而非描边区分层级
    // ------------------------------------------------------------------

    /// 最底层画布 / 应用主背景 `#0D0D0F`
    pub const BG_ROOT: Color32 = Color32::from_rgb(13, 13, 15);
    /// 侧边栏与顶栏容器背景 `#141416`
    pub const BG_PANEL: Color32 = Color32::from_rgb(20, 20, 22);
    /// 一级卡片底色 `#1C1C1E`
    pub const BG_CARD: Color32 = Color32::from_rgb(28, 28, 30);
    /// 次级内嵌块 / 悬停态 / 胶囊内嵌底色 `#252528`
    pub const BG_CARD_ALT: Color32 = Color32::from_rgb(37, 37, 40);
    /// 抬升控件底色（分段滑块、按下态、选中条）`#3A3A3C`
    pub const BG_RAISED: Color32 = Color32::from_rgb(58, 58, 60);
    /// 纯暗图表画布底色 `#0F0F11`（比卡片略暗，形成柔和的内凹感）
    pub const BG_CANVAS: Color32 = Color32::from_rgb(15, 15, 17);

    // ------------------------------------------------------------------
    // 发丝线（Hairlines）：只用白色极低透明度，避免「盒子套盒子」的实线框
    // ------------------------------------------------------------------

    /// 标准 1px 发丝内描边（白色 7% 透明度；预乘 alpha 写法保证 `const` 可用）
    pub const BORDER: Color32 = Color32::from_rgba_premultiplied(18, 18, 18, 18);
    /// 强调态分隔 / 悬浮描边（白色 14% 透明度）
    pub const BORDER_STRONG: Color32 = Color32::from_rgba_premultiplied(36, 36, 36, 36);
    /// 卡片上边缘 1px 反光高光（Specular Top Hairline，白色 10% 透明度）
    pub const SPECULAR_TOP: Color32 = Color32::from_rgba_premultiplied(26, 26, 26, 26);
    /// 图表坐标网格线（白色 5% 透明度）
    pub const GRID_LINE: Color32 = Color32::from_rgba_premultiplied(13, 13, 13, 13);
    /// 图表坐标轴基线（白色 16% 透明度）
    pub const AXIS_LINE: Color32 = Color32::from_rgba_premultiplied(41, 41, 41, 41);

    // ------------------------------------------------------------------
    // 文本阶梯
    // ------------------------------------------------------------------

    /// 主文本 `#F5F5F7`
    pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(245, 245, 247);
    /// 次级文本 `#A1A1A6`
    pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(161, 161, 166);
    /// 弱化文本 / 脚注 `#6E6E73`
    pub const TEXT_MUTED: Color32 = Color32::from_rgb(110, 110, 115);
    /// 亮色主按钮 / 彩色胶囊上的深炭黑文字
    pub const TEXT_DARK: Color32 = Color32::from_rgb(13, 13, 15);

    // ------------------------------------------------------------------
    // 语义色（Apple System Colors · Dark）
    // ------------------------------------------------------------------

    /// 正向 / 命中 / 达标
    pub const GREEN: Color32 = Color32::from_rgb(48, 209, 88);
    /// 负向 / 脱靶 / 异常
    pub const RED: Color32 = Color32::from_rgb(255, 69, 58);
    /// 警示 / 待确认
    pub const AMBER: Color32 = Color32::from_rgb(255, 214, 10);
    /// 高亮标记（当前点 / 均值指针）
    pub const GOLD: Color32 = Color32::from_rgb(255, 214, 10);
    /// 第三序列色
    pub const ORANGE: Color32 = Color32::from_rgb(255, 159, 10);
    /// 计时板与得分曲线共用的纪录、节奏与命中率色。
    pub const RECORD_PURPLE: Color32 = Color32::from_rgb(184, 92, 255);
    pub const PACE_YELLOW: Color32 = Color32::from_rgb(245, 196, 40);
    pub const PACE_GREEN: Color32 = Color32::from_rgb(48, 209, 88);
    pub const ACC_CYAN: Color32 = Color32::from_rgb(56, 198, 232);
    /// 第四序列色
    pub const VIOLET: Color32 = Color32::from_rgb(191, 90, 242);
    /// 第五序列色
    pub const TEAL: Color32 = Color32::from_rgb(64, 200, 224);
    /// 均值虚线 / 热点核心
    #[allow(dead_code)]
    pub const MAGENTA: Color32 = Color32::from_rgb(255, 45, 146);

    // ------------------------------------------------------------------
    // 动态主题色（无锁原子变量，零签名侵入）
    // ------------------------------------------------------------------

    /// 主强调色（默认 Apple System Blue `#0A84FF`）
    static ACCENT_RGB: AtomicU32 = AtomicU32::new(0x00_0A_84_FF);
    /// 图表辅助色（默认 Indigo `#5E5CE6`）
    static SECONDARY_RGB: AtomicU32 = AtomicU32::new(0x00_5E_5C_E6);
    /// 全主题统一启用高对比冷暖渐变热力图
    static HYBRID_CHARTS: AtomicBool = AtomicBool::new(true);

    #[inline]
    fn unpack(v: u32) -> Color32 {
        Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }

    /// 当前主强调色（随设置页的配色预设 / 自定义取色器实时变化）。
    ///
    /// 原 `palette::accent()` 的语义替代：全库所有「主题色」调用点统一走这里。
    #[inline]
    pub fn accent() -> Color32 {
        unpack(ACCENT_RGB.load(Ordering::Relaxed))
    }

    /// 当前图表辅助色（随配色预设联动）。
    ///
    /// 原 `palette::chart_secondary()` 的语义替代。
    #[inline]
    pub fn chart_secondary() -> Color32 {
        unpack(SECONDARY_RGB.load(Ordering::Relaxed))
    }

    /// 把任意颜色按 **gamma 空间**预乘到指定透明度。
    ///
    /// 注意：`Color32::from_rgba_unmultiplied` 走的是**线性空间**预乘，
    /// 同样的 `alpha` 在深色底上会明显偏亮（低透明度被放大成实心色块）。
    /// 设计系统的柔和填充（选中底、胶囊底、面积渐变、提示块）统一走这里，
    /// 让 `alpha` 的语义与 CSS 一致、可预测。
    #[inline]
    pub fn tint(color: Color32, alpha: u8) -> Color32 {
        let k = alpha as f32 / 255.0;
        Color32::from_rgba_premultiplied(
            (color.r() as f32 * k).round() as u8,
            (color.g() as f32 * k).round() as u8,
            (color.b() as f32 * k).round() as u8,
            alpha,
        )
    }

    /// 带指定透明度的强调色（用于选中底、胶囊底、面积渐变等柔和填充）。
    #[inline]
    pub fn accent_soft(alpha: u8) -> Color32 {
        tint(accent(), alpha)
    }

    /// 带指定透明度的图表辅助色。
    #[inline]
    pub fn secondary_soft(alpha: u8) -> Color32 {
        tint(chart_secondary(), alpha)
    }

    /// 强调态描边（强调色 45% 透明度，避免高饱和实线框）。
    #[inline]
    pub fn border_accent() -> Color32 {
        accent_soft(115)
    }

    /// 强调色实心按钮/胶囊上的高对比前景色（WCAG 对比度取高者）。
    #[inline]
    pub fn on_accent_text() -> Color32 {
        contrast_text_on(accent())
    }

    #[inline]
    fn srgb_channel_linear(v: u8) -> f32 {
        let c = v as f32 / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    }

    /// WCAG 2.1 相对亮度。
    pub fn relative_luminance(c: Color32) -> f32 {
        0.2126 * srgb_channel_linear(c.r())
            + 0.7152 * srgb_channel_linear(c.g())
            + 0.0722 * srgb_channel_linear(c.b())
    }

    /// 两色的 WCAG 对比度（1.0 ~ 21.0）。
    pub fn wcag_contrast(a: Color32, b: Color32) -> f32 {
        let (la, lb) = (relative_luminance(a), relative_luminance(b));
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    /// 在任意实心底色上，从纯白与深炭黑中选对比度更高者（纯函数，无全局状态）。
    pub fn contrast_text_on(bg: Color32) -> Color32 {
        if wcag_contrast(bg, Color32::WHITE) >= wcag_contrast(bg, TEXT_DARK) {
            Color32::WHITE
        } else {
            TEXT_DARK
        }
    }

    /// 图表是否保留高对比冷暖渐变（全主题现已统一开启）。
    #[allow(dead_code)]
    #[inline]
    pub fn hybrid_charts() -> bool {
        HYBRID_CHARTS.load(Ordering::Relaxed)
    }

    /// 安装新的主题色（由设置页在启动时与用户切换预设时调用）。
    pub(crate) fn install(accent: [u8; 3], secondary: [u8; 3], hybrid_charts: bool) {
        let pack = |c: [u8; 3]| ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | (c[2] as u32);
        ACCENT_RGB.store(pack(accent), Ordering::Relaxed);
        SECONDARY_RGB.store(pack(secondary), Ordering::Relaxed);
        HYBRID_CHARTS.store(hybrid_charts, Ordering::Relaxed);
    }
}

/// 语义化排版字阶（单位：`pt`）。
///
/// 全库散落的 `9.5 / 10.5 / 11.5 / 11.8 / 13.5` 等随意字号统一收口到这里，
/// 拉开「浅灰小标签」与「紧凑粗体 KPI 大数字」的视觉对比。
pub(crate) mod type_scale {
    pub const MICRO: f32 = 9.5;
    pub const HERO_SCORE: f32 = 28.0;
    /// KPI 大数字 / 空态主标题
    pub const HERO: f32 = 24.0;
    /// 页面标题
    pub const PAGE_TITLE: f32 = 16.0;
    /// 区块卡片标题
    pub const SECTION_TITLE: f32 = 13.5;
    /// 正文
    pub const BODY: f32 = 12.0;
    /// 次级正文 / 表格内容
    pub const CAPTION: f32 = 11.0;
    /// 脚注 / 坐标轴刻度 / 图例
    pub const FOOTNOTE: f32 = 10.0;
}

/// 构造一个使用 Semibold 字族的 [`FontId`]（真正的粗体字重）。
///
/// 通过 `TextStyle::Heading` 间接解析字族：`apply_visuals` 会把 `Heading` 绑定到
/// Semibold 字族，因此运行期拿到真正的粗体；而在未初始化设计系统的无头单测里
/// 会安全回退到 `Proportional`，不会触发 `FontFamily::Name(...) is not bound` panic。
pub(crate) fn semibold_font(ctx: &egui::Context, size: f32) -> FontId {
    let mut id = ctx
        .style()
        .text_styles
        .get(&TextStyle::Heading)
        .cloned()
        .unwrap_or_else(|| FontId::proportional(size));
    id.size = size;
    id
}

/// [`RichText`] 的设计系统扩展。
///
/// `egui 0.28` 的 [`RichText::strong`] 只会把文字颜色切到 `strong_text_color`，
/// 并不会改变字重；本扩展把文字样式切到 `TextStyle::Heading`
/// （`apply_visuals` 已将其绑定到 Semibold 字族），
/// 从而在不破坏字号覆盖（`.size()` 只改字号、保留字族）的前提下提供真正的粗体。
pub(crate) trait RichTextExt {
    /// 使用 Semibold 字族渲染（真正的粗体字重），同时保留 `strong` 的提亮语义。
    fn bold(self) -> Self;
}

impl RichTextExt for RichText {
    fn bold(self) -> Self {
        self.strong().text_style(TextStyle::Heading)
    }
}

/// 应用当前主题色到 `egui::Visuals`（强调色变化后需重跑一次）。
pub(crate) fn apply_visuals(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();

    visuals.panel_fill = palette::BG_ROOT;
    visuals.window_fill = palette::BG_PANEL;
    visuals.window_rounding = Rounding::same(12.0);
    visuals.window_stroke = Stroke::new(1.0, palette::BORDER_STRONG);
    visuals.extreme_bg_color = palette::BG_CANVAS;
    visuals.faint_bg_color = palette::BG_CARD_ALT;
    visuals.hyperlink_color = palette::accent();

    let ctrl_rounding = Rounding::same(7.0);
    visuals.widgets.noninteractive.bg_fill = palette::BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::NONE;
    visuals.widgets.noninteractive.rounding = ctrl_rounding;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, palette::TEXT_SECONDARY);

    visuals.widgets.inactive.bg_fill = palette::BG_CARD_ALT;
    visuals.widgets.inactive.weak_bg_fill = palette::BG_CARD_ALT;
    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    visuals.widgets.inactive.rounding = ctrl_rounding;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, palette::TEXT_PRIMARY);

    visuals.widgets.hovered.bg_fill = palette::BG_RAISED;
    visuals.widgets.hovered.weak_bg_fill = palette::BG_RAISED;
    visuals.widgets.hovered.bg_stroke = Stroke::NONE;
    visuals.widgets.hovered.rounding = ctrl_rounding;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, palette::TEXT_PRIMARY);

    visuals.widgets.active.bg_fill = palette::BG_RAISED;
    visuals.widgets.active.weak_bg_fill = palette::BG_RAISED;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, palette::border_accent());
    visuals.widgets.active.rounding = ctrl_rounding;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, palette::TEXT_PRIMARY);

    visuals.widgets.open.bg_fill = palette::BG_CARD_ALT;
    visuals.widgets.open.weak_bg_fill = palette::BG_CARD_ALT;
    visuals.widgets.open.bg_stroke = Stroke::NONE;
    visuals.widgets.open.rounding = ctrl_rounding;
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, palette::TEXT_PRIMARY);

    // 文本选中态：柔和的强调色底
    visuals.selection.bg_fill = palette::accent_soft(72);
    visuals.selection.stroke = Stroke::new(1.0, palette::accent_soft(140));

    ctx.set_visuals(visuals);

    ctx.style_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style.spacing.button_padding = Vec2::new(10.0, 5.0);
        style.spacing.window_margin = Margin::same(14.0);
        style.spacing.indent = 14.0;
        // 统一语义字阶：Body 12 / Button 12 / Small 10.5 / Heading 13.5
        style.text_styles.insert(
            TextStyle::Body,
            FontId::proportional(type_scale::BODY),
        );
        style.text_styles.insert(
            TextStyle::Button,
            FontId::proportional(type_scale::BODY),
        );
        style.text_styles.insert(
            TextStyle::Small,
            FontId::proportional(type_scale::CAPTION - 0.5),
        );
        // Heading 绑定到 Semibold 字族：RichTextExt::bold 与 semibold_font 都走这条解析路径
        style.text_styles.insert(
            TextStyle::Heading,
            FontId::new(
                type_scale::SECTION_TITLE,
                FontFamily::Name(Arc::from(SEMIBOLD_FAMILY)),
            ),
        );
        style.text_styles.insert(
            TextStyle::Monospace,
            FontId::monospace(type_scale::CAPTION),
        );
    });
}

/// 初始化 `egui::Visuals` 与系统双字重字体。
pub(crate) fn configure_visuals_and_fonts(ctx: &egui::Context) {
    apply_visuals(ctx);
    install_fonts(ctx);
}

/// 注册系统自带的 Regular / Semibold 双字重字体（不内嵌任何外部字体文件）。
///
/// 拉丁字符优先走 Segoe UI（更接近 SF Pro 的比例），中日韩字符回退到微软雅黑。
/// 全部路径缺失时静默回退 `egui` 内置字体，保证跨平台可编译可运行。
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let mut register = |key: &str, candidates: &[&str]| -> bool {
        for path in candidates {
            if let Ok(bytes) = fs::read(path) {
                fonts
                    .font_data
                    .insert(key.to_owned(), FontData::from_owned(bytes));
                return true;
            }
        }
        false
    };

    let has_regular = register(
        "graphite_regular",
        &[
            "C:\\Windows\\Fonts\\segoeui.ttf",
            "C:\\Windows\\Fonts\\msyh.ttc",
            "/System/Library/Fonts/SFNS.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ],
    );
    let has_semibold = register(
        "graphite_semibold_face",
        &[
            "C:\\Windows\\Fonts\\seguisb.ttf",
            "C:\\Windows\\Fonts\\segoeuib.ttf",
            "C:\\Windows\\Fonts\\msyhbd.ttc",
            "/System/Library/Fonts/SFNS.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        ],
    );
    let has_cjk = register(
        "graphite_cjk",
        &[
            "C:\\Windows\\Fonts\\msyh.ttc",
            "C:\\Windows\\Fonts\\simhei.ttf",
            "C:\\Windows\\Fonts\\simsun.ttc",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/System/Library/Fonts/PingFang.ttc",
        ],
    );
    let has_cjk_bold = register(
        "graphite_cjk_bold",
        &[
            "C:\\Windows\\Fonts\\msyhbd.ttc",
            "C:\\Windows\\Fonts\\simhei.ttf",
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
            "/System/Library/Fonts/PingFang.ttc",
        ],
    );
    let has_symbol = register(
        "graphite_symbol",
        &[
            "C:\\Windows\\Fonts\\seguisym.ttf",
            "/System/Library/Fonts/Apple Symbols.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ],
    );

    let default_proportional = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let default_monospace = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    // Regular：拉丁主字体 + CJK 回退 + egui 内置 emoji
    let mut proportional = Vec::new();
    if has_regular {
        proportional.push("graphite_regular".to_owned());
    }
    if has_cjk {
        proportional.push("graphite_cjk".to_owned());
    }
    if has_symbol {
        proportional.push("graphite_symbol".to_owned());
    }
    proportional.extend(default_proportional.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Proportional, proportional);

    let mut monospace = default_monospace.clone();
    if has_cjk {
        monospace.push("graphite_cjk".to_owned());
    }
    if has_symbol {
        monospace.push("graphite_symbol".to_owned());
    }
    fonts.families.insert(FontFamily::Monospace, monospace);

    // Semibold：真正的粗体字族（拉丁 Semibold → CJK Bold → Regular → 内置 emoji）
    let mut semibold = Vec::new();
    if has_semibold {
        semibold.push("graphite_semibold_face".to_owned());
    }
    if has_cjk_bold {
        semibold.push("graphite_cjk_bold".to_owned());
    }
    if has_cjk {
        semibold.push("graphite_cjk".to_owned());
    }
    if has_regular {
        semibold.push("graphite_regular".to_owned());
    }
    if has_symbol {
        semibold.push("graphite_symbol".to_owned());
    }
    semibold.extend(default_proportional.iter().cloned());
    fonts.families.insert(
        FontFamily::Name(Arc::from(SEMIBOLD_FAMILY)),
        semibold,
    );

    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::palette;
    use eframe::egui::Color32;

    #[test]
    fn test_contrast_text_on_picks_higher_wcag_contrast_without_global_state() {
        let samples: [[u8; 3]; 7] = [
            [255, 122, 26],
            [100, 210, 255],
            [10, 132, 255],
            [255, 255, 255],
            [0, 0, 0],
            [45, 50, 160],
            [94, 92, 230],
        ];
        for s in samples {
            let bg = Color32::from_rgb(s[0], s[1], s[2]);
            let fg = palette::contrast_text_on(bg);
            let other = if fg == Color32::WHITE {
                palette::TEXT_DARK
            } else {
                Color32::WHITE
            };
            let c = palette::wcag_contrast(bg, fg);
            assert!(c >= palette::wcag_contrast(bg, other), "{s:?} 未选对比度更高者");
            assert!(c >= 4.0, "{s:?} 最佳对比度仅 {c:.2}");
        }
        assert_eq!(
            palette::contrast_text_on(Color32::from_rgb(255, 255, 255)),
            palette::TEXT_DARK
        );
        assert_eq!(
            palette::contrast_text_on(Color32::from_rgb(45, 50, 160)),
            Color32::WHITE
        );
    }
}

#[cfg(test)]
mod audit_qa_probes {
    use super::*;

    /// QA-BUG-022：本机应用字体链缺字 U+25BE '▾' / U+25B8 '▸' / U+2713 '✓'，
    /// 但侧栏日期筛选按钮、review_charts 折叠按钮及多处状态文案仍把缺字字形直接写入 UI 文本。
    #[test]
    fn qa_bug_022_ui_text_glyphs_must_exist_in_app_font_chain() {
        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        for c in ['▾', '▸', '✓'] {
            let ok = ctx.fonts(|f| f.has_glyph(&egui::FontId::proportional(11.0), c));
            println!("[QA-BUG-022] glyph {c:?} U+{:04X} has_glyph={ok}", c as u32);
            assert!(ok, "应用字体链缺字 {c:?}（U+{:04X}），直接写入 UI 文本会渲染为豆腐块", c as u32);
        }
    }
}
