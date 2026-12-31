use super::*;

/// 本帧所有回放视口共享的只读渲染输入。
#[derive(Clone, Copy)]
pub(super) struct ReplayFramePaint<'a> {
    pub(super) seq: &'a ReplaySequence,
    pub(super) frame: &'a InterpolatedFrame,
    pub(super) trail_ms: f32,
    pub(super) vis_cfg: FpvVisualConfig,
    pub(super) lang: UiLang,
}

/// FPV 投影与动画时间，独立于内容、工具栏状态和画布矩形。
#[derive(Clone, Copy)]
pub(super) struct FpvFramePaint<'a> {
    pub(super) content: ReplayFramePaint<'a>,
    pub(super) hfov: f32,
    pub(super) now_secs: f64,
}

pub(super) struct ReplayPaneHeader<'a> {
    pub(super) role_tag: &'a str,
    pub(super) report: Option<&'a AiCoachSessionReport>,
    pub(super) seq: &'a ReplaySequence,
    pub(super) playhead_ms: f32,
    pub(super) lang: UiLang,
}

struct TargetPaintStyle {
    is_primary: bool,
    is_next_kill: bool,
    target_override_rgb: Option<[u8; 3]>,
    now_secs: f64,
}

// ============================================================================
// 双局并排分屏页眉栏 & 3D 第一人称视口
// ============================================================================

/// 单行像素级省略：若整串宽度不超过 `max_w` 直接返回；否则按字符边界二分查找
/// 能容纳 `prefix + "…"` 的最长前缀（保底保留 1 个字符）。
pub(super) fn layout_single_line_ellipsized(
    painter: &egui::Painter,
    text: &str,
    font: FontId,
    color: Color32,
    max_w: f32,
) -> std::sync::Arc<egui::Galley> {
    if !max_w.is_finite() || max_w <= 0.0 || text.is_empty() {
        return painter.layout_no_wrap(String::new(), font, color);
    }
    let full = painter.layout_no_wrap(text.to_string(), font.clone(), color);
    if full.size().x <= max_w {
        return full;
    }
    let ellipsis = painter.layout_no_wrap("…".to_string(), font.clone(), color);
    if ellipsis.size().x > max_w {
        return painter.layout_no_wrap(String::new(), font, color);
    }
    if text.chars().count() <= 1 {
        return ellipsis;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let mut candidate: String = chars[..mid].iter().collect();
        candidate.push('…');
        let g = painter.layout_no_wrap(candidate, font.clone(), color);
        if g.size().x <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push('…');
    painter.layout_no_wrap(out, font, color)
}

pub(super) fn paint_replay_pane_header(
    painter: &egui::Painter,
    rect: Rect,
    accent: Color32,
    header: ReplayPaneHeader<'_>,
) {
    if !valid_viewport(rect) {
        return;
    }
    let ReplayPaneHeader { role_tag, report, seq, playhead_ms, lang } = header;
    painter.rect_filled(rect, 0.0, palette::BG_PANEL);
    painter.line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0, palette::BORDER),
    );
    painter.rect_filled(
        Rect::from_min_max(rect.left_top(), Pos2::new(rect.left() + 3.0, rect.bottom())),
        0.0,
        accent,
    );

    let left_text = if let Some(rep) = report {
        let ts = format_timestamp_short(&rep.session_meta.timestamp_utc);
        let ts_part = if ts.is_empty() {
            String::new()
        } else {
            format!(" · {ts}")
        };
        format!(
            "{role_tag}  ·  Score {:.1} · Acc {:.1}%{ts_part}",
            rep.session_meta.integrity_check.official_score,
            rep.overall_summary.accuracy_pct
        )
    } else {
        role_tag.to_string()
    };

    let seq_dur = seq.duration_ms as f32;
    let clamped_t = playhead_ms.clamp(0.0, seq_dur);
    let ended = playhead_ms > seq_dur + 1.0;
    let right_text = if ended {
        format!(
            "{} / {}  ({})",
            format_cs2_time_ms(clamped_t),
            format_cs2_time_ms(seq_dur),
            tr(lang, "已结束", "Ended")
        )
    } else {
        format!(
            "{} / {}",
            format_cs2_time_ms(clamped_t),
            format_cs2_time_ms(seq_dur)
        )
    };
    let right_color = if ended {
        palette::AMBER
    } else {
        palette::TEXT_SECONDARY
    };
    let right_galley =
        painter.layout_no_wrap(right_text, FontId::monospace(10.5), right_color);
    let clock_w = right_galley.size().x;
    let avail_w = (rect.width() - clock_w - 28.0).max(0.0);
    let left_galley = layout_single_line_ellipsized(
        painter,
        &left_text,
        FontId::proportional(11.0),
        accent,
        avail_w,
    );

    if !left_galley.is_empty() {
        painter.galley(
            Pos2::new(rect.left() + 10.0, rect.center().y - left_galley.size().y * 0.5),
            left_galley,
            accent,
        );
    }
    painter.galley(
        Pos2::new(
            rect.right() - 10.0 - right_galley.size().x,
            rect.center().y - right_galley.size().y * 0.5,
        ),
        right_galley,
        right_color,
    );
}

// ============================================================================
// 3D 第一人称视口（含 KovaaK's 场景靶室、Aimlabs 渐变轨迹与下一击杀目标连线）
// ============================================================================

/// 防止超宽扁平窗口把 3D FPV 垂直视场压扁：当画布宽高比超过 2.10 时，
/// 在画布中央按 16:9 居中裁出有效 3D 视口，保证垂直 FOV 与目标比例正常。
pub(super) fn fit_fpv_viewport_aspect(canvas: Rect) -> Rect {
    if !valid_viewport(canvas) {
        return Rect::ZERO;
    }
    let w = canvas.width().max(1.0);
    let h = canvas.height().max(1.0);
    let max_aspect = 2.10_f32;
    if w / h > max_aspect {
        let target_w = (h * (16.0 / 9.0)).min(w);
        Rect::from_center_size(canvas.center(), Vec2::new(target_w, h))
    } else {
        canvas
    }
}

/// 判断指针/按下起点是否落在有效 3D 视口内（双栏时避开标题与中间分隔线，超宽时避开左右留边）。
pub(super) fn fpv_view_contains(
    p: Pos2,
    dual_active: bool,
    single_view: Rect,
    left_view: Rect,
    right_view: Rect,
) -> bool {
    let contains = |rect: Rect| valid_viewport(rect) && rect.contains(p);
    if dual_active {
        contains(fit_fpv_viewport_aspect(left_view)) || contains(fit_fpv_viewport_aspect(right_view))
    } else {
        contains(single_view)
    }
}

/// 自由环顾角标文案：窄栏使用短文案，避免文字撑出胶囊或压住顶行 HUD。
pub(super) fn free_look_badge_text(lang: UiLang, compact: bool) -> &'static str {
    if compact {
        tr(lang, "👁 自由环顾", "👁 Free Look")
    } else {
        tr(
            lang,
            "👁 自由环顾 · 拖拽旋转 · 双击/播放回正",
            "👁 Free Look · Drag to orbit · Double-click/Play to reset",
        )
    }
}

/// 绘制底部居中的自由环顾角标（自动换行并夹在视口内），返回实际胶囊矩形。
pub(super) fn paint_free_look_badge(painter: &egui::Painter, rect: Rect, lang: UiLang) -> Rect {
    if !valid_viewport(rect) {
        return Rect::ZERO;
    }
    let compact = rect.width() < 420.0;
    let text = free_look_badge_text(lang, compact);
    let font = FontId::proportional(10.5);
    let max_text_w = (rect.width() - 36.0).max(60.0);
    let galley = painter.layout(text.to_string(), font, palette::TEXT_PRIMARY, max_text_w);
    let pill_w = (galley.size().x + 18.0).min((rect.width() - 12.0).max(60.0));
    let pill_h = (galley.size().y + 8.0).max(22.0);
    let center = Pos2::new(rect.center().x, rect.bottom() - 30.0 - pill_h * 0.5);
    let mut pill = Rect::from_center_size(center, Vec2::new(pill_w, pill_h));
    let min_x = rect.left() + 6.0;
    let max_x = rect.right() - 6.0;
    if pill.left() < min_x {
        pill = pill.translate(Vec2::new(min_x - pill.left(), 0.0));
    }
    if pill.right() > max_x {
        pill = pill.translate(Vec2::new(max_x - pill.right(), 0.0));
    }
    if pill.top() < rect.top() + 6.0 {
        pill = pill.translate(Vec2::new(0.0, rect.top() + 6.0 - pill.top()));
    }
    painter.rect_filled(
        pill,
        Rounding::same(11.0),
        palette::tint(Color32::from_rgb(15, 23, 42), 210),
    );
    painter.rect_stroke(
        pill,
        Rounding::same(11.0),
        Stroke::new(1.0, palette::tint(palette::accent(), 165)),
    );
    let clip = painter.with_clip_rect(pill.shrink(4.0));
    clip.galley(
        pill.center() - galley.size() * 0.5,
        galley,
        palette::TEXT_PRIMARY,
    );
    pill
}

/// 绘制单个已安全裁剪的 3D FPV 视口（含超宽扁平保护与柔和边框）
pub(super) fn paint_fpv_fitted(
    painter: &egui::Painter,
    outer_rect: Rect,
    canvas_bg: Color32,
    view: FpvFramePaint<'_>,
) {
    let fpv_rect = fit_fpv_viewport_aspect(outer_rect);
    if !valid_viewport(fpv_rect) {
        return;
    }
    if fpv_rect.width() + 1.0 < outer_rect.width() {
        painter.rect_filled(outer_rect, Rounding::ZERO, palette::BG_ROOT);
        painter.rect_filled(fpv_rect, Rounding::ZERO, canvas_bg);
        let clip = painter.with_clip_rect(fpv_rect);
        paint_fpv(&clip, fpv_rect, view);
        painter.rect_stroke(fpv_rect, Rounding::ZERO, Stroke::new(1.0, palette::BORDER));
    } else {
        let clip = painter.with_clip_rect(outer_rect);
        paint_fpv(&clip, outer_rect, view);
    }
}

/// 计算当前帧仍应绘制的近期事件标记下标：
/// 仅剔除本栏本帧**实际绘制进视口**的热点事件；未入预算或被相机背向/裁剪剔除的热点仍保留近期标记。
pub(super) fn recent_event_marker_indices(
    seq: &ReplaySequence,
    drawn_hotspots: &std::collections::HashSet<usize>,
    t_now: f32,
    trail_ms: f32,
) -> Vec<usize> {
    if !t_now.is_finite() || !trail_ms.is_finite() {
        return Vec::new();
    }
    let window_ms = trail_ms.max(180.0);
    seq.events
        .iter()
        .enumerate()
        .filter_map(|(event_idx, e)| {
            if drawn_hotspots.contains(&event_idx) {
                return None;
            }
            let t = e.t_offset_ms as f32;
            (t <= t_now && t >= t_now - window_ms).then_some(event_idx)
        })
        .take(4096)
        .collect()
}

pub(super) fn paint_fpv(
    painter: &egui::Painter,
    rect: Rect,
    view: FpvFramePaint<'_>,
) {
    let FpvFramePaint {
        content: ReplayFramePaint { seq, frame, trail_ms, vis_cfg, lang }, hfov, now_secs,
    } = view;
    if !valid_viewport(rect) || !hfov.is_finite() || !frame.t_ms.is_finite() || !trail_ms.is_finite() {
        return;
    }
    let view_cam = if vis_cfg.fpv_look_yaw_off.abs() > 1e-3
        || vis_cfg.fpv_look_pitch_off.abs() > 1e-3
    {
        FpvViewCamera::from_frame_with_offset(
            frame,
            vis_cfg.fpv_look_yaw_off,
            vis_cfg.fpv_look_pitch_off,
        )
    } else {
        FpvViewCamera::from_frame(frame)
    };

    // 1. 填充天空/深景底色
    let sky_col = Color32::from_rgb(vis_cfg.sky_rgb[0], vis_cfg.sky_rgb[1], vis_cfg.sky_rgb[2]);
    painter.rect_filled(rect, 0.0, sky_col);

    // 2. 绘制 KovaaK's 3D 靶室背景（地面、天花板、四壁与 100cm 标准瓷砖网格）
    if vis_cfg.show_room_scene {
        if let Some(bounds) = seq.room_bounds {
            paint_kovaaks_3d_room(painter, rect, view_cam, hfov, &bounds, vis_cfg);
        }
    } else {
        // 极简天球经纬线模式
        paint_celestial_grid(painter, rect, view_cam, hfov);
    }

    // 2.5 全对局 3D 射击热点叠加（在房间之后、靶标之前绘制，保证靶体轮廓始终清晰）
    let drawn_hotspots = paint_spatial_heatmap_3d(
        painter,
        rect,
        &seq.spatial_overlay,
        view_cam,
        hfov,
        vis_cfg.spatial_overlay_mode,
    );

    // 3. 距离主目标的空间深度（用于把角度事件与准心轨迹锚定在目标同一深度平面）
    let guide_target = seq.resolve_guide_target(frame);
    let anchor_dist = guide_target
        .map(|(_, pos, _)| dist3(pos, frame.cam_pos))
        .or_else(|| {
            frame
                .target_pos(frame.primary_uid)
                .map(|p| dist3(p, frame.cam_pos))
        })
        .filter(|d| *d > 50.0)
        .unwrap_or(500.0)
        .clamp(120.0, 4000.0);

    // 4. 目标体绘制（先画目标体，再画引导线与准心轨迹，避免靶体遮盖准心与轨迹）
    for &(uid, pos) in frame.targets.iter().take(1024) {
        let Some(meta) = seq.target_meta(uid) else {
            continue;
        };
        let is_primary = uid == frame.primary_uid;
        let is_next_kill = guide_target
            .map(|(g_uid, _, is_k)| g_uid == uid && is_k)
            .unwrap_or(false);
        paint_target_body(
            painter,
            rect,
            meta,
            pos,
            view_cam,
            hfov,
            TargetPaintStyle {
                is_primary,
                is_next_kill,
                target_override_rgb: vis_cfg.target_override_rgb,
                now_secs,
            },
        );
    }

    if !view_cam.is_free_look {
        // 5. 「准心 → 下一个被击杀目标」引导连线（用户可自主开启/关闭）
        if vis_cfg.show_next_kill_line {
            if let Some((target_uid, target_pos, is_next_kill)) = guide_target {
                paint_next_kill_guide_line_3d(
                    painter,
                    rect,
                    view,
                    (target_uid, target_pos, is_next_kill),
                );
            }
        }

        // 6. Aimlabs 风格连续 RGB 渐变准心轨迹
        paint_trail_3d(
            painter,
            rect,
            view,
            anchor_dist,
        );

        // 7. 射击 / 击杀事件标记：只抑制本栏本帧实际绘制出的热点事件
        {
            let t_now = frame.t_ms;
            for event_idx in recent_event_marker_indices(seq, &drawn_hotspots, t_now, trail_ms) {
                let e = &seq.events[event_idx];
                let t = e.t_offset_ms as f32;
                let dir = direction_from_pitch_yaw(
                    e.pitch_centi_deg as f32 * 0.01,
                    e.yaw_centi_deg as f32 * 0.01,
                );
                let world = [
                    frame.cam_pos[0] + dir[0] * anchor_dist,
                    frame.cam_pos[1] + dir[1] * anchor_dist,
                    frame.cam_pos[2] + dir[2] * anchor_dist,
                ];
                let Some((p, _, _)) = project_world_to_screen(
                    world,
                    frame.cam_pos,
                    frame.pitch_deg,
                    frame.yaw_deg,
                    hfov,
                    rect,
                ) else {
                    continue;
                };
                let age = (t_now - t) / trail_ms.max(1.0);
                let alpha = (1.0 - age * 0.65).clamp(0.2, 1.0);
                paint_event_marker(painter, p, e.event_kind, alpha, 1.0, lang);
            }
        }

        // 8. 准星
        paint_crosshair(painter, rect.center(), 6.0, 2.0);
    } else {
        // 自由环顾角标：底部居中独立行，窄栏自动切短文案，避免遮挡顶行 HUD/场景名或越出胶囊
        paint_free_look_badge(painter, rect, lang);
    }

    // 9. HUD 读数与 Aimlabs 渐变色标图例
    paint_fpv_hud_and_legend(painter, rect, view);
}

/// 渲染与 KovaaK's 靶场一致的 3D 房间（地板、天花板、四壁面片及 100–200cm 瓷砖网格线）。
pub(super) fn paint_kovaaks_3d_room(
    painter: &egui::Painter,
    rect: Rect,
    view_cam: FpvViewCamera,
    hfov: f32,
    b: &RoomBoundsCm,
    vis: FpvVisualConfig,
) {
    if !valid_viewport(rect) || !hfov.is_finite()
        || ![b.min_x, b.max_x, b.min_y, b.max_y, b.min_z, b.max_z, b.tile_step_cm]
            .into_iter().all(f32::is_finite)
        || b.min_x >= b.max_x || b.min_y >= b.max_y || b.min_z >= b.max_z
    {
        return;
    }
    let wall_base = Color32::from_rgb(vis.wall_rgb[0], vis.wall_rgb[1], vis.wall_rgb[2]);
    let floor_base = Color32::from_rgb(vis.floor_rgb[0], vis.floor_rgb[1], vis.floor_rgb[2]);
    let ceil_base = lerp_color_rgb(
        Color32::from_rgb(vis.sky_rgb[0], vis.sky_rgb[1], vis.sky_rgb[2]),
        wall_base,
        0.35,
    );

    // 轻微明暗区分前后与左右墙，增强 3D 空间立体感（模仿 KovaaK's 顶光漫反射）
    let wall_front_back = wall_base;
    let wall_left_right = scale_rgb_brightness(wall_base, 0.86);

    let faces: [([[f32; 3]; 4], Color32); 6] = [
        // 地板 (z = min_z)
        (
            [
                [b.min_x, b.min_y, b.min_z],
                [b.max_x, b.min_y, b.min_z],
                [b.max_x, b.max_y, b.min_z],
                [b.min_x, b.max_y, b.min_z],
            ],
            floor_base,
        ),
        // 天花板 (z = max_z)
        (
            [
                [b.min_x, b.min_y, b.max_z],
                [b.max_x, b.min_y, b.max_z],
                [b.max_x, b.max_y, b.max_z],
                [b.min_x, b.max_y, b.max_z],
            ],
            ceil_base,
        ),
        // 前主靶墙 (x = max_x)
        (
            [
                [b.max_x, b.min_y, b.min_z],
                [b.max_x, b.max_y, b.min_z],
                [b.max_x, b.max_y, b.max_z],
                [b.max_x, b.min_y, b.max_z],
            ],
            wall_front_back,
        ),
        // 后墙 (x = min_x)
        (
            [
                [b.min_x, b.min_y, b.min_z],
                [b.min_x, b.max_y, b.min_z],
                [b.min_x, b.max_y, b.max_z],
                [b.min_x, b.min_y, b.max_z],
            ],
            wall_front_back,
        ),
        // 左墙 (y = min_y)
        (
            [
                [b.min_x, b.min_y, b.min_z],
                [b.max_x, b.min_y, b.min_z],
                [b.max_x, b.min_y, b.max_z],
                [b.min_x, b.min_y, b.max_z],
            ],
            wall_left_right,
        ),
        // 右墙 (y = max_y)
        (
            [
                [b.min_x, b.max_y, b.min_z],
                [b.max_x, b.max_y, b.min_z],
                [b.max_x, b.max_y, b.max_z],
                [b.min_x, b.max_y, b.max_z],
            ],
            wall_left_right,
        ),
    ];

    for (quad, color) in faces {
        let poly = project_world_polygon_clipped(
            &quad,
            view_cam.pos,
            view_cam.pitch_deg,
            view_cam.yaw_deg,
            hfov,
            rect,
        );
        if poly.len() >= 3 {
            painter.add(egui::Shape::convex_polygon(poly, color, Stroke::NONE));
        }
    }

    // 绘制 KovaaK's 标志性的墙壁与地板瓷砖网格线
    let draw_seg = |a: [f32; 3], b_pt: [f32; 3], stroke: Stroke| {
        if let Some([pa, pb]) = project_world_segment_clipped(
            a,
            b_pt,
            view_cam.pos,
            view_cam.pitch_deg,
            view_cam.yaw_deg,
            hfov,
            rect,
        ) {
            painter.line_segment([pa, pb], stroke);
        }
    };

    let wall_grid_col = palette::tint(
        Color32::from_rgb(
            vis.wall_rgb[0].saturating_add(28),
            vis.wall_rgb[1].saturating_add(32),
            vis.wall_rgb[2].saturating_add(40),
        ),
        115,
    );
    let floor_grid_col = palette::tint(
        Color32::from_rgb(
            vis.floor_rgb[0].saturating_add(26),
            vis.floor_rgb[1].saturating_add(30),
            vis.floor_rgb[2].saturating_add(38),
        ),
        125,
    );
    let corner_seam_stroke = Stroke::new(
        1.5,
        palette::tint(
            Color32::from_rgb(
                vis.wall_rgb[0].saturating_div(2),
                vis.wall_rgb[1].saturating_div(2),
                vis.wall_rgb[2].saturating_div(2),
            ),
            210,
        ),
    );
    let wall_grid_stroke = Stroke::new(0.9, wall_grid_col);
    let floor_grid_stroke = Stroke::new(0.9, floor_grid_col);

    let step = b.tile_step_cm.max(100.0);

    // 地板 (z = min_z) 网格线
    for x in paint_steps(b.min_x, step).take_while(|&v| v <= b.max_x + 0.5) {
        draw_seg([x, b.min_y, b.min_z], [x, b.max_y, b.min_z], floor_grid_stroke);
        // 左右墙竖向砖缝 (y = min_y / max_y)
        draw_seg([x, b.min_y, b.min_z], [x, b.min_y, b.max_z], wall_grid_stroke);
        draw_seg([x, b.max_y, b.min_z], [x, b.max_y, b.max_z], wall_grid_stroke);
    }

    for y in paint_steps(b.min_y, step).take_while(|&v| v <= b.max_y + 0.5) {
        draw_seg([b.min_x, y, b.min_z], [b.max_x, y, b.min_z], floor_grid_stroke);
        // 前后靶墙竖向砖缝 (x = min_x / max_x)
        draw_seg([b.max_x, y, b.min_z], [b.max_x, y, b.max_z], wall_grid_stroke);
        draw_seg([b.min_x, y, b.min_z], [b.min_x, y, b.max_z], wall_grid_stroke);
    }

    // 四面墙的水平砖缝 (z 方向分层)
    for z in paint_steps(b.min_z + step, step).take_while(|&v| v < b.max_z - 0.5) {
        draw_seg([b.max_x, b.min_y, z], [b.max_x, b.max_y, z], wall_grid_stroke);
        draw_seg([b.min_x, b.min_y, z], [b.min_x, b.max_y, z], wall_grid_stroke);
        draw_seg([b.min_x, b.min_y, z], [b.max_x, b.min_y, z], wall_grid_stroke);
        draw_seg([b.min_x, b.max_y, z], [b.max_x, b.max_y, z], wall_grid_stroke);
    }

    // 房间 12 条结构折角线（强化墙地交界透视感）
    for &z_edge in &[b.min_z, b.max_z] {
        draw_seg([b.min_x, b.min_y, z_edge], [b.max_x, b.min_y, z_edge], corner_seam_stroke);
        draw_seg([b.max_x, b.min_y, z_edge], [b.max_x, b.max_y, z_edge], corner_seam_stroke);
        draw_seg([b.max_x, b.max_y, z_edge], [b.min_x, b.max_y, z_edge], corner_seam_stroke);
        draw_seg([b.min_x, b.max_y, z_edge], [b.min_x, b.min_y, z_edge], corner_seam_stroke);
    }
    for &(cx, cy) in &[
        (b.min_x, b.min_y),
        (b.max_x, b.min_y),
        (b.max_x, b.max_y),
        (b.min_x, b.max_y),
    ] {
        draw_seg([cx, cy, b.min_z], [cx, cy, b.max_z], corner_seam_stroke);
    }
}

/// 极简天球经纬线（当用户关闭 3D 场景房间时作为方向参照）
pub(super) fn paint_celestial_grid(
    painter: &egui::Painter,
    rect: Rect,
    view_cam: FpvViewCamera,
    hfov: f32,
) {
    let project_dir = |pitch: f32, yaw: f32| -> Option<Pos2> {
        project_direction_to_screen(
            direction_from_pitch_yaw(pitch, yaw),
            view_cam.pitch_deg,
            view_cam.yaw_deg,
            hfov,
            rect,
        )
        .map(|(p, _)| p)
    };

    for pitch in (-60..=60).step_by(15) {
        let stroke = if pitch == 0 {
            Stroke::new(1.3, palette::tint(Color32::from_rgb(40, 78, 78), 150))
        } else {
            Stroke::new(1.0, palette::tint(Color32::from_rgb(30, 58, 78), 96))
        };
        let mut prev: Option<Pos2> = None;
        for yaw in (-180..=180).step_by(10) {
            let p = project_dir(pitch as f32, yaw as f32);
            if let (Some(a), Some(b)) = (prev, p) {
                painter.line_segment([a, b], stroke);
            }
            prev = p;
        }
    }

    for yaw in (-180..=180).step_by(15) {
        let stroke = Stroke::new(1.0, palette::tint(Color32::from_rgb(30, 58, 78), 92));
        let mut prev: Option<Pos2> = None;
        for pitch in (-70..=70).step_by(5) {
            let p = project_dir(pitch as f32, yaw as f32);
            if let (Some(a), Some(b)) = (prev, p) {
                painter.line_segment([a, b], stroke);
            }
            prev = p;
        }
    }
}

/// 3D 视口中绘制「准心 → 下一个被击杀目标」的引导线、方向箭头与角度偏差读数。
fn paint_next_kill_guide_line_3d(
    painter: &egui::Painter,
    rect: Rect,
    view: FpvFramePaint<'_>,
    (target_uid, target_pos, is_next_kill): (u16, [f32; 3], bool),
) {
    let FpvFramePaint { content: ReplayFramePaint { seq, frame, lang, .. }, hfov, .. } = view;
    let crosshair = rect.center();
    let ang_deg = sightline_angle_to_target_deg(
        frame.cam_pos,
        frame.pitch_deg,
        frame.yaw_deg,
        target_pos,
    );
    let line_col = if is_next_kill {
        GUIDE_KILL_LOCK_COLOR
    } else {
        GUIDE_LINE_COLOR
    };

    if let Some((target_screen, depth, focal)) = project_world_to_screen(
        target_pos,
        frame.cam_pos,
        frame.pitch_deg,
        frame.yaw_deg,
        hfov,
        rect,
    ) {
        let delta = target_screen - crosshair;
        let dist_px = delta.length();
        if dist_px > 6.0 {
            paint_guide_dashes(
                painter,
                crosshair,
                target_screen,
                Stroke::new(1.6, line_col.linear_multiply(0.88)),
                7.0,
                4.5,
            );
            // 目标中心锁定小菱形
            painter.circle_filled(target_screen, 3.0, line_col);
        }

        // 若为即将击杀的目标，在目标外围绘制 Aimlabs 风格的金色准星锁定四角括号
        if is_next_kill {
            let r_cm = seq
                .target_meta(target_uid)
                .map(|m| m.radius_cm.max(m.half_height_cm))
                .filter(|r| r.is_finite())
                .unwrap_or(45.0);
            let r_px = ((r_cm / depth) * focal).clamp(8.0, 120.0) + 5.0;
            paint_target_lock_brackets(painter, target_screen, r_px, line_col);
        }

        // 在引导线中点偏上标注剩余角度距离 Δθ
        if dist_px > 42.0 {
            let mid = Pos2::new(
                crosshair.x + delta.x * 0.52,
                crosshair.y + delta.y * 0.52 - 9.0,
            );
            let tag = if is_next_kill {
                format!("{} {:.1}°", tr(lang, "下一击杀", "Next Kill"), ang_deg)
            } else {
                format!("Δ {:.1}°", ang_deg)
            };
            let bg = painter.add(egui::Shape::Noop);
            let bounds = painter.text(
                mid,
                Align2::CENTER_BOTTOM,
                tag,
                FontId::proportional(9.5),
                line_col,
            );
            painter.set(bg, label_backdrop(bounds, 1.0));
        }
    } else {
        // 目标在视野背面或 >90° 侧方：利用近平面裁剪从准心前方锚点向目标真实 3D 坐标投射方向指示线
        let aim_dir = direction_from_pitch_yaw(frame.pitch_deg, frame.yaw_deg);
        let front_anchor = [
            frame.cam_pos[0] + aim_dir[0] * 200.0,
            frame.cam_pos[1] + aim_dir[1] * 200.0,
            frame.cam_pos[2] + aim_dir[2] * 200.0,
        ];
        if let Some([_, edge_pt]) = project_world_segment_clipped(
            front_anchor,
            target_pos,
            frame.cam_pos,
            frame.pitch_deg,
            frame.yaw_deg,
            hfov,
            rect,
        ) {
            paint_guide_dashes(
                painter,
                crosshair,
                edge_pt,
                Stroke::new(1.5, line_col.linear_multiply(0.75)),
                6.0,
                5.0,
            );
        }
    }
}

/// 在目标四周绘制四角锁定框（标识「下一击杀目标」）
pub(super) fn paint_target_lock_brackets(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32) {
    if !drawable_point(center) || !(0.1..=65_536.0).contains(&radius) {
        return;
    }
    let arm = (radius * 0.38).clamp(4.0, 14.0);
    let stroke = Stroke::new(1.5, color);
    for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
        let corner = Pos2::new(center.x + sx * radius, center.y + sy * radius);
        painter.line_segment(
            [corner, Pos2::new(corner.x - sx * arm, corner.y)],
            stroke,
        );
        painter.line_segment(
            [corner, Pos2::new(corner.x, corner.y - sy * arm)],
            stroke,
        );
    }
}

/// 3D 尾迹：在尾迹窗口内按 4 ms 高密重采样，渲染 Aimlabs 风格连续 RGB 渐变轨迹。
fn paint_trail_3d(
    painter: &egui::Painter,
    rect: Rect,
    view: FpvFramePaint<'_>,
    anchor_dist: f32,
) {
    let FpvFramePaint { content: ReplayFramePaint { seq, frame, trail_ms, vis_cfg, .. }, hfov, .. } = view;
    let trail_mode = vis_cfg.trail_mode;
    let start = (frame.t_ms - trail_ms).max(0.0);
    let step = 4.0_f32; // 250Hz 加密插值步长，使高速甩枪弧线与颜色过渡丝滑连续
    let mut prev: Option<(Pos2, InterpolatedFrame)> = None;
    for t in paint_steps(start, step).take_while(|&t| t <= frame.t_ms + 0.01) {
        let Some(sample) = seq.sample_at(t) else {
            break;
        };
        let dir = direction_from_pitch_yaw(sample.pitch_deg, sample.yaw_deg);
        let world = [
            sample.cam_pos[0] + dir[0] * anchor_dist,
            sample.cam_pos[1] + dir[1] * anchor_dist,
            sample.cam_pos[2] + dir[2] * anchor_dist,
        ];
        let screen = project_world_to_screen(
            world,
            frame.cam_pos,
            frame.pitch_deg,
            frame.yaw_deg,
            hfov,
            rect,
        )
        .map(|(p, _, _)| p);

        if let (Some((a, prev_sample)), Some(b)) = (prev, screen) {
            let speed = angular_speed_deg_s(&prev_sample, &sample);
            let recency = ((t - start) / trail_ms.max(1.0)).clamp(0.0, 1.0);
            let width = 1.1 + 2.8 * recency * recency;
            let base_col = match trail_mode {
                TrailGradientMode::VelocityGradient => aimlabs_speed_gradient_color(speed),
                TrailGradientMode::TimeRainbow => aimlabs_time_gradient_color(recency),
            };
            let alpha_fade = 0.18 + 0.82 * recency.powf(0.85);
            // 外层微光晕 + 内层高亮芯线，复刻 Aimlabs 3D 轨迹质感
            painter.line_segment(
                [a, b],
                Stroke::new(width + 1.6, base_col.linear_multiply(alpha_fade * 0.25)),
            );
            painter.line_segment([a, b], Stroke::new(width, base_col.linear_multiply(alpha_fade)));
        }
        prev = screen.map(|p| (p, sample));
    }
}

/// 绘制单个目标体（球 / 胶囊 / 盒），盒体棱线支持近平面裁剪，杜绝近距闪烁消失。
fn paint_target_body(
    painter: &egui::Painter,
    rect: Rect,
    meta: &ReplayTargetMeta,
    pos: [f32; 3],
    view_cam: FpvViewCamera,
    hfov: f32,
    style: TargetPaintStyle,
) {
    let TargetPaintStyle { is_primary, is_next_kill, target_override_rgb, now_secs } = style;
    let phase = (now_secs as f32) * 3.0;
    let pulse = if phase.is_finite() { 3.0 + 2.0 * phase.sin() } else { 3.0 };
    let project = |p: [f32; 3]| {
        project_world_to_screen(p, view_cam.pos, view_cam.pitch_deg, view_cam.yaw_deg, hfov, rect)
    };
    let (half_w, half_h) = collider_half_extent_cm(meta);

    let (fill_col, stroke_col) = if let Some([r, g, b]) = target_override_rgb {
        let luma = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
        let stroke = if luma >= 180.0 {
            Color32::from_rgb(
                r.saturating_sub(50),
                g.saturating_sub(50),
                b.saturating_sub(50),
            )
        } else {
            Color32::from_rgb(
                r.saturating_add(55),
                g.saturating_add(55),
                b.saturating_add(55),
            )
        };
        (palette::tint(Color32::from_rgb(r, g, b), 215), stroke)
    } else {
        (TARGET_FILL, TARGET_STROKE)
    };

    match meta.collider_kind {
        replay_collider_kind::CAPSULE => {
            let cap_off = (half_h - half_w).max(0.0);
            let top = [pos[0], pos[1], pos[2] + cap_off];
            let bottom = [pos[0], pos[1], pos[2] - cap_off];
            let (Some((p_top, d_top, focal)), Some((p_bot, d_bot, _))) =
                (project(top), project(bottom))
            else {
                return;
            };
            let r_top = (half_w / d_top) * focal;
            let r_bot = (half_w / d_bot) * focal;
            if !(0.5..=1.0e9).contains(&r_top) || !(0.5..=1.0e9).contains(&r_bot) {
                return;
            }
            let body = Rect::from_min_max(
                Pos2::new(p_top.x - r_top.min(r_bot), p_top.y),
                Pos2::new(p_top.x + r_top.min(r_bot), p_bot.y),
            );
            if body.height() > 1.0 {
                let rounding =
                    Rounding::same(r_top.min(r_bot).min(body.height() * 0.5).max(1.0));
                painter.rect_filled(body, rounding, fill_col);
                painter.circle_filled(p_top, r_top, fill_col);
                painter.circle_filled(p_bot, r_bot, fill_col);
                painter.circle_stroke(p_top, r_top, Stroke::new(1.2, stroke_col));
                painter.circle_stroke(p_bot, r_bot, Stroke::new(1.2, stroke_col));
            }
            if is_primary || is_next_kill {
                if let Some(p) = project(pos) {
                    let ring_col = if is_next_kill {
                        GUIDE_KILL_LOCK_COLOR
                    } else {
                        palette::ORANGE
                    };
                    painter.circle_stroke(
                        p.0,
                        (half_w.max(half_h) / p.1) * p.2 + pulse,
                        Stroke::new(1.2, ring_col),
                    );
                }
            }
        }
        replay_collider_kind::BOX => {
            // P1 修复：盒体 8 个世界顶点使用近平面裁剪线段 + 有效前方顶点凸包，不在单角点过近时整块丢弃
            let mut world_corners = [[0.0_f32; 3]; 8];
            let mut visible_pts: Vec<Pos2> = Vec::with_capacity(8);
            for (i, sx) in [-half_w, half_w].iter().enumerate() {
                for (j, sy) in [-half_w, half_w].iter().enumerate() {
                    for (k, sz) in [-half_h, half_h].iter().enumerate() {
                        let idx = i | (j << 1) | (k << 2);
                        let wp = [pos[0] + sx, pos[1] + sy, pos[2] + sz];
                        world_corners[idx] = wp;
                        if let Some((p, _, _)) = project(wp) {
                            visible_pts.push(p);
                        }
                    }
                }
            }
            if visible_pts.is_empty() {
                return;
            }
            if visible_pts.len() >= 3 {
                let hull = convex_hull(visible_pts.clone());
                if hull.len() >= 3 {
                    painter.add(egui::Shape::convex_polygon(
                        hull,
                        fill_col,
                        Stroke::new(1.0, stroke_col.linear_multiply(0.7)),
                    ));
                }
            }
            for (a, b) in [
                (0, 1),
                (0, 2),
                (0, 4),
                (1, 3),
                (1, 5),
                (2, 3),
                (2, 6),
                (3, 7),
                (4, 5),
                (4, 6),
                (5, 7),
                (6, 7),
            ] {
                if let Some([pa, pb]) = project_world_segment_clipped(
                    world_corners[a],
                    world_corners[b],
                    view_cam.pos,
                    view_cam.pitch_deg,
                    view_cam.yaw_deg,
                    hfov,
                    rect,
                ) {
                    painter.line_segment(
                        [pa, pb],
                        Stroke::new(1.0, stroke_col.linear_multiply(0.85)),
                    );
                }
            }
            if is_primary || is_next_kill {
                let n = visible_pts.len() as f32;
                let center = Pos2::new(
                    visible_pts.iter().map(|p| p.x).sum::<f32>() / n,
                    visible_pts.iter().map(|p| p.y).sum::<f32>() / n,
                );
                let radius = visible_pts
                    .iter()
                    .map(|p| (*p - center).length())
                    .fold(0.0_f32, f32::max);
                let ring_col = if is_next_kill {
                    GUIDE_KILL_LOCK_COLOR
                } else {
                    palette::ORANGE
                };
                painter.circle_stroke(center, radius + pulse, Stroke::new(1.2, ring_col));
            }
        }
        _ => {
            let Some((c, depth, focal)) = project(pos) else {
                return;
            };
            let r_px = (half_w / depth) * focal;
            if !(0.6..=1.0e9).contains(&r_px) {
                return;
            }
            painter.circle_filled(c, r_px, fill_col);
            painter.circle_stroke(c, r_px, Stroke::new(1.2, stroke_col));
            painter.circle_filled(
                Pos2::new(c.x - r_px * 0.34, c.y - r_px * 0.36),
                (r_px * 0.34).max(0.8),
                palette::tint(Color32::WHITE, 36),
            );
            if is_primary || is_next_kill {
                let ring_col = if is_next_kill {
                    GUIDE_KILL_LOCK_COLOR
                } else {
                    palette::ORANGE
                };
                painter.circle_stroke(c, r_px + pulse, Stroke::new(1.2, ring_col));
            }
        }
    }
}

/// `.sce` 场景几何的显式降级提示文案（QA-BUG-003 返工）。
///
/// 生产链路（`src/gui/app.rs` → `ReplaySequence::map_status`）已把解析状态落到序列上，
/// 这里负责把它渲染成用户可见的提示；`Parsed` / `NotFound` 不提示。
pub(super) fn scenario_map_degradation_hint(seq: &ReplaySequence, lang: UiLang) -> Option<String> {
    if !seq.map_is_degraded() {
        return None;
    }
    match seq.map_status {
        Some(ScenarioMapStatus::UnsupportedFormat) => Some(
            tr(
                lang,
                "无法读取场景几何，已使用自适应靶室",
                "No supported map geometry was found. Using the adaptive room.",
            )
            .to_string(),
        ),
        Some(ScenarioMapStatus::Empty) => Some(
            tr(
                lang,
                "⚠ 场景几何解析为空：3D 背景降级为自适应靶室",
                "⚠ Scenario geometry parsed empty: 3D background falls back to the adaptive room",
            )
            .to_string(),
        ),
        _ => None,
    }
}

// 背板仅覆盖标注，避免自定义浅色地图冲淡文字，事件淡出时同步降低不透明度。
pub(crate) fn replay_label_colors() -> (Color32, Color32) {
    let bg = palette::BG_CANVAS;
    (palette::tint(bg, 225), palette::contrast_text_on(bg))
}

pub(super) fn label_backdrop(bounds: Rect, opacity: f32) -> egui::Shape {
    if !valid_viewport(bounds) || !opacity.is_finite() {
        return egui::Shape::Noop;
    }
    let (bg, _) = replay_label_colors();
    egui::Shape::rect_filled(
        bounds.expand2(Vec2::new(4.0, 2.0)),
        3.0,
        bg.linear_multiply(opacity.clamp(0.0, 1.0)),
    )
}

pub(super) fn paint_fpv_hud_and_legend(
    painter: &egui::Painter,
    rect: Rect,
    view: FpvFramePaint<'_>,
) {
    let FpvFramePaint { content: ReplayFramePaint { seq, frame, trail_ms, vis_cfg, lang }, hfov, .. } = view;
    if !valid_viewport(rect) {
        return;
    }
    let (_, ink) = replay_label_colors();
    let backdrop = |bounds| label_backdrop(bounds, 1.0);
    let left = Pos2::new(rect.left() + 12.0, rect.top() + 10.0);
    let mut left_bounds = Rect::NOTHING;
    let left_bg = painter.add(egui::Shape::Noop);
    let mut left_row1_w = 0.0_f32;
    if let Some(meta) = seq.target_meta(frame.primary_uid) {
        if let Some(pos) = frame.target_pos(frame.primary_uid) {
            let dist = dist3(pos, frame.cam_pos) / 100.0;
            let (hw, hh) = collider_half_extent_cm(meta);
            let kind_label = collider_label(meta.collider_kind, lang);
            let row1_galley = painter.layout_no_wrap(
                format!(
                    "{}  {:.2} m   R {:.0}cm / H {:.0}cm",
                    kind_label,
                    dist,
                    hw * 2.0,
                    hh * 2.0
                ),
                FontId::proportional(11.0),
                ink,
            );
            left_row1_w = row1_galley.size().x;
            left_bounds = Rect::from_min_size(left, row1_galley.size());
            painter.galley(
                Pos2::new(rect.left() + 12.0, rect.top() + 10.0),
                row1_galley,
                ink,
            );
        }
    }

    let row2_galley = painter.layout_no_wrap(
        format!(
            "{}  {} {:.0}°  trail {}ms",
            tr(lang, "第一人称", "FPV"),
            tr(lang, "水平 FOV", "HFOV"),
            hfov,
            trail_ms as i32
        ),
        FontId::proportional(10.0),
        ink,
    );
    let left_row2_w = row2_galley.size().x;
    left_bounds = left_bounds.union(Rect::from_min_size(left + Vec2::new(0.0, 18.0), row2_galley.size()));
    painter.set(left_bg, backdrop(left_bounds));
    painter.galley(
        Pos2::new(rect.left() + 12.0, rect.top() + 28.0),
        row2_galley,
        ink,
    );

    if seq.is_truncated_window {
        let hint_bg = painter.add(egui::Shape::Noop);
        let bounds = painter.text(
            Pos2::new(rect.left() + 12.0, rect.top() + 46.0),
            Align2::LEFT_TOP,
            tr(
                lang,
                "⚠ 超长局：仅展示最近 160s 帧窗",
                "⚠ Long run: showing the latest 160s window only",
            ),
            FontId::proportional(10.0),
            Color32::from_rgb(245, 158, 11),
        );
        painter.set(hint_bg, backdrop(bounds));
    }

    // `.sce` 场景几何的显式降级提示（QA-BUG-003 返工）：禁止把空几何静默当成「没有几何」
    let mut next_hud_y = rect.top() + 46.0;
    if seq.is_truncated_window {
        next_hud_y += 16.0;
    }
    if let Some(hint) = scenario_map_degradation_hint(seq, lang) {
        let hint_bg = painter.add(egui::Shape::Noop);
        let bounds = painter.text(
            Pos2::new(rect.left() + 12.0, next_hud_y),
            Align2::LEFT_TOP,
            hint,
            FontId::proportional(10.0),
            Color32::from_rgb(245, 158, 11),
        );
        painter.set(hint_bg, backdrop(bounds));
        next_hud_y += 16.0;
    }
    if vis_cfg.spatial_overlay_mode != SpatialOverlayMode::Off {
        let ov = &seq.spatial_overlay;
        let spot_tag = if ov.truncated_source {
            tr(lang, "当前回放片段热点", "Clip Shot Spots")
        } else {
            tr(lang, "射击热点", "Shot Spots")
        };
        let hint_bg = painter.add(egui::Shape::Noop);
        let bounds = painter.text(
            Pos2::new(rect.left() + 12.0, next_hud_y),
            Align2::LEFT_TOP,
            format!(
                "{} · {} {}/{}",
                spot_tag,
                tr(lang, "可定位", "Located"),
                ov.located_count,
                ov.total_events
            ),
            FontId::proportional(10.0),
            ink,
        );
        painter.set(hint_bg, backdrop(bounds));
    }

    let right_avail = (rect.width() - 36.0 - left_row1_w.max(left_row2_w)).max(0.0);
    let right_bg = painter.add(egui::Shape::Noop);
    let mut right_bounds = Rect::NOTHING;
    let scen_galley = layout_single_line_ellipsized(
        painter,
        &seq.scenario_name,
        FontId::proportional(11.0),
        ink,
        right_avail,
    );
    if !scen_galley.is_empty() {
        let pos = Pos2::new(rect.right() - 12.0 - scen_galley.size().x, rect.top() + 10.0);
        right_bounds = right_bounds.union(Rect::from_min_size(pos, scen_galley.size()));
        painter.galley(
            pos,
            scen_galley,
            ink,
        );
    }

    let right_row2_text = format!(
        "{:.0} Hz · {} {}",
        seq.sample_rate_hz(),
        seq.cam_keys.len(),
        tr(lang, "相机关键帧", "cam keys")
    );
    let right_row2_galley = layout_single_line_ellipsized(
        painter,
        &right_row2_text,
        FontId::proportional(10.0),
        ink,
        right_avail,
    );
    if !right_row2_galley.is_empty() {
        let pos = Pos2::new(rect.right() - 12.0 - right_row2_galley.size().x, rect.top() + 28.0);
        right_bounds = right_bounds.union(Rect::from_min_size(pos, right_row2_galley.size()));
        painter.galley(
            pos,
            right_row2_galley,
            ink,
        );
    }

    if right_bounds.is_positive() {
        painter.set(right_bg, backdrop(right_bounds));
    }

    let legend_bg = painter.add(egui::Shape::Noop);
    // 左下角连续渐变图例条（Aimlabs 风格）
    let legend_y = rect.bottom() - 16.0;
    let mut x = rect.left() + 12.0;
    let bar_w = 88.0;
    let bar_h = 6.0;
    let bar_rect = Rect::from_min_size(Pos2::new(x, legend_y - 3.0), Vec2::new(bar_w, bar_h));
    let segs = 22usize;
    for i in 0..segs {
        let t0 = i as f32 / segs as f32;
        let t1 = (i + 1) as f32 / segs as f32;
        let col = match vis_cfg.trail_mode {
            TrailGradientMode::VelocityGradient => aimlabs_speed_gradient_color(t0 * 460.0),
            TrailGradientMode::TimeRainbow => aimlabs_time_gradient_color(t0),
        };
        let r_seg = Rect::from_min_max(
            Pos2::new(bar_rect.left() + bar_w * t0, bar_rect.top()),
            Pos2::new(bar_rect.left() + bar_w * t1, bar_rect.bottom()),
        );
        painter.rect_filled(r_seg, 0.0, col);
    }
    x += bar_w + 8.0;
    let (legend_long, legend_short) = match vis_cfg.trail_mode {
        TrailGradientMode::VelocityGradient => (
            tr(
                lang,
                "慢速跟枪 → 微调 → 高速甩枪 → 极限爆发 (连续速度渐变)",
                "Slow Track → Micro → Fast Flick → Peak Burst (Velocity Gradient)",
            ),
            tr(
                lang,
                "慢速 → 微调 → 甩枪 → 爆发",
                "Slow → Micro → Flick → Burst",
            ),
        ),
        TrailGradientMode::TimeRainbow => (
            tr(
                lang,
                "历史尾迹 → 当前准星 (Aimlabs 时间彩虹渐变)",
                "Older Trail → Current Crosshair (Aimlabs Time Gradient)",
            ),
            tr(lang, "旧尾迹 → 当前准星", "Older → Current"),
        ),
    };
    let legend_avail = (rect.right() - 12.0 - x).max(0.0);
    let legend_font = FontId::proportional(9.5);
    let full_legend = painter.layout_no_wrap(
        legend_long.to_string(),
        legend_font.clone(),
        ink,
    );
    let legend_galley = if full_legend.size().x <= legend_avail {
        full_legend
    } else {
        layout_single_line_ellipsized(
            painter,
            legend_short,
            legend_font,
            ink,
            legend_avail,
        )
    };
    let label_pos = Pos2::new(x, legend_y - legend_galley.size().y * 0.5);
    painter.set(legend_bg, backdrop(bar_rect.union(Rect::from_min_size(label_pos, legend_galley.size()))));
    if !legend_galley.is_empty() {
        painter.galley(
            label_pos,
            legend_galley,
            ink,
        );
    }
}
