//! 教练工作台四格只读统计卡。
use super::*;

pub(super) struct QueueCounts {
    pub(super) total_pool: usize,
    pub(super) count_unexported: usize,
    pub(super) count_exported: usize,
    pub(super) count_analyzed: usize,
    pub(super) selected_len: usize,
}

pub(super) fn render_queue_kpis(
    ui: &mut egui::Ui,
    lang: UiLang,
    avail_w: f32,
    counts: QueueCounts,
) {
    let QueueCounts {
        total_pool,
        count_unexported,
        count_exported,
        count_analyzed,
        selected_len,
    } = counts;
    // ---- 2.2 四格状态 KPI 总览带 ----
    let draw_kpi_tile =
        |ui: &mut egui::Ui, title: &str, value: usize, color: Color32, hint: &str| {
            show_card_compact(ui, |ui| {
                // 定高下限：四格 KPI 在窄窗 / 1.35x 字体缩放下保持等高，底边不参差
                ui.set_min_height(58.0);
                ui.label(
                    RichText::new(title)
                        .size(type_scale::CAPTION)
                        .color(palette::TEXT_SECONDARY),
                );
                ui.add_space(2.0);
                ui.label(
                    RichText::new(value.to_string())
                        .size(20.0)
                        .bold()
                        .color(color),
                );
                ui.label(
                    RichText::new(hint)
                        .size(type_scale::FOOTNOTE)
                        .color(palette::TEXT_MUTED),
                );
            });
        };

    let pending_hint = match lang {
        UiLang::Zh => format!("有效对局共 {total_pool} 局"),
        UiLang::En => format!("of {total_pool} valid runs"),
    };
    let exported_hint = tr(lang, "等待本地 Agent 复盘", "Awaiting local review");
    let analyzed_hint = tr(lang, "已写入教练分析账本", "Logged in coach state");
    let selected_hint = if selected_len > 0 {
        tr(lang, "可用于右侧批量导出", "Ready for batch export")
    } else {
        tr(lang, "在左侧勾选特定对局", "Check runs on the left")
    };

    if avail_w >= 640.0 {
        ui.columns(4, |cols| {
            draw_kpi_tile(
                &mut cols[0],
                tr(lang, "待导出", "Pending"),
                count_unexported,
                if count_unexported > 0 {
                    palette::AMBER
                } else {
                    palette::TEXT_SECONDARY
                },
                &pending_hint,
            );
            draw_kpi_tile(
                &mut cols[1],
                tr(lang, "已导出", "Exported"),
                count_exported,
                palette::chart_secondary(),
                exported_hint,
            );
            draw_kpi_tile(
                &mut cols[2],
                tr(lang, "已分析", "Analyzed"),
                count_analyzed,
                palette::GREEN,
                analyzed_hint,
            );
            draw_kpi_tile(
                &mut cols[3],
                tr(lang, "当前勾选", "Selected"),
                selected_len,
                if selected_len > 0 {
                    palette::accent()
                } else {
                    palette::TEXT_MUTED
                },
                selected_hint,
            );
        });
    } else {
        ui.columns(2, |cols| {
            draw_kpi_tile(
                &mut cols[0],
                tr(lang, "待导出", "Pending"),
                count_unexported,
                if count_unexported > 0 {
                    palette::AMBER
                } else {
                    palette::TEXT_SECONDARY
                },
                &pending_hint,
            );
            draw_kpi_tile(
                &mut cols[1],
                tr(lang, "已导出", "Exported"),
                count_exported,
                palette::chart_secondary(),
                exported_hint,
            );
        });
        ui.add_space(8.0);
        ui.columns(2, |cols| {
            draw_kpi_tile(
                &mut cols[0],
                tr(lang, "已分析", "Analyzed"),
                count_analyzed,
                palette::GREEN,
                analyzed_hint,
            );
            draw_kpi_tile(
                &mut cols[1],
                tr(lang, "当前勾选", "Selected"),
                selected_len,
                if selected_len > 0 {
                    palette::accent()
                } else {
                    palette::TEXT_MUTED
                },
                selected_hint,
            );
        });
    }
}

/// 选中项预览；所有导出操作仍由页面控制器处理。
pub(super) fn render_selection_preview(
    ui: &mut egui::Ui,
    lang: UiLang,
    selected_entries: &[&SessionSummaryEntry],
    selected_keys: &mut BTreeSet<String>,
    batch_replay_tier: AiReplayDetailTier,
) {
    let selected_len = selected_entries.len();
    // ---- 2.7 底部语境卡片：已选预览队列 OR 工作流与状态图例 ----
    if selected_len > 0 {
        show_card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(match lang {
                        UiLang::Zh => {
                            format!("已勾选待导出对局（{selected_len} 局）")
                        }
                        UiLang::En => {
                            format!("Selected for Export ({selected_len})")
                        }
                    })
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .small_button(tr(lang, "清空勾选", "Clear Selection"))
                        .clicked()
                    {
                        selected_keys.clear();
                    }
                });
            });
            ui.add_space(4.0);
            // 预览栏口径行：明确「本次导出用哪一档 + 原始数据不动」，避免勾选后对体量无预期
            ui.label(
                RichText::new(match lang {
                    UiLang::Zh => format!(
                        "预览 · 将按 {} 导出瘦身副本（原始 output/sessions/ 完整保留）",
                        batch_replay_tier.label_i18n(lang)
                    ),
                    UiLang::En => format!(
                        "Preview · exports tier-compacted copies as {} (raw output/sessions/ kept intact)",
                        batch_replay_tier.label_i18n(lang)
                    ),
                })
                .size(type_scale::FOOTNOTE)
                .color(palette::TEXT_MUTED),
            );
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                for entry in selected_entries.iter().take(8) {
                    let chip_txt = format!(
                        "{} · {} · {:.0}",
                        truncate_str(&entry.scenario_name, 20),
                        entry.date_label,
                        entry.official_score
                    );
                    render_mini_pill(ui, &chip_txt, palette::accent());
                }
                if selected_len > 8 {
                    let rest = selected_len - 8;
                    let more_txt = match lang {
                        UiLang::Zh => format!("+ 其余 {rest} 局"),
                        UiLang::En => format!("+ {rest} more"),
                    };
                    render_mini_pill(ui, &more_txt, palette::TEXT_SECONDARY);
                }
            });
        });
    } else {
        show_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(tr(lang, "工作流与状态图例", "Workflow & Status Legend"))
                        .size(type_scale::SECTION_TITLE)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    render_mini_pill(
                        ui,
                        tr(lang, "已分析（翠绿）", "Analyzed (Green)"),
                        palette::GREEN,
                    );
                    render_mini_pill(
                        ui,
                        tr(lang, "已导出（青蓝）", "Exported (Sky)"),
                        palette::chart_secondary(),
                    );
                    render_mini_pill(
                        ui,
                        tr(lang, "未导出（深灰）", "Pending (Gray)"),
                        palette::TEXT_MUTED,
                    );
                });
            });
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(tr(
                        lang,
                        "① 在左侧筛选或勾选要复盘的对局（单局需全程 10Hz 轨迹时点行内「导出完整回放」） → ② 选择档位并一键导出给本地 Agent 或网页端 AI → ③ 复盘后点「刷新状态」同步翠绿「已分析」与今日练习清单。",
                        "1) Filter or check runs on the left (use per-row Full Replay for 10Hz trajectories) → 2) Pick a tier and export for Local Agent or Web AI → 3) Click Refresh after review to sync Analyzed status and Daily Playlist.",
                    ))
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_SECONDARY),
                )
                .wrap(),
            );
        });
    }
}
