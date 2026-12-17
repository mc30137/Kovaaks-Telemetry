use super::*;

// ============================================================================
// Aimlabs 连续 RGB 渐变着色器与通用绘图小件
// ============================================================================

#[inline]
pub(super) fn lerp_color_rgb(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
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
        lerp_color_rgb(AIMLABS_SPEED_MICRO, AIMLABS_SPEED_FLICK, (s - 120.0) / 140.0)
    } else {
        lerp_color_rgb(AIMLABS_SPEED_FLICK, AIMLABS_SPEED_BURST, (s - 260.0) / 200.0)
    }
}

/// Aimlabs 时间彩虹渐变：按轨迹新旧程度 `recency ∈ [0.0, 1.0]` 平滑插值（深紫 → 电光青 → 翠绿 → 暖金）。
pub fn aimlabs_time_gradient_color(recency: f32) -> Color32 {
    let r = recency.clamp(0.0, 1.0);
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
    let a = |c: Color32| -> Color32 {
        palette::tint(c, (255.0 * alpha.clamp(0.0, 1.0)).round() as u8)
    };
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
    let btn = egui::Button::new(
        RichText::new(text)
            .size(10.5)
            .bold()
            .color(if active {
                palette::TEXT_DARK
            } else {
                palette::TEXT_SECONDARY
            }),
    )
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
    if points.len() < 3 {
        return points;
    }
    points.sort_by(|a, b| {
        a.x.partial_cmp(&b.x)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.y.partial_cmp(&b.y).unwrap_or(std::cmp::Ordering::Equal))
    });
    let cross = |o: Pos2, a: Pos2, b: Pos2| -> f32 {
        (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x)
    };
    let mut lower: Vec<Pos2> = Vec::new();
    for p in &points {
        while lower.len() >= 2
            && cross(lower[lower.len() - 2], lower[lower.len() - 1], *p) <= 0.0
        {
            lower.pop();
        }
        lower.push(*p);
    }
    let mut upper: Vec<Pos2> = Vec::new();
    for p in points.iter().rev() {
        while upper.len() >= 2
            && cross(upper[upper.len() - 2], upper[upper.len() - 1], *p) <= 0.0
        {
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
