//! 离散点击与目标切换诊断：速度-命中权衡(S02/S03)、过冲/欠冲/二次修正(S06/S07)、
//! 目标切换效率(S09)与开火时机/点击滑出(S10)。

use crate::gui::data::is_beam_tick_session;
use crate::types::{AiCoachSessionReport, ShotEventRecord};

use super::baseline::HistoryBaseline;
use super::gate::{is_discrete_click_mechanism, ordered_shots, valid_speed_sample};
use super::schema::{
    AbstentionNotice, ActionSuggestion, BilingualText, DiagnosisCode, DiagnosisConfig,
    DiagnosisFinding, EpistemicLevel, FindingPolarity, FindingSeverity, MechanismProfile,
    MetricTrace,
};
use super::stats::{bonferroni_z_one_sided, mad, median, two_proportion_test};

/// 评估离散点击 / 动态点射 / 非光束目标切换相关规则
pub fn evaluate_clicking_rules(
    report: &AiCoachSessionReport,
    mechanism: MechanismProfile,
    baseline: &HistoryBaseline,
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    if !is_discrete_click_mechanism(mechanism) || is_beam_tick_session(report) {
        return;
    }

    let shots = ordered_shots(report);
    if shots.is_empty() {
        return;
    }

    check_speed_accuracy_intra_run(&shots, config, findings, abstentions);
    check_speed_accuracy_cross_run(report, baseline, findings);
    check_landing_error_impact(report, &shots, baseline, config, findings, abstentions);
    check_ttfs_stage_bottleneck(baseline, findings, abstentions);
    check_directional_weakness(report, &shots, config, findings, abstentions);
    check_switching_efficiency(report, mechanism, &shots, baseline, findings, abstentions);
    check_firing_timing_and_slip(report, &shots, config, findings, abstentions);
}

/// 重点 3（局内 S02）：先按甩枪角度分桶再按中位角速度分快/慢，控制幅度混杂因素（防 Simpson 悖论）
fn check_speed_accuracy_intra_run(
    shots: &[&ShotEventRecord],
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    let mut valid: Vec<&ShotEventRecord> = shots
        .iter()
        .copied()
        .filter(|s| valid_speed_sample(s))
        .collect();
    if valid.len() < config.speed_tradeoff_min_shots {
        abstentions.push(AbstentionNotice {
            topic: "speed_accuracy_intra".to_string(),
            reason: BilingualText::new(
                "有效开火帧角速度样本不足（旧版报告缺少该字段），已跳过局内速度-命中分层检验。",
                "Insufficient shot angular speed samples (missing in legacy reports); skipping intra-run speed-accuracy test.",
            ),
        });
        return;
    }

    valid.sort_by(|a, b| a.flick_angle_deg.total_cmp(&b.flick_angle_deg));
    let bucket_count = if valid.len() >= 48 { 3 } else { 2 };
    let chunk_size = valid.len() / bucket_count;

    let (mut slow_hits, mut slow_n) = (0u32, 0u32);
    let (mut fast_hits, mut fast_n) = (0u32, 0u32);
    let mut fast_miss_ids = Vec::new();
    let mut slow_speeds = Vec::new();
    let mut fast_speeds = Vec::new();

    for b in 0..bucket_count {
        let start = b * chunk_size;
        let end = if b + 1 == bucket_count {
            valid.len()
        } else {
            (b + 1) * chunk_size
        };
        let bucket = &mut valid[start..end];
        bucket.sort_by(|a, b| a.shot_angular_speed_deg_s.total_cmp(&b.shot_angular_speed_deg_s));
        // 稳定排序后只切一次，奇数桶的中位枪始终归快组。
        let (slow, fast) = bucket.split_at(bucket.len() / 2);
        let median_angle = |group: &[&ShotEventRecord]| {
            median(&group.iter().map(|s| f64::from(s.flick_angle_deg)).collect::<Vec<_>>())
        };
        // 防桶内角度混杂（消除双峰角度被等计数三分桶劈开产生的残余 Simpson 悖论）
        if let (Some(sa), Some(fa)) = (median_angle(slow), median_angle(fast)) {
            if sa > 0.5 && ((fa - sa).abs() / sa) > 0.25 {
                continue;
            }
        }
        slow_n += slow.len() as u32;
        fast_n += fast.len() as u32;
        for s in slow {
            slow_hits += u32::from(s.is_hit);
            slow_speeds.push(s.shot_angular_speed_deg_s as f64);
        }
        for s in fast {
            if s.is_hit {
                fast_hits += 1;
            } else if fast_miss_ids.len() < 5 {
                fast_miss_ids.push(s.shot_id);
            }
            fast_speeds.push(s.shot_angular_speed_deg_s as f64);
        }
    }

    if slow_n < 10 || fast_n < 10 {
        return;
    }
    let slow_med = median(&slow_speeds).unwrap_or(0.0);
    let fast_med = median(&fast_speeds).unwrap_or(0.0);
    if slow_med <= 0.1 || fast_med < slow_med * 1.25 {
        return;
    }
    let Some(test) = two_proportion_test(slow_hits, slow_n, fast_hits, fast_n) else {
        return;
    };
    if test.diff_pct <= -config.speed_tradeoff_drop_pp && test.z_score <= -config.z_threshold {
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::SpeedAccuracyTradeoffIntraRun,
            polarity: FindingPolarity::Issue,
            severity: if test.diff_pct <= -15.0 {
                FindingSeverity::High
            } else {
                FindingSeverity::Medium
            },
            epistemic: EpistemicLevel::StatisticalInference,
            priority_score: (test.diff_pct.abs() * 1.6 + test.z_score.abs() * 5.0) as f32,
            headline: BilingualText::new(
                "同类拉枪中，开火瞬间越快越容易脱靶",
                "Faster firing moments dropped accuracy on comparable flicks",
            ),
            observation: BilingualText::new(
                format!(
                    "按甩枪角度分 {} 桶后，较快一组命中率 {:.1}%（{}/{}，中位 {:.0}°/s），较慢一组为 {:.1}%（{}/{}，中位 {:.0}°/s），差值 {:+.1} 个百分点。",
                    bucket_count, test.p2_pct, fast_hits, fast_n, fast_med,
                    test.p1_pct, slow_hits, slow_n, slow_med, test.diff_pct
                ),
                format!(
                    "Stratified into {} angle buckets, faster shots hit {:.1}% ({}/{}, median {:.0}°/s) vs. {:.1}% ({}/{}, median {:.0}°/s) for slower shots ({:+.1} pp).",
                    bucket_count, test.p2_pct, fast_hits, fast_n, fast_med,
                    test.p1_pct, slow_hits, slow_n, slow_med, test.diff_pct
                ),
            ),
            possible_factors: vec![BilingualText::new(
                "开火帧角速度仅代表击发瞬间的停稳程度，不代表整段拉枪速度；目标距离差异仍可能带来轻微影响。",
                "Shot angular speed reflects stability at trigger press rather than full flick speed; target distance may still add variance.",
            )],
            suggestion: Some(ActionSuggestion {
                drill_action: BilingualText::new(
                    "交替进行“刻意停稳再点”与“正常节奏”各 2 局，重点关注停稳瞬间的减速。",
                    "Alternate 2 runs focusing on stopping cleanly before clicking vs. normal pace.",
                ),
                verification_method: BilingualText::new(
                    "用最终得分而非单一命中率判断：若放慢击发瞬间得分更高，则维持该节奏。",
                    "Judge by total score rather than accuracy alone; keep the pace that scores higher.",
                ),
            }),
            evidence: vec![MetricTrace {
                metric_key: "fast_minus_slow_acc_pp".to_string(),
                label: BilingualText::new("快慢档命中率差（已分角度桶）", "Fast vs. slow accuracy (angle-stratified)"),
                observed_value: test.diff_pct,
                baseline_value: Some(0.0),
                unit: "pp".to_string(),
                sample_size: fast_n + slow_n,
                time_range: None,
                example_shot_ids: fast_miss_ids,
            }],
            time_ranges: Vec::new(),
        });
    }
}

/// 重点 3（跨局 S03 / S02）：命中率↑出手↓未涨分 / 出手↑命中率↓掉分
fn check_speed_accuracy_cross_run(
    _report: &AiCoachSessionReport,
    baseline: &HistoryBaseline,
    findings: &mut Vec<DiagnosisFinding>,
) {
    if !baseline.baseline_ready {
        return;
    }
    let (Some(med_score), Some(med_acc), Some(cur_rate), Some(med_rate)) = (
        baseline.metric_median(&baseline.scores),
        baseline.metric_median(&baseline.accuracies),
        baseline.current.active_fire_rate,
        baseline.metric_median(&baseline.fire_rates),
    ) else {
        return;
    };
    if med_rate <= 1e-4 || !baseline.current.score.is_finite() || !baseline.current.accuracy_pct.is_finite() {
        return;
    }
    let acc_diff = baseline.current.accuracy_pct - med_acc;
    let rate_pct = (cur_rate - med_rate) / med_rate * 100.0;
    let score_diff = baseline.current.score - med_score;

    if acc_diff >= 2.0 && rate_pct <= -6.0 && score_diff <= 0.5 {
        let trig_note_zh = match (baseline.current.trigger_delay_median_ms, baseline.metric_median(&baseline.trigger_delay_ms)) {
            (Some(c), Some(b)) if c - b >= 10.0 => {
                format!("（扳机确认延迟中位增 {:+.0} ms）", c - b)
            }
            _ => String::new(),
        };
        let trig_note_en = match (baseline.current.trigger_delay_median_ms, baseline.metric_median(&baseline.trigger_delay_ms)) {
            (Some(c), Some(b)) if c - b >= 10.0 => {
                format!(" (median trigger delay {:+.0} ms)", c - b)
            }
            _ => String::new(),
        };
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::AccuracyUpCadenceDown,
            polarity: FindingPolarity::Issue,
            severity: FindingSeverity::High,
            epistemic: EpistemicLevel::StatisticalInference,
            priority_score: (55.0 + rate_pct.abs() * 1.5) as f32,
            headline: BilingualText::new(
                "命中率更高，但出手变少没有换来涨分",
                "Higher accuracy did not offset fewer shots",
            ),
            observation: BilingualText::new(
                format!(
                    "较历史中位，命中率 {:+.1} 个百分点，但有效射速 {:+.1}%（{:.2} vs {:.2}/s），得分 {:+.1}{trig_note_zh}。",
                    acc_diff, rate_pct, cur_rate, med_rate, score_diff
                ),
                format!(
                    "Vs. median, accuracy was {:+.1} pp while fire rate shifted {:+.1}% ({:.2} vs {:.2}/s), score {:+.1}{trig_note_en}.",
                    acc_diff, rate_pct, cur_rate, med_rate, score_diff
                ),
            ),
            possible_factors: vec![BilingualText::new(
                "可能来自更久确认后才开枪，也可能是目标随机出现偏少；该对比仅描述指标背离。",
                "May reflect longer confirmation before firing or sparser target spawns; describes observed divergence only.",
            )],
            suggestion: Some(ActionSuggestion {
                drill_action: BilingualText::new(
                    "试打 2–3 局略微提高出手节奏的练习，第一落点在靶时尽量立即击发。",
                    "Run 2–3 slightly faster-paced reps, clicking promptly once initial landing is on target.",
                ),
                verification_method: BilingualText::new(
                    "对比接下来 5 局的有效射速与总分，确认适当提速是否提升得分。",
                    "Check fire rate and final score across your next 5 runs.",
                ),
            }),
            evidence: vec![
                MetricTrace {
                    metric_key: "accuracy_delta_pp".to_string(),
                    label: BilingualText::new("命中率相对历史差", "Accuracy vs. median"),
                    observed_value: acc_diff,
                    baseline_value: Some(0.0),
                    unit: "pp".to_string(),
                    sample_size: baseline.accuracies.len() as u32,
                    time_range: None,
                    example_shot_ids: Vec::new(),
                },
                MetricTrace {
                    metric_key: "fire_rate_delta_pct".to_string(),
                    label: BilingualText::new("射速相对历史变化", "Fire rate vs. median"),
                    observed_value: rate_pct,
                    baseline_value: Some(0.0),
                    unit: "%".to_string(),
                    sample_size: baseline.fire_rates.len() as u32,
                    time_range: None,
                    example_shot_ids: Vec::new(),
                },
            ],
            time_ranges: Vec::new(),
        });
    } else if rate_pct >= 6.0 && acc_diff <= -2.5 && score_diff <= -(med_score.abs() * 0.02).max(1.0) {
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::SpeedAccuracyTradeoffCrossRun,
            polarity: FindingPolarity::Issue,
            severity: FindingSeverity::High,
            epistemic: EpistemicLevel::StatisticalInference,
            priority_score: (55.0 + acc_diff.abs() * 4.0) as f32,
            headline: BilingualText::new(
                "本局出手更快，但命中率回落拖低了总分",
                "Faster pace dropped accuracy and total score",
            ),
            observation: BilingualText::new(
                format!(
                    "较历史中位，有效射速 {:+.1}%，但命中率 {:+.1} 个百分点，总分 {:+.1}。",
                    rate_pct, acc_diff, score_diff
                ),
                format!(
                    "Vs. median, fire rate was {:+.1}%, accuracy {:+.1} pp, and score {:+.1}.",
                    rate_pct, acc_diff, score_diff
                ),
            ),
            possible_factors: vec![BilingualText::new(
                "单局波动较大，需在多局中验证提速是否真的导致得分下滑。",
                "Single runs vary; verify across multiple runs whether higher pace consistently lowers score.",
            )],
            suggestion: Some(ActionSuggestion {
                drill_action: BilingualText::new(
                    "回退到平时出手节奏再打 2 局，重点保证击发前微调完成。",
                    "Ease back toward your usual pace for 2 runs and finish micro-corrections before clicking.",
                ),
                verification_method: BilingualText::new(
                    "对比两组各 3 局的平均得分，选择得分更高的节奏。",
                    "Compare mean scores of 3 runs at each pace and keep the higher-scoring one.",
                ),
            }),
            evidence: vec![MetricTrace {
                metric_key: "cross_run_acc_delta_pp".to_string(),
                label: BilingualText::new("命中率相对历史差", "Accuracy vs. median"),
                observed_value: acc_diff,
                baseline_value: Some(0.0),
                unit: "pp".to_string(),
                sample_size: baseline.accuracies.len() as u32,
                time_range: None,
                example_shot_ids: Vec::new(),
            }],
            time_ranges: Vec::new(),
        });
    }
}

/// 重点 4a：绝不对原始欠冲占比设死阈值（小目标场景正常欠冲率可 >70%），
/// 仅在某类落点误差显著推高空枪率、或较个人基线升高且伴随更长微调时触发。
fn check_landing_error_impact(
    report: &AiCoachSessionReport,
    shots: &[&ShotEventRecord],
    baseline: &HistoryBaseline,
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    let mut over_hits = 0u32;
    let mut over_n = 0u32;
    let mut under_hits = 0u32;
    let mut under_n = 0u32;
    let mut on_n = 0u32;
    let mut over_miss_ids = Vec::new();
    let mut under_miss_ids = Vec::new();

    for s in shots {
        match s.landing_type.as_str() {
            "OVERSHOOT" => {
                over_n += 1;
                if s.is_hit {
                    over_hits += 1;
                } else if over_miss_ids.len() < 5 {
                    over_miss_ids.push(s.shot_id);
                }
            }
            "UNDERSHOOT" => {
                under_n += 1;
                if s.is_hit {
                    under_hits += 1;
                } else if under_miss_ids.len() < 5 {
                    under_miss_ids.push(s.shot_id);
                }
            }
            "ON_TARGET" => {
                on_n += 1;
            }
            _ => {}
        }
    }

    if over_n + under_n + on_n < 15 {
        abstentions.push(AbstentionNotice {
            topic: "landing_error".to_string(),
            reason: BilingualText::new(
                "有效初始落点分类样本不足，已跳过过冲/欠冲影响评估。",
                "Insufficient initial-landing classifications to evaluate overshoot/undershoot impact.",
            ),
        });
        return;
    }

    // 路径 A：局内直接比较过冲 vs 欠冲的脱靶率差异（不拿小样本 ON_TARGET 作为绝对金标）
    let mut candidate: Option<DiagnosisFinding> = None;
    if over_n >= config.landing_min_bucket_shots as u32
        && under_n >= config.landing_min_bucket_shots as u32
    {
        if let Some(t) = two_proportion_test(under_hits, under_n, over_hits, over_n) {
            // 小组接近全中时，未合并方差可能严重偏小。双向比较同时要求通过
            // 零假设下合并命中率的 score 检验，保留原有平滑标准误作为下限。
            let p = (over_hits + under_hits) as f64 / (over_n + under_n) as f64;
            let pooled_se = 100.0 * (p * (1.0 - p) * (1.0 / over_n as f64 + 1.0 / under_n as f64)).sqrt();
            let z = t.diff_pct / t.se_pct.max(pooled_se);
            if t.diff_pct <= -config.landing_miss_diff_pp && z <= -config.z_threshold
                && report.flick_kinetics.avg_overshoot_magnitude_deg.is_finite()
            {
                let over_pct = 100.0 * over_n as f64 / (over_n + under_n + on_n) as f64;
                candidate = Some(DiagnosisFinding {
                    code: DiagnosisCode::LandingErrorImpact,
                    polarity: FindingPolarity::Issue,
                    severity: FindingSeverity::Medium,
                    epistemic: EpistemicLevel::DirectObservation,
                    priority_score: (42.0 + t.diff_pct.abs() * 1.1) as f32,
                    headline: BilingualText::new(
                        "过冲拉枪的命中率显著低于欠冲拉枪",
                        "Overshoot flicks missed significantly more than undershoot flicks",
                    ),
                    observation: BilingualText::new(
                        format!(
                            "过冲拉枪（占 {:.0}%，n={}）命中率 {:.1}%，比欠冲拉枪（n={}，{:.1}%）低 {:.1} 个百分点；平均过冲幅度 {:.2}°。",
                            over_pct, over_n, t.p2_pct, under_n, t.p1_pct, -t.diff_pct,
                            report.flick_kinetics.avg_overshoot_magnitude_deg
                        ),
                        format!(
                            "Overshoots ({:.0}%, n={}) hit {:.1}% vs. {:.1}% on undershoots (n={}, {:+.1} pp); avg overshoot {:.2}°.",
                            over_pct, over_n, t.p2_pct, t.p1_pct, under_n, t.diff_pct,
                            report.flick_kinetics.avg_overshoot_magnitude_deg
                        ),
                    ),
                    possible_factors: vec![BilingualText::new(
                        "过冲后需要反向刹车修正，更容易在未停稳时提前击发或偏离。",
                        "Overshoots require reversing momentum, which increases error if firing before fully settled.",
                    )],
                    suggestion: Some(ActionSuggestion {
                        drill_action: BilingualText::new(
                            "练习主拉枪略微收在目标内侧或边缘再做顺向微调，避免冲过目标反向拉回。",
                            "Practice landing slightly short or at the near edge for a smooth forward micro-correction.",
                        ),
                        verification_method: BilingualText::new(
                            "在后续 5 局中观察过冲占比与过冲组命中率的变化。",
                            "Monitor overshoot share and overshoot hit rate over the next 5 runs.",
                        ),
                    }),
                    evidence: vec![MetricTrace {
                        metric_key: "overshoot_minus_undershoot_acc_pp".to_string(),
                        label: BilingualText::new("过冲与欠冲命中率差", "Overshoot vs. undershoot accuracy"),
                        observed_value: t.diff_pct,
                        baseline_value: Some(0.0),
                        unit: "pp".to_string(),
                        sample_size: over_n + under_n,
                        time_range: None,
                        example_shot_ids: over_miss_ids,
                    }],
                    time_ranges: Vec::new(),
                });
            } else if t.diff_pct >= config.landing_miss_diff_pp && z >= config.z_threshold {
                candidate = Some(DiagnosisFinding {
                    code: DiagnosisCode::LandingErrorImpact,
                    polarity: FindingPolarity::Issue,
                    severity: FindingSeverity::Medium,
                    epistemic: EpistemicLevel::DirectObservation,
                    priority_score: (40.0 + t.diff_pct.abs() * 1.1) as f32,
                    headline: BilingualText::new(
                        "欠冲拉枪的命中率显著低于过冲拉枪",
                        "Undershoot flicks missed significantly more than overshoot flicks",
                    ),
                    observation: BilingualText::new(
                        format!(
                            "欠冲拉枪（n={}）命中率 {:.1}%，比过冲拉枪（n={}，{:.1}%）低 {:.1} 个百分点。",
                            under_n, t.p1_pct, over_n, t.p2_pct, t.diff_pct
                        ),
                        format!(
                            "Undershoots (n={}) hit {:.1}% vs. {:.1}% on overshoots (n={}, -{:.1} pp).",
                            under_n, t.p1_pct, t.p2_pct, over_n, t.diff_pct
                        ),
                    ),
                    possible_factors: vec![BilingualText::new(
                        "主拉枪停得偏早时，后续补齐距离如果未完成便击发会形成脱靶。",
                        "Stopping well short increases misses if clicking before the micro-correction closes the gap.",
                    )],
                    suggestion: Some(ActionSuggestion {
                        drill_action: BilingualText::new(
                            "加大主拉枪初段幅度，让落点更贴近靶心再做短微调。",
                            "Commit slightly further on the primary flick so the micro-correction stays short.",
                        ),
                        verification_method: BilingualText::new(
                            "对比未来 5 局欠冲幅度与欠冲组命中率变化。",
                            "Track undershoot magnitude and hit rate over the next 5 runs.",
                        ),
                    }),
                    evidence: vec![MetricTrace {
                        metric_key: "undershoot_minus_overshoot_acc_pp".to_string(),
                        label: BilingualText::new("欠冲与过冲命中率差", "Undershoot vs. overshoot accuracy"),
                        observed_value: -t.diff_pct,
                        baseline_value: Some(0.0),
                        unit: "pp".to_string(),
                        sample_size: over_n + under_n,
                        time_range: None,
                        example_shot_ids: under_miss_ids,
                    }],
                    time_ranges: Vec::new(),
                });
            }
        }
    }

    // 路径 B：相对个人基线过冲显著增多且二次微调变慢
    if candidate.is_none() && baseline.baseline_ready {
        if let (Some(cur_o), Some(base_o), Some(cur_m), Some(base_m)) = (
            baseline.current.overshoot_pct,
            baseline.metric_median(&baseline.overshoots),
            baseline.current.micro_corr_median_ms,
            baseline.metric_median(&baseline.micro_corr_ms),
        ) {
            let ov_scale = 1.4826 * mad(&baseline.overshoots).unwrap_or(0.0);
            let mc_scale = 1.4826 * mad(&baseline.micro_corr_ms).unwrap_or(0.0);
            if cur_o - base_o >= 8.0_f64.max(1.5 * ov_scale)
                && cur_m - base_m >= 15.0_f64.max(1.5 * mc_scale)
            {
                candidate = Some(DiagnosisFinding {
                    code: DiagnosisCode::LandingErrorImpact,
                    polarity: FindingPolarity::Issue,
                    severity: FindingSeverity::Medium,
                    epistemic: EpistemicLevel::StatisticalInference,
                    priority_score: (45.0 + (cur_o - base_o)) as f32,
                    headline: BilingualText::new(
                        "较平时更容易过冲，二次微调耗时变长",
                        "More overshoots and longer micro-corrections than usual",
                    ),
                    observation: BilingualText::new(
                        format!(
                            "过冲占比 {:.1}%（历史中位 {:.1}%，{:+.1} 个百分点），中位微调时长 {:.0} ms（历史 {:.0} ms）。",
                            cur_o, base_o, cur_o - base_o, cur_m, base_m
                        ),
                        format!(
                            "Overshoot share was {:.1}% vs. {:.1}% median ({:+.1} pp), with median micro-correction {:.0} ms vs. {:.0} ms.",
                            cur_o, base_o, cur_o - base_o, cur_m, base_m
                        ),
                    ),
                    possible_factors: vec![BilingualText::new(
                        "可能是拉枪初段力度偏大，也可能是目标分布比平时更近。",
                        "May reflect stronger initial flick force or closer target spawns than usual.",
                    )],
                    suggestion: Some(ActionSuggestion {
                        drill_action: BilingualText::new(
                            "练习主拉枪提前减速，减少反向二次修正。",
                            "Decelerate earlier into the target to trim reverse micro-corrections.",
                        ),
                        verification_method: BilingualText::new(
                            "观察后续 5 局过冲占比与微调耗时中位数是否回落至个人基线。",
                            "Check whether overshoot share and micro-correction time return toward baseline over 5 runs.",
                        ),
                    }),
                    evidence: vec![MetricTrace {
                        metric_key: "overshoot_pct_vs_baseline".to_string(),
                        label: BilingualText::new("过冲占比对比历史", "Overshoot share vs. baseline"),
                        observed_value: cur_o,
                        baseline_value: Some(base_o),
                        unit: "%".to_string(),
                        sample_size: baseline.overshoots.len() as u32,
                        time_range: None,
                        example_shot_ids: Vec::new(),
                    }],
                    time_ranges: Vec::new(),
                });
            }
        }
    }

    if let Some(f) = candidate {
        findings.push(f);
    }
}

/// 重点 4b（S06）：TTFS 变慢主要贡献阶段定位（抗角度混杂 + 个人离散度门槛）
fn check_ttfs_stage_bottleneck(
    baseline: &HistoryBaseline,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    if !baseline.baseline_ready {
        return;
    }
    let (Some(cur_tot), Some(base_tot), Some(cur_score), Some(base_score)) = (
        baseline.current.total_ttfs_median_ms,
        baseline.metric_median(&baseline.total_ttfs_ms),
        Some(baseline.current.score).filter(|s| s.is_finite()),
        baseline.metric_median(&baseline.scores),
    ) else {
        return;
    };
    let tot_delta = cur_tot - base_tot;
    let tot_scale = 1.4826 * mad(&baseline.total_ttfs_ms).unwrap_or(0.0);
    if tot_delta < 20.0_f64.max(1.5 * tot_scale) || cur_score > base_score + 0.5 {
        return;
    }

    let total_n = baseline.total_ttfs_ms.len();
    let stages = [
        ("ttfm_ms", "起动耗时", "Start latency (TTFM)", baseline.current.ttfm_median_ms, &baseline.ttfm_ms),
        ("primary_flick_ms", "主拉枪耗时", "Primary flick transit", baseline.current.primary_flick_median_ms, &baseline.primary_flick_ms),
        ("micro_corr_ms", "微调修正耗时", "Micro-correction time", baseline.current.micro_corr_median_ms, &baseline.micro_corr_ms),
        ("trigger_delay_ms", "扳机确认延迟", "Trigger confirmation delay", baseline.current.trigger_delay_median_ms, &baseline.trigger_delay_ms),
    ];
    let best = stages
        .iter()
        .filter_map(|(k, zh, en, c, hist)| {
            let cur = (*c)?;
            let reference = baseline.metric_median(hist)?;
            Some((*k, *zh, *en, cur, reference, cur - reference, mad(hist)?, hist.len()))
        })
        .max_by(|a, b| a.5.total_cmp(&b.5));
    let Some((key, zh, en, cur_v, base_v, delta, stage_mad, stage_n)) = best else {
        return;
    };
    if delta < 15.0_f64.max(1.5 * 1.4826 * stage_mad) || delta < tot_delta * 0.45 {
        return;
    }
    // 若主导变慢阶段是主拉枪且本局平均拉枪角度明显大于历史，视为目标分布混杂而非自身变慢
    if key == "primary_flick_ms" {
        if let (Some(ca), Some(ba)) = (
            baseline.current.flick_angle_median_deg,
            baseline.metric_median(&baseline.flick_angle_medians),
        ) {
            if ba > 1.0 && (ca - ba) / ba > 0.10 {
                abstentions.push(AbstentionNotice {
                    topic: "ttfs_stage".to_string(),
                    reason: BilingualText::new(
                        "主拉枪变慢的同时平均甩枪角度明显增大，存在目标距离/角度混杂，已弃权。",
                        "Primary flick slowed alongside larger flick angles; abstaining due to confounding.",
                    ),
                });
                return;
            }
        }
    }

    findings.push(DiagnosisFinding {
        code: DiagnosisCode::TtfsStageBottleneck,
        polarity: FindingPolarity::Issue,
        severity: FindingSeverity::Medium,
        epistemic: EpistemicLevel::StatisticalInference,
        priority_score: (38.0 + delta * 0.8) as f32,
        headline: BilingualText::new(
            format!("与历史相比，{zh}的中位耗时增加最明显"),
            format!("{en} showed the largest median increase vs. history"),
        ),
        observation: BilingualText::new(
            format!(
                "单发中位总耗时较历史增 {:+.0} ms（{:.0} vs {:.0} ms，历史 {total_n} 局），{zh}的中位数单独增加 {:+.0} ms（{:.0} vs {:.0} ms，历史 {stage_n} 局）。各阶段中位差不能相加。",
                tot_delta, cur_tot, base_tot, delta, cur_v, base_v
            ),
            format!(
                "Median total TTFS rose {:+.0} ms ({:.0} vs {:.0} ms; {total_n} historical runs); the median {en} increased {:+.0} ms ({:.0} vs {:.0} ms; {stage_n} historical runs). Median gaps are not additive.",
                tot_delta, cur_tot, base_tot, delta, cur_v, base_v
            ),
        ),
        possible_factors: vec![BilingualText::new(
            "四个阶段由子运动切分算法划分，不是对视觉或神经过程的直接测量；大角度目标也会延长主拉枪。",
            "These stages are submovement segmentation labels, not direct measurements of visual reaction.",
        )],
        suggestion: Some(ActionSuggestion {
            drill_action: BilingualText::new(
                "针对该阶段做专项节奏练习：若微调偏长则强化首落点贴近；若确认延迟偏长则用较大目标练习到位即点。",
                "Train the lagging stage: tighten initial landings for micro-corrections, or click promptly on larger targets for trigger delay.",
            ),
            verification_method: BilingualText::new(
                "连续 5 局跟踪该阶段中位数与命中率是否同步改善。",
                "Track this stage's median alongside accuracy over the next 5 runs.",
            ),
        }),
        evidence: vec![MetricTrace {
            metric_key: key.to_string(),
            label: BilingualText::new(zh, en),
            observed_value: cur_v,
            baseline_value: Some(base_v),
            unit: "ms".to_string(),
            sample_size: stage_n as u32,
            time_range: None,
            example_shot_ids: Vec::new(),
        }],
        time_ranges: Vec::new(),
    });
}

/// 重点 4c（S07）：八方向显著弱势方向检测
fn check_directional_weakness(
    report: &AiCoachSessionReport,
    shots: &[&ShotEventRecord],
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    let d = &report.directional_anisotropy_8way;
    let sectors = [
        ("E", d.e),
        ("NE", d.ne),
        ("N", d.n),
        ("NW", d.nw),
        ("W", d.w),
        ("SW", d.sw),
        ("S", d.s),
        ("SE", d.se),
    ];
    let enough: Vec<_> = sectors.iter().filter(|(_, s)| {
        s.count >= config.sector_min_count && (0.0..=100.0).contains(&s.acc_pct)
    }).collect();
    if enough.len() < 3 || enough.iter().try_fold(0u32, |n, (_, s)| n.checked_add(s.count)).is_none() {
        abstentions.push(AbstentionNotice {
            topic: "directional_weakness".to_string(),
            reason: BilingualText::new(
                "具备有效样本的方向不足 3 个或计数溢出，暂不判断方向性弱点。",
                "Fewer than 3 usable sectors or a count overflow prevented directional comparison.",
            ),
        });
        return;
    }

    let mut worst: Option<(&str, f64, f64, u32, f32, f32, f64)> = None;
    let z_crit = bonferroni_z_one_sided(enough.len(), 0.05);
    for &&(name, st) in &enough {
        let s_hits = (((st.acc_pct / 100.0) * st.count as f32).round() as u32).min(st.count);
        let (mut rest_hits, mut rest_n) = (0u32, 0u32);
        for &&(oname, ost) in &enough {
            if oname != name {
                rest_hits += (((ost.acc_pct / 100.0) * ost.count as f32).round() as u32).min(ost.count);
                rest_n += ost.count;
            }
        }
        if let Some(t) = two_proportion_test(rest_hits, rest_n, s_hits, st.count) {
            if t.diff_pct <= -config.sector_drop_pp
                && t.z_score <= -z_crit
                && worst.is_none_or(|w| t.diff_pct < w.1)
            {
                worst = Some((name, t.diff_pct, t.p1_pct, st.count, st.overshoot_pct, st.undershoot_pct, t.p2_pct));
            }
        }
    }

    let Some((dir, diff_pp, rest_acc, count, ov_pct, un_pct, dir_acc)) = worst else {
        return;
    };
    let ids: Vec<u32> = shots
        .iter()
        .filter(|s| s.direction_sector == dir && !s.is_hit)
        .take(5)
        .map(|s| s.shot_id)
        .collect();
    let valid_lean = (0.0..=100.0).contains(&ov_pct) && (0.0..=100.0).contains(&un_pct);
    let lean_zh = if !valid_lean {
        "过冲与欠冲占比不可用".to_string()
    } else if ov_pct > un_pct + 10.0 {
        format!("偏过冲 {:.0}%", ov_pct)
    } else if un_pct > ov_pct + 10.0 {
        format!("偏欠冲 {:.0}%", un_pct)
    } else {
        "过冲/欠冲接近".to_string()
    };
    let lean_en = if !valid_lean {
        "overshoot and undershoot shares unavailable".to_string()
    } else if ov_pct > un_pct + 10.0 {
        format!("overshoot {:.0}%", ov_pct)
    } else if un_pct > ov_pct + 10.0 {
        format!("undershoot {:.0}%", un_pct)
    } else {
        "mixed overshoot/undershoot".to_string()
    };
    let wrist_note = report
        .session_meta
        .sensitivity
        .as_ref()
        .is_some_and(|s| s.wrist_arc_suspected);
    let mut factors = vec![BilingualText::new(
        "单局方向差异可能受目标位置分布不均影响，需在多局中复现才视为长期特征。",
        "Single-run sector gaps can reflect uneven target spawns; treat as persistent only if repeated.",
    )];
    if wrist_note {
        factors.push(BilingualText::new(
            "传感器实测标记左右横拉存在明显腕部弧线偏角差异（wrist_arc_suspected），可核对鼠标垫与握持角度。",
            "Empirical yaw check flagged asymmetric horizontal pull angle (wrist_arc_suspected); verify pad/grip alignment.",
        ));
    }
    findings.push(DiagnosisFinding {
        code: DiagnosisCode::DirectionalWeakness,
        polarity: FindingPolarity::Issue,
        severity: FindingSeverity::Medium,
        epistemic: EpistemicLevel::StatisticalInference,
        priority_score: (36.0 + diff_pp.abs() * 1.1) as f32,
        headline: BilingualText::new(
            format!("{dir} 方向拉枪命中率明显偏低"),
            format!("Flicks toward {dir} showed lower accuracy"),
        ),
        observation: BilingualText::new(
            format!(
                "向 {dir} 方向（n={count}）命中率 {:.1}%，其余方向为 {:.1}%，差值 {:+.1} 个百分点（{lean_zh}）。",
                dir_acc, rest_acc, diff_pp
            ),
            format!(
                "Toward {dir} (n={count}), accuracy was {:.1}% vs. {:.1}% elsewhere ({:+.1} pp, {lean_en}).",
                dir_acc, rest_acc, diff_pp
            ),
        ),
        possible_factors: factors,
        suggestion: Some(ActionSuggestion {
            drill_action: BilingualText::new(
                format!("练习时多留意向 {dir} 方向的拉枪刹车与直线轨迹。"),
                format!("Pay extra attention to straightness and stopping cleanly on {dir} flicks."),
            ),
            verification_method: BilingualText::new(
                "在接下来 5 局内观察该方向命中率与其余方向的差值是否收窄。",
                "Watch whether the accuracy gap for this sector shrinks over the next 5 runs.",
            ),
        }),
        evidence: vec![MetricTrace {
            metric_key: format!("sector_{dir}_minus_rest_pp"),
            label: BilingualText::new(format!("{dir} 方向命中率差"), format!("{dir} accuracy gap")),
            observed_value: diff_pp,
            baseline_value: Some(0.0),
            unit: "pp".to_string(),
            sample_size: count,
            time_range: None,
            example_shot_ids: ids,
        }],
        time_ranges: Vec::new(),
    });
}

/// 重点 5（S09）：目标切换路径效率与过杀停火延迟（绝不把低最近邻占比判为错选）
fn check_switching_efficiency(
    report: &AiCoachSessionReport,
    mechanism: MechanismProfile,
    shots: &[&ShotEventRecord],
    baseline: &HistoryBaseline,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    let peffs: Vec<f64> = shots
        .iter()
        .map(|s| s.path_eff as f64)
        .filter(|v| *v > 0.0 && *v <= 1.0 && v.is_finite())
        .collect();
    if peffs.len() >= 20 {
        if let Some(cur_med) = median(&peffs) {
            let base_med = baseline.metric_median(&baseline.path_effs);
            let triggered = match base_med {
                Some(b) if baseline.baseline_ready => b - cur_med >= 0.05,
                _ => mechanism == MechanismProfile::TargetSwitching && cur_med < 0.80,
            };
            if triggered {
                let curved_ids: Vec<u32> = shots
                    .iter()
                    .filter(|s| s.path_eff > 0.0 && s.path_eff < 0.72)
                    .take(5)
                    .map(|s| s.shot_id)
                    .collect();
                findings.push(DiagnosisFinding {
                    code: DiagnosisCode::SwitchingPathInefficiency,
                    polarity: FindingPolarity::Issue,
                    severity: FindingSeverity::Medium,
                    epistemic: EpistemicLevel::DirectObservation,
                    priority_score: (38.0 + (base_med.unwrap_or(0.85) - cur_med).max(0.0) * 180.0) as f32,
                    headline: BilingualText::new(
                        "切靶移动轨迹偏弯曲，存在额外无效路径",
                        "Target transitions showed extra curved travel",
                    ),
                    observation: BilingualText::new(
                        match base_med {
                            Some(b) if baseline.baseline_ready => format!(
                                "本局逐发路径效率中位 {:.2}（n={}），低于个人历史中位 {:.2}。",
                                cur_med, peffs.len(), b
                            ),
                            _ => format!(
                                "本局逐发路径效率中位 {:.2}（n={}），低于直线参考 0.80。",
                                cur_med, peffs.len()
                            ),
                        },
                        match base_med {
                            Some(b) if baseline.baseline_ready => format!(
                                "Median path efficiency was {:.2} (n={}), below your baseline {:.2}.",
                                cur_med, peffs.len(), b
                            ),
                            _ => format!(
                                "Median path efficiency was {:.2} (n={}), below the 0.80 reference.",
                                cur_med, peffs.len()
                            ),
                        },
                    ),
                    possible_factors: vec![BilingualText::new(
                        "弧线移动或到达目标前的多次纠偏都会拉低路径效率。",
                        "Curved arcs or mid-flight corrections lower straight-line path efficiency.",
                    )],
                    suggestion: Some(ActionSuggestion {
                        drill_action: BilingualText::new(
                            "练习从当前目标沿更直的路线直接切向下一个目标，减少途中绕行。",
                            "Move along a cleaner straight line directly to the next target.",
                        ),
                        verification_method: BilingualText::new(
                            "对比未来 5 局路径效率中位数是否回升。",
                            "Track median path efficiency over the next 5 runs.",
                        ),
                    }),
                    evidence: vec![MetricTrace {
                        metric_key: "path_efficiency_median".to_string(),
                        label: BilingualText::new("路径效率中位数", "Median path efficiency"),
                        observed_value: cur_med,
                        baseline_value: base_med,
                        unit: "ratio".to_string(),
                        sample_size: peffs.len() as u32,
                        time_range: None,
                        example_shot_ids: curved_ids,
                    }],
                    time_ranges: Vec::new(),
                });
            }
        }
    } else if mechanism == MechanismProfile::TargetSwitching {
        abstentions.push(AbstentionNotice {
            topic: "switching_path".to_string(),
            reason: BilingualText::new(
                "有效路径效率样本不足，已跳过转火路径评估。",
                "Insufficient path-efficiency samples to assess switching travel.",
            ),
        });
    }

    if let Some(ovk) = baseline.current.overkill_ms.filter(|_| mechanism == MechanismProfile::TargetSwitching) {
        let base_ovk = baseline.metric_median(&baseline.overkill_ms);
        let triggered = match base_ovk {
            Some(b) if baseline.baseline_ready => ovk - b >= 25.0,
            _ => ovk >= 90.0,
        };
        if triggered {
            findings.push(DiagnosisFinding {
                code: DiagnosisCode::SwitchingOverkillDelay,
                polarity: FindingPolarity::Issue,
                severity: FindingSeverity::Medium,
                epistemic: EpistemicLevel::StatisticalInference,
                priority_score: (35.0 + ovk * 0.2) as f32,
                headline: BilingualText::new(
                    "目标击杀后停火切靶偏慢",
                    "Overkill stop delay was elevated after kills",
                ),
                observation: BilingualText::new(
                    format!("平均过杀停火延迟 {:.0} ms（总击杀 {}）。注：报告未单独记录该指标的有效事件样本数。", ovk, report.overall_summary.kills_total),
                    format!("Average overkill stop delay was {:.0} ms ({} kills). Note: report omits per-metric sample count.", ovk, report.overall_summary.kills_total),
                ),
                possible_factors: vec![BilingualText::new(
                    "高血量目标或快速连击场景下，确认击杀后才停火会导致延迟偏长。",
                    "High-HP targets or rapid bursts can extend stop delay after kills.",
                )],
                suggestion: Some(ActionSuggestion {
                    drill_action: BilingualText::new(
                        "在目标切换练习中关注击杀反馈，确认击杀后立刻向下一目标转移。",
                        "Transition off each target promptly upon kill confirmation.",
                    ),
                    verification_method: BilingualText::new(
                        "观察同场景后续 5 局平均过杀停火延迟是否下降。",
                        "Check whether avg overkill stop delay drops over your next 5 runs.",
                    ),
                }),
                evidence: vec![MetricTrace {
                    metric_key: "avg_overkill_stop_delay_ms".to_string(),
                    label: BilingualText::new("平均过杀停火延迟", "Avg overkill stop delay"),
                    observed_value: ovk,
                    baseline_value: base_ovk,
                    unit: "ms".to_string(),
                    sample_size: report.overall_summary.kills_total,
                    time_range: None,
                    example_shot_ids: Vec::new(),
                }],
                time_ranges: Vec::new(),
            });
        }
    }
}

/// 重点 6（S10 + 点击滑出）：严禁使用“手部紧张 / 心理紧张”字眼
fn check_firing_timing_and_slip(
    report: &AiCoachSessionReport,
    shots: &[&ShotEventRecord],
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    let b = &report.flick_kinetics.miss_timing_breakdown;
    let classified = |kind: &str, pct: f32, zh: &str, en: &str| {
        let n = b.total_misses_analyzed;
        let specific = shots.iter().filter(|s| !s.is_hit && s.miss_timing_kind == kind).count();
        let tagged = shots.iter().filter(|s| !s.is_hit && matches!(s.miss_timing_kind.as_str(),
            "EARLY_CLICK" | "LATE_CLICK" | "TRAJECTORY_MISS")).count();
        let k = (f64::from(pct) * f64::from(n) / 100.0).round() as u32;
        let export = |x: u32| 100.0 * x as f32 / n as f32;
        let matches = |x| (export(x) - pct).abs() <= 2.0 * f32::EPSILON * pct.abs().max(1.0);
        let count = if tagged == n as usize {
            Some(specific as u32)
        } else if n > 0 && k <= n && matches(k) && (k == 0 || !matches(k - 1))
            && (k == n || !matches(k + 1)) {
            Some(k)
        } else { None };
        if let Some(k) = count {
            BilingualText::new(format!("{n} 次可判定空枪中有 {k} 次{zh}"),
                format!("{k} of {n} classified misses were {en}"))
        } else {
            BilingualText::new(format!("{n} 次可判定空枪中，记录的{zh}比例为 {pct:.1}%（未保存精确次数）"),
                format!("{pct:.1}% of {n} classified misses were marked {en}; exact count unavailable"))
        }
    };
    if b.total_misses_analyzed < config.miss_timing_min_analyzed {
        abstentions.push(AbstentionNotice {
            topic: "firing_timing".to_string(),
            reason: BilingualText::new(
                format!(
                    "可判定空枪时机的样本不足（{} 次，需 ≥{} 次），已主动弃权。",
                    b.total_misses_analyzed, config.miss_timing_min_analyzed
                ),
                format!(
                    "Too few classified misses ({}; need ≥{}) to assess firing timing.",
                    b.total_misses_analyzed, config.miss_timing_min_analyzed
                ),
            ),
        });
    } else if !(0.0..=100.0).contains(&b.early_click_pct)
        || !(0.0..=100.0).contains(&b.late_click_pct)
        || !b.avg_early_lead_ms.is_finite() || !b.avg_late_lag_ms.is_finite()
    {
        abstentions.push(AbstentionNotice {
            topic: "firing_timing".into(),
            reason: BilingualText::new("早按或晚按数据无效，跳过时机判断。",
                "Invalid early or late click data. Timing assessment skipped."),
        });
    } else if b.early_click_pct >= 38.0 && b.late_click_pct >= 38.0 {
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::MixedClickTimingInstability,
            polarity: FindingPolarity::Issue,
            severity: FindingSeverity::High,
            epistemic: EpistemicLevel::DirectObservation,
            priority_score: 64.0,
            headline: BilingualText::new(
                "开火时机分散：早按与晚按同时偏高",
                "Click timing was inconsistent (both early and late)",
            ),
            observation: BilingualText::new(
                format!(
                    "在可分析的 {} 次空枪中，早按占 {:.0}%、晚按占 {:.0}%。",
                    b.total_misses_analyzed, b.early_click_pct, b.late_click_pct
                ),
                format!(
                    "Across {} classified misses, early clicks were {:.0}% and late clicks {:.0}%.",
                    b.total_misses_analyzed, b.early_click_pct, b.late_click_pct
                ),
            ),
            possible_factors: Vec::new(),
            suggestion: Some(ActionSuggestion {
                drill_action: BilingualText::new(
                    "放慢半拍，统一在准星落入目标内并稳定后再按左键。",
                    "Slow slightly and click consistently once settled inside the target.",
                ),
                verification_method: BilingualText::new(
                    "对比未来 5 局早按/晚按合计占比是否下降。",
                    "Track combined early+late miss share over the next 5 runs.",
                ),
            }),
            evidence: vec![MetricTrace {
                metric_key: "early_late_miss_pct".to_string(),
                label: BilingualText::new("早按与晚按空枪合计占比", "Combined early and late miss share"),
                observed_value: (b.early_click_pct + b.late_click_pct) as f64,
                baseline_value: None,
                unit: "%".to_string(),
                sample_size: b.total_misses_analyzed,
                time_range: None,
                example_shot_ids: Vec::new(),
            }],
            time_ranges: Vec::new(),
        });
    } else if b.early_click_pct >= 42.0 && b.early_click_pct >= b.late_click_pct + 12.0 {
        let ids: Vec<u32> = shots
            .iter()
            .filter(|s| !s.is_hit && s.miss_timing_kind == "EARLY_CLICK")
            .take(5)
            .map(|s| s.shot_id)
            .collect();
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::EarlyClickDominance,
            polarity: FindingPolarity::Issue,
            severity: FindingSeverity::High,
            epistemic: EpistemicLevel::DirectObservation,
            priority_score: 52.0 + b.early_click_pct * 0.4,
            headline: classified("EARLY_CLICK", b.early_click_pct, "早按", "early"),
            observation: BilingualText::new(
                format!(
                    "在可分析的 {} 次空枪中，{:.0}% 在开火后 60 ms 内才到达靶面（平均早按 {:.0} ms）。",
                    b.total_misses_analyzed, b.early_click_pct, b.avg_early_lead_ms
                ),
                format!(
                    "Across {} classified misses, {:.0}% reached target within 60 ms after firing (avg {:.0} ms early).",
                    b.total_misses_analyzed, b.early_click_pct, b.avg_early_lead_ms
                ),
            ),
            possible_factors: Vec::new(),
            suggestion: Some(ActionSuggestion {
                drill_action: BilingualText::new(
                    "练习“准星进靶确认后再击发”，必要时先用稍大目标建立同步感。",
                    "Practice confirming the crosshair inside the target before pressing LMB.",
                ),
                verification_method: BilingualText::new(
                    "复测 5 局观察早按占比（early_click_pct）是否下降。",
                    "Track early_click_pct across the next 5 runs.",
                ),
            }),
            evidence: vec![MetricTrace {
                metric_key: "early_click_pct".to_string(),
                label: BilingualText::new("早按空枪占比", "Early-click miss share"),
                observed_value: b.early_click_pct as f64,
                baseline_value: None,
                unit: "%".to_string(),
                sample_size: b.total_misses_analyzed,
                time_range: None,
                example_shot_ids: ids,
            }],
            time_ranges: Vec::new(),
        });
    } else if b.late_click_pct >= 42.0 && b.late_click_pct >= b.early_click_pct + 12.0 {
        let ids: Vec<u32> = shots
            .iter()
            .filter(|s| !s.is_hit && s.miss_timing_kind == "LATE_CLICK")
            .take(5)
            .map(|s| s.shot_id)
            .collect();
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::LateClickDominance,
            polarity: FindingPolarity::Issue,
            severity: FindingSeverity::High,
            epistemic: EpistemicLevel::DirectObservation,
            priority_score: 52.0 + b.late_click_pct * 0.4,
            headline: classified("LATE_CLICK", b.late_click_pct, "晚按", "late"),
            observation: BilingualText::new(
                format!(
                    "在可分析的 {} 次空枪中，{:.0}% 在开火前 60 ms 内曾经过靶面（平均晚按 {:.0} ms）。",
                    b.total_misses_analyzed, b.late_click_pct, b.avg_late_lag_ms
                ),
                format!(
                    "Across {} classified misses, {:.0}% passed through target within 60 ms before firing (avg {:.0} ms late).",
                    b.total_misses_analyzed, b.late_click_pct, b.avg_late_lag_ms
                ),
            ),
            possible_factors: Vec::new(),
            suggestion: Some(ActionSuggestion {
                drill_action: BilingualText::new(
                    "练习在准星仍停留在目标内时果断击发，减少滑出后补按。",
                    "Click while the crosshair is still on target rather than after sliding off.",
                ),
                verification_method: BilingualText::new(
                    "复测 5 局观察晚按占比（late_click_pct）是否下降。",
                    "Track late_click_pct across the next 5 runs.",
                ),
            }),
            evidence: vec![MetricTrace {
                metric_key: "late_click_pct".to_string(),
                label: BilingualText::new("晚按空枪占比", "Late-click miss share"),
                observed_value: b.late_click_pct as f64,
                baseline_value: None,
                unit: "%".to_string(),
                sample_size: b.total_misses_analyzed,
                time_range: None,
                example_shot_ids: ids,
            }],
            time_ranges: Vec::new(),
        });
    }

    // 点击瞬间滑出（使用客观物理描述，严禁推断手部或心理状态）
    let cd = &report.smoothness_and_mechanics.click_disturbance;
    let slip_n = cd.click_tension_induced_misses_count;
    let total_shots = shots.len() as u32;
    let total_misses = shots.iter().filter(|s| !s.is_hit).count() as u32;
    if slip_n >= 4
        && slip_n <= total_misses
        && total_shots > 0
        && ((slip_n as f64 / total_shots as f64) >= 0.05
            || (total_misses > 0 && (slip_n as f64 / total_misses as f64) >= 0.30))
    {
        let dir_text = if cd.dominant_pull_direction.trim().is_empty() {
            "混合方向"
        } else {
            cd.dominant_pull_direction.trim()
        };
        let dir_en = if cd.dominant_pull_direction.trim().is_empty() {
            "mixed directions"
        } else {
            cd.dominant_pull_direction.trim()
        };
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::ClickMomentSlip,
            polarity: FindingPolarity::Issue,
            severity: FindingSeverity::Medium,
            epistemic: EpistemicLevel::DirectObservation,
            priority_score: (40.0 + (slip_n as f64 / total_shots as f64) * 300.0) as f32,
            headline: BilingualText::new(
                "部分空枪在点击瞬间准星滑出目标",
                "Crosshair slipped off target at the click moment",
            ),
            observation: BilingualText::new(
                format!(
                    "有 {} 发（占总开火 {:.1}%）在开火前准星曾在靶内、点击瞬间已滑出，主要偏向 {}。",
                    slip_n, 100.0 * slip_n as f64 / total_shots as f64, dir_text
                ),
                format!(
                    "{} shots ({:.1}% of shots) were on target just before firing and slipped off at click time, mostly toward {dir_en}.",
                    slip_n, 100.0 * slip_n as f64 / total_shots as f64
                ),
            ),
            possible_factors: vec![BilingualText::new(
                "仅能观测到击发瞬间的位移滑出，无法直接测量握力或生理原因；可结合按键力度与瞄准停稳状态核对。",
                "Only the pre-click positional slip is measured; grip force or physiological causes are not observed.",
            )],
            suggestion: Some(ActionSuggestion {
                drill_action: BilingualText::new(
                    "练习在靶心附近更轻、更干脆地按下左键，尽量避免点击瞬间产生侧向位移。",
                    "Practice pressing LMB smoothly while minimizing lateral cursor motion at click time.",
                ),
                verification_method: BilingualText::new(
                    "对比未来 5 局该类滑出空枪占总开火的比例。",
                    "Track click-slip misses as a share of total shots across 5 runs.",
                ),
            }),
            evidence: vec![MetricTrace {
                metric_key: "click_slip_miss_ratio".to_string(),
                label: BilingualText::new("点击瞬间滑出空枪占比", "Click-slip miss ratio"),
                observed_value: 100.0 * slip_n as f64 / total_shots as f64,
                baseline_value: None,
                unit: "%".to_string(),
                sample_size: total_shots,
                time_range: None,
                example_shot_ids: Vec::new(),
            }],
            time_ranges: Vec::new(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_speed_buckets_guard_the_same_shots_used_for_accuracy() {
        for angle_only in [true, false] {
            let shots: Vec<_> = (0..42).map(|i| {
                let rank = i % 21;
                // 第一桶按速度排序为 5°×5、25°×5、10°×11，第二桶全为 30°。
                // 中位枪若只在守卫中归慢组，15° vs 10° 就会被误算为 10° vs 10°。
                let angle = match i {
                    0..=4 if angle_only => 5.0,
                    5..=9 if angle_only => 25.0,
                    10..=20 if angle_only => 10.0,
                    _ if angle_only => 30.0,
                    _ => 20.0,
                };
                ShotEventRecord {
                    shot_id: i + 1,
                    flick_angle_deg: angle,
                    shot_angular_speed_deg_s: (rank + 1) as f32,
                    is_hit: if angle_only { angle != 10.0 } else { rank < 10 },
                    ..Default::default()
                }
            }).collect();
            let mut findings = Vec::new();
            check_speed_accuracy_intra_run(
                &shots.iter().collect::<Vec<_>>(), &DiagnosisConfig::default(),
                &mut findings, &mut Vec::new(),
            );
            assert_eq!(findings.iter().any(|f| f.code == DiagnosisCode::SpeedAccuracyTradeoffIntraRun),
                !angle_only, "angle_only={angle_only}");
            if !angle_only {
                assert_eq!(findings[0].evidence[0].sample_size, 42);
                assert_eq!(findings[0].evidence[0].observed_value, -100.0);
            }
        }
    }
}
