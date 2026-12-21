//! Tab 4 —— 转火、平滑度、点击牵拉与跟靶 / 疲劳曲线（`src/gui/tabs/mechanics.rs`）。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{self, *};

use crate::gui::app::{TabSharedContext, TelemetryTab};
use crate::gui::data::*;
use crate::gui::i18n::{tr, UiLang};
use crate::gui::theme::{palette, RichTextExt};
use crate::gui::widgets::*;
use crate::types::*;

// ============================================================================
// Tab 4: 转火、平滑度、点击牵拉罗盘与跟靶/疲劳曲线 (Switching, Mechanics & Fatigue)
//
// 连续光束跟靶会话下，转火效率与「点击前 12ms 牵拉罗盘」均无物理意义，
// 因此自动切换为跟靶同步动力学 + 平滑度 + 疲劳走势视图。
// ============================================================================

#[derive(Default)]
pub(crate) struct MechanicsFatigueTab {
    /// 连续光束跟靶会话下是否强制回退到点击口径（默认 `false`，即自动切换为跟靶视图）。
    show_click_view_in_tracking: bool,
}

impl TelemetryTab for MechanicsFatigueTab {
    fn name(&self) -> &'static str {
        "平滑 & 疲劳"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let lang = ctx_state.lang;
        // 光束逐 tick 会话：转火效率、点击前牵拉罗盘都建立在「一次开火 = 一次点击」之上，
        // 光束 tick 口径下无物理意义，自动隐藏点击口径。
        // 其中「连续跟靶」展示跟靶同步动力学；「光束转火 / 点射」无跟靶段，只保留平滑度与疲劳。
        let seg = &report.intra_run_fatigue_segments;
        let first_last = seg.first().zip(seg.last()).filter(|_| seg.len() >= 2);
        let mut msg = first_last.map_or_else(
            || tr(lang, "分段样本不足。", "Too few intervals.").into(),
            |(a, b)| {
                let d = b.acc_pct - a.acc_pct;
                format!(
                    "{} {d:+.1} pp",
                    tr(
                        lang,
                        "首末有效段命中率变化",
                        "Accuracy change (first → last observed)"
                    )
                )
            },
        );
        let is_beam_tick = is_beam_tick_session(report);
        if !is_beam_tick && !report.shot_events.is_empty() {
            let drift = report
                .smoothness_and_mechanics
                .click_disturbance
                .avg_pre_click_12ms_drift_norm;
            msg.push_str(&format!(
                " · {} {drift:.2} R",
                tr(lang, "开火前 12 ms 位移", "Drift in last 12 ms")
            ));
        }
        let drift = report
            .smoothness_and_mechanics
            .click_disturbance
            .avg_pre_click_12ms_drift_norm;
        let advice = if !is_beam_tick && report.shot_events.len() >= 5 && drift > 0.15 {
            Some(tr(
                lang,
                "按键前准星移动较大，试着放松食指后轻按。",
                "The crosshair moves before the click. Try a lighter press.",
            ))
        } else if first_last.is_some_and(|(a, b)| b.acc_pct + 5.0 < a.acc_pct) {
            Some(if is_beam_tick {
                tr(
                    lang,
                    "后半程在靶/命中有所下降，注意局末放松握持并保持视线盯紧目标。",
                    "Late-run accuracy dipped; keep grip relaxed and eyes locked on the target through the finish.",
                )
            } else {
                tr(
                    lang,
                    "后程命中下降，下一局后半段先放慢节奏。",
                    "Accuracy fell late in the run. Ease the pace in the second half.",
                )
            })
        } else {
            None
        };
        crate::gui::widgets::render_tab_verdict_strip(
            ui,
            palette::accent(),
            tr(lang, "后程与按键", "Fatigue and clicks"),
            &msg,
            advice,
        );
        let tracking_ok = is_continuous_beam_tracking(report);

        // 任务包 E 起，光束会话在解算层就整体抑制伪甩枪事件，`shot_events` 可能为 0 条；
        // 此时不能退回点击口径渲染全零的转火卡片与拉枪统计。
        if !has_shot_events(report) {
            render_non_click_view(ui, report, tracking_ok, lang);
            return;
        }

        if is_beam_tick {
            render_tracking_view_switch(ui, report, &mut self.show_click_view_in_tracking, lang);
            ui.add_space(8.0);

            if !self.show_click_view_in_tracking {
                render_non_click_view(ui, report, tracking_ok, lang);
                return;
            }
        }

        // 区块 1：转火效率三要素卡片 (target_switching)
        render_section_card_with_badge_help(
            ui,
            tr(lang, "转火效率三要素", "Target Switching Efficiency"),
            crate::gui::glossary::texts::PATH_EFFICIENCY,
            &format!(
                "{} : {:.1}%",
                tr(lang, "路径效率", "Path Eff"),
                report.target_switching.avg_path_efficiency_ratio * 100.0
            ),
            palette::accent(),
            |ui| {
                let sw = &report.target_switching;
                ui.columns(3, |cols| {
                    let eff_pct = sw.avg_path_efficiency_ratio * 100.0;
                    render_kpi_card(
                        &mut cols[0],
                        tr(lang, "路径直度效率 (Path Efficiency)", "Path Efficiency"),
                        &format!("{:.1}%", eff_pct),
                        &match lang {
                            UiLang::Zh => format!(
                                "原始比值 {:.3} (越接近 100% 越笔直)",
                                sw.avg_path_efficiency_ratio
                            ),
                            UiLang::En => format!(
                                "Raw ratio {:.3} (closer to 100% = straighter)",
                                sw.avg_path_efficiency_ratio
                            ),
                        },
                        if eff_pct >= 88.0 {
                            palette::GREEN
                        } else if eff_pct >= 78.0 {
                            palette::accent()
                        } else {
                            palette::AMBER
                        },
                    );
                    render_kpi_card(
                        &mut cols[1],
                        tr(
                            lang,
                            "停火转移迟滞 (Overkill Stop Delay)",
                            "Overkill Stop Delay",
                        ),
                        &format!("{:.1} ms", sw.avg_overkill_stop_delay_ms),
                        tr(
                            lang,
                            "击杀后停止多余开火并切靶的耗时",
                            "Extra firing delay after kill before switching",
                        ),
                        if sw.avg_overkill_stop_delay_ms <= 60.0 {
                            palette::GREEN
                        } else if sw.avg_overkill_stop_delay_ms <= 120.0 {
                            palette::AMBER
                        } else {
                            palette::RED
                        },
                    );
                    render_kpi_card(
                        &mut cols[2],
                        tr(lang, "最近邻目标路由最优率", "Nearest-Neighbor Optimality"),
                        &format!("{:.1}%", sw.nearest_neighbor_selection_optimality_pct),
                        tr(
                            lang,
                            "优先选择最近目标的决策比例",
                            "Share of switches targeting nearest bot",
                        ),
                        palette::VIOLET,
                    );
                });
            },
        );

        ui.add_space(10.0);

        // 区块 2：平滑度、高频波动与点击前 12ms 偏移罗盘
        render_section_card_help(
            ui,
            tr(
                lang,
                "平滑度、高频波动与点击前 12ms 偏移罗盘",
                "Smoothness, Fluctuation & Pre-Click 12ms Drift Compass",
            ),
            crate::gui::glossary::texts::JERK,
            |ui| {
                let sm = &report.smoothness_and_mechanics;
                let cd = &sm.click_disturbance;
                let tremor_alert = sm.high_freq_tremor_8_25hz_power_ratio > 0.18;

                ui.columns(2, |cols| {
                    let left_top = cols[0].cursor().top();
                    cols[0].vertical(|ui| {
                        render_kpi_card_help(
                            ui,
                            tr(lang, "对数无量纲急动度 (LDLJ)", "Smoothness (LDLJ)"),
                            &format!("{:.3}", sm.log_dimensionless_jerk_avg),
                            tr(
                                lang,
                                "数值越接近 0 表示轨迹越平滑流畅",
                                "Closer to 0 indicates smoother motion",
                            ),
                            palette::accent(),
                            crate::gui::glossary::texts::JERK,
                        );
                        ui.add_space(8.0);
                        render_kpi_card_help(
                            ui,
                            tr(lang, "稳态速度变异系数 (Velocity CV)", "Steady Velocity CV"),
                            &format!("{:.3}", sm.velocity_cv_steady),
                            tr(
                                lang,
                                "越低表示移动速度越稳（高频变向场景会自然偏高）",
                                "Lower means steadier speed (naturally higher in fast strafe scenarios)",
                            ),
                            palette::TEAL,
                            crate::gui::glossary::texts::VISCOUS_JERK,
                        );
                        ui.add_space(8.0);
                        render_kpi_card_help(
                            ui,
                            tr(
                                lang,
                                "8-25Hz 高频准星波动占比",
                                "8-25Hz Crosshair Fluctuation Ratio",
                            ),
                            &format!("{:.3}", sm.high_freq_tremor_8_25hz_power_ratio),
                            if tremor_alert {
                                tr(
                                    lang,
                                    "高于 0.18 参考线（快速变向、频繁修正或握持用力都可能推高，建议结合回放自查）",
                                    "Above 0.18 reference (rapid changes, corrections, or grip force may raise it; review replay)",
                                )
                            } else {
                                tr(
                                    lang,
                                    "低于 0.18 参考线",
                                    "At or below 0.18 reference",
                                )
                            },
                            if tremor_alert {
                                palette::RED
                            } else {
                                palette::GREEN
                            },
                            crate::gui::glossary::texts::TREMOR,
                        );
                    });
                    let left_h = (cols[0].min_rect().bottom() - left_top).max(0.0);

                    // 右侧：自绘「点击前 12ms 肌肉牵拉矢量罗盘」，内嵌块底边与左侧 3 联 KPI 对齐
                    cols[1].vertical(|ui| {
                        crate::gui::widgets::show_inset_aligned(ui, Some(left_h), |ui| {
                            draw_click_pull_compass(
                                ui,
                                &cd.dominant_pull_direction,
                                cd.avg_pre_click_12ms_drift_norm,
                                cd.click_tension_induced_misses_count,
                                lang,
                            );
                        });
                    });
                });
            },
        );

        ui.add_space(10.0);

        // 区块 3：跟靶同步动力学 (tracking_analysis)
        render_section_card(
            ui,
            tr(
                lang,
                "区块 3：跟靶同步动力学 (Tracking Analysis)",
                "Section 3: Tracking Sync Analysis",
            ),
            |ui| {
                draw_tracking_analysis_section(ui, report, lang);
            },
        );

        ui.add_space(10.0);

        // 区块 4：局内分段疲劳走势 (intra_run_fatigue_segments)
        render_section_card_help(
            ui,
            tr(
                lang,
                "区块 4：局内分段疲劳走势 (Intra-Run Fatigue Segments)",
                "Section 4: Intra-Run Fatigue Segments",
            ),
            crate::gui::glossary::texts::LATE_TENSION,
            |ui| {
                draw_fatigue_segments_section(ui, &report.intra_run_fatigue_segments, lang);
            },
        );
    }
}

fn draw_click_pull_compass(
    ui: &mut egui::Ui,
    dominant_dir: &str,
    avg_drift_norm: f32,
    tension_misses: u32,
    lang: UiLang,
) {
    ui.horizontal(|ui| {
        let compass_size = 195.0;
        let (resp, painter) = ui.allocate_painter(Vec2::splat(compass_size), Sense::hover());
        let rect = resp.rect;
        let center = rect.center();
        let radius = compass_size * 0.39;

        painter.rect_filled(rect, Rounding::same(10.0), palette::BG_CANVAS);
        painter.rect_stroke(rect, Rounding::same(10.0), Stroke::new(1.0, palette::BORDER));

        // 刻度环
        painter.circle_stroke(center, radius, Stroke::new(1.2, palette::BORDER));
        painter.circle_stroke(
            center,
            radius * 0.5,
            Stroke::new(1.0, palette::GRID_LINE),
        );
        // 0.15R 警戒环（满量程按 0.30R 映射）
        draw_dashed_circle(
            &painter,
            center,
            radius * 0.5,
            Stroke::new(1.0, palette::RED.linear_multiply(0.6)),
            36,
        );

        // 十字准星
        let cross = Stroke::new(1.0, palette::AXIS_LINE);
        painter.line_segment(
            [Pos2::new(center.x - radius, center.y), Pos2::new(center.x + radius, center.y)],
            cross,
        );
        painter.line_segment(
            [Pos2::new(center.x, center.y - radius), Pos2::new(center.x, center.y + radius)],
            cross,
        );

        // 方位标签
        for (lbl, dx, dy) in [("N", 0.0, -1.0), ("S", 0.0, 1.0), ("E", 1.0, 0.0), ("W", -1.0, 0.0)] {
            painter.text(
                Pos2::new(center.x + dx * (radius + 11.0), center.y + dy * (radius + 11.0)),
                Align2::CENTER_CENTER,
                lbl,
                FontId::proportional(10.0),
                palette::TEXT_MUTED,
            );
        }

        // 绘制牵拉矢量箭头
        if let Some((ux, uy)) = parse_pull_direction_vec(dominant_dir) {
            let norm_mag = (avg_drift_norm / 0.30).clamp(0.18, 1.0);
            let arrow_len = radius * norm_mag;
            // uy 向上为正 -> 屏幕 y 向下，故取 -uy
            let tip = Pos2::new(center.x + ux * arrow_len, center.y - uy * arrow_len);
            let vec_color = if avg_drift_norm > 0.15 {
                palette::RED
            } else if avg_drift_norm > 0.08 {
                palette::AMBER
            } else {
                palette::accent()
            };
            draw_arrow(&painter, center, tip, Stroke::new(2.6, vec_color), 8.5);
        }
        painter.circle_filled(center, 3.5, palette::TEXT_PRIMARY);

        ui.add_space(10.0);
        ui.vertical(|ui| {
            ui.label(
                RichText::new(tr(lang, "点击前 12ms 偏移观察", "Pre-Click 12ms Drift Check"))
                    .size(13.0)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "{}: {}",
                    tr(lang, "主导偏移方向", "Dominant Drift"),
                    dominant_dir
                ))
                .size(12.0)
                .bold()
                .color(palette::AMBER),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "{}: {:.3} R",
                    tr(lang, "平均点击偏移", "Avg Pre-Click Drift"),
                    avg_drift_norm
                ))
                .size(12.0)
                .color(if avg_drift_norm > 0.15 {
                    palette::RED
                } else {
                    palette::accent()
                }),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(match lang {
                    UiLang::Zh => format!("开火前移出目标空枪: {} 次", tension_misses),
                    UiLang::En => format!("Moved-Off-Target Misses: {}", tension_misses),
                })
                .size(12.5)
                .bold()
                .color(if tension_misses > 0 {
                    palette::RED
                } else {
                    palette::GREEN
                }),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(tr(
                    lang,
                    "说明：统计开火前约 12ms 在目标内、开火瞬间偏出目标的情况（虚线圆为 0.15R 参考线）；可轻按左键或换键盘键开火打 1 局对照。",
                    "Note: Tracks shots on target ~12 ms before firing that drifted off at click (dashed circle = 0.15R reference). Try lighter clicks or a keyboard fire key to compare.",
                ))
                .size(10.5)
                .color(palette::TEXT_MUTED),
            );
        });
    });
}

fn draw_fatigue_segments_section(ui: &mut egui::Ui, segments: &[FatigueSegment], lang: UiLang) {
    if segments.is_empty() {
        ui.label(
            RichText::new(tr(
                lang,
                "暂无局内分段疲劳数据。",
                "No intra-run fatigue segments.",
            ))
            .color(palette::TEXT_MUTED),
        );
        return;
    }

    let labels: Vec<String> = segments
        .iter()
        .map(|s| format!("{:.0}-{:.0}s", s.window_sec[0], s.window_sec[1]))
        .collect();

    let acc_vals: Vec<f32> = segments.iter().map(|s| s.acc_pct).collect();
    let ttk_vals: Vec<f32> = segments.iter().map(|s| s.avg_ttk_ms).collect();
    let ttfm_vals: Vec<f32> = segments.iter().map(|s| s.ttfm_ms).collect();
    let ldlj_vals: Vec<f32> = segments.iter().map(|s| s.ldlj).collect();

    ui.columns(4, |cols| {
        draw_mini_line_chart(
            &mut cols[0],
            tr(lang, "命中率 acc_pct (%)", "Accuracy (%)"),
            &labels,
            &acc_vals,
            palette::GREEN,
            "%",
            None,
        );
        draw_mini_line_chart(
            &mut cols[1],
            tr(lang, "平均 TTK (ms)", "Avg TTK (ms)"),
            &labels,
            &ttk_vals,
            palette::accent(),
            "ms",
            None,
        );
        draw_mini_line_chart(
            &mut cols[2],
            tr(lang, "视觉确认 TTFM (ms)", "Visual TTFM (ms)"),
            &labels,
            &ttfm_vals,
            palette::AMBER,
            "ms",
            None,
        );
        draw_mini_line_chart(
            &mut cols[3],
            tr(lang, "平滑度 LDLJ", "Smoothness (LDLJ)"),
            &labels,
            &ldlj_vals,
            palette::VIOLET,
            "",
            None,
        );
    });
    let id = ui.make_persistent_id("fatigue_raw");
    let mut open = ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false));
    if crate::gui::widgets::raw_table_toggle(ui, &mut open, lang) {
        egui::Grid::new(id).striped(true).show(ui, |ui| {
            for label in [
                tr(lang, "分段", "Interval"),
                tr(lang, "命中率", "Accuracy"),
                "TTK",
                "TTFM",
                "LDLJ",
            ] {
                ui.strong(label);
            }
            ui.end_row();
            for (label, s) in labels.iter().zip(segments) {
                ui.label(label);
                ui.label(format!("{:.1}%", s.acc_pct));
                ui.label(format!("{:.0} ms", s.avg_ttk_ms));
                ui.label(format!("{:.0} ms", s.ttfm_ms));
                ui.label(format!("{:.2}", s.ldlj));
                ui.end_row();
            }
        });
    }
    ui.data_mut(|d| d.insert_temp(id, open));
}

/// 非点击口径视图：跟靶同步动力学 / 口径说明 + 平滑度 + 局内分段疲劳。
///
/// 与 Tab 3 的 `ReactionFittsTab::render_non_click_view` 对应，区别在于本 Tab 额外保留疲劳走势。
fn render_non_click_view(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    tracking_ok: bool,
    lang: UiLang,
) {
    if tracking_ok {
        render_section_card(
            ui,
            tr(
                lang,
                "区块 1：跟靶同步动力学 (Tracking Sync Dynamics)",
                "Section 1: Tracking Sync Dynamics",
            ),
            |ui| {
                draw_tracking_analysis_section(ui, report, lang);
            },
        );
    } else if has_shot_events(report) {
        render_section_card(
            ui,
            tr(
                lang,
                "区块 1：点击口径不可用说明 (Click Metrics Not Applicable)",
                "Section 1: Click Metrics Not Applicable",
            ),
            |ui| {
                draw_beam_switching_notice(ui, report, lang);
            },
        );
    } else {
        render_section_card(
            ui,
            tr(
                lang,
                "区块 1：逐发事件缺失说明 (No Shot Events)",
                "Section 1: No Shot Events",
            ),
            |ui| {
                draw_no_shot_events_notice(ui, report, lang);
            },
        );
    }

    if has_smoothness_metrics(report) {
        ui.add_space(10.0);
        render_section_card(
            ui,
            tr(
                lang,
                "区块 2：平滑度与高频波动 (Smoothness & Fluctuation)",
                "Section 2: Smoothness & Fluctuation",
            ),
            |ui| {
                draw_smoothness_summary(ui, report, lang);
            },
        );
    }

    if !report.intra_run_fatigue_segments.is_empty() {
        ui.add_space(10.0);
        render_section_card_help(
            ui,
            tr(
                lang,
                "区块 3：局内分段疲劳走势 (Intra-Run Fatigue Segments)",
                "Section 3: Intra-Run Fatigue Segments",
            ),
            crate::gui::glossary::texts::LATE_TENSION,
            |ui| {
                draw_fatigue_segments_section(ui, &report.intra_run_fatigue_segments, lang);
            },
        );
    }

    ui.add_space(6.0);
    ui.label(
        RichText::new(tr(
            lang,
            "说明：转火效率（路径直度 / 停火迟滞 / 最近邻最优率）与「点击前 12ms 牵拉罗盘」依赖逐发点击事件；光束武器逐 tick 记火或解算层抑制逐发事件时该前提不成立，故本视图隐藏这两块。",
            "Note: Target switching and Pre-Click 12ms Pull Compass require discrete click events and are hidden for beam tick-firing or suppressed-shot sessions.",
        ))
        .size(11.0)
        .color(palette::TEXT_MUTED),
    );
}
