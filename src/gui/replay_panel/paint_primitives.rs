use super::*;
pub(super) use crate::gui::replay_math::{drawable_point, valid_viewport};

// Room seams, trace grids and interpolated trails use the original f32
// increments, but must still terminate if the increment is below one ULP.
pub(super) fn paint_steps(start: f32, step: f32) -> impl Iterator<Item = f32> {
    std::iter::successors(start.is_finite().then_some(start), move |&x| {
        let next = x + step;
        (next.is_finite() && next > x).then_some(next)
    })
    .take(4096)
}

pub(super) fn paint_guide_dashes(
    painter: &egui::Painter,
    start: Pos2,
    end: Pos2,
    stroke: Stroke,
    dash: f32,
    gap: f32,
) {
    if !drawable_point(start)
        || !drawable_point(end)
        || !(0.1..=128.0).contains(&stroke.width)
        || !(0.1..=1024.0).contains(&dash)
        || !(0.0..=1024.0).contains(&gap)
    {
        return;
    }
    let length = (end - start).length();
    if length < 1e-3 {
        return;
    }
    // Keep the original dash phase for ordinary guides. An almost edge-on
    // target may be millions of pixels off screen.
    let budget = (dash + gap) * 4096.0;
    let end = if length > budget {
        start + (end - start) * (budget / length)
    } else {
        end
    };
    draw_dashed_line(painter, start, end, stroke, dash, gap);
}

// ============================================================================
// Aimlabs 连续 RGB 渐变着色器与通用绘图小件
// ============================================================================

#[inline]
pub(super) fn lerp_color_rgb(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
}

#[inline]
pub(super) fn scale_rgb_brightness(c: Color32, factor: f32) -> Color32 {
    let sc = |v: u8| ((v as f32) * factor).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(sc(c.r()), sc(c.g()), sc(c.b()))
}

/// Aimlabs 3D 回放风格：将瞬时角速度（`°/s`）映射为五段平滑连续渐变的 RGB 颜色。
///
/// - `0 .. 35 °/s`：冰蓝 [`AIMLABS_SPEED_SLOW`] → 翠绿 [`AIMLABS_SPEED_TRACK`]
/// - `35 .. 120 °/s`：翠绿 [`AIMLABS_SPEED_TRACK`] → 明黄 [`AIMLABS_SPEED_MICRO`]
/// - `120 .. 260 °/s`：明黄 [`AIMLABS_SPEED_MICRO`] → 琥珀橙 [`AIMLABS_SPEED_FLICK`]
/// - `260 .. 460 °/s`：琥珀橙 [`AIMLABS_SPEED_FLICK`] → 霓虹品红 [`AIMLABS_SPEED_BURST`]
pub fn aimlabs_speed_gradient_color(speed_deg_s: f32) -> Color32 {
    let s = if speed_deg_s.is_finite() {
        speed_deg_s.max(0.0)
    } else {
        0.0
    };
    if s < 35.0 {
        lerp_color_rgb(AIMLABS_SPEED_SLOW, AIMLABS_SPEED_TRACK, s / 35.0)
    } else if s < 120.0 {
        lerp_color_rgb(AIMLABS_SPEED_TRACK, AIMLABS_SPEED_MICRO, (s - 35.0) / 85.0)
    } else if s < 260.0 {
        lerp_color_rgb(
            AIMLABS_SPEED_MICRO,
            AIMLABS_SPEED_FLICK,
            (s - 120.0) / 140.0,
        )
    } else {
        lerp_color_rgb(
            AIMLABS_SPEED_FLICK,
            AIMLABS_SPEED_BURST,
            (s - 260.0) / 200.0,
        )
    }
}

/// Aimlabs 时间彩虹渐变：按轨迹新旧程度 `recency ∈ [0.0, 1.0]` 平滑插值（深紫 → 电光青 → 翠绿 → 暖金）。
pub fn aimlabs_time_gradient_color(recency: f32) -> Color32 {
    let r = if recency.is_finite() {
        recency.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let c0 = Color32::from_rgb(139, 92, 246); // 尾端紫罗兰
    let c1 = Color32::from_rgb(56, 189, 248); // 中段电光蓝
    let c2 = Color32::from_rgb(52, 211, 153); // 前段薄荷绿
    let c3 = Color32::from_rgb(250, 204, 21); // 准心端暖金
    if r < 0.33 {
        lerp_color_rgb(c0, c1, r / 0.33)
    } else if r < 0.66 {
        lerp_color_rgb(c1, c2, (r - 0.33) / 0.33)
    } else {
        lerp_color_rgb(c2, c3, (r - 0.66) / 0.34)
    }
}

pub(super) fn paint_crosshair(painter: &egui::Painter, c: Pos2, arm: f32, gap: f32) {
    if !drawable_point(c) || !(0.0..=4096.0).contains(&gap) || !(0.1..=4096.0).contains(&arm) {
        return;
    }
    let stroke = Stroke::new(1.4, palette::tint(Color32::from_rgb(226, 232, 240), 210));
    for (dx, dy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
        painter.line_segment(
            [
                Pos2::new(c.x + dx * gap, c.y + dy * gap),
                Pos2::new(c.x + dx * (gap + arm), c.y + dy * (gap + arm)),
            ],
            stroke,
        );
    }
    painter.circle_filled(c, 1.6, palette::tint(Color32::from_rgb(226, 232, 240), 230));
}

pub(super) fn paint_event_marker(
    painter: &egui::Painter,
    p: Pos2,
    kind: u8,
    alpha: f32,
    scale: f32,
    lang: UiLang,
) {
    if !drawable_point(p) || !alpha.is_finite() || !(0.01..=128.0).contains(&scale) {
        return;
    }
    let a =
        |c: Color32| -> Color32 { palette::tint(c, (255.0 * alpha.clamp(0.0, 1.0)).round() as u8) };
    match kind {
        KIND_KILL => {
            let r = 6.0 * scale + 7.0 * (1.0 - alpha).clamp(0.0, 1.0);
            painter.add(egui::Shape::convex_polygon(
                vec![
                    Pos2::new(p.x, p.y - r),
                    Pos2::new(p.x + r, p.y),
                    Pos2::new(p.x, p.y + r),
                    Pos2::new(p.x - r, p.y),
                ],
                Color32::TRANSPARENT,
                Stroke::new(1.6, a(EVENT_KILL)),
            ));
            let bg = painter.add(egui::Shape::Noop);
            let bounds = painter.text(
                Pos2::new(p.x, p.y - r - 2.0),
                Align2::CENTER_BOTTOM,
                tr(lang, "击杀", "Kill"),
                FontId::proportional(9.0),
                a(EVENT_KILL),
            );
            painter.set(bg, label_backdrop(bounds, alpha));
        }
        KIND_MISS => {
            let r = 5.0 * scale;
            let stroke = Stroke::new(1.6, a(EVENT_MISS));
            painter.line_segment(
                [Pos2::new(p.x - r, p.y - r), Pos2::new(p.x + r, p.y + r)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(p.x + r, p.y - r), Pos2::new(p.x - r, p.y + r)],
                stroke,
            );
        }
        _ => {
            painter.circle_stroke(p, 5.5 * scale, Stroke::new(1.6, a(EVENT_HIT)));
        }
    }
}

pub(super) fn event_kind_label(kind: u8, lang: UiLang) -> &'static str {
    match kind {
        KIND_KILL => tr(lang, "击杀", "Kill"),
        KIND_MISS => tr(lang, "空枪", "Miss"),
        _ => tr(lang, "命中", "Hit"),
    }
}

pub(super) fn event_kind_color(kind: u8) -> Color32 {
    match kind {
        KIND_KILL => EVENT_KILL,
        KIND_MISS => EVENT_MISS,
        _ => EVENT_HIT,
    }
}

pub(super) fn collider_label(kind: u8, lang: UiLang) -> &'static str {
    match kind {
        replay_collider_kind::CAPSULE => tr(lang, "胶囊", "Capsule"),
        replay_collider_kind::BOX => tr(lang, "盒体", "Box"),
        _ => tr(lang, "球体", "Sphere"),
    }
}

/// 胶囊按钮（静态画法，不依赖全局样式，保证暗底上一致可读）
pub(super) fn pill(ui: &mut egui::Ui, active: bool, text: &str) -> egui::Response {
    let btn = egui::Button::new(RichText::new(text).size(10.5).bold().color(if active {
        palette::TEXT_DARK
    } else {
        palette::TEXT_SECONDARY
    }))
    .fill(if active {
        palette::ORANGE
    } else {
        palette::BG_CARD_ALT
    })
    .stroke(if active {
        Stroke::NONE
    } else {
        Stroke::new(1.0, palette::BORDER)
    })
    .rounding(Rounding::same(9.0))
    .min_size(Vec2::new(0.0, 22.0));
    ui.add(btn)
}

pub(super) fn render_replay_notice(
    ui: &mut egui::Ui,
    _lang: UiLang,
    title: &str,
    detail: &str,
    accent: Color32,
) {
    ui.add_space(12.0);
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, accent.linear_multiply(0.35)))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(16.0, 14.0))
        .show(ui, |ui| {
            ui.label(RichText::new(title).size(14.0).bold().color(accent));
            ui.add_space(6.0);
            ui.label(
                RichText::new(detail)
                    .size(11.5)
                    .color(palette::TEXT_SECONDARY),
            );
        });
}

#[inline]
pub(super) fn dist3(a: [f32; 3], b: [f32; 3]) -> f32 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// Andrew monotone chain 凸包（盒体可见角点的半透明填充用）。
pub(super) fn convex_hull(mut points: Vec<Pos2>) -> Vec<Pos2> {
    if points.len() > 4096 {
        return Vec::new();
    }
    points.retain(|&p| drawable_point(p));
    if points.len() < 3 {
        return Vec::new();
    }
    points.sort_by(|a, b| {
        a.x.partial_cmp(&b.x)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.y.partial_cmp(&b.y).unwrap_or(std::cmp::Ordering::Equal))
    });
    points.dedup();
    if points.len() < 3 {
        return Vec::new();
    }
    let cross = |o: Pos2, a: Pos2, b: Pos2| -> f32 {
        (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x)
    };
    let mut lower: Vec<Pos2> = Vec::new();
    for p in &points {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], *p) <= 0.0 {
            lower.pop();
        }
        lower.push(*p);
    }
    let mut upper: Vec<Pos2> = Vec::new();
    for p in points.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], *p) <= 0.0 {
            upper.pop();
        }
        upper.push(*p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    if lower.len() < 3 {
        return Vec::new();
    }
    lower
}

#[cfg(test)]
mod w7_boundary_tests {
    use super::*;
    use crate::gui::replay_math::{ResolvedFrame, TracePoint2D};

    #[test]
    fn invalid_primitives_and_stalled_steps() {
        assert_eq!(paint_steps(1.0e30, 4.0).count(), 1);
        assert_eq!(paint_steps(0.0, 4.0).count(), 4096);
        assert_eq!(paint_steps(f32::NAN, 1.).count(), 0);
        assert!(convex_hull(vec![Pos2::ZERO; 100_000]).is_empty());
        let a = Pos2::new(1., 0.);
        let b = Pos2::new(0., 1.);
        assert_eq!(
            convex_hull(vec![a, b, a, Pos2::ZERO, Pos2::new(f32::NAN, 0.)]),
            vec![Pos2::ZERO, a, b]
        );
        assert!(convex_hull(vec![a, a, a, Pos2::ZERO]).is_empty());
        let ctx = egui::Context::default();
        let out = ctx.run(Default::default(), |ctx| {
            let p = ctx.debug_painter();
            for bad in [f32::MAX, f32::NAN, f32::INFINITY, -1.] {
                paint_event_marker(&p, a, KIND_HIT, 1., bad, UiLang::En);
                paint_crosshair(&p, b, bad, 0.);
                paint_target_lock_brackets(&p, b, bad, Color32::RED);
                paint_guide_dashes(&p, a, b, Stroke::new(bad, Color32::WHITE), 1., 1.);
            }
            paint_guide_dashes(
                &p,
                a,
                Pos2::new(1.0e8, 0.),
                Stroke::new(1., Color32::WHITE),
                6.,
                4.,
            );
        });
        assert_eq!(out.shapes.len(), 4096);
    }

    #[test]
    fn fpv_and_pip_layout_limits() {
        let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(1600., 900.));
        assert_eq!(fit_fpv_viewport_aspect(canvas), canvas);
        let (pip, off) = compute_pip_rect(canvas, 216., 24., Vec2::ZERO);
        assert_eq!(pip.min, Pos2::new(1372., 648.));
        assert_eq!(off, Vec2::ZERO);
        for size in [
            Vec2::ZERO,
            Vec2::new(-1., 3.),
            Vec2::new(f32::NAN, 1.),
            Vec2::new(f32::MAX, 2.),
            Vec2::new(3., f32::INFINITY),
        ] {
            let bad = Rect::from_min_size(Pos2::ZERO, size);
            assert_eq!(fit_fpv_viewport_aspect(bad), Rect::ZERO);
            assert_eq!(
                compute_pip_rect(bad, 216., 24., Vec2::ZERO),
                (Rect::ZERO, Vec2::ZERO)
            );
            assert!(!fpv_view_contains(Pos2::ZERO, true, bad, bad, bad));
        }
        for size in [Vec2::new(16000., 40.), Vec2::new(50., 800.)] {
            let small = Rect::from_min_size(Pos2::ZERO, size);
            assert!(small.contains_rect(fit_fpv_viewport_aspect(small)));
            for pan in [Vec2::splat(f32::MAX), Vec2::splat(f32::NAN)] {
                let (pip, offset) = compute_pip_rect(small, f32::MAX, 24., pan);
                assert!(small.contains_rect(pip) && offset.is_finite());
            }
        }
    }

    #[test]
    fn extreme_inputs_produce_only_finite_meshes() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.));
        let seq = ReplaySequence {
            duration_ms: u32::MAX,
            frames: vec![ResolvedFrame {
                t_ms: 0.,
                cam_pos: [0.; 3],
                pitch_deg: 0.,
                yaw_deg: 0.,
                primary_uid: 1,
                targets: vec![(1, [100., 0., 0.])],
            }],
            catalog: vec![ReplayTargetMeta {
                target_uid: 1,
                anchor_pos_cm: [100, 0, 0],
                collider_kind: 0,
                radius_cm: f32::MAX,
                half_height_cm: f32::INFINITY,
            }],
            room_bounds: Some(RoomBoundsCm {
                min_x: 1.0e20,
                max_x: 2.0e20,
                min_y: -1.,
                max_y: 1.,
                min_z: -1.,
                max_z: 1.,
                tile_step_cm: 100.,
            }),
            trace_2d: vec![TracePoint2D {
                t_ms: 0.,
                x: 0.,
                y: 0.,
                speed_deg_s: 0.,
            }],
            ..Default::default()
        };
        let frame = seq.sample_at(u32::MAX as f32).unwrap();
        let content = ReplayFramePaint {
            seq: &seq,
            frame: &frame,
            trail_ms: 320.,
            vis_cfg: ReplayTab::new().visual_config(),
            lang: UiLang::En,
        };
        let out = ctx.run(Default::default(), |ctx| {
            let p = ctx.debug_painter();
            paint_fpv_fitted(
                &p,
                rect,
                Color32::BLACK,
                FpvFramePaint {
                    content,
                    hfov: 90.,
                    now_secs: f64::MAX,
                },
            );
            for zoom in [f32::NAN, f32::MAX, 0., -1.] {
                let cfg = Trace2DVisualConfig {
                    zoom,
                    auto_follow: false,
                    static_center: Some([zoom, 0.]),
                    trail_scope: Trace2DTrailScope::Full,
                    trail_window_ms: 320.,
                    click_mode: Trace2DClickMode::All,
                    show_targets: true,
                    color_mode: Trace2DColorMode::VelocityHeat,
                    show_next_kill_line: true,
                    selected_kill: None,
                };
                paint_refleks_2d_trace(
                    &p,
                    rect,
                    &seq,
                    &frame,
                    seq.trace_2d_bounds,
                    cfg,
                    UiLang::En,
                );
            }
        });
        assert!(!out.shapes.is_empty() && out.shapes.len() < 1000);
        let meshes = ctx.tessellate(out.shapes, out.pixels_per_point);
        assert!(!meshes.is_empty());
        for primitive in meshes {
            if let egui::epaint::Primitive::Mesh(mesh) = primitive.primitive {
                assert!(mesh
                    .vertices
                    .iter()
                    .all(|v| v.pos.is_finite() && v.uv.is_finite()));
            }
        }
    }
}
