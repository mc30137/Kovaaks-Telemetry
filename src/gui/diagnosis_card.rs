//! 独立本局自动诊断卡片组件原型（供未来历史对局详情页按需挂载，不修改现有页面入口）。
//!
//! 严格遵循纯视图契约：只接收 `&DiagnosisReport` 与 `UiLang`，返回轻量跳转动作 [`DiagnosisCardAction`]，
//! 不持有或写入 `&mut KovaaksCoachApp`。

use eframe::egui::{self, Color32, Margin, RichText, Stroke};

use crate::diagnosis::{
    DiagnosisFinding, DiagnosisLang, DiagnosisReport, EpistemicLevel, FindingPolarity, GateStatus,
    TimeRangeSec,
};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::theme::{palette, RichTextExt};

/// 卡片交互回传动作（由外层页面决定是否联动回放或逐发时序）
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiagnosisCardAction {
    pub jump_to_time_range_sec: Option<TimeRangeSec>,
    pub jump_to_shot_id: Option<u32>,
}

fn to_diag_lang(lang: UiLang) -> DiagnosisLang {
    match lang {
        UiLang::Zh => DiagnosisLang::Zh,
        UiLang::En => DiagnosisLang::En,
    }
}

fn epistemic_badge(level: EpistemicLevel, lang: UiLang) -> (&'static str, Color32) {
    match level {
        EpistemicLevel::DirectObservation => (
            tr(lang, "直接观测", "Observed"),
            palette::GREEN,
        ),
        EpistemicLevel::StatisticalInference => (
            tr(lang, "统计推断", "Inferred"),
            palette::ACC_CYAN,
        ),
        EpistemicLevel::CannotDetermine => (
            tr(lang, "无法判断", "Uncertain"),
            palette::AMBER,
        ),
    }
}

fn render_pill(ui: &mut egui::Ui, text: &str, fill: Color32, fg: Color32) {
    egui::Frame::none()
        .fill(fill)
        .rounding(4.0)
        .inner_margin(Margin::symmetric(6.0, 2.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(10.5).color(fg).bold());
        });
}

fn render_finding_block(
    ui: &mut egui::Ui,
    finding: &DiagnosisFinding,
    lang: UiLang,
    dlang: DiagnosisLang,
    action: &mut DiagnosisCardAction,
) {
    let accent = match finding.polarity {
        FindingPolarity::Issue => palette::ORANGE,
        FindingPolarity::Strength => palette::GREEN,
        FindingPolarity::Context => palette::ACC_CYAN,
    };
    let (ep_label, ep_color) = epistemic_badge(finding.epistemic, lang);

    egui::Frame::none()
        .fill(palette::BG_CARD_ALT)
        .stroke(Stroke::new(1.0_f32, palette::tint(accent, 90)))
        .rounding(6.0)
        .inner_margin(Margin::symmetric(10.0, 8.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                render_pill(ui, ep_label, ep_color, palette::contrast_text_on(ep_color));
                ui.label(
                    RichText::new(finding.headline.get(dlang))
                        .size(13.0)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
            });
            ui.add_space(3.0);
            ui.label(
                RichText::new(finding.observation.get(dlang))
                    .size(12.0)
                    .color(palette::TEXT_SECONDARY),
            );

            if let Some(sug) = &finding.suggestion {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "{}{}",
                        tr(lang, "建议：", "Next: "),
                        sug.drill_action.get(dlang)
                    ))
                    .size(11.5)
                    .color(palette::TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new(format!(
                        "{}{}",
                        tr(lang, "验证方式：", "Verify: "),
                        sug.verification_method.get(dlang)
                    ))
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                );
            }

            if !finding.possible_factors.is_empty() {
                ui.add_space(3.0);
                for factor in &finding.possible_factors {
                    ui.label(
                        RichText::new(format!("• {}", factor.get(dlang)))
                            .size(10.5)
                            .color(palette::TEXT_MUTED),
                    );
                }
            }

            let first_range = finding
                .time_ranges
                .first()
                .copied()
                .or_else(|| finding.evidence.iter().find_map(|e| e.time_range));
            let first_shot = finding
                .evidence
                .iter()
                .find_map(|e| e.example_shot_ids.first().copied());

            if first_range.is_some() || first_shot.is_some() {
                ui.add_space(5.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                    if let Some(range) = first_range {
                        let label = format!(
                            "{} {:.0}–{:.0}s",
                            tr(lang, "查看区间", "Jump"),
                            range.start_sec,
                            range.end_sec
                        );
                        if ui.small_button(label).clicked() {
                            action.jump_to_time_range_sec = Some(range);
                        }
                    }
                    if let Some(shot_id) = first_shot {
                        let label = format!(
                            "{} #{shot_id}",
                            tr(lang, "定位问题枪", "Shot")
                        );
                        if ui.small_button(label).clicked() {
                            action.jump_to_shot_id = Some(shot_id);
                        }
                    }
                });
            }
        });
}

/// 渲染独立本局自动诊断卡片（适配常规桌面与窄窗 1.35x 字体缩放）
pub fn render_session_diagnosis_card(
    ui: &mut egui::Ui,
    report: &DiagnosisReport,
    lang: UiLang,
) -> DiagnosisCardAction {
    let dlang = to_diag_lang(lang);
    let mut action = DiagnosisCardAction::default();

    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0_f32, palette::BORDER))
        .rounding(8.0)
        .inner_margin(Margin::symmetric(12.0, 10.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 4.0);
                ui.label(
                    RichText::new(tr(lang, "本局自动诊断", "Session Diagnosis"))
                        .size(14.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                let (status_label, status_color) = match report.gate.status {
                    GateStatus::Trusted => (tr(lang, "证据完整", "Trusted"), palette::GREEN),
                    GateStatus::LimitedEvidence => (
                        tr(lang, "部分受限", "Limited"),
                        palette::AMBER,
                    ),
                    GateStatus::Abstained => (tr(lang, "已弃权", "Abstained"), palette::RED),
                };
                render_pill(
                    ui,
                    status_label,
                    status_color,
                    palette::contrast_text_on(status_color),
                );
            });

            ui.add_space(4.0);
            ui.label(
                RichText::new(report.summary_line.get(dlang))
                    .size(12.5)
                    .color(palette::TEXT_SECONDARY),
            );

            if report.gate.status == GateStatus::Abstained {
                ui.add_space(6.0);
                for reason in &report.gate.reasons {
                    ui.label(
                        RichText::new(format!("• {}", reason.get(dlang)))
                            .size(11.5)
                            .color(palette::AMBER),
                    );
                }
                return;
            }

            if !report.primary_findings.is_empty() {
                ui.add_space(8.0);
                for finding in &report.primary_findings {
                    render_finding_block(ui, finding, lang, dlang, &mut action);
                    ui.add_space(6.0);
                }
            }

            if !report.strengths.is_empty() {
                ui.label(
                    RichText::new(tr(lang, "值得保留的优点", "Verified Strengths"))
                        .size(12.0)
                        .bold()
                        .color(palette::GREEN),
                );
                ui.add_space(3.0);
                for strength in &report.strengths {
                    render_finding_block(ui, strength, lang, dlang, &mut action);
                    ui.add_space(5.0);
                }
            }

            if !report.abstentions.is_empty() {
                egui::CollapsingHeader::new(
                    RichText::new(format!(
                        "{} ({})",
                        tr(lang, "因样本或字段不足已弃权的维度", "Abstained topics"),
                        report.abstentions.len()
                    ))
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                )
                .id_source("session_diagnosis_abstentions")
                .show(ui, |ui| {
                    for ab in &report.abstentions {
                        ui.label(
                            RichText::new(format!("• {}: {}", ab.topic, ab.reason.get(dlang)))
                                .size(11.0)
                                .color(palette::TEXT_MUTED),
                        );
                    }
                });
            }
        });

    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnosis::{
        ActionSuggestion, BilingualText, DiagnosisCode, DiagnosisFinding, FindingSeverity,
        MetricTrace, QualityGateResult, DIAGNOSIS_SCHEMA_VERSION,
    };

    fn sample_diagnosis_report(status: GateStatus) -> DiagnosisReport {
        DiagnosisReport {
            schema_version: DIAGNOSIS_SCHEMA_VERSION.to_string(),
            scenario_name: "1wall 6targets small".to_string(),
            mechanism: crate::diagnosis::MechanismProfile::StaticClick,
            gate: QualityGateResult {
                status,
                reasons: if status == GateStatus::Abstained {
                    vec![BilingualText::new(
                        "本局检测到中途暂停。",
                        "A mid-run pause was detected.",
                    )]
                } else {
                    Vec::new()
                },
                available_signals: vec!["shot_events".to_string()],
                missing_signals: Vec::new(),
            },
            primary_findings: if status == GateStatus::Abstained {
                Vec::new()
            } else {
                vec![DiagnosisFinding {
                    code: DiagnosisCode::SecondHalfAccuracyDrop,
                    polarity: FindingPolarity::Issue,
                    severity: FindingSeverity::High,
                    epistemic: EpistemicLevel::StatisticalInference,
                    priority_score: 75.0,
                    headline: BilingualText::new(
                        "后半程命中率明显低于前半程",
                        "Second-half accuracy dropped below first half",
                    ),
                    observation: BilingualText::new(
                        "后半程（30–60s）命中率 78.0%，比前半程低 12.0 pp。",
                        "Second-half accuracy (30–60s) was 78.0%, down 12.0 pp.",
                    ),
                    possible_factors: vec![BilingualText::new(
                        "仅凭表现无法确认原因。",
                        "Performance alone cannot prove the cause.",
                    )],
                    suggestion: Some(ActionSuggestion {
                        drill_action: BilingualText::new(
                            "拆分成短组并穿插休息。",
                            "Split practice into shorter sets with breaks.",
                        ),
                        verification_method: BilingualText::new(
                            "对比连续 5 局后半程差值。",
                            "Track the half-to-half gap across 5 runs.",
                        ),
                    }),
                    evidence: vec![MetricTrace {
                        metric_key: "half_acc_diff_pp".to_string(),
                        label: BilingualText::new("前后半程差", "Half diff"),
                        observed_value: -12.0,
                        baseline_value: None,
                        unit: "pp".to_string(),
                        sample_size: 50,
                        time_range: Some(TimeRangeSec {
                            start_sec: 30.0,
                            end_sec: 60.0,
                        }),
                        example_shot_ids: vec![72],
                    }],
                    time_ranges: vec![TimeRangeSec {
                        start_sec: 30.0,
                        end_sec: 60.0,
                    }],
                }]
            },
            strengths: Vec::new(),
            secondary_findings: Vec::new(),
            abstentions: Vec::new(),
            history_comparison: None,
            score_attribution: None,
            summary_line: BilingualText::new("总结中文", "English summary"),
        }
    }

    fn run_card_frame(width: f32, ppp: f32, lang: UiLang, report: &DiagnosisReport) -> DiagnosisCardAction {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(ppp);
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 900.0),
            )),
            ..Default::default()
        };
        let mut action = DiagnosisCardAction::default();
        let output = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                action = render_session_diagnosis_card(ui, report, lang);
            });
        });
        assert!(!output.shapes.is_empty(), "应产出非空渲染图元");
        action
    }

    #[test]
    fn renders_zh_en_and_abstained_in_normal_and_narrow_scaled_viewports() {
        let trusted = sample_diagnosis_report(GateStatus::Trusted);
        let abstained = sample_diagnosis_report(GateStatus::Abstained);
        let _ = run_card_frame(960.0, 1.0, UiLang::Zh, &trusted);
        let _ = run_card_frame(960.0, 1.0, UiLang::En, &trusted);
        let _ = run_card_frame(460.0, 1.35, UiLang::Zh, &trusted);
        let _ = run_card_frame(460.0, 1.35, UiLang::En, &abstained);
    }

    #[test]
    fn clicking_evidence_jump_button_returns_action() {
        let ctx = egui::Context::default();
        let report = sample_diagnosis_report(GateStatus::Trusted);
        let mut jump_rect: Option<egui::Rect> = None;

        // 第一帧找到“查看区间”按钮位置
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(820.0, 720.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = render_session_diagnosis_card(ui, &report, UiLang::Zh);
                });
            },
        );
        ctx.memory(|m| {
            let _ = m;
        });

        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(820.0, 720.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = render_session_diagnosis_card(ui, &report, UiLang::Zh);
                });
            },
        );
        for clipped in &out.shapes {
            if let egui::Shape::Text(t) = &clipped.shape {
                if t.galley.text().contains("查看区间") {
                    jump_rect = Some(t.visual_bounding_rect());
                }
            }
        }
        let pos = jump_rect.expect("应渲染“查看区间”按钮").center();
        let mut action = DiagnosisCardAction::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(820.0, 720.0),
                )),
                events: vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = render_session_diagnosis_card(ui, &report, UiLang::Zh);
                });
            },
        );
        assert_eq!(
            action.jump_to_time_range_sec,
            Some(TimeRangeSec {
                start_sec: 30.0,
                end_sec: 60.0
            })
        );
    }
}
