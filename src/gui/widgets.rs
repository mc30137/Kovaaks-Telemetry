//! 公共 UI 卡片、徽章与原生 2D 矢量绘图辅助函数（`src/gui/widgets.rs`）。
//!
//! 所有 Tab 共用的卡片骨架、KPI 卡、图例、Tooltip 与几何绘制原语集中在此，
//! 保证 7 个标签页视觉口径一致。

#![allow(float_literal_f32_fallback)]

use std::path::Path;

use eframe::egui::{self, *};

use crate::gui::data::is_continuous_beam_tracking;
use crate::gui::i18n::{tr, UiLang};
use crate::gui::theme::palette;
use crate::types::*;

pub(crate) fn render_kpi_card(
    ui: &mut egui::Ui,
    title: &str,
    big_value: &str,
    sub_text: &str,
    accent: Color32,
) {
    render_kpi_card_impl(ui, title, big_value, sub_text, accent, None, None);
}

/// 带 `(?)` 白话注释的 KPI 卡（注释不会替代原有副标题，两者并存）。
pub(crate) fn render_kpi_card_help(
    ui: &mut egui::Ui,
    title: &str,
    big_value: &str,
    sub_text: &str,
    accent: Color32,
    help: &str,
) {
    render_kpi_card_impl(ui, title, big_value, sub_text, accent, None, Some(help));
}

pub(crate) fn render_kpi_card_with_compare(
    ui: &mut egui::Ui,
    title: &str,
    big_value: &str,
    sub_text: &str,
    accent: Color32,
    compare_delta: Option<(&str, Color32)>,
    help: Option<&str>,
) {
    render_kpi_card_impl(ui, title, big_value, sub_text, accent, compare_delta, help);
}

fn render_kpi_card_impl(
    ui: &mut egui::Ui,
    title: &str,
    big_value: &str,
    sub_text: &str,
    accent: Color32,
    compare_delta: Option<(&str, Color32)>,
    help: Option<&str>,
) {
    let min_h = if compare_delta.is_some() { 94.0 } else { 78.0 };
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(min_h);
            ui.horizontal(|ui| {
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::new(6.0, 6.0), Sense::hover());
                ui.painter().circle_filled(dot_rect.center(), 3.0, accent);
                ui.label(
                    RichText::new(title)
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                );
                if let Some(text) = help {
                    crate::gui::glossary::help_marker(ui, text);
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(big_value)
                    .size(21.5)
                    .strong()
                    .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new(sub_text)
                    .size(10.5)
                    .color(palette::TEXT_MUTED),
            );
            if let Some((delta_txt, delta_col)) = compare_delta {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(delta_txt)
                        .size(10.5)
                        .strong()
                        .color(delta_col),
                );
            }
        });
}

/// Aimlabs 风格分段胶囊切换条（外槽深炭黑 + 激活项纯白/亮底高对比文字）
pub(crate) fn render_segmented_pill_bar<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    let mut changed = false;
    egui::Frame::none()
        .fill(palette::BG_ROOT)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(16.0))
        .inner_margin(Margin::symmetric(4.0, 3.0))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(3.0, 3.0);
                for &(opt, label) in options {
                    let active = *value == opt;
                    let btn = egui::Button::new(RichText::new(label).size(11.5).strong().color(
                        if active {
                            palette::TEXT_DARK
                        } else {
                            palette::TEXT_SECONDARY
                        },
                    ))
                    .fill(if active {
                        palette::TEXT_PRIMARY
                    } else {
                        Color32::TRANSPARENT
                    })
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(13.0))
                    .min_size(Vec2::new(0.0, 24.0));
                    if ui.add(btn).clicked() && !active {
                        *value = opt;
                        changed = true;
                    }
                }
            });
        });
    changed
}

pub(crate) fn draw_mini_line_chart(
    ui: &mut egui::Ui,
    title: &str,
    labels: &[String],
    values: &[f32],
    color: Color32,
    unit: &str,
    highlight_idx: Option<usize>,
) {
    egui::Frame::none()
        .fill(palette::BG_CANVAS)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(10.0))
        .inner_margin(Margin::symmetric(12.0, 10.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(title)
                        .size(12.0)
                        .strong()
                        .color(palette::TEXT_PRIMARY),
                );
                if let Some(&last_v) = values.last() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        render_mini_pill(ui, &format!("最新: {:.1}{}", last_v, unit), color);
                    });
                }
            });
            ui.add_space(6.0);

            let w = ui.available_width().max(120.0);
            let h = 122.0;
            let (resp, painter) = ui.allocate_painter(Vec2::new(w, h), Sense::hover());
            let rect = resp.rect;
            let plot = Rect::from_min_max(
                Pos2::new(rect.min.x + 14.0, rect.min.y + 18.0),
                Pos2::new(rect.max.x - 14.0, rect.max.y - 20.0),
            );

            if values.is_empty() {
                return;
            }

            let v_min = values.iter().copied().fold(f32::INFINITY, f32::min);
            let v_max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let span = (v_max - v_min).max(1.0);
            let y_min = v_min - span * 0.2;
            let y_max = v_max + span * 0.25;

            let n = values.len();
            let map_p = |i: usize, v: f32| -> Pos2 {
                let tx = if n <= 1 {
                    0.5
                } else {
                    i as f32 / (n - 1) as f32
                };
                let ty = ((v - y_min) / (y_max - y_min).max(1e-4)).clamp(0.0, 1.0);
                Pos2::new(
                    plot.min.x + tx * plot.width(),
                    plot.max.y - ty * plot.height(),
                )
            };

            // 细水平参考网格与均值虚线
            let grid_stroke = Stroke::new(0.7, Color32::from_rgba_unmultiplied(100, 116, 139, 36));
            painter.line_segment(
                [
                    Pos2::new(plot.min.x, plot.center().y),
                    Pos2::new(plot.max.x, plot.center().y),
                ],
                grid_stroke,
            );
            let mean_v = values.iter().sum::<f32>() / (n as f32).max(1.0);
            let mean_y = map_p(0, mean_v).y;
            draw_dashed_line(
                &painter,
                Pos2::new(plot.min.x, mean_y),
                Pos2::new(plot.max.x, mean_y),
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(244, 82, 196, 110)),
                5.0,
                4.0,
            );

            // 柔和面积填充（Aimlabs 折线下方暗色光晕）
            let area_fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 28);
            for i in 0..n.saturating_sub(1) {
                let p0 = map_p(i, values[i]);
                let p1 = map_p(i + 1, values[i + 1]);
                let b0 = Pos2::new(p0.x, plot.max.y);
                let b1 = Pos2::new(p1.x, plot.max.y);
                painter.add(Shape::convex_polygon(
                    vec![p0, p1, b1, b0],
                    area_fill,
                    Stroke::NONE,
                ));
            }

            // 折线
            for i in 0..n.saturating_sub(1) {
                painter.line_segment(
                    [map_p(i, values[i]), map_p(i + 1, values[i + 1])],
                    Stroke::new(2.0, color),
                );
            }

            // 点、数值与 X 轴分段标签
            for i in 0..n {
                let p = map_p(i, values[i]);
                let is_hi = highlight_idx == Some(i);
                painter.circle_filled(
                    p,
                    if is_hi { 5.0 } else { 3.5 },
                    if is_hi {
                        palette::GOLD
                    } else {
                        palette::TEXT_PRIMARY
                    },
                );
                painter.circle_stroke(
                    p,
                    if is_hi { 5.0 } else { 3.5 },
                    Stroke::new(1.5, if is_hi { palette::GOLD } else { color }),
                );
                painter.text(
                    Pos2::new(p.x, p.y - 7.0),
                    Align2::CENTER_BOTTOM,
                    format!("{:.1}{}", values[i], unit),
                    FontId::proportional(9.5),
                    palette::TEXT_PRIMARY,
                );
                if let Some(lbl) = labels.get(i) {
                    painter.text(
                        Pos2::new(p.x, plot.max.y + 4.0),
                        Align2::CENTER_TOP,
                        lbl,
                        FontId::proportional(9.5),
                        palette::TEXT_MUTED,
                    );
                }
            }
        });
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_cartesian_grid(
    painter: &egui::Painter,
    plot: Rect,
    x_min: f32,
    x_max: f32,
    y_min: f32,
    y_max: f32,
    x_label: &str,
    y_label: &str,
) {
    let grid_stroke = Stroke::new(0.7, Color32::from_rgba_unmultiplied(100, 116, 139, 55));
    let axis_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(148, 163, 184, 120));

    for i in 0..=4 {
        let f = i as f32 / 4.0;
        let y = plot.max.y - f * plot.height();
        painter.line_segment(
            [Pos2::new(plot.min.x, y), Pos2::new(plot.max.x, y)],
            grid_stroke,
        );
        let yv = y_min + f * (y_max - y_min);
        painter.text(
            Pos2::new(plot.min.x - 5.0, y),
            Align2::RIGHT_CENTER,
            if (y_max - y_min) <= 4.0 {
                format!("{:.2}", yv)
            } else {
                format!("{:.0}", yv)
            },
            FontId::proportional(9.5),
            palette::TEXT_MUTED,
        );

        let x = plot.min.x + f * plot.width();
        painter.line_segment(
            [Pos2::new(x, plot.min.y), Pos2::new(x, plot.max.y)],
            grid_stroke,
        );
        let xv = x_min + f * (x_max - x_min);
        painter.text(
            Pos2::new(x, plot.max.y + 4.0),
            Align2::CENTER_TOP,
            format!("{:.0}", xv),
            FontId::proportional(9.5),
            palette::TEXT_MUTED,
        );
    }

    painter.line_segment(
        [
            Pos2::new(plot.min.x, plot.max.y),
            Pos2::new(plot.max.x, plot.max.y),
        ],
        axis_stroke,
    );
    painter.line_segment(
        [
            Pos2::new(plot.min.x, plot.min.y),
            Pos2::new(plot.min.x, plot.max.y),
        ],
        axis_stroke,
    );

    painter.text(
        Pos2::new(plot.center().x, plot.max.y + 18.0),
        Align2::CENTER_TOP,
        x_label,
        FontId::proportional(10.0),
        palette::TEXT_SECONDARY,
    );
    painter.text(
        Pos2::new(plot.min.x + 4.0, plot.min.y - 12.0),
        Align2::LEFT_TOP,
        y_label,
        FontId::proportional(10.0),
        palette::TEXT_SECONDARY,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_annular_sector(
    painter: &egui::Painter,
    center: Pos2,
    r_inner: f32,
    r_outer: f32,
    start_deg: f32,
    end_deg: f32,
    fill: Color32,
    stroke: Stroke,
) {
    let steps = 8usize;
    let mut inner_pts = Vec::with_capacity(steps + 1);
    let mut outer_pts = Vec::with_capacity(steps + 1);

    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let rad = (start_deg + (end_deg - start_deg) * t).to_radians();
        let (c, s) = (rad.cos(), rad.sin());
        inner_pts.push(Pos2::new(center.x + c * r_inner, center.y - s * r_inner));
        outer_pts.push(Pos2::new(center.x + c * r_outer, center.y - s * r_outer));
    }

    for i in 0..steps {
        painter.add(Shape::convex_polygon(
            vec![
                inner_pts[i],
                outer_pts[i],
                outer_pts[i + 1],
                inner_pts[i + 1],
            ],
            fill,
            Stroke::NONE,
        ));
    }

    for i in 0..steps {
        painter.line_segment([outer_pts[i], outer_pts[i + 1]], stroke);
        painter.line_segment([inner_pts[i], inner_pts[i + 1]], stroke);
    }
    painter.line_segment([inner_pts[0], outer_pts[0]], stroke);
    painter.line_segment([inner_pts[steps], outer_pts[steps]], stroke);
}

pub(crate) fn draw_dashed_line(
    painter: &egui::Painter,
    start: Pos2,
    end: Pos2,
    stroke: Stroke,
    dash_len: f32,
    gap_len: f32,
) {
    let delta = end - start;
    let total_len = delta.length();
    if total_len < 1e-3 {
        return;
    }
    let dir = delta / total_len;
    let mut d = 0.0;
    while d < total_len {
        let seg_end = (d + dash_len).min(total_len);
        painter.line_segment([start + dir * d, start + dir * seg_end], stroke);
        d += dash_len + gap_len;
    }
}

pub(crate) fn draw_dashed_circle(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    stroke: Stroke,
    segments: usize,
) {
    draw_dashed_ellipse(painter, center, radius, radius, stroke, segments);
}

pub(crate) fn draw_dashed_ellipse(
    painter: &egui::Painter,
    center: Pos2,
    rx: f32,
    ry: f32,
    stroke: Stroke,
    segments: usize,
) {
    let n = segments.max(12);
    for i in (0..n).step_by(2) {
        let a0 = (i as f32 / n as f32) * std::f32::consts::TAU;
        let a1 = ((i + 1) as f32 / n as f32) * std::f32::consts::TAU;
        let p0 = Pos2::new(center.x + a0.cos() * rx, center.y - a0.sin() * ry);
        let p1 = Pos2::new(center.x + a1.cos() * rx, center.y - a1.sin() * ry);
        painter.line_segment([p0, p1], stroke);
    }
}

pub(crate) fn draw_cross_marker(painter: &egui::Painter, center: Pos2, half: f32, stroke: Stroke) {
    painter.line_segment(
        [
            Pos2::new(center.x - half, center.y),
            Pos2::new(center.x + half, center.y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(center.x, center.y - half),
            Pos2::new(center.x, center.y + half),
        ],
        stroke,
    );
}

pub(crate) fn draw_diamond_marker(painter: &egui::Painter, center: Pos2, r: f32, color: Color32) {
    let pts = vec![
        Pos2::new(center.x, center.y - r),
        Pos2::new(center.x + r, center.y),
        Pos2::new(center.x, center.y + r),
        Pos2::new(center.x - r, center.y),
    ];
    painter.add(Shape::convex_polygon(
        pts,
        color,
        Stroke::new(1.0, palette::BG_ROOT),
    ));
}

pub(crate) fn draw_arrow(
    painter: &egui::Painter,
    origin: Pos2,
    tip: Pos2,
    stroke: Stroke,
    head_len: f32,
) {
    painter.line_segment([origin, tip], stroke);
    let vec = tip - origin;
    let len = vec.length();
    if len < 2.0 {
        return;
    }
    let dir = vec / len;
    let perp = Vec2::new(-dir.y, dir.x);
    let left = tip - dir * head_len + perp * (head_len * 0.55);
    let right = tip - dir * head_len - perp * (head_len * 0.55);
    painter.line_segment([tip, left], stroke);
    painter.line_segment([tip, right], stroke);
}

pub(crate) fn render_section_card(
    ui: &mut egui::Ui,
    title: &str,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    render_section_card_impl(ui, title, None, add_contents);
}

/// 带 `(?)` 白话注释的区块卡片。
pub(crate) fn render_section_card_help(
    ui: &mut egui::Ui,
    title: &str,
    help: &str,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    render_section_card_impl(ui, title, Some(help), add_contents);
}

fn render_section_card_impl(
    ui: &mut egui::Ui,
    title: &str,
    help: Option<&str>,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(16.0, 14.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(title)
                        .size(14.0)
                        .strong()
                        .color(palette::TEXT_PRIMARY),
                );
                if let Some(text) = help {
                    crate::gui::glossary::help_marker(ui, text);
                }
            });
            ui.add_space(8.0);
            add_contents(ui);
        });
}

/// Aimlabs 风格卡片骨架：左上角标题 + 右上角紧凑数值胶囊
pub(crate) fn render_section_card_with_badge(
    ui: &mut egui::Ui,
    title: &str,
    badge_text: &str,
    badge_color: Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    render_section_card_with_badge_impl(ui, title, None, badge_text, badge_color, add_contents);
}

/// 带 `(?)` 白话注释 + 右上角数值胶囊的区块卡片。
pub(crate) fn render_section_card_with_badge_help(
    ui: &mut egui::Ui,
    title: &str,
    help: &str,
    badge_text: &str,
    badge_color: Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    render_section_card_with_badge_impl(
        ui,
        title,
        Some(help),
        badge_text,
        badge_color,
        add_contents,
    );
}

fn render_section_card_with_badge_impl(
    ui: &mut egui::Ui,
    title: &str,
    help: Option<&str>,
    badge_text: &str,
    badge_color: Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(16.0, 14.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(title)
                        .size(14.0)
                        .strong()
                        .color(palette::TEXT_PRIMARY),
                );
                if let Some(text) = help {
                    crate::gui::glossary::help_marker(ui, text);
                }
                if !badge_text.is_empty() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        egui::Frame::none()
                            .fill(palette::BG_CARD_ALT)
                            .stroke(Stroke::new(1.0, palette::BORDER))
                            .rounding(Rounding::same(12.0))
                            .inner_margin(Margin::symmetric(10.0, 3.0))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(badge_text)
                                        .size(11.5)
                                        .strong()
                                        .color(badge_color),
                                );
                            });
                    });
                }
            });
            ui.add_space(8.0);
            add_contents(ui);
        });
}

/// 渲染一枚小徽章，返回其 [`egui::Response`] 以便调用方追加 `on_hover_text` 说明。
pub(crate) fn render_mini_pill(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 22);
    egui::Frame::none()
        .fill(bg)
        .stroke(Stroke::new(
            0.9,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 95),
        ))
        .rounding(Rounding::same(10.0))
        .inner_margin(Margin::symmetric(7.0, 2.0))
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(RichText::new(text).size(10.5).strong().color(color))
                    .wrap_mode(egui::TextWrapMode::Extend),
            );
        })
        .response
}

pub(crate) fn render_legend_dot(ui: &mut egui::Ui, color: Color32, text: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let (r, _) = ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 4.0, color);
        ui.label(
            RichText::new(text)
                .size(11.0)
                .color(palette::TEXT_SECONDARY),
        );
    });
}

pub(crate) fn render_shot_tooltip(ui: &mut egui::Ui, shot: &ShotEventRecord, lang: UiLang) {
    let total_ms =
        shot.ttfm_ms + shot.primary_flick_ms + shot.micro_corr_ms + shot.trigger_delay_ms;
    ui.label(
        RichText::new(format!(
            "Shot #{}  •  {:.2}s  •  {}",
            shot.shot_id,
            shot.t_ms / 1000.0,
            if shot.is_hit { "HIT" } else { "MISS" }
        ))
        .strong()
        .color(if shot.is_hit {
            palette::GREEN
        } else {
            palette::RED
        }),
    );
    ui.label(format!(
        "{}: (u={:+.2}, v={:+.2}, r={:.2}R)  {}: {}",
        tr(lang, "落点", "Hit"),
        shot.u_norm,
        shot.v_norm,
        shot.r_norm,
        tr(lang, "方向", "Dir"),
        shot.direction_sector
    ));
    ui.label(format!(
        "{}: {:.1}°  •  {}: {} ({:.2})",
        tr(lang, "拉枪角", "Flick"),
        shot.flick_angle_deg,
        tr(lang, "着陆", "Landing"),
        short_landing_label(&shot.landing_type, lang),
        shot.landing_ratio
    ));
    ui.label(format!(
        "{}: {:.0}ms (TTFM {:.0} + {} {:.0} + {} {:.0} + {} {:.0})",
        tr(lang, "耗时", "Total"),
        total_ms,
        shot.ttfm_ms,
        tr(lang, "主拉", "Flick"),
        shot.primary_flick_ms,
        tr(lang, "微调", "Micro"),
        shot.micro_corr_ms,
        tr(lang, "扳机", "Trig"),
        shot.trigger_delay_ms
    ));
    ui.label(format!(
        "{}: {:.1}%  •  {}: {:.3}R",
        tr(lang, "路径效率", "Path Eff"),
        shot.path_eff * 100.0,
        tr(lang, "点击漂移", "Click Drift"),
        shot.pre_click_drift_norm
    ));
}

pub(crate) fn render_error_banner(ui: &mut egui::Ui, err: &str, lang: UiLang) {
    egui::Frame::none()
        .fill(Color32::from_rgb(38, 18, 22))
        .stroke(Stroke::new(1.0, palette::RED))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::same(14.0))
        .show(ui, |ui| {
            ui.label(
                RichText::new(tr(lang, "报告加载失败", "Failed to load report"))
                    .size(15.0)
                    .strong()
                    .color(palette::RED),
            );
            ui.add_space(4.0);
            ui.label(RichText::new(err).color(palette::TEXT_PRIMARY));
        });
}

pub(crate) fn render_empty_state(ui: &mut egui::Ui, sessions_dir: &Path, lang: UiLang) {
    ui.centered_and_justified(|ui| {
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "暂无可展示的 KovaaK's 遥测报告",
                    "No KovaaK's Telemetry Reports Found",
                ))
                .size(18.0)
                .strong()
                .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "{}: {}",
                    tr(lang, "扫描目录", "Directory"),
                    sessions_dir.display()
                ))
                .size(12.0)
                .color(palette::TEXT_MUTED),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(tr(
                    lang,
                    "完成一局训练后将自动导出并加载分析报告，或在左侧边栏点击“刷新”。",
                    "Finish a run to auto-export a report, or click Refresh on the left sidebar.",
                ))
                .size(12.0)
                .color(palette::TEXT_SECONDARY),
            );
        });
    });
}

pub(crate) fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}...", collected)
    } else {
        collected
    }
}

pub(crate) fn landing_type_color(landing_type: &str) -> Color32 {
    if landing_type.eq_ignore_ascii_case("ON_TARGET_INITIAL")
        || landing_type.eq_ignore_ascii_case("ON_TARGET")
    {
        palette::GREEN
    } else if landing_type.eq_ignore_ascii_case("OVERSHOOT") {
        palette::RED
    } else if landing_type.eq_ignore_ascii_case("UNDERSHOOT") {
        palette::AMBER
    } else {
        palette::CYAN
    }
}

pub(crate) fn short_landing_label(landing_type: &str, lang: UiLang) -> &'static str {
    if landing_type.eq_ignore_ascii_case("ON_TARGET_INITIAL")
        || landing_type.eq_ignore_ascii_case("ON_TARGET")
    {
        tr(lang, "一步到位", "On-Target")
    } else if landing_type.eq_ignore_ascii_case("OVERSHOOT") {
        tr(lang, "过冲", "Overshoot")
    } else if landing_type.eq_ignore_ascii_case("UNDERSHOOT") {
        tr(lang, "不足", "Undershoot")
    } else {
        tr(lang, "其他", "Other")
    }
}

pub(crate) fn render_backfill_warning_banner(ui: &mut egui::Ui, title: &str, desc: &str) {
    egui::Frame::none()
        .fill(Color32::from_rgb(32, 26, 16))
        .stroke(Stroke::new(1.2, palette::AMBER))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(14.0, 10.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!("⚠ {}", title))
                    .size(13.0)
                    .strong()
                    .color(palette::AMBER),
            );
            ui.add_space(4.0);
            ui.label(RichText::new(desc).size(11.8).color(palette::TEXT_PRIMARY));
        });
}

pub(crate) fn direction_sector_unit_vec(sector: &str) -> Option<(f32, f32)> {
    let s = sector.trim().to_uppercase();
    let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
    match s.as_str() {
        "E" => Some((1.0, 0.0)),
        "NE" => Some((inv_sqrt2, inv_sqrt2)),
        "N" => Some((0.0, 1.0)),
        "NW" => Some((-inv_sqrt2, inv_sqrt2)),
        "W" => Some((-1.0, 0.0)),
        "SW" => Some((-inv_sqrt2, -inv_sqrt2)),
        "S" => Some((0.0, -1.0)),
        "SE" => Some((inv_sqrt2, -inv_sqrt2)),
        _ => None,
    }
}

pub(crate) fn parse_pull_direction_vec(dir: &str) -> Option<(f32, f32)> {
    let s = dir.trim().to_lowercase();
    let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
    match s.as_str() {
        "e" | "right" => Some((1.0, 0.0)),
        "ne" | "top_right" | "up_right" => Some((inv_sqrt2, inv_sqrt2)),
        "n" | "up" | "top" => Some((0.0, 1.0)),
        "nw" | "top_left" | "up_left" => Some((-inv_sqrt2, inv_sqrt2)),
        "w" | "left" => Some((-1.0, 0.0)),
        "sw" | "bottom_left" | "down_left" => Some((-inv_sqrt2, -inv_sqrt2)),
        "s" | "down" | "bottom" => Some((0.0, -1.0)),
        "se" | "bottom_right" | "down_right" => Some((inv_sqrt2, -inv_sqrt2)),
        _ => None,
    }
}

pub(crate) fn describe_offset_quadrant(
    u: f32,
    v: f32,
    threshold: f32,
    lang: UiLang,
) -> &'static str {
    if u.abs() < threshold && v.abs() < threshold {
        return tr(lang, "居中稳定", "Centered");
    }
    match (u >= 0.0, v >= 0.0) {
        (true, true) => tr(lang, "偏向右上象限", "Top-Right bias"),
        (false, true) => tr(lang, "偏向左上象限", "Top-Left bias"),
        (false, false) => tr(lang, "偏向左下象限", "Bottom-Left bias"),
        (true, false) => tr(lang, "偏向右下象限", "Bottom-Right bias"),
    }
}

pub(crate) fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let lerp_u8 = |c0: u8, c1: u8| -> u8 {
        (c0 as f32 + (c1 as f32 - c0 as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_unmultiplied(
        lerp_u8(a.r(), b.r()),
        lerp_u8(a.g(), b.g()),
        lerp_u8(a.b(), b.b()),
        lerp_u8(a.a(), b.a()),
    )
}

// ============================================================================
// 跟靶同步动力学共用视图（Tab 3 / Tab 4 在连续光束跟靶会话下复用）
// ============================================================================

pub(crate) fn draw_tracking_analysis_section(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    lang: UiLang,
) {
    let tr_data = &report.tracking_analysis;
    if !tr_data.applicable {
        egui::Frame::none()
            .fill(palette::BG_CANVAS)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(10.0))
            .inner_margin(Margin::symmetric(14.0, 12.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(tr(
                        lang,
                        "当前为点击/甩枪类场景，未触发持续 >300ms 的移动跟靶段",
                        "No sustained (>300ms) moving-target tracking segments detected.",
                    ))
                    .size(12.5)
                    .color(palette::TEXT_MUTED),
                );
            });
        return;
    }

    // 速度增益仪表条 (范围 0.5 ~ 1.5，中心 1.0 为完美同步)
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!(
                "{}: {:.3}  {}",
                tr(lang, "速度增益 (Velocity Gain Mean)", "Velocity Gain Mean"),
                tr_data.velocity_gain_mean,
                match tr_data.velocity_gain_p25_p75 {
                    Some([p25, p75]) => format!("[P25–P75: {:.3} ~ {:.3}]", p25, p75),
                    None => String::new(),
                }
            ))
            .size(12.5)
            .strong()
            .color(palette::CYAN),
        );
        crate::gui::glossary::help_marker(
            ui,
            crate::gui::glossary::texts::TIME_ON_TARGET_AND_GAIN,
        );
    });
    ui.add_space(4.0);

    let bar_w = ui.available_width().max(260.0);
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 28.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(bar_rect, Rounding::same(6.0), palette::BG_ROOT);
    painter.rect_stroke(
        bar_rect,
        Rounding::same(6.0),
        Stroke::new(1.0, palette::BORDER),
    );

    let map_gain = |g: f32| -> f32 {
        let t = ((g - 0.5) / 1.0).clamp(0.0, 1.0);
        bar_rect.min.x + t * bar_rect.width()
    };

    // P25-P75 四分位区间带
    if let Some([p25, p75]) = tr_data.velocity_gain_p25_p75 {
        let x0 = map_gain(p25);
        let x1 = map_gain(p75);
        let iqr_rect = Rect::from_min_max(
            Pos2::new(x0.min(x1), bar_rect.min.y + 4.0),
            Pos2::new(x0.max(x1), bar_rect.max.y - 4.0),
        );
        painter.rect_filled(
            iqr_rect,
            Rounding::same(4.0),
            Color32::from_rgba_unmultiplied(56, 189, 248, 80),
        );
    }

    // 1.0 理想参考线
    let x_ideal = map_gain(1.0);
    painter.line_segment(
        [
            Pos2::new(x_ideal, bar_rect.min.y),
            Pos2::new(x_ideal, bar_rect.max.y),
        ],
        Stroke::new(1.5, palette::GREEN),
    );

    // Mean 指针
    let x_mean = map_gain(tr_data.velocity_gain_mean);
    painter.circle_filled(Pos2::new(x_mean, bar_rect.center().y), 6.0, palette::GOLD);
    painter.text(
        Pos2::new(bar_rect.min.x + 6.0, bar_rect.center().y),
        Align2::LEFT_CENTER,
        tr(lang, "0.5 (滞后)", "0.5 (Lag)"),
        FontId::proportional(10.0),
        palette::TEXT_MUTED,
    );
    painter.text(
        Pos2::new(bar_rect.max.x - 6.0, bar_rect.center().y),
        Align2::RIGHT_CENTER,
        tr(lang, "1.5 (超前)", "1.5 (Lead)"),
        FontId::proportional(10.0),
        palette::TEXT_MUTED,
    );

    ui.add_space(8.0);
    ui.columns(3, |cols| {
        render_kpi_card(
            &mut cols[0],
            tr(lang, "折返反应延迟", "Reversal Latency"),
            &format!("{:.1} ms", tr_data.reversal_reaction_latency_ms_avg),
            tr(
                lang,
                "目标变向后的平均反应时间",
                "Avg delay after target direction change",
            ),
            palette::AMBER,
        );
        render_kpi_card(
            &mut cols[1],
            tr(lang, "稳态跟靶 RMSE", "Steady-State RMSE"),
            &format!("{:.3}°", tr_data.steady_state_rmse_deg),
            tr(
                lang,
                "匀速段均方根误差角",
                "Angular RMS error during steady tracking",
            ),
            palette::CYAN,
        );
        render_kpi_card_help(
            &mut cols[2],
            tr(lang, "靶上保持率 (Time on Target)", "Time on Target"),
            &format!("{:.1}%", tr_data.time_on_target_pct),
            tr(
                lang,
                "准星停留在靶面内的时间占比",
                "Share of frames inside target radius",
            ),
            palette::GREEN,
            crate::gui::glossary::texts::TIME_ON_TARGET_AND_GAIN,
        );
    });
}

/// 光束逐 tick 会话的视图口径切换横幅（Tab 3 / Tab 4 共用）。
pub(crate) fn render_tracking_view_switch(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    show_click_view: &mut bool,
    lang: UiLang,
) {
    let tr_data = &report.tracking_analysis;
    let tracking_ok = is_continuous_beam_tracking(report);
    let (fill, border, title, desc, accent) = if *show_click_view {
        (
            Color32::from_rgb(32, 26, 16),
            palette::AMBER,
            tr(
                lang,
                "已强制显示点击口径（诊断用）",
                "Forced Click View (Diagnostics)",
            ),
            if lang == UiLang::Zh {
                format!(
                    "本局为光束武器逐 tick 会话（{} 条事件），下方反应漏斗 / 拉枪动力学 / 点击牵拉均由光束 tick 伪造，不具备物理意义；请优先查看平滑度与震颤指标。",
                    report.shot_events.len()
                )
            } else {
                format!(
                    "Beam per-tick session ({} events): reaction funnel / flick kinetics / click pull are artifacts of weapon ticks. Refer to smoothness & tremor instead.",
                    report.shot_events.len()
                )
            },
            palette::AMBER,
        )
    } else if tracking_ok {
        (
            Color32::from_rgb(14, 29, 30),
            palette::CYAN,
            tr(
                lang,
                "连续光束跟靶会话 — 已自动切换为跟靶同步动力学视图",
                "Continuous Beam Tracking — Switched to Tracking Kinetics View",
            ),
            if lang == UiLang::Zh {
                format!(
                    "光束武器逐 tick 记火（{} 条事件）会把每次 tick 误算成一次甩枪。本视图改展示速度增益 Gain {:.3}、折返延迟 {:.1} ms、稳态 RMSE {:.3}°、在靶率 {:.1}%。",
                    report.shot_events.len(),
                    tr_data.velocity_gain_mean,
                    tr_data.reversal_reaction_latency_ms_avg,
                    tr_data.steady_state_rmse_deg,
                    tr_data.time_on_target_pct
                )
            } else {
                format!(
                    "Beam per-tick logging ({} events) cannot be segmented as flicks. Showing Gain {:.3}, Reversal {:.1} ms, RMSE {:.3}°, On-Target {:.1}%.",
                    report.shot_events.len(),
                    tr_data.velocity_gain_mean,
                    tr_data.reversal_reaction_latency_ms_avg,
                    tr_data.steady_state_rmse_deg,
                    tr_data.time_on_target_pct
                )
            },
            palette::CYAN,
        )
    } else {
        (
            Color32::from_rgb(14, 29, 30),
            palette::CYAN,
            tr(
                lang,
                "光束逐 tick 转火 / 点射会话 — 已隐藏逐 tick 伪造的点击口径",
                "Beam Per-Tick Switching Session — Click Metrics Hidden",
            ),
            if lang == UiLang::Zh {
                format!(
                    "光束武器逐 tick 记火（{} 条事件，四段耗时中位远低于人类点击下限），但本局未产生持续 >300ms 的跟靶段，跟靶同步动力学不可用。本视图保留真实的平滑度、震颤与局内疲劳指标。",
                    report.shot_events.len()
                )
            } else {
                format!(
                    "Beam per-tick logging ({} events) with no >300ms sustained tracking segments. Showing smoothness, tremor and fatigue metrics.",
                    report.shot_events.len()
                )
            },
            palette::CYAN,
        )
    };

    egui::Frame::none()
        .fill(fill)
        .stroke(Stroke::new(1.2, border))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(14.0, 10.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!("● {}", title))
                        .size(13.0)
                        .strong()
                        .color(accent),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = if *show_click_view {
                        tr(lang, "恢复光束口径视图", "Restore Beam View")
                    } else {
                        tr(lang, "改为显示点击口径（仅诊断）", "Show Click View (Diag)")
                    };
                    ui.checkbox(show_click_view, label);
                });
            });
            ui.add_space(3.0);
            ui.label(RichText::new(desc).size(11.5).color(palette::TEXT_PRIMARY));
        });
}

/// 光束转火 / 点射场景下替代反应漏斗的说明卡（无跟靶段可展示时的占位）。
pub(crate) fn draw_beam_switching_notice(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    lang: UiLang,
) {
    let f = &report.reaction_time_funnel_ms;
    egui::Frame::none()
        .fill(palette::BG_CANVAS)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(10.0))
        .inner_margin(Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(tr(
                    lang,
                    "本局无「一次开火 = 一次点击」口径可展示",
                    "Click-based metrics are not applicable to this beam session",
                ))
                .size(12.5)
                .strong()
                .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(if lang == UiLang::Zh {
                    format!(
                        "解算层把 {} 条光束 tick 事件切分成逐条「甩枪」，四段反应漏斗合计仅 {:.1} ms（人类反应下限约 150–250 ms），拉枪幅度中位亦仅数度，因此反应漏斗、拉枪动力学与 Fitts 散点均已隐藏。",
                        report.shot_events.len(),
                        f.total_ttfs_avg
                    )
                } else {
                    format!(
                        "{} beam tick events yield artificial {:.1} ms reaction funnel (< human floor 150–250 ms), so flick/Fitts charts are hidden.",
                        report.shot_events.len(),
                        f.total_ttfs_avg
                    )
                })
                .size(11.5)
                .color(palette::TEXT_SECONDARY),
            );
            ui.add_space(3.0);
            ui.label(
                RichText::new(tr(
                    lang,
                    "可查看下方平滑度与高频震颤（源自 RawInput 真实轨迹），或切回点击口径查看原始解算值。",
                    "Review smoothness and high-frequency tremor below (derived from true RawInput).",
                ))
                .size(11.0)
                .color(palette::TEXT_MUTED),
            );
        });
}

/// 平滑度与高频震颤三指标卡：跟靶会话下替代「点击前 12ms 牵拉罗盘」。
pub(crate) fn draw_smoothness_summary(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    lang: UiLang,
) {
    let sm = &report.smoothness_and_mechanics;
    let tremor_alert = sm.high_freq_tremor_8_25hz_power_ratio > 0.18;
    ui.columns(3, |cols| {
        render_kpi_card(
            &mut cols[0],
            tr(lang, "对数无量纲急动度 (LDLJ)", "Smoothness (LDLJ)"),
            &format!("{:.3}", sm.log_dimensionless_jerk_avg),
            tr(
                lang,
                "数值越接近 0 表示轨迹越平滑流畅",
                "Closer to 0 indicates smoother motion",
            ),
            palette::CYAN,
        );
        render_kpi_card(
            &mut cols[1],
            tr(lang, "稳态速度变异系数 (Velocity CV)", "Velocity CV"),
            &format!("{:.3}", sm.velocity_cv_steady),
            tr(
                lang,
                "越低表示匀速段速度控制越稳定",
                "Lower means steadier velocity control",
            ),
            palette::TEAL,
        );
        render_kpi_card(
            &mut cols[2],
            tr(lang, "8-25Hz 高频生理震颤功率比", "8-25Hz Tremor Ratio"),
            &format!("{:.3}", sm.high_freq_tremor_8_25hz_power_ratio),
            if tremor_alert {
                tr(
                    lang,
                    "⚠ 超过 0.18 预警阈值！建议检查握鼠张力或垫面摩擦",
                    "⚠ Above 0.18 threshold! Check grip tension",
                )
            } else {
                tr(lang, "处于正常范围 (≤ 0.18)", "Normal range (≤ 0.18)")
            },
            if tremor_alert {
                palette::RED
            } else {
                palette::GREEN
            },
        );
    });
}

/// 解算层未产出逐发点击事件时的说明卡（Tab 3 / Tab 4 共用）。
pub(crate) fn draw_no_shot_events_notice(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    lang: UiLang,
) {
    let ic = &report.session_meta.integrity_check;
    egui::Frame::none()
        .fill(palette::BG_CANVAS)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(10.0))
        .inner_margin(Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(tr(
                    lang,
                    "本局未产出逐发点击事件，点击口径指标不可用",
                    "No per-shot click events — click metrics unavailable",
                ))
                .size(12.5)
                .strong()
                .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(if lang == UiLang::Zh {
                    format!(
                        "官方记录 {} 发 / 遥测 {} 发，但解算层输出的 shot_events 为 0 条。常见成因：① 光束武器按 tick 记火，伪甩枪事件已被解算层整体抑制；② 本局武器 / Bot 句柄未挂载或对局过短，未采到开火序列。",
                        ic.official_shots_fired, ic.telemetry_shots_fired
                    )
                } else {
                    format!(
                        "Official {} / Telemetry {} shots, with 0 per-shot events (suppressed beam-tick session or brief unmounted run).",
                        ic.official_shots_fired, ic.telemetry_shots_fired
                    )
                })
                .size(11.5)
                .color(palette::TEXT_SECONDARY),
            );
            ui.add_space(3.0);
            ui.label(
                RichText::new(tr(
                    lang,
                    "反应漏斗、拉枪动力学、Fitts 散点与点击前牵拉罗盘均依赖逐发事件，故本视图不渲染这些图表；下方平滑度、震颤与局内分段疲劳仍由 RawInput 真实轨迹解算，可正常参考。",
                    "Reaction funnel, flick kinetics, Fitts scatter and click-pull compass are omitted; smoothness, tremor and fatigue below remain valid.",
                ))
                .size(11.0)
                .color(palette::TEXT_MUTED),
            );
        });
}
