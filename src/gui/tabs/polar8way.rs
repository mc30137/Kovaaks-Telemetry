//! Tab 2 —— 八方向极坐标雷达与各向异性矩阵（`src/gui/tabs/polar8way.rs`）。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{self, *};

use crate::gui::app::{TabSharedContext, TelemetryTab};
use crate::gui::data::*;
use crate::gui::theme::palette;
use crate::gui::widgets::*;
use crate::types::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PolarMetric {
    Accuracy,
    Overshoot,
    Undershoot,
    PeakVel,
    PathEff,
    SampleCount,
}

impl PolarMetric {
    fn label(self) -> &'static str {
        match self {
            Self::Accuracy => "命中率 (%)",
            Self::Overshoot => "过冲率 (%)",
            Self::Undershoot => "不足率 (%)",
            Self::PeakVel => "峰值角速度 (°/s)",
            Self::PathEff => "路径效率 (%)",
            Self::SampleCount => "样本分布 (发)",
        }
    }

    fn color(self) -> Color32 {
        match self {
            Self::Accuracy => palette::GREEN,
            Self::Overshoot => palette::RED,
            Self::Undershoot => palette::AMBER,
            Self::PeakVel => palette::CYAN,
            Self::PathEff => palette::VIOLET,
            Self::SampleCount => palette::TEAL,
        }
    }

    fn extract(self, s: &DirectionalSectorStats) -> f32 {
        match self {
            Self::Accuracy => s.acc_pct,
            Self::Overshoot => s.overshoot_pct,
            Self::Undershoot => s.undershoot_pct,
            Self::PeakVel => s.avg_peak_vel,
            Self::PathEff => s.path_eff * 100.0,
            Self::SampleCount => s.count as f32,
        }
    }

    fn fixed_max(self) -> Option<f32> {
        match self {
            Self::Accuracy | Self::Overshoot | Self::Undershoot | Self::PathEff => Some(100.0),
            Self::PeakVel | Self::SampleCount => None,
        }
    }
}

/// 跟枪八方向极坐标雷达指标（按目标瞬时屏幕运动方向划分）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrackingPolarMetric {
    TimeOnTarget,
    VelocityGain,
    RmseDeg,
    LagPct,
    LeadPct,
    DurationSec,
}

impl TrackingPolarMetric {
    fn label(self) -> &'static str {
        match self {
            Self::TimeOnTarget => "在靶率 (%)",
            Self::VelocityGain => "速度增益 (x)",
            Self::RmseDeg => "稳态 RMSE (°)",
            Self::LagPct => "滞后率 (%)",
            Self::LeadPct => "超前率 (%)",
            Self::DurationSec => "样本时长 (s)",
        }
    }

    fn color(self) -> Color32 {
        match self {
            Self::TimeOnTarget => palette::GREEN,
            Self::VelocityGain => palette::CYAN,
            Self::RmseDeg => palette::RED,
            Self::LagPct => palette::AMBER,
            Self::LeadPct => palette::ORANGE,
            Self::DurationSec => palette::TEAL,
        }
    }

    fn extract(self, s: &TrackingDirectionalSectorStats) -> f32 {
        match self {
            Self::TimeOnTarget => s.time_on_target_pct,
            Self::VelocityGain => s.velocity_gain_mean,
            Self::RmseDeg => s.rmse_deg,
            Self::LagPct => s.lag_pct,
            Self::LeadPct => s.lead_pct,
            Self::DurationSec => s.duration_sec,
        }
    }

    fn fixed_max(self) -> Option<f32> {
        match self {
            Self::TimeOnTarget | Self::LagPct | Self::LeadPct => Some(100.0),
            Self::VelocityGain | Self::RmseDeg | Self::DurationSec => None,
        }
    }

    fn unit(self) -> &'static str {
        match self {
            Self::TimeOnTarget | Self::LagPct | Self::LeadPct => "%",
            Self::VelocityGain => "x",
            Self::RmseDeg => "°",
            Self::DurationSec => "s",
        }
    }
}

fn tracking_direction_zh(dir: &str) -> &'static str {
    match dir {
        "E" => "目标右移",
        "NE" => "目标右上移",
        "N" => "目标上移",
        "NW" => "目标左上移",
        "W" => "目标左移",
        "SW" => "目标左下移",
        "S" => "目标下移",
        "SE" => "目标右下移",
        _ => "目标移动",
    }
}

// ============================================================================
// Tab 2: 八方向极坐标雷达与各向异性矩阵 (8-Way Polar & Anisotropy Matrix)
// ============================================================================

pub(crate) struct Polar8WayTab {
    selected_metric: PolarMetric,
    overlay_over_under: bool,
    tracking_metric: TrackingPolarMetric,
    tracking_overlay_lag_lead: bool,
    /// 同时具备点击甩枪与跟枪八方向数据时的视图偏好
    prefer_tracking_polar_when_both: bool,
}

impl Default for Polar8WayTab {
    fn default() -> Self {
        Self {
            selected_metric: PolarMetric::Accuracy,
            overlay_over_under: false,
            tracking_metric: TrackingPolarMetric::TimeOnTarget,
            tracking_overlay_lag_lead: false,
            prefer_tracking_polar_when_both: false,
        }
    }
}

impl TelemetryTab for Polar8WayTab {
    fn name(&self) -> &'static str {
        "2. 8-Way Polar & Matrix"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        _ctx_state: &mut TabSharedContext<'_>,
    ) {
        if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
            render_backfill_warning_banner(
                ui,
                "RawInput 离线回填模式说明 (8 方向极坐标与各向异性矩阵)",
                "本局无 3D 靶面落点 (u_norm/v_norm=0)，但 8 方向拉枪扇区、峰值角速度、路径直度效率与过冲/不足率均由真实 1000Hz/125Hz RawInput 鼠标轨迹与官方命中事件解算，可正常参考。",
            );
            ui.add_space(8.0);
        }
        let aniso = &report.directional_anisotropy_8way;
        let sectors: [(&str, f32, &DirectionalSectorStats); 8] = [
            ("E", 0.0, &aniso.e),
            ("NE", 45.0, &aniso.ne),
            ("N", 90.0, &aniso.n),
            ("NW", 135.0, &aniso.nw),
            ("W", 180.0, &aniso.w),
            ("SW", 225.0, &aniso.sw),
            ("S", 270.0, &aniso.s),
            ("SE", 315.0, &aniso.se),
        ];

        let has_click_aniso = sectors.iter().any(|(_, _, s)| s.count > 0);
        let has_tracking_aniso = report.tracking_analysis.directional_8way.is_some();
        let is_tracking_primary = is_continuous_beam_tracking(report)
            || (report.tracking_analysis.applicable && !has_click_aniso);

        if has_click_aniso && has_tracking_aniso && !is_tracking_primary {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("分析视图模式:")
                        .size(12.0)
                        .color(palette::TEXT_SECONDARY),
                );
                ui.selectable_value(
                    &mut self.prefer_tracking_polar_when_both,
                    false,
                    "甩枪八方向",
                );
                ui.selectable_value(
                    &mut self.prefer_tracking_polar_when_both,
                    true,
                    "跟枪八方向",
                );
            });
            ui.add_space(6.0);
        }

        let show_tracking_mode = is_tracking_primary
            || (has_click_aniso && has_tracking_aniso && self.prefer_tracking_polar_when_both);

        if show_tracking_mode {
            self.render_tracking_polar_view(ui, report);
            return;
        }

        ui.columns(2, |cols| {
            // 左侧：八方向极坐标雷达图
            render_section_card(&mut cols[0], "八方向极坐标雷达图 (8-Way Polar Radar)", |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(
                        &mut self.overlay_over_under,
                        "双层叠加对比 (Overshoot% 红 vs Undershoot% 琥珀)",
                    );
                });
                ui.add_space(4.0);

                if !self.overlay_over_under {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                        for m in [
                            PolarMetric::Accuracy,
                            PolarMetric::Overshoot,
                            PolarMetric::Undershoot,
                            PolarMetric::PeakVel,
                            PolarMetric::PathEff,
                            PolarMetric::SampleCount,
                        ] {
                            let active = self.selected_metric == m;
                            if ui
                                .selectable_label(
                                    active,
                                    RichText::new(m.label()).size(11.5).color(if active {
                                        m.color()
                                    } else {
                                        palette::TEXT_SECONDARY
                                    }),
                                )
                                .clicked()
                            {
                                self.selected_metric = m;
                            }
                        }
                    });
                } else {
                    ui.horizontal(|ui| {
                        render_legend_dot(ui, palette::RED, "过冲率 Overshoot%");
                        render_legend_dot(ui, palette::AMBER, "不足率 Undershoot%");
                    });
                }

                ui.add_space(6.0);
                self.draw_polar_radar(ui, &sectors);
            });

            // 右侧：八方向全指标对比矩阵表 & 弱项诊断
            cols[1].vertical(|ui| {
                render_section_card(ui, "八方向全指标对比矩阵 (Directional Anisotropy Matrix)", |ui| {
                    draw_anisotropy_table(ui, &sectors);
                });

                ui.add_space(10.0);

                render_section_card(ui, "各向异性弱项自动诊断", |ui| {
                    draw_anisotropy_diagnosis(ui, &sectors);
                });
            });
        });
    }
}

impl Polar8WayTab {
    fn draw_polar_radar(
        &self,
        ui: &mut egui::Ui,
        sectors: &[(&str, f32, &DirectionalSectorStats); 8],
    ) {
        let avail = ui.available_width().clamp(300.0, 520.0);
        let (response, painter) = ui.allocate_painter(Vec2::splat(avail), Sense::hover());
        let rect = response.rect;
        let center = rect.center();
        let radius = avail * 0.36;

        painter.rect_filled(rect, Rounding::same(8.0), Color32::from_rgb(14, 18, 26));
        painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

        // 4 层同心网格环
        let grid_stroke = Stroke::new(0.8, Color32::from_rgba_unmultiplied(100, 116, 139, 75));
        for ring in 1..=4 {
            let r = radius * (ring as f32 / 4.0);
            painter.circle_stroke(center, r, grid_stroke);
        }

        // 8 条放射轴与方向名
        for &(name, deg, _) in sectors {
            let rad = deg.to_radians();
            let end = Pos2::new(center.x + rad.cos() * radius, center.y - rad.sin() * radius);
            painter.line_segment([center, end], grid_stroke);

            let lbl_pos = Pos2::new(
                center.x + rad.cos() * (radius + 20.0),
                center.y - rad.sin() * (radius + 20.0),
            );
            painter.text(
                lbl_pos,
                Align2::CENTER_CENTER,
                name,
                FontId::proportional(12.0),
                palette::TEXT_PRIMARY,
            );
        }

        if self.overlay_over_under {
            let max_val = sectors
                .iter()
                .map(|(_, _, s)| s.overshoot_pct.max(s.undershoot_pct))
                .fold(20.0_f32, f32::max)
                .min(100.0);
            let scale_max = ((max_val / 10.0).ceil() * 10.0).clamp(20.0, 100.0);

            draw_radar_ring_scale_labels(&painter, center, radius, scale_max, "%");

            let over_vals: [f32; 8] = std::array::from_fn(|i| sectors[i].2.overshoot_pct);
            let under_vals: [f32; 8] = std::array::from_fn(|i| sectors[i].2.undershoot_pct);

            draw_radar_polygon(&painter, center, radius, scale_max, &over_vals, palette::RED);
            draw_radar_polygon(&painter, center, radius, scale_max, &under_vals, palette::AMBER);
        } else {
            let vals: [f32; 8] =
                std::array::from_fn(|i| self.selected_metric.extract(sectors[i].2));
            let scale_max = self.selected_metric.fixed_max().unwrap_or_else(|| {
                let m = vals.iter().copied().fold(1.0_f32, f32::max);
                (m * 1.15).max(1.0)
            });
            let unit = match self.selected_metric {
                PolarMetric::PeakVel => "°/s",
                PolarMetric::SampleCount => "",
                _ => "%",
            };
            draw_radar_ring_scale_labels(&painter, center, radius, scale_max, unit);
            draw_radar_polygon(
                &painter,
                center,
                radius,
                scale_max,
                &vals,
                self.selected_metric.color(),
            );
        }

        // 悬停最近方向提示
        if let Some(hp) = response.hover_pos() {
            let v = hp - center;
            if v.length() > 10.0 && v.length() <= radius + 35.0 {
                let mut deg = (-v.y).atan2(v.x).to_degrees();
                if deg < 0.0 {
                    deg += 360.0;
                }
                let idx = (((deg + 22.5) / 45.0).floor() as usize) % 8;
                let (dir_name, _, st) = sectors[idx];
                response.on_hover_ui_at_pointer(|ui| {
                    ui.label(
                        RichText::new(format!("方向 {}  (样本 {} 发)", dir_name, st.count))
                            .strong()
                            .color(palette::CYAN),
                    );
                    ui.label(format!("命中率: {:.1}%", st.acc_pct));
                    ui.label(format!(
                        "过冲: {:.1}%  |  不足: {:.1}%",
                        st.overshoot_pct, st.undershoot_pct
                    ));
                    ui.label(format!("峰值角速度: {:.1} °/s", st.avg_peak_vel));
                    ui.label(format!("路径直度效率: {:.1}%", st.path_eff * 100.0));
                });
            }
        }
    }
    fn draw_tracking_polar_radar(
        &self,
        ui: &mut egui::Ui,
        sectors: &[(&str, f32, &TrackingDirectionalSectorStats); 8],
    ) {
        let avail = ui.available_width().clamp(300.0, 520.0);
        let (response, painter) = ui.allocate_painter(Vec2::splat(avail), Sense::hover());
        let rect = response.rect;
        let center = rect.center();
        let radius = avail * 0.36;

        painter.rect_filled(rect, Rounding::same(8.0), Color32::from_rgb(14, 18, 26));
        painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

        // 4 层同心网格环
        let grid_stroke = Stroke::new(0.8, Color32::from_rgba_unmultiplied(100, 116, 139, 75));
        for ring in 1..=4 {
            let r = radius * (ring as f32 / 4.0);
            painter.circle_stroke(center, r, grid_stroke);
        }

        // 8 条放射轴与方向名
        for &(name, deg, _) in sectors {
            let rad = deg.to_radians();
            let end = Pos2::new(center.x + rad.cos() * radius, center.y - rad.sin() * radius);
            painter.line_segment([center, end], grid_stroke);

            let lbl_pos = Pos2::new(
                center.x + rad.cos() * (radius + 20.0),
                center.y - rad.sin() * (radius + 20.0),
            );
            painter.text(
                lbl_pos,
                Align2::CENTER_CENTER,
                name,
                FontId::proportional(12.0),
                palette::TEXT_PRIMARY,
            );
        }

        if self.tracking_overlay_lag_lead {
            let max_val = sectors
                .iter()
                .map(|(_, _, s)| s.lag_pct.max(s.lead_pct))
                .fold(20.0_f32, f32::max)
                .min(100.0);
            let scale_max = ((max_val / 10.0).ceil() * 10.0).clamp(20.0, 100.0);

            draw_radar_ring_scale_labels(&painter, center, radius, scale_max, "%");

            let lag_vals: [f32; 8] = std::array::from_fn(|i| sectors[i].2.lag_pct);
            let lead_vals: [f32; 8] = std::array::from_fn(|i| sectors[i].2.lead_pct);

            draw_radar_polygon(&painter, center, radius, scale_max, &lag_vals, palette::AMBER);
            draw_radar_polygon(&painter, center, radius, scale_max, &lead_vals, palette::RED);
        } else {
            let vals: [f32; 8] =
                std::array::from_fn(|i| self.tracking_metric.extract(sectors[i].2));
            let scale_max = self.tracking_metric.fixed_max().unwrap_or_else(|| {
                let m = vals.iter().copied().fold(0.0_f32, f32::max);
                match self.tracking_metric {
                    TrackingPolarMetric::VelocityGain => (m * 1.15).max(1.5),
                    _ => (m * 1.15).max(1.0),
                }
            });

            // 速度增益模式专属 1.0x 理想同步参考环
            if self.tracking_metric == TrackingPolarMetric::VelocityGain && scale_max > 1.0 {
                let sync_r = radius * (1.0 / scale_max);
                draw_dashed_circle(
                    &painter,
                    center,
                    sync_r,
                    Stroke::new(1.2, palette::GREEN.linear_multiply(0.85)),
                    48,
                );
                painter.text(
                    Pos2::new(center.x - 4.0, center.y - sync_r),
                    Align2::RIGHT_BOTTOM,
                    "1.0x 同步",
                    FontId::proportional(9.5),
                    palette::GREEN,
                );
            }

            draw_radar_ring_scale_labels(
                &painter,
                center,
                radius,
                scale_max,
                self.tracking_metric.unit(),
            );
            draw_radar_polygon(
                &painter,
                center,
                radius,
                scale_max,
                &vals,
                self.tracking_metric.color(),
            );
        }

        // 悬停最近方向提示
        if let Some(hp) = response.hover_pos() {
            let v = hp - center;
            if v.length() > 10.0 && v.length() <= radius + 35.0 {
                let mut deg = (-v.y).atan2(v.x).to_degrees();
                if deg < 0.0 {
                    deg += 360.0;
                }
                let idx = (((deg + 22.5) / 45.0).floor() as usize) % 8;
                let (dir_name, _, st) = sectors[idx];
                response.on_hover_ui_at_pointer(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} ({})  •  {:.2}s ({} 帧)",
                            dir_name,
                            tracking_direction_zh(dir_name),
                            st.duration_sec,
                            st.sample_frames
                        ))
                        .strong()
                        .color(palette::CYAN),
                    );
                    ui.label(format!("在靶率: {:.1}%", st.time_on_target_pct));
                    ui.label(format!("速度增益: {:.2}x", st.velocity_gain_mean));
                    ui.label(format!("稳态 RMSE: {:.2}°", st.rmse_deg));
                    ui.label(format!(
                        "滞后率: {:.1}%  |  超前率: {:.1}%",
                        st.lag_pct, st.lead_pct
                    ));
                    ui.label(format!("目标均速: {:.1} °/s", st.avg_target_speed_deg_s));
                });
            }
        }
    }

    fn render_tracking_polar_view(&mut self, ui: &mut egui::Ui, report: &AiCoachSessionReport) {
        let Some(ref tr_aniso) = report.tracking_analysis.directional_8way else {
            // 兼容 2026-11-28 之前落盘的旧版跟枪存档（未包含 directional_8way 字段）
            render_section_card(ui, "跟枪八方向动力学（兼容旧版存档提示）", |ui| {
                ui.label(
                    RichText::new("旧版跟枪存档未记录按目标运动方向切分的八方向字段；新对局将自动采集并展示八方向在靶率、速度增益与滞后/超前分布。")
                        .size(12.5)
                        .color(palette::AMBER),
                );
                ui.add_space(10.0);
                let tr = &report.tracking_analysis;
                if tr.applicable {
                    ui.columns(4, |cols| {
                        render_kpi_card(
                            &mut cols[0],
                            "整局在靶率",
                            &format!("{:.1}%", tr.time_on_target_pct),
                            "r_norm ≤ 1.0 帧占比",
                            palette::GREEN,
                        );
                        render_kpi_card(
                            &mut cols[1],
                            "速度增益均值",
                            &format!("{:.3}x", tr.velocity_gain_mean),
                            "1.0x 为完全同步",
                            palette::CYAN,
                        );
                        render_kpi_card(
                            &mut cols[2],
                            "稳态误差 RMSE",
                            &format!("{:.2}°", tr.steady_state_rmse_deg),
                            "角误差均方根",
                            palette::RED,
                        );
                        render_kpi_card(
                            &mut cols[3],
                            "变向反应延迟",
                            &format!("{:.1} ms", tr.reversal_reaction_latency_ms_avg),
                            "目标折返响应耗时",
                            palette::AMBER,
                        );
                    });
                }
            });
            return;
        };

        let sectors: [(&str, f32, &TrackingDirectionalSectorStats); 8] = [
            ("E", 0.0, &tr_aniso.e),
            ("NE", 45.0, &tr_aniso.ne),
            ("N", 90.0, &tr_aniso.n),
            ("NW", 135.0, &tr_aniso.nw),
            ("W", 180.0, &tr_aniso.w),
            ("SW", 225.0, &tr_aniso.sw),
            ("S", 270.0, &tr_aniso.s),
            ("SE", 315.0, &tr_aniso.se),
        ];

        ui.columns(2, |cols| {
            // 左侧：跟枪八方向极坐标雷达图
            render_section_card(
                &mut cols[0],
                "跟枪八方向极坐标雷达图 (按目标移动方向)",
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(
                            &mut self.tracking_overlay_lag_lead,
                            "双层叠加对比 (滞后率% 琥珀 vs 超前率% 红)",
                        );
                    });
                    ui.add_space(4.0);

                    if !self.tracking_overlay_lag_lead {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                            for m in [
                                TrackingPolarMetric::TimeOnTarget,
                                TrackingPolarMetric::VelocityGain,
                                TrackingPolarMetric::RmseDeg,
                                TrackingPolarMetric::LagPct,
                                TrackingPolarMetric::LeadPct,
                                TrackingPolarMetric::DurationSec,
                            ] {
                                let active = self.tracking_metric == m;
                                if ui
                                    .selectable_label(
                                        active,
                                        RichText::new(m.label()).size(11.5).color(if active {
                                            m.color()
                                        } else {
                                            palette::TEXT_SECONDARY
                                        }),
                                    )
                                    .clicked()
                                {
                                    self.tracking_metric = m;
                                }
                            }
                        });
                    } else {
                        ui.horizontal(|ui| {
                            render_legend_dot(ui, palette::AMBER, "滞后率 (Gain < 0.85)");
                            render_legend_dot(ui, palette::RED, "超前率 (Gain > 1.15)");
                        });
                    }

                    ui.add_space(6.0);
                    self.draw_tracking_polar_radar(ui, &sectors);
                },
            );

            // 右侧：跟枪八方向动力学对比矩阵 + 自动诊断
            cols[1].vertical(|ui| {
                render_section_card(
                    ui,
                    "跟枪八方向动力学对比矩阵 (按目标运动方向)",
                    |ui| {
                        draw_tracking_anisotropy_table(ui, &sectors);
                    },
                );

                ui.add_space(10.0);

                render_section_card(ui, "跟枪方向各向异性自动诊断", |ui| {
                    draw_tracking_anisotropy_diagnosis(ui, &sectors);
                });
            });
        });
    }
}

fn draw_radar_ring_scale_labels(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    scale_max: f32,
    unit: &str,
) {
    for ring in [2, 4] {
        let frac = ring as f32 / 4.0;
        let val = scale_max * frac;
        let p = Pos2::new(center.x + 4.0, center.y - radius * frac);
        let formatted = if scale_max < 10.0 {
            format!("{:.2}{}", val, unit)
        } else if scale_max < 30.0 {
            format!("{:.1}{}", val, unit)
        } else {
            format!("{:.0}{}", val, unit)
        };
        painter.text(
            p,
            Align2::LEFT_BOTTOM,
            formatted,
            FontId::proportional(9.5),
            palette::TEXT_MUTED,
        );
    }
}

fn draw_radar_polygon(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    scale_max: f32,
    values: &[f32; 8],
    color: Color32,
) {
    let mut pts = [Pos2::ZERO; 8];
    for i in 0..8 {
        let deg = (i as f32) * 45.0;
        let rad = deg.to_radians();
        let norm = (values[i] / scale_max.max(1e-5)).clamp(0.0, 1.0);
        let r = radius * norm;
        pts[i] = Pos2::new(center.x + rad.cos() * r, center.y - rad.sin() * r);
    }

    // 用扇形三角剖分绘制半透明填充，避免凹多边形渲染异常
    let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 46);
    for i in 0..8 {
        let next = (i + 1) % 8;
        painter.add(Shape::convex_polygon(
            vec![center, pts[i], pts[next]],
            fill,
            Stroke::NONE,
        ));
    }

    // 轮廓线与顶点圆点
    for i in 0..8 {
        let next = (i + 1) % 8;
        painter.line_segment([pts[i], pts[next]], Stroke::new(2.0, color));
    }
    for p in pts {
        painter.circle_filled(p, 3.8, color);
        painter.circle_stroke(p, 3.8, Stroke::new(1.0, palette::BG_ROOT));
    }
}

fn draw_anisotropy_table(
    ui: &mut egui::Ui,
    sectors: &[(&str, f32, &DirectionalSectorStats); 8],
) {
    let min_acc_idx = sectors
        .iter()
        .enumerate()
        .filter(|(_, (_, _, s))| s.count > 0)
        .min_by(|a, b| a.1 .2.acc_pct.total_cmp(&b.1 .2.acc_pct))
        .map(|(i, _)| i);

    let max_over_idx = sectors
        .iter()
        .enumerate()
        .filter(|(_, (_, _, s))| s.count > 0)
        .max_by(|a, b| a.1 .2.overshoot_pct.total_cmp(&b.1 .2.overshoot_pct))
        .map(|(i, _)| i);

    egui::Grid::new("anisotropy_matrix_grid")
        .striped(true)
        .spacing([12.0, 7.0])
        .show(ui, |ui| {
            for h in [
                "方向",
                "样本数",
                "命中率",
                "过冲率",
                "不足率",
                "峰值速度(°/s)",
                "路径效率",
            ] {
                ui.label(RichText::new(h).size(11.5).strong().color(palette::CYAN));
            }
            ui.end_row();

            for (idx, (dir, _, st)) in sectors.iter().enumerate() {
                let is_worst_acc = min_acc_idx == Some(idx);
                let is_worst_over = max_over_idx == Some(idx);

                let dir_label = if is_worst_acc && is_worst_over {
                    format!("{} [!]", dir)
                } else if is_worst_acc {
                    format!("{} ↓", dir)
                } else if is_worst_over {
                    format!("{} ↑", dir)
                } else {
                    (*dir).to_string()
                };

                ui.label(
                    RichText::new(dir_label).strong().color(if is_worst_acc {
                        palette::RED
                    } else if is_worst_over {
                        palette::AMBER
                    } else {
                        palette::TEXT_PRIMARY
                    }),
                );

                ui.label(RichText::new(format!("{}", st.count)).color(palette::TEXT_SECONDARY));

                let acc_color = if is_worst_acc {
                    palette::RED
                } else if st.acc_pct >= 85.0 {
                    palette::GREEN
                } else {
                    palette::TEXT_PRIMARY
                };
                ui.label(
                    RichText::new(format!("{:.1}%", st.acc_pct))
                        .strong()
                        .color(acc_color),
                );

                let over_color = if is_worst_over {
                    palette::RED
                } else if st.overshoot_pct >= 35.0 {
                    palette::AMBER
                } else {
                    palette::TEXT_SECONDARY
                };
                ui.label(
                    RichText::new(format!("{:.1}%", st.overshoot_pct))
                        .strong()
                        .color(over_color),
                );

                ui.label(
                    RichText::new(format!("{:.1}%", st.undershoot_pct))
                        .color(palette::TEXT_SECONDARY),
                );
                ui.label(
                    RichText::new(format!("{:.0}", st.avg_peak_vel)).color(palette::CYAN),
                );
                ui.label(
                    RichText::new(format!("{:.1}%", st.path_eff * 100.0))
                        .color(palette::VIOLET),
                );
                ui.end_row();
            }
        });
}

fn draw_anisotropy_diagnosis(
    ui: &mut egui::Ui,
    sectors: &[(&str, f32, &DirectionalSectorStats); 8],
) {
    let valid: Vec<_> = sectors.iter().filter(|(_, _, s)| s.count > 0).collect();
    if valid.is_empty() {
        ui.label(RichText::new("暂无足够的方向样本数据。").color(palette::TEXT_MUTED));
        return;
    }

    let worst_acc = valid
        .iter()
        .min_by(|a, b| a.2.acc_pct.total_cmp(&b.2.acc_pct))
        .unwrap();
    let best_acc = valid
        .iter()
        .max_by(|a, b| a.2.acc_pct.total_cmp(&b.2.acc_pct))
        .unwrap();
    let worst_over = valid
        .iter()
        .max_by(|a, b| a.2.overshoot_pct.total_cmp(&b.2.overshoot_pct))
        .unwrap();
    let worst_eff = valid
        .iter()
        .min_by(|a, b| a.2.path_eff.total_cmp(&b.2.path_eff))
        .unwrap();

    ui.label(
        RichText::new(format!(
            "• 命中率最弱扇区：{} ({:.1}%, 样本 {} 发)，较最强方向 {} ({:.1}%) 低 {:.1} 个百分点。",
            worst_acc.0,
            worst_acc.2.acc_pct,
            worst_acc.2.count,
            best_acc.0,
            best_acc.2.acc_pct,
            best_acc.2.acc_pct - worst_acc.2.acc_pct
        ))
        .size(12.0)
        .color(palette::RED),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new(format!(
            "• 过冲最高发扇区：{} (过冲率 {:.1}%，峰值角速度 {:.0}°/s)。建议针对该方向练习减速刹车。",
            worst_over.0, worst_over.2.overshoot_pct, worst_over.2.avg_peak_vel
        ))
        .size(12.0)
        .color(palette::AMBER),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new(format!(
            "• 路径弯曲最明显方向：{} (路径直度 {:.1}%)。",
            worst_eff.0,
            worst_eff.2.path_eff * 100.0
        ))
        .size(12.0)
        .color(palette::TEXT_SECONDARY),
    );
}

/// 选取具备足够样本帧数的有效跟枪方向（优先 >= 25 帧，不足则回退 > 0 帧）
fn pick_valid_tracking_sectors<'a>(
    sectors: &'a [(&'a str, f32, &'a TrackingDirectionalSectorStats); 8],
) -> Vec<&'a (&'a str, f32, &'a TrackingDirectionalSectorStats)> {
    let substantial: Vec<_> = sectors
        .iter()
        .filter(|(_, _, s)| s.sample_frames >= 25)
        .collect();
    if !substantial.is_empty() {
        substantial
    } else {
        sectors
            .iter()
            .filter(|(_, _, s)| s.sample_frames > 0)
            .collect()
    }
}

fn draw_tracking_anisotropy_table(
    ui: &mut egui::Ui,
    sectors: &[(&str, f32, &TrackingDirectionalSectorStats); 8],
) {
    let valid_dirs = pick_valid_tracking_sectors(sectors);
    let min_tot_dir = valid_dirs
        .iter()
        .min_by(|a, b| a.2.time_on_target_pct.total_cmp(&b.2.time_on_target_pct))
        .map(|s| s.0);
    let max_rmse_dir = valid_dirs
        .iter()
        .max_by(|a, b| a.2.rmse_deg.total_cmp(&b.2.rmse_deg))
        .map(|s| s.0);

    egui::Grid::new("tracking_anisotropy_matrix_grid")
        .striped(true)
        .spacing([12.0, 7.0])
        .show(ui, |ui| {
            for h in [
                "目标方向",
                "时长(s)",
                "在靶率",
                "速度增益",
                "RMSE(°)",
                "滞后率",
                "超前率",
            ] {
                ui.label(RichText::new(h).size(11.5).strong().color(palette::CYAN));
            }
            ui.end_row();

            for &(dir, _, st) in sectors {
                if st.sample_frames == 0 {
                    ui.label(RichText::new(dir).color(palette::TEXT_MUTED));
                    for _ in 0..6 {
                        ui.label(RichText::new("—").color(palette::TEXT_MUTED));
                    }
                    ui.end_row();
                    continue;
                }

                let is_worst_tot = min_tot_dir == Some(dir);
                let is_worst_rmse = max_rmse_dir == Some(dir);
                let dir_label = if is_worst_tot && is_worst_rmse {
                    format!("{} [!]", dir)
                } else if is_worst_tot {
                    format!("{} ↓", dir)
                } else if is_worst_rmse {
                    format!("{} ↑", dir)
                } else {
                    dir.to_string()
                };

                ui.label(
                    RichText::new(dir_label).strong().color(if is_worst_tot {
                        palette::RED
                    } else if is_worst_rmse {
                        palette::AMBER
                    } else {
                        palette::TEXT_PRIMARY
                    }),
                );

                ui.label(
                    RichText::new(format!("{:.2}s", st.duration_sec))
                        .color(palette::TEXT_SECONDARY),
                );

                let tot_color = if is_worst_tot {
                    palette::RED
                } else if st.time_on_target_pct >= 55.0 {
                    palette::GREEN
                } else {
                    palette::TEXT_PRIMARY
                };
                ui.label(
                    RichText::new(format!("{:.1}%", st.time_on_target_pct))
                        .strong()
                        .color(tot_color),
                );

                let gain_color = if st.velocity_gain_mean == 0.0 {
                    palette::TEXT_MUTED
                } else if (st.velocity_gain_mean - 1.0).abs() <= 0.10 {
                    palette::GREEN
                } else if st.velocity_gain_mean < 0.85 {
                    palette::AMBER
                } else if st.velocity_gain_mean > 1.15 {
                    palette::RED
                } else {
                    palette::CYAN
                };
                ui.label(
                    RichText::new(format!("{:.2}x", st.velocity_gain_mean))
                        .strong()
                        .color(gain_color),
                );

                ui.label(
                    RichText::new(format!("{:.2}°", st.rmse_deg)).color(if is_worst_rmse {
                        palette::AMBER
                    } else {
                        palette::TEXT_PRIMARY
                    }),
                );
                ui.label(
                    RichText::new(format!("{:.1}%", st.lag_pct)).color(if st.lag_pct >= 45.0 {
                        palette::AMBER
                    } else {
                        palette::TEXT_SECONDARY
                    }),
                );
                ui.label(
                    RichText::new(format!("{:.1}%", st.lead_pct)).color(if st.lead_pct >= 45.0 {
                        palette::RED
                    } else {
                        palette::TEXT_SECONDARY
                    }),
                );
                ui.end_row();
            }
        });
}

fn draw_tracking_anisotropy_diagnosis(
    ui: &mut egui::Ui,
    sectors: &[(&str, f32, &TrackingDirectionalSectorStats); 8],
) {
    let valid = pick_valid_tracking_sectors(sectors);
    if valid.is_empty() {
        ui.label(RichText::new("暂无足够的目标运动方向跟靶样本。").color(palette::TEXT_MUTED));
        return;
    }

    let worst_tot = valid
        .iter()
        .min_by(|a, b| a.2.time_on_target_pct.total_cmp(&b.2.time_on_target_pct))
        .unwrap();
    let best_tot = valid
        .iter()
        .max_by(|a, b| a.2.time_on_target_pct.total_cmp(&b.2.time_on_target_pct))
        .unwrap();
    let worst_rmse = valid
        .iter()
        .max_by(|a, b| a.2.rmse_deg.total_cmp(&b.2.rmse_deg))
        .unwrap();

    ui.label(
        RichText::new(format!(
            "• 跟靶最弱方向：{} ({}，在靶率 {:.1}%，样本 {:.2}s)，较最强方向 {} ({:.1}%) 低 {:.1} 个百分点。",
            worst_tot.0,
            tracking_direction_zh(worst_tot.0),
            worst_tot.2.time_on_target_pct,
            worst_tot.2.duration_sec,
            best_tot.0,
            best_tot.2.time_on_target_pct,
            best_tot.2.time_on_target_pct - worst_tot.2.time_on_target_pct,
        ))
        .size(12.0)
        .color(palette::RED),
    );
    ui.add_space(4.0);

    let gain_valid: Vec<_> = valid
        .iter()
        .copied()
        .filter(|(_, _, s)| s.velocity_gain_mean > 0.0)
        .collect();
    if let (Some(slowest), Some(fastest)) = (
        gain_valid
            .iter()
            .min_by(|a, b| a.2.velocity_gain_mean.total_cmp(&b.2.velocity_gain_mean)),
        gain_valid
            .iter()
            .max_by(|a, b| a.2.velocity_gain_mean.total_cmp(&b.2.velocity_gain_mean)),
    ) {
        let mut notes = Vec::new();
        if slowest.2.velocity_gain_mean < 0.90 {
            notes.push(format!(
                "{} 偏滞后 (增益 {:.2}x，滞后帧 {:.1}%)",
                slowest.0, slowest.2.velocity_gain_mean, slowest.2.lag_pct
            ));
        }
        if fastest.2.velocity_gain_mean > 1.10 {
            notes.push(format!(
                "{} 偏超前 (增益 {:.2}x，超前帧 {:.1}%)",
                fastest.0, fastest.2.velocity_gain_mean, fastest.2.lead_pct
            ));
        }
        let gain_msg = if notes.is_empty() {
            format!(
                "• 速度匹配整体均衡：各方向速度增益处于 {:.2}x ~ {:.2}x 同步区间。",
                slowest.2.velocity_gain_mean, fastest.2.velocity_gain_mean
            )
        } else {
            format!("• 速度匹配偏差：{}。", notes.join("；"))
        };
        ui.label(RichText::new(gain_msg).size(12.0).color(palette::AMBER));
        ui.add_space(4.0);
    }

    ui.label(
        RichText::new(format!(
            "• 稳态抖动 / 偏差最大方向：{} ({}，RMSE {:.2}°，目标均速 {:.0}°/s)。",
            worst_rmse.0,
            tracking_direction_zh(worst_rmse.0),
            worst_rmse.2.rmse_deg,
            worst_rmse.2.avg_target_speed_deg_s,
        ))
        .size(12.0)
        .color(palette::TEXT_SECONDARY),
    );
}
