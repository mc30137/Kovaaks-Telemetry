//! 一级导航栏 6 枚线性矢量图标（`src/gui/nav_icons.rs`）。
//!
//! 全部图标只用 `egui::Painter` 按 `24×24` 定稿 SVG 原稿坐标 1:1 绘制，
//! **不引入任何 SVG / 字体图标依赖**，也不触碰 `Cargo.toml` / `Cargo.lock`。
//!
//! 图标清单与定稿 SVG 原稿一一对应（`stroke-width: 1.75`，圆头圆角）：
//! - [`NavIcon::History`]   `1B` 历史记录（回溯弧 + 箭头 + 折线趋势）
//! - [`NavIcon::Overview`]  `2C` 概览（圆角日历 + 顶线 + 2×2 明暗圆点）
//! - [`NavIcon::Rating`]    `3I` 能力评分（3 根空心圆角柱 + 顶实心点）
//! - [`NavIcon::SensLab`]   `4B` 灵敏度教练（胶囊鼠标 + 滚轮 + 0.35 透明分界线）
//! - [`NavIcon::AiCoach`]   `5A` AI 教练（大空心四角星 + 右下实心小四角星）
//! - [`NavIcon::Settings`]  `6B` 设置（尖顶六边螺母 + 中心圆）
//!
//! 另含导航折叠键 [`nav_toggle_button`]：手绘汉堡图标，展开 / 折叠两态**共用同一枚按钮**
//! （对齐原型 `.icon-btn` 的 `28×28` + 圆角 4）。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{self, Align2, Color32, Pos2, Rect, Rounding, Sense, Stroke, Vec2};

use crate::gui::i18n::{tr, UiLang};
use crate::gui::theme::{palette, semibold_font, type_scale};

/// 逻辑 viewBox 边长：所有图标路径坐标都在 `[0, 24]²` 内描述。
pub(crate) const NAV_ICON_VIEWBOX: f32 = 24.0;
/// 图标逻辑绘制区边长（与 HTML 原型一致的 `19×19` 居中矩形）。
pub(crate) const NAV_ICON_SIZE: f32 = 19.0;
/// 导航栏展开态宽度（生产、画廊与无头测试共用）。
pub(crate) const NAV_WIDTH_EXPANDED: f32 = 188.0;
/// 导航栏折叠态宽度。
pub(crate) const NAV_WIDTH_COLLAPSED: f32 = 56.0;
/// 线宽（viewBox 单位，1:1 对齐定稿 SVG `stroke-width="1.75"`）。
const ICON_STROKE_VB: f32 = 1.75;
/// AI 教练角标蓝（对齐原型 `--blue: #58b8ff`）。
const BADGE_BLUE: Color32 = Color32::from_rgb(88, 184, 255);

/// 6 枚一级导航图标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavIcon {
    /// `1B` 历史记录：回溯弧 + 上升折线
    History,
    /// `2C` 概览：圆角训练日历
    Overview,
    /// `3I` 能力评分：分项领奖柱
    Rating,
    /// `4B` 灵敏度教练：鼠标 DPI
    SensLab,
    /// `5A` AI 教练：双星火花
    AiCoach,
    /// `6B` 设置：尖顶六边螺母
    Settings,
}

// ============================================================================
// viewBox → 屏幕坐标换算
// ============================================================================

/// 把 viewBox 坐标 `(x, y)` 映射到目标矩形 `rect` 内的屏幕位置。
#[inline]
pub(crate) fn map_viewbox_point(rect: Rect, x: f32, y: f32) -> Pos2 {
    let scale = rect.width().min(rect.height()) / NAV_ICON_VIEWBOX;
    let origin = rect.center() - Vec2::splat(NAV_ICON_VIEWBOX * 0.5 * scale);
    Pos2::new(origin.x + x * scale, origin.y + y * scale)
}

/// 目标矩形对应的屏幕线宽（viewBox 线宽按缩放比例换算）。
#[inline]
pub(crate) fn icon_stroke_width(rect: Rect) -> f32 {
    ICON_STROKE_VB * rect.width().min(rect.height()) / NAV_ICON_VIEWBOX
}

/// 生成圆弧折线点（`y` 向下，角度增大为顺时针）。
fn arc_points(cx: f32, cy: f32, r: f32, from_deg: f32, to_deg: f32, steps: usize) -> Vec<(f32, f32)> {
    (0..=steps)
        .map(|i| {
            let deg = from_deg + (to_deg - from_deg) * (i as f32 / steps as f32);
            let a = deg.to_radians();
            (cx + r * a.cos(), cy + r * a.sin())
        })
        .collect()
}

// ============================================================================
// 绘制笔画：圆头圆角 + 透明度支持 + 实心星形
// ============================================================================

struct IconBrush<'a> {
    painter: &'a egui::Painter,
    rect: Rect,
    scale: f32,
    stroke_w: f32,
    color: Color32,
}

impl<'a> IconBrush<'a> {
    fn new(painter: &'a egui::Painter, rect: Rect, color: Color32) -> Self {
        let scale = rect.width().min(rect.height()) / NAV_ICON_VIEWBOX;
        Self {
            painter,
            rect,
            scale,
            stroke_w: icon_stroke_width(rect),
            color,
        }
    }

    #[inline]
    fn pt(&self, x: f32, y: f32) -> Pos2 {
        map_viewbox_point(self.rect, x, y)
    }

    #[inline]
    fn color_alpha(&self, alpha: f32) -> Color32 {
        if alpha >= 0.999 {
            self.color
        } else {
            let a = (self.color.a() as f32 * alpha.clamp(0.0, 1.0)).round() as u8;
            palette::tint(self.color, a)
        }
    }

    /// 绘制折线，并在每个端点与拐点补同色实心圆，实现 SVG `round` 线帽/拐角语义。
    fn line_alpha(&self, points: &[(f32, f32)], alpha: f32) {
        if points.len() < 2 {
            return;
        }
        let col = self.color_alpha(alpha);
        let stroke = Stroke::new(self.stroke_w, col);
        let screen: Vec<Pos2> = points.iter().map(|&(x, y)| self.pt(x, y)).collect();
        if screen.len() == 2 {
            self.painter.line_segment([screen[0], screen[1]], stroke);
        } else {
            self.painter.add(egui::Shape::line(screen.clone(), stroke));
        }
        let cap_r = self.stroke_w * 0.5;
        for p in &screen {
            self.painter.circle_filled(*p, cap_r, col);
        }
    }

    #[inline]
    fn line(&self, points: &[(f32, f32)]) {
        self.line_alpha(points, 1.0);
    }

    /// 圆角矩形描边（对齐 `<rect x y width height rx/>`）。
    fn stroke_round_rect(&self, x: f32, y: f32, w: f32, h: f32, rx: f32, alpha: f32) {
        let col = self.color_alpha(alpha);
        let r = Rect::from_min_max(self.pt(x, y), self.pt(x + w, y + h));
        self.painter.rect_stroke(
            r,
            Rounding::same(rx * self.scale),
            Stroke::new(self.stroke_w, col),
        );
    }

    /// 描边圆（圆心与半径均为 viewBox 坐标）。
    fn circle(&self, cx: f32, cy: f32, r: f32) {
        self.painter.circle_stroke(
            self.pt(cx, cy),
            r * self.scale,
            Stroke::new(self.stroke_w, self.color),
        );
    }

    /// 实心圆点（viewBox 坐标，支持透明度）。
    fn dot_alpha(&self, cx: f32, cy: f32, r: f32, alpha: f32) {
        self.painter
            .circle_filled(self.pt(cx, cy), r * self.scale, self.color_alpha(alpha));
    }

    /// 实心四角星（拆分为中心凸四边形 + 4 个外凸三角形，避免凹多边形光栅化缺角）。
    fn fill_four_star(&self, cx: f32, cy: f32, outer: f32, inner: f32) {
        let top = self.pt(cx, cy - outer);
        let right = self.pt(cx + outer, cy);
        let bottom = self.pt(cx, cy + outer);
        let left = self.pt(cx - outer, cy);

        let tr = self.pt(cx + inner, cy - inner);
        let br = self.pt(cx + inner, cy + inner);
        let bl = self.pt(cx - inner, cy + inner);
        let tl = self.pt(cx - inner, cy - inner);

        for poly in [
            vec![tl, tr, br, bl],
            vec![tl, top, tr],
            vec![tr, right, br],
            vec![br, bottom, bl],
            vec![bl, left, tl],
        ] {
            self.painter
                .add(egui::Shape::convex_polygon(poly, self.color, Stroke::NONE));
        }
    }
}

// ============================================================================
// 6 枚图标路径（1:1 对齐定稿 SVG 原稿）
// ============================================================================

fn draw_icon(brush: &IconBrush<'_>, icon: NavIcon) {
    match icon {
        // 01_history_1B.svg:
        // <path d="M4.5 9.5A8 8 0 1 1 6.3 17.5"/>
        // <path d="M4.5 5.5V9.5H8.5"/>
        // <path d="M8.5 13.5L11 11L13.5 13L16 9.5"/>
        NavIcon::History => {
            // 精确求解圆心 (12.102, 11.992), r = 8.0，使起止点精确落在 (4.5, 9.5) 与 (6.3, 17.5)
            let arc = arc_points(12.102, 11.992, 8.0, 198.15, 496.49, 28);
            brush.line(&arc);
            brush.line(&[(4.5, 5.5), (4.5, 9.5), (8.5, 9.5)]);
            brush.line(&[(8.5, 13.5), (11.0, 11.0), (13.5, 13.0), (16.0, 9.5)]);
        }
        // 02_overview_2C.svg:
        // <rect x="4" y="5.5" width="16" height="14.5" rx="2.8"/>
        // <path d="M8 3.5V6.5M16 3.5V6.5M4 10H20"/>
        // 4 个 2x2 明暗圆点
        NavIcon::Overview => {
            brush.stroke_round_rect(4.0, 5.5, 16.0, 14.5, 2.8, 1.0);
            brush.line(&[(8.0, 3.5), (8.0, 6.5)]);
            brush.line(&[(16.0, 3.5), (16.0, 6.5)]);
            brush.line(&[(4.0, 10.0), (20.0, 10.0)]);
            brush.dot_alpha(9.0, 14.0, 1.2, 1.0);
            brush.dot_alpha(15.0, 14.0, 1.2, 0.5);
            brush.dot_alpha(9.0, 17.2, 1.2, 0.5);
            brush.dot_alpha(15.0, 17.2, 1.2, 1.0);
        }
        // 03_rating_3I.svg:
        // 3 根空心圆角矩形柱（左右 0.7 透明）+ 顶实心圆点
        NavIcon::Rating => {
            brush.stroke_round_rect(4.0, 12.5, 4.0, 7.0, 1.2, 0.7);
            brush.stroke_round_rect(10.0, 6.5, 4.0, 13.0, 1.2, 1.0);
            brush.stroke_round_rect(16.0, 10.0, 4.0, 9.5, 1.2, 0.7);
            brush.dot_alpha(12.0, 3.8, 1.1, 1.0);
        }
        // 04_sens_4B.svg:
        // 胶囊鼠标 + 滚轮 + 0.35 透明分界横线
        NavIcon::SensLab => {
            brush.stroke_round_rect(6.5, 3.5, 11.0, 17.0, 5.5, 1.0);
            brush.line(&[(12.0, 7.0), (12.0, 10.5)]);
            brush.line_alpha(&[(6.8, 11.5), (17.2, 11.5)], 0.35);
        }
        // 05_coach_5A.svg:
        // 大空心四角星 + 右下实心小四角星
        NavIcon::AiCoach => {
            brush.line(&[
                (11.0, 3.8),
                (12.7, 8.8),
                (17.7, 10.5),
                (12.7, 12.2),
                (11.0, 17.2),
                (9.3, 12.2),
                (4.3, 10.5),
                (9.3, 8.8),
                (11.0, 3.8),
            ]);
            brush.fill_four_star(18.0, 17.5, 3.0, 0.8);
        }
        // 06_settings_6B.svg:
        // 尖顶竖放六边形 + 中心圆
        NavIcon::Settings => {
            brush.line(&[
                (12.0, 3.4),
                (19.4, 7.7),
                (19.4, 16.3),
                (12.0, 20.6),
                (4.6, 16.3),
                (4.6, 7.7),
                (12.0, 3.4),
            ]);
            brush.circle(12.0, 12.0, 3.1);
        }
    }
}

/// 在目标矩形内绘制一枚图标。
pub(crate) fn paint_nav_icon(painter: &egui::Painter, rect: Rect, icon: NavIcon, color: Color32) {
    let brush = IconBrush::new(painter, rect, color);
    draw_icon(&brush, icon);
}

/// 选中图标使用主题强调色。
#[inline]
pub(crate) fn nav_icon_color(selected: bool, hovered: bool) -> Color32 {
    if selected {
        palette::accent()
    } else if hovered {
        palette::TEXT_PRIMARY
    } else {
        palette::TEXT_SECONDARY
    }
}

// ============================================================================
// 折叠态胶囊角标（AI 教练待导出局数，1~999）
// ============================================================================

/// 角标文案：`0` 不显示；`1..=999` 原样；超过 999 显示 `999+`。
pub(crate) fn badge_label(count: usize) -> Option<String> {
    if count == 0 {
        None
    } else if count > 999 {
        Some("999+".to_owned())
    } else {
        Some(count.to_string())
    }
}

/// 折叠态图标矩形：19×19 逻辑区居中于按钮。
pub(crate) fn collapsed_icon_rect(button: Rect, has_badge: bool) -> Rect {
    let mut center = button.center();
    if has_badge {
        center.y += 4.5;
    }
    Rect::from_center_size(center, Vec2::splat(NAV_ICON_SIZE))
}

/// 折叠态右上角胶囊角标矩形（蓝色底白字 + `BG_PANEL` 1.5px 描边，绝不遮挡 5A 图标）。
pub(crate) fn collapsed_badge_rect(button: Rect, count: usize) -> Rect {
    let digits = badge_label(count)
        .map(|s| s.chars().count())
        .unwrap_or(1)
        .max(1);
    let h = 15.0;
    let w = (6.0 + digits as f32 * 6.5).max(15.0);
    Rect::from_min_max(
        Pos2::new(button.max.x + 2.0 - w, button.min.y - 5.0),
        Pos2::new(button.max.x + 2.0, button.min.y - 5.0 + h),
    )
}

fn paint_collapsed_badge(ui: &egui::Ui, button: Rect, count: usize) {
    let Some(label) = badge_label(count) else {
        return;
    };
    let rect = collapsed_badge_rect(button, count);
    let rounding = Rounding::same(rect.height() * 0.5);
    ui.painter().rect_filled(rect, rounding, BADGE_BLUE);
    ui.painter()
        .rect_stroke(rect, rounding, Stroke::new(1.5, palette::BG_PANEL));
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        &label,
        semibold_font(ui.ctx(), 9.5),
        palette::contrast_text_on(BADGE_BLUE),
    );
}

// ============================================================================
// 展开与折叠导航共用状态底色和强调条
// ============================================================================

fn paint_nav_background(
    ui: &egui::Ui,
    rect: Rect,
    response: &egui::Response,
    selected: bool,
) -> (egui::Painter, Color32, Color32) {
    use super::motion::{animate_bool, ease_out_cubic, MotionTokens};
    use super::widgets::lerp_color;
    let tween = |key, value, duration| {
        ease_out_cubic(animate_bool(
            ui.ctx(),
            response.id.with(key),
            value,
            duration,
        ))
    };
    let hover = tween("hover", response.hovered(), MotionTokens::HOVER_SEC);
    let press = tween(
        "press",
        response.is_pointer_button_down_on(),
        MotionTokens::PRESS_SEC,
    );
    let selection = tween("selected", selected, MotionTokens::SELECTION_SEC);
    let rect = rect.shrink(press * 0.8);
    if hover > 0. {
        ui.painter().rect_filled(
            rect,
            6.,
            palette::tint(palette::BG_CARD, (255. * hover) as u8),
        );
    }
    if selection > 0. {
        let alpha = (255. * selection) as u8;
        ui.painter().rect(
            rect,
            6.,
            palette::tint(palette::BG_CARD_ALT, alpha),
            Stroke::new(
                1.,
                palette::tint(
                    Color32::WHITE,
                    (palette::BORDER_SUBTLE.a() as f32 * selection) as u8,
                ),
            ),
        );
        let bar = Rect::from_center_size(
            Pos2::new(rect.left() + 1.25, rect.center().y),
            Vec2::new(2.5, (rect.height() - 10.) * selection),
        );
        ui.painter()
            .rect_filled(bar, 1.25, palette::tint(palette::accent(), alpha));
    }
    let idle = lerp_color(
        nav_icon_color(false, false),
        nav_icon_color(false, true),
        hover,
    );
    let icon = lerp_color(idle, nav_icon_color(true, false), selection);
    let text = lerp_color(idle, palette::TEXT_PRIMARY, selection);
    let mut painter = ui.painter().clone();
    painter.multiply_opacity(0.8 + 0.2 * hover.max(selection));
    (painter, icon, text)
}

/// 折叠态图标按钮（`40×36`）。
pub(crate) fn collapsed_nav_button(
    ui: &mut egui::Ui,
    icon: NavIcon,
    selected: bool,
    hint: &str,
    badge: Option<usize>,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(40.0, 36.0), Sense::click());
    let (painter, icon_col, _) = paint_nav_background(ui, rect, &response, selected);
    paint_nav_icon(
        &painter,
        collapsed_icon_rect(rect, badge.is_some()),
        icon,
        icon_col,
    );
    if let Some(count) = badge {
        paint_collapsed_badge(ui, rect, count);
    }

    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.on_hover_text(hint)
}

/// 展开态导航按钮（`height 36px`，左侧 19×19 图标 + 标签 + 右侧静态蓝色角标）。
#[allow(dead_code)]
pub(crate) fn expanded_nav_button(
    ui: &mut egui::Ui,
    icon: NavIcon,
    label: &str,
    selected: bool,
    badge: Option<&str>,
) -> egui::Response {
    expanded_nav_button_fade(ui, icon, label, selected, badge, 1.)
}

pub(crate) fn expanded_nav_button_fade(
    ui: &mut egui::Ui,
    icon: NavIcon,
    label: &str,
    selected: bool,
    badge: Option<&str>,
    text_alpha: f32,
) -> egui::Response {
    let w = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(Vec2::new(w, 36.), Sense::click());
    let (icon_painter, icon_fg, fg) = paint_nav_background(ui, rect, &response, selected);
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.min.x + 20., rect.center().y),
        Vec2::splat(NAV_ICON_SIZE),
    );
    paint_nav_icon(&icon_painter, icon_rect, icon, icon_fg);
    let mut painter = ui.painter().with_clip_rect(rect);
    painter.multiply_opacity(text_alpha);
    let badge_width = badge.filter(|_| w > 86.).map_or(0., |s| {
        let font = semibold_font(ui.ctx(), 10.);
        let color = palette::contrast_text_on(BADGE_BLUE);
        let text = painter.layout_no_wrap(s.into(), font, color);
        let width = (text.size().x + 10.).max(18.);
        let center = Pos2::new(rect.right() - 8. - width * 0.5, rect.center().y);
        let pill = Rect::from_center_size(center, Vec2::new(width, 18.));
        painter.rect_filled(pill, 9., BADGE_BLUE);
        painter.galley(center - text.size() * 0.5, text, color);
        width + 5.
    });
    if text_alpha > 0. && w > 44. + badge_width {
        let bounds = Rect::from_min_max(
            Pos2::new(rect.min.x + 36., rect.min.y),
            Pos2::new(rect.max.x - 8. - badge_width, rect.max.y),
        );
        let font = if selected {
            semibold_font(ui.ctx(), type_scale::BODY)
        } else {
            egui::FontId::proportional(type_scale::BODY)
        };
        painter.set_clip_rect(bounds.intersect(ui.clip_rect()));
        painter.text(bounds.left_center(), Align2::LEFT_CENTER, label, font, fg);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

// ============================================================================
// 导航折叠键（展开 / 折叠两态共用同一枚按钮）
// ============================================================================

/// 折叠键按钮边长（对齐原型 `.icon-btn` 的 `28×28`）。
pub(crate) const NAV_TOGGLE_SIZE: f32 = 28.0;

/// 导航折叠键：手绘汉堡图标按钮，展开态与折叠态共用同一枚。
///
/// 三条横线用 `Painter` 手绘（圆头），**不依赖字体字形**：`☰`(U+2630) 与 `«`
/// 在本机字体链里都可能缺字或与原型风格不一致。
pub(crate) fn nav_toggle_button(ui: &mut egui::Ui, lang: UiLang) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(NAV_TOGGLE_SIZE), Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.painter().rect_filled(rect, 4., palette::BG_HOVER);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            Rounding::same(4.0),
            Stroke::new(1.5, palette::border_accent()),
        );
    }

    let col = if hovered {
        palette::TEXT_PRIMARY
    } else {
        palette::TEXT_SECONDARY
    };
    let stroke = Stroke::new(1.6, col);
    let half = 6.0_f32;
    for dy in [-4.0_f32, 0.0, 4.0] {
        let y = rect.center().y + dy;
        let a = Pos2::new(rect.center().x - half, y);
        let b = Pos2::new(rect.center().x + half, y);
        ui.painter().line_segment([a, b], stroke);
        ui.painter().circle_filled(a, stroke.width * 0.5, col);
        ui.painter().circle_filled(b, stroke.width * 0.5, col);
    }

    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.on_hover_text(tr(
        lang,
        "展开 / 收起导航栏",
        "Expand / Collapse Navigation",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_rect() -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::splat(NAV_ICON_SIZE))
    }

    #[test]
    fn test_viewbox_center_maps_to_rect_center() {
        let rect = test_rect();
        let center = map_viewbox_point(rect, 12.0, 12.0);
        assert!(
            (center.x - rect.center().x).abs() < 0.01
                && (center.y - rect.center().y).abs() < 0.01,
            "viewBox 中心应映射到目标矩形中心"
        );
        let corner = map_viewbox_point(rect, 0.0, 0.0);
        assert!(corner.x >= rect.min.x - 0.01 && corner.y >= rect.min.y - 0.01);
    }

    #[test]
    fn test_stroke_width_scales_proportionally() {
        let small = icon_stroke_width(Rect::from_min_size(
            Pos2::ZERO,
            Vec2::splat(NAV_ICON_SIZE),
        ));
        let large = icon_stroke_width(Rect::from_min_size(
            Pos2::ZERO,
            Vec2::splat(NAV_ICON_SIZE * 2.0),
        ));
        assert!((large - small * 2.0).abs() < 0.001, "线宽应随缩放等比放大");
    }

    #[test]
    fn test_all_six_icons_render_shapes() {
        let icons = [
            NavIcon::History,
            NavIcon::Overview,
            NavIcon::Rating,
            NavIcon::SensLab,
            NavIcon::AiCoach,
            NavIcon::Settings,
        ];
        for icon in icons {
            let ctx = egui::Context::default();
            let target = Rect::from_min_size(Pos2::new(10.0, 10.0), Vec2::splat(NAV_ICON_SIZE));
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 100.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        paint_nav_icon(ui.painter(), target, icon, palette::accent());
                    });
                },
            );
            let mut bounds = Rect::NOTHING;
            for s in &out.shapes {
                let r = s.shape.visual_bounding_rect();
                if r != Rect::NOTHING && r.min.x >= 0.0 && r.min.y >= 0.0 && r.max.x < 200.0 {
                    bounds = bounds.union(r);
                }
            }
            assert!(bounds.is_positive(), "{icon:?} 未产出可见图元");
            assert!(
                target.expand(2.0).contains_rect(bounds),
                "{icon:?} 绘制超出目标矩形: {bounds:?} vs {target:?}"
            );
        }
    }

    #[test]
    fn test_badge_label_covers_1_to_999() {
        assert_eq!(badge_label(0), None);
        assert_eq!(badge_label(1).as_deref(), Some("1"));
        assert_eq!(badge_label(42).as_deref(), Some("42"));
        assert_eq!(badge_label(999).as_deref(), Some("999"));
        assert_eq!(badge_label(1000).as_deref(), Some("999+"));
    }

    #[test]
    fn test_collapsed_badge_never_overlaps_icon() {
        let button = Rect::from_min_size(Pos2::ZERO, Vec2::new(40.0, 36.0));
        for count in [1, 9, 12, 99, 123, 999, 1000, 9999] {
            let icon = collapsed_icon_rect(button, true);
            let badge = collapsed_badge_rect(button, count);
            assert!(
                !icon.intersects(badge),
                "角标count={count} 不应遮挡 5A 图标：icon={icon:?} badge={badge:?}"
            );
        }
    }

    #[test]
    fn test_nav_icon_color_follows_state() {
        assert_eq!(nav_icon_color(true, false), palette::accent());
        assert_eq!(nav_icon_color(true, true), palette::accent());
        assert_eq!(nav_icon_color(false, true), palette::TEXT_PRIMARY);
        assert_eq!(nav_icon_color(false, false), palette::TEXT_SECONDARY);
    }
}
