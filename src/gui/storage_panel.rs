//! 对局数据存储空间管理面板与安全清理引擎（`src/gui/storage_panel.rs`）。
//!
//! 职责：
//! 1. 按文件类型扫描数据保存目录（对局分析报告 / 2D·3D 回放侧车 / AI Coach 导出与简报 /
//!    HTML 离线战报 / 运行与对账日志 / 受保护工作区），统计体积与数量分布；
//! 2. 提供分类一键清理（空局/演示局、30 天前旧文件、清空特定类型）与逐文件展开浏览、打开目录及单删；
//! 3. 内置不可绕过的目录边界与核心记忆保护哨兵：严格禁止批量或误删 `AI Coach/memory/` 与 `AI Coach/state/`。

#![allow(float_literal_f32_fallback)]

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{self, Color32, Margin, Pos2, Rect, RichText, Rounding, Sense, Stroke, Vec2};

use crate::gui::data::{format_epoch_ms_short_local, SessionSummaryEntry};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::settings::open_folder_in_explorer;
use crate::gui::theme::{palette, RichTextExt};
use crate::gui::widgets::{render_mini_pill, render_section_card, truncate_str};

/// 30 天对应的秒数（用于筛选可安全清理的历史陈旧文件）
const THIRTY_DAYS_SECS: u64 = 30 * 86_400;

/// 数据目录文件分类
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum StorageCategory {
    /// 对局分析报告（`sessions/**/*.json`，不含 `.replay.json`）
    SessionReports,
    /// 2D/3D 回放侧车（`sessions/**/*.replay.json`）
    ReplaySidecars,
    /// AI Coach 导出与简报（`AI Coach/exported_sessions/**`、`briefs/**`）
    AiExportsAndBriefs,
    /// 由本应用导出的 reports/<场景>_<时间戳>.html
    HtmlReports,
    /// 数据根目录内本应用的 telemetry_reconcile.log
    DiagnosticLogs,
    /// 受保护核心工作区（`AI Coach/memory/`、`AI Coach/state/`、脚本模板等，绝不纳入批量清理）
    ProtectedWorkspace,
}

impl StorageCategory {
    /// 用户可直接清理管理的前 5 类文件（不含受保护核心区）
    pub(crate) const MANAGEABLE: [StorageCategory; 5] = [
        StorageCategory::SessionReports,
        StorageCategory::ReplaySidecars,
        StorageCategory::AiExportsAndBriefs,
        StorageCategory::HtmlReports,
        StorageCategory::DiagnosticLogs,
    ];

    pub(crate) fn label(self, lang: UiLang) -> &'static str {
        match self {
            Self::SessionReports => tr(lang, "对局分析报告", "Session Reports"),
            Self::ReplaySidecars => tr(lang, "2D/3D 回放侧车", "Replay Sidecars"),
            Self::AiExportsAndBriefs => tr(lang, "AI 导出与简报", "AI Exports & Briefs"),
            Self::HtmlReports => tr(lang, "HTML 离线战报", "HTML Reports"),
            Self::DiagnosticLogs => tr(lang, "运行与对账日志", "Diagnostic Logs"),
            Self::ProtectedWorkspace => tr(lang, "受保护核心工作区", "Protected Workspace"),
        }
    }

    pub(crate) fn desc(self, lang: UiLang) -> &'static str {
        match self {
            Self::SessionReports => tr(
                lang,
                "sessions/*.json · 删除会同步从历史记录中移除对应对局",
                "sessions/*.json · Deleting removes those runs from History",
            ),
            Self::ReplaySidecars => tr(
                lang,
                "*.replay.json · 清理后保留主报告与统计图，仅不可再播放该局回放",
                "*.replay.json · Reports & charts stay; only frame replay is removed",
            ),
            Self::AiExportsAndBriefs => tr(
                lang,
                "AI Coach 导出包与简报 · 清理不影响 memory/ 记忆与已分析状态",
                "Exported AI bundles & briefs · memory/ and state/ stay untouched",
            ),
            Self::HtmlReports => tr(
                lang,
                "导出的单局便携离线网页战报 (*.html)",
                "Exported standalone offline HTML battle reports",
            ),
            Self::DiagnosticLogs => tr(
                lang,
                "本应用的对账日志 (telemetry_reconcile.log)",
                "Telemetry reconciliation log (telemetry_reconcile.log)",
            ),
            Self::ProtectedWorkspace => tr(
                lang,
                "AI Coach 长期记忆、已分析状态与脚本模板",
                "AI Coach memory, state, and template scripts",
            ),
        }
    }

    pub(crate) fn accent_color(self) -> Color32 {
        match self {
            Self::SessionReports => palette::accent(),
            Self::ReplaySidecars => palette::VIOLET,
            Self::AiExportsAndBriefs => palette::GOLD,
            Self::HtmlReports => palette::GREEN,
            Self::DiagnosticLogs => palette::AMBER,
            Self::ProtectedWorkspace => palette::TEXT_MUTED,
        }
    }
}

/// 单个扫描到的存储文件条目
#[derive(Debug, Clone)]
pub(crate) struct StorageFileEntry {
    pub(crate) path: PathBuf,
    pub(crate) rel_display: String,
    pub(crate) size_bytes: u64,
    pub(crate) modified_epoch_secs: u64,
    pub(crate) category: StorageCategory,
    pub(crate) is_empty_or_synthetic: bool,
}

/// 单个分类的聚合统计
#[derive(Debug, Clone)]
pub(crate) struct StorageCategorySummary {
    pub(crate) category: StorageCategory,
    pub(crate) file_count: usize,
    pub(crate) total_bytes: u64,
    pub(crate) empty_or_synthetic_count: usize,
    pub(crate) empty_or_synthetic_bytes: u64,
    pub(crate) older_30d_count: usize,
    pub(crate) older_30d_bytes: u64,
}

/// 数据目录全量存储空间扫描结果
#[derive(Debug, Clone)]
pub(crate) struct StorageInventory {
    pub(crate) root_dir: PathBuf,
    pub(crate) total_bytes: u64,
    pub(crate) total_files: usize,
    pub(crate) summaries: Vec<StorageCategorySummary>,
    pub(crate) files: Vec<StorageFileEntry>,
}

impl StorageInventory {
    fn summary(&self, cat: StorageCategory) -> Option<&StorageCategorySummary> {
        self.summaries.iter().find(|s| s.category == cat)
    }
}

/// 存储管理面板状态（懒扫描 + 二次确认 + 折叠展开列表）
#[derive(Debug, Clone)]
pub(crate) struct StoragePanelState {
    pub(crate) inventory: Option<StorageInventory>,
    pub(crate) dirty: bool,
    pub(crate) expanded_category: Option<StorageCategory>,
    /// 二次确认载荷：`(提示标题, 待删文件路径列表, 预计释放字节)`
    pub(crate) pending_confirm: Option<(String, Vec<PathBuf>, u64)>,
    /// 最近一次操作反馈：`(是否出错, 文案)`
    pub(crate) status_banner: Option<(bool, String)>,
}

impl Default for StoragePanelState {
    fn default() -> Self {
        Self {
            inventory: None,
            dirty: true,
            expanded_category: None,
            pending_confirm: None,
            status_banner: None,
        }
    }
}

impl StoragePanelState {
    pub(crate) fn mark_dirty(&mut self) {
        self.dirty = true;
        self.pending_confirm = None;
    }
}

/// 清理动作向主壳层回传的影响信息
#[derive(Debug, Default)]
pub(crate) struct StorageCleanupOutcome {
    pub(crate) deleted_paths: Vec<PathBuf>,
    pub(crate) touched_sessions_or_replays: bool,
}

/// 沿用设置页的 1024 进制，最大 u64 可显示为 16 EB。
pub(crate) fn format_bytes_human(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    if value < 1024.0 {
        return format!("{value:.1} KB");
    }
    for unit in ["MB", "GB", "TB", "PB"] {
        value /= 1024.0;
        if value < 1024.0 {
            return format!("{value:.2} {unit}");
        }
    }
    format!("{:.2} EB", value / 1024.0)
}

fn storage_fraction(bytes: u64, total: u64) -> f32 {
    if total == 0 { 0.0 } else { (bytes.min(total) as f64 / total as f64) as f32 }
}

/// 将相对路径拆分为小写片段，便于跨大小写（如 `AI Coach` / `ai coach`）精确分类
fn lowercase_rel_parts(rel: &Path) -> Vec<String> {
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect()
}

/// 判定相对路径是否位于受保护目录（`memory/` 或 `state/`）之下
fn is_protected_subpath(parts: &[String]) -> bool {
    parts.iter().any(|p| p == "memory" || p == "state")
        || (parts.first().is_some_and(|p| p == "ai coach")
            && parts.get(1).is_some_and(|p| p == "research" || p == "template_backups"))
}

/// 仅读取文件头，避免在设置页扫描数千份完整轨迹和回放。
fn storage_header(path: &Path) -> Option<String> {
    use std::io::Read;

    let mut bytes = Vec::new();
    fs::File::open(path).ok()?.take(4096).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// 自选目录中的 JSON 不一定属于本应用。只认采集器写出的报告头或回放头，
/// 识别不了的旧格式、损坏文件和改名副本宁可留给用户手动管理。
fn classify_session_json(path: &Path, name: &str) -> StorageCategory {
    use StorageCategory::*;
    let Some(header) = storage_header(path) else {
        return ProtectedWorkspace;
    };
    let Some(body) = header.trim_start().strip_prefix('{').map(str::trim_start) else {
        return ProtectedWorkspace;
    };
    if name.ends_with(".replay.json") {
        if (body.starts_with(r#""replay_version":"#) || body.starts_with(r#""source_start_ms":"#))
            && body.contains(r#""replay_version":"#)
            && body.contains(r#""session_start_utc_ms":"#)
            && body.contains(r#""cam_origin_cm":"#)
        {
            return ReplaySidecars;
        }
    } else if body.starts_with(r#""schema_version":"#)
        && body.contains(r#""session_meta":"#)
        && body.contains(r#""integrity_check":"#)
        && body.contains(r#""telemetry_shots_fired":"#)
    {
        return SessionReports;
    }
    ProtectedWorkspace
}

/// reports/ 也可能与其他程序共用。核对导出器的文件名和双语标题，
/// 最多读 4 KiB；识别不了的旧战报或改名文件宁可交由用户手动管理。
fn is_exported_html(path: &Path, name: &str) -> bool {
    let Some((scenario, epoch)) = name.strip_suffix(".html").and_then(|s| s.rsplit_once('_')) else {
        return false;
    };
    if scenario.is_empty() || epoch.parse::<u64>().is_err() {
        return false;
    }
    let Some(header) = storage_header(path) else {
        return false;
    };
    header.starts_with("<!doctype html>")
        && (header.contains(" · 3D 遥测战报</title>")
            || header.contains(" · 3D Telemetry Report</title>"))
}

/// 扫描和删除共用同一套产物归属规则。目录可能是用户选择的共享位置。
fn classify_storage_file(rel_path: &Path, path: &Path) -> StorageCategory {
    use StorageCategory::*;
    let parts = lowercase_rel_parts(rel_path);
    if is_protected_subpath(&parts) {
        return ProtectedWorkspace;
    }
    let name = parts.last().map(String::as_str).unwrap_or("");
    match parts.as_slice() {
        [log] if log == "telemetry_reconcile.log" => DiagnosticLogs,
        [dir, _] if dir == "reports" && is_exported_html(path, name) => HtmlReports,
        [dir, ..] if dir == "sessions" && name.ends_with(".json") => classify_session_json(path, name),
        [dir, sub, ..] if dir == "ai coach" => match sub.as_str() {
            "exported_sessions" if name.ends_with(".json") => AiExportsAndBriefs,
            "briefs" if name.ends_with(".md") || name.ends_with(".txt") => AiExportsAndBriefs,
            _ => ProtectedWorkspace,
        },
        _ => ProtectedWorkspace,
    }
}

pub(super) fn is_storage_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

/// Check each managed directory before creating children, following links or deleting files.
/// Missing directories are safe to create. Permission failures must not look like absence.
pub(super) fn check_storage_dir(dir: &Path) -> Result<(), String> {
    match fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() && !is_storage_link(&m) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(format!("拒绝使用链接或非目录路径: {}", dir.display())),
        Err(e) => Err(format!("无法检查目录 ({}): {e}", dir.display())),
    }
}

pub(super) fn check_storage_file(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && !is_storage_link(&m) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(format!("拒绝使用链接或非普通文件: {}", path.display())),
        Err(e) => Err(format!("无法检查文件 ({}): {e}", path.display())),
    }
}

/// HTML and Web AI downloads are immutable. The atomic no-replace operation decides
/// which concurrent writer owns the name, even after a same-second collision.
pub(super) fn publish_new_export(
    dir: &Path,
    filename: impl Fn(u32) -> String,
    data: &[u8],
) -> Result<PathBuf, String> {
    check_storage_dir(dir)?;
    for index in 0..1000 {
        let path = dir.join(filename(index));
        if crate::gui::coach_workspace::create_missing(&path, data)
            .map_err(|e| format!("写入导出文件失败 ({}): {e}", path.display()))?
        {
            return Ok(path);
        }
    }
    Err(format!("导出文件重名过多，请稍后重试 ({})", dir.display()))
}

fn collect_directory(
    root: &Path,
    dir: &Path,
    empty_or_synth_paths: &HashSet<PathBuf>,
    out: &mut Vec<StorageFileEntry>,
    pending: &mut Vec<PathBuf>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        let name = ent.file_name().to_string_lossy().into_owned();
        let Ok(meta) = ent.metadata() else {
            continue;
        };
        if is_storage_link(&meta) {
            continue;
        }
        if meta.is_dir() {
            if name == ".git" || name.eq_ignore_ascii_case("__pycache__") {
                continue;
            }
            // 不深入共享数据根目录里其他应用的子目录。
            if dir == root
                && !["sessions", "reports", "ai coach"]
                    .iter()
                    .any(|known| name.eq_ignore_ascii_case(known))
            {
                continue;
            }
            pending.push(path);
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let rel_path = path.strip_prefix(root).unwrap_or(&path);
        let rel_display = rel_path.to_string_lossy().replace('\\', "/").replace(char::is_control, "�");
        let category = classify_storage_file(rel_path, &path);
        if category == StorageCategory::ProtectedWorkspace && dir == root {
            continue;
        }
        let modified_epoch_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let is_empty_or_synthetic = category == StorageCategory::SessionReports
            && (empty_or_synth_paths.contains(&path) || empty_or_synth_paths.contains(&canon));

        out.push(StorageFileEntry {
            path,
            rel_display,
            size_bytes: meta.len(),
            modified_epoch_secs,
            category,
            is_empty_or_synthetic,
        });
    }
}

/// 仅扫描已知产物目录和根目录对账日志，跳过链接与无关目录。
pub(crate) fn scan_storage_inventory(
    data_save_dir: &Path,
    sessions: &[SessionSummaryEntry],
) -> StorageInventory {
    let mut empty_or_synth_paths: HashSet<PathBuf> = HashSet::new();
    for s in sessions {
        if s.is_empty_run || s.is_synthetic {
            empty_or_synth_paths.insert(s.path.clone());
            if let Ok(canon) = fs::canonicalize(&s.path) {
                empty_or_synth_paths.insert(canon);
            }
        }
    }

    let mut files = Vec::new();
    // Deep user-created subdirectories should not consume the GUI thread's call stack.
    let mut pending = vec![data_save_dir.to_owned()];
    while let Some(dir) = pending.pop() {
        if fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir() && !is_storage_link(&m)) {
            collect_directory(data_save_dir, &dir, &empty_or_synth_paths, &mut files, &mut pending);
        }
    }
    files.sort_by(|a, b| {
        b.size_bytes
            .cmp(&a.size_bytes)
            .then_with(|| b.modified_epoch_secs.cmp(&a.modified_epoch_secs))
            .then_with(|| a.rel_display.cmp(&b.rel_display))
    });

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let all_cats = [
        StorageCategory::SessionReports,
        StorageCategory::ReplaySidecars,
        StorageCategory::AiExportsAndBriefs,
        StorageCategory::HtmlReports,
        StorageCategory::DiagnosticLogs,
        StorageCategory::ProtectedWorkspace,
    ];
    let mut map: HashMap<StorageCategory, StorageCategorySummary> = all_cats
        .iter()
        .map(|&cat| {
            (
                cat,
                StorageCategorySummary {
                    category: cat,
                    file_count: 0,
                    total_bytes: 0,
                    empty_or_synthetic_count: 0,
                    empty_or_synthetic_bytes: 0,
                    older_30d_count: 0,
                    older_30d_bytes: 0,
                },
            )
        })
        .collect();

    let mut total_bytes = 0_u64;
    for f in &files {
        total_bytes = total_bytes.saturating_add(f.size_bytes);
        if let Some(sum) = map.get_mut(&f.category) {
            sum.file_count += 1;
            sum.total_bytes = sum.total_bytes.saturating_add(f.size_bytes);
            if f.is_empty_or_synthetic {
                sum.empty_or_synthetic_count += 1;
                sum.empty_or_synthetic_bytes =
                    sum.empty_or_synthetic_bytes.saturating_add(f.size_bytes);
            }
            if f.modified_epoch_secs > 0
                && now_secs.saturating_sub(f.modified_epoch_secs) >= THIRTY_DAYS_SECS
            {
                sum.older_30d_count += 1;
                sum.older_30d_bytes = sum.older_30d_bytes.saturating_add(f.size_bytes);
            }
        }
    }

    let summaries = all_cats
        .into_iter()
        .filter_map(|c| map.remove(&c))
        .collect();

    StorageInventory {
        root_dir: data_save_dir.to_path_buf(),
        total_bytes,
        total_files: files.len(),
        summaries,
        files,
    }
}

/// 删除前重新核对原路径的每一层与规范路径，拒绝链接、受保护文件和非应用产物。
fn cleanup_candidate(root: &Path, canon_root: &Path, path: &Path) -> Option<PathBuf> {
    let rel = path.strip_prefix(root).ok()?;
    let mut cursor = root.to_path_buf();
    for component in rel.components() {
        let Component::Normal(name) = component else {
            return None;
        };
        cursor.push(name);
        if is_storage_link(&fs::symlink_metadata(&cursor).ok()?) {
            return None;
        }
    }
    let canon = fs::canonicalize(path).ok()?;
    let canonical_rel = canon.strip_prefix(canon_root).ok()?;
    if !canon.is_file()
        || classify_storage_file(canonical_rel, &canon) == StorageCategory::ProtectedWorkspace
    {
        return None;
    }
    Some(canon)
}

/// 安全删除指定文件列表：
/// - 严格校验所有目标均位于 `root_dir` 内部；
/// - 硬拒绝任何位于 `memory/` 或 `state/` 下的路径；
/// - 顺手清理 `sessions/` 下的空日期子目录（保留 `root_dir` 与 `sessions/` 本身）。
///
/// 返回 `(成功删除数量, 释放字节数, 成功删除的路径集合)`。
pub(crate) fn delete_storage_paths_safely(
    root_dir: &Path,
    paths: &[PathBuf],
) -> (usize, u64, Vec<PathBuf>) {
    if paths.is_empty() || !fs::symlink_metadata(root_dir).is_ok_and(|m| m.is_dir() && !is_storage_link(&m)) {
        return (0, 0, Vec::new());
    }
    let Ok(canon_root) = fs::canonicalize(root_dir) else {
        return (0, 0, Vec::new());
    };

    let mut deleted_count = 0_usize;
    let mut freed_bytes = 0_u64;
    let mut deleted_paths = Vec::new();

    for p in paths {
        let Some(canon_p) = cleanup_candidate(root_dir, &canon_root, p) else {
            continue;
        };
        let sz = fs::metadata(&canon_p).map(|m| m.len()).unwrap_or(0);
        if fs::remove_file(&canon_p).is_ok() {
            deleted_count += 1;
            freed_bytes = freed_bytes.saturating_add(sz);
            deleted_paths.push(p.clone());
        }
    }

    // 仅清理由本次操作腾空的会话日期目录，不碰其他空目录。
    let sessions_dir = root_dir.join("sessions");
    for file in &deleted_paths {
        if let Some(parent) = file.parent() {
            if parent.parent() == Some(sessions_dir.as_path()) {
                let _ = fs::remove_dir(parent); // 非空时自动失败
            }
        }
    }

    (deleted_count, freed_bytes, deleted_paths)
}

/// 在设置页渲染「存储空间管理」卡片（含占比条、分类批清理、文件浏览与二次确认）。
pub(crate) fn render_storage_management_card(
    ui: &mut egui::Ui,
    lang: UiLang,
    data_save_dir: &Path,
    sessions: &[SessionSummaryEntry],
    state: &mut StoragePanelState,
) -> StorageCleanupOutcome {
    let mut outcome = StorageCleanupOutcome::default();

    let need_rescan = state.dirty
        || state
            .inventory
            .as_ref()
            .map(|inv| inv.root_dir != data_save_dir)
            .unwrap_or(true);
    if need_rescan {
        state.pending_confirm = None;
        state.inventory = Some(scan_storage_inventory(data_save_dir, sessions));
        state.dirty = false;
    }

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    render_section_card(
        ui,
        tr(lang, "存储空间管理", "Storage Management"),
        |ui| {
            let (total_bytes, total_files) = {
                let Some(inv) = state.inventory.as_ref() else {
                    return;
                };
                (inv.total_bytes, inv.total_files)
            };

            // 顶部总览行：总占用 + 刷新扫描 + 打开目录
            let mut refresh_clicked = false;
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{}: {}",
                        tr(lang, "当前总占用", "Total Used"),
                        format_bytes_human(total_bytes)
                    ))
                    .size(14.5)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new(match lang {
                        UiLang::Zh => format!("（共 {} 个文件）", total_files),
                        UiLang::En => format!("({} files)", total_files),
                    })
                    .size(12.0)
                    .color(palette::TEXT_SECONDARY),
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button(tr(lang, "打开目录", "Open Folder"))
                        .clicked()
                    {
                        if let Err(err) = open_folder_in_explorer(data_save_dir) {
                            state.status_banner = Some((true, err));
                        }
                    }
                    if ui
                        .button(tr(lang, "刷新扫描", "Refresh Scan"))
                        .clicked()
                    {
                        refresh_clicked = true;
                    }
                });
            });
            if refresh_clicked {
                state.pending_confirm = None;
                state.status_banner = None;
                state.inventory = Some(scan_storage_inventory(data_save_dir, sessions));
                state.dirty = false;
            }

            ui.add_space(8.0);

            // 分类型体积占比条（14px 高分段条）
            if let Some(inv) = state.inventory.as_ref() {
                render_storage_proportion_bar(ui, inv, lang);
            }
            ui.add_space(8.0);

            // 二次确认横幅（执行不可逆删除前必须确认）
            let mut exec_delete: Option<Vec<PathBuf>> = None;
            let mut cancel_confirm = false;
            if let Some((ref label, ref target_paths, bytes)) = state.pending_confirm {
                egui::Frame::none()
                    .fill(palette::tint(Color32::from_rgb(248, 113, 113), 22))
                    .stroke(Stroke::new(1.0, palette::RED))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(Margin::symmetric(12.0, 8.0))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(match lang {
                                    UiLang::Zh => format!(
                                        "⚠ 确认执行「{}」？将永久删除 {} 个文件，预计释放 {}。",
                                        label,
                                        target_paths.len(),
                                        format_bytes_human(bytes)
                                    ),
                                    UiLang::En => format!(
                                        "⚠ Confirm \"{}\"? Permanently deletes {} files ({}).",
                                        label,
                                        target_paths.len(),
                                        format_bytes_human(bytes)
                                    ),
                                })
                                .size(12.0)
                                .bold()
                                .color(palette::RED),
                            );
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(lang, "确认删除", "Confirm Delete"))
                                            .size(11.5)
                                            .bold()
                                            .color(palette::TEXT_DARK),
                                    )
                                    .fill(palette::RED),
                                )
                                .clicked()
                            {
                                exec_delete = Some(target_paths.clone());
                            }
                            if ui.button(tr(lang, "取消", "Cancel")).clicked() {
                                cancel_confirm = true;
                            }
                        });
                    });
                ui.add_space(8.0);
            }
            if cancel_confirm {
                state.pending_confirm = None;
            }
            if let Some(paths) = exec_delete {
                let (cnt, freed, deleted) = delete_storage_paths_safely(data_save_dir, &paths);
                let touched_sr = deleted.iter().any(|p| {
                    let s = p.to_string_lossy().to_ascii_lowercase();
                    s.contains("sessions")
                });
                state.pending_confirm = None;
                state.status_banner = Some((
                    false,
                    match lang {
                        UiLang::Zh => {
                            format!("已删除 {} 个文件，释放 {}。", cnt, format_bytes_human(freed))
                        }
                        UiLang::En => {
                            format!("Deleted {} files, freed {}.", cnt, format_bytes_human(freed))
                        }
                    },
                ));
                outcome.deleted_paths = deleted;
                outcome.touched_sessions_or_replays = touched_sr;
                // 立即刷新扫描结果，使本帧后续显示最新容量
                state.inventory = Some(scan_storage_inventory(data_save_dir, sessions));
                state.dirty = false;
            }

            if let Some((is_err, ref msg)) = state.status_banner {
                ui.label(
                    RichText::new(msg)
                        .size(11.5)
                        .bold()
                        .color(if is_err { palette::RED } else { palette::GREEN }),
                );
                ui.add_space(6.0);
            }

            let Some(inv) = state.inventory.as_ref() else {
                return;
            };

            // 5 类可管理文件卡片清单
            for cat in StorageCategory::MANAGEABLE {
                let Some(sum) = inv.summary(cat) else {
                    continue;
                };
                let is_expanded = state.expanded_category == Some(cat);

                egui::Frame::none()
                    .fill(palette::BG_CARD_ALT)
                    .stroke(Stroke::new(
                        1.0,
                        if is_expanded {
                            cat.accent_color()
                        } else {
                            palette::BORDER
                        },
                    ))
                    .rounding(Rounding::same(10.0))
                    .inner_margin(Margin::symmetric(12.0, 9.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            let (dot_r, _) =
                                ui.allocate_exact_size(Vec2::new(8.0, 8.0), Sense::hover());
                            ui.painter()
                                .circle_filled(dot_r.center(), 4.0, cat.accent_color());

                            ui.label(
                                RichText::new(cat.label(lang))
                                    .size(13.0)
                                    .bold()
                                    .color(palette::TEXT_PRIMARY),
                            );
                            render_mini_pill(
                                ui,
                                &format!(
                                    "{} · {}",
                                    match lang {
                                        UiLang::Zh => format!("{} 个", sum.file_count),
                                        UiLang::En => format!("{}", sum.file_count),
                                    },
                                    format_bytes_human(sum.total_bytes)
                                ),
                                cat.accent_color(),
                            );

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let toggle_lbl = if is_expanded {
                                        tr(lang, "收起文件 ▲", "Hide Files ▲")
                                    } else {
                                        tr(lang, "管理文件 ▼", "Manage Files ▼")
                                    };
                                    if ui
                                        .add_enabled(sum.file_count > 0, egui::Button::new(toggle_lbl))
                                        .clicked()
                                    {
                                        state.expanded_category =
                                            if is_expanded { None } else { Some(cat) };
                                    }

                                    // 按类别提供对应安全清理动作
                                    match cat {
                                        StorageCategory::SessionReports => {
                                            if ui
                                                .add_enabled(
                                                    sum.older_30d_count > 0,
                                                    egui::Button::new(match lang {
                                                        UiLang::Zh => format!(
                                                            "清理30天前 ({})",
                                                            sum.older_30d_count
                                                        ),
                                                        UiLang::En => format!(
                                                            "Prune >30d ({})",
                                                            sum.older_30d_count
                                                        ),
                                                    }),
                                                )
                                                .clicked()
                                            {
                                                let targets: Vec<PathBuf> = inv
                                                    .files
                                                    .iter()
                                                    .filter(|f| {
                                                        f.category == cat
                                                            && f.modified_epoch_secs > 0
                                                            && now_secs
                                                                .saturating_sub(f.modified_epoch_secs)
                                                                >= THIRTY_DAYS_SECS
                                                    })
                                                    .map(|f| f.path.clone())
                                                    .collect();
                                                state.pending_confirm = Some((
                                                    tr(
                                                        lang,
                                                        "清理 30 天前对局报告",
                                                        "Prune Session Reports >30d",
                                                    )
                                                    .to_string(),
                                                    targets,
                                                    sum.older_30d_bytes,
                                                ));
                                            }
                                            if ui
                                                .add_enabled(
                                                    sum.empty_or_synthetic_count > 0,
                                                    egui::Button::new(match lang {
                                                        UiLang::Zh => format!(
                                                            "清理空局/演示局 ({})",
                                                            sum.empty_or_synthetic_count
                                                        ),
                                                        UiLang::En => format!(
                                                            "Clean Empty/Demo ({})",
                                                            sum.empty_or_synthetic_count
                                                        ),
                                                    }),
                                                )
                                                .clicked()
                                            {
                                                let targets: Vec<PathBuf> = inv
                                                    .files
                                                    .iter()
                                                    .filter(|f| {
                                                        f.category == cat && f.is_empty_or_synthetic
                                                    })
                                                    .map(|f| f.path.clone())
                                                    .collect();
                                                state.pending_confirm = Some((
                                                    tr(
                                                        lang,
                                                        "清理 0 发空局与合成演示局",
                                                        "Clean Empty & Synthetic Runs",
                                                    )
                                                    .to_string(),
                                                    targets,
                                                    sum.empty_or_synthetic_bytes,
                                                ));
                                            }
                                        }
                                        StorageCategory::ReplaySidecars => {
                                            if ui
                                                .add_enabled(
                                                    sum.file_count > 0,
                                                    egui::Button::new(tr(
                                                        lang,
                                                        "清空全部回放",
                                                        "Clear All Replays",
                                                    )),
                                                )
                                                .clicked()
                                            {
                                                let targets: Vec<PathBuf> = inv
                                                    .files
                                                    .iter()
                                                    .filter(|f| f.category == cat)
                                                    .map(|f| f.path.clone())
                                                    .collect();
                                                state.pending_confirm = Some((
                                                    tr(
                                                        lang,
                                                        "清空全部回放侧车",
                                                        "Clear All Replay Sidecars",
                                                    )
                                                    .to_string(),
                                                    targets,
                                                    sum.total_bytes,
                                                ));
                                            }
                                            if ui
                                                .add_enabled(
                                                    sum.older_30d_count > 0,
                                                    egui::Button::new(match lang {
                                                        UiLang::Zh => format!(
                                                            "清理30天前 ({})",
                                                            sum.older_30d_count
                                                        ),
                                                        UiLang::En => format!(
                                                            "Prune >30d ({})",
                                                            sum.older_30d_count
                                                        ),
                                                    }),
                                                )
                                                .clicked()
                                            {
                                                let targets: Vec<PathBuf> = inv
                                                    .files
                                                    .iter()
                                                    .filter(|f| {
                                                        f.category == cat
                                                            && f.modified_epoch_secs > 0
                                                            && now_secs
                                                                .saturating_sub(f.modified_epoch_secs)
                                                                >= THIRTY_DAYS_SECS
                                                    })
                                                    .map(|f| f.path.clone())
                                                    .collect();
                                                state.pending_confirm = Some((
                                                    tr(
                                                        lang,
                                                        "清理 30 天前旧回放",
                                                        "Prune Replay Sidecars >30d",
                                                    )
                                                    .to_string(),
                                                    targets,
                                                    sum.older_30d_bytes,
                                                ));
                                            }
                                        }
                                        StorageCategory::AiExportsAndBriefs => {
                                            if ui
                                                .add_enabled(
                                                    sum.file_count > 0,
                                                    egui::Button::new(tr(
                                                        lang,
                                                        "清空导出与简报",
                                                        "Clear Exports & Briefs",
                                                    )),
                                                )
                                                .on_hover_text(tr(
                                                    lang,
                                                    "仅清理已导出复盘包与简报，严格保留 memory/ 与 state/",
                                                    "Clears exported bundles & briefs only; memory/ & state/ remain untouched",
                                                ))
                                                .clicked()
                                            {
                                                let targets: Vec<PathBuf> = inv
                                                    .files
                                                    .iter()
                                                    .filter(|f| f.category == cat)
                                                    .map(|f| f.path.clone())
                                                    .collect();
                                                state.pending_confirm = Some((
                                                    tr(
                                                        lang,
                                                        "清空 AI 导出与简报",
                                                        "Clear AI Exports & Briefs",
                                                    )
                                                    .to_string(),
                                                    targets,
                                                    sum.total_bytes,
                                                ));
                                            }
                                        }
                                        StorageCategory::HtmlReports => {
                                            if ui
                                                .add_enabled(
                                                    sum.file_count > 0,
                                                    egui::Button::new(tr(
                                                        lang,
                                                        "清空 HTML 战报",
                                                        "Clear HTML Reports",
                                                    )),
                                                )
                                                .clicked()
                                            {
                                                let targets: Vec<PathBuf> = inv
                                                    .files
                                                    .iter()
                                                    .filter(|f| f.category == cat)
                                                    .map(|f| f.path.clone())
                                                    .collect();
                                                state.pending_confirm = Some((
                                                    tr(
                                                        lang,
                                                        "清空全部 HTML 离线战报",
                                                        "Clear All HTML Reports",
                                                    )
                                                    .to_string(),
                                                    targets,
                                                    sum.total_bytes,
                                                ));
                                            }
                                        }
                                        StorageCategory::DiagnosticLogs => {
                                            if ui
                                                .add_enabled(
                                                    sum.file_count > 0,
                                                    egui::Button::new(tr(
                                                        lang,
                                                        "清空日志",
                                                        "Clear Logs",
                                                    )),
                                                )
                                                .clicked()
                                            {
                                                let targets: Vec<PathBuf> = inv
                                                    .files
                                                    .iter()
                                                    .filter(|f| f.category == cat)
                                                    .map(|f| f.path.clone())
                                                    .collect();
                                                state.pending_confirm = Some((
                                                    tr(lang, "清空运行与对账日志", "Clear All Logs")
                                                        .to_string(),
                                                    targets,
                                                    sum.total_bytes,
                                                ));
                                            }
                                        }
                                        StorageCategory::ProtectedWorkspace => {}
                                    }
                                },
                            );
                        });
                        ui.label(
                            RichText::new(cat.desc(lang))
                                .size(11.0)
                                .color(palette::TEXT_MUTED),
                        );

                        // 展开后展示逐文件浏览列表（支持定位文件夹与单文件删除）
                        if is_expanded {
                            ui.add_space(6.0);
                            ui.separator();
                            let cat_files: Vec<&StorageFileEntry> =
                                inv.files.iter().filter(|f| f.category == cat).collect();
                            egui::ScrollArea::vertical()
                                .id_source(format!("storage_files_{:?}", cat))
                                .max_height(210.0)
                                .show(ui, |ui| {
                                    for f in cat_files {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(truncate_str(&f.rel_display, 58))
                                                    .monospace()
                                                    .size(11.0)
                                                    .color(palette::TEXT_PRIMARY),
                                            )
                                            .on_hover_text(&f.rel_display);

                                            if f.is_empty_or_synthetic {
                                                render_mini_pill(
                                                    ui,
                                                    tr(lang, "空/演示", "Empty/Demo"),
                                                    palette::AMBER,
                                                );
                                            }

                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if ui
                                                        .button(
                                                            RichText::new(tr(lang, "删除", "Delete"))
                                                                .size(10.5)
                                                                .color(palette::RED),
                                                        )
                                                        .clicked()
                                                    {
                                                        state.pending_confirm = Some((
                                                            f.rel_display.clone(),
                                                            vec![f.path.clone()],
                                                            f.size_bytes,
                                                        ));
                                                    }
                                                    if ui
                                                        .button(
                                                            RichText::new(tr(lang, "所在目录", "Dir"))
                                                                .size(10.5),
                                                        )
                                                        .clicked()
                                                    {
                                                        if let Some(parent) = f.path.parent() {
                                                            let _ = open_folder_in_explorer(parent);
                                                        }
                                                    }
                                                    let date_str = if f.modified_epoch_secs > 0 {
                                                        format_epoch_ms_short_local(
                                                            f.modified_epoch_secs
                                                                .saturating_mul(1000),
                                                        )
                                                    } else {
                                                        "—".to_string()
                                                    };
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{}  ·  {}",
                                                            format_bytes_human(f.size_bytes),
                                                            date_str
                                                        ))
                                                        .size(10.5)
                                                        .color(palette::TEXT_SECONDARY),
                                                    );
                                                },
                                            );
                                        });
                                    }
                                });
                        }
                    });
                ui.add_space(6.0);
            }

            // 底部受保护核心文件摘要提示
            if let Some(prot) = inv.summary(StorageCategory::ProtectedWorkspace) {
                ui.label(
                    RichText::new(match lang {
                        UiLang::Zh => format!(
                            "🛡 受保护文件（AI Coach 记忆 / 状态 / 模板及未识别的文件）：{} 个文件 · {}（批量清理绝不触碰）",
                            prot.file_count,
                            format_bytes_human(prot.total_bytes)
                        ),
                        UiLang::En => format!(
                            "🛡 Protected files (AI Coach memory / state / templates and unrecognized files): {} files · {} (never batch-deleted)",
                            prot.file_count,
                            format_bytes_human(prot.total_bytes)
                        ),
                    })
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                );
            }
        },
    );

    outcome
}

/// 渲染横向分类型存储空间占比条
fn render_storage_proportion_bar(ui: &mut egui::Ui, inv: &StorageInventory, lang: UiLang) {
    let w = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 12.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, Rounding::same(6.0), palette::BG_ROOT);

    if inv.total_bytes > 0 {
        let mut x = rect.min.x;
        let cats = [
            StorageCategory::SessionReports,
            StorageCategory::ReplaySidecars,
            StorageCategory::AiExportsAndBriefs,
            StorageCategory::HtmlReports,
            StorageCategory::DiagnosticLogs,
            StorageCategory::ProtectedWorkspace,
        ];
        for cat in cats {
            let bytes = inv.summary(cat).map(|s| s.total_bytes).unwrap_or(0);
            if bytes == 0 {
                continue;
            }
            let frac = storage_fraction(bytes, inv.total_bytes);
            let seg_w = (frac * rect.width()).max(2.0).min(rect.max.x - x);
            if seg_w <= 0.0 {
                break;
            }
            let seg_rect = Rect::from_min_max(
                Pos2::new(x, rect.min.y + 1.0),
                Pos2::new((x + seg_w).min(rect.max.x), rect.max.y - 1.0),
            );
            painter.rect_filled(seg_rect, Rounding::same(2.0), cat.accent_color());
            x += seg_w;
        }
    }
    painter.rect_stroke(rect, Rounding::same(6.0), Stroke::new(1.0, palette::BORDER));

    resp.on_hover_ui_at_pointer(|ui| {
        for cat in [
            StorageCategory::SessionReports,
            StorageCategory::ReplaySidecars,
            StorageCategory::AiExportsAndBriefs,
            StorageCategory::HtmlReports,
            StorageCategory::DiagnosticLogs,
            StorageCategory::ProtectedWorkspace,
        ] {
            let bytes = inv.summary(cat).map(|s| s.total_bytes).unwrap_or(0);
            let pct = 100.0 * storage_fraction(bytes, inv.total_bytes);
            ui.label(
                RichText::new(format!(
                    "● {}: {} ({:.1}%)",
                    cat.label(lang),
                    format_bytes_human(bytes),
                    pct
                ))
                .size(11.0)
                .color(cat.accent_color()),
            );
        }
    });
}

// ============================================================================
// 单元测试
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::data::ScenarioCategory;

    fn mk_temp_root(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("kovaaks_storage_test_{}_{}", tag, nanos));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn mk_summary(path: PathBuf, empty: bool, synth: bool) -> SessionSummaryEntry {
        SessionSummaryEntry {
            goal_evidence: None,
            path,
            file_name: "run.json".to_string(),
            scenario_name: "1wall 6targets small".to_string(),
            scenario_hash: "h".to_string(),
            timestamp_utc: "2026-11-30T10:00:00Z".to_string(),
            epoch_ms: 1_796_000_000_000,
            date_label: "2026-11-30 18:00".to_string(),
            date_day: "2026-11-30".to_string(),
            category: ScenarioCategory::Static,
            coordinate_system: "view_aligned_target_plane_normalized_uv".to_string(),
            is_backfill: false,
            is_synthetic: synth,
            is_empty_run: empty,
            is_incomplete: false,
            had_pause: false,
            score_known: true,
            official_score: 100.0,
            accuracy_pct: 90.0,
            kills_total: 80,
            avg_ttk_ms: 500.0,
            on_target_initial_pct: 50.0,
            overshoot_pct: 20.0,
            ldlj: -5.0,
            path_eff_pct: 85.0,
            max_on_target_streak_ms: 0.0,
            sector_settings: None,
            modified_epoch_secs: 0,
            duration_sec: 60.0,
            cm_per_360: None,
        }
    }

    #[test]
    fn w7_k2_size_boundaries_and_partial_inventories() {
        assert_eq!(format_bytes_human(0), "0 B");
        assert_eq!(format_bytes_human(1023), "1023 B");
        assert_eq!(format_bytes_human(1 << 40), "1.00 TB");
        assert_eq!(format_bytes_human(u64::MAX), "16.00 EB");
        for total in [0, 1, 1024, u64::MAX] {
            for n in [0, 1, 1024, u64::MAX] {
                let frac = storage_fraction(n, total);
                assert!((0.0..=1.0).contains(&frac));
                if total == 0 { assert_eq!(frac, 0.0); }
            }
        }
    }

    #[test]
    fn w7_k2_missing_or_unreadable_inventory_and_empty_delete() {
        let tmp = crate::temp_util::StagingTempDir::with_prefix("inventory-").unwrap();
        let path = tmp.path().join("测试🎯");
        assert_eq!(scan_storage_inventory(&path, &[]).total_files, 0);
        std::fs::write(&path, b"bad").unwrap();
        assert!(scan_storage_inventory(&path, &[]).files.is_empty());
        assert_eq!(delete_storage_paths_safely(tmp.path(), &[]), (0, 0, vec![]));
        assert!(check_storage_dir(&path).is_err());
        assert!(path.is_file());
    }

    #[test]
    fn w7_k2_no_overwrite_after_99_collisions() {
        let tmp = crate::temp_util::StagingTempDir::with_prefix("publish-").unwrap();
        let name = |i| format!("batch_{i}.json");
        for i in 0..100 {
            fs::write(tmp.path().join(name(i)), b"old").unwrap();
        }
        let target = publish_new_export(tmp.path(), name, b"new").unwrap();
        assert_eq!(target, tmp.path().join(name(100)));
        assert_eq!(fs::read(target).unwrap(), b"new");
        assert_eq!(fs::read(tmp.path().join(name(99))).unwrap(), b"old");
    }

    #[test]
    fn test_format_bytes_human() {
        assert_eq!(format_bytes_human(512), "512 B");
        assert_eq!(format_bytes_human(2048), "2.0 KB");
        assert_eq!(format_bytes_human(3 * 1024 * 1024), "3.00 MB");
        assert_eq!(format_bytes_human(2 * 1024 * 1024 * 1024), "2.00 GB");
    }

    #[test]
    fn shared_folder_candidates_require_telemetry_ownership() {
        let root = mk_temp_root("shared");
        let canon = fs::canonicalize(&root).unwrap();
        let unrelated = [
            "index.html",
            "some.log",
            "reports/other_1700000000.html",
            "reports/other.htm",
            "reports/telemetry_reconcile.log",
            "AI Coach/template.html",
            "AI Coach/exported_sessions/manual.log",
            "briefs/customer.txt",
            "other/telemetry_reconcile.log",
            "sessions/state/notes.json",
        ];
        for rel in unrelated {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "<!doctype html><title>Personal</title>").unwrap();
            assert!(cleanup_candidate(&root, &canon, &path).is_none(), "{rel}");
        }
        let report = root.join("reports/test_1700000001.html");
        let log = root.join("telemetry_reconcile.log");
        fs::write(&report, "<!doctype html><title>test · 3D 遥测战报</title>").unwrap();
        fs::write(&log, "test").unwrap();
        let inv = scan_storage_inventory(&root, &[]);
        assert_eq!(inv.summary(StorageCategory::HtmlReports).unwrap().file_count, 1);
        assert_eq!(inv.summary(StorageCategory::DiagnosticLogs).unwrap().file_count, 1);
        assert_eq!(inv.summary(StorageCategory::AiExportsAndBriefs).unwrap().file_count, 0);
        assert!(cleanup_candidate(&root, &canon, &report).is_some());
        assert!(cleanup_candidate(&root, &canon, &log).is_some());
        fs::write(&report, "<!doctype html><title>Personal</title>").unwrap();
        assert!(cleanup_candidate(&root, &canon, &report).is_none());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stale_personal_json_is_not_a_session_or_replay() {
        let root = crate::temp_util::StagingTempDir::with_prefix("kw-shared-json-").unwrap();
        let dir = root.path().join("sessions");
        fs::create_dir_all(&dir).unwrap();
        let paths = [dir.join("notes.json"), dir.join("notes.replay.json")];
        for path in &paths {
            fs::write(path, r#"{"notes":"keep"}"#).unwrap();
            fs::File::options().write(true).open(path).unwrap()
                .set_modified(SystemTime::now() - std::time::Duration::from_secs(31 * 86_400))
                .unwrap();
        }
        let inv = scan_storage_inventory(root.path(), &[]);
        for kind in [StorageCategory::SessionReports, StorageCategory::ReplaySidecars] {
            assert_eq!(inv.summary(kind).unwrap().older_30d_count, 0);
        }
        assert_eq!(delete_storage_paths_safely(root.path(), &paths).0, 0);
        assert!(paths.iter().all(|path| path.is_file()));
    }

    #[test]
    fn test_scan_classification_and_safe_deletion_protects_memory() {
        let root = mk_temp_root("scan");
        let ses_dir = root.join("sessions").join("2026-11-30");
        let exp_dir = root.join("AI Coach").join("exported_sessions");
        let mem_dir = root.join("AI Coach").join("memory");
        let state_dir = root.join("AI Coach").join("state");
        fs::create_dir_all(&ses_dir).unwrap();
        fs::create_dir_all(&exp_dir).unwrap();
        fs::create_dir_all(&mem_dir).unwrap();
        fs::create_dir_all(&state_dir).unwrap();

        let real_report = ses_dir.join("real_run.json");
        let empty_report = ses_dir.join("empty_run.json");
        let replay_file = ses_dir.join("real_run.replay.json");
        let ai_export = exp_dir.join("batch_01.json");
        let reports = root.join("reports");
        fs::create_dir_all(&reports).unwrap();
        let html_file = reports.join("session_1700000000.html");
        let log_file = root.join("telemetry_reconcile.log");
        let mem_file = mem_dir.join("profile.md");
        let state_file = state_dir.join("coach_state.json");

        let report = crate::types::AiCoachSessionReport::default();
        let real = serde_json::to_vec_pretty(&report).unwrap();
        let empty = serde_json::to_vec(&report).unwrap();
        let replay = serde_json::to_vec(&crate::types::SessionReplayData::default()).unwrap();
        let reports_size = (real.len() + empty.len()) as u64;
        let sessions_size = reports_size + replay.len() as u64;
        fs::write(&real_report, &real).unwrap();
        fs::write(&empty_report, &empty).unwrap();
        fs::write(&replay_file, &replay).unwrap();
        fs::write(&ai_export, vec![b'd'; 80]).unwrap();
        let mut html = "<!doctype html><title>test · 3D Telemetry Report</title>".as_bytes().to_vec();
        html.resize(60, b' ');
        fs::write(&html_file, html).unwrap();
        fs::write(&log_file, vec![b'f'; 30]).unwrap();
        fs::write(&mem_file, vec![b'm'; 50]).unwrap();
        fs::write(&state_file, vec![b's'; 70]).unwrap();

        let summaries = vec![
            mk_summary(real_report.clone(), false, false),
            mk_summary(empty_report.clone(), true, false),
        ];

        let inv = scan_storage_inventory(&root, &summaries);
        assert_eq!(inv.total_files, 8);
        assert_eq!(inv.total_bytes, sessions_size + 290);

        let rep_sum = inv.summary(StorageCategory::SessionReports).unwrap();
        assert_eq!(rep_sum.file_count, 2);
        assert_eq!(rep_sum.total_bytes, reports_size);
        assert_eq!(rep_sum.empty_or_synthetic_count, 1);
        assert_eq!(rep_sum.empty_or_synthetic_bytes, empty.len() as u64);

        let rpl_sum = inv.summary(StorageCategory::ReplaySidecars).unwrap();
        assert_eq!(rpl_sum.file_count, 1);
        assert_eq!(rpl_sum.total_bytes, replay.len() as u64);

        let exp_sum = inv.summary(StorageCategory::AiExportsAndBriefs).unwrap();
        assert_eq!(exp_sum.file_count, 1);
        assert_eq!(exp_sum.total_bytes, 80);

        assert_eq!(inv.summary(StorageCategory::HtmlReports).unwrap().total_bytes, 60);
        assert_eq!(inv.summary(StorageCategory::DiagnosticLogs).unwrap().total_bytes, 30);
        assert_eq!(
            inv.summary(StorageCategory::ProtectedWorkspace).unwrap().total_bytes,
            120
        );

        // 安全删除：尝试同时传入 memory/state 与空局/回放/日志，核心保护文件必须被硬拦截
        let (cnt, freed, _) = delete_storage_paths_safely(
            &root,
            &[
                empty_report.clone(),
                real_report.clone(),
                replay_file.clone(),
                mem_file.clone(),
                state_file.clone(),
            ],
        );
        assert_eq!(cnt, 3);
        assert_eq!(freed, sessions_size);
        assert!(!empty_report.exists());
        assert!(!real_report.exists());
        assert!(!replay_file.exists());
        assert!(mem_file.exists(), "AI Coach/memory/ 文件绝对不得被删除");
        assert!(state_file.exists(), "AI Coach/state/ 文件绝对不得被删除");
        assert!(!ses_dir.exists(), "空日期子目录应自动清理");
        assert!(root.join("sessions").exists(), "sessions 根目录应保留");

        let _ = fs::remove_dir_all(&root);
    }
}
