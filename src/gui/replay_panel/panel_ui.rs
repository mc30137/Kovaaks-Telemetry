//! 回放面板的命令区、问题枪定位、交互画布与时间轴。
use super::*;

/// 仅当前绘制所需的不可变对局、时间和布局快照，不传递 App 可变权限。
pub(super) struct ReplayCanvasView<'a> {
    pub(super) seq: &'a ReplaySequence,
    pub(super) report: &'a AiCoachSessionReport,
    pub(super) compare_seq: Option<&'a ReplaySequence>,
    pub(super) compare_report: Option<&'a AiCoachSessionReport>,
    pub(super) dual_active: bool,
    pub(super) effective_dur_ms: f32,
    pub(super) selected_kill_seg: Option<KillTraceSegment2D>,
    pub(super) lang: UiLang,
    pub(super) now_secs: f64,
    pub(super) panel_top_y: f32,
}

impl ReplayTab {
    pub(super) fn render_replay_commands(
        &mut self,
        ui: &mut egui::Ui,
        seq: &ReplaySequence,
        compare_seq: Option<&ReplaySequence>,
        has_compare_report: bool,
        lang: UiLang,
        effective_dur_ms: f32,
    ) {
        // 窄窗只横向滚动命令区，显示选项锚点固定在右侧。
        egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1., palette::BORDER_SUBTLE))
            .rounding(CARD_ROUNDING)
            .inner_margin(Margin::symmetric(8., 5.))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.;
                    egui::ScrollArea::horizontal()
                        .id_source("replay_command_strip")
                        .auto_shrink([false, true])
                        .min_scrolled_width(1.)
                        .max_width((ui.available_width() - 100.).max(1.))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                // 画中画沿用 2D 轨迹上可拖动的靶面微距窗。
                                let mut view = match self.mode {
                                    ReplayViewMode::Fpv => 0,
                                    ReplayViewMode::Trace2D if !self.pip_visible => 1,
                                    ReplayViewMode::Trace2D => 2,
                                };
                                let column = egui::Layout::top_down(egui::Align::LEFT);
                                ui.allocate_ui_with_layout(Vec2::new(258., 27.), column, |ui| {
                                    if render_filter_segments(
                                        ui,
                                        &mut view,
                                        &[
                                            (0, tr(lang, "3D 第一人称", "3D FPV")),
                                            (1, tr(lang, "2D 轨迹", "2D Trace")),
                                            (2, tr(lang, "画中画", "PiP")),
                                        ],
                                        false,
                                    ) {
                                        if view == 0 {
                                            self.mode = ReplayViewMode::Fpv;
                                        } else {
                                            self.mode = ReplayViewMode::Trace2D;
                                            self.pip_visible = view == 2;
                                            self.reset_fpv_free_look();
                                        }
                                    }
                                });
                                ui.allocate_ui_with_layout(Vec2::new(188., 27.), column, |ui| {
                                    render_filter_segments(
                                        ui,
                                        &mut self.speed_idx,
                                        &[(0, "0.25×"), (1, "0.5×"), (2, "1.0×"), (3, "2.0×")],
                                        false,
                                    );
                                });
                                for (time, speed, label, color) in [
                                    (
                                        seq.performance.peak,
                                        2,
                                        tr(lang, "最佳 5s", "Best 5s"),
                                        palette::GREEN,
                                    ),
                                    (
                                        seq.performance.low,
                                        1,
                                        tr(lang, "最差 5s", "Worst 5s"),
                                        palette::AMBER,
                                    ),
                                ] {
                                    if let Some(t) = time {
                                        let button = egui::Button::new(
                                            RichText::new(label).size(11.5).bold().color(color),
                                        )
                                        .fill(palette::tint(color, 20))
                                        .stroke(Stroke::NONE)
                                        .rounding(INSET_ROUNDING);
                                        if ui.add(button).clicked() {
                                            self.jump_to_performance_window(t, speed);
                                        }
                                    }
                                }
                                let play = if self.playing {
                                    tr(lang, "暂停", "Pause")
                                } else {
                                    tr(lang, "播放", "Play")
                                };
                                if ui.button(play).clicked() {
                                    self.toggle_play(effective_dur_ms);
                                }
                                if compare_seq.is_some() {
                                    if ui
                                        .selectable_label(
                                            self.compare_sync_enabled,
                                            tr(lang, "双局同播", "Dual sync"),
                                        )
                                        .on_hover_text(tr(
                                            lang,
                                            "并排同步播放当前局与对比局",
                                            "Play both runs side by side in lockstep",
                                        ))
                                        .clicked()
                                    {
                                        self.toggle_compare_sync();
                                    }
                                } else if has_compare_report {
                                    ui.weak(tr(lang, "对比局无回放", "No comparison replay"));
                                }
                            });
                        });
                    self.display_menu(ui, lang, seq.sequence_id);
                });
            });
        ui.add_space(4.0);
    }

    pub(super) fn render_issue_strip(
        &mut self,
        ui: &mut egui::Ui,
        seq: &ReplaySequence,
        report: &AiCoachSessionReport,
        insights: Option<&crate::gui::local_insights::LocalSessionInsights>,
        is_aggregated_view: bool,
        lang: UiLang,
    ) {
        // ---- 问题枪一键 0.25× 慢放条（仅本局存在可回放问题枪时显示）----
        if !is_aggregated_view {
            if let Some(issue) = insights.and_then(|ins| ins.issues.first()) {
                let playable_ids: Vec<u32> = issue
                    .example_shots
                    .iter()
                    .copied()
                    .filter(|&id| seq.shot_time_ms(id, report).is_some())
                    .take(3)
                    .collect();
                if !playable_ids.is_empty() {
                    let mut jump_id: Option<u32> = None;
                    let strip = egui::Frame::none()
                        .fill(palette::tint(palette::AMBER, 14))
                        .rounding(INSET_ROUNDING)
                        .inner_margin(Margin::symmetric(11., 4.))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                                ui.label(
                                    RichText::new(&issue.title)
                                        .size(11.5)
                                        .bold()
                                        .color(palette::AMBER),
                                );
                                for id in playable_ids {
                                    let btn_lbl =
                                        format!("{} #{id} · 0.25×", tr(lang, "问题枪", "Shot"));
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(btn_lbl)
                                                    .size(11.5)
                                                    .bold()
                                                    .color(palette::AMBER),
                                            )
                                            .fill(palette::tint(palette::AMBER, 22))
                                            .stroke(Stroke::NONE)
                                            .rounding(INSET_ROUNDING),
                                        )
                                        .clicked()
                                    {
                                        jump_id = Some(id);
                                    }
                                }
                            });
                        });
                    paint_left_accent_bar(ui, strip.response.rect, palette::AMBER);
                    ui.add_space(4.0);
                    if let Some(id) = jump_id {
                        self.jump_to_shot_slowmo(id, report, seq);
                    }
                }
            }
        }
    }

    pub(super) fn render_replay_canvas(&mut self, ui: &mut egui::Ui, view: ReplayCanvasView<'_>) {
        let ReplayCanvasView {
            seq,
            report,
            compare_seq,
            compare_report,
            dual_active,
            effective_dur_ms,
            selected_kill_seg,
            lang,
            now_secs,
            panel_top_y,
        } = view;
        // ---- 中央画布（3D FPV / RefleK's 2D 轨迹 + 右下角靶面微距悬浮小窗）----
        let top_used_h = (ui.cursor().top() - panel_top_y).max(0.0);
        let has_2d_kill_strip =
            self.mode == ReplayViewMode::Trace2D && !seq.trace_2d_kills.is_empty();
        let bottom_needed_h = TIMELINE_HEIGHT + if has_2d_kill_strip { 38.0 } else { 0.0 } + 10.0;
        let avail_w = ui.available_width().max(64.0);
        let min_canvas_h = (avail_w * 9.0 / 16.0).clamp(260.0, 440.0);
        let outer_h = self
            .viewport_height_hint
            .unwrap_or_else(|| ui.available_height().max(320.0));
        let fit_canvas_h = (outer_h - top_used_h - bottom_needed_h).max(0.0);
        let canvas_h = fit_canvas_h.max(min_canvas_h);

        let vis_cfg = self.visual_config();
        let canvas_bg = match self.mode {
            ReplayViewMode::Fpv => {
                Color32::from_rgb(vis_cfg.sky_rgb[0], vis_cfg.sky_rgb[1], vis_cfg.sky_rgb[2])
            }
            ReplayViewMode::Trace2D => palette::BG_CANVAS,
        };
        egui::Frame::none().fill(canvas_bg).show(ui, |ui| {
            let size = Vec2::new(avail_w, canvas_h);
            let (canvas, _) = ui.allocate_exact_size(size, Sense::hover());
            let painter = ui.painter_at(canvas);
            let main_resp = ui.interact(
                canvas,
                ui.id().with("replay_canvas_main"),
                Sense::click_and_drag(),
            );

            // 提前计算双栏视口矩形（供 2D 指针缩放定位与分屏渲染共用）
            let divider_w = 6.0_f32;
            let half_w = ((canvas.width() - divider_w) * 0.5).max(32.0);
            let left_outer = Rect::from_min_max(
                canvas.left_top(),
                Pos2::new(canvas.left() + half_w, canvas.bottom()),
            );
            let right_outer = Rect::from_min_max(
                Pos2::new(canvas.left() + half_w + divider_w, canvas.top()),
                canvas.right_bottom(),
            );
            let hdr_h = 26.0_f32.min(canvas.height() * 0.25);
            let left_hdr = Rect::from_min_max(
                left_outer.left_top(),
                Pos2::new(left_outer.right(), left_outer.top() + hdr_h),
            );
            let left_view = Rect::from_min_max(
                Pos2::new(left_outer.left(), left_hdr.bottom()),
                left_outer.right_bottom(),
            );
            let right_hdr = Rect::from_min_max(
                right_outer.left_top(),
                Pos2::new(right_outer.right(), right_outer.top() + hdr_h),
            );
            let right_view = Rect::from_min_max(
                Pos2::new(right_outer.left(), right_hdr.bottom()),
                right_outer.right_bottom(),
            );

            // 2D 轨迹模式下的悬浮控件交互（Z 序高于主画布，严格隔离拖拽与点击）
            let zoom_badge_rect = Rect::from_min_size(
                Pos2::new(canvas.right() - 62.0, canvas.top() + 10.0),
                Vec2::new(52.0, 22.0),
            );
            let pip_header_h = 24.0_f32;
            let pip_target_side = if self.pip_expanded { 300.0 } else { 216.0 };
            let (pip_rect, clamped_pip_off) = compute_pip_rect(
                canvas,
                pip_target_side,
                pip_header_h,
                self.pip_offset_from_br,
            );
            if self.mode == ReplayViewMode::Trace2D && self.pip_visible {
                self.pip_offset_from_br = clamped_pip_off;
            }
            let pip_header_rect = Rect::from_min_max(
                pip_rect.left_top(),
                Pos2::new(pip_rect.right(), pip_rect.top() + pip_header_h),
            );
            let pip_close_rect = Rect::from_min_size(
                Pos2::new(pip_header_rect.right() - 24.0, pip_header_rect.top() + 2.0),
                Vec2::new(20.0, 20.0),
            );
            let pip_size_rect = Rect::from_min_size(
                Pos2::new(pip_close_rect.left() - 22.0, pip_header_rect.top() + 2.0),
                Vec2::new(20.0, 20.0),
            );
            let restore_rect = Rect::from_min_size(
                Pos2::new(
                    (canvas.right() - 122.0).max(canvas.left() + 6.0),
                    (canvas.bottom() - 38.0).max(canvas.top() + 6.0),
                ),
                Vec2::new(110.0, 26.0),
            );

            let mut pointer_in_overlay = false;
            let mut pip_dragging = false;
            let mut pip_hovered = false;
            // 自由环顾状态下单击可能只是双击回正的第一击：本次单击不得触发播放开关。
            let suppress_canvas_play_toggle = !self.canvas_click_toggles_play();

            if self.mode == ReplayViewMode::Trace2D {
                let pointer_pos = ui.input(|i| i.pointer.hover_pos().or(i.pointer.interact_pos()));
                if let Some(pp) = pointer_pos {
                    if zoom_badge_rect.contains(pp) {
                        pointer_in_overlay = true;
                    }
                    let overlay = if self.pip_visible {
                        pip_rect
                    } else {
                        restore_rect
                    };
                    if overlay.contains(pp) {
                        pointer_in_overlay = true;
                    }
                }

                let zoom_resp = ui.interact(
                    zoom_badge_rect,
                    ui.id().with("trace2d_zoom_badge"),
                    Sense::click(),
                );
                if zoom_resp.clicked() {
                    self.trace2d_zoom = 1.0;
                    self.trace2d_center = None;
                }

                if self.pip_visible {
                    let pip_resp = ui.interact(
                        pip_rect,
                        ui.id().with("replay_pip_window"),
                        Sense::click_and_drag(),
                    );
                    let size_resp = ui.interact(
                        pip_size_rect,
                        ui.id().with("replay_pip_size_btn"),
                        Sense::click(),
                    );
                    let close_resp = ui.interact(
                        pip_close_rect,
                        ui.id().with("replay_pip_close_btn"),
                        Sense::click(),
                    );

                    if size_resp.clicked() {
                        self.pip_expanded = !self.pip_expanded;
                    } else if close_resp.clicked() {
                        self.pip_visible = false;
                    } else if pip_resp.double_clicked()
                        && pointer_pos
                            .map(|p| pip_header_rect.contains(p))
                            .unwrap_or(false)
                    {
                        self.pip_offset_from_br = Vec2::ZERO;
                    }

                    if pip_resp.dragged() {
                        pip_dragging = true;
                        let (_, new_off) = compute_pip_rect(
                            canvas,
                            pip_target_side,
                            pip_header_h,
                            self.pip_offset_from_br + pip_resp.drag_delta(),
                        );
                        self.pip_offset_from_br = new_off;
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    } else if pip_resp.hovered() {
                        pip_hovered = true;
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                    }
                } else {
                    let restore_resp = ui.interact(
                        restore_rect,
                        ui.id().with("replay_pip_restore_btn"),
                        Sense::click(),
                    );
                    if restore_resp.clicked() {
                        self.pip_visible = true;
                    }
                }

                // 主 2D 轨迹画布交互：滚轮围绕指针缩放 / 左键拖拽平移 / 双击复位
                if !pointer_in_overlay && !pip_dragging {
                    let active_bounds = if dual_active {
                        compare_seq
                            .map(|c| TraceBounds2D::merge(seq.trace_2d_bounds, c.trace_2d_bounds))
                            .unwrap_or(seq.trace_2d_bounds)
                    } else {
                        seq.trace_2d_bounds
                    };
                    let active_view = if dual_active {
                        if pointer_pos.map(|p| right_view.contains(p)).unwrap_or(false) {
                            right_view
                        } else {
                            left_view
                        }
                    } else {
                        canvas
                    };

                    let scroll_y = ui.input(|i| {
                        if i.raw_scroll_delta.y.abs() > 0.01 {
                            i.raw_scroll_delta.y
                        } else {
                            i.smooth_scroll_delta.y
                        }
                    });
                    if scroll_y.abs() > 0.01 {
                        if let Some(pp) = pointer_pos {
                            if canvas.contains(pp) && ui.rect_contains_pointer(canvas) {
                                let old_scale = trace_fit_scale(
                                    active_view.width(),
                                    active_view.height(),
                                    active_bounds,
                                    self.trace2d_zoom,
                                );
                                let new_zoom = (self.trace2d_zoom * 1.0018_f32.powf(scroll_y))
                                    .clamp(0.2, 40.0);
                                let new_scale = trace_fit_scale(
                                    active_view.width(),
                                    active_view.height(),
                                    active_bounds,
                                    new_zoom,
                                );
                                let cur_center = if self.trace2d_auto_follow {
                                    seq.sample_trace_2d_at(self.playhead_ms)
                                        .map(|p| [p.x, p.y])
                                        .unwrap_or([active_bounds.cx, active_bounds.cy])
                                } else {
                                    self.trace2d_center
                                        .unwrap_or([active_bounds.cx, active_bounds.cy])
                                };
                                let scr_c = active_view.center();
                                let data_x = cur_center[0] + (pp.x - scr_c.x) / old_scale;
                                let data_y = cur_center[1] + (pp.y - scr_c.y) / old_scale;
                                self.trace2d_center = Some([
                                    data_x - (pp.x - scr_c.x) / new_scale,
                                    data_y - (pp.y - scr_c.y) / new_scale,
                                ]);
                                self.trace2d_zoom = new_zoom;
                            }
                        }
                    }

                    if main_resp.dragged() {
                        self.trace2d_auto_follow = false;
                        let scale = trace_fit_scale(
                            active_view.width(),
                            active_view.height(),
                            active_bounds,
                            self.trace2d_zoom,
                        );
                        let mut c = self
                            .trace2d_center
                            .unwrap_or([active_bounds.cx, active_bounds.cy]);
                        let delta = main_resp.drag_delta();
                        c[0] -= delta.x / scale;
                        c[1] -= delta.y / scale;
                        self.trace2d_center = Some(c);
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                    } else if main_resp.double_clicked() {
                        self.trace2d_zoom = 1.0;
                        self.trace2d_center = None;
                    }
                }
            } else if !self.playing {
                // 暂停态 3D 自由环顾：拖拽必须在有效 3D 视口内起手（避开双栏标题、分隔线与超宽留边），双击回正
                let fpv_rect = fit_fpv_viewport_aspect(canvas);
                let pointer_in_fpv_content =
                    ui.input(|i| i.pointer.interact_pos()).is_some_and(|pp| {
                        fpv_view_contains(pp, dual_active, fpv_rect, left_view, right_view)
                    });
                let press_in_fpv_content =
                    ui.input(|i| i.pointer.press_origin()).is_some_and(|p0| {
                        fpv_view_contains(p0, dual_active, fpv_rect, left_view, right_view)
                    });
                if press_in_fpv_content && pointer_in_fpv_content && main_resp.dragged() {
                    let delta = main_resp.drag_delta();
                    self.fpv_look_yaw_off = wrap_angle_180(self.fpv_look_yaw_off + delta.x * 0.25);
                    self.fpv_look_pitch_off =
                        (self.fpv_look_pitch_off - delta.y * 0.25).clamp(-160.0, 160.0);
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                } else if pointer_in_fpv_content && main_resp.double_clicked() {
                    self.reset_fpv_free_look();
                }
            }

            // 准备 2D 绘制配置快照
            let trace2d_cfg = Trace2DVisualConfig {
                trail_scope: self.trace2d_trail_scope,
                trail_window_ms: self.trail_ms(),
                auto_follow: self.trace2d_auto_follow,
                click_mode: self.trace2d_click_mode,
                show_targets: self.trace2d_show_targets,
                color_mode: self.trace2d_color_mode,
                show_next_kill_line: self.show_next_kill_line,
                zoom: self.trace2d_zoom,
                static_center: self.trace2d_center,
                selected_kill: selected_kill_seg,
            };

            if dual_active {
                if let Some(cmp_seq) = compare_seq {
                    let divider_rect = Rect::from_min_max(
                        Pos2::new(left_outer.right(), canvas.top()),
                        Pos2::new(right_outer.left(), canvas.bottom()),
                    );
                    painter.rect_filled(divider_rect, 0.0, palette::BG_ROOT);
                    painter.line_segment(
                        [
                            Pos2::new(divider_rect.center().x, divider_rect.top()),
                            Pos2::new(divider_rect.center().x, divider_rect.bottom()),
                        ],
                        Stroke::new(1.0, palette::BORDER_STRONG),
                    );

                    paint_replay_pane_header(
                        &painter.with_clip_rect(left_hdr),
                        left_hdr,
                        palette::accent(),
                        ReplayPaneHeader {
                            role_tag: tr(lang, "当前对局", "Current Run"),
                            report: Some(report),
                            seq,
                            playhead_ms: self.playhead_ms,
                            lang,
                        },
                    );
                    paint_replay_pane_header(
                        &painter.with_clip_rect(right_hdr),
                        right_hdr,
                        palette::GOLD,
                        ReplayPaneHeader {
                            role_tag: tr(lang, "对比基准", "Baseline"),
                            report: compare_report,
                            seq: cmp_seq,
                            playhead_ms: self.playhead_ms,
                            lang,
                        },
                    );

                    let merged_2d_bounds =
                        TraceBounds2D::merge(seq.trace_2d_bounds, cmp_seq.trace_2d_bounds);

                    let left_t = self.playhead_ms.min(seq.duration_ms as f32);
                    if let Some(frame) = seq.sample_at(left_t) {
                        match self.mode {
                            ReplayViewMode::Fpv => paint_fpv_fitted(
                                &painter,
                                left_view,
                                canvas_bg,
                                FpvFramePaint {
                                    content: ReplayFramePaint {
                                        seq,
                                        frame: &frame,
                                        trail_ms: self.trail_ms(),
                                        vis_cfg,
                                        lang,
                                    },
                                    hfov: self.hfov(),
                                    now_secs,
                                },
                            ),
                            ReplayViewMode::Trace2D => {
                                let left_clip = painter.with_clip_rect(left_view);
                                paint_refleks_2d_trace(
                                    &left_clip,
                                    left_view,
                                    seq,
                                    &frame,
                                    merged_2d_bounds,
                                    trace2d_cfg,
                                    lang,
                                );
                            }
                        }
                    }

                    let right_t = self.playhead_ms.min(cmp_seq.duration_ms as f32);
                    if let Some(frame) = cmp_seq.sample_at(right_t) {
                        match self.mode {
                            ReplayViewMode::Fpv => paint_fpv_fitted(
                                &painter,
                                right_view,
                                canvas_bg,
                                FpvFramePaint {
                                    content: ReplayFramePaint {
                                        seq: cmp_seq,
                                        frame: &frame,
                                        trail_ms: self.trail_ms(),
                                        vis_cfg,
                                        lang,
                                    },
                                    hfov: self.hfov(),
                                    now_secs,
                                },
                            ),
                            ReplayViewMode::Trace2D => {
                                let right_clip = painter.with_clip_rect(right_view);
                                let mut cmp_cfg = trace2d_cfg;
                                cmp_cfg.selected_kill = None;
                                paint_refleks_2d_trace(
                                    &right_clip,
                                    right_view,
                                    cmp_seq,
                                    &frame,
                                    merged_2d_bounds,
                                    cmp_cfg,
                                    lang,
                                );
                            }
                        }
                    }
                }
            } else {
                if let Some(frame) = seq.sample_at(self.playhead_ms) {
                    match self.mode {
                        ReplayViewMode::Fpv => paint_fpv_fitted(
                            &painter,
                            canvas,
                            canvas_bg,
                            FpvFramePaint {
                                content: ReplayFramePaint {
                                    seq,
                                    frame: &frame,
                                    trail_ms: self.trail_ms(),
                                    vis_cfg,
                                    lang,
                                },
                                hfov: self.hfov(),
                                now_secs,
                            },
                        ),
                        ReplayViewMode::Trace2D => {
                            let clip = painter.with_clip_rect(canvas);
                            paint_refleks_2d_trace(
                                &clip,
                                canvas,
                                seq,
                                &frame,
                                seq.trace_2d_bounds,
                                trace2d_cfg,
                                lang,
                            );
                        }
                    }
                }
            }

            // 2D 轨迹模式顶层悬浮元素：右上角缩放胶囊 + 右下角可拖动靶面微距小窗
            if self.mode == ReplayViewMode::Trace2D {
                let zoom_fill = palette::tint(Color32::from_rgb(24, 24, 28), 215);
                painter.rect_filled(zoom_badge_rect, Rounding::same(8.0), zoom_fill);
                painter.rect_stroke(
                    zoom_badge_rect,
                    Rounding::same(8.0),
                    Stroke::new(1.0, palette::BORDER_STRONG),
                );
                painter.text(
                    zoom_badge_rect.center(),
                    Align2::CENTER_CENTER,
                    format!("{:.0}%", self.trace2d_zoom * 100.0),
                    FontId::monospace(10.5),
                    palette::TEXT_SECONDARY,
                );

                if self.pip_visible {
                    let cur_t = self.playhead_ms.min(seq.duration_ms as f32);
                    if let Some(frame) = seq.sample_at(cur_t) {
                        paint_pip_target_micro_window(
                            &painter,
                            PipRects {
                                pip_rect,
                                header_rect: pip_header_rect,
                                size_btn_rect: pip_size_rect,
                                close_btn_rect: pip_close_rect,
                            },
                            ReplayFramePaint {
                                seq,
                                frame: &frame,
                                trail_ms: self.trail_ms(),
                                vis_cfg,
                                lang,
                            },
                            self.pip_expanded,
                            pip_dragging || pip_hovered,
                        );
                    }
                } else {
                    painter.rect_filled(restore_rect, Rounding::same(13.0), palette::BG_PANEL);
                    painter.rect_stroke(
                        restore_rect,
                        Rounding::same(13.0),
                        Stroke::new(1.0, palette::BORDER_STRONG),
                    );
                    painter.text(
                        restore_rect.center(),
                        Align2::CENTER_CENTER,
                        tr(lang, "🎯 靶面微距", "🎯 Micro PiP"),
                        FontId::proportional(10.5),
                        palette::TEXT_PRIMARY,
                    );
                }
            }

            // 单击画布切换播放（不干扰拖拽、悬浮小窗交互与自由环顾双击回正）
            if main_resp.clicked()
                && !suppress_canvas_play_toggle
                && !pointer_in_overlay
                && !pip_dragging
            {
                self.toggle_play(effective_dur_ms);
            }
        });

        ui.add_space(4.0);
    }

    pub(super) fn render_replay_timeline(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        seq: &ReplaySequence,
        effective_dur_ms: f32,
        lang: UiLang,
        loop_range: Option<(f32, f32)>,
    ) {
        // ---- 底部 CS2 Demo 风格事件时间轴 ----
        egui::Frame::none()
            .fill(palette::BG_PANEL)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(10.0, 6.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let (scrub_resp, painter) = ui.allocate_painter(
                    Vec2::new(ui.available_width(), TIMELINE_SCRUB_AREA_H),
                    Sense::click_and_drag(),
                );
                let (hovered_event, hovered_time_ms) = self.paint_cs2_timeline(
                    &painter, scrub_resp.rect, seq, effective_dur_ms, lang,
                );

                // 拖动 / 点击定位（暂停播放并复位自由环顾，避免沿用旧观察角度）
                if scrub_resp.dragged() || scrub_resp.clicked() {
                    if let Some(pos) = scrub_resp.interact_pointer_pos() {
                        let track = timeline_track_rect(scrub_resp.rect);
                        let frac =
                            ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
                        self.seek_timeline(frac * effective_dur_ms, effective_dur_ms);
                        if let Some((ks, ke)) = loop_range {
                            if self.playhead_ms < ks - 10.0 || self.playhead_ms > ke + 10.0 {
                                self.trace2d_selected_kill = None;
                            }
                        }
                        ui.ctx().request_repaint();
                    }
                }

                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);

                    // CS2 Demo 风格数字时钟与 Tick 计数器
                    let cur_time_str = format_cs2_time_ms(self.playhead_ms);
                    let tot_time_str = format_cs2_time_ms(effective_dur_ms);
                    let cur_tick = seq.tick_at_ms(self.playhead_ms);
                    let tot_tick = seq.total_ticks();

                    egui::Frame::none()
                        .fill(Color32::from_rgb(12, 15, 20))
                        .stroke(Stroke::new(1.0, palette::BORDER_STRONG))
                        .rounding(Rounding::same(6.0))
                        .inner_margin(Margin::symmetric(8.0, 2.0))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!("{cur_time_str} / {tot_time_str}"))
                                    .monospace()
                                    .size(11.5)
                                    .bold()
                                    .color(palette::accent()),
                            );
                            ui.label(
                                RichText::new(format!("Tick {cur_tick}/{tot_tick}"))
                                    .monospace()
                                    .size(10.0)
                                    .color(palette::TEXT_SECONDARY),
                            );
                        });

                    ui.add_space(4.0);
                    let miss_prev = tr(lang, "◀ 上一空枪", "◀ Prev Miss");
                    let miss_next = tr(lang, "下一空枪 ▶", "Next Miss ▶");
                    let kill_prev = tr(lang, "◀ 上次击杀", "◀ Prev Kill");
                    let kill_next = tr(lang, "下次击杀 ▶", "Next Kill ▶");

                    if pill(ui, false, miss_prev).clicked() {
                        self.jump_to_event(seq, KIND_MISS, false, MISS_LEAD_MS, true);
                        ui.ctx().request_repaint();
                    }
                    let bottom_play_text = if self.playing {
                        tr(lang, "⏸ 暂停", "⏸ Pause")
                    } else {
                        tr(lang, "▶ 播放", "▶ Play")
                    };
                    if pill(ui, self.playing, bottom_play_text).clicked() {
                        self.toggle_play(effective_dur_ms);
                        ui.ctx().request_repaint();
                    }
                    if pill(ui, false, miss_next).clicked() {
                        self.jump_to_event(seq, KIND_MISS, true, MISS_LEAD_MS, true);
                        ui.ctx().request_repaint();
                    }
                    if pill(ui, false, kill_prev).clicked() {
                        self.jump_to_event(seq, KIND_KILL, false, MISS_LEAD_MS, false);
                        ui.ctx().request_repaint();
                    }
                    if pill(ui, false, kill_next).clicked() {
                        self.jump_to_event(seq, KIND_KILL, true, MISS_LEAD_MS, false);
                        ui.ctx().request_repaint();
                    }
                });

                ui.add_space(3.0);
                let counts = |ui: &mut egui::Ui| {
                    let ic = &report.session_meta.integrity_check;
                    // 合并成击杀的命中不再有独立刻度。整局统计始终从主报告取值。
                    let (hits, fired) = if ic.official_shots_fired > 0 || ic.perf_file_matched {
                        (ic.official_shots_hit, ic.official_shots_fired)
                    } else {
                        (ic.telemetry_shots_hit, ic.telemetry_shots_fired)
                    };
                    let text = RichText::new(format!(
                        "{} {} · {} {} · {} {}",
                        tr(lang, "命中", "Hit"),
                        hits,
                        tr(lang, "空枪", "Miss"),
                        fired.saturating_sub(hits),
                        tr(lang, "击杀", "Kill"),
                        report.overall_summary.kills_total,
                    ))
                    .size(10.0)
                    .color(palette::TEXT_PRIMARY);
                    ui.add(egui::Label::new(text).extend()).on_hover_text(tr(
                        lang,
                        "统计覆盖整局，回放仅标出可定位的事件。",
                        "Totals cover the entire run. Only locatable events appear on the timeline.",
                    ));
                };
                let legend = |ui: &mut egui::Ui| {
                    if seq.performance.segments.is_empty() {
                        return;
                    }
                    ui.horizontal(|ui| {
                        let (swatch_rect, _) =
                            ui.allocate_exact_size(Vec2::new(10.0, 7.0), Sense::hover());
                        ui.painter().rect_filled(
                            swatch_rect,
                            1.5,
                            palette::tint(palette::accent(), 60),
                        );
                        ui.painter().line_segment(
                            [swatch_rect.left_top(), swatch_rect.right_top()],
                            Stroke::new(1.5, palette::accent()),
                        );
                        let perf_help = if seq.performance.is_beam {
                            tr(
                                lang,
                                "表现曲线（跟枪）：以当前时刻为中心、前后各 1 秒（总宽 2 秒）三角加权计算的实时在靶率（0%–100% 真实比例，边界自动校正铺满全程）。\n工具栏「最佳 5s / 最差 5s」仍按完整 5 秒窗口定位。",
                                "Perf curve (Tracking): Centered ±1s (2s wide) triangular-weighted on-target ratio (0%–100% true scale, boundary-normalized across the full timeline).\nToolbar 'Best 5s / Worst 5s' still locates full 5-second windows.",
                            )
                        } else {
                            tr(
                                lang,
                                "表现曲线（点击）：以当前时刻为中心、前后各 1.5 秒（总宽 3 秒）三角加权计算的净得分速率（命中 +1、空枪 -0.5）。局内相对缩放，轨道中线代表 0 分/秒（上半区正收益、下半区负收益），边界自动校正铺满全程。\n工具栏「最佳 5s / 最差 5s」仍按完整 5 秒窗口定位。",
                                "Perf curve (Clicking): Centered ±1.5s (3s wide) triangular-weighted net score rate (Hit +1, Miss -0.5). Scaled relative to this run with the midline at 0/s (above = positive, below = negative), boundary-normalized across the full timeline.\nToolbar 'Best 5s / Worst 5s' still locates full 5-second windows.",
                            )
                        };
                        let label = RichText::new(tr(lang, "表现曲线", "Perf curve"))
                            .size(10.0)
                            .color(palette::TEXT_SECONDARY);
                        ui.add(egui::Label::new(label).extend())
                            .on_hover_text(perf_help);
                        crate::gui::glossary::help_badge_tooltip(ui, perf_help);
                    });
                };
                let hint = |ui: &mut egui::Ui, wrap: bool| {
                    let text = if let Some(e) = hovered_event.and_then(|idx| seq.events.get(idx)) {
                        RichText::new(format!(
                            "● {} @ {} (Tick #{})",
                            event_kind_label(e.event_kind, lang),
                            format_cs2_time_ms(e.t_offset_ms as f32),
                            seq.tick_at_ms(e.t_offset_ms as f32)
                        ))
                        .size(10.0)
                        .bold()
                        .color(event_kind_color(e.event_kind))
                    } else if let Some(ht) = hovered_time_ms {
                        let perf_txt = match seq.performance.value_at_ms(ht) {
                            Some(v) if seq.performance.is_beam => format!(
                                " · {} {:.0}%",
                                tr(lang, "在靶率", "On-target"),
                                v * 100.0
                            ),
                            Some(r) => format!(
                                " · {} {:+.1}/s",
                                tr(lang, "得分率", "Rate"),
                                r
                            ),
                            None => String::new(),
                        };
                        RichText::new(format!(
                            "{} {} · Tick #{}{}",
                            tr(lang, "预览时刻", "Preview"),
                            format_cs2_time_ms(ht),
                            seq.tick_at_ms(ht),
                            perf_txt
                        ))
                        .size(10.0)
                        .color(palette::TEXT_SECONDARY)
                    } else {
                        RichText::new(tr(
                            lang,
                            "Space 播放/暂停 · ←/→ 逐Tick步进 (Shift×10)",
                            "Space Play/Pause · ←/→ Step Tick (Shift×10)",
                        ))
                        .size(10.0)
                        .color(palette::TEXT_MUTED)
                    };
                    let label = egui::Label::new(text);
                    ui.add(if wrap { label.wrap() } else { label.extend() });
                };

                // 高按钮与说明文字分排，窄窗下提示独占整行，按实际宽度折行。
                let wide = ui.available_width() >= 560.0;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);
                    counts(ui);
                    legend(ui);
                    if wide {
                        hint(ui, false);
                    }
                });
                if !wide {
                    ui.add_space(2.0);
                    hint(ui, true);
                }
            });
    }
}
