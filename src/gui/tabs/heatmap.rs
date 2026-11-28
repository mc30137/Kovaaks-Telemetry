//! Tab 1 —— 靶面热力图、五环分布与四象限分析（`src/gui/tabs/heatmap.rs`）。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{self, *};

use crate::gui::app::{TabSharedContext, TelemetryTab};
use crate::gui::data::*;
use crate::gui::tabs::*;
use crate::gui::theme::palette;
use crate::gui::widgets::*;
use crate::types::*;

// ============================================================================
// Tab 1: 靶面热力图、五环分布与四象限分析 (Heatmap & Spatial Distribution)
// ============================================================================

pub(crate) struct HeatmapTab {
    show_sigma_ellipse: bool,
    color_by_landing_type: bool,
    show_direction_tails: bool,
    zoom_level: f32,
    shot_filter: ShotFilter,
    decimate_large_tracking: bool,
    /// 当会话同时包含离散事件与连续密度网格时，是否优先展示连续停留热力图
    prefer_density_overlay: bool,
}

impl Default for HeatmapTab {
    fn default() -> Self {
        Self {
            show_sigma_ellipse: true,
            color_by_landing_type: false,
            show_direction_tails: false,
            zoom_level: 1.0,
            shot_filter: ShotFilter::All,
            decimate_large_tracking: true,
            prefer_density_overlay: false,
        }
    }
}

/// 判定热力图右侧/外圈汇总统计（五环/四象限/质心/密度网格）是否包含真实 3D 采样信息，
/// 兼容旧版未生成 `tracking_density_grid` 但已落盘 `accuracy_heatmap` 的光束跟枪存档。
fn has_heatmap_summary(report: &AiCoachSessionReport) -> bool {
    let hm = &report.accuracy_heatmap;
    if is_backfill_coordinate_system(&hm.coordinate_system) {
        return false;
    }
    if hm
        .tracking_density_grid
        .as_ref()
        .map(|g| g.total_samples > 0)
        .unwrap_or(false)
    {
        return true;
    }
    let rz = &hm.radial_zone_pct;
    let rz_sum = rz.bullseye_0_to_0_33
        + rz.inner_ring_0_33_to_0_66
        + rz.outer_edge_0_66_to_1_0
        + rz.near_miss_1_0_to_1_5
        + rz.far_miss_gt_1_5;
    let q = &hm.quadrant_distribution_pct;
    let q_sum = q.top_right + q.top_left + q.bottom_left + q.bottom_right;
    rz_sum > 0.1 || q_sum > 0.1
}

/// 校验并提取可用的 2D 靶面停留密度网格
fn valid_density_grid(report: &AiCoachSessionReport) -> Option<&TrackingHeatmapGrid> {
    let g = report.accuracy_heatmap.tracking_density_grid.as_ref()?;
    let expected = (g.grid_size as usize).checked_mul(g.grid_size as usize)?;
    if g.grid_size > 0
        && g.extent_r > 0.0
        && g.in_bounds_samples > 0
        && g.cells.len() == expected
    {
        Some(g)
    } else {
        None
    }
}

/// 4 段连续热力渐变色（深靛蓝 → 青绿 → 琥珀黄 → 亮赤红）
fn heat_ramp_color(t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let (r, g, b) = if t < 0.33 {
        let k = t / 0.33;
        (
            30.0 + (16.0 - 30.0) * k,
            58.0 + (185.0 - 58.0) * k,
            138.0 + (129.0 - 138.0) * k,
        )
    } else if t < 0.66 {
        let k = (t - 0.33) / 0.33;
        (
            16.0 + (250.0 - 16.0) * k,
            185.0 + (204.0 - 185.0) * k,
            129.0 + (21.0 - 129.0) * k,
        )
    } else {
        let k = (t - 0.66) / 0.34;
        (
            250.0 + (239.0 - 250.0) * k,
            204.0 + (68.0 - 204.0) * k,
            21.0 + (68.0 - 21.0) * k,
        )
    };
    let alpha = (65.0 + 155.0 * t).round().clamp(40.0, 225.0) as u8;
    Color32::from_rgba_unmultiplied(r.round() as u8, g.round() as u8, b.round() as u8, alpha)
}

/// 判定格中心 `r_norm` 所属的径向环带中文名
fn describe_radial_ring(r_norm: f32) -> &'static str {
    if r_norm < 0.33 {
        "靶心 (0~0.33R)"
    } else if r_norm < 0.66 {
        "内环 (0.33~0.66R)"
    } else if r_norm <= 1.0 {
        "边缘 (0.66~1.0R)"
    } else if r_norm <= 1.5 {
        "近距脱靶 (1.0~1.5R)"
    } else {
        "远距脱靶 (>1.5R)"
    }
}

impl TelemetryTab for HeatmapTab {
    fn name(&self) -> &'static str {
        "1. Heatmap & Spatial"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let coord = &report.accuracy_heatmap.coordinate_system;
        let is_backfill = is_backfill_coordinate_system(coord);
        if is_backfill {
            render_backfill_warning_banner(
                ui,
                "当前会话为纯 RawInput 历史录制离线回填 (backfilled_rawinput_only_no_3d_target_pos)",
                "因离线回填缺少 UE4 实时 3D 靶标世界坐标，所有 shot_events 的 (u_norm, v_norm, r_norm) 均为 (0.0, 0.0, 0.0) 占位。已自动拦截靶面散点与五环/四象限渲染，避免误判为 100% 靶心命中！请切换至 Tab 3 / Tab 4 / Tab 5 查看真实鼠标轨迹解算的拉枪、反应与平滑度指标，或在 Tab 7 查看 AI Coach 降级诊断简报。",
            );
            ui.add_space(8.0);
        }

        let has_grid = valid_density_grid(report).is_some();
        let has_shots = !report.shot_events.is_empty();
        let has_summary = has_heatmap_summary(report);
        let density_mode = has_grid
            && (!has_shots || is_continuous_beam_tracking(report) || self.prefer_density_overlay);

        let left_card_title = if density_mode {
            "靶面停留密度热力图 & 8 扇区脱靶玫瑰环"
        } else if !has_shots && has_summary && !is_backfill {
            "靶面空间分布与 8 扇区脱靶玫瑰环 (跟枪汇总)"
        } else {
            "双层靶面落点热力图 & 8 扇区脱靶玫瑰环"
        };

        ui.columns(2, |cols| {
            // 左侧：Aimlabs 风格双层靶面热力图（或跟枪停留密度云图）+ 8 扇区脱靶玫瑰环
            render_section_card(&mut cols[0], left_card_title, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.show_sigma_ellipse, "显示 1σ 散布椭圆");
                    if !density_mode && has_shots {
                        ui.checkbox(&mut self.color_by_landing_type, "按着陆类型着色");
                        ui.checkbox(&mut self.show_direction_tails, "显示拉枪方向短尾迹");
                        if report.shot_events.len() > 800 {
                            ui.checkbox(&mut self.decimate_large_tracking, "大样本智能抽稀 (60fps)");
                        }
                    }
                    if has_grid && has_shots && !is_continuous_beam_tracking(report) {
                        ui.checkbox(&mut self.prefer_density_overlay, "切换为连续停留热力图");
                    }
                });

                ui.add_space(4.0);
                // 缩放与落点筛选控制栏
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("视图缩放:").size(11.5).color(palette::TEXT_SECONDARY));
                    ui.add(
                        egui::Slider::new(&mut self.zoom_level, 0.75..=2.25)
                            .text("x")
                            .fixed_decimals(2),
                    );
                    if (self.zoom_level - 1.0).abs() > 1e-2 && ui.small_button("重置缩放").clicked() {
                        self.zoom_level = 1.0;
                    }
                    if !density_mode && has_shots {
                        ui.add_space(6.0);
                        ui.label(RichText::new("筛选:").size(11.5).color(palette::TEXT_SECONDARY));
                        for f in [
                            ShotFilter::All,
                            ShotFilter::HitsOnly,
                            ShotFilter::MissesOnly,
                            ShotFilter::OvershootOnly,
                            ShotFilter::UndershootOnly,
                        ] {
                            ui.selectable_value(&mut self.shot_filter, f, f.label());
                        }
                    }
                });

                ui.add_space(4.0);
                // 图例
                ui.horizontal_wrapped(|ui| {
                    if density_mode {
                        if let Some(grid) = valid_density_grid(report) {
                            ui.label(
                                RichText::new(format!(
                                    "停留密度 ({}×{}, 有效帧 {}):",
                                    grid.grid_size, grid.grid_size, grid.total_samples
                                ))
                                .size(11.0)
                                .color(palette::TEXT_SECONDARY),
                            );
                        }
                        render_legend_dot(ui, Color32::from_rgb(30, 58, 138), "低");
                        render_legend_dot(ui, Color32::from_rgb(16, 185, 129), "中");
                        render_legend_dot(ui, Color32::from_rgb(250, 204, 21), "高");
                        render_legend_dot(ui, Color32::from_rgb(239, 68, 68), "热点");
                    } else if self.color_by_landing_type {
                        render_legend_dot(ui, palette::GREEN, "一步到位 (ON_TARGET)");
                        render_legend_dot(ui, palette::RED, "过冲 (OVERSHOOT)");
                        render_legend_dot(ui, palette::AMBER, "不足 (UNDERSHOOT)");
                    } else {
                        render_legend_dot(ui, palette::GREEN, "命中 (r≤1.0R)");
                        render_legend_dot(ui, palette::RED, "脱靶 (r>1.0R)");
                    }
                    render_legend_dot(ui, palette::CYAN, "命中质心");
                    render_legend_dot(ui, palette::ORANGE, "脱靶质心");
                });
                ui.add_space(6.0);

                self.draw_target_heatmap(ui, report, ctx_state, density_mode);
            });

            // 右侧：五层径向环分布 + 四象限热区矩阵 + 质心偏移诊断卡
            cols[1].vertical(|ui| {
                render_section_card(ui, "五层径向环分布 (Radial Zone Distribution)", |ui| {
                    draw_radial_zone_bars(ui, report);
                });

                ui.add_space(10.0);

                render_section_card(ui, "四象限落点热区矩阵 (Quadrant Distribution)", |ui| {
                    draw_quadrant_matrix(ui, report);
                });

                ui.add_space(10.0);

                render_section_card(ui, "质心偏移与散布诊断 (Centroid & Spread)", |ui| {
                    draw_centroid_diagnosis(ui, report);
                });
            });
        });
    }
}

impl HeatmapTab {
    fn draw_target_heatmap(
        &self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
        density_mode: bool,
    ) {
        let avail = ui.available_width().clamp(320.0, 560.0);
        let size = Vec2::splat(avail);
        let sense = if density_mode || report.shot_events.is_empty() {
            Sense::hover()
        } else {
            Sense::click()
        };
        let (response, painter) = ui.allocate_painter(size, sense);
        let rect = response.rect;
        let center = rect.center();

        // 背景板
        painter.rect_filled(rect, Rounding::same(8.0), Color32::from_rgb(14, 18, 26));
        painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

        if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
            painter.text(
                center,
                Align2::CENTER_CENTER,
                "RawInput 离线回填会话 — 无 3D 靶面落点坐标\n(已拦截全零 (0.0, 0.0) 伪靶心散点渲染)",
                FontId::proportional(14.5),
                palette::AMBER,
            );
            return;
        }
        let grid_opt = valid_density_grid(report);
        let has_summary = has_heatmap_summary(report);
        if !density_mode && report.shot_events.is_empty() && !has_summary {
            painter.text(
                center,
                Align2::CENTER_CENTER,
                "本局无有效开火落点记录 (0 发)",
                FontId::proportional(14.0),
                palette::TEXT_MUTED,
            );
            return;
        }

        // 半径映射：支持用户交互缩放 zoom_level
        let max_px = avail * 0.45;
        let r_rose_outer = max_px;
        let r_rose_inner = max_px * 0.84;
        let r_outer_miss = max_px * 0.80;
        let r_unit = (r_outer_miss / 2.5) * self.zoom_level.clamp(0.75, 2.25);

        // 1. 绘制 8 扇区脱靶玫瑰环 (读取 accuracy_heatmap.miss_direction_rose_deg)
        let rose = &report.accuracy_heatmap.miss_direction_rose_deg;
        let rose_sectors: [(f32, f32, &str); 8] = [
            (0.0, rose.e_0, "E"),
            (45.0, rose.ne_45, "NE"),
            (90.0, rose.n_90, "N"),
            (135.0, rose.nw_135, "NW"),
            (180.0, rose.w_180, "W"),
            (225.0, rose.sw_225, "SW"),
            (270.0, rose.s_270, "S"),
            (315.0, rose.se_315, "SE"),
        ];
        let rose_max = rose_sectors
            .iter()
            .map(|(_, v, _)| *v)
            .fold(1.0_f32, f32::max);

        for &(deg_center, pct, dir_name) in &rose_sectors {
            let intensity = (pct / rose_max).clamp(0.0, 1.0);
            let wedge_outer = r_rose_inner + (r_rose_outer - r_rose_inner) * (0.22 + 0.78 * intensity);
            let fill = lerp_color(
                Color32::from_rgba_unmultiplied(45, 58, 80, 90),
                Color32::from_rgba_unmultiplied(239, 68, 68, 200),
                intensity,
            );
            draw_annular_sector(
                &painter,
                center,
                r_rose_inner,
                wedge_outer,
                deg_center - 20.5,
                deg_center + 20.5,
                fill,
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 30)),
            );

            // 扇区外标
            let rad = deg_center.to_radians();
            let label_r = r_rose_outer + 11.0;
            let lp = Pos2::new(center.x + rad.cos() * label_r, center.y - rad.sin() * label_r);
            painter.text(
                lp,
                Align2::CENTER_CENTER,
                format!("{} {:.0}%", dir_name, pct),
                FontId::proportional(9.5),
                if intensity > 0.65 {
                    palette::RED
                } else {
                    palette::TEXT_MUTED
                },
            );
        }

        // 2. 绘制外圈脱靶区域 (r <= 2.5) 底圆
        painter.circle_filled(
            center,
            r_outer_miss,
            Color32::from_rgba_unmultiplied(24, 30, 42, 220),
        );
        painter.circle_stroke(
            center,
            r_outer_miss,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(100, 116, 139, 100)),
        );

        // 2b. 连续跟枪 2D 停留密度云图（位于底圆之上、参考环之下，保证环线与质心清晰可见）
        let hover_pos = response.hover_pos();
        let mut hovered_cell: Option<(f32, f32, f32, u32, u32)> = None;
        if density_mode {
            if let Some(grid) = grid_opt {
                let n = grid.grid_size as usize;
                let max_cell = grid.cells.iter().copied().max().unwrap_or(0);
                if max_cell > 0 {
                    let cell_uv = (2.0 * grid.extent_r) / (grid.grid_size as f32);
                    let cell_px = cell_uv * r_unit;
                    let draw_size = Vec2::splat(cell_px + 0.8);
                    let rounding = Rounding::same((cell_px * 0.25).min(4.0));
                    let mut hovered_rect: Option<Rect> = None;

                    for row in 0..n {
                        for col in 0..n {
                            let count = grid.cells[row * n + col];
                            if count == 0 {
                                continue;
                            }
                            let u_c = -grid.extent_r + (col as f32 + 0.5) * cell_uv;
                            let v_c = grid.extent_r - (row as f32 + 0.5) * cell_uv;
                            let cell_center = Pos2::new(
                                center.x + u_c * r_unit,
                                center.y - v_c * r_unit,
                            );
                            // 圆形裁剪防护：缩放时绝不压盖外圈 8 扇区玫瑰环
                            if (cell_center - center).length() > r_outer_miss - 0.35 * cell_px {
                                continue;
                            }
                            let t = (count as f32 / max_cell as f32).powf(0.55).clamp(0.0, 1.0);
                            let cell_rect = Rect::from_center_size(cell_center, draw_size);
                            painter.rect_filled(cell_rect, rounding, heat_ramp_color(t));

                            if let Some(hp) = hover_pos {
                                if cell_rect.contains(hp) {
                                    hovered_rect = Some(cell_rect);
                                    hovered_cell =
                                        Some((u_c, v_c, cell_uv * 0.5, count, grid.total_samples));
                                }
                            }
                        }
                    }

                    if let Some(hr) = hovered_rect {
                        painter.rect_stroke(hr, rounding, Stroke::new(1.5, Color32::WHITE));
                    }
                }
            }
        }

        // r = 1.5 近距脱靶虚线环
        draw_dashed_circle(
            &painter,
            center,
            r_unit * 1.5,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(245, 158, 11, 95)),
            48,
        );

        // 靶面主体 r = 1.0
        if !density_mode {
            painter.circle_filled(
                center,
                r_unit,
                Color32::from_rgba_unmultiplied(34, 197, 94, 24),
            );
        }
        painter.circle_stroke(center, r_unit, Stroke::new(1.6, palette::GREEN));
        painter.circle_stroke(
            center,
            r_unit * 0.66,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(56, 189, 248, 80)),
        );
        painter.circle_stroke(
            center,
            r_unit * 0.33,
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(56, 189, 248, 120)),
        );

        // 十字坐标轴
        let axis_stroke = Stroke::new(0.8, Color32::from_rgba_unmultiplied(148, 163, 184, 65));
        painter.line_segment(
            [
                Pos2::new(center.x - r_outer_miss, center.y),
                Pos2::new(center.x + r_outer_miss, center.y),
            ],
            axis_stroke,
        );
        painter.line_segment(
            [
                Pos2::new(center.x, center.y - r_outer_miss),
                Pos2::new(center.x, center.y + r_outer_miss),
            ],
            axis_stroke,
        );

        // 环标文字
        painter.text(
            Pos2::new(center.x + r_unit + 4.0, center.y - 6.0),
            Align2::LEFT_BOTTOM,
            "1.0R",
            FontId::proportional(9.5),
            palette::GREEN,
        );
        painter.text(
            Pos2::new(center.x + r_unit * 1.5 + 3.0, center.y - 6.0),
            Align2::LEFT_BOTTOM,
            "1.5R",
            FontId::proportional(9.0),
            palette::AMBER,
        );

        // 3. 绘制 1σ 散布椭圆（以 hit_centroid 为中心，spread_std 为半轴）
        if self.show_sigma_ellipse {
            let hc = &report.accuracy_heatmap.hit_centroid;
            let std = &report.accuracy_heatmap.spread_std;
            let ell_center = Pos2::new(center.x + hc.u * r_unit, center.y - hc.v * r_unit);
            let rx = (std.u_std * r_unit).max(2.0);
            let ry = (std.v_std * r_unit).max(2.0);
            draw_dashed_ellipse(
                &painter,
                ell_center,
                rx,
                ry,
                Stroke::new(1.5, palette::CYAN),
                56,
            );
        }

        // 4. 分支绘制：仅在非密度模式下绘制离散子弹散点 + 尾迹
        let mut hovered_shot: Option<&ShotEventRecord> = None;
        let mut best_hover_dist = 10.0_f32;
        let mut clicked_shot_id: Option<u32> = None;

        if !density_mode && !report.shot_events.is_empty() {
            let total_events = report.shot_events.len();
            let stride = if self.decimate_large_tracking && total_events > 900 {
                (total_events / 750).max(1)
            } else {
                1
            };

            for (idx, shot) in report.shot_events.iter().enumerate() {
                if !self.shot_filter.matches(shot) {
                    continue;
                }
                let is_selected = *ctx_state.selected_shot_id == Some(shot.shot_id);
                if stride > 1 && idx % stride != 0 && !is_selected {
                    continue;
                }
                // 将落点约束在 r <= 2.45 内以便外圈可见
                let r_raw = (shot.u_norm * shot.u_norm + shot.v_norm * shot.v_norm).sqrt();
                let (u_draw, v_draw) = if r_raw > 2.45 && r_raw > 0.0 {
                    let scale = 2.45 / r_raw;
                    (shot.u_norm * scale, shot.v_norm * scale)
                } else {
                    (shot.u_norm, shot.v_norm)
                };

                let pt = Pos2::new(center.x + u_draw * r_unit, center.y - v_draw * r_unit);

                let dot_color = if self.color_by_landing_type {
                    landing_type_color(&shot.landing_type)
                } else if shot.is_hit {
                    palette::GREEN
                } else {
                    palette::RED
                };

                if self.show_direction_tails {
                    if let Some((dx, dy)) = direction_sector_unit_vec(&shot.direction_sector) {
                        // 指向来向的短尾线（与拉枪方向相反）
                        let tail_len = 13.0;
                        let tail_end = Pos2::new(pt.x - dx * tail_len, pt.y + dy * tail_len);
                        painter.line_segment(
                            [tail_end, pt],
                            Stroke::new(1.2, dot_color.linear_multiply(0.55)),
                        );
                    }
                }

                let is_selected = *ctx_state.selected_shot_id == Some(shot.shot_id);
                let radius = if is_selected { 5.8 } else { 3.3 };

                painter.circle_filled(pt, radius, dot_color.linear_multiply(0.92));
                if is_selected {
                    painter.circle_stroke(pt, radius + 3.2, Stroke::new(2.0, palette::GOLD));
                }

                if let Some(hp) = hover_pos {
                    let d = hp.distance(pt);
                    if d < best_hover_dist {
                        best_hover_dist = d;
                        hovered_shot = Some(shot);
                    }
                }
            }

            // 点击选中最近子弹
            if response.clicked() {
                if let Some(shot) = hovered_shot {
                    clicked_shot_id = Some(shot.shot_id);
                }
            }
            if let Some(id) = clicked_shot_id {
                *ctx_state.selected_shot_id = Some(id);
            }
        } else if !density_mode && has_summary {
            // 旧版跟枪存档无 2D 停留网格且无逐发事件：在底部展示简洁提示
            painter.text(
                Pos2::new(center.x, rect.max.y - 10.0),
                Align2::CENTER_BOTTOM,
                "旧版跟枪存档无 2D 停留网格，已展示玫瑰环/质心/1σ；新对局将自动渲染热力云图",
                FontId::proportional(10.0),
                palette::TEXT_MUTED,
            );
        }

        // 5. 绘制命中质心 (青色十字) 与脱靶质心 (橙色菱形)
        let hc = &report.accuracy_heatmap.hit_centroid;
        let hc_pos = Pos2::new(
            center.x + hc.u.clamp(-2.4, 2.4) * r_unit,
            center.y - hc.v.clamp(-2.4, 2.4) * r_unit,
        );
        draw_cross_marker(&painter, hc_pos, 6.5, Stroke::new(2.0, palette::CYAN));

        let mc = &report.accuracy_heatmap.miss_centroid;
        let mc_pos = Pos2::new(
            center.x + mc.u.clamp(-2.4, 2.4) * r_unit,
            center.y - mc.v.clamp(-2.4, 2.4) * r_unit,
        );
        draw_diamond_marker(&painter, mc_pos, 6.0, palette::ORANGE);

        // 悬停提示
        if let Some((u_c, v_c, half_step, count, total)) = hovered_cell {
            let pct = if total > 0 {
                count as f32 * 100.0 / total as f32
            } else {
                0.0
            };
            let r_c = (u_c * u_c + v_c * v_c).sqrt();
            response.on_hover_ui_at_pointer(|ui| {
                ui.label(
                    RichText::new("跟枪靶面停留密度格")
                        .strong()
                        .color(palette::CYAN),
                );
                ui.label(format!(
                    "区域 u: [{:+.2}R, {:+.2}R]  |  v: [{:+.2}R, {:+.2}R]",
                    u_c - half_step,
                    u_c + half_step,
                    v_c - half_step,
                    v_c + half_step
                ));
                ui.label(format!("所在环带: {} (中心 r={:.2}R)", describe_radial_ring(r_c), r_c));
                ui.label(format!("停留帧数: {} / {} 帧 ({:.2}%)", count, total, pct));
            });
        } else if let Some(shot) = hovered_shot {
            response.on_hover_ui_at_pointer(|ui| {
                render_shot_tooltip(ui, shot);
            });
        }
    }
}

fn draw_radial_zone_bars(ui: &mut egui::Ui, report: &AiCoachSessionReport) {
    if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
        ui.label(
            RichText::new("⚠ RawInput 离线回填会话无 3D 靶点坐标，径向五环占比不可用（原始 JSON 中 bullseye=100% 为全零坐标占位，切勿作为真实靶心率）。")
                .size(11.5)
                .color(palette::AMBER),
        );
        return;
    }
    let rz = &report.accuracy_heatmap.radial_zone_pct;
    let zones: [(&str, f32, Color32); 5] = [
        ("靶心 (0 ~ 0.33R)", rz.bullseye_0_to_0_33, palette::CYAN),
        ("内环 (0.33 ~ 0.66R)", rz.inner_ring_0_33_to_0_66, palette::GREEN),
        ("边缘 (0.66 ~ 1.0R)", rz.outer_edge_0_66_to_1_0, palette::TEAL),
        ("近距脱靶 (1.0 ~ 1.5R)", rz.near_miss_1_0_to_1_5, palette::AMBER),
        ("远距脱靶 (> 1.5R)", rz.far_miss_gt_1_5, palette::RED),
    ];

    for (label, pct, color) in zones {
        ui.horizontal(|ui| {
            ui.add_sized(
                [140.0, 18.0],
                egui::Label::new(RichText::new(label).size(11.5).color(palette::TEXT_SECONDARY)),
            );
            let bar_w = (ui.available_width() - 52.0).max(60.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 14.0), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(rect, Rounding::same(4.0), palette::BG_ROOT);
            let frac = (pct / 100.0).clamp(0.0, 1.0);
            let fill_rect = Rect::from_min_size(rect.min, Vec2::new(rect.width() * frac, rect.height()));
            painter.rect_filled(fill_rect, Rounding::same(4.0), color);
            ui.label(
                RichText::new(format!("{:.1}%", pct))
                    .size(11.5)
                    .strong()
                    .color(color),
            );
        });
        ui.add_space(4.0);
    }
}

fn draw_quadrant_matrix(ui: &mut egui::Ui, report: &AiCoachSessionReport) {
    if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
        ui.label(
            RichText::new("⚠ RawInput 离线回填会话无 3D 靶点坐标，四象限分布不可用（原始 JSON 中右上象限=100% 为 (0,0) 边界归类占位）。")
                .size(11.5)
                .color(palette::AMBER),
        );
        return;
    }
    let q = &report.accuracy_heatmap.quadrant_distribution_pct;
    let max_q = q
        .top_left
        .max(q.top_right)
        .max(q.bottom_left)
        .max(q.bottom_right)
        .max(1.0);

    let cells: [[(&str, f32); 2]; 2] = [
        [("左上 (TL)", q.top_left), ("右上 (TR)", q.top_right)],
        [("左下 (BL)", q.bottom_left), ("右下 (BR)", q.bottom_right)],
    ];

    for row in cells {
        ui.columns(2, |cols| {
            for (idx, (name, pct)) in row.iter().enumerate() {
                let intensity = (*pct / max_q).clamp(0.0, 1.0);
                let bg = lerp_color(
                    Color32::from_rgb(22, 30, 44),
                    Color32::from_rgb(30, 88, 128),
                    intensity,
                );
                egui::Frame::none()
                    .fill(bg)
                    .stroke(Stroke::new(
                        1.0,
                        if intensity > 0.85 {
                            palette::CYAN
                        } else {
                            palette::BORDER
                        },
                    ))
                    .rounding(Rounding::same(6.0))
                    .inner_margin(Margin::symmetric(10.0, 8.0))
                    .show(&mut cols[idx], |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(*name)
                                    .size(11.5)
                                    .color(palette::TEXT_SECONDARY),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!("{:.1}%", pct))
                                        .size(15.0)
                                        .strong()
                                        .color(palette::TEXT_PRIMARY),
                                );
                            });
                        });
                    });
            }
        });
        ui.add_space(6.0);
    }
}

fn draw_centroid_diagnosis(ui: &mut egui::Ui, report: &AiCoachSessionReport) {
    let hm = &report.accuracy_heatmap;
    let hc = &hm.hit_centroid;
    let mc = &hm.miss_centroid;
    let std = &hm.spread_std;

    egui::Grid::new("centroid_metrics_grid")
        .num_columns(3)
        .spacing([14.0, 6.0])
        .show(ui, |ui| {
            ui.label(RichText::new("命中质心 (u, v)").size(11.5).color(palette::TEXT_SECONDARY));
            ui.label(
                RichText::new(format!("({:+.3}, {:+.3})", hc.u, hc.v))
                    .size(12.5)
                    .strong()
                    .color(palette::CYAN),
            );
            ui.label(
                RichText::new(describe_offset_quadrant(hc.u, hc.v, 0.08))
                    .size(11.5)
                    .color(palette::TEXT_MUTED),
            );
            ui.end_row();

            ui.label(RichText::new("脱靶质心 (u, v)").size(11.5).color(palette::TEXT_SECONDARY));
            ui.label(
                RichText::new(format!("({:+.3}, {:+.3})", mc.u, mc.v))
                    .size(12.5)
                    .strong()
                    .color(palette::ORANGE),
            );
            ui.label(
                RichText::new(describe_offset_quadrant(mc.u, mc.v, 0.15))
                    .size(11.5)
                    .color(palette::AMBER),
            );
            ui.end_row();

            ui.label(RichText::new("1σ 散布标准差").size(11.5).color(palette::TEXT_SECONDARY));
            ui.label(
                RichText::new(format!("σu = {:.3}   σv = {:.3}", std.u_std, std.v_std))
                    .size(12.5)
                    .strong()
                    .color(palette::TEXT_PRIMARY),
            );
            let anisotropy_note = if std.u_std > std.v_std * 1.25 {
                "水平散布偏宽"
            } else if std.v_std > std.u_std * 1.25 {
                "垂直散布偏宽"
            } else {
                "水平/垂直散布均衡"
            };
            ui.label(RichText::new(anisotropy_note).size(11.5).color(palette::TEXT_MUTED));
            ui.end_row();
        });

    ui.add_space(6.0);
    let diag_text = build_spatial_diagnosis_text(report);
    egui::Frame::none()
        .fill(palette::BG_ROOT)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(6.0))
        .inner_margin(Margin::symmetric(10.0, 7.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!("诊断: {}", diag_text))
                    .size(11.5)
                    .color(palette::TEXT_PRIMARY),
            );
            ui.label(
                RichText::new(format!("坐标系: {}", hm.coordinate_system))
                    .size(10.0)
                    .color(palette::TEXT_MUTED),
            );
        });
}

fn build_spatial_diagnosis_text(report: &AiCoachSessionReport) -> String {
    let hm = &report.accuracy_heatmap;
    if is_backfill_coordinate_system(&hm.coordinate_system) {
        return "RawInput 离线回填会话无 3D 靶点空间坐标，质心与散点不可用；请查看反应漏斗、拉枪动力学与平滑度面板。".to_string();
    }
    if report.shot_events.is_empty() && !has_heatmap_summary(report) {
        return "本局无开火落点记录 (0 发)。".to_string();
    }
    let mc = &hm.miss_centroid;
    let hc = &hm.hit_centroid;
    let q = &hm.quadrant_distribution_pct;

    let quads = [
        ("右上象限", q.top_right),
        ("左上象限", q.top_left),
        ("左下象限", q.bottom_left),
        ("右下象限", q.bottom_right),
    ];
    let top_q = quads
        .iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap();

    let miss_mag = (mc.u * mc.u + mc.v * mc.v).sqrt();
    let hit_mag = (hc.u * hc.u + hc.v * hc.v).sqrt();

    if miss_mag > 0.35 {
        format!(
            "脱靶质心显著{} (偏移 {:.2}R)，且 {} 占比最高 ({:.1}%)。",
            describe_offset_quadrant(mc.u, mc.v, 0.15),
            miss_mag,
            top_q.0,
            top_q.1
        )
    } else if hit_mag > 0.20 {
        format!(
            "命中质心轻度{} (偏移 {:.2}R)，建议微调瞄准基线。",
            describe_offset_quadrant(hc.u, hc.v, 0.08),
            hit_mag
        )
    } else {
        format!(
            "落点质心整体居中均衡，最高热区位于 {} ({:.1}%)。",
            top_q.0, top_q.1
        )
    }
}
