//! 公共 UI 卡片、徽章与原生 2D 矢量绘图辅助函数（`src/gui/widgets.rs`）。
//!
//! 所有 Tab 共用的卡片骨架、KPI 卡、图例、Tooltip 与几何绘制原语集中在此，
//! 保证 7 个标签页视觉口径一致。

#![allow(float_literal_f32_fallback)]

use std::path::Path;

use eframe::egui::{self, *};

use crate::gui::data::is_continuous_beam_tracking;
use crate::gui::theme::palette;
use crate::types::*;

pub(crate) fn render_kpi_card(
    ui: &mut egui::Ui,
    title: &str,
    big_value: &str,
    sub_text: &str,
    accent: Color32,
) {
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(10.0, 8.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(68.0);
            ui.horizontal(|ui| {
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::new(4.0, 12.0), Sense::hover());
                ui.painter()
                    .rect_filled(dot_rect, Rounding::same(2.0), accent);
                ui.label(
                    RichText::new(title)
                        .size(11.0)
                        .color(palette::TEXT_SECONDARY),
                );
            });
            ui.add_space(2.0);
            ui.label(RichText::new(big_value).size(19.0).strong().color(accent));
            ui.label(
                RichText::new(sub_text)
                    .size(10.5)
                    .color(palette::TEXT_MUTED),
            );
        });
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
        .fill(palette::BG_ROOT)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(6.0))
        .inner_margin(Margin::symmetric(8.0, 6.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).size(11.5).strong().color(color));
            ui.add_space(4.0);

            let w = ui.available_width().max(120.0);
            let h = 115.0;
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
                painter.circle_filled(p, if is_hi { 5.0 } else { 3.5 }, if is_hi { palette::GOLD } else { color });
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
        painter.line_segment([Pos2::new(plot.min.x, y), Pos2::new(plot.max.x, y)], grid_stroke);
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
        painter.line_segment([Pos2::new(x, plot.min.y), Pos2::new(x, plot.max.y)], grid_stroke);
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
        [Pos2::new(plot.min.x, plot.max.y), Pos2::new(plot.max.x, plot.max.y)],
        axis_stroke,
    );
    painter.line_segment(
        [Pos2::new(plot.min.x, plot.min.y), Pos2::new(plot.min.x, plot.max.y)],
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
            vec![inner_pts[i], outer_pts[i], outer_pts[i + 1], inner_pts[i + 1]],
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
        [Pos2::new(center.x - half, center.y), Pos2::new(center.x + half, center.y)],
        stroke,
    );
    painter.line_segment(
        [Pos2::new(center.x, center.y - half), Pos2::new(center.x, center.y + half)],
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
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(12.0, 10.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(title)
                    .size(13.5)
                    .strong()
                    .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            add_contents(ui);
        });
}

/// 渲染一枚小徽章，返回其 [`egui::Response`] 以便调用方追加 `on_hover_text` 说明。
pub(crate) fn render_mini_pill(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 28);
    egui::Frame::none()
        .fill(bg)
        .stroke(Stroke::new(0.8, Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 110)))
        .rounding(Rounding::same(4.0))
        .inner_margin(Margin::symmetric(6.0, 2.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(10.5).strong().color(color));
        })
        .response
}

pub(crate) fn render_legend_dot(ui: &mut egui::Ui, color: Color32, text: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let (r, _) = ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 4.0, color);
        ui.label(RichText::new(text).size(11.0).color(palette::TEXT_SECONDARY));
    });
}

pub(crate) fn render_shot_tooltip(ui: &mut egui::Ui, shot: &ShotEventRecord) {
    let total_ms = shot.ttfm_ms + shot.primary_flick_ms + shot.micro_corr_ms + shot.trigger_delay_ms;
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
        "落点: (u={:+.2}, v={:+.2}, r={:.2}R)  方向: {}",
        shot.u_norm, shot.v_norm, shot.r_norm, shot.direction_sector
    ));
    ui.label(format!(
        "拉枪角: {:.1}°  •  着陆: {} ({:.2})",
        shot.flick_angle_deg, shot.landing_type, shot.landing_ratio
    ));
    ui.label(format!(
        "耗时: {:.0}ms (TTFM {:.0} + 主拉 {:.0} + 微调 {:.0} + 扳机 {:.0})",
        total_ms, shot.ttfm_ms, shot.primary_flick_ms, shot.micro_corr_ms, shot.trigger_delay_ms
    ));
    ui.label(format!(
        "路径效率: {:.1}%  •  点击漂移: {:.3}R",
        shot.path_eff * 100.0,
        shot.pre_click_drift_norm
    ));
}

pub(crate) fn render_error_banner(ui: &mut egui::Ui, err: &str) {
    egui::Frame::none()
        .fill(Color32::from_rgb(55, 22, 26))
        .stroke(Stroke::new(1.0, palette::RED))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::same(14.0))
        .show(ui, |ui| {
            ui.label(RichText::new("报告加载失败").size(15.0).strong().color(palette::RED));
            ui.add_space(4.0);
            ui.label(RichText::new(err).color(palette::TEXT_PRIMARY));
        });
}

pub(crate) fn render_empty_state(ui: &mut egui::Ui, sessions_dir: &Path) {
    ui.centered_and_justified(|ui| {
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new("暂无可展示的 KovaaK's 遥测报告")
                    .size(18.0)
                    .strong()
                    .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!("扫描目录: {}", sessions_dir.display()))
                    .size(12.0)
                    .color(palette::TEXT_MUTED),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new("完成一局训练后将自动导出并加载分析报告，或在左侧边栏点击“刷新”。")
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

pub(crate) fn short_landing_label(landing_type: &str) -> &'static str {
    if landing_type.eq_ignore_ascii_case("ON_TARGET_INITIAL")
        || landing_type.eq_ignore_ascii_case("ON_TARGET")
    {
        "一步到位"
    } else if landing_type.eq_ignore_ascii_case("OVERSHOOT") {
        "过冲"
    } else if landing_type.eq_ignore_ascii_case("UNDERSHOOT") {
        "不足"
    } else {
        "其他"
    }
}

pub(crate) fn render_backfill_warning_banner(ui: &mut egui::Ui, title: &str, desc: &str) {
    egui::Frame::none()
        .fill(Color32::from_rgb(48, 34, 16))
        .stroke(Stroke::new(1.5, palette::AMBER))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(14.0, 10.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!("⚠ {}", title))
                    .size(13.5)
                    .strong()
                    .color(palette::AMBER),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(desc)
                    .size(11.8)
                    .color(palette::TEXT_PRIMARY),
            );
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

pub(crate) fn describe_offset_quadrant(u: f32, v: f32, threshold: f32) -> &'static str {
    if u.abs() < threshold && v.abs() < threshold {
        return "居中稳定";
    }
    match (u >= 0.0, v >= 0.0) {
        (true, true) => "偏向右上象限",
        (false, true) => "偏向左上象限",
        (false, false) => "偏向左下象限",
        (true, false) => "偏向右下象限",
    }
}

pub(crate) fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let lerp_u8 = |c0: u8, c1: u8| -> u8 {
        (c0 as f32 + (c1 as f32 - c0 as f32) * t).round().clamp(0.0, 255.0) as u8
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

pub(crate) fn draw_tracking_analysis_section(ui: &mut egui::Ui, report: &AiCoachSessionReport) {
    let tr = &report.tracking_analysis;
    if !tr.applicable {
        egui::Frame::none()
            .fill(palette::BG_ROOT)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(6.0))
            .inner_margin(Margin::symmetric(14.0, 12.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new("当前为点击/甩枪类场景，未触发持续 >300ms 的移动跟靶段")
                        .size(12.5)
                        .color(palette::TEXT_MUTED),
                );
            });
        return;
    }

    // 速度增益仪表条 (范围 0.5 ~ 1.5，中心 1.0 为完美同步)
    ui.label(
        RichText::new(format!(
            "速度增益 (Velocity Gain Mean): {:.3}  {}",
            tr.velocity_gain_mean,
            match tr.velocity_gain_p25_p75 {
                Some([p25, p75]) => format!("[P25–P75: {:.3} ~ {:.3}]", p25, p75),
                None => String::new(),
            }
        ))
        .size(12.5)
        .strong()
        .color(palette::CYAN),
    );
    ui.add_space(4.0);

    let bar_w = ui.available_width().max(260.0);
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 28.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(bar_rect, Rounding::same(6.0), palette::BG_ROOT);
    painter.rect_stroke(bar_rect, Rounding::same(6.0), Stroke::new(1.0, palette::BORDER));

    let map_gain = |g: f32| -> f32 {
        let t = ((g - 0.5) / 1.0).clamp(0.0, 1.0);
        bar_rect.min.x + t * bar_rect.width()
    };

    // P25-P75 四分位区间带
    if let Some([p25, p75]) = tr.velocity_gain_p25_p75 {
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
        [Pos2::new(x_ideal, bar_rect.min.y), Pos2::new(x_ideal, bar_rect.max.y)],
        Stroke::new(1.5, palette::GREEN),
    );

    // Mean 指针
    let x_mean = map_gain(tr.velocity_gain_mean);
    painter.circle_filled(Pos2::new(x_mean, bar_rect.center().y), 6.0, palette::GOLD);
    painter.text(
        Pos2::new(bar_rect.min.x + 6.0, bar_rect.center().y),
        Align2::LEFT_CENTER,
        "0.5 (滞后)",
        FontId::proportional(10.0),
        palette::TEXT_MUTED,
    );
    painter.text(
        Pos2::new(bar_rect.max.x - 6.0, bar_rect.center().y),
        Align2::RIGHT_CENTER,
        "1.5 (超前)",
        FontId::proportional(10.0),
        palette::TEXT_MUTED,
    );

    ui.add_space(8.0);
    ui.columns(3, |cols| {
        render_kpi_card(
            &mut cols[0],
            "折返反应延迟",
            &format!("{:.1} ms", tr.reversal_reaction_latency_ms_avg),
            "目标变向后的平均反应时间",
            palette::AMBER,
        );
        render_kpi_card(
            &mut cols[1],
            "稳态跟靶 RMSE",
            &format!("{:.3}°", tr.steady_state_rmse_deg),
            "匀速段均方根误差角",
            palette::CYAN,
        );
        render_kpi_card(
            &mut cols[2],
            "靶上保持率 (Time on Target)",
            &format!("{:.1}%", tr.time_on_target_pct),
            "准星停留在靶面内的时间占比",
            palette::GREEN,
        );
    });
}

/// 光束逐 tick 会话的视图口径切换横幅（Tab 3 / Tab 4 共用）。
///
/// 光束武器以约 50Hz / 100Hz 逐 tick 写入开火事件，逐 tick 会被解算成「一次甩枪 + 四段反应」，
/// 由此得到的反应漏斗、拉枪动力学、点击牵拉罗盘与 Fitts 散点均无物理意义。本横幅在光束会话下
/// 默认声明已切换口径，同时保留显式诊断开关以查看原始点击口径数值。
///
/// 区分两种光束场景：连续跟靶展示跟靶同步动力学；光束转火 / 点射只隐藏点击口径（无跟靶段可展示）。
pub(crate) fn render_tracking_view_switch(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    show_click_view: &mut bool,
) {
    let tr = &report.tracking_analysis;
    let tracking_ok = is_continuous_beam_tracking(report);
    let (fill, border, title, desc, accent) = if *show_click_view {
        (
            Color32::from_rgb(48, 34, 16),
            palette::AMBER,
            "已强制显示点击口径（诊断用）",
            format!(
                "本局为光束武器逐 tick 会话（{} 条事件），下方反应漏斗 / 拉枪动力学 / 点击牵拉均由光束 tick 伪造，不具备物理意义；请优先查看平滑度与震颤指标。",
                report.shot_events.len()
            ),
            palette::AMBER,
        )
    } else if tracking_ok {
        (
            Color32::from_rgb(16, 40, 48),
            palette::CYAN,
            "连续光束跟靶会话 — 已自动切换为跟靶同步动力学视图",
            format!(
                "光束武器逐 tick 记火（{} 条事件）会把每次 tick 误算成一次甩枪。本视图改展示速度增益 Gain {:.3}、折返延迟 {:.1} ms、稳态 RMSE {:.3}°、在靶率 {:.1}%。",
                report.shot_events.len(),
                tr.velocity_gain_mean,
                tr.reversal_reaction_latency_ms_avg,
                tr.steady_state_rmse_deg,
                tr.time_on_target_pct
            ),
            palette::CYAN,
        )
    } else {
        (
            Color32::from_rgb(16, 40, 48),
            palette::CYAN,
            "光束逐 tick 转火 / 点射会话 — 已隐藏逐 tick 伪造的点击口径",
            format!(
                "光束武器逐 tick 记火（{} 条事件，四段耗时中位远低于人类点击下限），但本局未产生持续 >300ms 的跟靶段，跟靶同步动力学不可用。本视图保留真实的平滑度、震颤与局内疲劳指标。",
                report.shot_events.len()
            ),
            palette::CYAN,
        )
    };

    egui::Frame::none()
        .fill(fill)
        .stroke(Stroke::new(1.4, border))
        .rounding(Rounding::same(8.0))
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
                        "恢复光束口径视图"
                    } else {
                        "改为显示点击口径（仅诊断）"
                    };
                    ui.checkbox(show_click_view, label);
                });
            });
            ui.add_space(3.0);
            ui.label(RichText::new(desc).size(11.5).color(palette::TEXT_PRIMARY));
        });
}

/// 光束转火 / 点射场景下替代反应漏斗的说明卡（无跟靶段可展示时的占位）。
pub(crate) fn draw_beam_switching_notice(ui: &mut egui::Ui, report: &AiCoachSessionReport) {
    let f = &report.reaction_time_funnel_ms;
    egui::Frame::none()
        .fill(palette::BG_ROOT)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(6.0))
        .inner_margin(Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("本局无「一次开火 = 一次点击」口径可展示")
                    .size(12.5)
                    .strong()
                    .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "解算层把 {} 条光束 tick 事件切分成逐条「甩枪」，四段反应漏斗合计仅 {:.1} ms（人类反应下限约 150–250 ms），拉枪幅度中位亦仅数度，因此反应漏斗、拉枪动力学与 Fitts 散点均已隐藏。",
                    report.shot_events.len(),
                    f.total_ttfs_avg
                ))
                .size(11.5)
                .color(palette::TEXT_SECONDARY),
            );
            ui.add_space(3.0);
            ui.label(
                RichText::new("可查看下方平滑度与高频震颤（源自 RawInput 真实轨迹），或切回点击口径查看原始解算值。")
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
            );
        });
}

/// 平滑度与高频震颤三指标卡：跟靶会话下替代「点击前 12ms 牵拉罗盘」。
pub(crate) fn draw_smoothness_summary(ui: &mut egui::Ui, report: &AiCoachSessionReport) {
    let sm = &report.smoothness_and_mechanics;
    let tremor_alert = sm.high_freq_tremor_8_25hz_power_ratio > 0.18;
    ui.columns(3, |cols| {
        render_kpi_card(
            &mut cols[0],
            "对数无量纲急动度 (LDLJ)",
            &format!("{:.3}", sm.log_dimensionless_jerk_avg),
            "数值越接近 0 表示轨迹越平滑流畅",
            palette::CYAN,
        );
        render_kpi_card(
            &mut cols[1],
            "稳态速度变异系数 (Velocity CV)",
            &format!("{:.3}", sm.velocity_cv_steady),
            "越低表示匀速段速度控制越稳定",
            palette::TEAL,
        );
        render_kpi_card(
            &mut cols[2],
            "8-25Hz 高频生理震颤功率比",
            &format!("{:.3}", sm.high_freq_tremor_8_25hz_power_ratio),
            if tremor_alert {
                "⚠ 超过 0.18 预警阈值！建议检查握鼠张力或垫面摩擦"
            } else {
                "处于正常范围 (≤ 0.18)"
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
///
/// 两种常见成因需要向用户讲清楚，否则「0 发」会被误读为脱靶或导出失败：
/// 1. 任务包 E 起，连续光束跟靶会话在解算层整体抑制伪甩枪事件，`shot_events` 为空数组；
/// 2. 本局武器 / Bot 句柄未挂载或对局过短，未采到开火序列（此时官方仍可能有成绩）。
pub(crate) fn draw_no_shot_events_notice(ui: &mut egui::Ui, report: &AiCoachSessionReport) {
    let ic = &report.session_meta.integrity_check;
    egui::Frame::none()
        .fill(palette::BG_ROOT)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(6.0))
        .inner_margin(Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new("本局未产出逐发点击事件，点击口径指标不可用")
                    .size(12.5)
                    .strong()
                    .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "官方记录 {} 发 / 遥测 {} 发，但解算层输出的 shot_events 为 0 条。常见成因：① 光束武器按 tick 记火，伪甩枪事件已被解算层整体抑制；② 本局武器 / Bot 句柄未挂载或对局过短，未采到开火序列。",
                    ic.official_shots_fired, ic.telemetry_shots_fired
                ))
                .size(11.5)
                .color(palette::TEXT_SECONDARY),
            );
            ui.add_space(3.0);
            ui.label(
                RichText::new("反应漏斗、拉枪动力学、Fitts 散点与点击前牵拉罗盘均依赖逐发事件，故本视图不渲染这些图表；下方平滑度、震颤与局内分段疲劳仍由 RawInput 真实轨迹解算，可正常参考。")
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
            );
        });
}
