//! Tab 5 —— 局内逐发时序波形与全字段详情表（`src/gui/tabs/timeline.rs`）。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{self, *};

use crate::gui::app::{TabSharedContext, TelemetryTab};
use crate::gui::tabs::*;
use crate::gui::theme::palette;
use crate::gui::widgets::*;
use crate::types::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimelineYAxis {
    TotalTimeMs,
    RadialError,
    LandingRatio,
    PreClickDrift,
    FlickAngleDeg,
}

impl TimelineYAxis {
    fn label(self) -> &'static str {
        match self {
            Self::TotalTimeMs => "四段总耗时 (ms)",
            Self::RadialError => "径向误差 r_norm (R)",
            Self::LandingRatio => "着陆比 (ratio)",
            Self::PreClickDrift => "点击前12ms漂移 (R)",
            Self::FlickAngleDeg => "拉枪幅度 (°)",
        }
    }

    fn extract(self, s: &ShotEventRecord) -> f32 {
        match self {
            Self::TotalTimeMs => {
                s.ttfm_ms + s.primary_flick_ms + s.micro_corr_ms + s.trigger_delay_ms
            }
            Self::RadialError => s.r_norm,
            Self::LandingRatio => s.landing_ratio,
            Self::PreClickDrift => s.pre_click_drift_norm,
            Self::FlickAngleDeg => s.flick_angle_deg,
        }
    }

    fn reference_line(self) -> Option<(f32, &'static str, Color32)> {
        match self {
            Self::TotalTimeMs => None,
            Self::RadialError => Some((1.0, "命中边界 r=1.0R", palette::AMBER)),
            Self::LandingRatio => Some((1.0, "理想着陆 1.0", palette::CYAN)),
            Self::PreClickDrift => Some((0.15, "牵拉警戒 0.15R", palette::RED)),
            Self::FlickAngleDeg => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShotSort {
    ByIdAsc,
    ByTotalTimeDesc,
    ByRadialErrorDesc,
    ByFlickAngleDesc,
}

impl ShotSort {
    fn label(self) -> &'static str {
        match self {
            Self::ByIdAsc => "按序号",
            Self::ByTotalTimeDesc => "按总耗时降序",
            Self::ByRadialErrorDesc => "按脱靶误差降序",
            Self::ByFlickAngleDesc => "按拉枪角度降序",
        }
    }
}

// ============================================================================
// Tab 5: 局内 60s 逐发时序波形图与全字段详情表 (Timeline & Shot Inspector)
// ============================================================================

pub(crate) struct TimelineInspectorTab {
    y_axis: TimelineYAxis,
    filter: ShotFilter,
    sort: ShotSort,
    time_window_sec: [f32; 2],
    decimate_waveform: bool,
}

impl Default for TimelineInspectorTab {
    fn default() -> Self {
        Self {
            y_axis: TimelineYAxis::TotalTimeMs,
            filter: ShotFilter::All,
            sort: ShotSort::ByIdAsc,
            time_window_sec: [0.0, 60.0],
            decimate_waveform: true,
        }
    }
}

impl TelemetryTab for TimelineInspectorTab {
    fn name(&self) -> &'static str {
        "5. Timeline & Inspector"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        // 上半部：局内 60 秒逐发时序图（支持时间区间缩放与大体积 Tracking 会话自适应抽稀）
        render_section_card(ui, "局内逐发时序波形图 (Shot-by-Shot Timeline)", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("纵轴指标:").size(12.0).color(palette::TEXT_SECONDARY));
                for mode in [
                    TimelineYAxis::TotalTimeMs,
                    TimelineYAxis::RadialError,
                    TimelineYAxis::LandingRatio,
                    TimelineYAxis::PreClickDrift,
                    TimelineYAxis::FlickAngleDeg,
                ] {
                    ui.selectable_value(&mut self.y_axis, mode, mode.label());
                }
                if report.shot_events.len() > 800 {
                    ui.add_space(8.0);
                    ui.checkbox(&mut self.decimate_waveform, "大样本包络抽稀渲染");
                }
            });
            ui.add_space(4.0);
            let max_dur = (report.session_meta.duration_sec as f32).max(10.0);
            if self.time_window_sec[1] > max_dur + 5.0 || self.time_window_sec[1] <= self.time_window_sec[0] {
                self.time_window_sec = [0.0, max_dur];
            }
            let start_t = self.time_window_sec[0];
            let end_min = (start_t + 1.0).min(max_dur);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("时间轴缩放窗口 (s):").size(11.5).color(palette::TEXT_SECONDARY));
                ui.add(
                    egui::Slider::new(&mut self.time_window_sec[0], 0.0..=(max_dur - 2.0).max(1.0))
                        .text("起点")
                        .fixed_decimals(1),
                );
                ui.add(
                    egui::Slider::new(&mut self.time_window_sec[1], end_min..=max_dur)
                        .text("终点")
                        .fixed_decimals(1),
                );
                if ui.small_button("全时段").clicked() {
                    self.time_window_sec = [0.0, max_dur];
                }
                if max_dur >= 60.0 {
                    if ui.small_button("前20s").clicked() {
                        self.time_window_sec = [0.0, 20.0];
                    }
                    if ui.small_button("中20s").clicked() {
                        self.time_window_sec = [20.0, 40.0];
                    }
                    if ui.small_button("后20s").clicked() {
                        self.time_window_sec = [40.0, max_dur];
                    }
                }
            });
            ui.add_space(6.0);
            self.draw_timeline_chart(ui, report, ctx_state);
        });

        ui.add_space(10.0);

        // 下半部：全字段逐发详情表
        render_section_card(ui, "全字段逐发详情表 (Shot Events Inspector)", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("筛选:").size(12.0).color(palette::TEXT_SECONDARY));
                for f in [
                    ShotFilter::All,
                    ShotFilter::HitsOnly,
                    ShotFilter::MissesOnly,
                    ShotFilter::OvershootOnly,
                    ShotFilter::UndershootOnly,
                    ShotFilter::HighClickDrift,
                ] {
                    ui.selectable_value(&mut self.filter, f, f.label());
                }
                ui.add_space(14.0);
                ui.label(RichText::new("排序:").size(12.0).color(palette::TEXT_SECONDARY));
                for s in [
                    ShotSort::ByIdAsc,
                    ShotSort::ByTotalTimeDesc,
                    ShotSort::ByRadialErrorDesc,
                    ShotSort::ByFlickAngleDesc,
                ] {
                    ui.selectable_value(&mut self.sort, s, s.label());
                }
            });
            ui.add_space(6.0);

            let mut rows: Vec<&ShotEventRecord> = report
                .shot_events
                .iter()
                .filter(|s| self.filter.matches(s))
                .collect();

            match self.sort {
                ShotSort::ByIdAsc => rows.sort_by_key(|s| s.shot_id),
                ShotSort::ByTotalTimeDesc => rows.sort_by(|a, b| {
                    let ta = a.ttfm_ms + a.primary_flick_ms + a.micro_corr_ms + a.trigger_delay_ms;
                    let tb = b.ttfm_ms + b.primary_flick_ms + b.micro_corr_ms + b.trigger_delay_ms;
                    tb.total_cmp(&ta)
                }),
                ShotSort::ByRadialErrorDesc => {
                    rows.sort_by(|a, b| b.r_norm.total_cmp(&a.r_norm))
                }
                ShotSort::ByFlickAngleDesc => {
                    rows.sort_by(|a, b| b.flick_angle_deg.total_cmp(&a.flick_angle_deg))
                }
            }

            ui.label(
                RichText::new(format!(
                    "匹配 {} / {} 发记录",
                    rows.len(),
                    report.shot_events.len()
                ))
                .size(11.0)
                .color(palette::TEXT_MUTED),
            );
            ui.add_space(4.0);

            egui::ScrollArea::both()
                .id_source("shot_events_table_scroll")
                .max_height(340.0)
                .show(ui, |ui| {
                    egui::Grid::new("shot_events_detail_grid")
                        .striped(true)
                        .spacing([10.0, 5.0])
                        .show(ui, |ui| {
                            for h in [
                                "#",
                                "时间(s)",
                                "结果",
                                "(u, v, r)",
                                "靶距/半径(cm)",
                                "拉枪角(°)",
                                "方向",
                                "着陆类型(比例)",
                                "TTFM",
                                "主拉枪",
                                "微调",
                                "扳机",
                                "总耗时",
                                "路径效率",
                                "点击漂移",
                                "定位",
                            ] {
                                ui.label(
                                    RichText::new(h).size(11.0).strong().color(palette::CYAN),
                                );
                            }
                            ui.end_row();

                            for shot in rows.iter().copied().take(600) {
                                let is_sel = *ctx_state.selected_shot_id == Some(shot.shot_id);
                                let total_ms = shot.ttfm_ms
                                    + shot.primary_flick_ms
                                    + shot.micro_corr_ms
                                    + shot.trigger_delay_ms;

                                let id_color = if is_sel {
                                    palette::GOLD
                                } else {
                                    palette::TEXT_PRIMARY
                                };
                                ui.label(
                                    RichText::new(if is_sel {
                                        format!("▶ {}", shot.shot_id)
                                    } else {
                                        format!("{}", shot.shot_id)
                                    })
                                    .strong()
                                    .color(id_color),
                                );

                                ui.label(format!("{:.2}", shot.t_ms / 1000.0));

                                ui.label(
                                    RichText::new(if shot.is_hit { "HIT" } else { "MISS" })
                                        .strong()
                                        .color(if shot.is_hit {
                                            palette::GREEN
                                        } else {
                                            palette::RED
                                        }),
                                );

                                ui.label(format!(
                                    "({:+.2}, {:+.2}, {:.2})",
                                    shot.u_norm, shot.v_norm, shot.r_norm
                                ));
                                ui.label(format!(
                                    "{:.0}/{:.1}",
                                    shot.target_dist_cm, shot.target_radius_cm
                                ));
                                ui.label(format!("{:.1}°", shot.flick_angle_deg));
                                ui.label(&shot.direction_sector);

                                ui.label(
                                    RichText::new(format!(
                                        "{} ({:.2})",
                                        short_landing_label(&shot.landing_type),
                                        shot.landing_ratio
                                    ))
                                    .color(landing_type_color(&shot.landing_type)),
                                );

                                ui.label(format!("{:.0}", shot.ttfm_ms));
                                ui.label(format!("{:.0}", shot.primary_flick_ms));
                                ui.label(format!("{:.0}", shot.micro_corr_ms));
                                ui.label(format!("{:.0}", shot.trigger_delay_ms));
                                ui.label(
                                    RichText::new(format!("{:.0}ms", total_ms))
                                        .strong()
                                        .color(palette::TEXT_PRIMARY),
                                );
                                ui.label(format!("{:.1}%", shot.path_eff * 100.0));
                                ui.label(
                                    RichText::new(format!("{:.3}R", shot.pre_click_drift_norm))
                                        .color(if shot.pre_click_drift_norm > 0.15 {
                                            palette::RED
                                        } else {
                                            palette::TEXT_SECONDARY
                                        }),
                                );

                                if ui.small_button("定位").clicked() {
                                    *ctx_state.selected_shot_id = Some(shot.shot_id);
                                    *ctx_state.requested_tab = Some(ActiveTabId::Heatmap);
                                }
                                ui.end_row();
                            }
                        });
                });
        });
    }
}

impl TimelineInspectorTab {
    fn draw_timeline_chart(
        &self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let width = ui.available_width().max(320.0);
        let height = 220.0;
        let (response, painter) = ui.allocate_painter(Vec2::new(width, height), Sense::click());
        let rect = response.rect;

        painter.rect_filled(rect, Rounding::same(8.0), Color32::from_rgb(14, 18, 26));
        painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

        let plot_rect = Rect::from_min_max(
            Pos2::new(rect.min.x + 54.0, rect.min.y + 16.0),
            Pos2::new(rect.max.x - 18.0, rect.max.y - 32.0),
        );

        if report.shot_events.is_empty() {
            painter.text(
                plot_rect.center(),
                Align2::CENTER_CENTER,
                "暂无逐发事件数据",
                FontId::proportional(13.0),
                palette::TEXT_MUTED,
            );
            return;
        }

        let full_dur = (report.session_meta.duration_sec as f32)
            .max(
                report
                    .shot_events
                    .iter()
                    .map(|s| (s.t_ms / 1000.0) as f32)
                    .fold(10.0_f32, f32::max),
            )
            .max(1.0);
        let x_min = self.time_window_sec[0].clamp(0.0, full_dur - 0.5);
        let x_max = self.time_window_sec[1].clamp(x_min + 0.5, full_dur);

        // 仅收集当前时间窗口且符合筛选条件的事件
        let mut window_shots: Vec<&ShotEventRecord> = report
            .shot_events
            .iter()
            .filter(|s| {
                let ts = (s.t_ms / 1000.0) as f32;
                ts >= x_min && ts <= x_max && self.filter.matches(s)
            })
            .collect();
        window_shots.sort_by(|a, b| a.t_ms.total_cmp(&b.t_ms));

        let mut y_max = window_shots
            .iter()
            .map(|s| self.y_axis.extract(s))
            .fold(0.5_f32, f32::max)
            * 1.12;
        if let Some((ref_v, _, _)) = self.y_axis.reference_line() {
            y_max = y_max.max(ref_v * 1.25);
        }
        let y_min = 0.0_f32;

        let to_screen = |t_sec: f32, yv: f32| -> Pos2 {
            let tx = ((t_sec - x_min) / (x_max - x_min).max(1e-4)).clamp(0.0, 1.0);
            let ty = ((yv - y_min) / (y_max - y_min).max(1e-4)).clamp(0.0, 1.0);
            Pos2::new(
                plot_rect.min.x + tx * plot_rect.width(),
                plot_rect.max.y - ty * plot_rect.height(),
            )
        };

        draw_cartesian_grid(
            &painter,
            plot_rect,
            x_min,
            x_max,
            y_min,
            y_max,
            "对局时间 (s)",
            self.y_axis.label(),
        );

        // 连续跟靶 / 无击杀场景（光束武器逐 tick 间隔 ~10ms/20ms 或低耗时）自动提示：避免被误读为单发点击反应耗时
        if matches!(self.y_axis, TimelineYAxis::TotalTimeMs) && !window_shots.is_empty() {
            let mut totals: Vec<f32> = window_shots.iter().map(|s| self.y_axis.extract(s)).collect();
            totals.sort_by(|a, b| a.total_cmp(b));
            let med = totals[totals.len() / 2];
            if (report.tracking_analysis.applicable && med < 35.0) || med < 5.0 {
                painter.text(
                    Pos2::new(plot_rect.min.x + 8.0, plot_rect.min.y + 6.0),
                    Align2::LEFT_TOP,
                    format!(
                        "连续跟靶/光束武器：逐 tick 间隔中位 {:.1} ms（非单发点击反应耗时）· 建议切换 r_norm / 拉枪幅度纵轴",
                        med
                    ),
                    FontId::proportional(10.0),
                    palette::TEXT_MUTED,
                );
            }
        }

        // 阈值参考线
        if let Some((ref_v, ref_lbl, ref_col)) = self.y_axis.reference_line() {
            let y_ref = to_screen(x_min, ref_v).y;
            draw_dashed_line(
                &painter,
                Pos2::new(plot_rect.min.x, y_ref),
                Pos2::new(plot_rect.max.x, y_ref),
                Stroke::new(1.4, ref_col),
                6.0,
                4.0,
            );
            painter.text(
                Pos2::new(plot_rect.max.x - 4.0, y_ref - 4.0),
                Align2::RIGHT_BOTTOM,
                ref_lbl,
                FontId::proportional(10.0),
                ref_col,
            );
        }

        // 大体积 Tracking 会话（如 Whisphere 3003 条、SmoothBot 4788 条）自适应抽稀预算
        let n_win = window_shots.len();
        let stride = if self.decimate_waveform && n_win > 600 {
            (n_win / 500).max(1)
        } else {
            1
        };

        let mut prev_pt: Option<Pos2> = None;
        for (idx, shot) in window_shots.iter().enumerate() {
            let is_sel = *ctx_state.selected_shot_id == Some(shot.shot_id);
            if stride > 1 && idx % stride != 0 && !is_sel {
                continue;
            }
            let pt = to_screen((shot.t_ms / 1000.0) as f32, self.y_axis.extract(shot));
            if let Some(pp) = prev_pt {
                painter.line_segment(
                    [pp, pt],
                    Stroke::new(1.1, Color32::from_rgba_unmultiplied(148, 163, 184, 95)),
                );
            }
            prev_pt = Some(pt);
        }

        // 散点与交互
        let hover_pos = response.hover_pos();
        let mut hovered_shot: Option<&ShotEventRecord> = None;
        let mut best_dist = 10.0_f32;

        for (idx, shot) in window_shots.iter().enumerate() {
            let is_sel = *ctx_state.selected_shot_id == Some(shot.shot_id);
            if stride > 1 && idx % stride != 0 && !is_sel {
                continue;
            }
            let pt = to_screen((shot.t_ms / 1000.0) as f32, self.y_axis.extract(shot));
            let col = if shot.is_hit {
                palette::GREEN
            } else {
                palette::RED
            };
            let r = if is_sel { 5.6 } else { 3.3 };
            painter.circle_filled(pt, r, col);
            if is_sel {
                painter.circle_stroke(pt, r + 3.0, Stroke::new(2.0, palette::GOLD));
            }

            if let Some(hp) = hover_pos {
                let d = hp.distance(pt);
                if d < best_dist {
                    best_dist = d;
                    hovered_shot = Some(shot);
                }
            }
        }

        if response.clicked() {
            if let Some(shot) = hovered_shot {
                *ctx_state.selected_shot_id = Some(shot.shot_id);
            }
        }
        if let Some(shot) = hovered_shot {
            response.on_hover_ui_at_pointer(|ui| {
                render_shot_tooltip(ui, shot);
            });
        }
    }
}
