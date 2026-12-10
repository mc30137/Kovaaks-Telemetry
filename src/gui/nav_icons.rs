//! 一级导航栏 6 枚线性矢量图标（`src/gui/nav_icons.rs`）。
//!
//! 全部图标只用 `egui::Painter` 绘制，**不引入任何 SVG / 字体图标依赖**，
//! 也不触碰 `Cargo.toml` / `Cargo.lock`。所有路径先在 `24×24` 逻辑 viewBox
//! 坐标系中描述，再按目标矩形等比映射到屏幕：`stroke_width` 随缩放按比例计算。
//!
//! egui 0.28 的 `PathStroke` 没有 `line_cap` / `line_join` 字段，
//! 因此这里在每条折线的端点与拐点补画半径等于半线宽的实心圆，
//! 从而得到「圆头圆角」的线性图标语义（见 [`IconBrush::line`]）。
//!
//! 图标清单与 v2 规格书 §1.2 一一对应：
//! - [`NavIcon::History`]   `1B` 历史记录（回溯曲线）
//! - [`NavIcon::Overview`]  `2C` 概览（训练日历）
//! - [`NavIcon::Rating`]    `3I` 评分（分项领奖柱）
//! - [`NavIcon::SensLab`]   `4B` 灵敏度教练（鼠标 DPI）
//! - [`NavIcon::AiCoach`]   `5A` AI 教练（双星火花）
//! - [`NavIcon::Settings`]  `6B` 设置（六边螺母）

#![allow(float_literal_f32_fallback)]

use eframe::egui::{self, Align2, Color32, Pos2, Rect, Rounding, Sense, Stroke, Vec2};

use crate::gui::theme::{palette, semibold_font, type_scale};

/// 逻辑 viewBox 边长：所有图标路径坐标都在 `[0, 24]²` 内描述。
pub(crate) const NAV_ICON_VIEWBOX: f32 = 24.0;
/// 图标逻辑绘制区边长（折叠态 / 展开态共用的 19×19 居中矩形）。
pub(crate) const NAV_ICON_SIZE: f32 = 19.0;
/// 线宽（viewBox 单位），绘制时按 `scale` 换算为屏幕像素。
const ICON_STROKE_VB: f32 = 1.9;

/// 6 枚一级导航图标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NavIcon {
    /// `1B` 历史记录：回溯曲线
    History,
    /// `2C` 概览：训练日历
    Overview,
    /// `3I` 评分：分项领奖柱
    Rating,
    /// `4B` 灵敏度教练：鼠标 DPI
    SensLab,
    /// `5A` AI 教练：双星火花
    AiCoach,
    /// `6B` 设置：六边螺母
    Settings,
}

// ============================================================================
// viewBox → 屏幕的坐标换算（供绘制与单元测试共用）
// ============================================================================

/// 把 viewBox 坐标 `(x, y)` 映射到目标矩形 `rect` 内的屏幕位置。
///
/// viewBox 始终保持正方形并居中于 `rect`，因此折叠态与展开态使用同一套路径坐标
/// 即可自适应不同尺寸的按钮槽位。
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

/// 以 `(tip)` 为箭头尖、沿 `dir_deg` 方向生成箭头两翼。
fn arrow_wings(tip: (f32, f32), dir_deg: f32, len: f32, half: f32) -> [(f32, f32); 2] {
    let a = dir_deg.to_radians();
    let (dx, dy) = (a.cos(), a.sin());
    let (px, py) = (-dy, dx);
    let base = (tip.0 - dx * len, tip.1 - dy * len);
    [
        (base.0 + px * half, base.1 + py * half),
        (base.0 - px * half, base.1 - py * half),
    ]
}

/// 四角星（火花）的闭合折线点：外顶点与内凹点交替。
fn star_points(cx: f32, cy: f32, outer: f32, inner: f32) -> Vec<(f32, f32)> {
    vec![
        (cx, cy - outer),
        (cx + inner, cy - inner),
        (cx + outer, cy),
        (cx + inner, cy + inner),
        (cx, cy + outer),
        (cx - inner, cy + inner),
        (cx - outer, cy),
        (cx - inner, cy - inner),
        (cx, cy - outer),
    ]
}

// ============================================================================
// 绘制笔画：折线 + 圆头圆角
// ============================================================================

struct IconBrush<'a> {
    painter: &'a egui::Painter,
    rect: Rect,
    stroke: Stroke,
    color: Color32,
}

impl<'a> IconBrush<'a> {
    fn new(painter: &'a egui::Painter, rect: Rect, color: Color32) -> Self {
        Self {
            painter,
            rect,
            stroke: Stroke::new(icon_stroke_width(rect), color),
            color,
        }
    }

    #[inline]
    fn pt(&self, x: f32, y: f32) -> Pos2 {
        map_viewbox_point(self.rect, x, y)
    }

    /// 绘制折线，并在**每个端点与拐点补同色实心圆**。
    ///
    /// egui 0.28 的线段默认是平头平角，补圆后即在视觉上获得圆头圆角语义；
    /// 圆半径取半线宽，放大到任意尺寸都保持一致比例。
    fn line(&self, points: &[(f32, f32)]) {
        if points.len() < 2 {
            return;
        }
        let screen: Vec<Pos2> = points.iter().map(|&(x, y)| self.pt(x, y)).collect();
        if screen.len() == 2 {
            self.painter.line_segment([screen[0], screen[1]], self.stroke);
        } else {
            self.painter.add(egui::Shape::line(screen.clone(), self.stroke));
        }
        let cap_r = self.stroke.width * 0.5;
        for p in &screen {
            self.painter.circle_filled(*p, cap_r, self.color);
        }
    }

    /// 描边圆（圆心与半径均为 viewBox 坐标）。
    fn circle(&self, cx: f32, cy: f32, r: f32) {
        let scale = self.rect.width().min(self.rect.height()) / NAV_ICON_VIEWBOX;
        self.painter
            .circle_stroke(self.pt(cx, cy), r * scale, self.stroke);
    }

    /// 实心圆点（viewBox 坐标）。
    fn dot(&self, cx: f32, cy: f32, r: f32) {
        let scale = self.rect.width().min(self.rect.height()) / NAV_ICON_VIEWBOX;
        self.painter.circle_filled(self.pt(cx, cy), r * scale, self.color);
    }
}

// ============================================================================
// 6 枚图标路径（24×24 viewBox）
// ============================================================================

fn draw_icon(brush: &IconBrush<'_>, icon: NavIcon) {
    match icon {
        // 1B 历史记录：带箭头的回溯弧线
        NavIcon::History => {
            let arc = arc_points(12.0, 12.0, 7.5, 300.0, 600.0, 18);
            brush.line(&arc);
            let tip = (8.25, 5.50);
            let [w1, w2] = arrow_wings(tip, -30.0, 4.2, 2.4);
            brush.line(&[w1, tip, w2]);
        }
        // 2C 概览：带装订线与日期点的训练日历
        NavIcon::Overview => {
            brush.line(&[
                (6.0, 5.0),
                (18.0, 5.0),
                (20.0, 7.0),
                (20.0, 18.0),
                (18.0, 20.0),
                (6.0, 20.0),
                (4.0, 18.0),
                (4.0, 7.0),
                (6.0, 5.0),
            ]);
            brush.line(&[(8.0, 2.5), (8.0, 7.0)]);
            brush.line(&[(16.0, 2.5), (16.0, 7.0)]);
            for &(x, y) in &[(8.0, 12.0), (16.0, 12.0), (8.0, 16.0), (16.0, 16.0)] {
                brush.dot(x, y, 0.9);
            }
            brush.dot(12.0, 12.0, 1.4);
            brush.dot(12.0, 16.0, 1.4);
        }
        // 3I 评分：分项领奖柱
        NavIcon::Rating => {
            brush.line(&[(4.0, 20.0), (20.0, 20.0)]);
            brush.line(&[(7.0, 19.0), (7.0, 13.0)]);
            brush.line(&[(12.0, 19.0), (12.0, 8.0)]);
            brush.line(&[(17.0, 19.0), (17.0, 15.0)]);
            brush.circle(12.0, 4.5, 1.3);
        }
        // 4B 灵敏度教练：鼠标 DPI（鼠标轮廓 + 滚轮 + 靶心）
        NavIcon::SensLab => {
            brush.line(&[
                (12.0, 3.0),
                (15.0, 3.0),
                (17.0, 5.5),
                (17.0, 17.5),
                (15.0, 21.0),
                (9.0, 21.0),
                (7.0, 17.5),
                (7.0, 5.5),
                (9.0, 3.0),
                (12.0, 3.0),
            ]);
            brush.line(&[(12.0, 4.5), (12.0, 9.5)]);
            brush.circle(12.0, 14.5, 2.3);
            brush.dot(12.0, 14.5, 0.7);
        }
        // 5A AI 教练：双星火花
        NavIcon::AiCoach => {
            brush.line(&star_points(9.5, 9.0, 5.5, 1.5));
            brush.line(&star_points(17.5, 16.5, 3.2, 0.9));
            brush.dot(17.5, 6.5, 0.8);
        }
        // 6B 设置：六边螺母
        NavIcon::Settings => {
            let mut hex: Vec<(f32, f32)> = (0..6)
                .map(|i| {
                    let a = (i as f32) * 60.0_f32.to_radians();
                    (12.0 + 8.2 * a.cos(), 12.0 + 8.2 * a.sin())
                })
                .collect();
            if let Some(first) = hex.first().copied() {
                hex.push(first);
            }
            brush.line(&hex);
            brush.circle(12.0, 12.0, 3.2);
        }
    }
}

/// 在目标矩形内绘制一枚图标。
///
/// `color` 由调用方按选中态解析（见 [`nav_icon_color`]），模块本身不读取全局状态。
pub(crate) fn paint_nav_icon(painter: &egui::Painter, rect: Rect, icon: NavIcon, color: Color32) {
    let brush = IconBrush::new(painter, rect, color);
    draw_icon(&brush, icon);
}

/// 解析图标颜色：跟随选中态 / 未选中态与 `palette::accent()`。
///
/// - 选中且按钮底色为强调色（折叠态实心胶囊）：用深炭黑保证对比；
/// - 选中但底色为半透明柔和强调色（展开态菜单行）：用强调色；
/// - 未选中：用次级文本灰。
#[inline]
pub(crate) fn nav_icon_color(selected: bool, on_accent_fill: bool) -> Color32 {
    if selected {
        if on_accent_fill {
            palette::TEXT_DARK
        } else {
            palette::accent()
        }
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

/// 折叠态图标矩形：19×19 逻辑区居中于按钮；有角标时下移，给右上角胶囊留出空间。
pub(crate) fn collapsed_icon_rect(button: Rect, has_badge: bool) -> Rect {
    let mut center = button.center();
    if has_badge {
        center.y += 5.0;
    }
    Rect::from_center_size(center, Vec2::splat(NAV_ICON_SIZE))
}

/// 折叠态右上角胶囊角标矩形。
///
/// 胶囊位于按钮右上角（允许略微上沿溢出），下沿不进入图标矩形，
/// 因此 `1`~`999`（含 `999+`）任何位数都不会遮挡 5A 图标。
pub(crate) fn collapsed_badge_rect(button: Rect, count: usize) -> Rect {
    let digits = badge_label(count)
        .map(|s| s.chars().count())
        .unwrap_or(1)
        .max(1);
    let h = 14.0;
    let w = 6.0 + digits as f32 * 6.5;
    Rect::from_min_max(
        Pos2::new(button.max.x + 2.0 - w, button.min.y - 5.0),
        Pos2::new(button.max.x + 2.0, button.min.y - 5.0 + h),
    )
}

/// 绘制折叠态胶囊角标（蓝色底白字 + `BG_PANEL` 发丝描边）。
fn paint_badge(ui: &egui::Ui, button: Rect, count: usize) {
    let Some(label) = badge_label(count) else {
        return;
    };
    let rect = collapsed_badge_rect(button, count);
    let rounding = Rounding::same(rect.height() * 0.5);
    ui.painter().rect_filled(rect, rounding, palette::accent());
    ui.painter()
        .rect_stroke(rect, rounding, Stroke::new(1.0, palette::BG_PANEL));
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        &label,
        semibold_font(ui.ctx(), type_scale::FOOTNOTE - 1.0),
        palette::TEXT_PRIMARY,
    );
}

// ============================================================================
// 按钮组合：折叠态 / 展开态
// ============================================================================

/// 折叠态图标按钮：实心胶囊底 + 19×19 居中图标 + 可选右上角角标。
pub(crate) fn collapsed_nav_button(
    ui: &mut egui::Ui,
    icon: NavIcon,
    selected: bool,
    hint: &str,
    badge: Option<usize>,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(40.0, 33.0), Sense::click());
    let fill = if response.hovered() && !selected {
        palette::BG_RAISED
    } else if selected {
        palette::accent()
    } else {
        palette::BG_CARD_ALT
    };
    ui.painter()
        .rect_filled(rect, Rounding::same(8.0), fill);

    paint_nav_icon(
        ui.painter(),
        collapsed_icon_rect(rect, badge.is_some()),
        icon,
        nav_icon_color(selected, true),
    );
    if let Some(count) = badge {
        paint_badge(ui, rect, count);
    }

    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.on_hover_text(hint)
}

/// 展开态图标按钮：在既有菜单行左侧放置 19×19 图标，沿用原菜单按钮的
/// 选中动画、柔和强调色底、文字与角标样式（不复制其布局逻辑）。
pub(crate) fn expanded_nav_button(
    ui: &mut egui::Ui,
    icon: NavIcon,
    label: &str,
    selected: bool,
    badge: Option<&str>,
) -> egui::Response {
    ui.horizontal(|ui| {
        let (slot, _) = ui.allocate_exact_size(Vec2::splat(NAV_ICON_SIZE), Sense::hover());
        paint_nav_icon(
            ui.painter(),
            slot,
            icon,
            nav_icon_color(selected, false),
        );
        crate::gui::app::render_nav_menu_button(ui, label, selected, palette::accent(), badge)
    })
    .inner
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
        let ctx = egui::Context::default();
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(400.0, 300.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let icons = [
                        NavIcon::History,
                        NavIcon::Overview,
                        NavIcon::Rating,
                        NavIcon::SensLab,
                        NavIcon::AiCoach,
                        NavIcon::Settings,
                    ];
                    for (i, icon) in icons.iter().enumerate() {
                        let rect = Rect::from_min_size(
                            Pos2::new(10.0 + i as f32 * 40.0, 10.0),
                            Vec2::splat(NAV_ICON_SIZE),
                        );
                        paint_nav_icon(ui.painter(), rect, *icon, palette::accent());
                    }
                });
            },
        );
        assert!(
            out.shapes.len() >= 6,
            "6 枚图标都应产生绘制图元，实际 {} 个",
            out.shapes.len()
        );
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
        let button = Rect::from_min_size(Pos2::ZERO, Vec2::new(40.0, 33.0));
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
        assert_eq!(nav_icon_color(true, true), palette::TEXT_DARK);
        assert_eq!(nav_icon_color(false, false), palette::TEXT_SECONDARY);
        assert_eq!(nav_icon_color(false, true), palette::TEXT_SECONDARY);
    }
}
