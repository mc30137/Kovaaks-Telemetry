//! 只读结算图层：纵横轴与用户选中的区间标记。所有曲线共用同一横轴变换。
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Axes {
    pub(super) plot: Rect,
    pub(super) axis_time: f64,
}
impl Axes {
    pub(super) fn x(self, t: f64) -> f32 {
        self.plot.left() + self.plot.width() * (t / self.axis_time).clamp(0., 1.) as f32
    }
}

impl CanvasScene<'_> {
    pub(super) fn paint_axes(&self, painter: &egui::Painter, axes: Axes, score_span: f32) {
        let Axes { plot, axis_time } = axes;
        let m = self.m;
        let score_min = m.bounds.0;
        let ui_state = self.ui_state;
        let has_score_series = m.score.len() > 1;
        let accuracy_enabled = ui_state.show_acc || ui_state.show_cumulative_acc;
        let accent = palette::accent();
        // ---- 参考网格与双侧纵轴刻度 ----
        for i in 0..=4 {
            let frac = i as f32 / 4.0;
            let y = plot.bottom() - frac * plot.height();
            painter.line_segment(
                [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
                Stroke::new(1.0, palette::GRID_LINE),
            );
            if (ui_state.show_score && has_score_series)
                || (ui_state.extra.spm && !m.spm.is_empty())
            {
                let val = score_min + score_span * frac;
                painter.text(
                    Pos2::new(plot.left() - 7.0, y),
                    Align2::RIGHT_CENTER,
                    format!("{:.0}", val),
                    FontId::proportional(10.0),
                    palette::tint(accent, 215),
                );
            }
            if accuracy_enabled || ui_state.extra.prior_accuracy {
                painter.text(
                    Pos2::new(plot.right() + 7.0, y),
                    Align2::LEFT_CENTER,
                    format!("{:.0}%", 100.0 * frac),
                    FontId::proportional(10.0),
                    palette::TEXT_SECONDARY,
                );
            }
        }

        // ---- 横轴 mm:ss 刻度（按实际记录跨度，不拉伸）----
        let tick_step = if axis_time <= 10. {
            2.
        } else {
            ((axis_time / 6. / 5.).ceil() * 5.).max(10.)
        };
        let end_caption = if (axis_time - axis_time.round()).abs() < 0.00001 {
            format_mmss(axis_time.round() as u32)
        } else {
            format!(
                "{}:{:05.2}",
                (axis_time / 60.).floor() as u32,
                axis_time % 60.
            )
        };
        let tick = |label: String| {
            painter.layout_no_wrap(label, FontId::proportional(10.0), palette::TEXT_MUTED)
        };
        let end_tick = tick(end_caption);
        let end_left = plot.right() - end_tick.size().x;
        let y = plot.bottom() + 5.;
        let mut t = 0.;
        let mut prev_right = f32::NEG_INFINITY;
        while t < axis_time {
            let galley = tick(format_mmss(t as u32));
            let left = if t == 0. {
                plot.left()
            } else {
                axes.x(t) - galley.size().x * 0.5
            };
            let right = left + galley.size().x;
            if left >= prev_right + 8. && right + 8. <= end_left {
                painter.galley(Pos2::new(left, y), galley, palette::TEXT_MUTED);
                prev_right = right;
            }
            t += tick_step;
        }
        painter.galley(
            Pos2::new(end_left.max(plot.left()), y),
            end_tick,
            palette::TEXT_MUTED,
        );
        painter.line_segment(
            [
                Pos2::new(plot.left(), plot.bottom()),
                Pos2::new(plot.right(), plot.bottom()),
            ],
            Stroke::new(1.0, palette::AXIS_LINE),
        );
    }

    pub(super) fn paint_sectors(
        &self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        rect: Rect,
        axes: Axes,
    ) {
        let Axes { plot, axis_time } = axes;
        let Self {
            lang,
            m,
            ui_state,
            active_hl,
            review,
            selected_fixed_sector,
            run_id,
            f1_reveal,
            ..
        } = *self;
        let has_score_series = m.score.len() > 1;
        let boundary = |sec: usize| axes.x(sec as f64);
        let gold = palette::GOLD;
        if ui_state.show_score && has_score_series {
            if let Some(r) = review {
                for (i, sector) in r.sectors.iter().enumerate() {
                    let (left, right) = (boundary(sector.start), boundary(sector.end));
                    if i > 0 && left < plot.right() {
                        draw_dashed_line(
                            painter,
                            Pos2::new(left, plot.top()),
                            Pos2::new(left, plot.bottom()),
                            Stroke::new(1., palette::tint(palette::TEXT_PRIMARY, 26)),
                            4.,
                            4.,
                        );
                    }
                    if right - left > 25. {
                        let y = if ui_state.show_best && active_hl.is_some() {
                            plot.top() + 10.
                        } else {
                            plot.top() - 11.
                        };
                        painter.text(
                            Pos2::new((left + right) * 0.5, y),
                            Align2::CENTER_CENTER,
                            format!("S{}", i + 1),
                            FontId::proportional(type_scale::MICRO),
                            palette::TEXT_MUTED,
                        );
                    }
                }
            }
        }

        // Only a deliberately selected S1/S2/S3 may draw a bracket.
        // Score achievements remain in their cards, not as a persistent plot overlay.
        {
            if let Some((a, b)) = selected_fixed_sector.filter(|(a, b)| {
                a < b
                    && (*b as f64) <= axis_time + 1e-6
                    && f1_reveal.is_none_or(|f| f.finished || *b as f64 <= f.t)
            }) {
                let (x0, x1) = (boundary(a), boundary(b));
                let band =
                    Rect::from_min_max(Pos2::new(x0, plot.top()), Pos2::new(x1, plot.bottom()));
                let entry = motion::ease_out_cubic(motion::reveal_progress(
                    ui.ctx(),
                    ui.make_persistent_id("fixed-sector-entry"),
                    run_id,
                    MotionTokens::RUN_SWITCH_SEC,
                ));
                painter.rect_filled(
                    band,
                    Rounding::ZERO,
                    palette::accent_soft((28. * entry) as u8),
                );
                let line = Stroke::new(1.5, palette::TEXT_SECONDARY);
                painter.line_segment([band.left_top(), band.right_top()], line);
                for x in [x0, x1] {
                    painter.line_segment(
                        [Pos2::new(x, plot.top()), Pos2::new(x, plot.top() + 6.)],
                        line,
                    );
                }
            }
        }

        // ---- 金色最佳赛段竖带 + 顶部徽章 ----
        if ui_state.show_best {
            if let Some(hl) = active_hl {
                let bx1 = axes.x(f64::from(hl.start_sec as u32));
                let bx2 = boundary(hl.end_sec).max(bx1 + 4.0).min(plot.right());
                let band =
                    Rect::from_min_max(Pos2::new(bx1, plot.top()), Pos2::new(bx2, plot.bottom()));
                painter.rect_filled(band, Rounding::ZERO, palette::tint(gold, 30));
                draw_dashed_line(
                    painter,
                    Pos2::new(bx1, plot.top()),
                    Pos2::new(bx1, plot.bottom()),
                    Stroke::new(1.0, palette::tint(gold, 140)),
                    3.0,
                    3.0,
                );
                draw_dashed_line(
                    painter,
                    Pos2::new(bx2, plot.top()),
                    Pos2::new(bx2, plot.bottom()),
                    Stroke::new(1.0, palette::tint(gold, 140)),
                    3.0,
                    3.0,
                );

                let tag = match lang {
                    UiLang::Zh => format!(
                        "★ 最佳 {}s · {}–{}s (+{}杀)",
                        hl.window_sec,
                        hl.start_sec,
                        hl.end_sec,
                        hl.gain()
                    ),
                    UiLang::En => format!(
                        "★ Best {}s · {}–{}s (+{}k)",
                        hl.window_sec,
                        hl.start_sec,
                        hl.end_sec,
                        hl.gain()
                    ),
                };
                let galley = ui.fonts(|f| f.layout_no_wrap(tag, FontId::proportional(10.0), gold));
                let tw = galley.size().x + 12.0;
                let th = 18.0;
                let px = ((bx1 + bx2) * 0.5 - tw * 0.5)
                    .clamp(plot.left(), (plot.right() - tw).max(plot.left()));
                let py = (plot.top() - th - 4.0).max(rect.top() + 3.0);
                let pill_rect = Rect::from_min_size(Pos2::new(px, py), Vec2::new(tw, th));
                painter.rect_filled(pill_rect, Rounding::same(9.0), palette::tint(gold, 46));
                painter.rect_stroke(
                    pill_rect,
                    Rounding::same(9.0),
                    Stroke::new(1.0, palette::tint(gold, 132)),
                );
                painter.galley(
                    Pos2::new(
                        pill_rect.left() + 6.0,
                        pill_rect.center().y - galley.size().y * 0.5,
                    ),
                    galley,
                    gold,
                );
            }
        }
    }
}
