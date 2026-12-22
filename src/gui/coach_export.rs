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
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{
    self, Align, Color32, Layout, Margin, Pos2, RichText, Rounding, Sense, Stroke, Vec2,
};
use serde::Serialize;
use serde_json::Value;

use crate::collector::perf_watcher::format_epoch_ms_iso8601;
use crate::gui::app::category_accent_color;
use crate::gui::data::{
    collect_available_dates, is_backfill_coordinate_system, matches_session_filters, KpiMetricMode,
    ScenarioCategory, SessionSummaryEntry,
};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::settings::{
    ai_coach_dir_for_save_dir, open_folder_in_explorer, open_folder_or_select_file,
    scaffold_ai_coach_workspace,
};
use crate::gui::theme::{palette, type_scale, RichTextExt};
use crate::gui::widgets::{
    lerp_color, paint_specular_top, render_mini_pill, render_segmented_pill_bar, show_card,
    show_card_compact, show_inset, show_tinted_notice, truncate_str,
};
use crate::types::{AiCoachSessionReport, SessionReplayData};

mod export_io;
mod ledger;
mod models;
mod objective;
mod progress;
mod token_estimate;

#[allow(unused_imports)]
pub use export_io::{
    export_sessions_for_web_ai, export_sessions_for_web_ai_with_tier, export_sessions_to_ai_coach,
    export_sessions_to_ai_coach_with_tier,
};
use export_io::{invalidate_rejected_exported_session, load_companion_replay};
use ledger::{coach_state_for_write, lock_coach_ledger, now_iso8601_utc};
#[allow(unused_imports)]
use ledger::{coach_state_from_ledger, read_coach_ledger, scan_exported_files_into_state};
pub use ledger::{delete_sessions_from_ai_coach, load_coach_state};
pub(crate) use models::CoachPageAction;
#[allow(unused_imports)]
pub use models::PrescribedScenarioItem;
pub use models::{
    AiReplayDetailTier, AiTrainingPrescription, AnalyzedRecord, CoachSessionStatus, CoachStateFile,
    DeleteSessionsResult, ExportBatchResult, ExportedRecord, PrescribedItemProgress,
    Tier3ConfirmState, WebAiExportFormat, WebAiExportResult,
};
pub use objective::web_ai_exports_dir_for_save_dir;
use objective::{
    build_objective_row, build_tiered_objective_json_value, format_compact_shot_events_block,
    format_replay_digest_for_ai, format_web_ai_csv, format_web_ai_markdown_or_txt,
    web_ai_coach_prompt_text,
};
#[allow(unused_imports)]
use objective::{
    find_weakest_tracking_sector, strip_subjective_fields_from_json_value, ObjectiveSessionRow,
};
use progress::{normalize_key, CoachSessionIndex};
pub use progress::{canonical_session_key, evaluate_prescription_progress};
#[allow(unused_imports)]
use token_estimate::estimate_single_entry_tokens_fast;
use token_estimate::{compute_replay_shape_r_norm, load_replay_sequence_for_session};
pub use token_estimate::{
    estimate_batch_export_tokens, estimate_session_tier_tokens, format_token_count,
};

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
        if sessions.is_empty() {
            return 0;
        }
        let ledger = CoachSessionIndex::new(&self.coach_state);
        sessions
            .iter()
            .filter(|entry| !entry.is_synthetic && !entry.is_empty_run && ledger.is_pending(entry))
            .count()
    }

    /// 按已读水位统计导航角标未读待导出局数（`seen_before_ms == 0` 时返回全部待导出数）。
    pub(crate) fn count_nav_badge_pending(
        &self,
        sessions: &[SessionSummaryEntry],
        seen_before_ms: u64,
    ) -> usize {
        if sessions.is_empty() {
            return 0;
        }
        if seen_before_ms == 0 {
            return self.count_pending_unexported(sessions);
        }
        let ledger = CoachSessionIndex::new(&self.coach_state);
        sessions
            .iter()
            .filter(|entry| {
                !entry.is_synthetic
                    && !entry.is_empty_run
                    && ledger.is_pending(entry)
                    && entry.epoch_ms > seen_before_ms
            })
            .count()
    }

    /// 返回当前有效待导出对局中的最大 `epoch_ms`（无则 `0`），用于计算消除角标水位。
    pub(crate) fn latest_pending_epoch_ms(&self, sessions: &[SessionSummaryEntry]) -> u64 {
        if sessions.is_empty() {
            return 0;
        }
        let ledger = CoachSessionIndex::new(&self.coach_state);
        sessions
            .iter()
            .filter(|entry| !entry.is_synthetic && !entry.is_empty_run && ledger.is_pending(entry))
            .map(|entry| entry.epoch_ms)
            .max()
            .unwrap_or(0)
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
        let ledger = CoachSessionIndex::new(&self.coach_state);
        let mut unexported_targets = Vec::new();
        let mut count_exported = 0usize;
        let mut count_analyzed = 0usize;
        for entry in sessions {
            if self.exclude_synthetic_empty && (entry.is_synthetic || entry.is_empty_run) {
                continue;
            }
            match ledger.status(entry) {
                CoachSessionStatus::NotExported => {
                    if !entry.is_incomplete {
                        unexported_targets.push(entry);
                    }
                }
                CoachSessionStatus::Exported => count_exported += 1,
                CoachSessionStatus::Analyzed => count_analyzed += 1,
            }
        }

        // 待导出卡片和一键导出按钮必须统计同一批完整对局。
        let count_unexported = unexported_targets.len();
        let total_pool = count_unexported + count_exported + count_analyzed;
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
                    return match target_st {
                        CoachSessionStatus::NotExported => ledger.is_pending(e),
                        _ => ledger.status(e) == target_st,
                    };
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
        let mut refresh_requested = false;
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
                            refresh_requested = true;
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
                        (1, tr(lang, "待导出", "Pending")),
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
                                    if ledger.is_pending(e) {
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
                            let (status, analyzed_rec) = ledger.status_and_note(entry);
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

        // Finish this frame's sidebar with one ledger snapshot; refresh for the next repaint.
        if refresh_requested {
            self.reload_state(save_dir);
            ctx.request_repaint();
        }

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
                                let t = crate::gui::motion::animate_bool(
                                    ui.ctx(),
                                    tier_bar_id.with(idx),
                                    active,
                                    crate::gui::motion::MotionTokens::TAB_SWITCH_SEC,
                                );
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
                                                "本局回放文件缺失、损坏或与对局不匹配。将导出可用的报告数据，不含回放轨迹。",
                                                "The replay is missing, damaged, or belongs to another session. The export will include available report data without a replay trajectory.",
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
mod tests;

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
