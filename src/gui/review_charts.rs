//! 复盘页的客观测量图与结论条。缺少采样的区域保留空值。
use crate::gui::{
    app::TabSharedContext,
    data::{has_tracking_gain, is_beam_tick_session, is_continuous_beam_tracking},
    i18n::{tr, UiLang},
    tabs::ActiveTabId,
    theme::{palette, RichTextExt},
    widgets::{render_mini_pill, render_tab_verdict_strip, show_card, show_inset, show_tinted_notice},
};
use crate::types::{AiCoachSessionReport, FovZoneHeatmapGrid};
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Vec2};

fn proportion_bar(ui: &mut egui::Ui, parts: &[(f32, Color32)]) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 16.0), Sense::hover());
    ui.painter().rect_filled(rect, 4.0, palette::BG_CANVAS);
    let mut x = rect.left();
    for &(pct, color) in parts {
        let end = (x + rect.width() * pct.clamp(0.0, 100.0) / 100.0).min(rect.right());
        if end > x {
            ui.painter().rect_filled(
                Rect::from_min_max(egui::pos2(x, rect.top()), egui::pos2(end, rect.bottom())),
                2.0,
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
        let mut parts = [
            (
                b.early_click_pct,
                tr(lang, "提前按键", "early clicks"),
                tr(
                    lang,
                    "等准星进入靶面再开火。",
                    "Wait for the crosshair to enter the target.",
                ),
            ),
            (
                b.late_click_pct,
                tr(lang, "划过才按", "late clicks"),
                tr(
                    lang,
                    "试着在准星仍留在目标内时开枪。",
                    "Try clicking while the crosshair is still inside the target.",
                ),
            ),
            (
                b.trajectory_miss_pct,
                tr(lang, "轨迹偏离", "off-target paths"),
                tr(
                    lang,
                    "先看准靶心，再开始拉枪。",
                    "Find the center before starting the flick.",
                ),
            ),
        ];
        parts.sort_by(|a, b| b.0.total_cmp(&a.0));
        let (top_pct, top_label, top_advice) = parts[0];
        let second_pct = parts[1].0;
        let has_dominant = top_pct >= 42.0 && (top_pct - second_pct) >= 12.0;
        if has_dominant {
            msg.push_str(&format!(
                " · {} {top_label} {top_pct:.0}% (n={})",
                tr(lang, "空枪主因", "Most common miss"),
                b.total_misses_analyzed
            ));
        } else {
            msg.push_str(&format!(
                " · {} ({} {:.0}% / {} {:.0}% / {} {:.0}%, n={})",
                tr(lang, "空枪原因较分散", "Mixed miss causes"),
                tr(lang, "早按", "Early"),
                b.early_click_pct,
                tr(lang, "晚按", "Late"),
                b.late_click_pct,
                tr(lang, "偏离", "Path"),
                b.trajectory_miss_pct,
                b.total_misses_analyzed
            ));
        }
        if b.total_misses_analyzed >= 5 {
            advice = Some(if has_dominant {
                top_advice
            } else {
                tr(
                    lang,
                    "空枪原因分散（早按/晚按/轨迹并存），下局先放慢半拍、确认准星稳落靶面再按左键。",
                    "Miss causes are mixed; ease the tempo slightly and confirm on-target settling before clicking.",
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

fn landing_pills(ui: &mut egui::Ui, r: &AiCoachSessionReport, lang: UiLang) {
    let ilc = &r.flick_kinetics.initial_landing_classification_pct;
    let parts = [
        (tr(lang, "一步到位", "On-Target"), ilc.on_target_initial, palette::GREEN),
        (tr(lang, "过冲", "Overshoot"), ilc.overshoot, palette::RED),
        (tr(lang, "不足", "Undershoot"), ilc.undershoot, palette::AMBER),
    ];
    if r.flick_kinetics.total_flicks_analyzed == 0 || !parts.iter().any(|p| p.1 > 0.) {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(tr(lang, "初落点", "Initial landing")).size(11.5).color(palette::TEXT_SECONDARY));
        for (name, pct, color) in parts {
            render_mini_pill(ui, &format!("{name} {pct:.1}%"), color);
        }
    });
}

/// 单局角标与旧档时机提示共用计数来源，缺少证据时保留空值。
pub(super) fn recorded_misses(report: &AiCoachSessionReport) -> Option<u64> {
    let ic = &report.session_meta.integrity_check;
    if ic.mixed_weapon_mechanism { return None; }
    let counts = if ic.official_shots_fired > 0 {
        Some((ic.official_shots_fired, ic.official_shots_hit))
    } else if ic.telemetry_shots_fired > 0 {
        Some((ic.telemetry_shots_fired, ic.telemetry_shots_hit))
    } else {
        None
    };
    counts.and_then(|(shots, hits)| shots.checked_sub(hits))
        .map(u64::from)
        .or_else(|| (!report.shot_events.is_empty()).then(|| {
            report.shot_events.iter().filter(|s| !s.is_hit).count() as u64
        }))
}

pub(super) fn miss_bar(ui: &mut egui::Ui, r: &AiCoachSessionReport, lang: UiLang) {
    let b = &r.flick_kinetics.miss_timing_breakdown;
    if b.total_misses_analyzed == 0 {
        if !is_beam_tick_session(r) {
            let actual_misses = recorded_misses(r);
            if actual_misses == Some(0) {
                ui.horizontal_wrapped(|ui| {
                    render_mini_pill(
                        ui,
                        tr(
                            lang,
                            "本局无空枪",
                            "No misses recorded",
                        ),
                        palette::GREEN,
                    );
                });
            } else if let Some(actual_misses) = actual_misses {
                ui.horizontal_wrapped(|ui| {
                    render_mini_pill(
                        ui,
                        tr(
                            lang,
                            "缺少时机分类",
                            "Timing unavailable",
                        ),
                        palette::TEXT_MUTED,
                    );
                    ui.label(
                        RichText::new(match lang {
                            UiLang::Zh => format!(
                                "本局共 {actual_misses} 发脱靶，没有可用的逐帧入靶时机分类。"
                            ),
                            UiLang::En => format!(
                                "Timing data is unavailable for the {actual_misses} misses in this run."
                            ),
                        })
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                    );
                });
            }
            landing_pills(ui, r, lang);
        }
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(tr(
                lang,
                "空枪开火时机三分类",
                "Miss timing breakdown",
            ))
            .size(13.5)
            .bold()
            .color(palette::TEXT_PRIMARY),
        );
        render_mini_pill(
            ui,
            &format!(
                "{}: {}",
                tr(lang, "已分析空枪", "Classified Misses"),
                b.total_misses_analyzed
            ),
            palette::AMBER,
        );
    });
    for (label, pct, offset, color) in [
        (tr(lang, "早按抢射", "Early click"), b.early_click_pct, Some(b.avg_early_lead_ms), palette::AMBER),
        (tr(lang, "晚按滑过", "Late click"), b.late_click_pct, Some(b.avg_late_lag_ms), palette::VIOLET),
        (tr(lang, "轨迹偏离", "Off target"), b.trajectory_miss_pct, None, palette::RED),
    ] {
        let compact = ui.available_width() < 274.;
        let h = if compact { 26. } else { 18. };
        let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), h), Sense::hover());
        let painter = ui.painter();
        let text = match offset.filter(|_| pct > 0.) {
            Some(ms) => format!("{ms:.0} ms  ·  {pct:.1}%"),
            None => format!("{pct:.1}%"),
        };
        let font = FontId::proportional(11.);
        let y = row.top() + 9.;
        painter.text(Pos2::new(row.left(), y), Align2::LEFT_CENTER, label, font.clone(), palette::TEXT_SECONDARY);
        painter.text(Pos2::new(row.right(), y), Align2::RIGHT_CENTER, text, font, palette::TEXT_PRIMARY);
        let track = if compact {
            Rect::from_min_size(row.left_bottom() - Vec2::new(0., 6.), Vec2::new(row.width(), 5.))
        } else {
            Rect::from_min_max(row.left_center() + Vec2::new(68., -2.5),
                               row.right_center() + Vec2::new(-106., 2.5))
        };
        if track.width() > 0. {
            painter.rect_filled(track, 2.5, palette::BG_CANVAS);
            if pct > 0. {
                let size = Vec2::new(track.width() * (pct / 100.).min(1.), track.height());
                painter.rect_filled(Rect::from_min_size(track.min, size), 2.5, color);
            }
        }
    }
}

pub(super) fn tracking_card(ui: &mut egui::Ui, r: &AiCoachSessionReport, lang: UiLang) {
    let t = &r.tracking_analysis;
    if !t.applicable && t.observed_ms <= 0.0 && t.time_on_target_pct <= 0.0 {
        return;
    }
    if t.observed_ms <= 0.0 || t.core_tracking_pct + t.edge_tracking_pct <= 0.0 {
        let on_pct = t.time_on_target_pct.clamp(0.0, 100.0);
        let off_pct = (100.0 - on_pct).max(0.0);
        show_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(tr(
                    lang,
                    "跟枪在靶与同步表现（旧版存档）",
                    "Tracking On-Target & Sync (Legacy Save)",
                ));
                render_mini_pill(
                    ui,
                    tr(lang, "旧版存档", "Legacy Save"),
                    palette::TEXT_MUTED,
                );
            });
            proportion_bar(
                ui,
                &[
                    (on_pct, palette::GREEN),
                    (off_pct, palette::tint(palette::AMBER, 89)),
                ],
            );
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    palette::GREEN,
                    format!("{} {:.1}%", tr(lang, "在靶率", "On-Target"), on_pct),
                );
                if has_tracking_gain(t) {
                    ui.label(format!(
                        "{} {:.2}",
                        tr(lang, "速度增益", "Vel Gain"),
                        t.velocity_gain_mean
                    ));
                }
                if t.reversal_reaction_latency_ms_avg > 0.0 {
                    ui.label(format!(
                        "{} {:.0} ms",
                        tr(lang, "变向平均延迟", "Reversal Lag"),
                        t.reversal_reaction_latency_ms_avg
                    ));
                }
                if t.steady_state_rmse_deg > 0.0 {
                    ui.label(format!("RMSE {:.2}°", t.steady_state_rmse_deg));
                }
            });
            ui.small(tr(
                lang,
                "旧版存档未记录靶心/靶边与逐次重捕明细，v1.3.4 新对局将自动采集。",
                "Legacy save lacks core/edge and per-exit recovery telemetry; new v1.3.4 runs capture them.",
            ));
        });
        return;
    }
    let total_on = t.core_tracking_pct + t.edge_tracking_pct;
    let steady_rate = if t.steady_tracking_sec >= 6.0 {
        t.unprompted_reversal_count as f32 * 60.0 / t.steady_tracking_sec
    } else {
        0.0
    };
    let (msg, goal) = if t.steady_tracking_sec >= 6.0
        && t.unprompted_reversal_count >= 3
        && steady_rate >= 5.0
    {
        (
            tr(
                lang,
                "目标还没掉头时，准星多次提前往回拉并拉大误差。",
                "Crosshair repeatedly reversed before the target turned.",
            ),
            tr(
                lang,
                "目标还在往前走就继续顺着跟，看到它真的掉头再跟着转。",
                "Keep following the current direction until you clearly see the turn.",
            ),
        )
    } else if t.reversal_count >= 5 && t.anticipation_reversal_pct >= 25.0 {
        (
            tr(
                lang,
                "多次在目标掉头前后极短时间内转向。",
                "Several turns occurred right around or before target reversals.",
            ),
            tr(
                lang,
                "目标还在往前走时继续顺着跟，看到真掉头再转。",
                "Keep following the current direction until you see the actual turn.",
            ),
        )
    } else if total_on <= 0.0 {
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
    } else if total_on < 45.0 {
        (
            tr(
                lang,
                "本局总在靶率偏低（低于 45%），脱靶时间占多数。",
                "Total on-target time is low (< 45%); focus on staying with the target first.",
            ),
            tr(
                lang,
                "先稳住速度匹配与大方向跟随，再细化靶心锁定。",
                "Match target speed and overall direction before refining center hold.",
            ),
        )
    } else if t.edge_tracking_pct > t.core_tracking_pct {
        (
            tr(
                lang,
                "本局在靶时间中，准星停在目标边缘的比例高于靶心。",
                "On-target time spent near the target edge exceeded the center.",
            ),
            tr(
                lang,
                "贴后沿跟枪在反应跟枪中属常见技巧；若同时脱靶较多，再尝试往靶心靠拢。",
                "Tracking the trailing edge can be intentional in reactive scenarios; shift closer to center if you are slipping off often.",
            ),
        )
    } else {
        (
            tr(
                lang,
                "在靶率扎实且准星停在靶心的时间不少于靶边。",
                "Solid on-target hold with core time matching or exceeding edge time.",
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
        if t.exits_by_position && t.exit_count > 0 {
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
                tr(lang, "掉头前后转向", "Turns near reversal"),
                t.anticipation_reversal_pct,
                t.reversal_count
            ));
        }
        if t.steady_tracking_sec >= 1.0 && t.unprompted_reversal_count > 0 {
            let stamps = if t.unprompted_reversal_timestamps_ms.is_empty() {
                String::new()
            } else {
                let items: Vec<String> = t
                    .unprompted_reversal_timestamps_ms
                    .iter()
                    .take(3)
                    .map(|&ms| {
                        let tenths = (ms.max(0.0) / 100.0).round() as u64;
                        format!("{:02}:{:02}.{}", tenths / 600, (tenths % 600) / 10, tenths % 10)
                    })
                    .collect();
                format!("  ({})", items.join(" / "))
            };
            ui.label(match lang {
                UiLang::Zh => format!(
                    "稳态额外反向 {} 次（稳态 {:.0}s）{stamps}",
                    t.unprompted_reversal_count, t.steady_tracking_sec
                ),
                UiLang::En => format!(
                    "Steady unprompted reversals {} ({:.0}s steady){stamps}",
                    t.unprompted_reversal_count, t.steady_tracking_sec
                ),
            });
        }
        if t.directional_reacquisition_count > 0 && t.recovery_overshoot_count > 0 {
            ui.label(match lang {
                UiLang::Zh => format!("追回二次滑出 {} 次", t.recovery_overshoot_count),
                UiLang::En => format!("Recovery opposite exits {}", t.recovery_overshoot_count),
            });
        }
    });
}

pub(super) fn sampled_fov_grid(grid: Option<&FovZoneHeatmapGrid>) -> Option<&FovZoneHeatmapGrid> {
    grid.filter(|g| g.cells.len() == 15 && g.cells.iter().any(|cell| cell.shots > 0))
}

pub(super) fn fov_verdict(grid: Option<&FovZoneHeatmapGrid>, lang: UiLang) -> String {
    let Some(g) = sampled_fov_grid(grid) else {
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
    let source = if g.estimated { tr(lang, "含估算 · ", "Estimated · ") } else { "" };
    format!(
        "{source}{} {:.0} ms · {} {:.0} ms (Δ {:+.0} ms) · {} {} / {}",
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
    let Some(g) = sampled_fov_grid(grid) else {
        ui.label(tr(lang, "没有视野分区数据。", "No FOV data."));
        return;
    };
    let render_controls = |ui: &mut egui::Ui| {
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
        crate::gui::glossary::help_badge_tooltip(
            ui,
            tr(
                lang,
                "这张图把屏幕视野切成 5 列 × 3 行共 15 格，看你目标出现在哪个位置时表现最好 / 最差。\n\n【怎么分格】横向按目标相对准星的水平角度：左外缘 <-18°、偏左 -18°~-6°、中央 ±6°、偏右 +6°~+18°、右外缘 >+18°；纵向分上 / 中 / 下三排。每格显示该区均值和样本发数 n。\n\n【三个指标】命中率 = 该区开火命中的比例；初动 = 看见目标到开始甩枪的反应耗时；总耗时 = 目标出现到开火的总耗时。\n\n【颜色含义】绿色 = 表现较好（命中率 >62%，或耗时低于本局最慢格的 38%）；琥珀黄 = 一般，需留意（命中率 32%~62%，或耗时占最慢格 38%~68%）；红色 = 明显薄弱区（命中率 ≤32%，或耗时达最慢格 68% 以上，底色越深越弱）；青蓝边框 = 正中央视野格；灰色「—」= 本局该区没有有效样本。",
                "The screen is split into 5 columns × 3 rows (15 zones) to show where targets are easiest / hardest for you.\n\nZones: columns by horizontal angle from crosshair (Far Left <-18°, Left -18~-6°, Center ±6°, Right +6~+18°, Far Right >+18°); rows are top / middle / bottom. Each cell shows the zone average and shot count n.\n\nMetrics: Accuracy = hit share in that zone; TTFM = time from seeing the target to starting the flick; TTFS = total time from target spawn to firing.\n\nColors: green = good (accuracy >62%, or time below 38% of the slowest zone); amber = fair (accuracy 32-62%, or 38-68% of slowest); red = weak (accuracy <=32%, or >=68% of slowest; deeper = weaker); cyan border = center zone; grey '—' = no samples.",
            ),
        );
    };
    if ui.available_width() < 320.0 {
        ui.vertical(render_controls);
    } else {
        ui.horizontal_wrapped(render_controls);
    }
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
        ui.allocate_exact_size(Vec2::new(w, (w * 0.52).clamp(138.0, 285.0)), Sense::hover());
    let header_h = 18.0;
    let col_headers = if w < 420.0 {
        [
            "<-18°",
            "-18~-6",
            tr(lang, "中央±6°", "Center"),
            "+6~+18",
            ">+18°",
        ]
    } else {
        [
            tr(lang, "左外缘 <-18°", "Far Left <-18°"),
            tr(lang, "偏左 -18~-6°", "Left -18~-6°"),
            tr(lang, "中央视野 ±6°", "Center ±6°"),
            tr(lang, "偏右 +6~+18°", "Right +6~+18°"),
            tr(lang, "右外缘 >+18°", "Far Right >+18°"),
        ]
    };
    for (col_idx, h_txt) in col_headers.iter().enumerate() {
        let h_rect = Rect::from_min_size(
            rect.min + Vec2::new(col_idx as f32 * w / 5.0, 0.0),
            Vec2::new(w / 5.0, header_h),
        );
        ui.painter().text(
            h_rect.center(),
            Align2::CENTER_CENTER,
            *h_txt,
            FontId::proportional(if w < 420.0 { 9.5 } else { 10.5 }),
            if col_idx == 2 {
                palette::accent()
            } else {
                palette::TEXT_SECONDARY
            },
        );
    }
    let body_top = rect.top() + header_h;
    let body_h = (rect.height() - header_h).max(90.0);
    let unit_suffix = if *metric == 0 { "%" } else { " ms" };
    for (i, c) in g.cells.iter().enumerate() {
        let cell = Rect::from_min_size(
            Pos2::new(
                rect.left() + (i % 5) as f32 * w / 5.0,
                body_top + (i / 5) as f32 * body_h / 3.0,
            ),
            Vec2::new(w / 5.0, body_h / 3.0),
        )
        .shrink(2.5);
        let v = value(c);
        let risk = if *metric == 0 {
            (1.0 - v / 100.0).clamp(0.0, 1.0)
        } else {
            (v / max).clamp(0.0, 1.0)
        };
        let base_hue = if risk < 0.38 {
            palette::GREEN
        } else if risk < 0.68 {
            palette::AMBER
        } else {
            palette::RED
        };
        let fill_color = if c.shots == 0 {
            palette::BG_CANVAS
        } else {
            palette::tint(base_hue, (52.0 + risk * 70.0) as u8)
        };
        ui.painter().rect_filled(cell, 6.0, fill_color);
        if i == 7 {
            ui.painter()
                .rect_stroke(cell, 6.0, egui::Stroke::new(1.6_f32, palette::accent()));
        } else if c.shots > 0 {
            ui.painter().rect_stroke(
                cell,
                6.0,
                egui::Stroke::new(1.0_f32, palette::tint(base_hue, 125)),
            );
        }
        let text = if c.shots == 0 {
            "—".into()
        } else {
            format!("{v:.0}{unit_suffix}\nn={}", c.shots)
        };
        ui.painter().text(
            cell.center(),
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(if w < 420.0 { 11.5 } else { 13.0 }),
            palette::TEXT_PRIMARY,
        );
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        let (good, fair, weak) = if *metric == 0 {
            (
                tr(lang, "较稳 (>62%)", "Good (>62%)"),
                tr(lang, "一般 (32–62%)", "Fair (32–62%)"),
                tr(lang, "偏弱 (≤32%)", "Weak (≤32%)"),
            )
        } else {
            (
                tr(lang, "较快 (<38% 峰值)", "Fast (<38% peak)"),
                tr(lang, "中等 (38–68%)", "Mid (38–68%)"),
                tr(lang, "偏慢 (≥68% 峰值)", "Slow (≥68% peak)"),
            )
        };
        for (col, txt) in [
            (palette::GREEN, good),
            (palette::AMBER, fair),
            (palette::RED, weak),
            (palette::accent(), tr(lang, "强调框为中央视野", "Outline: Center")),
            (palette::TEXT_MUTED, tr(lang, "— 无样本", "— No data")),
        ] {
            ui.label(RichText::new(format!("● {txt}")).size(10.5).color(col));
        }
    });
}

pub(crate) fn describe_incomplete_frame_reason(
    report: &AiCoachSessionReport,
    lang: UiLang,
) -> String {
    let ic = &report.session_meta.integrity_check;
    if (ic.perf_file_matched || ic.official_shots_fired > 0)
        && (ic.telemetry_shots_fired != ic.official_shots_fired
            || ic.telemetry_shots_hit != ic.official_shots_hit)
    {
        if ic.telemetry_shots_fired == 0 {
            return if lang == UiLang::Zh {
                format!(
                    "原因：未采集到游戏内有效开火帧（请确认游戏已挂载、未中途启动且未被安全软件拦截），官方开火 {} / 命中 {}。",
                    ic.official_shots_fired, ic.official_shots_hit
                )
            } else {
                format!(
                    "Reason: No valid in-game shot frames captured (ensure game was attached from start and not blocked), official {}/{} (fired/hit).",
                    ic.official_shots_fired, ic.official_shots_hit
                )
            };
        }
        return if lang == UiLang::Zh {
            format!(
                "原因：遥测计数与官方不一致（遥测 {}/{} vs 官方 {}/{}，可能中途开启、开局漏帧或快速重开错位）。",
                ic.telemetry_shots_fired,
                ic.telemetry_shots_hit,
                ic.official_shots_fired,
                ic.official_shots_hit
            )
        } else {
            format!(
                "Reason: Telemetry shot/hit counts mismatch official stats ({}/{} vs {}/{}, likely mid-round attach or restart misalignment).",
                ic.telemetry_shots_fired,
                ic.telemetry_shots_hit,
                ic.official_shots_fired,
                ic.official_shots_hit
            )
        };
    }
    let excessive_opening = ic.opening_baseline_compensated_fired > 0
        && ic.opening_baseline_compensated_fired > (ic.official_shots_fired / 7).max(350);
    if excessive_opening && ic.incomplete_frame_data {
        return if lang == UiLang::Zh {
            format!(
                "原因：开局盲窗补偿过大（+{} 发），疑似对局中途才接入采集。",
                ic.opening_baseline_compensated_fired
            )
        } else {
            format!(
                "Reason: Opening blind-window compensation too large (+{} shots), likely attached mid-round.",
                ic.opening_baseline_compensated_fired
            )
        };
    }
    tr(
        lang,
        "原因：帧流存在未对齐暂停、采样断档（>2.5s）或有效时长与官方偏差过大。",
        "Reason: Unaligned pause, capture gap (>2.5s), or session duration mismatch against official record.",
    )
    .to_string()
}

pub(crate) fn describe_core_conclusions_notice(
    report: &AiCoachSessionReport,
    lang: UiLang,
) -> (&'static str, String) {
    let ic = &report.session_meta.integrity_check;
    if ic.pause_detected && !ic.incomplete_frames() {
        let title = tr(
            lang,
            "本局中途存在暂停，暂不生成综合评级；以下客观统计仍可参考。",
            "This run was paused; grading is skipped, while objective stats below still apply.",
        );
        let detail = ic
            .official_pauses
            .filter(|(n, t)| *n > 0 && t.is_finite() && *t >= 0.0)
            .map(|(n, t)| match lang {
                UiLang::Zh => format!("（{n} 次 / {t:.1}s）"),
                UiLang::En => format!(" ({n} / {t:.1}s)"),
            })
            .unwrap_or_default();
        let reason = match lang {
            UiLang::Zh => format!("原因：本局中途存在暂停{detail}，暂停时间轴不参与连续评级。"),
            UiLang::En => format!(
                "Reason: Mid-run pause detected{detail}; paused timelines are excluded from continuous grading."
            ),
        };
        (title, reason)
    } else {
        (
            tr(
                lang,
                "本局帧数据不完整，暂不生成综合评级；以下客观统计仍可参考。",
                "Incomplete frame telemetry for grading; objective stats below still apply.",
            ),
            describe_incomplete_frame_reason(report, lang),
        )
    }
}

/// 热力图页右栏主卡：客观核心图解 + 5×3 屏幕视野热力图（头部 Hero 横幅已承担总评与头号结论）。
pub(super) fn render_core_conclusions_card(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    ctx_state: &mut TabSharedContext<'_>,
    spatial_headline: &str,
    is_fov_mode: bool,
) {
    let lang = ctx_state.lang;
    let is_beam = is_beam_tick_session(report);
    let is_tracking = is_continuous_beam_tracking(report);
    let fallback_mode = if report.session_meta.integrity_check.mixed_weapon_mechanism {
        crate::gui::data::mixed_mechanism_label(lang)
    } else if is_tracking {
        tr(lang, "连续跟枪", "Tracking")
    } else if is_beam {
        tr(lang, "光束转火", "Beam Switching")
    } else {
        tr(lang, "点击 / 甩枪", "Clicking / Flick")
    };

    show_card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 6.;

        // 1. 顶栏：主标题 + 局型胶囊（不与顶部 Hero 横幅重复总评/首条短板）
        let render_heading = |ui: &mut egui::Ui| {
            ui.label(
                RichText::new(tr(lang, "核心图解与视野热力", "Visual Diagnostics & FOV"))
                    .size(16.0)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            let mode_text = ctx_state
                .insights
                .map(|ins| ins.mode_label.as_str())
                .unwrap_or(fallback_mode);
            render_mini_pill(ui, mode_text, palette::accent());
        };
        // 胶囊不拆字，窄栏分行以免英文标题和胶囊合计宽度撑开卡片。
        if ui.available_width() < 420.0 {
            ui.vertical(render_heading);
        } else {
            ui.horizontal_wrapped(render_heading);
        }

        if ctx_state.insights.is_none() {
            let (title, reason) = describe_core_conclusions_notice(report, lang);
            show_tinted_notice(ui, palette::AMBER, |ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(title)
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(reason)
                            .size(11.0)
                            .color(palette::TEXT_SECONDARY),
                    );
                });
            });
        }

        // 2. 客观核心图条（自动按点击 / 跟枪 / 光束转火切换；旧存档走诚实降级展示）
        if !is_beam && !report.session_meta.integrity_check.mixed_weapon_mechanism {
            let b = &report.flick_kinetics.miss_timing_breakdown;
            let ic = &report.session_meta.integrity_check;
            let has_misses_or_shots = b.total_misses_analyzed > 0
                || report.flick_kinetics.total_flicks_analyzed > 0
                || ic.official_shots_fired > 0 || ic.telemetry_shots_fired > 0
                || !report.shot_events.is_empty();
            if has_misses_or_shots {
                show_inset(ui, |ui| {
                    miss_bar(ui, report, lang);
                });
            }
            if b.total_misses_analyzed > 0 {
                landing_pills(ui, report, lang);
            }

            let f = &report.reaction_time_funnel_ms;
            let stages = [
                (
                    tr(lang, "看见到起动", "Visual start"),
                    f.ttfm_visual_confirmation_avg,
                ),
                (
                    tr(lang, "大幅拉枪", "Primary flick"),
                    f.primary_flick_transit_avg,
                ),
                (
                    tr(lang, "落点微调", "Fine correction"),
                    f.micro_correction_avg,
                ),
                (
                    tr(lang, "停稳到开火", "Trigger delay"),
                    f.trigger_confirmation_delay_avg,
                ),
            ];
            if let Some(&(stage_name, ms)) = stages
                .iter()
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .filter(|(_, ms)| *ms > 0.0)
            {
                ui.label(
                    RichText::new(format!(
                        "{}: {} ({ms:.0} ms)",
                        tr(lang, "反应耗时最长阶段", "Longest reaction stage"),
                        stage_name
                    ))
                    .size(12.0)
                    .color(palette::TEXT_SECONDARY),
                );
            }
        } else if is_tracking || report.tracking_analysis.observed_ms > 0.0 || report.tracking_analysis.time_on_target_pct > 0.0 {
            let t = &report.tracking_analysis;
            show_inset(ui, |ui| {
                if t.core_tracking_pct + t.edge_tracking_pct > 0.0 {
                    ui.label(RichText::new(tr(lang, "跟枪驻留与重捕", "Tracking Hold & Recovery")).bold());
                    proportion_bar(
                        ui,
                        &[
                            (t.core_tracking_pct, palette::GREEN),
                            (t.edge_tracking_pct, palette::AMBER),
                        ],
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(
                            palette::GREEN,
                            format!("{} {:.1}%", tr(lang, "靶心", "Core"), t.core_tracking_pct),
                        );
                        ui.colored_label(
                            palette::AMBER,
                            format!("{} {:.1}%", tr(lang, "靶边", "Edge"), t.edge_tracking_pct),
                        );
                        if t.exits_by_position && t.exit_count > 0 {
                            ui.label(
                                RichText::new(format!(
                                    "{} {:.0}% / {} {:.0}%",
                                    tr(lang, "超前滑出", "Lead exit"),
                                    t.leading_exit_pct,
                                    tr(lang, "掉队", "Lag"),
                                    t.lagging_exit_pct
                                ))
                                .size(11.5)
                                .color(palette::TEXT_SECONDARY),
                            );
                        }
                        if t.reacquisition_count > 0 {
                            ui.label(
                                RichText::new(format!(
                                    "{} {:.0} ms",
                                    tr(lang, "平均追回", "Recovery"),
                                    t.avg_reacquisition_ms
                                ))
                                .size(11.5)
                                .color(palette::TEXT_SECONDARY),
                            );
                        }
                        if t.reversal_count > 0 {
                            ui.label(
                                RichText::new(format!(
                                    "{} {:.0}%",
                                    tr(lang, "掉头前后转向", "Turns near reversal"),
                                    t.anticipation_reversal_pct
                                ))
                                .size(11.5)
                                .color(palette::TEXT_SECONDARY),
                            );
                        }
                    });
                } else {
                    let on_pct = t.time_on_target_pct.clamp(0.0, 100.0);
                    let off_pct = (100.0 - on_pct).max(0.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(tr(
                            lang,
                            "跟枪在靶与同步表现（旧版存档）",
                            "Tracking On-Target & Sync (Legacy Save)",
                        )).bold());
                        render_mini_pill(
                            ui,
                            tr(lang, "旧版存档", "Legacy Save"),
                            palette::TEXT_MUTED,
                        );
                    });
                    proportion_bar(
                        ui,
                        &[
                            (on_pct, palette::GREEN),
                            (off_pct, palette::tint(palette::AMBER, 89)),
                        ],
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(
                            palette::GREEN,
                            format!("{} {:.1}%", tr(lang, "在靶率", "On-Target"), on_pct),
                        );
                        if has_tracking_gain(t) {
                            ui.label(
                                RichText::new(format!(
                                    "{} {:.2}",
                                    tr(lang, "速度增益", "Vel Gain"),
                                    t.velocity_gain_mean
                                ))
                                .size(11.5)
                                .color(palette::TEXT_SECONDARY),
                            );
                        }
                        if t.reversal_reaction_latency_ms_avg > 0.0 {
                            ui.label(
                                RichText::new(format!(
                                    "{} {:.0} ms",
                                    tr(lang, "变向平均延迟", "Reversal Lag"),
                                    t.reversal_reaction_latency_ms_avg
                                ))
                                .size(11.5)
                                .color(palette::TEXT_SECONDARY),
                            );
                        }
                    });
                }
            });
        } else {
            let seg = &report.intra_run_fatigue_segments;
            if let Some((a, b)) = seg.first().zip(seg.last()).filter(|_| seg.len() >= 2) {
                let d = b.acc_pct - a.acc_pct;
                show_inset(ui, |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{}: {d:+.1} pp",
                            tr(
                                lang,
                                "首末有效段命中率变化",
                                "Accuracy change (first → last observed)"
                            )
                        ))
                        .size(12.0)
                        .color(palette::TEXT_PRIMARY),
                    );
                });
            }
        }

        // 3. 5×3 屏幕视野偏心区（默认折叠仅保留一句话结论，点击展开 15 格表）
        if !is_fov_mode && sampled_fov_grid(report.accuracy_heatmap.fov_zone_grid.as_ref()).is_some() {
            show_inset(ui, |ui| {
                let fov_headline = fov_verdict(report.accuracy_heatmap.fov_zone_grid.as_ref(), lang);
                let expand_id = ui.make_persistent_id("home_core_card_fov_expanded");
                let mut expanded = ui.data(|d| d.get_temp::<bool>(expand_id).unwrap_or(false));
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "视野分布 (5×3 FOV)",
                            "FOV zones (5×3)",
                        ))
                        .size(13.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                    );
                    let toggle_text = if expanded {
                        tr(lang, "收起 15 格", "Collapse")
                    } else {
                        tr(lang, "展开 15 格", "Expand 5×3")
                    };
                    let toggle_font = egui::FontId::proportional(11.0);
                    let toggle_galley = ui.painter().layout_no_wrap(
                        toggle_text.to_string(),
                        toggle_font,
                        palette::TEXT_SECONDARY,
                    );
                    let toggle_size = egui::Vec2::new(toggle_galley.size().x + 26.0, 22.0);
                    let (t_rect, t_resp) =
                        ui.allocate_exact_size(toggle_size, egui::Sense::click());
                    if ui.is_rect_visible(t_rect) {
                        ui.painter().rect_filled(
                            t_rect,
                            egui::Rounding::same(5.0),
                            if t_resp.hovered() {
                                palette::BG_RAISED
                            } else {
                                palette::BG_CARD_ALT
                            },
                        );
                        ui.painter().rect_stroke(
                            t_rect,
                            egui::Rounding::same(5.0),
                            egui::Stroke::new(
                                1.0_f32,
                                if t_resp.has_focus() {
                                    palette::border_accent()
                                } else {
                                    palette::BORDER
                                },
                            ),
                        );
                        let caret_center = egui::Pos2::new(t_rect.left() + 10.0, t_rect.center().y);
                        if expanded {
                            crate::gui::widgets::paint_caret_down(
                                ui.painter(),
                                caret_center,
                                7.0,
                                palette::TEXT_SECONDARY,
                            );
                        } else {
                            crate::gui::widgets::paint_caret_right(
                                ui.painter(),
                                caret_center,
                                7.0,
                                palette::TEXT_SECONDARY,
                            );
                        }
                        ui.painter().galley(
                            egui::Pos2::new(
                                t_rect.left() + 18.0,
                                t_rect.center().y - toggle_galley.size().y * 0.5,
                            ),
                            toggle_galley,
                            palette::TEXT_SECONDARY,
                        );
                    }
                    if t_resp.clicked() {
                        expanded = !expanded;
                        ui.data_mut(|d| d.insert_temp(expand_id, expanded));
                    }
                });
                ui.label(
                    RichText::new(&fov_headline)
                        .size(11.5)
                        .color(palette::accent()),
                );
                if expanded {
                    let metric_id = ui.make_persistent_id("home_core_card_fov_metric");
                    let mut m_idx = ui.data(|d| d.get_temp::<usize>(metric_id).unwrap_or(1));
                    fov_grid(
                        ui,
                        report.accuracy_heatmap.fov_zone_grid.as_ref(),
                        &mut m_idx,
                        lang,
                    );
                    ui.data_mut(|d| d.insert_temp(metric_id, m_idx));
                }
            });
        }

        // 4. 空间一句话结论 + 次要问题 / 亮点 + 底部跳转
        show_inset(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    palette::accent(),
                    if is_fov_mode {
                        tr(lang, "视野分布", "FOV pattern")
                    } else {
                        tr(lang, "空间落点", "Spatial pattern")
                    },
                );
                ui.label(
                    RichText::new(spatial_headline)
                        .size(12.0)
                        .color(palette::TEXT_PRIMARY),
                );
            });
        });

        // 4. 精简补充条（次要问题 + 亮点 + 手部紧张度）
        if let Some(ins) = ctx_state.insights {
            let sec_limit = 2;
            for iss in ins.issues.iter().skip(1).take(sec_limit) {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(palette::AMBER, format!("▲ {}", iss.title));
                    render_mini_pill(ui, &iss.metric, palette::AMBER);
                    if !ctx_state.is_aggregated_view {
                        if let Some(&id) = iss.example_shots.first() {
                            let playable = ctx_state
                                .replay
                                .is_some_and(|r| r.shot_time_ms(id, report).is_some());
                            let btn_txt = if playable {
                                format!("▶ #{id}")
                            } else {
                                format!("#{id}")
                            };
                            if ui.small_button(btn_txt).clicked() {
                                if playable {
                                    *ctx_state.requested_replay_shot = Some(id);
                                } else {
                                    *ctx_state.requested_shot_jump = Some((id, iss.focus_axis));
                                }
                            }
                        }
                    }
                });
            }
            if !ins.issues.is_empty() {
                if let Some(hi) = ins.highlights.first() {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(palette::GREEN, format!("◆ {}", hi.title));
                        render_mini_pill(ui, &hi.badge, palette::GREEN);
                    });
                }
            }
            {
                let t_color = if ins.tension.index >= 70 {
                    palette::AMBER
                } else {
                    palette::GREEN
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "动作平稳度", "Motion Stability"))
                            .size(11.5)
                            .color(palette::TEXT_SECONDARY),
                    );
                    render_mini_pill(
                        ui,
                        &format!("{}/100 · {}", ins.tension.index, ins.tension.label),
                        t_color,
                    );
                });
            }
        }

        // 6. 底部快捷操作栏（分隔线 + 统一样式紧凑胶囊按钮）
        crate::gui::widgets::hairline_h(ui);
        let pill_btn = |text: &str| {
            egui::Button::new(RichText::new(text).size(11.5).color(palette::TEXT_PRIMARY))
                .fill(palette::BG_CARD_ALT)
                .stroke(egui::Stroke::NONE)
                .rounding(egui::Rounding::same(6.0))
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if !ctx_state.is_aggregated_view && ctx_state.replay.is_some_and(|seq| seq.is_playable())
                && ui.add(pill_btn(tr(lang, "前往回放复盘 →", "Review replay →"))).clicked()
            {
                *ctx_state.requested_tab = Some(ActiveTabId::Replay);
            }
            if ui
                .add(pill_btn(tr(lang, "六维评分详情 →", "Rating details →")))
                .clicked()
            {
                *ctx_state.requested_rating_page = true;
            }
            if !ctx_state.is_simple_mode && (!is_beam || is_tracking)
                && ui
                    .add(pill_btn(tr(lang, "反应 & 动力学 →", "Reaction & Kinetics →")))
                    .clicked()
            {
                *ctx_state.requested_tab = Some(ActiveTabId::ReactionFitts);
            }
            if !ctx_state.is_simple_mode && ui
                .add(pill_btn(tr(lang, "平滑 & 疲劳 →", "Smoothness & Fatigue →")))
                .clicked()
            {
                *ctx_state.requested_tab = Some(ActiveTabId::MechanicsFatigue);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heatmap_missing_evidence_is_not_treated_as_zero_misses_or_a_sampled_grid() {
        let mut report = AiCoachSessionReport::default();
        report.overall_summary.kills_total = 3;
        assert_eq!(recorded_misses(&report), None);
        report.shot_events.push(crate::types::ShotEventRecord { is_hit: false, ..Default::default() });
        assert_eq!(recorded_misses(&report), Some(1));
        report.session_meta.integrity_check.telemetry_shots_fired = 12;
        report.session_meta.integrity_check.telemetry_shots_hit = 9;
        assert_eq!(recorded_misses(&report), Some(3));
        report.session_meta.integrity_check.official_shots_fired = 12;
        report.session_meta.integrity_check.official_shots_hit = 12;
        assert_eq!(recorded_misses(&report), Some(0));

        let mut grid = FovZoneHeatmapGrid::default();
        grid.cells.resize(15, Default::default());
        assert!(sampled_fov_grid(Some(&grid)).is_none());
        grid.cells[7].shots = 1;
        assert!(sampled_fov_grid(Some(&grid)).is_some());
        grid.cells.pop();
        assert!(sampled_fov_grid(Some(&grid)).is_none());
    }

    /// 以两种语言和两种宽度走实际绘图入口，并验证文字与网格均在面板内。
    #[test]
    fn tracking_card_distinguishes_zero_gain_from_no_gain_sample() {
        let mut report = AiCoachSessionReport::default();
        report.tracking_analysis.applicable = true;
        report.tracking_analysis.time_on_target_pct = 67.0;
        for quartiles in [None, Some([0.0, 0.0])] {
            report.tracking_analysis.velocity_gain_p25_p75 = quartiles;
            let ctx = egui::Context::default();
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    tracking_card(ui, &report, UiLang::En);
                });
            });
            let displays_zero = out.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::epaint::Shape::Text(t)
                    if t.galley.text() == "Vel Gain 0.00")
            });
            assert_eq!(displays_zero, quartiles.is_some());
        }
    }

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

    #[test]
    fn core_conclusions_card_renders_cleanly_in_simple_and_pro_modes() {
        let mut click_rep = AiCoachSessionReport::default();
        click_rep.session_meta.scenario_name = "1wall6Targets".into();
        click_rep.overall_summary.accuracy_pct = 78.0;
        click_rep.flick_kinetics.total_flicks_analyzed = 60;
        click_rep.flick_kinetics.miss_timing_breakdown = crate::types::MissTimingBreakdown {
            total_misses_analyzed: 12,
            early_click_pct: 58.3,
            late_click_pct: 25.0,
            trajectory_miss_pct: 16.7,
            avg_early_lead_ms: 19.0,
            avg_late_lag_ms: 14.0,
        };
        click_rep.reaction_time_funnel_ms.micro_correction_avg = 138.0;
        click_rep.shot_events.push(crate::types::ShotEventRecord {
            shot_id: 7,
            miss_timing_kind: "EARLY_CLICK".into(),
            ..Default::default()
        });

        let mut track_rep = AiCoachSessionReport::default();
        track_rep.session_meta.scenario_name = "Smoothbot".into();
        track_rep.is_beam_tracking_session = true;
        track_rep.tracking_analysis = crate::types::TrackingAnalysis {
            applicable: true,
            observed_ms: 45_000.0,
            core_tracking_pct: 32.0,
            edge_tracking_pct: 41.0,
            exits_by_position: true,
            exit_count: 8,
            leading_exit_pct: 62.5,
            lagging_exit_pct: 37.5,
            reacquisition_count: 6,
            avg_reacquisition_ms: 280.0,
            reversal_count: 10,
            anticipation_reversal_pct: 30.0,
            ..Default::default()
        };

        let mut legacy_track_rep = AiCoachSessionReport::default();
        legacy_track_rep.session_meta.scenario_name = "cloverRawControl Viscose Easier 50cm".into();
        legacy_track_rep.is_beam_tracking_session = true;
        legacy_track_rep.tracking_analysis = crate::types::TrackingAnalysis {
            applicable: true,
            observed_ms: 45_000.0,
            time_on_target_pct: 41.3,
            velocity_gain_mean: 1.05,
            reversal_reaction_latency_ms_avg: 145.0,
            ..Default::default()
        };

        for (lang, simple, width, rep) in [
            (UiLang::Zh, true, 460.0, &click_rep),
            (UiLang::En, false, 820.0, &click_rep),
            (UiLang::Zh, false, 820.0, &track_rep),
            (UiLang::En, true, 460.0, &track_rep),
            (UiLang::Zh, false, 820.0, &legacy_track_rep),
        ] {
            let ins = crate::gui::local_insights::compute_local_session_insights(
                rep,
                None,
                "relaxed_claw",
                lang,
            );
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let size = Vec2::new(width, 620.0);
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let viewport = ui.max_rect();
                        let mut shot = None;
                        let mut replay_shot = None;
                        let mut replay_window = None;
                        let mut req_tab = None;
                        let mut req_session = None;
                        let mut req_rating = false;
                        let mut req_jump = None;
                        let mut ctx_state = TabSharedContext {
                            selected_shot_id: &mut shot,
                            requested_replay_shot: &mut replay_shot,
                            requested_replay_window: &mut replay_window,
                            requested_tab: &mut req_tab,
                            requested_session_path: &mut req_session,
                            current_session_path: None,
                            all_sessions: &[],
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
                        render_core_conclusions_card(
                            ui,
                            rep,
                            &mut ctx_state,
                            "Hit centroid centered",
                            false,
                        );
                        assert!(
                            ui.min_rect().right() <= viewport.right() + 4.0,
                            "core conclusions card overflowed right edge: min_rect={:?}, viewport={:?}",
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
    fn legacy_saves_and_embedded_fov_render_honestly_without_overflow() {
        let mut legacy_click = AiCoachSessionReport::default();
        legacy_click.session_meta.scenario_name = "1wall6Targets".into();
        legacy_click.session_meta.integrity_check.official_shots_fired = 50;
        legacy_click.session_meta.integrity_check.official_shots_hit = 42;
        legacy_click.overall_summary.kills_total = 42;
        legacy_click.flick_kinetics.total_flicks_analyzed = 50;
        legacy_click.flick_kinetics.initial_landing_classification_pct.on_target_initial = 72.0;
        legacy_click.flick_kinetics.initial_landing_classification_pct.overshoot = 18.0;
        legacy_click.flick_kinetics.initial_landing_classification_pct.undershoot = 10.0;
        legacy_click.accuracy_heatmap.fov_zone_grid = crate::analytics::heatmap::build_fov_grid(
            (0..15).map(|i| {
                (
                    i,
                    crate::types::FovZoneCell {
                        shots: 4,
                        hits: 3,
                        avg_ttfm_ms: 110.0 + i as f32 * 5.0,
                        avg_ttfs_ms: 320.0,
                        ..Default::default()
                    },
                )
            }),
            true,
        );

        let mut perfect_click = legacy_click.clone();
        perfect_click.session_meta.integrity_check.official_shots_hit = 50;
        perfect_click.overall_summary.kills_total = 50;

        let mut legacy_track = AiCoachSessionReport::default();
        legacy_track.session_meta.scenario_name = "Smoothbot".into();
        legacy_track.is_beam_tracking_session = true;
        legacy_track.tracking_analysis = crate::types::TrackingAnalysis {
            applicable: true,
            observed_ms: 0.0,
            time_on_target_pct: 41.3,
            velocity_gain_mean: 1.04,
            reversal_reaction_latency_ms_avg: 145.0,
            ..Default::default()
        };

        for (lang, width) in [(UiLang::Zh, 460.0), (UiLang::En, 820.0)] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(width, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let viewport = ui.max_rect();
                        miss_bar(ui, &legacy_click, lang);
                        miss_bar(ui, &perfect_click, lang);
                        tracking_card(ui, &legacy_track, lang);
                        let mut shot = None;
                        let mut replay_shot = None;
                        let mut replay_window = None;
                        let mut req_tab = None;
                        let mut req_session = None;
                        let mut req_rating = false;
                        let mut req_jump = None;
                        let mut ctx_state = TabSharedContext {
                            selected_shot_id: &mut shot,
                            requested_replay_shot: &mut replay_shot,
                            requested_replay_window: &mut replay_window,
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
                        render_core_conclusions_card(
                            ui,
                            &legacy_click,
                            &mut ctx_state,
                            "Hit centroid centered",
                            false,
                        );
                        assert!(
                            ui.min_rect().right() <= viewport.right() + 4.0,
                            "overflowed at width={width}: min_rect={:?}, viewport={:?}",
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
    fn describe_incomplete_frame_reason_covers_all_causes() {
        // 1) 未采集到有效开火帧（0 发）
        let mut r_zero = AiCoachSessionReport::default();
        r_zero.session_meta.integrity_check.perf_file_matched = true;
        r_zero.session_meta.integrity_check.official_shots_fired = 120;
        r_zero.session_meta.integrity_check.official_shots_hit = 88;
        let zh_zero = describe_incomplete_frame_reason(&r_zero, UiLang::Zh);
        let en_zero = describe_incomplete_frame_reason(&r_zero, UiLang::En);
        assert!(zh_zero.contains("未采集到游戏内有效开火帧"));
        assert!(en_zero.contains("No valid in-game shot frames"));

        // 2) 遥测与官方计数不一致
        let mut r_mismatch = AiCoachSessionReport::default();
        r_mismatch.session_meta.integrity_check.perf_file_matched = true;
        r_mismatch.session_meta.integrity_check.official_shots_fired = 100;
        r_mismatch.session_meta.integrity_check.official_shots_hit = 90;
        r_mismatch.session_meta.integrity_check.telemetry_shots_fired = 98;
        r_mismatch.session_meta.integrity_check.telemetry_shots_hit = 89;
        let zh_mis = describe_incomplete_frame_reason(&r_mismatch, UiLang::Zh);
        let en_mis = describe_incomplete_frame_reason(&r_mismatch, UiLang::En);
        assert!(zh_mis.contains("98/89") && zh_mis.contains("100/90"));
        assert!(en_mis.contains("98/89") && en_mis.contains("100/90"));

        // 3) 计数一致但因暂停/断档/时长偏差标记 incomplete_frame_data
        let mut r_gap = AiCoachSessionReport::default();
        r_gap.session_meta.integrity_check.perf_file_matched = true;
        r_gap.session_meta.integrity_check.official_shots_fired = 100;
        r_gap.session_meta.integrity_check.official_shots_hit = 90;
        r_gap.session_meta.integrity_check.telemetry_shots_fired = 100;
        r_gap.session_meta.integrity_check.telemetry_shots_hit = 90;
        r_gap.session_meta.integrity_check.incomplete_frame_data = true;
        let zh_gap = describe_incomplete_frame_reason(&r_gap, UiLang::Zh);
        let en_gap = describe_incomplete_frame_reason(&r_gap, UiLang::En);
        assert!(zh_gap.contains("未对齐暂停"));
        assert!(en_gap.contains("Unaligned pause"));

        // 4) 仅小幅开局补偿（+5 发，未超阈值）但因断档标不完整时，不得误报「开局盲窗补偿过大」
        let mut r_small_comp = r_gap;
        r_small_comp.session_meta.integrity_check.official_shots_fired = 5000;
        r_small_comp.session_meta.integrity_check.telemetry_shots_fired = 5000;
        r_small_comp.session_meta.integrity_check.opening_baseline_compensated_fired = 5;
        let zh_small = describe_incomplete_frame_reason(&r_small_comp, UiLang::Zh);
        assert!(zh_small.contains("未对齐暂停"));
    }

    #[test]
    fn core_conclusions_fov_grid_collapses_by_default_and_expands_on_click() {
        let mut rep = AiCoachSessionReport::default();
        rep.session_meta.scenario_name = "1wall6Targets".into();
        rep.overall_summary.accuracy_pct = 85.0;
        rep.accuracy_heatmap.fov_zone_grid = crate::analytics::heatmap::build_fov_grid(
            (0..15).map(|i| {
                (
                    i,
                    crate::types::FovZoneCell {
                        shots: 6,
                        hits: if i == 7 { 6 } else { 4 },
                        avg_ttfm_ms: if i == 7 { 140.0 } else { 240.0 },
                        avg_ttfs_ms: 320.0,
                        ..Default::default()
                    },
                )
            }),
            false,
        );

        let collect_texts = |out: &egui::FullOutput| -> Vec<String> {
            let mut texts = Vec::new();
            for clipped in &out.shapes {
                if let egui::epaint::Shape::Text(t) = &clipped.shape {
                    texts.push(t.galley.text().to_string());
                }
            }
            texts
        };

        for (lang, width, font_scale) in [
            (UiLang::Zh, 320.0, 1.0_f32),
            // 440px 物理宽在 1.35× 缩放下仅 326pt，低于展开态 5×3 网格的最小内容宽度；
            // 用 500px 物理宽模拟真实窄栏（≈370pt）覆盖大字体溢出回归。
            (UiLang::Zh, 500.0, 1.35_f32),
            (UiLang::En, 500.0, 1.35_f32),
            (UiLang::En, 780.0, 1.0_f32),
        ] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            // 先以 1.0 建立上一帧视口，再切真实 zoom_factor，避免首帧按默认 10000pt 视口缩放
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 1400.0))),
                    ..Default::default()
                },
                |_ctx| {},
            );
            // 走真实字体放大逻辑（zoom_factor），逻辑视口按同一物理窗口缩放，保证多帧一致
            let applied = crate::gui::settings::apply_ui_font_scale_for_test(&ctx, font_scale);
            let points_size = Vec2::new(width, 1400.0) / applied;
            let mut toggle_center: Option<Pos2> = None;
            let mut min_r = None;
            let mut cursor_y = 0.0_f32;

            let render_once = |raw: egui::RawInput,
                               is_fov_mode: bool,
                               out_rect: &mut Option<Rect>,
                               out_y: &mut f32| {
                ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let viewport = ui.max_rect();
                        let mut shot = None;
                        let mut replay_shot = None;
                        let mut replay_window = None;
                        let mut req_tab = None;
                        let mut req_session = None;
                        let mut req_rating = false;
                        let mut req_jump = None;
                        let mut ctx_state = TabSharedContext {
                            selected_shot_id: &mut shot,
                            requested_replay_shot: &mut replay_shot,
                            requested_replay_window: &mut replay_window,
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
                        render_core_conclusions_card(
                            ui,
                            &rep,
                            &mut ctx_state,
                            "Hit centroid centered",
                            is_fov_mode,
                        );
                        *out_rect = Some(ui.min_rect());
                        *out_y = ui.cursor().top();
                        assert!(
                            ui.min_rect().right() <= viewport.right() + 4.0,
                            "overflowed at width={width}, scale={font_scale}: min_rect={:?}, viewport={:?}",
                            ui.min_rect(),
                            viewport
                        );
                    });
                })
            };

            // 1) 默认折叠：只见标题和一句话结论，不画 15 格
            let out1 = render_once(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, points_size)),
                    ..Default::default()
                },
                false,
                &mut min_r,
                &mut cursor_y,
            );
            let collapsed_y: f32 = cursor_y;
            let texts1 = collect_texts(&out1);
            let expand_lbl = tr(lang, "展开 15 格", "Expand 5×3");
            assert!(
                texts1.iter().any(|t| t.contains(expand_lbl)),
                "默认折叠应显示展开按钮: {:?}",
                texts1
            );
            assert!(
                !texts1.iter().any(|t| t == tr(lang, "命中率 (%)", "Accuracy (%)")),
                "默认折叠不应渲染 5×3 网格指标切换条"
            );

            // 从 tessellated shapes 里定位展开按钮文字中心用于模拟点击
            for clipped in &out1.shapes {
                if let egui::epaint::Shape::Text(t) = &clipped.shape {
                    if t.galley.text().contains(expand_lbl) {
                        toggle_center = Some(t.pos + t.galley.size() * 0.5);
                        break;
                    }
                }
            }
            let click_pos = toggle_center.expect("应找到展开按钮位置");

            // 2) 点击展开按钮（PointerButton::Primary Pressed + Released）
            let _ = render_once(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, points_size)),
                    events: vec![
                        egui::Event::PointerMoved(click_pos),
                        egui::Event::PointerButton {
                            pos: click_pos,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: egui::Modifiers::NONE,
                        },
                        egui::Event::PointerButton {
                            pos: click_pos,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                false,
                &mut min_r,
                &mut cursor_y,
            );
            let out2 = render_once(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, points_size)),
                    ..Default::default()
                },
                false,
                &mut min_r,
                &mut cursor_y,
            );
            let expanded_y: f32 = cursor_y;
            let texts2 = collect_texts(&out2);
            assert!(
                texts2.iter().any(|t| t.contains(tr(lang, "收起 15 格", "Collapse"))),
                "点击后按钮应变为收起"
            );
            assert!(
                texts2.iter().any(|t| t == tr(lang, "命中率 (%)", "Accuracy (%)")),
                "展开后应渲染 5×3 网格"
            );
            assert!(expanded_y > collapsed_y + 60.0, "展开后卡片高度应明显增加");

            // 3) 独立 FovScreenZones 模式不渲染此折叠卡片（独立视图由上层直出）
            let out3 = render_once(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, points_size)),
                    ..Default::default()
                },
                true,
                &mut min_r,
                &mut cursor_y,
            );
            let texts3 = collect_texts(&out3);
            assert!(!texts3.iter().any(|t| t.contains("5×3")));
        }
    }

    #[test]
    fn p0_edge_tracking_is_neutral_and_late_click_avoids_first_entry_cue() {
        let mut click_rep = AiCoachSessionReport::default();
        click_rep.flick_kinetics.total_flicks_analyzed = 20;
        click_rep.flick_kinetics.miss_timing_breakdown = crate::types::MissTimingBreakdown {
            total_misses_analyzed: 10,
            early_click_pct: 10.0,
            late_click_pct: 70.0,
            trajectory_miss_pct: 20.0,
            avg_early_lead_ms: 5.0,
            avg_late_lag_ms: 19.0,
        };
        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);
        let click_out = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 480.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    click_verdict(ui, &click_rep, UiLang::Zh);
                });
            },
        );
        let mut click_joined = String::new();
        for clipped in &click_out.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                click_joined.push_str(t.galley.text());
                click_joined.push('\n');
            }
        }
        assert!(click_joined.contains("n=10"));
        assert!(!click_joined.contains("第一次进靶"));

        let track_rep = AiCoachSessionReport {
            is_beam_tracking_session: true,
            tracking_analysis: crate::types::TrackingAnalysis {
                applicable: true,
                observed_ms: 30_000.0,
                core_tracking_pct: 28.0,
                edge_tracking_pct: 42.0,
                reversal_count: 8,
                anticipation_reversal_pct: 10.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 480.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    tracking_card(ui, &track_rep, UiLang::Zh);
                });
            },
        );
        let mut joined = String::new();
        for clipped in &out.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                joined.push_str(t.galley.text());
                joined.push('\n');
            }
        }
        assert!(!joined.contains("把视线移到靶心"));
        assert!(joined.contains("贴后沿"));
    }

    #[test]
    fn core_conclusions_notice_distinguishes_pause_from_incomplete() {
        // 1) 完整暂停局（带 official_pauses）
        let mut r_paused = AiCoachSessionReport::default();
        r_paused.session_meta.integrity_check.perf_file_matched = true;
        r_paused.session_meta.integrity_check.official_shots_fired = 107;
        r_paused.session_meta.integrity_check.official_shots_hit = 94;
        r_paused.session_meta.integrity_check.telemetry_shots_fired = 107;
        r_paused.session_meta.integrity_check.telemetry_shots_hit = 94;
        r_paused.session_meta.integrity_check.pause_detected = true;
        r_paused.session_meta.integrity_check.official_pauses = Some((1, 3.0));
        r_paused.session_meta.integrity_check.incomplete_frame_data = false;

        let (zh_t, zh_r) = describe_core_conclusions_notice(&r_paused, UiLang::Zh);
        let (en_t, en_r) = describe_core_conclusions_notice(&r_paused, UiLang::En);
        assert!(zh_t.contains("暂停") && !zh_t.contains("不完整"));
        assert!(zh_r.contains("暂停") && zh_r.contains("1 次 / 3.0s") && !zh_r.contains("不完整"));
        assert!(en_t.contains("paused") && !en_t.contains("Incomplete"));
        assert!(en_r.contains("pause") && en_r.contains("(1 / 3.0s)") && !en_r.contains("Incomplete"));

        // 2) 暂停局无 official_pauses
        let mut r_paused_no_detail = r_paused.clone();
        r_paused_no_detail.session_meta.integrity_check.official_pauses = None;
        let (zh_t2, zh_r2) = describe_core_conclusions_notice(&r_paused_no_detail, UiLang::Zh);
        let (en_t2, en_r2) = describe_core_conclusions_notice(&r_paused_no_detail, UiLang::En);
        assert!(zh_t2.contains("暂停") && !zh_t2.contains("不完整"));
        assert!(zh_r2.contains("暂停") && !zh_r2.contains("次 /") && !zh_r2.contains("不完整"));
        assert!(en_t2.contains("paused") && !en_t2.contains("Incomplete"));
        assert!(en_r2.contains("pause") && !en_r2.contains("(") && !en_r2.contains("Incomplete"));

        // 3) 普通缺帧局
        let mut r_inc = AiCoachSessionReport::default();
        r_inc.session_meta.integrity_check.incomplete_frame_data = true;
        let (zh_ti, zh_ri) = describe_core_conclusions_notice(&r_inc, UiLang::Zh);
        let (en_ti, en_ri) = describe_core_conclusions_notice(&r_inc, UiLang::En);
        assert!(zh_ti.contains("不完整"));
        assert_eq!(zh_ri, describe_incomplete_frame_reason(&r_inc, UiLang::Zh));
        assert!(en_ti.contains("Incomplete"));
        assert_eq!(en_ri, describe_incomplete_frame_reason(&r_inc, UiLang::En));

        // 4) 暂停局同时存在真实缺帧，仍须如实报告不完整
        let mut r_both = r_paused;
        r_both.session_meta.integrity_check.incomplete_frame_data = true;
        let (zh_tb, zh_rb) = describe_core_conclusions_notice(&r_both, UiLang::Zh);
        let (en_tb, en_rb) = describe_core_conclusions_notice(&r_both, UiLang::En);
        assert!(zh_tb.contains("不完整"));
        assert_eq!(zh_rb, describe_incomplete_frame_reason(&r_both, UiLang::Zh));
        assert!(en_tb.contains("Incomplete"));
        assert_eq!(en_rb, describe_incomplete_frame_reason(&r_both, UiLang::En));
    }
}
