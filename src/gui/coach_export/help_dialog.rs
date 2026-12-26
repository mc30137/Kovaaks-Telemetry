//! 使用说明弹窗只返回是否请求关闭；不接触页面状态、导出或账本。
use super::{render_help_section, web_ai_exports_dir_for_save_dir, CoachHelpTopic};
use crate::gui::{
    i18n::{tr, UiLang},
    settings::ai_coach_dir_for_save_dir,
    theme::{palette, RichTextExt},
};
use eframe::egui::{self, Align, Color32, Layout, Margin, RichText, Rounding, Sense, Stroke, Vec2};
use std::path::Path;

/// 渲染「给本地 Agent」或「使用网页端 AI」的可点开使用说明二级弹窗
pub(super) fn show(
    ctx: &egui::Context,
    lang: UiLang,
    save_dir: &Path,
    topic: CoachHelpTopic,
) -> bool {
    let screen_rect = ctx.screen_rect();
    let mut close_help = false;

    // 半透明拦截遮罩（点击弹窗外部空白区域也可关闭）
    //
    // 放在 `Order::Foreground` 而非 `Order::Tooltip`：与说明面板（Tooltip）跨层，
    // 避免点击说明面板外空白时把遮罩自身 `move_to_top` 反超到说明面板之上；
    // 同时它在 Foreground 内晚于主面板创建，天然压住主面板，保证三明治层级
    // Background(主遮罩) < Foreground(主面板 < 说明遮罩) < Tooltip(说明面板)。
    let help_backdrop_response = egui::Area::new(egui::Id::new("ai_coach_help_backdrop"))
        .order(egui::Order::Foreground)
        .movable(false)
        .interactable(true)
        .fixed_pos(screen_rect.min)
        .show(ctx, |ui| {
            let (rect, _resp) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
            ui.painter().rect_filled(
                rect,
                Rounding::ZERO,
                palette::tint(Color32::BLACK, 175),
            );
        })
        .response;
    if help_backdrop_response.clicked() {
        close_help = true;
    }

    let help_w = (screen_rect.width() * 0.56).clamp(500.0, 720.0);
    let help_h = (screen_rect.height() * 0.64).clamp(380.0, 560.0);
    let help_size = Vec2::new(help_w, help_h);
    let help_pos = screen_rect.center() - help_size * 0.5;

    let accent = match topic {
        CoachHelpTopic::LocalAgent => palette::accent(),
        CoachHelpTopic::WebAi => palette::VIOLET,
    };
    let title = match topic {
        CoachHelpTopic::LocalAgent => {
            tr(lang, "「给本地 Agent」使用说明", "Local Agent Workflow Guide")
        }
        CoachHelpTopic::WebAi => {
            tr(lang, "「使用网页端 AI」使用说明", "Web AI Chat Export Guide")
        }
    };

    egui::Area::new(egui::Id::new("ai_coach_help_window"))
        .order(egui::Order::Tooltip)
        .movable(false)
        .interactable(true)
        .fixed_pos(help_pos)
        .show(ctx, |ui| {
            egui::Frame::none()
                .fill(palette::BG_CARD)
                .stroke(Stroke::new(1., palette::BORDER_SUBTLE))
                .rounding(crate::gui::widgets::CARD_ROUNDING)
                .shadow(egui::epaint::Shadow {
                    offset: Vec2::new(0.0, 8.0),
                    blur: 24.0,
                    spread: 2.0,
                    color: palette::tint(Color32::BLACK, 200),
                })
                .inner_margin(Margin::symmetric(18.0, 16.0))
                .show(ui, |ui| {
                    ui.set_min_size(help_size);
                    ui.set_max_size(help_size);

                    ui.horizontal(|ui| {
                        ui.label(RichText::new(title).size(16.0).bold().color(accent));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .button(tr(lang, "× 关闭", "× Close"))
                                .clicked()
                            {
                                close_help = true;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(8.0);

                    let body_h = (ui.available_height() - 44.0).max(160.0);
                    egui::ScrollArea::vertical()
                        .id_source("ai_coach_help_scroll")
                        .max_height(body_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            match topic {
                                CoachHelpTopic::LocalAgent => {
                                    let coach_dir = ai_coach_dir_for_save_dir(save_dir);
                                    render_help_section(
                                        ui,
                                        tr(lang, "1. 适用场景", "1. Best For"),
                                        tr(
                                            lang,
                                            "使用本地 AI 编程/Agent 工具（如 Claude Code、Codex、Cursor、Antigravity 等）直接打开工作区目录做长期跨对话教练复盘。",
                                            "Local coding/agent tools (Claude Code, Codex, Cursor, Antigravity) reading the AI Coach folder directly.",
                                        ),
                                        palette::TEXT_PRIMARY,
                                    );
                                    render_help_section(
                                        ui,
                                        tr(lang, "2. 工作区目录与自动生成文件", "2. Workspace Location"),
                                        &format!(
                                            "{}\n{}",
                                            coach_dir.display(),
                                            tr(
                                                lang,
                                                "软件已在其中自动生成 AGENTS.md / CLAUDE.md / DATA_SCHEMA.md / ac_brief.py 及 memory/ 长期记忆模板。",
                                                "Includes AGENTS.md, CLAUDE.md, DATA_SCHEMA.md, ac_brief.py, and memory/ templates."
                                            )
                                        ),
                                        palette::accent(),
                                    );
                                    render_help_section(
                                        ui,
                                        tr(lang, "3. 操作步骤", "3. Steps"),
                                        tr(
                                            lang,
                                            "① 在右侧「回放与 Token 档位」选择档位（一档约 1,000 Token/局省流看多局趋势；二档约 4,500 Token/局含 350ms 空枪微回放，推荐日常主力）；若某局需全程 10Hz 轨迹与 125Hz 侧车，点左侧对局卡片中的「导出完整回放」；\n② 点击「一键导出未导出」或勾选左侧对局后点「导出已勾选」，文件会按档位瘦身写入 exported_sessions/（原始 output/sessions/ 保持原样不变）；\n③ 点「打开工作区」让本地 Agent 打开目录并分析，完成后点「刷新状态」同步翠绿色「已分析」。",
                                            "1) Pick Replay & Token Tier on the right (L1 ~1,000 Tokens/run for trends, L2 ~4,500 Tokens/run with 350ms micro-replays, Recommended); use per-row Full Replay in the left queue when needed.\n2) Click Export Unexported or check runs on the left and click Export Selected -> writes tier-compacted JSONs to exported_sessions/ (raw output/sessions/ stays untouched).\n3) Click Open Workspace in your local Agent, then click Refresh here to sync Emerald Green Analyzed status.",
                                        ),
                                        palette::TEXT_SECONDARY,
                                    );
                                    render_help_section(
                                        ui,
                                        tr(lang, "4. 客观数据原则", "4. Objective Telemetry Only"),
                                        tr(
                                            lang,
                                            "导出的 JSON 仅包含纯客观 3D 靶面落点、运动学与官方成绩，不包含软件内置六维评分或手部紧张度评分。",
                                            "Exported JSONs contain strictly objective 3D telemetry and official scores — zero in-app subjective ratings.",
                                        ),
                                        palette::GREEN,
                                    );
                                }
                                CoachHelpTopic::WebAi => {
                                    let web_dir = web_ai_exports_dir_for_save_dir(save_dir);
                                    render_help_section(
                                        ui,
                                        tr(lang, "1. 适用场景", "1. Best For"),
                                        tr(
                                            lang,
                                            "直接在浏览器使用网页端大模型（ChatGPT、Claude、Gemini、DeepSeek、Kimi 等），无需配置任何本地 Agent 工具或 Python 环境。",
                                            "Browser-based AI chats (ChatGPT, Claude, Gemini, DeepSeek) without local agent setup.",
                                        ),
                                        palette::TEXT_PRIMARY,
                                    );
                                    render_help_section(
                                        ui,
                                        tr(lang, "2. 自选导出文件类型说明", "2. File Format Options"),
                                        tr(
                                            lang,
                                            "• Markdown (.md · 含教练提示词)：【推荐】自带专业教练分析指令、多局横向对比表和每局 3D 靶面/力学详情，直接上传附件或全选粘贴即可。\n• 纯文本 (.txt)：兼容性最强，适合任意网页聊天框直接复制粘贴。\n• 合并 JSON (.json)：将多局完整原始客观遥测打包为单文件，适合追问极细致的八方向与逐发指标。\n• 表格 CSV (.csv)：带 UTF-8 BOM 的结构化数据表，方便网页 AI 的数据分析/画图模式统计多局趋势。",
                                            "• Markdown (.md): Recommended — includes ready-to-use coach prompt, cross-run table & 3D metrics.\n• Plain Text (.txt): Best compatibility for direct copy-paste.\n• Bundled JSON (.json): Combines raw objective telemetry reports into one file for deep queries.\n• CSV Table (.csv): Spreadsheet-friendly UTF-8 BOM table for trend charts.",
                                        ),
                                        palette::TEXT_SECONDARY,
                                    );
                                    render_help_section(
                                        ui,
                                        tr(lang, "3. 操作步骤与文件位置", "3. Steps & Output Folder"),
                                        &format!(
                                            "{}\n{}",
                                            tr(
                                                lang,
                                                "① 在右侧「回放与 Token 档位」选好档位（本地 Agent 与网页端共用），并在卡片中选好「文件类型」（默认推荐 Markdown .md）；\n② 勾选左侧对局点「导出已勾选」，或点「打包未导出」生成汇总文件；\n③ 点击「打开文件位置」会打开下方目录并高亮刚导出的文件，拖进网页对话框即可：",
                                                "1) Pick Replay Tier in the shared bar on the right and File Type in the Web AI card (Markdown .md recommended).\n2) Select sessions on the left and click Export Selected, or click Bundle Unexported.\n3) Click Open Location to highlight the generated file and drag it into your Web AI chat:",
                                            ),
                                            web_dir.display()
                                        ),
                                        palette::chart_secondary(),
                                    );
                                    render_help_section(
                                        ui,
                                        tr(lang, "4. 状态隔离与客观数据原则", "4. State Isolation & Objectivity"),
                                        tr(
                                            lang,
                                            "网页端打包导出同样严格剥离应用内主观评分；且不会改动本地 Agent 的「已分析」状态账本。",
                                            "Web AI exports strip all in-app subjective scores and do not mutate local Agent Analyzed states.",
                                        ),
                                        palette::GREEN,
                                    );
                                }
                            }
                        });

                    ui.add_space(8.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(lang, "我知道了", "Got It"))
                                        .bold()
                                        .color(palette::contrast_text_on(accent)),
                                )
                                .fill(accent)
                                .rounding(crate::gui::widgets::INSET_ROUNDING)
                                .min_size(Vec2::new(96.0, 28.0)),
                            )
                            .clicked()
                        {
                            close_help = true;
                        }
                    });
                });
        });

    close_help
}
