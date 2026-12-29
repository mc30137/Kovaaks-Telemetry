//! 多局训练周期的综合评价，只消费单局洞察，不写历史文件。
use super::*;

/// 将多局应用内单局评分聚合成周期综合评分（仅内存展示，不序列化）
pub(crate) fn aggregate_period_insights(
    runs: &[&LocalSessionInsights],
    lang: UiLang,
) -> Option<LocalSessionInsights> {
    if runs.is_empty() {
        return None;
    }
    let n = runs.len();
    let mode = runs[0]
        .mode
        .filter(|&m| runs.iter().all(|r| r.mode == Some(m)));
    let mode_label = if let Some(mode) = mode {
        let label = match mode {
            KpiMetricMode::Mixed => crate::gui::data::mixed_mechanism_label(lang),
            KpiMetricMode::Click => tr(lang, "定位点射周期", "Clicking Period"),
            KpiMetricMode::BeamTracking => tr(lang, "连续跟靶周期", "Tracking Period"),
            KpiMetricMode::BeamSwitching => tr(lang, "光束转火周期", "Beam Switching Period"),
        };
        format!("{label} · {n} {}", tr(lang, "局", "runs"))
    } else {
        let count = |m| runs.iter().filter(|r| r.mode == Some(m)).count();
        let clicks = count(KpiMetricMode::Click);
        let tracking = count(KpiMetricMode::BeamTracking);
        let switching = count(KpiMetricMode::BeamSwitching);
        match lang {
            UiLang::Zh => {
                format!("综合周期 · {n} 局 ({clicks} 定位 / {tracking} 跟枪 / {switching} 转火)")
            }
            UiLang::En => {
                format!("Mixed · {n} runs ({clicks} Click / {tracking} Track / {switching} Switch)")
            }
        }
    };

    let mut dimensions = Vec::with_capacity(6);
    for (key, name, weight) in dimension_specs(mode, lang) {
        let mut sum = 0.0_f32;
        let mut min_s = u8::MAX;
        let mut max_s = 0_u8;
        let mut cnt = 0usize;
        let mut single_metric = String::new();
        for run in runs {
            if let Some(d) = run.dimensions.iter().find(|d| d.key == key) {
                sum += d.score as f32;
                min_s = min_s.min(d.score);
                max_s = max_s.max(d.score);
                if cnt == 0 {
                    single_metric = d.metric_value.clone();
                }
                cnt += 1;
            }
        }
        if cnt == 0 {
            continue;
        }
        let avg_score = clamp_score(sum / cnt as f32, 0.0, 100.0);
        let metric_value = if n == 1 {
            single_metric
        } else {
            match lang {
                UiLang::Zh => format!("均值 {avg_score} · 区间 {min_s}-{max_s} · {cnt}/{n} 局"),
                UiLang::En => format!("Avg {avg_score} · Range {min_s}-{max_s} · {cnt}/{n} runs"),
            }
        };
        let summary = if avg_score >= 84 {
            match lang {
                UiLang::Zh => format!("统计周期内 {} 均值达到 {}（最高 {}），属于当前稳定强势项。", name, avg_score, max_s),
                UiLang::En => format!("{} averages {} (peak {}) across this period — a clear strength.", name, avg_score, max_s),
            }
        } else if avg_score >= 70 {
            match lang {
                UiLang::Zh => format!("{} 周期均值 {}（波动 {}-{}），整体稳健，可通过针对性热身继续拔高上限。", name, avg_score, min_s, max_s),
                UiLang::En => format!("{} averages {} ({}-{} range); steady overall with room to raise your ceiling.", name, avg_score, min_s, max_s),
            }
        } else {
            match lang {
                UiLang::Zh => format!("{} 周期均值偏低（{}，最低 {}），建议下一阶段列为优先专项突破。", name, avg_score, min_s),
                UiLang::En => format!("{} averages {} (low {}); prioritize this dimension in your next block.", name, avg_score, min_s),
            }
        };
        dimensions.push(DimensionScore {
            key,
            name,
            score: avg_score,
            grade: grade_of(avg_score),
            metric_value,
            summary,
            weight,
        });
    }

    let overall_score = weighted_score(&dimensions);
    let overall_grade = grade_of(overall_score);

    // 聚合手部紧张度与 10 段全程走势
    let avg_tension_f = runs.iter().map(|r| r.tension.index as f32).sum::<f32>() / n as f32;
    let t_index = clamp_score(avg_tension_f, 5.0, 98.0);
    let (t_level, t_label, t_verdict) = tension_level_meta(t_index, lang);
    let mut segment_tension = [t_index; 10];
    for (seg_i, slot) in segment_tension.iter_mut().enumerate() {
        let seg_avg = runs
            .iter()
            .map(|r| r.tension.segment_tension[seg_i] as f32)
            .sum::<f32>()
            / n as f32;
        *slot = clamp_score(seg_avg, 5.0, 98.0);
    }

    let signal_specs: [(&str, &str, &str); 5] = [
        (
            "tremor",
            tr(lang, "8-25Hz 高频准星波动", "8-25Hz Crosshair Fluctuation"),
            tr(
                lang,
                "周期平均高频准星波动占比（快速变向、频繁修正或握持用力都可能推高该值）。",
                "Period average high-frequency crosshair fluctuation (rapid changes, corrections, or grip force may raise it).",
            ),
        ),
        (
            "twitch",
            tr(lang, "开火前 12ms 偏移", "Pre-Click 12ms Drift"),
            tr(
                lang,
                "周期平均开火前约 12ms 的准星偏移强度（仅反映轨迹偏移）。",
                "Period average pre-click 12 ms trajectory drift intensity.",
            ),
        ),
        (
            "brake",
            tr(lang, "过冲 / 跟靶误差", "Overshoot / Tracking Error"),
            tr(
                lang,
                "周期平均过冲比例与跟靶速度比、稳态误差。",
                "Period average overshoot and tracking gain / steady-state error.",
            ),
        ),
        (
            "stiction",
            tr(lang, "轨迹急动与速度波动", "Jerk & Speed Variation"),
            tr(
                lang,
                "周期平均轨迹平滑度（LDLJ）与移动速度波动（仅供参考）。",
                "Period average trajectory smoothness (LDLJ) and speed variation (reference only).",
            ),
        ),
        (
            "creep",
            tr(lang, "后半程表现变化", "Late-Run Change"),
            tr(
                lang,
                "周期平均前后有效时段的命中率与平滑度变化。",
                "Period average change in accuracy and smoothness between early and late intervals.",
            ),
        ),
    ];

    let mut signals = Vec::with_capacity(5);
    let mut s_tremor_avg = 0_u8;
    let mut s_twitch_avg = 0_u8;
    let mut s_stiction_avg = 0_u8;
    for (skey, sname, sdetail) in signal_specs {
        let mut ssum = 0.0_f32;
        let mut scnt = 0usize;
        for r in runs {
            if let Some(sig) = r.tension.signals.iter().find(|s| s.key == skey) {
                ssum += sig.score as f32;
                scnt += 1;
            }
        }
        if scnt == 0 {
            continue;
        }
        let sc = clamp_score(ssum / scnt as f32, 5.0, 98.0);
        match skey {
            "tremor" => s_tremor_avg = sc,
            "twitch" => s_twitch_avg = sc,
            "stiction" => s_stiction_avg = sc,
            _ => {}
        }
        signals.push(TensionSignalItem {
            key: skey,
            name: sname,
            score: sc,
            value_text: match lang {
                UiLang::Zh => format!("均分 {}/100", sc),
                UiLang::En => format!("Avg {}/100", sc),
            },
            status: status_of(sc),
            detail: sdetail.to_string(),
        });
    }

    let mut relaxation_tips = Vec::new();
    if let Some(first_tip) = runs.first().and_then(|r| r.tension.relaxation_tips.first()) {
        relaxation_tips.push(first_tip.clone());
    }
    if s_twitch_avg > 45 {
        relaxation_tips.push(
            tr(
                lang,
                "【周期重点 · 开火稳定性自查】统计期内开火前 12ms 偏移偏高，可尝试轻按左键或用键盘开火对照 1 局。",
                "[Period Focus · Fire Stability] Elevated average pre-click 12 ms drift; try lighter LMB presses or test a keyboard fire key for 1 run.",
            )
            .to_string(),
        );
    }
    if s_tremor_avg > 45 || s_stiction_avg > 45 {
        relaxation_tips.push(
            tr(
                lang,
                "【周期重点 · 发力与收劲】统计期内轨迹波动偏高；快到位前早点收劲，追上目标后别一直绷着，给微调留余力。",
                "[Period Focus · Effort & Release] Elevated trajectory fluctuation across runs; ease off before landing and avoid staying tense once settled.",
            )
            .to_string(),
        );
    }
    if relaxation_tips.len() < 2 {
        relaxation_tips.push(
            tr(
                lang,
                "【保持周期节奏】当前统计周期整体轨迹平稳度稳定，继续保持“该发力时发力、用完及时泄力”的节奏。",
                "[Steady Rhythm] Trajectory stability stayed solid across this period; keep cycling brief effort with timely release.",
            )
            .to_string(),
        );
    }

    let tension = HandTensionInsight {
        index: t_index,
        level: t_level,
        label: t_label,
        verdict: t_verdict.to_string(),
        segment_tension,
        signals,
        relaxation_tips,
    };

    // 周期亮点与瓶颈诊断
    let mut ranked_desc = dimensions.clone();
    ranked_desc.sort_by_key(|entry| std::cmp::Reverse(entry.score));
    let mut highlights = Vec::new();
    for best in ranked_desc.iter().take(2) {
        if best.score < 70 {
            break;
        }
        highlights.push(CoachHighlight {
            title: match lang {
                UiLang::Zh => format!("{} 周期表现突出（均分 {}）", best.name, best.score),
                UiLang::En => format!("{} Strong Over Period (Avg {})", best.name, best.score),
            },
            badge: format!("{} · {}", best.grade, best.metric_value),
            detail: best.summary.clone(),
        });
    }

    let mut ranked_asc = dimensions.clone();
    ranked_asc.sort_by_key(|a| a.score);
    let mut issues = Vec::new();
    for weak in ranked_asc.iter().take(2) {
        if weak.score >= 82 {
            break;
        }
        if weak.score >= 78 && !issues.is_empty() {
            break;
        }
        issues.push(CoachIssue {
            title: match lang {
                UiLang::Zh => format!("周期主要短板：{}（均分 {}）", weak.name, weak.score),
                UiLang::En => format!("Period Bottleneck: {} (Avg {})", weak.name, weak.score),
            },
            severity: if weak.score < 64 { "high" } else { "medium" },
            metric: weak.metric_value.clone(),
            detail: weak.summary.clone(),
            example_shots: Vec::new(),
            focus_axis: FocusYAxisHint::TotalTimeMs,
        });
    }

    // 统计跨局反复出现的 P0/P1 实测动作习惯（每局按标题去重）
    let mut habit_counts: Vec<(String, String, usize)> = Vec::new();
    for r in runs {
        let mut seen_this_run: Vec<&str> = Vec::new();
        for (title, goal) in &r.measured_habit_goals {
            if seen_this_run.contains(&title.as_str()) {
                continue;
            }
            seen_this_run.push(title.as_str());
            if let Some(entry) = habit_counts.iter_mut().find(|(t, _, _)| t == title) {
                entry.2 += 1;
            } else {
                habit_counts.push((title.clone(), goal.clone(), 1));
            }
        }
    }
    habit_counts.sort_by_key(|entry| std::cmp::Reverse(entry.2));

    let mut period_habit_goals = Vec::new();
    let next_session_goal = if n == 1 {
        period_habit_goals = runs[0].measured_habit_goals.clone();
        runs[0].next_session_goal.clone()
    } else if let Some((top_title, top_goal, hit_count)) = habit_counts.first().filter(|e| e.2 >= 2)
    {
        let hit_count = *hit_count;
        issues.insert(
            0,
            CoachIssue {
                title: match lang {
                    UiLang::Zh => format!("{top_title}（{hit_count}/{n} 局重复出现）"),
                    UiLang::En => format!("{top_title} ({hit_count}/{n} runs)"),
                },
                severity: if hit_count * 2 >= n {
                    "high"
                } else {
                    "medium"
                },
                metric: format!("{hit_count}/{n} {}", tr(lang, "局", "runs")),
                detail: match lang {
                    UiLang::Zh => format!(
                        "统计周期内 {n} 局中有 {hit_count} 局反复出现该现象，比单局偶发更值得优先调整。"
                    ),
                    UiLang::En => format!(
                        "Observed repeatedly in {hit_count} of {n} runs in this period — higher priority than a single-run dip."
                    ),
                },
                example_shots: Vec::new(),
                focus_axis: FocusYAxisHint::TotalTimeMs,
            },
        );
        period_habit_goals.push((top_title.clone(), top_goal.clone()));
        match lang {
            UiLang::Zh => {
                let body = top_goal
                    .strip_prefix("下局")
                    .map(str::trim_start)
                    .unwrap_or(top_goal.as_str());
                format!("阶段试试（{hit_count}/{n} 局出现「{top_title}」）：{body}")
            }
            UiLang::En => {
                format!("Period focus ({hit_count}/{n} runs: {top_title}): {top_goal}")
            }
        }
    } else if overall_score >= 84 || issues.is_empty() {
        tr(
            lang,
            "这阶段动作整体很稳，没有反复出现的明显坏习惯；可以在稳住命中率的前提下，逐步提速或尝试更高难度场景。",
            "Solid consistency this period with no recurring bad habits; gradually push speed or step up scenario difficulty.",
        )
        .to_string()
    } else {
        match mode {
            Some(KpiMetricMode::BeamTracking) => tr(
                lang,
                "阶段试试：这阶段跟枪没有高频固定坏习惯；可重点把移动速度与目标对上，减少反复追赶。",
                "Period focus: No recurring tracking habit stood out; focus on matching target speed smoothly to reduce chasing.",
            )
            .to_string(),
            Some(KpiMetricMode::BeamSwitching) => tr(
                lang,
                "阶段试试：击杀后立刻顺势切向下一目标，切换快到位前早点收劲，保持节奏连贯。",
                "Period focus: Transition right after each kill and ease off slightly before landing to keep switches flowing.",
            )
            .to_string(),
            Some(KpiMetricMode::Click) => tr(
                lang,
                "阶段试试：保持“快甩靠近 + 早点收劲 + 轻按微调”的节奏，准了以后再逐步提速。",
                "Period focus: Keep cycling fast launch, early ease-off, and light micro-adjustments; push speed once accuracy holds.",
            )
            .to_string(),
            Some(KpiMetricMode::Mixed) | None => tr(
                lang,
                "阶段试试：这阶段未见固定高频坏习惯；快速移动后记得早点收劲，并在稳住命中率后逐步提速。",
                "Period focus: No single recurring habit stood out; ease off after fast moves and push speed once accuracy holds.",
            )
            .to_string(),
        }
    };

    let sensitivity_hint = runs.iter().find_map(|r| {
        r.sensitivity_hint.as_ref().map(|sh| {
            let mut cloned = sh.clone();
            if n > 1 {
                cloned.summary = match lang {
                    UiLang::Zh => format!("（最近一局的设置参考 · 本周期共 {} 局）{}", n, sh.summary),
                    UiLang::En => format!("(Latest settings reference · {} runs in period) {}", n, sh.summary),
                };
            }
            cloned
        })
    });

    Some(LocalSessionInsights {
        mode_label,
        mode,
        overall_score,
        overall_grade,
        dimensions,
        highlights,
        issues,
        next_session_goal,
        measured_habit_goals: period_habit_goals,
        tension,
        sensitivity_hint,
    })
}
