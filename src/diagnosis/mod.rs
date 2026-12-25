//! 第一版本局自动诊断引擎（`src/diagnosis`）。
//!
//! 纯内存、零联网、零外部大模型依赖，将单局遥测报告（及可选历史可比局与 `.perf` 逐秒曲线）
//! 转化为普通玩家可直接理解的 1–3 条核心结论、真实正反馈与可验证训练建议。

pub mod baseline;
pub mod gate;
pub mod ranking;
pub mod rules_clicking;
pub mod rules_temporal;
pub mod rules_tracking;
pub mod schema;
pub mod stats;

#[cfg(test)]
mod tests;

pub use ranking::contains_forbidden_causal_claim;
pub use schema::{
    AbstentionNotice, ActionSuggestion, BilingualText, DiagnosisCode, DiagnosisConfig,
    DiagnosisFinding, DiagnosisInput, DiagnosisLang, DiagnosisReport, EpistemicLevel,
    FindingPolarity, FindingSeverity, GateStatus, HistoryComparisonSummary, MechanismProfile,
    MetricTrace, OverviewTrendKind, OverviewTrendSlot, QualityGateResult, ScoreAttribution,
    ScoreContributorItem, TimeRangeSec, DIAGNOSIS_SCHEMA_VERSION,
};

use baseline::{build_history_baseline, HistoryBaseline};
use gate::{evaluate_quality_gate, resolve_mechanism_profile};
use ranking::{build_summary_line, select_and_rank_findings};
use rules_clicking::evaluate_clicking_rules;
use rules_temporal::evaluate_temporal_and_attribution;
use rules_tracking::evaluate_tracking_rules;

/// 使用默认统计护栏参数运行本局自动诊断
pub fn diagnose_session(input: &DiagnosisInput<'_>) -> DiagnosisReport {
    diagnose_session_with_config(input, &DiagnosisConfig::default())
}

/// 使用自定义配置参数运行本局自动诊断（无磁盘 I/O，无全局状态）
pub fn diagnose_session_with_config(
    input: &DiagnosisInput<'_>,
    config: &DiagnosisConfig,
) -> DiagnosisReport {
    diagnose_with_prior(input, config, |mechanism| {
        build_history_baseline(input.report, input.history_reports, mechanism, config)
    })
}

/// Share evaluation after the UI has streamed its eligible reports from disk.
pub(crate) fn diagnose_with_prior(
    input: &DiagnosisInput<'_>, config: &DiagnosisConfig,
    make_prior: impl FnOnce(MechanismProfile) -> HistoryBaseline,
) -> DiagnosisReport {
    let report = input.report;
    let mechanism = resolve_mechanism_profile(report, input.perf_run);
    let gate = evaluate_quality_gate(report, mechanism, input.perf_run, config);

    if gate.status == GateStatus::Abstained {
        let summary_line = build_summary_line(gate.status, &[], &[]);
        return DiagnosisReport {
            schema_version: DIAGNOSIS_SCHEMA_VERSION.to_string(),
            scenario_name: report.session_meta.scenario_name.clone(),
            mechanism,
            gate,
            primary_findings: Vec::new(),
            strengths: Vec::new(),
            secondary_findings: Vec::new(),
            abstentions: Vec::new(),
            history_comparison: None,
            score_attribution: None,
            summary_line,
        };
    }

    let baseline = make_prior(mechanism);
    let history_comparison = Some(baseline.to_summary());
    let mut findings = Vec::new();
    let mut abstentions = Vec::new();

    let score_attribution = evaluate_temporal_and_attribution(
        input,
        mechanism,
        &baseline,
        config,
        &mut findings,
        &mut abstentions,
    );
    evaluate_clicking_rules(
        report,
        mechanism,
        &baseline,
        config,
        &mut findings,
        &mut abstentions,
    );
    evaluate_tracking_rules(
        report,
        mechanism,
        &baseline,
        config,
        &mut findings,
        &mut abstentions,
    );

    let (primary_findings, strengths, secondary_findings) =
        select_and_rank_findings(findings, config);
    let summary_line = build_summary_line(gate.status, &primary_findings, &strengths);

    DiagnosisReport {
        schema_version: DIAGNOSIS_SCHEMA_VERSION.to_string(),
        scenario_name: report.session_meta.scenario_name.clone(),
        mechanism,
        gate,
        primary_findings,
        strengths,
        secondary_findings,
        abstentions,
        history_comparison,
        score_attribution,
        summary_line,
    }
}
