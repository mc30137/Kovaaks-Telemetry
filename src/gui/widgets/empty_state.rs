//! 数据缺失、连接与路径引导。

use super::{show_card, show_inset, render_mini_pill, INSET_ROUNDING};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::theme::{palette, type_scale, RichTextExt};
use eframe::egui::{self, *};
use std::path::Path;

/// 空状态页面渲染所需的只读实时状态快照（无持久化或反向耦合）。
pub(crate) struct EmptyStateContext<'a> {
    pub sessions_dir: &'a Path,
    pub game_connected: bool,
    pub game_dir_ok: bool,
    pub diagnostic_hint: Option<&'a str>,
}

/// 空状态页面快捷操作返回值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EmptyStateAction {
    OpenOnboarding,
    OpenSettings,
    RefreshList,
}

fn render_empty_state_guide_inset(ui: &mut egui::Ui, lang: UiLang) {
    show_inset(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new(tr(lang, "必要上手引导（3 步开始）", "Quick Start Guide (3 Steps)"))
                .size(type_scale::BODY)
                .bold()
                .color(palette::TEXT_PRIMARY),
        );
        ui.add_space(6.0);
        for step in [
            tr(
                lang,
                "1. 完整解压发行包 .zip 到有读写权限的普通文件夹（切勿在压缩包内直接双击运行）。",
                "1. Extract the full .zip to a writable folder (never run directly inside an archive viewer).",
            ),
            tr(
                lang,
                "2. 点击上方「打开新手引导设置」或「前往设置检查路径」，确认 KovaaK's 目录显示绿色「已命中 performances/stats」。",
                "2. Click 'Open Setup Guide' or 'Check Path in Settings' and verify KovaaK's Path shows green 'performances/stats OK'.",
            ),
            tr(
                lang,
                "3. 保持本软件开启，在 KovaaK's 任意场景的 Challenge（挑战）模式完整打完 1 局到结算画面，1–3 秒后自动生成报告。",
                "3. Keep this app open, complete 1 full Challenge round in KovaaK's to the scoreboard, and the report loads in 1–3s.",
            ),
        ] {
            ui.label(
                RichText::new(step)
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_SECONDARY),
            );
            ui.add_space(4.0);
        }
    });
}

fn render_empty_state_faq_inset(ui: &mut egui::Ui, lang: UiLang) {
    show_inset(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new(tr(
                lang,
                "常见问题自查（读取不到任何信息？）",
                "Troubleshooting (No Data Showing?)",
            ))
            .size(type_scale::BODY)
            .bold()
            .color(palette::TEXT_PRIMARY),
        );
        ui.add_space(6.0);
        for (q, a) in [
            (
                tr(lang, "• 列表始终为空：", "• List stays empty: "),
                tr(
                    lang,
                    "不会自动导入安装前的旧记录；Freeplay（自由练习）或中途重开/退出不会生成结算报告。",
                    "Past runs are not imported; Freeplay or restarting mid-run will not generate a report.",
                ),
            ),
            (
                tr(
                    lang,
                    "• 游戏已开但左侧一直「等待启动 / 0 Hz」：",
                    "• Game open but sidebar stuck at 0 Hz: ",
                ),
                tr(
                    lang,
                    "检查 KovaaK's 或 Steam 是否以管理员身份运行（请保持两边权限一致），或被安全软件拦截读取内存；可运行同目录 dump-inspector.exe --once 查看精确报错。",
                    "Check if KovaaK's/Steam runs as Admin (match elevation) or is blocked by AV; run dump-inspector.exe --once for details.",
                ),
            ),
            (
                tr(
                    lang,
                    "• 左侧显示 500 Hz 但打完不保存：",
                    "• Shows 500 Hz but won't save after round: ",
                ),
                tr(
                    lang,
                    "说明游戏目录未命中 performances/stats，请点击「前往设置检查路径」手动指向 FPSAimTrainer 目录，并确认保存目录可写。",
                    "Game path missed performances/stats. Click 'Check Path in Settings' to point to FPSAimTrainer and verify write access.",
                ),
            ),
            (
                tr(lang, "• 游戏刚大更新后失效：", "• Broke after a game update: "),
                tr(
                    lang,
                    "若仅下载单文件 .exe 且缺少 offsets_cache.json，请更新最新版本或解压完整 .zip。",
                    "If using standalone .exe without offsets_cache.json, update to the latest release or extract the full .zip.",
                ),
            ),
        ] {
            ui.label(
                RichText::new(format!("{}{}", q, a))
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_SECONDARY),
            );
            ui.add_space(4.0);
        }
    });
}

pub(crate) fn render_empty_state(
    ui: &mut egui::Ui,
    ctx: &EmptyStateContext<'_>,
    lang: UiLang,
) -> Option<EmptyStateAction> {
    let mut action = None;
    let avail_w = ui.available_width();
    let max_w = (avail_w - 24.0).clamp(320.0, 780.0);

    egui::ScrollArea::vertical()
        .id_source("empty_state_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(18.0);
            ui.vertical_centered(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(max_w, 0.0),
                    Layout::top_down(Align::Center),
                    |ui| {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "暂无可展示的 KovaaK's 遥测报告",
                                "No KovaaK's Telemetry Reports Found",
                            ))
                            .size(18.0)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "本工具实时采集 500Hz 遥测（不会导入安装前的旧对局）：请保持软件开启，并在 KovaaK's 中完整打完 1 局 Challenge（挑战）模式，结算后自动加载报告。",
                                "Captures live 500Hz telemetry (past runs are not imported): keep this app open and finish 1 Challenge round in KovaaK's to auto-load your report.",
                            ))
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                        );
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(format!(
                                "{}: {}",
                                tr(lang, "当前扫描目录", "Sessions Directory"),
                                ctx.sessions_dir.display()
                            ))
                            .size(11.5)
                            .color(palette::TEXT_MUTED),
                        );
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if ctx.game_connected {
                                render_mini_pill(
                                    ui,
                                    tr(lang, "游戏已连接", "Game Connected"),
                                    palette::GREEN,
                                );
                            } else {
                                render_mini_pill(
                                    ui,
                                    tr(lang, "等待 KovaaK's 启动", "Waiting for KovaaK's"),
                                    palette::TEXT_MUTED,
                                );
                            }
                            if ctx.game_dir_ok {
                                render_mini_pill(
                                    ui,
                                    tr(lang, "已命中 performances/stats", "performances/stats OK"),
                                    palette::GREEN,
                                );
                            } else {
                                render_mini_pill(
                                    ui,
                                    tr(lang, "未定位到游戏目录", "Game Path Not Found"),
                                    palette::AMBER,
                                );
                            }
                        });

                        if let Some(hint) = ctx.diagnostic_hint {
                            ui.add_space(8.0);
                            egui::Frame::none()
                                .fill(palette::BG_CARD)
                                .stroke(Stroke::new(1.0, palette::AMBER))
                                .rounding(Rounding::same(INSET_ROUNDING))
                                .inner_margin(Margin::symmetric(10.0, 6.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        RichText::new(hint)
                                            .size(type_scale::CAPTION)
                                            .color(palette::AMBER),
                                    );
                                });
                        }

                        ui.add_space(12.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(
                                            lang,
                                            "打开新手引导设置",
                                            "Open Setup Guide",
                                        ))
                                        .size(type_scale::BODY)
                                        .bold()
                                        .color(palette::on_accent_text()),
                                    )
                                    .fill(palette::accent())
                                    .stroke(Stroke::NONE)
                                    .rounding(Rounding::same(8.0)),
                                )
                                .clicked()
                            {
                                action = Some(EmptyStateAction::OpenOnboarding);
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(
                                            lang,
                                            "前往设置检查路径",
                                            "Check Path in Settings",
                                        ))
                                        .size(type_scale::BODY)
                                        .color(palette::TEXT_PRIMARY),
                                    )
                                    .fill(palette::BG_CARD_ALT)
                                    .stroke(Stroke::new(1.0, palette::BORDER))
                                    .rounding(Rounding::same(8.0)),
                                )
                                .clicked()
                            {
                                action = Some(EmptyStateAction::OpenSettings);
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(lang, "刷新列表", "Refresh"))
                                            .size(type_scale::BODY)
                                            .color(palette::TEXT_SECONDARY),
                                    )
                                    .fill(palette::BG_CARD)
                                    .stroke(Stroke::new(1.0, palette::BORDER))
                                    .rounding(Rounding::same(8.0)),
                                )
                                .clicked()
                            {
                                action = Some(EmptyStateAction::RefreshList);
                            }
                        });

                        ui.add_space(14.0);
                        show_card(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if max_w >= 620.0 {
                                ui.columns(2, |cols| {
                                    render_empty_state_guide_inset(&mut cols[0], lang);
                                    render_empty_state_faq_inset(&mut cols[1], lang);
                                });
                            } else {
                                render_empty_state_guide_inset(ui, lang);
                                ui.add_space(8.0);
                                render_empty_state_faq_inset(ui, lang);
                            }
                        });
                    },
                );
            });
            ui.add_space(18.0);
        });

    action
}
