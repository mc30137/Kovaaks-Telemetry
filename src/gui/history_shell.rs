//! 历史记录页双栏壳层、多局趋势图、右侧抽屉与官方局诚实降级视图（`src/gui/history_shell.rs`）。
//!
//! 职责边界：
//! - 仅只读消费 `&[HistoryRunRow]`、`&DualPbSummary` 与按需解码的 `PerfDecodedRun`，
//!   不直接读写磁盘、不自行去重、不持有 `&mut KovaaksCoachApp`。
//! - 所有选局/切项目/跳转动作统一通过 `Option<HistoryShellAction>` 返回给调用方原子提交。

#![allow(float_literal_f32_fallback)]

use std::collections::BTreeMap;

use eframe::egui::{
    self, Align, Align2, FontId, Layout, Margin, Pos2, RichText, Rounding, Sense, Stroke, Vec2,
};

use crate::collector::perf_watcher::PerfDecodedRun;
use crate::gui::data::normalize_scenario_key;
use crate::gui::i18n::{tr, UiLang};
use crate::gui::official_history::{
    DisplaySourceBadge, DualPbSummary, FeatureUnavailableReason, HistoryRunRow, RunCapabilities,
    RunId,
};
use crate::gui::tabs::ActiveTabId;
use crate::gui::theme::{palette, type_scale, RichTextExt};
use crate::gui::widgets::{draw_dashed_line, render_mini_pill, show_card, show_inset, truncate_str};

/// 右侧控制抽屉的浏览模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum HistoryDrawerMode {
    #[default]
    AllRecent,
    ScenarioOnly,
}

/// 右侧抽屉的来源筛选胶囊。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum HistorySourceFilter {
    #[default]
    All,
    CompleteOnly,
    OfficialOnly,
}

/// 多局趋势图指标。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum HistoryTrendMetric {
    #[default]
    Score,
    Accuracy,
    Ttk,
}

/// 历史页壳层交互状态（独立于 `KovaaksCoachApp` 其余字段）。
#[derive(Debug, Clone)]
pub(crate) struct HistoryShellState {
    pub(crate) selected_run_id: Option<RunId>,
    pub(crate) active_scenario_key: Option<String>,
    pub(crate) drawer_mode: HistoryDrawerMode,
    pub(crate) source_filter: HistorySourceFilter,
    pub(crate) drawer_search: String,
    pub(crate) scenario_popup_open: bool,
    pub(crate) scenario_popup_search: String,
    pub(crate) trend_include_official: bool,
    pub(crate) trend_metric: HistoryTrendMetric,
    pub(crate) bottom_expanded: bool,
    pub(crate) narrow_drawer_open: bool,
    /// 查看官方局时若用户点击了置灰纯遥测 Tab，记录该 Tab 以展示诚实降级说明卡；`None` 表示查看局内曲线/摘要。
    pub(crate) official_degraded_tab: Option<ActiveTabId>,
}

impl Default for HistoryShellState {
    fn default() -> Self {
        Self {
            selected_run_id: None,
            active_scenario_key: None,
            drawer_mode: HistoryDrawerMode::AllRecent,
            source_filter: HistorySourceFilter::All,
            drawer_search: String::new(),
            scenario_popup_open: false,
            scenario_popup_search: String::new(),
            trend_include_official: true,
            trend_metric: HistoryTrendMetric::Score,
            bottom_expanded: false,
            narrow_drawer_open: false,
            official_degraded_tab: None,
        }
    }
}

/// 壳层向宿主发出的原子状态迁移意图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HistoryShellAction {
    SelectRun(RunId),
    JumpToLatestComplete(String),
    SwitchTab(ActiveTabId),
    ReturnToPerfCurve,
    ToggleBottomExpanded,
    SelectScenario(String),
}

/// 仅当中央可用逻辑宽度 `>= 680 pt` 时常驻右侧抽屉，防止窄窗或 `1.35x` 缩放下压扁回放画布。
pub(crate) fn should_dock_right_drawer(central_logical_width: f32) -> bool {
    central_logical_width >= 680.0
}

/// 查找指定项目下最新一局「完整 3D 遥测」对局（严格排除官方、回填与缺帧局）。
pub(crate) fn find_latest_complete_run_for_scenario<'a>(
    rows: &'a [HistoryRunRow],
    scenario_key: &str,
) -> Option<&'a HistoryRunRow> {
    rows.iter()
        .filter(|r| r.scenario_key == scenario_key && r.badge == DisplaySourceBadge::Complete)
        .max_by_key(|r| r.epoch_ms)
}

#[derive(Debug, Clone)]
struct ScenarioPopupSummary {
    scenario_key: String,
    display_name: String,
    latest_epoch_ms: u64,
    total_count: usize,
    complete_count: usize,
    official_count: usize,
    best_score: f32,
}

fn collect_scenario_popup_list(rows: &[HistoryRunRow]) -> Vec<ScenarioPopupSummary> {
    let mut map: BTreeMap<String, ScenarioPopupSummary> = BTreeMap::new();
    for r in rows {
        let entry = map
            .entry(r.scenario_key.clone())
            .or_insert_with(|| ScenarioPopupSummary {
                scenario_key: r.scenario_key.clone(),
                display_name: r.scenario_name.clone(),
                latest_epoch_ms: r.epoch_ms,
                total_count: 0,
                complete_count: 0,
                official_count: 0,
                best_score: f32::NEG_INFINITY,
            });
        entry.total_count += 1;
        if r.badge.is_complete() {
            entry.complete_count += 1;
        } else if r.badge.is_official() {
            entry.official_count += 1;
        }
        if r.epoch_ms >= entry.latest_epoch_ms {
            entry.latest_epoch_ms = r.epoch_ms;
            entry.display_name = r.scenario_name.clone();
        }
        if !r.is_empty_run && !r.is_synthetic && r.score.is_finite() && r.score > entry.best_score {
            entry.best_score = r.score;
        }
    }
    let mut out: Vec<_> = map.into_values().collect();
    out.sort_by(|a, b| {
        b.latest_epoch_ms
            .cmp(&a.latest_epoch_ms)
            .then_with(|| a.scenario_key.cmp(&b.scenario_key))
    });
    out
}

fn filter_drawer_rows<'a>(
    rows: &'a [HistoryRunRow],
    state: &HistoryShellState,
) -> Vec<&'a HistoryRunRow> {
    let q = state.drawer_search.trim().to_ascii_lowercase();
    rows.iter()
        .filter(|r| match state.drawer_mode {
            HistoryDrawerMode::AllRecent => true,
            HistoryDrawerMode::ScenarioOnly => state
                .active_scenario_key
                .as_deref()
                .is_none_or(|k| r.scenario_key == k),
        })
        .filter(|r| match state.source_filter {
            HistorySourceFilter::All => true,
            HistorySourceFilter::CompleteOnly => r.badge.is_complete(),
            HistorySourceFilter::OfficialOnly => r.badge.is_official(),
        })
        .filter(|r| {
            if q.is_empty() {
                return true;
            }
            r.scenario_name.to_ascii_lowercase().contains(&q)
                || r.date_label.to_ascii_lowercase().contains(&q)
                || r.cm_per_360
                    .is_some_and(|cm| format!("{:.1}", cm).contains(&q))
        })
        .collect()
}

/// 渲染历史页顶部场景切换条、趋势口径开关、指标切换芯片及窄窗抽屉开关。
pub(crate) fn render_history_top_controls(
    ui: &mut egui::Ui,
    lang: UiLang,
    rows: &[HistoryRunRow],
    state: &mut HistoryShellState,
    active_scenario_name: &str,
    docked_drawer: bool,
    official_scanning: bool,
    action_out: &mut Option<HistoryShellAction>,
) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        let scen_btn_label = if active_scenario_name.trim().is_empty() {
            tr(lang, "选择练习项目 ▾", "Select Scenario ▾").to_string()
        } else {
            format!("{} ▾", truncate_str(active_scenario_name, 34))
        };
        if ui
            .add(
                egui::Button::new(
                    RichText::new(scen_btn_label)
                        .size(type_scale::SECTION_TITLE)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                )
                .fill(palette::BG_CARD)
                .stroke(Stroke::new(1.0, palette::BORDER))
                .rounding(Rounding::same(8.0)),
            )
            .clicked()
        {
            state.scenario_popup_open = !state.scenario_popup_open;
        }

        // 趋势口径开关
        let scope_label = if state.trend_include_official {
            tr(lang, "趋势含官方历史", "Trend: All Sources")
        } else {
            tr(lang, "仅完整遥测趋势", "Trend: Complete Only")
        };
        if ui
            .add(
                egui::Button::new(
                    RichText::new(scope_label)
                        .size(type_scale::CAPTION)
                        .color(if state.trend_include_official {
                            palette::TEXT_PRIMARY
                        } else {
                            palette::accent()
                        }),
                )
                .fill(palette::BG_CARD_ALT)
                .rounding(Rounding::same(7.0)),
            )
            .clicked()
        {
            state.trend_include_official = !state.trend_include_official;
        }

        if official_scanning {
            render_mini_pill(
                ui,
                tr(lang, "扫描官方记录…", "Scanning official…"),
                palette::TEAL,
            );
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !docked_drawer {
                let drawer_btn_lbl = if state.narrow_drawer_open {
                    tr(lang, "收起记录列表", "Hide Runs")
                } else {
                    tr(lang, "记录列表", "Runs")
                };
                if ui.small_button(drawer_btn_lbl).clicked() {
                    state.narrow_drawer_open = !state.narrow_drawer_open;
                }
            }
            for (metric, lbl) in [
                (HistoryTrendMetric::Ttk, "TTK"),
                (HistoryTrendMetric::Accuracy, tr(lang, "命中率", "Acc")),
                (HistoryTrendMetric::Score, tr(lang, "分数", "Score")),
            ] {
                let active = state.trend_metric == metric;
                let btn = egui::Button::new(RichText::new(lbl).size(type_scale::CAPTION).color(
                    if active {
                        palette::TEXT_DARK
                    } else {
                        palette::TEXT_SECONDARY
                    },
                ))
                .fill(if active {
                    palette::accent()
                } else {
                    palette::BG_CARD_ALT
                })
                .rounding(Rounding::same(7.0));
                if ui.add(btn).clicked() {
                    state.trend_metric = metric;
                }
            }
        });
    });

    if state.scenario_popup_open {
        ui.add_space(4.0);
        show_inset(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, "按最近游玩排序：", "Recent Scenarios:"))
                        .size(type_scale::CAPTION)
                        .color(palette::TEXT_SECONDARY),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut state.scenario_popup_search)
                        .hint_text(tr(lang, "即时搜索项目…", "Search scenario…"))
                        .desired_width(220.0),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button(tr(lang, "关闭", "Close")).clicked() {
                        state.scenario_popup_open = false;
                    }
                });
            });
            ui.add_space(4.0);
            let q = state.scenario_popup_search.trim().to_ascii_lowercase();
            let list = collect_scenario_popup_list(rows);
            egui::ScrollArea::vertical()
                .id_source("history_scenario_popup_scroll")
                .max_height(210.0)
                .show(ui, |ui| {
                    for item in list {
                        if !q.is_empty() && !item.display_name.to_ascii_lowercase().contains(&q) {
                            continue;
                        }
                        let is_cur = state.active_scenario_key.as_deref()
                            == Some(item.scenario_key.as_str());
                        let pb_txt = if item.best_score.is_finite() {
                            format!("PB {:.1}", item.best_score)
                        } else {
                            "PB —".to_string()
                        };
                        let label = format!(
                            "{}  ·  {} ({}:{} / {}:{})  ·  {}",
                            item.display_name,
                            item.total_count,
                            tr(lang, "完整", "Full"),
                            item.complete_count,
                            tr(lang, "官方", "Off"),
                            item.official_count,
                            pb_txt
                        );
                        if ui.selectable_label(is_cur, label).clicked() {
                            state.scenario_popup_open = false;
                            *action_out =
                                Some(HistoryShellAction::SelectScenario(item.scenario_key));
                        }
                    }
                });
        });
    }
}

/// 渲染左主画布上半区的多局趋势图：实心点 `●` = 完整采集，空心环 `○` = 官方历史。
pub(crate) fn render_history_trend_strip(
    ui: &mut egui::Ui,
    lang: UiLang,
    rows: &[HistoryRunRow],
    scenario_key: &str,
    dual_pb: &DualPbSummary,
    state: &HistoryShellState,
    action_out: &mut Option<HistoryShellAction>,
) {
    let mut series: Vec<&HistoryRunRow> = rows
        .iter()
        .filter(|r| r.scenario_key == scenario_key && !r.is_empty_run)
        .filter(|r| state.trend_include_official || r.badge.is_complete())
        .collect();
    // 时间从左到右升序
    series.sort_by_key(|r| r.epoch_ms);
    if series.len() > 60 {
        let start = series.len() - 60;
        series = series.split_off(start);
    }

    show_card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr(lang, "同项目近期趋势", "Scenario Trend"))
                    .size(type_scale::CAPTION)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            ui.label(
                RichText::new(tr(
                    lang,
                    "● 完整采集   ○ 官方历史（点击节点联动选中）",
                    "● Complete   ○ Official (click node to inspect)",
                ))
                .size(type_scale::FOOTNOTE)
                .color(palette::TEXT_MUTED),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let toggle_lbl = if state.bottom_expanded {
                    tr(lang, "恢复双图视图", "Restore Split")
                } else {
                    tr(lang, "展开下半屏", "Expand Detail")
                };
                if ui.small_button(toggle_lbl).clicked() {
                    *action_out = Some(HistoryShellAction::ToggleBottomExpanded);
                }
            });
        });

        if state.bottom_expanded {
            return;
        }

        ui.add_space(6.0);
        let desired_h = 148.0;
        let (rect, resp) = ui.allocate_exact_size(
            Vec2::new(ui.available_width().max(200.0), desired_h),
            Sense::click(),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, Rounding::same(8.0), palette::BG_CANVAS);

        let val_of = |r: &HistoryRunRow| -> Option<f32> {
            match state.trend_metric {
                HistoryTrendMetric::Score => r.score.is_finite().then_some(r.score),
                HistoryTrendMetric::Accuracy => r.accuracy_pct.filter(|v| v.is_finite()),
                HistoryTrendMetric::Ttk => r.avg_ttk_ms.filter(|v| v.is_finite() && *v > 0.0),
            }
        };

        let pts_vals: Vec<(usize, f32)> = series
            .iter()
            .enumerate()
            .filter_map(|(i, r)| val_of(r).map(|v| (i, v)))
            .collect();

        if pts_vals.is_empty() {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                tr(
                    lang,
                    "当前口径下暂无可绘制的趋势点",
                    "No plottable trend points in current filter",
                ),
                FontId::proportional(12.0),
                palette::TEXT_MUTED,
            );
            return;
        }

        let mut min_v = pts_vals.iter().map(|(_, v)| *v).fold(f32::INFINITY, f32::min);
        let mut max_v = pts_vals
            .iter()
            .map(|(_, v)| *v)
            .fold(f32::NEG_INFINITY, f32::max);
        if state.trend_metric == HistoryTrendMetric::Score {
            if let Some(ref pb) = dual_pb.all_history_pb {
                max_v = max_v.max(pb.score);
            }
        }
        if (max_v - min_v).abs() < 1e-3 {
            min_v -= 1.0;
            max_v += 1.0;
        } else {
            let pad = (max_v - min_v) * 0.12;
            min_v -= pad;
            max_v += pad;
        }

        let plot = rect.shrink2(Vec2::new(16.0, 14.0));
        let n = series.len().max(1);
        let map_pos = |idx: usize, val: f32| -> Pos2 {
            let tx = if n <= 1 {
                0.5
            } else {
                idx as f32 / (n - 1) as f32
            };
            let ty = ((val - min_v) / (max_v - min_v)).clamp(0.0, 1.0);
            Pos2::new(
                plot.left() + tx * plot.width(),
                plot.bottom() - ty * plot.height(),
            )
        };

        // 仅在分数轴绘制金色全历史 PB 参考线
        if state.trend_metric == HistoryTrendMetric::Score {
            if let Some(ref pb) = dual_pb.all_history_pb {
                let y = map_pos(0, pb.score).y;
                draw_dashed_line(
                    &painter,
                    Pos2::new(plot.left(), y),
                    Pos2::new(plot.right(), y),
                    Stroke::new(1.0, palette::GOLD),
                    6.0,
                    4.0,
                );
                painter.text(
                    Pos2::new(plot.right() - 4.0, (y - 10.0).max(plot.top() + 2.0)),
                    Align2::RIGHT_TOP,
                    format!("PB {:.1}", pb.score),
                    FontId::proportional(10.0),
                    palette::GOLD,
                );
            }
        }

        // 连线（跳过缺值点，绝不编造 0）
        let line_color = palette::ORANGE;
        for w in pts_vals.windows(2) {
            let p0 = map_pos(w[0].0, w[0].1);
            let p1 = map_pos(w[1].0, w[1].1);
            painter.line_segment([p0, p1], Stroke::new(1.8, line_color));
        }

        let pointer_pos = ui.input(|i| i.pointer.hover_pos());
        let mut hovered_row: Option<(Pos2, &HistoryRunRow, f32)> = None;
        for (idx, val) in pts_vals {
            let row = series[idx];
            let pos = map_pos(idx, val);
            let is_selected = state.selected_run_id.as_ref() == Some(&row.id);
            let radius = if is_selected { 5.2 } else { 3.6 };
            if row.badge.is_complete() {
                painter.circle_filled(pos, radius, palette::accent());
            } else {
                painter.circle_filled(pos, radius, palette::BG_CANVAS);
                painter.circle_stroke(pos, radius, Stroke::new(1.6, palette::TEXT_SECONDARY));
            }
            if is_selected {
                painter.circle_stroke(pos, radius + 2.5, Stroke::new(1.4, palette::TEXT_PRIMARY));
            }
            if let Some(hp) = pointer_pos {
                if hp.distance(pos) <= 9.0 {
                    hovered_row = Some((pos, row, val));
                    if resp.clicked() {
                        *action_out = Some(HistoryShellAction::SelectRun(row.id.clone()));
                    }
                }
            }
        }

        if let Some((pos, row, val)) = hovered_row {
            let tip = format!(
                "{} · {} · {:.1}",
                row.date_label,
                row.badge.short_label(lang == UiLang::Zh),
                val
            );
            painter.text(
                Pos2::new(pos.x.clamp(plot.left() + 40.0, plot.right() - 40.0), plot.top()),
                Align2::CENTER_TOP,
                tip,
                FontId::proportional(10.5),
                palette::TEXT_PRIMARY,
            );
        }
    });
}

/// 渲染右侧单栏控制抽屉（3 KPI + 时间流/仅本项目 + 来源过滤 + 搜索 + 手风琴列表）。
pub(crate) fn render_history_right_drawer(
    ui: &mut egui::Ui,
    lang: UiLang,
    rows: &[HistoryRunRow],
    dual_pb: &DualPbSummary,
    state: &mut HistoryShellState,
    action_out: &mut Option<HistoryShellAction>,
) {
    let zh = lang == UiLang::Zh;
    let filtered = filter_drawer_rows(rows, state);

    // 顶部 3 列 KPI
    let valid_scores: Vec<f32> = filtered
        .iter()
        .filter(|r| !r.is_empty_run && r.score.is_finite())
        .map(|r| r.score)
        .collect();
    let avg_score = if valid_scores.is_empty() {
        None
    } else {
        Some(valid_scores.iter().sum::<f32>() / valid_scores.len() as f32)
    };
    let valid_acc: Vec<f32> = filtered
        .iter()
        .filter(|r| !r.is_empty_run)
        .filter_map(|r| r.accuracy_pct.filter(|v| v.is_finite()))
        .collect();
    let avg_acc = if valid_acc.is_empty() {
        None
    } else {
        Some(valid_acc.iter().sum::<f32>() / valid_acc.len() as f32)
    };

    show_inset(ui, |ui| {
        ui.columns(3, |cols| {
            cols[0].label(
                RichText::new(tr(lang, "全历史 PB", "All-Time PB"))
                    .size(type_scale::FOOTNOTE)
                    .color(palette::TEXT_SECONDARY),
            );
            let pb_main = dual_pb
                .all_history_pb
                .as_ref()
                .map(|p| format!("{:.1}", p.score))
                .unwrap_or_else(|| "—".to_string());
            cols[0].label(
                RichText::new(pb_main)
                    .size(type_scale::BODY)
                    .bold()
                    .color(palette::GOLD),
            );
            let pb_sub = dual_pb
                .complete_pb
                .as_ref()
                .map(|p| format!("{}: {:.1}", tr(lang, "完整 PB", "Full PB"), p.score))
                .unwrap_or_else(|| format!("{}: —", tr(lang, "完整 PB", "Full PB")));
            cols[0].label(
                RichText::new(pb_sub)
                    .size(10.0)
                    .color(palette::TEXT_MUTED),
            );

            cols[1].label(
                RichText::new(tr(lang, "平均分数", "Avg Score"))
                    .size(type_scale::FOOTNOTE)
                    .color(palette::TEXT_SECONDARY),
            );
            cols[1].label(
                RichText::new(
                    avg_score
                        .map(|v| format!("{:.1}", v))
                        .unwrap_or_else(|| "—".to_string()),
                )
                .size(type_scale::BODY)
                .bold()
                .color(palette::TEXT_PRIMARY),
            );

            cols[2].label(
                RichText::new(tr(lang, "平均命中率", "Avg Acc"))
                    .size(type_scale::FOOTNOTE)
                    .color(palette::TEXT_SECONDARY),
            );
            cols[2].label(
                RichText::new(
                    avg_acc
                        .map(|v| format!("{:.1}%", v))
                        .unwrap_or_else(|| "—".to_string()),
                )
                .size(type_scale::BODY)
                .bold()
                .color(palette::GREEN),
            );
        });
    });

    ui.add_space(6.0);
    // 2 模式切换
    ui.horizontal(|ui| {
        for (mode, lbl) in [
            (
                HistoryDrawerMode::AllRecent,
                tr(lang, "全部最近（时间流）", "All Recent"),
            ),
            (
                HistoryDrawerMode::ScenarioOnly,
                tr(lang, "仅看本项目", "This Scenario"),
            ),
        ] {
            let active = state.drawer_mode == mode;
            if ui
                .selectable_label(active, RichText::new(lbl).size(type_scale::CAPTION))
                .clicked()
            {
                state.drawer_mode = mode;
            }
        }
    });

    ui.add_space(4.0);
    // 来源筛选胶囊
    ui.horizontal_wrapped(|ui| {
        for (flt, lbl) in [
            (HistorySourceFilter::All, tr(lang, "全部来源", "All")),
            (
                HistorySourceFilter::CompleteOnly,
                tr(lang, "● 仅完整", "● Full"),
            ),
            (
                HistorySourceFilter::OfficialOnly,
                tr(lang, "○ 仅官方", "○ Official"),
            ),
        ] {
            let active = state.source_filter == flt;
            let btn = egui::Button::new(RichText::new(lbl).size(type_scale::FOOTNOTE).color(
                if active {
                    palette::TEXT_DARK
                } else {
                    palette::TEXT_SECONDARY
                },
            ))
            .fill(if active {
                palette::accent()
            } else {
                palette::BG_CARD_ALT
            })
            .rounding(Rounding::same(6.0));
            if ui.add(btn).clicked() {
                state.source_filter = flt;
            }
        }
    });

    ui.add_space(4.0);
    ui.add(
        egui::TextEdit::singleline(&mut state.drawer_search)
            .hint_text(tr(lang, "搜索场景名 / 灵敏度 / 日期…", "Search scenario / sens / date…"))
            .desired_width(f32::INFINITY),
    );
    ui.add_space(6.0);

    egui::ScrollArea::vertical()
        .id_source("history_right_drawer_list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if filtered.is_empty() {
                ui.label(
                    RichText::new(tr(lang, "当前筛选条件下无匹配对局", "No matching runs"))
                        .size(type_scale::CAPTION)
                        .color(palette::TEXT_MUTED),
                );
                return;
            }
            for row in filtered.into_iter().take(250) {
                let is_selected = state.selected_run_id.as_ref() == Some(&row.id);
                let marker = if row.badge.is_complete() {
                    "●"
                } else {
                    "○"
                };
                let marker_col = if row.badge.is_complete() {
                    palette::accent()
                } else {
                    palette::TEXT_SECONDARY
                };
                let frame = egui::Frame::none()
                    .fill(if is_selected {
                        palette::accent_soft(32)
                    } else {
                        palette::BG_CARD
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if is_selected {
                            palette::accent()
                        } else {
                            palette::BORDER
                        },
                    ))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(Margin::symmetric(8.0, 6.0));
                let resp = frame
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(marker).size(11.0).color(marker_col));
                            ui.label(
                                RichText::new(truncate_str(&row.scenario_name, 22))
                                    .size(type_scale::CAPTION)
                                    .bold()
                                    .color(palette::TEXT_PRIMARY),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(
                                    RichText::new(format!("{:.1}", row.score))
                                        .size(type_scale::CAPTION)
                                        .bold()
                                        .color(palette::TEXT_PRIMARY),
                                );
                            });
                        });
                        ui.horizontal(|ui| {
                            render_mini_pill(
                                ui,
                                row.badge.short_label(zh),
                                if row.badge.is_complete() {
                                    palette::GREEN
                                } else {
                                    palette::TEXT_SECONDARY
                                },
                            );
                            let acc_str = row
                                .accuracy_pct
                                .map(|v| format!("{:.1}%", v))
                                .unwrap_or_else(|| "—".to_string());
                            ui.label(
                                RichText::new(format!("{} · {}", acc_str, row.date_label))
                                    .size(10.5)
                                    .color(palette::TEXT_MUTED),
                            );
                        });
                        if is_selected {
                            ui.add_space(4.0);
                            let dur = row
                                .duration_sec
                                .map(|s| format!("{:.0}s", s))
                                .unwrap_or_else(|| "—".to_string());
                            let kills = row
                                .kills_total
                                .map(|k| k.to_string())
                                .unwrap_or_else(|| "—".to_string());
                            let sens = row
                                .cm_per_360
                                .map(|c| format!("{:.1}cm", c))
                                .unwrap_or_else(|| "—".to_string());
                            ui.label(
                                RichText::new(format!(
                                    "{}: {}  |  {}: {}  |  {}: {}",
                                    tr(lang, "时长", "Dur"),
                                    dur,
                                    tr(lang, "击杀", "Kills"),
                                    kills,
                                    tr(lang, "灵敏度", "Sens"),
                                    sens
                                ))
                                .size(10.5)
                                .color(palette::TEXT_SECONDARY),
                            );
                        }
                    })
                    .response
                    .interact(Sense::click());
                if resp.clicked() {
                    *action_out = Some(HistoryShellAction::SelectRun(row.id.clone()));
                }
                ui.add_space(4.0);
            }
        });
}

/// 渲染官方历史局的单局摘要头与「可点击置灰」纯遥测 Tab 栏（零布局跳动、严禁用 `add_enabled(false)`）。
pub(crate) fn render_official_summary_header(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    dual_pb: &DualPbSummary,
    active_degraded_tab: Option<ActiveTabId>,
    action_out: &mut Option<HistoryShellAction>,
) {
    show_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(&row.scenario_name)
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            let badge_txt = match row.badge {
                DisplaySourceBadge::OfficialPerf => tr(lang, "官方 .perf 记录", "Official .perf"),
                DisplaySourceBadge::OfficialCsv => tr(lang, "官方 Stats.csv", "Official Stats.csv"),
                _ => row.badge.short_label(lang == UiLang::Zh),
            };
            render_mini_pill(ui, badge_txt, palette::TEXT_SECONDARY);
            ui.label(
                RichText::new(&row.date_label)
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_MUTED),
            );
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("{:.1}", row.score))
                    .size(28.0)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            if let Some(ref pb) = dual_pb.all_history_pb {
                let diff = row.score - pb.score;
                let diff_col = if diff >= -0.05 {
                    palette::GREEN
                } else {
                    palette::TEXT_SECONDARY
                };
                ui.label(
                    RichText::new(format!(
                        "{}: {:+.1}",
                        tr(lang, "对比全历史 PB", "vs All-Time PB"),
                        diff
                    ))
                    .size(type_scale::CAPTION)
                    .color(diff_col),
                );
            }
            ui.separator();
            let items = [
                (
                    tr(lang, "时长", "Duration"),
                    row.duration_sec
                        .map(|s| format!("{:.1}s", s))
                        .unwrap_or_else(|| "—".to_string()),
                ),
                (
                    tr(lang, "击杀", "Kills"),
                    row.kills_total
                        .map(|k| k.to_string())
                        .unwrap_or_else(|| "—".to_string()),
                ),
                (
                    tr(lang, "命中率", "Accuracy"),
                    row.accuracy_pct
                        .map(|a| format!("{:.1}%", a))
                        .unwrap_or_else(|| "—".to_string()),
                ),
                (
                    tr(lang, "击杀耗时", "TTK"),
                    row.avg_ttk_ms
                        .map(|t| format!("{:.0} ms", t))
                        .unwrap_or_else(|| "—".to_string()),
                ),
                (
                    tr(lang, "灵敏度", "Sens"),
                    row.cm_per_360
                        .map(|c| format!("{:.1} cm", c))
                        .unwrap_or_else(|| "—".to_string()),
                ),
            ];
            for (k, v) in items {
                ui.label(
                    RichText::new(format!("{k}: {v}"))
                        .size(type_scale::CAPTION)
                        .color(palette::TEXT_SECONDARY),
                );
            }
        });
    });

    ui.add_space(6.0);
    // 单行页签栏：局内曲线 + 7 个原位置灰可点击 Tab（保持零布局跳动）
    ui.horizontal_wrapped(|ui| {
        let curve_active = active_degraded_tab.is_none();
        let curve_btn = egui::Button::new(
            RichText::new(tr(lang, "局内曲线", "In-Run Curve"))
                .size(type_scale::CAPTION)
                .color(if curve_active {
                    palette::TEXT_DARK
                } else {
                    palette::TEXT_PRIMARY
                }),
        )
        .fill(if curve_active {
            palette::accent()
        } else {
            palette::BG_CARD_ALT
        })
        .rounding(Rounding::same(7.0));
        if ui.add(curve_btn).clicked() {
            *action_out = Some(HistoryShellAction::ReturnToPerfCurve);
        }

        let muted_tabs = [
            (ActiveTabId::Heatmap, tr(lang, "热力图 & 结论", "Heatmap")),
            (ActiveTabId::Polar8Way, tr(lang, "八方向雷达", "8-Way")),
            (ActiveTabId::ReactionFitts, tr(lang, "反应 & 动力学", "Reaction")),
            (ActiveTabId::MechanicsFatigue, tr(lang, "平滑 & 疲劳", "Smoothness")),
            (ActiveTabId::TimelineInspector, tr(lang, "逐发时序", "Timeline")),
            (ActiveTabId::Progression, tr(lang, "历史进化", "Progression")),
            (ActiveTabId::Replay, tr(lang, "回放", "Replay")),
        ];
        for (tab_id, lbl) in muted_tabs {
            let selected = active_degraded_tab == Some(tab_id);
            let btn = egui::Button::new(
                RichText::new(lbl)
                    .size(type_scale::CAPTION)
                    .color(if selected {
                        palette::TEXT_PRIMARY
                    } else {
                        palette::TEXT_MUTED
                    }),
            )
            .fill(if selected {
                palette::BG_RAISED
            } else {
                palette::BG_CARD
            })
            .stroke(Stroke::new(
                1.0,
                if selected {
                    palette::BORDER_STRONG
                } else {
                    palette::BORDER
                },
            ))
            .rounding(Rounding::same(7.0));
            if ui.add(btn).clicked() {
                *action_out = Some(HistoryShellAction::SwitchTab(tab_id));
            }
        }
    });
}

/// 渲染 `.perf` 局内逐秒曲线，或 `Stats.csv` / 无事件时的诚实提示。
pub(crate) fn render_in_run_perf_curve(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    perf_result: Option<&Result<PerfDecodedRun, String>>,
) {
    show_card(ui, |ui| {
        if row.capabilities.perf_curve.is_err() {
            let msg = match row.capabilities.perf_curve {
                Err(FeatureUnavailableReason::OfficialCsvOnly) => tr(
                    lang,
                    "当前为官方 Stats.csv 记录，不含逐秒曲线数据。",
                    "This is an official Stats.csv record and contains no per-second timeline data.",
                ),
                _ => tr(
                    lang,
                    "当前对局缺少匹配的 .perf 逐秒事件文件。",
                    "No matching .perf per-second timeline file for this run.",
                ),
            };
            ui.label(
                RichText::new(msg)
                    .size(type_scale::BODY)
                    .color(palette::TEXT_SECONDARY),
            );
            return;
        }

        let Some(res) = perf_result else {
            ui.label(
                RichText::new(tr(lang, "正在准备局内曲线…", "Preparing in-run curve…"))
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_MUTED),
            );
            return;
        };
        let Ok(decoded) = res else {
            ui.label(
                RichText::new(tr(
                    lang,
                    "官方 .perf 文件读取或解码失败（已安全跳过，不编造数据）。",
                    "Failed to decode .perf file (honestly skipped without fabrication).",
                ))
                .size(type_scale::BODY)
                .color(palette::AMBER),
            );
            return;
        };
        if !decoded.has_timed_events || decoded.timeline.is_empty() {
            ui.label(
                RichText::new(tr(
                    lang,
                    "该 .perf 文件未记录逐秒事件时间戳，仅可查看单局汇总数据。",
                    "This .perf file recorded no per-second timestamps; summary metrics only.",
                ))
                .size(type_scale::BODY)
                .color(palette::TEXT_SECONDARY),
            );
            return;
        }

        let total_sec = decoded.timeline.len();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} (0:00–{}:{:02})",
                    tr(lang, "局内逐秒命中率曲线", "In-Run Per-Second Accuracy"),
                    total_sec / 60,
                    total_sec % 60
                ))
                .size(type_scale::CAPTION)
                .bold()
                .color(palette::TEXT_PRIMARY),
            );
            if (decoded.time_scale - 1.0).abs() > 0.01 {
                render_mini_pill(
                    ui,
                    &format!("TimeScale {:.2}x", decoded.time_scale),
                    palette::TEAL,
                );
            }
        });
        ui.add_space(6.0);
        let (rect, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width().max(240.0), 170.0),
            Sense::hover(),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, Rounding::same(8.0), palette::BG_CANVAS);
        let plot = rect.shrink2(Vec2::new(14.0, 14.0));

        let mut prev_pt: Option<Pos2> = None;
        for (i, b) in decoded.timeline.iter().enumerate() {
            let x = if total_sec <= 1 {
                plot.center().x
            } else {
                plot.left() + (i as f32 / (total_sec - 1) as f32) * plot.width()
            };
            if let Some(acc) = b.accuracy_pct {
                let y = plot.bottom() - (acc.clamp(0.0, 100.0) / 100.0) * plot.height();
                let cur = Pos2::new(x, y);
                if let Some(p) = prev_pt {
                    painter.line_segment([p, cur], Stroke::new(1.8, palette::accent()));
                }
                painter.circle_filled(cur, 2.2, palette::accent());
                prev_pt = Some(cur);
            } else {
                // 零开火秒诚实断线，不补 0%
                prev_pt = None;
            }
        }
    });
}

/// 渲染官方局点击置灰纯遥测 Tab 后的诚实降级说明卡（含直达返回按钮与最近完整局跳转）。
pub(crate) fn render_official_degradation_card(
    ui: &mut egui::Ui,
    lang: UiLang,
    rows: &[HistoryRunRow],
    current_row: &HistoryRunRow,
    _capabilities: &RunCapabilities,
    action_out: &mut Option<HistoryShellAction>,
) {
    show_card(ui, |ui| {
        ui.label(
            RichText::new(tr(
                lang,
                "当前为 KovaaK's 官方历史记录，不包含 3D 靶面落点与 RawInput 逐帧遥测",
                "Official KovaaK's history record has no 3D target plane or RawInput frame telemetry",
            ))
            .size(type_scale::SECTION_TITLE)
            .bold()
            .color(palette::TEXT_PRIMARY),
        );
        ui.add_space(6.0);
        ui.label(
            RichText::new(tr(
                lang,
                "为保证零编造原则，本软件不会为官方记录估算或回填 3D 热力图、3D 回放、八方向雷达或手部动力学指标。",
                "Per Zero Fabrication policy, 3D heatmaps, 3D replay, 8-way polar, and hand kinetics are never estimated or fabricated for official records.",
            ))
            .size(type_scale::BODY)
            .color(palette::TEXT_SECONDARY),
        );
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            let ret_label = if current_row.capabilities.perf_curve.is_ok() {
                tr(lang, "返回局内曲线", "Back to In-Run Curve")
            } else {
                tr(lang, "返回单局摘要", "Back to Run Summary")
            };
            if ui.button(ret_label).clicked() {
                *action_out = Some(HistoryShellAction::ReturnToPerfCurve);
            }
            if let Some(latest_complete) =
                find_latest_complete_run_for_scenario(rows, &current_row.scenario_key)
            {
                let _ = normalize_scenario_key(&latest_complete.scenario_name);
                if ui
                    .button(
                        RichText::new(tr(
                            lang,
                            "跳到本项目最近完整局",
                            "Jump to Latest Complete Run",
                        ))
                        .color(palette::TEXT_DARK),
                    )
                    .clicked()
                {
                    *action_out = Some(HistoryShellAction::JumpToLatestComplete(
                        current_row.scenario_key.clone(),
                    ));
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::official_history::{compute_capabilities, compute_dual_pb, RunEvidence};
    use crate::gui::theme::configure_visuals_and_fonts;
    use eframe::egui::Rect;
    use std::path::PathBuf;

    fn mk_row(
        id: RunId,
        scen: &str,
        epoch_ms: u64,
        score: f32,
        badge: DisplaySourceBadge,
    ) -> HistoryRunRow {
        let evidence = RunEvidence {
            telemetry_path: matches!(id, RunId::Telemetry(_)).then(|| PathBuf::from("a.json")),
            perf_path: matches!(badge, DisplaySourceBadge::OfficialPerf)
                .then(|| PathBuf::from("a.perf")),
            csv_path: matches!(badge, DisplaySourceBadge::OfficialCsv)
                .then(|| PathBuf::from("a.csv")),
            has_replay_sidecar: badge == DisplaySourceBadge::Complete,
        };
        HistoryRunRow {
            id,
            scenario_name: scen.to_string(),
            scenario_key: normalize_scenario_key(scen),
            epoch_ms,
            date_label: "12-10 18:00".to_string(),
            date_day: "2026-12-10".to_string(),
            score,
            accuracy_pct: Some(82.0),
            kills_total: Some(30),
            avg_ttk_ms: badge.is_complete().then_some(400.0),
            duration_sec: Some(60.0),
            cm_per_360: badge.is_complete().then_some(34.6),
            is_empty_run: false,
            is_synthetic: false,
            badge,
            capabilities: compute_capabilities(badge, &evidence),
            evidence,
            telemetry_index: None,
        }
    }

    #[test]
    fn should_dock_right_drawer_respects_narrow_and_135x_zoom_width() {
        // 900px 窗口 × 1.35x 缩放扣掉 172px 导航 = 494.6pt < 680pt -> 必须折叠
        let central_narrow = (900.0 / 1.35) - 172.0;
        assert!(!should_dock_right_drawer(central_narrow));
        // 1360px 默认窗口扣掉 172px 导航 = 1188pt >= 680pt -> 常驻右栏
        assert!(should_dock_right_drawer(1360.0 - 172.0));
    }

    #[test]
    fn find_latest_complete_run_ignores_official_and_incomplete_and_backfill() {
        let rows = vec![
            mk_row(
                RunId::Official("o1".into()),
                "Pasu",
                3000,
                120.0,
                DisplaySourceBadge::OfficialPerf,
            ),
            mk_row(
                RunId::Telemetry(PathBuf::from("inc.json")),
                "Pasu",
                2500,
                110.0,
                DisplaySourceBadge::IncompleteTelemetry,
            ),
            mk_row(
                RunId::Telemetry(PathBuf::from("bf.json")),
                "Pasu",
                2200,
                105.0,
                DisplaySourceBadge::RawInputBackfill,
            ),
            mk_row(
                RunId::Telemetry(PathBuf::from("c1.json")),
                "Pasu",
                1500,
                100.0,
                DisplaySourceBadge::Complete,
            ),
        ];
        let found = find_latest_complete_run_for_scenario(&rows, "pasu").unwrap();
        assert_eq!(found.id, RunId::Telemetry(PathBuf::from("c1.json")));
    }

    #[test]
    fn headless_official_perf_and_csv_render_and_muted_tabs_clickable() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);

        let rows = vec![
            mk_row(
                RunId::Official("off_perf".into()),
                "1wall 6targets small",
                2000,
                125.0,
                DisplaySourceBadge::OfficialPerf,
            ),
            mk_row(
                RunId::Official("off_csv".into()),
                "1wall 6targets small",
                1800,
                118.0,
                DisplaySourceBadge::OfficialCsv,
            ),
            mk_row(
                RunId::Telemetry(PathBuf::from("full.json")),
                "1wall 6targets small",
                1500,
                115.0,
                DisplaySourceBadge::Complete,
            ),
        ];
        let dual_pb = compute_dual_pb(&rows, "1wall 6targets small");
        let mut state = HistoryShellState {
            selected_run_id: Some(rows[0].id.clone()),
            active_scenario_key: Some("1wall 6targets small".into()),
            official_degraded_tab: Some(ActiveTabId::Replay),
            ..Default::default()
        };

        let mut raw_input = egui::RawInput::default();
        raw_input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 760.0)));

        let _ = ctx.run(raw_input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut action = None;
                render_history_top_controls(
                    ui,
                    UiLang::Zh,
                    &rows,
                    &mut state,
                    "1wall 6targets small",
                    true,
                    false,
                    &mut action,
                );
                render_history_trend_strip(
                    ui,
                    UiLang::Zh,
                    &rows,
                    "1wall 6targets small",
                    &dual_pb,
                    &state,
                    &mut action,
                );
                render_official_summary_header(
                    ui,
                    UiLang::Zh,
                    &rows[0],
                    &dual_pb,
                    state.official_degraded_tab,
                    &mut action,
                );
                render_official_degradation_card(
                    ui,
                    UiLang::Zh,
                    &rows,
                    &rows[0],
                    &rows[0].capabilities,
                    &mut action,
                );
                render_in_run_perf_curve(ui, UiLang::Zh, &rows[1], None);
                render_history_right_drawer(
                    ui,
                    UiLang::Zh,
                    &rows,
                    &dual_pb,
                    &mut state,
                    &mut action,
                );
            });
        });
    }
}
