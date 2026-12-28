//! 评分页结果模型：只读单局和周期聚合，评分缓存留在页面状态，不参与教练导出。
use super::*;

use crate::gui::rating_engine::{History, ANCHOR_VERSION, HALF_LIFE_DAYS, MODEL_VERSION};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

#[derive(Debug, PartialEq, Eq)]
struct CacheKey {
    generation: u64,
    directory: PathBuf,
    scope: RatingTimeScope,
    range: Option<(i64, i64)>,
    scenario: Option<String>,
    files: Vec<(PathBuf, u64, u64)>,
    grip: String,
    anchor_version: u16,
    model_version: u16,
}

#[derive(Debug)]
struct Period {
    view: RatingViewModel,
    // Legacy diagnostics supply only motion self-check and mode labels for periods.
    diagnostics: [Option<LocalSessionInsights>; 2],
    count: usize,
    score_sum: f64,
    best_score: f32,
    accuracy_sum: f64,
    total_kills: u64,
    total_duration: f64,
}

#[derive(Debug)]
pub(super) struct Job {
    key: Arc<CacheKey>,
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Period>,
    result: Option<Period>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Job {
    fn start(key: CacheKey) -> Self {
        let key = Arc::new(key);
        let (tx, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let job = Self {
            key: key.clone(),
            cancel: cancel.clone(),
            receiver,
            result: None,
        };
        std::thread::spawn(move || {
            let cancelled = || cancel.load(Ordering::Relaxed);
            let mut history = History::default();
            let mut diagnostics = [Vec::new(), Vec::new()];
            let mut score_sum = 0.;
            let mut best_score = f32::NEG_INFINITY;
            let mut accuracy_sum = 0.;
            let mut total_kills = 0;
            let mut total_duration = 0.;
            let mut seen = std::collections::BTreeSet::new();
            for (path, _, epoch) in &key.files {
                if cancelled() {
                    return;
                }
                let Some(mut rep) = fs::read(path)
                    .ok()
                    .and_then(|raw| serde_json::from_slice::<AiCoachSessionReport>(&raw).ok())
                    .filter(is_rating_eligible_report)
                else {
                    continue;
                };
                let meta = &rep.session_meta;
                if crate::gui::data::parse_timestamp_utc_to_epoch_ms(&meta.timestamp_utc)
                    != Some(*epoch)
                    || key
                        .scenario
                        .as_ref()
                        .is_some_and(|s| s.trim() != meta.scenario_name.trim())
                    || !seen.insert((*epoch, meta.scenario_hash.trim().to_owned()))
                {
                    continue;
                }
                history.push(&rep);
                let Some(day) =
                    parse_ymd_days(&crate::gui::data::format_epoch_ms_date_local(*epoch))
                else {
                    continue;
                };
                if key.range.is_some_and(|(lo, hi)| day < lo || day > hi) {
                    continue;
                }
                let official = meta.integrity_check.official_score;
                score_sum += f64::from(official);
                best_score = best_score.max(official);
                accuracy_sum += f64::from(rep.overall_summary.accuracy_pct);
                total_kills += u64::from(rep.overall_summary.kills_total);
                total_duration += meta.duration_sec;
                crate::gui::data::restore_fov_grid(&mut rep);
                for (runs, lang) in diagnostics.iter_mut().zip([UiLang::Zh, UiLang::En]) {
                    runs.push(compute_local_session_insights(&rep, None, &key.grip, lang));
                }
            }
            let count = diagnostics[0].len();
            let aggregate = |runs: &[LocalSessionInsights], lang| {
                aggregate_period_insights(&runs.iter().collect::<Vec<_>>(), lang)
            };
            let diagnostics = [
                aggregate(&diagnostics[0], UiLang::Zh),
                aggregate(&diagnostics[1], UiLang::En),
            ];
            if let Some(view) = history.evaluate(key.range, HALF_LIFE_DAYS, cancelled) {
                let _ = tx.send(Period {
                    view,
                    diagnostics,
                    count,
                    score_sum,
                    best_score,
                    accuracy_sum,
                    total_kills,
                    total_duration,
                });
            }
        });
        job
    }
}

pub(super) struct RatingInputs<'a> {
    pub(super) current_report: Option<&'a AiCoachSessionReport>,
    pub(super) single_insights: Option<LocalSessionInsights>,
    pub(super) sessions: &'a [SessionSummaryEntry],
    pub(super) directory: &'a Path,
    pub(super) grip_key: &'a str,
    pub(super) today_days: i64,
}

pub(super) fn resolve_results(
    lang: UiLang,
    rating_state: &mut RatingUiState,
    inputs: RatingInputs<'_>,
) -> Option<(LocalSessionInsights, RatingHeroSummary, RatingViewModel)> {
    let RatingInputs {
        current_report,
        single_insights,
        sessions,
        directory,
        grip_key,
        today_days,
    } = inputs;
    let run_unit = tr(lang, "局", " runs");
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
                    RatingViewModel::single(rep),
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
            rating_state.job = None;
            None
        } else {
            let range = resolve_rating_date_range(
                rating_state.scope,
                &rating_state.custom_start,
                &rating_state.custom_end,
                today_days,
            );
            let scenario = rating_state.selected_scenario.as_deref();
            let candidates = || {
                sessions
                    .iter()
                    .filter(|s| is_rating_eligible_summary(s))
                    .filter(|s| scenario.is_none_or(|name| s.scenario_name.trim() == name.trim()))
                    .filter(|s| {
                        range.is_none_or(|(lo, hi)| {
                            parse_ymd_days(&s.date_day).is_some_and(|d| d >= lo - 90 && d <= hi)
                        })
                    })
            };
            let fresh = rating_state.job.as_ref().is_some_and(|job| {
                let key = &job.key;
                key.generation == rating_state.generation
                    && key.directory == directory
                    && key.scope == rating_state.scope
                    && key.range == range
                    && key.scenario.as_deref() == scenario
                    && key.grip == grip_key
                    && key.anchor_version == ANCHOR_VERSION
                    && key.model_version == MODEL_VERSION
                    && key
                        .files
                        .iter()
                        .map(|(p, v, t)| (p, *v, *t))
                        .eq(candidates().map(|s| (&s.path, s.modified_epoch_secs, s.epoch_ms)))
            });
            if !fresh {
                rating_state.job = Some(Job::start(CacheKey {
                    generation: rating_state.generation,
                    directory: directory.to_owned(),
                    scope: rating_state.scope,
                    range,
                    scenario: rating_state.selected_scenario.clone(),
                    grip: grip_key.to_owned(),
                    files: candidates()
                        .map(|s| (s.path.clone(), s.modified_epoch_secs, s.epoch_ms))
                        .collect(),
                    anchor_version: ANCHOR_VERSION,
                    model_version: MODEL_VERSION,
                }));
            }
            let job = rating_state.job.as_mut()?;
            if job.result.is_none() {
                match job.receiver.try_recv() {
                    Ok(result) => job.result = Some(result),
                    Err(mpsc::TryRecvError::Empty) => return None,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        rating_state.job = None;
                        return None;
                    }
                }
            }
            let period = job.result.as_ref()?;
            let agg_ins = period.diagnostics[usize::from(lang == UiLang::En)].clone()?;
            let evaluated = period.count;
            let skipped = matched.len().saturating_sub(evaluated);
            let avg_score = period.score_sum / evaluated as f64;
            let best_score = period.best_score;
            let avg_acc = period.accuracy_sum / evaluated as f64;
            let total_kills = period.total_kills;
            let total_dur = period.total_duration;
            let range_str = match range {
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
                        (Some(a), Some(b)) if a != b => {
                            format!("{} ({} ~ {})", tr(lang, "全部时间", "All Time"), a, b)
                        }
                        (Some(a), _) => format!("{} ({})", tr(lang, "全部时间", "All Time"), a),
                        _ => tr(lang, "全部时间", "All Time").to_string(),
                    }
                }
            };
            let title = rating_state.selected_scenario.clone().unwrap_or_else(|| {
                tr(
                    lang,
                    "全部训练项目 · 周期综合评估",
                    "All Scenarios · Period Rating",
                )
                .to_string()
            });
            let desc = if skipped > 0 {
                match lang {
                        UiLang::Zh => format!(
                            "统计范围：{} · 评估 {} 局完整采集（另跳过 {} 局重复或不完整记录），绝不写入 AI 导出包。",
                            range_str, evaluated, skipped
                        ),
                        UiLang::En => format!(
                            "Period: {} · {} complete runs evaluated ({} duplicate/incomplete skipped); excluded from AI Coach JSON.",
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
            Some((
                agg_ins,
                RatingHeroSummary { title, desc, pills },
                period.view.clone(),
            ))
        }
    }
}
pub(super) fn pending(state: &RatingUiState) -> bool {
    state.job.as_ref().is_some_and(|j| j.result.is_none())
}

#[cfg(test)]
#[test]
fn rating_engine_cache_reuses_language_and_cancels_replaced_work() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-rating-cache-").unwrap();
    let mut entry = crate::gui::pages::mk_day_entry("2026-11-28");
    entry.path = dir.path().join("missing.json");
    let mut state = RatingUiState {
        scope: RatingTimeScope::AllTime,
        ..Default::default()
    };
    let update = |state: &mut RatingUiState, entry: &SessionSummaryEntry, lang| {
        let _ = resolve_results(
            lang,
            state,
            RatingInputs {
                current_report: None,
                single_insights: None,
                sessions: std::slice::from_ref(entry),
                directory: dir.path(),
                grip_key: "palm",
                today_days: parse_ymd_days("2026-11-28").unwrap(),
            },
        );
        state.job.as_ref().unwrap().cancel.clone()
    };
    let first = update(&mut state, &entry, UiLang::Zh);
    assert!(Arc::ptr_eq(&first, &update(&mut state, &entry, UiLang::En)));
    entry.modified_epoch_secs += 1;
    let second = update(&mut state, &entry, UiLang::En);
    assert!(first.load(Ordering::Relaxed));
    state.selected_scenario = Some(entry.scenario_name.clone());
    let third = update(&mut state, &entry, UiLang::En);
    assert!(second.load(Ordering::Relaxed));
    state.scope = RatingTimeScope::Week;
    let fourth = update(&mut state, &entry, UiLang::En);
    assert!(third.load(Ordering::Relaxed));
    state.clear_cache();
    assert!(fourth.load(Ordering::Relaxed));
    assert!(state.job.is_none());
    assert_eq!(state.generation, 1);
}
