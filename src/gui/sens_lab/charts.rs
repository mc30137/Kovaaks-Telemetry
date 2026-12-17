use eframe::egui::{self, *};

use crate::collector::sensitivity::{format_sens_for_scale, from_cm_per_360_with_fov, SensScale};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::theme::{palette, RichTextExt};

use super::math::{compute_kinematic_loss, SensBucketMetrics, SensFitVerdict, TargetGameProfile};

/// 绘制双联 2D 物理曲线图：左图为综合损失 `L(S)` + 二次抛物线 + 相邻实测档范围；右图为过冲/欠冲交叉与 8-25Hz 震颤曲线
pub(super) fn render_sensitivity_charts(
    ui: &mut egui::Ui,
    lang: UiLang,
    buckets: &[SensBucketMetrics],
    verdict: &SensFitVerdict,
    profile: TargetGameProfile,
) {
    ui.columns(2, |cols| {
        // 左图：综合生物力学损失 L(S) 与拟合抛物线
        egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(12.0, 10.0))
            .show(&mut cols[0], |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "综合生物力学损失 L(S) 曲线（越低越稳）",
                            "Composite Kinematic Loss L(S) (Lower is Better)",
                        ))
                        .size(12.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                    );
                    crate::gui::glossary::help_marker(
                        ui,
                        crate::gui::glossary::texts::SENS_LOSS_CURVE,
                    );
                });
                ui.add_space(4.0);
                let chart_w = ui.available_width().max(180.0);
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(chart_w, 195.0),
                    Sense::hover(),
                );
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, Rounding::same(8.0), palette::BG_CANVAS);
                painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

                let pts: Vec<_> = buckets
                    .iter()
                    .filter(|b| b.eligible_runs(profile) >= 2)
                    .map(|b| (b.cm_per_360, compute_kinematic_loss(b, profile)))
                    .collect();
                if pts.is_empty() {
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        tr(lang, "暂无多梯度数据", "No multi-step sensitivity data yet"),
                        FontId::proportional(12.0),
                        palette::TEXT_MUTED,
                    );
                    return;
                }

                let pad_l = 44.0_f32;
                let pad_r = 16.0_f32;
                let pad_t = 16.0_f32;
                let pad_b = 28.0_f32;
                let plot = Rect::from_min_max(
                    Pos2::new(rect.min.x + pad_l, rect.min.y + pad_t),
                    Pos2::new(rect.max.x - pad_r, rect.max.y - pad_b),
                );

                let mut x_min = pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
                let mut x_max = pts.iter().map(|p| p.0).fold(0.0_f64, f64::max);
                if (x_max - x_min).abs() < 2.0 {
                    x_min = (x_min - 4.0).max(5.0);
                    x_max += 4.0;
                } else {
                    let margin = (x_max - x_min) * 0.12;
                    x_min = (x_min - margin).max(5.0);
                    x_max += margin;
                }
                let mut y_min = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
                let mut y_max = pts.iter().map(|p| p.1).fold(0.0_f64, f64::max);
                let y_span = (y_max - y_min).max(0.15);
                y_min = (y_min - y_span * 0.25).max(0.0);
                y_max += y_span * 0.25;

                let map_x = |cm: f64| -> f32 {
                    let t = ((cm - x_min) / (x_max - x_min)).clamp(0.0, 1.0) as f32;
                    plot.min.x + t * plot.width()
                };
                let map_y = |loss: f64| -> f32 {
                    let t = ((loss - y_min) / (y_max - y_min)).clamp(0.0, 1.0) as f32;
                    plot.max.y - t * plot.height()
                };

                // 水平网格线
                for i in 0..=3 {
                    let frac = i as f32 / 3.0;
                    let y_px = plot.min.y + frac * plot.height();
                    let y_val = y_max - (frac as f64) * (y_max - y_min);
                    painter.line_segment(
                        [Pos2::new(plot.min.x, y_px), Pos2::new(plot.max.x, y_px)],
                        Stroke::new(1.0, palette::GRID_LINE),
                    );
                    painter.text(
                        Pos2::new(plot.min.x - 6.0, y_px),
                        Align2::RIGHT_CENTER,
                        format!("{:.2}", y_val),
                        FontId::proportional(9.5),
                        palette::TEXT_MUTED,
                    );
                }

                // 若完成拟合：绘制实测复测范围半透明带 + 拟合抛物线 + 谷底竖线
                if let SensFitVerdict::FittedSweetSpot {
                    optimal_cm_per_360,
                    band_min_cm,
                    band_max_cm,
                    quad_a,
                    quad_b,
                    quad_c,
                    ..
                } = verdict
                {
                    let bx0 = map_x(*band_min_cm);
                    let bx1 = map_x(*band_max_cm);
                    painter.rect_filled(
                        Rect::from_min_max(Pos2::new(bx0, plot.min.y), Pos2::new(bx1, plot.max.y)),
                        Rounding::ZERO,
                        palette::GREEN.linear_multiply(0.14),
                    );

                    let mut curve_pts = Vec::with_capacity(48);
                    for i in 0..48 {
                        let cm = *band_min_cm + (*band_max_cm - *band_min_cm) * (i as f64 / 47.0);
                        let lx = cm.max(1.0).ln();
                        let ly = quad_a * lx * lx + quad_b * lx + quad_c;
                        if ly.is_finite() {
                            curve_pts.push(Pos2::new(map_x(cm), map_y(ly)));
                        }
                    }
                    if curve_pts.len() >= 2 {
                        painter.add(Shape::line(
                            curve_pts,
                            Stroke::new(2.0, palette::accent()),
                        ));
                    }

                    let ox = map_x(*optimal_cm_per_360);
                    painter.line_segment(
                        [Pos2::new(ox, plot.min.y), Pos2::new(ox, plot.max.y)],
                        Stroke::new(1.2, palette::GREEN),
                    );
                    painter.text(
                        Pos2::new(ox, plot.min.y + 8.0),
                        Align2::CENTER_TOP,
                        format!("★ {:.1}cm", optimal_cm_per_360),
                        FontId::proportional(10.0),
                        palette::GREEN,
                    );
                }

                // 实测梯度散点
                for (cm, loss) in &pts {
                    let p = Pos2::new(map_x(*cm), map_y(*loss));
                    painter.circle_filled(p, 4.5, palette::TEXT_PRIMARY);
                    painter.circle_stroke(p, 4.5, Stroke::new(1.5, palette::accent()));
                    painter.text(
                        Pos2::new(p.x, plot.max.y + 12.0),
                        Align2::CENTER_CENTER,
                        format!("{:.1}", cm),
                        FontId::proportional(9.5),
                        palette::TEXT_SECONDARY,
                    );
                }
            });

        // 右图：过冲 % (红) vs 欠冲 % (天蓝) + 8-25Hz 震颤×200 (琥珀)
        egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(12.0, 10.0))
            .show(&mut cols[1], |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "过冲 / 欠冲拐点 & 8-25Hz 震颤曲线",
                            "Overshoot / Undershoot Crossover & Tremor",
                        ))
                        .size(12.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                    );
                    crate::gui::glossary::help_marker(
                        ui,
                        crate::gui::glossary::texts::SENS_CROSSOVER_TREMOR_CURVE,
                    );
                    ui.label(RichText::new(tr(lang, "●过冲%", "●Over%")).size(10.0).color(palette::RED));
                    ui.label(RichText::new(tr(lang, "●欠冲%", "●Under%")).size(10.0).color(palette::chart_secondary()));
                    ui.label(RichText::new(tr(lang, "●震颤×200", "●Tremor×200")).size(10.0).color(palette::AMBER));
                });
                ui.add_space(4.0);
                let chart_w = ui.available_width().max(180.0);
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(chart_w, 195.0),
                    Sense::hover(),
                );
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, Rounding::same(8.0), palette::BG_CANVAS);
                painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

                if buckets.is_empty() {
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        tr(lang, "暂无多梯度数据", "No multi-step sensitivity data yet"),
                        FontId::proportional(12.0),
                        palette::TEXT_MUTED,
                    );
                    return;
                }

                let pad_l = 40.0_f32;
                let pad_r = 16.0_f32;
                let pad_t = 16.0_f32;
                let pad_b = 28.0_f32;
                let plot = Rect::from_min_max(
                    Pos2::new(rect.min.x + pad_l, rect.min.y + pad_t),
                    Pos2::new(rect.max.x - pad_r, rect.max.y - pad_b),
                );

                let mut x_min = buckets.iter().map(|b| b.cm_per_360).fold(f64::INFINITY, f64::min);
                let mut x_max = buckets.iter().map(|b| b.cm_per_360).fold(0.0_f64, f64::max);
                if (x_max - x_min).abs() < 2.0 {
                    x_min = (x_min - 4.0).max(5.0);
                    x_max += 4.0;
                } else {
                    let m = (x_max - x_min) * 0.12;
                    x_min = (x_min - m).max(5.0);
                    x_max += m;
                }
                let y_max = buckets
                    .iter()
                    .map(|b| {
                        b.overshoot_pct
                            .max(b.undershoot_pct)
                            .max(b.tremor_8_25hz_ratio * 200.0)
                    })
                    .fold(40.0_f64, f64::max)
                    .min(100.0);

                let map_x = |cm: f64| -> f32 {
                    let t = ((cm - x_min) / (x_max - x_min)).clamp(0.0, 1.0) as f32;
                    plot.min.x + t * plot.width()
                };
                let map_y = |v: f64| -> f32 {
                    let t = (v / y_max.max(1.0)).clamp(0.0, 1.0) as f32;
                    plot.max.y - t * plot.height()
                };

                for i in 0..=3 {
                    let frac = i as f32 / 3.0;
                    let y_px = plot.min.y + frac * plot.height();
                    let y_val = y_max * (1.0 - frac as f64);
                    painter.line_segment(
                        [Pos2::new(plot.min.x, y_px), Pos2::new(plot.max.x, y_px)],
                        Stroke::new(1.0, palette::GRID_LINE),
                    );
                    painter.text(
                        Pos2::new(plot.min.x - 5.0, y_px),
                        Align2::RIGHT_CENTER,
                        format!("{:.0}%", y_val),
                        FontId::proportional(9.5),
                        palette::TEXT_MUTED,
                    );
                }

                let mut over_pts = Vec::with_capacity(buckets.len());
                let mut under_pts = Vec::with_capacity(buckets.len());
                let mut trem_pts = Vec::with_capacity(buckets.len());
                for b in buckets {
                    let x = map_x(b.cm_per_360);
                    if b.clicking_runs > 0 {
                        over_pts.push(Pos2::new(x, map_y(b.overshoot_pct)));
                        under_pts.push(Pos2::new(x, map_y(b.undershoot_pct)));
                    }
                    trem_pts.push(Pos2::new(x, map_y(b.tremor_8_25hz_ratio * 200.0)));
                    painter.text(
                        Pos2::new(x, plot.max.y + 12.0),
                        Align2::CENTER_CENTER,
                        format!("{:.1}", b.cm_per_360),
                        FontId::proportional(9.5),
                        palette::TEXT_SECONDARY,
                    );
                }

                if over_pts.len() >= 2 {
                    painter.add(Shape::line(over_pts.clone(), Stroke::new(1.8, palette::RED)));
                    painter.add(Shape::line(under_pts.clone(), Stroke::new(1.8, palette::chart_secondary())));
                }
                if trem_pts.len() >= 2 {
                    painter.add(Shape::line(trem_pts.clone(), Stroke::new(1.6, palette::AMBER)));
                }
                for p in over_pts {
                    painter.circle_filled(p, 3.2, palette::RED);
                }
                for p in under_pts {
                    painter.circle_filled(p, 3.2, palette::chart_secondary());
                }
                for p in trem_pts {
                    painter.circle_filled(p, 3.0, palette::AMBER);
                }
            });
    });
}

pub(super) fn render_bucket_comparison_table(
    ui: &mut egui::Ui,
    lang: UiLang,
    buckets: &[SensBucketMetrics],
    scale: SensScale,
    dpi: f64,
    fov: f64,
) {
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(tr(
                    lang,
                    "多梯度 6 维客观生物力学对照矩阵（已自动剔除首局热身）",
                    "Multi-Step 6D Objective Biomechanical Matrix (Warmup Auto-Dropped)",
                ))
                .size(13.5)
                .bold()
                .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(6.0);

            if buckets.is_empty() {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "当前筛选条件下暂无已记录物理 cm/360° 的对局。请先在「设置」确认 DPI 或直接打完一局由软件自动读取 PrimaryUserSettings.json / weaponsettings.ini。",
                        "No sessions with cm/360° metadata match current filter. Confirm DPI in Settings or complete a run to auto-read PrimaryUserSettings.json / weaponsettings.ini.",
                    ))
                    .size(12.0)
                    .color(palette::TEXT_MUTED),
                );
                return;
            }

            egui::ScrollArea::horizontal()
                .id_source("sens_lab_matrix_hscroll")
                .show(ui, |ui| {
                    egui::Grid::new("sens_lab_bucket_grid")
                        .striped(true)
                        .spacing(Vec2::new(14.0, 6.0))
                        .show(ui, |ui| {
                            let headers = [
                                tr(lang, "物理 cm/360°", "cm/360°"),
                                tr(lang, "等效游戏值", "Game Sens"),
                                tr(lang, "计分/总局", "Runs"),
                                tr(lang, "命中率", "Acc%"),
                                tr(lang, "一步到位", "On-Target"),
                                tr(lang, "过冲 / 欠冲", "Over / Under"),
                                tr(lang, "微调耗时", "Micro ms"),
                                tr(lang, "8-25Hz 震颤", "Tremor"),
                                tr(lang, "跟枪 Gain/RMSE", "Track G/RMSE"),
                                tr(lang, "<3° / 3-18° / >18° 增益", "Angle Gains"),
                                tr(lang, "实测 R²", "Emp R²"),
                            ];
                            for h in headers {
                                ui.label(
                                    RichText::new(h)
                                        .size(11.0)
                                        .bold()
                                        .color(palette::TEXT_SECONDARY),
                                );
                            }
                            ui.end_row();

                            for b in buckets {
                                let gs_txt = from_cm_per_360_with_fov(scale, b.cm_per_360, dpi, fov)
                                    .map(|v| format_sens_for_scale(scale, v))
                                    .unwrap_or_else(|| "—".to_string());
                                ui.label(
                                    RichText::new(format!("{:.2} cm", b.cm_per_360))
                                        .size(11.5)
                                        .bold()
                                        .color(palette::accent()),
                                );
                                ui.label(RichText::new(gs_txt).size(11.5).color(palette::TEXT_PRIMARY));
                                ui.label(
                                    RichText::new(format!("{} / {}", b.scored_runs, b.total_runs))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                ui.label(
                                    RichText::new(format!("{:.1}%", b.accuracy_median_pct))
                                        .size(11.5)
                                        .color(palette::TEXT_PRIMARY),
                                );
                                let click_text = |value: String| {
                                    if b.clicking_runs > 0 { value } else { "—".to_string() }
                                };
                                ui.label(
                                    RichText::new(click_text(format!("{:.1}%", b.on_target_initial_pct)))
                                        .size(11.5)
                                        .color(palette::GREEN),
                                );
                                ui.label(
                                    RichText::new(click_text(format!(
                                        "{:.1}% / {:.1}%",
                                        b.overshoot_pct, b.undershoot_pct
                                    )))
                                    .size(11.5)
                                    .color(if b.overshoot_pct > b.undershoot_pct + 8.0 {
                                        palette::RED
                                    } else if b.undershoot_pct > b.overshoot_pct + 8.0 {
                                        palette::chart_secondary()
                                    } else {
                                        palette::TEXT_PRIMARY
                                    }),
                                );
                                ui.label(
                                    RichText::new(click_text(format!("{:.1} ms", b.micro_corr_ms)))
                                        .size(11.5)
                                        .color(palette::TEXT_PRIMARY),
                                );
                                ui.label(
                                    RichText::new(format!("{:.4}", b.tremor_8_25hz_ratio))
                                        .size(11.5)
                                        .color(if b.tremor_8_25hz_ratio > 0.08 {
                                            palette::AMBER
                                        } else {
                                            palette::TEXT_PRIMARY
                                        }),
                                );
                                let tr_txt = b.tracking_summary();
                                ui.label(RichText::new(tr_txt).size(11.5).color(palette::TEXT_SECONDARY));
                                let fmt_g = |v: f64| {
                                    if v > 0.05 {
                                        format!("{:.2}", v)
                                    } else {
                                        "—".to_string()
                                    }
                                };
                                ui.label(
                                    RichText::new(format!(
                                        "{} / {} / {}",
                                        fmt_g(b.gain_micro_under_3deg),
                                        fmt_g(b.gain_wrist_3_to_18deg),
                                        fmt_g(b.gain_arm_over_18deg)
                                    ))
                                    .size(11.5)
                                    .color(palette::TEXT_SECONDARY),
                                );
                                let r2_txt = if b.empirical_r2_median > 0.01 {
                                    format!("{:.4}", b.empirical_r2_median)
                                } else {
                                    "—".to_string()
                                };
                                ui.label(
                                    RichText::new(r2_txt).size(11.5).color(if b.any_accel_suspected {
                                        palette::RED
                                    } else {
                                        palette::TEXT_SECONDARY
                                    }),
                                );
                                ui.end_row();
                            }
                        });
                });
        });
}

