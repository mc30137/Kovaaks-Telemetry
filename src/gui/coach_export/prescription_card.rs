//! 处方歌单展示。查看复盘只返回路径，由页面负责切换；打开歌单沿用既有系统文件定位入口。
use super::{evaluate_prescription_progress, AiTrainingPrescription};
use crate::gui::{
    data::SessionSummaryEntry,
    i18n::{tr, UiLang},
    settings::open_folder_or_select_file,
    theme::{palette, RichTextExt},
    widgets::{render_mini_pill, show_card, show_inset},
};
use eframe::egui::{self, Align, Layout, Margin, RichText, Rounding, Sense, Vec2};
use std::path::{Path, PathBuf};

/// 渲染弹窗顶部的「📋 AI 教练今日处方歌单与自动打卡进度」卡片；若点击查看最新对局复盘则返还路径
pub(crate) fn render_active_prescription_card(
    ui: &mut egui::Ui,
    rx: &AiTrainingPrescription,
    sessions: &[SessionSummaryEntry],
    lang: UiLang,
) -> Option<PathBuf> {
    let mut open_session_path: Option<PathBuf> = None;
    let progress_list = evaluate_prescription_progress(rx, sessions);
    let total_runs: u32 = rx.items.iter().map(|i| i.target_runs).sum();
    let done_runs: u32 = progress_list
        .iter()
        .map(|p| p.completed_runs.min(p.target_runs))
        .sum();
    let all_done = !progress_list.is_empty() && progress_list.iter().all(|p| p.is_done);

    let card_resp = show_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "📋 AI 教练今日练习清单",
                    "📋 AI Coach Daily Playlist",
                ))
                .size(14.5)
                .bold()
                .color(palette::TEXT_PRIMARY),
            );
            if !rx.playlist_name.is_empty() {
                render_mini_pill(
                    ui,
                    &format!("{}.json", rx.playlist_name),
                    palette::chart_secondary(),
                );
            }
            let (prog_text, prog_col) = if all_done {
                (
                    tr(
                        lang,
                        "🎉 今日练习局数已完成！",
                        "🎉 Daily run count reached!",
                    )
                    .to_string(),
                    palette::GREEN,
                )
            } else {
                (
                    match lang {
                        UiLang::Zh => format!("已完成 {done_runs} / {total_runs} 局"),
                        UiLang::En => format!("{done_runs} / {total_runs} runs done"),
                    },
                    if done_runs > 0 {
                        palette::AMBER
                    } else {
                        palette::accent()
                    },
                )
            };
            render_mini_pill(ui, &prog_text, prog_col);

            if !rx.playlist_file_path.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .small_button(tr(lang, "📂 打开练习清单文件", "📂 Open Playlist File"))
                        .clicked()
                    {
                        let playlist_path = Path::new(&rx.playlist_file_path);
                        let parent_dir = playlist_path.parent().unwrap_or(playlist_path);
                        let _ = open_folder_or_select_file(parent_dir, Some(playlist_path));
                    }
                });
            }
        });

        if !rx.diagnosis_focus.is_empty() {
            ui.add_space(3.0);
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "🎯 {}：{}",
                        tr(lang, "本轮训练重点", "Training Focus"),
                        rx.diagnosis_focus
                    ))
                    .size(12.0)
                    .color(palette::TEXT_SECONDARY),
                )
                .wrap(),
            );
        }

        if total_runs > 0 {
            ui.add_space(6.0);
            let frac = (done_runs as f32 / total_runs as f32).clamp(0.0, 1.0);
            let bar_col = if all_done {
                palette::GREEN
            } else if done_runs > 0 {
                palette::AMBER
            } else {
                palette::accent()
            };
            let (bar_rect, _) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), 5.0),
                Sense::hover(),
            );
            ui.painter()
                .rect_filled(bar_rect, Rounding::same(2.5), palette::BG_ROOT);
            if frac > 0.0 {
                let fill_rect = egui::Rect::from_min_size(
                    bar_rect.min,
                    Vec2::new((bar_rect.width() * frac).max(5.0), bar_rect.height()),
                );
                ui.painter()
                    .rect_filled(fill_rect, Rounding::same(2.5), bar_col);
            }
        }

        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .id_source("coach_modal_prescription_scroll")
            .max_height(280.0)
            .show(ui, |ui| {
                for (idx, (item, prog)) in rx.items.iter().zip(progress_list.iter()).enumerate() {
                    let status_col = if prog.is_done {
                        palette::GREEN
                    } else if prog.completed_runs > 0 {
                        palette::AMBER
                    } else {
                        palette::accent()
                    };
                    let resp = show_inset(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let badge = if prog.is_done {
                                match lang {
                                    UiLang::Zh => {
                                        format!("✅ {}/{} 局", prog.completed_runs, prog.target_runs)
                                    }
                                    UiLang::En => {
                                        format!("✅ {}/{} runs", prog.completed_runs, prog.target_runs)
                                    }
                                }
                            } else {
                                match lang {
                                    UiLang::Zh => {
                                        format!("⏳ {}/{} 局", prog.completed_runs, prog.target_runs)
                                    }
                                    UiLang::En => {
                                        format!("⏳ {}/{} runs", prog.completed_runs, prog.target_runs)
                                    }
                                }
                            };
                            render_mini_pill(ui, &badge, status_col);
                            ui.label(
                                RichText::new(&item.scenario_name)
                                    .size(14.0)
                                    .bold()
                                    .color(palette::TEXT_PRIMARY),
                            );
                            if !item.physics_tag.is_empty() {
                                egui::Frame::none()
                                    .fill(palette::tint(palette::chart_secondary(), 22))
                                    .rounding(Rounding::same(5.0))
                                    .inner_margin(Margin::symmetric(6.0, 2.0))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&item.physics_tag)
                                                    .size(10.5)
                                                    .color(palette::chart_secondary()),
                                            )
                                            .wrap(),
                                        );
                                    });
                            }
                            if !item.target_metric_goal.is_empty() {
                                egui::Frame::none()
                                    .fill(palette::tint(palette::accent(), 22))
                                    .rounding(Rounding::same(5.0))
                                    .inner_margin(Margin::symmetric(6.0, 2.0))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&item.target_metric_goal)
                                                    .size(10.5)
                                                    .bold()
                                                    .color(palette::accent()),
                                            )
                                            .wrap(),
                                        );
                                    });
                            }
                        });

                        if !item.action_cue.is_empty()
                            || prog.completed_runs > 0
                            || prog.latest_session_path.is_some()
                        {
                            ui.add_space(3.0);
                            ui.horizontal_wrapped(|ui| {
                                if !item.action_cue.is_empty() {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("💡 {}", item.action_cue))
                                                .size(11.5)
                                                .color(palette::TEXT_SECONDARY),
                                        )
                                        .wrap(),
                                    );
                                }
                                if prog.completed_runs > 0 {
                                    if let (Some(best), Some(avg_acc)) =
                                        (prog.best_score, prog.avg_accuracy_pct)
                                    {
                                        let stats_txt = match lang {
                                            UiLang::Zh => format!(
                                                "最高分 {best:.1} · 均准 {avg_acc:.1}%"
                                            ),
                                            UiLang::En => format!(
                                                "Best {best:.1} · Avg Acc {avg_acc:.1}%"
                                            ),
                                        };
                                        ui.label(
                                            RichText::new(stats_txt)
                                                .size(11.0)
                                                .color(palette::TEXT_MUTED),
                                        );
                                    }
                                }
                                if let Some(ref latest_p) = prog.latest_session_path {
                                    if ui
                                        .small_button(tr(
                                            lang,
                                            "查看最新对局复盘 →",
                                            "Review latest run →",
                                        ))
                                        .clicked()
                                    {
                                        open_session_path = Some(latest_p.clone());
                                    }
                                }
                            });
                        }
                    });
                    // 左侧 3px 状态色指示条
                    crate::gui::widgets::paint_left_accent_bar(ui, resp.rect, status_col);
                    if idx + 1 < rx.items.len() {
                        ui.add_space(4.0);
                    }
                }
            });
    });
    crate::gui::widgets::paint_left_accent_bar(ui, card_resp.rect, palette::accent());

    open_session_path
}
