//! 评分页面（In-App Rating · 六维雷达与手部紧张度诊断，`src/gui/pages/rating.rs`）。
//!
//! 所有应用内评分严格仅限前端渲染与便携离线 HTML 战报导出，绝不写入任何导出给 AI Coach 的 JSON。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Layout, Margin, Pos2, Rect, RichText, Rounding, Sense,
    Stroke, Vec2,
};

use crate::gui::data::{
    collect_available_scenarios_by_recency, is_backfill_coordinate_system,
    is_synthetic_scenario_hash, SessionSummaryEntry,
};
use crate::gui::html_report::export_html_report_to_dir;
use crate::gui::i18n::{tr, UiLang};
use crate::gui::local_insights::{
    aggregate_period_insights, compute_local_session_insights, HandTensionInsight,
    LocalSessionInsights,
};
use crate::gui::theme::{palette, type_scale, RichTextExt};
use crate::gui::widgets::{
    render_mini_pill, render_section_card, render_section_card_with_badge,
    render_segmented_pill_bar, truncate_str,
};
use crate::types::{AiCoachSessionReport, SensitivityMeta};

use super::overview::{resolve_trend_range, OverviewTrendScope};
use super::{format_day_key, format_duration_compact, parse_ymd_days, today_days_local, PageNavActions};

/// 评分页评估周期（单局 / 一天 / 一周 / 一个月 / 自定义 / 全部时间）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum RatingTimeScope {
    #[default]
    SingleSession,
    Day,
    Week,
    Month,
    Custom,
    AllTime,
}

/// 单局评分缓存键：`(文件路径, 修改时间戳, 语言索引, 握法, 备用cm360*100)`
type RatingCacheKey = (PathBuf, u64, u8, String, i64);

/// 评分页面交互状态与惰性单局评分缓存（由主应用持久化保留）
#[derive(Debug, Default)]
pub(crate) struct RatingUiState {
    pub scope: RatingTimeScope,
    /// 自定义日期范围起始日（`"YYYY-MM-DD"`，空串表示尚未填写）
    pub custom_start: String,
    /// 自定义日期范围结束日（`"YYYY-MM-DD"`，空串表示尚未填写）
    pub custom_end: String,
    /// 按训练项目筛选（`None` = 全部项目）
    pub selected_scenario: Option<String>,
    /// 动作波动全程 10 段走势展开状态（默认收起保持首屏简洁）
    pub show_tension_segments: bool,
    /// 瞄准常识白话速览卡片展开状态（默认收起保持首屏简洁）
    pub show_aim_guide: bool,
    /// 多局周期聚合用的单局评分缓存（避免重复读取 JSON 文件）
    insights_cache: HashMap<RatingCacheKey, Option<LocalSessionInsights>>,
}

impl RatingUiState {
    /// 清空已缓存的单局评分（切换数据目录或强制刷新时调用）
    pub(crate) fn clear_cache(&mut self) {
        self.insights_cache.clear();
    }
}

/// 解析评分页时间周期对应的本地自然日闭区间；单局与全部时间返回 `None`
pub(crate) fn resolve_rating_date_range(
    scope: RatingTimeScope,
    custom_start: &str,
    custom_end: &str,
    today: i64,
) -> Option<(i64, i64)> {
    match scope {
        RatingTimeScope::SingleSession | RatingTimeScope::AllTime => None,
        RatingTimeScope::Day => Some((today, today)),
        RatingTimeScope::Week => Some((today - 6, today)),
        RatingTimeScope::Month => Some((today - 29, today)),
        RatingTimeScope::Custom => Some(resolve_trend_range(
            OverviewTrendScope::Custom,
            custom_start,
            custom_end,
            today,
        )),
    }
}

/// 判断单局摘要是否满足评分准入口径（仅完整 3D 遥测局，排除空局/缺帧/回填/合成演示）。
fn is_rating_eligible_summary(s: &SessionSummaryEntry) -> bool {
    !s.is_empty_run && !s.is_incomplete && !s.is_backfill && !s.is_synthetic
}

/// 判断单局完整报告是否满足评分准入口径（排除空局、缺帧、回填与合成局）。
fn is_rating_eligible_report(rep: &AiCoachSessionReport) -> bool {
    let ic = &rep.session_meta.integrity_check;
    let is_empty = ic.official_shots_fired.max(ic.telemetry_shots_fired) == 0;
    !is_empty
        && !ic.incomplete_frame_data
        && !ic.incomplete_frames()
        && !is_backfill_coordinate_system(&rep.accuracy_heatmap.coordinate_system)
        && !is_synthetic_scenario_hash(&rep.session_meta.scenario_hash)
}

/// 根据周期和训练项目筛选评分候选对局（自动剔除空局、缺帧、回填与合成局）
pub(crate) fn filter_rating_sessions<'a>(
    sessions: &'a [SessionSummaryEntry],
    scope: RatingTimeScope,
    custom_start: &str,
    custom_end: &str,
    selected_scenario: Option<&str>,
    today: i64,
) -> Vec<&'a SessionSummaryEntry> {
    let range = resolve_rating_date_range(scope, custom_start, custom_end, today);
    let target_scen = selected_scenario.map(str::trim).filter(|s| !s.is_empty());
    sessions
        .iter()
        .filter(|s| is_rating_eligible_summary(s))
        .filter(|s| match target_scen {
            Some(scen) => s.scenario_name.trim() == scen,
            None => true,
        })
        .filter(|s| match range {
            Some((d0, d1)) => parse_ymd_days(&s.date_day).is_some_and(|d| d >= d0 && d <= d1),
            None => true,
        })
        .collect()
}

pub(crate) fn score_accent(score: u8) -> Color32 {
    if score >= 86 {
        palette::GREEN
    } else if score >= 74 {
        palette::accent()
    } else if score >= 62 {
        palette::AMBER
    } else {
        palette::RED
    }
}

fn tension_accent(level: &str) -> Color32 {
    match level {
        "relaxed" => palette::GREEN,
        "mild" => palette::accent(),
        "high" => palette::AMBER,
        _ => palette::RED,
    }
}

struct RatingHeroSummary {
    title: String,
    desc: String,
    pills: Vec<(String, Color32)>,
}

/// 渲染「评分 (In-App Rating)」一级页面：支持单局与一天/一周/一个月/自定义/全部时间周期评估，并支持按项目筛选
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_rating_page(
    ctx: &egui::Context,
    lang: UiLang,
    sessions: &[SessionSummaryEntry],
    selected_session_path: Option<&Path>,
    current_report: Option<&AiCoachSessionReport>,
    fallback_sens: Option<&SensitivityMeta>,
    grip_key: &str,
    data_save_dir: &Path,
    replay: Option<&crate::gui::replay_math::ReplaySequence>,
    rating_state: &mut RatingUiState,
    html_feedback: &mut Option<(bool, String, Option<PathBuf>)>,
) -> PageNavActions {
    let mut actions = PageNavActions::default();
    let today_days = today_days_local();
    let lang_code: u8 = match lang {
        UiLang::Zh => 0,
        UiLang::En => 1,
    };
    let fallback_cm_bits: i64 = fallback_sens
        .map(|s| (s.cm_per_360 * 100.0).round() as i64)
        .unwrap_or(0);
    let grip_owned = grip_key.to_string();

    egui::CentralPanel::default()
        .frame(
            egui::Frame::none()
                .fill(palette::BG_ROOT)
                .inner_margin(Margin::symmetric(20.0, 16.0)),
        )
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .id_source("rating_page_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "能力评分 & 动作平稳度",
                                "Ability Rating & Motion Stability",
                            ))
                                .size(20.0)
                                .bold()
                                .color(palette::TEXT_PRIMARY),
                        );
                        crate::gui::glossary::help_marker(
                            ui,
                            tr(
                                lang,
                                "应用内六维评估与动作平稳度自查参考：仅用于直观复盘，绝不写入导出给 AI 的 JSON 或客观裁判包。只有完整 3D 遥测局参与评估，缺帧、RawInput 回填、合成局及官方历史（.perf / Stats.csv）均自动跳过。",
                                "In-app 6-axis rating & motion stability self-check: used strictly for local review and never exported to AI Coach JSON. Only complete 3D telemetry runs qualify; incomplete, RawInput-backfilled, synthetic and official (.perf / Stats.csv) runs are skipped.",
                            ),
                        );
                        ui.add_space(4.0);
                        render_mini_pill(
                            ui,
                            tr(lang, "仅完整采集局参与评估", "Complete Runs Only"),
                            palette::TEXT_SECONDARY,
                        );
                    });
                    ui.add_space(8.0);

                    // 第一行筛选栏：时间周期胶囊 + 训练项目下拉筛选
                    let run_unit = tr(lang, "局", " runs");
                    let date_filtered_only = filter_rating_sessions(
                        sessions,
                        rating_state.scope,
                        &rating_state.custom_start,
                        &rating_state.custom_end,
                        None,
                        today_days,
                    );
                    let owned_for_scenarios: Vec<SessionSummaryEntry> =
                        date_filtered_only.iter().map(|s| (*s).clone()).collect();
                    let scenarios_in_scope =
                        collect_available_scenarios_by_recency(&owned_for_scenarios);

                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr(lang, "评估周期:", "Period:"))
                                .size(12.0)
                                .color(palette::TEXT_SECONDARY),
                        );
                        render_segmented_pill_bar(
                            ui,
                            &mut rating_state.scope,
                            &[
                                (RatingTimeScope::SingleSession, tr(lang, "单局", "Run")),
                                (RatingTimeScope::Day, tr(lang, "一天", "1D")),
                                (RatingTimeScope::Week, tr(lang, "一周", "7D")),
                                (RatingTimeScope::Month, tr(lang, "一个月", "30D")),
                                (RatingTimeScope::Custom, tr(lang, "自定义", "Custom")),
                                (RatingTimeScope::AllTime, tr(lang, "全部时间", "All Time")),
                            ],
                        );
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(tr(lang, "训练项目:", "Scenario:"))
                                .size(12.0)
                                .color(palette::TEXT_SECONDARY),
                        );
                        let cur_scen_text = match rating_state.selected_scenario.as_deref() {
                            Some(scen) => {
                                let cnt = scenarios_in_scope
                                    .iter()
                                    .find(|(n, _)| n.trim() == scen.trim())
                                    .map(|(_, c)| *c)
                                    .unwrap_or(0);
                                format!("{} ({}{})", truncate_str(scen, 24), cnt, run_unit)
                            }
                            None => format!(
                                "{} ({}{})",
                                tr(lang, "全部项目", "All Scenarios"),
                                date_filtered_only.len(),
                                run_unit
                            ),
                        };
                        let prev_scen = rating_state.selected_scenario.clone();
                        egui::ComboBox::from_id_source("rating_scenario_combo")
                            .selected_text(cur_scen_text)
                            .width(230.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut rating_state.selected_scenario,
                                    None,
                                    format!(
                                        "{} ({}{})",
                                        tr(lang, "全部项目", "All Scenarios"),
                                        date_filtered_only.len(),
                                        run_unit
                                    ),
                                );
                                for (scen, cnt) in &scenarios_in_scope {
                                    ui.selectable_value(
                                        &mut rating_state.selected_scenario,
                                        Some(scen.clone()),
                                        format!("{} ({}{})", scen, cnt, run_unit),
                                    );
                                }
                            });
                        // 单局模式下若切换了项目且当前选中对局不属于新项目，自动切换至该项目最新一局
                        if rating_state.scope == RatingTimeScope::SingleSession
                            && rating_state.selected_scenario != prev_scen
                        {
                            if let Some(ref scen) = rating_state.selected_scenario {
                                let cur_matches = selected_session_path
                                    .and_then(|sel| sessions.iter().find(|s| s.path == sel))
                                    .is_some_and(|s| {
                                        is_rating_eligible_summary(s)
                                            && s.scenario_name.trim() == scen.trim()
                                    });
                                if !cur_matches {
                                    if let Some(first_hit) = sessions
                                        .iter()
                                        .find(|s| is_rating_eligible_summary(s) && s.scenario_name.trim() == scen.trim())
                                    {
                                        actions.select_session_path = Some(first_hit.path.clone());
                                    }
                                }
                            }
                        }
                    });

                    // 自定义日期范围输入框（首次切换自动填入近 7 天，格式非法红字提示并安全回退）
                    if rating_state.scope == RatingTimeScope::Custom {
                        if rating_state.custom_start.is_empty() {
                            rating_state.custom_start = format_day_key(today_days - 6);
                        }
                        if rating_state.custom_end.is_empty() {
                            rating_state.custom_end = format_day_key(today_days);
                        }
                        let start_ok = parse_ymd_days(&rating_state.custom_start).is_some();
                        let end_ok = parse_ymd_days(&rating_state.custom_end).is_some();
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(tr(lang, "自定义区间 从", "Custom Range From"))
                                    .size(11.5)
                                    .color(palette::TEXT_SECONDARY),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut rating_state.custom_start)
                                    .desired_width(92.0)
                                    .hint_text("YYYY-MM-DD")
                                    .text_color(if start_ok {
                                        palette::TEXT_PRIMARY
                                    } else {
                                        palette::RED
                                    }),
                            );
                            ui.label(
                                RichText::new(tr(lang, "至", "To"))
                                    .size(11.5)
                                    .color(palette::TEXT_SECONDARY),
                            );
                            ui.add(
                                egui::TextEdit::singleline(&mut rating_state.custom_end)
                                    .desired_width(92.0)
                                    .hint_text("YYYY-MM-DD")
                                    .text_color(if end_ok {
                                        palette::TEXT_PRIMARY
                                    } else {
                                        palette::RED
                                    }),
                            );
                            if !start_ok || !end_ok {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "日期格式需为 YYYY-MM-DD（暂按近 7 天统计）",
                                        "Use YYYY-MM-DD (falling back to 7D)",
                                    ))
                                    .size(11.0)
                                    .color(palette::RED),
                                );
                            }
                        });
                    }

                    // 根据评估模式准备用于展示的 Insights 与 Hero 摘要
                    let single_insights = if rating_state.scope == RatingTimeScope::SingleSession {
                        current_report
                            .filter(|r| is_rating_eligible_report(r))
                            .map(|rep| {
                                compute_local_session_insights(rep, fallback_sens, grip_key, lang)
                            })
                    } else {
                        None
                    };

                    if rating_state.scope == RatingTimeScope::SingleSession {
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(tr(lang, "查看对局:", "Session:"))
                                    .size(12.0)
                                    .color(palette::TEXT_SECONDARY),
                            );
                            let filtered_single: Vec<&SessionSummaryEntry> = sessions
                                .iter()
                                .filter(|s| is_rating_eligible_summary(s))
                                .filter(|s| {
                                    rating_state
                                        .selected_scenario
                                        .as_deref()
                                        .is_none_or(|sc| s.scenario_name.trim() == sc.trim())
                                })
                                .take(40)
                                .collect();
                            let current_label = selected_session_path
                                .and_then(|sel| sessions.iter().find(|s| s.path == sel))
                                .map(|s| {
                                    format!(
                                        "{} · {} ({:.1}%)",
                                        s.date_label,
                                        truncate_str(&s.scenario_name, 26),
                                        s.accuracy_pct
                                    )
                                })
                                .unwrap_or_else(|| tr(lang, "尚未选择对局", "No Session").to_string());

                            egui::ComboBox::from_id_source("rating_session_combo")
                                .selected_text(current_label)
                                .width(300.0)
                                .show_ui(ui, |ui| {
                                    for entry in filtered_single {
                                        let selected = selected_session_path == Some(entry.path.as_path());
                                        let item_lbl = format!(
                                            "{} · {} ({:.0} | {:.1}%)",
                                            entry.date_label,
                                            truncate_str(&entry.scenario_name, 24),
                                            entry.official_score,
                                            entry.accuracy_pct
                                        );
                                        if ui.selectable_label(selected, item_lbl).clicked() {
                                            actions.select_session_path = Some(entry.path.clone());
                                        }
                                    }
                                });

                            if let (Some(rep), Some(ins)) = (current_report, single_insights.as_ref()) {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(tr(lang, "导出离线 HTML 战报", "Export HTML Report"))
                                                .size(12.0)
                                                .bold()
                                                .color(palette::TEXT_DARK),
                                        )
                                        .fill(palette::accent())
                                        .stroke(Stroke::NONE)
                                        .rounding(Rounding::same(8.0)),
                                    )
                                    .clicked()
                                {
                                    match export_html_report_to_dir(data_save_dir, rep, ins, lang) {
                                        Ok(path) => {
                                            *html_feedback = Some((
                                                false,
                                                match lang {
                                                    UiLang::Zh => format!("已导出离线战报: {}", path.display()),
                                                    UiLang::En => format!("Exported HTML report: {}", path.display()),
                                                },
                                                Some(path),
                                            ));
                                        }
                                        Err(err) => *html_feedback = Some((true, err, None)),
                                    }
                                }
                            }
                        });

                        if let Some((is_err, ref msg, ref opt_path)) = *html_feedback {
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(msg)
                                        .size(11.5)
                                        .color(if is_err { palette::RED } else { palette::GREEN }),
                                );
                                if let Some(ref p) = opt_path {
                                    if ui
                                        .small_button(tr(lang, "在浏览器中打开", "Open HTML"))
                                        .clicked()
                                    {
                                        #[cfg(windows)]
                                        {
                                            let _ = std::process::Command::new("explorer.exe").arg(p).spawn();
                                        }
                                    }
                                }
                            });
                        }
                    }

                    ui.add_space(12.0);

                    if rating_state.scope == RatingTimeScope::SingleSession
                        && current_report
                            .is_some_and(|r| r.session_meta.integrity_check.incomplete_frames())
                    {
                        render_section_card(
                            ui,
                            tr(lang, "已保留官方成绩", "Official Results Preserved"),
                            |ui| {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "逐帧数据不完整，已保留官方成绩，本局跳过评分。",
                                        "Incomplete frame data. Official results are available in history; rating skipped.",
                                    ))
                                    .size(13.0)
                                    .color(palette::TEXT_MUTED),
                                );
                            },
                        );
                        return;
                    }

                    let resolved: Option<(LocalSessionInsights, RatingHeroSummary)> = if rating_state.scope
                        == RatingTimeScope::SingleSession
                    {
                        match (current_report, single_insights) {
                            (Some(rep), Some(ins)) => {
                                let mut pills = vec![
                                    (
                                        format!("Score {:.1}", rep.session_meta.integrity_check.official_score),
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
                            None
                        } else {
                            let mut keys = Vec::with_capacity(matched.len());
                            for entry in &matched {
                                let key: RatingCacheKey = (
                                    entry.path.clone(),
                                    entry.modified_epoch_secs,
                                    lang_code,
                                    grip_owned.clone(),
                                    fallback_cm_bits,
                                );
                                if !rating_state.insights_cache.contains_key(&key) {
                                    let computed = fs::read_to_string(&entry.path)
                                        .ok()
                                        .and_then(|raw| serde_json::from_str::<AiCoachSessionReport>(&raw).ok())
                                        .filter(is_rating_eligible_report)
                                        .map(|mut rep| {
                                            crate::gui::data::restore_fov_grid(&mut rep);
                                            compute_local_session_insights(&rep, fallback_sens, grip_key, lang)
                                        });
                                    rating_state.insights_cache.insert(key.clone(), computed);
                                }
                                keys.push(key);
                            }
                            let ins_refs: Vec<&LocalSessionInsights> = keys
                                .iter()
                                .filter_map(|k| rating_state.insights_cache.get(k).and_then(|opt| opt.as_ref()))
                                .collect();
                            aggregate_period_insights(&ins_refs, lang).map(|agg_ins| {
                                let n = matched.len();
                                // 实际参与六维聚合的完整采集局数（缺帧 / 回填 / 损坏局已在缓存阶段被剔除）
                                let evaluated = ins_refs.len();
                                let skipped = n.saturating_sub(evaluated);
                                let avg_score = matched.iter().map(|s| s.official_score as f64).sum::<f64>()
                                    / n as f64;
                                let best_score = matched
                                    .iter()
                                    .map(|s| s.official_score)
                                    .fold(f32::NEG_INFINITY, f32::max);
                                let avg_acc = matched.iter().map(|s| s.accuracy_pct as f64).sum::<f64>()
                                    / n as f64;
                                let total_kills: u64 = matched.iter().map(|s| s.kills_total as u64).sum();
                                let total_dur: f64 = matched.iter().map(|s| s.duration_sec.max(0.0)).sum();
                                let range_str = match resolve_rating_date_range(
                                    rating_state.scope,
                                    &rating_state.custom_start,
                                    &rating_state.custom_end,
                                    today_days,
                                ) {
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
                                            (Some(a), Some(b)) if a != b => format!("{} ({} ~ {})", tr(lang, "全部时间", "All Time"), a, b),
                                            (Some(a), _) => format!("{} ({})", tr(lang, "全部时间", "All Time"), a),
                                            _ => tr(lang, "全部时间", "All Time").to_string(),
                                        }
                                    }
                                };
                                let title = rating_state
                                    .selected_scenario
                                    .clone()
                                    .unwrap_or_else(|| tr(lang, "全部训练项目 · 周期综合评估", "All Scenarios · Period Rating").to_string());
                                let desc = if skipped > 0 {
                                    match lang {
                                        UiLang::Zh => format!(
                                            "统计范围：{} · 评估 {} 局完整采集（另跳过 {} 局缺帧/回填/损坏），绝不写入 AI 导出包。",
                                            range_str, evaluated, skipped
                                        ),
                                        UiLang::En => format!(
                                            "Period: {} · {} complete runs evaluated ({} incomplete/backfilled skipped); excluded from AI Coach JSON.",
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
                                (agg_ins, RatingHeroSummary { title, desc, pills })
                            })
                        }
                    };

                    let Some((ref ins, ref hero)) = resolved else {
                        let empty_title = if rating_state.scope == RatingTimeScope::SingleSession {
                            tr(lang, "等待有效对局数据", "Waiting for Session Data")
                        } else {
                            tr(lang, "当前筛选周期内暂无对局", "No Sessions in Selected Period")
                        };
                        let empty_msg = if rating_state.scope == RatingTimeScope::SingleSession {
                            tr(
                                lang,
                                "请先在「历史记录」中选择一局或完成一局 KovaaK's 练习。",
                                "Select a run or finish a KovaaK's challenge to inspect rating.",
                            )
                        } else {
                            tr(
                                lang,
                                "当前时间周期与训练项目组合下没有可用有效对局，可切换为「全部时间」或「全部项目」。",
                                "No valid runs matched this period and scenario filter. Try switching to All Time or All Scenarios.",
                            )
                        };
                        render_section_card(ui, empty_title, |ui| {
                            ui.label(RichText::new(empty_msg).size(13.0).color(palette::TEXT_MUTED));
                            if rating_state.scope != RatingTimeScope::SingleSession {
                                ui.add_space(8.0);
                                if ui
                                    .button(tr(
                                        lang,
                                        "切换为「全部时间 + 全部项目」",
                                        "Reset to All Time & All Scenarios",
                                    ))
                                    .clicked()
                                {
                                    rating_state.scope = RatingTimeScope::AllTime;
                                    rating_state.selected_scenario = None;
                                }
                            }
                        });
                        return;
                    };

                    // 区块 1（首屏第一顺位置顶）：教练核心结论、头号短板与下局目标（含一键 0.25× 慢放）
                    render_section_card_with_badge(
                        ui,
                        tr(lang, "本局核心结论与下局唯一重点", "Core Verdict & Next Run Focus"),
                        &format!(
                            "{} {} · {}/100",
                            tr(lang, "总评", "Grade"),
                            ins.overall_grade,
                            ins.overall_score
                        ),
                        score_accent(ins.overall_score),
                        |ui| {
                            render_takeaways_body(
                                ui,
                                ins,
                                lang,
                                &mut actions,
                                replay
                                    .zip(current_report)
                                    .filter(|_| rating_state.scope == RatingTimeScope::SingleSession),
                            );
                        },
                    );
                    ui.add_space(12.0);

                    // 区块 2：综合评分圆环 + 六维雷达图（双栏共用同一最小正文高度，底边严格齐平）
                    const RATING_PAIR_BODY_HEIGHT: f32 = 246.0;
                    let hero_title = truncate_str(&hero.title, 20);
                    let draw_hero = |ui: &mut egui::Ui| {
                        render_rating_pair_card(
                            ui,
                            &hero_title,
                            Some(hero.title.as_str()),
                            Some((ins.mode_label.as_str(), palette::accent())),
                            RATING_PAIR_BODY_HEIGHT,
                            |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    draw_score_ring(ui, ins.overall_score, ins.overall_grade);
                                    ui.add_space(12.0);
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(tr(
                                                lang,
                                                "应用内综合能力评分",
                                                "Overall In-App Ability Score",
                                            ))
                                            .size(16.0)
                                            .bold()
                                            .color(palette::TEXT_PRIMARY),
                                        );
                                        ui.label(
                                            RichText::new(&hero.desc)
                                                .size(11.5)
                                                .color(palette::TEXT_SECONDARY),
                                        );
                                        ui.add_space(8.0);
                                        ui.horizontal_wrapped(|ui| {
                                            for (text, col) in &hero.pills {
                                                render_mini_pill(ui, text, *col);
                                            }
                                        });
                                    });
                                });
                            },
                        );
                    };

                    let draw_radar = |ui: &mut egui::Ui| {
                        render_rating_pair_card(
                            ui,
                            &format!(
                                "{} · {}/6",
                                tr(lang, "能力雷达图 · 有效分项", "Radar · Measured Axes"),
                                ins.dimensions.len()
                            ),
                            None,
                            None,
                            RATING_PAIR_BODY_HEIGHT,
                            |ui| {
                                draw_radar_canvas(ui, ins, lang);
                            },
                        );
                    };

                    if ui.available_width() >= 840.0 {
                        ui.columns(2, |cols| {
                            draw_hero(&mut cols[0]);
                            draw_radar(&mut cols[1]);
                        });
                    } else {
                        draw_hero(ui);
                        ui.add_space(10.0);
                        draw_radar(ui);
                    }
                    ui.add_space(12.0);

                    // 区块 3：六维分项能力得分卡（宽屏 3×2，窄屏 2×3）
                    render_section_card(
                        ui,
                        tr(lang, "分项指标详评", "Measured Dimensions"),
                        |ui| {
                            let n_cols = if ui.available_width() >= 820.0 { 3 } else { 2 };
                            for chunk in ins.dimensions.chunks(n_cols) {
                                ui.columns(chunk.len(), |cols| {
                                    for (idx, dim) in chunk.iter().enumerate() {
                                        let col = score_accent(dim.score);
                                        egui::Frame::none()
                                            .fill(palette::BG_CARD_ALT)
                                            .stroke(Stroke::new(1.0, palette::BORDER))
                                            .rounding(Rounding::same(10.0))
                                            .inner_margin(Margin::symmetric(12.0, 10.0))
                                            .show(&mut cols[idx], |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new(dim.name)
                                                            .size(13.0)
                                                            .bold()
                                                            .color(palette::TEXT_PRIMARY),
                                                    );
                                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                        render_mini_pill(
                                                            ui,
                                                            &format!("{} {}", dim.score, dim.grade),
                                                            col,
                                                        );
                                                    });
                                                });
                                                ui.add_space(4.0);
                                                let pw = ui.available_width().max(80.0);
                                                let (pr, pp) = ui.allocate_painter(Vec2::new(pw, 6.0), Sense::hover());
                                                pp.rect_filled(pr.rect, Rounding::same(3.0), palette::BG_CANVAS);
                                                let fw = (pr.rect.width() * (dim.score as f32 / 100.0)).max(4.0);
                                                pp.rect_filled(
                                                    Rect::from_min_size(pr.rect.min, Vec2::new(fw, 6.0)),
                                                    Rounding::same(3.0),
                                                    col,
                                                );
                                                ui.add_space(4.0);
                                                ui.label(
                                                    RichText::new(&dim.metric_value)
                                                        .size(12.0)
                                                        .bold()
                                                        .color(palette::accent()),
                                                );
                                                ui.label(
                                                    RichText::new(&dim.summary)
                                                        .size(11.0)
                                                        .color(palette::TEXT_SECONDARY),
                                                );
                                            });
                                    }
                                });
                                ui.add_space(8.0);
                            }
                        },
                    );
                    ui.add_space(12.0);

                    // 区块 3：手部紧张度 0–100 + 可折叠全程 10 段走势热力条
                    draw_hand_tension_card(
                        ui,
                        &ins.tension,
                        lang,
                        &mut rating_state.show_tension_segments,
                    );
                    ui.add_space(12.0);

                    render_sensitivity_comfort_card(ui, ins, lang, &mut actions);
                    ui.add_space(12.0);

                    draw_aim_basics_card(ui, lang, &mut rating_state.show_aim_guide);
                });
        });

    actions
}

fn render_takeaways_body(
    ui: &mut egui::Ui,
    ins: &LocalSessionInsights,
    lang: UiLang,
    actions: &mut PageNavActions,
    replay: Option<(
        &crate::gui::replay_math::ReplaySequence,
        &AiCoachSessionReport,
    )>,
) {
    egui::Frame::none()
        .fill(palette::BG_CARD_ALT)
        .stroke(Stroke::new(1.0, palette::accent()))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(10.0, 8.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(format!("💡 {}", ins.next_session_goal))
                    .size(14.5)
                    .bold()
                    .color(palette::accent()),
            );
        });
    ui.add_space(6.0);
    for iss in &ins.issues {
        egui::Frame::none()
            .fill(palette::BG_CANVAS)
            .stroke(Stroke::new(1.0, palette::AMBER))
            .rounding(Rounding::same(8.0))
            .inner_margin(Margin::symmetric(10.0, 8.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(format!("▲ {}  [{}]", iss.title, iss.metric))
                        .size(12.5)
                        .bold()
                        .color(palette::AMBER),
                );
                ui.label(
                    RichText::new(&iss.detail)
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                );
                if !iss.example_shots.is_empty() {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr(lang, "查看问题枪", "Inspect shots"))
                                .size(11.0)
                                .color(palette::TEXT_MUTED),
                        );
                        for &shot_id in &iss.example_shots {
                            let replay_available = replay
                                .is_some_and(|(seq, r)| seq.shot_time_ms(shot_id, r).is_some());
                            let label = if replay_available {
                                tr(lang, "慢放", "Slow motion")
                            } else {
                                tr(lang, "逐发时序", "Timeline")
                            };
                            if ui.small_button(format!("{label} #{shot_id}")).clicked() {
                                if replay_available {
                                    actions.jump_to_replay_shot = Some(shot_id);
                                } else {
                                    actions.jump_to_shot = Some((shot_id, iss.focus_axis));
                                }
                            }
                        }
                    });
                }
            });
        ui.add_space(6.0);
    }

    for hi in &ins.highlights {
        egui::Frame::none()
            .fill(palette::BG_CANVAS)
            .stroke(Stroke::new(1.0, palette::GREEN))
            .rounding(Rounding::same(8.0))
            .inner_margin(Margin::symmetric(10.0, 8.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    RichText::new(format!("◆ {}  [{}]", hi.title, hi.badge))
                        .size(12.5)
                        .bold()
                        .color(palette::GREEN),
                );
                ui.label(
                    RichText::new(&hi.detail)
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                );
            });
        ui.add_space(6.0);
    }
}

fn render_sensitivity_comfort_card(
    ui: &mut egui::Ui,
    ins: &LocalSessionInsights,
    lang: UiLang,
    actions: &mut PageNavActions,
) {
    render_section_card_with_badge(
        ui,
        tr(lang, "动态灵敏度舒适区间 (±8%)", "Sensitivity Comfort Band (±8%)"),
        tr(lang, "仅供参考", "Reference"),
        palette::chart_secondary(),
        |ui| {
            if let Some(ref sens) = ins.sensitivity_hint {
                ui.horizontal_wrapped(|ui| {
                    render_mini_pill(ui, &sens.band_label, palette::chart_secondary());
                    render_mini_pill(ui, &sens.direction_label, palette::TEAL);
                });
                ui.add_space(8.0);
                ui.label(
                    RichText::new(&sens.summary)
                        .size(12.0)
                        .color(palette::TEXT_SECONDARY),
                );
                ui.add_space(8.0);
                if ui.button(tr(lang, "前往「设置」调整 DPI / 灵敏度", "Adjust in Settings")).clicked() {
                    actions.go_settings = true;
                }
            } else {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "尚未配置 DPI 与游戏灵敏度。可在「设置」中自动读取 KovaaK's weaponsettings.ini 后查看个人 ±8% 舒适适配区间。",
                        "No DPI / sensitivity metadata found. Visit Settings to auto-detect weaponsettings.ini or enter values manually.",
                    ))
                    .size(12.0)
                    .color(palette::TEXT_MUTED),
                );
                ui.add_space(8.0);
                if ui.button(tr(lang, "前往设置配置灵敏度", "Go to Settings")).clicked() {
                    actions.go_settings = true;
                }
            }
        },
    );
}

fn draw_hand_tension_card(
    ui: &mut egui::Ui,
    tension: &HandTensionInsight,
    lang: UiLang,
    show_segments: &mut bool,
) {
    let level_col = tension_accent(tension.level);
    crate::gui::widgets::show_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(tr(
                        lang,
                        "动作平稳度与用力自查",
                        "Motion Stability & Self-Check",
                    ))
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
                )
                .wrap(),
            );
            render_mini_pill(ui, tr(lang, "仅应用内分析", "In-App Only"), palette::TEXT_SECONDARY);
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(if *show_segments {
                            tr(lang, "收起 10 段走势 ▲", "Hide 10-Seg ▲")
                        } else {
                            tr(lang, "展开 10 段走势 ▼", "Show 10-Seg ▼")
                        })
                        .size(type_scale::CAPTION)
                        .color(palette::TEXT_PRIMARY),
                    )
                    .fill(palette::BG_CARD_ALT)
                    .stroke(Stroke::new(1.0, palette::BORDER))
                    .rounding(Rounding::same(7.0)),
                )
                .clicked()
            {
                *show_segments = !*show_segments;
            }
        });
        ui.add_space(4.0);
        ui.label(
            RichText::new(tr(
                lang,
                "免责声明：该分数仅根据准星轨迹波动、开火前偏移与后程变化综合估算（越低越平稳），软件无法直接测量握力、下压力或肌肉紧张度，仅供横向参考与动作自查。",
                "Disclaimer: This score estimates motion fluctuation from trajectory, pre-click drift, and late-run change (lower = steadier). Telemetry cannot directly measure grip force, downward pressure, or muscle tension — use for reference and self-check only.",
            ))
            .size(11.0)
            .color(palette::TEXT_MUTED),
        );
        ui.add_space(8.0);

        let draw_left = |ui: &mut egui::Ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);
                ui.label(
                    RichText::new(format!("{}", tension.index))
                        .size(28.0)
                        .bold()
                        .color(level_col),
                );
                ui.label(
                    RichText::new("/100")
                        .size(14.0)
                        .color(palette::TEXT_MUTED),
                );
                ui.add_space(6.0);
                render_mini_pill(ui, tension.label, level_col);
            });
            ui.add_space(6.0);

            let bar_w = ui.available_width().max(160.0);
            let (bar_resp, painter) =
                ui.allocate_painter(Vec2::new(bar_w, 16.0), Sense::hover());
            let r = bar_resp.rect;
            let track = Rect::from_min_max(
                Pos2::new(r.min.x, r.center().y - 4.0),
                Pos2::new(r.max.x, r.center().y + 4.0),
            );
            painter.rect_filled(track, Rounding::same(4.0), palette::BG_CANVAS);
            painter.rect_stroke(track, Rounding::same(4.0), Stroke::new(1.0, palette::BORDER));
            let frac = (tension.index as f32 / 100.0).clamp(0.02, 1.0);
            let fill_rect = Rect::from_min_max(
                track.min,
                Pos2::new(track.min.x + track.width() * frac, track.max.y),
            );
            painter.rect_filled(fill_rect, Rounding::same(4.0), level_col);
            let marker_x = track.min.x + track.width() * frac;
            painter.circle_filled(Pos2::new(marker_x, r.center().y), 6.0, palette::TEXT_PRIMARY);
            painter.circle_stroke(
                Pos2::new(marker_x, r.center().y),
                6.0,
                Stroke::new(2.0, level_col),
            );

            ui.add_space(6.0);
            ui.label(
                RichText::new(&tension.verdict)
                    .size(12.0)
                    .color(palette::TEXT_SECONDARY),
            );
            ui.add_space(8.0);
            for tip in &tension.relaxation_tips {
                egui::Frame::none()
                    .fill(palette::BG_CANVAS)
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(8.0))
                    .inner_margin(Margin::symmetric(10.0, 6.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(tip)
                                .size(11.5)
                                .color(palette::TEXT_PRIMARY),
                        );
                    });
                ui.add_space(4.0);
            }
        };

        let draw_right = |ui: &mut egui::Ui| {
            for sig in &tension.signals {
                let sig_col = match sig.status {
                    "good" => palette::GREEN,
                    "warn" => palette::AMBER,
                    _ => palette::RED,
                };
                ui.horizontal(|ui| {
                    let help = crate::gui::glossary::tension_signal_help(sig.key);
                    ui.label(
                        RichText::new(sig.name)
                            .size(11.5)
                            .color(palette::TEXT_PRIMARY),
                    )
                    .on_hover_text(help.unwrap_or(sig.detail.as_str()));
                    if let Some(text) = help {
                        crate::gui::glossary::help_marker(ui, text);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        render_mini_pill(
                            ui,
                            &format!("{} · {}", sig.score, sig.value_text),
                            sig_col,
                        );
                    });
                });
                let pw = ui.available_width().max(120.0);
                let (pr, pp) = ui.allocate_painter(Vec2::new(pw, 6.0), Sense::hover());
                pp.rect_filled(pr.rect, Rounding::same(3.0), palette::BG_CANVAS);
                let fw = (pr.rect.width() * (sig.score as f32 / 100.0)).max(4.0);
                pp.rect_filled(
                    Rect::from_min_size(pr.rect.min, Vec2::new(fw, 6.0)),
                    Rounding::same(3.0),
                    sig_col,
                );
                ui.add_space(3.0);
            }
        };

        if ui.available_width() >= 760.0 {
            ui.columns(2, |cols| {
                cols[0].vertical(draw_left);
                cols[1].vertical(draw_right);
            });
        } else {
            draw_left(ui);
            ui.add_space(10.0);
            draw_right(ui);
        }

        if *show_segments {
            ui.add_space(8.0);
            crate::gui::widgets::hairline_h(ui);
            ui.add_space(8.0);
            ui.label(
                RichText::new(tr(
                    lang,
                    "全程 10 段波动走势 (S1 → S10)",
                    "10-Segment Intra-Run Fluctuation Trend (S1 → S10)",
                ))
                .size(11.5)
                .color(palette::TEXT_SECONDARY),
            );
            ui.add_space(4.0);
            let w = ui.available_width().max(140.0);
            let (resp, painter) = ui.allocate_painter(Vec2::new(w, 68.0), Sense::hover());
            let rect = resp.rect;
            painter.rect_filled(rect, Rounding::same(8.0), palette::BG_CANVAS);
            painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

            let inner = rect.shrink2(Vec2::new(8.0, 8.0));
            let col_w = inner.width() / 10.0;
            for (idx, val) in tension.segment_tension.iter().enumerate() {
                let c = if *val <= 38 {
                    palette::GREEN
                } else if *val <= 64 {
                    palette::AMBER
                } else {
                    palette::RED
                };
                let h = ((inner.height() - 14.0) * (*val as f32 / 100.0)).max(5.0);
                let x = inner.min.x + idx as f32 * col_w + col_w * 0.16;
                let bw = (col_w * 0.68).max(6.0);
                let y_bot = inner.max.y - 12.0;
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(x, y_bot - h), Pos2::new(x + bw, y_bot)),
                    Rounding::same(3.0),
                    c,
                );
                painter.text(
                    Pos2::new(x + bw * 0.5, inner.max.y - 1.0),
                    Align2::CENTER_BOTTOM,
                    format!("{}", idx + 1),
                    FontId::proportional(9.5),
                    palette::TEXT_MUTED,
                );
            }
        }
    });
}

fn draw_aim_basics_card(ui: &mut egui::Ui, lang: UiLang, expanded: &mut bool) {
    crate::gui::widgets::show_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(tr(
                        lang,
                        "瞄准常识白话速览（社区参考）",
                        "Plain-Language Aiming Basics",
                    ))
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
                )
                .wrap(),
            );
            render_mini_pill(
                ui,
                tr(lang, "仅供训练参考", "Reference Only"),
                palette::TEXT_SECONDARY,
            );
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(if *expanded {
                            tr(lang, "收起 ▲", "Collapse ▲")
                        } else {
                            tr(lang, "展开白话速览 ▼", "Expand Basics ▼")
                        })
                        .size(type_scale::CAPTION)
                        .color(palette::TEXT_PRIMARY),
                    )
                    .fill(palette::BG_CARD_ALT)
                    .stroke(Stroke::new(1.0, palette::BORDER))
                    .rounding(Rounding::same(7.0)),
                )
                .clicked()
            {
                *expanded = !*expanded;
            }
        });
        if !*expanded {
            return;
        }
        ui.add_space(4.0);
        ui.label(
            RichText::new(tr(
                lang,
                "整理自 Voltaic / Viscose / Matty 等主流社区较高共识经验，不作为软件扣分标准。",
                "Distilled from broadly aligned guidance across Voltaic, Viscose, and Matty; not used to penalize scores.",
            ))
            .size(11.0)
            .color(palette::TEXT_MUTED),
        );
        ui.add_space(8.0);
        let items: [(&str, &str); 6] = [
            (
                tr(lang, "1. 发力与放松", "1. Effort & Release"),
                tr(
                    lang,
                    "快速移动或追突然掉头时可以短暂发力；快到位前早点收一点劲，追上目标后别一直绷着，给最后微调留出余力。",
                    "Brief force is fine for fast flicks or sudden turns; ease off slightly before landing and stop staying tense once settled.",
                ),
            ),
            (
                tr(lang, "2. 速度匹配", "2. Speed Matching"),
                tr(
                    lang,
                    "跟枪时尽量让准星和目标移动得一样快，减少“落后→猛追→冲过头”的拉锯。",
                    "Match your crosshair speed to the target to reduce the lag-snap-overshoot cycle.",
                ),
            ),
            (
                tr(lang, "3. 反应跟枪", "3. Reactive Tracking"),
                tr(
                    lang,
                    "目标还在往右走就继续往右跟，别总猜它快掉头了提前反拉；等看到它真的变向再跟着转。",
                    "Keep following the target's current direction until you clearly see it turn, instead of guessing early reversals.",
                ),
            ),
            (
                tr(lang, "4. 甩枪与微调", "4. Flick & Micro"),
                tr(
                    lang,
                    "静态点射先快速移到目标附近，差一点就轻轻补一下；一次已经瞄准就直接开枪。",
                    "Move quickly near the target, make a light micro-adjustment if needed, and click immediately if already on target.",
                ),
            ),
            (
                tr(lang, "5. 灵敏度与控鼠", "5. Sensitivity & Control"),
                tr(
                    lang,
                    "换灵敏度不会让之前的练习全部白费，适应一下就能继续用；但也无需为了进步刻意天天换。",
                    "Changing sensitivity does not erase prior mouse control, though adapting takes time and frequent changes are unnecessary.",
                ),
            ),
            (
                tr(lang, "6. 速度与准确", "6. Speed & Accuracy"),
                tr(
                    lang,
                    "改动作期间分数暂时下降很正常；稳住命中率后也要敢于逐步提速，别只盯着某一局高分。",
                    "Temporary score dips while cleaning up technique are normal; once accurate, gradually push speed again.",
                ),
            ),
        ];
        for (title, body) in items {
            egui::Frame::none()
                .fill(palette::BG_CANVAS)
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(8.0))
                .inner_margin(Margin::symmetric(10.0, 6.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(title)
                            .size(12.0)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new(body)
                            .size(11.5)
                            .color(palette::TEXT_SECONDARY),
                    );
                });
            ui.add_space(4.0);
        }
    });
}

fn draw_score_ring(ui: &mut egui::Ui, score: u8, grade: &str) {
    let size = 104.0;
    let (resp, painter) = ui.allocate_painter(Vec2::splat(size), Sense::hover());
    let center = resp.rect.center();
    let radius = 42.0;
    let col = score_accent(score);

    painter.circle_stroke(center, radius, Stroke::new(7.5, palette::BG_CARD_ALT));
    let frac = (score as f32 / 100.0).clamp(0.03, 1.0);
    let steps = 64usize;
    let max_step = ((steps as f32) * frac).round().max(1.0) as usize;
    let mut arc_pts = Vec::with_capacity(max_step + 1);
    for i in 0..=max_step {
        let ang = -std::f32::consts::FRAC_PI_2
            + (i as f32 / steps as f32) * std::f32::consts::TAU;
        arc_pts.push(Pos2::new(
            center.x + radius * ang.cos(),
            center.y + radius * ang.sin(),
        ));
    }
    painter.add(egui::Shape::line(arc_pts, Stroke::new(7.5, col)));
    painter.text(
        Pos2::new(center.x, center.y - 6.0),
        Align2::CENTER_CENTER,
        format!("{}", score),
        crate::gui::theme::semibold_font(ui.ctx(), 26.0),
        palette::TEXT_PRIMARY,
    );
    painter.text(
        Pos2::new(center.x, center.y + 16.0),
        Align2::CENTER_CENTER,
        grade,
        crate::gui::theme::semibold_font(ui.ctx(), 12.5),
        col,
    );
}

/// 评分页双栏卡片骨架：左右两枚卡片共享同一最小正文高度，保证顶/底边齐平。
///
/// 仅用 `set_min_height` 抬高**下限**（内容更长时卡片自然增高），
/// 严禁改用 `Layout::bottom_up`，避免重演概览页把 104px 卡片撑到 872px 的定高事故。
fn render_rating_pair_card(
    ui: &mut egui::Ui,
    title: &str,
    title_hint: Option<&str>,
    badge: Option<(&str, Color32)>,
    min_body_height: f32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    crate::gui::widgets::show_card(ui, |ui| {
        ui.set_min_height(min_body_height);
        ui.horizontal(|ui| {
            let title_resp = ui.label(
                RichText::new(title)
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            if let Some(full) = title_hint.filter(|full| *full != title) {
                title_resp.on_hover_text(full);
            }
            if let Some((text, col)) = badge {
                if !text.is_empty() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        egui::Frame::none()
                            .fill(palette::BG_CARD_ALT)
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(crate::gui::widgets::INSET_ROUNDING))
                            .inner_margin(Margin::symmetric(9.0, 3.0))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(text)
                                        .size(type_scale::CAPTION)
                                        .bold()
                                        .color(col),
                                );
                            });
                    });
                }
            }
        });
        ui.add_space(8.0);
        add_contents(ui);
    });
}

fn draw_radar_canvas(ui: &mut egui::Ui, insights: &LocalSessionInsights, lang: UiLang) {
    let w = ui.available_width().max(240.0);
    let h = 218.0;
    let (resp, painter) = ui.allocate_painter(Vec2::new(w, h), Sense::hover());
    let rect = resp.rect;
    painter.rect_filled(rect, Rounding::same(10.0), palette::BG_CANVAS);
    painter.rect_stroke(rect, Rounding::same(10.0), Stroke::new(1.0, palette::BORDER));

    let center = rect.center();
    let r_max = (h * 0.34).min(w * 0.28);
    let n = insights.dimensions.len();
    if n < 3 {
        painter.text(
            center,
            Align2::CENTER_CENTER,
            tr(
                lang,
                "有效分项不足三项，详见下方。",
                "Fewer than 3 axes. See details below.",
            ),
            FontId::proportional(12.0),
            palette::TEXT_SECONDARY,
        );
        return;
    }

    for ring in [0.25_f32, 0.50, 0.75, 1.0] {
        let pts: Vec<Pos2> = (0..n)
            .map(|i| {
                let ang = -std::f32::consts::FRAC_PI_2
                    + (i as f32) * std::f32::consts::TAU / (n as f32);
                Pos2::new(
                    center.x + r_max * ring * ang.cos(),
                    center.y + r_max * ring * ang.sin(),
                )
            })
            .collect();
        painter.add(egui::Shape::closed_line(
            pts,
            Stroke::new(1.0, palette::AXIS_LINE),
        ));
    }

    let mut data_pts = Vec::with_capacity(n);
    for (i, dim) in insights.dimensions.iter().enumerate() {
        let ang = -std::f32::consts::FRAC_PI_2
            + (i as f32) * std::f32::consts::TAU / (n as f32);
        let axis_end = Pos2::new(center.x + r_max * ang.cos(), center.y + r_max * ang.sin());
        painter.line_segment(
            [center, axis_end],
            Stroke::new(1.0, palette::AXIS_LINE),
        );
        let ratio = (dim.score as f32 / 100.0).clamp(0.08, 1.0);
        data_pts.push(Pos2::new(
            center.x + r_max * ratio * ang.cos(),
            center.y + r_max * ratio * ang.sin(),
        ));

        let lbl_pos = Pos2::new(
            center.x + (r_max + 22.0) * ang.cos(),
            center.y + (r_max + 16.0) * ang.sin(),
        );
        painter.text(
            lbl_pos,
            Align2::CENTER_CENTER,
            format!("{} {}", dim.name, dim.score),
            FontId::proportional(10.5),
            palette::TEXT_SECONDARY,
        );
    }

    painter.add(egui::Shape::convex_polygon(
        data_pts.clone(),
        palette::accent_soft(56),
        Stroke::new(2.0, palette::accent()),
    ));
    for pt in data_pts {
        painter.circle_filled(pt, 3.2, palette::accent());
    }
    painter.text(
        Pos2::new(rect.min.x + 10.0, rect.min.y + 8.0),
        Align2::LEFT_TOP,
        tr(lang, "无样本分项不计分", "Unmeasured axes excluded"),
        FontId::proportional(10.5),
        palette::TEXT_MUTED,
    );
}


#[cfg(test)]
mod tests {
    use super::super::mk_day_entry;
    use super::*;

    #[test]
    fn test_rating_period_date_and_scenario_filtering() {
        let today = parse_ymd_days("2026-11-30").unwrap();
        let make = |name: &str, day: &str, empty: bool| -> SessionSummaryEntry {
            let mut s = mk_day_entry(day);
            s.scenario_name = name.to_string();
            s.is_empty_run = empty;
            s
        };
        let sessions = vec![
            make("1wall 6targets small", "2026-11-30", false),
            make("Smoothbot Voltaic Easy", "2026-11-26", false),
            make("1wall 6targets small", "2026-11-10", false),
            make("1wall 6targets small", "2026-10-01", false),
            make("1wall 6targets small", "2026-11-30", true),
        ];

        // 1. 一天仅含今日有效局
        let day_runs = filter_rating_sessions(&sessions, RatingTimeScope::Day, "", "", None, today);
        assert_eq!(day_runs.len(), 1);

        // 2. 一周含近 7 天两局（不同项目），叠加上项目筛选后仅剩 1 局
        let week_all = filter_rating_sessions(&sessions, RatingTimeScope::Week, "", "", None, today);
        assert_eq!(week_all.len(), 2);
        let week_1wall = filter_rating_sessions(
            &sessions,
            RatingTimeScope::Week,
            "",
            "",
            Some("1wall 6targets small"),
            today,
        );
        assert_eq!(week_1wall.len(), 1);

        // 3. 一个月覆盖近 30 天（11-01 ~ 11-30），排除 10-01
        let month_runs = filter_rating_sessions(&sessions, RatingTimeScope::Month, "", "", None, today);
        assert_eq!(month_runs.len(), 3);

        // 4. 自定义倒置日期自动交换，非法格式安全回退近 7 天
        let custom_swapped = filter_rating_sessions(
            &sessions,
            RatingTimeScope::Custom,
            "2026-11-28",
            "2026-11-10",
            None,
            today,
        );
        assert_eq!(custom_swapped.len(), 2);
        let custom_invalid = filter_rating_sessions(
            &sessions,
            RatingTimeScope::Custom,
            "bad-date",
            "",
            None,
            today,
        );
        assert_eq!(custom_invalid.len(), 2);

        // 5. 全部时间包含全部 4 局非空对局
        let all_runs = filter_rating_sessions(&sessions, RatingTimeScope::AllTime, "", "", None, today);
        assert_eq!(all_runs.len(), 4);
    }

    #[test]
    fn test_rating_pair_cards_share_equal_height() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1040.0, 820.0))),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.columns(2, |cols| {
                    render_rating_pair_card(&mut cols[0], "左卡", None, None, 246.0, |ui| {
                        ui.label("短内容");
                    });
                    render_rating_pair_card(&mut cols[1], "右卡", None, None, 246.0, |ui| {
                        for _ in 0..8 {
                            ui.label("长内容");
                        }
                    });
                });
            });
        });

        let mut heights: Vec<f32> = Vec::new();
        for sh in &out.shapes {
            if let egui::epaint::Shape::Rect(r) = &sh.shape {
                if r.fill == palette::BG_CARD && r.rect.width() > 200.0 {
                    heights.push(r.rect.height());
                }
            }
        }
        assert_eq!(heights.len(), 2, "双栏应各渲染一张一级卡片");
        assert!(
            (heights[0] - heights[1]).abs() < 0.5,
            "左右双栏卡片必须等高，实际为 {:.1} / {:.1}",
            heights[0],
            heights[1]
        );
        assert!(
            heights[0] >= 246.0,
            "定高下限必须生效，实际卡片高度 {:.1}",
            heights[0]
        );
    }

    #[test]
    fn p0_stability_disclaimer_and_aim_basics_fit_narrow_scaled_viewport() {
        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);
        let width = 500.0_f32;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 1400.0))),
                ..Default::default()
            },
            |_ctx| {},
        );
        let applied = crate::gui::settings::apply_ui_font_scale_for_test(&ctx, 1.35);
        let points_size = Vec2::new(width, 1400.0) / applied;
        let tension = HandTensionInsight {
            index: 42,
            level: "mild",
            label: "轻微波动",
            verdict: "整体比较稳定".to_string(),
            segment_tension: [42; 10],
            signals: Vec::new(),
            relaxation_tips: vec!["【发力与收劲自查（张力管理）】示例提示".to_string()],
        };
        let mut show_seg = false;
        let mut show_guide = true;
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, points_size)),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let viewport = ui.max_rect();
                    draw_hand_tension_card(ui, &tension, UiLang::Zh, &mut show_seg);
                    ui.add_space(8.0);
                    draw_aim_basics_card(ui, UiLang::Zh, &mut show_guide);
                    assert!(
                        ui.min_rect().right() <= viewport.right() + 4.0,
                        "窄窗大字体下越界: min_rect={:?}, viewport={:?}",
                        ui.min_rect(),
                        viewport
                    );
                });
            },
        );
        let mut joined = String::new();
        for clipped in &out.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                joined.push_str(t.galley.text());
                joined.push('\n');
            }
        }
        assert!(joined.contains("免责声明"));
        assert!(joined.contains("发力与放松"));
    }
}
