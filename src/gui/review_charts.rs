//! 复盘页的客观测量图与结论条。缺少采样的区域保留空值。
use crate::gui::{
    i18n::{tr, UiLang},
    theme::palette,
    widgets::{render_tab_verdict_strip, show_card},
};
use crate::types::{AiCoachSessionReport, FovZoneHeatmapGrid};
use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Vec2};

fn proportion_bar(ui: &mut egui::Ui, parts: &[(f32, Color32)]) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 12.0), Sense::hover());
    ui.painter().rect_filled(rect, 3.0, palette::BG_CANVAS);
    let mut x = rect.left();
    for &(pct, color) in parts {
        let end = (x + rect.width() * pct.clamp(0.0, 100.0) / 100.0).min(rect.right());
        if end > x {
            ui.painter().rect_filled(
                Rect::from_min_max(egui::pos2(x, rect.top()), egui::pos2(end, rect.bottom())),
                0.0,
                color,
            );
        }
        x = end;
    }
}

pub(super) fn click_verdict(ui: &mut egui::Ui, r: &AiCoachSessionReport, lang: UiLang) {
    let f = &r.reaction_time_funnel_ms;
    let stages = [
        (
            tr(lang, "看见到起动", "Starting the move"),
            f.ttfm_visual_confirmation_avg,
        ),
        (
            tr(lang, "大幅拉枪", "Initial movement"),
            f.primary_flick_transit_avg,
        ),
        (
            tr(lang, "落点微调", "Fine correction"),
            f.micro_correction_avg,
        ),
        (
            tr(lang, "停稳到开火", "Trigger confirmation"),
            f.trigger_confirmation_delay_avg,
        ),
    ];
    let &(name, ms) = stages.iter().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
    let mut msg = if ms > 0.0 {
        format!(
            "{} · {name} {ms:.0} ms",
            tr(lang, "耗时最长", "Longest stage")
        )
    } else {
        tr(
            lang,
            "这局缺少可分段的拉枪。",
            "No timed flicks in this run.",
        )
        .to_owned()
    };
    let b = &r.flick_kinetics.miss_timing_breakdown;
    let mut advice = None;
    if b.total_misses_analyzed > 0 {
        let parts = [
            (b.early_click_pct, tr(lang, "提前按键", "early clicks")),
            (b.late_click_pct, tr(lang, "划过才按", "late clicks")),
            (
                b.trajectory_miss_pct,
                tr(lang, "轨迹偏离", "off-target paths"),
            ),
        ];
        let (pct, label) = parts
            .into_iter()
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .unwrap();
        msg.push_str(&format!(
            " · {} {label} {pct:.0}%",
            tr(lang, "空枪主因", "Most common miss")
        ));
        if b.total_misses_analyzed >= 5 {
            advice = Some(if pct == b.early_click_pct {
                tr(
                    lang,
                    "等准星进入靶面再开火。",
                    "Wait for the crosshair to enter the target.",
                )
            } else if pct == b.late_click_pct {
                tr(
                    lang,
                    "准星第一次进靶时就按键。",
                    "Click on the first entry.",
                )
            } else {
                tr(
                    lang,
                    "先看准靶心，再开始拉枪。",
                    "Find the center before starting the flick.",
                )
            });
        }
    }
    render_tab_verdict_strip(
        ui,
        palette::accent(),
        tr(lang, "开火时机", "Shot timing"),
        &msg,
        advice,
    );
}

pub(super) fn miss_bar(ui: &mut egui::Ui, r: &AiCoachSessionReport, lang: UiLang) {
    let b = &r.flick_kinetics.miss_timing_breakdown;
    if b.total_misses_analyzed == 0 {
        return;
    }
    ui.strong(format!(
        "{} · {}",
        tr(lang, "可分类空枪", "Classified misses"),
        b.total_misses_analyzed
    ));
    proportion_bar(
        ui,
        &[
            (b.early_click_pct, palette::AMBER),
            (b.late_click_pct, palette::VIOLET),
            (b.trajectory_miss_pct, palette::RED),
        ],
    );
    ui.horizontal_wrapped(|ui| {
        ui.colored_label(
            palette::AMBER,
            format!(
                "{} {:.0}% · {:.0} ms",
                tr(lang, "早按", "Early"),
                b.early_click_pct,
                b.avg_early_lead_ms
            ),
        );
        ui.colored_label(
            palette::VIOLET,
            format!(
                "{} {:.0}% · {:.0} ms",
                tr(lang, "晚按", "Late"),
                b.late_click_pct,
                b.avg_late_lag_ms
            ),
        );
        ui.colored_label(
            palette::RED,
            format!(
                "{} {:.0}%",
                tr(lang, "轨迹偏离", "Trajectory"),
                b.trajectory_miss_pct
            ),
        );
    });
}

pub(super) fn tracking_card(ui: &mut egui::Ui, r: &AiCoachSessionReport, lang: UiLang) {
    let t = &r.tracking_analysis;
    if t.observed_ms <= 0.0 {
        return;
    }
    let (msg, goal) = if t.anticipation_reversal_pct >= 25.0 {
        (
            tr(
                lang,
                "多次在目标掉头前后就跟着变向。",
                "Several turns occurred close to or before the target turn.",
            ),
            tr(
                lang,
                "看清折返再跟。",
                "Wait for the turn before following.",
            ),
        )
    } else if t.edge_tracking_pct > t.core_tracking_pct {
        (
            tr(
                lang,
                "准星在靶边的时间比靶心长。",
                "More time at the edge than at the center.",
            ),
            tr(lang, "把视线移到靶心。", "Keep your eyes on the center."),
        )
    } else if t.core_tracking_pct + t.edge_tracking_pct <= 0.0 {
        (
            tr(
                lang,
                "这局没有测到准星进入靶面。",
                "No on-target time was measured.",
            ),
            tr(
                lang,
                "先把准星移到靶心，再跟随目标。",
                "Acquire the target center before following it.",
            ),
        )
    } else {
        (
            tr(
                lang,
                "准星停在靶心的时间不少于靶边。",
                "Core time matched or exceeded edge time.",
            ),
            tr(
                lang,
                "移动时保持与靶子同速。",
                "Match your speed to the target.",
            ),
        )
    };
    render_tab_verdict_strip(
        ui,
        palette::accent(),
        tr(lang, "跟枪", "Tracking"),
        msg,
        Some(goal),
    );
    show_card(ui, |ui| {
        ui.strong(tr(lang, "跟枪位置与脱靶重捕", "Position and recovery"));
        proportion_bar(
            ui,
            &[
                (t.core_tracking_pct, palette::GREEN),
                (t.edge_tracking_pct, palette::AMBER),
            ],
        );
        ui.label(format!(
            "{} {:.1}%   {} {:.1}%",
            tr(lang, "靶心", "Core"),
            t.core_tracking_pct,
            tr(lang, "靶边", "Edge"),
            t.edge_tracking_pct
        ));
        if t.exit_count > 0 {
            ui.label(format!(
                "{} {:.0}%   {} {:.0}%",
                tr(lang, "超前滑出", "Leading exits"),
                t.leading_exit_pct,
                tr(lang, "掉队滑出", "Lagging exits"),
                t.lagging_exit_pct
            ));
        }
        if t.reacquisition_count > 0 {
            ui.label(format!(
                "{} {:.0} ms",
                tr(lang, "平均追回", "Mean recovery"),
                t.avg_reacquisition_ms
            ));
        }
        if t.reversal_count > 0 {
            ui.label(format!(
                "{} {:.0}%  (n={})",
                tr(lang, "提前折返", "Early reversals"),
                t.anticipation_reversal_pct,
                t.reversal_count
            ));
        }
    });
}

pub(super) fn fov_verdict(grid: Option<&FovZoneHeatmapGrid>, lang: UiLang) -> String {
    let Some(g) = grid.filter(|g| g.cells.len() == 15) else {
        return tr(
            lang,
            "这局没有目标起动角距样本。",
            "No target onset angles in this run.",
        )
        .into();
    };
    let outer = g
        .cells
        .iter()
        .enumerate()
        .filter(|(i, c)| !matches!(*i, 6..=8) && c.shots > 0);
    let Some((i, _)) = outer.max_by(|a, b| a.1.avg_ttfm_ms.total_cmp(&b.1.avg_ttfm_ms)) else {
        return tr(lang, "外围格尚无样本。", "No peripheral samples yet.").into();
    };
    if g.cells[7].shots == 0 {
        return tr(
            lang,
            "中央格尚无样本，暂时无法比较。",
            "No central samples for comparison yet.",
        )
        .into();
    }
    let rows = [
        tr(lang, "上", "upper"),
        tr(lang, "中", "middle"),
        tr(lang, "下", "lower"),
    ];
    let cols = [
        tr(lang, "左缘", "far left"),
        tr(lang, "偏左", "left"),
        tr(lang, "中央", "center"),
        tr(lang, "偏右", "right"),
        tr(lang, "右缘", "far right"),
    ];
    format!(
        "{} {:.0} ms · {} {:.0} ms (Δ {:+.0} ms) · {} {} / {}",
        tr(lang, "中央起动", "Center"),
        g.center_ttfm_ms,
        tr(lang, "外围起动", "Periphery"),
        g.peripheral_ttfm_ms,
        g.peripheral_ttfm_ms - g.center_ttfm_ms,
        tr(lang, "最慢", "Slowest"),
        rows[i / 5],
        cols[i % 5]
    )
}

pub(super) fn fov_grid(
    ui: &mut egui::Ui,
    grid: Option<&FovZoneHeatmapGrid>,
    metric: &mut usize,
    lang: UiLang,
) {
    let Some(g) = grid.filter(|g| g.cells.len() == 15) else {
        ui.label(tr(lang, "没有视野分区数据。", "No FOV data."));
        return;
    };
    ui.horizontal_wrapped(|ui| {
        for (i, label) in [
            tr(lang, "命中率 (%)", "Accuracy (%)"),
            tr(lang, "初动 (ms)", "TTFM (ms)"),
            tr(lang, "总耗时 (ms)", "TTFS (ms)"),
        ]
        .iter()
        .enumerate()
        {
            ui.selectable_value(metric, i, *label);
        }
    });
    if g.estimated {
        ui.small(tr(
            lang,
            "含旧档估算：按拉枪角度与八方向还原。",
            "Includes estimates from legacy flick angles and sectors.",
        ));
    }
    let value = |c: &crate::types::FovZoneCell| match *metric {
        0 => c.acc_pct,
        1 => c.avg_ttfm_ms,
        _ => c.avg_ttfs_ms,
    };
    let max = g
        .cells
        .iter()
        .filter(|c| c.shots > 0)
        .map(value)
        .fold(0.0, f32::max)
        .max(1.0);
    let w = ui.available_width();
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(w, (w * 0.50).clamp(126.0, 285.0)), Sense::hover());
    for (i, c) in g.cells.iter().enumerate() {
        let cell = Rect::from_min_size(
            rect.min
                + Vec2::new(
                    (i % 5) as f32 * w / 5.0,
                    (i / 5) as f32 * rect.height() / 3.0,
                ),
            Vec2::new(w / 5.0, rect.height() / 3.0),
        )
        .shrink(2.0);
        let v = value(c);
        let risk = if *metric == 0 {
            1.0 - v / 100.0
        } else {
            v / max
        };
        let color = Color32::from_rgb(
            (34.0 + 98.0 * risk) as u8,
            (93.0 - 48.0 * risk) as u8,
            (93.0 - 41.0 * risk) as u8,
        );
        ui.painter().rect_filled(
            cell,
            5.0,
            if c.shots == 0 {
                palette::BG_CANVAS
            } else {
                color
            },
        );
        let text = if c.shots == 0 {
            "—".into()
        } else {
            format!("{v:.0}\nn={}", c.shots)
        };
        ui.painter().text(
            cell.center(),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(13.0),
            palette::TEXT_PRIMARY,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 以两种语言和两种宽度走实际绘图入口，并验证文字与网格均在面板内。
    #[test]
    fn fov_grid_fits_the_review_panel() {
        let grid = crate::analytics::heatmap::build_fov_grid(
            (0..15).map(|i| {
                (
                    i,
                    crate::types::FovZoneCell {
                        shots: 5,
                        hits: (i % 6) as u32,
                        avg_ttfm_ms: 100.0 + 10.0 * i as f32,
                        avg_ttfs_ms: 300.0,
                        ..Default::default()
                    },
                )
            }),
            false,
        )
        .unwrap();
        for (lang, width) in [
            (UiLang::Zh, 320.0),
            (UiLang::En, 800.0),
            (UiLang::En, 320.0),
            (UiLang::Zh, 800.0),
        ] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let size = Vec2::new(width, 500.0);
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let viewport = ui.max_rect();
                        render_tab_verdict_strip(
                            ui,
                            palette::accent(),
                            tr(lang, "视野", "FOV"),
                            &fov_verdict(Some(&grid), lang),
                            None,
                        );
                        fov_grid(ui, Some(&grid), &mut 1, lang);
                        assert!(viewport.expand(1.0).contains_rect(ui.min_rect()));
                    });
                },
            );
            assert!(!out.shapes.is_empty());
        }
    }
}
