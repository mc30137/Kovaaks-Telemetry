//! 连续跟枪与反应式跟枪诊断（重点 7：T01 快慢增益+位置脱靶互证、S08 重捕/折返/追回过冲、T02 贴边）。

use crate::types::AiCoachSessionReport;

use super::baseline::HistoryBaseline;
use super::schema::{
    AbstentionNotice, ActionSuggestion, BilingualText, DiagnosisCode, DiagnosisConfig,
    DiagnosisFinding, EpistemicLevel, FindingPolarity, FindingSeverity, MechanismProfile,
    MetricTrace, TimeRangeSec,
};

/// 评估连续跟枪相关规则（光束转火或无 sustained tracking 的局不适用）
pub fn evaluate_tracking_rules(
    report: &AiCoachSessionReport,
    mechanism: MechanismProfile,
    baseline: &HistoryBaseline,
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    if mechanism != MechanismProfile::ContinuousTracking {
        return;
    }
    let ta = &report.tracking_analysis;
    if !ta.applicable {
        abstentions.push(AbstentionNotice {
            topic: "tracking_analysis".to_string(),
            reason: BilingualText::new(
                "本局无有效持续跟靶段，跳过跟枪专项诊断。",
                "No sustained tracking segment found; skipping tracking diagnostics.",
            ),
        });
        return;
    }

    check_velocity_bias(ta, baseline, config, findings, abstentions);
    check_reacquisition_and_reversals(ta, baseline, config, findings, abstentions);
    check_edge_hugging(ta, baseline, config, findings, abstentions);
    check_tracking_strength(ta, baseline, findings);
}

/// T01：现代报告要求速度增益与按位置判定的脱靶方位同向互证；旧版报告严禁使用 legacy leading/lagging_exit_pct。
fn check_velocity_bias(
    ta: &crate::types::TrackingAnalysis,
    baseline: &HistoryBaseline,
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    let Some(gain) = baseline.current.velocity_gain_mean else { return };

    if ta.exits_by_position && ta.exit_count >= config.tracking_min_exit_count {
        if !super::gate::valid_exit_shares(ta) {
            abstentions.push(AbstentionNotice {
                topic: "tracking_velocity_bias".into(),
                reason: BilingualText::new(
                    "位置脱靶占比无效，无法核对跟枪速度偏差。",
                    "Invalid positional exit shares prevent checking tracking velocity bias.",
                ),
            });
            return;
        }
        let lead = ta.leading_exit_pct as f64;
        let lag = ta.lagging_exit_pct as f64;
        if gain >= 1.10 && lead >= 58.0 {
            findings.push(DiagnosisFinding {
                code: DiagnosisCode::TrackingVelocityBias,
                polarity: FindingPolarity::Issue,
                severity: FindingSeverity::High,
                epistemic: EpistemicLevel::DirectObservation,
                priority_score: (60.0 + (gain - 1.0) * 80.0) as f32,
                headline: BilingualText::new(
                    "跟枪整体偏快，常从目标前方滑出",
                    "Tracking ran fast and exited ahead of target",
                ),
                observation: BilingualText::new(
                    format!(
                        "稳态速度增益均值 {:.2}（>1.0 偏快），且 {} 次位置脱靶中有 {:.0}% 从目标前方滑出。",
                        gain, ta.exit_count, lead
                    ),
                    format!(
                        "Mean velocity gain was {:.2} (>1.0 fast) and {:.0}% of {} positional exits were ahead of the target.",
                        gain, lead, ta.exit_count
                    ),
                ),
                possible_factors: vec![BilingualText::new(
                    "速度增益为全程均值，目标突然减速或折返时也会拉高超前脱靶占比。",
                    "Velocity gain is a session average; sudden target slowdowns can also raise leading exits.",
                )],
                suggestion: Some(ActionSuggestion {
                    drill_action: BilingualText::new(
                        "先用略慢的同类跟枪场景练习减小跟随幅度，以停留在目标内为优先。",
                        "Practice with a slightly slower tracking variant to tighten matching speed.",
                    ),
                    verification_method: BilingualText::new(
                        "对比调整后 5 局速度增益是否更接近 1.0 且在靶率上升。",
                        "Check whether velocity gain moves closer to 1.0 and on-target % rises over 5 runs.",
                    ),
                }),
                evidence: vec![
                    MetricTrace {
                        metric_key: "velocity_gain_mean".to_string(),
                        label: BilingualText::new("稳态速度增益", "Mean velocity gain"),
                        observed_value: gain,
                        baseline_value: baseline.metric_median(&baseline.velocity_gains),
                        unit: "ratio".to_string(),
                        sample_size: ta.exit_count,
                        time_range: None,
                        example_shot_ids: Vec::new(),
                    },
                    MetricTrace {
                        metric_key: "leading_exit_pct".to_string(),
                        label: BilingualText::new("前方滑出脱靶占比", "Leading exit share"),
                        observed_value: lead,
                        baseline_value: None,
                        unit: "%".to_string(),
                        sample_size: ta.exit_count,
                        time_range: None,
                        example_shot_ids: Vec::new(),
                    },
                ],
                time_ranges: Vec::new(),
            });
        } else if gain <= 0.90 && lag >= 58.0 {
            findings.push(DiagnosisFinding {
                code: DiagnosisCode::TrackingVelocityBias,
                polarity: FindingPolarity::Issue,
                severity: FindingSeverity::High,
                epistemic: EpistemicLevel::DirectObservation,
                priority_score: (60.0 + (1.0 - gain) * 80.0) as f32,
                headline: BilingualText::new(
                    "跟枪整体偏慢，常被目标甩在后方",
                    "Tracking ran slow and lagged behind target",
                ),
                observation: BilingualText::new(
                    format!(
                        "稳态速度增益均值 {:.2}（<1.0 偏慢），且 {} 次位置脱靶中有 {:.0}% 落在目标后方。",
                        gain, ta.exit_count, lag
                    ),
                    format!(
                        "Mean velocity gain was {:.2} (<1.0 slow) and {:.0}% of {} positional exits lagged behind the target.",
                        gain, lag, ta.exit_count
                    ),
                ),
                possible_factors: vec![BilingualText::new(
                    "速度增益为全程均值，目标突然加速时会拉高落后脱靶占比。",
                    "Velocity gain is a session average; sudden target accelerations can also raise lagging exits.",
                )],
                suggestion: Some(ActionSuggestion {
                    drill_action: BilingualText::new(
                        "使用速度略快的同类目标练习主动跟满目标速度，减少被动拖尾。",
                        "Train on slightly faster targets to match speed smoothly without trailing behind.",
                    ),
                    verification_method: BilingualText::new(
                        "对比后续 5 局速度增益是否接近 1.0 且拖后脱靶占比下降。",
                        "Check whether gain nears 1.0 and lagging exits decrease over 5 runs.",
                    ),
                }),
                evidence: vec![
                    MetricTrace {
                        metric_key: "velocity_gain_mean".to_string(),
                        label: BilingualText::new("稳态速度增益", "Mean velocity gain"),
                        observed_value: gain,
                        baseline_value: baseline.metric_median(&baseline.velocity_gains),
                        unit: "ratio".to_string(),
                        sample_size: ta.exit_count,
                        time_range: None,
                        example_shot_ids: Vec::new(),
                    },
                    MetricTrace {
                        metric_key: "lagging_exit_pct".to_string(),
                        label: BilingualText::new("后方拖后脱靶占比", "Lagging exit share"),
                        observed_value: lag,
                        baseline_value: None,
                        unit: "%".to_string(),
                        sample_size: ta.exit_count,
                        time_range: None,
                        example_shot_ids: Vec::new(),
                    },
                ],
                time_ranges: Vec::new(),
            });
        } else if (gain >= 1.10 && lag >= 55.0) || (gain <= 0.90 && lead >= 55.0) {
            abstentions.push(AbstentionNotice {
                topic: "tracking_velocity_bias".to_string(),
                reason: BilingualText::new(
                    "速度增益方向与位置脱靶方位互相矛盾，为避免误导已主动弃权。",
                    "Velocity gain and positional exit direction contradicted each other; abstaining.",
                ),
            });
        }
    } else {
        // 旧版报告缺失 exits_by_position：严禁读取旧 leading/lagging，仅在强偏离且 IQR 不跨对侧时降级推断
        let iqr_ok = match ta.velocity_gain_p25_p75 {
            Some([p25, p75]) => p25.is_finite() && p75.is_finite() && p25 <= p75
                && ((gain >= 1.15 && p25 >= 0.98) || (gain <= 0.85 && p75 <= 1.02)),
            None => gain >= 1.15 || gain <= 0.85,
        };
        if iqr_ok && (gain >= 1.15 || gain <= 0.85) {
            let fast = gain >= 1.15;
            findings.push(DiagnosisFinding {
                code: DiagnosisCode::TrackingVelocityBias,
                polarity: FindingPolarity::Issue,
                severity: FindingSeverity::Medium,
                epistemic: EpistemicLevel::StatisticalInference,
                priority_score: (44.0 + (gain - 1.0).abs() * 70.0) as f32,
                headline: BilingualText::new(
                    if fast {
                        "跟枪速度增益明显偏高（缺少位置脱靶复核）"
                    } else {
                        "跟枪速度增益明显偏低（缺少位置脱靶复核）"
                    },
                    if fast {
                        "Elevated tracking velocity gain (no positional-exit check)"
                    } else {
                        "Low tracking velocity gain (no positional-exit check)"
                    },
                ),
                observation: BilingualText::new(
                    format!(
                        "稳态速度增益均值 {:.2}（{} 1.0）。有效位置脱靶样本不足，无法直接核对。",
                        gain, if fast { "高于" } else { "低于" }
                    ),
                    format!(
                        "Mean velocity gain was {:.2} ({} 1.0). Too few valid positional exits for direct verification.",
                        gain, if fast { "above" } else { "below" }
                    ),
                ),
                possible_factors: vec![BilingualText::new(
                    "缺少位置脱靶互证，速度增益偏离也可能受目标频繁变向影响。",
                    "Without positional-exit corroboration, target direction changes may also skew mean gain.",
                )],
                suggestion: Some(ActionSuggestion {
                    drill_action: BilingualText::new(
                        if fast {
                            "适度收小跟随幅度，尝试让移动更贴合目标匀速节奏。"
                        } else {
                            "适当加大跟随幅度，减少被动落后追赶。"
                        },
                        if fast {
                            "Trim tracking amplitude to match target speed more smoothly."
                        } else {
                            "Increase tracking commitment to avoid trailing behind target speed."
                        },
                    ),
                    verification_method: BilingualText::new(
                        "使用新版采集获取位置脱靶数据后，同时核对增益与脱靶方位。",
                        "Re-check with a newer capture containing positional exits alongside velocity gain.",
                    ),
                }),
                evidence: vec![MetricTrace {
                    metric_key: "velocity_gain_mean_legacy".to_string(),
                    label: BilingualText::new("稳态速度增益（旧版）", "Velocity gain (legacy)"),
                    observed_value: gain,
                    baseline_value: baseline.metric_median(&baseline.velocity_gains),
                    unit: "ratio".to_string(),
                    sample_size: 1,
                    time_range: None,
                    example_shot_ids: Vec::new(),
                }],
                time_ranges: Vec::new(),
            });
        } else {
            abstentions.push(AbstentionNotice {
                topic: "tracking_velocity_bias".to_string(),
                reason: BilingualText::new(
                    "缺少按位置判定的脱靶方位且速度增益未达强偏离门槛，已弃权。",
                    "Missing positional exit data and gain deviation is modest; abstaining.",
                ),
            });
        }
    }
}

fn check_reacquisition_and_reversals(
    ta: &crate::types::TrackingAnalysis,
    baseline: &HistoryBaseline,
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    if let Some(cur) = baseline.current.avg_reacquisition_ms {
        let base = baseline.metric_median(&baseline.reacquisition_ms);
        let slow = match base {
            Some(b) if baseline.baseline_ready => cur - b >= 40.0,
            _ => cur >= 280.0,
        };
        if slow {
            findings.push(DiagnosisFinding {
                code: DiagnosisCode::TrackingSlowReacquisition,
                polarity: FindingPolarity::Issue,
                severity: FindingSeverity::Medium,
                epistemic: EpistemicLevel::DirectObservation,
                priority_score: (42.0 + (cur - base.unwrap_or(220.0)).max(0.0) * 0.2) as f32,
                headline: BilingualText::new(
                    "脱靶后重新贴回目标耗时偏长",
                    "Slow reacquisition after losing the target",
                ),
                observation: BilingualText::new(
                    format!("{} 次稳定回靶平均用时 {:.0} ms。", ta.reacquisition_count, cur),
                    format!("Average time to settle back on target was {:.0} ms across {} reacquisitions.", cur, ta.reacquisition_count),
                ),
                possible_factors: vec![BilingualText::new(
                    "重捕耗时受目标速度与尺寸影响较大，建议优先对比自己同场景历史。",
                    "Reacquisition latency varies widely with target speed and size; compare within the same scenario.",
                )],
                suggestion: Some(ActionSuggestion {
                    drill_action: BilingualText::new(
                        "跟丢后按缺口比例平滑追回，避免连续冲过头来回拉锯。",
                        "Recover proportionally to the gap and avoid repeated overshoots.",
                    ),
                    verification_method: BilingualText::new(
                        "追踪未来 5 局平均重捕耗时与最长连续在靶时长。",
                        "Monitor avg reacquisition ms and longest on-target streak over 5 runs.",
                    ),
                }),
                evidence: vec![MetricTrace {
                    metric_key: "avg_reacquisition_ms".to_string(),
                    label: BilingualText::new("平均重捕耗时", "Avg reacquisition time"),
                    observed_value: cur,
                    baseline_value: base,
                    unit: "ms".to_string(),
                    sample_size: ta.reacquisition_count,
                    time_range: None,
                    example_shot_ids: Vec::new(),
                }],
                time_ranges: Vec::new(),
            });
        }
    } else if ta.reacquisition_count > 0 {
        abstentions.push(AbstentionNotice {
            topic: "tracking_reacquisition".to_string(),
            reason: BilingualText::new(
                "稳定回靶样本不足或耗时无效，暂不评价重捕效率。",
                "Insufficient stable reacquisitions or invalid recovery time.",
            ),
        });
    }

    if let Some(cur) = baseline.current.reversal_latency_ms {
        let base = baseline.metric_median(&baseline.reversal_latencies_ms);
        if let Some(b) = base.filter(|_| baseline.baseline_ready) {
            if cur - b >= 25.0 {
                findings.push(DiagnosisFinding {
                    code: DiagnosisCode::TrackingSlowReversal,
                    polarity: FindingPolarity::Issue,
                    severity: FindingSeverity::Medium,
                    epistemic: EpistemicLevel::StatisticalInference,
                    priority_score: (40.0 + (cur - b) * 0.6) as f32,
                    headline: BilingualText::new(
                        "目标折返后的跟随响应比平时慢",
                        "Reversal follow latency was slower than usual",
                    ),
                    observation: BilingualText::new(
                        format!(
                            "已配对折返 {} 次，平均折返响应延迟 {:.0} ms（历史中位 {:.0} ms）。",
                            ta.reversal_count, cur, b
                        ),
                        format!(
                            "Across {} matched reversals, avg latency was {:.0} ms vs. {:.0} ms median.",
                            ta.reversal_count, cur, b
                        ),
                    ),
                    possible_factors: vec![BilingualText::new(
                        "该指标仅描述跟枪中的水平折返，不代表一般反应能力。",
                        "Applies only to horizontal tracking reversals, not general reaction time.",
                    )],
                    suggestion: Some(ActionSuggestion {
                        drill_action: BilingualText::new(
                            "练习高频变向跟枪时持续盯着目标边缘变化，确认折返再立刻转向。",
                            "Watch the target's motion cue closely and pivot cleanly on confirmed direction flips.",
                        ),
                        verification_method: BilingualText::new(
                            "对比未来 5 局同场景折返延迟与在靶率。",
                            "Check reversal latency and on-target % across the next 5 runs.",
                        ),
                    }),
                    evidence: vec![MetricTrace {
                        metric_key: "reversal_reaction_latency_ms".to_string(),
                        label: BilingualText::new("折返响应延迟", "Reversal latency"),
                        observed_value: cur,
                        baseline_value: Some(b),
                        unit: "ms".to_string(),
                        sample_size: ta.reversal_count,
                        time_range: None,
                        example_shot_ids: Vec::new(),
                    }],
                    time_ranges: Vec::new(),
                });
            }
        }
    }

    if ta.directional_reacquisition_count >= config.tracking_min_reacq_count
        && ta.recovery_overshoot_count >= 3
        && ta.recovery_overshoot_count <= ta.directional_reacquisition_count
        && (ta.recovery_overshoot_count as f32 / ta.directional_reacquisition_count as f32) >= 0.35
    {
        let ratio = 100.0 * ta.recovery_overshoot_count as f64 / ta.directional_reacquisition_count as f64;
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::TrackingRecoveryOvershoot,
            polarity: FindingPolarity::Issue,
            severity: FindingSeverity::Medium,
            epistemic: EpistemicLevel::DirectObservation,
            priority_score: (42.0 + ratio * 0.4) as f32,
            headline: BilingualText::new(
                "追回目标后容易从另一侧再次滑出",
                "Recoveries frequently overshot past the opposite edge",
            ),
            observation: BilingualText::new(
                format!(
                    "{} 次定向追回中，{} 次（{:.0}%）在 350 ms 内从另一侧再次滑出。",
                    ta.directional_reacquisition_count, ta.recovery_overshoot_count, ratio
                ),
                format!(
                    "{} of {} directional recoveries ({:.0}%) exited the opposite side within 350 ms.",
                    ta.recovery_overshoot_count, ta.directional_reacquisition_count, ratio
                ),
            ),
            possible_factors: Vec::new(),
            suggestion: Some(ActionSuggestion {
                drill_action: BilingualText::new(
                    "追回目标接近边缘时提前减速，再顺着目标速度接上。",
                    "Decelerate slightly before re-entering the target, then match its velocity.",
                ),
                verification_method: BilingualText::new(
                    "追踪未来 5 局追回二次过冲占比是否下降。",
                    "Monitor recovery-overshoot percentage across the next 5 runs.",
                ),
            }),
            evidence: vec![MetricTrace {
                metric_key: "recovery_overshoot_pct".to_string(),
                label: BilingualText::new("追回二次过冲占比", "Recovery overshoot share"),
                observed_value: ratio,
                baseline_value: None,
                unit: "%".to_string(),
                sample_size: ta.directional_reacquisition_count,
                time_range: None,
                example_shot_ids: Vec::new(),
            }],
            time_ranges: Vec::new(),
        });
    }

    if ta.steady_tracking_sec.is_finite() && ta.steady_tracking_sec > 0.0
        && ta.steady_tracking_sec >= config.tracking_min_steady_sec && ta.unprompted_reversal_count >= 3
        && ta.unprompted_reversal_off_target_ms.is_finite()
    {
        let rate_min = ta.unprompted_reversal_count as f64 * 60.0 / ta.steady_tracking_sec as f64;
        if rate_min >= 5.0 {
            let mut times: Vec<_> = ta.unprompted_reversal_timestamps_ms.iter().copied()
                .filter(|ms| ms.is_finite() && *ms >= 0.0).collect();
            times.sort_by(f32::total_cmp);
            let ranges: Vec<TimeRangeSec> = times.into_iter()
                .take(3)
                .map(|ms| TimeRangeSec {
                    start_sec: (ms as f64 / 1000.0 - 0.5).max(0.0),
                    end_sec: ms as f64 / 1000.0 + 0.5,
                })
                .collect();
            findings.push(DiagnosisFinding {
                code: DiagnosisCode::TrackingUnpromptedReversal,
                polarity: FindingPolarity::Issue,
                severity: if rate_min >= 10.0 {
                    FindingSeverity::High
                } else {
                    FindingSeverity::Medium
                },
                epistemic: EpistemicLevel::DirectObservation,
                priority_score: (44.0 + rate_min * 1.8) as f32,
                headline: BilingualText::new(
                    "目标未变向时出现多次额外反向拉动",
                    "Extra reverse pulls occurred during steady target travel",
                ),
                observation: BilingualText::new(
                    format!(
                        "目标稳定移动 {:.0} 秒内，出现 {} 次额外反向（{:.1} 次/分），伴随脱靶约 {:.1} 秒。",
                        ta.steady_tracking_sec, ta.unprompted_reversal_count, rate_min,
                        ta.unprompted_reversal_off_target_ms / 1000.0
                    ),
                    format!(
                        "{} unprompted reversals ({:.1}/min) occurred during {:.0}s of steady travel (~{:.1}s off target).",
                        ta.unprompted_reversal_count, rate_min, ta.steady_tracking_sec,
                        ta.unprompted_reversal_off_target_ms / 1000.0
                    ),
                ),
                possible_factors: vec![BilingualText::new(
                    "可能是提前预判了变向，也可能来自较大的反向微调动作。",
                    "May reflect anticipating turns or oversized corrective pulls.",
                )],
                suggestion: Some(ActionSuggestion {
                    drill_action: BilingualText::new(
                        "目标仍保持同向移动时持续顺跟，看到明确变向后再转动方向。",
                        "Stay committed to the target's current direction until a clear reversal occurs.",
                    ),
                    verification_method: BilingualText::new(
                        "对比未来 5 局每分钟额外反向次数。",
                        "Track unprompted reversals per minute across the next 5 runs.",
                    ),
                }),
                evidence: vec![MetricTrace {
                    metric_key: "unprompted_reversal_per_min".to_string(),
                    label: BilingualText::new("稳态额外反向频率", "Unprompted reversals/min"),
                    observed_value: rate_min,
                    baseline_value: None,
                    unit: "/min".to_string(),
                    sample_size: ta.unprompted_reversal_count,
                    time_range: ranges.first().copied(),
                    example_shot_ids: Vec::new(),
                }],
                time_ranges: ranges,
            });
        }
    }
}

fn check_edge_hugging(
    ta: &crate::types::TrackingAnalysis,
    baseline: &HistoryBaseline,
    _config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    let Some(core_share) = baseline.current.core_share_pct else {
        abstentions.push(AbstentionNotice {
            topic: "tracking_core_edge".to_string(),
            reason: BilingualText::new(
                "跟枪观测时长或核心/边缘占比样本不足，跳过贴边分析。",
                "Insufficient tracking observation time or on-target sample for core/edge analysis.",
            ),
        });
        return;
    };
    let base_share = baseline.metric_median(&baseline.core_shares);
    let edge_issue = match base_share {
        Some(b) if baseline.baseline_ready => b - core_share >= 8.0,
        _ => core_share < 45.0,
    };
    if edge_issue {
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::TrackingEdgeHugging,
            polarity: FindingPolarity::Issue,
            severity: FindingSeverity::Low,
            epistemic: EpistemicLevel::DirectObservation,
            priority_score: (30.0 + (55.0 - core_share).max(0.0) * 0.8) as f32,
            headline: BilingualText::new(
                "在靶期间贴边占比较高，停留在靶心偏少",
                "On-target time spent more near the edge than the core",
            ),
            observation: BilingualText::new(
                format!(
                    "核心区（≤0.65R）占总在靶时长的 {:.0}%（核心 {:.1}% / 边缘 {:.1}%）。",
                    core_share, ta.core_tracking_pct, ta.edge_tracking_pct
                ),
                format!(
                    "Core zone (≤0.65R) accounted for {:.0}% of on-target time (core {:.1}% / edge {:.1}%).",
                    core_share, ta.core_tracking_pct, ta.edge_tracking_pct
                ),
            ),
            possible_factors: vec![BilingualText::new(
                "目标尺寸越小时边缘占比天然越高，仅适合在同一场景内纵向比较。",
                "Smaller targets naturally raise edge share; compare only within the same scenario.",
            )],
            suggestion: Some(ActionSuggestion {
                drill_action: BilingualText::new(
                    "练习时把注意力放在目标中心区域而非仅擦边保持命中。",
                    "Aim for the target center rather than riding the outer edge.",
                ),
                verification_method: BilingualText::new(
                    "观察同场景后续 5 局核心占比是否提升。",
                    "Track core share within the same scenario over the next 5 runs.",
                ),
            }),
            evidence: vec![MetricTrace {
                metric_key: "core_on_target_share_pct".to_string(),
                label: BilingualText::new("在靶核心区占比", "Core share of on-target time"),
                observed_value: core_share,
                baseline_value: base_share,
                unit: "%".to_string(),
                sample_size: (ta.observed_ms / 1000.0).round() as u32,
                time_range: None,
                example_shot_ids: Vec::new(),
            }],
            time_ranges: Vec::new(),
        });
    }
}

fn check_tracking_strength(
    ta: &crate::types::TrackingAnalysis,
    baseline: &HistoryBaseline,
    findings: &mut Vec<DiagnosisFinding>,
) {
    let tot = ta.time_on_target_pct as f64;
    let streak = ta.max_on_target_streak_ms as f64;
    if !(0.0..=100.0).contains(&tot) || !streak.is_finite() || streak < 0.0 {
        return;
    }
    if let (Some(base_tot), Some(base_streak)) = (
        baseline.metric_median(&baseline.tracking_tots).filter(|_| baseline.baseline_ready),
        baseline.metric_median(&baseline.max_streaks_ms).filter(|_| baseline.baseline_ready),
    ) {
        if tot - base_tot >= 4.0 || (base_streak > 100.0 && streak >= base_streak * 1.25) {
            findings.push(DiagnosisFinding {
                code: DiagnosisCode::StrongTrackingControl,
                polarity: FindingPolarity::Strength,
                severity: FindingSeverity::Low,
                epistemic: EpistemicLevel::DirectObservation,
                priority_score: (38.0 + (tot - base_tot).max(0.0) * 2.0) as f32,
                headline: BilingualText::new(
                    "本局在靶控制优于个人近期水平",
                    "On-target tracking control beat your recent baseline",
                ),
                observation: BilingualText::new(
                    format!(
                        "在靶率 {:.1}%（历史中位 {:.1}%），最长连续在靶 {:.2} 秒（历史 {:.2} 秒）。",
                        tot, base_tot, streak / 1000.0, base_streak / 1000.0
                    ),
                    format!(
                        "On-target {:.1}% vs. {:.1}% median; longest streak {:.2}s vs. {:.2}s.",
                        tot, base_tot, streak / 1000.0, base_streak / 1000.0
                    ),
                ),
                possible_factors: Vec::new(),
                suggestion: None,
                evidence: vec![MetricTrace {
                    metric_key: "time_on_target_pct".to_string(),
                    label: BilingualText::new("在靶率", "Time on target"),
                    observed_value: tot,
                    baseline_value: Some(base_tot),
                    unit: "%".to_string(),
                    sample_size: baseline.tracking_tots.len() as u32,
                    time_range: None,
                    example_shot_ids: Vec::new(),
                }],
                time_ranges: Vec::new(),
            });
        }
    }
}
