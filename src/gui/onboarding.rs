//! 初次上手引导向导（`src/gui/onboarding.rs`）。
//!
//! 为初次使用的玩家提供 4 步结构化向导（模态弹窗）：
//! 1. 界面语言与简洁/专业模式选择；
//! 2. 对局保存目录（自动生成 `sessions/` 与 `AI Coach/`）与 KovaaK's 安装目录确认；
//! 3. 鼠标 DPI 与握法设置（自动联动实时 `cm/360°` 预览）；
//! 4. 跟随 KovaaK's 自动启动（免 Steam 启动项，零 GPU 托盘待机）与一键固定到开始屏幕。

#![allow(float_literal_f32_fallback)]

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align, Color32, Layout, Margin, RichText, Rounding, Stroke, Vec2};

use crate::collector::perf_watcher::is_valid_kovaaks_game_dir;
use crate::collector::sensitivity::{
    compute_cm_per_360, normalize_sens_scale, scale_display_name, DetectedKovaaksSens,
};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::settings::{find_grip_preset, AppUiMode, GRIP_PRESETS};
use crate::gui::theme::{palette, type_scale, RichTextExt};
use crate::gui::widgets::{
    paint_specular_top, render_mini_pill, show_inset, show_tinted_notice, CARD_ROUNDING,
    INSET_ROUNDING,
};

pub(crate) struct OnboardingState {
    pub open: bool,
    pub step: usize,
    pub lang: UiLang,
    pub ui_mode: AppUiMode,
    pub save_dir_input: String,
    pub game_dir_input: String,
    pub dpi_input: String,
    pub grip_style: String,
    pub follow_kovaaks: bool,
    pub pin_start_menu_done: bool,
    pub feedback: Option<(bool, String)>,
}

impl Default for OnboardingState {
    fn default() -> Self {
        Self {
            open: false,
            step: 0,
            lang: UiLang::Zh,
            ui_mode: AppUiMode::Simple,
            save_dir_input: String::new(),
            game_dir_input: String::new(),
            dpi_input: "800".to_string(),
            grip_style: "relaxed_claw".to_string(),
            follow_kovaaks: true,
            pin_start_menu_done: false,
            feedback: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OnboardingAction {
    None,
    BrowseSaveDir,
    BrowseGameDir,
    PinStartMenu,
    Skip,
    Finish,
}

/// 渲染居中的 4 步初次上手引导模态弹窗（含背景压暗遮罩与顶部 1px 高光）。
pub(crate) fn render_onboarding_modal(
    ctx: &egui::Context,
    state: &mut OnboardingState,
    detected_kovaaks_dir: Option<&PathBuf>,
    detected_sens: Option<&DetectedKovaaksSens>,
) -> OnboardingAction {
    if !state.open {
        return OnboardingAction::None;
    }

    let mut action = OnboardingAction::None;
    let screen_rect = ctx.screen_rect();

    // 1. 全屏半透明压暗遮罩（拦截底层交互）
    //    egui::Order 分层契约：
    //    - 底层面板（SidePanel/CentralPanel）：Order::Background
    //    - 本遮罩：Order::Background（晚于底层面板插入，阻止点击穿透；即使被点击置顶也不会越过 Middle）
    //    - 引导主卡片：Order::Middle（严格高于遮罩，且低于 ComboBox 下拉层的 Order::Foreground）
    //    - ComboBox 下拉菜单：Order::Foreground；悬浮提示：Order::Tooltip
    egui::Area::new(egui::Id::new("onboarding_backdrop"))
        .order(egui::Order::Background)
        .movable(false)
        .fixed_pos(screen_rect.min)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen_rect.size(), egui::Sense::click());
            ui.painter()
                .rect_filled(rect, Rounding::ZERO, Color32::from_rgba_unmultiplied(6, 6, 8, 196));
        });

    let modal_w = (screen_rect.width() - 48.0).clamp(520.0, 690.0);
    let modal_h = (screen_rect.height() - 48.0).clamp(460.0, 540.0);
    let lang = state.lang;

    // 2. 居中向导卡片（置于 Order::Middle，确保 ComboBox 的 Order::Foreground 下拉层不会被主卡片遮挡）
    egui::Area::new(egui::Id::new("onboarding_modal_card"))
        .order(egui::Order::Middle)
        .movable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            let resp = egui::Frame::none()
                .fill(palette::BG_PANEL)
                .stroke(Stroke::new(1.0, palette::BORDER_STRONG))
                .rounding(Rounding::same(CARD_ROUNDING))
                .inner_margin(Margin::symmetric(24.0, 20.0))
                .show(ui, |ui| {
                    ui.set_width(modal_w - 48.0);
                    ui.set_min_height(modal_h - 40.0);
                    ui.set_max_height(modal_h - 40.0);

                    // 顶部标题与步骤指示条
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "欢迎使用 KovaaK's Aim Telemetry Coach",
                                "Welcome to KovaaK's Aim Telemetry Coach",
                            ))
                            .size(type_scale::PAGE_TITLE)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            render_mini_pill(
                                ui,
                                &format!("{} {}/4", tr(lang, "步骤", "Step"), state.step + 1),
                                palette::accent(),
                            );
                        });
                    });
                    ui.add_space(8.0);
                    render_step_progress_bar(ui, state.step, lang);
                    ui.add_space(12.0);

                    // 中间内容区（固定可用高度，确保底部按钮始终对齐）
                    let body_h = (modal_h - 165.0).max(240.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), body_h),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .id_source("onboarding_body_scroll")
                                .auto_shrink([false, false])
                                .show(ui, |ui| match state.step {
                                    0 => render_step_welcome_and_mode(ui, state),
                                    1 => {
                                        if let Some(a) =
                                            render_step_directories(ui, state, detected_kovaaks_dir)
                                        {
                                            action = a;
                                        }
                                    }
                                    2 => render_step_dpi_and_grip(ui, state, detected_sens),
                                    _ => {
                                        if let Some(a) = render_step_autostart_and_pin(ui, state) {
                                            action = a;
                                        }
                                    }
                                });
                        },
                    );

                    if let Some((is_err, msg)) = &state.feedback {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(msg)
                                .size(type_scale::CAPTION)
                                .color(if *is_err {
                                    palette::RED
                                } else {
                                    palette::GREEN
                                }),
                        );
                    }

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(8.0);

                    // 底部操作栏
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(lang, "跳过引导", "Skip Guide"))
                                        .size(type_scale::CAPTION)
                                        .color(palette::TEXT_SECONDARY),
                                )
                                .fill(palette::BG_CARD_ALT)
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(8.0)),
                            )
                            .clicked()
                        {
                            action = OnboardingAction::Skip;
                        }

                        if state.step > 0
                            && ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(lang, "← 上一步", "← Back"))
                                            .size(type_scale::CAPTION)
                                            .color(palette::TEXT_PRIMARY),
                                    )
                                    .fill(palette::BG_CARD_ALT)
                                    .stroke(Stroke::NONE)
                                    .rounding(Rounding::same(8.0)),
                                )
                                .clicked()
                        {
                            state.step = state.step.saturating_sub(1);
                            state.feedback = None;
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if state.step < 3 {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(tr(lang, "下一步 →", "Next →"))
                                                .size(type_scale::BODY)
                                                .bold()
                                                .color(palette::TEXT_DARK),
                                        )
                                        .fill(palette::accent())
                                        .stroke(Stroke::NONE)
                                        .rounding(Rounding::same(8.0))
                                        .min_size(Vec2::new(112.0, 30.0)),
                                    )
                                    .clicked()
                                {
                                    state.step += 1;
                                    state.feedback = None;
                                }
                            } else if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(
                                            lang,
                                            "完成设置并开始使用",
                                            "Finish & Start",
                                        ))
                                        .size(type_scale::BODY)
                                        .bold()
                                        .color(palette::TEXT_DARK),
                                    )
                                    .fill(palette::GREEN)
                                    .stroke(Stroke::NONE)
                                    .rounding(Rounding::same(8.0))
                                    .min_size(Vec2::new(152.0, 30.0)),
                                )
                                .clicked()
                            {
                                action = OnboardingAction::Finish;
                            }
                        });
                    });
                })
                .response;
            paint_specular_top(ui, resp.rect);
        });

    action
}

fn render_step_progress_bar(ui: &mut egui::Ui, current: usize, lang: UiLang) {
    let titles = [
        tr(lang, "1. 语言与模式", "1. Language & Mode"),
        tr(lang, "2. 目录确认", "2. Directories"),
        tr(lang, "3. DPI 与握法", "3. DPI & Grip"),
        tr(lang, "4. 跟随启动", "4. Auto-Launch"),
    ];
    ui.columns(4, |cols| {
        for (idx, title) in titles.iter().enumerate() {
            let active = idx == current;
            let done = idx < current;
            let bar_col = if active {
                palette::accent()
            } else if done {
                palette::GREEN
            } else {
                palette::BG_RAISED
            };
            let txt_col = if active {
                palette::TEXT_PRIMARY
            } else if done {
                palette::GREEN
            } else {
                palette::TEXT_MUTED
            };
            cols[idx].vertical(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(rect, Rounding::same(2.0), bar_col);
                ui.add_space(3.0);
                ui.label(
                    RichText::new(*title)
                        .size(type_scale::FOOTNOTE)
                        .color(txt_col),
                );
            });
        }
    });
}

fn render_step_welcome_and_mode(ui: &mut egui::Ui, state: &mut OnboardingState) {
    let lang = state.lang;
    show_tinted_notice(ui, palette::accent(), |ui| {
        ui.label(
            RichText::new(tr(
                lang,
                "500Hz 严格只读内存采集 + 1000Hz 原生鼠标遥测 + 3D 靶面投影",
                "500Hz read-only telemetry + 1000Hz RawInput + 3D target projection",
            ))
            .size(type_scale::BODY)
            .bold()
            .color(palette::TEXT_PRIMARY),
        );
        ui.add_space(3.0);
        ui.label(
            RichText::new(tr(
                lang,
                "不修改游戏内存、不注入 DLL，对局结束后自动生成 3D 靶面分析报告并可一键导出给 AI 教练复盘。",
                "Strictly read-only (no injection or memory writes). Auto-exports 3D biomechanical reports after each round.",
            ))
            .size(type_scale::CAPTION)
            .color(palette::TEXT_SECONDARY),
        );
    });

    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, "界面语言 (Language):", "Language:"))
                .size(type_scale::BODY)
                .bold()
                .color(palette::TEXT_PRIMARY),
        );
        for (l, name) in [(UiLang::Zh, "简体中文"), (UiLang::En, "English")] {
            let sel = state.lang == l;
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(name)
                            .size(type_scale::CAPTION)
                            .bold()
                            .color(if sel {
                                palette::TEXT_DARK
                            } else {
                                palette::TEXT_PRIMARY
                            }),
                    )
                    .fill(if sel {
                        palette::accent()
                    } else {
                        palette::BG_CARD_ALT
                    })
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(8.0)),
                )
                .clicked()
            {
                state.lang = l;
            }
        }
    });

    ui.add_space(12.0);
    ui.label(
        RichText::new(tr(lang, "选择界面信息密度：", "Choose Interface Mode:"))
            .size(type_scale::BODY)
            .bold()
            .color(palette::TEXT_PRIMARY),
    );
    ui.add_space(6.0);
    ui.columns(2, |cols| {
        render_mode_choice_card(
            &mut cols[0],
            state.ui_mode == AppUiMode::Simple,
            tr(lang, "简洁模式（推荐新手）", "Simple Mode (Recommended)"),
            tr(
                lang,
                "聚焦核心命中率、TTK/在靶率、3D 热力球与靶室回放，界面清爽直观，随时可在左下角切换。",
                "Focuses on core accuracy, TTK/on-target, 3D heatmap & replay. Clean and easy to switch anytime.",
            ),
            || state.ui_mode = AppUiMode::Simple,
        );
        render_mode_choice_card(
            &mut cols[1],
            state.ui_mode == AppUiMode::Professional,
            tr(lang, "专业模式（全维分析）", "Professional Mode (Full)"),
            tr(
                lang,
                "展开 7-Tab 完整运动学看板（八方向雷达、Fitts 漏斗、LDLJ/震颤疲劳、逐发时序与跨局进化）。",
                "Unlocks all 7 telemetry tabs: 8-way polar, Fitts funnel, LDLJ/tremor, shot timeline & progression.",
            ),
            || state.ui_mode = AppUiMode::Professional,
        );
    });
}

fn render_mode_choice_card(
    ui: &mut egui::Ui,
    selected: bool,
    title: &str,
    desc: &str,
    on_select: impl FnOnce(),
) {
    let fill = if selected {
        palette::accent_soft(34)
    } else {
        palette::BG_CARD_ALT
    };
    let stroke = if selected {
        Stroke::new(1.5, palette::accent())
    } else {
        Stroke::new(1.0, palette::BORDER)
    };
    let resp = egui::Frame::none()
        .fill(fill)
        .stroke(stroke)
        .rounding(Rounding::same(INSET_ROUNDING))
        .inner_margin(Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(106.0);
            ui.label(
                RichText::new(title)
                    .size(type_scale::BODY)
                    .bold()
                    .color(if selected {
                        palette::accent()
                    } else {
                        palette::TEXT_PRIMARY
                    }),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(desc)
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_SECONDARY),
            );
        })
        .response;
    if resp.interact(egui::Sense::click()).clicked() {
        on_select();
    }
}

fn render_step_directories(
    ui: &mut egui::Ui,
    state: &mut OnboardingState,
    detected_kovaaks_dir: Option<&PathBuf>,
) -> Option<OnboardingAction> {
    let lang = state.lang;
    let mut action = None;

    show_inset(ui, |ui| {
        ui.label(
            RichText::new(tr(
                lang,
                "1. 对局数据与 AI Coach 保存目录",
                "1. Sessions & AI Coach Save Directory",
            ))
            .size(type_scale::BODY)
            .bold()
            .color(palette::TEXT_PRIMARY),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(tr(
                lang,
                "系统会在选定目录下自动创建 sessions/（历史对局）与 AI Coach/（导出复盘工作区）。留空则使用程序默认 output/ 目录。",
                "Creates sessions/ and AI Coach/ automatically under this folder. Leave empty to use the default output/ directory.",
            ))
            .size(type_scale::CAPTION)
            .color(palette::TEXT_SECONDARY),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 125.0).max(180.0);
            ui.add(
                egui::TextEdit::singleline(&mut state.save_dir_input)
                    .hint_text(tr(lang, "留空使用默认 output/ 目录", "Leave blank for default output/"))
                    .desired_width(w),
            );
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(tr(lang, "选择文件夹...", "Browse..."))
                            .size(type_scale::CAPTION)
                            .bold()
                            .color(palette::TEXT_DARK),
                    )
                    .fill(palette::accent())
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(8.0)),
                )
                .clicked()
            {
                action = Some(OnboardingAction::BrowseSaveDir);
            }
        });
    });

    ui.add_space(10.0);

    show_inset(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "2. KovaaK's 游戏目录（用于对账 .perf 与自动读取灵敏度）",
                    "2. KovaaK's Install Dir (for .perf & auto sensitivity)",
                ))
                .size(type_scale::BODY)
                .bold()
                .color(palette::TEXT_PRIMARY),
            );
            let manual_dir = state.game_dir_input.trim();
            if !manual_dir.is_empty() {
                if is_valid_kovaaks_game_dir(Path::new(manual_dir)) {
                    render_mini_pill(
                        ui,
                        tr(lang, "已命中 performances/stats", "performances/stats OK"),
                        palette::GREEN,
                    );
                } else {
                    render_mini_pill(
                        ui,
                        tr(
                            lang,
                            "未找到 performances/stats · 请指向 FPSAimTrainer",
                            "Missing performances/stats · Pick FPSAimTrainer",
                        ),
                        palette::AMBER,
                    );
                }
            } else if detected_kovaaks_dir.is_some() {
                render_mini_pill(ui, tr(lang, "已自动探测", "Auto-Detected"), palette::GREEN);
            } else {
                render_mini_pill(ui, tr(lang, "未自动找到 · 请手动选择", "Not Found · Browse"), palette::AMBER);
            }
        });
        ui.add_space(4.0);
        let detected_txt = detected_kovaaks_dir
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| {
                tr(
                    lang,
                    "未在默认 Steam 库路径检测到，若安装在其他盘符请点击右侧选择 FPSAimTrainer 目录",
                    "Not found in default Steam library; click Browse if installed elsewhere",
                )
                .to_string()
            });
        ui.label(
            RichText::new(detected_txt)
                .size(type_scale::CAPTION)
                .color(palette::TEXT_SECONDARY),
        );
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let w = (ui.available_width() - 125.0).max(180.0);
            ui.add(
                egui::TextEdit::singleline(&mut state.game_dir_input)
                    .hint_text(r"可选覆盖：...\steamapps\common\FPSAimTrainer\FPSAimTrainer")
                    .desired_width(w),
            );
            if ui
                .button(tr(lang, "选择游戏目录...", "Browse..."))
                .clicked()
            {
                action = Some(OnboardingAction::BrowseGameDir);
            }
        });
    });

    action
}

fn render_step_dpi_and_grip(
    ui: &mut egui::Ui,
    state: &mut OnboardingState,
    detected_sens: Option<&DetectedKovaaksSens>,
) {
    let lang = state.lang;
    let parsed_dpi: u32 = state.dpi_input.trim().parse().unwrap_or(0);

    show_inset(ui, |ui| {
        ui.label(
            RichText::new(tr(lang, "1. 鼠标物理 DPI", "1. Mouse DPI"))
                .size(type_scale::BODY)
                .bold()
                .color(palette::TEXT_PRIMARY),
        );
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.dpi_input)
                    .desired_width(90.0)
                    .hint_text("800"),
            );
            for preset in [400u32, 800, 1600, 3200] {
                let sel = parsed_dpi == preset;
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(format!("{} DPI", preset))
                                .size(type_scale::CAPTION)
                                .color(if sel {
                                    palette::TEXT_DARK
                                } else {
                                    palette::TEXT_PRIMARY
                                }),
                        )
                        .fill(if sel {
                            palette::accent()
                        } else {
                            palette::BG_RAISED
                        })
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(6.0)),
                    )
                    .clicked()
                {
                    state.dpi_input = preset.to_string();
                }
            }
        });

        ui.add_space(6.0);
        let sens_summary = if let Some(d) = detected_sens {
            let eff_dpi = if parsed_dpi > 0 { parsed_dpi } else { 800 };
            let scale = normalize_sens_scale(&d.sens_scale);
            let cm = compute_cm_per_360(eff_dpi, d.horizontal_sens, &scale)
                .map(|v| format!("{:.2} cm/360°", v))
                .unwrap_or_else(|| "—".to_string());
            format!(
                "{}: {} {:.4}  →  {} ({} DPI)",
                tr(lang, "已读取 KovaaK's 灵敏度", "Detected KovaaK's Sens"),
                scale_display_name(&scale),
                d.horizontal_sens,
                cm,
                eff_dpi
            )
        } else {
            tr(
                lang,
                "未检测到 KovaaK's 灵敏度配置文件；运行过游戏后软件会自动读取并换算 cm/360°。",
                "KovaaK's sensitivity config not detected yet; it will auto-sync after you launch the game.",
            )
            .to_string()
        };
        ui.label(
            RichText::new(sens_summary)
                .size(type_scale::CAPTION)
                .color(palette::accent()),
        );
    });

    ui.add_space(10.0);

    show_inset(ui, |ui| {
        ui.label(
            RichText::new(tr(
                lang,
                "2. 惯用握法（仅用于生理手部发力分析与客观档案同步）",
                "2. Grip Style (For Biomechanical & Objective Profile)",
            ))
            .size(type_scale::BODY)
            .bold()
            .color(palette::TEXT_PRIMARY),
        );
        ui.add_space(6.0);
        let selected_grip = find_grip_preset(&state.grip_style);
        let selected_label = if lang == UiLang::Zh {
            selected_grip.zh_name
        } else {
            selected_grip.en_name
        };
        let combo_resp = egui::ComboBox::from_id_source("onboarding_grip_combo")
            .selected_text(selected_label)
            .width(340.0)
            .show_ui(ui, |ui| {
                for g in GRIP_PRESETS {
                    let label = if lang == UiLang::Zh { g.zh_name } else { g.en_name };
                    let _opt_resp =
                        ui.selectable_value(&mut state.grip_style, g.key.to_string(), label);
                    #[cfg(test)]
                    if g.key == "fingertip" {
                        ui.ctx().data_mut(|d| {
                            d.insert_temp(
                                egui::Id::new("onboarding_grip_opt_fingertip_rect"),
                                _opt_resp.rect,
                            );
                        });
                    }
                }
            });
        #[cfg(test)]
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                egui::Id::new("onboarding_grip_combo_rect"),
                combo_resp.response.rect,
            );
        });
        let _ = combo_resp;

        ui.add_space(4.0);
        ui.label(
            RichText::new(if lang == UiLang::Zh {
                selected_grip.zh_brief
            } else {
                selected_grip.en_brief
            })
            .size(type_scale::CAPTION)
            .color(palette::TEXT_MUTED),
        );
    });
}

fn render_step_autostart_and_pin(
    ui: &mut egui::Ui,
    state: &mut OnboardingState,
) -> Option<OnboardingAction> {
    let lang = state.lang;
    let mut action = None;

    show_inset(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(
                &mut state.follow_kovaaks,
                RichText::new(tr(
                    lang,
                    "跟随 KovaaK's 自动启动（免配 Steam 启动项，推荐）",
                    "Auto-Launch with KovaaK's (No Steam Launch Options, Recommended)",
                ))
                .size(type_scale::BODY)
                .bold()
                .color(palette::TEXT_PRIMARY),
            );
            render_mini_pill(
                ui,
                tr(lang, "需跟随 Windows 启动", "Requires Windows Startup"),
                palette::AMBER,
            );
            render_mini_pill(ui, tr(lang, "零显卡占用待机", "Zero-GPU Standby"), palette::GREEN);
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new(tr(
                lang,
                "开启后会写入 Windows 开机自启（无需修改任何 Steam 启动项）：平时在系统托盘以零显卡占用待机；检测到 KovaaK's 打开即自动弹出主界面，关掉窗口则缩回托盘；右键托盘图标可「完全退出」。",
                "Enables Windows startup for this user (no Steam launch options needed): stays idle in the system tray with zero GPU usage, pops up when KovaaK's starts, and hides back to tray on close (right-click tray to Quit).",
            ))
            .size(type_scale::CAPTION)
            .color(palette::TEXT_SECONDARY),
        );
    });

    ui.add_space(10.0);

    show_inset(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "Windows「开始」屏幕快捷方式:",
                    "Windows Start Menu Shortcut:",
                ))
                .size(type_scale::BODY)
                .bold()
                .color(palette::TEXT_PRIMARY),
            );
            if state.pin_start_menu_done {
                render_mini_pill(ui, tr(lang, "已添加到开始菜单", "Added to Start"), palette::GREEN);
            }
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(if state.pin_start_menu_done {
                            tr(lang, "刷新“开始”屏幕图标", "Refresh Start Icon")
                        } else {
                            tr(lang, "固定到“开始”屏幕", "Pin to Start Screen")
                        })
                        .size(type_scale::CAPTION)
                        .bold()
                        .color(palette::TEXT_DARK),
                    )
                    .fill(palette::accent())
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(8.0)),
                )
                .clicked()
            {
                action = Some(OnboardingAction::PinStartMenu);
            }
        });
    });

    ui.add_space(10.0);

    show_tinted_notice(ui, palette::GREEN, |ui| {
        ui.label(
            RichText::new(tr(lang, "三步即可开始练枪复盘：", "Quick 3-Step Workflow:"))
                .size(type_scale::BODY)
                .bold()
                .color(palette::TEXT_PRIMARY),
        );
        ui.add_space(3.0);
        ui.label(
            RichText::new(tr(
                lang,
                "① 打开 KovaaK's 正常打完任意一局（对局中软件会自动进入零掉帧休眠）\n② 结算返回菜单后 1 秒内自动生成 3D 靶面热力图与回放报告\n③ 点击左侧「AI 教练」即可一键导出精简数据包给本地 Agent 或网页端 AI 复盘",
                "1. Play any KovaaK's round (UI enters zero-drop sleep mode automatically)\n2. Report & 3D heatmap appear automatically upon round completion\n3. Click 'AI Coach' on the left to export concise packets to your AI coach",
            ))
            .size(type_scale::CAPTION)
            .color(palette::TEXT_SECONDARY),
        );
    });

    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Pos2, Rect};

    #[test]
    fn smoke_render_onboarding_all_four_steps() {
        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);

        let mut state = OnboardingState {
            open: true,
            ..Default::default()
        };
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            ..Default::default()
        };

        for step in 0..4 {
            state.step = step;
            let mut action = OnboardingAction::None;
            let _ = ctx.run(raw.clone(), |ctx| {
                action = render_onboarding_modal(ctx, &mut state, None, None);
            });
            assert_eq!(action, OnboardingAction::None);
        }
    }

    #[test]
    fn test_onboarding_step3_grip_combobox_opens_above_modal_and_selects() {
        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);

        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));
        let mut state = OnboardingState {
            open: true,
            step: 2,
            grip_style: "relaxed_claw".to_string(),
            ..Default::default()
        };

        let render_frame = |raw: egui::RawInput, state: &mut OnboardingState| {
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.label("background");
                });
                let _ = render_onboarding_modal(ctx, state, None, None);
            });
        };

        let click_at = |pos: Pos2, state: &mut OnboardingState| {
            let mut press = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            press.events.push(egui::Event::PointerMoved(pos));
            press.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            });
            render_frame(press, state);

            let mut release = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            release.events.push(egui::Event::PointerMoved(pos));
            release.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            });
            render_frame(release, state);
        };

        // 1. 首帧渲染，记录 ComboBox 位置
        render_frame(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            &mut state,
        );

        // 2. 点击遮罩空白处，验证遮罩处于 Order::Background 且不会反超 Order::Middle 主卡片
        let outside_pos = egui::pos2(10.0, 10.0);
        click_at(outside_pos, &mut state);
        assert_eq!(
            ctx.layer_id_at(screen.center()),
            Some(egui::LayerId::new(
                egui::Order::Middle,
                egui::Id::new("onboarding_modal_card")
            )),
            "点击遮罩后，屏幕中心仍必须是 Order::Middle 的引导主卡片"
        );
        assert_eq!(
            ctx.layer_id_at(outside_pos),
            Some(egui::LayerId::new(
                egui::Order::Background,
                egui::Id::new("onboarding_backdrop")
            )),
            "弹窗外空白处应由 Order::Background 遮罩拦截"
        );

        // 3. 点击握法下拉框，打开 ComboBox 菜单
        let combo_rect: Rect = ctx
            .data(|d| d.get_temp(egui::Id::new("onboarding_grip_combo_rect")))
            .expect("combo rect should be recorded");
        click_at(combo_rect.center(), &mut state);
        assert!(
            ctx.memory(|m| m.any_popup_open()),
            "点击握法 ComboBox 后应展开下拉菜单"
        );

        // 4. 验证下拉选项层位于 Order::Foreground（严格高于 Order::Middle 引导卡片）
        let opt_rect: Rect = ctx
            .data(|d| d.get_temp(egui::Id::new("onboarding_grip_opt_fingertip_rect")))
            .expect("fingertip option rect should be recorded");
        assert_eq!(
            ctx.layer_id_at(opt_rect.center()).map(|l| l.order),
            Some(egui::Order::Foreground),
            "ComboBox 下拉菜单必须位于 Order::Foreground，不能被主卡片遮挡"
        );

        // 5. 点击「纯指握 (Fingertip)」选项，确认状态成功切换
        let mut hover = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        hover.events.push(egui::Event::PointerMoved(opt_rect.center()));
        render_frame(hover, &mut state);
        click_at(opt_rect.center(), &mut state);
        assert_eq!(state.grip_style, "fingertip");
    }
}
