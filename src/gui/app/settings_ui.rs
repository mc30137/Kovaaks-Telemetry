#![allow(float_literal_f32_fallback)]

use super::*;
use crate::gui::settings::{
    normalize_f1_hold_secs, normalize_f1_roll_secs, F1RevealTrigger, F1SectorBarMode,
    DEFAULT_F1_HOLD_SECS, DEFAULT_F1_ROLL_SECS, MAX_F1_HOLD_SECS, MAX_F1_ROLL_SECS,
    MIN_F1_HOLD_SECS, MIN_F1_ROLL_SECS,
};

impl KovaaksCoachApp {
    pub(super) fn open_sleep_preview(&mut self, ctx: &egui::Context) {
        self.sleep_preview_trigger = egui::Id::new(ctx.frame_nr());
        self.sleep_preview_open = true;
        ctx.request_repaint();
    }

    /// 分区小标题（在「全部」视图下为各模块分组增加清晰视觉边界）
    fn render_settings_group_title(ui: &mut egui::Ui, title: &str) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let (bar, _) = ui.allocate_exact_size(Vec2::new(3.0, 14.0), Sense::hover());
            ui.painter().rect_filled(bar, Rounding::same(1.5), palette::accent());
            ui.label(
                RichText::new(title)
                    .size(13.0)
                    .bold()
                    .color(palette::TEXT_SECONDARY),
            );
        });
        ui.add_space(6.0);
    }

    /// 设置页内容列的最大逻辑宽度：超宽窗口下居中留白，避免设置控件被拉成超长横条
    const SETTINGS_CONTENT_MAX_WIDTH: f32 = 760.0;

    /// 在滚动区内建立居中、限宽（`SETTINGS_CONTENT_MAX_WIDTH`）的内容列
    ///
    /// 窗口宽度不足时自动占满可用宽度；只约束横向，纵向仍由 `ScrollArea` 自然增长。
    fn settings_centered_column(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
        let full_w = ui.available_width();
        let col_w = full_w.min(Self::SETTINGS_CONTENT_MAX_WIDTH);
        let pad = ((full_w - col_w) * 0.5).max(0.0);
        ui.horizontal_top(|ui| {
            if pad > 0.5 {
                ui.add_space(pad);
            }
            ui.vertical(|ui| {
                // 仅设上限：卡片自身仍以 `available_width()` 填满该列
                ui.set_max_width(col_w);
                add_contents(ui);
            });
        });
    }

    /// 软件设置页面：按「常规与外观 → 动效与展示 → 游戏与外设 → 数据与存储 → AI 教练与更新」5 组居中限宽卡片展示
    pub(super) fn render_settings_page(&mut self, ctx: &egui::Context) {
        let lang = self.lang;
        let mut reopen_guide = false;
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(palette::BG_ROOT)
                    .inner_margin(Margin::symmetric(24.0, 20.0)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_source("settings_page_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // v2：全部设置项收进居中的 760px 限宽列
                        Self::settings_centered_column(ui, |ui| {
                            // ---------------- 页头 ----------------
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(tr(lang, "软件设置", "Settings"))
                                        .size(22.0)
                                        .bold()
                                        .color(palette::TEXT_PRIMARY),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(tr(
                                                    lang,
                                                    "重新运行新手引导",
                                                    "Setup Guide",
                                                ))
                                                .size(type_scale::CAPTION)
                                                .bold()
                                                .color(palette::TEXT_PRIMARY),
                                            )
                                            .fill(palette::BG_CARD)
                                            .stroke(Stroke::new(1.0, palette::BORDER))
                                            .rounding(Rounding::same(8.0)),
                                        )
                                        .clicked()
                                    {
                                        reopen_guide = true;
                                    }
                                });
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(tr(
                                    lang,
                                    "按分类管理常规外观、动效与展示、KovaaK's 目录与外设、本地数据存储及 AI 教练更新。",
                                    "Manage appearance, motion & display, KovaaK's paths & gear, data storage, and AI Coach updates.",
                                ))
                                .size(12.5)
                                .color(palette::TEXT_SECONDARY),
                            );
                            ui.add_space(10.0);

                            // 顶部分区筛选胶囊栏（全部 + 5 组专业分区）
                            render_segmented_pill_bar(
                                ui,
                                &mut self.settings_section,
                                &[
                                    (SettingsSection::All, tr(lang, "全部", "All")),
                                    (SettingsSection::General, tr(lang, "常规与外观", "Appearance")),
                                    (SettingsSection::Motion, tr(lang, "动效与展示", "Motion")),
                                    (
                                        SettingsSection::GameGear,
                                        tr(lang, "游戏与外设", "Game & Gear"),
                                    ),
                                    (
                                        SettingsSection::DataStorage,
                                        tr(lang, "数据与存储", "Data & Storage"),
                                    ),
                                    (
                                        SettingsSection::AiAndUpdate,
                                        tr(lang, "AI 教练与更新", "AI & Update"),
                                    ),
                                ],
                            );
                            ui.add_space(14.0);

                            let active_sec = self.settings_section;
                            let show_all = active_sec == SettingsSection::All;
                            let show_sec = |target: SettingsSection| -> bool {
                                show_all || active_sec == target
                            };

                            // 1. 常规与外观：界面语言、字体缩放、配色预设
                            if show_sec(SettingsSection::General) {
                                if show_all {
                                    Self::render_settings_group_title(
                                        ui,
                                        tr(lang, "常规与外观", "General & Appearance"),
                                    );
                                }
                                self.render_settings_general_card(ui);
                                ui.add_space(12.0);
                            }

                            // 2. 动效与展示：F1 广播计分卡同步动效、全局动效开关、静默休眠
                            if show_sec(SettingsSection::Motion) {
                                if show_all {
                                    Self::render_settings_group_title(
                                        ui,
                                        tr(lang, "动效与展示", "Motion & Display"),
                                    );
                                }
                                self.render_settings_f1_motion_card(ui);
                                ui.add_space(10.0);
                                self.render_settings_motion_sleep_card(ui);
                                ui.add_space(12.0);
                            }

                            // 3. 游戏与外设：KovaaK's 目录、启动方式、硬件/握法/灵敏度档案
                            if show_sec(SettingsSection::GameGear) {
                                if show_all {
                                    Self::render_settings_group_title(
                                        ui,
                                        tr(lang, "游戏与外设", "Game, Gear & Launch"),
                                    );
                                }
                                self.render_settings_game_dir_card(ui);
                                ui.add_space(10.0);
                                self.render_settings_launch_card(ui);
                                ui.add_space(10.0);
                                self.render_settings_gear_sens_card(ui);
                                ui.add_space(12.0);
                            }

                            // 3. 数据与存储：保存目录迁移、官方历史只读开关、存储空间管理
                            if show_sec(SettingsSection::DataStorage) {
                                if show_all {
                                    Self::render_settings_group_title(
                                        ui,
                                        tr(lang, "数据、历史与存储", "Data, History & Storage"),
                                    );
                                }
                                self.render_settings_data_folder_card(ui);
                                ui.add_space(10.0);
                                self.render_settings_official_history_card(ui);
                                ui.add_space(10.0);
                                self.render_settings_storage_section(ui);
                                ui.add_space(12.0);
                            }

                            // 4. AI 教练与更新
                            if show_sec(SettingsSection::AiAndUpdate) {
                                if show_all {
                                    Self::render_settings_group_title(
                                        ui,
                                        tr(lang, "AI 教练与软件更新", "AI Coach & Updates"),
                                    );
                                }
                                self.render_settings_ai_coach_card(ui);
                                ui.add_space(10.0);
                                self.render_settings_updater_card(ui, ctx);
                            }
                        });
                    });
            });
        if reopen_guide {
            self.open_onboarding_guide(false);
        }
    }

    /// 卡片：KovaaK's 官方历史（`.perf` / `Stats.csv`）只读接入开关
    ///
    /// 该开关只影响历史页 / 概览页的**展示**：官方记录绝不进入应用内评分、
    /// 灵敏度拟合、AI 教练导出包与删除链（v2 架构裁决 2：类型级隔离）。
    fn render_settings_official_history_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let scanning = self.official_history.is_scanning();
        let record_count = self.official_history.records.len();
        let mut enabled = self.settings.include_official_history;
        let mut changed = false;

        render_section_card(
            ui,
            tr(
                lang,
                "KovaaK's 官方历史记录（只读）",
                "KovaaK's Official History (Read-only)",
            ),
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .checkbox(
                            &mut enabled,
                            tr(
                                lang,
                                "读取官方 performances / stats 目录中的 .perf 与 Stats.csv",
                                "Read .perf & Stats.csv from official performances / stats folders",
                            ),
                        )
                        .changed()
                    {
                        changed = true;
                    }
                    let (status_txt, status_col) = if !enabled {
                        (tr(lang, "已关闭", "Off").to_string(), palette::TEXT_MUTED)
                    } else if scanning {
                        (
                            tr(lang, "后台扫描中…", "Scanning…").to_string(),
                            palette::AMBER,
                        )
                    } else if record_count == 0 {
                        (
                            tr(lang, "未发现官方记录", "No official runs found").to_string(),
                            palette::TEXT_MUTED,
                        )
                    } else {
                        (
                            match lang {
                                UiLang::Zh => format!("已索引 {record_count} 局"),
                                UiLang::En => format!("{record_count} runs indexed"),
                            },
                            palette::GREEN,
                        )
                    };
                    render_mini_pill(ui, &status_txt, status_col);
                });
                ui.add_space(6.0);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "官方记录只用于历史页趋势、历史列表与概览活跃统计；不会写入应用内评分、灵敏度拟合、AI 教练导出包，也不参与导出台账与删除链。",
                        "Official runs are used only for History trends, the run list, and Overview activity stats; they never enter in-app Rating, sensitivity fitting, AI Coach exports, the ledger, or deletion.",
                    ))
                    .size(type_scale::FOOTNOTE)
                    .color(palette::TEXT_MUTED),
                );
            },
        );

        if changed {
            self.settings.include_official_history = enabled;
            let _ = save_app_settings(&self.data_root, &self.settings);
            self.trigger_official_scan();
            self.rebuild_history_rows();
        }
    }

    /// 卡片：界面模式与语言（合并原本分散在两处的通用外观偏好）
    fn render_settings_general_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        render_section_card(
            ui,
            tr(lang, "界面语言与缩放", "Language & Scaling"),
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "界面语言:", "UI Language:"))
                            .size(type_scale::BODY)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                    if render_segmented_pill_bar(
                        ui,
                        &mut self.lang,
                        &[(UiLang::Zh, "中文"), (UiLang::En, "EN")],
                    ) {
                        self.persist_lang_setting();
                    }
                });

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(8.0);
                self.render_settings_font_scale_controls(ui);
            },
        );

        // 卡片：主题配色（多套内置预设 + 用户自定义取色器）
        self.render_settings_accent_card(ui);
    }

    /// 卡片：F1 广播计分卡与全局同步动效
    fn render_settings_f1_motion_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let mut changed = false;
        render_section_card(
            ui,
            tr(
                lang,
                "分段计时计分卡与全局同步动效",
                "Split-Timer Score Card & Sync Motion",
            ),
            |ui| {
                if !self.settings.enable_animations {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "已关闭全局界面动效，分段同步揭晓当前不会自动播放。请先在下方开启「界面动效与破纪录庆祝」。",
                            "Global interface motion is off, so split-sector reveal animations are paused. Enable Interface motion below to activate.",
                        ))
                        .size(type_scale::FOOTNOTE)
                        .color(palette::TEXT_MUTED),
                    );
                    ui.add_space(6.0);
                }

                ui.add_enabled_ui(self.settings.enable_animations, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr(lang, "动效触发条件:", "Trigger Condition:"))
                                .size(type_scale::BODY)
                                .bold()
                                .color(palette::TEXT_PRIMARY),
                        );
                        if render_segmented_pill_bar(
                            ui,
                            &mut self.settings.f1_reveal_trigger,
                            &[
                                (F1RevealTrigger::Off, tr(lang, "关闭", "Off")),
                                (F1RevealTrigger::FirstTime, tr(lang, "仅首次", "First Time")),
                                (F1RevealTrigger::PbOnly, tr(lang, "仅 PB", "PB Only")),
                                (F1RevealTrigger::Always, tr(lang, "始终", "Always")),
                            ],
                        ) {
                            changed = true;
                        }
                    });
                    let trigger_hint = match self.settings.f1_reveal_trigger {
                        F1RevealTrigger::Off => tr(
                            lang,
                            "关闭自动揭晓，打开任意对局直接显示最终分数、赛段颜色与完整曲线（仍可点击重播按钮手动播放）。",
                            "Disable automatic reveal and show final scores, sector colors, and full curves immediately (manual replay still works).",
                        ),
                        F1RevealTrigger::FirstTime => tr(
                            lang,
                            "默认：每局在当前会话内首次打开时播放同步揭晓动效，再次切回直接显示最终结果。",
                            "Default: plays once per run when first opened in this session; returning to it shows the settled result.",
                        ),
                        F1RevealTrigger::PbOnly => tr(
                            lang,
                            "仅在刷新个人最佳（PB）或三段全紫的对局播放同步揭晓动效。",
                            "Plays only for Personal Best (PB) or All-Purple runs.",
                        ),
                        F1RevealTrigger::Always => tr(
                            lang,
                            "每次切换或打开对局时均重新播放同步揭晓动效。",
                            "Replays the synchronized reveal every time you open or switch to a run.",
                        ),
                    };
                    ui.label(
                        RichText::new(trigger_hint)
                            .size(type_scale::FOOTNOTE)
                            .color(palette::TEXT_MUTED),
                    );

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(8.0);

                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr(lang, "卡片赛段条模式:", "Card Sector Bar Mode:"))
                                .size(type_scale::BODY)
                                .bold()
                                .color(palette::TEXT_PRIMARY),
                        );
                        if render_segmented_pill_bar(
                            ui,
                            &mut self.settings.f1_sector_bar_mode,
                            &[
                                (F1SectorBarMode::Expand, tr(lang, "动态展开 (Expand)", "Expand")),
                                (
                                    F1SectorBarMode::FixedEqual,
                                    tr(lang, "等宽锁定 (FixedEqual)", "Fixed Equal"),
                                ),
                            ],
                        ) {
                            changed = true;
                        }
                    });
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "动态展开会在节点定格时将当前段拉宽至 50%/25%/25% 并切换 S1 ↔ SECTOR 1，S3 结束后收回 33.3%；图表下方 S1/S2/S3 标签栏始终保持严格等宽不拉宽。",
                            "Expand widens the active sector to 50%/25%/25% (S1 ↔ SECTOR 1) on freeze and returns to 33.3% after S3. The bottom chart S1/S2/S3 dock always remains strictly equal-width.",
                        ))
                        .size(type_scale::FOOTNOTE)
                        .color(palette::TEXT_MUTED),
                    );

                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr(lang, "单段滚表时长:", "Sector Roll Duration:"))
                                .size(type_scale::CAPTION)
                                .color(palette::TEXT_PRIMARY),
                        );
                        let mut roll = normalize_f1_roll_secs(self.settings.f1_roll_secs);
                        if ui
                            .add(
                                egui::Slider::new(&mut roll, MIN_F1_ROLL_SECS..=MAX_F1_ROLL_SECS)
                                    .step_by(0.05)
                                    .custom_formatter(|v, _| format!("{v:.2}s")),
                            )
                            .changed()
                        {
                            self.settings.f1_roll_secs = normalize_f1_roll_secs(roll);
                            changed = true;
                        }

                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(tr(lang, "节点定格时长:", "Sector Hold Duration:"))
                                .size(type_scale::CAPTION)
                                .color(palette::TEXT_PRIMARY),
                        );
                        let mut hold = normalize_f1_hold_secs(self.settings.f1_hold_secs);
                        if ui
                            .add(
                                egui::Slider::new(&mut hold, MIN_F1_HOLD_SECS..=MAX_F1_HOLD_SECS)
                                    .step_by(0.05)
                                    .custom_formatter(|v, _| format!("{v:.2}s")),
                            )
                            .changed()
                        {
                            self.settings.f1_hold_secs = normalize_f1_hold_secs(hold);
                            changed = true;
                        }

                        if ui
                            .small_button(tr(lang, "恢复默认", "Reset Defaults"))
                            .clicked()
                        {
                            self.settings.f1_reveal_trigger = F1RevealTrigger::FirstTime;
                            self.settings.f1_sector_bar_mode = F1SectorBarMode::Expand;
                            self.settings.f1_roll_secs = DEFAULT_F1_ROLL_SECS;
                            self.settings.f1_hold_secs = DEFAULT_F1_HOLD_SECS;
                            changed = true;
                        }
                    });
                });
            },
        );

        if changed {
            if self.settings.f1_reveal_trigger == F1RevealTrigger::Off {
                self.history_shell.f1_reveal.snap_finished();
            }
            if let Err(err) = save_app_settings(&self.data_root, &self.settings) {
                self.settings_feedback = Some((true, err));
            }
        }
    }

    /// 卡片：全局动效总开关与游戏中静默休眠模式
    fn render_settings_motion_sleep_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        render_section_card(
            ui,
            tr(lang, "全局动效与静默休眠", "Global Motion & Sleep Mode"),
            |ui| {
                if ui
                    .checkbox(
                        &mut self.settings.enable_animations,
                        tr(
                            lang,
                            "界面动效与破纪录庆祝",
                            "Interface motion and record celebrations",
                        ),
                    )
                    .changed()
                {
                    crate::gui::motion::sync_context_config(
                        ui.ctx(),
                        self.settings.enable_animations,
                    );
                    if !self.settings.enable_animations {
                        self.celebration.cancel();
                        self.history_shell.f1_reveal.snap_finished();
                    }
                    if let Err(err) = save_app_settings(&self.data_root, &self.settings) {
                        self.settings_feedback = Some((true, err));
                    }
                }
                ui.weak(tr(
                    lang,
                    "关闭后将停用微动效、分段同步揭晓与 PB / 三段全紫庆祝动画，保留全部静态纪录信息。",
                    "Turn off transitions, split-sector reveal, and PB / ALL PURPLE animations. All record details remain visible.",
                ));
                crate::gui::widgets::hairline_h(ui);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "游戏中静默休眠模式", "In-game silent sleep mode"))
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                    if ui.button(tr(lang, "预览", "Preview")).clicked() {
                        self.open_sleep_preview(ui.ctx());
                    }
                });
                ui.weak(tr(
                    lang,
                    "挑战期间界面自动休眠。预览仅展示休眠画面，不影响遥测采集。",
                    "The interface sleeps during challenges. Previewing the screen leaves capture unchanged.",
                ));
            },
        );
    }

    /// 卡片内字体大小与界面缩放调节区（预设胶囊 + 步进按钮 + 松手生效滑块 + 重置）
    fn render_settings_font_scale_controls(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let current_pct = (self.applied_font_scale * 100.0).round() as i32;
        let mut pending_apply: Option<f32> = None;

        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr(lang, "字体大小:", "Font Size:"))
                    .size(type_scale::BODY)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            render_mini_pill(ui, &format!("{}%", current_pct), palette::accent());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let can_reset = (self.applied_font_scale - DEFAULT_UI_FONT_SCALE).abs() > 0.005;
                let reset_btn = egui::Button::new(
                    RichText::new(tr(lang, "重置 100%", "Reset 100%"))
                        .size(type_scale::CAPTION)
                        .color(if can_reset {
                            palette::TEXT_PRIMARY
                        } else {
                            palette::TEXT_MUTED
                        }),
                )
                .fill(palette::BG_CARD_ALT)
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(6.0));
                if ui.add_enabled(can_reset, reset_btn).clicked() {
                    pending_apply = Some(DEFAULT_UI_FONT_SCALE);
                }
            });
        });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            for &(scale, zh_lbl, en_lbl) in UI_FONT_SCALE_PRESETS {
                let active = (self.applied_font_scale - scale).abs() <= 0.015;
                let btn = egui::Button::new(
                    RichText::new(tr(lang, zh_lbl, en_lbl))
                        .size(type_scale::CAPTION)
                        .color(if active {
                            palette::on_accent_text()
                        } else {
                            palette::TEXT_PRIMARY
                        }),
                )
                .fill(if active {
                    palette::accent()
                } else {
                    palette::BG_CARD_ALT
                })
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(7.0));
                if ui.add(btn).clicked() && !active {
                    pending_apply = Some(scale);
                }
            }
        });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let can_dec = self.applied_font_scale > MIN_UI_FONT_SCALE + 0.005;
            if ui
                .add_enabled(
                    can_dec,
                    egui::Button::new(
                        RichText::new("-5%")
                            .size(type_scale::CAPTION)
                            .color(palette::TEXT_PRIMARY),
                    )
                    .fill(palette::BG_CARD_ALT)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(6.0)),
                )
                .clicked()
            {
                pending_apply = Some(self.applied_font_scale - UI_FONT_SCALE_STEP);
            }

            let slider_resp = ui.add(
                egui::Slider::new(
                    &mut self.font_scale_slider_val,
                    MIN_UI_FONT_SCALE..=MAX_UI_FONT_SCALE,
                )
                .step_by(UI_FONT_SCALE_STEP as f64)
                .show_value(true)
                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
            );
            if slider_resp.drag_stopped() || (!slider_resp.dragged() && slider_resp.changed()) {
                pending_apply = Some(self.font_scale_slider_val);
            }

            let can_inc = self.applied_font_scale < MAX_UI_FONT_SCALE - 0.005;
            if ui
                .add_enabled(
                    can_inc,
                    egui::Button::new(
                        RichText::new("+5%")
                            .size(type_scale::CAPTION)
                            .color(palette::TEXT_PRIMARY),
                    )
                    .fill(palette::BG_CARD_ALT)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(6.0)),
                )
                .clicked()
            {
                pending_apply = Some(self.applied_font_scale + UI_FONT_SCALE_STEP);
            }

            if slider_resp.dragged() {
                ui.label(
                    RichText::new(tr(lang, "松开鼠标生效", "Release to apply"))
                        .size(type_scale::FOOTNOTE)
                        .color(palette::AMBER),
                );
            }
        });

        ui.add_space(4.0);
        ui.label(
            RichText::new(tr(
                lang,
                "等比放大全部文字、表格与卡片，保持清晰不裁剪；任意页面也支持 Ctrl + / Ctrl - / Ctrl 0 快捷缩放。",
                "Scales all text, tables, and cards crisply without clipping. Also supports Ctrl + / Ctrl - / Ctrl 0 anywhere.",
            ))
            .size(type_scale::FOOTNOTE)
            .color(palette::TEXT_MUTED),
        );

        if let Some(target_scale) = pending_apply {
            self.apply_ui_font_scale(ui.ctx(), target_scale);
        }
    }

    /// 卡片：主题配色预设与自定义取色器。
    ///
    /// 纯视觉层配置：只写入 `telemetry_settings.json`，
    /// **严禁**进入对局导出 JSON 或任何客观数据包（双层客观隔离红线）。
    fn render_settings_accent_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let zh = lang == UiLang::Zh;
        let mut preset = self.settings.accent_preset;
        let mut custom_accent = self
            .settings
            .custom_accent_rgb
            .unwrap_or_else(|| AccentPreset::AppleBlue.accent_rgb());
        let mut custom_secondary = self
            .settings
            .custom_secondary_rgb
            .unwrap_or_else(|| AccentPreset::AppleBlue.secondary_rgb());
        let mut changed = false;

        render_section_card(ui, tr(lang, "主题配色", "Theme Accent"), |ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "配色只影响界面强调色与图表辅助色，不改变任何指标数值、解算口径或导出数据。",
                    "Accent colors affect UI emphasis and chart secondary colors only. No metric, algorithm or exported data is changed.",
                ))
                .size(type_scale::BODY)
                .color(palette::TEXT_SECONDARY),
            );
            ui.add_space(10.0);

            for p in AccentPreset::ALL {
                let active = preset == p;
                let width = ui.available_width();
                let text_width = (width - 56.).max(1.);
                let title = ui.painter().layout(
                    p.label_i18n(zh).into(),
                    crate::gui::theme::semibold_font(ui.ctx(), type_scale::BODY),
                    palette::TEXT_PRIMARY, text_width,
                );
                let hint = ui.painter().layout(
                    p.hint_i18n(zh).into(), egui::FontId::proportional(type_scale::FOOTNOTE),
                    palette::TEXT_SECONDARY, text_width,
                );
                let h = title.size().y + hint.size().y + 16.;
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, h), Sense::click());
                let painter = ui.painter_at(rect);
                let bg = if active { palette::tint(palette::accent(), 20) }
                    else if resp.hovered() { palette::BG_HOVER } else { palette::BG_CARD_ALT };
                let border = if active { palette::accent() } else { palette::BORDER_SUBTLE };
                painter.rect(rect, INSET_ROUNDING, bg, Stroke::new(1., border));
                let sw_a = if p == AccentPreset::Custom {
                    custom_accent
                } else {
                    p.accent_rgb()
                };
                let sw_b = if p == AccentPreset::Custom {
                    custom_secondary
                } else {
                    p.secondary_rgb()
                };
                for (offset, rgb) in [(16., sw_a), (30., sw_b)] {
                    painter.circle_filled(
                        Pos2::new(rect.left() + offset, rect.center().y), 6.,
                        Color32::from_rgb(rgb[0], rgb[1], rgb[2]),
                    );
                }
                let pos = rect.min + Vec2::new(44., 7.);
                let hint_pos = pos + Vec2::new(0., title.size().y + 2.);
                painter.galley(pos, title, palette::TEXT_PRIMARY);
                painter.galley(hint_pos, hint, palette::TEXT_SECONDARY);
                resp.widget_info(|| egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel, ui.is_enabled(), active, p.label_i18n(zh),
                ));
                let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.clicked() && !active {
                    preset = p;
                    changed = true;
                }
                ui.add_space(2.0);
            }

            // 自定义取色器（仅 Custom 预设生效）
            if preset == AccentPreset::Custom {
                ui.add_space(8.0);
                show_inset(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr(lang, "主强调色:", "Accent:"))
                                .size(type_scale::BODY)
                                .color(palette::TEXT_PRIMARY),
                        );
                        if ui.color_edit_button_srgb(&mut custom_accent).changed() {
                            changed = true;
                        }
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new(tr(lang, "图表辅助色:", "Chart Secondary:"))
                                .size(type_scale::BODY)
                                .color(palette::TEXT_PRIMARY),
                        );
                        if ui.color_edit_button_srgb(&mut custom_secondary).changed() {
                            changed = true;
                        }
                    });
                });
            }
        });

        if changed {
            self.settings.accent_preset = preset;
            self.settings.custom_accent_rgb = Some(custom_accent);
            self.settings.custom_secondary_rgb = Some(custom_secondary);
            apply_accent_preset(&self.settings);
            apply_visuals(ui.ctx());
            let _ = save_app_settings(&self.data_root, &self.settings);
        }
    }

    /// 卡片：KovaaK's 游戏目录（跨设备自动探测 / 手动覆盖）
    fn render_settings_game_dir_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let runtime_dir = self
            .shared_state
            .lock()
            .ok()
            .and_then(|st| st.resolved_game_dir.clone());
        let effective_auto_dir = self.detected_kovaaks_dir.clone().or(runtime_dir);
        let custom_trim = self.kovaaks_game_input.trim();
        let active_candidate = if !custom_trim.is_empty() {
            Some(PathBuf::from(custom_trim))
        } else {
            effective_auto_dir.clone()
        };
        let path_ok = active_candidate
            .as_deref()
            .map(is_valid_kovaaks_game_dir)
            .unwrap_or(false);

        render_section_card(
            ui,
            tr(lang, "KovaaK's 游戏目录", "KovaaK's Game Path"),
            |ui| {
                let detected_text = effective_auto_dir
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| {
                        tr(
                            lang,
                            "未自动探测到（可下方手动填写 FPSAimTrainer 路径）",
                            "Not auto-detected (enter path manually below)",
                        )
                        .to_string()
                    });
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{}: {}",
                            tr(lang, "自动探测位置", "Auto-Detected Path"),
                            detected_text
                        ))
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                    );
                    if path_ok {
                        render_mini_pill(
                            ui,
                            tr(lang, "已命中 performances/stats", "performances/stats OK"),
                            palette::GREEN,
                        );
                    } else {
                        render_mini_pill(
                            ui,
                            tr(lang, "未定位到目录", "Path Not Found"),
                            palette::AMBER,
                        );
                    }
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "自定义游戏目录(可选):",
                            "Custom Game Dir (Opt):",
                        ))
                        .size(12.0)
                        .color(palette::TEXT_PRIMARY),
                    );
                    let game_w = (ui.available_width() - 250.0).clamp(180.0, 420.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.kovaaks_game_input)
                            .hint_text(r"C:\Program Files (x86)\Steam\steamapps\common\FPSAimTrainer\FPSAimTrainer")
                            .desired_width(game_w),
                    );
                    if ui
                        .button(tr(lang, "保存游戏目录", "Apply Game Dir"))
                        .clicked()
                    {
                        let t = self.kovaaks_game_input.trim();
                        let opt = if t.is_empty() {
                            None
                        } else {
                            Some(PathBuf::from(t))
                        };
                        self.apply_kovaaks_game_dir(opt);
                    }
                    if ui
                        .button(tr(lang, "重置为自动探测", "Use Auto-Detect"))
                        .clicked()
                    {
                        self.apply_kovaaks_game_dir(None);
                    }
                });
                // 官方历史开关已统一收进「数据与存储」分组的独立卡片，此处不再重复渲染
            },
        );
    }

    /// 卡片：启动方式（推荐跟随 KovaaK's 启动；Windows 开机自启为可选）
    fn render_settings_launch_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        render_section_card(
            ui,
            tr(
                lang,
                "启动方式（推荐跟随 KovaaK's 启动）",
                "Launch Mode (Recommended: Follow KovaaK's Launch)",
            ),
            |ui| {
                let exe_path = std::env::current_exe()
                    .unwrap_or_else(|_| PathBuf::from("kovaaks-telemetry.exe"));
                let launch_opt = build_steam_launch_option(&exe_path);

                ui.horizontal_wrapped(|ui| {
                    let mut checked = self.auto_start_enabled;
                    if ui
                        .checkbox(
                            &mut checked,
                            RichText::new(tr(
                                lang,
                                "跟随 KovaaK's 自动启动（免配 Steam 启动项，推荐）",
                                "Auto-Launch with KovaaK's (No Steam Launch Options, Recommended)",
                            ))
                            .size(type_scale::BODY)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                        )
                        .changed()
                    {
                        self.toggle_windows_autostart(checked);
                    }
                    render_mini_pill(
                        ui,
                        tr(lang, "需跟随 Windows 启动", "Requires Windows Startup"),
                        palette::AMBER,
                    );
                    if self.auto_start_enabled {
                        render_mini_pill(
                            ui,
                            tr(lang, "托盘监听已开启", "Tray Monitor Active"),
                            palette::GREEN,
                        );
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(lang, "完全退出软件", "Quit App"))
                                        .size(type_scale::CAPTION)
                                        .color(palette::TEXT_SECONDARY),
                                )
                                .fill(palette::BG_ROOT)
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(8.0)),
                            )
                            .clicked()
                        {
                            self.monitor.shutdown.request();
                            ui.ctx().request_repaint();
                        }
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "登录 Windows 后在托盘待机，启动 KovaaK's 时自动显示。点 × 收到托盘，选择「完全退出软件」可结束监听。若曾配置 Steam 启动项，请移除其中的遥测命令，保留其他游戏参数。",
                        "Starts in the tray at Windows sign-in and opens with KovaaK's. Close hides to tray. Choose Quit to stop monitoring. Remove the telemetry command from Steam launch options, keeping other game arguments.",
                    ))
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                );

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                egui::CollapsingHeader::new(
                    RichText::new(tr(
                        lang,
                        "用 Steam 启动（兼容模式）",
                        "Launch through Steam (compatibility mode)",
                    ))
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_SECONDARY),
                )
                .default_open(false)
                .show(ui, |ui| {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        let mut readonly_cmd = launch_opt.clone();
                        let cmd_w = (ui.available_width() - 190.0).clamp(220.0, 540.0);
                        ui.add(
                            egui::TextEdit::singleline(&mut readonly_cmd)
                                .desired_width(cmd_w)
                                .interactive(false),
                        );
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(
                                        lang,
                                        "复制 Steam 启动项",
                                        "Copy Steam Launch Option",
                                    ))
                                    .bold()
                                    .color(palette::on_accent_text()),
                                )
                                .fill(palette::accent())
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(8.0)),
                            )
                            .clicked()
                        {
                            ui.ctx().copy_text(launch_opt.clone());
                            self.settings_feedback = Some((
                                false,
                                tr(
                                    lang,
                                    "已复制。在 Steam 库右键 KovaaK's → 属性 → 通用 → 启动选项中粘贴。已有游戏参数请保留在 %command% 后面。",
                                    "Copied. Paste it in Steam Library → KovaaK's → Properties → General → Launch Options. Keep existing game arguments after %command%.",
                                )
                                .to_string(),
                            ));
                        }
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "兼容模式。将命令粘贴到 Steam 的游戏启动选项后，只要遥测软件还开着，Steam 就可能继续显示游戏正在运行。想在游戏退出后继续复盘，建议使用上方独立跟随模式。",
                            "Legacy mode. Steam may show the game as running while telemetry remains open. Use independent auto-launch above to review sessions after closing the game.",
                        ))
                        .size(11.0)
                        .color(palette::TEXT_MUTED),
                    );
                });

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "Windows「开始」屏幕与开始菜单:",
                            "Windows Start Screen & Start Menu:",
                        ))
                        .size(type_scale::BODY)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                    );
                    if self.start_menu_pinned {
                        render_mini_pill(
                            ui,
                            tr(lang, "已添加到开始菜单", "Added to Start Menu"),
                            palette::GREEN,
                        );
                    } else {
                        render_mini_pill(
                            ui,
                            tr(lang, "未固定", "Not Pinned"),
                            palette::TEXT_MUTED,
                        );
                    }

                    let pin_btn_label = if self.start_menu_pinned {
                        tr(lang, "刷新“开始”屏幕图标", "Refresh Start Icon")
                    } else {
                        tr(lang, "固定到“开始”屏幕", "Pin to Start Screen")
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(pin_btn_label)
                                    .size(type_scale::CAPTION)
                                    .bold()
                                    .color(palette::on_accent_text()),
                            )
                            .fill(palette::accent())
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(8.0)),
                        )
                        .clicked()
                    {
                        self.update_windows_start_menu_pin(true);
                    }

                    if self.start_menu_pinned {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(
                                        lang,
                                        "打开快捷方式位置",
                                        "Reveal Shortcut",
                                    ))
                                    .size(type_scale::CAPTION)
                                    .color(palette::TEXT_PRIMARY),
                                )
                                .fill(palette::BG_CARD_ALT)
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(8.0)),
                            )
                            .clicked()
                        {
                            if let Some(prog_dir) = windows_start_menu_programs_dir() {
                                let lnk = windows_start_menu_shortcut_path();
                                if let Err(err) =
                                    open_folder_or_select_file(&prog_dir, lnk.as_deref())
                                {
                                    self.settings_feedback = Some((true, err));
                                }
                            }
                        }

                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(
                                        lang,
                                        "从“开始”菜单移除",
                                        "Remove from Start",
                                    ))
                                    .size(type_scale::CAPTION)
                                    .color(palette::TEXT_SECONDARY),
                                )
                                .fill(palette::BG_ROOT)
                                .stroke(Stroke::NONE)
                                .rounding(Rounding::same(8.0)),
                            )
                            .clicked()
                        {
                            self.update_windows_start_menu_pin(false);
                        }
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "在当前用户的 Windows「开始」菜单创建带最新应用图标的快捷方式（支持按 Win 键搜索启动），并自动请求固定到「开始」屏幕磁贴区。",
                        "Creates a Start Menu shortcut with the latest app icon (searchable via Win key) and pins it to the Start screen.",
                    ))
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                );
            },
        );
    }

    /// 下拉框先修改候选值，只有换算成功后才提交比例、FOV 和灵敏度。
    /// 超出对应游戏的可用范围时，保留旧输入，防止后续外设自动保存覆写有效配置。
    pub(super) fn try_settings_scale_change(
        &mut self,
        new_scale: SensScale,
        dpi: u32,
        anchor_cm: Option<f64>,
    ) -> bool {
        let prev = SensScale::from_config_str(&self.sens_scale_input);
        let current_fov = self.fov_input.trim().parse::<f64>().ok()
            .filter(|f| f.is_finite() && (60.0..=140.0).contains(f));
        let reset_fov = new_scale.requires_fov() && (!prev.requires_fov() || current_fov.is_none());
        let fallback = new_scale.default_fov().unwrap_or(103.0);
        let fov = if reset_fov { fallback } else { current_fov.unwrap_or(fallback) };
        if let Some(cm) = anchor_cm {
            let Some(sens) = from_cm_per_360_with_fov(new_scale, cm, dpi as f64, fov) else {
                let limit = max_cm_per_360_for_scale(new_scale, dpi as f64, fov)
                    .map(|max| format!(" (max {max:.2} cm/360°)"))
                    .unwrap_or_default();
                self.settings_sens_warning = Some(format!(
                    "{} @ {dpi} DPI: {cm:.2} cm/360°{} — {}",
                    new_scale.display_name(),
                    limit,
                    tr(self.lang, "超出范围，已保留原设置", "Out of range; previous settings kept"),
                ));
                return false;
            };
            self.sens_input = format_sens_for_scale(new_scale, sens);
            self.settings_base_cm = Some(cm);
        }
        if reset_fov {
            self.fov_input = format!("{fov:.0}");
        }
        self.sens_scale_input = new_scale.as_key().to_string();
        self.settings_sens_warning = None;
        true
    }

    /// 卡片：鼠标灵敏度（自动读取 KovaaK's）、8 种握法与客观外设档案
    fn render_settings_gear_sens_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        render_section_card(
            ui,
            tr(
                lang,
                "鼠标灵敏度、握法与外设档案（纯客观同步至 AI Coach）",
                "Sensitivity, Grip & Gear Profile (Objective Sync to AI Coach)",
            ),
            |ui| {
                let detected_txt = match &self.detected_sens {
                    Some(d) => match lang {
                        UiLang::Zh => format!(
                            "已自动读取 KovaaK's: {:.4} ({}) · {}",
                            d.horizontal_sens,
                            scale_display_name(&d.sens_scale),
                            d.source_path.display()
                        ),
                        UiLang::En => format!(
                            "Detected KovaaK's: {:.4} ({}) from {}",
                            d.horizontal_sens,
                            scale_display_name(&d.sens_scale),
                            d.source_path.display()
                        ),
                    },
                    None => tr(
                        lang,
                        "未在默认目录检测到 weaponsettings.ini（可点击重新读取或下方手动填写）",
                        "weaponsettings.ini not found (click Re-Detect or fill manually)",
                    )
                    .to_string(),
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(detected_txt)
                            .size(11.5)
                            .color(palette::TEXT_SECONDARY),
                    );
                    if ui
                        .button(tr(lang, "自动读取 KovaaK's 灵敏度", "Auto-Detect Sens"))
                        .clicked()
                    {
                        self.refresh_detected_sensitivity();
                    }
                });
                ui.add_space(8.0);

                let mut hw_changed = false;
                let mut sens_edited = false;

                let cur_scale_enum = SensScale::from_config_str(&self.sens_scale_input);
                let cur_dpi_val = self
                    .dpi_input
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|&d| (100..=32000).contains(&d))
                    .unwrap_or(800);
                let cur_fov_val = self
                    .fov_input
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|&f| f.is_finite() && (60.0..=140.0).contains(&f))
                    .unwrap_or_else(|| cur_scale_enum.default_fov().unwrap_or(103.0));
                let anchor_cm = self.settings_base_cm.or_else(|| {
                    let s_val = self.sens_input.trim().parse::<f64>().ok()?;
                    to_cm_per_360_with_fov(cur_scale_enum, s_val, cur_dpi_val as f64, cur_fov_val)
                });

                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("DPI:").size(12.0).color(palette::TEXT_PRIMARY));
                    let dpi_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.dpi_input)
                            .hint_text("800")
                            .desired_width(68.0),
                    );
                    if dpi_resp.changed() {
                        if let Ok(new_dpi) = self.dpi_input.trim().parse::<u32>() {
                            if (100..=32000).contains(&new_dpi) {
                                hw_changed = true;
                                if let Some(cm) = anchor_cm {
                                    self.settings_base_cm = Some(cm);
                                    if let Some(new_s) = from_cm_per_360_with_fov(
                                        cur_scale_enum,
                                        cm,
                                        new_dpi as f64,
                                        cur_fov_val,
                                    ) {
                                        self.sens_input =
                                            format_sens_for_scale(cur_scale_enum, new_s);
                                        self.settings_sens_warning = None;
                                    } else {
                                        self.sens_input.clear();
                                        self.settings_sens_warning = Some(
                                            max_cm_per_360_for_scale(
                                                cur_scale_enum,
                                                new_dpi as f64,
                                                cur_fov_val,
                                            )
                                            .map(|m| {
                                                format!(
                                                    "{} 在 {} DPI 下最慢仅支持 {:.2} cm/360°",
                                                    cur_scale_enum.display_name(),
                                                    new_dpi,
                                                    m
                                                )
                                            })
                                            .unwrap_or_default(),
                                        );
                                    }
                                    sens_edited = true;
                                }
                            }
                        }
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(tr(lang, "游戏灵敏度:", "Sens:"))
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                    );
                    let sens_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.sens_input)
                            .hint_text("1.24")
                            .desired_width(78.0),
                    );
                    if sens_resp.changed() {
                        hw_changed = true;
                        sens_edited = true;
                        if let Ok(v) = self.sens_input.trim().parse::<f64>() {
                            if let Some(cm) = to_cm_per_360_with_fov(
                                cur_scale_enum,
                                v,
                                cur_dpi_val as f64,
                                cur_fov_val,
                            ) {
                                self.settings_base_cm = Some(cm);
                                self.settings_sens_warning = None;
                            }
                        }
                    }
                    ui.add_space(6.0);
                    let mut candidate = cur_scale_enum;
                    egui::ComboBox::from_id_source("settings_sens_scale_combo")
                        .selected_text(scale_display_name(&self.sens_scale_input))
                        .width(215.0)
                        .height(320.0)
                        .show_ui(ui, |ui| {
                            for sc in SensScale::ALL_SELECTABLE {
                                ui.selectable_value(&mut candidate, sc, sc.display_name());
                            }
                        });
                    if candidate != cur_scale_enum
                        && self.try_settings_scale_change(candidate, cur_dpi_val, anchor_cm)
                    {
                        hw_changed = true;
                        sens_edited |= anchor_cm.is_some();
                    }

                    let eff_scale = SensScale::from_config_str(&self.sens_scale_input);
                    if eff_scale.requires_fov() {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("FOV:")
                                .size(12.0)
                                .color(palette::TEXT_PRIMARY),
                        );
                        let fov_resp = ui.add(
                            egui::TextEdit::singleline(&mut self.fov_input)
                                .hint_text("103")
                                .desired_width(48.0),
                        );
                        ui.label(RichText::new("°").size(12.0).color(palette::TEXT_MUTED));
                        if fov_resp.changed() {
                            if let Ok(new_fov) = self.fov_input.trim().parse::<f64>() {
                                if new_fov.is_finite() && (60.0..=140.0).contains(&new_fov) {
                                    hw_changed = true;
                                    if let Some(cm) = anchor_cm {
                                        self.settings_base_cm = Some(cm);
                                        if let Some(new_s) = from_cm_per_360_with_fov(
                                            eff_scale,
                                            cm,
                                            cur_dpi_val as f64,
                                            new_fov,
                                        ) {
                                            self.sens_input =
                                                format_sens_for_scale(eff_scale, new_s);
                                            self.settings_sens_warning = None;
                                        } else {
                                            self.sens_input.clear();
                                        }
                                        sens_edited = true;
                                    }
                                }
                            }
                        }
                    }

                    let live_dpi = self.dpi_input.trim().parse::<u32>().unwrap_or(800);
                    let live_sens = self.sens_input.trim().parse::<f32>().unwrap_or(-1.0);
                    let live_fov = self
                        .fov_input
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|f| f.is_finite() && (60.0..=140.0).contains(f))
                        .unwrap_or_else(|| eff_scale.default_fov().unwrap_or(103.0) as f32);
                    if let Some(cm) = compute_cm_per_360_with_fov(
                        live_dpi,
                        live_sens,
                        &self.sens_scale_input,
                        live_fov,
                    ) {
                        render_mini_pill(ui, &format!("≈ {:.2} cm/360°", cm), palette::accent());
                        if !eff_scale.is_physical_unit() && live_dpi > 0 && live_sens > 0.0 {
                            render_mini_pill(
                                ui,
                                &format!("eDPI {:.0}", live_dpi as f32 * live_sens),
                                palette::TEAL,
                            );
                        }
                    }
                });
                if let Some(ref warn) = self.settings_sens_warning {
                    ui.add_space(4.0);
                    ui.label(RichText::new(warn).size(11.0).color(palette::AMBER));
                }

                ui.add_space(4.0);
                egui::CollapsingHeader::new(
                    RichText::new(tr(
                        lang,
                        "？找不到你的游戏？查看如何直接提取或换算 cm/360°",
                        "? Game not listed? How to extract or convert cm/360°",
                    ))
                    .size(11.0)
                    .color(palette::TEXT_SECONDARY),
                )
                .id_source("settings_cm360_help_header")
                .default_open(false)
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "1. 最省事（让 KovaaK's 帮你换算）：部分含 FOV 非线性缩放的游戏（如 PUBG、战地系列、GTA 5 等）在不同 FOV 下偏航系数不固定，容易算错；你可以在 KovaaK's 主设置里填好该游戏灵敏度后，点击上方「自动读取 KovaaK's 灵敏度」，程序会直接同步你的真实 DPI 与灵敏度。",
                            "1. Easiest: games with FOV-dependent scaling (PUBG, Battlefield, GTA 5) have no single constant yaw ratio. Set it in KovaaK's and click Auto-Detect above.",
                        ))
                        .size(11.0)
                        .color(palette::TEXT_SECONDARY),
                    );
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "2. 手动填入通用物理值：用在线灵敏度换算器，或用尺子实测鼠标水平移动多少厘米刚好让游戏内角色转身 360°，然后在比例下拉选择「cm/360°（通用物理灵敏度）」并填入测得的厘米数即可（所有训练与 AI 分析均以物理 cm/360° 为最终标准）。",
                            "2. Manual universal value: convert via a sensitivity calculator or measure horizontal cm per 360° in-game, select 'cm/360°', and enter that number directly.",
                        ))
                        .size(11.0)
                        .color(palette::TEXT_MUTED),
                    );
                });

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "惯用握法:", "Grip Style:"))
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                    );
                    let selected_grip = crate::gui::settings::find_grip_preset(&self.grip_style_input);
                    let grip_lbl = if lang == UiLang::Zh {
                        selected_grip.zh_name
                    } else {
                        selected_grip.en_name
                    };
                    let prev_grip = self.grip_style_input.clone();
                    egui::ComboBox::from_id_source("settings_grip_combo")
                        .selected_text(grip_lbl)
                        .width(240.0)
                        .show_ui(ui, |ui| {
                            for g in GRIP_PRESETS {
                                let lbl = if lang == UiLang::Zh {
                                    g.zh_name
                                } else {
                                    g.en_name
                                };
                                ui.selectable_value(
                                    &mut self.grip_style_input,
                                    g.key.to_string(),
                                    lbl,
                                );
                            }
                        });
                    if self.grip_style_input != prev_grip {
                        hw_changed = true;
                    }
                    ui.label(
                        RichText::new(if lang == UiLang::Zh {
                            selected_grip.zh_brief
                        } else {
                            selected_grip.en_brief
                        })
                        .size(11.0)
                        .color(palette::TEXT_MUTED),
                    );
                });

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "鼠标型号:", "Mouse Model:"))
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                    );
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.mouse_model_input)
                                .hint_text("GPX2 / OP1 8k")
                                .desired_width(150.0),
                        )
                        .changed()
                    {
                        hw_changed = true;
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(tr(lang, "鼠标重量:", "Weight:"))
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                    );
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut self.mouse_weight_input)
                                .hint_text("60")
                                .desired_width(52.0),
                        )
                        .changed()
                    {
                        hw_changed = true;
                    }
                    ui.label(
                        RichText::new("g")
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                    );
                });

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "鼠标垫类型:", "Mousepad Surface:"))
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                    );
                    let surf_disp = match self.mousepad_surface_input.as_str() {
                        "soft" => tr(lang, "软垫（布垫等）", "Soft (Cloth)"),
                        "hard" => tr(lang, "硬垫（玻璃垫/树脂垫等）", "Hard (Glass/Resin)"),
                        _ => tr(lang, "请选择类型", "Select Surface"),
                    };
                    let prev_surf = self.mousepad_surface_input.clone();
                    egui::ComboBox::from_id_source("settings_mousepad_surface_combo")
                        .selected_text(surf_disp)
                        .width(195.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.mousepad_surface_input,
                                String::new(),
                                tr(lang, "未选择", "Unset"),
                            );
                            ui.selectable_value(
                                &mut self.mousepad_surface_input,
                                "soft".to_string(),
                                tr(lang, "软垫（布垫等）", "Soft (Cloth)"),
                            );
                            ui.selectable_value(
                                &mut self.mousepad_surface_input,
                                "hard".to_string(),
                                tr(lang, "硬垫（玻璃垫/树脂垫等）", "Hard (Glass/Resin)"),
                            );
                        });
                    if self.mousepad_surface_input != prev_surf {
                        hw_changed = true;
                        if !self.mousepad_surface_input.is_empty()
                            && normalize_mousepad_glide(&self.mousepad_glide_input).is_empty()
                        {
                            self.mousepad_glide_input = "balanced".to_string();
                        }
                    }

                    if !self.mousepad_surface_input.is_empty()
                        || !self.mousepad_glide_input.trim().is_empty()
                    {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(tr(lang, "滑度阻尼:", "Glide:"))
                                .size(12.0)
                                .color(palette::TEXT_PRIMARY),
                        );
                        let glide_disp = match normalize_mousepad_glide(&self.mousepad_glide_input) {
                            "control" => tr(lang, "控制 (Control)", "Control"),
                            "balanced" => tr(lang, "均衡 (Balanced)", "Balanced"),
                            "speed" => tr(lang, "速度 (Speed)", "Speed"),
                            _ => tr(lang, "请选择滑度", "Select Glide"),
                        };
                        let prev_glide = self.mousepad_glide_input.clone();
                        egui::ComboBox::from_id_source("settings_mousepad_glide_combo")
                            .selected_text(glide_disp)
                            .width(140.0)
                            .show_ui(ui, |ui| {
                                for (k, zh, en) in [
                                    ("control", "控制 (Control)", "Control"),
                                    ("balanced", "均衡 (Balanced)", "Balanced"),
                                    ("speed", "速度 (Speed)", "Speed"),
                                ] {
                                    ui.selectable_value(
                                        &mut self.mousepad_glide_input,
                                        k.to_string(),
                                        tr(lang, zh, en),
                                    );
                                }
                            });
                        if self.mousepad_glide_input != prev_glide {
                            hw_changed = true;
                        }
                    }

                    ui.add_space(10.0);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(tr(
                                    lang,
                                    "立即同步至 AI Coach 档案",
                                    "Sync to AI Coach Profile",
                                ))
                                .bold()
                                .color(palette::on_accent_text()),
                            )
                            .fill(palette::accent())
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(8.0)),
                        )
                        .clicked()
                    {
                        self.apply_hardware_profile_and_sync();
                    }
                    if let Some(ref note) = self.hw_autosave_notice {
                        ui.label(
                            RichText::new(note)
                                .size(11.5)
                                .color(palette::GREEN),
                        );
                    }
                });

                if hw_changed {
                    self.auto_save_hardware_settings(sens_edited);
                }
            },
        );
    }

    /// 卡片：对局数据保存目录配置
    fn render_settings_data_folder_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        render_section_card(
            ui,
            tr(
                lang,
                "对局数据保存路径 & AI Coach 自动生成",
                "Session Data Folder & AI Coach Workspace Setup",
            ),
            |ui| {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "选择对局数据保存文件夹后，系统将在该文件夹下自动创建 sessions/ 与 AI Coach/，写入 AGENTS.md、CLAUDE.md、DATA_SCHEMA.md、ac_brief.py 等全套本地教练工具及 state/coach_state.json（已有的记忆与分析状态会自动保留）。",
                        "Selecting a folder creates sessions/ and AI Coach/, deploying AGENTS.md, CLAUDE.md, DATA_SCHEMA.md, ac_brief.py, and state/coach_state.json (existing memory & state are always preserved).",
                    ))
                    .size(12.0)
                    .color(palette::TEXT_SECONDARY),
                );
                ui.add_space(10.0);

                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "保存根目录:", "Save Root:"))
                            .size(12.5)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                    let input_w = (ui.available_width() - 160.0).clamp(200.0, 480.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.settings_path_input)
                            .hint_text(r"D:\KovaaksData")
                            .desired_width(input_w),
                    );

                    let pick_btn = egui::Button::new(
                        RichText::new(if self.folder_picker_busy {
                            tr(lang, "等待选择中...", "Choosing...")
                        } else {
                            tr(lang, "选择文件夹...", "Browse Folder...")
                        })
                        .bold()
                        .color(palette::on_accent_text()),
                    )
                    .fill(palette::accent())
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(8.0))
                    .min_size(Vec2::new(112.0, 28.0));

                    if ui
                        .add_enabled(!self.folder_picker_busy, pick_btn)
                        .clicked()
                    {
                        self.folder_picker_busy = true;
                        if let Ok(mut g) = self.folder_picker_result.lock() {
                            *g = None;
                        }
                        spawn_windows_folder_picker(
                            Some(self.data_save_dir.clone()),
                            self.folder_picker_result.clone(),
                        );
                    }
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            !self.settings_path_input.trim().is_empty(),
                            egui::Button::new(tr(lang, "应用路径", "Apply Path")),
                        )
                        .clicked()
                    {
                        let target = PathBuf::from(self.settings_path_input.trim());
                        self.apply_new_data_save_dir(target, false);
                    }

                    if ui
                        .button(tr(lang, "恢复默认路径", "Reset Default"))
                        .clicked()
                    {
                        let default_dir = self.data_root.join("output");
                        self.apply_new_data_save_dir(default_dir, true);
                    }

                    if ui.button(tr(lang, "打开目录", "Open Folder")).clicked() {
                        if let Err(err) = open_folder_in_explorer(&self.data_save_dir) {
                            self.settings_feedback = Some((true, err));
                        }
                    }
                });

                ui.add_space(10.0);
                egui::Grid::new("settings_paths_preview")
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(tr(lang, "对局 JSON 目录:", "Sessions JSON Dir:"))
                                .size(11.5)
                                .color(palette::TEXT_SECONDARY),
                        );
                        ui.label(
                            RichText::new(self.sessions_dir.to_string_lossy().as_ref())
                                .monospace()
                                .size(11.5)
                                .color(palette::TEXT_PRIMARY),
                        );
                        ui.end_row();

                        ui.label(
                            RichText::new(tr(lang, "AI Coach 目录:", "AI Coach Dir:"))
                                .size(11.5)
                                .color(palette::TEXT_SECONDARY),
                        );
                        ui.label(
                            RichText::new(
                                ai_coach_dir_for_save_dir(&self.data_save_dir)
                                    .to_string_lossy()
                                    .as_ref(),
                            )
                            .monospace()
                            .size(11.5)
                            .color(palette::accent()),
                        );
                        ui.end_row();
                    });

                if let Some((is_err, ref msg)) = self.settings_feedback {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(msg)
                            .size(12.0)
                            .bold()
                            .color(if is_err { palette::RED } else { palette::GREEN }),
                    );
                }
            },
        );
    }

    /// 卡片：存储空间管理（并在清理对局/回放文件后同步刷新会话缓存与选中状态）
    fn render_settings_storage_section(&mut self, ui: &mut egui::Ui) {
        let outcome = crate::gui::storage_panel::render_storage_management_card(
            ui,
            self.lang,
            &self.data_save_dir,
            &self.sessions,
            &mut self.storage_panel,
        );
        if outcome.touched_sessions_or_replays {
            let deleted_replay = outcome.deleted_paths.iter().any(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.ends_with(".replay.json"))
                    .unwrap_or(false)
            });

            let mut selected_deleted = false;
            if let Some(ref sel) = self.selected_session_path {
                if !sel.exists() {
                    selected_deleted = true;
                    self.selected_session_path = None;
                    self.current_report = None;
                    self.current_replay = None;
                    self.replay_error = None;
                } else if deleted_replay {
                    let (rep, err) = self.read_replay_sidecar(sel);
                    self.current_replay = rep;
                    self.replay_error = err;
                }
            }
            if let Some(ref cmp_sel) = self.compare_session_path {
                if !cmp_sel.exists() {
                    self.clear_compare_session();
                } else if deleted_replay {
                    let cmp_path = cmp_sel.clone();
                    self.load_compare_session(&cmp_path);
                }
            }

            self.aggregated_cache_key = None;
            self.aggregated_view = None;
            self.refresh_sessions();
            if selected_deleted {
                // 回退选局由 refresh_sessions 内的选中收敛统一完成
                self.history_shell.perf_curve.chip_hover_sec = None;
            }
        }
    }

    /// 卡片：AI Coach 本地 Agent 文件完整性检查与快捷操作
    fn render_settings_ai_coach_card(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        render_section_card(
            ui,
            tr(
                lang,
                "本地 AI Coach Agent 文件状态检查",
                "Local AI Coach Agent Files Checklist",
            ),
            |ui| {
                let checks = inspect_ai_coach_workspace(&self.data_save_dir);
                let grid_cols = ((ui.available_width() / 245.0).floor() as usize).clamp(1, 3);
                egui::Grid::new("ai_coach_files_grid")
                    .num_columns(grid_cols)
                    .spacing([10.0, 6.0])
                    .show(ui, |ui| {
                        for (idx, (name, exists)) in checks.into_iter().enumerate() {
                            render_mini_pill(
                                ui,
                                &format!(
                                    "{} · {}",
                                    if exists {
                                        tr(lang, "就绪", "OK")
                                    } else {
                                        tr(lang, "缺失", "Missing")
                                    },
                                    name
                                ),
                                if exists {
                                    palette::GREEN
                                } else {
                                    palette::AMBER
                                },
                            );
                            if (idx + 1) % grid_cols == 0 {
                                ui.end_row();
                            }
                        }
                    });
                ui.add_space(8.0);
                // 使用说明：以上文件由外部 AI 编程 harness 读取，
                // 必须先在该 harness 内把 AI Coach 文件夹选为工作目录才会被自动加载。
                ui.label(
                    RichText::new(tr(
                        lang,
                        "用法：在本地 Agent 中把 AI Coach 文件夹设为工作目录。Codex 读取 AGENTS.md、Claude Code 读取 CLAUDE.md；其他工具按其规则配置选择入口。普通复盘无需刷新模板；明确要求深入研究时才加载研究协议。升级会备份修改过的旧规则和工具至 template_backups/，保留个人记忆、偏好及研究。",
                        "Set AI Coach as your local agent's workspace. Codex uses AGENTS.md; Claude Code uses CLAUDE.md. Configure other agents to load the appropriate entry point. Routine review needs no template refresh; research is opt-in. Changed managed files are backed up in template_backups/; personal memory, preferences and research stay intact.",
                    ))
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                );
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(tr(
                                    lang,
                                    "生成 / 更新 Agent 引导文件",
                                    "Generate / Refresh Agent Docs",
                                ))
                                .bold()
                                .color(palette::TEXT_PRIMARY),
                            )
                            .fill(palette::BG_CARD_ALT)
                            .stroke(Stroke::new(1.0, palette::accent()))
                            .rounding(Rounding::same(8.0)),
                        )
                        .clicked()
                    {
                        match scaffold_ai_coach_workspace(&self.data_save_dir) {
                            Ok(rep) => {
                                self.coach_export_page.reload_state(&self.data_save_dir);
                                self.storage_panel.mark_dirty();
                                self.settings_feedback = Some((
                                    false,
                                    match lang {
                                        UiLang::Zh => format!(
                                            "已就绪 {}：新建 {} 项，刷新 {} 项，保留 {} 项（已有分析记录不受影响）",
                                            rep.ai_coach_dir.display(),
                                            rep.created_files.len(),
                                            rep.updated_files.len(),
                                            rep.preserved_files.len()
                                        ),
                                        UiLang::En => format!(
                                            "Workspace ready at {}: created {}, updated {}, kept {}",
                                            rep.ai_coach_dir.display(),
                                            rep.created_files.len(),
                                            rep.updated_files.len(),
                                            rep.preserved_files.len()
                                        ),
                                    },
                                ));
                            }
                            Err(err) => self.settings_feedback = Some((true, err)),
                        }
                    }

                    if ui
                        .button(tr(lang, "打开 AI Coach 文件夹", "Open AI Coach Folder"))
                        .clicked()
                    {
                        let dir = ai_coach_dir_for_save_dir(&self.data_save_dir);
                        if let Err(err) = open_folder_in_explorer(&dir) {
                            self.settings_feedback = Some((true, err));
                        }
                    }

                    if ui
                        .button(tr(lang, "前往 AI 教练导出页面", "Open AI Coach Export"))
                        .clicked()
                    {
                        self.open_ai_coach_page();
                    }
                });
            },
        );
    }

    /// 卡片：检查更新与 GitHub 一键自动更新
    fn render_settings_updater_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let lang = self.lang;
        render_section_card(
            ui,
            tr(
                lang,
                "软件版本与检查更新（GitHub 一键自动升级）",
                "App Version & Auto-Update (GitHub Releases)",
            ),
            |ui| {
                let pkg_tag = current_pkg_version_tag();
                let eff_tag = effective_local_version_tag(&self.settings);
                let cur_ver_display = if !eff_tag.eq_ignore_ascii_case(&pkg_tag) {
                    format!("{}（Release {}）", pkg_tag, eff_tag)
                } else {
                    pkg_tag
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{}: {}",
                            tr(lang, "当前版本", "Current Version"),
                            cur_ver_display
                        ))
                        .size(12.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(format!("·  {}", RELEASES_PAGE_URL))
                            .size(11.0)
                            .color(palette::TEXT_MUTED),
                    );
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "一键更新仅替换程序本身（.exe），绝不会覆盖个人对局数据、配置或 AI Coach 记忆目录。",
                        "One-click update replaces executables only; your sessions, settings, and AI Coach memory are untouched.",
                    ))
                    .size(11.0)
                    .color(palette::TEXT_SECONDARY),
                );
                ui.add_space(8.0);

                let upd_status = self.updater.status_snapshot();
                let busy = self.updater.is_busy();
                ui.horizontal_wrapped(|ui| {
                    let check_btn = egui::Button::new(
                        RichText::new(if matches!(upd_status, UpdateStatus::Checking) {
                            tr(lang, "正在检查 GitHub 最新版本...", "Checking GitHub...")
                        } else {
                            tr(lang, "检查更新", "Check for Updates")
                        })
                        .bold()
                        .color(palette::contrast_text_on(if busy { palette::TEXT_MUTED } else { palette::accent() })),
                    )
                    .fill(if busy { palette::TEXT_MUTED } else { palette::accent() })
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(8.0))
                    .min_size(Vec2::new(110.0, 28.0));
                    if ui.add_enabled(!busy, check_btn).clicked() {
                        self.updater.start_check(ctx.clone(), &self.settings, lang);
                    }

                    if ui
                        .button(tr(
                            lang,
                            "在浏览器打开 GitHub Releases",
                            "Open GitHub Releases",
                        ))
                        .clicked()
                    {
                        if let Err(err) = open_releases_page_in_browser() {
                            self.settings_feedback = Some((true, err));
                        }
                    }
                });

                ui.add_space(8.0);
                match upd_status {
                    UpdateStatus::Idle => {}
                    UpdateStatus::Checking => {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "正在连接 GitHub Releases 获取最新版本标签与安装包...",
                                "Connecting to GitHub Releases...",
                            ))
                            .size(11.5)
                            .color(palette::chart_secondary()),
                        );
                    }
                    UpdateStatus::UpToDate {
                        local_tag,
                        remote_tag,
                    } => {
                        ui.label(
                            RichText::new(match lang {
                                UiLang::Zh => format!(
                                    "当前已是最新版本（本地 {} / GitHub 最新 {}）",
                                    local_tag, remote_tag
                                ),
                                UiLang::En => format!(
                                    "Up to date (Local {} / GitHub {})",
                                    local_tag, remote_tag
                                ),
                            })
                            .size(12.0)
                            .bold()
                            .color(palette::GREEN),
                        );
                    }
                    UpdateStatus::UpdateAvailable {
                        local_tag,
                        remote_tag,
                        asset_name,
                        download_url,
                        size_bytes,
                        is_zip,
                    } => {
                        let size_txt = size_bytes
                            .map(|b| format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)))
                            .unwrap_or_else(|| "—".to_string());
                        egui::Frame::none()
                            .fill(palette::BG_CARD_ALT)
                            .stroke(Stroke::new(1.0, palette::GREEN))
                            .rounding(Rounding::same(8.0))
                            .inner_margin(Margin::symmetric(12.0, 8.0))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(match lang {
                                            UiLang::Zh => format!(
                                                "发现新版本 {}（当前 {}）· 附件: {} ({})",
                                                remote_tag, local_tag, asset_name, size_txt
                                            ),
                                            UiLang::En => format!(
                                                "New version {} available (current {}) · {} ({})",
                                                remote_tag, local_tag, asset_name, size_txt
                                            ),
                                        })
                                        .size(12.0)
                                        .bold()
                                        .color(palette::TEXT_PRIMARY),
                                    );
                                    let upd_btn = egui::Button::new(
                                        RichText::new(tr(
                                            lang,
                                            "一键下载并自动更新",
                                            "One-Click Update & Restart",
                                        ))
                                        .bold()
                                        .color(palette::contrast_text_on(palette::GREEN)),
                                    )
                                    .fill(palette::GREEN)
                                    .stroke(Stroke::NONE)
                                    .rounding(Rounding::same(8.0))
                                    .min_size(Vec2::new(148.0, 28.0));
                                    if ui.add(upd_btn).clicked() {
                                        self.updater.start_one_click_update(
                                            ctx.clone(),
                                            UpdateDownload {
                                                remote_tag,
                                                asset_name,
                                                download_url,
                                                is_zip,
                                            },
                                            lang,
                                        );
                                    }
                                });
                            });
                    }
                    UpdateStatus::RemoteOlderNote {
                        local_tag,
                        remote_tag,
                        asset_name,
                        download_url,
                        size_bytes,
                        is_zip,
                    } => {
                        let size_txt = size_bytes
                            .map(|b| format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)))
                            .unwrap_or_else(|| "—".to_string());
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(match lang {
                                    UiLang::Zh => format!(
                                        "当前程序 ({}) 版本号不低于 GitHub 最新 Release ({}) · 可选安装包: {} ({})",
                                        local_tag, remote_tag, asset_name, size_txt
                                    ),
                                    UiLang::En => format!(
                                        "Current build ({}) is already >= GitHub Release ({}) · {} ({})",
                                        local_tag, remote_tag, asset_name, size_txt
                                    ),
                                })
                                .size(11.5)
                                .color(palette::TEXT_SECONDARY),
                            );
                            if ui
                                .small_button(tr(
                                    lang,
                                    "下载并安装该 Release",
                                    "Install This Release",
                                ))
                                .clicked()
                            {
                                self.updater.start_one_click_update(
                                    ctx.clone(),
                                    UpdateDownload { remote_tag, asset_name, download_url, is_zip },
                                    lang,
                                );
                            }
                        });
                    }
                    UpdateStatus::Downloading {
                        remote_tag,
                        asset_name,
                    } => {
                        ui.label(
                            RichText::new(match lang {
                                UiLang::Zh => format!(
                                    "正在从 GitHub 下载 {} ({}) 并校验解压，完成后将自动重启软件...",
                                    remote_tag, asset_name
                                ),
                                UiLang::En => format!(
                                    "Downloading {} ({}) and staging update...",
                                    remote_tag, asset_name
                                ),
                            })
                            .size(12.0)
                            .bold()
                            .color(palette::AMBER),
                        );
                    }
                    UpdateStatus::ReadyToRestart { remote_tag } => {
                        ui.label(
                            RichText::new(match lang {
                                UiLang::Zh => format!(
                                    "更新包 {} 准备就绪，正在关闭并重启新版程序...",
                                    remote_tag
                                ),
                                UiLang::En => format!(
                                    "Update {} staged; restarting application...",
                                    remote_tag
                                ),
                            })
                            .size(12.0)
                            .bold()
                            .color(palette::GREEN),
                        );
                    }
                    UpdateStatus::Error(err) => {
                        ui.label(
                            RichText::new(err)
                                .size(11.5)
                                .bold()
                                .color(palette::RED),
                        );
                    }
                }
            },
        );
    }
}
