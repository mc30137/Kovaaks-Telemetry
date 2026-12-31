//! 声明式训练目标：使用已扫描的轻量历史证据；只有本地 Rust 引擎判定达成。
//! Python/MCP 只管理定义与查询持久化结果，不运行模型提供的代码。
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use crate::gui::{
    coach_workspace::lock_document,
    data::{parse_timestamp_utc_to_epoch_ms, SessionSummaryEntry},
    settings::ai_coach_dir_for_save_dir,
    storage_panel::{check_storage_dir, check_storage_file},
};

use super::canonical_session_key;

pub(super) const FILE_NAME: &str = "state/training_goals.json";
const MAX_ACTIVE: usize = 32;
const MAX_WINDOW: u32 = 100;
const MAX_REQUIRED: u32 = 10_000;
const MAX_EPOCH: u64 = 253_402_300_799_999;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct GoalEvidence {
    pub(crate) eligible: bool,
    pub(crate) score: Option<f64>,
    pub(crate) accuracy_pct: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Count,
    Consecutive,
    RollingMean,
    RollingCount,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Metric {
    Score,
    AccuracyPct,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Op {
    Gt,
    Ge,
    Lt,
    Le,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Status {
    Active,
    Completed,
    Cancelled,
    Archived,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Condition {
    pub(super) metric: Metric,
    pub(super) op: Op,
    pub(super) threshold: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rule {
    pub(super) kind: Kind,
    pub(super) required: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) window: Option<u32>,
    /// 外层任一组合成立，内层每个条件均成立；空集合只用于累计有效局数。
    #[serde(default)]
    pub(super) any_of: Vec<Vec<Condition>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Definition {
    pub(super) name: String,
    #[serde(default)]
    pub(super) reason: String,
    #[serde(default)]
    pub(super) action_cue: String,
    pub(super) scenarios: Vec<String>,
    pub(super) start_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) end_at_ms: Option<u64>,
    pub(super) rule: Rule,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Progress {
    pub(super) evaluated_at_ms: u64,
    pub(super) eligible: u32,
    pub(super) excluded: u32,
    pub(super) unknown_time: u32,
    pub(super) missing_metric: u32,
    pub(super) matched: u32,
    pub(super) current: u32,
    pub(super) window_seen: u32,
    pub(super) mean_score: Option<f64>,
    pub(super) mean_accuracy_pct: Option<f64>,
    pub(super) deadline_passed: bool,
    pub(super) achieved_at_ms: Option<u64>,
    pub(super) evidence_key: Option<String>,
    pub(super) evidence_score: Option<f64>,
    pub(super) evidence_accuracy_pct: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Goal {
    pub(super) id: String,
    pub(super) revision: u32,
    pub(super) created_at_ms: u64,
    pub(super) status: Status,
    pub(super) definition: Definition,
    #[serde(default)]
    pub(super) progress: Option<Progress>,
    #[serde(default)]
    pub(super) ended_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Ledger {
    schema_version: u32,
    pub(super) goals: Vec<Goal>,
}

fn scenario_key(name: &str) -> String {
    name.trim().to_lowercase()
}

impl Definition {
    fn validate(&self) -> bool {
        let unique: BTreeSet<_> = self.scenarios.iter().map(|s| scenario_key(s)).collect();
        let rule = &self.rule;
        let groups_ok = rule.any_of.len() <= 8
            && rule.any_of.iter().all(|g| {
                !g.is_empty()
                    && g.len() <= 8
                    && g.iter().all(|c| {
                        c.threshold.is_finite()
                            && (c.metric != Metric::AccuracyPct
                                || (0.0..=100.0).contains(&c.threshold))
                            && (c.metric != Metric::Score
                                || c.threshold.abs() <= f64::from(f32::MAX))
                    })
            });
        !self.name.trim().is_empty()
            && self.name.chars().count() <= 120
            && self.reason.chars().count() <= 1000
            && self.action_cue.chars().count() <= 300
            && !unique.is_empty()
            && unique.len() == self.scenarios.len()
            && unique.len() <= 8
            && self
                .scenarios
                .iter()
                .all(|s| !s.trim().is_empty() && s.chars().count() <= 256)
            && (1..=MAX_EPOCH).contains(&self.start_at_ms)
            && self
                .end_at_ms
                .is_none_or(|end| end >= self.start_at_ms && end <= MAX_EPOCH)
            && groups_ok
            && (1..=MAX_REQUIRED).contains(&rule.required)
            && match rule.kind {
                Kind::Count => rule.window.is_none(),
                Kind::Consecutive => rule.window.is_none() && !rule.any_of.is_empty(),
                Kind::RollingMean => {
                    rule.required == 1
                        && !rule.any_of.is_empty()
                        && rule.window.is_some_and(|w| (1..=MAX_WINDOW).contains(&w))
                }
                Kind::RollingCount => {
                    !rule.any_of.is_empty()
                        && rule
                            .window
                            .is_some_and(|w| (rule.required..=MAX_WINDOW).contains(&w))
                }
            }
    }

    fn includes_time(&self, epoch: u64, now: u64) -> bool {
        epoch >= self.start_at_ms && epoch <= now && self.end_at_ms.is_none_or(|end| epoch <= end)
    }
}
impl Progress {
    fn valid(&self) -> bool {
        (1..=MAX_EPOCH).contains(&self.evaluated_at_ms)
            && self.matched <= self.eligible
            && self.current <= self.eligible
            && self.missing_metric <= self.eligible
            && self.window_seen <= MAX_WINDOW.min(self.eligible)
            && self
                .mean_score
                .is_none_or(|v| v.is_finite() && v.abs() <= f64::from(f32::MAX))
            && self
                .mean_accuracy_pct
                .is_none_or(|v| (0.0..=100.0).contains(&v))
            && self
                .evidence_score
                .is_none_or(|v| v.is_finite() && v.abs() <= f64::from(f32::MAX))
            && self
                .evidence_accuracy_pct
                .is_none_or(|v| (0.0..=100.0).contains(&v))
            && match (self.achieved_at_ms, &self.evidence_key) {
                (None, None) => {
                    self.evidence_score.is_none() && self.evidence_accuracy_pct.is_none()
                }
                (Some(t), Some(key)) => {
                    (1..=self.evaluated_at_ms).contains(&t)
                        && !key.trim().is_empty()
                        && key.chars().count() <= 4096
                }
                _ => false,
            }
    }
}

impl Ledger {
    fn validate(&self) -> bool {
        let mut seen = BTreeSet::new();
        let mut active = BTreeSet::new();
        let latest = self
            .goals
            .iter()
            .fold(BTreeMap::<&str, u32>::new(), |mut map, g| {
                map.entry(g.id.as_str())
                    .and_modify(|r| *r = (*r).max(g.revision))
                    .or_insert(g.revision);
                map
            });
        self.schema_version == 1
            && self.goals.iter().all(|g| {
                g.id.len() == 32
                    && g.id
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    && g.revision > 0
                    && (1..=MAX_EPOCH).contains(&g.created_at_ms)
                    && g.ended_at_ms.is_none_or(|t| (1..=MAX_EPOCH).contains(&t))
                    && g.progress.as_ref().is_none_or(Progress::valid)
                    && g.definition.validate()
                    && seen.insert((&g.id, g.revision))
                    && (g.status != Status::Active
                        || (latest.get(g.id.as_str()) == Some(&g.revision) && active.insert(&g.id)))
                    && (g.status != Status::Completed
                        || g.progress.as_ref().is_some_and(|p| {
                            p.achieved_at_ms
                                .is_some_and(|t| g.definition.includes_time(t, p.evaluated_at_ms))
                                && p.current >= g.definition.rule.required
                        }))
                    && (g.status != Status::Active
                        || (g.ended_at_ms.is_none()
                            && g.progress
                                .as_ref()
                                .is_none_or(|p| p.achieved_at_ms.is_none())))
                    && (g.status == Status::Active || g.ended_at_ms.is_some())
            })
            && active.len() <= MAX_ACTIVE
    }
}

fn parse_ledger(bytes: &[u8]) -> Result<Ledger, String> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let ledger: Ledger =
        serde_json::from_slice(bytes).map_err(|e| format!("训练目标账本格式异常: {e}"))?;
    if !ledger.validate() {
        return Err("训练目标账本包含非法规则或未知版本；保留原文件".into());
    }
    Ok(ledger)
}

#[derive(Debug, Clone)]
struct Run<'a> {
    key: String,
    scenario: String,
    hash: &'a str,
    synthetic: bool,
    epoch: u64,
    evidence: GoalEvidence,
}

fn runs_from_summaries(sessions: &[SessionSummaryEntry]) -> Vec<Run<'_>> {
    // Keep same-time conflicts for evaluate(), which excludes contradictory evidence.
    let mut newest = BTreeMap::new();
    for s in sessions {
        let revision = (s.modified_epoch_secs, s.epoch_ms);
        let slot = newest
            .entry((&s.date_day, &s.file_name))
            .or_insert(revision);
        *slot = (*slot).max(revision);
    }
    let mut runs: Vec<_> = sessions
        .iter()
        .filter(|s| {
            newest.get(&(&s.date_day, &s.file_name)) == Some(&(s.modified_epoch_secs, s.epoch_ms))
        })
        .map(|s| Run {
            key: canonical_session_key(s),
            scenario: scenario_key(&s.scenario_name),
            hash: &s.scenario_hash,
            synthetic: s.is_synthetic,
            epoch: parse_timestamp_utc_to_epoch_ms(&s.timestamp_utc).unwrap_or(0),
            evidence: s.goal_evidence.unwrap_or(GoalEvidence {
                eligible: false,
                score: None,
                accuracy_pct: None,
            }),
        })
        .collect();
    runs.sort_unstable_by(|a, b| {
        a.epoch
            .cmp(&b.epoch)
            .then_with(|| a.scenario.cmp(&b.scenario))
            .then_with(|| a.key.cmp(&b.key))
    });
    runs
}

#[derive(Clone, Copy, Default)]
struct Values {
    score: Option<f64>,
    accuracy_pct: Option<f64>,
}
impl From<GoalEvidence> for Values {
    fn from(e: GoalEvidence) -> Self {
        Self {
            score: e.score.filter(|v| v.abs() <= f64::from(f32::MAX)),
            accuracy_pct: e.accuracy_pct.filter(|v| (0.0..=100.0).contains(v)),
        }
    }
}
impl Values {
    fn metric(self, metric: Metric) -> Option<f64> {
        match metric {
            Metric::Score => self.score,
            Metric::AccuracyPct => self.accuracy_pct,
        }
    }
}

fn matches(groups: &[Vec<Condition>], value: Values) -> bool {
    groups.is_empty()
        || groups.iter().any(|g| {
            g.iter().all(|c| {
                value.metric(c.metric).is_some_and(|v| match c.op {
                    Op::Gt => v > c.threshold,
                    Op::Ge => v >= c.threshold,
                    Op::Lt => v < c.threshold,
                    Op::Le => v <= c.threshold,
                })
            })
        })
}
fn missing(groups: &[Vec<Condition>], value: Values) -> bool {
    !groups.is_empty()
        && !groups
            .iter()
            .any(|g| g.iter().all(|c| value.metric(c.metric).is_some()))
}

#[derive(Default)]
struct Window {
    rows: VecDeque<(Values, bool)>,
    score_n: usize,
    accuracy_n: usize,
    matching: u32,
}
impl Window {
    fn push(&mut self, value: Values, matched: bool, size: usize) {
        if self.rows.len() == size {
            if let Some((old, yes)) = self.rows.pop_front() {
                if old.score.is_some() {
                    self.score_n -= 1;
                }
                if old.accuracy_pct.is_some() {
                    self.accuracy_n -= 1;
                }
                self.matching -= u32::from(yes);
            }
        }
        if value.score.is_some() {
            self.score_n += 1;
        }
        if value.accuracy_pct.is_some() {
            self.accuracy_n += 1;
        }
        self.matching += u32::from(matched);
        self.rows.push_back((value, matched));
    }
    fn means(&self) -> Values {
        // Recalculate sums from at most 100 actual values, avoiding subtraction drift and
        // cancellation at exact threshold boundaries. Full availability per metric is required.
        let n = self.rows.len();
        Values {
            score: (n > 0 && self.score_n == n)
                .then(|| self.rows.iter().filter_map(|(v, _)| v.score).sum::<f64>() / n as f64),
            accuracy_pct: (n > 0 && self.accuracy_n == n).then(|| {
                self.rows
                    .iter()
                    .filter_map(|(v, _)| v.accuracy_pct)
                    .sum::<f64>()
                    / n as f64
            }),
        }
    }
}

fn evaluate(def: &Definition, runs: &[Run<'_>], now: u64) -> Progress {
    let rule = &def.rule;
    let scenarios: BTreeSet<_> = def.scenarios.iter().map(|s| scenario_key(s)).collect();
    let mut progress = Progress {
        evaluated_at_ms: now,
        eligible: 0,
        excluded: 0,
        unknown_time: 0,
        missing_metric: 0,
        matched: 0,
        current: 0,
        window_seen: 0,
        mean_score: None,
        mean_accuracy_pct: None,
        deadline_passed: def.end_at_ms.is_some_and(|end| now > end),
        achieved_at_ms: None,
        evidence_key: None,
        evidence_score: None,
        evidence_accuracy_pct: None,
    };
    let mut window = Window::default();
    let unknown_end = runs.partition_point(|r| r.epoch == 0);
    progress.unknown_time = runs[..unknown_end]
        .iter()
        .filter(|r| !r.synthetic && scenarios.contains(&r.scenario))
        .count() as u32;
    let mut index = runs.partition_point(|r| r.epoch < def.start_at_ms);
    while index < runs.len() {
        let start = index;
        let epoch = runs[start].epoch;
        if epoch > now || def.end_at_ms.is_some_and(|end| epoch > end) {
            break;
        }
        while index < runs.len() && runs[index].epoch == epoch {
            index += 1;
        }
        let mut group = runs[start..index].iter().filter(|r| {
            !r.synthetic && scenarios.contains(&r.scenario) && def.includes_time(epoch, now)
        });
        let Some(first) = group.next() else { continue };
        // Same timestamp+scenario+hash+metrics is a copied/renamed report, count once.
        // Conflicting evidence or simultaneous different targeted scenarios cannot establish order.
        let conflict = group.any(|r| {
            r.scenario != first.scenario || r.hash != first.hash || r.evidence != first.evidence
        });
        if conflict || !first.evidence.eligible {
            progress.excluded += 1;
            if rule.kind == Kind::Consecutive {
                progress.current = 0;
            }
            continue;
        }
        progress.eligible += 1;
        let value = Values::from(first.evidence);
        let yes = matches(&rule.any_of, value);
        progress.matched += u32::from(yes);
        progress.missing_metric += u32::from(missing(&rule.any_of, value));
        let done = match rule.kind {
            Kind::Count => {
                progress.current = progress.matched;
                progress.current >= rule.required
            }
            Kind::Consecutive => {
                progress.current = if yes { progress.current + 1 } else { 0 };
                progress.current >= rule.required
            }
            Kind::RollingCount | Kind::RollingMean => {
                let size = rule.window.unwrap_or(1) as usize;
                window.push(value, yes, size);
                progress.window_seen = window.rows.len() as u32;
                if rule.kind == Kind::RollingCount {
                    progress.current = window.matching;
                    window.rows.len() == size && progress.current >= rule.required
                } else {
                    let mean = window.means();
                    progress.mean_score = mean.score;
                    progress.mean_accuracy_pct = mean.accuracy_pct;
                    let pass = window.rows.len() == size && matches(&rule.any_of, mean);
                    progress.current = u32::from(pass);
                    pass
                }
            }
        };
        // Record the earliest achievement in chronological order. Freeze the snapshot,
        // including its evidence; subsequent lower scores or deletion never revoke it.
        if done {
            progress.achieved_at_ms = Some(epoch);
            progress.evidence_key = Some(first.key.clone());
            progress.evidence_score = value.score;
            progress.evidence_accuracy_pct = value.accuracy_pct;
            break;
        }
    }
    progress
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Lightweight polling on idle only, never reads reports/replays or calculates in a live run.
/// File bytes are compared and history refresh sequence tracked, so steady state does no scan.
#[derive(Default)]
pub(super) struct Controller {
    pub(super) ledger: Option<Ledger>,
    pub(super) load_error: Option<String>,
    pub(super) action_error: Option<String>,
    path: Option<PathBuf>,
    raw: Option<Vec<u8>>,
    sequence: Option<u64>,
    last_poll: Option<Instant>,
    attempted_sequence: Option<u64>,
    next_deadline: Option<u64>,
    pub(super) show_history: bool,
}

fn check_goal_path(path: &Path) -> Result<(), String> {
    let state = path.parent().ok_or("缺少目标状态目录")?;
    let coach = state.parent().ok_or("缺少教练工作区")?;
    check_storage_dir(coach.parent().ok_or("缺少数据保存目录")?)?;
    check_storage_dir(coach)?;
    check_storage_dir(state)?;
    check_storage_file(path)
}

impl Controller {
    pub(super) fn poll(
        &mut self,
        save_dir: &Path,
        sessions: &[SessionSummaryEntry],
        sequence: u64,
    ) {
        let path = ai_coach_dir_for_save_dir(save_dir).join(FILE_NAME);
        if self.path.as_ref() != Some(&path) {
            *self = Self {
                path: Some(path.clone()),
                ..Self::default()
            };
        }
        let now = now_ms();
        let deadline_due = self.next_deadline.is_some_and(|end| now > end);
        if self.attempted_sequence == Some(sequence)
            && self
                .last_poll
                .is_some_and(|at| at.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        self.last_poll = Some(Instant::now());
        self.attempted_sequence = Some(sequence);
        if let Err(e) = check_goal_path(&path) {
            self.load_error = Some(e);
            return;
        }
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.ledger = None;
                self.load_error = None;
                self.raw = None;
                self.next_deadline = None;
                self.sequence = Some(sequence);
                return;
            }
            Err(e) => {
                self.load_error = Some(e.to_string());
                return;
            }
        };
        if self.load_error.is_none()
            && self.raw.as_deref() == Some(bytes.as_slice())
            && self.sequence == Some(sequence)
            && !deadline_due
        {
            return;
        }
        let result: Result<(), String> = (|| {
            // Shared lock covers read, evaluation and commit. Concurrent AI edits cannot be
            // overwritten; a busy lock causes a retry on the next poll.
            let _lock = lock_document(&path)?;
            let bytes = fs::read(&path).map_err(|e| e.to_string())?;
            let mut ledger = parse_ledger(&bytes)?;
            let mut changed = false;
            if ledger.goals.iter().any(|g| g.status == Status::Active) {
                let runs = runs_from_summaries(sessions);
                for g in ledger
                    .goals
                    .iter_mut()
                    .filter(|g| g.status == Status::Active)
                {
                    let progress = evaluate(&g.definition, &runs, now);
                    if progress.achieved_at_ms.is_some() {
                        g.status = Status::Completed;
                        g.ended_at_ms = Some(now);
                    }
                    if g.progress.as_ref() != Some(&progress) {
                        g.progress = Some(progress);
                        changed = true;
                    }
                }
            }
            self.next_deadline = ledger
                .goals
                .iter()
                .filter(|g| g.status == Status::Active)
                .filter_map(|g| g.definition.end_at_ms)
                .filter(|t| *t >= now)
                .min();
            self.raw = Some(if changed {
                if !ledger.validate() {
                    return Err("训练进度异常，已保留原目标文件".into());
                }
                let data = serde_json::to_vec_pretty(&ledger).map_err(|e| e.to_string())?;
                crate::temp_util::write_bytes_atomic(&path, &data).map_err(|e| e.to_string())?;
                data
            } else {
                bytes
            });
            self.ledger = Some(ledger);
            self.sequence = Some(sequence);
            Ok(())
        })();
        self.load_error = result.err();
    }

    pub(super) fn manage(&mut self, id: &str, revision: u32, expected: Status, action: Status) {
        self.action_error = self.try_manage(id, revision, expected, action).err();
    }

    /// Compare revision + current status under same lock: UI commands cannot overwrite a newer
    /// Agent revision or cancel a goal that was completed before the button click.
    fn try_manage(
        &mut self,
        id: &str,
        revision: u32,
        expected: Status,
        action: Status,
    ) -> Result<(), String> {
        let path = self.path.as_ref().ok_or("未初始化目标工作区")?;
        check_goal_path(path)?;
        let _lock = lock_document(path)?;
        let mut ledger = parse_ledger(&fs::read(path).map_err(|e| e.to_string())?)?;
        let g = ledger
            .goals
            .iter_mut()
            .find(|g| g.id == id && g.revision == revision && g.status == expected)
            .ok_or("目标已更新，请重新查看")?;
        if !matches!(
            (expected, action),
            (Status::Active, Status::Cancelled)
                | (
                    Status::Completed | Status::Cancelled | Status::Superseded,
                    Status::Archived
                )
        ) {
            return Err("目标状态不允许此操作".into());
        }
        g.status = action;
        if g.ended_at_ms.is_none() {
            g.ended_at_ms = Some(now_ms());
        }
        let bytes = serde_json::to_vec_pretty(&ledger).map_err(|e| e.to_string())?;
        crate::temp_util::write_bytes_atomic(path, &bytes).map_err(|e| e.to_string())?;
        // A concurrent edit to another goal may have arrived before the lock.
        // Force an evaluation on the next poll even if history did not change.
        self.raw = None;
        self.ledger = Some(ledger);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const BASE: u64 = 1_760_000_000_000;
    fn contract() -> Ledger {
        parse_ledger(include_bytes!(
            "../../../qa/fixtures/coach_goals_contract.json"
        ))
        .unwrap()
    }
    fn run(
        t: u64,
        key: &str,
        score: Option<f64>,
        accuracy: Option<f64>,
        valid: bool,
    ) -> Run<'static> {
        Run {
            key: key.into(),
            scenario: "pasu".into(),
            hash: "hash",
            synthetic: false,
            epoch: if t == 0 { 0 } else { BASE + t },
            evidence: GoalEvidence {
                eligible: valid,
                score,
                accuracy_pct: accuracy,
            },
        }
    }
    fn def(ledger: &Ledger, name: &str) -> Definition {
        ledger
            .goals
            .iter()
            .find(|g| g.definition.name == name)
            .unwrap()
            .definition
            .clone()
    }
    #[test]
    fn python_created_contract_all_seven_goal_rules() {
        let ledger = contract();
        let runs = vec![
            run(1, "a", Some(1000.0), Some(90.0), true),
            run(2, "b", Some(1150.0), Some(96.0), true),
            run(3, "c", Some(1210.0), Some(85.0), true),
            run(4, "d", Some(1120.0), Some(70.0), true),
            run(5, "e", Some(0.0), Some(0.0), true),
        ];
        for (name, at, current) in [
            ("single", 3, 1),
            ("runs", 3, 3),
            ("cumulative", 4, 3),
            ("streak", 3, 2),
            ("mean", 3, 1),
            ("m_of_n", 3, 2),
            ("and_or", 2, 1),
        ] {
            let p = evaluate(&def(&ledger, name), &runs, BASE + 10);
            assert_eq!(p.achieved_at_ms, Some(BASE + at), "{name}");
            assert_eq!(p.current, current, "{name}");
            assert!(p.valid());
        }
    }
    #[test]
    fn boundaries_missing_zero_and_rolling_window() {
        let ledger = contract();
        let partial = vec![
            run(1, "a", Some(1200.0), None, true),
            run(2, "b", Some(1300.0), None, true),
        ];
        let p = evaluate(&def(&ledger, "mean"), &partial, BASE + 10);
        assert_eq!(p.window_seen, 2);
        assert_eq!(p.achieved_at_ms, None);
        let p = evaluate(&def(&ledger, "m_of_n"), &partial, BASE + 10);
        assert_eq!(p.current, 2);
        assert_eq!(p.achieved_at_ms, None);
        let mut missing_runs = partial.clone();
        missing_runs.push(run(3, "c", None, Some(100.0), true));
        let p = evaluate(&def(&ledger, "mean"), &missing_runs, BASE + 10);
        assert_eq!(p.mean_score, None);
        assert_eq!(p.achieved_at_ms, None);
        assert_eq!(p.missing_metric, 1);
        let p = evaluate(&def(&ledger, "m_of_n"), &missing_runs, BASE + 10);
        assert_eq!(p.achieved_at_ms, Some(BASE + 3));
        let mut d = def(&ledger, "single");
        d.rule.any_of = vec![vec![Condition {
            metric: Metric::AccuracyPct,
            op: Op::Le,
            threshold: 0.0,
        }]];
        let p = evaluate(
            &d,
            &[
                run(1, "missing", Some(0.0), None, true),
                run(2, "zero", Some(0.0), Some(0.0), true),
            ],
            BASE + 10,
        );
        assert_eq!(p.achieved_at_ms, Some(BASE + 2));
        let p = evaluate(
            &def(&ledger, "single"),
            &[run(1, "exact", Some(1200.0), None, true)],
            BASE + 10,
        );
        assert_eq!(p.achieved_at_ms, None);
    }
    #[test]
    fn dedup_order_pause_unknown_time_and_deadline() {
        let ledger = contract();
        let unknown = run(0, "unknown", Some(1400.0), Some(95.0), true);
        let old = Run {
            epoch: BASE - 1,
            ..run(1, "old", Some(1400.0), Some(95.0), true)
        };
        let other = Run {
            scenario: "other".into(),
            ..run(3, "other", None, None, false)
        };
        let high = run(2, "a", Some(1200.0), Some(90.0), true);
        let dup = Run {
            key: "copy".into(),
            ..high.clone()
        };
        let pause = run(4, "pause", Some(1500.0), Some(99.0), false);
        let conflict_a = run(5, "c", Some(1200.0), Some(90.0), true);
        let conflict_b = run(5, "d", Some(1250.0), Some(90.0), true);
        let runs = vec![
            unknown,
            old,
            high,
            dup,
            other,
            pause,
            conflict_a,
            conflict_b,
            run(6, "post", Some(1300.0), Some(90.0), true),
            run(8, "future", Some(1500.0), Some(95.0), true),
        ];
        let mut rule = def(&ledger, "streak");
        rule.end_at_ms = Some(BASE + 6);
        let p = evaluate(&rule, &runs, BASE + 7);
        assert_eq!(
            (p.eligible, p.unknown_time, p.excluded, p.current),
            (2, 1, 2, 1)
        );
        assert!(p.deadline_passed);
        assert!(p.achieved_at_ms.is_none());
        let p = evaluate(&def(&ledger, "runs"), &runs, BASE + 7);
        assert_eq!(p.current, 2);
    }
    #[test]
    fn legacy_hit_counts_must_be_present_on_both_sides_before_completion() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("goal-hits-").unwrap();
        let mut goal = def(&contract(), "single");
        goal.start_at_ms = 1;
        goal.rule.any_of = vec![vec![Condition {
            metric: Metric::AccuracyPct,
            op: Op::Le,
            threshold: 1.0,
        }]];
        for (official, telemetry, expected) in [
            (None, None, None),
            (None, Some(0), None),
            (Some(0), None, None),
            (Some(0), Some(0), Some(0.0)),
            (Some(85), Some(85), Some(85.0)),
        ] {
            let mut report = serde_json::json!({
                "session_meta": {"scenario_name": "Pasu", "timestamp_utc": "2025-10-09T08:53:21Z",
                    "duration_sec": 60.0, "integrity_check": {"official_score": 1000.0,
                    "perf_file_matched": true, "official_shots_fired": 100, "telemetry_shots_fired": 100}},
                "overall_summary": {"accuracy_pct": 90.0, "kills_total": 20, "avg_ttk_ms": 500.0}
            });
            let ic = &mut report["session_meta"]["integrity_check"];
            if let Some(n) = official { ic["official_shots_hit"] = n.into(); }
            if let Some(n) = telemetry { ic["telemetry_shots_hit"] = n.into(); }
            fs::write(dir.path().join("run.json"), report.to_string()).unwrap();
            let mut sessions = Vec::new();
            crate::gui::data::scan_sessions_recursive_one_level(dir.path(), &mut sessions);
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].accuracy_pct, 90.0);
            let runs = runs_from_summaries(&sessions);
            assert_eq!(runs[0].evidence.accuracy_pct, expected);
            assert_eq!(runs[0].evidence.eligible, expected.is_some());
            let progress = evaluate(&goal, &runs, BASE + 10_000);
            assert_eq!(progress.achieved_at_ms.is_some(), expected == Some(0.0));
        }
    }
    #[test]
    fn action_error_keeps_goals_visible_across_poll_until_next_action() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("coach-goal-").unwrap();
        let path = ai_coach_dir_for_save_dir(dir.path()).join(FILE_NAME);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut ledger = contract();
        ledger.goals.truncate(1);
        let goal = &ledger.goals[0];
        fs::write(&path, serde_json::to_vec(&ledger).unwrap()).unwrap();
        let mut controller = Controller::default();
        controller.poll(dir.path(), &[], 1);
        controller.manage(
            &goal.id,
            goal.revision + 1,
            Status::Active,
            Status::Cancelled,
        );
        let message = controller.action_error.clone().unwrap();
        let assert_visible = |controller: &Controller| {
            assert!(controller.load_error.is_none());
            assert_eq!(controller.ledger.as_ref().unwrap().goals[0].id, goal.id);
            assert_eq!(controller.action_error.as_ref(), Some(&message));
        };
        assert_visible(&controller);
        for sequence in [1, 2] {
            controller.last_poll = Some(Instant::now() - Duration::from_secs(2));
            controller.poll(dir.path(), &[], sequence);
            assert_visible(&controller);
        }
        controller.manage(&goal.id, goal.revision, Status::Active, Status::Cancelled);
        assert!(controller.action_error.is_none());
    }
    #[test]
    fn persistence_completion_is_immutable_and_corrupt_versions_not_overwritten() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("coach-goal-").unwrap();
        let path = ai_coach_dir_for_save_dir(dir.path()).join(FILE_NAME);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut ledger = contract();
        let mut g = ledger.goals.remove(0);
        g.definition.start_at_ms = 1;
        ledger.goals = vec![g];
        fs::write(&path, serde_json::to_vec(&ledger).unwrap()).unwrap();
        // Use actual history light parser and deliberately contradictory precomputed percent to
        // prove the goal's measured accuracy comes from the official hit denominator.
        let root = dir.path().join("sessions");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.json"),serde_json::to_vec(&serde_json::json!({
            "session_meta":{"scenario_name":"Pasu","scenario_hash":"real","timestamp_utc":"2025-10-09T08:53:21Z","duration_sec":60.0,
                 "integrity_check":{"official_score":1300.0,"perf_file_matched":true,"official_shots_fired":100,"telemetry_shots_fired":100,
                 "official_shots_hit":85,"telemetry_shots_hit":85}},
            "overall_summary":{"accuracy_pct":12.0,"kills_total":20,"avg_ttk_ms":500.0}
        })).unwrap()).unwrap();
        let mut sessions = Vec::new();
        crate::gui::data::scan_sessions_recursive_one_level(&root, &mut sessions);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].goal_evidence.unwrap().accuracy_pct, Some(85.0));
        let mut controller = Controller::default();
        controller.poll(dir.path(), &sessions, 1);
        let bytes = fs::read(&path).unwrap();
        let saved = parse_ledger(&bytes).unwrap();
        assert_eq!(saved.goals[0].status, Status::Completed);
        assert!(saved.goals[0]
            .progress
            .as_ref()
            .unwrap()
            .evidence_key
            .is_some());
        controller.poll(dir.path(), &[], 2);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        controller.manage(&saved.goals[0].id, 1, Status::Completed, Status::Archived);
        assert!(controller.action_error.is_none());
        let archived = parse_ledger(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(archived.goals[0].progress, saved.goals[0].progress);
        let invalid = b"{\"schema_version\":2,\"goals\":[]}";
        fs::write(&path, invalid).unwrap();
        controller.poll(dir.path(), &sessions, 3);
        assert_eq!(fs::read(&path).unwrap(), invalid);
        assert!(controller.load_error.is_some());
        fs::write(&path, &bytes).unwrap();
        controller.poll(dir.path(), &sessions, 3);
        assert!(
            controller.load_error.is_some(),
            "same failed sequence must not spin each frame"
        );
        controller.last_poll = Some(Instant::now() - Duration::from_secs(2));
        controller.poll(dir.path(), &sessions, 3);
        assert!(controller.load_error.is_none());
    }
    #[test]
    fn w7_k2_empty_file_after_missing_is_corrupt_then_recovers() {
        let tmp = crate::temp_util::StagingTempDir::with_prefix("goal-recovery-").unwrap();
        let path = ai_coach_dir_for_save_dir(tmp.path()).join(FILE_NAME);
        let mut controller = Controller::default();
        controller.poll(tmp.path(), &[], 1);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        for bytes in [&b""[..], b"\xff", b"{"] {
            fs::write(&path, bytes).unwrap();
            controller.last_poll = None;
            controller.poll(tmp.path(), &[], 1);
            assert!(controller.load_error.is_some());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        fs::write(&path, br#"{"schema_version":1,"goals":[]}"#).unwrap();
        controller.last_poll = None;
        controller.poll(tmp.path(), &[], 1);
        assert!(controller.load_error.is_none());
        assert!(controller.ledger.unwrap().goals.is_empty());
    }

    #[test]
    fn w7_k2_impossible_progress_and_duplicate_revisions_fail_closed() {
        let mut ledger = contract();
        ledger.goals.reverse();
        assert!(ledger.validate());
        ledger.goals.push(ledger.goals[0].clone());
        assert!(!ledger.validate());
        ledger.goals.pop();
        let mut p = evaluate(&ledger.goals[0].definition, &[], BASE);
        p.current = u32::MAX;
        ledger.goals[0].progress = Some(p);
        assert!(!ledger.validate());
    }

    #[test]
    fn malformed_contract_refused() {
        let ledger = contract();
        let mut value = serde_json::to_value(ledger).unwrap();
        value["goals"][0]["definition"]["rule"]["code"] = serde_json::json!("print('no')");
        assert!(parse_ledger(&serde_json::to_vec(&value).unwrap()).is_err());
        value["goals"][0]["definition"]["rule"]
            .as_object_mut()
            .unwrap()
            .remove("code");
        value["goals"][0]["definition"]["rule"]["required"] = serde_json::json!(0);
        assert!(parse_ledger(&serde_json::to_vec(&value).unwrap()).is_err());
    }
}

#[cfg(test)]
#[test]
#[ignore = "Requires a local Python interpreter; full Windows QA runs explicitly"]
fn coach_goal_cross_language_process() {
    use std::process::Command;
    let dir = crate::temp_util::StagingTempDir::with_prefix("coach-goal-process-").unwrap();
    let root = dir.path();
    let workspace = ai_coach_dir_for_save_dir(root);
    fs::create_dir_all(workspace.join("state")).unwrap();
    fs::write(workspace.join("state/coach_state.json"), b"{}").unwrap();
    let definition = root.join("goal.json");
    fs::write(&definition, serde_json::to_vec(&serde_json::json!({
        "name":"Actual CLI to Rust", "scenarios":["Pasu"],"start_at_ms":1,
        "rule":{"kind":"count","required":1,"any_of":[[{"metric":"score","op":"ge","threshold":1200.0}]]}
    })).unwrap()).unwrap();
    let invoke = |args: &[&str]| {
        Command::new("python")
            .arg(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("assets/ai_coach_template/training_goals.py"),
            )
            .arg("--workspace")
            .arg(&workspace)
            .args(args)
            .env("PYTHONIOENCODING", "utf-8")
            .output()
            .expect("Python installed for QA")
    };
    let file = definition.to_str().unwrap();
    #[cfg(windows)]
    {
        let lock = lock_document(&workspace.join(FILE_NAME)).unwrap();
        let busy = invoke(&["create", "--file", file]);
        assert!(
            !busy.status.success(),
            "Python must respect Rust's actual OS-exclusive lock"
        );
        assert!(!workspace.join(FILE_NAME).exists());
        drop(lock);
    }
    let created = invoke(&["create", "--file", file]);
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );
    let created: serde_json::Value = serde_json::from_slice(&created.stdout).unwrap();
    assert!(created["goal"]["progress"].is_null());
    let sessions_dir = root.join("sessions");
    fs::create_dir_all(&sessions_dir).unwrap();
    fs::write(sessions_dir.join("round.json"),serde_json::to_vec(&serde_json::json!({
        "session_meta":{"scenario_name":"Pasu","scenario_hash":"real","timestamp_utc":"2025-10-09T08:53:21Z","duration_sec":60.0,
            "integrity_check":{"official_score":1300.0,"perf_file_matched":true,"official_shots_fired":100,"telemetry_shots_fired":100,
                "official_shots_hit":86,"telemetry_shots_hit":86}},
        "overall_summary":{"accuracy_pct":86.0,"kills_total":20,"avg_ttk_ms":500.0}
    })).unwrap()).unwrap();
    let mut sessions = Vec::new();
    crate::gui::data::scan_sessions_recursive_one_level(&sessions_dir, &mut sessions);
    let mut controller = Controller::default();
    controller.poll(root, &sessions, 1);
    let result = invoke(&["query", "--history"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let query: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    let goal = &query["goals"][0];
    assert_eq!(goal["id"], created["goal"]["id"]);
    assert_eq!(goal["status"], "completed");
    assert_eq!(goal["progress"]["evidence_score"], 1300.0);
    assert_eq!(goal["progress"]["evidence_accuracy_pct"], 86.0);
    assert_eq!(goal["progress"]["current"], 1);
    println!("Actual cross-process Python create -> Rust disk evaluation -> Python query: PASS");
}

#[cfg(test)]
#[test]
#[ignore = "Engine-only 10,000 run and 32-goal timing; full QA explicit"]
fn measure_coach_goal_history() {
    let ledger = parse_ledger(include_bytes!(
        "../../../qa/fixtures/coach_goals_contract.json"
    ))
    .unwrap();
    let mut def = ledger.goals[0].definition.clone();
    def.rule.kind = Kind::RollingMean;
    def.rule.required = 1;
    def.rule.window = Some(100);
    def.rule.any_of = vec![vec![Condition {
        metric: Metric::Score,
        op: Op::Gt,
        threshold: 999999.0,
    }]];
    let runs: Vec<_> = (0..10_000)
        .map(|i| Run {
            key: format!("run{i}"),
            scenario: "pasu".into(),
            hash: "synthetic workload",
            synthetic: false,
            epoch: def.start_at_ms + i * 60_000,
            evidence: GoalEvidence {
                eligible: true,
                score: Some(100.0),
                accuracy_pct: Some(90.0),
            },
        })
        .collect();
    let now = runs.last().unwrap().epoch + 1;
    let mut durations = Vec::new();
    for _ in 0..10 {
        let t = Instant::now();
        for _ in 0..32 {
            let progress = std::hint::black_box(evaluate(&def, &runs, now));
            assert_eq!(progress.eligible, 10_000);
            assert!(progress.achieved_at_ms.is_none());
        }
        durations.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    durations.sort_by(f64::total_cmp);
    let mean = durations.iter().sum::<f64>() / durations.len() as f64;
    println!("goal engine only 10k*32 rolling100 debug: mean {:.3}ms, median {:.3}ms, worst {:.3}ms (10 runs)",mean,durations[5],durations[9]);
}
