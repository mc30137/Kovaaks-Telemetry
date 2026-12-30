//! 时间轴与跨局表现诊断：开局状态(S05)、后半程变化(S01)、局部高表现区间、
//! 分数变化量化拆解与可选 `.perf` 赛段抵消(S04)。

use crate::collector::perf_watcher::PerfDecodedRun;
use crate::gui::data::is_beam_tick_session;
use crate::types::{AiCoachSessionReport, ShotEventRecord};

use super::baseline::{best_grid_hit_window, earlier_epoch, time_half_index, whole_run_accuracy_rate, HistoryBaseline};
use super::gate::{has_verified_perf_timeline, is_discrete_click_mechanism, ordered_shots, valid_segment, verified_perf};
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
    let perf_run = verified_perf(report, input.perf_run, mechanism);
    let is_beam = is_beam_tick_session(report);
    let discrete = is_discrete_click_mechanism(mechanism) && !is_beam && !report.shot_events.is_empty();
    let shots = if discrete { ordered_shots(report) } else { Vec::new() };
    let blind_opening = report.session_meta.integrity_check.opening_baseline_compensated_fired > 2;
    let invalid_times = discrete && !super::baseline::valid_shot_times(&shots, report.session_meta.duration_sec);
    if blind_opening {
        abstentions.push(AbstentionNotice {
            topic: "opening_state".into(),
            reason: BilingualText::new(
                "开局存在挂载盲窗补偿，前几秒射击分布不可靠，已弃权。",
                "Opening blind-window compensation was applied. Opening diagnosis skipped.",
            ),
        });
    } else if invalid_times {
        abstentions.push(AbstentionNotice {
            topic: "opening_state".into(),
            reason: BilingualText::new(
                "逐发时间戳无效，无法可靠划分开局窗口。",
                "Invalid shot timestamps prevent a reliable opening comparison.",
            ),
        });
    }

    if discrete {
        if !blind_opening && !invalid_times {
            check_opening_discrete(report, &shots, baseline, config, findings, abstentions);
        }
        check_halves_discrete(report, &shots, baseline, config, findings, abstentions);
        check_peak_stretch_discrete(report, &shots, baseline, findings);
    } else if let Some(perf) = perf_run {
        if !blind_opening {
            check_opening_perf(perf, config, findings, abstentions);
        }
        check_halves_perf(perf, report.session_meta.duration_sec, config, findings, abstentions);
    } else {
        if !blind_opening {
            check_opening_segments_fallback(report, abstentions);
        }
        check_halves_segments_fallback(report, findings, abstentions);
    }

    check_historical_strength(report, baseline, findings, abstentions);
    let attribution = build_score_attribution(report, &shots, baseline, findings);
    if let Some(perf) = perf_run {
        check_sector_offset_perf(perf, input, config, findings, abstentions);
    }
    attribution
}

// 对两个相邻时间窗分别去均值，避免把真正的阶跃变化本身算成序列相关。
// 开局和半程都做检查，使用三倍白噪声标准差作为强正相关筛选线，避免
// 单局随机成串就削弱真实阶跃。这是保守筛查而非精确检验。对平稳一阶马尔可夫链，
// 自相关按 rho^k 衰减，长窗方差倍率为 1 + 2 sum(rho^k)；短窗沿用此保守上界。
fn streak_se_factor(a: &[&ShotEventRecord], b: &[&ShotEventRecord]) -> f64 {
    let mut lag = 0.0;
    let mut ss = 0.0;
    for window in [a, b] {
        let n = window.len() as f64;
        let mean = window.iter().filter(|s| s.is_hit).count() as f64 / n;
        ss += n * mean * (1.0 - mean);
        let residual = |s: &ShotEventRecord| f64::from(s.is_hit) - mean;
        for pair in window.windows(2) {
            lag += residual(pair[0]) * residual(pair[1]);
        }
    }
    if ss <= 0.0 || lag <= 3.0 * ss / ((a.len() + b.len()) as f64).sqrt() {
        return 1.0;
    }
    let rho = lag / ss;
    ((1.0 + rho) / (1.0 - rho)).sqrt()
}

fn check_opening_discrete(
    report: &AiCoachSessionReport,
    shots: &[&ShotEventRecord],
    baseline: &HistoryBaseline,
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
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

    let z = test.z_score / streak_se_factor(&open, &rest);
    let strong_single = test.diff_pct <= -config.opening_drop_strong_pp && z <= -config.z_threshold;
    // 历史复发路径必须显著高于随机噪声：本局满足 Z 检验且 ≥60% 历史局出现明显开局负偏（而非仅 < 0）
    let recurring_match = test.diff_pct <= -config.opening_drop_history_pp
        && z <= -1.65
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
        .map(|t| format!(", first 6-shot window near overall accuracy around {:.1}s", t))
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
                baseline_value: baseline.metric_median(&baseline.open_minus_rest_pp),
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

/// Split a coarse angle band only where the *angle distributions* clearly differ.
/// The standard two-sample 5% KS scale (1.36) guides bin resolution, not the hit-rate
/// significance test. Keep tied angles together; results never select a cut.
fn angle_mix_split(sorted: &[(f32, usize, bool)], n1: u32, n2: u32) -> (Option<usize>, f64) {
    let (a, b) = (f64::from(n1), f64::from(n2));
    let (mut seen, mut best_gap, mut best_cut) = ([0_u32; 2], 0.0, 0);
    let (min, max) = (sorted[0].0, sorted[sorted.len() - 1].0);
    let mut end = 0;
    let mut exact_shared = true;
    for level in sorted.chunk_by(|x, y| x.0 == y.0) {
        end += level.len();
        let before = seen;
        for &(_, half, _) in level {
            seen[half] += 1;
        }
        exact_shared &= seen[0] > before[0] && seen[1] > before[1];
        // Even sparse bands can contain two isolated angle clusters. When the
        // gap spans at least either cluster's width and both halves sampled both,
        // compare them separately instead of pooling away a systematic mix shift.
        if let Some(&(next, _, _)) = sorted.get(end) {
            let cur = level[0].0;
            if next - cur >= (cur - min).max(max - next)
                && seen[0] > 0 && seen[0] < n1 && seen[1] > 0 && seen[1] < n2
            {
                return (Some(end), 0.0);
            }
        }
        let gap = (f64::from(seen[0]) / a - f64::from(seen[1]) / b).abs();
        if gap > best_gap {
            best_gap = gap;
            best_cut = end;
        }
    }
    // If all levels occur in both halves, direct same-angle comparison is possible
    // even when the sample is too small to reject a distribution-shift null.
    let refine = (exact_shared && best_gap > 0.0)
        || best_gap > 1.36 * (1.0 / a + 1.0 / b).sqrt();
    (refine.then_some(best_cut), best_gap)
}

struct AdjustedHalfGap {
    diff_pp: f64,
    z: f64,
    overlap: usize,
    residual_angle_mix_pp: f64,
}

/// Start with 5° bands for continuous angles. Within a band, clearly different
/// mixes get finer angle strata; only shared strata contribute harmonic weights.
fn adjusted_half_gap(
    first: &[&ShotEventRecord],
    second: &[&ShotEventRecord],
    min: usize,
) -> Option<AdjustedHalfGap> {
    use std::collections::BTreeMap;
    let mut bins = BTreeMap::<u16, Vec<(f32, usize, bool)>>::new();
    let mut bounds = [(f32::INFINITY, f32::NEG_INFINITY); 2];
    for (half, shots) in [first, second].into_iter().enumerate() {
        for &shot in shots {
            let a = shot.flick_angle_deg;
            if a.is_finite() && a > 0.0 && a <= 180.0 {
                bounds[half].0 = bounds[half].0.min(a);
                bounds[half].1 = bounds[half].1.max(a);
                // [175, 180] 最末层包含 180°。
                let key = ((a / 5.0).floor() as u16).min(35);
                bins.entry(key).or_default().push((a, half, shot.is_hit));
            }
        }
    }
    // 只判断整体角度支撑，不在各层按样本极值二次裁切连续数据。
    if bounds[0].0.max(bounds[1].0) > bounds[0].1.min(bounds[1].1) {
        return None;
    }
    let (mut weight, mut delta, mut variance, mut overlap) = (0.0, 0.0, 0.0, 0usize);
    let mut max_weighted_gap = 0.0_f64;
    for mut band in bins.into_values() {
        band.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut pending = vec![band.as_slice()];
        while let Some(stratum) = pending.pop() {
            let mut counts = [(0_u32, 0_u32); 2];
            for &(_, half, hit) in stratum {
                counts[half].0 += 1;
                counts[half].1 += u32::from(hit);
            }
            let [(n1, h1), (n2, h2)] = counts;
            if n1 == 0 || n2 == 0 {
                continue;
            }
            let (cut, cdf_gap) = angle_mix_split(stratum, n1, n2);
            if let Some(cut) = cut {
                let (low, high) = stratum.split_at(cut);
                pending.extend([high, low]);
                continue;
            }
            // Include all-hit and all-miss strata; select neither by the outcome.
            let t = two_proportion_test(h1, n1, h2, n2)?;
            let w = f64::from(n1) * f64::from(n2) / (f64::from(n1) + f64::from(n2));
            max_weighted_gap = max_weighted_gap.max(w * cdf_gap);
            overlap += n1.min(n2) as usize;
            weight += w;
            delta += w * t.diff_pct;
            variance += (w * t.se_pct).powi(2);
        }
    }
    (overlap >= min && weight > 0.0 && variance > 0.0)
        .then(|| AdjustedHalfGap {
            diff_pp: delta / weight, z: delta / variance.sqrt(), overlap,
            residual_angle_mix_pp: 100.0 * max_weighted_gap / weight,
        })
}

fn check_halves_discrete(
    report: &AiCoachSessionReport,
    shots: &[&ShotEventRecord],
    baseline: &HistoryBaseline,
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    let Some(mid) = time_half_index(shots, report.session_meta.duration_sec, config.half_min_shots) else {
        abstentions.push(AbstentionNotice {
            topic: "intra_run_halves".to_string(),
            reason: BilingualText::new(
                "按有效比赛时长平分后，有一半开火数不足或时间戳无效。",
                "Invalid timestamps or too few shots in a half of effective match time.",
            ),
        });
        return;
    };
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
    let base_diff = baseline.metric_median(&baseline.h2_minus_h1_pp);

    let acc_dropped = test.diff_pct <= -config.half_drop_pp && test.z_score <= -config.z_threshold;
    let span1 = (range1.end_sec - range1.start_sec).max(0.0);
    let span2 = (range2.end_sec - range2.start_sec).max(0.0);
    // 后半程放慢改用中位相邻开火间隔（ISI）比较，避免局末 2–3s 等待空窗产生伪放慢
    let slower_intervals = median_inter_shot_interval_ms(&t1)
        .zip(median_inter_shot_interval_ms(&t2))
        .filter(|&(i1, i2)| {
            i1 > 10.0 && i2 / i1 >= 1.15 && test.diff_pct.abs() < config.half_drop_pp
                && span1 >= config.half_min_active_sec && span2 >= config.half_min_active_sec
        });

    if acc_dropped {
        let adjusted = adjusted_half_gap(h1, h2, config.half_min_shots);
        let raw_zh = format!("按有效比赛时间平分：前半段 {}/{}, 后半段 {}/{}。", h1_hits, h1.len(), h2_hits, h2.len());
        let raw_en = format!("By effective game time: first half {}/{}, second half {}/{}. ", h1_hits, h1.len(), h2_hits, h2.len());
        let Some(AdjustedHalfGap { diff_pp: adj, z, overlap, residual_angle_mix_pp }) = adjusted else {
            abstentions.push(AbstentionNotice {
                topic: "intra_run_halves".into(),
                reason: BilingualText::new(raw_zh + "两半段没有足够的共同角度样本，本局无法区分时间与靶分布差异。",
                    raw_en + "Insufficient common target-angle coverage to distinguish time from target distribution."),
            });
            return;
        };
        if adj > -config.half_drop_pp || z > -config.z_threshold {
            abstentions.push(AbstentionNotice {
                topic: "intra_run_halves".into(),
                reason: BilingualText::new(raw_zh + "按靶角区间统一角度分布后，前后半段差距未达到报告条件。",
                    raw_en + "The angle-standardized gap did not meet the reporting criteria."),
            });
            return;
        }
        // After reweighting, both halves assign equal mass to each disjoint stratum.
        // The remaining maximum CDF distance bounds the possible rate gap for *any*
        // monotone angle-difficulty curve bounded in [0, 1] (summation by parts).
        // If even a simple angle-only model could account for the entire measured
        // gap, the raw fractions do not justify a training issue, regardless of power.
        if -adj <= residual_angle_mix_pp + 1e-9 {
            abstentions.push(AbstentionNotice {
                topic: "intra_run_halves".into(),
                reason: BilingualText::new(raw_zh + "两半靶角分布仍有差异，现有样本无法排除靶角配比本身解释这段命中差距。",
                    raw_en + "The remaining angle mix could account for the accuracy gap."),
            });
            return;
        }
        // 原始差距仅用于初筛，最终检验针对可比靶角下的差距。
        if z > -config.z_threshold * streak_se_factor(h1, h2) {
            abstentions.push(AbstentionNotice {
                topic: "intra_run_halves".into(),
                reason: BilingualText::new(raw_zh + "考虑连续命中或脱靶造成的波动后，尚不能确认后半程掉准。",
                    raw_en + "The angle-adjusted drop is inconclusive after accounting for hit or miss streaks."),
            });
            return;
        }
        let faster = rate_ratio.is_some_and(|rr| rr >= config.half_rate_rise_ratio);
        let code = if faster { DiagnosisCode::SecondHalfPaceMismatch } else { DiagnosisCode::SecondHalfAccuracyDrop };
        let headline = if faster {
            BilingualText::new("后半程命中率较低，同时出手更快", "Lower second-half accuracy alongside faster firing")
        } else {
            BilingualText::new("相近靶角下，后半程命中率仍较低", "Lower second-half accuracy at comparable angles")
        };
        let obs = BilingualText::new(
            format!("{raw_zh}在可比的靶角区间内加权比较，后半段命中率低 {:.1} 个百分点。", -adj),
            format!("{raw_en}After weighting comparable target-angle bands, second-half accuracy was {:.1} pp lower.", -adj));
        let suggest = ActionSuggestion {
            drill_action: BilingualText::new("对照回放中相近角度的目标，检查两半段的出手。", "Compare shots at similar angles in the two halves of the replay."),
            verification_method: BilingualText::new("在同场景后续对局复核这一差距是否重复。", "Check whether the gap repeats on the same scenario."),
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
        evidence.push(MetricTrace {
            metric_key: "angle_adjusted_half_diff_pp".into(),
            label: BilingualText::new("可比靶角区间的加权命中率差（重叠样本数）", "Angle-standardized half gap (overlap count)"),
            observed_value: adj, baseline_value: None, unit: "pp".into(), sample_size: overlap as u32,
            time_range: Some(range2), example_shot_ids: Vec::new(),
        });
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
                "此处只比较命中率；同期射速变化不能说明原因。",
                "A concurrent change in firing pace does not establish the cause.",
            )],
            suggestion: Some(suggest),
            evidence,
            time_ranges: vec![range1, range2],
        });
    } else if let Some((i1, i2)) = slower_intervals {
        findings.push(DiagnosisFinding {
            code: DiagnosisCode::SecondHalfCadenceDrop,
            polarity: FindingPolarity::Issue,
            severity: FindingSeverity::Medium,
            epistemic: EpistemicLevel::StatisticalInference,
            priority_score: ((1.0 - rate_ratio.unwrap_or(1.0)) * 120.0) as f32,
            headline: BilingualText::new(
                "后半程命中率接近前半程，开火间隔中位数变长",
                "Similar second-half accuracy with a longer median interval between shots",
            ),
            observation: BilingualText::new(
                format!(
                    "后半程（{:.0}–{:.0}s）命中率 {:.1}%（与前半程差 {:+.1} 个百分点），相邻开火间隔中位数从 {i1:.0} ms 增至 {i2:.0} ms。",
                    range2.start_sec, range2.end_sec, test.p2_pct, test.diff_pct
                ),
                format!(
                    "Second-half accuracy ({:.0}–{:.0}s) was {:.1}% ({:+.1} pp vs first half). The median interval between shots rose from {i1:.0} ms to {i2:.0} ms.",
                    range2.start_sec, range2.end_sec, test.p2_pct, test.diff_pct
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
                metric_key: "half_median_isi_ms".to_string(),
                label: BilingualText::new("后半程与前半程开火间隔中位数", "Median shot interval, second vs. first half"),
                observed_value: i2,
                baseline_value: Some(i1),
                unit: "ms".to_string(),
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
        // 每桶覆盖 [sec, sec + 1)，从 open_end 开始的桶属于后续。
        if b.sec < open_end {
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
                        format!("比较后续 5 局同区间（0–{open_end} 秒）命中率是否向整局均值靠拢。"),
                        format!("Check whether the 0–{open_end}s accuracy moves closer to the run average over the next 5 runs."),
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
    duration: f64,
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
    let cut = duration / 2.0;
    if !cut.is_finite() || cut <= 0.0 || active.iter().any(|b| f64::from(b.sec) >= duration) {
        abstentions.push(AbstentionNotice {
            topic: "intra_run_halves".into(),
            reason: BilingualText::new("有效时长无效或开火秒桶超出有效局长。",
                "Invalid effective duration or active second buckets outside it."),
        });
        return;
    }
    // .perf 只知 [sec, sec+1) 的合计，不把跨中点的桶强行切半或全部归给一侧。
    // 按秒索引独立归类，不依赖输入排序，也不影响其余正常秒桶。
    let mut h1: Vec<_> = active.iter().copied()
        .filter(|b| f64::from(b.sec) + 1.0 <= cut).collect();
    let mut h2: Vec<_> = active.iter().copied()
        .filter(|b| f64::from(b.sec) >= cut).collect();
    let skipped_midpoint = h1.len() + h2.len() < active.len();
    h1.sort_by_key(|b| b.sec);
    h2.sort_by_key(|b| b.sec);
    if h1.len() + h2.len() < 10 {
        abstentions.push(AbstentionNotice {
            topic: "intra_run_halves".into(),
            reason: BilingualText::new("剔除跨中点秒桶后，官方逐秒有效开火秒数不足。",
                "Too few active firing seconds after omitting the midpoint bucket."),
        });
        return;
    }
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
                end_sec: h2.last().map(|b| (f64::from(b.sec) + 1.0).min(duration)).unwrap_or(0.0),
            };
            let suffix_zh = if skipped_midpoint { "已剔除跨中点的秒桶。" } else { "" };
            let suffix_en = if skipped_midpoint { " The bucket spanning the midpoint was omitted." } else { "" };
            findings.push(DiagnosisFinding {
                code: DiagnosisCode::SecondHalfAccuracyDrop,
                polarity: FindingPolarity::Context,
                severity: FindingSeverity::Medium,
                epistemic: EpistemicLevel::DirectObservation,
                priority_score: (t.diff_pct.abs() * 1.5) as f32,
                headline: BilingualText::new(
                    "后半程官方命中率低于前半程",
                    "Second-half official accuracy dropped below first half",
                ),
                observation: BilingualText::new(
                    format!(
                        "依据官方逐秒记录，后半程（{:.0}–{:.0}s）命中率 {:.1}%（{}/{}），前半程 {:.1}%（{}/{}），差 {:.1} 个百分点。{suffix_zh}",
                        range.start_sec, range.end_sec, t.p2_pct, hit2, f2, t.p1_pct, hit1, f1, -t.diff_pct
                    ),
                    format!(
                        "From official .perf buckets, second-half ({:.0}–{:.0}s) accuracy was {:.1}% ({}/{}) vs. {:.1}% ({}/{}; {:+.1} pp).{suffix_en}",
                        range.start_sec, range.end_sec, t.p2_pct, hit2, f2, t.p1_pct, hit1, f1, t.diff_pct
                    ),
                ),
                possible_factors: vec![BilingualText::new(
                    "逐秒数据不含靶角，本局无法区分时间与靶分布差异。",
                    "Second buckets have no target angles; time and target distribution cannot be separated.",
                )],
                suggestion: None,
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
                "No usable shots or verified .perf timeline. Segments lack shot counts for opening analysis.",
            ),
        });
    }
}

fn check_halves_segments_fallback(
    report: &AiCoachSessionReport,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    let mut segs: Vec<_> = report
        .intra_run_fatigue_segments
        .iter()
        .filter(|s| valid_segment(s))
        .collect();
    segs.sort_by(|a, b| a.window_sec[0].total_cmp(&b.window_sec[0])
        .then_with(|| a.window_sec[1].total_cmp(&b.window_sec[1])));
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
            polarity: FindingPolarity::Context,
            severity: FindingSeverity::Medium,
            epistemic: EpistemicLevel::DirectObservation,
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
            suggestion: None,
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
    baseline: &HistoryBaseline,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    if !baseline.baseline_ready {
        abstentions.push(AbstentionNotice {
            topic: "history_baseline".to_string(),
            reason: BilingualText::new(
                format!(
                    "同配置可比历史局仅 {} 局（需 ≥{} 局），暂不输出个人历史定位结论。",
                    baseline.comparable_count, baseline.min_metric_runs
                ),
                format!(
                    "Only {} comparable prior runs available (need ≥{}). Skipping personal-baseline comparison.",
                    baseline.comparable_count, baseline.min_metric_runs
                ),
            ),
        });
        return;
    }

    let Some(med) = baseline.metric_median(&baseline.scores).filter(|_| baseline.current.score.is_finite()) else {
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
                    "本局得分 {:.1}，高于同配置 {} 局历史中位数 {:.1}，达到或超过 P75（{:.1}）。",
                    score, baseline.scores.len(), med, q75
                ),
                format!(
                    "Score {:.1} exceeded the median ({:.1}) and met or exceeded P75 ({:.1}) across {} comparable runs.",
                    score, med, q75, baseline.scores.len()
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
                sample_size: baseline.scores.len() as u32,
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
    findings: &mut Vec<DiagnosisFinding>,
) -> Option<ScoreAttribution> {
    if !baseline.baseline_ready || !baseline.current.score.is_finite() {
        return None;
    }
    let base_score = baseline.metric_median(&baseline.scores)?;
    let spread = mad(&baseline.scores).unwrap_or(0.0);
    let score_delta = baseline.current.score - base_score;
    let noise_band = (base_score.abs() * 0.05).max(1.5 * 1.4826 * spread);

    let mut contributors = Vec::new();
    let dur = report.session_meta.duration_sec;
    let full_range = TimeRangeSec { start_sec: 0.0, end_sec: dur };
    let mut rate_and_acc_change = None;
    let mut contributor_n = baseline.tracking_tots.len();
    if is_discrete_click_mechanism(super::gate::resolve_mechanism_profile(report, None))
        && !shots.is_empty()
    {
        // ΔHits is a first-order whole-match comparison, not game points or a local deficit.
        let (acc, cr) = whole_run_accuracy_rate(report)?;
        let base_acc = baseline.metric_median(&baseline.score_accs)?;
        let br = baseline.metric_median(&baseline.score_rates)?;
        let acc_delta_pp = acc - base_acc;
        rate_and_acc_change = Some(((cr - br) / br * 100.0, acc_delta_pp));
        contributor_n = baseline.score_rates.len();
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
    } else if let (Some(c_tot), Some(b_tot)) = (baseline.current.tracking_tot_pct, baseline.metric_median(&baseline.tracking_tots)) {
        contributors.push(ScoreContributorItem {
            factor_key: "tracking_tot_delta_pp".to_string(),
            label: BilingualText::new("在靶率相对历史变化", "On-target % vs. baseline"),
            estimated_impact: c_tot - b_tot,
            unit: "pp".to_string(),
        });
    }

    if score_delta.abs() >= noise_band && !contributors.is_empty() {
        let percent = if base_score.abs() > 1e-6 { format!(" ({:+.1}%)", 100.0 * score_delta / base_score) } else { String::new() };
        let top_zh = if let Some((rd, acc_delta_pp)) = rate_and_acc_change {
            format!(
                "得分较历史中位 {:+.1}{percent}；命中率变化 {:+.1} 个百分点，出手节奏变化 {:+.1}%。",
                score_delta,
                acc_delta_pp,
                rd
            )
        } else {
            format!(
                "得分较历史中位 {:+.1}{percent}；主要观测变化已列出。",
                score_delta
            )
        };
        let top_en = if let Some((rd, acc_delta_pp)) = rate_and_acc_change {
            format!(
                "Score was {:+.1}{percent} vs. median; accuracy shifted {:+.1} pp and fire rate {:+.1}%.",
                score_delta,
                acc_delta_pp,
                rd
            )
        } else {
            format!(
                "Score was {:+.1}{percent} vs. median; key metric shifts are summarized below.",
                score_delta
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
                sample_size: contributor_n as u32,
                time_range: Some(full_range),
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
                "整局分差与同期指标变化",
                "Whole-run score difference and associated metrics",
            ),
            observation: BilingualText::new(top_zh, top_en),
            possible_factors: vec![BilingualText::new(
                "以上为一阶统计拆解，反映指标同步变化，不等同于单因素因果。",
                "This is a first-order arithmetic breakdown of correlated shifts, not causal proof.",
            )],
            suggestion: None,
            evidence,
            time_ranges: vec![full_range],
        });
    }

    Some(ScoreAttribution {
        score_delta,
        baseline_score: base_score,
        contributors,
        weakest_range: None,
    })
}

fn check_sector_offset_perf(
    perf: &PerfDecodedRun,
    input: &DiagnosisInput<'_>,
    config: &DiagnosisConfig,
    findings: &mut Vec<DiagnosisFinding>,
    abstentions: &mut Vec<AbstentionNotice>,
) {
    let n = perf.timeline.len();
    let bounds = [(0, n / 3), (n / 3, 2 * n / 3), (2 * n / 3, n)];
    // 已核验每秒唯一且不越界。按秒号还原累加顺序，避免排列和浮点加法顺序影响结果。
    let scores = |run: &PerfDecodedRun| {
        let mut ticks = vec![0.0; n];
        for b in &run.timeline {
            ticks[b.sec as usize] = f64::from(b.score_delta);
        }
        let sectors = bounds.map(|(a, b)| ticks[a..b].iter().sum::<f64>());
        (ticks.iter().sum::<f64>(), sectors)
    };
    let mut dated = std::collections::BTreeMap::new();
    for p in input.prior_perf_runs {
        let Some(epoch) = earlier_epoch(&input.report.session_meta.timestamp_utc, &p.summary.timestamp_utc) else {
            continue;
        };
        if perf.summary.scenario_hash.is_empty() || p.summary.scenario_hash != perf.summary.scenario_hash
            || p.timeline.len() != n || !has_verified_perf_timeline(Some(p))
        {
            continue;
        }
        // 同一时间戳只计一次。若副本的赛段数据冲突，整组不用于对比。
        let sample = Some(scores(p));
        dated.entry(epoch).and_modify(|old| {
            if *old != sample {
                *old = None;
            }
        }).or_insert(sample);
    }
    let valid_priors: Vec<_> = dated.into_values().flatten().collect();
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
    if n < 9 {
        return;
    }
    let (cur_total, cur_sectors) = scores(perf);
    // BTreeMap 按时间升序，max_by 在总分相同时选最近的一局。
    let Some(&(best_prior_total, best_sectors)) = valid_priors.iter().max_by(|a, b| a.0.total_cmp(&b.0))
    else {
        return;
    };
    let mut pb_sector: Option<(usize, f64)> = None;
    for (i, &cur) in cur_sectors.iter().enumerate() {
        let prior_max = valid_priors
            .iter()
            .map(|(_, sectors)| sectors[i])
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
            for (i, &cur) in cur_sectors.iter().enumerate() {
                let d = cur - best_sectors[i];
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
                    observed_value: worst_diff,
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

#[cfg(test)]
#[test]
fn perf_opening_excludes_the_bucket_starting_at_ten_seconds() {
    use crate::collector::perf_watcher::PerfSecondBucket;

    for early_misses in [false, true] {
        let perf = PerfDecodedRun {
            timeline: (0..60).map(|sec| {
                let fired = if sec == 10 { 100 } else { 1 };
                let miss = if early_misses { sec < 10 } else { sec == 10 };
                PerfSecondBucket {
                    sec,
                    shots_fired: fired,
                    shots_hit: if miss { 0 } else { fired },
                    shots_missed: if miss { fired } else { 0 },
                    ..Default::default()
                }
            }).collect(),
            complete_score_ticks: true,
            time_scale: 1.0,
            ..Default::default()
        };
        assert!(has_verified_perf_timeline(Some(&perf)));
        let mut findings = Vec::new();
        let mut abstentions = Vec::new();
        check_opening_perf(&perf, &DiagnosisConfig::default(), &mut findings, &mut abstentions);
        assert!(abstentions.is_empty());
        let dip = findings.iter().find(|f| f.code == DiagnosisCode::OpeningDip);
        assert_eq!(dip.is_some(), early_misses);
        if let Some(dip) = dip {
            let range = TimeRangeSec { start_sec: 0.0, end_sec: 10.0 };
            assert_eq!(dip.evidence[0].sample_size, 10);
            assert_eq!(dip.evidence[0].time_range, Some(range));
            assert_eq!(dip.time_ranges, [range]);
            assert!(dip.observation.zh.contains("0–10 秒命中率 0.0%（0/10）"));
            assert!(dip.observation.en.contains("100.0% (149/149)"));
        }
    }
}
