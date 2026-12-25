//! 教练会话队列单行渲染。只更改勾选、确认弹窗意图及测试坐标。
use super::*;

pub(super) struct RowControls<'a> {
    pub(super) selected_keys: &'a mut BTreeSet<String>,
    pub(super) pending_delete_confirm: &'a mut Option<DeleteConfirmState>,
    pub(super) pending_tier3_confirm: &'a mut Option<Tier3ConfirmState>,
    #[cfg(test)]
    pub(super) last_full_replay_btn_rect: &'a mut Option<egui::Rect>,
    #[cfg(test)]
    pub(super) last_row_body_rect: &'a mut Option<egui::Rect>,
}

pub(super) fn render_row(
    ui: &mut egui::Ui,
    lang: UiLang,
    entry: &SessionSummaryEntry,
    ledger: &CoachSessionIndex<'_>,
    controls: RowControls<'_>,
) {
    let RowControls {
        selected_keys,
        pending_delete_confirm,
        pending_tier3_confirm,
        #[cfg(test)]
        last_full_replay_btn_rect,
        #[cfg(test)]
        last_row_body_rect,
    } = controls;
    let key = canonical_session_key(entry);
    let (status, analyzed_rec) = ledger.status_and_note(entry);
    let mut checked = selected_keys.contains(&key);

    let stripe_col = match status {
        CoachSessionStatus::Analyzed => palette::GREEN,
        CoachSessionStatus::Exported => palette::chart_secondary(),
        CoachSessionStatus::NotExported if checked => palette::accent(),
        CoachSessionStatus::NotExported => palette::TEXT_MUTED,
    };
    let bg = if checked {
        palette::BG_RAISED
    } else {
        palette::BG_CARD
    };
    let border = if checked {
        palette::border_accent()
    } else {
        palette::BORDER_SUBTLE
    };

    // 注意：不要在整行 Frame 上后置 interact(Sense::click())，
    // 否则 egui 0.28 会把整行点击层压在行内按钮之上，彻底吞掉「导出完整回放」点击。
    let frame_out = egui::Frame::none()
        .fill(bg)
        .stroke(Stroke::new(1., border))
        .rounding(crate::gui::widgets::CARD_ROUNDING)
        .inner_margin(Margin {
            left: 11.0,
            right: 9.0,
            top: 7.0,
            bottom: 7.0,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            let mut row_body_clicked = false;
            // 第 1 行：复选框 + 场景名 + 右侧状态胶囊
            ui.horizontal(|ui| {
                if ui.checkbox(&mut checked, "").changed() {
                    if checked {
                        selected_keys.insert(key.clone());
                    } else {
                        selected_keys.remove(&key);
                    }
                }
                let title_resp = ui.add(
                    egui::Label::new(
                        RichText::new(truncate_str(
                            &entry.scenario_name,
                            24,
                        ))
                        .size(12.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                    )
                    .sense(Sense::click()),
                );
                if title_resp.clicked() {
                    row_body_clicked = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    render_mini_pill(
                        ui,
                        status.label_i18n(lang),
                        stripe_col,
                    );
                    if entry.had_pause {
                        render_mini_pill(ui, tr(lang, "含暂停", "Paused"), palette::AMBER);
                    } else if entry.is_incomplete {
                        let inc_resp = ui.label(
                            RichText::new(tr(lang, "不完整", "Incomplete"))
                                .size(type_scale::FOOTNOTE)
                                .bold()
                                .color(palette::AMBER),
                        );
                        inc_resp.on_hover_text(tr(
                            lang,
                            "该局逐帧记录不完整，导出给 AI 时会自动跳过以避免被判为数据损坏。",
                            "Frame telemetry is incomplete; auto-skipped during AI export to avoid misdiagnosis.",
                        ));
                    }
                });
            });

            // 第 2 行：类别圆点 + 客观成绩摘要（可点击切换勾选）
            let metrics_label_resp = ui
                .horizontal(|ui| {
                    let (dot_rect, _) = ui.allocate_exact_size(
                        Vec2::new(7.0, 14.0),
                        Sense::hover(),
                    );
                    ui.painter().circle_filled(
                        dot_rect.center(),
                        3.0,
                        category_accent_color(entry.category),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "Score {:.0}  ·  Acc {:.1}%  ·  Kills {}",
                                entry.official_score,
                                entry.accuracy_pct,
                                entry.kills_total
                            ))
                            .size(type_scale::CAPTION)
                            .color(palette::TEXT_SECONDARY),
                        )
                        .sense(Sense::click()),
                    )
                })
                .inner;
            #[cfg(test)]
            if last_row_body_rect.is_none() {
                *last_row_body_rect = Some(metrics_label_resp.rect);
            }
            if metrics_label_resp.clicked() {
                row_body_clicked = true;
            }

            // 第 3 行：左侧时间 + 右侧「导出完整回放」独立按钮
            ui.horizontal(|ui| {
                let date_resp = ui.add(
                    egui::Label::new(
                        RichText::new(&entry.date_label)
                            .size(type_scale::FOOTNOTE)
                            .color(palette::TEXT_MUTED),
                    )
                    .sense(Sense::click()),
                );
                if date_resp.clicked() {
                    row_body_clicked = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let del_btn = egui::Button::new(
                        RichText::new(tr(lang, "删除", "Delete"))
                            .size(type_scale::FOOTNOTE)
                            .color(palette::RED),
                    )
                    .fill(palette::BG_CARD_ALT)
                    .stroke(Stroke::new(
                        1.0,
                        palette::tint(palette::RED, 140),
                    ))
                    .rounding(Rounding::same(6.0));
                    if ui
                        .add(del_btn)
                        .on_hover_text(tr(
                            lang,
                            "永久删除本局原始记录、回放侧车及已导出副本",
                            "Permanently delete this session JSON, replay sidecar, and exported copy",
                        ))
                        .clicked()
                    {
                        *pending_delete_confirm =
                            Some(DeleteConfirmState {
                                items: vec![DeleteConfirmItem {
                                    key: key.clone(),
                                    path: entry.path.clone(),
                                    scenario_name: entry
                                        .scenario_name
                                        .clone(),
                                    date_label: entry.date_label.clone(),
                                    is_incomplete: entry.is_incomplete,
                                }],
                            });
                    }
                    ui.add_space(4.0);
                    let t3_btn = egui::Button::new(
                        RichText::new(tr(
                            lang,
                            "导出完整回放",
                            "Full Replay",
                        ))
                        .size(type_scale::FOOTNOTE)
                        .bold()
                        .color(palette::VIOLET),
                    )
                    .fill(palette::BG_CARD_ALT)
                    .stroke(Stroke::new(
                        1.0,
                        palette::tint(palette::VIOLET, 191),
                    ))
                    .rounding(Rounding::same(6.0));
                    let t3_resp = ui.add(t3_btn).on_hover_text(tr(
                        lang,
                        "导出本局完整回放（三档：全程 10Hz 连续靶面轨迹 + 125Hz 侧车），点击查看预估 Token 与导出目标确认弹窗",
                        "Export single-run full replay (Tier 3: 10Hz target-plane trajectory + 125Hz sidecar) with token & target confirmation",
                    ));
                    #[cfg(test)]
                    if last_full_replay_btn_rect.is_none() {
                        *last_full_replay_btn_rect =
                            Some(t3_resp.rect);
                    }
                    if t3_resp.clicked() {
                        *pending_tier3_confirm = Some(
                            estimate_session_tier_tokens(entry),
                        );
                    }
                });
            });

            // 可选第 4 行：已分析摘要提示
            if let Some(rec) = analyzed_rec {
                let mut note_parts = Vec::new();
                if !rec.analyzed_at.is_empty() {
                    note_parts.push(rec.analyzed_at.clone());
                }
                if !rec.summary.is_empty() {
                    note_parts.push(rec.summary.clone());
                }
                if !note_parts.is_empty() {
                    ui.label(
                        RichText::new(truncate_str(
                            &note_parts.join(" · "),
                            42,
                        ))
                        .size(type_scale::FOOTNOTE)
                        .color(palette::GREEN),
                    );
                }
            }

            let _ = metrics_label_resp.on_hover_text({
                let base = format!(
                    "{}\n{}  ·  {}",
                    entry.scenario_name,
                    entry.date_label,
                    entry.file_name
                );
                if let Some(rec) = analyzed_rec {
                    if !rec.summary.is_empty() {
                        format!("{base}\n{}: {}", tr(lang, "教练摘要", "Summary"), rec.summary)
                    } else {
                        base
                    }
                } else {
                    base
                }
            });

            row_body_clicked
        });

    // 左侧 3px 状态色条
    crate::gui::widgets::paint_left_accent_bar(ui, frame_out.response.rect, stripe_col);

    if frame_out.inner {
        if selected_keys.contains(&key) {
            selected_keys.remove(&key);
        } else {
            selected_keys.insert(key);
        }
    }
    ui.add_space(5.0);
}
