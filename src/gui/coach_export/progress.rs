use std::collections::{BTreeMap, HashMap};

use super::{
    AiTrainingPrescription, AnalyzedRecord, CoachSessionStatus, CoachStateFile, ExportedRecord,
    PrescribedItemProgress,
};
use crate::gui::data::{normalize_scenario_key, SessionSummaryEntry};

/// A queue key can select only one source. Collapse repeated scans, preferring the
/// most recently modified summary and breaking ties independently of scan order.
pub(super) fn unique_sessions(sessions: &[SessionSummaryEntry]) -> Vec<&SessionSummaryEntry> {
    let mut slots = HashMap::with_capacity(sessions.len());
    let mut rows: Vec<&SessionSummaryEntry> = Vec::with_capacity(sessions.len());
    for s in sessions {
        let slot = slots
            .entry((&s.date_day, &s.file_name))
            .or_insert(rows.len());
        if let Some(old) = rows.get_mut(*slot) {
            if (s.modified_epoch_secs, s.epoch_ms, &s.path)
                > (old.modified_epoch_secs, old.epoch_ms, &old.path)
            {
                *old = s;
            }
        } else {
            rows.push(s);
        }
    }
    rows
}

/// 基于处方开出时间之后的新对局，自动计算每个处方场景的打卡完成进度
pub fn evaluate_prescription_progress(
    rx: &AiTrainingPrescription,
    sessions: &[SessionSummaryEntry],
) -> Vec<PrescribedItemProgress> {
    let fallback_day = if rx.created_at_epoch_ms == 0 {
        rx.created_at.get(..10).filter(|s| is_day_key(s))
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
    for s in unique_sessions(sessions) {
        if s.is_synthetic
            || s.is_empty_run
            || s.is_backfill
            || s.is_incomplete
            || s.had_pause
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
        runs.sort_by(|a, b| {
            a.epoch_ms
                .cmp(&b.epoch_ms)
                .then_with(|| a.path.cmp(&b.path))
        });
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
            let completed_runs = u32::try_from(count).unwrap_or(u32::MAX);
            let progress = PrescribedItemProgress {
                completed_runs,
                target_runs: item.target_runs,
                is_done: item.target_runs > 0 && completed_runs >= item.target_runs,
                best_score: assigned
                    .iter()
                    .filter(|s| s.score_known && s.official_score.is_finite())
                    .map(|s| s.official_score)
                    .reduce(f32::max),
                avg_accuracy_pct: (count > 0
                    && assigned
                        .iter()
                        .all(|s| (0.0..=100.0).contains(&s.accuracy_pct)))
                .then(|| {
                    (assigned
                        .iter()
                        .map(|s| f64::from(s.accuracy_pct))
                        .sum::<f64>()
                        / count as f64) as f32
                }),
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

pub(super) fn is_day_key(day: &str) -> bool {
    day.len() == 10
        && day.bytes().enumerate().all(|(i, c)| match i {
            4 | 7 => c == b'-',
            _ => c.is_ascii_digit(),
        })
}

/// 带日期的历史路径只能匹配同一天。只有未记录日期的旧键可以按文件名回退。
pub(super) fn ledger_key_parts(key: &str) -> (&str, &str) {
    let mut parts = key.trim().rsplit(['/', '\\']);
    let name = parts.next().unwrap_or_default();
    let day = parts.next().unwrap_or_default();
    (if is_day_key(day) { day } else { "" }, name)
}

pub(super) struct LedgerLookup<'a, T> {
    exact: &'a BTreeMap<String, T>,
    by_session: BTreeMap<(&'a str, &'a str), &'a T>,
}

impl<'a, T> LedgerLookup<'a, T> {
    pub(super) fn new(exact: &'a BTreeMap<String, T>) -> Self {
        let mut by_session = BTreeMap::new();
        for (key, value) in exact {
            by_session.entry(ledger_key_parts(key)).or_insert(value);
        }
        Self { exact, by_session }
    }

    pub(super) fn get(&self, canonical: &str) -> Option<&'a T> {
        let (day, name) = ledger_key_parts(canonical);
        self.exact
            .get(canonical)
            .or_else(|| self.by_session.get(&(day, name)).copied())
            .or_else(|| self.exact.get(name))
            .or_else(|| self.by_session.get(&("", name)).copied())
    }
}

pub(super) struct CoachSessionIndex<'a> {
    analyzed: LedgerLookup<'a, AnalyzedRecord>,
    exported: LedgerLookup<'a, ExportedRecord>,
}

impl<'a> CoachSessionIndex<'a> {
    pub(super) fn new(state: &'a CoachStateFile) -> Self {
        Self {
            analyzed: LedgerLookup::new(&state.analyzed),
            exported: LedgerLookup::new(&state.exported),
        }
    }

    /// Analyzed outranks exported; return the same record for the row's note.
    pub(super) fn status_and_note(
        &self,
        entry: &SessionSummaryEntry,
    ) -> (CoachSessionStatus, Option<&'a AnalyzedRecord>) {
        let key = canonical_session_key(entry);
        if let Some(record) = self.analyzed.get(&key) {
            (CoachSessionStatus::Analyzed, Some(record))
        } else if self.exported.get(&key).is_some() {
            (CoachSessionStatus::Exported, None)
        } else {
            (CoachSessionStatus::NotExported, None)
        }
    }

    pub(super) fn status(&self, entry: &SessionSummaryEntry) -> CoachSessionStatus {
        self.status_and_note(entry).0
    }

    pub(super) fn is_pending(&self, entry: &SessionSummaryEntry) -> bool {
        !entry.is_incomplete
            && !entry.had_pause
            && self.status(entry) == CoachSessionStatus::NotExported
    }
}
