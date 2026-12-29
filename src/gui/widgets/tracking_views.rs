//! 跟枪与光束转火共享视图、稳定性和证据不足提示。

use super::{render_kpi_card, render_kpi_card_help, show_inset, show_tinted_notice, INSET_ROUNDING};
use crate::gui::data::{has_tracking_gain, is_continuous_beam_tracking};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::theme::{palette, type_scale, RichTextExt};
use crate::types::{AiCoachSessionReport, TrackingAnalysis};
use eframe::egui::{self, *};

// ============================================================================
// 跟靶同步动力学共用视图（Tab 3 / Tab 4 在连续光束跟靶会话下复用）
// ============================================================================

pub(crate) fn tracking_gain_text(t: &TrackingAnalysis) -> String {
    if has_tracking_gain(t) {
        format!("{:.3}x", t.velocity_gain_mean)
    } else {
        "—".to_string()
    }
}

pub(crate) fn tracking_reversal_text(t: &TrackingAnalysis) -> String {
    if t.reversal_reaction_latency_ms_avg > 0.0 {
        format!("{:.1} ms", t.reversal_reaction_latency_ms_avg)
    } else {
        "—".to_string()
    }
}

pub(crate) fn draw_tracking_analysis_section(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    lang: UiLang,
) {
    let tr_data = &report.tracking_analysis;
    if !tr_data.applicable {
        show_inset(ui, |ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "当前为点击/甩枪类场景，未触发持续 >300ms 的移动跟靶段",
                    "No sustained (>300ms) moving-target tracking segments detected.",
                ))
                .size(type_scale::BODY)
                .color(palette::TEXT_MUTED),
            );
        });
        return;
    }

    // 速度增益仪表条 (范围 0.5 ~ 1.5，中心 1.0 为完美同步)
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!(
                "{}: {}  {}",
                tr(lang, "速度增益 (Velocity Gain Mean)", "Velocity Gain Mean"),
                tracking_gain_text(tr_data),
                match tr_data.velocity_gain_p25_p75 {
                    Some([p25, p75]) => format!("[P25–P75: {:.3} ~ {:.3}]", p25, p75),
                    None => String::new(),
                }
            ))
            .size(12.5)
            .bold()
            .color(palette::accent()),
        );
        crate::gui::glossary::help_marker(
            ui,
            crate::gui::glossary::texts::TIME_ON_TARGET_AND_GAIN,
        );
    });
    ui.add_space(4.0);

    let bar_w = ui.available_width().max(260.0);
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 26.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(bar_rect, Rounding::same(INSET_ROUNDING), palette::BG_CANVAS);

    let map_gain = |g: f32| -> f32 {
        let t = ((g - 0.5) / 1.0).clamp(0.0, 1.0);
        bar_rect.min.x + t * bar_rect.width()
    };

    // P25-P75 四分位区间带
    if let Some([p25, p75]) = tr_data.velocity_gain_p25_p75 {
        let x0 = map_gain(p25);
        let x1 = map_gain(p75);
        let iqr_rect = Rect::from_min_max(
            Pos2::new(x0.min(x1), bar_rect.min.y + 4.0),
            Pos2::new(x0.max(x1), bar_rect.max.y - 4.0),
        );
        painter.rect_filled(
            iqr_rect,
            Rounding::same(4.0),
            palette::secondary_soft(72),
        );
    }

    // 1.0 理想参考线
    let x_ideal = map_gain(1.0);
    painter.line_segment(
        [
            Pos2::new(x_ideal, bar_rect.min.y),
            Pos2::new(x_ideal, bar_rect.max.y),
        ],
        Stroke::new(1.5, palette::GREEN),
    );

    // Mean 指针
    if has_tracking_gain(tr_data) {
        let x_mean = map_gain(tr_data.velocity_gain_mean);
        painter.circle_filled(Pos2::new(x_mean, bar_rect.center().y), 5.0, palette::GOLD);
        painter.circle_stroke(
            Pos2::new(x_mean, bar_rect.center().y),
            5.0,
            Stroke::new(1.5, palette::BG_CANVAS),
        );
    }
    painter.text(
        Pos2::new(bar_rect.min.x + 8.0, bar_rect.center().y),
        Align2::LEFT_CENTER,
        tr(lang, "0.5 (滞后)", "0.5 (Lag)"),
        FontId::proportional(type_scale::FOOTNOTE),
        palette::TEXT_MUTED,
    );
    painter.text(
        Pos2::new(bar_rect.max.x - 8.0, bar_rect.center().y),
        Align2::RIGHT_CENTER,
        tr(lang, "1.5 (超前)", "1.5 (Lead)"),
        FontId::proportional(type_scale::FOOTNOTE),
        palette::TEXT_MUTED,
    );

    ui.add_space(8.0);
    ui.columns(3, |cols| {
        render_kpi_card(
            &mut cols[0],
            tr(lang, "折返反应延迟", "Reversal Latency"),
            &tracking_reversal_text(tr_data),
            tr(
                lang,
                "目标变向后的平均反应时间",
                "Avg delay after target direction change",
            ),
            palette::AMBER,
        );
        render_kpi_card(
            &mut cols[1],
            tr(lang, "稳态跟靶 RMSE", "Steady-State RMSE"),
            &format!("{:.3}°", tr_data.steady_state_rmse_deg),
            tr(
                lang,
                "匀速段均方根误差角",
                "Angular RMS error during steady tracking",
            ),
            palette::accent(),
        );
        render_kpi_card_help(
            &mut cols[2],
            tr(lang, "靶上保持率 (Time on Target)", "Time on Target"),
            &format!("{:.1}%", tr_data.time_on_target_pct),
            tr(
                lang,
                "准星停留在靶面内的时间占比",
                "Share of frames inside target radius",
            ),
            palette::GREEN,
            crate::gui::glossary::texts::TIME_ON_TARGET_AND_GAIN,
        );
    });
}

/// 光束逐 tick 会话的视图口径切换横幅（Tab 3 / Tab 4 共用）。
pub(crate) fn render_tracking_view_switch(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    show_click_view: &mut bool,
    lang: UiLang,
) {
    let tr_data = &report.tracking_analysis;
    let tracking_ok = is_continuous_beam_tracking(report);
    let (title, desc, accent) = if *show_click_view {
        (
            tr(
                lang,
                "已强制显示点击口径（诊断用）",
                "Forced Click View (Diagnostics)",
            ),
            if lang == UiLang::Zh {
                format!(
                    "本局为光束武器逐 tick 会话（{} 条事件），下方反应漏斗 / 拉枪动力学 / 点击牵拉均由光束 tick 伪造，不具备物理意义；请优先查看平滑度与震颤指标。",
                    report.shot_events.len()
                )
            } else {
                format!(
                    "Beam per-tick session ({} events): reaction funnel / flick kinetics / click pull are artifacts of weapon ticks. Refer to smoothness & tremor instead.",
                    report.shot_events.len()
                )
            },
            palette::AMBER,
        )
    } else if tracking_ok {
        (
            tr(
                lang,
                "连续光束跟靶会话 — 已自动切换为跟靶同步动力学视图",
                "Continuous Beam Tracking — Switched to Tracking Kinetics View",
            ),
            if lang == UiLang::Zh {
                format!(
                    "光束武器逐 tick 记火（{} 条事件）会把每次 tick 误算成一次甩枪。本视图改展示速度增益 Gain {}、折返延迟 {}、稳态 RMSE {:.3}°、在靶率 {:.1}%。",
                    report.shot_events.len(),
                    tracking_gain_text(tr_data),
                    tracking_reversal_text(tr_data),
                    tr_data.steady_state_rmse_deg,
                    tr_data.time_on_target_pct
                )
            } else {
                format!(
                    "Beam per-tick logging ({} events) cannot be segmented as flicks. Showing Gain {}, Reversal {}, RMSE {:.3}°, On-Target {:.1}%.",
                    report.shot_events.len(),
                    tracking_gain_text(tr_data),
                    tracking_reversal_text(tr_data),
                    tr_data.steady_state_rmse_deg,
                    tr_data.time_on_target_pct
                )
            },
            palette::accent(),
        )
    } else {
        (
            tr(
                lang,
                "光束逐 tick 转火 / 点射会话 — 已隐藏逐 tick 伪造的点击口径",
                "Beam Per-Tick Switching Session — Click Metrics Hidden",
            ),
            if lang == UiLang::Zh {
                format!(
                    "光束武器逐 tick 记火（{} 条事件，四段耗时中位远低于人类点击下限），但本局未产生持续 >300ms 的跟靶段，跟靶同步动力学不可用。本视图保留真实的平滑度、震颤与局内疲劳指标。",
                    report.shot_events.len()
                )
            } else {
                format!(
                    "Beam per-tick logging ({} events) with no >300ms sustained tracking segments. Showing smoothness, tremor and fatigue metrics.",
                    report.shot_events.len()
                )
            },
            palette::accent(),
        )
    };

    show_tinted_notice(ui, accent, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("● {}", title))
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(accent),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if *show_click_view {
                    tr(lang, "恢复光束口径视图", "Restore Beam View")
                } else {
                    tr(lang, "改为显示点击口径（仅诊断）", "Show Click View (Diag)")
                };
                ui.checkbox(show_click_view, label);
            });
        });
        ui.add_space(3.0);
        ui.label(
            RichText::new(desc)
                .size(type_scale::CAPTION)
                .color(palette::TEXT_PRIMARY),
        );
    });
}

/// 光束转火 / 点射场景下替代反应漏斗的说明卡（无跟靶段可展示时的占位）。
pub(crate) fn draw_beam_switching_notice(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    lang: UiLang,
) {
    let f = &report.reaction_time_funnel_ms;
    show_inset(ui, |ui| {
        ui.label(
            RichText::new(tr(
                lang,
                "本局无「一次开火 = 一次点击」口径可展示",
                "Click-based metrics are not applicable to this beam session",
            ))
            .size(type_scale::BODY)
            .bold()
            .color(palette::TEXT_PRIMARY),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(if lang == UiLang::Zh {
                format!(
                    "解算层把 {} 条光束 tick 事件切分成逐条「甩枪」，四段反应漏斗合计仅 {:.1} ms（人类反应下限约 150–250 ms），拉枪幅度中位亦仅数度，因此反应漏斗、拉枪动力学与 Fitts 散点均已隐藏。",
                    report.shot_events.len(),
                    f.total_ttfs_avg
                )
            } else {
                format!(
                    "{} beam tick events yield artificial {:.1} ms reaction funnel (< human floor 150–250 ms), so flick/Fitts charts are hidden.",
                    report.shot_events.len(),
                    f.total_ttfs_avg
                )
            })
            .size(type_scale::CAPTION)
            .color(palette::TEXT_SECONDARY),
        );
        ui.add_space(3.0);
        ui.label(
            RichText::new(tr(
                lang,
                "可查看下方平滑度与高频震颤（源自 RawInput 真实轨迹），或切回点击口径查看原始解算值。",
                "Review smoothness and high-frequency tremor below (derived from true RawInput).",
            ))
            .size(type_scale::CAPTION)
            .color(palette::TEXT_MUTED),
        );
    });
}

/// 平滑度与高频震颤三指标卡：跟靶会话下替代「点击前 12ms 牵拉罗盘」。
pub(crate) fn draw_smoothness_summary(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    lang: UiLang,
) {
    let sm = &report.smoothness_and_mechanics;
    let tremor_alert = sm.high_freq_tremor_8_25hz_power_ratio > 0.18;
    ui.columns(3, |cols| {
        render_kpi_card(
            &mut cols[0],
            tr(lang, "对数无量纲急动度 (LDLJ)", "Smoothness (LDLJ)"),
            &format!("{:.3}", sm.log_dimensionless_jerk_avg),
            tr(
                lang,
                "数值越接近 0 表示轨迹越平滑流畅",
                "Closer to 0 indicates smoother motion",
            ),
            palette::accent(),
        );
        render_kpi_card(
            &mut cols[1],
            tr(lang, "稳态速度变异系数 (Velocity CV)", "Velocity CV"),
            &format!("{:.3}", sm.velocity_cv_steady),
            tr(
                lang,
                "越低表示匀速段速度控制越稳定",
                "Lower means steadier velocity control",
            ),
            palette::TEAL,
        );
        render_kpi_card(
            &mut cols[2],
            tr(lang, "8-25Hz 高频生理震颤功率比", "8-25Hz Tremor Ratio"),
            &format!("{:.3}", sm.high_freq_tremor_8_25hz_power_ratio),
            if tremor_alert {
                tr(
                    lang,
                    "⚠ 超过 0.18 预警阈值！建议检查握鼠张力或垫面摩擦",
                    "⚠ Above 0.18 threshold! Check grip tension",
                )
            } else {
                tr(lang, "处于正常范围 (≤ 0.18)", "Normal range (≤ 0.18)")
            },
            if tremor_alert {
                palette::RED
            } else {
                palette::GREEN
            },
        );
    });
}

/// 解算层未产出逐发点击事件时的说明卡（Tab 3 / Tab 4 共用）。
pub(crate) fn draw_no_shot_events_notice(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    lang: UiLang,
) {
    let ic = &report.session_meta.integrity_check;
    if ic.mixed_weapon_mechanism {
        ui.label(crate::gui::data::mixed_mechanism_label(lang));
        return;
    }
    show_inset(ui, |ui| {
        ui.label(
            RichText::new(tr(
                lang,
                "本局未产出逐发点击事件，点击口径指标不可用",
                "No per-shot click events — click metrics unavailable",
            ))
            .size(type_scale::BODY)
            .bold()
            .color(palette::TEXT_PRIMARY),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(if lang == UiLang::Zh {
                format!(
                    "官方记录 {} 发 / 遥测 {} 发，但解算层输出的 shot_events 为 0 条。常见成因：① 光束武器按 tick 记火，伪甩枪事件已被解算层整体抑制；② 本局武器 / Bot 句柄未挂载或对局过短，未采到开火序列。",
                    ic.official_shots_fired, ic.telemetry_shots_fired
                )
            } else {
                format!(
                    "Official {} / Telemetry {} shots, with 0 per-shot events (suppressed beam-tick session or brief unmounted run).",
                    ic.official_shots_fired, ic.telemetry_shots_fired
                )
            })
            .size(type_scale::CAPTION)
            .color(palette::TEXT_SECONDARY),
        );
        ui.add_space(3.0);
        ui.label(
            RichText::new(tr(
                lang,
                "反应漏斗、拉枪动力学、Fitts 散点与点击前牵拉罗盘均依赖逐发事件，故本视图不渲染这些图表；下方平滑度、震颤与局内分段疲劳仍由 RawInput 真实轨迹解算，可正常参考。",
                "Reaction funnel, flick kinetics, Fitts scatter and click-pull compass are omitted; smoothness, tremor and fatigue below remain valid.",
            ))
            .size(type_scale::CAPTION)
            .color(palette::TEXT_MUTED),
        );
    });
}
