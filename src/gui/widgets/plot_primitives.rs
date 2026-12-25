//! 原生图表与统一矢量绘图原语。

use super::{show_canvas, render_mini_pill};
use crate::gui::theme::{palette, type_scale, RichTextExt};
use eframe::egui::{self, *};

pub(crate) fn paint_crosshair_brand_mark(painter: &Painter, rect: Rect, bg_color: Color32) {
    let c = rect.center();
    let unit = rect.width().min(rect.height()) / 18.;
    let stroke = Stroke::new(1.2 * unit, palette::contrast_text_on(bg_color));
    painter.rect_filled(rect, 4. * unit, bg_color);
    painter.circle_stroke(c, 4.6 * unit, stroke);
    for dir in [Vec2::X, -Vec2::X, Vec2::Y, -Vec2::Y] {
        painter.line_segment([c + dir * (3. * unit), c + dir * (7. * unit)], stroke);
    }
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
    show_canvas(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(title)
                        .size(type_scale::BODY)
                        .bold()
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

            // 极淡水平参考网格与均值虚线（降噪：网格约 5% 透明度）
            let grid_stroke = Stroke::new(1.0, palette::GRID_LINE);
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
                Stroke::new(1.0, palette::secondary_soft(120)),
                4.0,
                4.0,
            );

            // 柔和面积渐变：顶部略浓、贴近基线处趋近透明（分段多边形近似纵向渐变）
            let bands = 6usize;
            for i in 0..n.saturating_sub(1) {
                let p0 = map_p(i, values[i]);
                let p1 = map_p(i + 1, values[i + 1]);
                for b in 0..bands {
                    let t0 = b as f32 / bands as f32;
                    let t1 = (b + 1) as f32 / bands as f32;
                    let y_top0 = p0.y + (plot.max.y - p0.y) * t0;
                    let y_top1 = p1.y + (plot.max.y - p1.y) * t0;
                    let y_bot0 = p0.y + (plot.max.y - p0.y) * t1;
                    let y_bot1 = p1.y + (plot.max.y - p1.y) * t1;
                    // 注意：这里必须用 gamma 空间预乘（`from_rgba_premultiplied`），
                    // `from_rgba_unmultiplied` 走线性空间预乘，会把低透明度面积放大成实心色块。
                    let alpha = (46.0 * (1.0 - t0)).round().clamp(3.0, 255.0) as u8;
                    let k = alpha as f32 / 255.0;
                    let premul = Color32::from_rgba_premultiplied(
                        (color.r() as f32 * k).round() as u8,
                        (color.g() as f32 * k).round() as u8,
                        (color.b() as f32 * k).round() as u8,
                        alpha,
                    );
                    painter.add(Shape::convex_polygon(
                        vec![
                            Pos2::new(p0.x, y_top0),
                            Pos2::new(p1.x, y_top1),
                            Pos2::new(p1.x, y_bot1),
                            Pos2::new(p0.x, y_bot0),
                        ],
                        premul,
                        Stroke::NONE,
                    ));
                }
            }

            // 折线
            for i in 0..n.saturating_sub(1) {
                painter.line_segment(
                    [map_p(i, values[i]), map_p(i + 1, values[i + 1])],
                    Stroke::new(1.8, color),
                );
            }

            // 点、数值与 X 轴分段标签
            for (i, &value) in values.iter().take(n).enumerate() {
                let p = map_p(i, value);
                let is_hi = highlight_idx == Some(i);
                painter.circle_filled(
                    p,
                    if is_hi { 5.0 } else { 3.5 },
                    if is_hi {
                        palette::GOLD
                    } else {
                        palette::BG_CANVAS
                    },
                );
                painter.circle_stroke(
                    p,
                    if is_hi { 5.0 } else { 3.5 },
                    Stroke::new(1.6, if is_hi { palette::GOLD } else { color }),
                );
                painter.text(
                    Pos2::new(p.x, p.y - 7.0),
                    Align2::CENTER_BOTTOM,
                    format!("{:.1}{}", value, unit),
                    FontId::proportional(type_scale::FOOTNOTE),
                    palette::TEXT_PRIMARY,
                );
                if let Some(lbl) = labels.get(i) {
                    painter.text(
                        Pos2::new(p.x, plot.max.y + 4.0),
                        Align2::CENTER_TOP,
                        lbl,
                        FontId::proportional(type_scale::FOOTNOTE),
                        palette::TEXT_MUTED,
                    );
                }
            }
        });
}

/// 笛卡尔坐标单轴的范围和标注。
pub(crate) struct PlotAxis<'a> {
    pub(crate) min: f32,
    pub(crate) max: f32,
    pub(crate) label: &'a str,
}

pub(crate) fn draw_cartesian_grid(
    painter: &egui::Painter,
    plot: Rect,
    x: PlotAxis<'_>,
    y: PlotAxis<'_>,
) {
    let PlotAxis { min: x_min, max: x_max, label: x_label } = x;
    let PlotAxis { min: y_min, max: y_max, label: y_label } = y;
    let grid_stroke = Stroke::new(1.0, palette::GRID_LINE);
    let axis_stroke = Stroke::new(1.0, palette::AXIS_LINE);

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
            FontId::proportional(type_scale::FOOTNOTE),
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
            FontId::proportional(type_scale::FOOTNOTE),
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
        FontId::proportional(type_scale::CAPTION),
        palette::TEXT_SECONDARY,
    );
    painter.text(
        Pos2::new(plot.min.x + 4.0, plot.min.y - 12.0),
        Align2::LEFT_TOP,
        y_label,
        FontId::proportional(type_scale::CAPTION),
        palette::TEXT_SECONDARY,
    );
}

/// 环形扇区的几何参数，与填充和描边样式分离。
pub(crate) struct AnnularSector {
    pub(crate) center: Pos2,
    pub(crate) r_inner: f32,
    pub(crate) r_outer: f32,
    pub(crate) start_deg: f32,
    pub(crate) end_deg: f32,
}

pub(crate) fn draw_annular_sector(
    painter: &egui::Painter,
    sector: AnnularSector,
    fill: Color32,
    stroke: Stroke,
) {
    let AnnularSector { center, r_inner, r_outer, start_deg, end_deg } = sector;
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
