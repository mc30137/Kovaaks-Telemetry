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
    collect_available_dates, matches_session_filters, ScenarioCategory, SessionSummaryEntry,
};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::settings::{
    ai_coach_dir_for_save_dir, open_folder_in_explorer, scaffold_ai_coach_workspace,
};
use crate::gui::theme::palette;
use crate::gui::widgets::{render_mini_pill, render_segmented_pill_bar, truncate_str};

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
            return CoachOverlayAction::Close;
        }

        let screen_rect = ctx.screen_rect();

        // 1. 全屏半透明遮罩层（拦截底层点击）
        egui::Area::new(egui::Id::new("ai_coach_overlay_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen_rect.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen_rect.size(), Sense::click());
                ui.painter().rect_filled(
                    rect,
                    Rounding::ZERO,
                    Color32::from_rgba_unmultiplied(6, 9, 14, 200),
                );
                let _ = resp;
            });

        // 2. 居中的悬浮主面板
        let modal_w = (screen_rect.width() * 0.88).clamp(760.0, 1180.0);
        let modal_h = (screen_rect.height() * 0.88).clamp(520.0, 820.0);
        let modal_size = Vec2::new(modal_w, modal_h);
        let modal_pos = screen_rect.center() - modal_size * 0.5;

        egui::Area::new(egui::Id::new("ai_coach_overlay_window"))
            .order(egui::Order::Foreground)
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
                    .inner_margin(Margin::symmetric(18.0, 16.0))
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

                        // ---- 顶栏标题与操作按钮 ----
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
                                        tr(lang, "本地 Agent 工作区", "Local Agent Workspace"),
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
                                    .button(tr(lang, "打开 AI Coach 目录", "Open AI Coach Folder"))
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

                        // ---- 导出操作横幅：一键导出未导出未分析 + 导出已勾选 ----
                        let unexported_targets = collect_unexported_and_unanalyzed(
                            sessions,
                            &self.coach_state,
                            self.exclude_synthetic_empty,
                        );
                        let unexported_len = unexported_targets.len();

                        let selected_entries: Vec<&SessionSummaryEntry> = sessions
                            .iter()
                            .filter(|e| self.selected_keys.contains(&canonical_session_key(e)))
                            .collect();
                        let selected_len = selected_entries.len();

                        egui::Frame::none()
                            .fill(palette::BG_CARD)
                            .stroke(Stroke::new(1.0, palette::BORDER))
                            .rounding(Rounding::same(10.0))
                            .inner_margin(Margin::symmetric(12.0, 10.0))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    let one_click_label = match lang {
                                        UiLang::Zh => format!(
                                            "一键导出全部未导出且未分析对局 ({} 局)",
                                            unexported_len
                                        ),
                                        UiLang::En => format!(
                                            "One-Click Export Unexported & Unanalyzed ({})",
                                            unexported_len
                                        ),
                                    };
                                    let one_click_btn = egui::Button::new(
                                        RichText::new(one_click_label)
                                            .size(12.5)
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
                                    .min_size(Vec2::new(0.0, 32.0));

                                    if ui
                                        .add_enabled(unexported_len > 0, one_click_btn)
                                        .clicked()
                                    {
                                        match export_sessions_to_ai_coach(
                                            save_dir,
                                            &unexported_targets,
                                        ) {
                                            Ok(res) => {
                                                self.reload_state(save_dir);
                                                self.selected_keys.clear();
                                                self.feedback = Some((
                                                    false,
                                                    match lang {
                                                        UiLang::Zh => format!(
                                                            "一键导出完成：成功导出 {} 局至 {}",
                                                            res.exported_count,
                                                            res.target_dir.display()
                                                        ),
                                                        UiLang::En => format!(
                                                            "Exported {} unexported sessions to {}",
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
                                        UiLang::En => {
                                            format!("Export Selected ({})", selected_len)
                                        }
                                    };
                                    let sel_btn = egui::Button::new(
                                        RichText::new(sel_label)
                                            .size(12.0)
                                            .strong()
                                            .color(palette::TEXT_PRIMARY),
                                    )
                                    .fill(palette::BG_CARD_ALT)
                                    .stroke(Stroke::new(1.0, palette::SKY))
                                    .rounding(Rounding::same(8.0))
                                    .min_size(Vec2::new(0.0, 32.0));

                                    if ui.add_enabled(selected_len > 0, sel_btn).clicked() {
                                        match export_sessions_to_ai_coach(
                                            save_dir,
                                            &selected_entries,
                                        ) {
                                            Ok(res) => {
                                                self.reload_state(save_dir);
                                                self.selected_keys.clear();
                                                self.feedback = Some((
                                                    false,
                                                    match lang {
                                                        UiLang::Zh => format!(
                                                            "已导出勾选的 {} 局至 {}",
                                                            res.exported_count,
                                                            res.target_dir.display()
                                                        ),
                                                        UiLang::En => format!(
                                                            "Exported {} selected sessions to {}",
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

                                    ui.add_space(6.0);
                                    ui.checkbox(
                                        &mut self.exclude_synthetic_empty,
                                        tr(
                                            lang,
                                            "排除 0 发空局与合成数据",
                                            "Exclude 0-shot & synthetic",
                                        ),
                                    );
                                });

                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(
                                        RichText::new(tr(lang, "颜色标识说明：", "Color Legend:"))
                                            .size(11.0)
                                            .color(palette::TEXT_SECONDARY),
                                    );
                                    render_mini_pill(
                                        ui,
                                        tr(lang, "未导出（默认深灰）", "Not Exported (Gray)"),
                                        palette::TEXT_SECONDARY,
                                    );
                                    render_mini_pill(
                                        ui,
                                        tr(lang, "已导出（青蓝标记）", "Exported (Sky Blue)"),
                                        palette::SKY,
                                    );
                                    render_mini_pill(
                                        ui,
                                        tr(lang, "已分析（翠绿标记）", "Analyzed (Emerald Green)"),
                                        palette::GREEN,
                                    );
                                    ui.label(
                                        RichText::new(tr(
                                            lang,
                                            "· 本地 Agent 读取并分析完后需将结果写入 state/coach_state.json",
                                            "· Local agent writes completion back to state/coach_state.json",
                                        ))
                                        .size(10.5)
                                        .color(palette::TEXT_MUTED),
                                    );
                                });
                            });

                        ui.add_space(8.0);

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
                                            Color32::from_rgba_unmultiplied(52, 211, 153, 28),
                                            palette::GREEN,
                                            palette::GREEN,
                                        ),
                                        CoachSessionStatus::Exported => (
                                            Color32::from_rgba_unmultiplied(56, 189, 248, 24),
                                            palette::SKY,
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
                                                                .color(palette::GREEN),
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

        action
    }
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
}
