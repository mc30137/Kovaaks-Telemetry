//! 评分页结果模型：只读单局和周期聚合，评分缓存留在页面状态，不参与教练导出。
use super::*;

pub(super) struct RatingInputs<'a> {
    pub(super) current_report: Option<&'a AiCoachSessionReport>,
    pub(super) single_insights: Option<LocalSessionInsights>,
    pub(super) sessions: &'a [SessionSummaryEntry],
    pub(super) fallback_sens: Option<&'a SensitivityMeta>,
    pub(super) grip_key: &'a str,
    pub(super) today_days: i64,
}

pub(super) fn resolve_results(
    lang: UiLang,
    rating_state: &mut RatingUiState,
    inputs: RatingInputs<'_>,
) -> Option<(LocalSessionInsights, RatingHeroSummary)> {
    let RatingInputs {
        current_report,
        single_insights,
        sessions,
        fallback_sens,
        grip_key,
        today_days,
    } = inputs;
    let run_unit = tr(lang, "局", " runs");
    let lang_code: u8 = match lang {
        UiLang::Zh => 0,
        UiLang::En => 1,
    };
    let fallback_cm_bits: i64 = fallback_sens
        .map(|s| (s.cm_per_360 * 100.0).round() as i64)
        .unwrap_or(0);
    let grip_owned = grip_key.to_string();
    if rating_state.scope == RatingTimeScope::SingleSession {
        match (current_report, single_insights) {
            (Some(rep), Some(ins)) => {
                let mut pills = vec![
                    (
                        format!(
                            "Score {:.1}",
                            rep.session_meta.integrity_check.official_score
                        ),
                        palette::GOLD,
                    ),
                    (
                        format!("Acc {:.1}%", rep.overall_summary.accuracy_pct),
                        palette::GREEN,
                    ),
                    (
                        format!("Kills {}", rep.overall_summary.kills_total),
                        palette::accent(),
                    ),
                ];
                if rep.overall_summary.avg_ttk_ms > 0.0 {
                    pills.push((
                        format!("TTK {:.0} ms", rep.overall_summary.avg_ttk_ms),
                        palette::chart_secondary(),
                    ));
                }
                Some((
                    ins,
                    RatingHeroSummary {
                        title: rep.session_meta.scenario_name.clone(),
                        desc: tr(
                            lang,
                            "根据 3D 靶面投影、反应速度、防过冲急停、平滑度与分段耐力实时计算，绝不写入 AI 导出包。",
                            "Computed locally from 3D target plane, reaction, braking, jerk & fatigue; excluded from AI Coach JSON.",
                        )
                        .to_string(),
                        pills,
                    },
                ))
            }
            _ => None,
        }
    } else {
        let matched = filter_rating_sessions(
            sessions,
            rating_state.scope,
            &rating_state.custom_start,
            &rating_state.custom_end,
            rating_state.selected_scenario.as_deref(),
            today_days,
        );
        if matched.is_empty() {
            None
        } else {
            let mut keys = Vec::with_capacity(matched.len());
            for entry in &matched {
                let key: RatingCacheKey = (
                    entry.path.clone(),
                    entry.modified_epoch_secs,
                    lang_code,
                    grip_owned.clone(),
                    fallback_cm_bits,
                );
                if !rating_state.insights_cache.contains_key(&key) {
                    let computed = fs::read_to_string(&entry.path)
                        .ok()
                        .and_then(|raw| serde_json::from_str::<AiCoachSessionReport>(&raw).ok())
                        .filter(is_rating_eligible_report)
                        .map(|mut rep| {
                            crate::gui::data::restore_fov_grid(&mut rep);
                            compute_local_session_insights(&rep, fallback_sens, grip_key, lang)
                        });
                    rating_state.insights_cache.insert(key.clone(), computed);
                }
                keys.push(key);
            }
            let ins_refs: Vec<&LocalSessionInsights> = keys
                .iter()
                .filter_map(|k| {
                    rating_state
                        .insights_cache
                        .get(k)
                        .and_then(|opt| opt.as_ref())
                })
                .collect();
            aggregate_period_insights(&ins_refs, lang).map(|agg_ins| {
                let n = matched.len();
                // 实际参与六维聚合的完整采集局数（缺帧 / 回填 / 损坏局已在缓存阶段被剔除）
                let evaluated = ins_refs.len();
                let skipped = n.saturating_sub(evaluated);
                let avg_score = matched.iter().map(|s| s.official_score as f64).sum::<f64>()
                    / n as f64;
                let best_score = matched
                    .iter()
                    .map(|s| s.official_score)
                    .fold(f32::NEG_INFINITY, f32::max);
                let avg_acc = matched.iter().map(|s| s.accuracy_pct as f64).sum::<f64>()
                    / n as f64;
                let total_kills: u64 = matched.iter().map(|s| s.kills_total as u64).sum();
                let total_dur: f64 = matched.iter().map(|s| s.duration_sec.max(0.0)).sum();
                let range_str = match resolve_rating_date_range(
                    rating_state.scope,
                    &rating_state.custom_start,
                    &rating_state.custom_end,
                    today_days,
                ) {
                    Some((d0, d1)) if d0 == d1 => format_day_key(d0),
                    Some((d0, d1)) => format!("{} ~ {}", format_day_key(d0), format_day_key(d1)),
                    None => {
                        let min_day = matched
                            .iter()
                            .map(|s| s.date_day.as_str())
                            .filter(|d| !d.is_empty())
                            .min();
                        let max_day = matched
                            .iter()
                            .map(|s| s.date_day.as_str())
                            .filter(|d| !d.is_empty())
                            .max();
                        match (min_day, max_day) {
                            (Some(a), Some(b)) if a != b => format!("{} ({} ~ {})", tr(lang, "全部时间", "All Time"), a, b),
                            (Some(a), _) => format!("{} ({})", tr(lang, "全部时间", "All Time"), a),
                            _ => tr(lang, "全部时间", "All Time").to_string(),
                        }
                    }
                };
                let title = rating_state
                    .selected_scenario
                    .clone()
                    .unwrap_or_else(|| tr(lang, "全部训练项目 · 周期综合评估", "All Scenarios · Period Rating").to_string());
                let desc = if skipped > 0 {
                    match lang {
                        UiLang::Zh => format!(
                            "统计范围：{} · 评估 {} 局完整采集（另跳过 {} 局缺帧/回填/损坏），绝不写入 AI 导出包。",
                            range_str, evaluated, skipped
                        ),
                        UiLang::En => format!(
                            "Period: {} · {} complete runs evaluated ({} incomplete/backfilled skipped); excluded from AI Coach JSON.",
                            range_str, evaluated, skipped
                        ),
                    }
                } else {
                    match lang {
                        UiLang::Zh => format!(
                            "统计范围：{} · 聚合 {} 局完整遥测对局，绝不写入 AI 导出包。",
                            range_str, evaluated
                        ),
                        UiLang::En => format!(
                            "Period: {} · Aggregated across {} complete runs; excluded from AI Coach JSON.",
                            range_str, evaluated
                        ),
                    }
                };
                let pills = vec![
                    (
                        match lang {
                            UiLang::Zh => format!("评估 {}{}", evaluated, run_unit),
                            UiLang::En => format!("{} evaluated", evaluated),
                        },
                        palette::accent(),
                    ),
                    (
                        match lang {
                            UiLang::Zh => format!("均分 {:.1} / 最高 {:.1}", avg_score, best_score),
                            UiLang::En => format!("Avg {:.1} / Best {:.1}", avg_score, best_score),
                        },
                        palette::GOLD,
                    ),
                    (
                        match lang {
                            UiLang::Zh => format!("均命中 {:.1}%", avg_acc),
                            UiLang::En => format!("Avg Acc {:.1}%", avg_acc),
                        },
                        palette::GREEN,
                    ),
                    (
                        match lang {
                            UiLang::Zh => format!("总击杀 {}", total_kills),
                            UiLang::En => format!("Kills {}", total_kills),
                        },
                        palette::chart_secondary(),
                    ),
                    (
                        match lang {
                            UiLang::Zh => format!("时长 {}", format_duration_compact(total_dur)),
                            UiLang::En => format!("Time {}", format_duration_compact(total_dur)),
                        },
                        palette::TEAL,
                    ),
                ];
                (agg_ins, RatingHeroSummary { title, desc, pills })
            })
        }
    }
}
