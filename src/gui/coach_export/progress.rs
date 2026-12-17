use std::collections::BTreeMap;

use super::{
    AiTrainingPrescription, AnalyzedRecord, CoachSessionStatus, CoachStateFile, ExportedRecord,
    PrescribedItemProgress,
};
use crate::gui::data::{normalize_scenario_key, SessionSummaryEntry};

/// 基于处方开出时间之后的新对局，自动计算每个处方场景的打卡完成进度
pub fn evaluate_prescription_progress(
    rx: &AiTrainingPrescription,
    sessions: &[SessionSummaryEntry],
) -> Vec<PrescribedItemProgress> {
    let fallback_day = if rx.created_at_epoch_ms == 0 {
        rx.created_at.get(..10).filter(|s| s.is_ascii())
    } else {
        None
    };

    // 同一场景可以分几段练习。按实际开局顺序分配，同一局不能重复打卡；
    // 最后一段保留超额练习，兼容原有单项统计。目标文本只作提示，不解析为判分规则。
    let keys: Vec<_> = rx
        .items
        .iter()
        .map(|item| normalize_scenario_key(&item.scenario_name))
        .collect();
    let mut by_scenario: BTreeMap<String, Vec<&SessionSummaryEntry>> = BTreeMap::new();
    for s in sessions {
        if s.is_synthetic
            || s.is_empty_run
            || s.is_backfill
            || s.is_incomplete
            || s.epoch_ms < rx.created_at_epoch_ms
            || fallback_day.is_some_and(|day| s.date_day.as_str() < day)
        {
            continue;
        }
        let key = normalize_scenario_key(&s.scenario_name);
        if !key.is_empty() && keys.contains(&key) {
            by_scenario.entry(key).or_default().push(s);
        }
    }
    for runs in by_scenario.values_mut() {
        runs.sort_by_key(|s| s.epoch_ms);
    }

    rx.items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let key = &keys[i];
            let runs = by_scenario.entry(key.clone()).or_default();
            let count = if keys[i + 1..].contains(key) {
                runs.len().min(item.target_runs as usize)
            } else {
                runs.len()
            };
            let assigned = &runs[..count];
            let completed_runs = count as u32;
            let progress = PrescribedItemProgress {
                completed_runs,
                target_runs: item.target_runs,
                is_done: item.target_runs > 0 && completed_runs >= item.target_runs,
                best_score: assigned.iter().map(|s| s.official_score).reduce(f32::max),
                avg_accuracy_pct: (count > 0)
                    .then(|| assigned.iter().map(|s| s.accuracy_pct).sum::<f32>() / count as f32),
                latest_session_path: assigned.last().map(|s| s.path.clone()),
            };
            runs.drain(..count);
            progress
        })
        .collect()
}

pub(super) fn normalize_key(key: &str) -> String {
    key.trim().replace('\\', "/")
}

/// 生成对局的规范唯一索引键（优先使用 `"YYYY-MM-DD/filename.json"`）
pub fn canonical_session_key(entry: &SessionSummaryEntry) -> String {
    if !entry.date_day.is_empty() {
        format!("{}/{}", entry.date_day, entry.file_name)
    } else {
        entry.file_name.clone()
    }
}

fn map_lookup<'a, T>(map: &'a BTreeMap<String, T>, entry: &SessionSummaryEntry) -> Option<&'a T> {
    let canon = canonical_session_key(entry);
    if let Some(v) = map.get(&canon) {
        return Some(v);
    }
    if let Some(v) = map.get(&entry.file_name) {
        return Some(v);
    }
    // 容错：兼容 Agent 写入相对路径（如 `exported_sessions/2026-11-28/foo.json`）或仅带文件尾缀的键
    let suffix = format!("/{}", entry.file_name);
    for (k, v) in map {
        let nk = normalize_key(k);
        if nk == canon || nk == entry.file_name || nk.ends_with(&suffix) {
            return Some(v);
        }
    }
    None
}

/// 查询某局当前的分析记录（若已被本地 Agent 标记分析）
pub fn lookup_analyzed_record<'a>(
    state: &'a CoachStateFile,
    entry: &SessionSummaryEntry,
) -> Option<&'a AnalyzedRecord> {
    map_lookup(&state.analyzed, entry)
}

/// 查询某局的导出记录
#[allow(dead_code)]
pub fn lookup_exported_record<'a>(
    state: &'a CoachStateFile,
    entry: &SessionSummaryEntry,
) -> Option<&'a ExportedRecord> {
    map_lookup(&state.exported, entry)
}

/// 判定单局在「未导出 / 已导出 / 已分析」三态中的当前状态
pub fn resolve_session_status(
    state: &CoachStateFile,
    entry: &SessionSummaryEntry,
) -> CoachSessionStatus {
    if lookup_analyzed_record(state, entry).is_some() {
        CoachSessionStatus::Analyzed
    } else if map_lookup(&state.exported, entry).is_some() {
        CoachSessionStatus::Exported
    } else {
        CoachSessionStatus::NotExported
    }
}

/// 收集全部「未被导出且未被本地 Agent 分析过」的对局列表（自动排除逐帧不完整残局）
pub fn collect_unexported_and_unanalyzed<'a>(
    sessions: &'a [SessionSummaryEntry],
    state: &CoachStateFile,
    exclude_synthetic_empty: bool,
) -> Vec<&'a SessionSummaryEntry> {
    sessions
        .iter()
        .filter(|entry| {
            if entry.is_incomplete {
                return false;
            }
            if exclude_synthetic_empty && (entry.is_synthetic || entry.is_empty_run) {
                return false;
            }
            resolve_session_status(state, entry) == CoachSessionStatus::NotExported
        })
        .collect()
}
