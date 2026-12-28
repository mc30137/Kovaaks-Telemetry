//! 时间周期、项目和自定义日期筛选。
use super::*;

pub(super) fn render_filters(
    ui: &mut egui::Ui,
    lang: UiLang,
    sessions: &[SessionSummaryEntry],
    selected_session_path: Option<&Path>,
    today_days: i64,
    rating_state: &mut RatingUiState,
    actions: &mut PageNavActions,
) {
    // 第一行筛选栏：时间周期胶囊 + 训练项目下拉筛选
    let run_unit = tr(lang, "局", " runs");
    let date_filtered_only = filter_rating_sessions(
        sessions,
        rating_state.scope,
        &rating_state.custom_start,
        &rating_state.custom_end,
        None,
        today_days,
    );
    let owned_for_scenarios: Vec<SessionSummaryEntry> =
        date_filtered_only.iter().map(|s| (*s).clone()).collect();
    let scenarios_in_scope = collect_available_scenarios_by_recency(&owned_for_scenarios);

    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(tr(lang, "评估周期:", "Period:"))
                .size(12.0)
                .color(palette::TEXT_SECONDARY),
        );
        render_segmented_pill_bar(
            ui,
            &mut rating_state.scope,
            &[
                (RatingTimeScope::SingleSession, tr(lang, "单局", "Run")),
                (RatingTimeScope::Day, tr(lang, "一天", "1D")),
                (RatingTimeScope::Week, tr(lang, "一周", "7D")),
                (RatingTimeScope::Month, tr(lang, "一个月", "30D")),
                (RatingTimeScope::Custom, tr(lang, "自定义", "Custom")),
                (RatingTimeScope::AllTime, tr(lang, "全部时间", "All Time")),
            ],
        );
        // ComboBox 的内部 Frame 不会带着外部标签一起换行。
        // 整组预留 230pt 下拉框和标签，防止撑宽后续结论卡。
        if ui.available_size_before_wrap().x < 310.0 {
            ui.end_row();
        } else {
            ui.add_space(8.0);
        }
        ui.label(
            RichText::new(tr(lang, "训练项目:", "Scenario:"))
                .size(12.0)
                .color(palette::TEXT_SECONDARY),
        );
        let cur_scen_text = match rating_state.selected_scenario.as_deref() {
            Some(scen) => {
                let cnt = scenarios_in_scope
                    .iter()
                    .find(|(n, _)| n.trim() == scen.trim())
                    .map(|(_, c)| *c)
                    .unwrap_or(0);
                format!("{} ({}{})", truncate_str(scen, 24), cnt, run_unit)
            }
            None => format!(
                "{} ({}{})",
                tr(lang, "全部项目", "All Scenarios"),
                date_filtered_only.len(),
                run_unit
            ),
        };
        let prev_scen = rating_state.selected_scenario.clone();
        egui::ComboBox::from_id_source("rating_scenario_combo")
            .selected_text(cur_scen_text)
            .width(ui.available_size_before_wrap().x.clamp(100.0, 230.0))
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut rating_state.selected_scenario,
                    None,
                    format!(
                        "{} ({}{})",
                        tr(lang, "全部项目", "All Scenarios"),
                        date_filtered_only.len(),
                        run_unit
                    ),
                );
                for (scen, cnt) in &scenarios_in_scope {
                    ui.selectable_value(
                        &mut rating_state.selected_scenario,
                        Some(scen.clone()),
                        format!("{} ({}{})", scen, cnt, run_unit),
                    );
                }
            });
        // 单局模式下若切换了项目且当前选中对局不属于新项目，自动切换至该项目最新一局
        if rating_state.scope == RatingTimeScope::SingleSession
            && rating_state.selected_scenario != prev_scen
        {
            if let Some(ref scen) = rating_state.selected_scenario {
                let cur_matches = selected_session_path
                    .and_then(|sel| sessions.iter().find(|s| s.path == sel))
                    .is_some_and(|s| {
                        is_rating_eligible_summary(s) && s.scenario_name.trim() == scen.trim()
                    });
                if !cur_matches {
                    if let Some(first_hit) = sessions.iter().find(|s| {
                        is_rating_eligible_summary(s) && s.scenario_name.trim() == scen.trim()
                    }) {
                        actions.select_session_path = Some(first_hit.path.clone());
                    }
                }
            }
        }
    });

    // 自定义日期范围输入框（首次切换自动填入近 7 天，格式非法红字提示并安全回退）
    if rating_state.scope == RatingTimeScope::Custom {
        if rating_state.custom_start.is_empty() {
            rating_state.custom_start = format_day_key(today_days - 6);
        }
        if rating_state.custom_end.is_empty() {
            rating_state.custom_end = format_day_key(today_days);
        }
        let start_ok = parse_ymd_days(&rating_state.custom_start).is_some();
        let end_ok = parse_ymd_days(&rating_state.custom_end).is_some();
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr(lang, "自定义区间 从", "Custom Range From"))
                    .size(11.5)
                    .color(palette::TEXT_SECONDARY),
            );
            ui.add(
                egui::TextEdit::singleline(&mut rating_state.custom_start)
                    .desired_width(92.0)
                    .hint_text("YYYY-MM-DD")
                    .text_color(if start_ok {
                        palette::TEXT_PRIMARY
                    } else {
                        palette::RED
                    }),
            );
            ui.label(
                RichText::new(tr(lang, "至", "To"))
                    .size(11.5)
                    .color(palette::TEXT_SECONDARY),
            );
            ui.add(
                egui::TextEdit::singleline(&mut rating_state.custom_end)
                    .desired_width(92.0)
                    .hint_text("YYYY-MM-DD")
                    .text_color(if end_ok {
                        palette::TEXT_PRIMARY
                    } else {
                        palette::RED
                    }),
            );
            if !start_ok || !end_ok {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "日期格式需为 YYYY-MM-DD（暂按近 7 天统计）",
                        "Use YYYY-MM-DD (falling back to 7D)",
                    ))
                    .size(11.0)
                    .color(palette::RED),
                );
            }
        });
    }
}
