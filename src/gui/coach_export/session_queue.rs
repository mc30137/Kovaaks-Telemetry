//! AI 教练会话队列：本帧过滤快照及勾选操作，确认与磁盘读写仍由页面控制器负责。
use super::*;

pub(super) struct QueueSnapshot<'a> {
    pub(super) sessions: &'a [&'a SessionSummaryEntry],
    pub(super) available_dates: &'a [(String, usize)],
    pub(super) filtered_entries: &'a [&'a SessionSummaryEntry],
    pub(super) selected_len: usize,
    pub(super) has_active_filter: bool,
    pub(super) ledger: &'a CoachSessionIndex<'a>,
}

pub(super) struct QueueControls<'a> {
    pub(super) search_query: &'a mut String,
    pub(super) status_filter: &'a mut Option<CoachSessionStatus>,
    pub(super) date_filter: &'a mut Option<String>,
    pub(super) category_filter: &'a mut Option<ScenarioCategory>,
    pub(super) exclude_synthetic_empty: &'a mut bool,
    pub(super) selected_keys: &'a mut BTreeSet<String>,
    pub(super) pending_delete_confirm: &'a mut Option<DeleteConfirmState>,
    pub(super) pending_tier3_confirm: &'a mut Option<Tier3ConfirmState>,
    pub(super) feedback: &'a mut Option<(bool, String)>,
    #[cfg(test)]
    pub(super) last_full_replay_btn_rect: &'a mut Option<egui::Rect>,
    #[cfg(test)]
    pub(super) last_row_body_rect: &'a mut Option<egui::Rect>,
}

pub(super) fn render_queue(
    ctx: &egui::Context,
    lang: UiLang,
    snapshot: QueueSnapshot<'_>,
    controls: QueueControls<'_>,
    compact: bool,
) -> bool {
    let QueueSnapshot {
        sessions,
        available_dates,
        filtered_entries,
        selected_len,
        has_active_filter,
        ledger,
    } = snapshot;
    let QueueControls {
        search_query,
        status_filter,
        date_filter,
        category_filter,
        exclude_synthetic_empty,
        selected_keys,
        pending_delete_confirm,
        pending_tier3_confirm,
        feedback,
        #[cfg(test)]
        last_full_replay_btn_rect,
        #[cfg(test)]
        last_row_body_rect,
    } = controls;
    let mut refresh_requested = false;
    let content = |ui: &mut egui::Ui| {
            // 队列边栏右缘 1px 极细发丝分隔线，仅宽窗仍为侧栏。
            if !compact {
                crate::gui::widgets::paint_panel_edge_hairline(ui, false, Vec2::splat(12.0));
            }
            // 标题与刷新状态按钮
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, "对局导出列表", "Session Queue"))
                        .size(type_scale::PAGE_TITLE)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .small_button(
                            RichText::new(tr(lang, "刷新", "Refresh"))
                                .color(palette::TEXT_PRIMARY),
                        )
                        .clicked()
                    {
                        refresh_requested = true;
                        *feedback = Some((
                            false,
                            tr(
                                lang,
                                "已重新读取 state/coach_state.json 与已导出文件列表。",
                                "Reloaded state/coach_state.json and exported files.",
                            )
                            .to_string(),
                        ));
                    }
                });
            });

            ui.add_space(8.0);

            // 搜索框（非空时右侧附带快捷清空按钮）
            ui.horizontal(|ui| {
                let clear_w = if search_query.is_empty() {
                    0.0
                } else {
                    24.0
                };
                let edit_w = (ui.available_width() - clear_w).max(120.0);
                ui.add_sized(
                    [edit_w, 26.0],
                    egui::TextEdit::singleline(search_query).hint_text(tr(
                        lang,
                        "搜索场景名 / 日期 / 文件名...",
                        "Search scenario / date / file...",
                    )),
                );
                if !search_query.is_empty()
                    && ui
                        .small_button("×")
                        .on_hover_text(tr(lang, "清空搜索", "Clear search"))
                        .clicked()
                {
                    search_query.clear();
                }
            });

            ui.add_space(6.0);

            // 状态分段胶囊筛选栏
            let mut status_opt: usize = match *status_filter {
                None => 0,
                Some(CoachSessionStatus::NotExported) => 1,
                Some(CoachSessionStatus::Exported) => 2,
                Some(CoachSessionStatus::Analyzed) => 3,
            };
            if render_segmented_pill_bar(
                ui,
                &mut status_opt,
                &[
                    (0, tr(lang, "全部", "All")),
                    (1, tr(lang, "待导出", "Pending")),
                    (2, tr(lang, "已导出", "Exported")),
                    (3, tr(lang, "已分析", "Analyzed")),
                ],
            ) {
                *status_filter = match status_opt {
                    1 => Some(CoachSessionStatus::NotExported),
                    2 => Some(CoachSessionStatus::Exported),
                    3 => Some(CoachSessionStatus::Analyzed),
                    _ => None,
                };
            }

            ui.add_space(6.0);

            // 日期 + 项目类型双列下拉筛选
            ui.columns(2, |cols| {
                let col_w0 = cols[0].available_width().max(90.0);
                egui::ComboBox::from_id_source("coach_page_date_filter")
                    .selected_text(match date_filter.as_deref() {
                        Some(d) => d.to_string(),
                        None => tr(lang, "全部日期", "All Dates").to_string(),
                    })
                    .width(col_w0)
                    .show_ui(&mut cols[0], |ui| {
                        ui.selectable_value(
                            date_filter,
                            None,
                            tr(lang, "全部日期", "All Dates"),
                        );
                        for (day, cnt) in available_dates {
                            ui.selectable_value(
                                date_filter,
                                Some(day.clone()),
                                format!("{} ({})", day, cnt),
                            );
                        }
                    });

                let col_w1 = cols[1].available_width().max(90.0);
                egui::ComboBox::from_id_source("coach_page_cat_filter")
                    .selected_text(match *category_filter {
                        Some(c) => c.label_i18n(lang),
                        None => tr(lang, "全部类型", "All Types"),
                    })
                    .width(col_w1)
                    .show_ui(&mut cols[1], |ui| {
                        ui.selectable_value(
                            category_filter,
                            None,
                            tr(lang, "全部类型", "All Types"),
                        );
                        for c in ScenarioCategory::ALL {
                            ui.selectable_value(
                                category_filter,
                                Some(c),
                                c.label_i18n(lang),
                            );
                        }
                    });
            });

            ui.add_space(4.0);

            // 排除空局开关 + 一键重置筛选
            ui.horizontal(|ui| {
                ui.checkbox(
                    exclude_synthetic_empty,
                    tr(lang, "排除空局与合成数据", "Exclude empty & synthetic"),
                );
                if has_active_filter {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button(
                                RichText::new(tr(lang, "重置筛选", "Reset"))
                                    .size(type_scale::FOOTNOTE)
                                    .color(palette::AMBER),
                            )
                            .clicked()
                        {
                            search_query.clear();
                            *status_filter = None;
                            *date_filter = None;
                            *category_filter = None;
                        }
                    });
                }
            });

            ui.add_space(6.0);

            // 批量勾选控制条
            egui::Frame::none()
                .fill(palette::BG_CARD_ALT)
                .stroke(Stroke::NONE)
                .rounding(crate::gui::widgets::INSET_ROUNDING)
                .inner_margin(Margin::symmetric(8.0, 6.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(match lang {
                                UiLang::Zh => format!("匹配 {} 局", filtered_entries.len()),
                                UiLang::En => format!("{} shown", filtered_entries.len()),
                            })
                            .size(type_scale::CAPTION)
                            .color(palette::TEXT_SECONDARY),
                        );
                        ui.label(
                            RichText::new("•")
                                .size(type_scale::CAPTION)
                                .color(palette::TEXT_MUTED),
                        );
                        ui.label(
                            RichText::new(match lang {
                                UiLang::Zh => format!("已选 {} 局", selected_len),
                                UiLang::En => format!("{} selected", selected_len),
                            })
                            .size(type_scale::CAPTION)
                            .bold()
                            .color(if selected_len > 0 {
                                palette::accent()
                            } else {
                                palette::TEXT_SECONDARY
                            }),
                        );
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .small_button(tr(lang, "全选当前", "Select All"))
                            .clicked()
                        {
                            for e in filtered_entries {
                                if !e.is_incomplete && !e.had_pause {
                                    selected_keys.insert(canonical_session_key(e));
                                }
                            }
                        }
                        if ui
                            .small_button(tr(lang, "选未导出", "Unexported"))
                            .clicked()
                        {
                            for e in filtered_entries {
                                if ledger.is_pending(e) {
                                    selected_keys.insert(canonical_session_key(e));
                                }
                            }
                        }
                        if ui
                            .add_enabled(
                                selected_len > 0,
                                egui::Button::new(
                                    RichText::new(tr(lang, "清空", "Clear"))
                                        .size(type_scale::CAPTION),
                                )
                                .small(),
                            )
                            .clicked()
                        {
                            selected_keys.clear();
                        }
                        if ui
                            .add_enabled(
                                selected_len > 0,
                                egui::Button::new(
                                    RichText::new(tr(lang, "删除所选", "Delete Selected"))
                                        .size(type_scale::CAPTION)
                                        .color(if selected_len > 0 {
                                            palette::RED
                                        } else {
                                            palette::TEXT_MUTED
                                        }),
                                )
                                .small(),
                            )
                            .on_hover_text(tr(
                                lang,
                                "永久删除当前勾选的对局原始记录、回放侧车及已导出副本",
                                "Permanently delete selected session JSONs, replay sidecars, and exported copies",
                            ))
                            .clicked()
                        {
                            let items: Vec<DeleteConfirmItem> = sessions
                                .iter()
                                .filter(|e| selected_keys.contains(&canonical_session_key(e)))
                                .map(|e| DeleteConfirmItem {
                                    key: canonical_session_key(e),
                                    path: e.path.clone(),
                                    scenario_name: e.scenario_name.clone(),
                                    date_label: e.date_label.clone(),
                                    is_incomplete: e.is_incomplete,
                                })
                                .collect();
                            if !items.is_empty() {
                                *pending_delete_confirm = Some(DeleteConfirmState { items });
                            }
                        }
                    });
                });

            ui.add_space(6.0);

            // 可滚动对局卡片列表（撑满左侧边栏剩余高度）
            egui::ScrollArea::vertical()
                .id_source("coach_export_sessions_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if filtered_entries.is_empty() {
                        ui.add_space(28.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new(tr(
                                    lang,
                                    "当前筛选条件下没有对局数据。",
                                    "No sessions match the current filters.",
                                ))
                                .size(type_scale::BODY)
                                .color(palette::TEXT_MUTED),
                            );
                        });
                        return;
                    }

                    for entry in filtered_entries {
                        queue_row::render_row(
                            ui, lang, entry, ledger,
                            queue_row::RowControls {
                                selected_keys,
                                pending_delete_confirm,
                                pending_tier3_confirm,
                                #[cfg(test)]
                                last_full_replay_btn_rect,
                                #[cfg(test)]
                                last_row_body_rect,
                            },
                        );
                    }
                });
        };
    let frame = egui::Frame::none()
        .fill(palette::BG_DOCK)
        .stroke(Stroke::NONE)
        .inner_margin(Margin::symmetric(12.0, 12.0));
    if compact {
        egui::CentralPanel::default().frame(frame).show(ctx, content);
    } else {
        egui::SidePanel::left("ai_coach_sessions_sidebar")
            .resizable(true).default_width(304.0).min_width(276.0).max_width(480.0)
            .frame(frame).show(ctx, content);
    }
    refresh_requested
}
