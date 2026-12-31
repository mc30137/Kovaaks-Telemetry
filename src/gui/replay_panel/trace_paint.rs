use super::*;

// ============================================================================
// RefleK's 风格 2D 轨迹回放 + 右下角可拖动靶面微距悬浮小窗（PiP）
// ============================================================================

#[derive(Debug, Clone, Copy)]
pub(super) struct Trace2DVisualConfig {
    pub(super) trail_scope: Trace2DTrailScope,
    pub(super) trail_window_ms: f32,
    pub(super) auto_follow: bool,
    pub(super) click_mode: Trace2DClickMode,
    pub(super) show_targets: bool,
    pub(super) color_mode: Trace2DColorMode,
    pub(super) show_next_kill_line: bool,
    pub(super) zoom: f32,
    pub(super) static_center: Option<[f32; 2]>,
    pub(super) selected_kill: Option<KillTraceSegment2D>,
}

/// 计算右下角可拖动靶面微距小窗的最终矩形与夹紧后偏移（消除拖出边界后的死区回程）。
pub(super) fn compute_pip_rect(
    canvas: Rect,
    target_side: f32,
    header_h: f32,
    offset_from_br: Vec2,
) -> (Rect, Vec2) {
    if !valid_viewport(canvas) || !target_side.is_finite() || target_side <= 0.0
        || !header_h.is_finite() || header_h < 0.0
        || canvas.width() <= 12.0 || canvas.height() <= header_h + 12.0
    {
        return (Rect::ZERO, Vec2::ZERO);
    }
    let offset_from_br = if offset_from_br.is_finite() { offset_from_br } else { Vec2::ZERO };
    let max_w = (canvas.width() - 24.0).max(96.0);
    let max_h = (canvas.height() - header_h - 24.0).max(96.0);
    let side = target_side.min(max_w).min(max_h)
        .min(canvas.width() - 12.0).min(canvas.height() - header_h - 12.0);
    let win_size = Vec2::new(side, side + header_h);

    let default_min = Pos2::new(
        canvas.right() - 12.0 - win_size.x,
        canvas.bottom() - 12.0 - win_size.y,
    );
    let bounds = canvas.shrink(6.0);
    let min_x_lo = bounds.left();
    let min_x_hi = (bounds.right() - win_size.x).max(min_x_lo);
    let min_y_lo = bounds.top();
    let min_y_hi = (bounds.bottom() - win_size.y).max(min_y_lo);

    let raw_min = default_min + offset_from_br;
    let clamped_min = Pos2::new(
        raw_min.x.clamp(min_x_lo, min_x_hi),
        raw_min.y.clamp(min_y_lo, min_y_hi),
    );
    let rect = Rect::from_min_size(clamped_min, win_size);
    let clamped_offset = clamped_min - default_min;
    (rect, clamped_offset)
}

#[inline]
pub(super) fn kill_class_color(cls: KillTraceClassification) -> Color32 {
    match cls {
        KillTraceClassification::Optimal => palette::GREEN,
        KillTraceClassification::Overshoot => palette::RED,
        KillTraceClassification::Undershoot => palette::AMBER,
        KillTraceClassification::Unknown => palette::TEXT_MUTED,
    }
}

impl ReplayTab {
    /// 渲染 2D 轨迹底部击杀路径分析条（统计过冲/欠冲/最佳 + 可点击击杀胶囊）。
    pub(super) fn render_trace2d_kill_strip(
        &mut self,
        ui: &mut egui::Ui,
        seq: &ReplaySequence,
        lang: UiLang,
    ) {
        egui::Frame::none()
            .fill(palette::BG_PANEL)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(8.0))
            .inner_margin(Margin::symmetric(10.0, 4.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let mut n_opt = 0usize;
                let mut n_over = 0usize;
                let mut n_under = 0usize;
                let mut eff_sum = 0.0_f32;
                let mut eff_cnt = 0usize;
                for k in &seq.trace_2d_kills {
                    match k.classification {
                        KillTraceClassification::Optimal => n_opt += 1,
                        KillTraceClassification::Overshoot => n_over += 1,
                        KillTraceClassification::Undershoot => n_under += 1,
                        KillTraceClassification::Unknown => {}
                    }
                    if k.classification != KillTraceClassification::Unknown {
                        eff_sum += k.efficiency;
                        eff_cnt += 1;
                    }
                }
                let avg_eff_pct = if eff_cnt > 0 {
                    (eff_sum / eff_cnt as f32) * 100.0
                } else {
                    0.0
                };

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 2.0);
                    ui.label(
                        RichText::new(format!(
                            "● {} {} · ● {} {} · ● {} {} · {} {:.0}%",
                            n_over,
                            tr(lang, "过冲", "Over"),
                            n_under,
                            tr(lang, "欠冲", "Under"),
                            n_opt,
                            tr(lang, "最佳", "Opt"),
                            tr(lang, "效率", "Eff"),
                            avg_eff_pct,
                        ))
                        .size(10.5)
                        .color(palette::TEXT_SECONDARY),
                    );

                    egui::ScrollArea::horizontal()
                        .id_source("replay_2d_kill_chips_scroll")
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(4.0, 2.0);
                                for k in seq.trace_2d_kills.iter().take(4096) {
                                    let selected = self.trace2d_selected_kill == Some(k.kill_idx);
                                    let dot_col = kill_class_color(k.classification);
                                    let cls_name = match k.classification {
                                        KillTraceClassification::Optimal => {
                                            tr(lang, "最佳瞄准", "Optimal")
                                        }
                                        KillTraceClassification::Overshoot => {
                                            tr(lang, "过度瞄准", "Overshoot")
                                        }
                                        KillTraceClassification::Undershoot => {
                                            tr(lang, "瞄准不足", "Undershoot")
                                        }
                                        KillTraceClassification::Unknown => {
                                            tr(lang, "未知", "Unknown")
                                        }
                                    };
                                    let label = format!("#{}", k.kill_idx);
                                    let resp = ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(label)
                                                    .size(10.0)
                                                    .color(if selected {
                                                        palette::TEXT_PRIMARY
                                                    } else {
                                                        palette::TEXT_SECONDARY
                                                    }),
                                            )
                                            .fill(if selected {
                                                palette::tint(dot_col, 60)
                                            } else {
                                                palette::BG_CARD_ALT
                                            })
                                            .stroke(Stroke::new(
                                                1.0,
                                                if selected { dot_col } else { palette::BORDER },
                                            ))
                                            .rounding(Rounding::same(6.0))
                                            .min_size(Vec2::new(28.0, 20.0)),
                                        )
                                        .on_hover_text(format!(
                                            "#{} {} · {} {:.0}%{}",
                                            k.kill_idx,
                                            cls_name,
                                            tr(lang, "效率", "Eff"),
                                            k.efficiency * 100.0,
                                            if k.overshoot_deg > 0.0 {
                                                format!(" · +{:.1}°", k.overshoot_deg)
                                            } else if k.undershoot_deg > 0.0 {
                                                format!(" · -{:.1}°", k.undershoot_deg)
                                            } else {
                                                String::new()
                                            }
                                        ));

                                    // 在胶囊左侧绘制分类颜色小圆点
                                    let dot_pos = Pos2::new(
                                        resp.rect.left() + 4.5,
                                        resp.rect.top() + 4.5,
                                    );
                                    ui.painter().circle_filled(dot_pos, 2.2, dot_col);

                                    if resp.clicked() {
                                        if selected {
                                            self.trace2d_selected_kill = None;
                                        } else {
                                            self.trace2d_selected_kill = Some(k.kill_idx);
                                            self.playhead_ms = if self.playing {
                                                k.start_ms
                                            } else {
                                                k.end_ms
                                            };
                                            if let Some(pt) = seq.trace_2d.get(k.end_idx) {
                                                if self.trace2d_zoom > 1.05 || !self.trace2d_auto_follow
                                                {
                                                    self.trace2d_center = Some([pt.x, pt.y]);
                                                }
                                            }
                                        }
                                    }
                                }
                            });
                        });
                });
            });
    }
}

/// 绘制 RefleK's 风格 2D 鼠标轨迹回放画布。
pub(super) fn paint_refleks_2d_trace(
    painter: &egui::Painter,
    rect: Rect,
    seq: &ReplaySequence,
    frame: &InterpolatedFrame,
    bounds: TraceBounds2D,
    cfg: Trace2DVisualConfig,
    lang: UiLang,
) {
    if !valid_viewport(rect) || !frame.t_ms.is_finite() || !bounds.valid() {
        return;
    }
    painter.rect_filled(rect, 0.0, palette::BG_CANVAS);

    if seq.trace_2d.is_empty() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            tr(lang, "当前回放无可用 2D 轨迹数据", "No 2D trace points available"),
            FontId::proportional(13.0),
            palette::TEXT_MUTED,
        );
        return;
    }

    let Some(cur_pt) = seq.sample_trace_2d_at(frame.t_ms) else { return };
    let center = if cfg.auto_follow {
        [cur_pt.x, cur_pt.y]
    } else {
        cfg.static_center.unwrap_or([bounds.cx, bounds.cy])
    };
    let scale = trace_fit_scale(rect.width(), rect.height(), bounds, cfg.zoom);
    let scr_cx = rect.center().x;
    let scr_cy = rect.center().y;
    let to_pos = |x: f32, y: f32| -> Pos2 {
        Pos2::new(scr_cx + (x - center[0]) * scale, scr_cy + (y - center[1]) * scale)
    };

    // 1. RefleK's 暗色边界盒（Bounding Box）+ 自适应角度网格
    let box_tl = to_pos(bounds.min_x, bounds.min_y);
    let box_br = to_pos(bounds.min_x + bounds.w, bounds.min_y + bounds.h);
    if !drawable_point(box_tl) || !drawable_point(box_br)
        || !drawable_point(to_pos(cur_pt.x, cur_pt.y)) || !drawable_point(to_pos(0.0, 0.0))
    {
        return;
    }
    let box_rect = Rect::from_two_pos(box_tl, box_br);
    painter.rect_filled(
        box_rect,
        Rounding::same(4.0),
        palette::tint(Color32::from_rgb(34, 36, 42), 115),
    );
    painter.rect_stroke(
        box_rect,
        Rounding::same(4.0),
        Stroke::new(1.0, palette::tint(Color32::from_rgb(105, 110, 122), 115)),
    );

    let box_clip_rect = box_rect.intersect(rect);
    if box_clip_rect.width() > 4.0 && box_clip_rect.height() > 4.0 {
        let box_clip = painter.with_clip_rect(box_clip_rect);
        let grid_step_deg = [1.0_f32, 2.0, 5.0, 10.0, 30.0]
            .into_iter()
            .find(|&s| s * scale >= 34.0)
            .unwrap_or(30.0);
        let grid_col = palette::tint(Color32::WHITE, 22);
        let first = (bounds.min_x / grid_step_deg).floor() * grid_step_deg;
        for gx in paint_steps(first, grid_step_deg).take_while(|&v| v <= bounds.min_x + bounds.w) {
            let sx = scr_cx + (gx - center[0]) * scale;
            box_clip.line_segment(
                [Pos2::new(sx, box_rect.top()), Pos2::new(sx, box_rect.bottom())],
                Stroke::new(1.0, grid_col),
            );
        }
        let first = (bounds.min_y / grid_step_deg).floor() * grid_step_deg;
        for gy in paint_steps(first, grid_step_deg).take_while(|&v| v <= bounds.min_y + bounds.h) {
            let sy = scr_cy + (gy - center[1]) * scale;
            box_clip.line_segment(
                [Pos2::new(box_rect.left(), sy), Pos2::new(box_rect.right(), sy)],
                Stroke::new(1.0, grid_col),
            );
        }
        // 零点微弱十字线
        let origin_p = to_pos(0.0, 0.0);
        let axis_col = palette::tint(Color32::WHITE, 38);
        box_clip.line_segment(
            [
                Pos2::new(box_rect.left(), origin_p.y),
                Pos2::new(box_rect.right(), origin_p.y),
            ],
            Stroke::new(1.0, axis_col),
        );
        box_clip.line_segment(
            [
                Pos2::new(origin_p.x, box_rect.top()),
                Pos2::new(origin_p.x, box_rect.bottom()),
            ],
            Stroke::new(1.0, axis_col),
        );
    }

    // 2. 轨迹线段绘制（RefleK's 蓝→红 / 速度热力 + 步长抽稀与视锥剔除）
    let mut end_idx = seq
        .trace_2d
        .partition_point(|p| p.t_ms <= frame.t_ms)
        .min(seq.trace_2d.len());
    if end_idx == 0 {
        end_idx = 1;
    }
    let tail_ms = match cfg.trail_scope {
        Trace2DTrailScope::Full => f32::INFINITY,
        Trace2DTrailScope::Last2s => 2_000.0,
        Trace2DTrailScope::ShortWindow => cfg.trail_window_ms.max(80.0),
    };
    let tail_start = if tail_ms.is_finite() {
        frame.t_ms - tail_ms
    } else {
        0.0
    };
    let start_idx = if tail_ms.is_finite() {
        seq.trace_2d_index_at(tail_start).min(end_idx.saturating_sub(1))
    } else {
        0
    };

    let count = end_idx.saturating_sub(start_idx);
    let step = if count > 8_000 {
        (count / 8_000).max(1)
    } else {
        1
    };
    let accent_col = palette::accent();
    let end_red = Color32::from_rgb(239, 67, 67);
    let cull_pad = 50.0;

    if count >= 2 {
        let segs = (count / step).max(1) as f32;
        let mut prev = seq.trace_2d[start_idx];
        let mut drawn = 0usize;
        let denom = (frame.t_ms - tail_start).max(1.0);

        let mut i = start_idx + step;
        while i < end_idx {
            let p = seq.trace_2d[i];
            let p1 = to_pos(prev.x, prev.y);
            let p2 = to_pos(p.x, p.y);
            let culled = (p1.x < rect.left() - cull_pad && p2.x < rect.left() - cull_pad)
                || (p1.x > rect.right() + cull_pad && p2.x > rect.right() + cull_pad)
                || (p1.y < rect.top() - cull_pad && p2.y < rect.top() - cull_pad)
                || (p1.y > rect.bottom() + cull_pad && p2.y > rect.bottom() + cull_pad);
            if !culled && drawable_point(p1) && drawable_point(p2) && p.t_ms.is_finite() {
                let (t_frac, alpha, width) = if tail_ms.is_finite() {
                    let age_t = ((p.t_ms - tail_start) / denom).clamp(0.0, 1.0);
                    (age_t, age_t.powf(1.65), 0.8 + 1.3 * age_t)
                } else {
                    let age_ms = (frame.t_ms - p.t_ms).max(0.0);
                    let recency = (-age_ms / 1800.0).exp();
                    (
                        drawn as f32 / segs,
                        (0.03 + 0.92 * recency).clamp(0.03, 0.95),
                        0.8 + 1.2 * recency,
                    )
                };
                if alpha >= 0.015 {
                    let base_col = match cfg.color_mode {
                        Trace2DColorMode::RefleksBlueRed => {
                            lerp_color_rgb(accent_col, end_red, t_frac)
                        }
                        Trace2DColorMode::VelocityHeat => aimlabs_speed_gradient_color(p.speed_deg_s),
                    };
                    let max_a = if tail_ms.is_finite() { 245.0 } else { 255.0 };
                    let stroke_col = palette::tint(base_col, (alpha * max_a).round() as u8);
                    painter.line_segment([p1, p2], Stroke::new(width, stroke_col));
                }
            }
            prev = p;
            drawn += 1;
            i += step;
        }

        // 末尾补连到当前浮点插值点，确保慢放时丝滑无 8ms 阶梯
        let p_prev = to_pos(prev.x, prev.y);
        let p_cur = to_pos(cur_pt.x, cur_pt.y);
        let last_col = match cfg.color_mode {
            Trace2DColorMode::RefleksBlueRed => end_red,
            Trace2DColorMode::VelocityHeat => aimlabs_speed_gradient_color(cur_pt.speed_deg_s),
        };
        if drawable_point(p_prev) {
            painter.line_segment([p_prev, p_cur], Stroke::new(1.6, palette::tint(last_col, 235)));
        }
    }

    // 3. 真实 3D 靶标在 2D 角度平面上的半透明投影圈（对齐 RefleK's 目标投影层）
    let guide_target = seq.resolve_guide_target(frame);
    let next_kill_uid = guide_target.and_then(|(u, _, is_k)| if is_k { Some(u) } else { None });
    if cfg.show_targets {
        for &(uid, pos) in frame.targets.iter().take(1024) {
            let Some(meta) = seq.target_meta(uid) else {
                continue;
            };
            let (half_w, half_h) = collider_half_extent_cm(meta);
            let Some((tx, ty, ang_rx, ang_ry)) =
                ReplaySequence::project_target_to_trace_2d(frame, cur_pt.x, pos, half_w, half_h)
            else {
                continue;
            };
            let sc = to_pos(tx, ty);
            let rx_px = (ang_rx * scale).max(4.0);
            let ry_px = (ang_ry * scale).max(4.0);
            if !drawable_point(sc) || rx_px > 1.0e9 || ry_px > 1.0e9 {
                continue;
            }
            let is_focus = uid == frame.primary_uid || next_kill_uid == Some(uid);
            let fill = if is_focus {
                palette::tint(Color32::WHITE, 44)
            } else {
                palette::tint(Color32::WHITE, 18)
            };
            let stroke_col = if is_focus {
                palette::tint(Color32::WHITE, 215)
            } else {
                palette::tint(Color32::WHITE, 90)
            };
            match meta.collider_kind {
                replay_collider_kind::CAPSULE => {
                    let r = Rect::from_center_size(sc, Vec2::new(rx_px * 2.0, ry_px * 2.0));
                    painter.rect_filled(r, Rounding::same(rx_px), fill);
                    painter.rect_stroke(r, Rounding::same(rx_px), Stroke::new(1.3, stroke_col));
                }
                replay_collider_kind::BOX => {
                    let r = Rect::from_center_size(sc, Vec2::new(rx_px * 2.0, ry_px * 2.0));
                    painter.rect_filled(r, Rounding::same(2.0), fill);
                    painter.rect_stroke(r, Rounding::same(2.0), Stroke::new(1.3, stroke_col));
                }
                _ => {
                    painter.circle_filled(sc, rx_px, fill);
                    painter.circle_stroke(sc, rx_px, Stroke::new(1.3, stroke_col));
                }
            }
            if next_kill_uid == Some(uid) {
                draw_dashed_circle(
                    painter,
                    sc,
                    rx_px.max(ry_px) + 4.0,
                    Stroke::new(1.2, GUIDE_KILL_LOCK_COLOR.linear_multiply(0.85)),
                    18,
                );
            }
        }
    }

    // 4. 选中击杀段高亮（RefleK's `highlight` 晕光段 + 起点/终点击杀标记）
    if let Some(k) = cfg.selected_kill {
        if k.end_idx > k.start_idx && k.end_idx < seq.trace_2d.len() {
            let h_col = kill_class_color(k.classification);
            let h_stroke = Stroke::new(
                4.5,
                palette::tint(h_col, 105),
            );
            for i in ((k.start_idx + 1)..=k.end_idx).take(8192) {
                let p1 = to_pos(seq.trace_2d[i - 1].x, seq.trace_2d[i - 1].y);
                let p2 = to_pos(seq.trace_2d[i].x, seq.trace_2d[i].y);
                if drawable_point(p1) && drawable_point(p2) {
                    painter.line_segment([p1, p2], h_stroke);
                }
            }
            let sp = to_pos(seq.trace_2d[k.start_idx].x, seq.trace_2d[k.start_idx].y);
            let ep = to_pos(seq.trace_2d[k.end_idx].x, seq.trace_2d[k.end_idx].y);
            if !drawable_point(sp) || !drawable_point(ep) {
                return;
            }
            painter.circle_filled(sp, 3.5, h_col);
            painter.circle_filled(ep, 5.5, h_col);
            painter.circle_stroke(
                ep,
                5.5,
                Stroke::new(1.5, palette::tint(Color32::WHITE, 200)),
            );
        }
    }

    // 5. 准心 → 下一击杀目标引导虚线
    let cur_screen = to_pos(cur_pt.x, cur_pt.y);
    if cfg.show_next_kill_line {
        if let Some((uid, pos, is_next_kill)) = guide_target {
            let (hw, hh) = seq
                .target_meta(uid)
                .map(collider_half_extent_cm)
                .unwrap_or((30.0, 30.0));
            if let Some((tx, ty, _, _)) =
                ReplaySequence::project_target_to_trace_2d(frame, cur_pt.x, pos, hw, hh)
            {
                let tp = to_pos(tx, ty);
                if (tp - cur_screen).length() > 5.0 {
                    let col = if is_next_kill {
                        GUIDE_KILL_LOCK_COLOR
                    } else {
                        GUIDE_LINE_COLOR
                    };
                    paint_guide_dashes(
                        painter,
                        cur_screen,
                        tp,
                        Stroke::new(1.3, col.linear_multiply(0.8)),
                        6.0,
                        4.0,
                    );
                }
            }
        }
    }

    // 6. 起点蓝点 & 离散战斗事件标记（Miss/Kill 全量，Hit 超过 250 个自动抽稀）
    if cfg.trail_scope == Trace2DTrailScope::Full && count >= 2 {
        let fp = to_pos(seq.trace_2d[start_idx].x, seq.trace_2d[start_idx].y);
        if drawable_point(fp) {
            painter.circle_filled(fp, 2.5, accent_col);
        }
    }

    if cfg.click_mode != Trace2DClickMode::None {
        let denom = (frame.t_ms - tail_start).max(1.0);
        let hit_total = seq
            .trace_2d_events
            .iter()
            .filter(|e| e.event_kind == KIND_HIT && e.t_ms >= tail_start && e.t_ms <= frame.t_ms)
            .count();
        let hit_stride = (hit_total / 250).max(1);
        let mut hit_seen = 0usize;

        let mut remaining = 8192;
        for e in &seq.trace_2d_events {
            if remaining == 0 {
                break;
            }
            if !e.t_ms.is_finite() || e.t_ms > frame.t_ms || e.t_ms < tail_start {
                continue;
            }
            if cfg.click_mode == Trace2DClickMode::KillsAndMisses && e.event_kind == KIND_HIT {
                continue;
            }
            let ev_alpha = if tail_ms.is_finite() {
                ((e.t_ms - tail_start) / denom).clamp(0.0, 1.0).powf(1.2)
            } else {
                0.12 + 0.88 * (-(frame.t_ms - e.t_ms).max(0.0) / 2500.0).exp()
            };
            if ev_alpha < 0.05 {
                continue;
            }
            let ep = to_pos(e.x, e.y);
            if !rect.expand(12.0).contains(ep) {
                continue;
            }
            let a_u8 = (ev_alpha * 235.0).round() as u8;
            match e.event_kind {
                KIND_KILL => {
                    painter.circle_filled(ep, 3.8, palette::tint(EVENT_KILL, a_u8));
                    painter.circle_stroke(
                        ep,
                        3.8,
                        Stroke::new(1.2, palette::tint(Color32::WHITE, a_u8)),
                    );
                }
                KIND_MISS => {
                    painter.circle_stroke(ep, 2.8, Stroke::new(1.4, palette::tint(EVENT_MISS, a_u8)));
                }
                _ => {
                    hit_seen += 1;
                    if !hit_seen.is_multiple_of(hit_stride) {
                        continue;
                    }
                    painter.circle_filled(
                        ep,
                        2.2,
                        palette::tint(Color32::from_rgb(248, 250, 252), a_u8),
                    );
                    painter.circle_stroke(
                        ep,
                        2.2,
                        Stroke::new(0.8, palette::tint(Color32::from_rgb(15, 23, 42), a_u8)),
                    );
                }
            }
            remaining -= 1;
        }
    }

    // 当前游标红点
    painter.circle_filled(cur_screen, 3.2, end_red);
    painter.circle_stroke(
        cur_screen,
        3.2,
        Stroke::new(1.3, palette::tint(Color32::WHITE, 225)),
    );

    // 7. 左上角精简 HUD
    painter.text(
        Pos2::new(rect.left() + 12.0, rect.top() + 10.0),
        Align2::LEFT_TOP,
        format!(
            "{} · {:.0}°/s · {} · {}",
            tr(lang, "2D 轨迹", "2D Trace"),
            cur_pt.speed_deg_s,
            if cfg.auto_follow {
                tr(lang, "跟随", "Follow")
            } else {
                tr(lang, "静态", "Static")
            },
            tr(lang, "滚轮缩放 / 拖拽平移", "Scroll Zoom / Drag Pan")
        ),
        FontId::proportional(10.5),
        palette::TEXT_SECONDARY,
    );
}

/// 在 2D 轨迹画布右下角绘制可拖动「靶面微距」悬浮小窗（PiP）。
pub(super) struct PipRects {
    pub(super) pip_rect: Rect,
    pub(super) header_rect: Rect,
    pub(super) size_btn_rect: Rect,
    pub(super) close_btn_rect: Rect,
}

pub(super) fn paint_pip_target_micro_window(
    painter: &egui::Painter,
    rects: PipRects,
    content: ReplayFramePaint<'_>,
    expanded: bool,
    highlight_border: bool,
) {
    let PipRects { pip_rect, header_rect, size_btn_rect, close_btn_rect } = rects;
    if ![pip_rect, header_rect, size_btn_rect, close_btn_rect].into_iter().all(valid_viewport) {
        return;
    }
    let lang = content.lang;
    // 柔阴影
    let shadow_rect = pip_rect.translate(Vec2::new(0.0, 4.0)).expand(2.0);
    painter.rect_filled(
        shadow_rect,
        Rounding::same(12.0),
        palette::tint(Color32::BLACK, 110),
    );

    // 外壳容器
    painter.rect_filled(pip_rect, Rounding::same(10.0), palette::BG_PANEL);

    // 顶部拖拽标题栏
    let hdr_clip = painter.with_clip_rect(header_rect);
    hdr_clip.rect_filled(
        header_rect,
        Rounding {
            nw: 10.0,
            ne: 10.0,
            sw: 0.0,
            se: 0.0,
        },
        palette::BG_CARD_ALT,
    );
    hdr_clip.text(
        Pos2::new(header_rect.left() + 8.0, header_rect.center().y),
        Align2::LEFT_CENTER,
        format!("⋮⋮ {}", tr(lang, "靶面微距", "Target Micro")),
        FontId::proportional(10.5),
        palette::TEXT_PRIMARY,
    );

    // 尺寸切换按钮（⤢ / ⤡）与最小化按钮（—）
    hdr_clip.rect_filled(size_btn_rect, Rounding::same(5.0), palette::BG_RAISED);
    hdr_clip.text(
        size_btn_rect.center(),
        Align2::CENTER_CENTER,
        if expanded { "⤡" } else { "⤢" },
        FontId::proportional(10.5),
        palette::TEXT_PRIMARY,
    );
    hdr_clip.rect_filled(close_btn_rect, Rounding::same(5.0), palette::BG_RAISED);
    hdr_clip.text(
        close_btn_rect.center(),
        Align2::CENTER_CENTER,
        "—",
        FontId::proportional(10.0),
        palette::TEXT_SECONDARY,
    );

    // 底部微距画布裁切渲染
    let body_rect = Rect::from_min_max(
        Pos2::new(pip_rect.left() + 1.0, header_rect.bottom()),
        Pos2::new(pip_rect.right() - 1.0, pip_rect.bottom() - 1.0),
    );
    if body_rect.width() > 16.0 && body_rect.height() > 16.0 {
        let body_clip = painter.with_clip_rect(body_rect);
        paint_target_plane(&body_clip, body_rect, content, true);
    }

    let border_col = if highlight_border {
        palette::accent()
    } else {
        palette::BORDER_STRONG
    };
    painter.rect_stroke(
        pip_rect,
        Rounding::same(10.0),
        Stroke::new(if highlight_border { 1.4 } else { 1.0 }, border_col),
    );
}

// ============================================================================
// 靶面微距视口（嵌入 2D 轨迹右下角悬浮小窗，保留完整 1R/2R/3R 与 Aimlabs 渐变）
// ============================================================================

fn paint_target_plane(
    painter: &egui::Painter,
    rect: Rect,
    content: ReplayFramePaint<'_>,
    compact: bool,
) {
    let ReplayFramePaint { seq, frame, trail_ms, vis_cfg, lang } = content;
    if !valid_viewport(rect) || !frame.t_ms.is_finite() || !trail_ms.is_finite() {
        return;
    }
    painter.rect_filled(rect, 0.0, Color32::from_rgb(13, 15, 19));
    let center = rect.center();

    let guide_target = seq.resolve_guide_target(frame);
    let active_uid = guide_target
        .map(|(u, _, _)| u)
        .filter(|&u| u != 0)
        .unwrap_or(frame.primary_uid);

    let Some(meta) = seq.target_meta(active_uid) else {
        painter.text(
            center,
            Align2::CENTER_CENTER,
            tr(lang, "当前帧没有主目标", "No primary target at this frame"),
            FontId::proportional(if compact { 10.5 } else { 13.0 }),
            palette::TEXT_MUTED,
        );
        return;
    };

    let (half_w, half_h) = collider_half_extent_cm(meta);
    let scale = (rect.width().min(rect.height()) * 0.84) / (6.0 * half_w.max(1.0));
    let r_px = half_w * scale;
    let h_px = half_h * scale;

    for k in 1..=3 {
        draw_dashed_circle(
            painter,
            center,
            r_px * k as f32,
            Stroke::new(1.0, palette::tint(Color32::from_rgb(45, 212, 191), 40)),
            28,
        );
    }
    paint_guide_dashes(
        painter,
        Pos2::new(rect.left(), center.y),
        Pos2::new(rect.right(), center.y),
        Stroke::new(1.0, palette::tint(Color32::from_rgb(56, 189, 248), 34)),
        6.0,
        6.0,
    );
    paint_guide_dashes(
        painter,
        Pos2::new(center.x, rect.top()),
        Pos2::new(center.x, rect.bottom()),
        Stroke::new(1.0, palette::tint(Color32::from_rgb(56, 189, 248), 34)),
        6.0,
        6.0,
    );

    match meta.collider_kind {
        replay_collider_kind::CAPSULE => {
            let body = Rect::from_center_size(center, Vec2::new(2.0 * r_px, 2.0 * h_px));
            painter.rect_filled(body, Rounding::same(r_px), TARGET_FILL);
            painter.rect_stroke(body, Rounding::same(r_px), Stroke::new(1.6, TARGET_STROKE));
        }
        replay_collider_kind::BOX => {
            let body = Rect::from_center_size(center, Vec2::new(2.0 * r_px, 2.0 * h_px));
            painter.rect_filled(body, Rounding::same(2.0), TARGET_FILL);
            painter.rect_stroke(body, Rounding::same(2.0), Stroke::new(1.6, TARGET_STROKE));
        }
        _ => {
            painter.circle_filled(center, r_px, TARGET_FILL);
            painter.circle_stroke(center, r_px, Stroke::new(1.6, TARGET_STROKE));
        }
    }

    // (du, dv) Aimlabs 连续渐变轨迹
    let start = (frame.t_ms - trail_ms).max(0.0);
    let mut prev: Option<(Pos2, InterpolatedFrame)> = None;
    for t in paint_steps(start, 4.0).take_while(|&t| t <= frame.t_ms + 0.01) {
        let Some(sample) = seq.sample_at(t) else {
            break;
        };
        let Some(target_pos) = sample.target_pos(active_uid) else {
            prev = None;
            continue;
        };
        let off = project_ray_to_target_plane(
            sample.cam_pos,
            target_pos,
            sample.pitch_deg,
            sample.yaw_deg,
        );
        let screen = off.map(|o| Pos2::new(center.x + o.x * scale, center.y - o.y * scale))
            .filter(|&p| drawable_point(p));
        if let (Some((a, prev_sample)), Some(b)) = (prev, screen) {
            let speed = angular_speed_deg_s(&prev_sample, &sample);
            let recency = ((t - start) / trail_ms.max(1.0)).clamp(0.0, 1.0);
            let base_col = match vis_cfg.trail_mode {
                TrailGradientMode::VelocityGradient => aimlabs_speed_gradient_color(speed),
                TrailGradientMode::TimeRainbow => aimlabs_time_gradient_color(recency),
            };
            painter.line_segment(
                [a, b],
                Stroke::new(
                    1.1 + 2.6 * recency * recency,
                    base_col.linear_multiply(0.20 + 0.80 * recency),
                ),
            );
        }
        prev = screen.map(|p| (p, sample));
    }

    // 当前准星位置 & 准心到靶心引导线
    if let Some(target_pos) = frame.target_pos(active_uid) {
        if let Some(off) = project_ray_to_target_plane(
            frame.cam_pos,
            target_pos,
            frame.pitch_deg,
            frame.yaw_deg,
        ) {
            let p = Pos2::new(center.x + off.x * scale, center.y - off.y * scale);
            if vis_cfg.show_next_kill_line && (p - center).length() > 4.0 {
                paint_guide_dashes(
                    painter,
                    p,
                    center,
                    Stroke::new(1.5, GUIDE_KILL_LOCK_COLOR.linear_multiply(0.85)),
                    6.0,
                    4.0,
                );
            }
            paint_crosshair(painter, p, 5.0, 2.0);
            let dist = dist3(target_pos, frame.cam_pos) / 100.0;
            let hud_text = if compact {
                format!("{:.1}m · {:+.1},{:+.1}cm", dist, off.x, off.y)
            } else {
                format!(
                    "{}  {:.2} m   du {:+.1} cm  dv {:+.1} cm",
                    collider_label(meta.collider_kind, lang),
                    dist,
                    off.x,
                    off.y
                )
            };
            painter.text(
                Pos2::new(
                    rect.left() + if compact { 8.0 } else { 12.0 },
                    rect.top() + if compact { 6.0 } else { 10.0 },
                ),
                Align2::LEFT_TOP,
                hud_text,
                FontId::proportional(if compact { 9.5 } else { 11.0 }),
                palette::TEXT_SECONDARY,
            );
        }
    }

    for e in seq.events.iter().filter(|e| {
        let t = e.t_offset_ms as f32;
        t <= frame.t_ms && t >= frame.t_ms - trail_ms.max(150.0)
    }).take(4096) {
        let t = e.t_offset_ms as f32;
        let p = Pos2::new(
            center.x + (e.plane_du_mm as f32 / 10.0) * scale,
            center.y - (e.plane_dv_mm as f32 / 10.0) * scale,
        );
        let age = (frame.t_ms - t) / trail_ms.max(1.0);
        paint_event_marker(
            painter,
            p,
            e.event_kind,
            (1.0 - age * 0.65).clamp(0.2, 1.0),
            if compact { 0.85 } else { 1.1 },
            lang,
        );
    }

    painter.text(
        Pos2::new(
            rect.right() - if compact { 7.0 } else { 12.0 },
            rect.bottom() - if compact { 6.0 } else { 18.0 },
        ),
        Align2::RIGHT_BOTTOM,
        if compact {
            "6R"
        } else {
            tr(lang, "视野 6R（每环 1R）", "FOV 6R (1R per ring)")
        },
        FontId::proportional(if compact { 9.0 } else { 10.0 }),
        palette::TEXT_MUTED,
    );
}
