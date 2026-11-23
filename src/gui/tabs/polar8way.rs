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

// ============================================================================
// Tab 2: 八方向极坐标雷达与各向异性矩阵 (8-Way Polar & Anisotropy Matrix)
// ============================================================================

pub(crate) struct Polar8WayTab {
    selected_metric: PolarMetric,
    overlay_over_under: bool,
}

impl Default for Polar8WayTab {
    fn default() -> Self {
        Self {
            selected_metric: PolarMetric::Accuracy,
            overlay_over_under: false,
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
        painter.text(
            p,
            Align2::LEFT_BOTTOM,
            format!("{:.0}{}", val, unit),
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
