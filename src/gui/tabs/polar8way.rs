//! Tab 2 —— 八方向极坐标雷达与各向异性矩阵（`src/gui/tabs/polar8way.rs`）。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{self, *};

use crate::gui::app::{TabSharedContext, TelemetryTab};
use crate::gui::data::*;
use crate::gui::i18n::{tr, UiLang};
use crate::gui::theme::{palette, RichTextExt};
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
    fn label_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::Accuracy => tr(lang, "命中率 (%)", "Accuracy (%)"),
            Self::Overshoot => tr(lang, "过冲率 (%)", "Overshoot (%)"),
            Self::Undershoot => tr(lang, "不足率 (%)", "Undershoot (%)"),
            Self::PeakVel => tr(lang, "峰值角速度 (°/s)", "Peak Vel (°/s)"),
            Self::PathEff => tr(lang, "路径效率 (%)", "Path Eff (%)"),
            Self::SampleCount => tr(lang, "样本分布 (发)", "Shots"),
        }
    }

    fn color(self) -> Color32 {
        match self {
            Self::Accuracy => palette::GREEN,
            Self::Overshoot => palette::RED,
            Self::Undershoot => palette::AMBER,
            Self::PeakVel => palette::accent(),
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
    fn label_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::TimeOnTarget => tr(lang, "在靶率 (%)", "On-Target (%)"),
            Self::VelocityGain => tr(lang, "速度增益 (x)", "Vel Gain (x)"),
            Self::RmseDeg => tr(lang, "稳态 RMSE (°)", "RMSE (°)"),
            Self::LagPct => tr(lang, "滞后率 (%)", "Lag (%)"),
            Self::LeadPct => tr(lang, "超前率 (%)", "Lead (%)"),
            Self::DurationSec => tr(lang, "样本时长 (s)", "Duration (s)"),
        }
    }

    fn color(self) -> Color32 {
        match self {
            Self::TimeOnTarget => palette::GREEN,
            Self::VelocityGain => palette::accent(),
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

fn sector_gain_labels(s: &TrackingDirectionalSectorStats) -> [String; 3] {
    if !has_sector_gain(s) {
        return std::array::from_fn(|_| "—".into());
    }
    [
        format!("{:.2}x", s.velocity_gain_mean),
        format!("{:.1}%", s.lag_pct),
        format!("{:.1}%", s.lead_pct),
    ]
}

fn tracking_direction_label(dir: &str, lang: UiLang) -> &'static str {
    match dir {
        "E" => tr(lang, "目标右移", "Target Right"),
        "NE" => tr(lang, "目标右上移", "Target Up-Right"),
        "N" => tr(lang, "目标上移", "Target Up"),
        "NW" => tr(lang, "目标左上移", "Target Up-Left"),
        "W" => tr(lang, "目标左移", "Target Left"),
        "SW" => tr(lang, "目标左下移", "Target Down-Left"),
        "S" => tr(lang, "目标下移", "Target Down"),
        "SE" => tr(lang, "目标右下移", "Target Down-Right"),
        _ => tr(lang, "目标移动", "Target Moving"),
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
        "八方向雷达"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let lang = ctx_state.lang;
        if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
            render_backfill_warning_banner(
                ui,
                tr(
                    lang,
                    "RawInput 离线回填模式说明 (8 方向极坐标与各向异性矩阵)",
                    "Backfilled RawInput Mode Note (8-Way Polar & Anisotropy Matrix)",
                ),
                tr(
                    lang,
                    "本局无 3D 靶面落点 (u_norm/v_norm=0)，但 8 方向拉枪扇区、峰值角速度、路径直度效率与过冲/不足率均由真实 1000Hz/125Hz RawInput 鼠标轨迹与官方命中事件解算，可正常参考。",
                    "This run has no 3D target coordinates, but 8-way flick sectors, peak velocity, path efficiency, and overshoot/undershoot rates are computed from real RawInput mouse trajectories and official hits.",
                ),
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
                    RichText::new(tr(lang, "分析视图模式:", "Analysis View:"))
                        .size(12.0)
                        .color(palette::TEXT_SECONDARY),
                );
                crate::gui::glossary::help_marker(ui, crate::gui::glossary::texts::POLAR_8WAY);
                ui.selectable_value(
                    &mut self.prefer_tracking_polar_when_both,
                    false,
                    tr(lang, "甩枪八方向", "Flick 8-Way"),
                );
                ui.selectable_value(
                    &mut self.prefer_tracking_polar_when_both,
                    true,
                    tr(lang, "跟枪八方向", "Tracking 8-Way"),
                );
            });
            ui.add_space(6.0);
        }

        let show_tracking_mode = is_tracking_primary
            || (has_click_aniso && has_tracking_aniso && self.prefer_tracking_polar_when_both);

        if show_tracking_mode {
            self.render_tracking_polar_view(ui, report, lang);
            return;
        }

        let weakest = sectors
            .iter()
            .filter(|(_, _, s)| s.count >= 3)
            .min_by(|a, b| a.2.acc_pct.total_cmp(&b.2.acc_pct));
        let msg = weakest.map_or_else(
            || {
                tr(
                    lang,
                    "单方向样本均不足 3 发，暂不判定最弱方向。",
                    "Fewer than 3 shots per direction; weakest sector withheld.",
                )
                .into()
            },
            |(dir, _, s)| {
                format!(
                    "{} {dir} · {:.0}% (n={})",
                    tr(lang, "最低命中方向", "Lowest accuracy"),
                    s.acc_pct,
                    s.count
                )
            },
        );
        crate::gui::widgets::render_tab_verdict_strip(
            ui,
            palette::accent(),
            tr(lang, "八方向", "Directions"),
            &msg,
            None,
        );
        ui.add_space(8.0);

        let render_radar = |tab: &mut Self,
                            ui: &mut egui::Ui,
                            min_outer_h: Option<f32>|
         -> (egui::Response, f32) {
            render_section_card_help_aligned(
                ui,
                tr(
                    lang,
                    "八方向极坐标雷达图 (8-Way Polar Radar)",
                    "8-Way Polar Radar",
                ),
                crate::gui::glossary::texts::POLAR_8WAY,
                min_outer_h,
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(
                            &mut tab.overlay_over_under,
                            tr(
                                lang,
                                "双层叠加对比 (Overshoot% 红 vs Undershoot% 琥珀)",
                                "Overlay Comparison (Overshoot% Red vs Undershoot% Amber)",
                            ),
                        );
                    });
                    ui.add_space(4.0);

                    if !tab.overlay_over_under {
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
                                let active = tab.selected_metric == m;
                                if ui
                                    .selectable_label(
                                        active,
                                        RichText::new(m.label_i18n(lang)).size(11.5).color(
                                            if active {
                                                m.color()
                                            } else {
                                                palette::TEXT_SECONDARY
                                            },
                                        ),
                                    )
                                    .clicked()
                                {
                                    tab.selected_metric = m;
                                }
                            }
                        });
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            render_legend_dot(
                                ui,
                                palette::RED,
                                tr(lang, "过冲率 Overshoot%", "Overshoot%"),
                            );
                            render_legend_dot(
                                ui,
                                palette::AMBER,
                                tr(lang, "不足率 Undershoot%", "Undershoot%"),
                            );
                        });
                    }

                    ui.add_space(6.0);
                    tab.draw_polar_radar(ui, &sectors, lang);
                },
            )
        };

        let render_matrix = |ui: &mut egui::Ui| {
            render_section_card(
                ui,
                tr(
                    lang,
                    "八方向量化矩阵 (8-Way Anisotropy Matrix)",
                    "8-Way Anisotropy Matrix",
                ),
                |ui| {
                    egui::ScrollArea::horizontal()
                        .id_source("polar_click_matrix_hscroll")
                        .show(ui, |ui| {
                            draw_anisotropy_table(ui, &sectors, lang);
                        });
                },
            );
        };

        let render_diagnosis = |ui: &mut egui::Ui, min_outer_h: Option<f32>| -> (egui::Response, f32) {
            render_section_card_aligned(
                ui,
                tr(
                    lang,
                    "方向性肌群与手腕诊断",
                    "Directional Muscle & Wrist Diagnosis",
                ),
                min_outer_h,
                |ui| {
                    draw_anisotropy_diagnosis(ui, &sectors, lang);
                },
            )
        };

        let avail_w = ui.available_width();
        if avail_w >= 960.0 {
            let gap = 12.0;
            let left_w = (avail_w * 0.43).clamp(360.0, 520.0);
            let right_w = (avail_w - left_w - gap).max(400.0);
            let pair_id = ui
                .id()
                .with(("polar_click_pair_left_h", (avail_w / 16.0).round() as i32));
            let prev_left_min_h = cached_row_min_height(ui, pair_id);
            let mut left_outer_h = 0.0_f32;
            let mut left_natural_h = 0.0_f32;
            let mut right_outer_h = 0.0_f32;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.allocate_ui_with_layout(
                    Vec2::new(left_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(left_w);
                        let (l_resp, l_nat) = render_radar(self, ui, prev_left_min_h);
                        left_outer_h = l_resp.rect.height();
                        left_natural_h = l_nat;
                    },
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(right_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(right_w);
                        let right_top_y = ui.cursor().top();
                        render_matrix(ui);
                        ui.add_space(10.0);
                        let used_above_bot = (ui.cursor().top() - right_top_y).max(0.0);
                        let diag_target = (left_natural_h - used_above_bot >= 80.0)
                            .then(|| (left_outer_h - used_above_bot).max(80.0));
                        let (diag_resp, _) = render_diagnosis(ui, diag_target);
                        right_outer_h = (diag_resp.rect.bottom() - right_top_y).max(0.0);
                    },
                );
            });
            let next_left_min_h = if right_outer_h > left_natural_h + 0.5 {
                right_outer_h
            } else {
                0.0
            };
            commit_row_natural_height(ui, pair_id, prev_left_min_h, next_left_min_h);
        } else {
            render_radar(self, ui, None);
            ui.add_space(10.0);
            render_matrix(ui);
            ui.add_space(10.0);
            render_diagnosis(ui, None);
        }
    }
}

impl Polar8WayTab {
    fn draw_polar_radar(
        &self,
        ui: &mut egui::Ui,
        sectors: &[(&str, f32, &DirectionalSectorStats); 8],
        lang: UiLang,
    ) {
        let avail = ui.available_width().clamp(260.0, 460.0);
        let (response, painter) = ui
            .vertical_centered(|ui| ui.allocate_painter(Vec2::splat(avail), Sense::hover()))
            .inner;
        let rect = response.rect;
        let center = rect.center();
        let radius = avail * 0.36;

        painter.rect_filled(rect, Rounding::same(10.0), palette::BG_CANVAS);
        painter.rect_stroke(
            rect,
            Rounding::same(10.0),
            Stroke::new(1.0, palette::BORDER),
        );

        // 4 层同心网格环
        let grid_stroke = Stroke::new(1.0, palette::GRID_LINE);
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

            draw_radar_polygon(
                &painter,
                center,
                radius,
                scale_max,
                &over_vals,
                palette::RED,
            );
            draw_radar_polygon(
                &painter,
                center,
                radius,
                scale_max,
                &under_vals,
                palette::AMBER,
            );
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
                        RichText::new(match lang {
                            UiLang::Zh => format!("方向 {}  (样本 {} 发)", dir_name, st.count),
                            UiLang::En => format!("Direction {}  ({} shots)", dir_name, st.count),
                        })
                        .bold()
                        .color(palette::accent()),
                    );
                    ui.label(format!(
                        "{}: {:.1}%",
                        tr(lang, "命中率", "Accuracy"),
                        st.acc_pct
                    ));
                    ui.label(format!(
                        "{}: {:.1}%  |  {}: {:.1}%",
                        tr(lang, "过冲", "Overshoot"),
                        st.overshoot_pct,
                        tr(lang, "不足", "Undershoot"),
                        st.undershoot_pct
                    ));
                    ui.label(format!(
                        "{}: {:.1} °/s",
                        tr(lang, "峰值角速度", "Peak Vel"),
                        st.avg_peak_vel
                    ));
                    ui.label(format!(
                        "{}: {:.1}%",
                        tr(lang, "路径直度效率", "Path Efficiency"),
                        st.path_eff * 100.0
                    ));
                });
            }
        }
    }
    fn draw_tracking_polar_radar(
        &self,
        ui: &mut egui::Ui,
        sectors: &[(&str, f32, &TrackingDirectionalSectorStats); 8],
        lang: UiLang,
    ) {
        let avail = ui.available_width().clamp(260.0, 460.0);
        let (response, painter) = ui
            .vertical_centered(|ui| ui.allocate_painter(Vec2::splat(avail), Sense::hover()))
            .inner;
        let rect = response.rect;
        let center = rect.center();
        let radius = avail * 0.36;

        painter.rect_filled(rect, Rounding::same(10.0), palette::BG_CANVAS);
        painter.rect_stroke(
            rect,
            Rounding::same(10.0),
            Stroke::new(1.0, palette::BORDER),
        );

        // 4 层同心网格环
        let grid_stroke = Stroke::new(1.0, palette::GRID_LINE);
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

            draw_radar_polygon(
                &painter,
                center,
                radius,
                scale_max,
                &lag_vals,
                palette::AMBER,
            );
            draw_radar_polygon(
                &painter,
                center,
                radius,
                scale_max,
                &lead_vals,
                palette::RED,
            );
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
                    tr(lang, "1.0x 同步", "1.0x Sync"),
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
                        RichText::new(match lang {
                            UiLang::Zh => format!(
                                "{} ({})  •  {:.2}s ({} 帧)",
                                dir_name,
                                tracking_direction_label(dir_name, lang),
                                st.duration_sec,
                                st.sample_frames
                            ),
                            UiLang::En => format!(
                                "{} ({})  •  {:.2}s ({} frames)",
                                dir_name,
                                tracking_direction_label(dir_name, lang),
                                st.duration_sec,
                                st.sample_frames
                            ),
                        })
                        .bold()
                        .color(palette::accent()),
                    );
                    ui.label(format!(
                        "{}: {:.1}%",
                        tr(lang, "在靶率", "On-Target"),
                        st.time_on_target_pct
                    ));
                    let [gain, lag, lead] = sector_gain_labels(st);
                    ui.label(format!("{}: {gain}", tr(lang, "速度增益", "Vel Gain")));
                    ui.label(format!(
                        "{}: {:.2}°",
                        tr(lang, "稳态 RMSE", "Steady RMSE"),
                        st.rmse_deg
                    ));
                    ui.label(format!(
                        "{}: {lag}  |  {}: {lead}",
                        tr(lang, "滞后率", "Lag"),
                        tr(lang, "超前率", "Lead")
                    ));
                    ui.label(format!(
                        "{}: {:.1} °/s",
                        tr(lang, "目标均速", "Avg Target Speed"),
                        st.avg_target_speed_deg_s
                    ));
                });
            }
        }
    }

    fn render_tracking_polar_view(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        lang: UiLang,
    ) {
        let Some(ref tr_aniso) = report.tracking_analysis.directional_8way else {
            // 兼容 2026-11-28 之前落盘的旧版跟枪存档（未包含 directional_8way 字段）
            render_section_card(
                ui,
                tr(
                    lang,
                    "跟枪八方向动力学（兼容旧版存档提示）",
                    "Tracking 8-Way Kinetics (Legacy Save Notice)",
                ),
                |ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "旧版跟枪存档未记录按目标运动方向切分的八方向字段；新对局将自动采集并展示八方向在靶率、速度增益与滞后/超前分布。",
                            "Legacy tracking save lacks directional_8way target-motion breakdown; newer runs record 8-way on-target %, velocity gain, and lag/lead automatically.",
                        ))
                        .size(12.5)
                        .color(palette::AMBER),
                    );
                    ui.add_space(10.0);
                    let tr_data = &report.tracking_analysis;
                    if tr_data.applicable {
                        ui.columns(4, |cols| {
                            render_kpi_card(
                                &mut cols[0],
                                tr(lang, "整局在靶率", "On-Target %"),
                                &format!("{:.1}%", tr_data.time_on_target_pct),
                                tr(lang, "r_norm ≤ 1.0 帧占比", "Frames with r_norm ≤ 1.0"),
                                palette::GREEN,
                            );
                            render_kpi_card(
                                &mut cols[1],
                                tr(lang, "速度增益均值", "Mean Vel Gain"),
                                &tracking_gain_text(tr_data),
                                tr(lang, "1.0x 为完全同步", "1.0x = exact match"),
                                palette::accent(),
                            );
                            render_kpi_card(
                                &mut cols[2],
                                tr(lang, "稳态误差 RMSE", "Steady RMSE"),
                                &format!("{:.2}°", tr_data.steady_state_rmse_deg),
                                tr(lang, "角误差均方根", "Angular error RMS"),
                                palette::RED,
                            );
                            render_kpi_card_help(
                                &mut cols[3],
                                tr(lang, "变向反应延迟", "Reversal Latency"),
                                &tracking_reversal_text(tr_data),
                                tr(lang, "目标折返响应耗时", "Direction-reversal lag"),
                                palette::AMBER,
                                crate::gui::glossary::texts::DIRECTION_LAG,
                            );
                        });
                    }
                },
            );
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

        let valid_tracking = pick_valid_tracking_sectors(&sectors);
        let weakest = valid_tracking
            .into_iter()
            .filter(|(_, _, s)| s.sample_frames >= 25)
            .min_by(|a, b| a.2.time_on_target_pct.total_cmp(&b.2.time_on_target_pct));
        let msg = weakest.map_or_else(
            || {
                tr(
                    lang,
                    "单方向有效跟枪帧数不足（需 ≥25 帧），暂不判定最弱方向。",
                    "Insufficient tracking frames per direction (need ≥25); weakest sector withheld.",
                )
                .into()
            },
            |(dir, _, s)| {
                format!(
                    "{} {dir} · {:.0}% (n={})",
                    tr(lang, "最容易跟丢的方向", "Lowest on-target time"),
                    s.time_on_target_pct,
                    s.sample_frames
                )
            },
        );
        crate::gui::widgets::render_tab_verdict_strip(
            ui,
            palette::accent(),
            tr(lang, "八方向", "Directions"),
            &msg,
            None,
        );
        ui.add_space(8.0);

        let render_radar = |tab: &mut Self,
                            ui: &mut egui::Ui,
                            min_outer_h: Option<f32>|
         -> (egui::Response, f32) {
            render_section_card_help_aligned(
                ui,
                tr(
                    lang,
                    "跟枪八方向极坐标雷达图 (按目标移动方向)",
                    "Tracking 8-Way Polar Radar (By Target Motion)",
                ),
                crate::gui::glossary::texts::POLAR_8WAY,
                min_outer_h,
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(
                            &mut tab.tracking_overlay_lag_lead,
                            tr(
                                lang,
                                "双层叠加对比 (滞后率% 琥珀 vs 超前率% 红)",
                                "Overlay Comparison (Lag% Amber vs Lead% Red)",
                            ),
                        );
                    });
                    ui.add_space(4.0);

                    if !tab.tracking_overlay_lag_lead {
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
                                let active = tab.tracking_metric == m;
                                if ui
                                    .selectable_label(
                                        active,
                                        RichText::new(m.label_i18n(lang)).size(11.5).color(
                                            if active {
                                                m.color()
                                            } else {
                                                palette::TEXT_SECONDARY
                                            },
                                        ),
                                    )
                                    .clicked()
                                {
                                    tab.tracking_metric = m;
                                }
                            }
                        });
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            render_legend_dot(
                                ui,
                                palette::AMBER,
                                tr(lang, "滞后率 (Gain < 0.85)", "Lag % (Gain < 0.85)"),
                            );
                            render_legend_dot(
                                ui,
                                palette::RED,
                                tr(lang, "超前率 (Gain > 1.15)", "Lead % (Gain > 1.15)"),
                            );
                        });
                    }

                    ui.add_space(6.0);
                    tab.draw_tracking_polar_radar(ui, &sectors, lang);
                },
            )
        };

        let render_matrix = |ui: &mut egui::Ui| {
            render_section_card(
                ui,
                tr(
                    lang,
                    "跟枪八方向量化矩阵 (Tracking 8-Way Matrix)",
                    "Tracking 8-Way Matrix",
                ),
                |ui| {
                    egui::ScrollArea::horizontal()
                        .id_source("polar_tracking_matrix_hscroll")
                        .show(ui, |ui| {
                            draw_tracking_anisotropy_table(ui, &sectors, lang);
                        });
                },
            );
        };

        let render_diagnosis = |ui: &mut egui::Ui, min_outer_h: Option<f32>| -> (egui::Response, f32) {
            render_section_card_aligned(
                ui,
                tr(lang, "跟枪方向性诊断", "Tracking Directional Diagnosis"),
                min_outer_h,
                |ui| {
                    draw_tracking_anisotropy_diagnosis(ui, &sectors, lang);
                },
            )
        };

        let avail_w = ui.available_width();
        if avail_w >= 960.0 {
            let gap = 12.0;
            let left_w = (avail_w * 0.43).clamp(360.0, 520.0);
            let right_w = (avail_w - left_w - gap).max(400.0);
            let pair_id = ui
                .id()
                .with(("polar_track_pair_left_h", (avail_w / 16.0).round() as i32));
            let prev_left_min_h = cached_row_min_height(ui, pair_id);
            let mut left_outer_h = 0.0_f32;
            let mut left_natural_h = 0.0_f32;
            let mut right_outer_h = 0.0_f32;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.allocate_ui_with_layout(
                    Vec2::new(left_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(left_w);
                        let (l_resp, l_nat) = render_radar(self, ui, prev_left_min_h);
                        left_outer_h = l_resp.rect.height();
                        left_natural_h = l_nat;
                    },
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(right_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(right_w);
                        let right_top_y = ui.cursor().top();
                        render_matrix(ui);
                        ui.add_space(10.0);
                        let used_above_bot = (ui.cursor().top() - right_top_y).max(0.0);
                        let diag_target = (left_natural_h - used_above_bot >= 80.0)
                            .then(|| (left_outer_h - used_above_bot).max(80.0));
                        let (diag_resp, _) = render_diagnosis(ui, diag_target);
                        right_outer_h = (diag_resp.rect.bottom() - right_top_y).max(0.0);
                    },
                );
            });
            let next_left_min_h = if right_outer_h > left_natural_h + 0.5 {
                right_outer_h
            } else {
                0.0
            };
            commit_row_natural_height(ui, pair_id, prev_left_min_h, next_left_min_h);
        } else {
            render_radar(self, ui, None);
            ui.add_space(10.0);
            render_matrix(ui);
            ui.add_space(10.0);
            render_diagnosis(ui, None);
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
    let fill = palette::tint(color, 46);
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
    lang: UiLang,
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
                tr(lang, "方向", "Dir"),
                tr(lang, "样本数", "Shots"),
                tr(lang, "命中率", "Acc"),
                tr(lang, "过冲率", "Over"),
                tr(lang, "不足率", "Under"),
                tr(lang, "峰值速度(°/s)", "Peak(°/s)"),
                tr(lang, "路径效率", "Path Eff"),
            ] {
                ui.label(RichText::new(h).size(11.5).bold().color(palette::accent()));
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

                ui.label(RichText::new(dir_label).bold().color(if is_worst_acc {
                    palette::RED
                } else if is_worst_over {
                    palette::AMBER
                } else {
                    palette::TEXT_PRIMARY
                }));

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
                        .bold()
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
                        .bold()
                        .color(over_color),
                );

                ui.label(
                    RichText::new(format!("{:.1}%", st.undershoot_pct))
                        .color(palette::TEXT_SECONDARY),
                );
                ui.label(RichText::new(format!("{:.0}", st.avg_peak_vel)).color(palette::accent()));
                ui.label(
                    RichText::new(format!("{:.1}%", st.path_eff * 100.0)).color(palette::VIOLET),
                );
                ui.end_row();
            }
        });
}

fn draw_anisotropy_diagnosis(
    ui: &mut egui::Ui,
    sectors: &[(&str, f32, &DirectionalSectorStats); 8],
    lang: UiLang,
) {
    let valid: Vec<_> = sectors.iter().filter(|(_, _, s)| s.count > 0).collect();
    if valid.is_empty() {
        ui.label(
            RichText::new(tr(
                lang,
                "暂无足够的方向样本数据。",
                "Not enough directional shot samples.",
            ))
            .color(palette::TEXT_MUTED),
        );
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
        RichText::new(match lang {
            UiLang::Zh => format!(
                "• 命中率最弱扇区：{} ({:.1}%, 样本 {} 发)，较最强方向 {} ({:.1}%) 低 {:.1} 个百分点。",
                worst_acc.0,
                worst_acc.2.acc_pct,
                worst_acc.2.count,
                best_acc.0,
                best_acc.2.acc_pct,
                best_acc.2.acc_pct - worst_acc.2.acc_pct
            ),
            UiLang::En => format!(
                "• Weakest sector: {} ({:.1}%, {} shots), {:.1} pts below best {} ({:.1}%).",
                worst_acc.0,
                worst_acc.2.acc_pct,
                worst_acc.2.count,
                best_acc.0,
                best_acc.2.acc_pct,
                best_acc.2.acc_pct - worst_acc.2.acc_pct
            ),
        })
        .size(12.0)
        .color(palette::RED),
    );
    ui.add_space(4.0);
    let over_advice_zh = if worst_over.2.count >= 3 && worst_over.2.overshoot_pct >= 20.0 {
        "建议针对该方向练习减速刹车。"
    } else {
        "当前过冲幅度较小或样本有限，保持正常节奏即可。"
    };
    let over_advice_en = if worst_over.2.count >= 3 && worst_over.2.overshoot_pct >= 20.0 {
        "Practice deceleration along this axis."
    } else {
        "Overshoot is mild or sample count is small; keep current pacing."
    };
    ui.label(
        RichText::new(match lang {
            UiLang::Zh => format!(
                "• 过冲最高发扇区：{} (过冲率 {:.1}%，峰值角速度 {:.0}°/s，n={})。{}",
                worst_over.0,
                worst_over.2.overshoot_pct,
                worst_over.2.avg_peak_vel,
                worst_over.2.count,
                over_advice_zh
            ),
            UiLang::En => format!(
                "• Highest overshoot: {} ({:.1}%, peak {:.0}°/s, n={}). {}",
                worst_over.0,
                worst_over.2.overshoot_pct,
                worst_over.2.avg_peak_vel,
                worst_over.2.count,
                over_advice_en
            ),
        })
        .size(12.0)
        .color(palette::AMBER),
    );
    ui.add_space(4.0);
    ui.label(
        RichText::new(match lang {
            UiLang::Zh => format!(
                "• 路径弯曲最明显方向：{} (路径直度 {:.1}%)。",
                worst_eff.0,
                worst_eff.2.path_eff * 100.0
            ),
            UiLang::En => format!(
                "• Most curved path: {} (straightness {:.1}%).",
                worst_eff.0,
                worst_eff.2.path_eff * 100.0
            ),
        })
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
    lang: UiLang,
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
                tr(lang, "目标方向", "Target Dir"),
                tr(lang, "时长(s)", "Dur(s)"),
                tr(lang, "在靶率", "On-Tgt"),
                tr(lang, "速度增益", "Gain"),
                tr(lang, "RMSE(°)", "RMSE(°)"),
                tr(lang, "滞后率", "Lag %"),
                tr(lang, "超前率", "Lead %"),
            ] {
                ui.label(RichText::new(h).size(11.5).bold().color(palette::accent()));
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

                ui.label(RichText::new(dir_label).bold().color(if is_worst_tot {
                    palette::RED
                } else if is_worst_rmse {
                    palette::AMBER
                } else {
                    palette::TEXT_PRIMARY
                }));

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
                        .bold()
                        .color(tot_color),
                );

                let [gain, lag, lead] = sector_gain_labels(st);
                let gain_color = if !has_sector_gain(st) {
                    palette::TEXT_MUTED
                } else if (st.velocity_gain_mean - 1.0).abs() <= 0.10 {
                    palette::GREEN
                } else if st.velocity_gain_mean < 0.85 {
                    palette::AMBER
                } else if st.velocity_gain_mean > 1.15 {
                    palette::RED
                } else {
                    palette::accent()
                };
                ui.label(RichText::new(gain).bold().color(gain_color));

                ui.label(
                    RichText::new(format!("{:.2}°", st.rmse_deg)).color(if is_worst_rmse {
                        palette::AMBER
                    } else {
                        palette::TEXT_PRIMARY
                    }),
                );
                ui.label(RichText::new(lag).color(
                    if st.lag_pct >= 45.0 {
                        palette::AMBER
                    } else {
                        palette::TEXT_SECONDARY
                    },
                ));
                ui.label(RichText::new(lead).color(
                    if st.lead_pct >= 45.0 {
                        palette::RED
                    } else {
                        palette::TEXT_SECONDARY
                    },
                ));
                ui.end_row();
            }
        });
}

fn draw_tracking_anisotropy_diagnosis(
    ui: &mut egui::Ui,
    sectors: &[(&str, f32, &TrackingDirectionalSectorStats); 8],
    lang: UiLang,
) {
    let valid = pick_valid_tracking_sectors(sectors);
    if valid.is_empty() {
        ui.label(
            RichText::new(tr(
                lang,
                "暂无足够的目标运动方向跟靶样本。",
                "Not enough directional tracking samples.",
            ))
            .color(palette::TEXT_MUTED),
        );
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
        RichText::new(match lang {
            UiLang::Zh => format!(
                "• 跟靶最弱方向：{} ({}，在靶率 {:.1}%，样本 {:.2}s)，较最强方向 {} ({:.1}%) 低 {:.1} 个百分点。",
                worst_tot.0,
                tracking_direction_label(worst_tot.0, lang),
                worst_tot.2.time_on_target_pct,
                worst_tot.2.duration_sec,
                best_tot.0,
                best_tot.2.time_on_target_pct,
                best_tot.2.time_on_target_pct - worst_tot.2.time_on_target_pct,
            ),
            UiLang::En => format!(
                "• Weakest tracking direction: {} ({}, {:.1}% on-target, {:.2}s), {:.1} pts below {} ({:.1}%).",
                worst_tot.0,
                tracking_direction_label(worst_tot.0, lang),
                worst_tot.2.time_on_target_pct,
                worst_tot.2.duration_sec,
                best_tot.0,
                best_tot.2.time_on_target_pct,
                best_tot.2.time_on_target_pct - worst_tot.2.time_on_target_pct,
            ),
        })
        .size(12.0)
        .color(palette::RED),
    );
    ui.add_space(4.0);

    let gain_valid: Vec<_> = valid
        .iter()
        .copied()
        .filter(|(_, _, s)| has_sector_gain(s))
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
            notes.push(match lang {
                UiLang::Zh => format!(
                    "{} 同向速度偏低 (增益 {:.2}x，低于 0.85x 的帧 {:.1}%)",
                    slowest.0, slowest.2.velocity_gain_mean, slowest.2.lag_pct
                ),
                UiLang::En => format!(
                    "{} is slower ({:.2}x gain, {:.1}% below 0.85x)",
                    slowest.0, slowest.2.velocity_gain_mean, slowest.2.lag_pct
                ),
            });
        }
        if fastest.2.velocity_gain_mean > 1.10 {
            notes.push(match lang {
                UiLang::Zh => format!(
                    "{} 同向速度偏高 (增益 {:.2}x，高于 1.15x 的帧 {:.1}%)",
                    fastest.0, fastest.2.velocity_gain_mean, fastest.2.lead_pct
                ),
                UiLang::En => format!(
                    "{} is faster ({:.2}x gain, {:.1}% above 1.15x)",
                    fastest.0, fastest.2.velocity_gain_mean, fastest.2.lead_pct
                ),
            });
        }
        let gain_msg = if notes.is_empty() {
            match lang {
                UiLang::Zh => format!(
                    "• 速度匹配整体均衡：各方向速度增益处于 {:.2}x ~ {:.2}x 同步区间。",
                    slowest.2.velocity_gain_mean, fastest.2.velocity_gain_mean
                ),
                UiLang::En => format!(
                    "• Velocity matching balanced across directions ({:.2}x ~ {:.2}x).",
                    slowest.2.velocity_gain_mean, fastest.2.velocity_gain_mean
                ),
            }
        } else {
            match lang {
                UiLang::Zh => format!("• 速度匹配偏差：{}。", notes.join("；")),
                UiLang::En => format!("• Velocity matching skew: {}.", notes.join("; ")),
            }
        };
        ui.label(RichText::new(gain_msg).size(12.0).color(palette::AMBER));
        ui.add_space(4.0);
    }

    ui.label(
        RichText::new(match lang {
            UiLang::Zh => format!(
                "• 稳态抖动 / 偏差最大方向：{} ({}，RMSE {:.2}°，目标均速 {:.0}°/s)。",
                worst_rmse.0,
                tracking_direction_label(worst_rmse.0, lang),
                worst_rmse.2.rmse_deg,
                worst_rmse.2.avg_target_speed_deg_s,
            ),
            UiLang::En => format!(
                "• Highest steady error: {} ({}, RMSE {:.2}°, target speed {:.0}°/s).",
                worst_rmse.0,
                tracking_direction_label(worst_rmse.0, lang),
                worst_rmse.2.rmse_deg,
                worst_rmse.2.avg_target_speed_deg_s,
            ),
        })
        .size(12.0)
        .color(palette::TEXT_SECONDARY),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sector_labels_distinguish_zero_from_missing_gain() {
        let mut s = TrackingDirectionalSectorStats {
            sample_frames: 400,
            ..Default::default()
        };
        assert_eq!(sector_gain_labels(&s), ["—", "—", "—"]);
        s.lag_pct = 100.0;
        assert_eq!(sector_gain_labels(&s), ["0.00x", "100.0%", "0.0%"]);
    }

    fn sample_click_report() -> AiCoachSessionReport {
        let mut rep = AiCoachSessionReport::default();
        rep.directional_anisotropy_8way.e = DirectionalSectorStats {
            count: 18,
            acc_pct: 91.0,
            overshoot_pct: 12.0,
            undershoot_pct: 8.0,
            avg_peak_vel: 310.0,
            path_eff: 0.90,
        };
        rep.directional_anisotropy_8way.nw = DirectionalSectorStats {
            count: 14,
            acc_pct: 64.0,
            overshoot_pct: 28.0,
            undershoot_pct: 14.0,
            avg_peak_vel: 360.0,
            path_eff: 0.78,
        };
        rep
    }

    fn sample_tracking_report() -> AiCoachSessionReport {
        let mut rep = AiCoachSessionReport {
            is_beam_tracking_session: true,
            ..Default::default()
        };
        rep.tracking_analysis.applicable = true;
        let dir_8way = TrackingDirectional8Way {
            e: TrackingDirectionalSectorStats {
                sample_frames: 240,
                duration_sec: 4.8,
                time_on_target_pct: 52.0,
                velocity_gain_mean: 0.98,
                rmse_deg: 2.1,
                lag_pct: 18.0,
                lead_pct: 14.0,
                avg_target_speed_deg_s: 28.0,
            },
            n: TrackingDirectionalSectorStats {
                sample_frames: 90,
                duration_sec: 1.8,
                time_on_target_pct: 31.0,
                velocity_gain_mean: 0.72,
                rmse_deg: 3.4,
                lag_pct: 52.0,
                lead_pct: 8.0,
                avg_target_speed_deg_s: 24.0,
            },
            ..Default::default()
        };
        rep.tracking_analysis.directional_8way = Some(dir_8way);
        rep
    }

    #[test]
    fn test_polar8way_tab_responsive_layouts_fit_without_horizontal_overflow() {
        for (name, rep) in [
            ("click", sample_click_report()),
            ("tracking", sample_tracking_report()),
        ] {
            for (lang, width) in [
                (UiLang::Zh, 1460.0),
                (UiLang::En, 1460.0),
                (UiLang::Zh, 1100.0),
                (UiLang::Zh, 720.0),
            ] {
                let ctx = egui::Context::default();
                crate::gui::theme::configure_visuals_and_fonts(&ctx);
                let mut tab = Polar8WayTab::default();
                let out = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            Vec2::new(width, 900.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let viewport = ui.max_rect();
                            let mut shot = None;
                            let mut replay_shot = None;
                            let mut req_tab = None;
                            let mut req_session = None;
                            let mut req_rating = false;
                            let mut req_jump = None;
                            let mut ctx_state = TabSharedContext {
                                selected_shot_id: &mut shot,
                                requested_replay_shot: &mut replay_shot,
                                requested_replay_window: &mut None,
                                requested_tab: &mut req_tab,
                                requested_session_path: &mut req_session,
                                current_session_path: None,
                                all_sessions: &[],
                                lang,
                                is_simple_mode: false,
                                insights: None,
                                requested_rating_page: &mut req_rating,
                                requested_shot_jump: &mut req_jump,
                                is_aggregated_view: false,
                                aggregated_run_count: 1,
                                replay: None,
                                replay_error: None,
                                compare_report: None,
                                compare_replay: None,
                            };
                            tab.ui(ui, &rep, &mut ctx_state);
                            assert!(
                                ui.min_rect().right() <= viewport.right() + 4.0,
                                "polar8way {name} overflowed at width={width} lang={lang:?}: min_rect={:?} viewport={:?}",
                                ui.min_rect(),
                                viewport
                            );
                        });
                    },
                );
                assert!(!out.shapes.is_empty());
            }
        }
    }

    #[test]
    fn test_polar8way_tab_wide_columns_align_bottom_edges() {
        fn collect_card_rects(out: &egui::FullOutput) -> Vec<Rect> {
            fn walk(shape: &egui::Shape, acc: &mut Vec<Rect>) {
                match shape {
                    egui::Shape::Rect(r)
                        if r.fill == palette::BG_CARD
                            && (r.rounding.nw - crate::gui::widgets::CARD_ROUNDING).abs() < 0.1
                            && r.rect.width() >= 180.0
                            && r.rect.height() >= 80.0 =>
                    {
                        acc.push(r.rect);
                    }
                    egui::Shape::Vec(vs) => {
                        for s in vs {
                            walk(s, acc);
                        }
                    }
                    _ => {}
                }
            }
            let mut rects = Vec::new();
            for cs in &out.shapes {
                walk(&cs.shape, &mut rects);
            }
            rects
        }

        for (name, rep) in [
            ("click", sample_click_report()),
            ("tracking", sample_tracking_report()),
        ] {
            for width in [1460.0, 1200.0] {
                let ctx = egui::Context::default();
                crate::gui::theme::configure_visuals_and_fonts(&ctx);
                let mut tab = Polar8WayTab::default();
                let mut last_out = None;
                for _ in 0..3 {
                    let out = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                Pos2::ZERO,
                                Vec2::new(width, 1100.0),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                let mut shot = None;
                                let mut replay_shot = None;
                                let mut req_tab = None;
                                let mut req_session = None;
                                let mut req_rating = false;
                                let mut req_jump = None;
                                let mut ctx_state = TabSharedContext {
                                    selected_shot_id: &mut shot,
                                    requested_replay_shot: &mut replay_shot,
                                    requested_replay_window: &mut None,
                                    requested_tab: &mut req_tab,
                                    requested_session_path: &mut req_session,
                                    current_session_path: None,
                                    all_sessions: &[],
                                    lang: UiLang::Zh,
                                    is_simple_mode: false,
                                    insights: None,
                                    requested_rating_page: &mut req_rating,
                                    requested_shot_jump: &mut req_jump,
                                    is_aggregated_view: false,
                                    aggregated_run_count: 1,
                                    replay: None,
                                    replay_error: None,
                                    compare_report: None,
                                    compare_replay: None,
                                };
                                tab.ui(ui, &rep, &mut ctx_state);
                            });
                        },
                    );
                    last_out = Some(out);
                }
                let rects = collect_card_rects(last_out.as_ref().unwrap());
                assert!(
                    rects.len() >= 3,
                    "polar8way {name} 应至少绘制 3 张卡片 (w={width}), 实际={}",
                    rects.len()
                );
                let left = rects
                    .iter()
                    .min_by(|a, b| a.left().total_cmp(&b.left()))
                    .unwrap();
                let right_bottom = rects
                    .iter()
                    .filter(|r| r.left() > left.right())
                    .map(|r| r.bottom())
                    .fold(0.0_f32, f32::max);
                assert!(
                    (left.bottom() - right_bottom).abs() <= 1.5,
                    "polar8way {name} 左右底边未对齐 (w={width}): left={} right={right_bottom}",
                    left.bottom()
                );
            }
        }
    }
}
