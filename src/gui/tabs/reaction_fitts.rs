//! Tab 3 —— 反应漏斗、拉枪动力学与 Fitts's Law 散点（`src/gui/tabs/reaction_fitts.rs`）。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{self, *};

use crate::gui::app::{TabSharedContext, TelemetryTab};
use crate::gui::data::*;
use crate::gui::i18n::{tr, UiLang};
use crate::gui::tabs::*;
use crate::gui::theme::{palette, RichTextExt};
use crate::gui::widgets::*;
use crate::types::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FittsYAxis {
    LandingRatio,
    FlickPlusMicroMs,
}

// ============================================================================
// Tab 3: 反应漏斗、拉枪动力学与 Fitts's Law 散点图 (Reaction Funnel & Flick Kinetics)
//
// 连续光束跟靶会话下，逐 tick 开火事件会被误算成数千次「甩枪 + 四段反应」，
// 因此自动切换为跟靶同步动力学（Gain / 折返延迟 / 稳态 RMSE / 在靶率）+ 平滑度视图。
// ============================================================================

pub(crate) struct ReactionFittsTab {
    fitts_y_axis: FittsYAxis,
    /// 连续光束跟靶会话下是否强制回退到点击口径（默认 `false`，即自动切换为跟靶视图）。
    show_click_view_in_tracking: bool,
}

impl Default for ReactionFittsTab {
    fn default() -> Self {
        Self {
            fitts_y_axis: FittsYAxis::LandingRatio,
            show_click_view_in_tracking: false,
        }
    }
}

impl TelemetryTab for ReactionFittsTab {
    fn name(&self) -> &'static str {
        "反应 & 动力学"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let lang = ctx_state.lang;
        // 光束逐 tick 会话：逐 tick 事件会被解算成伪甩枪，反应漏斗 / 拉枪动力学 / Fitts 散点
        // 全部失去物理意义，因此自动隐藏点击口径（任务包 F）。
        // 其中「连续跟靶」可切换展示跟靶同步动力学；「光束转火 / 点射」无跟靶段，只保留平滑度。
        let is_beam_tick = is_beam_tick_session(report);
        let tracking_ok = is_continuous_beam_tracking(report);

        // 任务包 E 起，光束会话在解算层就整体抑制伪甩枪事件，`shot_events` 可能为 0 条。
        // 此时绝不能退回点击口径去渲染一张全零漏斗，需直接走非点击视图。
        if !has_shot_events(report) {
            self.render_non_click_view(ui, report, tracking_ok, lang);
            return;
        }

        if is_beam_tick {
            render_tracking_view_switch(ui, report, &mut self.show_click_view_in_tracking, lang);
            ui.add_space(8.0);

            if !self.show_click_view_in_tracking {
                self.render_non_click_view(ui, report, tracking_ok, lang);
                return;
            }
        }

        crate::gui::review_charts::click_verdict(ui, report, lang);

        // 区块 0（v1.3.4 置顶新功能）：空枪开火时机三分类独立大卡片（旧存档诚实提示，不伪造分类）
        let b = &report.flick_kinetics.miss_timing_breakdown;
        let ic = &report.session_meta.integrity_check;
        let actual_misses = report
            .shot_events
            .iter()
            .filter(|s| !s.is_hit)
            .count()
            .max(ic.official_shots_fired.saturating_sub(ic.official_shots_hit) as usize);
        let (miss_badge, miss_badge_color) = if b.total_misses_analyzed > 0 {
            (
                match lang {
                    UiLang::Zh => format!("已分类空枪 : {} 发", b.total_misses_analyzed),
                    UiLang::En => format!("Classified Misses : {}", b.total_misses_analyzed),
                },
                palette::AMBER,
            )
        } else if actual_misses > 0 {
            (
                tr(lang, "旧版存档 · 未记录入靶时机", "Legacy Save · Unclassified").to_string(),
                palette::TEXT_MUTED,
            )
        } else {
            (
                tr(lang, "0 空枪 · 完美", "0 Misses · Perfect").to_string(),
                palette::GREEN,
            )
        };
        render_section_card_with_badge(
            ui,
            tr(
                lang,
                "空枪开火时机纪律（早按抢射 / 晚按滑过 / 轨迹偏离）",
                "Shot Timing Discipline (Early / Late / Off-Target Misses)",
            ),
            &miss_badge,
            miss_badge_color,
            |ui| {
                crate::gui::review_charts::miss_bar(ui, report, lang);
            },
        );

        ui.add_space(10.0);

        // 区块 1：TTK 四段式反应漏斗堆叠条形图 + 均值/中位/P90 卡片
        render_section_card_with_badge_help(
            ui,
            tr(lang, "TTK 四段式反应漏斗", "TTK 4-Stage Reaction Funnel"),
            crate::gui::glossary::texts::TTK_FUNNEL,
            &format!(
                "Total TTFS : {:.1} ms",
                report.reaction_time_funnel_ms.total_ttfs_avg
            ),
            palette::accent(),
            |ui| {
                draw_reaction_funnel_section(ui, report, lang);
            },
        );

        ui.add_space(10.0);

        // 区块 2：拉枪动力学 KPI 与着陆分类占比条
        render_section_card_with_badge_help(
            ui,
            tr(
                lang,
                "拉枪动力学与着陆分类",
                "Flick Kinetics & Landing Breakdown",
            ),
            crate::gui::glossary::texts::INITIAL_ACQUISITION,
            &match lang {
                UiLang::Zh => format!("样本 : {} 发", report.flick_kinetics.total_flicks_analyzed),
                UiLang::En => format!(
                    "Samples : {} shots",
                    report.flick_kinetics.total_flicks_analyzed
                ),
            },
            palette::GREEN,
            |ui| {
                draw_flick_kinetics_section(ui, report, lang);
            },
        );

        ui.add_space(10.0);

        // 区块 3：Fitts's Law 二维散点分析图
        render_section_card(
            ui,
            tr(
                lang,
                "Fitts's Law 二维散点分析 (点击散点可定位子弹)",
                "Fitts's Law 2D Scatter (Click dot to locate shot)",
            ),
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "纵轴指标:", "Y Axis:"))
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                    );
                    ui.selectable_value(
                        &mut self.fitts_y_axis,
                        FittsYAxis::LandingRatio,
                        tr(lang, "着陆比例 (landing_ratio)", "Landing Ratio"),
                    );
                    ui.selectable_value(
                        &mut self.fitts_y_axis,
                        FittsYAxis::FlickPlusMicroMs,
                        tr(lang, "拉枪+微调总耗时 (ms)", "Flick + Micro Time (ms)"),
                    );
                    if let Some(sid) = *ctx_state.selected_shot_id {
                        ui.add_space(12.0);
                        render_mini_pill(
                            ui,
                            &match lang {
                                UiLang::Zh => format!("已选中 #{}", sid),
                                UiLang::En => format!("Selected #{}", sid),
                            },
                            palette::GOLD,
                        );
                        if ui
                            .small_button(tr(lang, "在热力图查看", "View in Heatmap"))
                            .clicked()
                        {
                            *ctx_state.requested_tab = Some(ActiveTabId::Heatmap);
                        }
                        if ui
                            .small_button(tr(lang, "在明细表查看", "View in Timeline"))
                            .clicked()
                        {
                            *ctx_state.requested_tab = Some(ActiveTabId::TimelineInspector);
                        }
                    }
                });
                ui.add_space(6.0);
                self.draw_fitts_scatter(ui, report, ctx_state);
            },
        );
    }
}

fn draw_reaction_funnel_section(ui: &mut egui::Ui, report: &AiCoachSessionReport, lang: UiLang) {
    let f = &report.reaction_time_funnel_ms;
    let sum = &report.overall_summary;

    let segments: [(&str, f32, Color32); 4] = [
        (
            tr(lang, "视觉确认 TTFM", "Visual TTFM"),
            f.ttfm_visual_confirmation_avg,
            palette::accent(),
        ),
        (
            tr(lang, "主拉枪位移", "Primary Flick"),
            f.primary_flick_transit_avg,
            palette::GREEN,
        ),
        (
            tr(lang, "微调修正", "Micro Corr"),
            f.micro_correction_avg,
            palette::VIOLET,
        ),
        (
            tr(lang, "扳机确认延迟", "Trigger Delay"),
            f.trigger_confirmation_delay_avg,
            palette::AMBER,
        ),
    ];
    let total = (f.ttfm_visual_confirmation_avg
        + f.primary_flick_transit_avg
        + f.micro_correction_avg
        + f.trigger_confirmation_delay_avg)
        .max(1e-3);

    // 堆叠条形图
    let bar_w = ui.available_width().max(260.0);
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 34.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(bar_rect, Rounding::same(6.0), palette::BG_ROOT);

    let mut cur_x = bar_rect.min.x;
    for (name, ms, color) in segments {
        let frac = (ms / total).clamp(0.0, 1.0);
        let seg_w = bar_rect.width() * frac;
        let seg_rect = Rect::from_min_size(
            Pos2::new(cur_x, bar_rect.min.y),
            Vec2::new(seg_w, bar_rect.height()),
        );
        painter.rect_filled(seg_rect, Rounding::same(2.0), color);
        if seg_w >= 62.0 {
            painter.text(
                seg_rect.center(),
                Align2::CENTER_CENTER,
                format!("{:.0}ms ({:.0}%)", ms, frac * 100.0),
                FontId::proportional(11.0),
                palette::TEXT_DARK,
            );
        }
        cur_x += seg_w;
        let _ = name;
    }

    ui.add_space(6.0);
    // 图例与四段精确数值
    ui.horizontal_wrapped(|ui| {
        for (idx, (name, ms, color)) in segments.iter().enumerate() {
            let pct = (*ms / total) * 100.0;
            render_legend_dot(ui, *color, &format!("{}: {:.1} ms ({:.1}%)", name, ms, pct));
            if idx == 0 {
                crate::gui::glossary::help_marker(ui, crate::gui::glossary::texts::REACTION_TIME);
            }
            ui.add_space(8.0);
        }
    });

    ui.add_space(8.0);
    // TTFS & TTK 均值/中位/P90 卡片
    ui.columns(4, |cols| {
        render_kpi_card(
            &mut cols[0],
            "Total TTFS Avg",
            &format!("{:.1} ms", f.total_ttfs_avg),
            tr(lang, "四段漏斗合计均值", "4-stage funnel total avg"),
            palette::accent(),
        );
        // 0 击杀局（连续跟靶 / 无击杀场景）TTK 无样本，三张卡统一显示「—」并注明原因
        let ttk_valid = ttk_sample_valid(sum.avg_ttk_ms, sum.kills_total);
        let avg_head = if ttk_valid {
            format!("{:.1} ms", sum.avg_ttk_ms)
        } else {
            "—".to_string()
        };
        let med_head = if ttk_valid {
            format!("{:.1} ms", sum.median_ttk_ms)
        } else {
            "—".to_string()
        };
        let p90_head = if ttk_valid {
            format!("{:.1} ms", sum.p90_ttk_ms)
        } else {
            "—".to_string()
        };
        let ttk_note = if ttk_valid {
            tr(lang, "全局平均击杀耗时", "Overall avg TTK")
        } else {
            tr(
                lang,
                "本局 0 击杀 · 无 TTK 样本",
                "0 kills · No TTK samples",
            )
        };
        render_kpi_card(&mut cols[1], "Avg TTK", &avg_head, ttk_note, palette::GREEN);
        render_kpi_card(
            &mut cols[2],
            "Median TTK",
            &med_head,
            if ttk_valid {
                tr(lang, "中位击杀耗时 (P50)", "Median TTK (P50)")
            } else {
                tr(lang, "无击杀样本", "No kill samples")
            },
            palette::VIOLET,
        );
        render_kpi_card(
            &mut cols[3],
            "P90 TTK",
            &p90_head,
            if ttk_valid {
                tr(lang, "长尾 90 分位耗时", "90th percentile TTK")
            } else {
                tr(lang, "无击杀样本", "No kill samples")
            },
            palette::AMBER,
        );
    });
}

fn draw_flick_kinetics_section(ui: &mut egui::Ui, report: &AiCoachSessionReport, lang: UiLang) {
    let fk = &report.flick_kinetics;
    let ilc = &fk.initial_landing_classification_pct;

    ui.columns(4, |cols| {
        render_kpi_card(
            &mut cols[0],
            tr(lang, "已分析拉枪总数", "Flicks Analyzed"),
            &format!("{}", fk.total_flicks_analyzed),
            tr(lang, "有效拉枪事件样本", "Valid flick events"),
            palette::TEXT_PRIMARY,
        );
        render_kpi_card(
            &mut cols[1],
            tr(lang, "平均拉枪角度", "Avg Flick Angle"),
            &format!("{:.2}°", fk.avg_flick_angle_deg),
            tr(lang, "目标切换空间角", "Target switch angle"),
            palette::accent(),
        );
        render_kpi_card(
            &mut cols[2],
            tr(lang, "平均峰值角速度", "Avg Peak Velocity"),
            &format!("{:.0} °/s", fk.avg_peak_angular_velocity_deg_s),
            tr(lang, "爆发甩枪角速率", "Burst flick angular speed"),
            palette::GOLD,
        );
        render_kpi_card(
            &mut cols[3],
            tr(lang, "平均微调耗时", "Avg Micro Time"),
            &format!("{:.1} ms", fk.avg_micro_correction_duration_ms),
            tr(lang, "着陆后精细修正时间", "Post-flick micro-correction"),
            palette::VIOLET,
        );
    });

    ui.add_space(8.0);
    // 着陆分类占比条
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, "着陆分类", "Landing Breakdown"))
                .size(11.5)
                .bold()
                .color(palette::TEXT_SECONDARY),
        );
        crate::gui::glossary::help_marker(ui, crate::gui::glossary::texts::OVER_UNDER);
    });
    let total_ilc = (ilc.on_target_initial + ilc.overshoot + ilc.undershoot).max(1e-3);
    let bar_w = ui.available_width().max(260.0);
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 26.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(bar_rect, Rounding::same(6.0), palette::BG_ROOT);

    let parts = [
        (
            tr(lang, "一步到位", "On-Target"),
            ilc.on_target_initial,
            palette::GREEN,
        ),
        (tr(lang, "过冲", "Overshoot"), ilc.overshoot, palette::RED),
        (
            tr(lang, "不足", "Undershoot"),
            ilc.undershoot,
            palette::AMBER,
        ),
    ];
    let mut x = bar_rect.min.x;
    for (name, pct, color) in parts {
        let w = bar_rect.width() * (pct / total_ilc).clamp(0.0, 1.0);
        let r = Rect::from_min_size(
            Pos2::new(x, bar_rect.min.y),
            Vec2::new(w, bar_rect.height()),
        );
        painter.rect_filled(r, Rounding::same(2.0), color);
        if w >= 68.0 {
            painter.text(
                r.center(),
                Align2::CENTER_CENTER,
                format!("{} {:.1}%", name, pct),
                FontId::proportional(11.0),
                palette::TEXT_DARK,
            );
        }
        x += w;
    }

    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(format!(
                "{}: {:.2}°",
                tr(lang, "平均过冲幅度", "Avg Overshoot Mag"),
                fk.avg_overshoot_magnitude_deg
            ))
            .size(12.0)
            .bold()
            .color(palette::RED),
        );
        ui.add_space(18.0);
        ui.label(
            RichText::new(format!(
                "{}: {:.2}°",
                tr(lang, "平均不足幅度", "Avg Undershoot Mag"),
                fk.avg_undershoot_magnitude_deg
            ))
            .size(12.0)
            .bold()
            .color(palette::AMBER),
        );
    });
}

impl ReactionFittsTab {
    /// 非点击口径视图：把「跟靶同步动力学」或「为何没有点击口径」讲清楚，再补平滑度。
    ///
    /// 三种入参组合分别对应：
    /// - `tracking_ok`：连续光束跟靶（含解算层已抑制逐发事件的会话）→ 跟靶同步动力学；
    /// - 有逐发事件但被判定为光束转火 / 点射 → 说明卡；
    /// - 完全没有逐发事件（武器句柄未挂载 / 解算层抑制）→ 零事件说明卡。
    fn render_non_click_view(
        &self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        tracking_ok: bool,
        lang: UiLang,
    ) {
        if tracking_ok {
            crate::gui::review_charts::tracking_card(ui, report, lang);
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
                    "区块 2：平滑度与高频震颤 (Smoothness & Tremor)",
                    "Section 2: Smoothness & Tremor",
                ),
                |ui| {
                    draw_smoothness_summary(ui, report, lang);
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "说明：反应漏斗（TTFM / 主拉枪 / 微调 / 扳机四段）与 Fitts 散点依赖「一次开火 = 一次甩枪」的前提；光束武器逐 tick 记火或解算层抑制逐发事件时该前提不成立，故本视图不再展示。",
                            "Note: Reaction funnel and Fitts scatter assume one shot = one flick. That assumption fails for beam tick-firing or suppressed-shot sessions.",
                        ))
                        .size(11.0)
                        .color(palette::TEXT_MUTED),
                    );
                },
            );
        }
    }

    fn draw_fitts_scatter(
        &self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let lang = ctx_state.lang;
        let width = ui.available_width().max(320.0);
        let height = 270.0;
        let (response, painter) = ui.allocate_painter(Vec2::new(width, height), Sense::click());
        let rect = response.rect;

        painter.rect_filled(rect, Rounding::same(10.0), palette::BG_CANVAS);
        painter.rect_stroke(
            rect,
            Rounding::same(10.0),
            Stroke::new(1.0, palette::BORDER),
        );

        let plot_rect = Rect::from_min_max(
            Pos2::new(rect.min.x + 54.0, rect.min.y + 18.0),
            Pos2::new(rect.max.x - 18.0, rect.max.y - 34.0),
        );

        if report.shot_events.is_empty() {
            painter.text(
                plot_rect.center(),
                Align2::CENTER_CENTER,
                tr(lang, "暂无逐发事件数据", "No shot event data"),
                FontId::proportional(13.0),
                palette::TEXT_MUTED,
            );
            return;
        }

        let x_max = report
            .shot_events
            .iter()
            .map(|s| s.flick_angle_deg)
            .fold(10.0_f32, f32::max)
            * 1.08;
        let x_min = 0.0_f32;

        let (y_min, y_max) = match self.fitts_y_axis {
            FittsYAxis::LandingRatio => {
                let raw_max = report
                    .shot_events
                    .iter()
                    .map(|s| s.landing_ratio)
                    .fold(1.5_f32, f32::max);
                (0.0_f32, (raw_max * 1.1).clamp(1.6, 3.0))
            }
            FittsYAxis::FlickPlusMicroMs => {
                let raw_max = report
                    .shot_events
                    .iter()
                    .map(|s| s.primary_flick_ms + s.micro_corr_ms)
                    .fold(100.0_f32, f32::max);
                (0.0_f32, raw_max * 1.12)
            }
        };

        let to_screen = |xv: f32, yv: f32| -> Pos2 {
            let tx = ((xv - x_min) / (x_max - x_min).max(1e-4)).clamp(0.0, 1.0);
            let ty = ((yv - y_min) / (y_max - y_min).max(1e-4)).clamp(0.0, 1.0);
            Pos2::new(
                plot_rect.min.x + tx * plot_rect.width(),
                plot_rect.max.y - ty * plot_rect.height(),
            )
        };

        // 若为 LandingRatio 模式，着色过冲区 (>1.0) 与不足区 (<1.0)
        if self.fitts_y_axis == FittsYAxis::LandingRatio {
            let y1 = to_screen(0.0, 1.0).y;
            let over_rect = Rect::from_min_max(plot_rect.min, Pos2::new(plot_rect.max.x, y1));
            let under_rect = Rect::from_min_max(Pos2::new(plot_rect.min.x, y1), plot_rect.max);
            painter.rect_filled(
                over_rect,
                Rounding::ZERO,
                palette::RED.linear_multiply(0.08),
            );
            painter.rect_filled(
                under_rect,
                Rounding::ZERO,
                palette::ORANGE.linear_multiply(0.07),
            );
        }

        // 网格线与刻度
        draw_cartesian_grid(
            &painter,
            plot_rect,
            crate::gui::widgets::PlotAxis {
                min: x_min, max: x_max, label: tr(lang, "拉枪角度 (°)", "Flick Angle (°)"),
            },
            crate::gui::widgets::PlotAxis {
                min: y_min, max: y_max,
                label: match self.fitts_y_axis {
                    FittsYAxis::LandingRatio => tr(lang, "着陆比", "Landing Ratio"),
                    FittsYAxis::FlickPlusMicroMs => tr(lang, "耗时 (ms)", "Time (ms)"),
                },
            },
        );

        // 1.0 理想基准线或线性趋势线
        if self.fitts_y_axis == FittsYAxis::LandingRatio {
            let y1 = to_screen(0.0, 1.0).y;
            draw_dashed_line(
                &painter,
                Pos2::new(plot_rect.min.x, y1),
                Pos2::new(plot_rect.max.x, y1),
                Stroke::new(1.5, palette::accent()),
                6.0,
                4.0,
            );
            painter.text(
                Pos2::new(plot_rect.max.x - 4.0, y1 - 4.0),
                Align2::RIGHT_BOTTOM,
                tr(
                    lang,
                    "理想着陆 1.0 (上方过冲 / 下方不足)",
                    "Ideal Landing 1.0 (Above = Overshoot / Below = Undershoot)",
                ),
                FontId::proportional(10.0),
                palette::accent(),
            );
        } else {
            // 简单最小二乘线性回归趋势线
            let pts: Vec<(f32, f32)> = report
                .shot_events
                .iter()
                .map(|s| (s.flick_angle_deg, s.primary_flick_ms + s.micro_corr_ms))
                .collect();
            if let Some((slope, intercept)) = linear_regression(&pts) {
                let p0 = to_screen(x_min, intercept + slope * x_min);
                let p1 = to_screen(x_max, intercept + slope * x_max);
                draw_dashed_line(&painter, p0, p1, Stroke::new(1.4, palette::accent()), 6.0, 4.0);
                painter.text(
                    Pos2::new(plot_rect.max.x - 4.0, plot_rect.min.y + 4.0),
                    Align2::RIGHT_TOP,
                    match lang {
                        UiLang::Zh => format!("线性趋势: {:.1} ms/° + {:.0} ms", slope, intercept),
                        UiLang::En => {
                            format!("Linear Fit: {:.1} ms/° + {:.0} ms", slope, intercept)
                        }
                    },
                    FontId::proportional(10.0),
                    palette::accent(),
                );
            }
        }

        // 散点绘制与交互
        let hover_pos = response.hover_pos();
        let mut hovered_shot: Option<&ShotEventRecord> = None;
        let mut best_dist = 10.0_f32;

        for shot in &report.shot_events {
            let xv = shot.flick_angle_deg;
            let yv = match self.fitts_y_axis {
                FittsYAxis::LandingRatio => shot.landing_ratio,
                FittsYAxis::FlickPlusMicroMs => shot.primary_flick_ms + shot.micro_corr_ms,
            };
            let pt = to_screen(xv, yv);
            let is_selected = *ctx_state.selected_shot_id == Some(shot.shot_id);
            let color = if self.fitts_y_axis == FittsYAxis::LandingRatio {
                landing_type_color(&shot.landing_type)
            } else if shot.is_hit {
                palette::GREEN
            } else {
                palette::RED
            };

            let r = if is_selected { 5.8 } else { 3.5 };
            painter.circle_filled(pt, r, color.linear_multiply(0.9));
            if is_selected {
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
                render_shot_tooltip(ui, shot, lang);
            });
        }
    }
}
