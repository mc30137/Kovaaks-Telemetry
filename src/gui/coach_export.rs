//! AI Coach 对局导出管理、本地 Agent 分析状态追踪与分层导出弹窗（`src/gui/coach_export.rs`）。
//!
//! 职责：
//! 1. 读取 `<save_dir>/AI Coach/state/coach_state.json` 及 `exported_sessions/`，精确判定每局对局的三种状态：
//!    - `NotExported`：尚未导出至 `AI Coach/exported_sessions/`；
//!    - `Exported`：已导出（在列表中以青蓝色标记为「已导出」）；
//!    - `Analyzed`：已被本地 AI Agent 分析并回写状态（以翠绿色标记为「已分析」）。
//! 2. 支持勾选特定对局导出，以及**一键导出所有未导出且未被分析过的对局**，同步更新 `coach_state.json`
//!    与 `exported_sessions/manifest.json`，供本地 Agent 即开即读。
//! 3. 作为覆盖于主窗口之上的独立分层页面渲染，支持搜索、按状态/项目类型/日期筛选与快速勾选。

#![allow(float_literal_f32_fallback)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, Align, Color32, Layout, Margin, RichText, Rounding, Sense, Stroke, Vec2,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::collector::perf_watcher::format_epoch_ms_iso8601;
use crate::gui::data::{
    collect_available_dates, is_backfill_coordinate_system, is_continuous_beam_tracking,
    matches_session_filters, ScenarioCategory, SessionSummaryEntry,
};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::settings::{
    ai_coach_dir_for_save_dir, open_folder_in_explorer, open_folder_or_select_file,
    scaffold_ai_coach_workspace,
};
use crate::gui::theme::palette;
use crate::gui::widgets::{render_mini_pill, render_segmented_pill_bar, truncate_str};
use crate::types::{AiCoachSessionReport, TrackingDirectionalSectorStats};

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

/// 分层弹窗向主应用发送的导航事件
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CoachOverlayAction {
    None,
    Close,
    OpenSettings,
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
    let mut state = CoachStateFile {
        schema_version: 1,
        ..Default::default()
    };

    let state_path = ai_coach_dir.join("state").join("coach_state.json");
    if let Ok(raw) = fs::read_to_string(&state_path) {
        if let Ok(val) = serde_json::from_str::<Value>(&raw) {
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
        }
    }

    // 额外扫描 `exported_sessions/` 磁盘文件，确保手动拷贝或旧版本导出也能被识别为「已导出」
    let exported_root = ai_coach_dir.join("exported_sessions");
    scan_exported_files_into_state(&exported_root, &exported_root, 0, &mut state);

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

fn scan_exported_files_into_state(
    root: &Path,
    dir: &Path,
    depth: u8,
    state: &mut CoachStateFile,
) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() && depth < 2 {
            scan_exported_files_into_state(root, &p, depth + 1, state);
        } else if p.is_file() {
            let file_name = p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            if file_name.eq_ignore_ascii_case("manifest.json")
                || !file_name.to_ascii_lowercase().ends_with(".json")
            {
                continue;
            }
            if let Ok(rel) = p.strip_prefix(root) {
                let rel_key = normalize_key(&rel.to_string_lossy());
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

/// 收集全部「未被导出且未被本地 Agent 分析过」的对局列表
pub fn collect_unexported_and_unanalyzed<'a>(
    sessions: &'a [SessionSummaryEntry],
    state: &CoachStateFile,
    exclude_synthetic_empty: bool,
) -> Vec<&'a SessionSummaryEntry> {
    sessions
        .iter()
        .filter(|entry| {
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
    exported_at: &'a str,
    analyzed: bool,
    analyzed_at: &'a str,
    summary: &'a str,
}

#[derive(Debug, Serialize)]
struct ManifestFile<'a> {
    schema_version: u32,
    updated_at: &'a str,
    sessions: Vec<ManifestEntry<'a>>,
}

/// 将指定对局 JSON 批量导出至 `<save_dir>/ai coach/exported_sessions/`，
/// 并更新 `state/coach_state.json` 与 `exported_sessions/manifest.json`（完整保留既有的 `analyzed` 标记）。
pub fn export_sessions_to_ai_coach(
    save_dir: &Path,
    entries: &[&SessionSummaryEntry],
) -> Result<ExportBatchResult, String> {
    let scaffold = scaffold_ai_coach_workspace(save_dir)?;
    let ai_coach_dir = scaffold.ai_coach_dir;
    let exported_root = ai_coach_dir.join("exported_sessions");

    let mut state = load_coach_state(&ai_coach_dir);
    let now_iso = now_iso8601_utc();

    let mut exported_count = 0usize;
    let mut skipped_count = 0usize;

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
        fs::copy(&entry.path, &dst_path).map_err(|e| {
            format!(
                "复制对局文件失败 ({} -> {}): {}",
                entry.path.display(),
                dst_path.display(),
                e
            )
        })?;

        let key = canonical_session_key(entry);
        let rel_path = format!("exported_sessions/{}/{}", sub_folder, entry.file_name);
        state.exported.insert(
            key,
            ExportedRecord {
                scenario_name: entry.scenario_name.clone(),
                date_day: entry.date_day.clone(),
                exported_at: now_iso.clone(),
                exported_rel_path: rel_path,
                source_path: entry.path.to_string_lossy().into_owned(),
            },
        );
        exported_count += 1;
    }

    state.schema_version = 1;
    state.updated_at = now_iso.clone();

    let state_path = ai_coach_dir.join("state").join("coach_state.json");
    let state_json = serde_json::to_string_pretty(&state)
        .map_err(|e| format!("序列化 coach_state.json 失败: {}", e))?;
    fs::write(&state_path, state_json)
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
        sessions: manifest_items,
    };
    let manifest_path = exported_root.join("manifest.json");
    let manifest_json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("序列化 manifest.json 失败: {}", e))?;
    fs::write(&manifest_path, manifest_json)
        .map_err(|e| format!("写入 {} 失败: {}", manifest_path.display(), e))?;

    Ok(ExportBatchResult {
        exported_count,
        skipped_count,
        target_dir: exported_root,
    })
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
            "1. 区分题型与口径：若 `tracking_applicable = true` 或为连续光束跟靶（`is_beam_tracking_session = true`），请重点解读在靶率（On-Target %）、速度增益（Velocity Gain，<1.0 为滞后，>1.0 为超前）、折返反应延迟、稳态 RMSE、跟靶八方向最弱扇区与 LDLJ/震颤，切勿将空的甩枪数据或 0 击杀 TTK 当作缺陷。\n",
            "2. 点击/动态点射/转火模式：请重点分析反应时间四段漏斗（TTFM / 主拉枪 / 微调 / 扳机确认）、首落点一步到位率/过冲率/不足率、点击前 12ms 牵拉方向与幅度、路径效率与五环/四象限落点重心。\n",
            "3. 坐标系防护：若 `coordinate_system = backfilled_rawinput_only_no_3d_target_pos`，说明无 3D 靶点坐标，请勿解读五环、四象限或质心。\n",
            "4. 请按「核心优势 → 主要动作瓶颈（附物理因果链）→ 可量化训练任务与禁忌」三部分输出具体可执行的复盘建议。"
        ),
        UiLang::En => concat!(
            "Act as my KovaaK's aim biomechanics coach. Base your diagnosis strictly on the objective telemetry metrics and official scores below (never invent missing numbers).\n",
            "Rules:\n",
            "1. Distinguish scenario mechanics: if `tracking_applicable = true` or `is_beam_tracking_session = true`, analyze On-Target %, Velocity Gain (<1.0 = lag, >1.0 = lead), Reversal Reaction Latency, Steady-State RMSE, weakest 8-way tracking sectors, LDLJ, and 8-25Hz tremor; do not treat empty flick fields or 0-kill TTK as flaws.\n",
            "2. Clicking / Dynamic Clicking / Switching: analyze the 4-stage reaction funnel (TTFM / Primary Flick / Micro-Correction / Trigger Delay), initial landing (On-Target / Overshoot / Undershoot), pre-click 12ms pull drift & direction, path efficiency, and 5-ring / quadrant / centroid distributions.\n",
            "3. Coordinate guard: if `coordinate_system = backfilled_rawinput_only_no_3d_target_pos`, ignore 3D rings, quadrants, and centroids.\n",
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
    is_beam: bool,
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
    velocity_gain_mean: f32,
    velocity_gain_p25_p75: Option<[f32; 2]>,
    reversal_latency_ms: f32,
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
    let weakest = sectors
        .iter()
        .filter(|(_, s)| s.sample_frames >= 20)
        .min_by(|a, b| a.1.time_on_target_pct.total_cmp(&b.1.time_on_target_pct));
    match weakest {
        Some((name, s)) => format!(
            "{} (On-Target {:.1}%, Gain {:.2}x, RMSE {:.2}°)",
            name, s.time_on_target_pct, s.velocity_gain_mean, s.rmse_deg
        ),
        None => String::new(),
    }
}

fn build_objective_row(
    idx: usize,
    entry: &SessionSummaryEntry,
    report_opt: Option<&AiCoachSessionReport>,
    lang: UiLang,
) -> ObjectiveSessionRow {
    if let Some(r) = report_opt {
        let is_beam = is_continuous_beam_tracking(r);
        let tracking_app = r.tracking_analysis.applicable;
        let is_backfill = is_backfill_coordinate_system(&r.accuracy_heatmap.coordinate_system);
        let mode_tag = if is_beam {
            tr(lang, "连续光束跟靶", "Continuous Beam Tracking").to_string()
        } else if tracking_app {
            tr(lang, "跟靶分析", "Tracking").to_string()
        } else {
            tr(lang, "点击 / 甩枪 / 转火", "Clicking / Flick / Switching").to_string()
        };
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
            is_beam,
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
            velocity_gain_mean: r.tracking_analysis.velocity_gain_mean,
            velocity_gain_p25_p75: r.tracking_analysis.velocity_gain_p25_p75,
            reversal_latency_ms: r.tracking_analysis.reversal_reaction_latency_ms_avg,
            steady_rmse_deg: r.tracking_analysis.steady_state_rmse_deg,
            weakest_8way_summary: find_weakest_tracking_sector(r),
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
            is_beam: false,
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
            velocity_gain_mean: 0.0,
            velocity_gain_p25_p75: None,
            reversal_latency_ms: 0.0,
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

fn format_web_ai_markdown_or_txt(
    rows: &[ObjectiveSessionRow],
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
            "- {}: `{}`  |  {}: **{}**\n",
            tr(lang, "导出时间 (UTC)", "Exported (UTC)"),
            exported_at,
            tr(lang, "包含对局数", "Sessions"),
            rows.len()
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
            let mech = if r.tracking_applicable || r.is_beam {
                format!(
                    "OnTarget {:.1}%, Gain {:.2}x, Lag {:.0}ms, RMSE {:.2}°",
                    r.on_target_pct, r.velocity_gain_mean, r.reversal_latency_ms, r.steady_rmse_deg
                )
            } else {
                format!(
                    "OnTarget1st {:.1}%, Overshoot {:.1}%, TTFS {:.0}ms, Drift {:.3}R",
                    r.on_target_initial_pct, r.overshoot_pct, r.total_ttfs_ms, r.pre_click_drift_norm
                )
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
        if r.tracking_applicable || r.is_beam {
            let iq = match r.velocity_gain_p25_p75 {
                Some([p25, p75]) => format!("[{:.2}, {:.2}]", p25, p75),
                None => "—".to_string(),
            };
            let _ = writeln!(
                out,
                "- Tracking: On-Target {:.1}% | Velocity Gain {:.3} (IQR {}) | Reversal Latency {:.1}ms | Steady RMSE {:.2}°",
                r.on_target_pct, r.velocity_gain_mean, iq, r.reversal_latency_ms, r.steady_rmse_deg
            );
            if !r.weakest_8way_summary.is_empty() {
                let _ = writeln!(out, "- Weakest 8-Way Sector: {}", r.weakest_8way_summary);
            }
        } else {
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
            r.cm_per_360.map(|c| format!("{:.2}", c)).unwrap_or_default(),
            format!("{:.2}", r.official_score),
            format!("{:.2}", r.accuracy_pct),
            r.shots_hit.to_string(),
            r.shots_fired.to_string(),
            r.kills_total.to_string(),
            format!("{:.2}", r.avg_ttk_ms),
            format!("{:.2}", r.p90_ttk_ms),
            format!("{:.2}", r.on_target_pct),
            format!("{:.3}", r.velocity_gain_mean),
            format!("{:.2}", r.reversal_latency_ms),
            format!("{:.3}", r.steady_rmse_deg),
            csv_escape(&r.weakest_8way_summary),
            format!("{:.2}", r.on_target_initial_pct),
            format!("{:.2}", r.overshoot_pct),
            format!("{:.2}", r.undershoot_pct),
            format!("{:.2}", r.avg_micro_corr_ms),
            format!("{:.2}", r.ttfm_ms),
            format!("{:.2}", r.total_ttfs_ms),
            format!("{:.3}", r.path_eff_ratio),
            format!("{:.2}", r.overkill_stop_delay_ms),
            format!("{:.3}", r.ldlj),
            format!("{:.3}", r.velocity_cv),
            format!("{:.4}", r.tremor_8_25hz),
            format!("{:.4}", r.pre_click_drift_norm),
            csv_escape(&r.pre_click_dir),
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
pub fn export_sessions_for_web_ai(
    save_dir: &Path,
    entries: &[&SessionSummaryEntry],
    format: WebAiExportFormat,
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
    let mut json_bundles: Vec<Value> = Vec::with_capacity(entries.len());
    let mut skipped_count = 0usize;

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
        let parsed_report = serde_json::from_str::<AiCoachSessionReport>(&raw_str).ok();
        if parsed_report.as_ref().is_some_and(|r| {
            r.session_meta.integrity_check.incomplete_frames()
                && !is_backfill_coordinate_system(&r.accuracy_heatmap.coordinate_system)
        }) {
            skipped_count += 1;
            continue;
        }
        let row = build_objective_row(rows.len(), entry, parsed_report.as_ref(), lang);
        rows.push(row);

        if format == WebAiExportFormat::CombinedJson {
            let mut val = serde_json::from_str::<Value>(&raw_str).unwrap_or_else(|_| {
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
            json_bundles.push(val);
        }
    }

    if rows.is_empty() {
        return Err(tr(
            lang,
            "未能读取到有效的对局 JSON 文件（文件可能已被移动或删除）。",
            "No valid session JSON files could be read from disk.",
        )
        .to_string());
    }

    let exported_count = rows.len();
    let ext = format.extension();
    let mut output_file =
        output_dir.join(format!("kovaaks_web_ai_{}_{}runs.{}", stamp_tag, exported_count, ext));
    let mut suffix = 1u32;
    while output_file.exists() && suffix <= 99 {
        output_file = output_dir.join(format!(
            "kovaaks_web_ai_{}_{}runs_{}.{}",
            stamp_tag, exported_count, suffix, ext
        ));
        suffix += 1;
    }

    let payload = match format {
        WebAiExportFormat::MarkdownPrompt => {
            format_web_ai_markdown_or_txt(&rows, &now_iso, true, lang)
        }
        WebAiExportFormat::TxtSummary => {
            format_web_ai_markdown_or_txt(&rows, &now_iso, false, lang)
        }
        WebAiExportFormat::CombinedJson => {
            let bundle = serde_json::json!({
                "schema": "kovaaks_web_ai_bundle_v1",
                "objective_only": true,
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

    fs::write(&output_file, payload)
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

/// 分层 AI Coach 导出与状态查看弹窗控制器
pub(crate) struct CoachExportModal {
    coach_state: CoachStateFile,
    loaded_for_dir: Option<PathBuf>,
    selected_keys: BTreeSet<String>,
    search_query: String,
    status_filter: Option<CoachSessionStatus>,
    category_filter: Option<ScenarioCategory>,
    date_filter: Option<String>,
    exclude_synthetic_empty: bool,
    web_export_format: WebAiExportFormat,
    last_web_export_file: Option<PathBuf>,
    active_help_topic: Option<CoachHelpTopic>,
    feedback: Option<(bool, String)>,
}

impl Default for CoachExportModal {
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
            last_web_export_file: None,
            active_help_topic: None,
            feedback: None,
        }
    }
}

impl CoachExportModal {
    /// 重新从磁盘 `<save_dir>/ai coach/state/coach_state.json` 加载状态（打开弹窗或导出后调用）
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

    /// 清理弹窗内部的二级说明弹窗等瞬态 UI 状态（主弹窗关闭或进入对局休眠时调用）
    pub(crate) fn reset_transient_ui(&mut self) {
        self.active_help_topic = None;
    }

    /// 渲染覆盖于主界面的新一层 AI Coach 导出 & 状态页面
    pub(crate) fn render_overlay(
        &mut self,
        ctx: &egui::Context,
        lang: UiLang,
        save_dir: &Path,
        sessions: &[SessionSummaryEntry],
    ) -> CoachOverlayAction {
        self.ensure_loaded(save_dir);

        let mut action = CoachOverlayAction::None;
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.active_help_topic.is_some() {
                self.active_help_topic = None;
            } else {
                return CoachOverlayAction::Close;
            }
        }

        let screen_rect = ctx.screen_rect();

        // 1. 全屏半透明遮罩层（拦截底层点击）
        //
        // 必须放在 `Order::Background`：egui 0.28 的 `Area::begin` 在任意按下命中该层时
        // 都会调用 `move_to_top`（`area.rs:477-483`），帧末再按 `(order, wants_to_be_on_top)`
        // 排序（`memory.rs:1084`）。若遮罩与主面板同处 `Order::Foreground`，点击面板外空白
        // 会把遮罩反超到面板之上，随后全屏点击被遮罩吞掉、面板上的「× 关闭」再也点不到，
        // 形成只能重启的死锁。跨 Order 分层后，遮罩即使在 Background 内被置顶也永远
        // 低于 Foreground 主面板；同时它仍晚于 `LayerId::background()` 的 SidePanel /
        // CentralPanel 插入，点击不会穿透到底层界面。
        //
        // 点击面板外空白 = 关闭弹窗（二级说明弹窗打开时除外，避免误关一级弹窗）。
        let help_open = self.active_help_topic.is_some();
        let backdrop_response = egui::Area::new(egui::Id::new("ai_coach_overlay_backdrop"))
            .order(egui::Order::Background)
            .movable(false)
            .fixed_pos(screen_rect.min)
            .show(ctx, |ui| {
                let (rect, _resp) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
                ui.painter().rect_filled(
                    rect,
                    Rounding::ZERO,
                    Color32::from_rgba_unmultiplied(6, 9, 14, 200),
                );
            })
            .response;
        // egui 0.28 的点击命中会落在 Area 自身的交互层（而非内部 allocate 的全屏组件），
        // 因此必须读取 `Area::show` 返回的 response，不能依赖内层 `Response::clicked()`。
        if backdrop_response.clicked() && !help_open {
            action = CoachOverlayAction::Close;
        }

        // 2. 居中的悬浮主面板
        let modal_w = (screen_rect.width() * 0.90).clamp(760.0, 1220.0);
        let modal_h = (screen_rect.height() * 0.90).clamp(540.0, 860.0);
        let modal_size = Vec2::new(modal_w, modal_h);
        let modal_pos = screen_rect.center() - modal_size * 0.5;

        egui::Area::new(egui::Id::new("ai_coach_overlay_window"))
            .order(egui::Order::Foreground)
            .movable(false)
            .fixed_pos(modal_pos)
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(palette::BG_PANEL)
                    .stroke(Stroke::new(1.5, palette::BORDER_ACCENT))
                    .rounding(Rounding::same(14.0))
                    .shadow(egui::epaint::Shadow {
                        offset: Vec2::new(0.0, 10.0),
                        blur: 28.0,
                        spread: 2.0,
                        color: Color32::from_rgba_unmultiplied(0, 0, 0, 180),
                    })
                    .inner_margin(Margin::symmetric(18.0, 14.0))
                    .show(ui, |ui| {
                        ui.set_min_size(modal_size);
                        ui.set_max_size(modal_size);

                        // ---- 统计三态总览 ----
                        let mut count_unexported = 0usize;
                        let mut count_exported = 0usize;
                        let mut count_analyzed = 0usize;
                        for entry in sessions {
                            if self.exclude_synthetic_empty
                                && (entry.is_synthetic || entry.is_empty_run)
                            {
                                continue;
                            }
                            match resolve_session_status(&self.coach_state, entry) {
                                CoachSessionStatus::NotExported => count_unexported += 1,
                                CoachSessionStatus::Exported => count_exported += 1,
                                CoachSessionStatus::Analyzed => count_analyzed += 1,
                            }
                        }

                        // ---- 顶栏标题与全局控制按钮 ----
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(tr(
                                            lang,
                                            "AI 教练 · 对局数据导出与分析状态中心",
                                            "AI Coach · Session Export & Analysis Hub",
                                        ))
                                        .size(18.0)
                                        .strong()
                                        .color(palette::TEXT_PRIMARY),
                                    );
                                    ui.add_space(6.0);
                                    render_mini_pill(
                                        ui,
                                        &format!(
                                            "{} {}",
                                            tr(lang, "未导出", "Pending"),
                                            count_unexported
                                        ),
                                        palette::TEXT_SECONDARY,
                                    );
                                    render_mini_pill(
                                        ui,
                                        &format!(
                                            "{} {}",
                                            tr(lang, "已导出", "Exported"),
                                            count_exported
                                        ),
                                        palette::SKY,
                                    );
                                    render_mini_pill(
                                        ui,
                                        &format!(
                                            "{} {}",
                                            tr(lang, "已分析", "Analyzed"),
                                            count_analyzed
                                        ),
                                        palette::GREEN,
                                    );
                                });
                                ui.label(
                                    RichText::new(format!(
                                        "{}: {}",
                                        tr(lang, "AI Coach 根目录", "AI Coach Root"),
                                        ai_coach_dir_for_save_dir(save_dir).display()
                                    ))
                                    .size(11.0)
                                    .color(palette::TEXT_MUTED),
                                );
                            });

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(tr(lang, "× 关闭", "× Close"))
                                                .strong()
                                                .color(palette::TEXT_PRIMARY),
                                        )
                                        .fill(palette::BG_CARD_ALT)
                                        .stroke(Stroke::new(1.0, palette::BORDER_STRONG))
                                        .rounding(Rounding::same(8.0))
                                        .min_size(Vec2::new(78.0, 28.0)),
                                    )
                                    .clicked()
                                {
                                    action = CoachOverlayAction::Close;
                                }
                                if ui
                                    .button(tr(lang, "设置路径", "Settings"))
                                    .clicked()
                                {
                                    action = CoachOverlayAction::OpenSettings;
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

                        ui.add_space(8.0);

                        // ---- 双分区：左侧「给本地 Agent」 vs 右侧「使用网页端 AI」 ----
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

                        if modal_w >= 860.0 {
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
                            ui.add_space(6.0);
                            self.render_web_ai_zone(
                                ui,
                                lang,
                                save_dir,
                                &unexported_targets,
                                &selected_entries,
                            );
                        }

                        ui.add_space(6.0);

                        // ---- 紧凑图例与全局过滤开关 ----
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(
                                &mut self.exclude_synthetic_empty,
                                tr(
                                    lang,
                                    "排除 0 发空局与合成数据",
                                    "Exclude 0-shot & synthetic",
                                ),
                            );
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(tr(lang, "状态颜色：", "Legend:"))
                                    .size(11.0)
                                    .color(palette::TEXT_SECONDARY),
                            );
                            render_mini_pill(
                                ui,
                                tr(lang, "未导出（深灰）", "Pending (Gray)"),
                                palette::TEXT_SECONDARY,
                            );
                            render_mini_pill(
                                ui,
                                tr(lang, "已导出（青蓝）", "Exported (Sky)"),
                                palette::SKY,
                            );
                            render_mini_pill(
                                ui,
                                tr(lang, "已分析（翠绿）", "Analyzed (Green)"),
                                palette::GREEN,
                            );
                        });

                        ui.add_space(6.0);

                        // ---- 筛选与快速勾选栏 ----
                        let available_dates = collect_available_dates(sessions);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(tr(lang, "搜索:", "Search:"))
                                    .size(11.5)
                                    .color(palette::TEXT_SECONDARY),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut self.search_query)
                                    .hint_text(tr(
                                        lang,
                                        "场景名 / 日期 / 文件名...",
                                        "Scenario / date / file...",
                                    ))
                                    .desired_width(170.0),
                            );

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
                                    (0, tr(lang, "全部状态", "All")),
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

                            egui::ComboBox::from_id_source("coach_modal_date_filter")
                                .selected_text(match self.date_filter.as_deref() {
                                    Some(d) => d.to_string(),
                                    None => tr(lang, "全部日期", "All Dates").to_string(),
                                })
                                .width(115.0)
                                .show_ui(ui, |ui| {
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

                            egui::ComboBox::from_id_source("coach_modal_cat_filter")
                                .selected_text(match self.category_filter {
                                    Some(c) => c.label_i18n(lang),
                                    None => tr(lang, "全部类型", "All Types"),
                                })
                                .width(92.0)
                                .show_ui(ui, |ui| {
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

                        let query_lower = self.search_query.trim().to_lowercase();
                        let filtered_entries: Vec<&SessionSummaryEntry> = sessions
                            .iter()
                            .filter(|e| {
                                if self.exclude_synthetic_empty
                                    && (e.is_synthetic || e.is_empty_run)
                                {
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

                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(match lang {
                                    UiLang::Zh => format!(
                                        "当前匹配 {} 局  •  已勾选 {} 局",
                                        filtered_entries.len(),
                                        selected_len
                                    ),
                                    UiLang::En => format!(
                                        "Showing {} runs  •  {} selected",
                                        filtered_entries.len(),
                                        selected_len
                                    ),
                                })
                                .size(11.0)
                                .color(palette::TEXT_SECONDARY),
                            );
                            if ui
                                .small_button(tr(lang, "全选当前列表", "Select All Visible"))
                                .clicked()
                            {
                                for e in &filtered_entries {
                                    self.selected_keys.insert(canonical_session_key(e));
                                }
                            }
                            if ui
                                .small_button(tr(lang, "仅勾选未导出", "Select Unexported"))
                                .clicked()
                            {
                                for e in &filtered_entries {
                                    if resolve_session_status(&self.coach_state, e)
                                        == CoachSessionStatus::NotExported
                                    {
                                        self.selected_keys.insert(canonical_session_key(e));
                                    }
                                }
                            }
                            if ui
                                .small_button(tr(lang, "清空勾选", "Clear Selection"))
                                .clicked()
                            {
                                self.selected_keys.clear();
                            }
                        });

                        ui.add_space(6.0);

                        // ---- 可滚动的对局选择列表（清晰区分 未导出 / 已导出 / 已分析 颜色） ----
                        let footer_reserve = if self.feedback.is_some() { 34.0 } else { 8.0 };
                        let scroll_h = (ui.available_height() - footer_reserve).max(160.0);

                        egui::ScrollArea::vertical()
                            .id_source("coach_export_sessions_scroll")
                            .max_height(scroll_h)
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
                                            .size(13.0)
                                            .color(palette::TEXT_MUTED),
                                        );
                                    });
                                    return;
                                }

                                for entry in &filtered_entries {
                                    let key = canonical_session_key(entry);
                                    let status = resolve_session_status(&self.coach_state, entry);
                                    let analyzed_rec =
                                        lookup_analyzed_record(&self.coach_state, entry);
                                    let mut checked = self.selected_keys.contains(&key);

                                    let (bg, border, title_color) = match status {
                                        CoachSessionStatus::Analyzed => (
                                            Color32::from_rgba_unmultiplied(52, 211, 153, 8),
                                            palette::GREEN.linear_multiply(0.55),
                                            palette::TEXT_PRIMARY,
                                        ),
                                        CoachSessionStatus::Exported => (
                                            Color32::from_rgba_unmultiplied(56, 189, 248, 16),
                                            palette::SKY.linear_multiply(0.75),
                                            palette::SKY,
                                        ),
                                        CoachSessionStatus::NotExported => (
                                            palette::BG_CARD,
                                            if checked {
                                                palette::CYAN
                                            } else {
                                                palette::BORDER
                                            },
                                            palette::TEXT_PRIMARY,
                                        ),
                                    };

                                    let row_resp = egui::Frame::none()
                                        .fill(bg)
                                        .stroke(Stroke::new(
                                            if checked || status != CoachSessionStatus::NotExported
                                            {
                                                1.3
                                            } else {
                                                1.0
                                            },
                                            border,
                                        ))
                                        .rounding(Rounding::same(9.0))
                                        .inner_margin(Margin::symmetric(10.0, 7.0))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.horizontal(|ui| {
                                                if ui.checkbox(&mut checked, "").changed() {
                                                    if checked {
                                                        self.selected_keys.insert(key.clone());
                                                    } else {
                                                        self.selected_keys.remove(&key);
                                                    }
                                                }

                                                ui.vertical(|ui| {
                                                    ui.horizontal_wrapped(|ui| {
                                                        ui.label(
                                                            RichText::new(truncate_str(
                                                                &entry.scenario_name,
                                                                38,
                                                            ))
                                                            .size(13.0)
                                                            .strong()
                                                            .color(title_color),
                                                        );
                                                        render_mini_pill(
                                                            ui,
                                                            entry.category.label_i18n(lang),
                                                            palette::TEXT_SECONDARY,
                                                        );
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "{}  •  Score {:.1}  •  Acc {:.1}%  •  Kills {}",
                                                                entry.date_label,
                                                                entry.official_score,
                                                                entry.accuracy_pct,
                                                                entry.kills_total
                                                            ))
                                                            .size(11.0)
                                                            .color(palette::TEXT_SECONDARY),
                                                        );
                                                    });

                                                    if let Some(rec) = analyzed_rec {
                                                        let mut note_parts = Vec::new();
                                                        if !rec.analyzed_at.is_empty() {
                                                            note_parts.push(format!(
                                                                "{}: {}",
                                                                tr(lang, "分析时间", "Analyzed"),
                                                                rec.analyzed_at
                                                            ));
                                                        }
                                                        if !rec.summary.is_empty() {
                                                            note_parts.push(rec.summary.clone());
                                                        }
                                                        if !note_parts.is_empty() {
                                                            ui.label(
                                                                RichText::new(
                                                                    note_parts.join("  |  "),
                                                                )
                                                                .size(10.5)
                                                                .color(palette::TEXT_PRIMARY),
                                                            );
                                                        }
                                                    }
                                                });

                                                ui.with_layout(
                                                    Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        let badge_col = match status {
                                                            CoachSessionStatus::Analyzed => {
                                                                palette::GREEN
                                                            }
                                                            CoachSessionStatus::Exported => {
                                                                palette::SKY
                                                            }
                                                            CoachSessionStatus::NotExported => {
                                                                palette::TEXT_MUTED
                                                            }
                                                        };
                                                        render_mini_pill(
                                                            ui,
                                                            status.label_i18n(lang),
                                                            badge_col,
                                                        );
                                                        ui.label(
                                                            RichText::new(truncate_str(
                                                                &entry.file_name,
                                                                28,
                                                            ))
                                                            .size(10.0)
                                                            .color(palette::TEXT_MUTED),
                                                        );
                                                    },
                                                );
                                            });
                                        })
                                        .response
                                        .interact(Sense::click());

                                    if row_resp.clicked() {
                                        if self.selected_keys.contains(&key) {
                                            self.selected_keys.remove(&key);
                                        } else {
                                            self.selected_keys.insert(key);
                                        }
                                    }
                                    ui.add_space(5.0);
                                }
                            });

                        if let Some((is_err, ref msg)) = self.feedback {
                            ui.add_space(6.0);
                            let col = if is_err { palette::RED } else { palette::GREEN };
                            ui.label(RichText::new(msg).size(11.5).strong().color(col));
                        }
                    });
            });

        // 3. 若用户点击了某分区的「? 使用说明」，在最顶层渲染说明弹窗
        if let Some(topic) = self.active_help_topic {
            self.render_help_modal(ctx, lang, save_dir, topic);
        }

        // 返回导航动作（关闭 / 跳设置）时同步复位二级说明弹窗状态，避免下次打开残留
        if action != CoachOverlayAction::None {
            self.reset_transient_ui();
        }

        action
    }

    /// 渲染左分区：「给本地 Agent」专属操作卡片（导出至 `AI Coach/exported_sessions/` + 状态同步 + 说明）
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

        egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1.0, palette::CYAN.linear_multiply(0.55)))
            .rounding(Rounding::same(10.0))
            .inner_margin(Margin::symmetric(12.0, 10.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "给本地 Agent", "For Local Agent"))
                            .size(13.5)
                            .strong()
                            .color(palette::CYAN),
                    );
                    render_mini_pill(
                        ui,
                        tr(lang, "JSON · 状态同步", "JSON · State Sync"),
                        palette::CYAN,
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let help_btn = egui::Button::new(
                            RichText::new(tr(lang, "? 使用说明", "? Guide"))
                                .size(11.0)
                                .color(palette::TEXT_PRIMARY),
                        )
                        .fill(palette::BG_CARD_ALT)
                        .stroke(Stroke::new(1.0, palette::BORDER_STRONG))
                        .rounding(Rounding::same(6.0));
                        if ui.add(help_btn).clicked() {
                            self.active_help_topic = Some(CoachHelpTopic::LocalAgent);
                        }
                    });
                });

                ui.add(
                    egui::Label::new(
                        RichText::new(tr(
                            lang,
                            "导出单局原始 3D 遥测到 AI Coach/exported_sessions/，供本地 Agent 深度复盘并自动标记「已分析」。",
                            "Exports raw 3D JSONs to AI Coach/exported_sessions/ with automatic Analyzed tracking.",
                        ))
                        .size(11.0)
                        .color(palette::TEXT_MUTED),
                    )
                    .wrap(),
                );
                ui.add_space(6.0);

                ui.horizontal_wrapped(|ui| {
                    let one_click_label = match lang {
                        UiLang::Zh => format!("一键导出未导出且未分析 ({} 局)", unexported_len),
                        UiLang::En => format!("Export All Unexported ({})", unexported_len),
                    };
                    let one_click_btn = egui::Button::new(
                        RichText::new(one_click_label)
                            .size(12.0)
                            .strong()
                            .color(palette::TEXT_DARK),
                    )
                    .fill(if unexported_len > 0 {
                        palette::CYAN
                    } else {
                        palette::TEXT_MUTED
                    })
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(8.0))
                    .min_size(Vec2::new(0.0, 29.0));

                    if ui.add_enabled(unexported_len > 0, one_click_btn).clicked() {
                        match export_sessions_to_ai_coach(save_dir, unexported_targets) {
                            Ok(res) => {
                                self.reload_state(save_dir);
                                self.selected_keys.clear();
                                self.feedback = Some((
                                    false,
                                    match lang {
                                        UiLang::Zh => format!(
                                            "【本地 Agent】一键导出完成：{} 局 -> {}",
                                            res.exported_count,
                                            res.target_dir.display()
                                        ),
                                        UiLang::En => format!(
                                            "[Local Agent] Exported {} unexported sessions -> {}",
                                            res.exported_count,
                                            res.target_dir.display()
                                        ),
                                    },
                                ));
                            }
                            Err(err) => {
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
                            .size(11.5)
                            .strong()
                            .color(palette::TEXT_PRIMARY),
                    )
                    .fill(palette::BG_CARD_ALT)
                    .stroke(Stroke::new(1.0, palette::SKY))
                    .rounding(Rounding::same(8.0))
                    .min_size(Vec2::new(0.0, 29.0));

                    if ui.add_enabled(selected_len > 0, sel_btn).clicked() {
                        match export_sessions_to_ai_coach(save_dir, selected_entries) {
                            Ok(res) => {
                                self.reload_state(save_dir);
                                self.selected_keys.clear();
                                self.feedback = Some((
                                    false,
                                    match lang {
                                        UiLang::Zh => format!(
                                            "【本地 Agent】已导出勾选的 {} 局 -> {}",
                                            res.exported_count,
                                            res.target_dir.display()
                                        ),
                                        UiLang::En => format!(
                                            "[Local Agent] Exported {} selected sessions -> {}",
                                            res.exported_count,
                                            res.target_dir.display()
                                        ),
                                    },
                                ));
                            }
                            Err(err) => {
                                self.feedback = Some((true, err));
                            }
                        }
                    }

                    let open_btn = egui::Button::new(
                        RichText::new(tr(lang, "打开 AI Coach 目录", "Open AI Coach Folder"))
                            .size(11.5)
                            .color(palette::TEXT_SECONDARY),
                    )
                    .fill(palette::BG_ROOT)
                    .stroke(Stroke::new(1.0, palette::BORDER))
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

    /// 渲染右分区：「使用网页端 AI」专属操作卡片（自选文件格式 + 导出 + 一键打开并高亮文件位置 + 说明）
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

        egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1.0, palette::VIOLET.linear_multiply(0.65)))
            .rounding(Rounding::same(10.0))
            .inner_margin(Margin::symmetric(12.0, 10.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "使用网页端 AI", "For Web AI Chat"))
                            .size(13.5)
                            .strong()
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
                                .size(11.0)
                                .color(palette::TEXT_PRIMARY),
                        )
                        .fill(palette::BG_CARD_ALT)
                        .stroke(Stroke::new(1.0, palette::BORDER_STRONG))
                        .rounding(Rounding::same(6.0));
                        if ui.add(help_btn).clicked() {
                            self.active_help_topic = Some(CoachHelpTopic::WebAi);
                        }
                    });
                });

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "导出文件类型:", "File Type:"))
                            .size(11.5)
                            .color(palette::TEXT_SECONDARY),
                    );
                    egui::ComboBox::from_id_source("coach_web_export_format")
                        .selected_text(self.web_export_format.label_i18n(lang))
                        .width(225.0)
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
                ui.add_space(3.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(self.web_export_format.short_hint_i18n(lang))
                            .size(10.5)
                            .color(palette::TEXT_MUTED),
                    )
                    .wrap(),
                );
                ui.add_space(6.0);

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
                            .size(12.0)
                            .strong()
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

                    if ui.add_enabled(selected_len > 0, web_sel_btn).clicked() {
                        match export_sessions_for_web_ai(
                            save_dir,
                            selected_entries,
                            self.web_export_format,
                            lang,
                        ) {
                            Ok(res) => {
                                self.last_web_export_file = Some(res.output_file.clone());
                                self.selected_keys.clear();
                                self.feedback = Some((
                                    false,
                                    match lang {
                                        UiLang::Zh => format!(
                                            "【网页端 AI】已生成 {} 局 {} 文件：{}（可点右侧「打开导出文件位置」直接上传）",
                                            res.exported_count,
                                            self.web_export_format.extension().to_uppercase(),
                                            res.output_file.display()
                                        ),
                                        UiLang::En => format!(
                                            "[Web AI] Exported {} runs to {} (click Open Export Location to upload)",
                                            res.exported_count,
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

                    let web_unexp_label = match lang {
                        UiLang::Zh => format!(
                            "一键打包未导出 .{} ({} 局)",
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
                            .size(11.5)
                            .strong()
                            .color(palette::TEXT_PRIMARY),
                    )
                    .fill(palette::BG_CARD_ALT)
                    .stroke(Stroke::new(1.0, palette::VIOLET))
                    .rounding(Rounding::same(8.0))
                    .min_size(Vec2::new(0.0, 29.0));

                    if ui.add_enabled(unexported_len > 0, web_unexp_btn).clicked() {
                        match export_sessions_for_web_ai(
                            save_dir,
                            unexported_targets,
                            self.web_export_format,
                            lang,
                        ) {
                            Ok(res) => {
                                self.last_web_export_file = Some(res.output_file.clone());
                                self.feedback = Some((
                                    false,
                                    match lang {
                                        UiLang::Zh => format!(
                                            "【网页端 AI】已打包 {} 局至：{}（可点右侧「打开导出文件位置」直接上传）",
                                            res.exported_count,
                                            res.output_file.display()
                                        ),
                                        UiLang::En => format!(
                                            "[Web AI] Bundled {} unexported runs to {}",
                                            res.exported_count,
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

                    let open_web_btn = egui::Button::new(
                        RichText::new(tr(lang, "打开导出文件位置", "Open Export Location"))
                            .size(11.5)
                            .strong()
                            .color(palette::SKY),
                    )
                    .fill(palette::BG_ROOT)
                    .stroke(Stroke::new(1.0, palette::SKY.linear_multiply(0.7)))
                    .rounding(Rounding::same(8.0))
                    .min_size(Vec2::new(0.0, 29.0));
                    if ui.add(open_web_btn).clicked() {
                        let web_dir = web_ai_exports_dir_for_save_dir(save_dir);
                        if let Err(e) = open_folder_or_select_file(
                            &web_dir,
                            self.last_web_export_file.as_deref(),
                        ) {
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
                    Color32::from_rgba_unmultiplied(4, 6, 10, 175),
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
            CoachHelpTopic::LocalAgent => palette::CYAN,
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
                    .stroke(Stroke::new(1.5, accent))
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
                            ui.label(RichText::new(title).size(16.0).strong().color(accent));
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
                                            palette::CYAN,
                                        );
                                        render_help_section(
                                            ui,
                                            tr(lang, "3. 操作步骤", "3. Steps"),
                                            tr(
                                                lang,
                                                "① 点击「一键导出未导出且未分析」或勾选对局后点「导出已勾选」，JSON 会保存到 exported_sessions/；\n② 点「打开 AI Coach 目录」，将该目录作为工作区让本地 Agent 打开；\n③ 直接对 Agent 说“帮我分析新导出的对局并记录进记忆”；\n④ Agent 分析完会自动回写 state/coach_state.json 与 memory/，回到本页面点「刷新状态」，对应对局会变为翠绿色「已分析」，下次一键导出自动跳过。",
                                                "1) Click Export All Unexported or Export Selected -> saves JSONs to exported_sessions/.\n2) Click Open AI Coach Folder and open it in your local AI Agent.\n3) Ask the agent to analyze newly exported runs and update memory.\n4) Click Refresh here: analyzed runs turn Emerald Green and are skipped on future one-click exports.",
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
                                                    "① 在右侧「导出文件类型」选好格式（默认推荐 Markdown .md）；\n② 勾选要分析的对局点「导出已勾选」，或直接点「一键打包未导出」生成汇总文件；\n③ 点击「打开导出文件位置」会直接打开下方目录并自动高亮选中刚导出的文件，拖进网页 AI 对话框即可：",
                                                    "1) Pick File Type (Markdown .md recommended).\n2) Select sessions and click Export Selected, or click Bundle Unexported.\n3) Click Open Export Location to highlight the generated file and drag it into your Web AI chat:",
                                                ),
                                                web_dir.display()
                                            ),
                                            palette::SKY,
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
                                            .strong()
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
}

fn render_help_section(ui: &mut egui::Ui, heading: &str, body: &str, body_color: Color32) {
    ui.label(
        RichText::new(heading)
            .size(12.5)
            .strong()
            .color(palette::TEXT_PRIMARY),
    );
    ui.add_space(2.0);
    ui.label(RichText::new(body).size(11.5).color(body_color));
    ui.add_space(10.0);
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
        fs::write(
            &file_path,
            format!(
                "{{\"session_meta\":{{\"scenario_name\":\"{}\"}}}}",
                scenario
            ),
        )
        .unwrap();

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
    fn test_export_batch_and_one_click_unexported_skips_exported_and_analyzed() {
        let save_dir = temp_dir_for_test("export");
        let e1 = mk_entry(&save_dir, "2026-11-28", "run1.json", "1wall 6targets small");
        let e2 = mk_entry(&save_dir, "2026-11-28", "run2.json", "Smoothbot Voltaic Easy");
        let e3 = mk_entry(&save_dir, "2026-11-28", "run3.json", "VT Pasu Novice S5");
        let all = vec![e1.clone(), e2.clone(), e3.clone()];

        // 预先把 run3 标记为已分析
        let coach_dir = ai_coach_dir_for_save_dir(&save_dir);
        fs::create_dir_all(coach_dir.join("state")).unwrap();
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

    /// 回归（P0）：点击主弹窗外部空白不得让遮罩反超主面板，且应返回 `CoachOverlayAction::Close`。
    ///
    /// 复现旧版死锁：遮罩与主面板同处 `Order::Foreground`，按下遮罩触发 `move_to_top`，
    /// 帧末遮罩被排到主面板之上，随后全屏点击被遮罩吞掉、面板按钮永久不可点。
    #[test]
    fn backdrop_click_never_covers_dialog_layer_and_closes_modal() {
        let ctx = egui::Context::default();
        let save_dir = temp_dir_for_test("modal_layer_order");
        let mut modal = CoachExportModal::default();
        let sessions: Vec<SessionSummaryEntry> = Vec::new();
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1360.0, 840.0));

        // 第 1 帧：正常渲染弹窗
        let mut action_f1 = CoachOverlayAction::None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                action_f1 = modal.render_overlay(ctx, UiLang::Zh, &save_dir, &sessions);
            },
        );
        assert_eq!(action_f1, CoachOverlayAction::None);

        // 第 2 帧：在主面板外部左上角 (10, 10) 按下鼠标左键
        let outside_pos = egui::pos2(10.0, 10.0);
        let mut raw_press = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_press.events.push(egui::Event::PointerMoved(outside_pos));
        raw_press.events.push(egui::Event::PointerButton {
            pos: outside_pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        let _ = ctx.run(raw_press, |ctx| {
            let _ = modal.render_overlay(ctx, UiLang::Zh, &save_dir, &sessions);
        });

        // 断言 1：屏幕中心的最顶层可交互层仍必须是 Foreground 主面板，不能被 Background 遮罩反超
        assert_eq!(
            ctx.layer_id_at(screen.center()),
            Some(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::new("ai_coach_overlay_window")
            )),
            "点击面板外部后，面板中心的最上层仍必须是 ai_coach_overlay_window"
        );
        // 断言 2：面板外部空白由 Background 遮罩拦截，不会穿透到底层 SidePanel/CentralPanel
        assert_eq!(
            ctx.layer_id_at(outside_pos),
            Some(egui::LayerId::new(
                egui::Order::Background,
                egui::Id::new("ai_coach_overlay_backdrop")
            )),
            "面板外部空白处应由 Background 遮罩层拦截"
        );

        // 第 3 帧：松开左键完成一次 click，应返回 Close
        let mut raw_release = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        raw_release.events.push(egui::Event::PointerButton {
            pos: outside_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        let mut action_f3 = CoachOverlayAction::None;
        let _ = ctx.run(raw_release, |ctx| {
            action_f3 = modal.render_overlay(ctx, UiLang::Zh, &save_dir, &sessions);
        });
        assert_eq!(
            action_f3,
            CoachOverlayAction::Close,
            "点击外部遮罩应触发 CoachOverlayAction::Close 关闭弹窗"
        );

        let _ = fs::remove_dir_all(&save_dir);
    }

    /// 回归（P0）：二级说明弹窗打开时，遮罩必须夹在主面板与说明面板之间；
    /// 点击说明面板外空白只关闭说明层，不得误关一级主弹窗。
    #[test]
    fn help_modal_backdrop_stays_between_main_dialog_and_help_window() {
        let ctx = egui::Context::default();
        let save_dir = temp_dir_for_test("help_modal_layer_order");
        let mut modal = CoachExportModal::default();
        modal.active_help_topic = Some(CoachHelpTopic::LocalAgent);
        let sessions: Vec<SessionSummaryEntry> = Vec::new();
        let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1360.0, 840.0));

        // 第 1 帧：渲染主弹窗 + 二级说明弹窗
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                let _ = modal.render_overlay(ctx, UiLang::Zh, &save_dir, &sessions);
            },
        );

        // 第 2 帧：在说明面板外部（但位于主面板内部，例如 (220, 220)）按下鼠标左键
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
            let _ = modal.render_overlay(ctx, UiLang::Zh, &save_dir, &sessions);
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

        // 第 3 帧：松开左键完成点击，仅关闭二级说明弹窗，主弹窗保持打开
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
        let mut action_f3 = CoachOverlayAction::None;
        let _ = ctx.run(raw_release, |ctx| {
            action_f3 = modal.render_overlay(ctx, UiLang::Zh, &save_dir, &sessions);
        });
        assert_eq!(
            action_f3,
            CoachOverlayAction::None,
            "二级说明弹窗打开时点击外部，只应关闭二级说明弹窗，不应关闭一级主弹窗"
        );
        assert!(
            modal.active_help_topic.is_none(),
            "点击二级说明遮罩后 active_help_topic 应复位为 None"
        );

        let _ = fs::remove_dir_all(&save_dir);
    }
}
