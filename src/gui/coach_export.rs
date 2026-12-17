//! AI Coach 对局导出管理、本地 Agent 分析状态追踪与双栏工作台页面（`src/gui/coach_export.rs`）。
//!
//! 职责：
//! 1. 读取 `<save_dir>/AI Coach/state/coach_state.json` 及 `exported_sessions/`，精确判定每局对局的三种状态：
//!    - `NotExported`：尚未导出至 `AI Coach/exported_sessions/`；
//!    - `Exported`：已导出（在列表中以青蓝色标记为「已导出」）；
//!    - `Analyzed`：已被本地 AI Agent 分析并回写状态（以翠绿色标记为「已分析」）。
//! 2. 支持勾选特定对局导出，以及**一键导出所有未导出且未被分析过的对局**，同步更新 `coach_state.json`
//!    与 `exported_sessions/manifest.json`，供本地 Agent 即开即读。
//! 3. 作为一级页面（类「历史记录」双栏布局：左侧可拖拽筛选/勾选边栏 + 右侧今日练习清单与双通道导出工作台）渲染，
//!    支持搜索、按状态/项目类型/日期筛选、快速勾选与 Token 档位预估。

#![allow(float_literal_f32_fallback)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, Align, Color32, Layout, Margin, Pos2, RichText, Rounding, Sense, Stroke, Vec2,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::collector::perf_watcher::format_epoch_ms_iso8601;
use crate::gui::app::category_accent_color;
use crate::gui::data::{
    collect_available_dates, has_tracking_gain, is_backfill_coordinate_system, kpi_metric_mode,
    matches_session_filters, normalize_scenario_key, KpiMetricMode, ScenarioCategory, SessionSummaryEntry,
};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::settings::{
    ai_coach_dir_for_save_dir, open_folder_in_explorer, open_folder_or_select_file,
    scaffold_ai_coach_workspace,
};
use crate::gui::replay_math::{
    angular_speed_deg_s, collider_half_extent_cm, project_ray_to_target_plane, ReplaySequence,
};
use crate::gui::theme::{palette, type_scale, RichTextExt};
use crate::gui::widgets::{
    lerp_color, paint_specular_top, render_mini_pill, render_segmented_pill_bar, show_card,
    show_card_compact, show_inset, show_tinted_notice, truncate_str,
};
use crate::types::{
    replay_collider_kind, AiCoachSessionReport, SessionReplayData, TrackingDirectionalSectorStats,
};

/// 单局在 AI Coach 流程中的状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoachSessionStatus {
    /// 尚未导出到 `ai coach/exported_sessions/`
    NotExported,
    /// 已导出，等待本地 AI Agent 分析
    Exported,
    /// 已被本地 AI Agent 分析并在 `coach_state.json` 中登记
    Analyzed,
}

impl CoachSessionStatus {
    pub fn label_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::NotExported => tr(lang, "未导出", "Not Exported"),
            Self::Exported => tr(lang, "已导出", "Exported"),
            Self::Analyzed => tr(lang, "已分析", "Analyzed"),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExportedRecord {
    #[serde(default)]
    pub scenario_name: String,
    #[serde(default)]
    pub date_day: String,
    #[serde(default)]
    pub exported_at: String,
    #[serde(default)]
    pub exported_rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_rel_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_tier: Option<String>,
    #[serde(default)]
    pub source_path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnalyzedRecord {
    #[serde(default)]
    pub analyzed_at: String,
    #[serde(default)]
    pub summary: String,
}

/// AI 教练开出的单个处方训练场景条目（对应 `state/coach_state.json -> active_prescription.items[]`）
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PrescribedScenarioItem {
    #[serde(default)]
    pub scenario_name: String,
    #[serde(default)]
    pub target_runs: u32,
    #[serde(default)]
    pub physics_tag: String,
    #[serde(default)]
    pub target_metric_goal: String,
    #[serde(default)]
    pub action_cue: String,
}

/// AI 教练生成的每日处方歌单与打卡跟踪结构
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AiTrainingPrescription {
    #[serde(default)]
    pub prescription_id: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub created_at_epoch_ms: u64,
    #[serde(default)]
    pub playlist_name: String,
    #[serde(default)]
    pub playlist_file_path: String,
    #[serde(default)]
    pub diagnosis_focus: String,
    #[serde(default)]
    pub items: Vec<PrescribedScenarioItem>,
}

/// 单个处方场景的实时自动核销进度
#[derive(Debug, Clone, Default)]
pub struct PrescribedItemProgress {
    pub completed_runs: u32,
    pub target_runs: u32,
    pub is_done: bool,
    pub best_score: Option<f32>,
    pub avg_accuracy_pct: Option<f32>,
    pub latest_session_path: Option<PathBuf>,
}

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

/// `state/coach_state.json` 内存表示（由软件导出逻辑与本地 Agent 分析回写共同维护）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CoachStateFile {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub exported: BTreeMap<String, ExportedRecord>,
    #[serde(default)]
    pub analyzed: BTreeMap<String, AnalyzedRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_prescription: Option<AiTrainingPrescription>,
}

fn default_schema_version() -> u32 {
    1
}

/// 批量导出操作结果
#[derive(Debug, Clone)]
pub struct ExportBatchResult {
    pub exported_count: usize,
    #[allow(dead_code)]
    pub skipped_count: usize,
    pub target_dir: PathBuf,
}

/// AI 教练页面向主应用发送的导航事件
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CoachPageAction {
    None,
    OpenSettings,
    OpenSession(PathBuf),
    SessionsDeleted,
}

#[derive(Debug, Clone, Default)]
pub struct DeleteSessionsResult {
    pub deleted_sessions: usize,
    pub deleted_files: usize,
    pub freed_bytes: u64,
}

fn now_iso8601_utc() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    format_epoch_ms_iso8601(ms)
}

fn normalize_key(key: &str) -> String {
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

/// 从 `coach_state.json` 及 `exported_sessions/` 目录容错加载导出与分析状态。
///
/// 兼容本地 Agent 可能采用的多样写入格式：
/// - `analyzed` 为对象 `{ "<key>": { "analyzed_at": "...", "summary": "..." } }`（标准格式）；
/// - `analyzed` 为字符串值对象 `{ "<key>": "summary" }` 或布尔标记 `{ "<key>": true }`；
/// - `analyzed` 或 `analyzed_files` 为字符串数组 `["2026-11-28/foo.json", "foo.json"]`。
pub fn load_coach_state(ai_coach_dir: &Path) -> CoachStateFile {
    // 浏览时保留磁盘扫描兜底，但写入必须经过严格读取，不能把损坏的账本当作空账本。
    coach_state_from_ledger(ai_coach_dir, read_coach_ledger(ai_coach_dir).ok().flatten())
}

fn read_coach_ledger(ai_coach_dir: &Path) -> Result<Option<Value>, String> {
    let path = ai_coach_dir.join("state").join("coach_state.json");
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("读取教练账本失败，已停止写入: {e}")),
    };
    let value = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("教练账本解析失败，已停止写入: {e}"))?;
    if !value.is_object() {
        return Err("教练账本顶层必须是 JSON 对象，已停止写入。".into());
    }
    Ok(Some(value))
}

/// 与 ac_brief.py 的 _coach_state_write_lock 使用同一协议。持有句柄覆盖整个读改写，
/// 包括清单更新；失败时不等待 GUI 线程，也不继续覆盖账本。
fn lock_coach_ledger(ai_coach_dir: &Path) -> Result<fs::File, String> {
    let dir = ai_coach_dir.join("state");
    fs::create_dir_all(&dir).map_err(|e| format!("创建教练账本目录失败: {e}"))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .custom_flags(0x0400_0000) // FILE_FLAG_DELETE_ON_CLOSE
            .open(dir.join("coach_state.json.lock.tmp"))
            .map_err(|e| format!("无法独占教练账本，请稍后重试: {e}"))
    }
    #[cfg(not(windows))]
    {
        let file = fs::File::open(dir).map_err(|e| format!("打开教练账本目录失败: {e}"))?;
        file.try_lock().map_err(|e| format!("无法独占教练账本，请稍后重试: {e}"))?;
        Ok(file)
    }
}

fn coach_state_for_write(ai_coach_dir: &Path) -> Result<CoachStateFile, String> {
    let value = read_coach_ledger(ai_coach_dir)?;
    if let Some(ledger) = &value {
        for key in ["analyzed", "analyzed_files", "exported"] {
            if ledger.get(key).is_some_and(|v| !v.is_object() && !v.is_array()) {
                return Err(format!("教练账本 {key} 字段不是对象或数组，已停止写入。"));
            }
        }
        if let Some(rx) = ledger.get("active_prescription").filter(|v| !v.is_null()) {
            serde_json::from_value::<AiTrainingPrescription>(rx.clone())
                .map_err(|e| format!("教练处方解析失败，已停止写入: {e}"))?;
        }
    }
    Ok(coach_state_from_ledger(ai_coach_dir, value))
}

fn coach_state_from_ledger(ai_coach_dir: &Path, value: Option<Value>) -> CoachStateFile {
    let mut state = CoachStateFile {
        schema_version: 1,
        ..Default::default()
    };

    if let Some(val) = value {
        if let Some(v) = val.get("schema_version").and_then(|x| x.as_u64()) {
            state.schema_version = v as u32;
        }
        if let Some(u) = val.get("updated_at").and_then(|x| x.as_str()) {
            state.updated_at = u.to_string();
        }

        if let Some(exp) = val.get("exported") {
            match exp {
                Value::Object(map) => {
                    for (k, v) in map {
                        let norm_k = normalize_key(k);
                        let rec = serde_json::from_value::<ExportedRecord>(v.clone())
                            .unwrap_or_else(|_| ExportedRecord {
                                exported_rel_path: v.as_str().unwrap_or(k).to_string(),
                                ..Default::default()
                            });
                        state.exported.insert(norm_k, rec);
                    }
                }
                Value::Array(arr) => {
                    for item in arr {
                        if let Some(k) = item.as_str() {
                            let norm_k = normalize_key(k);
                            state.exported.insert(
                                norm_k.clone(),
                                ExportedRecord {
                                    exported_rel_path: norm_k,
                                    ..Default::default()
                                },
                            );
                        }
                    }
                }
                _ => {}
            }
        }

        parse_analyzed_value(val.get("analyzed"), &mut state.analyzed);
        parse_analyzed_value(val.get("analyzed_files"), &mut state.analyzed);

        if let Some(rx_val) = val.get("active_prescription") {
            if let Ok(rx) = serde_json::from_value::<AiTrainingPrescription>(rx_val.clone()) {
                if !rx.items.is_empty() {
                    state.active_prescription = Some(rx);
                }
            }
        }
    }

    // 额外扫描 `exported_sessions/` 磁盘文件，确保手动拷贝或旧版本导出也能被识别为「已导出」
    let exported_root = ai_coach_dir.join("exported_sessions");
    let on_disk = scan_exported_files_into_state(&exported_root, &exported_root, 0, &mut state);

    // 账本与磁盘对账：导出副本已被清理（例如存储页「清空导出与简报」只删文件、保留 state/）的
    // 条目必须剔除，否则界面会把「文件已不存在」的对局继续显示为「已导出」，本地 Agent 也读不到文件。
    // `analyzed` 属于分析历史记录，不参与对账——副本被清理不撤销既有的分析结论。
    state
        .exported
        .retain(|key, rec| exported_record_on_disk(&on_disk, key, rec));

    state
}

fn parse_analyzed_value(val: Option<&Value>, out: &mut BTreeMap<String, AnalyzedRecord>) {
    let Some(val) = val else {
        return;
    };
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                let norm_k = normalize_key(k);
                match v {
                    Value::Object(_) => {
                        let rec =
                            serde_json::from_value::<AnalyzedRecord>(v.clone()).unwrap_or_default();
                        out.insert(norm_k, rec);
                    }
                    Value::String(s) => {
                        out.insert(
                            norm_k,
                            AnalyzedRecord {
                                analyzed_at: String::new(),
                                summary: s.clone(),
                            },
                        );
                    }
                    Value::Bool(true) => {
                        out.insert(norm_k, AnalyzedRecord::default());
                    }
                    _ => {}
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                match item {
                    Value::String(k) => {
                        out.entry(normalize_key(k)).or_default();
                    }
                    Value::Object(obj) => {
                        let key_opt = obj
                            .get("session_key")
                            .or_else(|| obj.get("key"))
                            .or_else(|| obj.get("file_name"))
                            .and_then(|x| x.as_str());
                        if let Some(k) = key_opt {
                            let rec = AnalyzedRecord {
                                analyzed_at: obj
                                    .get("analyzed_at")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or_default()
                                    .to_string(),
                                summary: obj
                                    .get("summary")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or_default()
                                    .to_string(),
                            };
                            out.insert(normalize_key(k), rec);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

/// 扫描 `exported_sessions/` 磁盘文件，把「账本里没有但磁盘上有」的导出补记为「已导出」。
///
/// 返回磁盘上真实存在的导出副本索引（同时包含 `YYYY-MM-DD/file.json` 相对键与纯文件名），
/// 供 `load_coach_state` 反向剔除账本中副本已消失的陈旧条目。
fn scan_exported_files_into_state(
    root: &Path,
    dir: &Path,
    depth: u8,
    state: &mut CoachStateFile,
) -> BTreeSet<String> {
    let mut on_disk: BTreeSet<String> = BTreeSet::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return on_disk;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() && depth < 2 {
            on_disk.extend(scan_exported_files_into_state(root, &p, depth + 1, state));
        } else if p.is_file() {
            let file_name = p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let lower_name = file_name.to_ascii_lowercase();
            if file_name.eq_ignore_ascii_case("manifest.json")
                || lower_name.ends_with(".replay.json")
                || !lower_name.ends_with(".json")
            {
                continue;
            }
            if let Ok(rel) = p.strip_prefix(root) {
                let rel_key = normalize_key(&rel.to_string_lossy());
                on_disk.insert(rel_key.clone());
                on_disk.insert(file_name.clone());
                let bare_exists = state.exported.contains_key(&file_name);
                if !state.exported.contains_key(&rel_key) && !bare_exists {
                    state.exported.insert(
                        rel_key.clone(),
                        ExportedRecord {
                            exported_rel_path: format!("exported_sessions/{}", rel_key),
                            ..Default::default()
                        },
                    );
                }
            }
        }
    }
    on_disk
}

/// 判定账本中的一条导出记录在磁盘上是否仍有对应副本。
///
/// 依次接受三种写法（与 `map_lookup` 的容错口径保持一致）：
/// 规范键 `YYYY-MM-DD/file.json`、`exported_rel_path`（可带 `exported_sessions/` 前缀）、纯文件名。
fn exported_record_on_disk(on_disk: &BTreeSet<String>, key: &str, rec: &ExportedRecord) -> bool {
    let mut candidates: Vec<String> = Vec::with_capacity(3);
    candidates.push(normalize_key(key));
    let rel = normalize_key(&rec.exported_rel_path);
    if !rel.is_empty() {
        let stripped = rel.strip_prefix("exported_sessions/").unwrap_or(&rel);
        candidates.push(stripped.to_string());
    }
    if let Some(name) = Path::new(key).file_name().and_then(|s| s.to_str()) {
        candidates.push(name.to_string());
    }
    candidates.iter().any(|c| on_disk.contains(c))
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

#[derive(Debug, Serialize)]
struct ManifestEntry<'a> {
    session_key: &'a str,
    scenario_name: &'a str,
    date_day: &'a str,
    exported_rel_path: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    replay_rel_path: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    replay_tier: Option<&'a str>,
    exported_at: &'a str,
    analyzed: bool,
    analyzed_at: &'a str,
    summary: &'a str,
}

#[derive(Debug, Serialize)]
struct ManifestFile<'a> {
    schema_version: u32,
    updated_at: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_replay_tier: Option<&'a str>,
    sessions: Vec<ManifestEntry<'a>>,
}

/// 从 `save_dir` 中永久删除指定的对局原始 JSON、配套 `.replay.json` 侧车，
/// 以及 `ai coach/exported_sessions/` 下的导出副本，并同步更新 `coach_state.json` 与 `manifest.json`。
pub fn delete_sessions_from_ai_coach(
    save_dir: &Path,
    entries: &[&SessionSummaryEntry],
) -> Result<DeleteSessionsResult, String> {
    if entries.is_empty() {
        return Ok(DeleteSessionsResult::default());
    }

    let ai_coach_dir = ai_coach_dir_for_save_dir(save_dir);
    let exported_root = ai_coach_dir.join("exported_sessions");
    let _ledger_lock = lock_coach_ledger(&ai_coach_dir)?;
    let mut state = coach_state_for_write(&ai_coach_dir)?;
    let mut state_dirty = false;

    // 先确认主报告实际删除成功。文件被替换、改名或占用时，不动它的侧车、导出和账本。
    let sources: Vec<_> = entries.iter().map(|e| e.path.clone()).collect();
    let (deleted_sessions, source_bytes, deleted) =
        crate::gui::storage_panel::delete_storage_paths_safely(save_dir, &sources);
    if deleted_sessions == 0 {
        return Err("未删除任何文件（目标文件可能已被移除、占用或不属于当前数据目录）。".to_string());
    }
    // 仅删除采集器为本局生成的同名侧车，不信任报告或账本中的外部引用。
    let replays: Vec<_> = deleted.iter().map(|p| p.with_extension("replay.json")).collect();
    let (deleted_replays, replay_bytes, _) =
        crate::gui::storage_panel::delete_storage_paths_safely(save_dir, &replays);
    let deleted: BTreeSet<_> = deleted.into_iter().collect();
    for entry in entries.iter().filter(|e| deleted.contains(&e.path)) {
        let sub_folder = if entry.date_day.is_empty() {
            "misc"
        } else {
            entry.date_day.as_str()
        };
        let dst_dir = exported_root.join(sub_folder);
        let dst_path = dst_dir.join(&entry.file_name);
        let key = canonical_session_key(entry);
        let had_exported = state.exported.contains_key(&key) || dst_path.is_file();
        let had_analyzed = state.analyzed.remove(&key).is_some();
        invalidate_rejected_exported_session(&dst_path, &key, &mut state);
        if had_exported || had_analyzed {
            state_dirty = true;
        }
        if dst_dir.is_dir() {
            if let Ok(mut rd) = fs::read_dir(&dst_dir) {
                if rd.next().is_none() {
                    let _ = fs::remove_dir(&dst_dir);
                }
            }
        }
    }

    if state_dirty && ai_coach_dir.is_dir() {
        let now_iso = now_iso8601_utc();
        state.schema_version = 1;
        state.updated_at = now_iso.clone();
        let state_path = ai_coach_dir.join("state").join("coach_state.json");
        if let Some(parent) = state_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let state_json = serde_json::to_string_pretty(&state)
            .map_err(|e| format!("序列化 coach_state.json 失败: {}", e))?;
        crate::temp_util::write_bytes_atomic(&state_path, state_json.as_bytes())
            .map_err(|e| format!("写入 {} 失败: {}", state_path.display(), e))?;

        if exported_root.is_dir() {
            let mut manifest_items: Vec<ManifestEntry<'_>> = state
                .exported
                .iter()
                .map(|(key, exp)| {
                    let analyzed_rec = state.analyzed.get(key).or_else(|| {
                        let fname = key.rsplit('/').next().unwrap_or(key);
                        state.analyzed.iter().find_map(|(ak, av)| {
                            let ank = normalize_key(ak);
                            if ank == *key || ank == fname || ank.ends_with(&format!("/{}", fname)) {
                                Some(av)
                            } else {
                                None
                            }
                        })
                    });
                    ManifestEntry {
                        session_key: key.as_str(),
                        scenario_name: exp.scenario_name.as_str(),
                        date_day: exp.date_day.as_str(),
                        exported_rel_path: exp.exported_rel_path.as_str(),
                        replay_rel_path: exp.replay_rel_path.as_deref(),
                        replay_tier: exp.replay_tier.as_deref(),
                        exported_at: exp.exported_at.as_str(),
                        analyzed: analyzed_rec.is_some(),
                        analyzed_at: analyzed_rec.map(|r| r.analyzed_at.as_str()).unwrap_or(""),
                        summary: analyzed_rec.map(|r| r.summary.as_str()).unwrap_or(""),
                    }
                })
                .collect();
            manifest_items.sort_by(|a, b| b.session_key.cmp(a.session_key));
            let manifest = ManifestFile {
                schema_version: 1,
                updated_at: &now_iso,
                default_replay_tier: None,
                sessions: manifest_items,
            };
            let manifest_path = exported_root.join("manifest.json");
            let manifest_json = serde_json::to_string_pretty(&manifest)
                .map_err(|e| format!("序列化 manifest.json 失败: {}", e))?;
            crate::temp_util::write_bytes_atomic(&manifest_path, manifest_json.as_bytes())
                .map_err(|e| format!("写入 {} 失败: {}", manifest_path.display(), e))?;
        }
    }

    Ok(DeleteSessionsResult {
        deleted_sessions,
        deleted_files: deleted_sessions + deleted_replays,
        freed_bytes: source_bytes.saturating_add(replay_bytes),
    })
}

/// 旧报告可按同名查找，但路径匹配不代表文件属于本局。摘要、预估、L3 共用同一校验。
fn load_companion_replay(
    session_path: &Path,
    report: &AiCoachSessionReport,
) -> Option<(SessionReplayData, usize)> {
    let path = match report.replay_file.as_deref().map(str::trim) {
        Some(name) if name.ends_with(".replay.json") && !name.contains(['/', '\\', ':']) => {
            session_path.parent()?.join(name)
        }
        Some(_) => return None,
        None => session_path.with_extension("replay.json"),
    };
    if !fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let raw = fs::read(path).ok()?;
    let data: SessionReplayData = serde_json::from_slice(&raw).ok()?;
    let meta = &report.session_meta;
    // 录制器用主报告同一时间戳生成起点，即使 ISO 文本只有秒精度，也不加容差。
    let start = crate::gui::data::parse_timestamp_utc_to_epoch_ms(&meta.timestamp_utc)?;
    if data.replay_version != crate::types::REPLAY_SCHEMA_VERSION
        || meta.scenario_name.is_empty()
        || data.scenario_name != meta.scenario_name
        || u64::try_from(data.session_start_utc_ms).ok()? != start
        || data.frames.len() < 2
        || data.duration_ms == 0
    {
        return None;
    }
    Some((data, raw.len()))
}

/// 清理被当前导出规则拒绝的旧导出文件与侧车，并从 manifest/导出账本中移除失效条目
fn invalidate_rejected_exported_session(
    dst_path: &Path,
    key: &str,
    state: &mut CoachStateFile,
) {
    if dst_path.is_file() {
        let _ = fs::remove_file(dst_path);
    }
    remove_exported_replay(dst_path);
    state.exported.remove(key);
}

/// 只能清理与导出主报告同名的侧车，旧账本可能引用其他对局。
fn remove_exported_replay(dst_path: &Path) {
    let _ = fs::remove_file(dst_path.with_extension("replay.json"));
}

/// 只写入刚用于摘要的已知回放字段，不再二次打开源路径或转发额外字段。
fn write_replay_atomic(data: &SessionReplayData, dest: &Path) -> std::io::Result<()> {
    crate::temp_util::write_bytes_atomic(dest, &serde_json::to_vec(data)?)
}

/// 将指定对局 JSON 按选定档位（`AiReplayDetailTier`）瘦身导出至 `<save_dir>/ai coach/exported_sessions/`，
/// 并更新 `state/coach_state.json` 与 `exported_sessions/manifest.json`（完整保留既有的 `analyzed` 标记）。
///
/// - **源目录隔离**：只读 `output/sessions/` 原文件，绝不改动原始存档或原始 `.replay.json`；
/// - **Token 省流与侧车策略**：
///   - `Tier1Summary` (`L1`)：剥离 `shot_events` 与 `tracking_density_grid`，不复制 `.replay.json`（并清理旧残余）；
///   - `Tier2KeyReplay` (`L2`)：将 `shot_events` 转为紧凑 CSV 并预嵌入 `replay_ai_digest`（2s 节奏 + 空枪前 350ms 微回放），不复制数百 KB 原始 `.replay.json`；
///   - `Tier3FullTrajectory` (`L3`)：嵌入含全程 10Hz 连续轨迹的 `replay_ai_digest`，并同步复制 125Hz `.replay.json` 侧车供精细切片。
pub fn export_sessions_to_ai_coach_with_tier(
    save_dir: &Path,
    entries: &[&SessionSummaryEntry],
    tier: AiReplayDetailTier,
    lang: UiLang,
) -> Result<ExportBatchResult, String> {
    let ai_coach_dir = ai_coach_dir_for_save_dir(save_dir);
    let _ledger_lock = lock_coach_ledger(&ai_coach_dir)?;
    scaffold_ai_coach_workspace(save_dir)?;
    let exported_root = ai_coach_dir.join("exported_sessions");

    let mut state = coach_state_for_write(&ai_coach_dir)?;
    let now_iso = now_iso8601_utc();
    let tier_tag = tier.short_tag();

    let mut exported_count = 0usize;
    let mut skipped_count = 0usize;
    let mut incomplete_or_corrupt_skipped = 0usize;
    let mut state_dirty = false;
    let mut replay_errors = Vec::new();

    for entry in entries {
        if !entry.path.is_file() {
            skipped_count += 1;
            continue;
        }
        let sub_folder = if entry.date_day.is_empty() {
            "misc"
        } else {
            entry.date_day.as_str()
        };
        let dst_dir = exported_root.join(sub_folder);
        fs::create_dir_all(&dst_dir)
            .map_err(|e| format!("创建导出日期目录失败 ({}): {}", dst_dir.display(), e))?;
        let dst_path = dst_dir.join(&entry.file_name);

        let key = canonical_session_key(entry);
        let raw_str = match fs::read_to_string(&entry.path) {
            Ok(s) => s,
            Err(_) => {
                invalidate_rejected_exported_session(&dst_path, &key, &mut state);
                state_dirty = true;
                skipped_count += 1;
                continue;
            }
        };
        let Some(parsed_report) = serde_json::from_str::<AiCoachSessionReport>(&raw_str).ok() else {
            invalidate_rejected_exported_session(&dst_path, &key, &mut state);
            state_dirty = true;
            skipped_count += 1;
            incomplete_or_corrupt_skipped += 1;
            continue;
        };
        if parsed_report.session_meta.integrity_check.incomplete_frames()
            && !is_backfill_coordinate_system(&parsed_report.accuracy_heatmap.coordinate_system)
        {
            invalidate_rejected_exported_session(&dst_path, &key, &mut state);
            state_dirty = true;
            skipped_count += 1;
            incomplete_or_corrupt_skipped += 1;
            continue;
        }
        let replay_loaded = if tier != AiReplayDetailTier::Tier1Summary {
            load_replay_sequence_for_session(&entry.path, &parsed_report)
        } else {
            None
        };
        let mut tiered_val = build_tiered_objective_json_value(
            entry,
            &raw_str,
            Some(&parsed_report),
            replay_loaded.as_ref(),
            tier,
            lang,
        );
        // 先交付 L3 侧车，失败时跳过本局，继续提交本批其他局及其账本。
        let mut replay_rel_path = None;
        if let (AiReplayDetailTier::Tier3FullTrajectory, Some((data, _))) = (tier, &replay_loaded) {
            let dest = dst_path.with_extension("replay.json");
            if let Err(err) = write_replay_atomic(data, &dest) {
                replay_errors.push(format!("{} ({err})", entry.file_name));
                continue;
            }
            let name = dest.file_name().ok_or("无效的回放文件名")?.to_string_lossy();
            tiered_val["replay_file"] = Value::String(name.to_string());
            replay_rel_path = Some(format!("exported_sessions/{sub_folder}/{name}"));
        }
        let tiered_json = serde_json::to_string_pretty(&tiered_val)
            .map_err(|e| format!("序列化按档位瘦身 JSON 失败 ({}): {}", entry.file_name, e))?;
        crate::temp_util::write_bytes_atomic(&dst_path, tiered_json.as_bytes()).map_err(|e| {
            format!(
                "写入对局文件失败 ({} -> {}): {}",
                entry.path.display(),
                dst_path.display(),
                e
            )
        })?;

        if replay_rel_path.is_none() {
            remove_exported_replay(&dst_path);
        }

        let rel_path = format!("exported_sessions/{}/{}", sub_folder, entry.file_name);
        state.exported.insert(
            key,
            ExportedRecord {
                scenario_name: entry.scenario_name.clone(),
                date_day: entry.date_day.clone(),
                exported_at: now_iso.clone(),
                exported_rel_path: rel_path,
                replay_rel_path,
                replay_tier: Some(tier_tag.to_string()),
                source_path: entry.path.to_string_lossy().into_owned(),
            },
        );
        exported_count += 1;
    }

    if exported_count == 0 && !entries.is_empty() && replay_errors.is_empty() {
        if state_dirty {
            state.schema_version = 1;
            state.updated_at = now_iso.clone();
            let state_path = ai_coach_dir.join("state").join("coach_state.json");
            if let Ok(state_json) = serde_json::to_string_pretty(&state) {
                let _ = crate::temp_util::write_bytes_atomic(&state_path, state_json.as_bytes());
            }
            let mut manifest_items: Vec<ManifestEntry<'_>> = state
                .exported
                .iter()
                .map(|(key, exp)| {
                    let analyzed_rec = state.analyzed.get(key).or_else(|| {
                        let fname = key.rsplit('/').next().unwrap_or(key);
                        state.analyzed.iter().find_map(|(ak, av)| {
                            let ank = normalize_key(ak);
                            if ank == *key || ank == fname || ank.ends_with(&format!("/{}", fname)) {
                                Some(av)
                            } else {
                                None
                            }
                        })
                    });
                    ManifestEntry {
                        session_key: key.as_str(),
                        scenario_name: exp.scenario_name.as_str(),
                        date_day: exp.date_day.as_str(),
                        exported_rel_path: exp.exported_rel_path.as_str(),
                        replay_rel_path: exp.replay_rel_path.as_deref(),
                        replay_tier: exp.replay_tier.as_deref(),
                        exported_at: exp.exported_at.as_str(),
                        analyzed: analyzed_rec.is_some(),
                        analyzed_at: analyzed_rec.map(|r| r.analyzed_at.as_str()).unwrap_or(""),
                        summary: analyzed_rec.map(|r| r.summary.as_str()).unwrap_or(""),
                    }
                })
                .collect();
            manifest_items.sort_by(|a, b| b.session_key.cmp(a.session_key));
            let manifest = ManifestFile {
                schema_version: 1,
                updated_at: &now_iso,
                default_replay_tier: Some(tier_tag),
                sessions: manifest_items,
            };
            let manifest_path = exported_root.join("manifest.json");
            if let Ok(manifest_json) = serde_json::to_string_pretty(&manifest) {
                let _ = crate::temp_util::write_bytes_atomic(&manifest_path, manifest_json.as_bytes());
            }
        }
        return Err(if incomplete_or_corrupt_skipped > 0 {
            tr(
                lang,
                "所选对局均存在逐帧数据不完整或文件损坏，已自动拦截以避免 AI 误判。请勾选完整的对局再导出。",
                "All selected sessions have incomplete frame data or corrupted JSON and were skipped to prevent AI misdiagnosis.",
            )
            .to_string()
        } else {
            tr(
                lang,
                "未能读取到有效的对局 JSON 文件（文件可能已被移动或删除）。",
                "No valid session JSON files could be read from disk.",
            )
            .to_string()
        });
    }

    state.schema_version = 1;
    state.updated_at = now_iso.clone();

    let state_path = ai_coach_dir.join("state").join("coach_state.json");
    let state_json = serde_json::to_string_pretty(&state)
        .map_err(|e| format!("序列化 coach_state.json 失败: {}", e))?;
    crate::temp_util::write_bytes_atomic(&state_path, state_json.as_bytes())
        .map_err(|e| format!("写入 {} 失败: {}", state_path.display(), e))?;

    // 重建 exported_sessions/manifest.json（按导出键降序排列，便于本地 Agent 优先处理最新局）
    let mut manifest_items: Vec<ManifestEntry<'_>> = state
        .exported
        .iter()
        .map(|(key, exp)| {
            let analyzed_rec = state.analyzed.get(key).or_else(|| {
                let fname = key.rsplit('/').next().unwrap_or(key);
                state.analyzed.iter().find_map(|(ak, av)| {
                    let ank = normalize_key(ak);
                    if ank == *key || ank == fname || ank.ends_with(&format!("/{}", fname)) {
                        Some(av)
                    } else {
                        None
                    }
                })
            });
            ManifestEntry {
                session_key: key.as_str(),
                scenario_name: exp.scenario_name.as_str(),
                date_day: exp.date_day.as_str(),
                exported_rel_path: exp.exported_rel_path.as_str(),
                replay_rel_path: exp.replay_rel_path.as_deref(),
                replay_tier: exp.replay_tier.as_deref(),
                exported_at: exp.exported_at.as_str(),
                analyzed: analyzed_rec.is_some(),
                analyzed_at: analyzed_rec.map(|r| r.analyzed_at.as_str()).unwrap_or(""),
                summary: analyzed_rec.map(|r| r.summary.as_str()).unwrap_or(""),
            }
        })
        .collect();
    manifest_items.sort_by(|a, b| b.session_key.cmp(a.session_key));

    let manifest = ManifestFile {
        schema_version: 1,
        updated_at: &now_iso,
        default_replay_tier: Some(tier_tag),
        sessions: manifest_items,
    };
    let manifest_path = exported_root.join("manifest.json");
    let manifest_json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("序列化 manifest.json 失败: {}", e))?;
    crate::temp_util::write_bytes_atomic(&manifest_path, manifest_json.as_bytes())
        .map_err(|e| format!("写入 {} 失败: {}", manifest_path.display(), e))?;

    if !replay_errors.is_empty() {
        let msg = tr(lang, "L3 回放复制失败，请重试。已成功导出的局数", "L3 replay copy failed. Retry the affected sessions. Successful exports");
        return Err(format!("{msg}: {exported_count}. {}", replay_errors.join(", ")));
    }
    Ok(ExportBatchResult {
        exported_count,
        skipped_count,
        target_dir: exported_root,
    })
}

/// 默认二档（`Tier2KeyReplay`）兼容入口：供旧测试与便捷调用方复用。
#[allow(dead_code)]
pub fn export_sessions_to_ai_coach(
    save_dir: &Path,
    entries: &[&SessionSummaryEntry],
) -> Result<ExportBatchResult, String> {
    export_sessions_to_ai_coach_with_tier(
        save_dir,
        entries,
        AiReplayDetailTier::Tier2KeyReplay,
        UiLang::Zh,
    )
}

/// 面向网页端 AI（ChatGPT / Claude / Gemini / DeepSeek 等）的自选导出文件格式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebAiExportFormat {
    /// 结构化 Markdown + 自带 AI 教练系统提示词（推荐直接作为对话附件或全选粘贴）
    MarkdownPrompt,
    /// 纯文本客观报告 + AI 教练指令（兼容不支持 Markdown 文件解析的网页输入框）
    TxtSummary,
    /// 多局合并后的客观 JSON 数据包（已剥离任何应用内主观评分，保留原始 3D 遥测与提示词）
    CombinedJson,
    /// 标准 UTF-8 BOM CSV 表格（适合导入电子表格或网页 AI 数据分析插件）
    CsvSummary,
}

impl WebAiExportFormat {
    /// 下拉菜单可选格式顺序
    pub const ALL: [WebAiExportFormat; 4] = [
        WebAiExportFormat::MarkdownPrompt,
        WebAiExportFormat::TxtSummary,
        WebAiExportFormat::CombinedJson,
        WebAiExportFormat::CsvSummary,
    ];

    /// 输出文件扩展名（不含点）
    pub fn extension(self) -> &'static str {
        match self {
            Self::MarkdownPrompt => "md",
            Self::TxtSummary => "txt",
            Self::CombinedJson => "json",
            Self::CsvSummary => "csv",
        }
    }

    /// 双语下拉选项显示名称
    pub fn label_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::MarkdownPrompt => tr(
                lang,
                "Markdown (.md · 含教练提示词)",
                "Markdown (.md · With Coach Prompt)",
            ),
            Self::TxtSummary => tr(
                lang,
                "纯文本 (.txt · 通用粘贴板友好)",
                "Plain Text (.txt · Universal Paste)",
            ),
            Self::CombinedJson => tr(
                lang,
                "合并 JSON (.json · 完整遥测字段)",
                "Bundled JSON (.json · Full Telemetry)",
            ),
            Self::CsvSummary => tr(
                lang,
                "表格 CSV (.csv · 跨局指标对照表)",
                "CSV Table (.csv · Run Comparison)",
            ),
        }
    }

    /// 简短格式说明（展示在选择器旁或悬停提示）
    pub fn short_hint_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::MarkdownPrompt => tr(
                lang,
                "推荐：自带 AI 教练分析指令、多局总表与各局 3D 力学详情，直接拖进网页对话框即可",
                "Recommended: includes coach prompt, comparison table & per-run 3D mechanics",
            ),
            Self::TxtSummary => tr(
                lang,
                "纯文本排版，适合任意网页端模型直接全选粘贴或上传 .txt 附件",
                "Clean plain text layout for any web chat box or .txt upload",
            ),
            Self::CombinedJson => tr(
                lang,
                "汇总所选对局的完整客观 JSON 与引导提示词，适合深度逐发与 8 向数据追问",
                "Single JSON bundle of full objective reports + prompt for deep analysis",
            ),
            Self::CsvSummary => tr(
                lang,
                "每局一行结构化客观指标（UTF-8 BOM），方便让网页 AI 画图做纵向趋势对比",
                "One row per run (UTF-8 BOM) for spreadsheet or web AI trend plotting",
            ),
        }
    }
}

/// 发送给 AI 教练的回放信息档位（平衡回放时序视野与用户 Token 开销）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiReplayDetailTier {
    /// 一档：极省流全局统计（仅聚合指标 + 八方向 + 分段疲劳，不含逐发与回放切片；支持批量导出）
    Tier1Summary,
    /// 二档【默认】：完整复盘 + 关键回放切片（紧凑表头逐发表 + 2s 节奏流 + 失误/折返前 350ms 靶面微回放；支持批量导出）
    Tier2KeyReplay,
    /// 三档：单局全程高密轨迹回放（二档全部内容 + 全程 10Hz 预投影连续靶面轨迹与目标坐标流；仅单局行按钮二次确认后导出）
    Tier3FullTrajectory,
}

impl AiReplayDetailTier {
    /// 顶栏批量导出可选的一档与二档
    pub const BATCH_TIERS: [AiReplayDetailTier; 2] = [
        AiReplayDetailTier::Tier1Summary,
        AiReplayDetailTier::Tier2KeyReplay,
    ];

    pub fn short_tag(self) -> &'static str {
        match self {
            Self::Tier1Summary => "L1",
            Self::Tier2KeyReplay => "L2",
            Self::Tier3FullTrajectory => "L3",
        }
    }

    pub fn label_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::Tier1Summary => tr(
                lang,
                "一档 · 省流统计（约 1,000 Token/局）",
                "Tier 1 · Compact Summary (~1,000 Tokens/run)",
            ),
            Self::Tier2KeyReplay => tr(
                lang,
                "二档 · 关键回放切片（约 4,500 Token/局 · 推荐）",
                "Tier 2 · Key Replay Slices (~4,500 Tokens/run · Recommended)",
            ),
            Self::Tier3FullTrajectory => tr(
                lang,
                "三档 · 单局全程高密轨迹（约 13,000+ Token/局）",
                "Tier 3 · Full 10Hz Trajectory (~13,000+ Tokens/run)",
            ),
        }
    }

    /// 鼠标悬停胶囊时展示：该档位具体会发送给 AI 哪些信息、省略哪些信息及适用场景
    pub fn hover_detail_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::Tier1Summary => tr(
                lang,
                "【一档 · 省流统计（约 1,000 Token/局）】\n• 会发送：官方成绩、命中率/TTK、3D 靶面落点质心与五环/四象限、甩枪与反应漏斗汇总、跟靶同步指标、八方向强弱与局内分段疲劳。\n• 会省略：不含逐发开火明细表、不含 24×24 密度网格、不附带 125Hz 回放轨迹。\n• 适用场景：一次让 AI 看 10~30 局的长期趋势或跨局对比，极省 API 额度。",
                "[Tier 1 · Compact Summary (~1,000 Tokens/run)]\n• Sends: Official score, accuracy/TTK, 3D target centroids/rings/quadrants, flick/reaction/tracking summaries, 8-way sectors & intra-run fatigue.\n• Omits: Shot-by-shot table, 24x24 density grid, and 125Hz replay trajectories.\n• Best for: Multi-run (10-30 runs) trend audits at minimum API token cost.",
            ),
            Self::Tier2KeyReplay => tr(
                lang,
                "【二档 · 关键回放切片（约 4,500 Token/局 · 推荐）】\n• 会发送：一档全部汇总 + 紧凑编码的「逐发开火明细表」（全部 16 项物理列）+ 整局每 2 秒节奏时间轴 + 每次空枪/脱靶前 350ms 靶面微距慢动作轨迹（-320ms → 0ms）。\n• 会省略：不复制数百 KB 原始 125Hz 帧数组，避免本地 Agent 误读爆额度。\n• 适用场景：日常主力复盘（推荐），让 AI 精准看清为什么空枪、过冲、欠冲或点击牵拉。",
                "[Tier 2 · Key Replay Slices (~4,500 Tokens/run · Recommended)]\n• Sends: All Tier 1 metrics + compact CSV shot-by-shot table (all 16 columns) + 2s pacing timeline + 350ms pre-miss micro-replays (-320ms -> 0ms).\n• Omits: Raw multi-hundred-KB 125Hz frame arrays so local Agents do not waste tokens.\n• Best for: Daily coaching (Recommended) to diagnose exact miss/overshoot/pull causes.",
            ),
            Self::Tier3FullTrajectory => tr(
                lang,
                "【三档 · 单局全程高密轨迹（约 13,000+ Token/局）】\n• 会发送：二档全部内容 + 整局 10Hz（每 100ms）连续预投影靶面轨迹流 + 125Hz 原始回放侧车（本地 Agent 模式）。\n• 适用场景：连续光束跟靶（SmoothBot / Controlsphere 等）或单局全场视野路线深度显微镜排查。",
                "[Tier 3 · Full 10Hz Trajectory (~13,000+ Tokens/run)]\n• Sends: All Tier 2 data + full-run 10Hz continuous target-plane trajectory CSV + 125Hz replay sidecar (Local Agent mode).\n• Best for: Continuous beam tracking or deep single-run camera routing audits.",
            ),
        }
    }

    pub fn hint_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::Tier1Summary => tr(
                lang,
                "仅导出全局 3D 统计与八方向汇总，剥离逐发与回放序列，适合 10~30 局批量看长期趋势",
                "Global 3D stats & 8-way summary only; ideal for 10-30 run trend comparison",
            ),
            Self::Tier2KeyReplay => tr(
                lang,
                "高信息密度紧凑编码：含 2s 节奏时间轴、紧凑逐发表及每次空枪/脱靶前 350ms 靶面微距回放，比原始 JSON 省 73% Token 且信息量翻倍",
                "Includes 2s timeline, compact shot table & 350ms pre-miss micro-replays (saves 73% tokens vs raw JSON)",
            ),
            Self::Tier3FullTrajectory => tr(
                lang,
                "单局显微镜：在二档基础上追加整局 10Hz（每 100ms）连续预投影靶面轨迹流，适合连续光束跟靶或全场视野路线深挖",
                "Single-run microscope: adds full-run 10Hz pre-projected target-plane trajectory stream",
            ),
        }
    }
}

/// 单局三档（全程高密回放）导出前的 Token 预估与适用范围确认快照
#[derive(Debug, Clone)]
pub struct Tier3ConfirmState {
    pub session_key: String,
    pub scenario_name: String,
    pub date_label: String,
    pub duration_sec: f64,
    pub is_beam_or_tracking: bool,
    pub has_replay_sidecar: bool,
    pub replay_frame_count: usize,
    pub target_count: usize,
    pub shot_event_count: usize,
    pub est_tier1_tokens: usize,
    pub est_tier2_tokens: usize,
    pub est_tier3_tokens: usize,
    pub est_raw_125hz_tokens: usize,
}

/// 网页端 AI 单文件汇总导出结果
#[derive(Debug, Clone)]
pub struct WebAiExportResult {
    pub exported_count: usize,
    #[allow(dead_code)]
    pub skipped_count: usize,
    pub output_file: PathBuf,
    #[allow(dead_code)]
    pub output_dir: PathBuf,
}

/// 获取网页端 AI 导出文件根目录：`<save_dir>/AI Coach/web_exports`
pub fn web_ai_exports_dir_for_save_dir(save_dir: &Path) -> PathBuf {
    ai_coach_dir_for_save_dir(save_dir).join("web_exports")
}

/// 构建面向网页端 AI 的客观教练引导提示词（严禁引入任何应用内主观评分概念）
fn web_ai_coach_prompt_text(lang: UiLang) -> &'static str {
    match lang {
        UiLang::Zh => concat!(
            "请担任我的 KovaaK's 瞄准生物力学教练，严格只依据下方导出文件中的客观物理遥测指标与官方成绩进行分析（缺失数据请直说无法判断，严禁编造数值）。\n",
            "分析规则：\n",
            "1. 跟靶分析适用时看在靶率、速度增益、折返延迟、稳态 RMSE 与平滑度。增益是同向角速度比，不能判断超前或滞后。增益为 0 且无四分位、折返延迟为 0 均表示缺少样本。光束局不看点击指标；光束转火看停火迟滞与平滑度，不把 0 击杀 TTK 当作缺陷。\n",
            "2. 非光束点击、动态点射或转火，即使有跟靶段，仍应分析反应时间四段漏斗（TTFM / 主拉枪 / 微调 / 扳机确认）、首落点一步到位率/过冲率/不足率、点击前 12ms 牵拉方向与幅度、路径效率与五环/四象限落点重心。\n",
            "3. 坐标系与字段口径防护：若 `coordinate_system = backfilled_rawinput_only_no_3d_target_pos`，说明无 3D 靶点坐标，请勿解读五环、四象限或质心；`raw_input_rate_hz = 0` 仅表示 RawInput 静止或未计数，连续光束跟靶局中 `shot_events` 为空属正常协议口径，均不代表数据损坏。\n",
            "4. 请按「核心优势 → 主要动作瓶颈（附物理因果链）→ 可量化训练任务与禁忌」三部分输出具体可执行的复盘建议。"
        ),
        UiLang::En => concat!(
            "Act as my KovaaK's aim biomechanics coach. Base your diagnosis strictly on the objective telemetry metrics and official scores below (never invent missing numbers).\n",
            "Rules:\n",
            "1. Where tracking applies, analyze On-Target %, Velocity Gain (speed ratio, not lag or lead), Reversal Latency, RMSE and smoothness. Zero gain without quartiles and zero reversal latency mean no sample. Ignore click fields on beams; use stop delay and smoothness for beam switching. Do not treat zero-kill TTK as a flaw.\n",
            "2. On non-beam clicks or switches, even with tracking segments, analyze the 4-stage reaction funnel (TTFM / Primary Flick / Micro-Correction / Trigger Delay), initial landing (On-Target / Overshoot / Undershoot), pre-click 12ms pull drift & direction, path efficiency, and 5-ring / quadrant / centroid distributions.\n",
            "3. Coordinate & field guard: if `coordinate_system = backfilled_rawinput_only_no_3d_target_pos`, ignore 3D rings, quadrants, and centroids; `raw_input_rate_hz = 0` only means RawInput was idle/uncounted, and empty `shot_events` on continuous beam runs is expected by schema (not file corruption).\n",
            "4. Output: Strengths -> Primary Mechanical Bottlenecks (with causal evidence) -> Quantified Drills & Guardrails."
        ),
    }
}

/// 递归清洗 JSON Value 中可能存在的应用内主观评分/评级字段，确保导给任何外部 AI 的数据保持 100% 客观
fn strip_subjective_fields_from_json_value(val: &mut Value) {
    const FORBIDDEN_KEYS: [&str; 11] = [
        "overall_score",
        "overall_grade",
        "tension_index",
        "segment_tension",
        "score_items",
        "coach_feedback",
        "recommended_sens",
        "next_session_goal",
        "local_insights",
        "in_app_score",
        "hand_tension",
    ];
    match val {
        Value::Object(map) => {
            for k in FORBIDDEN_KEYS {
                map.remove(k);
            }
            for child in map.values_mut() {
                strip_subjective_fields_from_json_value(child);
            }
        }
        Value::Array(arr) => {
            for child in arr.iter_mut() {
                strip_subjective_fields_from_json_value(child);
            }
        }
        _ => {}
    }
}

/// 生成单局的统一客观事实行，供 Markdown / TXT / CSV 复用同一数据源（杜绝重复逻辑）
struct ObjectiveSessionRow {
    entry_index: usize,
    scenario_name: String,
    timestamp: String,
    category_label: String,
    mode_tag: String,
    coordinate_system: String,
    is_backfill: bool,
    tracking_applicable: bool,
    mode: KpiMetricMode,
    duration_sec: f64,
    fov_horizontal: f32,
    dpi: Option<u32>,
    horizontal_sens: Option<f32>,
    sens_scale: String,
    cm_per_360: Option<f32>,
    official_score: f32,
    accuracy_pct: f32,
    shots_hit: u32,
    shots_fired: u32,
    kills_total: u32,
    avg_ttk_ms: f32,
    p90_ttk_ms: f32,
    on_target_pct: f32,
    velocity_gain_mean: Option<f32>,
    velocity_gain_p25_p75: Option<[f32; 2]>,
    reversal_latency_ms: Option<f32>,
    steady_rmse_deg: f32,
    weakest_8way_summary: String,
    on_target_initial_pct: f32,
    overshoot_pct: f32,
    undershoot_pct: f32,
    avg_overshoot_deg: f32,
    avg_micro_corr_ms: f32,
    ttfm_ms: f32,
    total_ttfs_ms: f32,
    path_eff_ratio: f32,
    overkill_stop_delay_ms: f32,
    ldlj: f32,
    velocity_cv: f32,
    tremor_8_25hz: f32,
    pre_click_drift_norm: f32,
    pre_click_dir: String,
    hit_centroid_u: f32,
    hit_centroid_v: f32,
    miss_centroid_u: f32,
    miss_centroid_v: f32,
    bullseye_pct: f32,
    far_miss_pct: f32,
    quad_tl: f32,
    quad_tr: f32,
    quad_bl: f32,
    quad_br: f32,
    fatigue_summary: String,
    source_file: String,
}

fn find_weakest_tracking_sector(report: &AiCoachSessionReport) -> String {
    let Some(ref d8) = report.tracking_analysis.directional_8way else {
        return String::new();
    };
    let sectors: [(&str, TrackingDirectionalSectorStats); 8] = [
        ("E", d8.e),
        ("NE", d8.ne),
        ("N", d8.n),
        ("NW", d8.nw),
        ("W", d8.w),
        ("SW", d8.sw),
        ("S", d8.s),
        ("SE", d8.se),
    ];
    let mut valid = sectors.iter().filter(|(_, s)| s.sample_frames >= 20);
    let weakest = valid
        .clone()
        .min_by(|a, b| a.1.time_on_target_pct.total_cmp(&b.1.time_on_target_pct));
    // 只有一个有效方向，或所有方向相同，都不存在可比较的薄弱方向。
    let Some((name, s)) = weakest else {
        return String::new();
    };
    if !valid.any(|(_, other)| other.time_on_target_pct > s.time_on_target_pct) {
        return String::new();
    }
    let gain = if crate::gui::data::has_sector_gain(s) {
        format!(", Gain {:.2}x", s.velocity_gain_mean)
    } else {
        String::new()
    };
    format!(
        "{} (On-Target {:.1}%{}, RMSE {:.2}°)",
        name, s.time_on_target_pct, gain, s.rmse_deg
    )
}

fn build_objective_row(
    idx: usize,
    entry: &SessionSummaryEntry,
    report_opt: Option<&AiCoachSessionReport>,
    lang: UiLang,
) -> ObjectiveSessionRow {
    if let Some(r) = report_opt {
        let mode = kpi_metric_mode(r);
        let tracking_app = r.tracking_analysis.applicable;
        let is_backfill = is_backfill_coordinate_system(&r.accuracy_heatmap.coordinate_system);
        let mode_tag = match mode {
            KpiMetricMode::BeamTracking => tr(lang, "连续光束跟靶", "Continuous Beam Tracking"),
            KpiMetricMode::BeamSwitching => tr(lang, "光束转火", "Beam Switching"),
            KpiMetricMode::Click if tracking_app => tr(lang, "点击与跟靶", "Clicking with Tracking"),
            KpiMetricMode::Click => tr(lang, "点击 / 甩枪 / 转火", "Clicking / Flick / Switching"),
        }.to_string();
        let ic = &r.session_meta.integrity_check;
        let sens = r.session_meta.sensitivity.as_ref();
        let rz = &r.accuracy_heatmap.radial_zone_pct;
        let q = &r.accuracy_heatmap.quadrant_distribution_pct;
        let seg_strs: Vec<String> = r
            .intra_run_fatigue_segments
            .iter()
            .map(|seg| {
                format!(
                    "[{:.0}-{:.0}s: Acc {:.1}%, LDLJ {:.2}]",
                    seg.window_sec[0], seg.window_sec[1], seg.acc_pct, seg.ldlj
                )
            })
            .collect();
        ObjectiveSessionRow {
            entry_index: idx + 1,
            scenario_name: if r.session_meta.scenario_name.is_empty() {
                entry.scenario_name.clone()
            } else {
                r.session_meta.scenario_name.clone()
            },
            timestamp: if r.session_meta.timestamp_utc.is_empty() {
                entry.date_label.clone()
            } else {
                format!("{} ({})", entry.date_label, r.session_meta.timestamp_utc)
            },
            category_label: entry.category.label_i18n(lang).to_string(),
            mode_tag,
            coordinate_system: r.accuracy_heatmap.coordinate_system.clone(),
            is_backfill,
            tracking_applicable: tracking_app,
            mode,
            duration_sec: if r.session_meta.duration_sec > 0.0 {
                r.session_meta.duration_sec
            } else {
                entry.duration_sec
            },
            fov_horizontal: r.session_meta.fov_horizontal,
            dpi: sens.map(|s| s.dpi),
            horizontal_sens: sens.map(|s| s.horizontal_sens),
            sens_scale: sens.map(|s| s.sens_scale.clone()).unwrap_or_default(),
            cm_per_360: sens.map(|s| s.cm_per_360).or(entry.cm_per_360),
            official_score: if ic.official_score > 0.0 {
                ic.official_score
            } else {
                entry.official_score
            },
            accuracy_pct: r.overall_summary.accuracy_pct,
            shots_hit: ic.official_shots_hit.max(ic.telemetry_shots_hit),
            shots_fired: ic.official_shots_fired.max(ic.telemetry_shots_fired),
            kills_total: r.overall_summary.kills_total,
            avg_ttk_ms: r.overall_summary.avg_ttk_ms,
            p90_ttk_ms: r.overall_summary.p90_ttk_ms,
            on_target_pct: r.tracking_analysis.time_on_target_pct,
            velocity_gain_mean: has_tracking_gain(&r.tracking_analysis)
                .then_some(r.tracking_analysis.velocity_gain_mean),
            velocity_gain_p25_p75: r.tracking_analysis.velocity_gain_p25_p75,
            reversal_latency_ms: (tracking_app && r.tracking_analysis.reversal_reaction_latency_ms_avg > 0.0)
                .then_some(r.tracking_analysis.reversal_reaction_latency_ms_avg),
            steady_rmse_deg: r.tracking_analysis.steady_state_rmse_deg,
            weakest_8way_summary: if tracking_app {
                find_weakest_tracking_sector(r)
            } else {
                String::new()
            },
            on_target_initial_pct: r
                .flick_kinetics
                .initial_landing_classification_pct
                .on_target_initial,
            overshoot_pct: r.flick_kinetics.initial_landing_classification_pct.overshoot,
            undershoot_pct: r.flick_kinetics.initial_landing_classification_pct.undershoot,
            avg_overshoot_deg: r.flick_kinetics.avg_overshoot_magnitude_deg,
            avg_micro_corr_ms: r.flick_kinetics.avg_micro_correction_duration_ms,
            ttfm_ms: r.reaction_time_funnel_ms.ttfm_visual_confirmation_avg,
            total_ttfs_ms: r.reaction_time_funnel_ms.total_ttfs_avg,
            path_eff_ratio: r.target_switching.avg_path_efficiency_ratio,
            overkill_stop_delay_ms: r.target_switching.avg_overkill_stop_delay_ms,
            ldlj: r.smoothness_and_mechanics.log_dimensionless_jerk_avg,
            velocity_cv: r.smoothness_and_mechanics.velocity_cv_steady,
            tremor_8_25hz: r
                .smoothness_and_mechanics
                .high_freq_tremor_8_25hz_power_ratio,
            pre_click_drift_norm: r
                .smoothness_and_mechanics
                .click_disturbance
                .avg_pre_click_12ms_drift_norm,
            pre_click_dir: r
                .smoothness_and_mechanics
                .click_disturbance
                .dominant_pull_direction
                .clone(),
            hit_centroid_u: r.accuracy_heatmap.hit_centroid.u,
            hit_centroid_v: r.accuracy_heatmap.hit_centroid.v,
            miss_centroid_u: r.accuracy_heatmap.miss_centroid.u,
            miss_centroid_v: r.accuracy_heatmap.miss_centroid.v,
            bullseye_pct: rz.bullseye_0_to_0_33,
            far_miss_pct: rz.far_miss_gt_1_5,
            quad_tl: q.top_left,
            quad_tr: q.top_right,
            quad_bl: q.bottom_left,
            quad_br: q.bottom_right,
            fatigue_summary: seg_strs.join(" -> "),
            source_file: entry.file_name.clone(),
        }
    } else {
        ObjectiveSessionRow {
            entry_index: idx + 1,
            scenario_name: entry.scenario_name.clone(),
            timestamp: entry.date_label.clone(),
            category_label: entry.category.label_i18n(lang).to_string(),
            mode_tag: entry.category.label_i18n(lang).to_string(),
            coordinate_system: entry.coordinate_system.clone(),
            is_backfill: entry.is_backfill,
            tracking_applicable: false,
            mode: KpiMetricMode::Click,
            duration_sec: entry.duration_sec,
            fov_horizontal: 0.0,
            dpi: None,
            horizontal_sens: None,
            sens_scale: String::new(),
            cm_per_360: entry.cm_per_360,
            official_score: entry.official_score,
            accuracy_pct: entry.accuracy_pct,
            shots_hit: 0,
            shots_fired: 0,
            kills_total: entry.kills_total,
            avg_ttk_ms: entry.avg_ttk_ms,
            p90_ttk_ms: 0.0,
            on_target_pct: 0.0,
            velocity_gain_mean: None,
            velocity_gain_p25_p75: None,
            reversal_latency_ms: None,
            steady_rmse_deg: 0.0,
            weakest_8way_summary: String::new(),
            on_target_initial_pct: entry.on_target_initial_pct,
            overshoot_pct: entry.overshoot_pct,
            undershoot_pct: 0.0,
            avg_overshoot_deg: 0.0,
            avg_micro_corr_ms: 0.0,
            ttfm_ms: 0.0,
            total_ttfs_ms: 0.0,
            path_eff_ratio: entry.path_eff_pct / 100.0,
            overkill_stop_delay_ms: 0.0,
            ldlj: entry.ldlj,
            velocity_cv: 0.0,
            tremor_8_25hz: 0.0,
            pre_click_drift_norm: 0.0,
            pre_click_dir: String::new(),
            hit_centroid_u: 0.0,
            hit_centroid_v: 0.0,
            miss_centroid_u: 0.0,
            miss_centroid_v: 0.0,
            bullseye_pct: 0.0,
            far_miss_pct: 0.0,
            quad_tl: 0.0,
            quad_tr: 0.0,
            quad_bl: 0.0,
            quad_br: 0.0,
            fatigue_summary: String::new(),
            source_file: entry.file_name.clone(),
        }
    }
}

/// 将归一化切平面坐标 `(u_r, v_r)` 按目标碰撞体形状（球体/胶囊体/盒体）计算归一化半径 `r_norm <= 1.0` 为在靶
fn compute_replay_shape_r_norm(
    du_cm: f32,
    dv_cm: f32,
    r_cm: f32,
    h_cm: f32,
    collider_kind: u8,
) -> (f32, f32, f32) {
    let r_safe = r_cm.max(0.5);
    let h_safe = h_cm.max(0.5);
    let u_r = du_cm / r_safe;
    let v_r = dv_cm / r_safe;
    let r_norm = match collider_kind {
        replay_collider_kind::BOX => (du_cm.abs() / r_safe).max(dv_cm.abs() / h_safe),
        replay_collider_kind::CAPSULE => {
            let spine = (h_safe - r_safe).max(0.0);
            let dy_clamped = dv_cm.abs().saturating_sub_f32(spine);
            ((du_cm * du_cm + dy_clamped * dy_clamped).sqrt()) / r_safe
        }
        _ => ((du_cm * du_cm + dv_cm * dv_cm).sqrt()) / r_safe,
    };
    (u_r, v_r, r_norm)
}

trait SaturatingSubF32 {
    fn saturating_sub_f32(self, other: f32) -> f32;
}
impl SaturatingSubF32 for f32 {
    #[inline]
    fn saturating_sub_f32(self, other: f32) -> f32 {
        if self > other {
            self - other
        } else {
            0.0
        }
    }
}

/// 从同目录 `.replay.json` 加载并构建 [`ReplaySequence`]（无侧车或解析失败时返回 `None`）
fn load_replay_sequence_for_session(
    session_path: &Path,
    report: &AiCoachSessionReport,
) -> Option<(SessionReplayData, ReplaySequence)> {
    let (data, _) = load_companion_replay(session_path, report)?;
    let seq = ReplaySequence::build(&data);
    if seq.is_playable() {
        Some((data, seq))
    } else {
        None
    }
}

/// 估算单局在三档导出下的 Token 开销，供单局列表行上的「导出完整回放」确认弹窗实时展示
pub fn estimate_session_tier_tokens(entry: &SessionSummaryEntry) -> Tier3ConfirmState {
    let raw_main = fs::read_to_string(&entry.path).unwrap_or_default();
    let parsed_report = serde_json::from_str::<AiCoachSessionReport>(&raw_main).ok();
    let shot_count = parsed_report
        .as_ref()
        .map(|r| r.shot_events.len())
        .unwrap_or(0);
    let is_beam_or_tracking = parsed_report
        .as_ref()
        .map(|r| r.is_beam_tracking_session || r.tracking_analysis.applicable)
        .unwrap_or(entry.category == ScenarioCategory::Tracking);
    let duration_sec = parsed_report
        .as_ref()
        .map(|r| {
            if r.session_meta.duration_sec > 0.0 {
                r.session_meta.duration_sec
            } else {
                entry.duration_sec
            }
        })
        .unwrap_or(entry.duration_sec)
        .max(1.0);

    let (has_replay, frame_count, target_count, raw_rep_bytes) = parsed_report
        .as_ref()
        .and_then(|report| load_companion_replay(&entry.path, report))
        .map(|(data, bytes)| (true, data.frames.len(), data.target_catalog.len(), bytes))
        .unwrap_or_default();

    // 一档：全局统计表 + 3D 靶面指标摘要 ≈ 1,050 tokens
    let est_tier1_tokens = 1_050usize;
    // 二档：一档 + 紧凑 CSV 逐发表（每发 ~22 tokens，省去 87% JSON 键名）+ 2s 时间轴 + 关键失误前 350ms 微回放
    let compact_shots_tokens = shot_count * 22;
    let micro_replay_tokens = if has_replay { 1_450 } else { 0 };
    let est_tier2_tokens = est_tier1_tokens + compact_shots_tokens + micro_replay_tokens + 450;
    // 三档：二档 + 全程 10Hz（每 100ms 一点）预投影连续靶面轨迹与目标运动流（每秒约 125 tokens）
    let full_10hz_tokens = if has_replay {
        (duration_sec * 125.0).round() as usize
    } else {
        0
    };
    let est_tier3_tokens = est_tier2_tokens + full_10hz_tokens;
    let est_raw_125hz_tokens = (raw_main.len() + raw_rep_bytes) / 3;

    Tier3ConfirmState {
        session_key: canonical_session_key(entry),
        scenario_name: entry.scenario_name.clone(),
        date_label: entry.date_label.clone(),
        duration_sec,
        is_beam_or_tracking,
        has_replay_sidecar: has_replay,
        replay_frame_count: frame_count,
        target_count,
        shot_event_count: shot_count,
        est_tier1_tokens,
        est_tier2_tokens,
        est_tier3_tokens,
        est_raw_125hz_tokens,
    }
}

/// 将 Token 数格式化为带千分位逗号的字符串（如 `1050` -> `"1,050"`）
pub fn format_token_count(tokens: usize) -> String {
    let s = tokens.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

/// 基于内存中的 `SessionSummaryEntry` 快速估算单局导出交给 AI 分析的约估 Token（零磁盘 I/O，用于 GUI 实时渲染）
fn estimate_single_entry_tokens_fast(
    entry: &SessionSummaryEntry,
    tier: AiReplayDetailTier,
) -> usize {
    let base_l1 = 1_050usize;
    if tier == AiReplayDetailTier::Tier1Summary {
        return base_l1;
    }

    let est_shots = if entry.category == ScenarioCategory::Tracking || entry.is_backfill {
        0usize
    } else if entry.accuracy_pct > 5.0 && entry.kills_total > 0 {
        ((entry.kills_total as f64) / ((entry.accuracy_pct as f64) / 100.0))
            .round()
            .clamp(entry.kills_total as f64, 400.0) as usize
    } else {
        (entry.duration_sec.max(1.0) * 1.5).round() as usize
    };
    let compact_shots_tokens = est_shots.min(260) * 22;
    let micro_replay_tokens = if !entry.is_backfill { 1_450 } else { 0 };
    let tier2 = base_l1 + compact_shots_tokens + micro_replay_tokens + 450;

    if tier == AiReplayDetailTier::Tier2KeyReplay {
        return tier2;
    }

    let full_10hz_tokens = if !entry.is_backfill {
        (entry.duration_sec.max(1.0) * 125.0).round() as usize
    } else {
        0
    };
    tier2 + full_10hz_tokens
}

/// 批量估算一次导出交给 AI 分析所需的约估 Token（`web_format == None` 为本地 Agent；`Some(...)` 为网页端打包）
pub fn estimate_batch_export_tokens(
    entries: &[&SessionSummaryEntry],
    tier: AiReplayDetailTier,
    web_format: Option<WebAiExportFormat>,
) -> usize {
    if entries.is_empty() {
        return 0;
    }
    if web_format == Some(WebAiExportFormat::CsvSummary) {
        return 200 + entries.len() * 120;
    }
    let sum: usize = entries
        .iter()
        .map(|e| estimate_single_entry_tokens_fast(e, tier))
        .sum();
    let prompt_overhead = if web_format.is_some() { 450 } else { 0 };
    sum + prompt_overhead
}

/// 生成紧凑 CSV 表头化的逐发开火明细（相比原始 JSON 缩进对象数组节省 ~87.7% Token，且保留全部 16 个物理维度）
fn format_compact_shot_events_block(report: &AiCoachSessionReport, lang: UiLang) -> String {
    if report.shot_events.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(report.shot_events.len() * 68 + 256);
    let _ = writeln!(
        out,
        "- {} ({} {}):",
        tr(
            lang,
            "逐发开火紧凑明细表 (CSV 紧凑编码，省 87% Token 且完整保留全部物理维度)",
            "Compact Shot-by-Shot Table (CSV-encoded, full 16 biomechanics columns)"
        ),
        report.shot_events.len(),
        tr(lang, "发", "shots")
    );
    out.push_str("```csv
");
    out.push_str("id,t_s,hit,u_r,v_r,r_norm,ang_deg,dir,ttfm_ms,flick_ms,micro_ms,trig_ms,land,ratio,eff,drift_r
");
    for s in &report.shot_events {
        let land_code = match s.landing_type.as_str() {
            "OVERSHOOT" => "OVER",
            "UNDERSHOOT" => "UNDER",
            "ON_TARGET" => "ON",
            other => other,
        };
        let _ = writeln!(
            out,
            "{},{:.2},{},{:+.2},{:+.2},{:.2},{:.1},{},{:.0},{:.0},{:.0},{:.0},{},{:.2},{:.2},{:.3}",
            s.shot_id,
            s.t_ms * 1e-3,
            if s.is_hit { 1 } else { 0 },
            s.u_norm,
            s.v_norm,
            s.r_norm,
            s.flick_angle_deg,
            s.direction_sector,
            s.ttfm_ms,
            s.primary_flick_ms,
            s.micro_corr_ms,
            s.trigger_delay_ms,
            land_code,
            s.landing_ratio,
            s.path_eff,
            s.pre_click_drift_norm
        );
    }
    out.push_str("```
");
    out
}

/// 从 125Hz `.replay.json` 重建序列中提取 AI 教练专用的高信息密度回放剧本：
/// - `Tier2KeyReplay`：输出 ① 目标几何目录、② 整局 2 秒级节奏时间轴、③ 关键失误/慢杀/最长脱靶段前 350ms 的靶面微距回放轨迹；
/// - `Tier3FullTrajectory`：在二档基础上，额外输出整局 10Hz（每 100ms）连续预投影靶面轨迹流 `(t_s, pitch, yaw, ang_spd, tgt_uid, u_r, v_r, r_norm, on_target, tgt_vel_deg_s)`。
fn format_replay_digest_for_ai(
    seq: &ReplaySequence,
    report_opt: Option<&AiCoachSessionReport>,
    tier: AiReplayDetailTier,
    lang: UiLang,
) -> String {
    if tier == AiReplayDetailTier::Tier1Summary || !seq.is_playable() {
        return String::new();
    }
    let mut out = String::with_capacity(4096);
    let dur_s = seq.duration_ms as f32 * 1e-3;

    // 1) 场景目标几何目录摘要
    let _ = writeln!(
        out,
        "- {} (`{}` · {:.1}s · {} 帧 @{:.0}Hz · {} 个目标实体):",
        tr(
            lang,
            "2D/3D 回放侧车物理重建摘要",
            "2D/3D Replay Sidecar Reconstructed Digest"
        ),
        seq.scenario_name,
        dur_s,
        seq.frames.len(),
        seq.sample_rate_hz(),
        seq.catalog.len()
    );

    let is_beam = report_opt.is_some_and(|r| kpi_metric_mode(r) != KpiMetricMode::Click);
    // 2) 整局 2 秒级节奏时间轴（让 AI 看清整局哪几秒连杀、哪几秒断档或掉在靶率）
    let _ = writeln!(
        out,
        "- {}:",
        tr(
            lang,
            "整局 2 秒级回放节奏时间轴 (2s Window Pacing)",
            "Full-Run 2-Second Pacing Timeline"
        )
    );
    if is_beam {
        let _ = writeln!(
            out,
            "  > {}",
            tr(
                lang,
                "说明：本局为连续光束场景，逐发事件不记录，分窗 hits/misses 标为 NA（非零命中）；权威总命中/总开火请以 session_meta.integrity_check 为准。",
                "Note: Continuous beam session — per-shot events are not recorded, so per-window hits/misses are marked NA (not zero hits); use session_meta.integrity_check for authoritative hit/fired totals."
            )
        );
    }
    out.push_str("```csv
");
    out.push_str("window_s,avg_spd_deg_s,peak_spd_deg_s,on_target_pct,kills,hits,misses
");
    let step_ms = 2_000u32;
    let mut w_start = 0u32;
    while w_start < seq.duration_ms {
        let w_end = (w_start + step_ms).min(seq.duration_ms);
        if w_end <= w_start {
            break;
        }
        let is_last_window = w_end >= seq.duration_ms;
        let mut spd_sum = 0.0f32;
        let mut spd_max = 0.0f32;
        let mut spd_cnt = 0usize;
        let mut on_tgt_cnt = 0usize;
        let mut valid_proj_cnt = 0usize;

        let mut t_probe = w_start as f32;
        let mut prev_f = seq.sample_at(t_probe);
        while t_probe <= w_end as f32 {
            if let Some(cur_f) = seq.sample_at(t_probe) {
                if let Some(ref pf) = prev_f {
                    let spd = angular_speed_deg_s(pf, &cur_f);
                    if spd.is_finite() && spd < 3_000.0 {
                        spd_sum += spd;
                        spd_max = spd_max.max(spd);
                        spd_cnt += 1;
                    }
                }
                if let Some((uid, tpos, _)) = seq.resolve_guide_target(&cur_f) {
                    if let Some(meta) = seq.target_meta(uid) {
                        let (r_cm, h_cm) = collider_half_extent_cm(meta);
                        if let Some(off) = project_ray_to_target_plane(
                            cur_f.cam_pos,
                            tpos,
                            cur_f.pitch_deg,
                            cur_f.yaw_deg,
                        ) {
                            valid_proj_cnt += 1;
                            let (_, _, rn) = compute_replay_shape_r_norm(
                                off.x,
                                off.y,
                                r_cm,
                                h_cm,
                                meta.collider_kind,
                            );
                            if rn <= 1.0 {
                                on_tgt_cnt += 1;
                            }
                        }
                    }
                }
                prev_f = Some(cur_f);
            }
            t_probe += 40.0; // 25Hz 采样统计该 2s 窗口
        }

        let mut kills = 0usize;
        let mut hits = 0usize;
        let mut misses = 0usize;
        for ev in &seq.events {
            let in_window = ev.t_offset_ms >= w_start
                && if is_last_window {
                    ev.t_offset_ms <= w_end
                } else {
                    ev.t_offset_ms < w_end
                };
            if in_window {
                match ev.event_kind {
                    0 => misses += 1,
                    1 => hits += 1,
                    2 => kills += 1,
                    _ => {}
                }
            }
        }
        let avg_spd = if spd_cnt > 0 {
            spd_sum / spd_cnt as f32
        } else {
            0.0
        };
        let on_pct_str = if valid_proj_cnt > 0 {
            format!("{:.1}%", on_tgt_cnt as f32 * 100.0 / valid_proj_cnt as f32)
        } else {
            "NA".to_string()
        };
        let (hits_str, misses_str) = if is_beam {
            ("NA".to_string(), "NA".to_string())
        } else {
            (hits.to_string(), misses.to_string())
        };
        let _ = writeln!(
            out,
            "{:.0}-{:.0}s,{:.1},{:.1},{},{},{},{}",
            w_start as f32 * 1e-3,
            w_end as f32 * 1e-3,
            avg_spd,
            spd_max,
            on_pct_str,
            kills,
            hits_str,
            misses_str
        );
        w_start += step_ms;
    }
    out.push_str("```
");

    // 3) 关键失误 / 慢杀 / 脱靶前 350ms 微距回放切片（还原准星在靶面切平面上的逼近轨迹与过冲/牵拉过程）
    let miss_events: Vec<_> = seq
        .events
        .iter()
        .filter(|e| e.event_kind == 0)
        .collect();

    if !is_beam && !miss_events.is_empty() {
        let max_slices = 18usize;
        let stride = (miss_events.len() / max_slices).max(1);
        let selected_misses: Vec<_> = miss_events.iter().step_by(stride).take(max_slices).collect();
        let _ = writeln!(
            out,
            "- {} ({} / {} {}):",
            tr(
                lang,
                "关键空枪前 350ms 靶面微距慢动作回放 ( offsets: -320ms -> -160ms -> -80ms -> -40ms -> -16ms -> 0ms 开火 )",
                "350ms Pre-Miss Target-Plane Micro-Replays (-320ms -> -160ms -> -80ms -> -40ms -> -16ms -> 0ms Fire)"
            ),
            selected_misses.len(),
            miss_events.len(),
            tr(lang, "发空枪", "misses")
        );
        out.push_str("```text
");
        let offsets_ms: [f32; 6] = [-320.0, -160.0, -80.0, -40.0, -16.0, 0.0];
        for (idx, ev) in selected_misses.iter().enumerate() {
            let t0 = ev.t_offset_ms as f32;
            let uid = ev.target_uid;
            let meta_opt = seq.target_meta(uid);
            let (r_cm, h_cm, c_kind) = meta_opt
                .map(|m| {
                    let (r, h) = collider_half_extent_cm(m);
                    (r, h, m.collider_kind)
                })
                .unwrap_or((45.0, 45.0, 0));

            // 计算目标在该 160ms 窗口内的移动速度与方向
            let tgt_motion = match (
                seq.sample_at((t0 - 160.0).max(0.0)),
                seq.sample_at(t0),
            ) {
                (Some(fa), Some(fb)) => match (fa.target_pos(uid), fb.target_pos(uid)) {
                    (Some(pa), Some(pb)) => {
                        let dy = pb[1] - pa[1];
                        let dz = pb[2] - pa[2];
                        let dx = pb[0] - pa[0];
                        let spd_cm_s = ((dx * dx + dy * dy + dz * dz).sqrt()) / 0.16;
                        if spd_cm_s < 15.0 {
                            "static".to_string()
                        } else {
                            format!("mov({:.0}cm/s,dY={:+.0},dZ={:+.0})", spd_cm_s, dy, dz)
                        }
                    }
                    _ => "unknown".to_string(),
                },
                _ => "unknown".to_string(),
            };

            let mut steps_str = Vec::with_capacity(offsets_ms.len());
            for &dt in &offsets_ms {
                let tp = (t0 + dt).clamp(0.0, seq.duration_ms as f32);
                if let Some(f_cur) = seq.sample_at(tp) {
                    let spd = seq
                        .sample_at((tp - 16.0).max(0.0))
                        .map(|f_prev| angular_speed_deg_s(&f_prev, &f_cur))
                        .unwrap_or(0.0);
                    if let Some(tpos) = f_cur.target_pos(uid) {
                        if let Some(off) = project_ray_to_target_plane(
                            f_cur.cam_pos,
                            tpos,
                            f_cur.pitch_deg,
                            f_cur.yaw_deg,
                        ) {
                            let (ur, vr, rn) =
                                compute_replay_shape_r_norm(off.x, off.y, r_cm, h_cm, c_kind);
                            steps_str.push(format!(
                                "{:.0}ms:({:+.2}R,{:+.2}R|r={:.2}| aspd={:.0}°/s)",
                                dt, ur, vr, rn, spd
                            ));
                            continue;
                        }
                    }
                }
                steps_str.push(format!("{:.0}ms:(off-view)", dt));
            }
            let _ = writeln!(
                out,
                "Miss#{} @{:.2}s [tgt#{} {}]: {}",
                idx + 1,
                t0 * 1e-3,
                uid,
                tgt_motion,
                steps_str.join(" -> ")
            );
        }
        out.push_str("```
");
    } else {
        // 连续跟靶或 0 空枪局：提取最大脱靶偏移 / 高速变向的 Top 8 关键窗口（每个窗口 400ms 轨迹）
        let _ = writeln!(
            out,
            "- {}:",
            tr(
                lang,
                "跟靶关键脱靶 / 靶标变向微距回放切片 (400ms 窗口)",
                "Key Tracking Off-Target / Reversal Micro-Replay Windows (400ms)"
            )
        );
        out.push_str("```text
");
        let mut worst_points: Vec<(f32, f32, u16)> = Vec::new();
        let mut scanned_valid_proj_cnt = 0usize;
        let mut t_scan = 200.0f32;
        while t_scan + 200.0 <= seq.duration_ms as f32 {
            if let Some(f_cur) = seq.sample_at(t_scan) {
                if let Some((uid, tpos, _)) = seq.resolve_guide_target(&f_cur) {
                    if let Some(meta) = seq.target_meta(uid) {
                        let (r_cm, h_cm) = collider_half_extent_cm(meta);
                        if let Some(off) = project_ray_to_target_plane(
                            f_cur.cam_pos,
                            tpos,
                            f_cur.pitch_deg,
                            f_cur.yaw_deg,
                        ) {
                            scanned_valid_proj_cnt += 1;
                            let (_, _, rn) = compute_replay_shape_r_norm(
                                off.x,
                                off.y,
                                r_cm,
                                h_cm,
                                meta.collider_kind,
                            );
                            if rn > 1.05 {
                                worst_points.push((rn, t_scan, uid));
                            }
                        }
                    }
                }
            }
            t_scan += 250.0;
        }
        worst_points.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut picked_times: Vec<f32> = Vec::new();
        for (rn, t_center, uid) in worst_points {
            if picked_times.len() >= 8 {
                break;
            }
            if picked_times.iter().any(|&pt| (pt - t_center).abs() < 1_200.0) {
                continue;
            }
            picked_times.push(t_center);
            let meta_opt = seq.target_meta(uid);
            let (r_cm, h_cm, c_kind) = meta_opt
                .map(|m| {
                    let (r, h) = collider_half_extent_cm(m);
                    (r, h, m.collider_kind)
                })
                .unwrap_or((45.0, 45.0, 0));
            let mut steps = Vec::new();
            for dt in [-200.0f32, -100.0, 0.0, 100.0, 200.0] {
                let tp = (t_center + dt).clamp(0.0, seq.duration_ms as f32);
                if let Some(fc) = seq.sample_at(tp) {
                    let spd = seq
                        .sample_at((tp - 16.0).max(0.0))
                        .map(|fp| angular_speed_deg_s(&fp, &fc))
                        .unwrap_or(0.0);
                    if let Some(tpos) = fc.target_pos(uid) {
                        if let Some(off) = project_ray_to_target_plane(
                            fc.cam_pos,
                            tpos,
                            fc.pitch_deg,
                            fc.yaw_deg,
                        ) {
                            let (ur, vr, r_n) =
                                compute_replay_shape_r_norm(off.x, off.y, r_cm, h_cm, c_kind);
                            steps.push(format!(
                                "{:+.0}ms:({:+.2}R,{:+.2}R|r={:.2}|aspd={:.0}°/s)",
                                dt, ur, vr, r_n, spd
                            ));
                        }
                    }
                }
            }
            let _ = writeln!(
                out,
                "OffTarget @{:.2}s (peak_r={:.2}R, tgt#{}): {}",
                t_center * 1e-3,
                rn,
                uid,
                steps.join(" -> ")
            );
        }
        if picked_times.is_empty() {
            if scanned_valid_proj_cnt > 0 {
                out.push_str("All sampled frames stayed within <=1.05R target boundary.
");
            } else {
                out.push_str("No valid target projections in sampled frames (target absent or projection unavailable).
");
            }
        }
        out.push_str("```
");
    }

    // 4) 三档专属：全程 10Hz（每 100ms）连续预投影靶面轨迹流
    if tier == AiReplayDetailTier::Tier3FullTrajectory {
        let _ = writeln!(
            out,
            "- {}:",
            tr(
                lang,
                "三档专属 · 全程 10Hz (每 100ms) 连续预投影靶面轨迹流 (Full-Run 10Hz Continuous Trajectory)",
                "Tier 3 Exclusive · Full-Run 10Hz (100ms) Pre-Projected Target-Plane Trajectory"
            )
        );
        out.push_str("```csv
");
        out.push_str("t_s,pitch_deg,yaw_deg,aim_spd_deg_s,guide_uid,u_r,v_r,r_norm,on_target,alive_cnt
");
        let mut t_ms = 0.0f32;
        let mut prev_f = seq.sample_at(0.0);
        while t_ms <= seq.duration_ms as f32 {
            if let Some(cur_f) = seq.sample_at(t_ms) {
                let spd = prev_f
                    .as_ref()
                    .map(|pf| angular_speed_deg_s(pf, &cur_f))
                    .unwrap_or(0.0);
                let (uid_s, ur_s, vr_s, rn_s, on_s) =
                    if let Some((uid, tpos, _)) = seq.resolve_guide_target(&cur_f) {
                        if let Some(meta) = seq.target_meta(uid) {
                            let (r_cm, h_cm) = collider_half_extent_cm(meta);
                            if let Some(off) = project_ray_to_target_plane(
                                cur_f.cam_pos,
                                tpos,
                                cur_f.pitch_deg,
                                cur_f.yaw_deg,
                            ) {
                                let (ur, vr, rn) = compute_replay_shape_r_norm(
                                    off.x,
                                    off.y,
                                    r_cm,
                                    h_cm,
                                    meta.collider_kind,
                                );
                                (
                                    uid.to_string(),
                                    format!("{:+.2}", ur),
                                    format!("{:+.2}", vr),
                                    format!("{:.2}", rn),
                                    if rn <= 1.0 { "1" } else { "0" },
                                )
                            } else {
                                (uid.to_string(), "NA".into(), "NA".into(), "NA".into(), "0")
                            }
                        } else {
                            (uid.to_string(), "NA".into(), "NA".into(), "NA".into(), "0")
                        }
                    } else {
                        ("0".into(), "NA".into(), "NA".into(), "NA".into(), "0")
                    };
                let _ = writeln!(
                    out,
                    "{:.1},{:+.2},{:+.2},{:.1},{},{},{},{},{},{}",
                    t_ms * 1e-3,
                    cur_f.pitch_deg,
                    cur_f.yaw_deg,
                    spd,
                    uid_s,
                    ur_s,
                    vr_s,
                    rn_s,
                    on_s,
                    cur_f.targets.len()
                );
                prev_f = Some(cur_f);
            }
            t_ms += 100.0;
        }
        out.push_str("```
");
    }

    out
}

fn format_web_ai_markdown_or_txt(
    rows: &[ObjectiveSessionRow],
    extra_sections: &[String],
    tier: AiReplayDetailTier,
    exported_at: &str,
    as_markdown: bool,
    lang: UiLang,
) -> String {
    let mut out = String::with_capacity(rows.len() * 1024 + 1024);
    let prompt = web_ai_coach_prompt_text(lang);

    if as_markdown {
        let _ = writeln!(
            out,
            "# KovaaK's Telemetry · {}\n",
            tr(
                lang,
                "网页端 AI 教练客观遥测复盘数据包",
                "Web AI Coach Objective Telemetry Package"
            )
        );
        let _ = writeln!(
            out,
            "- {}: `{}`  |  {}: **{}**  |  {}: **{}**\n",
            tr(lang, "导出时间 (UTC)", "Exported (UTC)"),
            exported_at,
            tr(lang, "包含对局数", "Sessions"),
            rows.len(),
            tr(lang, "回放信息档位", "Replay Detail Tier"),
            tier.label_i18n(lang)
        );
        let _ = writeln!(
            out,
            "## {}\n\n{}\n",
            tr(lang, "给 AI 教练的分析指令（可直接整份发给 AI）", "Prompt for AI Coach"),
            prompt
        );
        let _ = writeln!(
            out,
            "## {}\n",
            tr(lang, "一、多局客观指标总览表", "1. Cross-Run Objective Summary Table")
        );
        let _ = writeln!(
            out,
            "| # | {} | {} | {} | Score | Acc% | Kills | TTK(ms) | LDLJ | {} |",
            tr(lang, "场景", "Scenario"),
            tr(lang, "时间", "Date"),
            tr(lang, "类型/模式", "Type"),
            tr(lang, "关键力学", "Key Mechanics")
        );
        let _ = writeln!(out, "|---|---|---|---|---:|---:|---:|---:|---:|---|");
        for r in rows {
            let mech = match r.mode {
                KpiMetricMode::BeamTracking => format!(
                    "OnTarget {:.1}%, Gain {}, Reversal {}, RMSE {:.2}°",
                    r.on_target_pct,
                    r.velocity_gain_mean.map_or_else(|| "—".into(), |g| format!("{g:.2}x")),
                    r.reversal_latency_ms.map_or_else(|| "—".into(), |ms| format!("{ms:.0}ms")),
                    r.steady_rmse_deg
                ),
                KpiMetricMode::BeamSwitching => format!("Stop Delay {:.1}ms", r.overkill_stop_delay_ms),
                KpiMetricMode::Click => format!(
                    "OnTarget1st {:.1}%, Overshoot {:.1}%, TTFS {:.0}ms, Drift {:.3}R",
                    r.on_target_initial_pct, r.overshoot_pct, r.total_ttfs_ms, r.pre_click_drift_norm
                ),
            };
            let ttk_s = if r.kills_total > 0 && r.avg_ttk_ms > 0.0 {
                format!("{:.1}", r.avg_ttk_ms)
            } else {
                "—".to_string()
            };
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} ({}) | {:.1} | {:.1}% | {} | {} | {:.2} | {} |",
                r.entry_index,
                r.scenario_name.replace('|', "/"),
                r.timestamp,
                r.category_label,
                r.mode_tag,
                r.official_score,
                r.accuracy_pct,
                r.kills_total,
                ttk_s,
                r.ldlj,
                mech
            );
        }
        let _ = writeln!(
            out,
            "\n## {}\n",
            tr(lang, "二、各局详细 3D 靶面与生物力学指标", "2. Per-Run 3D & Biomechanics Details")
        );
    } else {
        let _ = writeln!(
            out,
            "=== KovaaK's Telemetry · {} ===",
            tr(
                lang,
                "网页端 AI 教练客观遥测报告 (纯文本)",
                "Web AI Coach Objective Report (TXT)"
            )
        );
        let _ = writeln!(out, "Exported UTC: {} | Sessions: {}\n", exported_at, rows.len());
        let _ = writeln!(out, "[AI Coach Prompt]\n{}\n", prompt);
        let _ = writeln!(out, "================================================================");
    }

    for r in rows {
        let sens_str = match (r.dpi, r.horizontal_sens, r.cm_per_360) {
            (Some(dpi), Some(hs), Some(cm)) => {
                format!("DPI {} · {} {:.3} · {:.2} cm/360°", dpi, r.sens_scale, hs, cm)
            }
            (_, _, Some(cm)) => format!("{:.2} cm/360°", cm),
            _ => tr(lang, "未记录灵敏度", "Sensitivity not recorded").to_string(),
        };
        if as_markdown {
            let _ = writeln!(out, "### #{}: {} ({})", r.entry_index, r.scenario_name, r.timestamp);
        } else {
            let _ = writeln!(out, "\n--- #{}: {} ({}) ---", r.entry_index, r.scenario_name, r.timestamp);
        }
        let _ = writeln!(
            out,
            "- Meta: {} | {} | {:.1}s | FOV {:.1}° | {} | coord=`{}` | file=`{}`",
            r.category_label,
            r.mode_tag,
            r.duration_sec,
            r.fov_horizontal,
            sens_str,
            r.coordinate_system,
            r.source_file
        );
        let _ = writeln!(
            out,
            "- Official: Score {:.1} | Acc {:.2}% ({}/{}) | Kills {} | Avg TTK {:.1}ms (P90 {:.1}ms)",
            r.official_score,
            r.accuracy_pct,
            r.shots_hit,
            r.shots_fired,
            r.kills_total,
            r.avg_ttk_ms,
            r.p90_ttk_ms
        );
        if r.tracking_applicable {
            let iq = match r.velocity_gain_p25_p75 {
                Some([p25, p75]) => format!("[{:.2}, {:.2}]", p25, p75),
                None => "—".to_string(),
            };
            let _ = writeln!(
                out,
                "- Tracking: On-Target {:.1}% | Velocity Gain {} (IQR {}) | Reversal Latency {} | Steady RMSE {:.2}°",
                r.on_target_pct,
                r.velocity_gain_mean.map_or_else(|| "—".into(), |g| format!("{g:.3}")),
                iq,
                r.reversal_latency_ms.map_or_else(|| "—".into(), |ms| format!("{ms:.1}ms")),
                r.steady_rmse_deg
            );
            if !r.weakest_8way_summary.is_empty() {
                let _ = writeln!(out, "- Weakest 8-Way Sector: {}", r.weakest_8way_summary);
            }
        }
        if r.mode == KpiMetricMode::BeamSwitching {
            let _ = writeln!(out, "- Switching: Overkill Stop Delay {:.1}ms", r.overkill_stop_delay_ms);
        } else if r.mode == KpiMetricMode::Click {
            let _ = writeln!(
                out,
                "- Flick & Reaction: Initial On-Target {:.1}% / Overshoot {:.1}% (avg {:.2}°) / Undershoot {:.1}% | Micro-Corr {:.1}ms | TTFM {:.1}ms | Total TTFS {:.1}ms",
                r.on_target_initial_pct,
                r.overshoot_pct,
                r.avg_overshoot_deg,
                r.undershoot_pct,
                r.avg_micro_corr_ms,
                r.ttfm_ms,
                r.total_ttfs_ms
            );
            let _ = writeln!(
                out,
                "- Switching & Click Pull: Path Efficiency {:.3} | Overkill Stop Delay {:.1}ms | Pre-Click 12ms Drift {:.3}R ({})",
                r.path_eff_ratio,
                r.overkill_stop_delay_ms,
                r.pre_click_drift_norm,
                if r.pre_click_dir.is_empty() { "—" } else { &r.pre_click_dir }
            );
        }
        let _ = writeln!(
            out,
            "- Smoothness: LDLJ {:.2} | Velocity CV {:.3} | 8-25Hz Tremor Ratio {:.4}",
            r.ldlj, r.velocity_cv, r.tremor_8_25hz
        );
        if !r.is_backfill {
            let _ = writeln!(
                out,
                "- 3D Spatial: Hit Centroid ({:+.3}, {:+.3}) | Miss Centroid ({:+.3}, {:+.3}) | Bullseye {:.1}% | Far Miss >1.5R {:.1}% | Quadrants TL {:.1}% / TR {:.1}% / BL {:.1}% / BR {:.1}%",
                r.hit_centroid_u,
                r.hit_centroid_v,
                r.miss_centroid_u,
                r.miss_centroid_v,
                r.bullseye_pct,
                r.far_miss_pct,
                r.quad_tl,
                r.quad_tr,
                r.quad_bl,
                r.quad_br
            );
        } else {
            let _ = writeln!(
                out,
                "- 3D Spatial: Backfilled RawInput session (no 3D target coords; skip spatial/ring/quadrant conclusions)"
            );
        }
        if !r.fatigue_summary.is_empty() {
            let _ = writeln!(out, "- Intra-Run Fatigue: {}", r.fatigue_summary);
        }
        if let Some(extra) = extra_sections.get(r.entry_index.saturating_sub(1)) {
            if !extra.is_empty() {
                out.push_str(extra);
            }
        }
        out.push('\n');
    }
    out
}

fn csv_escape(field: &str) -> String {
    if field.contains(',') || field.contains('"') || field.contains('\n') || field.contains('\r') {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

fn format_web_ai_csv(rows: &[ObjectiveSessionRow]) -> String {
    // 附带 UTF-8 BOM，确保 Windows Excel 与网页端表格工具打开中文列名不乱码
    let mut out = String::from("\u{FEFF}");
    out.push_str(
        "index,scenario_name,timestamp,category,mode,coordinate_system,duration_sec,fov_deg,dpi,cm_per_360,official_score,accuracy_pct,shots_hit,shots_fired,kills_total,avg_ttk_ms,p90_ttk_ms,on_target_pct,velocity_gain_mean,reversal_latency_ms,steady_rmse_deg,weakest_8way,on_target_initial_pct,overshoot_pct,undershoot_pct,avg_micro_corr_ms,ttfm_ms,total_ttfs_ms,path_efficiency_ratio,overkill_stop_delay_ms,ldlj,velocity_cv,tremor_8_25hz_ratio,pre_click_12ms_drift_norm,pre_click_dir,hit_centroid_u,hit_centroid_v,miss_centroid_u,miss_centroid_v,bullseye_pct,far_miss_gt_1_5_pct,source_file\n",
    );
    for r in rows {
        let click = r.mode == KpiMetricMode::Click;
        let cell = |valid: bool, value: f32, decimals: usize| {
            if valid {
                format!("{value:.decimals$}")
            } else {
                String::new()
            }
        };
        let fields = [
            r.entry_index.to_string(),
            csv_escape(&r.scenario_name),
            csv_escape(&r.timestamp),
            csv_escape(&r.category_label),
            csv_escape(&r.mode_tag),
            csv_escape(&r.coordinate_system),
            format!("{:.1}", r.duration_sec),
            format!("{:.1}", r.fov_horizontal),
            r.dpi.map(|d| d.to_string()).unwrap_or_default(),
            r.cm_per_360
                .map(|c| format!("{:.2}", c))
                .unwrap_or_default(),
            format!("{:.2}", r.official_score),
            format!("{:.2}", r.accuracy_pct),
            r.shots_hit.to_string(),
            r.shots_fired.to_string(),
            r.kills_total.to_string(),
            format!("{:.2}", r.avg_ttk_ms),
            format!("{:.2}", r.p90_ttk_ms),
            cell(r.tracking_applicable, r.on_target_pct, 2),
            r.velocity_gain_mean
                .map(|g| format!("{g:.3}"))
                .unwrap_or_default(),
            r.reversal_latency_ms
                .map(|ms| format!("{ms:.2}"))
                .unwrap_or_default(),
            cell(r.tracking_applicable, r.steady_rmse_deg, 3),
            csv_escape(&r.weakest_8way_summary),
            cell(click, r.on_target_initial_pct, 2),
            cell(click, r.overshoot_pct, 2),
            cell(click, r.undershoot_pct, 2),
            cell(click, r.avg_micro_corr_ms, 2),
            cell(click, r.ttfm_ms, 2),
            cell(click, r.total_ttfs_ms, 2),
            cell(click, r.path_eff_ratio, 3),
            cell(
                r.mode != KpiMetricMode::BeamTracking,
                r.overkill_stop_delay_ms,
                2,
            ),
            format!("{:.3}", r.ldlj),
            format!("{:.3}", r.velocity_cv),
            format!("{:.4}", r.tremor_8_25hz),
            cell(click, r.pre_click_drift_norm, 4),
            if click {
                csv_escape(&r.pre_click_dir)
            } else {
                String::new()
            },
            format!("{:.4}", r.hit_centroid_u),
            format!("{:.4}", r.hit_centroid_v),
            format!("{:.4}", r.miss_centroid_u),
            format!("{:.4}", r.miss_centroid_v),
            format!("{:.2}", r.bullseye_pct),
            format!("{:.2}", r.far_miss_pct),
            csv_escape(&r.source_file),
        ];
        out.push_str(&fields.join(","));
        out.push('\n');
    }
    out
}

/// 将所选对局按自选格式导出至 `<save_dir>/AI Coach/web_exports/`，供用户直接上传给网页端 AI 对话。
///
/// 严格保证仅导出客观遥测数据与系统提示词，绝不包含应用内主观评分、等级或手部紧张度评分，
/// 且不修改本地 Agent 使用的 `state/coach_state.json`。
///
/// 说明：这是「默认二档（关键回放）」的便捷入口；当前 GUI 统一走
/// [`export_sessions_for_web_ai_with_tier`] 传入用户选择的档位，本函数保留给测试与后续调用方复用。
#[allow(dead_code)]
pub fn export_sessions_for_web_ai(
    save_dir: &Path,
    entries: &[&SessionSummaryEntry],
    format: WebAiExportFormat,
    lang: UiLang,
) -> Result<WebAiExportResult, String> {
    export_sessions_for_web_ai_with_tier(
        save_dir,
        entries,
        format,
        AiReplayDetailTier::Tier2KeyReplay,
        lang,
    )
}

/// 按选定回放档位生成严格客观的单局 JSON `Value`（本地 Agent 瘦身导出与网页端 `CombinedJson` 共享同一口径）
fn build_tiered_objective_json_value(
    entry: &SessionSummaryEntry,
    raw_str: &str,
    parsed_report: Option<&AiCoachSessionReport>,
    replay_loaded: Option<&(SessionReplayData, ReplaySequence)>,
    tier: AiReplayDetailTier,
    lang: UiLang,
) -> Value {
    let mut val = serde_json::from_str::<Value>(raw_str).unwrap_or_else(|_| {
        serde_json::json!({
            "session_meta": {
                "scenario_name": entry.scenario_name,
                "timestamp_utc": entry.timestamp_utc,
                "duration_sec": entry.duration_sec,
            },
            "accuracy_pct": entry.accuracy_pct,
            "official_score": entry.official_score,
            "kills_total": entry.kills_total,
            "source_file": entry.file_name,
        })
    });
    strip_subjective_fields_from_json_value(&mut val);

    if let Value::Object(ref mut map) = val {
        map.insert(
            "export_replay_tier".to_string(),
            Value::String(tier.short_tag().to_string()),
        );
        // 旧报告需要在删去逐发证据前完成判型，保证三档本地简报口径相同。
        let is_beam = parsed_report.is_some_and(|r| kpi_metric_mode(r) != KpiMetricMode::Click);
        if parsed_report.is_some() {
            map.insert("is_beam_tracking_session".to_string(), Value::Bool(is_beam));
        }
        if is_beam {
            // 历史版本的逐 tick 事件不是点击，不能再包装成逐发样本。
            map.insert("shot_events".to_string(), Value::Array(Vec::new()));
            map.remove("shot_events_compact_csv");
        }
        match tier {
            AiReplayDetailTier::Tier1Summary => {
                // 一档省流模式：剥离占 93% 体积的 shot_events 与 576 格密度网格，同时移除未随包交付的悬空侧车引用
                map.remove("shot_events");
                map.remove("replay_file");
                map.insert(
                    "replay_digest_status".to_string(),
                    Value::String("omitted_tier1".to_string()),
                );
                if let Some(Value::Object(ref mut hm)) = map.get_mut("accuracy_heatmap") {
                    hm.remove("tracking_density_grid");
                }
            }
            AiReplayDetailTier::Tier2KeyReplay | AiReplayDetailTier::Tier3FullTrajectory => {
                // 二档/三档：将冗长重复键名的 shot_events JSON 对象数组替换为紧凑 CSV 表 + 预投影回放摘要
                if let Some(rep) = parsed_report {
                    if !is_beam && !rep.shot_events.is_empty() {
                        map.remove("shot_events");
                        map.insert(
                            "shot_events_compact_csv".to_string(),
                            Value::String(format_compact_shot_events_block(rep, lang)),
                        );
                    }
                }
                if let Some((_, seq)) = replay_loaded {
                    map.insert(
                        "replay_ai_digest".to_string(),
                        Value::String(format_replay_digest_for_ai(
                            seq,
                            parsed_report,
                            tier,
                            lang,
                        )),
                    );
                    if tier == AiReplayDetailTier::Tier2KeyReplay {
                        // 二档不交付独立 .replay.json 侧车，移除悬空文件名引用
                        map.remove("replay_file");
                        map.insert(
                            "replay_digest_status".to_string(),
                            Value::String("embedded".to_string()),
                        );
                    } else {
                        map.insert(
                            "replay_digest_status".to_string(),
                            Value::String("embedded_with_sidecar".to_string()),
                        );
                    }
                } else {
                    map.remove("replay_file");
                    map.insert(
                        "replay_digest_status".to_string(),
                        Value::String("unavailable_sidecar_missing_or_corrupt".to_string()),
                    );
                }
            }
        }
    }
    val
}

/// 按指定的回放信息档位（`AiReplayDetailTier`）与文件格式导出对局至 `<save_dir>/AI Coach/web_exports/`
pub fn export_sessions_for_web_ai_with_tier(
    save_dir: &Path,
    entries: &[&SessionSummaryEntry],
    format: WebAiExportFormat,
    tier: AiReplayDetailTier,
    lang: UiLang,
) -> Result<WebAiExportResult, String> {
    if entries.is_empty() {
        return Err(tr(
            lang,
            "请先勾选至少 1 局对局，或确保存在可打包的未导出对局。",
            "Select at least 1 session before exporting for Web AI.",
        )
        .to_string());
    }

    let output_dir = web_ai_exports_dir_for_save_dir(save_dir);
    fs::create_dir_all(&output_dir)
        .map_err(|e| format!("创建网页端 AI 导出目录失败 ({}): {}", output_dir.display(), e))?;

    let now_iso = now_iso8601_utc();
    let stamp: String = now_iso
        .chars()
        .filter(|c| c.is_ascii_digit())
        .take(14)
        .collect();
    let stamp_tag = if stamp.len() >= 14 {
        format!("{}_{}", &stamp[0..8], &stamp[8..14])
    } else {
        "session".to_string()
    };

    let mut rows = Vec::with_capacity(entries.len());
    let mut extra_sections = Vec::with_capacity(entries.len());
    let mut json_bundles: Vec<Value> = Vec::with_capacity(entries.len());
    let mut skipped_count = 0usize;
    let mut incomplete_or_corrupt_skipped = 0usize;

    for entry in entries {
        if !entry.path.is_file() {
            skipped_count += 1;
            continue;
        }
        let raw_str = match fs::read_to_string(&entry.path) {
            Ok(s) => s,
            Err(_) => {
                skipped_count += 1;
                continue;
            }
        };
        let Some(parsed_report) = serde_json::from_str::<AiCoachSessionReport>(&raw_str).ok() else {
            skipped_count += 1;
            incomplete_or_corrupt_skipped += 1;
            continue;
        };
        if parsed_report.session_meta.integrity_check.incomplete_frames()
            && !is_backfill_coordinate_system(&parsed_report.accuracy_heatmap.coordinate_system)
        {
            skipped_count += 1;
            incomplete_or_corrupt_skipped += 1;
            continue;
        }
        let row = build_objective_row(rows.len(), entry, Some(&parsed_report), lang);
        let mode = row.mode;
        rows.push(row);

        let replay_loaded = if tier != AiReplayDetailTier::Tier1Summary {
            load_replay_sequence_for_session(&entry.path, &parsed_report)
        } else {
            None
        };

        // 构建二档/三档的高信息密度紧凑逐发表 + 预投影回放切片
        let mut extra_text = String::new();
        if tier != AiReplayDetailTier::Tier1Summary {
            if mode == KpiMetricMode::Click {
                extra_text.push_str(&format_compact_shot_events_block(&parsed_report, lang));
            }
            if let Some((_, ref seq)) = replay_loaded {
                extra_text.push_str(&format_replay_digest_for_ai(
                    seq,
                    Some(&parsed_report),
                    tier,
                    lang,
                ));
            }
        }
        extra_sections.push(extra_text);

        if format == WebAiExportFormat::CombinedJson {
            let val = build_tiered_objective_json_value(
                entry,
                &raw_str,
                Some(&parsed_report),
                replay_loaded.as_ref(),
                tier,
                lang,
            );
            json_bundles.push(val);
        }
    }

    if rows.is_empty() {
        return Err(if incomplete_or_corrupt_skipped > 0 {
            tr(
                lang,
                "所选对局均存在逐帧数据不完整或文件损坏，已自动拦截以避免 AI 误判。请勾选完整的 3D 对局再导出。",
                "All selected sessions have incomplete frame data or corrupted JSON and were skipped to prevent AI misdiagnosis.",
            )
            .to_string()
        } else {
            tr(
                lang,
                "未能读取到有效的对局 JSON 文件（文件可能已被移动或删除）。",
                "No valid session JSON files could be read from disk.",
            )
            .to_string()
        });
    }

    let exported_count = rows.len();
    let ext = format.extension();
    let tier_tag = tier.short_tag();
    let mut output_file = output_dir.join(format!(
        "kovaaks_web_ai_{}_{}_{}runs.{}",
        tier_tag, stamp_tag, exported_count, ext
    ));
    let mut suffix = 1u32;
    while output_file.exists() && suffix <= 99 {
        output_file = output_dir.join(format!(
            "kovaaks_web_ai_{}_{}_{}runs_{}.{}",
            tier_tag, stamp_tag, exported_count, suffix, ext
        ));
        suffix += 1;
    }

    let payload = match format {
        WebAiExportFormat::MarkdownPrompt => {
            format_web_ai_markdown_or_txt(&rows, &extra_sections, tier, &now_iso, true, lang)
        }
        WebAiExportFormat::TxtSummary => {
            format_web_ai_markdown_or_txt(&rows, &extra_sections, tier, &now_iso, false, lang)
        }
        WebAiExportFormat::CombinedJson => {
            let bundle = serde_json::json!({
                "schema": "kovaaks_web_ai_bundle_v2",
                "objective_only": true,
                "replay_detail_tier": tier_tag,
                "exported_at_utc": now_iso,
                "coach_prompt": web_ai_coach_prompt_text(lang),
                "session_count": exported_count,
                "sessions": json_bundles,
            });
            serde_json::to_string_pretty(&bundle)
                .map_err(|e| format!("序列化网页端 AI JSON 包失败: {}", e))?
        }
        WebAiExportFormat::CsvSummary => format_web_ai_csv(&rows),
    };

    crate::temp_util::write_bytes_atomic(&output_file, payload.as_bytes())
        .map_err(|e| format!("写入网页端 AI 导出文件失败 ({}): {}", output_file.display(), e))?;

    Ok(WebAiExportResult {
        exported_count,
        skipped_count,
        output_file,
        output_dir,
    })
}

/// 分区弹出的「使用说明」主题
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoachHelpTopic {
    LocalAgent,
    WebAi,
}

/// 单局「导出完整回放」二次确认弹窗的导出目标
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tier3ExportTarget {
    /// 本地 Agent 主力（写入 `AI Coach/exported_sessions/` 并同步 125Hz 侧车与 `coach_state.json`）
    LocalAgent,
    /// 网页端 AI 对话（生成单文件至 `AI Coach/web_exports/`）
    WebAi,
}

/// 删除对局二次确认弹窗的单条目摘要
#[derive(Debug, Clone)]
struct DeleteConfirmItem {
    key: String,
    path: PathBuf,
    scenario_name: String,
    date_label: String,
    is_incomplete: bool,
}

/// 删除对局二次确认弹窗状态
#[derive(Debug, Clone)]
struct DeleteConfirmState {
    items: Vec<DeleteConfirmItem>,
}

/// AI 教练导出与分析状态双栏页面控制器
pub(crate) struct CoachExportPage {
    coach_state: CoachStateFile,
    loaded_for_dir: Option<PathBuf>,
    selected_keys: BTreeSet<String>,
    search_query: String,
    status_filter: Option<CoachSessionStatus>,
    category_filter: Option<ScenarioCategory>,
    date_filter: Option<String>,
    exclude_synthetic_empty: bool,
    web_export_format: WebAiExportFormat,
    /// 右侧工作台全局共享的一档/二档回放细节档位（本地 Agent 主力与网页端共用，默认二档 `Tier2KeyReplay`）
    batch_replay_tier: AiReplayDetailTier,
    /// 单局列表行点击「导出完整回放」后弹出的 Token 预估与适用范围二次确认状态
    pending_tier3_confirm: Option<Tier3ConfirmState>,
    /// 单局或批量删除对局前的二次确认弹窗状态
    pending_delete_confirm: Option<DeleteConfirmState>,
    /// 单局三档确认弹窗的导出目标（默认本地 Agent 主力）
    tier3_export_target: Tier3ExportTarget,
    last_web_export_file: Option<PathBuf>,
    active_help_topic: Option<CoachHelpTopic>,
    feedback: Option<(bool, String)>,
    #[cfg(test)]
    last_full_replay_btn_rect: Option<egui::Rect>,
    #[cfg(test)]
    last_row_body_rect: Option<egui::Rect>,
}

impl Default for CoachExportPage {
    fn default() -> Self {
        Self {
            coach_state: CoachStateFile::default(),
            loaded_for_dir: None,
            selected_keys: BTreeSet::new(),
            search_query: String::new(),
            status_filter: None,
            category_filter: None,
            date_filter: None,
            exclude_synthetic_empty: true,
            web_export_format: WebAiExportFormat::MarkdownPrompt,
            batch_replay_tier: AiReplayDetailTier::Tier2KeyReplay,
            pending_tier3_confirm: None,
            pending_delete_confirm: None,
            tier3_export_target: Tier3ExportTarget::LocalAgent,
            last_web_export_file: None,
            active_help_topic: None,
            feedback: None,
            #[cfg(test)]
            last_full_replay_btn_rect: None,
            #[cfg(test)]
            last_row_body_rect: None,
        }
    }
}

impl CoachExportPage {
    /// 重新从磁盘 `<save_dir>/ai coach/state/coach_state.json` 加载状态（进入页面或导出后调用）
    pub(crate) fn reload_state(&mut self, save_dir: &Path) {
        let coach_dir = ai_coach_dir_for_save_dir(save_dir);
        self.coach_state = load_coach_state(&coach_dir);
        self.loaded_for_dir = Some(save_dir.to_path_buf());
    }

    /// 获取当前所有有效对局中「未被导出且未被分析」的数量（用于侧边栏徽章显示）
    pub(crate) fn count_pending_unexported(&self, sessions: &[SessionSummaryEntry]) -> usize {
        collect_unexported_and_unanalyzed(sessions, &self.coach_state, true).len()
    }

    /// 若此前尚未为当前 `save_dir` 加载过状态，则懒加载一次
    pub(crate) fn ensure_loaded(&mut self, save_dir: &Path) {
        if self.loaded_for_dir.as_deref() != Some(save_dir) {
            self.reload_state(save_dir);
        }
    }

    /// 获取当前已加载的 AI 今日处方歌单（若有且非空）
    pub(crate) fn active_prescription(&self) -> Option<&AiTrainingPrescription> {
        self.coach_state
            .active_prescription
            .as_ref()
            .filter(|rx| !rx.items.is_empty())
    }

    /// 清理页面内部的二级说明弹窗与三档确认弹窗等瞬态 UI 状态（切页或进入对局休眠时调用）
    pub(crate) fn reset_transient_ui(&mut self) {
        self.active_help_topic = None;
        self.pending_tier3_confirm = None;
        self.pending_delete_confirm = None;
    }

    /// 渲染类「历史记录」双栏布局的 AI 教练主页面（左侧对局勾选边栏 + 右侧工作台）
    pub(crate) fn render_page(
        &mut self,
        ctx: &egui::Context,
        lang: UiLang,
        save_dir: &Path,
        sessions: &[SessionSummaryEntry],
    ) -> CoachPageAction {
        self.ensure_loaded(save_dir);
        #[cfg(test)]
        {
            self.last_full_replay_btn_rect = None;
            self.last_row_body_rect = None;
        }

        let mut action = CoachPageAction::None;
        // Escape 仅关闭页面内的二级说明或三档确认子弹窗，不退出主页面
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.pending_delete_confirm.is_some() {
                self.pending_delete_confirm = None;
            } else if self.pending_tier3_confirm.is_some() {
                self.pending_tier3_confirm = None;
            } else if self.active_help_topic.is_some() {
                self.active_help_topic = None;
            }
        }

        // ---- 预先统计三态数量、未导出列表、已选集合与过滤后列表 ----
        let mut count_unexported = 0usize;
        let mut count_exported = 0usize;
        let mut count_analyzed = 0usize;
        let mut total_pool = 0usize;
        for entry in sessions {
            if self.exclude_synthetic_empty && (entry.is_synthetic || entry.is_empty_run) {
                continue;
            }
            total_pool += 1;
            match resolve_session_status(&self.coach_state, entry) {
                CoachSessionStatus::NotExported => count_unexported += 1,
                CoachSessionStatus::Exported => count_exported += 1,
                CoachSessionStatus::Analyzed => count_analyzed += 1,
            }
        }

        let unexported_targets = collect_unexported_and_unanalyzed(
            sessions,
            &self.coach_state,
            self.exclude_synthetic_empty,
        );
        let selected_entries: Vec<&SessionSummaryEntry> = sessions
            .iter()
            .filter(|e| self.selected_keys.contains(&canonical_session_key(e)))
            .collect();
        let selected_len = selected_entries.len();

        let available_dates = collect_available_dates(sessions);
        let query_lower = self.search_query.trim().to_lowercase();
        let filtered_entries: Vec<&SessionSummaryEntry> = sessions
            .iter()
            .filter(|e| {
                if self.exclude_synthetic_empty && (e.is_synthetic || e.is_empty_run) {
                    return false;
                }
                if !matches_session_filters(
                    e,
                    &query_lower,
                    self.date_filter.as_deref(),
                    self.category_filter,
                ) {
                    return false;
                }
                if let Some(target_st) = self.status_filter {
                    if resolve_session_status(&self.coach_state, e) != target_st {
                        return false;
                    }
                }
                true
            })
            .collect();

        let has_active_filter = !query_lower.is_empty()
            || self.status_filter.is_some()
            || self.date_filter.is_some()
            || self.category_filter.is_some();

        // ====================================================================
        // 1. 左侧二级边栏：对局筛选、批量勾选与状态清单（与 History 侧栏同源风格）
        // ====================================================================
        egui::SidePanel::left("ai_coach_sessions_sidebar")
            .resizable(true)
            .default_width(304.0)
            .min_width(276.0)
            .max_width(480.0)
            .frame(
                egui::Frame::none()
                    .fill(palette::BG_PANEL)
                    .stroke(Stroke::NONE)
                    .inner_margin(Margin::symmetric(12.0, 12.0)),
            )
            .show(ctx, |ui| {
                // 队列边栏右缘 1px 极细发丝分隔线
                crate::gui::widgets::paint_panel_edge_hairline(ui, false, Vec2::splat(12.0));
                // 标题与刷新状态按钮
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "对局导出列表", "Session Queue"))
                            .size(type_scale::PAGE_TITLE)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button(
                                RichText::new(tr(lang, "刷新", "Refresh"))
                                    .color(palette::TEXT_PRIMARY),
                            )
                            .clicked()
                        {
                            self.reload_state(save_dir);
                            self.feedback = Some((
                                false,
                                tr(
                                    lang,
                                    "已重新读取 state/coach_state.json 与已导出文件列表。",
                                    "Reloaded state/coach_state.json and exported files.",
                                )
                                .to_string(),
                            ));
                        }
                    });
                });

                ui.add_space(8.0);

                // 搜索框（非空时右侧附带快捷清空按钮）
                ui.horizontal(|ui| {
                    let clear_w = if self.search_query.is_empty() {
                        0.0
                    } else {
                        24.0
                    };
                    let edit_w = (ui.available_width() - clear_w).max(120.0);
                    ui.add_sized(
                        [edit_w, 26.0],
                        egui::TextEdit::singleline(&mut self.search_query).hint_text(tr(
                            lang,
                            "搜索场景名 / 日期 / 文件名...",
                            "Search scenario / date / file...",
                        )),
                    );
                    if !self.search_query.is_empty()
                        && ui
                            .small_button("×")
                            .on_hover_text(tr(lang, "清空搜索", "Clear search"))
                            .clicked()
                    {
                        self.search_query.clear();
                    }
                });

                ui.add_space(6.0);

                // 状态分段胶囊筛选栏
                let mut status_opt: usize = match self.status_filter {
                    None => 0,
                    Some(CoachSessionStatus::NotExported) => 1,
                    Some(CoachSessionStatus::Exported) => 2,
                    Some(CoachSessionStatus::Analyzed) => 3,
                };
                if render_segmented_pill_bar(
                    ui,
                    &mut status_opt,
                    &[
                        (0, tr(lang, "全部", "All")),
                        (1, tr(lang, "未导出", "Pending")),
                        (2, tr(lang, "已导出", "Exported")),
                        (3, tr(lang, "已分析", "Analyzed")),
                    ],
                ) {
                    self.status_filter = match status_opt {
                        1 => Some(CoachSessionStatus::NotExported),
                        2 => Some(CoachSessionStatus::Exported),
                        3 => Some(CoachSessionStatus::Analyzed),
                        _ => None,
                    };
                }

                ui.add_space(6.0);

                // 日期 + 项目类型双列下拉筛选
                ui.columns(2, |cols| {
                    let col_w0 = cols[0].available_width().max(90.0);
                    egui::ComboBox::from_id_source("coach_page_date_filter")
                        .selected_text(match self.date_filter.as_deref() {
                            Some(d) => d.to_string(),
                            None => tr(lang, "全部日期", "All Dates").to_string(),
                        })
                        .width(col_w0)
                        .show_ui(&mut cols[0], |ui| {
                            ui.selectable_value(
                                &mut self.date_filter,
                                None,
                                tr(lang, "全部日期", "All Dates"),
                            );
                            for (day, cnt) in &available_dates {
                                ui.selectable_value(
                                    &mut self.date_filter,
                                    Some(day.clone()),
                                    format!("{} ({})", day, cnt),
                                );
                            }
                        });

                    let col_w1 = cols[1].available_width().max(90.0);
                    egui::ComboBox::from_id_source("coach_page_cat_filter")
                        .selected_text(match self.category_filter {
                            Some(c) => c.label_i18n(lang),
                            None => tr(lang, "全部类型", "All Types"),
                        })
                        .width(col_w1)
                        .show_ui(&mut cols[1], |ui| {
                            ui.selectable_value(
                                &mut self.category_filter,
                                None,
                                tr(lang, "全部类型", "All Types"),
                            );
                            for c in ScenarioCategory::ALL {
                                ui.selectable_value(
                                    &mut self.category_filter,
                                    Some(c),
                                    c.label_i18n(lang),
                                );
                            }
                        });
                });

                ui.add_space(4.0);

                // 排除空局开关 + 一键重置筛选
                ui.horizontal(|ui| {
                    ui.checkbox(
                        &mut self.exclude_synthetic_empty,
                        tr(lang, "排除空局与合成数据", "Exclude empty & synthetic"),
                    );
                    if has_active_filter {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .small_button(
                                    RichText::new(tr(lang, "重置筛选", "Reset"))
                                        .size(type_scale::FOOTNOTE)
                                        .color(palette::AMBER),
                                )
                                .clicked()
                            {
                                self.search_query.clear();
                                self.status_filter = None;
                                self.date_filter = None;
                                self.category_filter = None;
                            }
                        });
                    }
                });

                ui.add_space(6.0);

                // 批量勾选控制条
                egui::Frame::none()
                    .fill(palette::BG_CARD_ALT)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(8.0))
                    .inner_margin(Margin::symmetric(8.0, 6.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(match lang {
                                    UiLang::Zh => format!("匹配 {} 局", filtered_entries.len()),
                                    UiLang::En => format!("{} shown", filtered_entries.len()),
                                })
                                .size(type_scale::CAPTION)
                                .color(palette::TEXT_SECONDARY),
                            );
                            ui.label(
                                RichText::new("•")
                                    .size(type_scale::CAPTION)
                                    .color(palette::TEXT_MUTED),
                            );
                            ui.label(
                                RichText::new(match lang {
                                    UiLang::Zh => format!("已选 {} 局", selected_len),
                                    UiLang::En => format!("{} selected", selected_len),
                                })
                                .size(type_scale::CAPTION)
                                .bold()
                                .color(if selected_len > 0 {
                                    palette::accent()
                                } else {
                                    palette::TEXT_SECONDARY
                                }),
                            );
                        });
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .small_button(tr(lang, "全选当前", "Select All"))
                                .clicked()
                            {
                                for e in &filtered_entries {
                                    if !e.is_incomplete {
                                        self.selected_keys.insert(canonical_session_key(e));
                                    }
                                }
                            }
                            if ui
                                .small_button(tr(lang, "选未导出", "Unexported"))
                                .clicked()
                            {
                                for e in &filtered_entries {
                                    if !e.is_incomplete
                                        && resolve_session_status(&self.coach_state, e)
                                            == CoachSessionStatus::NotExported
                                    {
                                        self.selected_keys.insert(canonical_session_key(e));
                                    }
                                }
                            }
                            if ui
                                .add_enabled(
                                    selected_len > 0,
                                    egui::Button::new(
                                        RichText::new(tr(lang, "清空", "Clear"))
                                            .size(type_scale::CAPTION),
                                    )
                                    .small(),
                                )
                                .clicked()
                            {
                                self.selected_keys.clear();
                            }
                            if ui
                                .add_enabled(
                                    selected_len > 0,
                                    egui::Button::new(
                                        RichText::new(tr(lang, "删除所选", "Delete Selected"))
                                            .size(type_scale::CAPTION)
                                            .color(if selected_len > 0 {
                                                palette::RED
                                            } else {
                                                palette::TEXT_MUTED
                                            }),
                                    )
                                    .small(),
                                )
                                .on_hover_text(tr(
                                    lang,
                                    "永久删除当前勾选的对局原始记录、回放侧车及已导出副本",
                                    "Permanently delete selected session JSONs, replay sidecars, and exported copies",
                                ))
                                .clicked()
                            {
                                let items: Vec<DeleteConfirmItem> = sessions
                                    .iter()
                                    .filter(|e| self.selected_keys.contains(&canonical_session_key(e)))
                                    .map(|e| DeleteConfirmItem {
                                        key: canonical_session_key(e),
                                        path: e.path.clone(),
                                        scenario_name: e.scenario_name.clone(),
                                        date_label: e.date_label.clone(),
                                        is_incomplete: e.is_incomplete,
                                    })
                                    .collect();
                                if !items.is_empty() {
                                    self.pending_delete_confirm = Some(DeleteConfirmState { items });
                                }
                            }
                        });
                    });

                ui.add_space(6.0);

                // 可滚动对局卡片列表（撑满左侧边栏剩余高度）
                egui::ScrollArea::vertical()
                    .id_source("coach_export_sessions_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if filtered_entries.is_empty() {
                            ui.add_space(28.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "当前筛选条件下没有对局数据。",
                                        "No sessions match the current filters.",
                                    ))
                                    .size(type_scale::BODY)
                                    .color(palette::TEXT_MUTED),
                                );
                            });
                            return;
                        }

                        for entry in &filtered_entries {
                            let key = canonical_session_key(entry);
                            let status = resolve_session_status(&self.coach_state, entry);
                            let analyzed_rec = lookup_analyzed_record(&self.coach_state, entry);
                            let mut checked = self.selected_keys.contains(&key);

                            let (bg, border, stripe_col, title_color) = match status {
                                CoachSessionStatus::Analyzed => (
                                    palette::tint(palette::GREEN, 14),
                                    if checked {
                                        palette::border_accent()
                                    } else {
                                        palette::BORDER
                                    },
                                    palette::GREEN,
                                    palette::TEXT_PRIMARY,
                                ),
                                CoachSessionStatus::Exported => (
                                    palette::tint(palette::chart_secondary(), 18),
                                    if checked {
                                        palette::border_accent()
                                    } else {
                                        palette::BORDER
                                    },
                                    palette::chart_secondary(),
                                    palette::TEXT_PRIMARY,
                                ),
                                CoachSessionStatus::NotExported => (
                                    if checked {
                                        palette::accent_soft(24)
                                    } else {
                                        palette::BG_CARD
                                    },
                                    if checked {
                                        palette::border_accent()
                                    } else {
                                        palette::BORDER
                                    },
                                    if checked {
                                        palette::accent()
                                    } else {
                                        palette::TEXT_MUTED
                                    },
                                    palette::TEXT_PRIMARY,
                                ),
                            };

                            // 注意：不要在整行 Frame 上后置 interact(Sense::click())，
                            // 否则 egui 0.28 会把整行点击层压在行内按钮之上，彻底吞掉「导出完整回放」点击。
                            let frame_out = egui::Frame::none()
                                .fill(bg)
                                .stroke(Stroke::new(if checked { 1.2 } else { 1.0 }, border))
                                .rounding(Rounding::same(9.0))
                                .inner_margin(Margin {
                                    left: 11.0,
                                    right: 9.0,
                                    top: 7.0,
                                    bottom: 7.0,
                                })
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());

                                    let mut row_body_clicked = false;
                                    // 第 1 行：复选框 + 场景名 + 右侧状态胶囊
                                    ui.horizontal(|ui| {
                                        if ui.checkbox(&mut checked, "").changed() {
                                            if checked {
                                                self.selected_keys.insert(key.clone());
                                            } else {
                                                self.selected_keys.remove(&key);
                                            }
                                        }
                                        let title_resp = ui.add(
                                            egui::Label::new(
                                                RichText::new(truncate_str(
                                                    &entry.scenario_name,
                                                    24,
                                                ))
                                                .size(12.5)
                                                .bold()
                                                .color(title_color),
                                            )
                                            .sense(Sense::click()),
                                        );
                                        if title_resp.clicked() {
                                            row_body_clicked = true;
                                        }
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            render_mini_pill(
                                                ui,
                                                status.label_i18n(lang),
                                                stripe_col,
                                            );
                                            if entry.is_incomplete {
                                                let inc_resp = ui.label(
                                                    RichText::new(tr(lang, "不完整", "Incomplete"))
                                                        .size(type_scale::FOOTNOTE)
                                                        .bold()
                                                        .color(palette::AMBER),
                                                );
                                                inc_resp.on_hover_text(tr(
                                                    lang,
                                                    "该局逐帧记录不完整，导出给 AI 时会自动跳过以避免被判为数据损坏。",
                                                    "Frame telemetry is incomplete; auto-skipped during AI export to avoid misdiagnosis.",
                                                ));
                                            }
                                        });
                                    });

                                    // 第 2 行：类别圆点 + 客观成绩摘要（可点击切换勾选）
                                    let metrics_label_resp = ui
                                        .horizontal(|ui| {
                                            let (dot_rect, _) = ui.allocate_exact_size(
                                                Vec2::new(7.0, 14.0),
                                                Sense::hover(),
                                            );
                                            ui.painter().circle_filled(
                                                dot_rect.center(),
                                                3.0,
                                                category_accent_color(entry.category),
                                            );
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(format!(
                                                        "Score {:.0}  ·  Acc {:.1}%  ·  Kills {}",
                                                        entry.official_score,
                                                        entry.accuracy_pct,
                                                        entry.kills_total
                                                    ))
                                                    .size(type_scale::CAPTION)
                                                    .color(palette::TEXT_SECONDARY),
                                                )
                                                .sense(Sense::click()),
                                            )
                                        })
                                        .inner;
                                    #[cfg(test)]
                                    if self.last_row_body_rect.is_none() {
                                        self.last_row_body_rect = Some(metrics_label_resp.rect);
                                    }
                                    if metrics_label_resp.clicked() {
                                        row_body_clicked = true;
                                    }

                                    // 第 3 行：左侧时间 + 右侧「导出完整回放」独立按钮
                                    ui.horizontal(|ui| {
                                        let date_resp = ui.add(
                                            egui::Label::new(
                                                RichText::new(&entry.date_label)
                                                    .size(type_scale::FOOTNOTE)
                                                    .color(palette::TEXT_MUTED),
                                            )
                                            .sense(Sense::click()),
                                        );
                                        if date_resp.clicked() {
                                            row_body_clicked = true;
                                        }
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            let del_btn = egui::Button::new(
                                                RichText::new(tr(lang, "删除", "Delete"))
                                                    .size(type_scale::FOOTNOTE)
                                                    .color(palette::RED),
                                            )
                                            .fill(palette::BG_CARD_ALT)
                                            .stroke(Stroke::new(
                                                1.0,
                                                palette::RED.linear_multiply(0.55),
                                            ))
                                            .rounding(Rounding::same(6.0));
                                            if ui
                                                .add(del_btn)
                                                .on_hover_text(tr(
                                                    lang,
                                                    "永久删除本局原始记录、回放侧车及已导出副本",
                                                    "Permanently delete this session JSON, replay sidecar, and exported copy",
                                                ))
                                                .clicked()
                                            {
                                                self.pending_delete_confirm =
                                                    Some(DeleteConfirmState {
                                                        items: vec![DeleteConfirmItem {
                                                            key: key.clone(),
                                                            path: entry.path.clone(),
                                                            scenario_name: entry
                                                                .scenario_name
                                                                .clone(),
                                                            date_label: entry.date_label.clone(),
                                                            is_incomplete: entry.is_incomplete,
                                                        }],
                                                    });
                                            }
                                            ui.add_space(4.0);
                                            let t3_btn = egui::Button::new(
                                                RichText::new(tr(
                                                    lang,
                                                    "导出完整回放",
                                                    "Full Replay",
                                                ))
                                                .size(type_scale::FOOTNOTE)
                                                .bold()
                                                .color(palette::VIOLET),
                                            )
                                            .fill(palette::BG_CARD_ALT)
                                            .stroke(Stroke::new(
                                                1.0,
                                                palette::VIOLET.linear_multiply(0.75),
                                            ))
                                            .rounding(Rounding::same(6.0));
                                            let t3_resp = ui.add(t3_btn).on_hover_text(tr(
                                                lang,
                                                "导出本局完整回放（三档：全程 10Hz 连续靶面轨迹 + 125Hz 侧车），点击查看预估 Token 与导出目标确认弹窗",
                                                "Export single-run full replay (Tier 3: 10Hz target-plane trajectory + 125Hz sidecar) with token & target confirmation",
                                            ));
                                            #[cfg(test)]
                                            if self.last_full_replay_btn_rect.is_none() {
                                                self.last_full_replay_btn_rect =
                                                    Some(t3_resp.rect);
                                            }
                                            if t3_resp.clicked() {
                                                self.pending_tier3_confirm = Some(
                                                    estimate_session_tier_tokens(entry),
                                                );
                                            }
                                        });
                                    });

                                    // 可选第 4 行：已分析摘要提示
                                    if let Some(rec) = analyzed_rec {
                                        let mut note_parts = Vec::new();
                                        if !rec.analyzed_at.is_empty() {
                                            note_parts.push(rec.analyzed_at.clone());
                                        }
                                        if !rec.summary.is_empty() {
                                            note_parts.push(rec.summary.clone());
                                        }
                                        if !note_parts.is_empty() {
                                            ui.label(
                                                RichText::new(truncate_str(
                                                    &note_parts.join(" · "),
                                                    42,
                                                ))
                                                .size(type_scale::FOOTNOTE)
                                                .color(palette::GREEN),
                                            );
                                        }
                                    }

                                    let _ = metrics_label_resp.on_hover_text({
                                        let base = format!(
                                            "{}\n{}  ·  {}",
                                            entry.scenario_name,
                                            entry.date_label,
                                            entry.file_name
                                        );
                                        if let Some(rec) = analyzed_rec {
                                            if !rec.summary.is_empty() {
                                                format!("{base}\n{}: {}", tr(lang, "教练摘要", "Summary"), rec.summary)
                                            } else {
                                                base
                                            }
                                        } else {
                                            base
                                        }
                                    });

                                    row_body_clicked
                                });

                            // 左侧 3px 状态色条
                            let row_rect = frame_out.response.rect;
                            let stripe = egui::Rect::from_min_max(
                                Pos2::new(row_rect.min.x + 1.0, row_rect.min.y + 5.0),
                                Pos2::new(row_rect.min.x + 4.0, row_rect.max.y - 5.0),
                            );
                            ui.painter()
                                .rect_filled(stripe, Rounding::same(1.5), stripe_col);

                            if frame_out.inner {
                                if self.selected_keys.contains(&key) {
                                    self.selected_keys.remove(&key);
                                } else {
                                    self.selected_keys.insert(key);
                                }
                            }
                            ui.add_space(5.0);
                        }
                    });
            });

        // ====================================================================
        // 2. 右侧主工作区：页头、状态 KPI、今日练习清单与双通道导出工作台
        // ====================================================================
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(palette::BG_ROOT)
                    .inner_margin(Margin::symmetric(18.0, 14.0)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_source("ai_coach_main_workspace_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let avail_w = ui.available_width();

                        // ---- 2.1 页头与快捷操作按钮 ----
                        ui.horizontal_wrapped(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(tr(lang, "AI 教练", "AI Coach"))
                                            .size(20.0)
                                            .bold()
                                            .color(palette::TEXT_PRIMARY),
                                    );
                                    render_mini_pill(
                                        ui,
                                        tr(lang, "导出与分析中心", "Export & Analysis Hub"),
                                        palette::accent(),
                                    );
                                });
                                let coach_dir = ai_coach_dir_for_save_dir(save_dir);
                                ui.label(
                                    RichText::new(format!(
                                        "{}: {}",
                                        tr(lang, "工作区", "Workspace"),
                                        truncate_str(&coach_dir.display().to_string(), 72)
                                    ))
                                    .size(type_scale::CAPTION)
                                    .color(palette::TEXT_MUTED),
                                )
                                .on_hover_text(coach_dir.display().to_string());
                            });

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .button(tr(lang, "设置路径", "Settings"))
                                    .clicked()
                                {
                                    action = CoachPageAction::OpenSettings;
                                }
                                if ui
                                    .button(tr(lang, "打开目录", "Open Folder"))
                                    .clicked()
                                {
                                    let coach_dir = ai_coach_dir_for_save_dir(save_dir);
                                    if let Err(e) = open_folder_in_explorer(&coach_dir) {
                                        self.feedback = Some((true, e));
                                    }
                                }
                                if ui
                                    .button(tr(lang, "刷新状态", "Refresh"))
                                    .clicked()
                                {
                                    self.reload_state(save_dir);
                                    self.feedback = Some((
                                        false,
                                        tr(
                                            lang,
                                            "已重新读取 state/coach_state.json 与已导出文件列表。",
                                            "Reloaded state/coach_state.json and exported files.",
                                        )
                                        .to_string(),
                                    ));
                                }
                            });
                        });

                        ui.add_space(10.0);

                        // ---- 2.2 四格状态 KPI 总览带 ----
                        let draw_kpi_tile = |ui: &mut egui::Ui,
                                             title: &str,
                                             value: usize,
                                             color: Color32,
                                             hint: &str| {
                            show_card_compact(ui, |ui| {
                                // 定高下限：四格 KPI 在窄窗 / 1.35x 字体缩放下保持等高，底边不参差
                                ui.set_min_height(58.0);
                                ui.label(
                                    RichText::new(title)
                                        .size(type_scale::CAPTION)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(value.to_string())
                                        .size(20.0)
                                        .bold()
                                        .color(color),
                                );
                                ui.label(
                                    RichText::new(hint)
                                        .size(type_scale::FOOTNOTE)
                                        .color(palette::TEXT_MUTED),
                                );
                            });
                        };

                        let pending_hint = match lang {
                            UiLang::Zh => format!("有效对局共 {total_pool} 局"),
                            UiLang::En => format!("of {total_pool} valid runs"),
                        };
                        let exported_hint =
                            tr(lang, "等待本地 Agent 复盘", "Awaiting local review");
                        let analyzed_hint =
                            tr(lang, "已写入教练分析账本", "Logged in coach state");
                        let selected_hint = if selected_len > 0 {
                            tr(lang, "可用于右侧批量导出", "Ready for batch export")
                        } else {
                            tr(lang, "在左侧勾选特定对局", "Check runs on the left")
                        };

                        if avail_w >= 640.0 {
                            ui.columns(4, |cols| {
                                draw_kpi_tile(
                                    &mut cols[0],
                                    tr(lang, "待导出", "Pending"),
                                    count_unexported,
                                    if count_unexported > 0 {
                                        palette::AMBER
                                    } else {
                                        palette::TEXT_SECONDARY
                                    },
                                    &pending_hint,
                                );
                                draw_kpi_tile(
                                    &mut cols[1],
                                    tr(lang, "已导出", "Exported"),
                                    count_exported,
                                    palette::chart_secondary(),
                                    exported_hint,
                                );
                                draw_kpi_tile(
                                    &mut cols[2],
                                    tr(lang, "已分析", "Analyzed"),
                                    count_analyzed,
                                    palette::GREEN,
                                    analyzed_hint,
                                );
                                draw_kpi_tile(
                                    &mut cols[3],
                                    tr(lang, "当前勾选", "Selected"),
                                    selected_len,
                                    if selected_len > 0 {
                                        palette::accent()
                                    } else {
                                        palette::TEXT_MUTED
                                    },
                                    selected_hint,
                                );
                            });
                        } else {
                            ui.columns(2, |cols| {
                                draw_kpi_tile(
                                    &mut cols[0],
                                    tr(lang, "待导出", "Pending"),
                                    count_unexported,
                                    if count_unexported > 0 {
                                        palette::AMBER
                                    } else {
                                        palette::TEXT_SECONDARY
                                    },
                                    &pending_hint,
                                );
                                draw_kpi_tile(
                                    &mut cols[1],
                                    tr(lang, "已导出", "Exported"),
                                    count_exported,
                                    palette::chart_secondary(),
                                    exported_hint,
                                );
                            });
                            ui.add_space(8.0);
                            ui.columns(2, |cols| {
                                draw_kpi_tile(
                                    &mut cols[0],
                                    tr(lang, "已分析", "Analyzed"),
                                    count_analyzed,
                                    palette::GREEN,
                                    analyzed_hint,
                                );
                                draw_kpi_tile(
                                    &mut cols[1],
                                    tr(lang, "当前勾选", "Selected"),
                                    selected_len,
                                    if selected_len > 0 {
                                        palette::accent()
                                    } else {
                                        palette::TEXT_MUTED
                                    },
                                    selected_hint,
                                );
                            });
                        }

                        ui.add_space(10.0);

                        // ---- 2.3 操作反馈横幅（可一键关闭） ----
                        let mut clear_feedback = false;
                        if let Some((is_err, ref msg)) = self.feedback {
                            let tint = if is_err { palette::RED } else { palette::GREEN };
                            show_tinted_notice(ui, tint, |ui| {
                                ui.horizontal(|ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(msg)
                                                .size(type_scale::BODY)
                                                .bold()
                                                .color(tint),
                                        )
                                        .wrap(),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.small_button("×").clicked() {
                                            clear_feedback = true;
                                        }
                                    });
                                });
                            });
                            ui.add_space(10.0);
                        }
                        if clear_feedback {
                            self.feedback = None;
                        }

                        // ---- 2.4 今日 AI 教练练习清单与自动打卡进度 ----
                        if let Some(rx) = self
                            .coach_state
                            .active_prescription
                            .as_ref()
                            .filter(|rx| !rx.items.is_empty())
                        {
                            if let Some(open_path) =
                                render_active_prescription_card(ui, rx, sessions, lang)
                            {
                                action = CoachPageAction::OpenSession(open_path);
                            }
                        } else {
                            show_card(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(tr(
                                            lang,
                                            "📋 AI 教练今日练习清单",
                                            "📋 AI Coach Daily Playlist",
                                        ))
                                        .size(type_scale::SECTION_TITLE)
                                        .bold()
                                        .color(palette::TEXT_PRIMARY),
                                    );
                                    render_mini_pill(
                                        ui,
                                        tr(lang, "尚未生成", "Not set"),
                                        palette::TEXT_MUTED,
                                    );
                                });
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(tr(
                                            lang,
                                            "让 AI 教练完成复盘并生成 KovaaK's 练习清单后，这里会自动同步练习项目与完成进度。",
                                            "Once your AI Coach generates a KovaaK's playlist after review, exercises and progress will sync here automatically.",
                                        ))
                                        .size(type_scale::CAPTION)
                                        .color(palette::TEXT_SECONDARY),
                                    )
                                    .wrap(),
                                );
                            });
                        }

                        ui.add_space(10.0);

                        // ---- 2.5 全局共享：回放与 Token 档位控制条 ----
                        self.render_shared_tier_bar(ui, lang);
                        ui.add_space(10.0);

                        // ---- 2.6 双通道导出工作台：「给本地 Agent」 vs 「使用网页端 AI」 ----
                        if avail_w >= 680.0 {
                            ui.columns(2, |cols| {
                                self.render_local_agent_zone(
                                    &mut cols[0],
                                    lang,
                                    save_dir,
                                    &unexported_targets,
                                    &selected_entries,
                                );
                                self.render_web_ai_zone(
                                    &mut cols[1],
                                    lang,
                                    save_dir,
                                    &unexported_targets,
                                    &selected_entries,
                                );
                            });
                        } else {
                            self.render_local_agent_zone(
                                ui,
                                lang,
                                save_dir,
                                &unexported_targets,
                                &selected_entries,
                            );
                            ui.add_space(10.0);
                            self.render_web_ai_zone(
                                ui,
                                lang,
                                save_dir,
                                &unexported_targets,
                                &selected_entries,
                            );
                        }

                        ui.add_space(10.0);

                        // ---- 2.7 底部语境卡片：已选预览队列 OR 工作流与状态图例 ----
                        if selected_len > 0 {
                            show_card(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(match lang {
                                            UiLang::Zh => {
                                                format!("已勾选待导出对局（{selected_len} 局）")
                                            }
                                            UiLang::En => {
                                                format!("Selected for Export ({selected_len})")
                                            }
                                        })
                                        .size(type_scale::SECTION_TITLE)
                                        .bold()
                                        .color(palette::TEXT_PRIMARY),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui
                                            .small_button(tr(lang, "清空勾选", "Clear Selection"))
                                            .clicked()
                                        {
                                            self.selected_keys.clear();
                                        }
                                    });
                                });
                                ui.add_space(4.0);
                                // 预览栏口径行：明确「本次导出用哪一档 + 原始数据不动」，避免勾选后对体量无预期
                                ui.label(
                                    RichText::new(match lang {
                                        UiLang::Zh => format!(
                                            "预览 · 将按 {} 导出瘦身副本（原始 output/sessions/ 完整保留）",
                                            self.batch_replay_tier.label_i18n(lang)
                                        ),
                                        UiLang::En => format!(
                                            "Preview · exports tier-compacted copies as {} (raw output/sessions/ kept intact)",
                                            self.batch_replay_tier.label_i18n(lang)
                                        ),
                                    })
                                    .size(type_scale::FOOTNOTE)
                                    .color(palette::TEXT_MUTED),
                                );
                                ui.add_space(6.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                    for entry in selected_entries.iter().take(8) {
                                        let chip_txt = format!(
                                            "{} · {} · {:.0}",
                                            truncate_str(&entry.scenario_name, 20),
                                            entry.date_label,
                                            entry.official_score
                                        );
                                        render_mini_pill(ui, &chip_txt, palette::accent());
                                    }
                                    if selected_len > 8 {
                                        let rest = selected_len - 8;
                                        let more_txt = match lang {
                                            UiLang::Zh => format!("+ 其余 {rest} 局"),
                                            UiLang::En => format!("+ {rest} more"),
                                        };
                                        render_mini_pill(ui, &more_txt, palette::TEXT_SECONDARY);
                                    }
                                });
                            });
                        } else {
                            show_card(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(tr(
                                            lang,
                                            "工作流与状态图例",
                                            "Workflow & Status Legend",
                                        ))
                                        .size(type_scale::SECTION_TITLE)
                                        .bold()
                                        .color(palette::TEXT_PRIMARY),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        render_mini_pill(
                                            ui,
                                            tr(lang, "已分析（翠绿）", "Analyzed (Green)"),
                                            palette::GREEN,
                                        );
                                        render_mini_pill(
                                            ui,
                                            tr(lang, "已导出（青蓝）", "Exported (Sky)"),
                                            palette::chart_secondary(),
                                        );
                                        render_mini_pill(
                                            ui,
                                            tr(lang, "未导出（深灰）", "Pending (Gray)"),
                                            palette::TEXT_MUTED,
                                        );
                                    });
                                });
                                ui.add_space(4.0);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(tr(
                                            lang,
                                            "① 在左侧筛选或勾选要复盘的对局（单局需全程 10Hz 轨迹时点行内「导出完整回放」） → ② 选择档位并一键导出给本地 Agent 或网页端 AI → ③ 复盘后点「刷新状态」同步翠绿「已分析」与今日练习清单。",
                                            "1) Filter or check runs on the left (use per-row Full Replay for 10Hz trajectories) → 2) Pick a tier and export for Local Agent or Web AI → 3) Click Refresh after review to sync Analyzed status and Daily Playlist.",
                                        ))
                                        .size(type_scale::CAPTION)
                                        .color(palette::TEXT_SECONDARY),
                                    )
                                    .wrap(),
                                );
                            });
                        }

                        ui.add_space(8.0);
                    });
            });

        // ====================================================================
        // 3. 二级说明弹窗与单局三档确认弹窗（置于 Order::Tooltip 最顶层）
        // ====================================================================
        if let Some(topic) = self.active_help_topic {
            self.render_help_modal(ctx, lang, save_dir, topic);
        }
        if self.pending_tier3_confirm.is_some() {
            self.render_tier3_confirm_modal(ctx, lang, save_dir, sessions);
        }
        if self.pending_delete_confirm.is_some()
            && self.render_delete_confirm_modal(ctx, lang, save_dir, sessions)
        {
            action = CoachPageAction::SessionsDeleted;
        }

        if action != CoachPageAction::None {
            self.reset_transient_ui();
        }

        action
    }

    /// 渲染全局共享「回放与 Token 档位」整宽控制条（本地 Agent 主力与网页端共用，避免挤在窄卡片内折行）
    fn render_shared_tier_bar(&mut self, ui: &mut egui::Ui, lang: UiLang) {
        show_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(tr(lang, "回放与 Token 档位", "Replay & Token Tier"))
                        .size(type_scale::SECTION_TITLE)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                render_mini_pill(
                    ui,
                    tr(lang, "本地 Agent 主力 · 网页端共用", "Local Agent Primary · Shared"),
                    palette::accent(),
                );
                ui.add_space(4.0);

                // 批量档位胶囊由 `BATCH_TIERS` 驱动，统一采用 Apple 140ms 分段滑块动画并挂载独立悬停说明
                let tier_bar_id = ui.auto_id_with("coach_tier_bar");
                egui::Frame::none()
                    .fill(palette::BG_ROOT)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(11.0))
                    .inner_margin(Margin::symmetric(3.0, 3.0))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                            for (idx, &tier) in AiReplayDetailTier::BATCH_TIERS.iter().enumerate() {
                                let active = self.batch_replay_tier == tier;
                                let t = ui
                                    .ctx()
                                    .animate_bool_with_time(tier_bar_id.with(idx), active, 0.14);
                                let fill = lerp_color(
                                    Color32::TRANSPARENT,
                                    palette::BG_RAISED,
                                    t,
                                );
                                let text_col =
                                    lerp_color(palette::TEXT_SECONDARY, palette::TEXT_PRIMARY, t);
                                let label = match tier {
                                    AiReplayDetailTier::Tier1Summary => tr(
                                        lang,
                                        "一档·省流（约 1,000 Token/局）",
                                        "L1 Summary (~1,000 Tokens/run)",
                                    ),
                                    _ => tr(
                                        lang,
                                        "二档·关键回放（约 4,500 Token/局 · 推荐）",
                                        "L2 Key Replay (~4,500 Tokens/run · Recommended)",
                                    ),
                                };
                                let pill_rounding = Rounding::same(12.0);
                                let btn = egui::Button::new(
                                    RichText::new(label)
                                        .size(type_scale::CAPTION)
                                        .bold()
                                        .color(text_col),
                                )
                                .fill(fill)
                                .stroke(Stroke::NONE)
                                .rounding(pill_rounding)
                                .min_size(Vec2::new(0.0, 26.0));
                                let resp = ui.add(btn);
                                if resp.hovered() && !active {
                                    ui.painter().rect_filled(
                                        resp.rect,
                                        pill_rounding,
                                        palette::tint(Color32::WHITE, 10),
                                    );
                                }
                                if t > 0.05 && resp.rect.width() > 20.0 {
                                    ui.painter().line_segment(
                                        [
                                            Pos2::new(resp.rect.min.x + 8.0, resp.rect.min.y + 1.0),
                                            Pos2::new(resp.rect.max.x - 8.0, resp.rect.min.y + 1.0),
                                        ],
                                        Stroke::new(1.0, palette::SPECULAR_TOP.linear_multiply(t)),
                                    );
                                }
                                if resp
                                    .on_hover_text(tier.hover_detail_i18n(lang))
                                    .clicked()
                                    && !active
                                {
                                    self.batch_replay_tier = tier;
                                }
                            }
                        });
                    });
                ui.add_space(2.0);
                ui.label(
                    RichText::new(tr(
                        lang,
                        "（悬停档位预览发送内容）",
                        "(Hover tier to preview payload)",
                    ))
                    .size(type_scale::FOOTNOTE)
                    .color(palette::TEXT_MUTED),
                );
            });
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "{}  |  {}",
                        self.batch_replay_tier.hint_i18n(lang),
                        tr(
                            lang,
                            "仅瘦身导出副本，原始 output/sessions/ 完整保留",
                            "Compacts exported copies only; raw output/sessions/ stays intact",
                        )
                    ))
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_MUTED),
                )
                .wrap(),
            );
        });
    }

    /// 渲染左分区：「给本地 Agent」专属操作卡片（按档位导出至 `AI Coach/exported_sessions/` + 状态同步 + 说明）
    fn render_local_agent_zone(
        &mut self,
        ui: &mut egui::Ui,
        lang: UiLang,
        save_dir: &Path,
        unexported_targets: &[&SessionSummaryEntry],
        selected_entries: &[&SessionSummaryEntry],
    ) {
        let unexported_len = unexported_targets.len();
        let selected_len = selected_entries.len();
        let tier = self.batch_replay_tier;
        let unexp_tokens = estimate_batch_export_tokens(unexported_targets, tier, None);
        let sel_tokens = estimate_batch_export_tokens(selected_entries, tier, None);
        let tier_badge = match (lang, tier) {
            (UiLang::Zh, AiReplayDetailTier::Tier1Summary) => "一档·省流",
            (UiLang::Zh, _) => "二档·关键回放",
            (UiLang::En, AiReplayDetailTier::Tier1Summary) => "L1 Summary",
            (UiLang::En, _) => "L2 Key Replay",
        };

        show_card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, "给本地 Agent", "For Local Agent"))
                        .size(type_scale::SECTION_TITLE)
                        .bold()
                        .color(palette::accent()),
                );
                render_mini_pill(
                    ui,
                    &format!("JSON · {}", tier_badge),
                    palette::accent(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let help_btn = egui::Button::new(
                        RichText::new(tr(lang, "? 使用说明", "? Guide"))
                            .size(type_scale::CAPTION)
                            .color(palette::TEXT_PRIMARY),
                    )
                    .fill(palette::BG_CARD_ALT)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(6.0));
                    if ui.add(help_btn).clicked() {
                        self.active_help_topic = Some(CoachHelpTopic::LocalAgent);
                    }
                });
            });

            ui.add_space(6.0);
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), 44.0),
                Layout::top_down(Align::LEFT),
                |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(tr(
                                lang,
                                "按上方档位瘦身写入 AI Coach/exported_sessions/ 并同步 manifest 与「已分析」账本，为按量计费 Agent 节省 73%~94% Token。",
                                "Exports tier-compacted JSONs to AI Coach/exported_sessions/ with manifest & Analyzed state sync, saving 73%-94% Agent tokens.",
                            ))
                            .size(type_scale::CAPTION)
                            .color(palette::TEXT_SECONDARY),
                        )
                        .wrap(),
                    );
                },
            );

            ui.add_space(8.0);
            render_token_estimate_strip(
                ui,
                lang,
                selected_len,
                sel_tokens,
                unexported_len,
                unexp_tokens,
                palette::accent(),
            );
            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                let one_click_label = match lang {
                    UiLang::Zh => format!("一键导出未导出 ({} 局)", unexported_len),
                    UiLang::En => format!("Export Unexported ({})", unexported_len),
                };
                let one_click_btn = egui::Button::new(
                    RichText::new(one_click_label)
                        .size(type_scale::BODY)
                        .bold()
                        .color(palette::TEXT_DARK),
                )
                .fill(if unexported_len > 0 {
                    palette::accent()
                } else {
                    palette::TEXT_MUTED
                })
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(8.0))
                .min_size(Vec2::new(0.0, 29.0));

                let one_click_hover = match lang {
                    UiLang::Zh => format!(
                        "导出 {} 局给本地 Agent，交给 AI 分析预计约 {} Token（当前：{}）",
                        unexported_len,
                        format_token_count(unexp_tokens),
                        tier.label_i18n(lang)
                    ),
                    UiLang::En => format!(
                        "Exports {} runs to Local Agent (~{} Tokens for AI analysis, {})",
                        unexported_len,
                        format_token_count(unexp_tokens),
                        tier.short_tag()
                    ),
                };
                if ui
                    .add_enabled(unexported_len > 0, one_click_btn)
                    .on_hover_text(one_click_hover)
                    .clicked()
                {
                    match export_sessions_to_ai_coach_with_tier(
                        save_dir,
                        unexported_targets,
                        tier,
                        lang,
                    ) {
                        Ok(res) => {
                            self.reload_state(save_dir);
                            self.selected_keys.clear();
                            self.feedback = Some((
                                false,
                                match lang {
                                    UiLang::Zh => format!(
                                        "【本地 Agent · {}】一键导出完成：{} 局 -> {}{}",
                                        tier.short_tag(),
                                        res.exported_count,
                                        res.target_dir.display(),
                                        if res.skipped_count > 0 {
                                            format!("（已自动跳过 {} 局不完整/损坏对局）", res.skipped_count)
                                        } else {
                                            String::new()
                                        }
                                    ),
                                    UiLang::En => format!(
                                        "[Local Agent · {}] Exported {} unexported sessions -> {}{}",
                                        tier.short_tag(),
                                        res.exported_count,
                                        res.target_dir.display(),
                                        if res.skipped_count > 0 {
                                            format!(" (skipped {} incomplete/corrupt)", res.skipped_count)
                                        } else {
                                            String::new()
                                        }
                                    ),
                                },
                            ));
                        }
                        Err(err) => {
                            self.reload_state(save_dir);
                            self.feedback = Some((true, err));
                        }
                    }
                }

                let sel_label = match lang {
                    UiLang::Zh => format!("导出已勾选 ({} 局)", selected_len),
                    UiLang::En => format!("Export Selected ({})", selected_len),
                };
                let sel_btn = egui::Button::new(
                    RichText::new(sel_label)
                        .size(type_scale::CAPTION)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                )
                .fill(palette::BG_CARD_ALT)
                .stroke(Stroke::new(1.0, palette::chart_secondary()))
                .rounding(Rounding::same(8.0))
                .min_size(Vec2::new(0.0, 29.0));

                let sel_hover = match lang {
                    UiLang::Zh => format!(
                        "导出已勾选的 {} 局给本地 Agent，交给 AI 分析预计约 {} Token（当前：{}）",
                        selected_len,
                        format_token_count(sel_tokens),
                        tier.label_i18n(lang)
                    ),
                    UiLang::En => format!(
                        "Exports {} selected runs to Local Agent (~{} Tokens for AI analysis, {})",
                        selected_len,
                        format_token_count(sel_tokens),
                        tier.short_tag()
                    ),
                };
                if ui
                    .add_enabled(selected_len > 0, sel_btn)
                    .on_hover_text(sel_hover)
                    .clicked()
                {
                    match export_sessions_to_ai_coach_with_tier(
                        save_dir,
                        selected_entries,
                        tier,
                        lang,
                    ) {
                        Ok(res) => {
                            self.reload_state(save_dir);
                            self.selected_keys.clear();
                            self.feedback = Some((
                                false,
                                match lang {
                                    UiLang::Zh => format!(
                                        "【本地 Agent · {}】已导出勾选的 {} 局 -> {}{}",
                                        tier.short_tag(),
                                        res.exported_count,
                                        res.target_dir.display(),
                                        if res.skipped_count > 0 {
                                            format!("（已自动跳过 {} 局不完整/损坏对局）", res.skipped_count)
                                        } else {
                                            String::new()
                                        }
                                    ),
                                    UiLang::En => format!(
                                        "[Local Agent · {}] Exported {} selected sessions -> {}{}",
                                        tier.short_tag(),
                                        res.exported_count,
                                        res.target_dir.display(),
                                        if res.skipped_count > 0 {
                                            format!(" (skipped {} incomplete/corrupt)", res.skipped_count)
                                        } else {
                                            String::new()
                                        }
                                    ),
                                },
                            ));
                        }
                        Err(err) => {
                            self.reload_state(save_dir);
                            self.feedback = Some((true, err));
                        }
                    }
                }

                let open_btn = egui::Button::new(
                    RichText::new(tr(lang, "打开工作区", "Open Workspace"))
                        .size(type_scale::CAPTION)
                        .color(palette::TEXT_SECONDARY),
                )
                .fill(palette::BG_ROOT)
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(8.0))
                .min_size(Vec2::new(0.0, 29.0));
                if ui.add(open_btn).clicked() {
                    let coach_dir = ai_coach_dir_for_save_dir(save_dir);
                    if let Err(e) = open_folder_in_explorer(&coach_dir) {
                        self.feedback = Some((true, e));
                    }
                }
            });
        });
    }

    /// 渲染右分区：「使用网页端 AI」专属操作卡片（自选文件格式 + 复用档位导出 + 一键打开文件位置）
    fn render_web_ai_zone(
        &mut self,
        ui: &mut egui::Ui,
        lang: UiLang,
        save_dir: &Path,
        unexported_targets: &[&SessionSummaryEntry],
        selected_entries: &[&SessionSummaryEntry],
    ) {
        let unexported_len = unexported_targets.len();
        let selected_len = selected_entries.len();
        let unexp_tokens = estimate_batch_export_tokens(
            unexported_targets,
            self.batch_replay_tier,
            Some(self.web_export_format),
        );
        let sel_tokens = estimate_batch_export_tokens(
            selected_entries,
            self.batch_replay_tier,
            Some(self.web_export_format),
        );

        show_card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, "使用网页端 AI", "For Web AI Chat"))
                        .size(type_scale::SECTION_TITLE)
                        .bold()
                        .color(palette::VIOLET),
                );
                render_mini_pill(
                    ui,
                    tr(lang, "直接上传对话", "Upload Ready"),
                    palette::VIOLET,
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let help_btn = egui::Button::new(
                        RichText::new(tr(lang, "? 使用说明", "? Guide"))
                            .size(type_scale::CAPTION)
                            .color(palette::TEXT_PRIMARY),
                    )
                    .fill(palette::BG_CARD_ALT)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(6.0));
                    if ui.add(help_btn).clicked() {
                        self.active_help_topic = Some(CoachHelpTopic::WebAi);
                    }
                });
            });

            ui.add_space(6.0);
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), 44.0),
                Layout::top_down(Align::LEFT),
                |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr(lang, "文件类型:", "Format:"))
                                .size(type_scale::CAPTION)
                                .color(palette::TEXT_SECONDARY),
                        );
                        egui::ComboBox::from_id_source("coach_web_export_format")
                            .selected_text(self.web_export_format.label_i18n(lang))
                            .width(220.0)
                            .show_ui(ui, |ui| {
                                for fmt in WebAiExportFormat::ALL {
                                    ui.selectable_value(
                                        &mut self.web_export_format,
                                        fmt,
                                        fmt.label_i18n(lang),
                                    )
                                    .on_hover_text(fmt.short_hint_i18n(lang));
                                }
                            });
                    });
                    ui.add(
                        egui::Label::new(
                            RichText::new(self.web_export_format.short_hint_i18n(lang))
                                .size(type_scale::FOOTNOTE)
                                .color(palette::TEXT_MUTED),
                        )
                        .wrap(),
                    );
                },
            );

            ui.add_space(8.0);
            render_token_estimate_strip(
                ui,
                lang,
                selected_len,
                sel_tokens,
                unexported_len,
                unexp_tokens,
                palette::VIOLET,
            );
            ui.add_space(8.0);

            ui.horizontal_wrapped(|ui| {
                let web_sel_label = match lang {
                    UiLang::Zh => format!(
                        "导出已勾选 .{} ({} 局)",
                        self.web_export_format.extension(),
                        selected_len
                    ),
                    UiLang::En => format!(
                        "Export Selected .{} ({})",
                        self.web_export_format.extension(),
                        selected_len
                    ),
                };
                let web_sel_btn = egui::Button::new(
                    RichText::new(web_sel_label)
                        .size(type_scale::BODY)
                        .bold()
                        .color(palette::TEXT_DARK),
                )
                .fill(if selected_len > 0 {
                    palette::VIOLET
                } else {
                    palette::TEXT_MUTED
                })
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(8.0))
                .min_size(Vec2::new(0.0, 29.0));

                let web_sel_hover = match lang {
                    UiLang::Zh => format!(
                        "打包已勾选的 {} 局（.{}），交给 AI 分析预计约 {} Token（当前：{}）",
                        selected_len,
                        self.web_export_format.extension(),
                        format_token_count(sel_tokens),
                        self.batch_replay_tier.label_i18n(lang)
                    ),
                    UiLang::En => format!(
                        "Bundles {} selected runs (.{}), ~{} Tokens for AI analysis ({})",
                        selected_len,
                        self.web_export_format.extension(),
                        format_token_count(sel_tokens),
                        self.batch_replay_tier.short_tag()
                    ),
                };
                if ui
                    .add_enabled(selected_len > 0, web_sel_btn)
                    .on_hover_text(web_sel_hover)
                    .clicked()
                {
                    match export_sessions_for_web_ai_with_tier(
                        save_dir,
                        selected_entries,
                        self.web_export_format,
                        self.batch_replay_tier,
                        lang,
                    ) {
                        Ok(res) => {
                            self.last_web_export_file = Some(res.output_file.clone());
                            self.selected_keys.clear();
                            self.feedback = Some((
                                false,
                                match lang {
                                    UiLang::Zh => format!(
                                        "【网页端 AI · {}】已生成 {} 局 {} 文件：{}（可点「打开文件位置」直接上传）{}",
                                        self.batch_replay_tier.short_tag(),
                                        res.exported_count,
                                        self.web_export_format.extension().to_uppercase(),
                                        res.output_file.display(),
                                        if res.skipped_count > 0 {
                                            format!("；已自动跳过 {} 局不完整/损坏对局", res.skipped_count)
                                        } else {
                                            String::new()
                                        }
                                    ),
                                    UiLang::En => format!(
                                        "[Web AI · {}] Exported {} runs to {} (click Open Export Location to upload){}",
                                        self.batch_replay_tier.short_tag(),
                                        res.exported_count,
                                        res.output_file.display(),
                                        if res.skipped_count > 0 {
                                            format!("; skipped {} incomplete/corrupt", res.skipped_count)
                                        } else {
                                            String::new()
                                        }
                                    ),
                                },
                            ));
                        }
                        Err(err) => {
                            self.feedback = Some((true, err));
                        }
                    }
                }

                let web_unexp_label = match lang {
                    UiLang::Zh => format!(
                        "打包未导出 .{} ({} 局)",
                        self.web_export_format.extension(),
                        unexported_len
                    ),
                    UiLang::En => format!(
                        "Bundle Unexported .{} ({})",
                        self.web_export_format.extension(),
                        unexported_len
                    ),
                };
                let web_unexp_btn = egui::Button::new(
                    RichText::new(web_unexp_label)
                        .size(type_scale::CAPTION)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                )
                .fill(palette::BG_CARD_ALT)
                .stroke(Stroke::new(1.0, palette::VIOLET))
                .rounding(Rounding::same(8.0))
                .min_size(Vec2::new(0.0, 29.0));

                let web_unexp_hover = match lang {
                    UiLang::Zh => format!(
                        "一键打包未导出的 {} 局（.{}），交给 AI 分析预计约 {} Token（当前：{}）",
                        unexported_len,
                        self.web_export_format.extension(),
                        format_token_count(unexp_tokens),
                        self.batch_replay_tier.label_i18n(lang)
                    ),
                    UiLang::En => format!(
                        "Bundles {} unexported runs (.{}), ~{} Tokens for AI analysis ({})",
                        unexported_len,
                        self.web_export_format.extension(),
                        format_token_count(unexp_tokens),
                        self.batch_replay_tier.short_tag()
                    ),
                };
                if ui
                    .add_enabled(unexported_len > 0, web_unexp_btn)
                    .on_hover_text(web_unexp_hover)
                    .clicked()
                {
                    match export_sessions_for_web_ai_with_tier(
                        save_dir,
                        unexported_targets,
                        self.web_export_format,
                        self.batch_replay_tier,
                        lang,
                    ) {
                        Ok(res) => {
                            self.last_web_export_file = Some(res.output_file.clone());
                            self.feedback = Some((
                                false,
                                match lang {
                                    UiLang::Zh => format!(
                                        "【网页端 AI · {}】已打包 {} 局至：{}（可点「打开文件位置」直接上传）{}",
                                        self.batch_replay_tier.short_tag(),
                                        res.exported_count,
                                        res.output_file.display(),
                                        if res.skipped_count > 0 {
                                            format!("；已自动跳过 {} 局不完整/损坏对局", res.skipped_count)
                                        } else {
                                            String::new()
                                        }
                                    ),
                                    UiLang::En => format!(
                                        "[Web AI · {}] Bundled {} unexported runs to {}{}",
                                        self.batch_replay_tier.short_tag(),
                                        res.exported_count,
                                        res.output_file.display(),
                                        if res.skipped_count > 0 {
                                            format!("; skipped {} incomplete/corrupt", res.skipped_count)
                                        } else {
                                            String::new()
                                        }
                                    ),
                                },
                            ));
                        }
                        Err(err) => {
                            self.feedback = Some((true, err));
                        }
                    }
                }

                let open_web_btn = egui::Button::new(
                    RichText::new(tr(lang, "打开文件位置", "Open Location"))
                        .size(type_scale::CAPTION)
                        .bold()
                        .color(palette::chart_secondary()),
                )
                .fill(palette::BG_ROOT)
                .stroke(Stroke::new(
                    1.0,
                    palette::chart_secondary().linear_multiply(0.7),
                ))
                .rounding(Rounding::same(8.0))
                .min_size(Vec2::new(0.0, 29.0));
                if ui.add(open_web_btn).clicked() {
                    let web_dir = web_ai_exports_dir_for_save_dir(save_dir);
                    if let Err(e) =
                        open_folder_or_select_file(&web_dir, self.last_web_export_file.as_deref())
                    {
                        self.feedback = Some((true, e));
                    }
                }
            });
        });
    }

    /// 渲染「给本地 Agent」或「使用网页端 AI」的可点开使用说明二级弹窗
    fn render_help_modal(
        &mut self,
        ctx: &egui::Context,
        lang: UiLang,
        save_dir: &Path,
        topic: CoachHelpTopic,
    ) {
        let screen_rect = ctx.screen_rect();
        let mut close_help = false;

        // 半透明拦截遮罩（点击弹窗外部空白区域也可关闭）
        //
        // 放在 `Order::Foreground` 而非 `Order::Tooltip`：与说明面板（Tooltip）跨层，
        // 避免点击说明面板外空白时把遮罩自身 `move_to_top` 反超到说明面板之上；
        // 同时它在 Foreground 内晚于主面板创建，天然压住主面板，保证三明治层级
        // Background(主遮罩) < Foreground(主面板 < 说明遮罩) < Tooltip(说明面板)。
        let help_backdrop_response = egui::Area::new(egui::Id::new("ai_coach_help_backdrop"))
            .order(egui::Order::Foreground)
            .movable(false)
            .interactable(true)
            .fixed_pos(screen_rect.min)
            .show(ctx, |ui| {
                let (rect, _resp) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
                ui.painter().rect_filled(
                    rect,
                    Rounding::ZERO,
                    Color32::from_rgba_premultiplied(1, 1, 2, 175),
                );
            })
            .response;
        if help_backdrop_response.clicked() {
            close_help = true;
        }

        let help_w = (screen_rect.width() * 0.56).clamp(500.0, 720.0);
        let help_h = (screen_rect.height() * 0.64).clamp(380.0, 560.0);
        let help_size = Vec2::new(help_w, help_h);
        let help_pos = screen_rect.center() - help_size * 0.5;

        let accent = match topic {
            CoachHelpTopic::LocalAgent => palette::accent(),
            CoachHelpTopic::WebAi => palette::VIOLET,
        };
        let title = match topic {
            CoachHelpTopic::LocalAgent => {
                tr(lang, "「给本地 Agent」使用说明", "Local Agent Workflow Guide")
            }
            CoachHelpTopic::WebAi => {
                tr(lang, "「使用网页端 AI」使用说明", "Web AI Chat Export Guide")
            }
        };

        egui::Area::new(egui::Id::new("ai_coach_help_window"))
            .order(egui::Order::Tooltip)
            .movable(false)
            .interactable(true)
            .fixed_pos(help_pos)
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(palette::BG_PANEL)
                    .stroke(Stroke::new(1.0, palette::BORDER_STRONG))
                    .rounding(Rounding::same(12.0))
                    .shadow(egui::epaint::Shadow {
                        offset: Vec2::new(0.0, 8.0),
                        blur: 24.0,
                        spread: 2.0,
                        color: Color32::from_rgba_unmultiplied(0, 0, 0, 200),
                    })
                    .inner_margin(Margin::symmetric(18.0, 16.0))
                    .show(ui, |ui| {
                        ui.set_min_size(help_size);
                        ui.set_max_size(help_size);

                        ui.horizontal(|ui| {
                            ui.label(RichText::new(title).size(16.0).bold().color(accent));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .button(tr(lang, "× 关闭", "× Close"))
                                    .clicked()
                                {
                                    close_help = true;
                                }
                            });
                        });
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(8.0);

                        let body_h = (ui.available_height() - 44.0).max(160.0);
                        egui::ScrollArea::vertical()
                            .id_source("ai_coach_help_scroll")
                            .max_height(body_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                match topic {
                                    CoachHelpTopic::LocalAgent => {
                                        let coach_dir = ai_coach_dir_for_save_dir(save_dir);
                                        render_help_section(
                                            ui,
                                            tr(lang, "1. 适用场景", "1. Best For"),
                                            tr(
                                                lang,
                                                "使用本地 AI 编程/Agent 工具（如 Claude Code、Codex、Cursor、Antigravity 等）直接打开工作区目录做长期跨对话教练复盘。",
                                                "Local coding/agent tools (Claude Code, Codex, Cursor, Antigravity) reading the AI Coach folder directly.",
                                            ),
                                            palette::TEXT_PRIMARY,
                                        );
                                        render_help_section(
                                            ui,
                                            tr(lang, "2. 工作区目录与自动生成文件", "2. Workspace Location"),
                                            &format!(
                                                "{}\n{}",
                                                coach_dir.display(),
                                                tr(
                                                    lang,
                                                    "软件已在其中自动生成 AGENTS.md / CLAUDE.md / DATA_SCHEMA.md / ac_brief.py 及 memory/ 长期记忆模板。",
                                                    "Includes AGENTS.md, CLAUDE.md, DATA_SCHEMA.md, ac_brief.py, and memory/ templates."
                                                )
                                            ),
                                            palette::accent(),
                                        );
                                        render_help_section(
                                            ui,
                                            tr(lang, "3. 操作步骤", "3. Steps"),
                                            tr(
                                                lang,
                                                "① 在右侧「回放与 Token 档位」选择档位（一档约 1,000 Token/局省流看多局趋势；二档约 4,500 Token/局含 350ms 空枪微回放，推荐日常主力）；若某局需全程 10Hz 轨迹与 125Hz 侧车，点左侧对局卡片中的「导出完整回放」；\n② 点击「一键导出未导出」或勾选左侧对局后点「导出已勾选」，文件会按档位瘦身写入 exported_sessions/（原始 output/sessions/ 保持原样不变）；\n③ 点「打开工作区」让本地 Agent 打开目录并分析，完成后点「刷新状态」同步翠绿色「已分析」。",
                                                "1) Pick Replay & Token Tier on the right (L1 ~1,000 Tokens/run for trends, L2 ~4,500 Tokens/run with 350ms micro-replays, Recommended); use per-row Full Replay in the left queue when needed.\n2) Click Export Unexported or check runs on the left and click Export Selected -> writes tier-compacted JSONs to exported_sessions/ (raw output/sessions/ stays untouched).\n3) Click Open Workspace in your local Agent, then click Refresh here to sync Emerald Green Analyzed status.",
                                            ),
                                            palette::TEXT_SECONDARY,
                                        );
                                        render_help_section(
                                            ui,
                                            tr(lang, "4. 客观数据原则", "4. Objective Telemetry Only"),
                                            tr(
                                                lang,
                                                "导出的 JSON 仅包含纯客观 3D 靶面落点、运动学与官方成绩，不包含软件内置六维评分或手部紧张度评分。",
                                                "Exported JSONs contain strictly objective 3D telemetry and official scores — zero in-app subjective ratings.",
                                            ),
                                            palette::GREEN,
                                        );
                                    }
                                    CoachHelpTopic::WebAi => {
                                        let web_dir = web_ai_exports_dir_for_save_dir(save_dir);
                                        render_help_section(
                                            ui,
                                            tr(lang, "1. 适用场景", "1. Best For"),
                                            tr(
                                                lang,
                                                "直接在浏览器使用网页端大模型（ChatGPT、Claude、Gemini、DeepSeek、Kimi 等），无需配置任何本地 Agent 工具或 Python 环境。",
                                                "Browser-based AI chats (ChatGPT, Claude, Gemini, DeepSeek) without local agent setup.",
                                            ),
                                            palette::TEXT_PRIMARY,
                                        );
                                        render_help_section(
                                            ui,
                                            tr(lang, "2. 自选导出文件类型说明", "2. File Format Options"),
                                            tr(
                                                lang,
                                                "• Markdown (.md · 含教练提示词)：【推荐】自带专业教练分析指令、多局横向对比表和每局 3D 靶面/力学详情，直接上传附件或全选粘贴即可。\n• 纯文本 (.txt)：兼容性最强，适合任意网页聊天框直接复制粘贴。\n• 合并 JSON (.json)：将多局完整原始客观遥测打包为单文件，适合追问极细致的八方向与逐发指标。\n• 表格 CSV (.csv)：带 UTF-8 BOM 的结构化数据表，方便网页 AI 的数据分析/画图模式统计多局趋势。",
                                                "• Markdown (.md): Recommended — includes ready-to-use coach prompt, cross-run table & 3D metrics.\n• Plain Text (.txt): Best compatibility for direct copy-paste.\n• Bundled JSON (.json): Combines raw objective telemetry reports into one file for deep queries.\n• CSV Table (.csv): Spreadsheet-friendly UTF-8 BOM table for trend charts.",
                                            ),
                                            palette::TEXT_SECONDARY,
                                        );
                                        render_help_section(
                                            ui,
                                            tr(lang, "3. 操作步骤与文件位置", "3. Steps & Output Folder"),
                                            &format!(
                                                "{}\n{}",
                                                tr(
                                                    lang,
                                                    "① 在右侧「回放与 Token 档位」选好档位（本地 Agent 与网页端共用），并在卡片中选好「文件类型」（默认推荐 Markdown .md）；\n② 勾选左侧对局点「导出已勾选」，或点「打包未导出」生成汇总文件；\n③ 点击「打开文件位置」会打开下方目录并高亮刚导出的文件，拖进网页对话框即可：",
                                                    "1) Pick Replay Tier in the shared bar on the right and File Type in the Web AI card (Markdown .md recommended).\n2) Select sessions on the left and click Export Selected, or click Bundle Unexported.\n3) Click Open Location to highlight the generated file and drag it into your Web AI chat:",
                                                ),
                                                web_dir.display()
                                            ),
                                            palette::chart_secondary(),
                                        );
                                        render_help_section(
                                            ui,
                                            tr(lang, "4. 状态隔离与客观数据原则", "4. State Isolation & Objectivity"),
                                            tr(
                                                lang,
                                                "网页端打包导出同样严格剥离应用内主观评分；且不会改动本地 Agent 的「已分析」状态账本。",
                                                "Web AI exports strip all in-app subjective scores and do not mutate local Agent Analyzed states.",
                                            ),
                                            palette::GREEN,
                                        );
                                    }
                                }
                            });

                        ui.add_space(8.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(lang, "我知道了", "Got It"))
                                            .bold()
                                            .color(palette::TEXT_DARK),
                                    )
                                    .fill(accent)
                                    .rounding(Rounding::same(8.0))
                                    .min_size(Vec2::new(96.0, 28.0)),
                                )
                                .clicked()
                            {
                                close_help = true;
                            }
                        });
                    });
            });

        if close_help {
            self.active_help_topic = None;
        }
    }

    /// 渲染单局/批量永久删除对局的二次确认弹窗（返回 true 表示已成功执行删除）
    fn render_delete_confirm_modal(
        &mut self,
        ctx: &egui::Context,
        lang: UiLang,
        save_dir: &Path,
        sessions: &[SessionSummaryEntry],
    ) -> bool {
        let Some(confirm) = self.pending_delete_confirm.clone() else {
            return false;
        };
        let screen_rect = ctx.screen_rect();
        let mut close_confirm = false;
        let mut execute_delete = false;

        let backdrop_resp = egui::Area::new(egui::Id::new("ai_coach_delete_confirm_backdrop"))
            .order(egui::Order::Foreground)
            .movable(false)
            .interactable(true)
            .fixed_pos(screen_rect.min)
            .show(ctx, |ui| {
                let (rect, _resp) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
                ui.painter().rect_filled(
                    rect,
                    Rounding::ZERO,
                    Color32::from_rgba_premultiplied(1, 1, 2, 185),
                );
            })
            .response;
        if backdrop_resp.clicked() {
            close_confirm = true;
        }

        let dlg_w = (screen_rect.width() * 0.46).clamp(430.0, 580.0);
        let dlg_h = (screen_rect.height() * 0.48).clamp(290.0, 420.0);
        let dlg_size = Vec2::new(dlg_w, dlg_h);
        let dlg_pos = screen_rect.center() - dlg_size * 0.5;

        egui::Area::new(egui::Id::new("ai_coach_delete_confirm_window"))
            .order(egui::Order::Tooltip)
            .movable(false)
            .interactable(true)
            .fixed_pos(dlg_pos)
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(palette::BG_PANEL)
                    .stroke(Stroke::new(1.0, palette::RED.linear_multiply(0.75)))
                    .rounding(Rounding::same(12.0))
                    .shadow(egui::epaint::Shadow {
                        offset: Vec2::new(0.0, 8.0),
                        blur: 24.0,
                        spread: 2.0,
                        color: Color32::from_rgba_unmultiplied(0, 0, 0, 210),
                    })
                    .inner_margin(Margin::symmetric(18.0, 16.0))
                    .show(ui, |ui| {
                        ui.set_min_size(dlg_size);
                        ui.set_max_size(dlg_size);

                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(tr(
                                    lang,
                                    "确认永久删除对局",
                                    "Confirm Permanent Deletion",
                                ))
                                .size(type_scale::SECTION_TITLE)
                                .bold()
                                .color(palette::RED),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button("×").clicked() {
                                    close_confirm = true;
                                }
                            });
                        });
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "将永久删除以下对局的原始遥测 JSON、回放侧车 (.replay.json) 以及 ai coach/exported_sessions/ 下的已导出副本，此操作不可撤销：",
                                "This will permanently delete the original telemetry JSON, .replay.json sidecar, and any exported copy under ai coach/exported_sessions/ (cannot be undone):",
                            ))
                            .size(type_scale::BODY)
                            .color(palette::TEXT_SECONDARY),
                        );
                        ui.add_space(8.0);

                        egui::Frame::none()
                            .fill(palette::BG_CARD_ALT)
                            .stroke(Stroke::new(1.0, palette::BORDER))
                            .rounding(Rounding::same(8.0))
                            .inner_margin(Margin::symmetric(10.0, 8.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                for item in confirm.items.iter().take(6) {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "• {}  ({})",
                                                truncate_str(&item.scenario_name, 30),
                                                item.date_label
                                            ))
                                            .size(type_scale::CAPTION)
                                            .color(palette::TEXT_PRIMARY),
                                        );
                                        if item.is_incomplete {
                                            render_mini_pill(
                                                ui,
                                                tr(lang, "不完整", "Incomplete"),
                                                palette::AMBER,
                                            );
                                        }
                                    });
                                }
                                if confirm.items.len() > 6 {
                                    let more_label = if lang == UiLang::Zh {
                                        format!("… 等共 {} 局", confirm.items.len())
                                    } else {
                                        format!("… and {} sessions total", confirm.items.len())
                                    };
                                    ui.label(
                                        RichText::new(more_label)
                                            .size(type_scale::CAPTION)
                                            .color(palette::TEXT_MUTED),
                                    );
                                }
                            });

                        ui.add_space(12.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(lang, "确认删除", "Delete"))
                                            .bold()
                                            .color(palette::TEXT_DARK),
                                    )
                                    .fill(palette::RED)
                                    .rounding(Rounding::same(8.0))
                                    .min_size(Vec2::new(108.0, 29.0)),
                                )
                                .clicked()
                            {
                                execute_delete = true;
                            }
                            ui.add_space(6.0);
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(lang, "取消", "Cancel"))
                                            .color(palette::TEXT_PRIMARY),
                                    )
                                    .fill(palette::BG_CARD_ALT)
                                    .stroke(Stroke::new(1.0, palette::BORDER))
                                    .rounding(Rounding::same(8.0))
                                    .min_size(Vec2::new(84.0, 29.0)),
                                )
                                .clicked()
                            {
                                close_confirm = true;
                            }
                        });
                    });
            });

        if execute_delete {
            let target_paths: BTreeSet<&Path> =
                confirm.items.iter().map(|i| i.path.as_path()).collect();
            let targets: Vec<&SessionSummaryEntry> = sessions
                .iter()
                .filter(|e| target_paths.contains(e.path.as_path()))
                .collect();
            let mut deleted_ok = false;
            match delete_sessions_from_ai_coach(save_dir, &targets) {
                Ok(res) => {
                    for item in &confirm.items {
                        self.selected_keys.remove(&item.key);
                    }
                    self.reload_state(save_dir);
                    let freed_kb = res.freed_bytes as f64 / 1024.0;
                    self.feedback = Some((
                        false,
                        if lang == UiLang::Zh {
                            format!(
                                "已永久删除 {} 局对局（清理 {} 个文件，释放 {:.1} KB）。",
                                res.deleted_sessions, res.deleted_files, freed_kb
                            )
                        } else {
                            format!(
                                "Permanently deleted {} session(s) ({} files removed, {:.1} KB freed).",
                                res.deleted_sessions, res.deleted_files, freed_kb
                            )
                        },
                    ));
                    deleted_ok = true;
                }
                Err(err) => {
                    self.feedback = Some((true, err));
                }
            }
            self.pending_delete_confirm = None;
            return deleted_ok;
        }

        if close_confirm {
            self.pending_delete_confirm = None;
        }
        false
    }

    /// 渲染单局「导出完整回放（三档）」导出的 Token 消耗预估与适用范围二次确认弹窗
    fn render_tier3_confirm_modal(
        &mut self,
        ctx: &egui::Context,
        lang: UiLang,
        save_dir: &Path,
        sessions: &[SessionSummaryEntry],
    ) {
        let Some(confirm) = self.pending_tier3_confirm.clone() else {
            return;
        };
        let screen_rect = ctx.screen_rect();
        let mut close_confirm = false;
        let mut execute_tier: Option<AiReplayDetailTier> = None;

        // 遮罩层放在 Order::Foreground，晚于主面板创建，低于 Order::Tooltip 的确认框
        let backdrop_resp = egui::Area::new(egui::Id::new("ai_coach_tier3_confirm_backdrop"))
            .order(egui::Order::Foreground)
            .movable(false)
            .interactable(true)
            .fixed_pos(screen_rect.min)
            .show(ctx, |ui| {
                let (rect, _resp) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
                ui.painter().rect_filled(
                    rect,
                    Rounding::ZERO,
                    Color32::from_rgba_premultiplied(1, 1, 2, 185),
                );
            })
            .response;
        if backdrop_resp.clicked() {
            close_confirm = true;
        }

        let dlg_w = (screen_rect.width() * 0.56).clamp(540.0, 720.0);
        let dlg_h = (screen_rect.height() * 0.66).clamp(430.0, 570.0);
        let dlg_size = Vec2::new(dlg_w, dlg_h);
        let dlg_pos = screen_rect.center() - dlg_size * 0.5;

        egui::Area::new(egui::Id::new("ai_coach_tier3_confirm_window"))
            .order(egui::Order::Tooltip)
            .movable(false)
            .interactable(true)
            .fixed_pos(dlg_pos)
            .show(ctx, |ui| {
                let tier3_resp = egui::Frame::none()
                    .fill(palette::BG_PANEL)
                    .stroke(Stroke::new(1.0, palette::BORDER_STRONG))
                    .rounding(Rounding::same(12.0))
                    .shadow(egui::epaint::Shadow {
                        offset: Vec2::new(0.0, 8.0),
                        blur: 24.0,
                        spread: 2.0,
                        color: Color32::from_rgba_unmultiplied(0, 0, 0, 210),
                    })
                    .inner_margin(Margin::symmetric(18.0, 16.0))
                    .show(ui, |ui| {
                        ui.set_min_size(dlg_size);
                        ui.set_max_size(dlg_size);

                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(tr(
                                    lang,
                                    "确认导出「三档 · 单局全程高密回放」",
                                    "Confirm Tier 3 Full-Run Trajectory Export",
                                ))
                                .size(16.0)
                                .bold()
                                .color(palette::VIOLET),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.button(tr(lang, "× 取消", "× Cancel")).clicked() {
                                    close_confirm = true;
                                }
                            });
                        });
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(8.0);

                        let body_h = (ui.available_height() - 78.0).max(160.0);
                        egui::ScrollArea::vertical()
                            .id_source("ai_coach_tier3_confirm_scroll")
                            .max_height(body_h)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                render_help_section(
                                    ui,
                                    tr(lang, "1. 当前所选对局信息", "1. Selected Session"),
                                    &format!(
                                        "{} ({})\n{}",
                                        confirm.scenario_name,
                                        confirm.date_label,
                                        if confirm.has_replay_sidecar {
                                            match lang {
                                                UiLang::Zh => format!(
                                                    "有效时长 {:.1}s · 125Hz 回放侧车 {} 帧 · 登记目标实体 {} 个 · 离散开火 {} 发",
                                                    confirm.duration_sec,
                                                    confirm.replay_frame_count,
                                                    confirm.target_count,
                                                    confirm.shot_event_count
                                                ),
                                                UiLang::En => format!(
                                                    "Duration {:.1}s · 125Hz sidecar {} frames · {} targets · {} shots",
                                                    confirm.duration_sec,
                                                    confirm.replay_frame_count,
                                                    confirm.target_count,
                                                    confirm.shot_event_count
                                                ),
                                            }
                                        } else {
                                            tr(
                                                lang,
                                                "注意：本局缺少同目录 .replay.json 侧车文件，仅能导出紧凑逐发开火表。",
                                                "Note: No companion .replay.json sidecar found; only compact shot table is available.",
                                            )
                                            .to_string()
                                        }
                                    ),
                                    palette::TEXT_PRIMARY,
                                );

                                render_help_section(
                                    ui,
                                    tr(
                                        lang,
                                        "2. 预计 Token 消耗对比（已做高密度表头化与预投影压缩）",
                                        "2. Estimated Token Consumption Comparison",
                                    ),
                                    &match lang {
                                        UiLang::Zh => format!(
                                            "• 一档（仅全局统计）：约 {} Token\n• 二档（完整复盘 + 空枪/脱靶前 350ms 慢动作微回放）：约 {} Token【推荐日常使用】\n• 三档（二档 + 整局 10Hz 每 100ms 连续靶面轨迹流）：约 {} Token\n  （注：相比未经优化的原始 125Hz JSON 直出约 {} Token，本三档已为您节省约 {:.0}% Token）",
                                            format_token_count(confirm.est_tier1_tokens),
                                            format_token_count(confirm.est_tier2_tokens),
                                            format_token_count(confirm.est_tier3_tokens),
                                            format_token_count(confirm.est_raw_125hz_tokens),
                                            if confirm.est_raw_125hz_tokens > confirm.est_tier3_tokens {
                                                100.0 * (1.0 - confirm.est_tier3_tokens as f64 / confirm.est_raw_125hz_tokens.max(1) as f64)
                                            } else {
                                                0.0
                                            }
                                        ),
                                        UiLang::En => format!(
                                            "• Tier 1 (Global Summary): ~{} Tokens\n• Tier 2 (Full Report + 350ms Pre-Miss Micro-Replays): ~{} Tokens [Recommended]\n• Tier 3 (Tier 2 + Full-Run 10Hz Continuous Trajectory Stream): ~{} Tokens\n  (Saves ~{:.0}% vs raw unoptimized 125Hz JSON dump at ~{} Tokens)",
                                            format_token_count(confirm.est_tier1_tokens),
                                            format_token_count(confirm.est_tier2_tokens),
                                            format_token_count(confirm.est_tier3_tokens),
                                            if confirm.est_raw_125hz_tokens > confirm.est_tier3_tokens {
                                                100.0 * (1.0 - confirm.est_tier3_tokens as f64 / confirm.est_raw_125hz_tokens.max(1) as f64)
                                            } else {
                                                0.0
                                            },
                                            format_token_count(confirm.est_raw_125hz_tokens)
                                        ),
                                    },
                                    palette::chart_secondary(),
                                );

                                let rec_color = if confirm.is_beam_or_tracking {
                                    palette::GREEN
                                } else {
                                    palette::TEXT_SECONDARY
                                };
                                render_help_section(
                                    ui,
                                    tr(
                                        lang,
                                        "3. 三档适用范围与建议",
                                        "3. When to Use Tier 3 vs Tier 2",
                                    ),
                                    tr(
                                        lang,
                                        "• 适用三档的场景：连续光束跟靶（如 SmoothBot / Controlsphere / Whisphere）需要让 AI 逐秒排查整局 60 秒的速度匹配掉帧与变向节奏；或需要在多靶场景中复盘整局 60 秒的视野路线。\n• 无需三档的场景：普通点击 / 动态点射 / 静态转火（如 1wall6Targets / Tile Frenzy / Pasu）若只关心“为什么空枪、过冲或微调慢”，二档已完整包含所有逐发数据与空枪前 350ms 靶面慢动作轨迹，可立省 60%+ Token。",
                                        "• Best for Tier 3: Continuous beam tracking (SmoothBot / Controlsphere) where AI needs 100ms-by-100ms tracking synchronization over the whole run, or full-run camera routing audits.\n• When Tier 2 is enough: Clicking / Dynamic / Switching runs — Tier 2 already includes all shots and 350ms pre-miss micro-replays while saving 60%+ tokens.",
                                    ),
                                    rec_color,
                                );
                            });

                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(tr(lang, "导出目标:", "Export Target:"))
                                    .size(11.5)
                                    .bold()
                                    .color(palette::TEXT_SECONDARY),
                            );
                            let mut target_val = self.tier3_export_target;
                            if render_segmented_pill_bar(
                                ui,
                                &mut target_val,
                                &[
                                    (
                                        Tier3ExportTarget::LocalAgent,
                                        tr(
                                            lang,
                                            "本地 Agent (主力 · 写入 exported_sessions + 125Hz 侧车)",
                                            "Local Agent (Primary · exported_sessions + 125Hz sidecar)",
                                        ),
                                    ),
                                    (
                                        Tier3ExportTarget::WebAi,
                                        tr(
                                            lang,
                                            "网页端 AI (生成单文件上传)",
                                            "Web AI (Single Upload File)",
                                        ),
                                    ),
                                ],
                            ) {
                                self.tier3_export_target = target_val;
                            }
                        });
                        ui.add_space(6.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let primary_btn_label = match self.tier3_export_target {
                                Tier3ExportTarget::LocalAgent => tr(
                                    lang,
                                    "确认导出三档给本地 Agent",
                                    "Confirm Tier 3 -> Local Agent",
                                ),
                                Tier3ExportTarget::WebAi => tr(
                                    lang,
                                    "确认导出三档给网页端 AI",
                                    "Confirm Tier 3 -> Web AI",
                                ),
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(primary_btn_label)
                                            .bold()
                                            .color(palette::TEXT_DARK),
                                    )
                                    .fill(palette::VIOLET)
                                    .rounding(Rounding::same(8.0))
                                    .min_size(Vec2::new(172.0, 29.0)),
                                )
                                .clicked()
                            {
                                execute_tier = Some(AiReplayDetailTier::Tier3FullTrajectory);
                            }

                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(
                                            lang,
                                            "改用二档导出此局 (省流推荐)",
                                            "Use Tier 2 Instead (Recommended)",
                                        ))
                                        .bold()
                                        .color(palette::TEXT_PRIMARY),
                                    )
                                    .fill(palette::BG_CARD_ALT)
                                    .stroke(Stroke::new(1.0, palette::accent()))
                                    .rounding(Rounding::same(8.0))
                                    .min_size(Vec2::new(165.0, 29.0)),
                                )
                                .clicked()
                            {
                                execute_tier = Some(AiReplayDetailTier::Tier2KeyReplay);
                            }

                            if ui
                                .button(tr(lang, "取消", "Cancel"))
                                .clicked()
                            {
                                close_confirm = true;
                            }
                        });
                    });
                paint_specular_top(ui, tier3_resp.response.rect);
            });

        if let Some(chosen_tier) = execute_tier {
            if let Some(target_entry) = sessions
                .iter()
                .find(|e| canonical_session_key(e) == confirm.session_key)
            {
                match self.tier3_export_target {
                    Tier3ExportTarget::LocalAgent => {
                        match export_sessions_to_ai_coach_with_tier(
                            save_dir,
                            &[target_entry],
                            chosen_tier,
                            lang,
                        ) {
                            Ok(res) => {
                                self.reload_state(save_dir);
                                self.feedback = Some((
                                    false,
                                    match lang {
                                        UiLang::Zh => format!(
                                            "【本地 Agent · {}】已导出《{}》-> {}",
                                            chosen_tier.short_tag(),
                                            confirm.scenario_name,
                                            res.target_dir.display()
                                        ),
                                        UiLang::En => format!(
                                            "[Local Agent · {}] Exported '{}' -> {}",
                                            chosen_tier.short_tag(),
                                            confirm.scenario_name,
                                            res.target_dir.display()
                                        ),
                                    },
                                ));
                            }
                            Err(err) => {
                                self.reload_state(save_dir);
                                self.feedback = Some((true, err));
                            }
                        }
                    }
                    Tier3ExportTarget::WebAi => {
                        match export_sessions_for_web_ai_with_tier(
                            save_dir,
                            &[target_entry],
                            self.web_export_format,
                            chosen_tier,
                            lang,
                        ) {
                            Ok(res) => {
                                self.last_web_export_file = Some(res.output_file.clone());
                                self.feedback = Some((
                                    false,
                                    match lang {
                                        UiLang::Zh => format!(
                                            "【网页端 AI · {}】已导出《{}》-> {}（可点右上「打开导出文件位置」上传）",
                                            chosen_tier.short_tag(),
                                            confirm.scenario_name,
                                            res.output_file.display()
                                        ),
                                        UiLang::En => format!(
                                            "[Web AI · {}] Exported '{}' -> {}",
                                            chosen_tier.short_tag(),
                                            confirm.scenario_name,
                                            res.output_file.display()
                                        ),
                                    },
                                ));
                            }
                            Err(err) => {
                                self.feedback = Some((true, err));
                            }
                        }
                    }
                }
            }
            close_confirm = true;
        }

        if close_confirm {
            self.pending_tier3_confirm = None;
        }
    }
}

/// 渲染卡片内的实时「本次导出交给 AI 分析约需多少 Token」全宽条（优先反映已勾选，否则反映未导出待打包）
fn render_token_estimate_strip(
    ui: &mut egui::Ui,
    lang: UiLang,
    selected_len: usize,
    sel_tokens: usize,
    unexported_len: usize,
    unexp_tokens: usize,
    accent: Color32,
) {
    let (text, fg) = if selected_len > 0 {
        let label = match lang {
            UiLang::Zh => format!(
                "AI 分析约需 {} Token（已勾选 {} 局）",
                format_token_count(sel_tokens),
                selected_len
            ),
            UiLang::En => format!(
                "~{} Tokens for AI ({} selected)",
                format_token_count(sel_tokens),
                selected_len
            ),
        };
        (label, accent)
    } else if unexported_len > 0 {
        let label = match lang {
            UiLang::Zh => format!(
                "AI 分析约需 {} Token（未导出 {} 局）",
                format_token_count(unexp_tokens),
                unexported_len
            ),
            UiLang::En => format!(
                "~{} Tokens for AI ({} unexported)",
                format_token_count(unexp_tokens),
                unexported_len
            ),
        };
        (label, palette::chart_secondary())
    } else {
        let label = tr(lang, "AI 分析约需 0 Token", "~0 Tokens for AI").to_string();
        (label, palette::TEXT_MUTED)
    };

    let hover = match lang {
        UiLang::Zh => format!(
            "估算本次导出后交给 AI 分析的上下文消耗（按当前档位实时估算）：\n• 若点「导出已勾选（{} 局）」：约 {} Token\n• 若点「一键导出未导出（{} 局）」：约 {} Token\n注：不含您与 AI 多轮追问的对话历史。",
            selected_len,
            format_token_count(sel_tokens),
            unexported_len,
            format_token_count(unexp_tokens)
        ),
        UiLang::En => format!(
            "Estimated AI context consumption for this export:\n• Export Selected ({} runs): ~{} Tokens\n• Export Unexported ({} runs): ~{} Tokens\nNote: excludes multi-turn chat history.",
            selected_len,
            format_token_count(sel_tokens),
            unexported_len,
            format_token_count(unexp_tokens)
        ),
    };

    show_inset(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr(lang, "上下文预估", "Context Est."))
                    .size(type_scale::FOOTNOTE)
                    .color(palette::TEXT_MUTED),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(text)
                        .size(type_scale::CAPTION)
                        .bold()
                        .color(fg),
                )
                .on_hover_text(hover);
            });
        });
    });
}

fn render_help_section(ui: &mut egui::Ui, heading: &str, body: &str, body_color: Color32) {
    ui.label(
        RichText::new(heading)
            .size(12.5)
            .bold()
            .color(palette::TEXT_PRIMARY),
    );
    ui.add_space(2.0);
    ui.label(RichText::new(body).size(11.5).color(body_color));
    ui.add_space(10.0);
}

/// 渲染弹窗顶部的「📋 AI 教练今日处方歌单与自动打卡进度」卡片；若点击查看最新对局复盘则返还路径
pub(crate) fn render_active_prescription_card(
    ui: &mut egui::Ui,
    rx: &AiTrainingPrescription,
    sessions: &[SessionSummaryEntry],
    lang: UiLang,
) -> Option<PathBuf> {
    let mut open_session_path: Option<PathBuf> = None;
    let progress_list = evaluate_prescription_progress(rx, sessions);
    let total_runs: u32 = rx.items.iter().map(|i| i.target_runs).sum();
    let done_runs: u32 = progress_list
        .iter()
        .map(|p| p.completed_runs.min(p.target_runs))
        .sum();
    let all_done = !progress_list.is_empty() && progress_list.iter().all(|p| p.is_done);

    let card_resp = show_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "📋 AI 教练今日练习清单",
                    "📋 AI Coach Daily Playlist",
                ))
                .size(14.5)
                .bold()
                .color(palette::TEXT_PRIMARY),
            );
            if !rx.playlist_name.is_empty() {
                render_mini_pill(
                    ui,
                    &format!("{}.json", rx.playlist_name),
                    palette::chart_secondary(),
                );
            }
            let (prog_text, prog_col) = if all_done {
                (
                    tr(
                        lang,
                        "🎉 今日练习局数已完成！",
                        "🎉 Daily run count reached!",
                    )
                    .to_string(),
                    palette::GREEN,
                )
            } else {
                (
                    match lang {
                        UiLang::Zh => format!("已完成 {done_runs} / {total_runs} 局"),
                        UiLang::En => format!("{done_runs} / {total_runs} runs done"),
                    },
                    if done_runs > 0 {
                        palette::AMBER
                    } else {
                        palette::accent()
                    },
                )
            };
            render_mini_pill(ui, &prog_text, prog_col);

            if !rx.playlist_file_path.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .small_button(tr(lang, "📂 打开练习清单文件", "📂 Open Playlist File"))
                        .clicked()
                    {
                        let playlist_path = Path::new(&rx.playlist_file_path);
                        let parent_dir = playlist_path.parent().unwrap_or(playlist_path);
                        let _ = open_folder_or_select_file(parent_dir, Some(playlist_path));
                    }
                });
            }
        });

        if !rx.diagnosis_focus.is_empty() {
            ui.add_space(3.0);
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "🎯 {}：{}",
                        tr(lang, "本轮训练重点", "Training Focus"),
                        rx.diagnosis_focus
                    ))
                    .size(12.0)
                    .color(palette::TEXT_SECONDARY),
                )
                .wrap(),
            );
        }

        if total_runs > 0 {
            ui.add_space(6.0);
            let frac = (done_runs as f32 / total_runs as f32).clamp(0.0, 1.0);
            let bar_col = if all_done {
                palette::GREEN
            } else if done_runs > 0 {
                palette::AMBER
            } else {
                palette::accent()
            };
            let (bar_rect, _) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), 5.0),
                Sense::hover(),
            );
            ui.painter()
                .rect_filled(bar_rect, Rounding::same(2.5), palette::BG_ROOT);
            if frac > 0.0 {
                let fill_rect = egui::Rect::from_min_size(
                    bar_rect.min,
                    Vec2::new((bar_rect.width() * frac).max(5.0), bar_rect.height()),
                );
                ui.painter()
                    .rect_filled(fill_rect, Rounding::same(2.5), bar_col);
            }
        }

        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .id_source("coach_modal_prescription_scroll")
            .max_height(280.0)
            .show(ui, |ui| {
                for (idx, (item, prog)) in rx.items.iter().zip(progress_list.iter()).enumerate() {
                    let status_col = if prog.is_done {
                        palette::GREEN
                    } else if prog.completed_runs > 0 {
                        palette::AMBER
                    } else {
                        palette::accent()
                    };
                    let resp = show_inset(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let badge = if prog.is_done {
                                match lang {
                                    UiLang::Zh => {
                                        format!("✅ {}/{} 局", prog.completed_runs, prog.target_runs)
                                    }
                                    UiLang::En => {
                                        format!("✅ {}/{} runs", prog.completed_runs, prog.target_runs)
                                    }
                                }
                            } else {
                                match lang {
                                    UiLang::Zh => {
                                        format!("⏳ {}/{} 局", prog.completed_runs, prog.target_runs)
                                    }
                                    UiLang::En => {
                                        format!("⏳ {}/{} runs", prog.completed_runs, prog.target_runs)
                                    }
                                }
                            };
                            render_mini_pill(ui, &badge, status_col);
                            ui.label(
                                RichText::new(&item.scenario_name)
                                    .size(14.0)
                                    .bold()
                                    .color(palette::TEXT_PRIMARY),
                            );
                            if !item.physics_tag.is_empty() {
                                egui::Frame::none()
                                    .fill(palette::tint(palette::chart_secondary(), 22))
                                    .rounding(Rounding::same(5.0))
                                    .inner_margin(Margin::symmetric(6.0, 2.0))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&item.physics_tag)
                                                    .size(10.5)
                                                    .color(palette::chart_secondary()),
                                            )
                                            .wrap(),
                                        );
                                    });
                            }
                            if !item.target_metric_goal.is_empty() {
                                egui::Frame::none()
                                    .fill(palette::tint(palette::accent(), 22))
                                    .rounding(Rounding::same(5.0))
                                    .inner_margin(Margin::symmetric(6.0, 2.0))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&item.target_metric_goal)
                                                    .size(10.5)
                                                    .bold()
                                                    .color(palette::accent()),
                                            )
                                            .wrap(),
                                        );
                                    });
                            }
                        });

                        if !item.action_cue.is_empty()
                            || prog.completed_runs > 0
                            || prog.latest_session_path.is_some()
                        {
                            ui.add_space(3.0);
                            ui.horizontal_wrapped(|ui| {
                                if !item.action_cue.is_empty() {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("💡 {}", item.action_cue))
                                                .size(11.5)
                                                .color(palette::TEXT_SECONDARY),
                                        )
                                        .wrap(),
                                    );
                                }
                                if prog.completed_runs > 0 {
                                    if let (Some(best), Some(avg_acc)) =
                                        (prog.best_score, prog.avg_accuracy_pct)
                                    {
                                        let stats_txt = match lang {
                                            UiLang::Zh => format!(
                                                "最高分 {best:.1} · 均准 {avg_acc:.1}%"
                                            ),
                                            UiLang::En => format!(
                                                "Best {best:.1} · Avg Acc {avg_acc:.1}%"
                                            ),
                                        };
                                        ui.label(
                                            RichText::new(stats_txt)
                                                .size(11.0)
                                                .color(palette::TEXT_MUTED),
                                        );
                                    }
                                }
                                if let Some(ref latest_p) = prog.latest_session_path {
                                    if ui
                                        .small_button(tr(
                                            lang,
                                            "查看最新对局复盘 →",
                                            "Review latest run →",
                                        ))
                                        .clicked()
                                    {
                                        open_session_path = Some(latest_p.clone());
                                    }
                                }
                            });
                        }
                    });
                    // 左侧 3px 状态色指示条
                    let r = resp.rect;
                    let stripe = egui::Rect::from_min_max(
                        r.min,
                        Pos2::new(r.min.x + 3.0, r.max.y),
                    );
                    ui.painter().rect_filled(stripe, Rounding::same(2.0), status_col);
                    if idx + 1 < rx.items.len() {
                        ui.add_space(4.0);
                    }
                }
            });
    });
    crate::gui::widgets::paint_left_accent_bar(ui, card_resp.rect, palette::accent());

    open_session_path
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir_for_test(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kw_coach_export_{}_{}_{}",
            tag,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn mk_entry(dir: &Path, day: &str, file_name: &str, scenario: &str) -> SessionSummaryEntry {
        let day_dir = dir.join("sessions").join(day);
        fs::create_dir_all(&day_dir).unwrap();
        let file_path = day_dir.join(file_name);
        let mut rep = AiCoachSessionReport {
            schema_version: "1.0.0".to_string(),
            ..Default::default()
        };
        rep.session_meta.scenario_name = scenario.to_string();
        rep.session_meta.timestamp_utc = format!("{}T12:00:00Z", day);
        rep.session_meta.duration_sec = 60.0;
        rep.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();
        fs::write(&file_path, serde_json::to_string(&rep).unwrap()).unwrap();

        SessionSummaryEntry {
            path: file_path,
            file_name: file_name.to_string(),
            scenario_name: scenario.to_string(),
            scenario_hash: "h1".to_string(),
            timestamp_utc: format!("{}T12:00:00Z", day),
            epoch_ms: 1_795_891_200_000,
            date_label: format!("{} 12:00", day),
            date_day: day.to_string(),
            category: ScenarioCategory::Static,
            coordinate_system: "view_aligned_target_plane_normalized_uv".to_string(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: false,
            official_score: 100.0,
            accuracy_pct: 91.5,
            kills_total: 90,
            avg_ttk_ms: 420.0,
            on_target_initial_pct: 70.0,
            overshoot_pct: 12.0,
            ldlj: -4.2,
            path_eff_pct: 94.0,
            max_on_target_streak_ms: 0.0,
            modified_epoch_secs: 0,
            duration_sec: 60.0,
            cm_per_360: None,
        }
    }

    #[test]
    fn test_coach_status_distinguishes_unexported_exported_analyzed_and_array_format() {
        let save_dir = temp_dir_for_test("status");
        let e1 = mk_entry(&save_dir, "2026-11-28", "run1.json", "Tile Frenzy");
        let e2 = mk_entry(&save_dir, "2026-11-28", "run2.json", "Tile Frenzy");
        let e3 = mk_entry(&save_dir, "2026-11-28", "run3.json", "Tile Frenzy");

        let coach_dir = ai_coach_dir_for_save_dir(&save_dir);
        fs::create_dir_all(coach_dir.join("state")).unwrap();
        // run2 的导出副本必须真实落盘：账本与磁盘对账后，无副本的条目会被剔除为「未导出」
        let exported_day = coach_dir.join("exported_sessions").join("2026-11-28");
        fs::create_dir_all(&exported_day).unwrap();
        fs::write(exported_day.join("run2.json"), "{}").unwrap();
        fs::write(
            coach_dir.join("state").join("coach_state.json"),
            r#"{
                "schema_version": 1,
                "exported": {
                    "2026-11-28/run2.json": { "scenario_name": "Tile Frenzy" }
                },
                "analyzed": ["2026-11-28/run3.json"]
            }"#,
        )
        .unwrap();

        let state = load_coach_state(&coach_dir);
        assert_eq!(
            resolve_session_status(&state, &e1),
            CoachSessionStatus::NotExported
        );
        assert_eq!(
            resolve_session_status(&state, &e2),
            CoachSessionStatus::Exported
        );
        assert_eq!(
            resolve_session_status(&state, &e3),
            CoachSessionStatus::Analyzed
        );

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn test_coach_ledger_lock_excludes_other_writers_and_releases_on_drop() {
        let dir = temp_dir_for_test("ledger_lock");
        let guard = lock_coach_ledger(&dir).unwrap();
        assert!(lock_coach_ledger(&dir).is_err());
        drop(guard);
        drop(lock_coach_ledger(&dir).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_coach_ledger_corruption_blocks_export_without_replacing_history() {
        let save_dir = temp_dir_for_test("ledger_invalid");
        let coach_dir = ai_coach_dir_for_save_dir(&save_dir);
        fs::create_dir_all(coach_dir.join("state")).unwrap();
        let ledger = coach_dir.join("state").join("coach_state.json");
        for raw in ["{", "[]", r#"{"analyzed":"bad"}"#, r#"{"active_prescription":"bad"}"#] {
            fs::write(&ledger, raw).unwrap();
            assert!(export_sessions_to_ai_coach_with_tier(
                &save_dir, &[], AiReplayDetailTier::Tier1Summary, UiLang::Zh,
            ).is_err());
            assert_eq!(fs::read_to_string(&ledger).unwrap(), raw);
        }
        fs::write(&ledger, "\u{feff}{\"analyzed\":[\"old.json\"]}").unwrap();
        assert!(coach_state_for_write(&coach_dir).unwrap().analyzed.contains_key("old.json"));
        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn test_load_coach_state_drops_exported_without_file_but_keeps_analyzed() {
        let save_dir = temp_dir_for_test("ledger_reconcile");
        let coach_dir = ai_coach_dir_for_save_dir(&save_dir);
        let exported_day = coach_dir.join("exported_sessions").join("2026-11-28");
        fs::create_dir_all(coach_dir.join("state")).unwrap();
        fs::create_dir_all(&exported_day).unwrap();
        fs::write(exported_day.join("run2.json"), "{}").unwrap();
        fs::write(
            coach_dir.join("state").join("coach_state.json"),
            r#"{
                "schema_version": 1,
                "exported": {
                    "2026-11-28/run2.json": { "scenario_name": "Tile Frenzy" },
                    "2026-11-28/run3.json": { "scenario_name": "Tile Frenzy" }
                },
                "analyzed": {
                    "2026-11-28/run3.json": { "analyzed_at": "2026-11-28T18:00:00Z", "summary": "ok" }
                }
            }"#,
        )
        .unwrap();

        let state = load_coach_state(&coach_dir);
        assert!(
            state.exported.contains_key("2026-11-28/run2.json"),
            "磁盘上仍有副本的导出记录必须保留"
        );
        assert!(
            !state.exported.contains_key("2026-11-28/run3.json"),
            "副本已被清理的导出记录必须从账本剔除，避免界面误报「已导出」"
        );
        assert!(
            state.analyzed.contains_key("2026-11-28/run3.json"),
            "已分析历史属于持久记录，不得因导出副本缺失被撤销"
        );

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn test_export_batch_and_one_click_unexported_skips_exported_and_analyzed() {
        let save_dir = temp_dir_for_test("export");
        let e1 = mk_entry(&save_dir, "2026-11-28", "run1.json", "1wall 6targets small");
        let e2 = mk_entry(&save_dir, "2026-11-28", "run2.json", "Smoothbot Voltaic Easy");
        let e3 = mk_entry(&save_dir, "2026-11-28", "run3.json", "VT Pasu Novice S5");
        let all = vec![e1.clone(), e2.clone(), e3.clone()];

        // 预先把 run3 标记为已分析（同时落盘其导出副本，避免被账本与磁盘对账剔除）
        let coach_dir = ai_coach_dir_for_save_dir(&save_dir);
        fs::create_dir_all(coach_dir.join("state")).unwrap();
        let exported_day = coach_dir.join("exported_sessions").join("2026-11-28");
        fs::create_dir_all(&exported_day).unwrap();
        fs::write(exported_day.join("run3.json"), "{}").unwrap();
        fs::write(
            coach_dir.join("state").join("coach_state.json"),
            r#"{
                "schema_version": 1,
                "exported": {
                    "2026-11-28/run3.json": { "scenario_name": "VT Pasu Novice S5" }
                },
                "analyzed": {
                    "2026-11-28/run3.json": { "analyzed_at": "2026-11-28T18:00:00Z", "summary": "ok" }
                }
            }"#,
        )
        .unwrap();

        // 导出勾选的 e1
        let res1 = export_sessions_to_ai_coach(&save_dir, &[&e1]).expect("导出 run1 应成功");
        assert_eq!(res1.exported_count, 1);
        assert!(coach_dir
            .join("exported_sessions")
            .join("2026-11-28")
            .join("run1.json")
            .is_file());

        // 此时未导出且未分析只剩下 e2（e1=已导出, e3=已分析）
        let state_after_1 = load_coach_state(&coach_dir);
        assert_eq!(
            resolve_session_status(&state_after_1, &e1),
            CoachSessionStatus::Exported
        );
        assert_eq!(
            resolve_session_status(&state_after_1, &e3),
            CoachSessionStatus::Analyzed
        );
        let pending = collect_unexported_and_unanalyzed(&all, &state_after_1, true);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].file_name, "run2.json");

        // 一键导出剩余未导出对局，且保留原有的 analyzed 标记
        let res2 = export_sessions_to_ai_coach(&save_dir, &pending).expect("一键导出应成功");
        assert_eq!(res2.exported_count, 1);
        let state_final = load_coach_state(&coach_dir);
        assert_eq!(
            resolve_session_status(&state_final, &e2),
            CoachSessionStatus::Exported
        );
        assert_eq!(
            resolve_session_status(&state_final, &e3),
            CoachSessionStatus::Analyzed
        );

        let manifest_raw =
            fs::read_to_string(coach_dir.join("exported_sessions").join("manifest.json")).unwrap();
        assert!(manifest_raw.contains("run1.json"));
        assert!(manifest_raw.contains("run2.json"));
        assert!(manifest_raw.contains("\"analyzed\": true"));

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn test_exported_ai_coach_json_contains_no_in_app_scores() {
        use crate::types::{AiCoachSessionReport, SensitivityMeta, SessionMeta};

        let save_dir = temp_dir_for_test("no_scores");
        let entry = mk_entry(
            &save_dir,
            "2026-11-28",
            "flick_clean_1795857000.json",
            "1wall 6targets small",
        );

        let report = AiCoachSessionReport {
            schema_version: "3.0".to_string(),
            session_meta: SessionMeta {
                scenario_name: "1wall 6targets small".to_string(),
                timestamp_utc: "2026-11-28T18:30:00Z".to_string(),
                duration_sec: 60.0,
                sensitivity: Some(SensitivityMeta {
                    dpi: 800,
                    horizontal_sens: 0.35,
                    sens_scale: "valorant".to_string(),
                    cm_per_360: 46.65,
                    source: "manual_settings".to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        fs::write(&entry.path, serde_json::to_string_pretty(&report).unwrap()).unwrap();

        let res = export_sessions_to_ai_coach(&save_dir, &[&entry]).expect("导出应成功");
        assert_eq!(res.exported_count, 1);

        let exported_json = fs::read_to_string(
            ai_coach_dir_for_save_dir(&save_dir)
                .join("exported_sessions")
                .join("2026-11-28")
                .join("flick_clean_1795857000.json"),
        )
        .unwrap();
        let manifest_json = fs::read_to_string(
            ai_coach_dir_for_save_dir(&save_dir)
                .join("exported_sessions")
                .join("manifest.json"),
        )
        .unwrap();

        // 保留纯客观物理参数
        assert!(exported_json.contains("\"cm_per_360\": 46.65"));
        // 严格验证不混入任何应用内评分、评级、紧张度指数或教练主观评价
        for forbidden in [
            "overall_score",
            "overall_grade",
            "tension_index",
            "segment_tension",
            "score_items",
            "coach_feedback",
            "recommended_sens",
            "next_session_goal",
            "local_insights",
        ] {
            assert!(
                !exported_json.contains(forbidden),
                "导出 JSON 不得包含主观评分字段: {}",
                forbidden
            );
            assert!(
                !manifest_json.contains(forbidden),
                "manifest.json 不得包含主观评分字段: {}",
                forbidden
            );
        }

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn test_export_sessions_for_web_ai_all_four_formats_and_no_in_app_scores() {
        use crate::types::{
            AccuracyHeatmap, IntegrityCheck, OverallSummary, SensitivityMeta, SessionMeta,
            TrackingAnalysis,
        };

        let save_dir = temp_dir_for_test("web_ai_all_formats");
        let e1 = mk_entry(
            &save_dir,
            "2026-11-29",
            "tile_frenzy_web_1.json",
            "Tile Frenzy",
        );
        let e2 = mk_entry(
            &save_dir,
            "2026-11-29",
            "whisphere_web_2.json",
            "Whisphere Viscose Easier",
        );

        let r1 = AiCoachSessionReport {
            schema_version: "3.0".to_string(),
            session_meta: SessionMeta {
                scenario_name: "Tile Frenzy".to_string(),
                timestamp_utc: "2026-11-29T05:10:00Z".to_string(),
                duration_sec: 60.0,
                fov_horizontal: 103.0,
                integrity_check: IntegrityCheck {
                    perf_file_matched: true,
                    official_shots_fired: 100,
                    telemetry_shots_fired: 100,
                    official_shots_hit: 93,
                    telemetry_shots_hit: 93,
                    official_score: 93.1,
                    ..Default::default()
                },
                sensitivity: Some(SensitivityMeta {
                    dpi: 1600,
                    horizontal_sens: 0.45,
                    sens_scale: "valorant".to_string(),
                    cm_per_360: 45.36,
                    source: "manual_settings".to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            overall_summary: OverallSummary {
                accuracy_pct: 93.0,
                kills_total: 93,
                avg_ttk_ms: 276.0,
                median_ttk_ms: 270.0,
                p90_ttk_ms: 340.0,
            },
            accuracy_heatmap: AccuracyHeatmap {
                coordinate_system: "view_aligned_target_plane_normalized_uv".to_string(),
                ..Default::default()
            },
            ..Default::default()
        };
        let r2 = AiCoachSessionReport {
            schema_version: "3.0".to_string(),
            session_meta: SessionMeta {
                scenario_name: "Whisphere Viscose Easier".to_string(),
                timestamp_utc: "2026-11-29T05:20:00Z".to_string(),
                duration_sec: 60.0,
                fov_horizontal: 103.0,
                integrity_check: IntegrityCheck {
                    perf_file_matched: true,
                    official_score: 13200.0,
                    ..Default::default()
                },
                ..Default::default()
            },
            overall_summary: OverallSummary {
                accuracy_pct: 44.5,
                kills_total: 0,
                ..Default::default()
            },
            accuracy_heatmap: AccuracyHeatmap {
                coordinate_system: "view_aligned_target_plane_normalized_uv".to_string(),
                ..Default::default()
            },
            tracking_analysis: TrackingAnalysis {
                applicable: true,
                velocity_gain_mean: 1.08,
                velocity_gain_p25_p75: Some([0.92, 1.24]),
                reversal_reaction_latency_ms_avg: 122.0,
                steady_state_rmse_deg: 2.75,
                time_on_target_pct: 44.5,
                ..Default::default()
            },
            is_beam_tracking_session: true,
            ..Default::default()
        };

        fs::write(&e1.path, serde_json::to_string_pretty(&r1).unwrap()).unwrap();
        fs::write(&e2.path, serde_json::to_string_pretty(&r2).unwrap()).unwrap();

        let entries = [&e1, &e2];
        for fmt in WebAiExportFormat::ALL {
            let res = export_sessions_for_web_ai(&save_dir, &entries, fmt, UiLang::Zh)
                .expect("网页端 AI 导出应成功");
            assert_eq!(res.exported_count, 2);
            assert_eq!(res.skipped_count, 0);
            assert!(res.output_file.is_file());
            assert_eq!(
                res.output_file.extension().and_then(|s| s.to_str()),
                Some(fmt.extension())
            );

            let content = fs::read_to_string(&res.output_file).unwrap();
            assert!(content.contains("Tile Frenzy"));
            assert!(content.contains("Whisphere Viscose Easier"));

            match fmt {
                WebAiExportFormat::MarkdownPrompt | WebAiExportFormat::TxtSummary => {
                    assert!(content.contains("45.36 cm/360"));
                    assert!(content.contains("On-Target 44.5%"));
                }
                WebAiExportFormat::CombinedJson => {
                    let parsed: Value = serde_json::from_str(&content).unwrap();
                    assert_eq!(parsed["session_count"], 2);
                    assert_eq!(parsed["objective_only"], true);
                    assert_eq!(parsed["replay_detail_tier"], "L2");
                    assert_eq!(parsed["sessions"].as_array().unwrap().len(), 2);
                }
                WebAiExportFormat::CsvSummary => {
                    assert!(content.starts_with('\u{FEFF}'));
                    let non_empty_lines: Vec<&str> = content.lines().collect();
                    assert_eq!(non_empty_lines.len(), 3);
                }
            }

            for forbidden in [
                "overall_score",
                "overall_grade",
                "tension_index",
                "segment_tension",
                "score_items",
                "coach_feedback",
                "recommended_sens",
                "next_session_goal",
                "local_insights",
            ] {
                assert!(
                    !content.contains(forbidden),
                    "网页端导出 {:?} 不得包含主观评分字段: {}",
                    fmt,
                    forbidden
                );
            }
        }

        // 验证不会误改动本地 Agent 的 state/coach_state.json
        assert!(!ai_coach_dir_for_save_dir(&save_dir)
            .join("state")
            .join("coach_state.json")
            .exists());

        let _ = fs::remove_dir_all(&save_dir);
    }

    /// 回归：AI 教练双栏页面在宽屏与窄屏、中英文下均应正常渲染且不崩溃；
    /// 按 Escape 不退出主页面；点击左侧对局行主体区域应切换选中状态。
    #[test]
    fn ai_coach_page_renders_sidebar_and_workspace_and_toggles_selection() {
        let save_dir = temp_dir_for_test("ai_coach_page_layout");
        let e1 = mk_entry(&save_dir, "2026-12-01", "page_1.json", "1wall 6targets small");
        let sessions = vec![e1];

        for (lang, width, height) in [
            (UiLang::Zh, 1360.0, 840.0),
            (UiLang::En, 960.0, 680.0),
        ] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let mut page = CoachExportPage::default();
            let screen = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height));
            let mut action = CoachPageAction::None;
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    action = page.render_page(ctx, lang, &save_dir, &sessions);
                },
            );
            assert_eq!(action, CoachPageAction::None);
            assert!(!out.shapes.is_empty());
        }

        // 验证无子弹窗时按 Escape 不会关闭主页面，且点击行主体区域会切换勾选状态
        let ctx = egui::Context::default();
        let mut page = CoachExportPage::default();
        let screen = egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(1360.0, 840.0));
        for _ in 0..2 {
            let mut raw = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            raw.events.push(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            });
            let mut action = CoachPageAction::None;
            let _ = ctx.run(raw, |ctx| {
                action = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
            });
            assert_eq!(action, CoachPageAction::None);
        }

        let body_center = page
            .last_row_body_rect
            .expect("左侧对局卡片应记录行主体可点击区域")
            .center();
        let mut raw_press = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_press.events.push(egui::Event::PointerMoved(body_center));
        raw_press.events.push(egui::Event::PointerButton {
            pos: body_center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        let _ = ctx.run(raw_press, |ctx| {
            let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });

        let mut raw_release = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_release
            .events
            .push(egui::Event::PointerMoved(body_center));
        raw_release.events.push(egui::Event::PointerButton {
            pos: body_center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        let _ = ctx.run(raw_release, |ctx| {
            let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });
        assert_eq!(
            page.selected_keys.len(),
            1,
            "点击左侧对局行主体应选中该局"
        );

        let _ = fs::remove_dir_all(&save_dir);
    }

    /// 回归（P0）：二级说明弹窗打开时，遮罩必须夹在主页面与说明面板之间；
    /// 点击说明面板外空白只关闭说明层，不触发主页面跳转。
    #[test]
    fn help_modal_backdrop_stays_between_main_dialog_and_help_window() {
        let ctx = egui::Context::default();
        let save_dir = temp_dir_for_test("help_modal_layer_order");
        let mut page = CoachExportPage {
            active_help_topic: Some(CoachHelpTopic::LocalAgent),
            ..Default::default()
        };
        let sessions: Vec<SessionSummaryEntry> = Vec::new();
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1360.0, 840.0));

        // 第 1 帧：渲染双栏主页面 + 二级说明弹窗
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
            },
        );

        // 第 2 帧：在说明面板外部（例如 (220, 220)）按下鼠标左键
        let outside_help_pos = egui::pos2(220.0, 220.0);
        let mut raw_press = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_press
            .events
            .push(egui::Event::PointerMoved(outside_help_pos));
        raw_press.events.push(egui::Event::PointerButton {
            pos: outside_help_pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        let _ = ctx.run(raw_press, |ctx| {
            let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });

        // 断言 1：屏幕中心最顶层必须是 Tooltip 二级说明面板
        assert_eq!(
            ctx.layer_id_at(screen.center()),
            Some(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::new("ai_coach_help_window")
            )),
            "二级说明弹窗中心必须始终是 Order::Tooltip 的 ai_coach_help_window"
        );

        // 第 3 帧：松开左键完成点击，仅关闭二级说明弹窗
        let mut raw_release = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_release.events.push(egui::Event::PointerButton {
            pos: outside_help_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        let mut action_f3 = CoachPageAction::None;
        let _ = ctx.run(raw_release, |ctx| {
            action_f3 = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });
        assert_eq!(
            action_f3,
            CoachPageAction::None,
            "二级说明弹窗打开时点击外部，只应关闭二级说明弹窗"
        );
        assert!(
            page.active_help_topic.is_none(),
            "点击二级说明遮罩后 active_help_topic 应复位为 None"
        );

        let _ = fs::remove_dir_all(&save_dir);
    }

    /// 回归（P0）：三档二次确认框必须是 `Order::Tooltip`，其 Foreground 遮罩压在主页面之上；
    /// 点击确认框外遮罩只关闭确认框，不触发主页面跳转。
    #[test]
    fn tier3_confirm_backdrop_sits_above_main_overlay_and_only_closes_itself() {
        let ctx = egui::Context::default();
        let save_dir = temp_dir_for_test("tier3_confirm_layer");
        let mut page = CoachExportPage {
            pending_tier3_confirm: Some(Tier3ConfirmState {
                session_key: "2026-11-30/VT_Pasu_Novice_S5_1796017833.json".to_string(),
                scenario_name: "VT Pasu Novice S5".to_string(),
                date_label: "2026-11-30 18:02".to_string(),
                duration_sec: 60.0,
                is_beam_or_tracking: false,
                has_replay_sidecar: true,
                replay_frame_count: 6757,
                target_count: 12,
                shot_event_count: 113,
                est_tier1_tokens: 1050,
                est_tier2_tokens: 5436,
                est_tier3_tokens: 12936,
                est_raw_125hz_tokens: 212498,
            }),
            ..Default::default()
        };
        let sessions: Vec<SessionSummaryEntry> = Vec::new();
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1360.0, 840.0));

        // 第 1 帧：双栏主页面 + 三档确认框同时渲染
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
            },
        );

        // 断言 1：屏幕中心最顶层必须是 Tooltip 三档确认框
        assert_eq!(
            ctx.layer_id_at(screen.center()),
            Some(egui::LayerId::new(
                egui::Order::Tooltip,
                egui::Id::new("ai_coach_tier3_confirm_window")
            )),
            "三档确认框中心必须始终是 Order::Tooltip 的 ai_coach_tier3_confirm_window"
        );
        // 断言 2：确认框外空白由 Foreground 三档遮罩拦截，不会穿透到底层 SidePanel/CentralPanel
        let outside = egui::pos2(10.0, 10.0);
        assert_eq!(
            ctx.layer_id_at(outside),
            Some(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("ai_coach_tier3_confirm_backdrop")
            )),
            "确认框外空白应由 Foreground 的三档遮罩拦截"
        );

        // 第 2/3 帧：在确认框外按下并松开左键，只关闭确认框
        let mut raw_press = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_press
            .events
            .push(egui::Event::PointerMoved(outside));
        raw_press.events.push(egui::Event::PointerButton {
            pos: outside,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        let _ = ctx.run(raw_press, |ctx| {
            let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });

        let mut raw_release = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_release.events.push(egui::Event::PointerButton {
            pos: outside,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        let mut action = CoachPageAction::None;
        let _ = ctx.run(raw_release, |ctx| {
            action = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });
        assert_eq!(
            action,
            CoachPageAction::None,
            "点击三档确认遮罩不应触发主页面跳转"
        );
        assert!(
            page.pending_tier3_confirm.is_none(),
            "点击三档确认遮罩后应复位 pending_tier3_confirm"
        );

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn tier3_exports_only_validated_replay_fields_from_the_same_session() {
        use crate::types::ReplayFrameTuple;
        let tmp = crate::temp_util::StagingTempDir::with_prefix("kw-replay-conflict-").unwrap();
        let entry = mk_entry(tmp.path(), "2026-11-28", "run.json", "Demo");
        let source = entry.path.with_extension("replay.json");
        let export = || {
            export_sessions_to_ai_coach_with_tier(
                tmp.path(),
                &[&entry],
                AiReplayDetailTier::Tier3FullTrajectory,
                UiLang::Zh,
            )
            .unwrap()
            .target_dir
        };
        // 旧报告未声明 replay_file，仍可识别同局的合法同名回放。
        let replay = SessionReplayData {
            scenario_name: entry.scenario_name.clone(),
            session_start_utc_ms: crate::gui::data::parse_timestamp_utc_to_epoch_ms(&entry.timestamp_utc)
                .unwrap() as i64,
            duration_ms: 60_000,
            frames: vec![
                ReplayFrameTuple(0, 0, 0, 0, vec![], vec![]),
                ReplayFrameTuple(60_000, 0, 0, 0, vec![], vec![]),
            ],
            ..Default::default()
        };
        let mut data = serde_json::to_value(&replay).unwrap();
        data["personal_notes"] = Value::from("not part of the replay");
        fs::write(&source, serde_json::to_vec(&data).unwrap()).unwrap();
        let exported = export().join(canonical_session_key(&entry));
        let sidecar = exported.with_extension("replay.json");
        let read = |path: &Path| serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap();
        assert_eq!(read(&sidecar), serde_json::to_value(&replay).unwrap());
        assert_eq!(read(&exported)["replay_file"], "run.replay.json");

        // 主报告旁有同名文件不代表它属于该局。重导出也必须清掉旧副本和账本引用。
        let mut other = data.clone();
        other["session_start_utc_ms"] = Value::from(replay.session_start_utc_ms + 60_000);
        data["scenario_name"] = Value::from("Other");
        for conflict in [serde_json::json!({"my_notes":"private"}), other, data] {
            fs::write(&source, serde_json::to_vec(&conflict).unwrap()).unwrap();
            assert!(!estimate_session_tier_tokens(&entry).has_replay_sidecar);
            let root = export();
            assert!(!sidecar.exists());
            assert!(read(&exported).get("replay_file").is_none());
            assert!(!fs::read_to_string(root.join("manifest.json"))
                .unwrap()
                .contains("run.replay.json"));
            assert_eq!(read(&source), conflict);
        }
    }

    #[test]
    fn test_export_copies_companion_replay_sidecar_and_generates_three_tiers() {
        use crate::types::{
            ReplayCombatEvent, ReplayFrameTuple, ReplayTargetMeta, SessionReplayData,
            ShotEventRecord, REPLAY_SCHEMA_VERSION,
        };

        let save_dir = temp_dir_for_test("replay_sidecar_tiers");
        let entry = mk_entry(
            &save_dir,
            "2026-11-30",
            "pasu_tier_test.json",
            "VT Pasu Novice S5",
        );

        let mut shots = Vec::new();
        for i in 1..=20 {
            shots.push(ShotEventRecord {
                shot_id: i,
                t_ms: i as f64 * 500.0,
                is_hit: i % 3 != 0,
                u_norm: if i % 3 == 0 { 1.25 } else { 0.25 },
                v_norm: -0.15,
                r_norm: if i % 3 == 0 { 1.26 } else { 0.29 },
                target_dist_cm: 2400.0,
                target_radius_cm: 60.0,
                flick_angle_deg: 6.5,
                direction_sector: "NE".to_string(),
                ttfm_ms: 140.0,
                primary_flick_ms: 180.0,
                micro_corr_ms: 55.0,
                trigger_delay_ms: 35.0,
                landing_type: if i % 3 == 0 {
                    "OVERSHOOT".to_string()
                } else {
                    "ON_TARGET".to_string()
                },
                landing_ratio: 1.15,
                path_eff: 0.91,
                pre_click_drift_norm: 0.08,
                ..Default::default()
            });
        }

        let report = AiCoachSessionReport {
            schema_version: "1.0.0".to_string(),
            session_meta: crate::types::SessionMeta {
                scenario_name: "VT Pasu Novice S5".to_string(),
                timestamp_utc: "2026-11-30T10:00:00Z".to_string(),
                duration_sec: 10.0,
                fov_horizontal: 103.0,
                ..Default::default()
            },
            shot_events: shots,
            replay_file: Some("pasu_tier_test.replay.json".to_string()),
            ..Default::default()
        };
        fs::write(&entry.path, serde_json::to_string_pretty(&report).unwrap()).unwrap();

        // 写入同目录 125Hz .replay.json 侧车
        let mut rep_frames = Vec::new();
        for i in 0..1250 {
            rep_frames.push(ReplayFrameTuple(
                if i == 0 { 0 } else { 8 },
                0,
                (i as i16 % 400) - 200,
                1,
                if i == 0 { vec![1] } else { vec![] },
                vec![],
            ));
        }
        let rep_data = SessionReplayData {
            source_start_ms: None,
            replay_version: REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: "VT Pasu Novice S5".to_string(),
            session_start_utc_ms: crate::gui::data::parse_timestamp_utc_to_epoch_ms(
                &report.session_meta.timestamp_utc,
            ).unwrap() as i64,
            duration_ms: 10_000,
            base_interval_ms: 8,
            cam_origin_cm: [0, 0, 100],
            cam_keys: vec![(0, [0, 0, 100])],
            target_catalog: vec![ReplayTargetMeta {
                target_uid: 1,
                collider_kind: 0,
                radius_cm: 60.0,
                half_height_cm: 60.0,
                anchor_pos_cm: [2000, 0, 100],
            }],
            frames: rep_frames,
            events: vec![ReplayCombatEvent {
                t_offset_ms: 1500,
                event_kind: 0,
                target_uid: 1,
                plane_du_mm: 750,
                plane_dv_mm: -120,
                pitch_centi_deg: 0,
                yaw_centi_deg: 120,
            }],
            is_truncated_window: false,
            map_boxes: Vec::new(),
        };
        let sidecar_path = entry.path.parent().unwrap().join("pasu_tier_test.replay.json");
        fs::write(&sidecar_path, serde_json::to_string(&rep_data).unwrap()).unwrap();

        let orig_json_len = fs::metadata(&entry.path).unwrap().len() as usize;
        let exported_json_path = ai_coach_dir_for_save_dir(&save_dir)
            .join("exported_sessions")
            .join("2026-11-30")
            .join("pasu_tier_test.json");
        let copied_sidecar = ai_coach_dir_for_save_dir(&save_dir)
            .join("exported_sessions")
            .join("2026-11-30")
            .join("pasu_tier_test.replay.json");
        let manifest_path = ai_coach_dir_for_save_dir(&save_dir)
            .join("exported_sessions")
            .join("manifest.json");

        // 1a. 本地 Agent L1：剥离 shot_events，不嵌入 replay_ai_digest，不拷贝 .replay.json
        let res_a1 = export_sessions_to_ai_coach_with_tier(
            &save_dir,
            &[&entry],
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap();
        assert_eq!(res_a1.exported_count, 1);
        assert!(!copied_sidecar.is_file(), "L1 不应拷贝 .replay.json 侧车");
        let j_a1: Value = serde_json::from_str(&fs::read_to_string(&exported_json_path).unwrap()).unwrap();
        assert_eq!(j_a1["export_replay_tier"], "L1");
        assert!(j_a1.get("shot_events").is_none());
        assert!(j_a1.get("shot_events_compact_csv").is_none());
        assert!(j_a1.get("replay_ai_digest").is_none());
        let mf_a1 = fs::read_to_string(&manifest_path).unwrap();
        assert!(mf_a1.contains("\"replay_tier\": \"L1\""));

        // 1b. 本地 Agent L2（默认推荐）：紧凑 CSV + 350ms 微回放，不拷贝数百 KB 原始 .replay.json，且体积显著小于原 JSON
        let res_a2 = export_sessions_to_ai_coach(&save_dir, &[&entry]).unwrap();
        assert_eq!(res_a2.exported_count, 1);
        assert!(!copied_sidecar.is_file(), "L2 不应拷贝原始 .replay.json 侧车");
        let raw_a2 = fs::read_to_string(&exported_json_path).unwrap();
        assert!(
            raw_a2.len() < orig_json_len,
            "L2 瘦身 JSON ({}) 应显著小于原始 JSON ({})",
            raw_a2.len(),
            orig_json_len
        );
        let j_a2: Value = serde_json::from_str(&raw_a2).unwrap();
        assert_eq!(j_a2["export_replay_tier"], "L2");
        assert!(j_a2.get("shot_events").is_none());
        let csv_a2 = j_a2["shot_events_compact_csv"].as_str().unwrap();
        assert!(csv_a2.contains("id,t_s,hit,u_r,v_r"));
        let dig_a2 = j_a2["replay_ai_digest"].as_str().unwrap();
        assert!(dig_a2.contains("Miss#1"));
        assert!(!dig_a2.contains("t_s,pitch_deg,yaw_deg,aim_spd_deg_s"));

        // 用同名目录模拟目的文件不可替换，不能覆盖已成功导出的 L2。
        fs::create_dir(&copied_sidecar).unwrap();
        let failure = export_sessions_to_ai_coach_with_tier(
            &save_dir, &[&entry], AiReplayDetailTier::Tier3FullTrajectory, UiLang::Zh,
        );
        assert!(matches!(failure, Err(msg) if msg.contains("L3 回放复制失败")));
        assert_eq!(fs::read_to_string(&exported_json_path).unwrap(), raw_a2);
        assert!(fs::read_to_string(&manifest_path).unwrap().contains("\"replay_tier\": \"L2\""));
        fs::remove_dir(&copied_sidecar).unwrap();

        // 1c. 本地 Agent L3：嵌入 10Hz 全程轨迹并同步拷贝 .replay.json，且不把 .replay.json 误识别为第二局
        let res_a3 = export_sessions_to_ai_coach_with_tier(
            &save_dir,
            &[&entry],
            AiReplayDetailTier::Tier3FullTrajectory,
            UiLang::Zh,
        )
        .unwrap();
        assert_eq!(res_a3.exported_count, 1);
        assert!(copied_sidecar.is_file(), "L3 导出应同步拷贝 .replay.json 侧车");
        let j_a3: Value = serde_json::from_str(&fs::read_to_string(&exported_json_path).unwrap()).unwrap();
        assert_eq!(j_a3["export_replay_tier"], "L3");
        assert!(j_a3["replay_ai_digest"]
            .as_str()
            .unwrap()
            .contains("t_s,pitch_deg,yaw_deg,aim_spd_deg_s"));
        let mf_a3 = fs::read_to_string(&manifest_path).unwrap();
        assert!(mf_a3.contains("\"replay_rel_path\""));
        assert!(mf_a3.contains("\"replay_tier\": \"L3\""));
        let reloaded_state = load_coach_state(&ai_coach_dir_for_save_dir(&save_dir));
        assert_eq!(
            reloaded_state.exported.len(),
            1,
            "扫描 exported_sessions 时不得将 .replay.json 误识别为第二局会话"
        );

        // 1d. 降档回 L1 重新导出时应自动清理旧 L3 侧车，且原始 sessions/ 文件丝毫未变
        let _ = export_sessions_to_ai_coach_with_tier(
            &save_dir,
            &[&entry],
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap();
        assert!(!copied_sidecar.is_file(), "降档导出 L1 后应清理残留的旧 .replay.json");
        assert!(sidecar_path.is_file(), "原始 sessions/ 下的 .replay.json 必须保持原样");
        let orig_after: Value = serde_json::from_str(&fs::read_to_string(&entry.path).unwrap()).unwrap();
        assert_eq!(orig_after["shot_events"].as_array().unwrap().len(), 20);

        // 2. 验证三档导出与 Token 递进关系：L1 < L2 < L3，且 L2 包含 350ms 微回放、L3 包含 10Hz 全程轨迹
        let r_l1 = export_sessions_for_web_ai_with_tier(
            &save_dir,
            &[&entry],
            WebAiExportFormat::MarkdownPrompt,
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap();
        let r_l2 = export_sessions_for_web_ai_with_tier(
            &save_dir,
            &[&entry],
            WebAiExportFormat::MarkdownPrompt,
            AiReplayDetailTier::Tier2KeyReplay,
            UiLang::Zh,
        )
        .unwrap();
        let r_l3 = export_sessions_for_web_ai_with_tier(
            &save_dir,
            &[&entry],
            WebAiExportFormat::MarkdownPrompt,
            AiReplayDetailTier::Tier3FullTrajectory,
            UiLang::Zh,
        )
        .unwrap();

        let s_l1 = fs::read_to_string(&r_l1.output_file).unwrap();
        let s_l2 = fs::read_to_string(&r_l2.output_file).unwrap();
        let s_l3 = fs::read_to_string(&r_l3.output_file).unwrap();

        assert!(s_l1.len() < s_l2.len(), "L1 体积应显著小于 L2");
        assert!(s_l2.len() < s_l3.len(), "L2 体积应显著小于 L3");
        assert!(!s_l1.contains("Miss#1"));
        assert!(s_l2.contains("Miss#1"));
        assert!(s_l2.contains("id,t_s,hit,u_r,v_r"));
        assert!(!s_l2.contains("t_s,pitch_deg,yaw_deg,aim_spd_deg_s"));
        assert!(s_l3.contains("t_s,pitch_deg,yaw_deg,aim_spd_deg_s"));

        let est = estimate_session_tier_tokens(&entry);
        assert!(est.has_replay_sidecar);
        assert!(est.est_tier1_tokens < est.est_tier2_tokens);
        assert!(est.est_tier2_tokens < est.est_tier3_tokens);

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn test_token_formatting_and_batch_estimation_and_hover_hints() {
        assert_eq!(format_token_count(0), "0");
        assert_eq!(format_token_count(950), "950");
        assert_eq!(format_token_count(1050), "1,050");
        assert_eq!(format_token_count(212498), "212,498");

        let save_dir = temp_dir_for_test("batch_token_est");
        let e1 = mk_entry(&save_dir, "2026-11-30", "est_1.json", "1wall 6targets small");
        let e2 = mk_entry(&save_dir, "2026-11-30", "est_2.json", "VT Pasu Novice S5");
        let refs = [&e1, &e2];

        assert_eq!(
            estimate_batch_export_tokens(&[], AiReplayDetailTier::Tier2KeyReplay, None),
            0
        );

        let t1_agent = estimate_batch_export_tokens(&refs, AiReplayDetailTier::Tier1Summary, None);
        let t2_agent =
            estimate_batch_export_tokens(&refs, AiReplayDetailTier::Tier2KeyReplay, None);
        let t3_agent =
            estimate_batch_export_tokens(&refs, AiReplayDetailTier::Tier3FullTrajectory, None);
        let t2_web_md = estimate_batch_export_tokens(
            &refs,
            AiReplayDetailTier::Tier2KeyReplay,
            Some(WebAiExportFormat::MarkdownPrompt),
        );
        let t2_web_csv = estimate_batch_export_tokens(
            &refs,
            AiReplayDetailTier::Tier2KeyReplay,
            Some(WebAiExportFormat::CsvSummary),
        );

        assert!(t1_agent < t2_agent, "L1 Token 应显著低于 L2");
        assert!(t2_agent < t3_agent, "L2 Token 应显著低于 L3");
        assert!(t2_web_md > t2_agent, "网页端 Markdown 应包含提示词开销");
        assert!(t2_web_csv < t1_agent, "纯表格 CSV 应比 L1 更省");

        for tier in AiReplayDetailTier::BATCH_TIERS {
            let zh = tier.hover_detail_i18n(UiLang::Zh);
            let en = tier.hover_detail_i18n(UiLang::En);
            assert!(zh.contains("Token") && zh.contains("会发送"));
            assert!(en.contains("Token") && en.contains("Sends"));
        }
        assert!(
            AiReplayDetailTier::Tier2KeyReplay
                .label_i18n(UiLang::Zh)
                .contains("推荐")
        );

        let _ = fs::remove_dir_all(&save_dir);
    }

    /// 回归：行内「导出完整回放」按钮不能被整行点击勾选吞掉，点击按钮中心应弹出三档确认弹窗且不误勾选该行
    #[test]
    fn row_full_replay_button_click_opens_tier3_confirm_modal() {
        let ctx = egui::Context::default();
        let save_dir = temp_dir_for_test("row_full_replay_click");
        let e1 = mk_entry(&save_dir, "2026-12-01", "row_btn_1.json", "1wall 6targets small");
        let sessions = vec![e1];
        let mut page = CoachExportPage::default();
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1360.0, 840.0));

        // 第 1 帧：渲染列表，记录「导出完整回放」按钮屏幕坐标
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
            },
        );
        // egui SidePanel/Frame 首帧可能仍在收敛布局，补跑一帧确保坐标稳定
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
            },
        );
        let btn_center = page
            .last_full_replay_btn_rect
            .expect("列表行应渲染并记录「导出完整回放」按钮区域")
            .center();

        // 第 2/3 帧：向按钮中心发送左键按下与松开
        let mut raw_press = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_press.events.push(egui::Event::PointerMoved(btn_center));
        raw_press.events.push(egui::Event::PointerButton {
            pos: btn_center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        let _ = ctx.run(raw_press, |ctx| {
            let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });

        let mut raw_release = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_release.events.push(egui::Event::PointerMoved(btn_center));
        raw_release.events.push(egui::Event::PointerButton {
            pos: btn_center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        let _ = ctx.run(raw_release, |ctx| {
            let _ = page.render_page(ctx, UiLang::Zh, &save_dir, &sessions);
        });

        assert!(
            page.pending_tier3_confirm.is_some(),
            "点击行内「导出完整回放」按钮应弹出确认弹窗"
        );
        assert!(
            page.selected_keys.is_empty(),
            "点击行内「导出完整回放」按钮不应误勾选该行"
        );

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn test_load_and_export_preserves_active_prescription() {
        let dir = std::env::temp_dir().join(format!(
            "kovaaks_rx_preserve_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let coach_dir = dir.join("ai coach");
        let state_dir = coach_dir.join("state");
        fs::create_dir_all(&state_dir).unwrap();
        let state_json = r#"{
  "schema_version": 1,
  "updated_at": "2026-12-06T12:00:00Z",
  "exported": {},
  "analyzed": {},
  "active_prescription": {
    "prescription_id": "rx_20261206_120000",
    "created_at": "2026-12-06T12:00:00Z",
    "created_at_epoch_ms": 1796558400000,
    "playlist_name": "AI_Coach_Daily",
    "playlist_file_path": "D:/SteamLibrary/Playlists/AI_Coach_Daily.json",
    "diagnosis_focus": "压制早按抢射",
    "items": [
      {
        "scenario_name": "1w4ts reload",
        "target_runs": 3,
        "physics_tag": "Static Micro | Sphere R=3.5 | Speed=0 | 1-Hit",
        "target_metric_goal": "早按抢射率 < 20%",
        "action_cue": "进靶停稳再按左键"
      }
    ]
  }
}"#;
        fs::write(state_dir.join("coach_state.json"), state_json).unwrap();

        let loaded = load_coach_state(&coach_dir);
        let rx = loaded
            .active_prescription
            .as_ref()
            .expect("should parse active_prescription");
        assert_eq!(rx.playlist_name, "AI_Coach_Daily");
        assert_eq!(rx.items.len(), 1);
        assert_eq!(rx.items[0].target_runs, 3);

        // 创建一条空对局导出并触发 state 写回，验证不会丢弃 active_prescription
        let session_path = dir.join("sample_session.json");
        let sample_report = AiCoachSessionReport::default();
        fs::write(
            &session_path,
            serde_json::to_string(&sample_report).unwrap(),
        )
        .unwrap();
        let entry = SessionSummaryEntry {
            path: session_path,
            file_name: "sample_session.json".into(),
            scenario_name: "1w4ts reload".into(),
            scenario_hash: "h".into(),
            timestamp_utc: "2026-12-06T12:10:00Z".into(),
            epoch_ms: 1_796_559_000_000,
            date_label: "2026-12-06 12:10".into(),
            date_day: "2026-12-06".into(),
            category: ScenarioCategory::Static,
            coordinate_system: "view_aligned_target_plane_normalized_uv".into(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: false,
            official_score: 100.0,
            accuracy_pct: 90.0,
            kills_total: 80,
            avg_ttk_ms: 600.0,
            on_target_initial_pct: 60.0,
            overshoot_pct: 15.0,
            ldlj: -14.0,
            path_eff_pct: 88.0,
            max_on_target_streak_ms: 0.0,
            modified_epoch_secs: 1_796_559_000,
            duration_sec: 60.0,
            cm_per_360: Some(35.0),
        };
        let _ = export_sessions_to_ai_coach_with_tier(
            &dir,
            &[&entry],
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap();

        let reloaded = load_coach_state(&coach_dir);
        assert_eq!(reloaded.active_prescription.as_ref(), Some(rx));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn web_export_keeps_discrete_clicks_and_distinguishes_beam_switching() {
        let dir = temp_dir_for_test("mixed");
        let entry = mk_entry(&dir, "2026-12-01", "pasu.json", "Pasu");
        let mut report: AiCoachSessionReport =
            serde_json::from_slice(&fs::read(&entry.path).unwrap()).unwrap();
        report.tracking_analysis.applicable = true;
        report.tracking_analysis.time_on_target_pct = 64.0;
        report.shot_events.push(Default::default());
        report.flick_kinetics.total_flicks_analyzed = 1;
        report
            .flick_kinetics
            .initial_landing_classification_pct
            .on_target_initial = 73.0;
        report.reaction_time_funnel_ms.total_ttfs_avg = 412.0;
        let export = |r: &AiCoachSessionReport, fmt| {
            fs::write(&entry.path, serde_json::to_vec(r).unwrap()).unwrap();
            let result = export_sessions_for_web_ai(&dir, &[&entry], fmt, UiLang::En).unwrap();
            fs::read_to_string(result.output_file).unwrap()
        };
        let click = export(&report, WebAiExportFormat::MarkdownPrompt);
        assert!(click.contains("Initial On-Target 73.0%"));
        assert!(click.contains("TTFS 412ms"));
        assert!(click.contains("On-Target 64.0%"));
        assert!(!click.contains("Velocity Gain 0.000"));
        assert!(!click.contains("Reversal Latency 0.0ms"));
        report.is_beam_tracking_session = true;
        report.shot_events.clear();
        report.tracking_analysis.applicable = false;
        let beam = export(&report, WebAiExportFormat::TxtSummary);
        assert!(beam.contains("Beam Switching"));
        assert!(!beam.contains("- Flick & Reaction:"));
        assert!(!beam.contains("- Tracking:"));
        let csv = export(&report, WebAiExportFormat::CsvSummary);
        let mut rows = csv.lines();
        let fields: BTreeMap<_, _> = rows
            .next()
            .unwrap()
            .split(',')
            .zip(rows.next().unwrap().split(','))
            .collect();
        for field in [
            "ttfm_ms",
            "on_target_initial_pct",
            "velocity_gain_mean",
            "pre_click_12ms_drift_norm",
        ] {
            assert_eq!(fields[field], "");
        }
        // 旧版光束转火没有显式标记，只能在瘦身前凭逐 tick 证据判型。
        report.is_beam_tracking_session = false;
        report.shot_events = vec![
            crate::types::ShotEventRecord {
                ttfm_ms: 17.0,
                ..Default::default()
            };
            300
        ];
        let json = export(&report, WebAiExportFormat::CombinedJson);
        assert!(!json.contains("shot_events_compact_csv"));
        let summary: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(summary["sessions"][0]["is_beam_tracking_session"], true);
        assert!(!export(&report, WebAiExportFormat::MarkdownPrompt).contains("id,t_s,"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn prescription_counts_each_complete_run_once_in_chronological_order() {
        let dir = temp_dir_for_test("rx_repeat");
        let item = PrescribedScenarioItem {
            scenario_name: "Pasu".into(),
            target_runs: 2,
            ..Default::default()
        };
        let rx = AiTrainingPrescription {
            items: vec![item.clone(), item],
            ..Default::default()
        };
        let mut sessions = Vec::new();
        for i in (0..4).rev() {
            let mut s = mk_entry(&dir, "2026-12-01", &format!("{i}.json"), "PASU");
            s.epoch_ms += i;
            s.official_score = i as f32;
            s.is_incomplete = i == 1;
            sessions.push(s);
        }
        let progress = evaluate_prescription_progress(&rx, &sessions);
        assert_eq!(progress[0].completed_runs, 2);
        assert_eq!(progress[0].best_score, Some(2.0));
        assert_eq!(progress[1].completed_runs, 1);
        assert_eq!(progress[1].best_score, Some(3.0));
        assert!(!progress[1].is_done);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_evaluate_prescription_progress_time_window_and_counts() {
        let rx = AiTrainingPrescription {
            prescription_id: "rx_1".into(),
            created_at: "2026-12-06T12:00:00Z".into(),
            created_at_epoch_ms: 1_796_558_400_000,
            playlist_name: "AI_Coach_Daily".into(),
            items: vec![PrescribedScenarioItem {
                scenario_name: "1w4ts reload".into(),
                target_runs: 2,
                ..Default::default()
            }],
            ..Default::default()
        };
        let make_entry = |name: &str, scen: &str, epoch: u64, score: f32, acc: f32| SessionSummaryEntry {
            path: PathBuf::from(name),
            file_name: name.into(),
            scenario_name: scen.into(),
            scenario_hash: "h".into(),
            timestamp_utc: "2026-12-06T12:10:00Z".into(),
            epoch_ms: epoch,
            date_label: "2026-12-06 12:10".into(),
            date_day: "2026-12-06".into(),
            category: ScenarioCategory::Static,
            coordinate_system: "view_aligned_target_plane_normalized_uv".into(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: false,
            official_score: score,
            accuracy_pct: acc,
            kills_total: 80,
            avg_ttk_ms: 600.0,
            on_target_initial_pct: 60.0,
            overshoot_pct: 15.0,
            ldlj: -14.0,
            path_eff_pct: 88.0,
            max_on_target_streak_ms: 0.0,
            modified_epoch_secs: epoch / 1000,
            duration_sec: 60.0,
            cm_per_360: Some(35.0),
        };
        let mut synth = make_entry("synth.json", "1w4ts reload", 1_796_560_000_000, 120.0, 99.0);
        synth.is_synthetic = true;
        let old_run = make_entry("old.json", "1w4ts reload", 1_796_550_000_000, 130.0, 95.0);
        let r1 = make_entry("r1.json", "1w4ts Reload (Live Capture)", 1_796_559_000_000, 108.0, 88.0);
        let r2 = make_entry("r2.json", "1w4ts reload", 1_796_559_600_000, 114.0, 92.0);

        let prog = evaluate_prescription_progress(&rx, &[r2, r1, old_run, synth]);
        assert_eq!(prog.len(), 1);
        assert_eq!(prog[0].completed_runs, 2);
        assert!(prog[0].is_done);
        assert_eq!(prog[0].best_score, Some(114.0));
        assert!((prog[0].avg_accuracy_pct.unwrap() - 90.0).abs() < 1e-4);
        assert_eq!(prog[0].latest_session_path, Some(PathBuf::from("r2.json")));
    }

    #[test]
    fn test_prescription_card_renders_without_horizontal_overflow() {
        let rx = AiTrainingPrescription {
            prescription_id: "rx_1".into(),
            created_at: "2026-12-06T12:00:00Z".into(),
            created_at_epoch_ms: 1_796_558_400_000,
            playlist_name: "AI_Coach_Daily".into(),
            playlist_file_path: "D:/SteamLibrary/Playlists/AI_Coach_Daily.json".into(),
            diagnosis_focus: "压制早按抢射（准星进靶停稳再按左键）并改善右外缘视野初动".into(),
            items: vec![PrescribedScenarioItem {
                scenario_name: "1w4ts reload".into(),
                target_runs: 3,
                physics_tag: "Static Micro | Sphere R=3.5 | Speed=0 | 1-Hit | AccMult".into(),
                target_metric_goal: "早按抢射率 < 20%".into(),
                action_cue: "等准星确认进靶再按左键，宁慢 25ms 不抢射".into(),
            }],
        };
        for (lang, width) in [(UiLang::Zh, 1180.0), (UiLang::En, 740.0)] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 600.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let viewport = ui.max_rect();
                        let _ = render_active_prescription_card(ui, &rx, &[], lang);
                        assert!(
                            ui.min_rect().right() <= viewport.right() + 4.0,
                            "prescription card overflowed at width={width}"
                        );
                    });
                },
            );
            assert!(!out.shapes.is_empty());
        }
    }

    #[test]
    fn test_local_and_web_export_skip_incomplete_and_corrupted_sessions() {
        let dir = std::env::temp_dir().join("kovaaks_export_skip_bad_test");
        let _ = fs::remove_dir_all(&dir);
        let sessions_dir = dir.join("sessions").join("2026-12-06");
        fs::create_dir_all(&sessions_dir).unwrap();

        let mk_report = |incomplete: bool| {
            let mut r = AiCoachSessionReport {
                schema_version: "1.0.0".into(),
                ..Default::default()
            };
            r.session_meta.scenario_name = "1wall 6targets small".into();
            r.session_meta.timestamp_utc = "2026-12-06T12:00:00Z".into();
            r.session_meta.duration_sec = 60.0;
            r.session_meta.integrity_check = crate::types::IntegrityCheck {
                incomplete_frame_data: incomplete,
                perf_file_matched: true,
                official_shots_fired: 100,
                telemetry_shots_fired: if incomplete { 45 } else { 100 },
                official_shots_hit: 90,
                telemetry_shots_hit: if incomplete { 40 } else { 90 },
                official_score: 900.0,
                ..Default::default()
            };
            r.accuracy_heatmap.coordinate_system =
                "view_aligned_target_plane_normalized_uv".into();
            r
        };

        let good_path = sessions_dir.join("good.json");
        let inc_path = sessions_dir.join("incomplete.json");
        let bad_path = sessions_dir.join("corrupted.json");
        fs::write(&good_path, serde_json::to_string(&mk_report(false)).unwrap()).unwrap();
        fs::write(&inc_path, serde_json::to_string(&mk_report(true)).unwrap()).unwrap();
        fs::write(&bad_path, "{ \"schema_version\": \"1.0.0\", \"broken\": ").unwrap();

        let mk_entry = |p: PathBuf, name: &str, incomplete: bool| SessionSummaryEntry {
            path: p,
            file_name: name.into(),
            scenario_name: "1wall 6targets small".into(),
            scenario_hash: "h".into(),
            timestamp_utc: "2026-12-06T12:00:00Z".into(),
            epoch_ms: 1_796_558_400_000,
            date_label: "2026-12-06 12:00".into(),
            date_day: "2026-12-06".into(),
            category: ScenarioCategory::Static,
            coordinate_system: "view_aligned_target_plane_normalized_uv".into(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: incomplete,
            official_score: 900.0,
            accuracy_pct: 90.0,
            kills_total: 90,
            avg_ttk_ms: 500.0,
            on_target_initial_pct: 70.0,
            overshoot_pct: 10.0,
            ldlj: -4.0,
            path_eff_pct: 90.0,
            max_on_target_streak_ms: 0.0,
            modified_epoch_secs: 0,
            duration_sec: 60.0,
            cm_per_360: None,
        };

        let e_good = mk_entry(good_path, "good.json", false);
        let e_inc = mk_entry(inc_path, "incomplete.json", true);
        let e_bad = mk_entry(bad_path, "corrupted.json", false);

        // 本地 Agent 导出应只导出 good.json，跳过 incomplete 与 corrupted
        let res_local = export_sessions_to_ai_coach_with_tier(
            &dir,
            &[&e_good, &e_inc, &e_bad],
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap();
        assert_eq!(res_local.exported_count, 1);
        assert_eq!(res_local.skipped_count, 2);
        assert!(res_local.target_dir.join("2026-12-06").join("good.json").is_file());
        assert!(!res_local.target_dir.join("2026-12-06").join("corrupted.json").exists());

        // 网页端 CombinedJson 导出同样只包含 1 局且 JSON 合法
        let res_web = export_sessions_for_web_ai_with_tier(
            &dir,
            &[&e_good, &e_inc, &e_bad],
            WebAiExportFormat::CombinedJson,
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap();
        assert_eq!(res_web.exported_count, 1);
        assert_eq!(res_web.skipped_count, 2);
        let bundle: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&res_web.output_file).unwrap()).unwrap();
        assert_eq!(bundle["session_count"], 1);

        // 仅选损坏/不完整对局时应明确拦截报错
        let err = export_sessions_for_web_ai_with_tier(
            &dir,
            &[&e_inc, &e_bad],
            WebAiExportFormat::MarkdownPrompt,
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap_err();
        assert!(err.contains("不完整") || err.contains("损坏"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_beam_l2_digest_uses_na_and_handles_endpoint_kill_empty_proj_and_stale_cleanup() {
        let dir = std::env::temp_dir().join(format!(
            "kovaaks_beam_l2_fix_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let sessions_dir = dir.join("sessions").join("2026-12-06");
        fs::create_dir_all(&sessions_dir).unwrap();

        let mut rep = AiCoachSessionReport {
            schema_version: "1.0.0".to_string(),
            ..Default::default()
        };
        rep.session_meta.scenario_name = "Air CELESTIAL No UFO Medium".to_string();
        rep.session_meta.timestamp_utc = "2026-12-06T14:31:19Z".to_string();
        rep.session_meta.duration_sec = 4.0;
        rep.session_meta.integrity_check = crate::types::IntegrityCheck {
            incomplete_frame_data: false,
            perf_file_matched: true,
            official_shots_fired: 400,
            telemetry_shots_fired: 400,
            official_shots_hit: 200,
            telemetry_shots_hit: 200,
            official_score: 800.0,
            ..Default::default()
        };
        rep.overall_summary.accuracy_pct = 50.0;
        rep.overall_summary.kills_total = 1;
        rep.is_beam_tracking_session = true;
        rep.replay_file = Some("air_beam.replay.json".to_string());

        let rep_path = sessions_dir.join("air_beam.json");
        fs::write(&rep_path, serde_json::to_string(&rep).unwrap()).unwrap();

        // 构造无有效靶标投影（primary_uid = 0 且 target_catalog 为空）但终点 t=4000ms 有击杀的回放侧车
        let seq = SessionReplayData {
            source_start_ms: None,
            replay_version: crate::types::REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: "Air CELESTIAL No UFO Medium".to_string(),
            session_start_utc_ms: 1_796_567_479_000,
            duration_ms: 4_000,
            base_interval_ms: 8,
            cam_origin_cm: [0, 0, 100],
            cam_keys: vec![(0, [0, 0, 100])],
            target_catalog: vec![],
            frames: vec![
                crate::types::ReplayFrameTuple(0, 0, 0, 0, vec![], vec![]),
                crate::types::ReplayFrameTuple(2000, 0, 10, 0, vec![], vec![]),
                crate::types::ReplayFrameTuple(2000, 0, 20, 0, vec![], vec![]),
            ],
            events: vec![crate::types::ReplayCombatEvent {
                t_offset_ms: 4_000,
                event_kind: 2,
                target_uid: 1,
                plane_du_mm: 0,
                plane_dv_mm: 0,
                pitch_centi_deg: 0,
                yaw_centi_deg: 0,
            }],
            is_truncated_window: false,
            map_boxes: Vec::new(),
        };
        fs::write(
            sessions_dir.join("air_beam.replay.json"),
            serde_json::to_string(&seq).unwrap(),
        )
        .unwrap();

        let entry = SessionSummaryEntry {
            file_name: "air_beam.json".to_string(),
            path: rep_path.clone(),
            scenario_name: "Air CELESTIAL No UFO Medium".to_string(),
            scenario_hash: "h".to_string(),
            timestamp_utc: "2026-12-06T14:31:19Z".to_string(),
            epoch_ms: 1_796_567_479_000,
            date_label: "2026-12-06 14:31".to_string(),
            date_day: "2026-12-06".to_string(),
            category: ScenarioCategory::Tracking,
            coordinate_system: "view_aligned_target_plane_normalized_uv".to_string(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: false,
            accuracy_pct: 50.0,
            official_score: 800.0,
            kills_total: 1,
            avg_ttk_ms: 4000.0,
            on_target_initial_pct: 0.0,
            overshoot_pct: 0.0,
            ldlj: -14.0,
            path_eff_pct: 0.0,
            max_on_target_streak_ms: 500.0,
            modified_epoch_secs: 0,
            duration_sec: 4.0,
            cm_per_360: None,
        };

        let res = export_sessions_to_ai_coach_with_tier(
            &dir,
            &[&entry],
            AiReplayDetailTier::Tier2KeyReplay,
            UiLang::Zh,
        )
        .unwrap();
        assert_eq!(res.exported_count, 1);
        let exported_file = res.target_dir.join("2026-12-06").join("air_beam.json");
        let j: Value = serde_json::from_str(&fs::read_to_string(&exported_file).unwrap()).unwrap();
        // #11: L2 移除悬空 replay_file 并标明嵌入式摘要状态
        assert!(j.get("replay_file").is_none(), "L2 不应保留悬空 replay_file");
        assert_eq!(j["replay_digest_status"], "embedded");
        let digest = j["replay_ai_digest"].as_str().unwrap();
        // #1: 光束局分窗 hits/misses 必须输出 NA 而非 0,0
        assert!(digest.contains(",NA,NA"), "光束分窗应标 NA: {}", digest);
        assert!(!digest.contains(",0,0\n"), "光束分窗不得把未记录逐发输出为 0,0");
        // #8b: 最后一个 2s 窗口包含右端点 t=4000ms 的击杀
        assert!(digest.contains("2-4s,"), "应包含末窗 2-4s");
        assert!(digest.contains(",1,NA,NA"), "末窗应计入 t=4000ms 的击杀: {}", digest);
        // #15: 无有效投影时不得输出 0.0% 或 "All sampled frames stayed within <=1.05R"
        assert!(digest.contains(",NA,") , "无有效投影时在靶率应标 NA");
        assert!(!digest.contains("All sampled frames stayed within <=1.05R"));
        assert!(digest.contains("No valid target projections in sampled frames"));

        // #12: 当同一对局后续被判不完整重导时，应清理旧坏导出并从 manifest 移除
        rep.session_meta.integrity_check.telemetry_shots_fired = 399;
        fs::write(&rep_path, serde_json::to_string(&rep).unwrap()).unwrap();
        let mut entry_bad = entry.clone();
        entry_bad.is_incomplete = true;
        let _ = export_sessions_to_ai_coach_with_tier(
            &dir,
            &[&entry_bad],
            AiReplayDetailTier::Tier2KeyReplay,
            UiLang::Zh,
        );
        assert!(!exported_file.exists(), "被新规则拒绝的旧导出文件应被清理");
        let manifest_raw = fs::read_to_string(res.target_dir.join("manifest.json")).unwrap();
        assert!(!manifest_raw.contains("air_beam.json"), "manifest 应移除已失效的旧导出");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn refused_source_delete_preserves_replay_export_and_ledger() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("kw-delete-guard-").unwrap();
        let entry = mk_entry(dir.path(), "2026-12-06", "changed.json", "Demo");
        let replay = entry.path.with_extension("replay.json");
        fs::write(&replay, serde_json::to_vec(&SessionReplayData::default()).unwrap()).unwrap();
        let export = export_sessions_to_ai_coach(dir.path(), &[&entry]).unwrap();
        let exported = export.target_dir.join(canonical_session_key(&entry));
        let state = ai_coach_dir_for_save_dir(dir.path()).join("state/coach_state.json");
        let previous = fs::read(&state).unwrap();
        fs::write(&entry.path, r#"{"notes":"keep"}"#).unwrap();
        assert!(delete_sessions_from_ai_coach(dir.path(), &[&entry]).is_err());
        assert!(entry.path.is_file() && replay.is_file() && exported.is_file());
        assert_eq!(fs::read(state).unwrap(), previous);
    }

    #[test]
    fn delete_ignores_foreign_report_and_replay_references() {
        let dir = temp_dir_for_test("foreign_replay");
        let keep = mk_entry(&dir, "2026-12-06", "keep.json", "Keep");
        let replay = keep.path.with_extension("replay.json");
        fs::write(&replay, "{}").unwrap();
        for name in ["keep.json", "keep.replay.json"] {
            let entry = mk_entry(&dir, "2026-12-06", "delete.json", "Delete");
            let mut report: AiCoachSessionReport =
                serde_json::from_slice(&fs::read(&entry.path).unwrap()).unwrap();
            report.replay_file = Some(name.to_owned());
            fs::write(&entry.path, serde_json::to_vec(&report).unwrap()).unwrap();
            delete_sessions_from_ai_coach(&dir, &[&entry]).unwrap();
            assert!(keep.path.is_file() && replay.is_file());
            assert!(!entry.path.exists());
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn test_delete_sessions_from_ai_coach_removes_source_replay_and_exported_manifest_entries() {
        let save_dir = temp_dir_for_test("ai_coach_delete_sessions");
        let e1 = mk_entry(&save_dir, "2026-12-06", "del_run_1.json", "Air CELESTIAL No UFO Medium");
        let e2 = mk_entry(&save_dir, "2026-12-06", "keep_run_2.json", "Air CELESTIAL No UFO Medium");

        // 为 del_run_1 补充回放侧车，并先导出两局使 exported_sessions 与 manifest.json 均存在记录
        let sidecar1 = e1.path.parent().unwrap().join("del_run_1.replay.json");
        fs::write(&sidecar1, serde_json::to_vec(&SessionReplayData::default()).unwrap()).unwrap();
        let res_exp = export_sessions_to_ai_coach_with_tier(
            &save_dir,
            &[&e1, &e2],
            AiReplayDetailTier::Tier1Summary,
            UiLang::Zh,
        )
        .unwrap();
        assert_eq!(res_exp.exported_count, 2);

        let exported1 = res_exp.target_dir.join("2026-12-06").join("del_run_1.json");
        let exported2 = res_exp.target_dir.join("2026-12-06").join("keep_run_2.json");
        assert!(exported1.is_file());
        assert!(exported2.is_file());

        // 删除 e1 后应同时删除原始 JSON、.replay.json、exported 副本并更新 manifest/coach_state
        let del_res = delete_sessions_from_ai_coach(&save_dir, &[&e1]).unwrap();
        assert_eq!(del_res.deleted_sessions, 1);
        assert_eq!(del_res.deleted_files, 2);
        assert!(!e1.path.exists());
        assert!(!sidecar1.exists());
        assert!(!exported1.exists());
        assert!(e2.path.is_file());
        assert!(exported2.is_file());

        let manifest_raw = fs::read_to_string(res_exp.target_dir.join("manifest.json")).unwrap();
        assert!(!manifest_raw.contains("del_run_1.json"));
        assert!(manifest_raw.contains("keep_run_2.json"));

        // 再删除最后一局 e2 后，空的 sessions/2026-12-06 日期目录应被一并清理
        let del_res2 = delete_sessions_from_ai_coach(&save_dir, &[&e2]).unwrap();
        assert_eq!(del_res2.deleted_sessions, 1);
        assert!(!e2.path.exists());
        assert!(!save_dir.join("sessions").join("2026-12-06").exists());

        let _ = fs::remove_dir_all(&save_dir);
    }
}

#[cfg(test)]
mod audit_qa_probes {
    use super::*;

    /// QA-BUG-031：外部/本地 Agent 写入的 coach_state.json 中 active_prescription.created_at
    /// 为含多字节 UTF-8 的本地化日期且 created_at_epoch_ms 缺省 0 时，`&rx.created_at[..10]` 字节切片 panic。
    #[test]
    fn qa_bug_031_prescription_progress_must_not_slice_created_at_by_bytes() {
        let rx = AiTrainingPrescription {
            created_at: "2026年12月16日 10:00".to_string(),
            created_at_epoch_ms: 0,
            ..Default::default()
        };
        let res = std::panic::catch_unwind(|| evaluate_prescription_progress(&rx, &[]));
        println!("[QA-BUG-031] catch_unwind is_ok={}", res.is_ok());
        assert!(
            res.is_ok(),
            "非 ASCII created_at 触发 &created_at[..10] panic，Overview / AI Coach 页面帧更新崩溃"
        );
    }
}