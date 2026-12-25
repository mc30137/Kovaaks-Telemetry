//! 本局自动诊断卡片与按需缓存组件（Warm Matte Obsidian 设计语言）。
//!
//! 严格遵循纯视图契约：不持有或写入 `&mut KovaaksCoachApp`，
//! 仅消费 `&DiagnosisReport` + `DiagnosisJumpContext` 并返回轻量跳转动作 [`DiagnosisCardAction`]。

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use eframe::egui::{self, Color32, Margin, RichText, Stroke};

use crate::collector::perf_watcher::PerfDecodedRun;
use crate::diagnosis::{
    baseline::{earlier_epoch, HistoryBaseline}, diagnose_with_prior, gate::resolve_mechanism_profile,
    DiagnosisConfig, DiagnosisFinding, DiagnosisInput, DiagnosisLang, DiagnosisReport,
    EpistemicLevel, FindingPolarity, GateStatus, TimeRangeSec,
};
use crate::gui::data::{normalize_scenario_key, SessionSummaryEntry};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::replay_math::ReplaySequence;
use crate::gui::theme::{palette, semibold_font, type_scale, RichTextExt};
use crate::gui::widgets::{hairline_h, paint_left_accent_bar};
use crate::types::AiCoachSessionReport;

// Bound synchronous JSON reads per UI update, not the number of valid prior runs.
const READS_PER_UPDATE: usize = 4;

struct PendingHistory {
    paths: std::vec::IntoIter<PathBuf>,
    baseline: HistoryBaseline,
}

/// 卡片交互回传动作（仅在对应位置真实可定位时才会触发）
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DiagnosisCardAction {
    pub jump_to_replay_window: Option<(u32, u32)>,
    pub jump_to_replay_shot: Option<u32>,
    pub jump_to_timeline_shot: Option<u32>,
}

/// 诚实跳转能力上下文（用于校验回放区间 / 枪号是否真实可定位）
pub struct DiagnosisJumpContext<'a> {
    pub report: &'a AiCoachSessionReport,
    pub replay: Option<&'a ReplaySequence>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DiagnosisCacheKey {
    session_path: Option<PathBuf>,
    timestamp_utc: String,
    scenario_hash: String,
    history_fingerprint: u64,
    perf_ready: bool,
}

/// 本局诊断按需缓存：仅在切换对局、历史集合变更或 `.perf` 就绪态变化时重算；
/// 中英文切换零重算（`DiagnosisReport` 原生携带双语）。
#[derive(Default)]
pub struct SessionDiagnosisCache {
    cached_key: Option<DiagnosisCacheKey>,
    cached_report: Option<DiagnosisReport>,
    pending: Option<PendingHistory>,
}

impl SessionDiagnosisCache {
    /// 切局、删局或切换数据目录时主动失效
    pub fn invalidate(&mut self) {
        self.cached_key = None;
        self.cached_report = None;
        self.pending = None;
    }

    fn compute_history_fingerprint(
        scenario_key: &str,
        current_path: Option<&Path>,
        sessions: &[SessionSummaryEntry],
    ) -> u64 {
        let mut hasher = DefaultHasher::new();
        for s in sessions {
            if normalize_scenario_key(&s.scenario_name) != scenario_key {
                continue;
            }
            if current_path.is_some_and(|p| s.path == p) {
                continue;
            }
            s.path.hash(&mut hasher);
            s.epoch_ms.hash(&mut hasher);
            s.official_score.to_bits().hash(&mut hasher);
            s.is_incomplete.hash(&mut hasher);
            s.had_pause.hash(&mut hasher);
            s.modified_epoch_secs.hash(&mut hasher);
        }
        hasher.finish()
    }

    /// None 表示仍在逐页核对，不能把未完成扫描显示为基线不足。
    /// comparable_runs 只计通过完整筛选且去重的历史局，不计已读文件数。
    pub(crate) fn get_or_compute(
        &mut self,
        report: &AiCoachSessionReport,
        session_path: Option<&Path>,
        sessions: &[SessionSummaryEntry],
        perf_run: Option<&PerfDecodedRun>,
    ) -> Option<&DiagnosisReport> {
        let scenario_key = normalize_scenario_key(&report.session_meta.scenario_name);
        let key = DiagnosisCacheKey {
            session_path: session_path.map(Path::to_path_buf),
            timestamp_utc: report.session_meta.timestamp_utc.clone(),
            scenario_hash: report.session_meta.scenario_hash.clone(),
            history_fingerprint: Self::compute_history_fingerprint(
                &scenario_key,
                session_path,
                sessions,
            ),
            perf_ready: perf_run.is_some(),
        };

        if self.cached_key.as_ref() == Some(&key) && self.pending.is_none() {
            return self.cached_report.as_ref();
        }
        let config = DiagnosisConfig::default();
        let mechanism = resolve_mechanism_profile(report, perf_run);
        if self.cached_key.as_ref() != Some(&key) {
            let paths = sessions
                .iter()
                .filter(|s| {
                    !session_path.is_some_and(|p| s.path == p)
                        && normalize_scenario_key(&s.scenario_name) == scenario_key
                        && earlier_epoch(&report.session_meta.timestamp_utc, &s.timestamp_utc)
                            .is_some()
                        // 只排除由轻量报告头已能确定不满足 is_comparable 的局。
                        // 空候选 hash、未知机制/参数等仍交给完整 JSON 验证。
                        && !report.session_meta.scenario_hash.is_empty()
                        && (s.scenario_hash.is_empty()
                            || s.scenario_hash == report.session_meta.scenario_hash)
                        && !s.is_backfill
                        && !s.is_synthetic
                        && !s.is_empty_run
                        && !s.is_incomplete
                        && !s.had_pause
                })
                .map(|s| s.path.clone())
                .collect::<Vec<_>>()
                .into_iter();
            self.cached_key = Some(key);
            self.cached_report = None;
            self.pending = Some(PendingHistory {
                paths,
                baseline: HistoryBaseline::empty(report, mechanism, &config),
            });
        }
        if let Some(pending) = self.pending.as_mut() {
            for path in pending.paths.by_ref().take(READS_PER_UPDATE) {
                if let Some(prior) = fs::read(&path)
                    .ok()
                    .and_then(|raw| serde_json::from_slice::<AiCoachSessionReport>(&raw).ok())
                {
                    pending
                        .baseline
                        .consider(report, &prior, mechanism, &config);
                }
            }
            if pending.paths.len() != 0 {
                return None;
            }
            let prior = self.pending.take().expect("pending scan").baseline;
            self.cached_report = Some(diagnose_with_prior(
                &DiagnosisInput {
                    report,
                    history_reports: &[],
                    perf_run,
                    prior_perf_runs: &[],
                },
                &config,
                |_| prior,
            ));
        }
        self.cached_report.as_ref()
    }
}

fn to_diag_lang(lang: UiLang) -> DiagnosisLang {
    match lang {
        UiLang::Zh => DiagnosisLang::Zh,
        UiLang::En => DiagnosisLang::En,
    }
}

fn epistemic_badge(level: EpistemicLevel, lang: UiLang) -> (&'static str, Color32) {
    match level {
        EpistemicLevel::DirectObservation => (tr(lang, "直接观测", "Observed"), palette::GREEN),
        EpistemicLevel::StatisticalInference => (
            tr(lang, "统计推断", "Inferred"),
            palette::ACC_CYAN,
        ),
        EpistemicLevel::CannotDetermine => (tr(lang, "无法判断", "Uncertain"), palette::AMBER),
    }
}

fn render_pill(ui: &mut egui::Ui, text: &str, fill: Color32, fg: Color32) {
    egui::Frame::none()
        .fill(fill)
        .rounding(4.0)
        .inner_margin(Margin::symmetric(6.0, 2.0))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .font(semibold_font(ui.ctx(), type_scale::FOOTNOTE))
                    .color(fg),
            );
        });
}

fn range_to_secs(range: TimeRangeSec) -> Option<(u32, u32)> {
    if !range.start_sec.is_finite() || !range.end_sec.is_finite() {
        return None;
    }
    let s = range.start_sec.max(0.0).floor() as u32;
    let e = range.end_sec.max(0.0).ceil() as u32;
    (e > s).then_some((s, e))
}

fn render_finding_block(
    ui: &mut egui::Ui,
    finding: &DiagnosisFinding,
    idx: usize,
    lang: UiLang,
    dlang: DiagnosisLang,
    jump_ctx: Option<&DiagnosisJumpContext<'_>>,
    action: &mut DiagnosisCardAction,
) {
    let accent = match finding.polarity {
        FindingPolarity::Issue => palette::ORANGE,
        FindingPolarity::Strength => palette::GREEN,
        FindingPolarity::Context => palette::ACC_CYAN,
    };
    let (ep_label, ep_color) = epistemic_badge(finding.epistemic, lang);

    let frame_resp = egui::Frame::none()
        .fill(palette::BG_CARD_ALT)
        .stroke(Stroke::new(1.0_f32, palette::BORDER_SUBTLE))
        .rounding(6.0)
        .inner_margin(Margin::symmetric(11.0, 8.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                render_pill(ui, ep_label, palette::tint(ep_color, 44), ep_color);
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
                        tr(lang, "下一步建议：", "Next step: "),
                        sug.drill_action.get(dlang)
                    ))
                    .size(11.5)
                    .color(palette::TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new(format!(
                        "{}{}",
                        tr(lang, "如何验证：", "How to verify: "),
                        sug.verification_method.get(dlang)
                    ))
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                );
            }

            // 诚实跳转按钮：仅当回放侧车或逐发事件中真实存在可定位目标时才显示
            let first_range = finding
                .time_ranges
                .first()
                .copied()
                .or_else(|| finding.evidence.iter().find_map(|e| e.time_range));
            let first_shot = finding
                .evidence
                .iter()
                .find_map(|e| e.example_shot_ids.first().copied());

            let verified_win = jump_ctx.and_then(|jc| {
                let (s, e) = range_to_secs(first_range?)?;
                let rp = jc.replay?;
                (rp.is_playable() && rp.window_time_ms(s, e, jc.report).is_some())
                    .then_some((s, e))
            });
            let verified_replay_shot = jump_ctx.and_then(|jc| {
                let id = first_shot?;
                let rp = jc.replay?;
                (rp.is_playable() && rp.shot_time_ms(id, jc.report).is_some()).then_some(id)
            });
            let verified_timeline_shot = jump_ctx.and_then(|jc| {
                let id = first_shot?;
                jc.report
                    .shot_events
                    .iter()
                    .any(|s| s.shot_id == id)
                    .then_some(id)
            });

            if verified_win.is_some()
                || verified_replay_shot.is_some()
                || verified_timeline_shot.is_some()
            {
                ui.add_space(5.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 4.0);
                    if let Some((s, e)) = verified_win {
                        let label = format!(
                            "{} {s}–{e}s",
                            tr(lang, "慢放该区间", "Replay window")
                        );
                        if ui.small_button(label).clicked() {
                            action.jump_to_replay_window = Some((s, e));
                        }
                    }
                    if let Some(id) = verified_replay_shot {
                        let label = format!("{} #{id}", tr(lang, "回放问题枪", "Replay shot"));
                        if ui.small_button(label).clicked() {
                            action.jump_to_replay_shot = Some(id);
                        }
                    }
                    if let Some(id) = verified_timeline_shot {
                        let label = format!("{} #{id}", tr(lang, "逐发时序", "Timeline"));
                        if ui.small_button(label).clicked() {
                            action.jump_to_timeline_shot = Some(id);
                        }
                    }
                });
            }

            // 可展开的原始证据与审慎说明（默认折叠，避免把统计术语直接堆给玩家）
            if !finding.evidence.is_empty() || !finding.possible_factors.is_empty() {
                ui.add_space(4.0);
                egui::CollapsingHeader::new(
                    RichText::new(tr(lang, "查看原始证据与说明", "Evidence & details"))
                        .size(11.0)
                        .color(palette::TEXT_MUTED),
                )
                .id_source(("diag_evidence", idx, format!("{:?}", finding.code)))
                .show(ui, |ui| {
                    for ev in &finding.evidence {
                        let base_txt = ev
                            .baseline_value
                            .map(|b| format!(" / {} {b:.2} {}", tr(lang, "基线", "base"), ev.unit))
                            .unwrap_or_default();
                        let span_txt = ev
                            .time_range
                            .map(|r| format!(" · {:.1}–{:.1}s", r.start_sec, r.end_sec))
                            .unwrap_or_default();
                        ui.label(
                            RichText::new(format!(
                                "• {}：{:.2} {}{base_txt}（n={}{span_txt}）",
                                ev.label.get(dlang),
                                ev.observed_value,
                                ev.unit,
                                ev.sample_size
                            ))
                            .size(11.0)
                            .color(palette::TEXT_SECONDARY),
                        );
                    }
                    for factor in &finding.possible_factors {
                        ui.label(
                            RichText::new(format!(
                                "• {}：{}",
                                tr(lang, "其他可能", "Note"),
                                factor.get(dlang)
                            ))
                            .size(10.5)
                            .color(palette::TEXT_MUTED),
                        );
                    }
                });
            }
        });
    paint_left_accent_bar(ui, frame_resp.response.rect, accent);
}

/// 渲染多局聚合模式下的轻量提示条（避免将聚合均值误作单局诊断）
pub fn render_aggregated_diagnosis_notice(ui: &mut egui::Ui, run_count: usize, lang: UiLang) {
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0_f32, palette::BORDER_SUBTLE))
        .rounding(6.0)
        .inner_margin(Margin::symmetric(12.0, 8.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(match lang {
                    UiLang::Zh => format!(
                        "当前为 {run_count} 局聚合视图；本局自动诊断仅针对单局对局，切换回“当前对局”即可查看。"
                    ),
                    UiLang::En => format!(
                        "Viewing {run_count}-run aggregate; session diagnosis applies to single runs. Switch to Current Run to view."
                    ),
                })
                .size(11.5)
                .color(palette::TEXT_MUTED),
            );
        });
}

/// 渲染正式接入历史对局页面的本局自动诊断卡片
pub fn render_session_diagnosis_card(
    ui: &mut egui::Ui,
    report: &DiagnosisReport,
    lang: UiLang,
    jump_ctx: Option<&DiagnosisJumpContext<'_>>,
) -> DiagnosisCardAction {
    let dlang = to_diag_lang(lang);
    let mut action = DiagnosisCardAction::default();

    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0_f32, palette::BORDER))
        .rounding(8.0)
        .inner_margin(Margin::symmetric(14.0, 11.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(8.0, 4.0);
                ui.label(
                    RichText::new(tr(lang, "本局自动诊断", "Session Diagnosis"))
                        .font(semibold_font(ui.ctx(), type_scale::BODY))
                        .color(palette::TEXT_PRIMARY),
                );
                let (status_label, status_color) = match report.gate.status {
                    GateStatus::Trusted => (tr(lang, "可参考", "Trusted"), palette::GREEN),
                    GateStatus::LimitedEvidence => (
                        tr(lang, "部分受限", "Limited"),
                        palette::AMBER,
                    ),
                    GateStatus::Abstained => (tr(lang, "暂不诊断", "Abstained"), palette::RED),
                };
                render_pill(
                    ui,
                    status_label,
                    status_color,
                    palette::contrast_text_on(status_color),
                );
                if let Some(hc) = &report.history_comparison {
                    let hint = match lang {
                        UiLang::Zh if hc.baseline_ready => {
                            format!("已对比 {} 局同配置历史", hc.comparable_runs)
                        }
                        UiLang::Zh => {
                            format!("历史可比局 {}（满 5 局启用对比）", hc.comparable_runs)
                        }
                        UiLang::En if hc.baseline_ready => {
                            format!("Compared with {} prior runs", hc.comparable_runs)
                        }
                        UiLang::En => {
                            format!("{} comparable runs (needs 5)", hc.comparable_runs)
                        }
                    };
                    ui.label(
                        RichText::new(hint)
                            .size(11.0)
                            .color(palette::TEXT_MUTED),
                    );
                }
            });

            ui.add_space(4.0);
            ui.label(
                RichText::new(report.summary_line.get(dlang))
                    .size(12.5)
                    .color(palette::TEXT_SECONDARY),
            );

            if report.gate.status == GateStatus::Abstained {
                ui.add_space(5.0);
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
                ui.add_space(7.0);
                hairline_h(ui);
                ui.add_space(7.0);
                for (idx, finding) in report.primary_findings.iter().enumerate() {
                    render_finding_block(ui, finding, idx, lang, dlang, jump_ctx, &mut action);
                    ui.add_space(6.0);
                }
            }

            if !report.strengths.is_empty() {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(tr(lang, "值得保留的优点", "Verified Strengths"))
                        .font(semibold_font(ui.ctx(), type_scale::FOOTNOTE))
                        .color(palette::GREEN),
                );
                ui.add_space(4.0);
                for (idx, strength) in report.strengths.iter().enumerate() {
                    render_finding_block(
                        ui,
                        strength,
                        100 + idx,
                        lang,
                        dlang,
                        jump_ctx,
                        &mut action,
                    );
                    ui.add_space(5.0);
                }
            }

            if !report.abstentions.is_empty() || !report.gate.reasons.is_empty() {
                egui::CollapsingHeader::new(
                    RichText::new(format!(
                        "{} ({})",
                        tr(lang, "因数据或样本不足暂未评估", "Skipped topics (limited data)"),
                        report.abstentions.len()
                    ))
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                )
                .id_source("session_diagnosis_abstentions")
                .show(ui, |ui| {
                    for rs in &report.gate.reasons {
                        ui.label(
                            RichText::new(format!("• {}", rs.get(dlang)))
                                .size(11.0)
                                .color(palette::AMBER),
                        );
                    }
                    for ab in &report.abstentions {
                        ui.label(
                            RichText::new(format!("• {}", ab.reason.get(dlang)))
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
        AbstentionNotice, ActionSuggestion, BilingualText, DiagnosisCode, FindingSeverity,
        HistoryComparisonSummary, MechanismProfile, MetricTrace, QualityGateResult,
        DIAGNOSIS_SCHEMA_VERSION,
    };
    use crate::types::ShotEventRecord;

    fn sample_diagnosis_report(status: GateStatus) -> DiagnosisReport {
        DiagnosisReport {
            schema_version: DIAGNOSIS_SCHEMA_VERSION.to_string(),
            scenario_name: "1wall 6targets small".to_string(),
            mechanism: MechanismProfile::StaticClick,
            gate: QualityGateResult {
                status,
                reasons: match status {
                    GateStatus::Abstained => vec![BilingualText::new(
                        "本局检测到中途暂停，时间轴与节奏指标不可比。",
                        "A mid-run pause was detected; timing metrics are not comparable.",
                    )],
                    GateStatus::LimitedEvidence => vec![BilingualText::new(
                        "旧版报告缺少开火帧角速度字段，将跳过局内速度-命中分层检验。",
                        "Legacy report lacks shot angular speed; intra-run speed-accuracy skipped.",
                    )],
                    GateStatus::Trusted => Vec::new(),
                },
                available_signals: vec!["shot_events".to_string()],
                missing_signals: Vec::new(),
            },
            primary_findings: if status == GateStatus::Abstained {
                Vec::new()
            } else {
                vec![
                    DiagnosisFinding {
                        code: DiagnosisCode::EarlyClickDominance,
                        polarity: FindingPolarity::Issue,
                        severity: FindingSeverity::High,
                        epistemic: EpistemicLevel::DirectObservation,
                        priority_score: 72.0,
                        headline: BilingualText::new(
                            "脱靶多发生在准星尚未进入目标时",
                            "Most analyzed misses clicked before entering the target",
                        ),
                        observation: BilingualText::new(
                            "在可分析的 18 次空枪中，44% 在开火后 60 ms 内才到达靶面（平均早按 28 ms）。",
                            "Across 18 classified misses, 44% crossed target within 60 ms after firing (avg 28 ms early).",
                        ),
                        possible_factors: Vec::new(),
                        suggestion: Some(ActionSuggestion {
                            drill_action: BilingualText::new(
                                "练习“准星进靶确认后再击发”，先用稍大目标建立同步感。",
                                "Confirm the crosshair inside the target before clicking.",
                            ),
                            verification_method: BilingualText::new(
                                "复测 5 局观察早按空枪占比是否下降。",
                                "Track early-click miss share over the next 5 runs.",
                            ),
                        }),
                        evidence: vec![MetricTrace {
                            metric_key: "early_click_pct".to_string(),
                            label: BilingualText::new("早按空枪占比", "Early-click miss share"),
                            observed_value: 44.4,
                            baseline_value: None,
                            unit: "%".to_string(),
                            sample_size: 18,
                            time_range: None,
                            example_shot_ids: vec![7],
                        }],
                        time_ranges: Vec::new(),
                    },
                    DiagnosisFinding {
                        code: DiagnosisCode::SecondHalfAccuracyDrop,
                        polarity: FindingPolarity::Issue,
                        severity: FindingSeverity::Medium,
                        epistemic: EpistemicLevel::StatisticalInference,
                        priority_score: 58.0,
                        headline: BilingualText::new(
                            "后半程命中率明显低于前半程",
                            "Second-half accuracy dropped below the first half",
                        ),
                        observation: BilingualText::new(
                            "后半程（30–60s）命中率 78.0%，比前半程低 12.0 个百分点。",
                            "Second-half accuracy (30–60s) was 78.0%, down 12.0 pp.",
                        ),
                        possible_factors: vec![BilingualText::new(
                            "仅凭表现无法确认原因；可能涉及节奏变化或目标刷新差异。",
                            "Performance data alone cannot prove the cause.",
                        )],
                        suggestion: Some(ActionSuggestion {
                            drill_action: BilingualText::new(
                                "把练习拆成 30 秒短组并穿插短暂休息。",
                                "Split practice into shorter 30s sets with brief breaks.",
                            ),
                            verification_method: BilingualText::new(
                                "连续对比 5 局前后半程命中率差值。",
                                "Track the half-to-half gap across 5 runs.",
                            ),
                        }),
                        evidence: vec![MetricTrace {
                            metric_key: "half_acc_diff_pp".to_string(),
                            label: BilingualText::new("前后半程差", "Half diff"),
                            observed_value: -12.0,
                            baseline_value: Some(-1.0),
                            unit: "pp".to_string(),
                            sample_size: 50,
                            time_range: Some(TimeRangeSec {
                                start_sec: 30.0,
                                end_sec: 60.0,
                            }),
                            example_shot_ids: Vec::new(),
                        }],
                        time_ranges: vec![TimeRangeSec {
                            start_sec: 30.0,
                            end_sec: 60.0,
                        }],
                    },
                ]
            },
            strengths: if status == GateStatus::Trusted {
                vec![DiagnosisFinding {
                    code: DiagnosisCode::HistoricalStrength,
                    polarity: FindingPolarity::Strength,
                    severity: FindingSeverity::Low,
                    epistemic: EpistemicLevel::DirectObservation,
                    priority_score: 52.0,
                    headline: BilingualText::new(
                        "高于个人近期常见水平（+4.8%）",
                        "Above your usual comparable score (+4.8%)",
                    ),
                    observation: BilingualText::new(
                        "本局得分 875.0，超过同配置 32 局历史中位数 835.0。",
                        "Score 875.0 topped your median (835.0) across 32 comparable runs.",
                    ),
                    possible_factors: Vec::new(),
                    suggestion: None,
                    evidence: Vec::new(),
                    time_ranges: Vec::new(),
                }]
            } else {
                Vec::new()
            },
            secondary_findings: Vec::new(),
            abstentions: if status == GateStatus::LimitedEvidence {
                vec![AbstentionNotice {
                    topic: "speed_accuracy_intra".to_string(),
                    reason: BilingualText::new(
                        "旧版报告缺少开火帧角速度字段，已跳过局内速度-命中分层检验。",
                        "Legacy report lacks shot angular speed.",
                    ),
                }]
            } else {
                Vec::new()
            },
            history_comparison: if status == GateStatus::Abstained {
                None
            } else {
                Some(HistoryComparisonSummary {
                    comparable_runs: 32,
                    baseline_ready: true,
                    score_median: Some(835.0),
                    score_iqr: Some(40.0),
                    score_delta_pct: Some(4.8),
                    score_percentile_rank: Some(78.0),
                    accuracy_delta_pp: Some(1.5),
                    fire_rate_delta_pct: Some(2.0),
                    tracking_tot_delta_pp: None,
                })
            },
            score_attribution: None,
            summary_line: match status {
                GateStatus::Abstained => BilingualText::new(
                    "本局数据未通过完整性检查，已主动弃权，请以官方基础成绩为准。",
                    "Data quality checks did not pass; diagnosis abstained.",
                ),
                _ => BilingualText::new(
                    "优先关注：脱靶多发生在准星尚未进入目标时。",
                    "Top focus: Most analyzed misses clicked before entering the target.",
                ),
            },
        }
    }

    fn make_session_report_with_shot(id: u32) -> AiCoachSessionReport {
        let mut r = AiCoachSessionReport {
            schema_version: "1.0.0".to_string(),
            ..Default::default()
        };
        r.session_meta.scenario_name = "1wall 6targets small".to_string();
        r.session_meta.scenario_hash = "h1".to_string();
        r.session_meta.timestamp_utc = "2026-12-25T05:00:00Z".to_string();
        r.session_meta.duration_sec = 60.0;
        r.shot_events.push(ShotEventRecord {
            shot_id: id,
            t_ms: 4200.0,
            is_hit: false,
            ..Default::default()
        });
        r
    }

    #[test]
    fn honest_jump_buttons_hidden_without_replay_or_shot_evidence() {
        let ctx = egui::Context::default();
        let diag = sample_diagnosis_report(GateStatus::Trusted);
        let empty_report = AiCoachSessionReport::default();
        let jctx = DiagnosisJumpContext {
            report: &empty_report,
            replay: None,
        };
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 800.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = render_session_diagnosis_card(ui, &diag, UiLang::Zh, Some(&jctx));
                });
            },
        );
        let all_text: String = out
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert!(!all_text.contains("慢放该区间"), "无回放侧车时严禁虚构区间跳转");
        assert!(!all_text.contains("回放问题枪"), "无回放侧车时严禁虚构回放按钮");
        assert!(!all_text.contains("逐发时序"), "无对应枪号时严禁虚构时序按钮");
    }

    #[test]
    fn clicking_timeline_button_when_shot_exists_returns_action() {
        let ctx = egui::Context::default();
        let diag = sample_diagnosis_report(GateStatus::Trusted);
        let rep = make_session_report_with_shot(7);
        let jctx = DiagnosisJumpContext {
            report: &rep,
            replay: None,
        };
        let mut target: Option<egui::Rect> = None;
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 800.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = render_session_diagnosis_card(ui, &diag, UiLang::Zh, Some(&jctx));
                });
            },
        );
        for clipped in &out.shapes {
            if let egui::Shape::Text(t) = &clipped.shape {
                if t.galley.text().contains("逐发时序") {
                    target = Some(t.visual_bounding_rect());
                }
            }
        }
        let pos = target.expect("存在真实枪号 #7 时应显示逐发时序按钮").center();
        let mut action = DiagnosisCardAction::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 800.0),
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
                    action = render_session_diagnosis_card(ui, &diag, UiLang::Zh, Some(&jctx));
                });
            },
        );
        assert_eq!(action.jump_to_timeline_shot, Some(7));
        assert_eq!(action.jump_to_replay_shot, None);
    }

    #[test]
    fn cache_hits_same_key_and_invalidates_on_change() {
        let mut cache = SessionDiagnosisCache::default();
        let rep = make_session_report_with_shot(1);
        let p = PathBuf::from("a.json");
        let _ = cache.get_or_compute(&rep, Some(&p), &[], None);
        let key1 = cache.cached_key.clone().unwrap();
        let _ = cache.get_or_compute(&rep, Some(&p), &[], None);
        assert_eq!(cache.cached_key.as_ref(), Some(&key1));

        let p2 = PathBuf::from("b.json");
        let _ = cache.get_or_compute(&rep, Some(&p2), &[], None);
        assert_ne!(cache.cached_key.as_ref(), Some(&key1));

        cache.invalidate();
        assert!(cache.cached_key.is_none());
        assert!(cache.cached_report.is_none());
    }

    /// 真实原生 egui 无头截图导出（设置 KOVAAKS_DIAG_SHOT_DIR 后通过 `-- --ignored` 运行）
    #[test]
    #[ignore]
    fn capture_session_diagnosis_screenshots_from_env() {
        let out_dir = PathBuf::from(
            std::env::var("KOVAAKS_DIAG_SHOT_DIR").expect("请设置 KOVAAKS_DIAG_SHOT_DIR"),
        );
        let render = |name: &str, size: egui::Vec2, ppp: f32, lang: UiLang, status: GateStatus, expand_first: bool| {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(ppp);
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let diag = sample_diagnosis_report(status);
            let rep = make_session_report_with_shot(7);
            let jctx = DiagnosisJumpContext {
                report: &rep,
                replay: None,
            };
            let mut full = None;
            for frame in 0..3 {
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                };
                if frame == 1 && expand_first {
                    ctx.data_mut(|d| {
                        let id = egui::Id::new(("diag_evidence", 0usize, format!("{:?}", DiagnosisCode::EarlyClickDominance)));
                        d.insert_persisted(id, true);
                    });
                }
                full = Some(ctx.run(raw, |ctx| {
                    egui::CentralPanel::default()
                        .frame(
                            egui::Frame::none()
                                .fill(palette::BG_ROOT)
                                .inner_margin(Margin::same(16.0)),
                        )
                        .show(ctx, |ui| {
                            egui::ScrollArea::vertical().show(ui, |ui| {
                                let _ = render_session_diagnosis_card(
                                    ui,
                                    &diag,
                                    lang,
                                    Some(&jctx),
                                );
                            });
                        });
                }));
            }
            crate::gui::screenshot::render_to_png(
                &ctx,
                full.unwrap(),
                size,
                ppp,
                palette::BG_ROOT,
                &out_dir.join(name),
            )
            .unwrap_or_else(|e| panic!("写出 {name} 失败: {e}"));
        };

        render("1_history_diagnosis_zh_desktop.png", egui::vec2(1040.0, 620.0), 1.0, UiLang::Zh, GateStatus::Trusted, true);
        render("2_history_diagnosis_zh_narrow_135.png", egui::vec2(640.0, 680.0), 1.35, UiLang::Zh, GateStatus::Trusted, false);
        render("3_history_diagnosis_en_desktop.png", egui::vec2(1040.0, 620.0), 1.0, UiLang::En, GateStatus::Trusted, true);
        render("4_history_diagnosis_limited_legacy.png", egui::vec2(960.0, 560.0), 1.0, UiLang::Zh, GateStatus::LimitedEvidence, false);
        render("5_history_diagnosis_abstained.png", egui::vec2(920.0, 320.0), 1.0, UiLang::Zh, GateStatus::Abstained, false);
        println!("diag_screenshots_written={}", out_dir.display());
    }
}
