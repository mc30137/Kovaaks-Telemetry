//! 评分页面（In-App Rating · 六维雷达与手部紧张度诊断，`src/gui/pages/rating.rs`）。
//!
//! 所有应用内评分严格仅限前端渲染与便携离线 HTML 战报导出，绝不写入任何导出给 AI Coach 的 JSON。

mod filters;
mod model;
mod results;

use std::fs;
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Layout, Margin, Pos2, Rect, RichText, Rounding, Sense,
    Stroke, Vec2,
};

use crate::gui::data::{
    collect_available_scenarios_by_recency, SessionSummaryEntry,
};
use crate::gui::rating_engine::{AbilityAxis, EstimateStatus, RatingViewModel, complete as is_rating_eligible_report};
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

/// 评分页面交互状态与周期评分后台任务。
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
    generation: u64,
    job: Option<model::Job>,
}

impl RatingUiState {
    /// 切换数据目录或强制刷新时，取消旧任务并清空结果。
    pub(crate) fn clear_cache(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.job = None;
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
    !s.is_empty_run && !s.is_incomplete && !s.had_pause && !s.is_backfill && !s.is_synthetic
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
                        crate::gui::widgets::render_wrapped_mini_pill(
                            ui,
                            tr(lang, "仅完整采集局参与评估", "Complete Runs Only"),
                            palette::TEXT_SECONDARY,
                        );
                    });
                    ui.add_space(8.0);

                    filters::render_filters(
                        ui, lang, sessions, selected_session_path, today_days,
                        rating_state, &mut actions,
                    );

                    // 根据评估模式准备用于展示的 Insights 与 Hero 摘要
                    let single_insights = if rating_state.scope == RatingTimeScope::SingleSession {
                        rating_state.job = None;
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
                                                .color(palette::on_accent_text()),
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
                            .is_some_and(|r| r.session_meta.integrity_check.frame_analysis_unavailable())
                    {
                        render_section_card(
                            ui,
                            tr(lang, "已保留官方成绩", "Official Results Preserved"),
                            |ui| {
                                ui.label(
                                    RichText::new(if current_report.is_some_and(|r| r.session_meta.integrity_check.pause_detected) {
                                        tr(lang, "本局中途暂停，时间相关表现不参与评分，已保留官方成绩。",
                                            "Paused run: timing-based rating skipped; official results preserved.")
                                    } else {
                                        tr(lang, "逐帧数据不完整，已保留官方成绩，本局跳过评分。",
                                            "Incomplete frame data. Official results are available in history; rating skipped.")
                                    })
                                    .size(13.0)
                                    .color(palette::TEXT_MUTED),
                                );
                            },
                        );
                        return;
                    }

                    let resolved = model::resolve_results(
                        lang, rating_state,
                        model::RatingInputs {
                            current_report,
                            single_insights,
                            sessions,
                            directory: data_save_dir,
                            grip_key,
                            today_days,
                        },
                    );

                    let Some((ref ins, ref hero, ref view)) = resolved else {
                        if model::pending(rating_state) {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(tr(lang, "正在离线计算个人基准和置信区间…", "Computing personal baselines and intervals offline…"));
                            });
                            ctx.request_repaint_after(std::time::Duration::from_millis(80));
                            return;
                        }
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

                    results::render_results(
                        ui,
                        lang,
                        results::RatingResults {
                            ins,
                            hero,
                            view,
                            single: rating_state.scope == RatingTimeScope::SingleSession,
                            review: replay.zip(current_report)
                                .filter(|_| rating_state.scope == RatingTimeScope::SingleSession),
                        },
                        &mut actions,
                        &mut rating_state.show_tension_segments,
                        &mut rating_state.show_aim_guide,
                    );
                });
        });

    actions
}

fn takeaway_card(ui: &mut egui::Ui, accent: Color32, body: impl FnOnce(&mut egui::Ui)) {
    let card = crate::gui::widgets::show_card_compact(ui, body);
    crate::gui::widgets::paint_left_accent_bar(ui, card.rect, accent);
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
    takeaway_card(ui, palette::accent(), |ui| {
        ui.label(
            RichText::new(&ins.next_session_goal)
                .size(14.5)
                .bold()
                .color(palette::accent()),
        );
    });
    ui.add_space(6.0);
    for iss in &ins.issues {
        takeaway_card(ui, palette::AMBER, |ui| {
            ui.label(
                RichText::new(format!("{}  ·  {}", iss.title, iss.metric))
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
        takeaway_card(ui, palette::GREEN, |ui| {
            ui.label(
                RichText::new(format!("{}  ·  {}", hi.title, hi.badge))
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
        tr(lang, "灵敏度设置参考", "Sensitivity Settings"),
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
                if ui.button(tr(lang, "查看设置", "View Settings")).clicked() {
                    actions.go_settings = true;
                }
            } else {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "尚未配置 DPI 与游戏灵敏度。可在「设置」中自动读取 KovaaK's weaponsettings.ini 后查看设置值。",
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
    let card = crate::gui::widgets::show_card(ui, |ui| {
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
                    .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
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
            painter.rect_stroke(track, Rounding::same(4.0), Stroke::new(1.0, palette::BORDER_SUBTLE));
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
                    .rounding(crate::gui::widgets::INSET_ROUNDING)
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
                    "missing" => palette::TEXT_MUTED,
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
                        if sig.score == 0 {
                            render_mini_pill(ui, &sig.value_text, sig_col);
                        } else {
                            render_mini_pill(ui, &format!("{} · {}", sig.score, sig.value_text), sig_col);
                        }
                    });
                });
                if sig.score == 0 {
                    ui.add_space(3.0);
                    continue;
                }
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
            painter.rect_filled(rect, crate::gui::widgets::INSET_ROUNDING, palette::BG_CANVAS);
            painter.rect_stroke(rect, crate::gui::widgets::INSET_ROUNDING, Stroke::new(1.0, palette::BORDER_SUBTLE));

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
    crate::gui::widgets::paint_left_accent_bar(ui, card.rect, level_col);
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
                    .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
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
                .rounding(crate::gui::widgets::INSET_ROUNDING)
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

fn rating_text_color(color: Color32) -> Color32 {
    if palette::wcag_contrast(color, palette::BG_CARD_ALT) >= 4.5 {
        color
    } else {
        crate::gui::widgets::lerp_color(color, palette::TEXT_PRIMARY, 0.55)
    }
}

fn ability_color(score: Option<f64>) -> Color32 {
    match score {
        None => palette::TEXT_SECONDARY,
        Some(s) if s >= 65. => palette::GREEN,
        Some(s) if s < 35. => palette::AMBER,
        _ => rating_text_color(palette::accent()),
    }
}

fn axis_name(axis: AbilityAxis, lang: UiLang) -> &'static str {
    match axis {
        AbilityAxis::StaticClick => tr(lang, "静态点击", "Static"),
        AbilityAxis::DynamicClick => tr(lang, "动态点击", "Dynamic"),
        AbilityAxis::PrecisionTracking => tr(lang, "精准跟枪", "Precision"),
        AbilityAxis::ReactiveTracking => tr(lang, "反应跟枪", "Reactive"),
        AbilityAxis::DiscreteSwitch => tr(lang, "离散转火", "Switch"),
        AbilityAxis::BeamSwitch => tr(lang, "持续转火", "Beam switch"),
    }
}

fn draw_score_ring(ui: &mut egui::Ui, score: Option<f64>, grade: &str) {
    let size = 104.0;
    let (resp, painter) = ui.allocate_painter(Vec2::splat(size), Sense::hover());
    let center = resp.rect.center();
    let radius = 42.0;
    let col = ability_color(score);

    painter.circle_stroke(center, radius, Stroke::new(7.5, palette::BG_CARD_ALT));
    let Some(score) = score else {
        painter.text(center, Align2::CENTER_CENTER, "—", FontId::proportional(26.0), col);
        return;
    };
    let frac = (score as f32 / 100.0).clamp(0.0, 1.0);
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
        format!("{score:.0}"),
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

fn draw_radar_canvas(ui: &mut egui::Ui, view: &RatingViewModel, lang: UiLang) {
    let w = ui.available_width().max(240.0);
    let h = 218.0;
    let (resp, painter) = ui.allocate_painter(Vec2::new(w, h), Sense::hover());
    let rect = resp.rect;
    painter.rect_filled(rect, crate::gui::widgets::INSET_ROUNDING, palette::BG_CANVAS);
    painter.rect_stroke(rect, crate::gui::widgets::INSET_ROUNDING, Stroke::new(1.0, palette::BORDER_SUBTLE));

    let center = rect.center();
    let r_max = (h * 0.34).min(w * 0.28);
    let n = view.axes.len();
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

    let mut points = [None; 6];
    for (i, axis) in view.axes.iter().enumerate() {
        let angle = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::TAU / n as f32;
        let dir = Vec2::angled(angle);
        let edge = center + dir * r_max;
        let color = ability_color(axis.score);
        let label = if let Some(score) = axis.score {
            painter.line_segment([center, edge], Stroke::new(1., palette::AXIS_LINE));
            points[i] = Some(center + dir * (r_max * score as f32 / 100.));
            format!("{score:.0}")
        } else {
            painter.extend(egui::Shape::dashed_line(&[center, edge], Stroke::new(1., color), 4., 4.));
            "—".to_owned()
        };
        painter.text(center + dir * (r_max + 17.), Align2::CENTER_CENTER,
            format!("{} {label}", axis_name(axis.axis, lang)), FontId::proportional(10.5), color);
    }
    for i in 0..n {
        if let Some(p) = points[i] {
            if let Some(next) = points[(i + 1) % n] {
                painter.add(egui::Shape::convex_polygon(vec![center, p, next], palette::accent_soft(56), Stroke::NONE));
                painter.line_segment([p, next], Stroke::new(2., palette::accent()));
            }
            painter.circle_filled(p, 3.2, palette::accent());
        }
    }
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
    fn w6_invalid_gain_placeholder_has_no_zero_score_in_rating_card() {
        let mut report = AiCoachSessionReport {
            is_beam_tracking_session: true,
            ..Default::default()
        };
        report.tracking_analysis.applicable = true;
        report.tracking_analysis.time_on_target_pct = 70.;
        report.tracking_analysis.velocity_gain_mean = f32::NAN;
        let view = compute_local_session_insights(&report, None, "palm", UiLang::En);
        let ctx = egui::Context::default();
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                draw_hand_tension_card(ui, &view.tension, UiLang::En, &mut false);
            });
        });
        assert!(out.shapes.iter().any(|shape| matches!(
            &shape.shape, egui::epaint::Shape::Text(t) if t.galley.text() == "Gain — / 0.00°"
        )));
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
