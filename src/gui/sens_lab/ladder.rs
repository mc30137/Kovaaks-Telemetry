//! 交错式五档灵敏度实验向导（只读统计、复制反馈）。
use super::*;

pub(super) struct LadderInputs<'a> {
    pub(super) ladder: &'a [GuidedSensStep],
    pub(super) model: &'a confidence::SensRecommendation,
    pub(super) current_sens: Option<&'a SensitivityMeta>,
    pub(super) scale: SensScale,
}

pub(super) fn render_ladder(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    lang: UiLang,
    inputs: LadderInputs<'_>,
    feedback: &mut Option<(bool, String, Option<PathBuf>)>,
) {
    let LadderInputs {
        ladder,
        model,
        current_sens,
        scale,
    } = inputs;
    // ── 区块二：5 档交错式实验向导（完全只读：复制数值 + 自动匹配进度）──
    crate::gui::widgets::show_card_compact(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "交错式 5 档测试向导",
                    "5-Step Counterbalanced Test Ladder",
                ))
                .size(14.0)
                .bold()
                .color(palette::TEXT_PRIMARY),
            );
        });
        ui.add_space(8.0);

        if ladder.is_empty() {
            ui.label(tr(
                lang,
                "基准超出向导范围（8–120 cm/360°）。换算和导出仍使用实际基准。",
                "Outside the 8–120 cm/360° ladder range. Conversion and export keep the actual base.",
            ));
            return;
        }
        ui.label(tr(lang,"首组①②③④⑤，下一组②③④⑤①，依次轮换起点，五组后另换顺序确认。每次换档先热身 1 局、有效计分 2 局。均衡进度取定位和跟枪较小数。","Start ①②③④⑤, then ②③④⑤①; rotate the starting step for five passes and confirm in a separate order. Warm up once and score twice per visit. Balanced progress uses the smaller count."));
        ui.label(tr(lang, "单档完成仅表示累计计分达标，不等于整轮确认。", "Done means that step has enough scored runs, not a confirmed experiment."));
        ui.small(format!("{} {}", tr(lang, "用于估计的完整组（不含确认组）：", "Complete passes used (excluding confirmation):"), model.evidence.effective_blocks));
        let columns = ((ui.available_width() / 180.).floor() as usize).clamp(1, ladder.len());
        for row in ladder.chunks(columns) {
            ui.columns(columns, |cols| {
                for (step, col_ui) in row.iter().zip(cols) {
                    // 与分桶、拟合使用同一物理范围及有效样本口径。
                    let (total,scored)=model.progress[step.step_index-1];
                    let warmup_done=total.min(step.warmup_runs_required);
                    let scored_done=scored.min(step.scored_runs_required);
                    let is_complete = scored_done >= step.scored_runs_required;
                    let is_live_match = current_sens
                        .map(|s| {
                            experiment::within(s.cm_per_360 as f64, step.target_cm_per_360)
                        })
                        .unwrap_or(false);

                    let status_bar_col = if is_complete {
                        palette::GREEN
                    } else if is_live_match {
                        palette::accent()
                    } else {
                        palette::BORDER
                    };

                    let ladder_resp = egui::Frame::none()
                        .fill(if is_live_match {
                            palette::tint(palette::accent(), 16)
                        } else {
                            palette::BG_CARD_ALT
                        })
                        .stroke(Stroke::new(1., palette::BORDER_SUBTLE))
                        .rounding(crate::gui::widgets::INSET_ROUNDING)
                        .inner_margin(Margin::symmetric(10.0, 9.0))
                        .show(col_ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(tr(lang, step.label_zh, step.label_en))
                                        .size(12.0)
                                        .bold()
                                        .color(if is_complete {
                                            palette::GREEN
                                        } else {
                                            palette::TEXT_PRIMARY
                                        }),
                                );
                                if is_live_match {
                                    ui.label(
                                        RichText::new(tr(lang, "● 当前", "● Live"))
                                            .size(10.0)
                                            .color(palette::accent()),
                                    );
                                }
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(format!("{:.2} cm/360°", step.target_cm_per_360))
                                    .size(15.0)
                                    .bold()
                                    .color(palette::accent()),
                            );
                            if let Some(gs) = step.target_game_sens {
                                let gs_text = format_sens_for_scale(scale, gs);
                                ui.add_space(2.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "{}: {}",
                                            scale.as_key().to_uppercase(),
                                            gs_text
                                        ))
                                        .size(11.0)
                                        .color(palette::TEXT_SECONDARY),
                                    );
                                    if ui.small_button(tr(lang, "复制", "Copy")).clicked() {
                                        ctx.copy_text(gs_text.clone());
                                        *feedback = Some((
                                            true,
                                            format!(
                                                "{} {} ({:.2} cm/360°)",
                                                tr(
                                                    lang,
                                                    "已复制游戏内灵敏度数值：",
                                                    "Copied in-game sens value:",
                                                ),
                                                gs_text,
                                                step.target_cm_per_360
                                            ),
                                            None,
                                        ));
                                    }
                                });
                            }
                            ui.add_space(4.0);
                            let prog_text = if is_complete {
                                tr(
                                    lang,
                                    "热身 1/1 · 计分 2/2 · 已完成",
                                    "Warmup 1/1 · Scored 2/2 · Done",
                                )
                                .to_string()
                            } else {
                                format!(
                                    "{} {}/{} · {} {}/{}",
                                    tr(lang, "热身", "Warmup"),
                                    warmup_done,
                                    step.warmup_runs_required,
                                    tr(lang, "计分", "Scored"),
                                    scored_done,
                                    step.scored_runs_required
                                )
                            };
                            ui.label(RichText::new(prog_text).size(10.5).color(if is_complete {
                                palette::GREEN
                            } else if total > 0 {
                                palette::AMBER
                            } else {
                                palette::TEXT_MUTED
                            }));
                        });

                    if is_complete || is_live_match {
                        crate::gui::widgets::paint_left_accent_bar(
                            col_ui,
                            ladder_resp.response.rect,
                            status_bar_col,
                        );
                    }
                }
            });
        }
    });
}
