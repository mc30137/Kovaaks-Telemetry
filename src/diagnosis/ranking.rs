//! 结论去重、Top 1–3 精选排序、摘要句生成与未测量因果词护栏。

use std::collections::HashSet;

use super::schema::{
    BilingualText, DiagnosisCode, DiagnosisConfig, DiagnosisFinding, FindingPolarity, GateStatus,
};

/// 禁止将未直接测量的生理/心理状态当作诊断断言词的检查表（供单测与真实语料回归校验）
const FORBIDDEN_CAUSAL_TERMS: &[&str] = &[
    "疲劳",
    "注意力下降",
    "热身不足",
    "手抖",
    "手部紧张",
    "心理紧张",
    "紧张导致",
    "心态崩了",
    "过于保守",
    "fatigue",
    "tired",
    "exhausted",
    "nervous",
    "anxiety",
    "mental tilt",
    "shaky hands",
];

/// 检查文案中是否出现被禁止的未测量因果断言词
pub fn contains_forbidden_causal_claim(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    FORBIDDEN_CAUSAL_TERMS
        .iter()
        .copied()
        .find(|term| lower.contains(&term.to_lowercase()))
}

/// 将候选结论去重并拆分为 `(primary_findings[..=3], strengths[..=2], secondary_findings)`
pub fn select_and_rank_findings(
    mut all: Vec<DiagnosisFinding>,
    config: &DiagnosisConfig,
) -> (
    Vec<DiagnosisFinding>,
    Vec<DiagnosisFinding>,
    Vec<DiagnosisFinding>,
) {
    // 若同时存在更具体的赛段抵消（含 S1）与开局偏低，保留赛段抵消并移除重叠开局项
    let has_sector_s1_offset = all.iter().any(|f| {
        f.code == DiagnosisCode::SectorOffsetScoreLoss
            && f.headline.zh.contains("S1")
    });
    if has_sector_s1_offset {
        all.retain(|f| f.code != DiagnosisCode::OpeningDip);
    }

    // 若同时存在后半程提速掉点与局内快慢分层权衡，保留优先级更高的那条作为主结论
    let has_half_mismatch = all
        .iter()
        .any(|f| f.code == DiagnosisCode::SecondHalfPaceMismatch);
    let has_intra_tradeoff = all
        .iter()
        .any(|f| f.code == DiagnosisCode::SpeedAccuracyTradeoffIntraRun);
    if has_half_mismatch && has_intra_tradeoff {
        all.retain(|f| f.code != DiagnosisCode::SpeedAccuracyTradeoffIntraRun);
    }

    // 确定性排序：优先级降序 → 极性（Issue 优先 Context）→ DiagnosisCode 调试名稳定兜底
    let mut strengths = Vec::new();
    let mut non_strengths = Vec::new();
    for f in all {
        if f.polarity == FindingPolarity::Strength {
            strengths.push(f);
        } else {
            non_strengths.push(f);
        }
    }

    strengths.sort_by(|a, b| {
        b.priority_score
            .total_cmp(&a.priority_score)
            .then_with(|| a.headline.zh.cmp(&b.headline.zh))
    });
    non_strengths.sort_by(|a, b| {
        let pol_rank = |p: FindingPolarity| match p {
            FindingPolarity::Issue => 0u8,
            FindingPolarity::Context => 1u8,
            FindingPolarity::Strength => 2u8,
        };
        b.severity
            .cmp(&a.severity)
            .then_with(|| pol_rank(a.polarity).cmp(&pol_rank(b.polarity)))
            .then_with(|| b.priority_score.total_cmp(&a.priority_score))
            .then_with(|| a.headline.zh.cmp(&b.headline.zh))
    });

    let mut seen_codes = HashSet::new();
    let mut primary = Vec::new();
    let mut secondary = Vec::new();
    for f in non_strengths {
        if seen_codes.insert(f.code) && primary.len() < config.max_primary_findings {
            primary.push(f);
        } else {
            secondary.push(f);
        }
    }

    let mut kept_strengths = Vec::new();
    for s in strengths {
        if kept_strengths.len() < config.max_strengths {
            kept_strengths.push(s);
        } else {
            secondary.push(s);
        }
    }

    (primary, kept_strengths, secondary)
}

/// 生成给普通玩家一眼看懂的一句话总结
pub fn build_summary_line(
    gate_status: GateStatus,
    primary: &[DiagnosisFinding],
    strengths: &[DiagnosisFinding],
) -> BilingualText {
    if gate_status == GateStatus::Abstained {
        return BilingualText::new(
            "本局数据未通过完整性检查，已主动弃权，请以官方基础成绩为准。",
            "Data quality checks did not pass; diagnosis abstained. Rely on official summary stats.",
        );
    }
    if let Some(top) = primary.iter().find(|f| f.polarity == FindingPolarity::Issue) {
        if let Some(s) = strengths.first() {
            return BilingualText::new(
                format!("优先关注：{}；同时亮点：{}。", top.headline.zh, s.headline.zh),
                format!("Top focus: {}; highlight: {}.", top.headline.en, s.headline.en),
            );
        }
        return BilingualText::new(
            format!("本局最值得优先关注：{}。", top.headline.zh),
            format!("Top takeaway: {}.", top.headline.en),
        );
    }
    if let Some(s) = strengths.first() {
        return BilingualText::new(
            format!("未检出明显短板，本局亮点：{}。", s.headline.zh),
            format!("No major issues flagged. Highlight: {}.", s.headline.en),
        );
    }
    if let Some(f) = primary.iter().find(|f| f.code == DiagnosisCode::ScoreChangeContributors) {
        return f.observation.clone();
    }
    if primary.iter().any(|f| f.polarity == FindingPolarity::Context) {
        return BilingualText::new("本局有可描述的指标变化，未发现可归因的训练问题。",
            "There were measurable changes, but no attributable training issue was identified.");
    }
    BilingualText::new(
        "本局各项可测指标未出现显著异常或大幅波动，可继续按当前节奏练习并积累样本。",
        "No significant anomalies detected in measurable metrics. Keep practicing to build comparable history.",
    )
}
