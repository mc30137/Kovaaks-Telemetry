//! 概览页页头和两种可选提示，导航意图返回给宿主。
use super::*;

pub(super) fn render_overview_heading(
    ui: &mut egui::Ui,
    lang: UiLang,
    today_runs: usize,
    streak_days: usize,
) {
    // ========================================================
    // 页头（不属于 Bento 5 段结构）：标题 + 统计口径说明 + 今日速览胶囊
    // ========================================================
    ui.horizontal_wrapped(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new(tr(lang, "概览", "Overview"))
                    .size(20.0)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            ui.label(
                RichText::new(tr(
                    lang,
                    "今日训练量、最近趋势与项目构成（按本机自然日统计）",
                    "Today's volume, recent trends and scenario mix (local calendar days)",
                ))
                .size(11.0)
                .color(palette::TEXT_MUTED),
            );
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let streak_txt = match lang {
                UiLang::Zh => format!("连续 {streak_days} 天"),
                UiLang::En => format!("{streak_days}d streak"),
            };
            render_mini_pill(ui, &streak_txt, palette::ORANGE);
            let today_txt = match lang {
                UiLang::Zh => format!("今日 {today_runs} 局"),
                UiLang::En => format!("{today_runs} runs today"),
            };
            render_mini_pill(ui, &today_txt, palette::accent());
        });
    });
    ui.add_space(12.0);
}

pub(super) fn render_playlist_progress(
    ui: &mut egui::Ui,
    lang: UiLang,
    active_prescription: Option<&crate::gui::coach_export::AiTrainingPrescription>,
    sessions: &[SessionSummaryEntry],
    actions: &mut PageNavActions,
) {
    // ========================================================
    // 顶部置顶：AI 教练今日练习清单进度条（严格位于 Bento 网格之外）
    // ========================================================
    if let Some(rx) = active_prescription.filter(|r| !r.items.is_empty()) {
        let progress = crate::gui::coach_export::evaluate_prescription_progress(rx, sessions);
        let total_runs: u32 = rx.items.iter().map(|i| i.target_runs).sum();
        let done_runs: u32 = progress
            .iter()
            .map(|p| p.completed_runs.min(p.target_runs))
            .sum();
        let all_done = !progress.is_empty() && progress.iter().all(|p| p.is_done);
        let notice_col = if all_done {
            palette::GREEN
        } else {
            palette::accent()
        };
        let next_item = rx
            .items
            .iter()
            .zip(progress.iter())
            .find(|(_, p)| !p.is_done)
            .map(|(it, _)| it);
        show_tinted_notice(ui, notice_col, |ui| {
            ui.horizontal_wrapped(|ui| {
                render_mini_pill(
                    ui,
                    &format!(
                        "{}: {}",
                        tr(lang, "AI 练习清单", "AI Playlist"),
                        if rx.playlist_name.is_empty() {
                            "AI_Coach_Daily"
                        } else {
                            rx.playlist_name.as_str()
                        }
                    ),
                    notice_col,
                );
                let prog_msg = if all_done {
                    match lang {
                        UiLang::Zh => {
                            format!("🎉 今日练习清单已全部完成（{done_runs}/{total_runs} 局）")
                        }
                        UiLang::En => {
                            format!("🎉 Daily playlist completed ({done_runs}/{total_runs} runs)")
                        }
                    }
                } else {
                    match lang {
                        UiLang::Zh => format!("已完成 {done_runs} / {total_runs} 局"),
                        UiLang::En => format!("{done_runs} / {total_runs} runs done"),
                    }
                };
                ui.label(
                    RichText::new(prog_msg)
                        .size(12.0)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                if let Some(item) = next_item {
                    let cue_text = if item.action_cue.is_empty() {
                        format!("▶ {}", item.scenario_name)
                    } else {
                        format!("▶ {} · 💡 {}", item.scenario_name, item.action_cue)
                    };
                    ui.add(
                        egui::Label::new(
                            RichText::new(cue_text)
                                .size(11.5)
                                .color(palette::TEXT_SECONDARY),
                        )
                        .wrap(),
                    );
                }
                if ui
                    .small_button(tr(lang, "查看练习清单 →", "View playlist →"))
                    .clicked()
                {
                    actions.go_ai_coach = true;
                }
            });
        });
        ui.add_space(10.0);
    }
}

pub(super) fn render_official_activity(
    ui: &mut egui::Ui,
    lang: UiLang,
    activity: Option<&OfficialActivitySummary>,
    actions: &mut PageNavActions,
) {
    // ========================================================
    // 只读官方历史活跃提示（仅启用且存在官方独有局时出现）
    // 说明：这条提示是纯只读陈述，绝不计入下方任何遥测统计与 PB
    // ========================================================
    if let Some(act) = activity {
        show_tinted_notice(ui, palette::TEAL, |ui| {
            ui.horizontal_wrapped(|ui| {
                render_mini_pill(
                    ui,
                    tr(lang, "官方历史 · 只读", "Official · Read-only"),
                    palette::TEAL,
                );
                let best_txt = if act.best_scenario.is_empty() {
                    format_compact_number(act.best_score)
                } else {
                    format!(
                        "{}（{}）",
                        format_compact_number(act.best_score),
                        truncate_str(&act.best_scenario, 18)
                    )
                };
                let body = match lang {
                    UiLang::Zh => format!(
                        "近 7 天 {} 局 · 涉及 {} 个项目 · 最高 {} · 未计入遥测统计",
                        act.runs_7d, act.scenarios, best_txt
                    ),
                    UiLang::En => format!(
                        "{} runs in 7d · {} scenarios · best {} · excluded from telemetry stats",
                        act.runs_7d, act.scenarios, best_txt
                    ),
                };
                ui.label(
                    RichText::new(body)
                        .size(type_scale::FOOTNOTE)
                        .color(palette::TEXT_SECONDARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .small_button(tr(lang, "在历史记录中查看 →", "View in History →"))
                        .clicked()
                    {
                        actions.go_history = true;
                    }
                    if !act.latest_label.is_empty() {
                        ui.label(
                            RichText::new(format!(
                                "{} {}",
                                tr(lang, "最近", "Latest"),
                                act.latest_label
                            ))
                            .size(type_scale::FOOTNOTE)
                            .color(palette::TEXT_MUTED),
                        );
                    }
                });
            });
        });
        ui.add_space(10.0);
    }
}
