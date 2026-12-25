//! 概览页 AI 教练和灵敏度快捷入口。仅写导出反馈与导航动作。
use super::*;

pub(super) struct ToolbarInputs<'a> {
    pub(super) lang: UiLang,
    pub(super) grip_key: &'a str,
    pub(super) current_report: Option<&'a AiCoachSessionReport>,
    pub(super) fallback_sens: Option<&'a SensitivityMeta>,
    pub(super) data_save_dir: &'a Path,
    pub(super) pending_export_count: usize,
}

pub(super) fn render_toolbar(
    ui: &mut egui::Ui,
    inputs: ToolbarInputs<'_>,
    actions: &mut PageNavActions,
    html_feedback: &mut Option<(bool, String, Option<PathBuf>)>,
) {
    let ToolbarInputs {
        lang,
        grip_key,
        current_report,
        fallback_sens,
        data_save_dir,
        pending_export_count,
    } = inputs;
    let grip = find_grip_preset(grip_key);
    let eff_sens = current_report
        .and_then(|r| r.session_meta.sensitivity.as_ref())
        .or(fallback_sens);
    let gear_summary = match eff_sens {
        Some(s) => format!(
            "{} DPI · {:.3} ({}) · {:.1} cm/360° · {}",
            s.dpi,
            s.horizontal_sens,
            scale_display_name(&s.sens_scale),
            s.cm_per_360,
            if lang == UiLang::Zh {
                grip.zh_name
            } else {
                grip.en_name
            }
        ),
        None => tr(
            lang,
            "未检测到灵敏度参数，可点击右侧按钮或进入设置自动读取。",
            "Sensitivity not configured; detect or enter in Settings.",
        )
        .to_string(),
    };

    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
        .rounding(Rounding::same(crate::gui::widgets::CARD_ROUNDING))
        .inner_margin(Margin::symmetric(16.0, 10.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "AI Coach 与应用内评分概览",
                            "AI Coach & In-App Insights",
                        ))
                        .size(13.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(match lang {
                            UiLang::Zh => format!(
                                "{}  •  待导出 {} 局（导出包不含任何应用内评分）",
                                gear_summary, pending_export_count
                            ),
                            UiLang::En => format!(
                                "{}  •  {} pending for AI Coach (score-free JSON)",
                                gear_summary, pending_export_count
                            ),
                        })
                        .size(11.0)
                        .color(palette::TEXT_MUTED),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            current_report.is_some_and(|r| {
                                !r.session_meta.integrity_check.frame_analysis_unavailable()
                            }),
                            egui::Button::new(tr(lang, "导出离线 HTML", "Export HTML")),
                        )
                        .clicked()
                    {
                        if let Some(rep) = current_report {
                            let ins =
                                compute_local_session_insights(rep, fallback_sens, grip_key, lang);
                            match export_html_report_to_dir(data_save_dir, rep, &ins, lang) {
                                Ok(p) => {
                                    *html_feedback =
                                        Some((false, format!("HTML: {}", p.display()), Some(p)));
                                }
                                Err(e) => *html_feedback = Some((true, e, None)),
                            }
                        }
                    }
                    if ui
                        .button(tr(lang, "打开 AI 教练", "Open AI Coach"))
                        .clicked()
                    {
                        actions.go_ai_coach = true;
                    }
                    if ui.button(tr(lang, "查看能力评分", "View Rating")).clicked() {
                        actions.go_rating = true;
                    }
                    if ui.button(tr(lang, "灵敏度设置", "Sens Settings")).clicked() {
                        actions.go_settings = true;
                    }
                });
            });

            if let Some((is_err, ref msg, ref opt_path)) = *html_feedback {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(msg).size(11.0).color(if is_err {
                        palette::RED
                    } else {
                        palette::GREEN
                    }));
                    if let Some(ref p) = opt_path {
                        if ui
                            .small_button(tr(lang, "打开浏览器查看", "Open HTML"))
                            .clicked()
                        {
                            #[cfg(windows)]
                            {
                                let _ = std::process::Command::new("explorer.exe").arg(p).spawn();
                            }
                        }
                    }
                });
            }
        });
}
