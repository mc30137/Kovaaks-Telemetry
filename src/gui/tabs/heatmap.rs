//! Tab 1 —— 靶面热力图、五环分布与四象限分析（`src/gui/tabs/heatmap.rs`）。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{self, *};

use crate::gui::aimlabs_heatmap::{
    build_aimlabs_heatmap_image, extract_valid_density_grid, report_has_heatmap_summary,
    AimlabsSourceMode, AIMLABS_EXTENT_R,
};
use crate::gui::app::{TabSharedContext, TelemetryTab};
use crate::gui::data::*;
use crate::gui::i18n::{tr, UiLang};
use crate::gui::tabs::*;
use crate::gui::theme::{palette, RichTextExt};
use crate::gui::widgets::*;
use crate::types::*;

/// 径向环带双语描述
fn radial_ring_label(r: f32, lang: UiLang) -> &'static str {
    if r <= 0.33 {
        tr(lang, "靶心 (0~0.33R)", "Bullseye (0~0.33R)")
    } else if r <= 0.66 {
        tr(lang, "内环 (0.33~0.66R)", "Inner Ring (0.33~0.66R)")
    } else if r <= 1.0 {
        tr(lang, "边缘命中 (0.66~1.0R)", "Outer Hit (0.66~1.0R)")
    } else if r <= 1.5 {
        tr(lang, "近距脱靶 (1.0~1.5R)", "Near Miss (1.0~1.5R)")
    } else {
        tr(lang, "远距脱靶 (>1.5R)", "Far Miss (>1.5R)")
    }
}

/// 靶面热力图视觉风格（支持在新版 Aimlabs 3D 热力球与旧版经典靶面之间自由切换）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeatmapVisualStyle {
    /// 新版：Aimlabs 风格 3D 珠光球连续热力图 + 球外发光脱靶蓝点
    AimlabsSphere,
    /// 旧版：经典双层靶环 + 8 扇区脱靶玫瑰环 + 散点 / 离散网格
    ClassicTarget,
    FovScreenZones,
}

// ============================================================================
// Tab 1: 靶面热力图、五环分布与四象限分析 (Heatmap & Spatial Distribution)
// ============================================================================

pub(crate) struct HeatmapTab {
    fov_metric: usize,
    visual_style: HeatmapVisualStyle,
    aimlabs_show_centroid: bool,
    aimlabs_show_sigma: bool,
    aimlabs_tex_cache: Option<(String, AimlabsSourceMode, egui::TextureHandle)>,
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
            fov_metric: 0,
            visual_style: HeatmapVisualStyle::AimlabsSphere,
            aimlabs_show_centroid: false,
            aimlabs_show_sigma: false,
            aimlabs_tex_cache: None,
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

/// 判定热力图右侧/外圈汇总统计（五环/四象限/质心/密度网格）是否包含真实 3D 采样信息
fn has_heatmap_summary(report: &AiCoachSessionReport) -> bool {
    report_has_heatmap_summary(report)
}

/// 校验并提取可用的 2D 靶面停留密度网格
fn valid_density_grid(report: &AiCoachSessionReport) -> Option<&TrackingHeatmapGrid> {
    extract_valid_density_grid(report)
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
    palette::tint(Color32::from_rgb(r.round() as u8, g.round() as u8, b.round() as u8), alpha)
}

/// 单格驻留峰占靶内样本比例（>0.30 时触发双层稳健归一化提示）。
/// Air Pure 旧存档的 `(row14,col9)=10237 / 25889 = 39.5%` 会在这里被识别。
fn single_cell_spike_share(grid: &TrackingHeatmapGrid) -> Option<f32> {
    if grid.total_samples == 0 || grid.in_bounds_samples == 0 {
        return None;
    }
    let max_cell = grid.cells.iter().copied().max().unwrap_or(0) as f32;
    Some(max_cell / grid.in_bounds_samples as f32)
}

impl TelemetryTab for HeatmapTab {
    fn name(&self) -> &'static str {
        "热力图 & 结论"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let lang = ctx_state.lang;
        let coord = &report.accuracy_heatmap.coordinate_system;
        let is_backfill = is_backfill_coordinate_system(coord);
        if is_backfill {
            render_backfill_warning_banner(
                ui,
                tr(
                    lang,
                    "当前会话为纯 RawInput 历史录制离线回填 (backfilled_rawinput_only_no_3d_target_pos)",
                    "Backfilled RawInput-only session (backfilled_rawinput_only_no_3d_target_pos)",
                ),
                tr(
                    lang,
                    "因离线回填缺少 UE4 实时 3D 靶标世界坐标，所有 shot_events 的 (u_norm, v_norm, r_norm) 均为 (0.0, 0.0, 0.0) 占位。已自动拦截靶面散点与五环/四象限渲染，避免误判为 100% 靶心命中！请切换至「反应 & 动力学 / 平滑 & 疲劳 / 逐发时序」查看真实鼠标轨迹指标，或在左侧导航「AI 教练」查看降级诊断简报。",
                    "Because offline backfill lacks UE4 3D target coordinates, all shot_events use (0.0, 0.0, 0.0) placeholders. Target scatter and ring/quadrant rendering are blocked to avoid false 100% bullseye readings. Switch to Reaction & Kinetics / Smoothness & Fatigue / Timeline, or AI Coach in the left navigation, for valid trajectory metrics.",
                ),
            );
            ui.add_space(8.0);
        }

        let has_grid = valid_density_grid(report).is_some();
        let has_shots = !report.shot_events.is_empty();
        let has_summary = has_heatmap_summary(report);
        let density_mode = has_grid
            && (!has_shots || is_continuous_beam_tracking(report) || self.prefer_density_overlay);

        let fov = self.visual_style == HeatmapVisualStyle::FovScreenZones;
        let headline = if fov {
            crate::gui::review_charts::fov_verdict(
                report.accuracy_heatmap.fov_zone_grid.as_ref(),
                lang,
            )
        } else {
            build_spatial_diagnosis_text(report, lang)
        };
        let left_card_title = match self.visual_style {
            HeatmapVisualStyle::FovScreenZones => tr(lang, "屏幕视野分区", "Screen FOV zones"),
            HeatmapVisualStyle::AimlabsSphere => tr(lang, "精准度热力图", "Accuracy Heatmap"),
            HeatmapVisualStyle::ClassicTarget => {
                if density_mode {
                    tr(
                        lang,
                        "靶面停留密度热力图 & 8 扇区脱靶玫瑰环",
                        "Dwell Density Heatmap & 8-Sector Miss Rose",
                    )
                } else if !has_shots && has_summary && !is_backfill {
                    tr(
                        lang,
                        "靶面空间分布与 8 扇区脱靶玫瑰环 (跟枪汇总)",
                        "Spatial Distribution & 8-Sector Miss Rose (Tracking Summary)",
                    )
                } else {
                    tr(
                        lang,
                        "双层靶面落点热力图 & 8 扇区脱靶玫瑰环",
                        "Dual-Ring Hit Heatmap & 8-Sector Miss Rose",
                    )
                }
            }
        };

        let acc_badge = if is_continuous_beam_tracking(report) && report.tracking_analysis.applicable {
            format!(
                "{} : {:.1}%",
                tr(lang, "在靶率", "On-Target"),
                report.tracking_analysis.time_on_target_pct
            )
        } else {
            format!(
                "{} : {:.2}%",
                tr(lang, "精准度", "Accuracy"),
                report.overall_summary.accuracy_pct
            )
        };
        let acc_badge_color = if report.overall_summary.accuracy_pct >= 85.0 {
            palette::GREEN
        } else {
            palette::accent()
        };

        let render_left = |tab: &mut Self,
                           ui: &mut egui::Ui,
                           ctx_state: &mut TabSharedContext<'_>,
                           min_outer_height: Option<f32>|
         -> (egui::Response, f32) {
            // 左侧：Aimlabs 3D 热力球 (新版) / 经典靶面玫瑰环 (旧版)，支持随时切换
            render_section_card_with_badge_help_aligned(
                ui,
                left_card_title,
                crate::gui::glossary::texts::HEATMAP,
                &acc_badge,
                acc_badge_color,
                min_outer_height,
                |ui| {
                    // 顶部风格切换胶囊栏 + 辅助开关
                    ui.horizontal_wrapped(|ui| {
                        render_segmented_pill_bar(
                            ui,
                            &mut tab.visual_style,
                            &[
                                (
                                    HeatmapVisualStyle::AimlabsSphere,
                                    tr(lang, "Aimlabs 热力球 (新版)", "Aimlabs Sphere (New)"),
                                ),
                                (
                                    HeatmapVisualStyle::ClassicTarget,
                                    tr(lang, "经典靶面 (旧版)", "Classic Target (Legacy)"),
                                ),
                                (
                                    HeatmapVisualStyle::FovScreenZones,
                                    tr(lang, "屏幕视野分区 (FOV)", "Screen FOV zones"),
                                ),
                            ],
                        );
                        if has_grid && has_shots && !is_continuous_beam_tracking(report) {
                            ui.add_space(4.0);
                            ui.checkbox(
                                &mut tab.prefer_density_overlay,
                                tr(lang, "按连续停留分布渲染", "Render Continuous Dwell Density"),
                            );
                        }
                    });

                    ui.add_space(6.0);

                    match tab.visual_style {
                        HeatmapVisualStyle::FovScreenZones => crate::gui::review_charts::fov_grid(
                            ui,
                            report.accuracy_heatmap.fov_zone_grid.as_ref(),
                            &mut tab.fov_metric,
                            lang,
                        ),
                        HeatmapVisualStyle::AimlabsSphere => {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(tr(lang, "缩放:", "Zoom:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                ui.add(
                                    egui::Slider::new(&mut tab.zoom_level, 0.85..=2.0)
                                        .text("x")
                                        .fixed_decimals(2),
                                );
                                if (tab.zoom_level - 1.0).abs() > 1e-2
                                    && ui.small_button(tr(lang, "重置", "Reset")).clicked()
                                {
                                    tab.zoom_level = 1.0;
                                }
                            });
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.checkbox(
                                    &mut tab.aimlabs_show_centroid,
                                    tr(lang, "显示质心", "Show Centroid"),
                                );
                                ui.checkbox(
                                    &mut tab.aimlabs_show_sigma,
                                    tr(lang, "显示 1σ 椭圆", "Show 1σ Ellipse"),
                                );
                            });

                            if has_shots && !density_mode {
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(tr(lang, "筛选:", "Filter:"))
                                            .size(11.5)
                                            .color(palette::TEXT_SECONDARY),
                                    );
                                    for f in [
                                        ShotFilter::All,
                                        ShotFilter::HitsOnly,
                                        ShotFilter::MissesOnly,
                                        ShotFilter::OvershootOnly,
                                        ShotFilter::UndershootOnly,
                                    ] {
                                        ui.selectable_value(
                                            &mut tab.shot_filter,
                                            f,
                                            f.label_i18n(lang),
                                        );
                                    }
                                });
                            }

                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                render_legend_dot(
                                    ui,
                                    Color32::from_rgb(42, 200, 255),
                                    tr(lang, "低", "Low"),
                                );
                                render_legend_dot(
                                    ui,
                                    Color32::from_rgb(84, 244, 150),
                                    tr(lang, "中", "Med"),
                                );
                                render_legend_dot(
                                    ui,
                                    Color32::from_rgb(252, 234, 82),
                                    tr(lang, "偏高", "High"),
                                );
                                render_legend_dot(
                                    ui,
                                    Color32::from_rgb(255, 86, 214),
                                    tr(lang, "高密热点", "Peak"),
                                );
                                render_legend_dot(
                                    ui,
                                    Color32::from_rgb(56, 189, 248),
                                    tr(lang, "球外蓝点: 脱靶/偏靶", "Outer Dots: Misses"),
                                );
                            });
                            ui.add_space(6.0);

                            tab.draw_aimlabs_heatmap(ui, report, ctx_state);
                        }
                        HeatmapVisualStyle::ClassicTarget => {
                            ui.horizontal_wrapped(|ui| {
                                ui.checkbox(
                                    &mut tab.show_sigma_ellipse,
                                    tr(lang, "显示 1σ 散布椭圆", "Show 1σ Ellipse"),
                                );
                                if !density_mode && has_shots {
                                    ui.checkbox(
                                        &mut tab.color_by_landing_type,
                                        tr(lang, "按着陆类型着色", "Color by Landing"),
                                    );
                                    ui.checkbox(
                                        &mut tab.show_direction_tails,
                                        tr(lang, "显示拉枪方向短尾迹", "Show Direction Tails"),
                                    );
                                    if report.shot_events.len() > 800 {
                                        ui.checkbox(
                                            &mut tab.decimate_large_tracking,
                                            tr(
                                                lang,
                                                "大样本智能抽稀 (60fps)",
                                                "Decimate Large Runs (60fps)",
                                            ),
                                        );
                                    }
                                }
                            });

                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(tr(lang, "视图缩放:", "Zoom:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                ui.add(
                                    egui::Slider::new(&mut tab.zoom_level, 0.75..=2.25)
                                        .text("x")
                                        .fixed_decimals(2),
                                );
                                if (tab.zoom_level - 1.0).abs() > 1e-2
                                    && ui.small_button(tr(lang, "重置缩放", "Reset Zoom")).clicked()
                                {
                                    tab.zoom_level = 1.0;
                                }
                                if !density_mode && has_shots {
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new(tr(lang, "筛选:", "Filter:"))
                                            .size(11.5)
                                            .color(palette::TEXT_SECONDARY),
                                    );
                                    for f in [
                                        ShotFilter::All,
                                        ShotFilter::HitsOnly,
                                        ShotFilter::MissesOnly,
                                        ShotFilter::OvershootOnly,
                                        ShotFilter::UndershootOnly,
                                    ] {
                                        ui.selectable_value(
                                            &mut tab.shot_filter,
                                            f,
                                            f.label_i18n(lang),
                                        );
                                    }
                                }
                            });

                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                if density_mode {
                                    if let Some(grid) = valid_density_grid(report) {
                                        ui.label(
                                            RichText::new(match lang {
                                                UiLang::Zh => format!(
                                                    "停留密度 ({}×{}, 有效帧 {}):",
                                                    grid.grid_size,
                                                    grid.grid_size,
                                                    grid.total_samples
                                                ),
                                                UiLang::En => format!(
                                                    "Dwell Density ({}×{}, {} frames):",
                                                    grid.grid_size,
                                                    grid.grid_size,
                                                    grid.total_samples
                                                ),
                                            })
                                            .size(11.0)
                                            .color(palette::TEXT_SECONDARY),
                                        );
                                    }
                                    render_legend_dot(
                                        ui,
                                        Color32::from_rgb(56, 189, 248).linear_multiply(0.55),
                                        tr(lang, "低", "Low"),
                                    );
                                    render_legend_dot(
                                        ui,
                                        palette::GREEN,
                                        tr(lang, "中", "Med"),
                                    );
                                    render_legend_dot(
                                        ui,
                                        palette::GOLD,
                                        tr(lang, "高", "High"),
                                    );
                                    render_legend_dot(
                                        ui,
                                        palette::RED,
                                        tr(lang, "热点", "Hot"),
                                    );
                                } else if tab.color_by_landing_type {
                                    render_legend_dot(
                                        ui,
                                        palette::GREEN,
                                        tr(lang, "一步到位 (ON_TARGET)", "On Target"),
                                    );
                                    render_legend_dot(
                                        ui,
                                        palette::RED,
                                        tr(lang, "过冲 (OVERSHOOT)", "Overshoot"),
                                    );
                                    render_legend_dot(
                                        ui,
                                        palette::AMBER,
                                        tr(lang, "不足 (UNDERSHOOT)", "Undershoot"),
                                    );
                                } else {
                                    render_legend_dot(
                                        ui,
                                        palette::GREEN,
                                        tr(lang, "命中 (r≤1.0R)", "Hit (r≤1.0R)"),
                                    );
                                    render_legend_dot(
                                        ui,
                                        palette::RED,
                                        tr(lang, "脱靶 (r>1.0R)", "Miss (r>1.0R)"),
                                    );
                                }
                                render_legend_dot(
                                    ui,
                                    palette::accent(),
                                    tr(lang, "命中质心", "Hit Centroid"),
                                );
                                render_legend_dot(
                                    ui,
                                    palette::ORANGE,
                                    tr(lang, "脱靶质心", "Miss Centroid"),
                                );
                            });
                            ui.add_space(6.0);

                            tab.draw_target_heatmap(ui, report, ctx_state, density_mode);
                        }
                    }
                },
            )
        };

        let render_spatial_details_cards = |ui: &mut egui::Ui| {
            let draw_rings = |ui: &mut egui::Ui, min_h: Option<f32>| -> (egui::Response, f32) {
                render_section_card_aligned(
                    ui,
                    tr(
                        lang,
                        "五层径向环分布 (Radial Zone Distribution)",
                        "Radial Zone Distribution (5 Rings)",
                    ),
                    min_h,
                    |ui| {
                        draw_radial_zone_bars(ui, report, lang);
                    },
                )
            };
            let draw_quads = |ui: &mut egui::Ui, min_h: Option<f32>| -> (egui::Response, f32) {
                render_section_card_aligned(
                    ui,
                    tr(
                        lang,
                        "四象限落点热区矩阵 (Quadrant Distribution)",
                        "Quadrant Distribution Matrix",
                    ),
                    min_h,
                    |ui| {
                        draw_quadrant_matrix(ui, report, lang);
                    },
                )
            };
            let draw_centroid = |ui: &mut egui::Ui, min_h: Option<f32>| -> (egui::Response, f32) {
                render_section_card_aligned(
                    ui,
                    tr(
                        lang,
                        "质心偏移与散布诊断 (Centroid & Spread)",
                        "Centroid Offset & Spread Diagnosis",
                    ),
                    min_h,
                    |ui| {
                        draw_centroid_diagnosis(ui, report, lang);
                    },
                )
            };

            let avail_row_w = ui.available_width();
            if avail_row_w >= 980.0 {
                let row_id = ui
                    .id()
                    .with(("heatmap_spatial_row_h", 3usize, (avail_row_w / 16.0).round() as i32));
                let prev_h: f32 = ui.ctx().data(|d| d.get_temp::<f32>(row_id).unwrap_or(0.0));
                let min_h = (prev_h > 0.0).then_some(prev_h);
                let mut max_nat = 0.0_f32;
                ui.columns(3, |cols| {
                    max_nat = max_nat.max(draw_rings(&mut cols[0], min_h).1);
                    max_nat = max_nat.max(draw_quads(&mut cols[1], min_h).1);
                    max_nat = max_nat.max(draw_centroid(&mut cols[2], min_h).1);
                });
                ui.ctx().data_mut(|d| d.insert_temp(row_id, max_nat));
                if (max_nat - prev_h).abs() > 0.5 {
                    ui.ctx().request_repaint();
                }
            } else if avail_row_w >= 640.0 {
                let row_id = ui
                    .id()
                    .with(("heatmap_spatial_row_h", 2usize, (avail_row_w / 16.0).round() as i32));
                let prev_h: f32 = ui.ctx().data(|d| d.get_temp::<f32>(row_id).unwrap_or(0.0));
                let min_h = (prev_h > 0.0).then_some(prev_h);
                let mut max_nat = 0.0_f32;
                ui.columns(2, |cols| {
                    max_nat = max_nat.max(draw_rings(&mut cols[0], min_h).1);
                    max_nat = max_nat.max(draw_quads(&mut cols[1], min_h).1);
                });
                ui.ctx().data_mut(|d| d.insert_temp(row_id, max_nat));
                if (max_nat - prev_h).abs() > 0.5 {
                    ui.ctx().request_repaint();
                }
                ui.add_space(10.0);
                draw_centroid(ui, None);
            } else {
                ui.vertical(|ui| {
                    draw_rings(ui, None);
                    ui.add_space(10.0);
                    draw_quads(ui, None);
                    ui.add_space(10.0);
                    draw_centroid(ui, None);
                });
            }
        };

        let render_right = |ui: &mut egui::Ui,
                            ctx_state: &mut TabSharedContext<'_>,
                            left_outer_h: Option<f32>,
                            left_natural_h: Option<f32>|
         -> f32 {
            let right_top_y = ui.cursor().top();
            crate::gui::review_charts::render_core_conclusions_card(
                ui,
                report,
                ctx_state,
                &headline,
                fov,
            );
            ui.add_space(10.0);
            let used_above_bot = (ui.cursor().top() - right_top_y).max(0.0);
            let bot_target_h = match (left_outer_h, left_natural_h) {
                (Some(l_outer), Some(l_nat)) if l_nat - used_above_bot >= 110.0 => {
                    Some((l_outer - used_above_bot).max(110.0))
                }
                _ => None,
            };
            let bot_resp = if let Some((conclusions, subtitle)) =
                crate::gui::comparison_insights::compute_scenario_history_conclusions(
                    report,
                    ctx_state.all_sessions,
                    ctx_state.current_session_path,
                    ctx_state.is_aggregated_view,
                    lang,
                )
            {
                crate::gui::comparison_insights::render_conclusions_card_aligned(
                    ui,
                    &conclusions,
                    lang,
                    Some(&subtitle),
                    "heatmap_scenario_comparison_insights_scroll",
                    bot_target_h,
                )
                .0
            } else {
                render_section_card_aligned(
                    ui,
                    tr(lang, "智能对比结论", "Comparison Insights"),
                    bot_target_h,
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr(
                                    lang,
                                    "暂无同场景历史对局，完成第 2 局后将在此自动对比历史均值变化。",
                                    "No prior runs for this scenario yet; play a 2nd run to compare against your scenario average.",
                                ))
                                .size(11.5)
                                .color(palette::TEXT_MUTED),
                            )
                            .wrap(),
                        );
                    },
                )
                .0
            };
            (bot_resp.rect.bottom() - right_top_y).max(0.0)
        };

        let avail_w = ui.available_width();
        if avail_w >= 860.0 {
            let gap = 12.0;
            let left_w = (avail_w * 0.42).clamp(380.0, 520.0);
            let right_w = (avail_w - left_w - gap).max(380.0);
            let pair_id = ui.id().with((
                "heatmap_top_pair_left_h",
                (avail_w / 16.0).round() as i32,
                self.visual_style as u8,
            ));
            let prev_left_min_h: f32 = ui.ctx().data(|d| d.get_temp::<f32>(pair_id).unwrap_or(0.0));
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
                        let (l_resp, l_nat) = render_left(
                            self,
                            ui,
                            ctx_state,
                            (prev_left_min_h > 0.0).then_some(prev_left_min_h),
                        );
                        left_outer_h = l_resp.rect.height();
                        left_natural_h = l_nat;
                    },
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(right_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(right_w);
                        right_outer_h = render_right(
                            ui,
                            ctx_state,
                            Some(left_outer_h),
                            Some(left_natural_h),
                        );
                    },
                );
            });
            let next_left_min_h = if right_outer_h > left_natural_h + 0.5 {
                right_outer_h
            } else {
                0.0
            };
            ui.ctx().data_mut(|d| d.insert_temp(pair_id, next_left_min_h));
            if (next_left_min_h - prev_left_min_h).abs() > 0.5 {
                ui.ctx().request_repaint();
            }
        } else {
            render_right(ui, ctx_state, None, None);
            ui.add_space(10.0);
            render_left(self, ui, ctx_state, None);
        }

        if !fov {
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(tr(lang, "空间分布明细", "Spatial Details"))
                        .size(14.0)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new(tr(
                        lang,
                        "五层径向环 · 四象限落点 · 质心偏移与散布",
                        "5-Ring Zones · Quadrants · Centroid & Spread",
                    ))
                    .size(11.5)
                    .color(palette::TEXT_MUTED),
                );
            });
            ui.add_space(8.0);
            render_spatial_details_cards(ui);
        }

        // 任务包 J：单格驻留峰诊断。Air Pure 旧存档的 10237/25889 会被识别为
        // 39.5%，提示当前图像已使用 P98/P95 双层稳健归一化，而非绝对峰值。
        if let Some(grid) = report.accuracy_heatmap.tracking_density_grid.as_ref() {
            if let Some(share) = single_cell_spike_share(grid).filter(|v| *v > 0.30) {
                ui.add_space(8.0);
                Frame::none()
                    .fill(palette::AMBER.linear_multiply(0.14))
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(8.0))
                    .inner_margin(Margin::symmetric(10.0, 8.0))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!(
                                "⚠ {} {:.1}{}",
                                tr(
                                    lang,
                                    "检测到单格驻留峰值占比",
                                    "Single-cell dwell spike detected:",
                                ),
                                share * 100.0,
                                tr(
                                    lang,
                                    "%（可能包含静止凝视帧），已启用双层稳健分位归一化以还原靶内分布与靶外脱靶层。",
                                    "% (possibly static gaze frames); dual-layer robust percentile normalization keeps the in-target distribution and out-of-target miss layer visible.",
                                )
                            ))
                            .size(10.5)
                            .color(palette::AMBER),
                        );
                    });
            }
        }
    }
}

/// 计算 Aimlabs 正方形热力球纹理在任意宽高比画布内的 1:1 等比绘制区域、UV 裁剪区与每 1.0R 像素尺度 `r_unit`。
///
/// 无论画布在全屏/宽屏下是否被列布局横向拉伸，均保证水平与垂直 UV 像素密度严格一致，
/// 防止热力球被拉扁为椭圆，并使缩放 `zoom ∈ [0.85, 2.0]` 在全区间内与覆盖层/鼠标坐标严格对齐。
fn compute_aimlabs_texture_layout(inner: Rect, zoom: f32) -> (Rect, Rect, f32) {
    let zoom = zoom.clamp(0.85, 2.0);
    let side = inner.width().min(inner.height()).max(1.0);
    let full_tex_px = side * zoom;
    let full_tex_rect = Rect::from_center_size(inner.center(), Vec2::splat(full_tex_px));
    let draw_rect = full_tex_rect.intersect(inner);
    let u0 = ((draw_rect.min.x - full_tex_rect.min.x) / full_tex_px).clamp(0.0, 1.0);
    let v0 = ((draw_rect.min.y - full_tex_rect.min.y) / full_tex_px).clamp(0.0, 1.0);
    let u1 = ((draw_rect.max.x - full_tex_rect.min.x) / full_tex_px).clamp(0.0, 1.0);
    let v1 = ((draw_rect.max.y - full_tex_rect.min.y) / full_tex_px).clamp(0.0, 1.0);
    let uv_rect = Rect::from_min_max(Pos2::new(u0, v0), Pos2::new(u1, v1));
    let vis_extent = AIMLABS_EXTENT_R / zoom;
    let r_unit = (side * 0.5) / vis_extent;
    (draw_rect, uv_rect, r_unit)
}

impl HeatmapTab {
    /// 绘制新版 Aimlabs 风格 3D 珠光热力球（支持 GPU UV 无损缩放与悬停/点击交互）
    fn draw_aimlabs_heatmap(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let lang = ctx_state.lang;
        let avail = ui.available_width().clamp(240.0, 420.0);
        let size = Vec2::splat(avail);
        let sense = if report.shot_events.is_empty() {
            Sense::hover()
        } else {
            Sense::click()
        };
        let (response, painter) = ui
            .vertical_centered(|ui| ui.allocate_painter(size, sense))
            .inner;
        let rect = response.rect;
        let center = rect.center();

        // 纯暗炭黑画布背景
        painter.rect_filled(rect, Rounding::same(12.0), palette::BG_CANVAS);

        if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
            painter.rect_stroke(rect, Rounding::same(12.0), Stroke::new(1.0, palette::BORDER));
            painter.text(
                center,
                Align2::CENTER_CENTER,
                tr(
                    lang,
                    "RawInput 离线回填会话 — 无 3D 靶面落点坐标\n(已拦截全零 (0.0, 0.0) 伪靶心渲染)",
                    "Backfilled RawInput Session — No 3D Target Coordinates\n(Zero-placeholder scatter suppressed)",
                ),
                FontId::proportional(14.0),
                palette::AMBER,
            );
            return;
        }

        // 计算缓存键：切换对局 / 聚合范围 / 筛选条件 / 连续覆盖开关时自动重建 256×256 纹理
        let grid_samples = report
            .accuracy_heatmap
            .tracking_density_grid
            .as_ref()
            .map(|g| g.total_samples)
            .unwrap_or(0);
        let cache_key = format!(
            "{}|{}|{}|{}|{}|{}|{:?}|{}",
            report.session_meta.scenario_name,
            report.session_meta.timestamp_utc,
            ctx_state.is_aggregated_view,
            ctx_state.aggregated_run_count,
            report.shot_events.len(),
            grid_samples,
            self.shot_filter,
            self.prefer_density_overlay
        );

        let needs_rebuild = self
            .aimlabs_tex_cache
            .as_ref()
            .map(|(k, _, _)| k != &cache_key)
            .unwrap_or(true);
        if needs_rebuild {
            let (img, mode) =
                build_aimlabs_heatmap_image(report, self.shot_filter, self.prefer_density_overlay);
            let tex = ui.ctx().load_texture(
                format!("aimlabs_heatmap_{}", cache_key),
                img,
                egui::TextureOptions::LINEAR,
            );
            self.aimlabs_tex_cache = Some((cache_key, mode, tex));
        }

        let zoom = self.zoom_level.clamp(0.85, 2.0);
        let vis_extent = AIMLABS_EXTENT_R / zoom;
        let (draw_rect, uv_rect, r_unit) =
            compute_aimlabs_texture_layout(rect.shrink(1.0), zoom);

        let mut source_mode = AimlabsSourceMode::Empty;
        if let Some((_, mode, tex)) = &self.aimlabs_tex_cache {
            source_mode = *mode;
            if draw_rect.is_positive() {
                let mut mesh = egui::Mesh::with_texture(tex.id());
                mesh.add_rect_with_uv(draw_rect, uv_rect, Color32::WHITE);
                painter.add(Shape::mesh(mesh));
            }
        }

        // 外框细描边（放在纹理上层，呈现干净圆角边）
        painter.rect_stroke(rect, Rounding::same(12.0), Stroke::new(1.0, palette::BORDER));

        // 可选叠加：1σ 散布椭圆与质心标记
        if self.aimlabs_show_sigma && source_mode != AimlabsSourceMode::Empty {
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
                Stroke::new(1.3, palette::accent().linear_multiply(0.85)),
                56,
            );
        }
        if self.aimlabs_show_centroid && source_mode != AimlabsSourceMode::Empty {
            let hc = &report.accuracy_heatmap.hit_centroid;
            let hc_pos = Pos2::new(
                center.x + hc.u.clamp(-vis_extent, vis_extent) * r_unit,
                center.y - hc.v.clamp(-vis_extent, vis_extent) * r_unit,
            );
            draw_cross_marker(&painter, hc_pos, 6.0, Stroke::new(2.0, palette::accent()));
            let mc = &report.accuracy_heatmap.miss_centroid;
            let mc_pos = Pos2::new(
                center.x + mc.u.clamp(-vis_extent, vis_extent) * r_unit,
                center.y - mc.v.clamp(-vis_extent, vis_extent) * r_unit,
            );
            draw_diamond_marker(&painter, mc_pos, 5.5, palette::ORANGE);
        }

        // 若已通过点击选中某发子弹，在 Aimlabs 球面上保留轻量金色高亮环便于跨 Tab 联动
        if let Some(sel_id) = *ctx_state.selected_shot_id {
            if let Some(shot) = report.shot_events.iter().find(|s| s.shot_id == sel_id) {
                let pt = Pos2::new(
                    center.x + shot.u_norm * r_unit,
                    center.y - shot.v_norm * r_unit,
                );
                if rect.contains(pt) {
                    painter.circle_stroke(pt, 7.0, Stroke::new(1.8, palette::GOLD));
                }
            }
        }

        // 模式提示微胶囊（仅在旧存档近似重建或空局时提示）
        if source_mode == AimlabsSourceMode::LegacySummaryApprox {
            painter.text(
                Pos2::new(rect.min.x + 12.0, rect.max.y - 10.0),
                Align2::LEFT_BOTTOM,
                tr(
                    lang,
                    "旧版跟枪存档无 2D 网格，当前由质心与 1σ 分布近似重建",
                    "Legacy tracking save lacks 2D grid; reconstructed from centroid & 1σ",
                ),
                FontId::proportional(10.0),
                palette::TEXT_MUTED,
            );
        } else if source_mode == AimlabsSourceMode::Empty {
            painter.text(
                Pos2::new(center.x, rect.max.y - 14.0),
                Align2::CENTER_BOTTOM,
                tr(lang, "本局无有效落点样本 (0 发)", "No valid hit/miss samples (0 shots)"),
                FontId::proportional(11.5),
                palette::TEXT_MUTED,
            );
        }

        // 悬停交互与点击联动
        if let Some(hp) = response.hover_pos() {
            if rect.contains(hp) {
                let u_mouse = (hp.x - center.x) / r_unit;
                let v_mouse = (center.y - hp.y) / r_unit;
                let r_mouse = (u_mouse * u_mouse + v_mouse * v_mouse).sqrt();

                if source_mode == AimlabsSourceMode::ClickScatter && !report.shot_events.is_empty() {
                    let mut nearest: Option<&ShotEventRecord> = None;
                    let mut best_dist = 14.0_f32;
                    for shot in &report.shot_events {
                        if !self.shot_filter.matches(shot) {
                            continue;
                        }
                        let pt = Pos2::new(
                            center.x + shot.u_norm * r_unit,
                            center.y - shot.v_norm * r_unit,
                        );
                        let d = hp.distance(pt);
                        if d < best_dist {
                            best_dist = d;
                            nearest = Some(shot);
                        }
                    }
                    if let Some(shot) = nearest {
                        if response.clicked() {
                            *ctx_state.selected_shot_id = Some(shot.shot_id);
                        }
                        response.on_hover_ui_at_pointer(|ui| {
                            render_shot_tooltip(ui, shot, lang);
                        });
                    } else {
                        response.on_hover_ui_at_pointer(|ui| {
                            ui.label(
                                RichText::new(tr(
                                    lang,
                                    "Aimlabs 3D 靶面位置",
                                    "Aimlabs 3D Target Plane",
                                ))
                                .bold()
                                .color(palette::accent()),
                            );
                            ui.label(match lang {
                                UiLang::Zh => format!(
                                    "坐标: u={:+.2}R, v={:+.2}R  (r={:.2}R)",
                                    u_mouse, v_mouse, r_mouse
                                ),
                                UiLang::En => format!(
                                    "Coords: u={:+.2}R, v={:+.2}R  (r={:.2}R)",
                                    u_mouse, v_mouse, r_mouse
                                ),
                            });
                            ui.label(format!(
                                "{}: {}",
                                tr(lang, "所在环带", "Ring"),
                                radial_ring_label(r_mouse, lang)
                            ));
                        });
                    }
                } else if source_mode == AimlabsSourceMode::TrackingGrid {
                    if let Some(grid) = valid_density_grid(report) {
                        let cell_uv = (2.0 * grid.extent_r) / (grid.grid_size as f32);
                        let gs = grid.grid_size as usize;
                        let col_i = ((u_mouse + grid.extent_r) / cell_uv).floor() as isize;
                        let row_i = ((grid.extent_r - v_mouse) / cell_uv).floor() as isize;
                        if (0..gs as isize).contains(&col_i) && (0..gs as isize).contains(&row_i) {
                            let count = grid.cells[(row_i as usize) * gs + (col_i as usize)];
                            let pct = if grid.total_samples > 0 {
                                count as f32 * 100.0 / grid.total_samples as f32
                            } else {
                                0.0
                            };
                            response.on_hover_ui_at_pointer(|ui| {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "跟枪靶面停留密度",
                                        "Tracking Target Dwell Density",
                                    ))
                                    .bold()
                                    .color(palette::accent()),
                                );
                                ui.label(match lang {
                                    UiLang::Zh => format!(
                                        "坐标: u={:+.2}R, v={:+.2}R  (r={:.2}R)",
                                        u_mouse, v_mouse, r_mouse
                                    ),
                                    UiLang::En => format!(
                                        "Coords: u={:+.2}R, v={:+.2}R  (r={:.2}R)",
                                        u_mouse, v_mouse, r_mouse
                                    ),
                                });
                                ui.label(format!(
                                    "{}: {}",
                                    tr(lang, "环带", "Ring"),
                                    radial_ring_label(r_mouse, lang)
                                ));
                                ui.label(match lang {
                                    UiLang::Zh => format!(
                                        "该区域停留: {} / {} 帧 ({:.2}%)",
                                        count, grid.total_samples, pct
                                    ),
                                    UiLang::En => format!(
                                        "Cell Dwell: {} / {} frames ({:.2}%)",
                                        count, grid.total_samples, pct
                                    ),
                                });
                            });
                        }
                    }
                }
            }
        }
    }

    fn draw_target_heatmap(
        &self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
        density_mode: bool,
    ) {
        let lang = ctx_state.lang;
        let avail = ui.available_width().clamp(240.0, 420.0);
        let size = Vec2::splat(avail);
        let sense = if density_mode || report.shot_events.is_empty() {
            Sense::hover()
        } else {
            Sense::click()
        };
        let (response, painter) = ui
            .vertical_centered(|ui| ui.allocate_painter(size, sense))
            .inner;
        let rect = response.rect;
        let center = rect.center();

        // 背景板
        painter.rect_filled(rect, Rounding::same(12.0), palette::BG_CANVAS);
        painter.rect_stroke(rect, Rounding::same(12.0), Stroke::new(1.0, palette::BORDER));

        if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
            painter.text(
                center,
                Align2::CENTER_CENTER,
                tr(
                    lang,
                    "RawInput 离线回填会话 — 无 3D 靶面落点坐标\n(已拦截全零 (0.0, 0.0) 伪靶心散点渲染)",
                    "Backfilled RawInput Session — No 3D Target Coordinates\n(Zero-placeholder scatter suppressed)",
                ),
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
                tr(
                    lang,
                    "本局无有效开火落点记录 (0 发)",
                    "No valid shot placement records (0 shots)",
                ),
                FontId::proportional(14.0),
                palette::TEXT_MUTED,
            );
            return;
        }

        // 半径映射：支持用户交互缩放 zoom_level，始终以短边为基准防止宽屏/窄屏下比例畸变
        let max_px = rect.width().min(rect.height()) * 0.45;
        let r_rose_outer = max_px;
        let r_rose_inner = max_px * 0.84;
        let r_outer_miss = max_px * 0.80;
        let r_unit = (r_outer_miss / 2.5) * self.zoom_level.clamp(0.75, 2.25);
        let collider_kind = resolve_report_collider_kind(report);
        // 胶囊靶的纵横比 H/R；旧存档 R85/H15=0.176 时按 1+H/R 自愈为 1.176。
        let target_aspect = resolve_report_target_aspect(report).clamp(0.2, 5.0);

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
                palette::BG_RAISED.linear_multiply(0.7),
                palette::RED.linear_multiply(0.85),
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
                Stroke::new(1.0, palette::BORDER),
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
            palette::BG_CANVAS,
        );
        painter.circle_stroke(
            center,
            r_outer_miss,
            Stroke::new(1.0, palette::BORDER_STRONG),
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

        // 参考环：按主目标真实几何绘制（Sphere 圆 / Capsule 胶囊框 / Box 方形框 + 四角保留）
        let draw_target_ring = |r_px: f32, fill: Option<Color32>, stroke: Stroke| match collider_kind {
            replay_collider_kind::BOX => {
                let ring = Rect::from_center_size(center, Vec2::splat(2.0 * r_px));
                let rounding = Rounding::same((r_px * 0.08).clamp(1.5, 6.0));
                if let Some(fill) = fill {
                    painter.rect_filled(ring, rounding, fill);
                }
                painter.rect_stroke(ring, rounding, stroke);
            }
            replay_collider_kind::CAPSULE => {
                // 落点坐标 (u_norm, v_norm) 已分别按 R / H 归一化，因此 k 环在
                // u 与 v 方向的半轴都是 r_px；胶囊的柱身半高由 H/R 纵横比决定，
                // 圆角按 1/aspect 缩放。不能再把横向半宽缩成 0.72R，否则
                // 0.72 < |u_norm| <= 1.0 的真实侧壁命中会被画到靶框外。
                let ring = Rect::from_center_size(center, Vec2::splat(2.0 * r_px));
                let effective_aspect = target_aspect.clamp(1.0, 4.0);
                let max_rounding = (r_px * 0.85).max(2.0);
                let rounding =
                    Rounding::same((r_px / effective_aspect).clamp(2.0, max_rounding));
                if let Some(fill) = fill {
                    painter.rect_filled(ring, rounding, fill);
                }
                painter.rect_stroke(ring, rounding, stroke);
            }
            _ => {
                if let Some(fill) = fill {
                    painter.circle_filled(center, r_px, fill);
                }
                painter.circle_stroke(center, r_px, stroke);
            }
        };

        // r = 1.5 近距脱靶参考环
        let near_miss_stroke = Stroke::new(1.0, palette::ORANGE.linear_multiply(0.55));
        if collider_kind == replay_collider_kind::SPHERE {
            draw_dashed_circle(&painter, center, r_unit * 1.5, near_miss_stroke, 48);
        } else {
            draw_target_ring(r_unit * 1.5, None, near_miss_stroke);
        }

        // 靶面主体 r = 1.0
        let target_fill = if density_mode {
            None
        } else {
            Some(palette::GREEN.linear_multiply(0.12))
        };
        draw_target_ring(r_unit, target_fill, Stroke::new(1.6, palette::GREEN));
        draw_target_ring(
            r_unit * 0.66,
            None,
            Stroke::new(1.0, palette::chart_secondary().linear_multiply(0.4)),
        );
        draw_target_ring(
            r_unit * 0.33,
            None,
            Stroke::new(1.0, palette::chart_secondary().linear_multiply(0.6)),
        );

        // 十字坐标轴
        let axis_stroke = Stroke::new(1.0, palette::AXIS_LINE);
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
                Stroke::new(1.5, palette::accent()),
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
                let (u_draw, v_draw) = if r_raw > 2.45 {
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
                tr(
                    lang,
                    "旧版跟枪存档无 2D 停留网格，已展示玫瑰环/质心/1σ；新对局将自动渲染热力云图",
                    "Legacy tracking save lacks 2D dwell grid; showing miss rose/centroid/1σ",
                ),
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
        draw_cross_marker(&painter, hc_pos, 6.5, Stroke::new(2.0, palette::accent()));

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
                    RichText::new(tr(
                        lang,
                        "跟枪靶面停留密度格",
                        "Tracking Target Dwell Cell",
                    ))
                    .bold()
                    .color(palette::accent()),
                );
                ui.label(match lang {
                    UiLang::Zh => format!(
                        "区域 u: [{:+.2}R, {:+.2}R]  |  v: [{:+.2}R, {:+.2}R]",
                        u_c - half_step,
                        u_c + half_step,
                        v_c - half_step,
                        v_c + half_step
                    ),
                    UiLang::En => format!(
                        "Cell u: [{:+.2}R, {:+.2}R]  |  v: [{:+.2}R, {:+.2}R]",
                        u_c - half_step,
                        u_c + half_step,
                        v_c - half_step,
                        v_c + half_step
                    ),
                });
                ui.label(format!(
                    "{}: {} ({} r={:.2}R)",
                    tr(lang, "所在环带", "Ring"),
                    radial_ring_label(r_c, lang),
                    tr(lang, "中心", "center"),
                    r_c
                ));
                ui.label(match lang {
                    UiLang::Zh => format!("停留帧数: {} / {} 帧 ({:.2}%)", count, total, pct),
                    UiLang::En => format!("Dwell Frames: {} / {} ({:.2}%)", count, total, pct),
                });
            });
        } else if let Some(shot) = hovered_shot {
            response.on_hover_ui_at_pointer(|ui| {
                render_shot_tooltip(ui, shot, lang);
            });
        }
    }
}

fn draw_radial_zone_bars(ui: &mut egui::Ui, report: &AiCoachSessionReport, lang: UiLang) {
    if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
        ui.label(
            RichText::new(tr(
                lang,
                "⚠ RawInput 离线回填会话无 3D 靶点坐标，径向五环占比不可用（原始 JSON 中 bullseye=100% 为全零坐标占位，切勿作为真实靶心率）。",
                "⚠ Backfilled RawInput session has no 3D coordinates; 5-ring distribution is unavailable.",
            ))
            .size(11.5)
            .color(palette::AMBER),
        );
        return;
    }
    let rz = &report.accuracy_heatmap.radial_zone_pct;
    let zones: [(&str, f32, Color32); 5] = [
        (
            tr(lang, "靶心 (0 ~ 0.33R)", "Bullseye (0 ~ 0.33R)"),
            rz.bullseye_0_to_0_33,
            palette::accent(),
        ),
        (
            tr(lang, "内环 (0.33 ~ 0.66R)", "Inner (0.33 ~ 0.66R)"),
            rz.inner_ring_0_33_to_0_66,
            palette::GREEN,
        ),
        (
            tr(lang, "边缘 (0.66 ~ 1.0R)", "Edge (0.66 ~ 1.0R)"),
            rz.outer_edge_0_66_to_1_0,
            palette::TEAL,
        ),
        (
            tr(lang, "近距脱靶 (1.0 ~ 1.5R)", "Near Miss (1.0 ~ 1.5R)"),
            rz.near_miss_1_0_to_1_5,
            palette::AMBER,
        ),
        (
            tr(lang, "远距脱靶 (> 1.5R)", "Far Miss (> 1.5R)"),
            rz.far_miss_gt_1_5,
            palette::RED,
        ),
    ];

    for (idx, (label, pct, color)) in zones.into_iter().enumerate() {
        ui.horizontal(|ui| {
            let label_w = (ui.available_width() * 0.43).clamp(108.0, 140.0);
            ui.add_sized(
                [label_w, 18.0],
                egui::Label::new(RichText::new(label).size(11.5).color(palette::TEXT_SECONDARY))
                    .truncate(),
            );
            let bar_w = (ui.available_width() - 52.0).max(50.0);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 14.0), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(rect, Rounding::same(4.0), palette::BG_ROOT);
            let frac = (pct / 100.0).clamp(0.0, 1.0);
            let fill_rect = Rect::from_min_size(rect.min, Vec2::new(rect.width() * frac, rect.height()));
            painter.rect_filled(fill_rect, Rounding::same(4.0), color);
            ui.label(
                RichText::new(format!("{:.1}%", pct))
                    .size(11.5)
                    .bold()
                    .color(color),
            );
        });
        if idx + 1 < zones.len() {
            ui.add_space(4.0);
        }
    }
}

fn draw_quadrant_matrix(ui: &mut egui::Ui, report: &AiCoachSessionReport, lang: UiLang) {
    if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
        ui.label(
            RichText::new(tr(
                lang,
                "⚠ RawInput 离线回填会话无 3D 靶点坐标，四象限分布不可用（原始 JSON 中右上象限=100% 为 (0,0) 边界归类占位）。",
                "⚠ Backfilled RawInput session has no 3D coordinates; quadrant distribution is unavailable.",
            ))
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

    let compact_quad = ui.available_width() < 340.0;
    let cells: [[(&str, f32); 2]; 2] = if compact_quad {
        [
            [
                (tr(lang, "左上", "TL"), q.top_left),
                (tr(lang, "右上", "TR"), q.top_right),
            ],
            [
                (tr(lang, "左下", "BL"), q.bottom_left),
                (tr(lang, "右下", "BR"), q.bottom_right),
            ],
        ]
    } else {
        [
            [
                (tr(lang, "左上 (TL)", "Top-Left (TL)"), q.top_left),
                (tr(lang, "右上 (TR)", "Top-Right (TR)"), q.top_right),
            ],
            [
                (tr(lang, "左下 (BL)", "Bottom-Left (BL)"), q.bottom_left),
                (tr(lang, "右下 (BR)", "Bottom-Right (BR)"), q.bottom_right),
            ],
        ]
    };

    for (row_idx, row) in cells.iter().enumerate() {
        ui.columns(2, |cols| {
            for (idx, (name, pct)) in row.iter().enumerate() {
                let intensity = (*pct / max_q).clamp(0.0, 1.0);
                let acc = palette::accent();
                let bg = lerp_color(
                    palette::BG_CARD_ALT,
                    palette::accent_soft(42),
                    intensity,
                );
                // 内嵌象限格去框线：靠纯色块明暗 + 左侧薄色条 + 底部比例条表达强度。
                let cell_resp = egui::Frame::none()
                    .fill(bg)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(9.0))
                    .inner_margin(Margin::symmetric(10.0, 9.0))
                    .show(&mut cols[idx], |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(*name)
                                        .size(11.0)
                                        .color(palette::TEXT_SECONDARY),
                                )
                                .truncate(),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("{:.1}%", pct))
                                            .size(13.5)
                                            .bold()
                                            .color(palette::TEXT_PRIMARY),
                                    )
                                    .truncate(),
                                );
                            });
                        });
                        ui.add_space(5.0);
                        let bar_w = ui.available_width().max(24.0);
                        let (bar_rect, _) =
                            ui.allocate_exact_size(Vec2::new(bar_w, 4.0), Sense::hover());
                        let painter = ui.painter();
                        painter.rect_filled(bar_rect, Rounding::same(2.0), palette::BG_ROOT);
                        let frac = (*pct / 100.0).clamp(0.0, 1.0);
                        if frac > 0.0 {
                            let fill_rect = Rect::from_min_size(
                                bar_rect.min,
                                Vec2::new(bar_rect.width() * frac, bar_rect.height()),
                            );
                            painter.rect_filled(
                                fill_rect,
                                Rounding::same(2.0),
                                lerp_color(palette::TEXT_MUTED, acc, intensity),
                            );
                        }
                    });
                if intensity > 0.85 {
                    let rect = cell_resp.response.rect;
                    let bar_rect = Rect::from_center_size(
                        Pos2::new(rect.min.x + 1.5, rect.center().y),
                        Vec2::new(3.0, 14.0),
                    );
                    cols[idx]
                        .painter()
                        .rect_filled(bar_rect, Rounding::same(1.5), acc);
                }
            }
        });
        if row_idx + 1 < cells.len() {
            ui.add_space(8.0);
        }
    }
}

fn draw_centroid_diagnosis(ui: &mut egui::Ui, report: &AiCoachSessionReport, lang: UiLang) {
    let hm = &report.accuracy_heatmap;
    let hc = &hm.hit_centroid;
    let mc = &hm.miss_centroid;
    let std = &hm.spread_std;

    egui::Grid::new("centroid_metrics_grid")
        .num_columns(3)
        .spacing([8.0, 5.0])
        .show(ui, |ui| {
            ui.label(
                RichText::new(tr(lang, "命中质心 (u, v)", "Hit Centroid (u, v)"))
                    .size(11.5)
                    .color(palette::TEXT_SECONDARY),
            );
            ui.label(
                RichText::new(format!("({:+.3}, {:+.3})", hc.u, hc.v))
                    .size(12.5)
                    .bold()
                    .color(palette::accent()),
            );
            ui.label(
                RichText::new(describe_offset_quadrant(hc.u, hc.v, 0.08, lang))
                    .size(11.5)
                    .color(palette::TEXT_MUTED),
            );
            ui.end_row();

            ui.label(
                RichText::new(tr(lang, "脱靶质心 (u, v)", "Miss Centroid (u, v)"))
                    .size(11.5)
                    .color(palette::TEXT_SECONDARY),
            );
            ui.label(
                RichText::new(format!("({:+.3}, {:+.3})", mc.u, mc.v))
                    .size(12.5)
                    .bold()
                    .color(palette::ORANGE),
            );
            ui.label(
                RichText::new(describe_offset_quadrant(mc.u, mc.v, 0.15, lang))
                    .size(11.5)
                    .color(palette::AMBER),
            );
            ui.end_row();

            ui.label(
                RichText::new(tr(lang, "1σ 散布标准差", "1σ Spread Std"))
                    .size(11.5)
                    .color(palette::TEXT_SECONDARY),
            );
            ui.label(
                RichText::new(format!("σu = {:.3}   σv = {:.3}", std.u_std, std.v_std))
                    .size(12.5)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            let anisotropy_note = if std.u_std > std.v_std * 1.25 {
                tr(lang, "水平散布偏宽", "Wider horizontal spread")
            } else if std.v_std > std.u_std * 1.25 {
                tr(lang, "垂直散布偏宽", "Wider vertical spread")
            } else {
                tr(lang, "水平/垂直散布均衡", "Balanced H/V spread")
            };
            ui.label(RichText::new(anisotropy_note).size(11.5).color(palette::TEXT_MUTED));
            ui.end_row();
        });

    ui.add_space(6.0);
    egui::Frame::none()
        .fill(palette::BG_CANVAS)
        .stroke(Stroke::NONE)
        .rounding(Rounding::same(10.0))
        .inner_margin(Margin::symmetric(10.0, 7.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!(
                    "{}: {}",
                    tr(lang, "坐标系", "Coords"),
                    hm.coordinate_system
                ))
                .size(10.0)
                .color(palette::TEXT_MUTED),
            );
        });
}

fn build_spatial_diagnosis_text(report: &AiCoachSessionReport, lang: UiLang) -> String {
    let hm = &report.accuracy_heatmap;
    if is_backfill_coordinate_system(&hm.coordinate_system) {
        return tr(
            lang,
            "RawInput 离线回填会话无 3D 靶点空间坐标，质心与散点不可用；请查看反应漏斗、拉枪动力学与平滑度面板。",
            "Backfilled RawInput session has no 3D target coordinates; check Reaction & Kinetics or Smoothness tabs.",
        )
        .to_string();
    }
    if report.shot_events.is_empty() && !has_heatmap_summary(report) {
        return tr(
            lang,
            "本局无开火落点记录 (0 发)。",
            "No shot placement records in this run (0 shots).",
        )
        .to_string();
    }
    let mc = &hm.miss_centroid;
    let hc = &hm.hit_centroid;
    let q = &hm.quadrant_distribution_pct;

    let quads = [
        (tr(lang, "右上象限", "Top-Right"), q.top_right),
        (tr(lang, "左上象限", "Top-Left"), q.top_left),
        (tr(lang, "左下象限", "Bottom-Left"), q.bottom_left),
        (tr(lang, "右下象限", "Bottom-Right"), q.bottom_right),
    ];
    let top_q = quads
        .iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap();

    let miss_mag = (mc.u * mc.u + mc.v * mc.v).sqrt();
    let hit_mag = (hc.u * hc.u + hc.v * hc.v).sqrt();

    if miss_mag > 0.35 {
        match lang {
            UiLang::Zh => format!(
                "脱靶质心显著{} (偏移 {:.2}R)，且 {} 占比最高 ({:.1}%)。",
                describe_offset_quadrant(mc.u, mc.v, 0.15, lang),
                miss_mag,
                top_q.0,
                top_q.1
            ),
            UiLang::En => format!(
                "Miss centroid leans {} (offset {:.2}R); {} holds highest density ({:.1}%).",
                describe_offset_quadrant(mc.u, mc.v, 0.15, lang),
                miss_mag,
                top_q.0,
                top_q.1
            ),
        }
    } else if hit_mag > 0.20 {
        match lang {
            UiLang::Zh => format!(
                "命中质心轻度{} (偏移 {:.2}R)，建议微调瞄准基线。",
                describe_offset_quadrant(hc.u, hc.v, 0.08, lang),
                hit_mag
            ),
            UiLang::En => format!(
                "Hit centroid slightly leans {} (offset {:.2}R); minor baseline adjustment advised.",
                describe_offset_quadrant(hc.u, hc.v, 0.08, lang),
                hit_mag
            ),
        }
    } else {
        match lang {
            UiLang::Zh => format!(
                "落点质心整体居中均衡，最高热区位于 {} ({:.1}%)。",
                top_q.0, top_q.1
            ),
            UiLang::En => format!(
                "Placement centroid is well-balanced; peak density in {} ({:.1}%).",
                top_q.0, top_q.1
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_aimlabs_texture_layout_preserves_square_aspect_ratio() {
        let canvases = [
            // 全屏宽列拉伸后的非正方形画布
            Rect::from_min_size(Pos2::ZERO, Vec2::new(660.0, 520.0)),
            // 标准正方形画布
            Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 400.0)),
            // 窄高矩形画布
            Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 480.0)),
        ];
        for inner in canvases {
            for zoom in [0.85_f32, 1.0, 1.5, 2.0] {
                let (draw_rect, uv_rect, r_unit) = compute_aimlabs_texture_layout(inner, zoom);

                assert!(
                    inner.contains_rect(draw_rect),
                    "draw_rect {:?} 必须完全落在 inner {:?} 内 (zoom={})",
                    draw_rect,
                    inner,
                    zoom
                );
                assert!(uv_rect.width() > 0.0 && uv_rect.height() > 0.0);

                // 水平与垂直的屏幕像素 / UV 跨度比必须严格相等（1:1 正圆）
                let px_per_u = draw_rect.width() / uv_rect.width();
                let px_per_v = draw_rect.height() / uv_rect.height();
                assert!(
                    (px_per_u - px_per_v).abs() < 1e-3,
                    "非 1:1 等比映射导致椭圆畸变: px_per_u={}, px_per_v={} (inner={:?}, zoom={})",
                    px_per_u,
                    px_per_v,
                    inner,
                    zoom
                );

                // 叠加层与鼠标交互使用的 r_unit 必须与纹理每 1.0R 像素跨度一致
                let expected_full_tex_px = r_unit * 2.0 * AIMLABS_EXTENT_R;
                assert!(
                    (px_per_u - expected_full_tex_px).abs() < 1e-3,
                    "r_unit 与纹理映射尺度不一致: px_per_u={}, expected={}",
                    px_per_u,
                    expected_full_tex_px
                );
            }
        }
    }

    #[test]
    fn test_single_cell_spike_share_flags_air_pure_peak() {
        let grid = TrackingHeatmapGrid {
            grid_size: 24,
            extent_r: 2.5,
            total_samples: 50_930,
            in_bounds_samples: 25_889,
            cells: {
                let mut cells = vec![0_u32; 24 * 24];
                cells[14 * 24 + 9] = 10_237;
                cells
            },
        };
        let share = single_cell_spike_share(&grid).expect("应识别单格峰值");
        assert!(
            (share - 0.3955).abs() < 0.001,
            "Air Pure 单格峰值占比应为 39.5%，实际 {share}"
        );
        assert!(share > 0.30, "应触发琥珀色双层归一化提示");
    }

    #[test]
    fn test_heatmap_tab_responsive_layouts_fit_without_horizontal_overflow() {
        let mut rep = AiCoachSessionReport::default();
        rep.session_meta.scenario_name = "1wall6Targets".into();
        rep.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();
        rep.overall_summary.accuracy_pct = 82.5;
        rep.flick_kinetics.total_flicks_analyzed = 40;
        rep.flick_kinetics.miss_timing_breakdown = MissTimingBreakdown {
            total_misses_analyzed: 8,
            early_click_pct: 62.5,
            late_click_pct: 25.0,
            trajectory_miss_pct: 12.5,
            avg_early_lead_ms: 17.0,
            avg_late_lag_ms: 12.0,
        };
        rep.shot_events.push(ShotEventRecord {
            shot_id: 1,
            is_hit: true,
            u_norm: 0.1,
            v_norm: -0.05,
            r_norm: 0.11,
            ..Default::default()
        });

        let mut cur_entry = SessionSummaryEntry {
            path: std::path::PathBuf::from("cur.json"),
            file_name: "cur.json".into(),
            scenario_name: "1wall6Targets".into(),
            scenario_hash: "real".into(),
            timestamp_utc: "2026-12-06T10:00:00Z".into(),
            epoch_ms: 1_796_500_000_000,
            date_label: "2026-12-06 10:00".into(),
            date_day: "2026-12-06".into(),
            category: ScenarioCategory::Static,
            coordinate_system: "view_aligned_target_plane_normalized_uv".into(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: false,
            official_score: 105.0,
            accuracy_pct: 82.5,
            kills_total: 90,
            avg_ttk_ms: 580.0,
            on_target_initial_pct: 52.0,
            overshoot_pct: 20.0,
            ldlj: -14.2,
            path_eff_pct: 84.0,
            max_on_target_streak_ms: 0.0,
            sector_settings: None,
            modified_epoch_secs: 1_796_500_000,
            duration_sec: 60.0,
            cm_per_360: Some(35.0),
        };
        let mut prev_entry = cur_entry.clone();
        prev_entry.path = std::path::PathBuf::from("prev.json");
        prev_entry.file_name = "prev.json".into();
        prev_entry.accuracy_pct = 76.0;
        prev_entry.epoch_ms = 1_796_400_000_000;
        cur_entry.accuracy_pct = 82.5;
        let all_sessions = [cur_entry.clone(), prev_entry];

        for (lang, simple, width) in [
            (UiLang::Zh, false, 1800.0),
            (UiLang::Zh, false, 1460.0),
            (UiLang::En, false, 1460.0),
            (UiLang::Zh, false, 1200.0),
            (UiLang::Zh, true, 920.0),
            (UiLang::En, true, 720.0),
        ] {
            let ins = crate::gui::local_insights::compute_local_session_insights(
                &rep,
                None,
                "relaxed_claw",
                lang,
            );
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let mut tab = HeatmapTab::default();
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0))),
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
                            current_session_path: Some(cur_entry.path.as_path()),
                            all_sessions: &all_sessions,
                            lang,
                            is_simple_mode: simple,
                            insights: Some(&ins),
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
                            "heatmap tab overflowed at width={width} simple={simple} lang={lang:?}: min_rect={:?} viewport={:?}",
                            ui.min_rect(),
                            viewport
                        );
                    });
                },
            );
            assert!(!out.shapes.is_empty());
        }
    }

    #[test]
    fn test_heatmap_tab_cards_align_bottom_edges_in_wide_and_medium_layouts() {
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

        let mut rep = AiCoachSessionReport::default();
        rep.session_meta.scenario_name = "1wall6Targets".into();
        rep.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();
        rep.overall_summary.accuracy_pct = 83.96;
        rep.flick_kinetics.total_flicks_analyzed = 50;
        rep.flick_kinetics.miss_timing_breakdown = MissTimingBreakdown {
            total_misses_analyzed: 17,
            early_click_pct: 29.0,
            late_click_pct: 12.0,
            trajectory_miss_pct: 59.0,
            avg_early_lead_ms: 29.0,
            avg_late_lag_ms: 31.0,
        };
        rep.shot_events.push(ShotEventRecord {
            shot_id: 1,
            is_hit: true,
            u_norm: 0.1,
            v_norm: -0.05,
            r_norm: 0.11,
            ..Default::default()
        });

        let mut cur_entry = SessionSummaryEntry {
            path: std::path::PathBuf::from("cur.json"),
            file_name: "cur.json".into(),
            scenario_name: "1wall6Targets".into(),
            scenario_hash: "real".into(),
            timestamp_utc: "2026-12-06T10:00:00Z".into(),
            epoch_ms: 1_796_500_000_000,
            date_label: "2026-12-06 10:00".into(),
            date_day: "2026-12-06".into(),
            category: ScenarioCategory::Static,
            coordinate_system: "view_aligned_target_plane_normalized_uv".into(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: false,
            official_score: 105.0,
            accuracy_pct: 83.96,
            kills_total: 90,
            avg_ttk_ms: 580.0,
            on_target_initial_pct: 52.0,
            overshoot_pct: 20.0,
            ldlj: -14.2,
            path_eff_pct: 84.0,
            max_on_target_streak_ms: 0.0,
            sector_settings: None,
            modified_epoch_secs: 1_796_500_000,
            duration_sec: 60.0,
            cm_per_360: Some(35.0),
        };
        let mut prev_entry = cur_entry.clone();
        prev_entry.path = std::path::PathBuf::from("prev.json");
        prev_entry.file_name = "prev.json".into();
        prev_entry.accuracy_pct = 91.0;
        prev_entry.avg_ttk_ms = 549.0;
        prev_entry.overshoot_pct = 27.2;
        prev_entry.epoch_ms = 1_796_400_000_000;
        cur_entry.accuracy_pct = 83.96;
        let all_sessions = [cur_entry.clone(), prev_entry];

        for (lang, width, zoom) in [
            (UiLang::Zh, 1800.0, 1.0),
            (UiLang::Zh, 1460.0, 1.0),
            (UiLang::En, 1460.0, 1.0),
            (UiLang::Zh, 1200.0, 1.0),
            (UiLang::Zh, 1460.0, 1.35),
            (UiLang::Zh, 920.0, 1.0),
        ] {
            let ins = crate::gui::local_insights::compute_local_session_insights(
                &rep,
                None,
                "relaxed_claw",
                lang,
            );
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            ctx.set_zoom_factor(zoom);
            let mut tab = HeatmapTab::default();
            let logical_w = width / zoom;
            let mut last_out = None;
            // 运行 3 帧让跨帧等高测量稳定收敛
            for _ in 0..3 {
                let out = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            Vec2::new(logical_w, 1200.0),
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
                                current_session_path: Some(cur_entry.path.as_path()),
                                all_sessions: &all_sessions,
                                lang,
                                is_simple_mode: false,
                                insights: Some(&ins),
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
                rects.len() >= 6,
                "应至少绘制 6 张主卡片 (w={width} zoom={zoom} lang={lang:?}), 实际={}",
                rects.len()
            );
            let avail_w = logical_w - 16.0;
            if avail_w >= 860.0 {
                // 顶行：左列 1 张卡 + 右列 2 张卡（底边应齐平）
                let min_top = rects.iter().map(|r| r.top()).fold(f32::INFINITY, f32::min);
                let top_left = rects
                    .iter()
                    .filter(|r| (r.top() - min_top).abs() < 2.0)
                    .min_by(|a, b| a.left().total_cmp(&b.left()))
                    .unwrap();
                let right_cards: Vec<&Rect> = rects
                    .iter()
                    .filter(|r| r.left() > top_left.right() && r.top() < top_left.bottom() + 20.0)
                    .collect();
                let right_bottom = right_cards
                    .iter()
                    .map(|r| r.bottom())
                    .fold(0.0_f32, f32::max);
                assert!(
                    (top_left.bottom() - right_bottom).abs() <= 1.5,
                    "顶行左右底边未对齐 (w={width} zoom={zoom} lang={lang:?}): left={} right={}",
                    top_left.bottom(),
                    right_bottom
                );

                // 底行：空间分布明细（宽屏 3 列齐平，中屏 2 列齐平）
                let spatial_top = rects
                    .iter()
                    .filter(|r| r.top() > top_left.bottom() + 10.0)
                    .map(|r| r.top())
                    .fold(f32::INFINITY, f32::min);
                let row_cards: Vec<&Rect> = rects
                    .iter()
                    .filter(|r| (r.top() - spatial_top).abs() < 2.0)
                    .collect();
                let expected = if avail_w >= 980.0 { 3 } else { 2 };
                assert!(
                    row_cards.len() >= expected,
                    "空间分布明细同行卡片数不足 (w={width} zoom={zoom}): got={} expected={expected}",
                    row_cards.len()
                );
                let max_b = row_cards.iter().map(|r| r.bottom()).fold(0.0_f32, f32::max);
                let min_b = row_cards
                    .iter()
                    .map(|r| r.bottom())
                    .fold(f32::INFINITY, f32::min);
                assert!(
                    (max_b - min_b).abs() <= 1.5,
                    "空间分布明细底边未对齐 (w={width} zoom={zoom} lang={lang:?}): min={min_b} max={max_b}"
                );
            }
        }
    }
}
