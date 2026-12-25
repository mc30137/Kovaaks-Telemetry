//! 灵敏度配置表单。返回待应用的换算事件，保持整帧统计缓存不变。
use super::*;
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub(super) enum PendingCalcEdit {
    Scale(SensScale, SensScale),
    InGameSens,
    Fov,
    Dpi,
    BaseCm,
    UseLive,
}

pub(super) struct FormState<'a> {
    pub(super) cfg_profile: &'a mut TargetGameProfile,
    pub(super) cfg_scale: &'a mut SensScale,
    pub(super) cfg_scenario: &'a mut String,
    pub(super) cfg_sens_text: &'a mut String,
    pub(super) cfg_fov_text: &'a mut String,
    pub(super) cfg_dpi_text: &'a mut String,
    pub(super) cfg_base_cm_text: &'a mut String,
    pub(super) cfg_round_started_ms: &'a mut Option<u64>,
    pub(super) cfg_feedback: &'a mut Option<(bool, String, Option<PathBuf>)>,
    pub(super) cfg_conversion_warning: &'a mut Option<String>,
}

pub(super) struct FormInputs<'a> {
    pub(super) all_valid_len: usize,
    pub(super) scenario_names: &'a BTreeMap<String, usize>,
    pub(super) current_sens: Option<&'a SensitivityMeta>,
    pub(super) manual_capture: bool,
}

pub(super) fn render_controls(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    lang: UiLang,
    inputs: FormInputs<'_>,
    controls: FormState<'_>,
) -> Option<PendingCalcEdit> {
    let FormInputs {
        all_valid_len,
        scenario_names,
        current_sens,
        manual_capture,
    } = inputs;
    let FormState {
        cfg_profile,
        cfg_scale,
        cfg_scenario,
        cfg_sens_text,
        cfg_fov_text,
        cfg_dpi_text,
        cfg_base_cm_text,
        cfg_round_started_ms,
        cfg_feedback,
        cfg_conversion_warning,
    } = controls;
    let mut pending_edit: Option<PendingCalcEdit> = None;
    // ── 配置控制条（目标游戏侧重 / 游戏比例含卡拉彼丘 / DPI / 基准 cm / 场景筛选）──
    let need_fov = cfg_scale.requires_fov();
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
        .rounding(crate::gui::widgets::CARD_ROUNDING)
        .inner_margin(Margin::symmetric(14.0, 10.0))
        .show(ui, |ui| {
            // 显式响应式行排布：避免 egui horizontal_wrapped 在折行边界造成 ComboBox/TextEdit 重叠或裁切
            let avail_w = ui.available_width();
            let combo_max_w = (avail_w - 110.0).clamp(110.0, 210.0);
            let sc_label = if cfg_scenario.is_empty() {
                format!(
                    "{} ({})",
                    tr(lang, "全部有效场景", "All Scenarios"),
                    all_valid_len
                )
            } else {
                cfg_scenario.clone()
            };
            let draw_profile = |ui: &mut egui::Ui, profile: &mut TargetGameProfile, w: f32| {
                ui.label(
                    RichText::new(tr(lang, "游戏侧重:", "Profile:"))
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                );
                egui::ComboBox::from_id_source("sens_lab_profile_combo")
                    .selected_text(profile.label(lang))
                    .width(w)
                    .show_ui(ui, |ui| {
                        for p in TargetGameProfile::ALL {
                            ui.selectable_value(profile, p, p.label(lang));
                        }
                    });
            };
            let draw_scale = |ui: &mut egui::Ui,
                              scale: &mut SensScale,
                              pending: &mut Option<PendingCalcEdit>,
                              w: f32| {
                ui.label(
                    RichText::new(tr(lang, "换算比例:", "Scale:"))
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                );
                let prev_scale = *scale;
                egui::ComboBox::from_id_source("sens_lab_scale_combo")
                    .selected_text(scale.display_name())
                    .width(w)
                    .height(320.0)
                    .show_ui(ui, |ui| {
                        for sc in SensScale::ALL_SELECTABLE {
                            ui.selectable_value(scale, sc, sc.display_name());
                        }
                    });
                if *scale != prev_scale {
                    *pending = Some(PendingCalcEdit::Scale(prev_scale, *scale));
                }
            };
            let draw_scenario = |ui: &mut egui::Ui, scenario_filter: &mut String, w: f32| {
                ui.label(
                    RichText::new(tr(lang, "分析场景:", "Scenario:"))
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                );
                // ComboBox::width 只保证最小宽度；先按当行实际宽度截断长场景名。
                let w = w.min(ui.available_width());
                let spacing = ui.spacing();
                let text_width = (w
                    - 2.0 * spacing.button_padding.x
                    - spacing.icon_width
                    - spacing.icon_spacing)
                    .max(0.0);
                let selected = egui::WidgetText::from(sc_label.as_str()).into_galley(
                    ui,
                    Some(egui::TextWrapMode::Truncate),
                    text_width,
                    egui::TextStyle::Button,
                );
                egui::ComboBox::from_id_source("sens_lab_scenario_combo")
                    .selected_text(selected)
                    .width(w)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            scenario_filter,
                            String::new(),
                            tr(lang, "全部有效场景", "All Scenarios"),
                        );
                        for (sc, cnt) in scenario_names {
                            ui.selectable_value(
                                scenario_filter,
                                sc.clone(),
                                format!("{} ({})", sc, cnt),
                            );
                        }
                    })
                    .response
                    .on_hover_text(sc_label.as_str());
            };

            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            if avail_w >= 920.0 {
                let w = ((avail_w - 280.0) / 3.0).clamp(150.0, 210.0);
                ui.horizontal(|ui| {
                    draw_profile(ui, cfg_profile, w);
                    ui.add_space(6.0);
                    draw_scale(ui, cfg_scale, &mut pending_edit, w);
                    ui.add_space(6.0);
                    draw_scenario(ui, cfg_scenario, w);
                });
            } else if avail_w >= 580.0 {
                let w2 = ((avail_w - 190.0) / 2.0).clamp(140.0, 210.0);
                ui.horizontal(|ui| {
                    draw_profile(ui, cfg_profile, w2);
                    ui.add_space(6.0);
                    draw_scale(ui, cfg_scale, &mut pending_edit, w2);
                });
                ui.horizontal(|ui| {
                    draw_scenario(ui, cfg_scenario, w2.min(combo_max_w));
                });
            } else {
                ui.horizontal(|ui| {
                    draw_profile(ui, cfg_profile, combo_max_w);
                });
                ui.horizontal(|ui| {
                    draw_scale(ui, cfg_scale, &mut pending_edit, combo_max_w);
                });
                ui.horizontal(|ui| {
                    draw_scenario(ui, cfg_scenario, combo_max_w);
                });
            }

            let live_cm = current_sens
                .filter(|c| c.cm_per_360 > 1.0)
                .map(|c| c.cm_per_360);
            let draw_sens = |ui: &mut egui::Ui,
                             sens_text: &mut String,
                             fov_text: &mut String,
                             pending: &mut Option<PendingCalcEdit>| {
                ui.label(
                    RichText::new(tr(lang, "游戏内灵敏度:", "In-Game Sens:"))
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                );
                let sens_resp = ui.add(
                    egui::TextEdit::singleline(sens_text)
                        .hint_text("0.35")
                        .desired_width(72.0),
                );
                if sens_resp.changed() {
                    *pending = Some(PendingCalcEdit::InGameSens);
                }
                if need_fov {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("FOV:")
                            .size(11.5)
                            .color(palette::TEXT_SECONDARY),
                    );
                    let fov_resp = ui.add(
                        egui::TextEdit::singleline(fov_text)
                            .hint_text("103")
                            .desired_width(46.0),
                    );
                    ui.label(
                        RichText::new("°")
                            .size(11.5)
                            .color(palette::TEXT_MUTED),
                    );
                    if fov_resp.changed() {
                        *pending = Some(PendingCalcEdit::Fov);
                    }
                }
            };
            let draw_dpi = |ui: &mut egui::Ui,
                            dpi_text: &mut String,
                            pending: &mut Option<PendingCalcEdit>| {
                ui.label(
                    RichText::new("DPI:")
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                );
                let dpi_resp = ui.add(
                    egui::TextEdit::singleline(dpi_text)
                        .desired_width(54.0),
                );
                if dpi_resp.changed() {
                    *pending = Some(PendingCalcEdit::Dpi);
                }
            };
            let draw_base_cm = |ui: &mut egui::Ui,
                                base_cm_text: &mut String,
                                pending: &mut Option<PendingCalcEdit>,
                                inline_use_live: bool| {
                ui.label(
                    RichText::new(tr(lang, "基准 cm/360°:", "Base cm/360°:"))
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                );
                let cm_resp = ui.add(
                    egui::TextEdit::singleline(base_cm_text)
                        .desired_width(58.0),
                );
                if cm_resp.changed() {
                    *pending = Some(PendingCalcEdit::BaseCm);
                }
                if inline_use_live {
                    if let Some(cm) = live_cm {
                        if ui
                            .small_button(format!(
                                "{} ({:.1}cm)",
                                tr(lang, "填入当前", "Use Live"),
                                cm
                            ))
                            .clicked()
                        {
                            *pending = Some(PendingCalcEdit::UseLive);
                        }
                    }
                }
            };

            let one_row_need = 480.0
                + if need_fov { 120.0 } else { 0.0 }
                + if live_cm.is_some() { 150.0 } else { 0.0 };
            if avail_w >= one_row_need {
                ui.horizontal(|ui| {
                    draw_sens(ui, cfg_sens_text, cfg_fov_text, &mut pending_edit);
                    ui.add_space(6.0);
                    draw_dpi(ui, cfg_dpi_text, &mut pending_edit);
                    ui.add_space(6.0);
                    draw_base_cm(ui, cfg_base_cm_text, &mut pending_edit, true);
                });
            } else if avail_w >= 460.0 {
                ui.horizontal(|ui| {
                    draw_sens(ui, cfg_sens_text, cfg_fov_text, &mut pending_edit);
                    ui.add_space(6.0);
                    draw_dpi(ui, cfg_dpi_text, &mut pending_edit);
                });
                ui.horizontal(|ui| {
                    draw_base_cm(ui, cfg_base_cm_text, &mut pending_edit, true);
                });
            } else {
                ui.horizontal(|ui| {
                    draw_sens(ui, cfg_sens_text, cfg_fov_text, &mut pending_edit);
                });
                ui.horizontal(|ui| {
                    draw_dpi(ui, cfg_dpi_text, &mut pending_edit);
                });
                let inline_btn = avail_w >= 340.0;
                ui.horizontal(|ui| {
                    draw_base_cm(ui, cfg_base_cm_text, &mut pending_edit, inline_btn);
                });
                if !inline_btn {
                    if let Some(cm) = live_cm {
                        ui.horizontal(|ui| {
                            if ui
                                .small_button(format!(
                                    "{} ({:.1}cm)",
                                    tr(lang, "填入当前", "Use Live"),
                                    cm
                                ))
                                .clicked()
                            {
                                pending_edit = Some(PendingCalcEdit::UseLive);
                            }
                        });
                    }
                }
            }

            ui.add_space(4.0);
            ui.separator();
            ui.add_space(2.0);
            if render_round_scope(ui, lang, cfg_round_started_ms, cfg_feedback) {
                ctx.request_repaint();
            }
            ui.add_space(2.0);

            let capture_note = if manual_capture {
                tr(
                    lang,
                    "手动采集：修改基准会同步到设置。测多档前，请在「设置」中点「自动读取 KovaaK's 灵敏度」。",
                    "Manual capture: edits update Settings. Use Auto-Detect Sens in Settings before testing multiple steps.",
                )
            } else if current_sens.is_some() {
                tr(
                    lang,
                    "自动采集：这里只做换算。请复制到游戏中生效，软件按实际读取的灵敏度归档。",
                    "Auto capture: paste each step into the game. Calculator edits do not override the detected sensitivity.",
                )
            } else {
                tr(
                    lang,
                    "暂未读取到灵敏度。这里只做换算，请先在「设置」中配置采集。",
                    "Sensitivity not detected. Configure capture in Settings before testing.",
                )
            };
            ui.label(RichText::new(capture_note).size(11.0).color(palette::TEXT_MUTED));

            if let Some(ref warn) = *cfg_conversion_warning {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(warn)
                        .size(11.0)
                        .color(palette::AMBER),
                );
            }

            ui.add_space(4.0);
            egui::CollapsingHeader::new(
                RichText::new(tr(
                    lang,
                    "？没有你的游戏 / 想手动填入 cm/360°？点此查看说明",
                    "? Game not listed / how to enter cm/360° manually",
                ))
                .size(11.0)
                .color(palette::TEXT_MUTED),
            )
            .id_source("sens_lab_cm360_help_header")
            .default_open(false)
            .show(ui, |ui| {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "• 为保证准确，仅收录有明确线性公式的游戏，且不同游戏已全部拆分为独立选项；含 FOV 非线性缩放的游戏（如 PUBG、战地系列、GTA 5 等）请勿硬套其它游戏比例。",
                        "• Only games with exact linear formulas are listed individually. For FOV-dependent games (PUBG, Battlefield, GTA 5), do not guess another game's scale.",
                    ))
                    .size(11.0)
                    .color(palette::TEXT_SECONDARY),
                );
                ui.label(
                    RichText::new(tr(
                        lang,
                        "• 获取真实物理值的方法：① 在 KovaaK's 主设置填好灵敏度后去本软件「设置」点自动读取（会自动同步 DPI 与 cm/360°）；② 或用在线换算网站 / 实测鼠标水平划动转满 360° 的厘米数，然后把比例选为「cm/360°（通用物理灵敏度）」并在上方「基准 cm/360°」直接填入该数值。",
                        "• How to get your cm/360°: (1) Set your sens & DPI in KovaaK's and click Auto-Detect in Settings; or (2) use a converter / measure cm per full 360° turn, select 'cm/360°', and type it directly into 'Base cm/360°'.",
                    ))
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                );
            });
        });
    pending_edit
}
