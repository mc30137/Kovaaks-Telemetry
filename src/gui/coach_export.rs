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
    is_backfill_coordinate_system, matches_session_filters, KpiMetricMode,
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
mod goals;
mod goals_view;
mod help_dialog;
mod prescription_card;
pub(crate) use prescription_card::render_active_prescription_card;
pub(crate) use goals::GoalEvidence;
mod queue_cards;
mod queue_row;
mod session_queue;
mod ledger;
mod models;
mod objective;
mod progress;
mod token_estimate;

pub use export_io::{export_sessions_for_web_ai_with_tier, export_sessions_to_ai_coach_with_tier};
use export_io::{invalidate_rejected_exported_session, load_companion_replay};
use ledger::{coach_state_for_write, lock_coach_ledger, now_iso8601_utc};
pub use ledger::{delete_sessions_from_ai_coach, load_coach_state};
pub(crate) use models::CoachPageAction;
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
use progress::{normalize_key, unique_sessions, CoachSessionIndex};
pub use progress::{canonical_session_key, evaluate_prescription_progress};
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
    goals: goals::Controller,
    compact_show_queue: bool,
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
            goals: goals::Controller::default(),
            compact_show_queue: false,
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
    pub(crate) fn poll_training_goals(&mut self, save_dir: &Path, sessions: &[SessionSummaryEntry], sequence: u64) {
        self.goals.poll(save_dir, sessions, sequence);
    }

    /// 重新从磁盘 `<save_dir>/ai coach/state/coach_state.json` 加载状态（进入页面或导出后调用）
    pub(crate) fn reload_state(&mut self, save_dir: &Path) {
        if self
            .loaded_for_dir
            .as_deref()
            .is_some_and(|dir| dir != save_dir)
        {
            self.reset_transient_ui();
            self.selected_keys.clear();
            self.date_filter = None;
            self.last_web_export_file = None;
            self.feedback = None;
        }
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
        unique_sessions(sessions)
            .into_iter()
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
        unique_sessions(sessions)
            .into_iter()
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

    #[cfg(test)]
    pub(crate) fn show_compact_queue_for_test(&mut self, show: bool) {
        self.compact_show_queue = show;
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
        let queue = unique_sessions(sessions);
        let mut dates = BTreeMap::new();
        for &entry in &queue {
            if !entry.date_day.is_empty() {
                *dates.entry(entry.date_day.clone()).or_insert(0usize) += 1;
            }
            if self.exclude_synthetic_empty && (entry.is_synthetic || entry.is_empty_run) {
                continue;
            }
            match ledger.status(entry) {
                CoachSessionStatus::NotExported => {
                    if !entry.is_incomplete && !entry.had_pause {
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
        let selected_entries: Vec<_> = queue
            .iter()
            .copied()
            .filter(|e| self.selected_keys.contains(&canonical_session_key(e)))
            .collect();
        let selected_len = selected_entries.len();
        if selected_len != self.selected_keys.len() {
            self.selected_keys = selected_entries
                .iter()
                .map(|e| canonical_session_key(e))
                .collect();
        }

        if self
            .date_filter
            .as_ref()
            .is_some_and(|d| !dates.contains_key(d))
        {
            self.date_filter = None;
        }
        let available_dates: Vec<_> = dates.into_iter().rev().collect();
        let query_lower = self.search_query.trim().to_lowercase();
        let filtered_entries: Vec<_> = queue.iter().copied()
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
        // After the primary navigation rail, two independent panels need enough width.
        // At high zoom/narrow window, use the SAME queue and workspace as two single panes.
        // Selection/filter state lives in this controller regardless of panel presentation.
        let compact = ctx.available_rect().width() < 850.0;
        if compact {
            egui::TopBottomPanel::top("coach_compact_panes")
                .frame(
                    egui::Frame::none()
                        .fill(palette::BG_ROOT)
                        .inner_margin(Margin::symmetric(12.0, 6.0)),
                )
                .show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        render_segmented_pill_bar(
                            ui, &mut self.compact_show_queue,
                            &[
                                (false, tr(lang, "教练工作台", "Coach workspace")),
                                (true, tr(lang, "对局列表", "Session queue")),
                            ],
                        );
                        ui.label(
                            RichText::new(format!("{} {}", tr(lang, "已选", "Selected"), selected_len))
                                .size(type_scale::CAPTION)
                                .color(palette::TEXT_SECONDARY),
                        );
                    });
                });
        }
        let refresh_requested = if !compact || self.compact_show_queue {
            session_queue::render_queue(
            ctx, lang,
            session_queue::QueueSnapshot {
                sessions: &queue,
                available_dates: &available_dates,
                filtered_entries: &filtered_entries,
                selected_len,
                has_active_filter,
                ledger: &ledger,
            },
            session_queue::QueueControls {
                search_query: &mut self.search_query,
                status_filter: &mut self.status_filter,
                date_filter: &mut self.date_filter,
                category_filter: &mut self.category_filter,
                exclude_synthetic_empty: &mut self.exclude_synthetic_empty,
                selected_keys: &mut self.selected_keys,
                pending_delete_confirm: &mut self.pending_delete_confirm,
                pending_tier3_confirm: &mut self.pending_tier3_confirm,
                feedback: &mut self.feedback,
                #[cfg(test)]
                last_full_replay_btn_rect: &mut self.last_full_replay_btn_rect,
                #[cfg(test)]
                last_row_body_rect: &mut self.last_row_body_rect,
            },
            compact,
            )
        } else { false };

        // Finish this frame's sidebar with one ledger snapshot; refresh for the next repaint.
        if refresh_requested {
            self.reload_state(save_dir);
            ctx.request_repaint();
        }

        // ====================================================================
        // 2. 右侧主工作区：页头、状态 KPI、今日练习清单与双通道导出工作台
        // ====================================================================
        if !compact || !self.compact_show_queue {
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
                        let info = |ui: &mut egui::Ui| {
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
                            };
                            let buttons = |ui: &mut egui::Ui| {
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
                            };
                            if compact {
                                info(ui);
                                ui.horizontal_wrapped(buttons);
                            } else {
                                ui.horizontal_wrapped(|ui| {
                                    ui.vertical(info);
                                    ui.with_layout(Layout::right_to_left(Align::Center), buttons);
                                });
                            }

                        ui.add_space(10.0);

                        queue_cards::render_queue_kpis(
                            ui, lang, avail_w,
                            queue_cards::QueueCounts {
                                total_pool, count_unexported, count_exported, count_analyzed, selected_len,
                            },
                        );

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

                        goals_view::render(ui, &mut self.goals, lang, save_dir);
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

                        queue_cards::render_selection_preview(
                            ui, lang, &selected_entries,
                            &mut self.selected_keys, self.batch_replay_tier,
                        );

                        ui.add_space(8.0);
                    });
            });
        }

        // ====================================================================
        // 3. 二级说明弹窗与单局三档确认弹窗（置于 Order::Tooltip 最顶层）
        // ====================================================================
        if let Some(topic) = self.active_help_topic {
            if help_dialog::show(ctx, lang, save_dir, topic) {
                self.active_help_topic = None;
            }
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
                    .fill(palette::BG_CANVAS)
                    .stroke(Stroke::new(1., palette::BORDER_SUBTLE))
                    .rounding(crate::gui::widgets::CARD_ROUNDING)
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
                                let pill_rounding = crate::gui::widgets::INSET_ROUNDING;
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
                                        Stroke::new(1.0, palette::tint(Color32::WHITE, (palette::SPECULAR_TOP.a() as f32 * t) as u8)),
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
                let one_click_bg = if unexported_len > 0 {
                    palette::accent()
                } else {
                    palette::TEXT_MUTED
                };
                let one_click_btn = egui::Button::new(
                    RichText::new(one_click_label)
                        .size(type_scale::BODY)
                        .bold()
                        .color(palette::contrast_text_on(one_click_bg)),
                )
                .fill(one_click_bg)
                .stroke(Stroke::NONE)
                .rounding(crate::gui::widgets::INSET_ROUNDING)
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
                .stroke(Stroke::new(1., palette::BORDER_SUBTLE))
                .rounding(crate::gui::widgets::INSET_ROUNDING)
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
                .rounding(crate::gui::widgets::INSET_ROUNDING)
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
                let web_bg = if selected_len > 0 {
                    palette::VIOLET
                } else {
                    palette::TEXT_MUTED
                };
                let web_sel_btn = egui::Button::new(
                    RichText::new(web_sel_label)
                        .size(type_scale::BODY)
                        .bold()
                        .color(palette::contrast_text_on(web_bg)),
                )
                .fill(web_bg)
                .stroke(Stroke::NONE)
                .rounding(crate::gui::widgets::INSET_ROUNDING)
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
                .stroke(Stroke::new(1., palette::BORDER_SUBTLE))
                .rounding(crate::gui::widgets::INSET_ROUNDING)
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
                    palette::tint(palette::chart_secondary(), 179),
                ))
                .rounding(crate::gui::widgets::INSET_ROUNDING)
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
                    palette::tint(Color32::BLACK, 185),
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
                let dialog = egui::Frame::none()
                    .fill(palette::BG_CARD)
                    .stroke(Stroke::new(1., palette::BORDER_SUBTLE))
                    .rounding(crate::gui::widgets::CARD_ROUNDING)
                    .shadow(egui::epaint::Shadow {
                        offset: Vec2::new(0.0, 8.0),
                        blur: 24.0,
                        spread: 2.0,
                        color: palette::tint(Color32::BLACK, 210),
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
                            .stroke(Stroke::new(1., palette::BORDER_SUBTLE))
                            .rounding(crate::gui::widgets::INSET_ROUNDING)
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
                                            .color(palette::contrast_text_on(palette::RED)),
                                    )
                                    .fill(palette::RED)
                                    .rounding(crate::gui::widgets::INSET_ROUNDING)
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
                                    .stroke(Stroke::new(1., palette::BORDER_SUBTLE))
                                    .rounding(crate::gui::widgets::INSET_ROUNDING)
                                    .min_size(Vec2::new(84.0, 29.0)),
                                )
                                .clicked()
                            {
                                close_confirm = true;
                            }
                        });
                    });
                crate::gui::widgets::paint_left_accent_bar(ui, dialog.response.rect, palette::RED);
            });

        if execute_delete {
            let target_paths: BTreeSet<_> = confirm
                .items
                .iter()
                .map(|i| (i.path.as_path(), i.key.as_str()))
                .collect();
            let targets: Vec<&SessionSummaryEntry> = sessions
                .iter()
                .filter(|e| {
                    target_paths.contains(&(e.path.as_path(), canonical_session_key(e).as_str()))
                })
                .collect();
            let deleted_ok = match delete_sessions_from_ai_coach(save_dir, &targets) {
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
                    true
                }
                Err(err) => {
                    // A later index or copy cleanup error can follow successful source deletion.
                    self.reload_state(save_dir);
                    self.feedback = Some((true, err));
                    targets.iter().any(|e| matches!(e.path.try_exists(), Ok(false)))
                }
            };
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
                    palette::tint(Color32::BLACK, 185),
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
                    .fill(palette::BG_CARD)
                    .stroke(Stroke::new(1., palette::BORDER_SUBTLE))
                    .rounding(crate::gui::widgets::CARD_ROUNDING)
                    .shadow(egui::epaint::Shadow {
                        offset: Vec2::new(0.0, 8.0),
                        blur: 24.0,
                        spread: 2.0,
                        color: palette::tint(Color32::BLACK, 210),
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
                                            .color(palette::contrast_text_on(palette::VIOLET)),
                                    )
                                    .fill(palette::VIOLET)
                                    .rounding(crate::gui::widgets::INSET_ROUNDING)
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
                                    .stroke(Stroke::new(1., palette::BORDER_SUBTLE))
                                    .rounding(crate::gui::widgets::INSET_ROUNDING)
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
            if let Some(target_entry) = unique_sessions(sessions)
                .into_iter()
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

    let strip = show_inset(ui, |ui| {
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
    crate::gui::widgets::paint_left_accent_bar(ui, strip.rect, fg);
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

#[cfg(test)]
mod tests;

#[cfg(test)]
mod w7_k2 {
    use super::*;
    use crate::temp_util::StagingTempDir;

    fn sample() -> (StagingTempDir, SessionSummaryEntry) {
        let tmp = StagingTempDir::with_prefix("coach-boundary-").unwrap();
        let dir = tmp.path().join("sessions");
        fs::create_dir_all(&dir).unwrap();
        let mut report = AiCoachSessionReport::default();
        report.session_meta.scenario_name = "Pasu".into();
        report.session_meta.timestamp_utc = "2026-12-24T12:00:00Z".into();
        report.session_meta.duration_sec = 60.0;
        report.session_meta.integrity_check.telemetry_shots_fired = 20;
        fs::write(dir.join("run.json"), serde_json::to_vec(&report).unwrap()).unwrap();
        let mut runs = Vec::new();
        crate::gui::data::scan_sessions_recursive_one_level(&dir, &mut runs);
        (tmp, runs.pop().unwrap())
    }

    #[test]
    fn paths_rejected_before_source_or_destination_changes() {
        let (tmp, mut e) = sample();
        let save = tmp.path();
        let original = e.path.clone();
        let victim = save.join("victim.json");
        fs::write(&victim, b"keep").unwrap();
        for day in ["..", "../..", r"C:\temp", "....-..-..", r"2026-12-2\"] {
            e.date_day = day.into();
            assert!(export_io::export_sessions_to_ai_coach(save, &[&e]).is_err());
            assert!(delete_sessions_from_ai_coach(save, &[&e]).is_err());
        }
        assert!(original.is_file());
        assert_eq!(fs::read(victim).unwrap(), b"keep");
        e.date_day.clear();
        for name in [
            "CON.json",
            "com1.json",
            "NuL .json",
            "PRN.json",
            "x.json.",
            "x.json ",
            "x:stream.json",
            "x.replay.json",
            "manifest.json",
            r"..\victim.json",
            "/victim.json",
            "a\0b.json",
        ] {
            e.file_name = name.into();
            e.path = save.join("sessions").join(name);
            assert!(
                export_io::validate_batch(save, &[&e], true).is_err(),
                "{name}"
            );
        }
        assert!(!ai_coach_dir_for_save_dir(save).exists());
    }

    #[test]
    fn duplicate_rows_publish_once_per_channel() {
        let (tmp, e) = sample();
        let entries = [&e, &e, &e];
        let local = export_io::export_sessions_to_ai_coach(tmp.path(), &entries).unwrap();
        let web = export_io::export_sessions_for_web_ai(
            tmp.path(),
            &entries,
            WebAiExportFormat::CombinedJson,
            UiLang::En,
        )
        .unwrap();
        assert_eq!((local.exported_count, local.skipped_count), (1, 2));
        assert_eq!((web.exported_count, web.skipped_count), (1, 2));
        let bundle: Value = serde_json::from_slice(&fs::read(web.output_file).unwrap()).unwrap();
        assert_eq!(bundle["sessions"].as_array().unwrap().len(), 1);
        let state = load_coach_state(&ai_coach_dir_for_save_dir(tmp.path()));
        assert_eq!(state.exported.len(), 1);
    }

    #[test]
    fn manifest_duplicates_and_lost_sidecar_reconcile_against_disk() {
        let (tmp, e) = sample();
        let coach = ai_coach_dir_for_save_dir(tmp.path());
        let local = export_io::export_sessions_to_ai_coach(tmp.path(), &[&e]).unwrap();
        let manifest = local.target_dir.join("manifest.json");
        let key = canonical_session_key(&e);
        let mut m: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        let mut stale = m["sessions"][0].clone();
        stale["replay_tier"] = "L1".into();
        let rows = m["sessions"].as_array_mut().unwrap();
        rows.push(stale);
        for _ in 0..2 {
            fs::write(&manifest, m.to_string()).unwrap();
            assert!(load_coach_state(&coach).exported.contains_key(&key));
            m["sessions"].as_array_mut().unwrap().reverse();
        }
        let ledger = coach.join("state/coach_state.json");
        let mut state: Value = serde_json::from_slice(&fs::read(&ledger).unwrap()).unwrap();
        let replay = format!("exported_sessions/{}/run.replay.json", e.date_day);
        state["exported"][&key]["replay_rel_path"] = replay.clone().into();
        state["exported"][&key]["replay_tier"] = "L3".into();
        fs::write(ledger, state.to_string()).unwrap();
        m["sessions"][0]["replay_tier"] = "L3".into();
        m["sessions"][0]["replay_rel_path"] = replay.clone().into();
        fs::write(manifest, m.to_string()).unwrap();
        assert!(load_coach_state(&coach).exported.is_empty());
        fs::write(coach.join(replay), "{}").unwrap();
        assert!(load_coach_state(&coach).exported.contains_key(&key));
    }

    #[test]
    fn stale_copy_cleanup_failure_keeps_export_retryable() {
        let (tmp, e) = sample();
        let local = export_io::export_sessions_to_ai_coach(tmp.path(), &[&e]).unwrap();
        let key = canonical_session_key(&e);
        let blocked = local.target_dir.join(&key).with_extension("replay.json");
        fs::create_dir(&blocked).unwrap();
        let result = export_io::export_sessions_to_ai_coach(tmp.path(), &[&e]);
        assert!(result.is_err());
        let coach = ai_coach_dir_for_save_dir(tmp.path());
        assert!(ledger::pending_export_keys(&coach).unwrap().contains(&key));
        assert!(load_coach_state(&coach).exported.is_empty());
        fs::remove_dir(blocked).unwrap();
        export_io::export_sessions_to_ai_coach(tmp.path(), &[&e]).unwrap();
        assert!(ledger::pending_export_keys(&coach).unwrap().is_empty());
    }

    #[test]
    fn pending_bom_duplicate_slashes_and_corruption() {
        let (tmp, e) = sample();
        let coach = ai_coach_dir_for_save_dir(tmp.path());
        export_io::export_sessions_to_ai_coach(tmp.path(), &[&e]).unwrap();
        let path = coach.join("state/.export-pending-v1.json");
        let key = canonical_session_key(&e);
        let keys = serde_json::json!([key, key.replace('/', "\\")]);
        fs::write(&path, format!("\u{feff}{keys}")).unwrap();
        assert_eq!(ledger::pending_export_keys(&coach).unwrap().len(), 1);
        assert!(load_coach_state(&coach).exported.is_empty());
        for bytes in [b"[".as_slice(), br#"["../run.json"]"#, br#"[""]"#, b"\xff"] {
            fs::write(&path, bytes).unwrap();
            assert!(export_io::export_sessions_to_ai_coach(tmp.path(), &[&e]).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        fs::write(&path, keys.to_string()).unwrap();
        export_io::export_sessions_to_ai_coach(tmp.path(), &[&e]).unwrap();
        assert!(!path.exists());
        assert!(load_coach_state(&coach).exported.contains_key(&key));
    }

    #[test]
    fn newest_analysis_survives_legacy_markers_in_either_order() {
        let (tmp, e) = sample();
        let coach = ai_coach_dir_for_save_dir(tmp.path());
        fs::create_dir_all(coach.join("state")).unwrap();
        let key = canonical_session_key(&e);
        let mut records = [
            serde_json::json!({"key":key, "summary":"new", "analyzed_at":"2026-12-25T01:00:00Z"}),
            serde_json::json!({"key":key, "summary":"old", "analyzed_at":"2026-12-24T01:00:00Z"}),
        ];
        for _ in 0..2 {
            let state = serde_json::json!({"analyzed": records, "analyzed_files": {&key:true}});
            fs::write(coach.join("state/coach_state.json"), state.to_string()).unwrap();
            assert_eq!(load_coach_state(&coach).analyzed[&key].summary, "new");
            records.reverse();
        }
    }

    #[test]
    fn queue_and_prescription_use_same_unique_runs_after_rescan() {
        let (tmp, mut e) = sample();
        let mut page = CoachExportPage::default();
        page.reload_state(tmp.path());
        page.selected_keys.insert(canonical_session_key(&e));
        page.pending_tier3_confirm = Some(estimate_session_tier_tokens(&e));
        e.is_empty_run = false;
        e.is_synthetic = false;
        let mut stale = e.clone();
        stale.modified_epoch_secs = 0;
        stale.accuracy_pct = f32::NAN;
        let rx = AiTrainingPrescription {
            items: vec![models::PrescribedScenarioItem {
                scenario_name: e.scenario_name.clone(),
                target_runs: 2,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut runs = [e, stale];
        for _ in 0..2 {
            assert_eq!(page.count_pending_unexported(&runs), 1);
            let p = evaluate_prescription_progress(&rx, &runs);
            assert_eq!(p[0].completed_runs, 1);
            assert!(p[0].avg_accuracy_pct.unwrap().is_finite());
            runs.reverse();
        }
        page.reload_state(&tmp.path().join("another"));
        assert!(page.selected_keys.is_empty() && page.pending_tier3_confirm.is_none());
    }

    #[test]
    fn utf8_estimates_saturate_and_never_split_scalars() {
        let (_tmp, mut e) = sample();
        for length in 0..128 {
            e.scenario_name = "🧑‍🎓汉é\u{0301}".repeat(length);
            let overhead = e.scenario_name.len().saturating_sub(48).div_ceil(3);
            assert_eq!(
                estimate_batch_export_tokens(&[&e], AiReplayDetailTier::Tier1Summary, None),
                1050 + overhead
            );
            assert_eq!(
                estimate_batch_export_tokens(
                    &[&e],
                    AiReplayDetailTier::Tier1Summary,
                    Some(WebAiExportFormat::CsvSummary)
                ),
                320 + overhead
            );
        }
        let tier = AiReplayDetailTier::Tier3FullTrajectory;
        for d in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            e.duration_sec = d;
            assert!(estimate_batch_export_tokens(&[&e], tier, None) < usize::MAX);
        }
        e.duration_sec = f64::MAX;
        assert_eq!(
            estimate_batch_export_tokens(&[&e, &e], tier, Some(WebAiExportFormat::MarkdownPrompt)),
            usize::MAX
        );
        assert_eq!(
            format_token_count(usize::MAX).replace(',', ""),
            usize::MAX.to_string()
        );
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
