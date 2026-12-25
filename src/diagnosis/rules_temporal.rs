//! 时间轴与跨局表现诊断：开局状态(S05)、后半程变化(S01)、局部高表现区间、
//! 分数变化量化拆解与可选 `.perf` 赛段抵消(S04)。

use crate::collector::perf_watcher::PerfDecodedRun;
use crate::gui::data::is_beam_tick_session;
use crate::types::{AiCoachSessionReport, ShotEventRecord};

use super::baseline::{best_grid_hit_window, HistoryBaseline};
use super::gate::{has_verified_perf_timeline, is_discrete_click_mechanism};
use super::schema::{
    AbstentionNotice, ActionSuggestion, BilingualText, DiagnosisCode, DiagnosisConfig,
    DiagnosisFinding, DiagnosisInput, EpistemicLevel, FindingPolarity, FindingSeverity,
    MechanismProfile, MetricTrace, ScoreAttribution, ScoreContributorItem, TimeRangeSec,
};
use super::stats::{
    active_fire_rate_from_times, bonferroni_z_one_sided, mad, median,
    median_inter_shot_interval_ms, poisson_window_rate_z, quantile, two_proportion_test,
};

/// 收集时间轴、正反馈与分数归因相关的全部结论
pub fn evaluate_temporal_and_attribution(
    input: &DiagnosisInput<'_>,
    mechanism: MechanismProfile,
    baseline: &HistoryBaseline,
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) -> Option<ScoreAttribution> {
    let report = input.report;
    let perf_run = input.perf_run;
    let prior_perf_runs = input.prior_perf_runs;
    let is_beam = is_beam_tick_session(report);
    let discrete = is_discrete_click_mechanism(mechanism) && !is_beam && !report.shot_events.is_empty();
    let mut shots: Vec<&ShotEventRecord> = if discrete {
        let mut s: Vec<_> = report.shot_events.iter().collect();
        s.sort_by(|a, b| a.t_ms.total_cmp(&b.t_ms));
        s
    } else {
        Vec::new()
    };
    let _ = &mut shots;

    if discrete {
        check_opening_discrete(report, &shots, baseline, config, findings, abstentions);
        check_halves_discrete(report, &shots, baseline, config, findings, abstentions);
        check_peak_stretch_discrete(report, &shots, baseline, findings);
    } else if has_verified_perf_timeline(perf_run) {
        if let Some(perf) = perf_run {
            check_opening_perf(perf, config, findings, abstentions);
            check_halves_perf(perf, config, findings, abstentions);
        }
    } else {
        check_opening_segments_fallback(report, abstentions);
        check_halves_segments_fallback(report, findings, abstentions);
    }

    check_historical_strength(report, mechanism, baseline, findings, abstentions);
    let attribution = build_score_attribution(report, &shots, baseline, config, findings);
    if let Some(perf) = perf_run {
        check_sector_offset_perf(perf, prior_perf_runs, config, findings, abstentions);
    }
    attribution
}

fn check_opening_discrete(
    report: &AiCoachSessionReport,
    shots: &[&ShotEventRecord],
    baseline: &HistoryBaseline,
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    if report.session_meta.integrity_check.opening_baseline_compensated_fired > 2 {
        abstentions.push(AbstentionNotice {
            topic: "opening_state".to_string(),
            reason: BilingualText::new(
                "开局存在挂载盲窗补偿，前几秒射击分布不可靠，已弃权。",
                "Opening blind-window compensation was applied; opening diagnosis abstained.",
            ),
        });
        return;
    }

    let dur = report.session_meta.duration_sec;
    let open_end_sec = (dur * 0.25).min(config.opening_window_max_sec);
    let open_end_ms = open_end_sec * 1000.0;
    let open: Vec<&ShotEventRecord> = shots.iter().copied().filter(|s| s.t_ms <= open_end_ms).collect();
    let rest: Vec<&ShotEventRecord> = shots.iter().copied().filter(|s| s.t_ms > open_end_ms).collect();
    if open.len() < config.opening_min_shots || rest.len() < config.opening_min_rest_shots {
        abstentions.push(AbstentionNotice {
            topic: "opening_state".to_string(),
            reason: BilingualText::new(
                "开局或后续窗口的开火样本不足，无法可靠判断开局状态。",
                "Insufficient shots in the opening or remaining window to assess opening state.",
            ),
        });
        return;
    }

    let open_hits = open.iter().filter(|s| s.is_hit).count() as u32;
    let rest_hits = rest.iter().filter(|s| s.is_hit).count() as u32;
    let Some(test) = two_proportion_test(rest_hits, rest.len() as u32, open_hits, open.len() as u32)
    else {
        return;
    };

    // 估算进入稳定命中状态所需时间：首个连续 6 枪命中率达到整局水平减 2pp 的起点
    let whole_acc = 100.0 * (open_hits + rest_hits) as f64 / (open.len() + rest.len()) as f64;
    let settle_sec = estimate_settle_time_sec(shots, whole_acc - 2.0, 6);

    let recurring_ratio = if baseline.baseline_ready && baseline.open_minus_rest_pp.len() >= config.min_baseline_runs {
        let neg = baseline
            .open_minus_rest_pp
            .iter()
            .filter(|v| **v <= -config.opening_drop_history_pp)
            .count();
        Some(neg as f64 / baseline.open_minus_rest_pp.len() as f64)
    } else {
        None
    };

    let strong_single =
        test.diff_pct <= -config.opening_drop_strong_pp && test.z_score <= -config.z_threshold;
    // 历史复发路径必须显著高于随机噪声：本局满足 Z 检验且 ≥60% 历史局出现明显开局负偏（而非仅 < 0）
    let recurring_match = test.diff_pct <= -config.opening_drop_history_pp
        && test.z_score <= -1.65
        && recurring_ratio.is_some_and(|r| r >= 0.60);

    if strong_single || recurring_match {
        let open_ids: Vec<u32> = open.iter().filter(|s| !s.is_hit).take(5).map(|s| s.shot_id).collect();
        let range = TimeRangeSec {
            start_sec: (open.first().map(|s| s.t_ms).unwrap_or(0.0) / 1000.0).max(0.0),
            end_sec: (open.last().map(|s| s.t_ms).unwrap_or(open_end_ms) / 1000.0).max(0.0),
        };
        let settle_zh = settle_sec
            .map(|t| format!("，首次连续 6 发回到整体水平附近约在 {:.1} 秒", t))
            .unwrap_or_default();
        let settle_en = settle_sec
            .map(|t| format!(", first 6-shot window reaching overall pace around {:.1}s", t))
            .unwrap_or_default();
        let hist_note_zh = recurring_ratio
            .map(|r| format!("（同配置历史局中 {:.0}% 出现同类开局偏低）", r * 100.0))
            .unwrap_or_default();
        let hist_note_en = recurring_ratio
            .map(|r| format!(" ({:.0}% of comparable prior runs showed a lower opening)", r * 100.0))
            .unwrap_or_default();

        let severity = if test.diff_pct <= -15.0 || recurring_match {
            FindingSeverity::High
        } else {
            FindingSeverity::Medium
        };
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::OpeningDip,
            polarity: FindingPolarity::Issue,
            severity,
            epistemic: EpistemicLevel::StatisticalInference,
            priority_score: (test.diff_pct.abs() * 1.4 + if recurring_match { 15.0 } else { 0.0 }) as f32,
            headline: BilingualText::new(
                "开局前几秒命中率明显低于后续水平",
                "Opening accuracy trailed the rest of the run",
            ),
            observation: BilingualText::new(
                format!(
                    "前 {:.0} 秒命中率 {:.1}%（{}/{}），之后为 {:.1}%（{}/{}），差值 {:+.1} 个百分点{settle_zh}{hist_note_zh}。",
                    open_end_sec,
                    test.p2_pct,
                    open_hits,
                    open.len(),
                    test.p1_pct,
                    rest_hits,
                    rest.len(),
                    test.diff_pct
                ),
                format!(
                    "First {:.0}s accuracy was {:.1}% ({}/{}), vs {:.1}% ({}/{}) afterward ({:+.1} pp){settle_en}{hist_note_en}.",
                    open_end_sec,
                    test.p2_pct,
                    open_hits,
                    open.len(),
                    test.p1_pct,
                    rest_hits,
                    rest.len(),
                    test.diff_pct
                ),
            ),
            possible_factors: vec![
                BilingualText::new(
                    "单局前几发样本较少，可能受随机波动或开局目标刷新位置影响。",
                    "Opening sample size is small; random variance or initial target spawns can contribute.",
                ),
                BilingualText::new(
                    "若多局持续出现，也与是否先进行非计分准备练习有关（软件未采集准备过程，无法直接确认）。",
                    "If repeated across runs, preparation routine may play a role (not directly measured).",
                ),
            ],
            suggestion: Some(ActionSuggestion {
                drill_action: BilingualText::new(
                    "在计分局之前先做 1–2 分钟同类型非计分练习，再开始正式记录。",
                    "Try 1–2 minutes of unranked warm-up reps on the same movement pattern before scored runs.",
                ),
                verification_method: BilingualText::new(
                    "连续对比 5 局有/无准备练习的前 10 秒命中率差值，观察负差值是否收窄。",
                    "Compare the opening-10s accuracy gap across 5 runs with vs. without preparation.",
                ),
            }),
            evidence: vec![MetricTrace {
                metric_key: "opening_minus_rest_acc_pp".to_string(),
                label: BilingualText::new("开局与后续命中率差", "Opening vs rest accuracy gap"),
                observed_value: test.diff_pct,
                baseline_value: median(&baseline.open_minus_rest_pp),
                unit: "pp".to_string(),
                sample_size: open.len() as u32,
                time_range: Some(range),
                example_shot_ids: open_ids,
            }],
            time_ranges: vec![range],
        });
    }
}

fn estimate_settle_time_sec(shots: &[&ShotEventRecord], threshold_pct: f64, win: usize) -> Option<f64> {
    if shots.len() < win {
        return None;
    }
    for i in 0..=shots.len() - win {
        let hits = shots[i..i + win].iter().filter(|s| s.is_hit).count();
        let acc = 100.0 * hits as f64 / win as f64;
        if acc >= threshold_pct {
            return Some((shots[i].t_ms / 1000.0).max(0.0));
        }
    }
    None
}

fn check_halves_discrete(
    report: &AiCoachSessionReport,
    shots: &[&ShotEventRecord],
    baseline: &HistoryBaseline,
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    if shots.len() < config.half_min_shots * 2 {
        abstentions.push(AbstentionNotice {
            topic: "intra_run_halves".to_string(),
            reason: BilingualText::new(
                "有效开火数不足，无法可靠拆分前后半程进行对比。",
                "Too few shots to reliably split and compare first vs. second half.",
            ),
        });
        return;
    }

    let mid = shots.len() / 2;
    let (h1, h2) = shots.split_at(mid);
    let h1_hits = h1.iter().filter(|s| s.is_hit).count() as u32;
    let h2_hits = h2.iter().filter(|s| s.is_hit).count() as u32;
    let Some(test) = two_proportion_test(h1_hits, h1.len() as u32, h2_hits, h2.len() as u32) else {
        return;
    };

    let t1: Vec<f64> = h1.iter().map(|s| s.t_ms).collect();
    let t2: Vec<f64> = h2.iter().map(|s| s.t_ms).collect();
    let rate1 = active_fire_rate_from_times(&t1);
    let rate2 = active_fire_rate_from_times(&t2);
    let range1 = TimeRangeSec {
        start_sec: t1.first().copied().unwrap_or(0.0) / 1000.0,
        end_sec: t1.last().copied().unwrap_or(0.0) / 1000.0,
    };
    let range2 = TimeRangeSec {
        start_sec: t2.first().copied().unwrap_or(0.0) / 1000.0,
        end_sec: t2.last().copied().unwrap_or(0.0) / 1000.0,
    };
    let h2_misses: Vec<u32> = h2.iter().filter(|s| !s.is_hit).take(5).map(|s| s.shot_id).collect();
    let rate_ratio = match (rate1, rate2) {
        (Some(r1), Some(r2)) if r1 > 0.1 => Some(r2 / r1),
        _ => None,
    };
    let base_diff = median(&baseline.h2_minus_h1_pp);

    let acc_dropped = test.diff_pct <= -config.half_drop_pp && test.z_score <= -config.z_threshold;
    let span1 = (range1.end_sec - range1.start_sec).max(0.0);
    let span2 = (range2.end_sec - range2.start_sec).max(0.0);
    // 后半程放慢改用中位相邻开火间隔（ISI）比较，避免局末 2–3s 等待空窗产生伪放慢
    let isi_ratio = match (
        median_inter_shot_interval_ms(&t1),
        median_inter_shot_interval_ms(&t2),
    ) {
        (Some(i1), Some(i2)) if i1 > 10.0 => Some(i2 / i1),
        _ => None,
    };
    let cadence_dropped = !acc_dropped
        && test.diff_pct.abs() < config.half_drop_pp
        && span1 >= config.half_min_active_sec
        && span2 >= config.half_min_active_sec
        && isi_ratio.is_some_and(|r| r >= 1.15);

    let dur_hint = report.session_meta.duration_sec * 0.5;
    if acc_dropped {
        let faster = rate_ratio.is_some_and(|rr| rr >= config.half_rate_rise_ratio);
        let (code, headline, obs, suggest) = if faster {
            let rr = rate_ratio.unwrap_or(1.0);
            (
                DiagnosisCode::SecondHalfPaceMismatch,
                BilingualText::new(
                    "后半程提速后命中率明显下降",
                    "Second-half speedup coincided with lower accuracy",
                ),
                BilingualText::new(
                    format!(
                        "后半程（{:.0}–{:.0}s）命中率 {:.1}%（{}/{}），比前半程 {:.1}% 低 {:.1} 个百分点，同时出手频率上升约 {:.0}%。",
                        range2.start_sec, range2.end_sec, test.p2_pct, h2_hits, h2.len(),
                        test.p1_pct, -test.diff_pct, (rr - 1.0) * 100.0
                    ),
                    format!(
                        "In the second half ({:.0}–{:.0}s), accuracy was {:.1}% ({}/{}) vs. {:.1}% in the first half ({:.1} pp), while fire rate rose ~{:.0}%.",
                        range2.start_sec, range2.end_sec, test.p2_pct, h2_hits, h2.len(),
                        test.p1_pct, test.diff_pct, (rr - 1.0) * 100.0
                    ),
                ),
                ActionSuggestion {
                    drill_action: BilingualText::new(
                        "在后半程有意识保持前半程的出手节奏，不强行抢速。",
                        "Maintain your first-half firing cadence during the second half instead of forcing speed.",
                    ),
                    verification_method: BilingualText::new(
                        "复测 3–5 局，对比后半程命中率、有效射速与最终总分是否同步改善。",
                        "Repeat 3–5 runs and check second-half accuracy, fire rate, and total score together.",
                    ),
                },
            )
        } else {
            (
                DiagnosisCode::SecondHalfAccuracyDrop,
                BilingualText::new(
                    "后半程命中率明显低于前半程",
                    "Second-half accuracy dropped below the first half",
                ),
                BilingualText::new(
                    format!(
                        "后半程（{:.0}–{:.0}s）命中率 {:.1}%（{}/{}），比前半程（{:.0}–{:.0}s）的 {:.1}% 低 {:.1} 个百分点。",
                        range2.start_sec, range2.end_sec, test.p2_pct, h2_hits, h2.len(),
                        range1.start_sec, range1.end_sec, test.p1_pct, -test.diff_pct
                    ),
                    format!(
                        "Second-half accuracy ({:.0}–{:.0}s) was {:.1}% ({}/{}), down {:.1} pp from {:.1}% in the first half ({:.0}–{:.0}s).",
                        range2.start_sec, range2.end_sec, test.p2_pct, h2_hits, h2.len(),
                        -test.diff_pct, test.p1_pct, range1.start_sec, range1.end_sec
                    ),
                ),
                ActionSuggestion {
                    drill_action: BilingualText::new(
                        format!(
                            "可将练习拆成约 {:.0} 秒的短组并穿插短暂休息，观察后半程准度波动。",
                            dur_hint.clamp(20.0, 45.0)
                        ),
                        format!(
                            "Split practice into shorter ~{:.0}s sets with brief breaks to inspect accuracy consistency.",
                            dur_hint.clamp(20.0, 45.0)
                        ),
                    ),
                    verification_method: BilingualText::new(
                        "对比同场景连续 5 局的后半程减前半程命中率差值，确认是否为重复现象。",
                        "Track the second-minus-first-half accuracy gap across 5 comparable runs.",
                    ),
                },
            )
        };
        let mut evidence = vec![MetricTrace {
            metric_key: "half_acc_diff_pp".to_string(),
            label: BilingualText::new("前后半程命中率差", "Second vs. first half accuracy diff"),
            observed_value: test.diff_pct,
            baseline_value: base_diff,
            unit: "pp".to_string(),
            sample_size: h2.len() as u32,
            time_range: Some(range2),
            example_shot_ids: h2_misses,
        }];
        if let (Some(r1), Some(r2)) = (rate1, rate2) {
            evidence.push(MetricTrace {
                metric_key: "half_fire_rate_rps".to_string(),
                label: BilingualText::new("后半程出手频率", "Second-half fire rate"),
                observed_value: r2,
                baseline_value: Some(r1),
                unit: "shots/s".to_string(),
                sample_size: h2.len() as u32,
                time_range: Some(range2),
                example_shot_ids: Vec::new(),
            });
        }
        findings.push(DiagnosisFinding {
            code,
            polarity: FindingPolarity::Issue,
            severity: if test.diff_pct <= -10.0 {
                FindingSeverity::High
            } else {
                FindingSeverity::Medium
            },
            epistemic: EpistemicLevel::StatisticalInference,
            priority_score: (test.diff_pct.abs() * 1.8 + test.z_score.abs() * 4.0) as f32,
            headline,
            observation: obs,
            possible_factors: vec![BilingualText::new(
                "仅凭表现无法确认原因；可能涉及节奏变化、目标刷新分布差异或身体/专注状态波动。",
                "Performance data alone cannot prove the cause; pace shifts, target spawn variance, or physical/focus changes are all possibilities.",
            )],
            suggestion: Some(suggest),
            evidence,
            time_ranges: vec![range1, range2],
        });
    } else if cadence_dropped {
        let rr = rate_ratio.unwrap_or(1.0);
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::SecondHalfCadenceDrop,
            polarity: FindingPolarity::Issue,
            severity: FindingSeverity::Medium,
            epistemic: EpistemicLevel::StatisticalInference,
            priority_score: ((1.0 - rr) * 120.0) as f32,
            headline: BilingualText::new(
                "后半程命中率维持，但出手节奏明显放慢",
                "Accuracy held steady, but firing pace slowed in the second half",
            ),
            observation: BilingualText::new(
                format!(
                    "后半程（{:.0}–{:.0}s）命中率 {:.1}%（与前半程差 {:+.1} 个百分点），但出手频率从 {:.2}/s 降至 {:.2}/s（{:+.0}%）。",
                    range2.start_sec, range2.end_sec, test.p2_pct, test.diff_pct,
                    rate1.unwrap_or(0.0), rate2.unwrap_or(0.0), (rr - 1.0) * 100.0
                ),
                format!(
                    "Second-half accuracy ({:.0}–{:.0}s) held at {:.1}% ({:+.1} pp vs first half), while fire rate dropped from {:.2}/s to {:.2}/s ({:+.0}%).",
                    range2.start_sec, range2.end_sec, test.p2_pct, test.diff_pct,
                    rate1.unwrap_or(0.0), rate2.unwrap_or(0.0), (rr - 1.0) * 100.0
                ),
            ),
            possible_factors: vec![BilingualText::new(
                "出手变慢可能来自更长的确认时间，也可能只是后半程目标出现位置较远（软件不直接测量主观原因）。",
                "Slower cadence may reflect longer confirmation or harder target spawns; cause is not directly measured.",
            )],
            suggestion: Some(ActionSuggestion {
                drill_action: BilingualText::new(
                    "后半程试着按前半程的固定节拍移动并击发，允许少量试探性提速。",
                    "Keep a steady firing rhythm matching your first half and test slight tempo increases.",
                ),
                verification_method: BilingualText::new(
                    "对比接下来 5 局的后半程射速与总分，确认放慢是否限制了得分上限。",
                    "Compare second-half fire rate and final score across your next 5 runs.",
                ),
            }),
            evidence: vec![MetricTrace {
                metric_key: "half_fire_rate_ratio".to_string(),
                label: BilingualText::new("后半程相对前半程射速", "Second vs. first half fire rate"),
                observed_value: rate2.unwrap_or(0.0),
                baseline_value: rate1,
                unit: "shots/s".to_string(),
                sample_size: h2.len() as u32,
                time_range: Some(range2),
                example_shot_ids: Vec::new(),
            }],
            time_ranges: vec![range1, range2],
        });
    }
}

fn check_opening_perf(
    perf: &PerfDecodedRun,
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    let open_end = (perf.timeline.len() as f64 * 0.25).min(config.opening_window_max_sec) as u32;
    let (mut of, mut oh, mut rf, mut rh) = (0u32, 0u32, 0u32, 0u32);
    for b in &perf.timeline {
        if b.shots_fired == 0 {
            continue;
        }
        if b.sec <= open_end {
            of += b.shots_fired;
            oh += b.shots_hit;
        } else {
            rf += b.shots_fired;
            rh += b.shots_hit;
        }
    }
    if of < config.opening_min_shots as u32 || rf < config.opening_min_rest_shots as u32 {
        abstentions.push(AbstentionNotice {
            topic: "opening_state".to_string(),
            reason: BilingualText::new(
                "官方逐秒曲线的开局或后续开火数不足，已弃权。",
                "Insufficient shots in the official .perf opening or remaining window.",
            ),
        });
        return;
    }
    if let Some(t) = two_proportion_test(rh, rf, oh, of) {
        if t.diff_pct <= -config.opening_drop_strong_pp && t.z_score <= -config.z_threshold {
            let range = TimeRangeSec {
                start_sec: 0.0,
                end_sec: open_end as f64,
            };
            findings.push(DiagnosisFinding {
                code: DiagnosisCode::OpeningDip,
                polarity: FindingPolarity::Issue,
                severity: FindingSeverity::Medium,
                epistemic: EpistemicLevel::StatisticalInference,
                priority_score: t.diff_pct.abs() as f32 * 1.2,
                headline: BilingualText::new(
                    "开局阶段命中率明显低于后续",
                    "Opening window accuracy trailed the rest of the run",
                ),
                observation: BilingualText::new(
                    format!(
                        "依据官方逐秒记录，0–{} 秒命中率 {:.1}%（{}/{}），后续为 {:.1}%（{}/{}），差值 {:+.1} 个百分点。",
                        open_end, t.p2_pct, oh, of, t.p1_pct, rh, rf, t.diff_pct
                    ),
                    format!(
                        "From official .perf buckets, 0–{}s accuracy was {:.1}% ({}/{}) vs. {:.1}% ({}/{}) afterward ({:+.1} pp).",
                        open_end, t.p2_pct, oh, of, t.p1_pct, rh, rf, t.diff_pct
                    ),
                ),
                possible_factors: vec![BilingualText::new(
                    "官方逐秒桶不含目标位置信息，可能受开局样本小或刷新分布影响。",
                    "Official per-second buckets lack target positions; small opening sample or spawn layout may contribute.",
                )],
                suggestion: Some(ActionSuggestion {
                    drill_action: BilingualText::new(
                        "正式计分前增加短时非计分练习，观察开局稳定性。",
                        "Add a brief unranked warm-up before scored runs and watch opening consistency.",
                    ),
                    verification_method: BilingualText::new(
                        "比较后续 5 局同区间（0–10 秒）命中率是否向整局均值靠拢。",
                        "Check whether the 0–10s accuracy moves closer to the run average over the next 5 runs.",
                    ),
                }),
                evidence: vec![MetricTrace {
                    metric_key: "perf_opening_minus_rest_pp".to_string(),
                    label: BilingualText::new("逐秒桶开局命中率差", "Official bucket opening accuracy gap"),
                    observed_value: t.diff_pct,
                    baseline_value: None,
                    unit: "pp".to_string(),
                    sample_size: of,
                    time_range: Some(range),
                    example_shot_ids: Vec::new(),
                }],
                time_ranges: vec![range],
            });
        }
    }
}

fn check_halves_perf(
    perf: &PerfDecodedRun,
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    let active: Vec<_> = perf.timeline.iter().filter(|b| b.shots_fired > 0).collect();
    if active.len() < 10 {
        abstentions.push(AbstentionNotice {
            topic: "intra_run_halves".to_string(),
            reason: BilingualText::new(
                "官方逐秒有效开火秒数不足，无法拆分前后半程。",
                "Too few active firing seconds in .perf timeline to split halves.",
            ),
        });
        return;
    }
    let mid = active.len() / 2;
    let (h1, h2) = active.split_at(mid);
    let f1: u32 = h1.iter().map(|b| b.shots_fired).sum();
    let hit1: u32 = h1.iter().map(|b| b.shots_hit).sum();
    let f2: u32 = h2.iter().map(|b| b.shots_fired).sum();
    let hit2: u32 = h2.iter().map(|b| b.shots_hit).sum();
    if f1 < config.half_min_shots as u32 || f2 < config.half_min_shots as u32 {
        abstentions.push(AbstentionNotice {
            topic: "intra_run_halves".to_string(),
            reason: BilingualText::new(
                "前后半程开火样本不足，已主动弃权。",
                "Too few shots in one half of the .perf timeline; abstaining.",
            ),
        });
        return;
    }
    if let Some(t) = two_proportion_test(hit1, f1, hit2, f2) {
        if t.diff_pct <= -config.half_drop_pp && t.z_score <= -config.z_threshold {
            let range = TimeRangeSec {
                start_sec: h2.first().map(|b| b.sec as f64).unwrap_or(0.0),
                end_sec: h2.last().map(|b| (b.sec + 1) as f64).unwrap_or(0.0),
            };
            findings.push(DiagnosisFinding {
                code: DiagnosisCode::SecondHalfAccuracyDrop,
                polarity: FindingPolarity::Issue,
                severity: FindingSeverity::Medium,
                epistemic: EpistemicLevel::StatisticalInference,
                priority_score: (t.diff_pct.abs() * 1.5) as f32,
                headline: BilingualText::new(
                    "后半程官方命中率低于前半程",
                    "Second-half official accuracy dropped below first half",
                ),
                observation: BilingualText::new(
                    format!(
                        "依据官方逐秒记录，后半程（{:.0}–{:.0}s）命中率 {:.1}%（{}/{}），比前半程 {:.1}% 低 {:.1} 个百分点。",
                        range.start_sec, range.end_sec, t.p2_pct, hit2, f2, t.p1_pct, -t.diff_pct
                    ),
                    format!(
                        "From official .perf buckets, second-half ({:.0}–{:.0}s) accuracy was {:.1}% ({}/{}) vs. {:.1}% ({:+.1} pp).",
                        range.start_sec, range.end_sec, t.p2_pct, hit2, f2, t.p1_pct, t.diff_pct
                    ),
                ),
                possible_factors: vec![BilingualText::new(
                    "仅凭逐秒命中统计无法判断具体成因；可能与目标阶段变化、出手节奏或个人状态波动有关。",
                    "Per-second accuracy alone cannot establish cause; stage difficulty, pace, or state changes may contribute.",
                )],
                suggestion: Some(ActionSuggestion {
                    drill_action: BilingualText::new(
                        "拆分成较短组别并留出间隔，观察后半程下降是否持续。",
                        "Practice in shorter sets with brief rests to check whether the drop repeats.",
                    ),
                    verification_method: BilingualText::new(
                        "追踪未来 5 局同场景前后半程命中率差值。",
                        "Track the half-to-half accuracy delta over your next 5 comparable runs.",
                    ),
                }),
                evidence: vec![MetricTrace {
                    metric_key: "perf_half_acc_diff_pp".to_string(),
                    label: BilingualText::new("逐秒桶前后半程命中率差", "Official bucket half accuracy gap"),
                    observed_value: t.diff_pct,
                    baseline_value: None,
                    unit: "pp".to_string(),
                    sample_size: f2,
                    time_range: Some(range),
                    example_shot_ids: Vec::new(),
                }],
                time_ranges: vec![range],
            });
        }
    }
}

fn check_opening_segments_fallback(
    report: &AiCoachSessionReport,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    if !report.intra_run_fatigue_segments.is_empty() {
        abstentions.push(AbstentionNotice {
            topic: "opening_state".to_string(),
            reason: BilingualText::new(
                "本局无逐发事件或官方逐秒曲线，分段数据不含开火数，无法可靠判断开局状态。",
                "No shot events or .perf timeline available; fatigue segments lack shot counts for opening analysis.",
            ),
        });
    }
}

fn check_halves_segments_fallback(
    report: &AiCoachSessionReport,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    let segs: Vec<_> = report
        .intra_run_fatigue_segments
        .iter()
        .filter(|s| s.window_sec[1] > s.window_sec[0] && s.acc_pct.is_finite() && s.acc_pct > 0.0)
        .collect();
    if segs.len() < 3 {
        abstentions.push(AbstentionNotice {
            topic: "intra_run_halves".to_string(),
            reason: BilingualText::new(
                "有效分段不足 3 段且无逐秒曲线，已主动弃权。",
                "Fewer than 3 valid segments and no .perf timeline; abstaining from half comparison.",
            ),
        });
        return;
    }
    let first = segs[0];
    let last = segs[segs.len() - 1];
    let diff = (last.acc_pct - first.acc_pct) as f64;
    if diff <= -8.0 {
        let range = TimeRangeSec {
            start_sec: last.window_sec[0],
            end_sec: last.window_sec[1],
        };
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::SecondHalfAccuracyDrop,
            polarity: FindingPolarity::Issue,
            severity: FindingSeverity::Medium,
            epistemic: EpistemicLevel::StatisticalInference,
            priority_score: (diff.abs() * 1.1) as f32,
            headline: BilingualText::new(
                "末段命中率明显低于首段（分段粗估）",
                "Final segment accuracy trailed the first segment (coarse)",
            ),
            observation: BilingualText::new(
                format!(
                    "首段（{:.0}–{:.0}s）为 {:.1}%，末段（{:.0}–{:.0}s）为 {:.1}%（{:+.1} 个百分点）。注意：分段未保存开火数，仅作趋势参考。",
                    first.window_sec[0], first.window_sec[1], first.acc_pct,
                    last.window_sec[0], last.window_sec[1], last.acc_pct, diff
                ),
                format!(
                    "First segment ({:.0}–{:.0}s) was {:.1}%, final segment ({:.0}–{:.0}s) was {:.1}% ({:+.1} pp). Note: segments lack shot counts.",
                    first.window_sec[0], first.window_sec[1], first.acc_pct,
                    last.window_sec[0], last.window_sec[1], last.acc_pct, diff
                ),
            ),
            possible_factors: vec![BilingualText::new(
                "缺乏各段开火数，可能受目标速度/距离阶段差异影响；建议搭配完整 .perf 曲线复核。",
                "Without per-segment shot counts, target speed/stage differences may apply; verify with .perf curve.",
            )],
            suggestion: Some(ActionSuggestion {
                drill_action: BilingualText::new(
                    "缩短单次跟枪时长并分段记录，观察末段波动是否减小。",
                    "Shorten continuous tracking sets and monitor whether the final segment stabilizes.",
                ),
                verification_method: BilingualText::new(
                    "配合官方逐秒曲线对比接下来 5 局的首末段在靶/命中率。",
                    "Verify first vs. last segment accuracy across 5 runs with official .perf curves.",
                ),
            }),
            evidence: vec![MetricTrace {
                metric_key: "segment_last_minus_first_pp".to_string(),
                label: BilingualText::new("末段与首段命中率差", "Final vs. first segment accuracy"),
                observed_value: diff,
                baseline_value: None,
                unit: "pp".to_string(),
                sample_size: segs.len() as u32,
                time_range: Some(range),
                example_shot_ids: Vec::new(),
            }],
            time_ranges: vec![range],
        });
    }
}

fn check_peak_stretch_discrete(
    report: &AiCoachSessionReport,
    shots: &[&ShotEventRecord],
    baseline: &HistoryBaseline,
    findings: &mut Vec<DiagnosisFinding>,
) {
    let dur = report.session_meta.duration_sec;
    let Some((t0_ms, acc, hits, count, hps, win_sec, grid_count)) =
        best_grid_hit_window(shots, dur)
    else {
        return;
    };
    let total_hits = shots.iter().filter(|s| s.is_hit).count() as u32;
    let avg_hit_rate = total_hits as f64 / dur.max(1.0);
    let avg_acc = 100.0 * total_hits as f64 / shots.len().max(1) as f64;
    let ratio = if avg_hit_rate > 1e-4 { hps / avg_hit_rate } else { 0.0 };

    // 路径 A（历史真实高光）：超越个人同配置历史各局最优窗分布 P90 且不牺牲命中率
    let beats_history_peak = if baseline.baseline_ready && baseline.peak_window_hps.len() >= 5 {
        if let (Some(p90), Some(med_pk)) = (
            quantile(&baseline.peak_window_hps, 0.90),
            median(&baseline.peak_window_hps),
        ) {
            hps > p90 && hps >= med_pk * 1.12 && acc >= avg_acc
        } else {
            false
        }
    } else {
        false
    };

    // 路径 B（局内统计显著爆发）：对有限网格窗数 M 做单侧 Bonferroni 校正，消除 92% 选择偏差
    let z_crit = bonferroni_z_one_sided(grid_count, 0.05);
    let z_win = poisson_window_rate_z(hits as u32, win_sec, total_hits, dur);
    let rare_intra_burst = z_win.is_some_and(|z| z >= z_crit) && ratio >= 1.30 && acc >= avg_acc;

    if beats_history_peak || rare_intra_burst {
        let range = TimeRangeSec {
            start_sec: (t0_ms / 1000.0).max(0.0),
            end_sec: ((t0_ms + win_sec * 1000.0) / 1000.0).min(dur.max(win_sec)),
        };
        let ids: Vec<u32> = shots
            .iter()
            .filter(|s| s.t_ms >= t0_ms && s.t_ms <= t0_ms + win_sec * 1000.0 && s.is_hit)
            .take(5)
            .map(|s| s.shot_id)
            .collect();
        let (headline, obs) = if beats_history_peak {
            let base_pk = median(&baseline.peak_window_hps).unwrap_or(avg_hit_rate);
            (
                BilingualText::new(
                    format!(
                        "超越个人常见高光：{:.0}–{:.0} 秒打出罕见高节奏",
                        range.start_sec, range.end_sec
                    ),
                    format!(
                        "Above-baseline peak: {:.0}–{:.0}s beat your usual best window",
                        range.start_sec, range.end_sec
                    ),
                ),
                BilingualText::new(
                    format!(
                        "该 {:.0} 秒区间命中 {}/{} 发（{:.1}%，{:.2} 命中/秒），高于历史各局常见最佳窗口中位 {:.2} 命中/秒（且超过历史前 10%）。",
                        win_sec, hits, count, acc, hps, base_pk
                    ),
                    format!(
                        "Hit {}/{} ({:.1}%, {:.2} hits/s) in {:.0}s, beating your median best window ({:.2} hits/s) and historical P90.",
                        hits, count, acc, hps, win_sec, base_pk
                    ),
                ),
            )
        } else {
            (
                BilingualText::new(
                    format!(
                        "明显爆发区间：{:.0}–{:.0} 秒显著高于本局均速",
                        range.start_sec, range.end_sec
                    ),
                    format!(
                        "Rare burst: {:.0}–{:.0}s stood out well above run pace",
                        range.start_sec, range.end_sec
                    ),
                ),
                BilingualText::new(
                    format!(
                        "该 {:.0} 秒区间命中 {}/{} 发（{:.1}%，{:.2} 命中/秒），比整局均值 {:.2} 命中/秒高约 {:.0}%（已做多窗校正，非随机波动）。",
                        win_sec, hits, count, acc, hps, avg_hit_rate, (ratio - 1.0) * 100.0
                    ),
                    format!(
                        "Hit {}/{} ({:.1}%, {:.2} hits/s) in {:.0}s, ~{:.0}% above overall {:.2} hits/s (multiplicity-adjusted).",
                        hits, count, acc, hps, win_sec, (ratio - 1.0) * 100.0, avg_hit_rate
                    ),
                ),
            )
        };
        let baseline_val = if beats_history_peak {
            median(&baseline.peak_window_hps)
        } else {
            Some(avg_hit_rate)
        };
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::PeakPerformanceStretch,
            polarity: FindingPolarity::Strength,
            severity: FindingSeverity::Low,
            epistemic: if beats_history_peak {
                EpistemicLevel::DirectObservation
            } else {
                EpistemicLevel::StatisticalInference
            },
            priority_score: ((ratio - 1.0) * 80.0 + if beats_history_peak { 25.0 } else { 10.0 })
                .max(20.0) as f32,
            headline,
            observation: obs,
            possible_factors: Vec::new(),
            suggestion: Some(ActionSuggestion {
                drill_action: BilingualText::new(
                    "回顾该区间的击发节奏与准星移动感，尝试把它作为后续练习的参考节拍。",
                    "Review this stretch's rhythm and movement feel in replay as a pacing reference.",
                ),
                verification_method: BilingualText::new(
                    "在后续对局中观察接近该节奏的秒数是否增加。",
                    "Watch whether more seconds in future runs match this hit pace.",
                ),
            }),
            evidence: vec![MetricTrace {
                metric_key: if beats_history_peak {
                    "peak_window_vs_history_hps".to_string()
                } else {
                    "peak_window_hits_per_sec".to_string()
                },
                label: BilingualText::new("高光区间命中速率", "Peak window hit rate"),
                observed_value: hps,
                baseline_value: baseline_val,
                unit: "hits/s".to_string(),
                sample_size: count as u32,
                time_range: Some(range),
                example_shot_ids: ids,
            }],
            time_ranges: vec![range],
        });
    }
}

fn check_historical_strength(
    report: &AiCoachSessionReport,
    _mechanism: MechanismProfile,
    baseline: &HistoryBaseline,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    if !baseline.baseline_ready {
        abstentions.push(AbstentionNotice {
            topic: "history_baseline".to_string(),
            reason: BilingualText::new(
                format!(
                    "同配置可比历史局仅 {} 局（需 ≥5 局），暂不输出个人历史定位结论。",
                    baseline.comparable_count
                ),
                format!(
                    "Only {} comparable prior runs available (need ≥5); skipping personal-baseline comparison.",
                    baseline.comparable_count
                ),
            ),
        });
        return;
    }

    let Some(med) = median(&baseline.scores) else {
        return;
    };
    let Some(q75) = quantile(&baseline.scores, 0.75) else {
        return;
    };
    let score = baseline.current.score;
    let delta_pct = if med > 1e-6 {
        (score - med) / med * 100.0
    } else {
        0.0
    };
    if score >= q75 && delta_pct >= 3.0 {
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::HistoricalStrength,
            polarity: FindingPolarity::Strength,
            severity: FindingSeverity::Low,
            epistemic: EpistemicLevel::DirectObservation,
            priority_score: (35.0 + delta_pct * 2.0) as f32,
            headline: BilingualText::new(
                format!("高于个人近期常见水平（{:+.1}%）", delta_pct),
                format!("Above your usual comparable score ({:+.1}%)", delta_pct),
            ),
            observation: BilingualText::new(
                format!(
                    "本局得分 {:.1}，超过同配置 {} 局历史中位数 {:.1} 及 P75（{:.1}）。",
                    score, baseline.comparable_count, med, q75
                ),
                format!(
                    "Score {:.1} topped your median ({:.1}) and P75 ({:.1}) across {} comparable runs.",
                    score, med, q75, baseline.comparable_count
                ),
            ),
            possible_factors: Vec::new(),
            suggestion: Some(ActionSuggestion {
                drill_action: BilingualText::new(
                    "本局的整体节奏与稳定度值得保留，可直接记录本局回放中的关键操作。",
                    "Keep notes on what felt repeatable in this run's pace and control.",
                ),
                verification_method: BilingualText::new(
                    "观察后续 5 局内能稳定复现该得分的局数占比。",
                    "Track how often you repeat this score band over the next 5 runs.",
                ),
            }),
            evidence: vec![MetricTrace {
                metric_key: "official_score_vs_baseline".to_string(),
                label: BilingualText::new("总分对比历史中位", "Score vs. historical median"),
                observed_value: score,
                baseline_value: Some(med),
                unit: "pts".to_string(),
                sample_size: baseline.comparable_count as u32,
                time_range: Some(TimeRangeSec {
                    start_sec: 0.0,
                    end_sec: report.session_meta.duration_sec.max(0.0),
                }),
                example_shot_ids: Vec::new(),
            }],
            time_ranges: Vec::new(),
        });
    }
}

fn build_score_attribution(
    report: &AiCoachSessionReport,
    shots: &[&ShotEventRecord],
    baseline: &HistoryBaseline,
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
) -> Option<ScoreAttribution> {
    if !baseline.baseline_ready {
        return None;
    }
    let base_score = median(&baseline.scores)?;
    let base_acc = median(&baseline.accuracies)?;
    let spread = mad(&baseline.scores).unwrap_or(0.0);
    let score_delta = baseline.current.score - base_score;
    let noise_band = (base_score.abs() * 0.05).max(1.5 * 1.4826 * spread);

    let mut contributors = Vec::new();
    let acc_delta_pp = baseline.current.accuracy_pct - base_acc;
    let base_rate = median(&baseline.fire_rates);
    let rate_delta_pct = match (baseline.current.active_fire_rate, base_rate) {
        (Some(c), Some(b)) if b > 1e-6 => Some((c - b) / b * 100.0),
        _ => None,
    };

    if is_discrete_click_mechanism(super::gate::resolve_mechanism_profile(report, None))
        && !shots.is_empty()
    {
        // 点击局一阶量化分解：ΔHits ≈ ΔRate * Dur * Acc_base + Rate_base * Dur * ΔAcc
        let dur = report.session_meta.duration_sec.max(1.0);
        let br = base_rate.unwrap_or(shots.len() as f64 / dur);
        let cr = baseline.current.active_fire_rate.unwrap_or(shots.len() as f64 / dur);
        let acc_impact = br * dur * (acc_delta_pp / 100.0);
        let pace_impact = (cr - br) * dur * (base_acc / 100.0);
        contributors.push(ScoreContributorItem {
            factor_key: "accuracy_contribution_hits".to_string(),
            label: BilingualText::new("命中率变化对应命中数", "Accuracy shift (est. hits)"),
            estimated_impact: acc_impact,
            unit: "hits".to_string(),
        });
        contributors.push(ScoreContributorItem {
            factor_key: "pace_contribution_hits".to_string(),
            label: BilingualText::new("出手节奏变化对应命中数", "Fire-rate shift (est. hits)"),
            estimated_impact: pace_impact,
            unit: "hits".to_string(),
        });
    } else if let (Some(c_tot), Some(b_tot)) = (baseline.current.tracking_tot_pct, median(&baseline.tracking_tots)) {
        contributors.push(ScoreContributorItem {
            factor_key: "tracking_tot_delta_pp".to_string(),
            label: BilingualText::new("在靶率相对历史变化", "On-target % vs. baseline"),
            estimated_impact: c_tot - b_tot,
            unit: "pp".to_string(),
        });
    }

    let weakest_range = if shots.len() >= config.half_min_shots * 2 {
        let mid = shots.len() / 2;
        let (h1, h2) = shots.split_at(mid);
        let a1 = h1.iter().filter(|s| s.is_hit).count() as f64 / h1.len() as f64;
        let a2 = h2.iter().filter(|s| s.is_hit).count() as f64 / h2.len() as f64;
        let seg = if a2 < a1 { h2 } else { h1 };
        Some(TimeRangeSec {
            start_sec: seg.first().map(|s| s.t_ms / 1000.0).unwrap_or(0.0),
            end_sec: seg.last().map(|s| s.t_ms / 1000.0).unwrap_or(0.0),
        })
    } else {
        None
    };

    if score_delta.abs() >= noise_band && !contributors.is_empty() {
        let top_zh = if let Some(rd) = rate_delta_pct {
            format!(
                "得分较历史中位 {:+.1}（{:+.1}%）；命中率变化 {:+.1} 个百分点，出手节奏变化 {:+.1}%。",
                score_delta,
                if base_score > 1e-6 { score_delta / base_score * 100.0 } else { 0.0 },
                acc_delta_pp,
                rd
            )
        } else {
            format!(
                "得分较历史中位 {:+.1}（{:+.1}%）；主要观测变化已列出。",
                score_delta,
                if base_score > 1e-6 { score_delta / base_score * 100.0 } else { 0.0 }
            )
        };
        let top_en = if let Some(rd) = rate_delta_pct {
            format!(
                "Score was {:+.1} ({:+.1}%) vs. median; accuracy shifted {:+.1} pp and fire rate {:+.1}%.",
                score_delta,
                if base_score > 1e-6 { score_delta / base_score * 100.0 } else { 0.0 },
                acc_delta_pp,
                rd
            )
        } else {
            format!(
                "Score was {:+.1} ({:+.1}%) vs. median; key metric shifts are summarized below.",
                score_delta,
                if base_score > 1e-6 { score_delta / base_score * 100.0 } else { 0.0 }
            )
        };
        let evidence: Vec<MetricTrace> = contributors
            .iter()
            .map(|c| MetricTrace {
                metric_key: c.factor_key.clone(),
                label: c.label.clone(),
                observed_value: c.estimated_impact,
                baseline_value: Some(0.0),
                unit: c.unit.clone(),
                sample_size: baseline.comparable_count as u32,
                time_range: weakest_range,
                example_shot_ids: Vec::new(),
            })
            .collect();
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::ScoreChangeContributors,
            polarity: FindingPolarity::Context,
            severity: FindingSeverity::Low,
            epistemic: EpistemicLevel::StatisticalInference,
            priority_score: (25.0 + (score_delta.abs() / base_score.max(1.0) * 100.0) * 1.2) as f32,
            headline: BilingualText::new(
                "本局分数变化的主要量化拆解",
                "Key contributors to this score shift",
            ),
            observation: BilingualText::new(top_zh, top_en),
            possible_factors: vec![BilingualText::new(
                "以上为一阶统计拆解，反映指标同步变化，不等同于单因素因果。",
                "This is a first-order arithmetic breakdown of correlated shifts, not causal proof.",
            )],
            suggestion: None,
            evidence,
            time_ranges: weakest_range.into_iter().collect(),
        });
    }

    Some(ScoreAttribution {
        score_delta,
        baseline_score: base_score,
        contributors,
        weakest_range,
    })
}

fn check_sector_offset_perf(
    perf: &PerfDecodedRun,
    prior_perf_runs: &[&PerfDecodedRun],
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    if !has_verified_perf_timeline(Some(perf)) {
        return;
    }
    let valid_priors: Vec<&&PerfDecodedRun> = prior_perf_runs
        .iter()
        .filter(|p| {
            has_verified_perf_timeline(Some(p))
                && p.timeline.len() == perf.timeline.len()
                && p.summary.scenario_hash == perf.summary.scenario_hash
        })
        .collect();
    if valid_priors.len() < config.min_prior_perf_runs {
        abstentions.push(AbstentionNotice {
            topic: "sector_offset".to_string(),
            reason: BilingualText::new(
                format!(
                    "同规则历史 .perf 曲线仅 {} 局（需 ≥{} 局），暂不判定赛段破纪录抵消。",
                    valid_priors.len(),
                    config.min_prior_perf_runs
                ),
                format!(
                    "Only {} matched prior .perf runs (need ≥{}); skipping sector-offset check.",
                    valid_priors.len(),
                    config.min_prior_perf_runs
                ),
            ),
        });
        return;
    }
    let n = perf.timeline.len();
    if n < 9 {
        return;
    }
    let bounds = [(0, n / 3), (n / 3, 2 * n / 3), (2 * n / 3, n)];
    let sector_sum = |r: &PerfDecodedRun, (a, b): (usize, usize)| -> f64 {
        r.timeline[a..b].iter().map(|t| t.score_delta as f64).sum()
    };

    let cur_total: f64 = sector_sum(perf, (0, n));
    let Some(best_prior) = valid_priors
        .iter()
        .max_by(|a, b| sector_sum(a, (0, n)).total_cmp(&sector_sum(b, (0, n))))
    else {
        return;
    };
    let best_prior_total = sector_sum(best_prior, (0, n));
    let mut pb_sector: Option<(usize, f64)> = None;
    for (i, &bd) in bounds.iter().enumerate() {
        let cur = sector_sum(perf, bd);
        let prior_max = valid_priors
            .iter()
            .map(|r| sector_sum(r, bd))
            .fold(f64::NEG_INFINITY, f64::max);
        let lead = cur - prior_max;
        if lead > 0.5 && pb_sector.is_none_or(|p| lead > p.1) {
            pb_sector = Some((i, lead));
        }
    }

    if let Some((win_idx, lead)) = pb_sector {
        let win_range = TimeRangeSec {
            start_sec: bounds[win_idx].0 as f64,
            end_sec: bounds[win_idx].1 as f64,
        };
        if cur_total < best_prior_total {
            let mut worst_idx = win_idx;
            let mut worst_diff = 0.0;
            let mut diffs = [0.0f64; 3];
            for (i, &bd) in bounds.iter().enumerate() {
                let d = sector_sum(perf, bd) - sector_sum(best_prior, bd);
                diffs[i] = d;
                if d < worst_diff {
                    worst_diff = d;
                    worst_idx = i;
                }
            }
            let loss_range = TimeRangeSec {
                start_sec: bounds[worst_idx].0 as f64,
                end_sec: bounds[worst_idx].1 as f64,
            };
            findings.push(DiagnosisFinding {
                code: DiagnosisCode::SectorOffsetScoreLoss,
                polarity: FindingPolarity::Issue,
                severity: FindingSeverity::High,
                epistemic: EpistemicLevel::DirectObservation,
                priority_score: (70.0 + worst_diff.abs().min(40.0)) as f32,
                headline: BilingualText::new(
                    format!(
                        "S{} 赛段破纪录，但 S{} 丢分抵消了优势",
                        win_idx + 1,
                        worst_idx + 1
                    ),
                    format!(
                        "S{} hit a sector best, but S{} losses offset the gain",
                        win_idx + 1,
                        worst_idx + 1
                    ),
                ),
                observation: BilingualText::new(
                    format!(
                        "S{}（{:.0}–{:.0}s）较同期最佳多 +{:.1} 分，但相对原纪录局（{:.1}）在 S{}（{:.0}–{:.0}s）少 {:.1} 分（总分 {:+.1}）。",
                        win_idx + 1, win_range.start_sec, win_range.end_sec, lead,
                        best_prior_total, worst_idx + 1, loss_range.start_sec, loss_range.end_sec,
                        -worst_diff, cur_total - best_prior_total
                    ),
                    format!(
                        "S{} ({:.0}–{:.0}s) beat prior best by +{:.1} pts, while S{} ({:.0}–{:.0}s) trailed the PB run ({:.1}) by {:.1} pts (total {:+.1}).",
                        win_idx + 1, win_range.start_sec, win_range.end_sec, lead,
                        worst_idx + 1, loss_range.start_sec, loss_range.end_sec,
                        best_prior_total, -worst_diff, cur_total - best_prior_total
                    ),
                ),
                possible_factors: Vec::new(),
                suggestion: Some(ActionSuggestion {
                    drill_action: BilingualText::new(
                        format!("重点巩固 S{}（{:.0}–{:.0}s）区间的一致性。", worst_idx + 1, loss_range.start_sec, loss_range.end_sec),
                        format!("Focus consistency practice on the S{} window ({:.0}–{:.0}s).", worst_idx + 1, loss_range.start_sec, loss_range.end_sec),
                    ),
                    verification_method: BilingualText::new(
                        "在后续同规则对局中观察 S1/S2/S3 三个区间是否同时接近原纪录节奏。",
                        "Check whether S1, S2, and S3 all stay near your prior PB pace in future runs.",
                    ),
                }),
                evidence: vec![MetricTrace {
                    metric_key: "sector_diff_vs_pb_pts".to_string(),
                    label: BilingualText::new("最弱赛段相对原纪录分差", "Worst sector vs. PB run"),
                    observed_value: diffs[worst_idx],
                    baseline_value: Some(0.0),
                    unit: "pts".to_string(),
                    sample_size: valid_priors.len() as u32,
                    time_range: Some(loss_range),
                    example_shot_ids: Vec::new(),
                }],
                time_ranges: vec![win_range, loss_range],
            });
        } else {
            findings.push(DiagnosisFinding {
                code: DiagnosisCode::SectorRecordHighlight,
                polarity: FindingPolarity::Strength,
                severity: FindingSeverity::Low,
                epistemic: EpistemicLevel::DirectObservation,
                priority_score: (55.0 + lead.min(30.0)) as f32,
                headline: BilingualText::new(
                    format!("S{} 赛段打出同期新纪录（+{:.1} 分）", win_idx + 1, lead),
                    format!("S{} set a new sector best (+{:.1} pts)", win_idx + 1, lead),
                ),
                observation: BilingualText::new(
                    format!(
                        "在 {:.0}–{:.0} 秒区间比此前 {} 局同起点最高分高 {:.1} 分。",
                        win_range.start_sec, win_range.end_sec, valid_priors.len(), lead
                    ),
                    format!(
                        "Beat the prior highest score across {} matched runs in {:.0}–{:.0}s by {:.1} pts.",
                        valid_priors.len(), win_range.start_sec, win_range.end_sec, lead
                    ),
                ),
                possible_factors: Vec::new(),
                suggestion: None,
                evidence: vec![MetricTrace {
                    metric_key: "sector_pb_lead_pts".to_string(),
                    label: BilingualText::new("赛段破纪录领先幅度", "Sector record margin"),
                    observed_value: lead,
                    baseline_value: Some(0.0),
                    unit: "pts".to_string(),
                    sample_size: valid_priors.len() as u32,
                    time_range: Some(win_range),
                    example_shot_ids: Vec::new(),
                }],
                time_ranges: vec![win_range],
            });
        }
    }
}
