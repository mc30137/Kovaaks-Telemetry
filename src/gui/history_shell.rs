//! 历史记录页双栏壳层、多局趋势图、右侧抽屉与官方局诚实降级视图（`src/gui/history_shell.rs`）。
//!
//! 职责边界：
//! - 仅只读消费 `&[HistoryRunRow]`、`&DualPbSummary` 与按需解码的 `PerfDecodedRun`，
//!   不直接读写磁盘、不自行去重、不持有 `&mut KovaaksCoachApp`。
//! - 所有选局/切项目/跳转动作统一通过 `Option<HistoryShellAction>` 返回给调用方原子提交。

#![allow(float_literal_f32_fallback)]

use std::collections::BTreeMap;

use eframe::egui::{
    self, Align, Align2, Color32, FontId, Layout, Margin, Pos2, Rect, RichText, Rounding, Sense,
    Stroke, Vec2,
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
use crate::gui::widgets::{
    draw_dashed_line, render_mini_pill, render_segmented_pill_bar, show_card, show_inset,
    truncate_str,
};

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

/// 抽屉列表单次最多渲染的行数；超出部分在列表底部给出诚实提示，避免长历史拖慢滚动重绘。
const DRAWER_MAX_VISIBLE_ROWS: usize = 250;

/// 抽屉筛选区聚合指标（只读派生：不重算 PB、不再次去重、不读取磁盘）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct DrawerKpiSnapshot {
    pub(crate) total: usize,
    pub(crate) complete: usize,
    pub(crate) official: usize,
    pub(crate) avg_score: Option<f32>,
    pub(crate) avg_accuracy: Option<f32>,
}

/// 汇总当前筛选结果的平均分 / 平均命中率与来源构成；空局与非有限值一律剔除。
pub(crate) fn summarize_drawer_rows(filtered: &[&HistoryRunRow]) -> DrawerKpiSnapshot {
    let mut snap = DrawerKpiSnapshot {
        total: filtered.len(),
        ..Default::default()
    };
    let mut score_sum = 0.0_f32;
    let mut score_n = 0_usize;
    let mut acc_sum = 0.0_f32;
    let mut acc_n = 0_usize;
    for row in filtered {
        if row.badge.is_complete() {
            snap.complete += 1;
        } else if row.badge.is_official() {
            snap.official += 1;
        }
        if row.is_empty_run {
            continue;
        }
        if row.score.is_finite() {
            score_sum += row.score;
            score_n += 1;
        }
        if let Some(acc) = row.accuracy_pct.filter(|v| v.is_finite()) {
            acc_sum += acc;
            acc_n += 1;
        }
    }
    if score_n > 0 {
        snap.avg_score = Some(score_sum / score_n as f32);
    }
    if acc_n > 0 {
        snap.avg_accuracy = Some(acc_sum / acc_n as f32);
    }
    snap
}

/// 抽屉行的能力投影：严格转发 `RunCapabilities`，绝不按来源徽标猜测可用性。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DrawerCapabilityView {
    pub(crate) replay: Result<(), FeatureUnavailableReason>,
    pub(crate) diagnostics: Result<(), FeatureUnavailableReason>,
}

pub(crate) fn drawer_capability_view(row: &HistoryRunRow) -> DrawerCapabilityView {
    DrawerCapabilityView {
        replay: row.capabilities.replay_3d,
        diagnostics: row.capabilities.diagnostics_3d,
    }
}

/// 诚实降级原因的短标签（与降级说明卡保持同一措辞，禁止改写成模糊话术）。
pub(crate) fn feature_unavailable_label(
    reason: FeatureUnavailableReason,
    lang: UiLang,
) -> &'static str {
    match reason {
        FeatureUnavailableReason::OfficialPerfOnly => {
            tr(lang, "仅有官方 .perf 记录", "Official .perf only")
        }
        FeatureUnavailableReason::OfficialCsvOnly => {
            tr(lang, "仅有官方 Stats.csv", "Official CSV only")
        }
        FeatureUnavailableReason::RawInputBackfillOnly => {
            tr(lang, "纯 RawInput 回填局", "RawInput backfill only")
        }
        FeatureUnavailableReason::IncompleteTelemetry => {
            tr(lang, "帧数据不完整", "Incomplete frames")
        }
        FeatureUnavailableReason::MissingReplaySidecar => {
            tr(lang, "缺少回放侧车", "No replay sidecar")
        }
        FeatureUnavailableReason::NoPerfTimeline => {
            tr(lang, "无 .perf 时间线", "No .perf timeline")
        }
    }
}

/// 选中局就地展开的指标对（缺值直接省略，不画假零值）。
pub(crate) fn drawer_run_metric_pairs(lang: UiLang, row: &HistoryRunRow) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    if let Some(dur) = row.duration_sec.filter(|v| v.is_finite() && *v > 0.0) {
        out.push((tr(lang, "时长", "Dur").to_string(), format!("{:.0}s", dur)));
    }
    if let Some(kills) = row.kills_total {
        out.push((tr(lang, "击杀", "Kills").to_string(), kills.to_string()));
    }
    if let Some(cm) = row.cm_per_360.filter(|v| v.is_finite() && *v > 0.0) {
        out.push((
            tr(lang, "灵敏度", "Sens").to_string(),
            format!("{:.1}cm", cm),
        ));
    }
    if let Some(ttk) = row.avg_ttk_ms.filter(|v| v.is_finite() && *v > 0.0) {
        out.push((tr(lang, "TTK", "TTK").to_string(), format!("{:.0}ms", ttk)));
    }
    out
}

/// 是否处于「搜索 / 来源」等可重置筛选态（浏览模式不参与重置）。
pub(crate) fn drawer_filters_active(state: &HistoryShellState) -> bool {
    !state.drawer_search.trim().is_empty() || state.source_filter != HistorySourceFilter::All
}

/// 来源标记：实心 `●` = 完整采集，空心 `○` = 官方记录（用画笔绘制，避免字形依赖）。
fn draw_drawer_source_marker(ui: &mut egui::Ui, complete: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(10.0, 12.0), Sense::hover());
    let center = rect.center();
    if complete {
        ui.painter().circle_filled(center, 3.2, palette::accent());
    } else {
        ui.painter()
            .circle_stroke(center, 2.7, Stroke::new(1.2, palette::TEXT_SECONDARY));
    }
}

/// 抽屉筛选胶囊：选中为实心强调色，未选中为抬升灰底 + 细描边。
fn drawer_filter_chip(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
    let text_color = if active {
        palette::TEXT_DARK
    } else {
        palette::TEXT_SECONDARY
    };
    let btn = egui::Button::new(
        RichText::new(label)
            .size(type_scale::FOOTNOTE)
            .color(text_color),
    )
    .fill(if active {
        palette::accent()
    } else {
        palette::BG_CARD
    })
    .stroke(if active {
        Stroke::NONE
    } else {
        Stroke::new(1.0, palette::BORDER_STRONG)
    })
    .rounding(Rounding::same(7.0))
    .min_size(Vec2::new(0.0, 21.0));
    let resp = ui.add(btn);
    if resp.hovered() && !active {
        ui.painter().rect_filled(
            resp.rect,
            Rounding::same(7.0),
            palette::tint(Color32::WHITE, 8),
        );
    }
    resp
}

/// 抽屉顶部 3 列 KPI：全历史 PB（+ 完整 PB 副标）/ 平均分数 / 平均命中率。
fn render_drawer_kpi(
    ui: &mut egui::Ui,
    lang: UiLang,
    dual_pb: &DualPbSummary,
    kpi: &DrawerKpiSnapshot,
) {
    show_inset(ui, |ui| {
        let col_gap = 8.0;
        let col_w = ((ui.available_width() - col_gap * 2.0) / 3.0).max(40.0);
        let pb_main = dual_pb
            .all_history_pb
            .as_ref()
            .map(|p| format!("{:.1}", p.score))
            .unwrap_or_else(|| "—".to_string());
        let pb_sub = dual_pb
            .complete_pb
            .as_ref()
            .map(|p| format!("{} {:.1}", tr(lang, "完整", "Full"), p.score))
            .unwrap_or_else(|| format!("{} —", tr(lang, "完整", "Full")));
        // 三列统一「标签 / 主值 / 副标」三层，保证任意抽屉宽度下三列主值严格同高。
        let cells: [(&str, String, Color32, String); 3] = [
            (
                tr(lang, "全历史 PB", "All-Time PB"),
                pb_main,
                palette::GOLD,
                pb_sub,
            ),
            (
                tr(lang, "平均分数", "Avg Score"),
                kpi.avg_score
                    .map(|v| format!("{:.1}", v))
                    .unwrap_or_else(|| "—".to_string()),
                palette::TEXT_PRIMARY,
                format!("{} {}", tr(lang, "筛选", "Filtered"), kpi.total),
            ),
            (
                tr(lang, "平均命中率", "Avg Acc"),
                kpi.avg_accuracy
                    .map(|v| format!("{:.1}%", v))
                    .unwrap_or_else(|| "—".to_string()),
                palette::GREEN,
                format!("● {} · ○ {}", kpi.complete, kpi.official),
            ),
        ];

        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(col_gap, 0.0);
            for (label, value, color, sub) in cells {
                ui.allocate_ui_with_layout(
                    Vec2::new(col_w, 0.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(col_w);
                        ui.spacing_mut().item_spacing = Vec2::new(4.0, 1.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(label)
                                    .size(type_scale::FOOTNOTE)
                                    .color(palette::TEXT_SECONDARY),
                            )
                            .truncate(),
                        );
                        ui.add(
                            egui::Label::new(RichText::new(value).size(15.0).bold().color(color))
                                .truncate(),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(sub).size(9.5).color(palette::TEXT_MUTED),
                            )
                            .truncate(),
                        );
                    },
                );
            }
        });
    });
}

/// 选中局就地展开的手风琴详情：指标对 + 诚实能力说明。
fn render_drawer_run_details(ui: &mut egui::Ui, lang: UiLang, row: &HistoryRunRow) {
    ui.add_space(5.0);
    show_inset(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
        let pairs = drawer_run_metric_pairs(lang, row);
        if !pairs.is_empty() {
            // 单段落 LayoutJob：标签淡色、数值高亮，宽度不足时只在指标之间的分隔点换行，
            // 既不会溢出面板，也不会把「34.6cm」这类数值拆成两行。
            let label_fmt = egui::TextFormat {
                font_id: FontId::proportional(9.5),
                color: palette::TEXT_MUTED,
                ..Default::default()
            };
            let value_fmt = egui::TextFormat {
                font_id: FontId::proportional(10.5),
                color: palette::TEXT_PRIMARY,
                ..Default::default()
            };
            let mut job = egui::text::LayoutJob::default();
            for (idx, (label, value)) in pairs.iter().enumerate() {
                if idx > 0 {
                    // 只在这些普通空格处允许换行，行尾不会留下悬空的分隔符
                    job.append("    ", 0.0, label_fmt.clone());
                }
                job.append(label, 0.0, label_fmt.clone());
                // 不换行空格：保证「TTK 400ms」这类「标签 + 数值」永远不会被拆成两行
                job.append("\u{00A0}", 0.0, label_fmt.clone());
                job.append(value, 0.0, value_fmt.clone());
            }
            job.wrap.max_width = ui.available_width().max(60.0);
            ui.add(egui::Label::new(job).wrap());
        }

        let view = drawer_capability_view(row);
        let (txt, col) = match (view.replay, view.diagnostics) {
            (Ok(()), Ok(())) => (
                tr(lang, "回放可用 · 3D 诊断可用", "Replay ready · 3D ready").to_string(),
                palette::GREEN,
            ),
            (Err(replay), Ok(())) => (
                format!(
                    "{}（{}）· {}",
                    tr(lang, "回放不可用", "No replay"),
                    feature_unavailable_label(replay, lang),
                    tr(lang, "3D 诊断可用", "3D ready")
                ),
                palette::TEXT_SECONDARY,
            ),
            (Ok(()), Err(diag)) => (
                format!(
                    "{} · {}（{}）",
                    tr(lang, "回放可用", "Replay ready"),
                    tr(lang, "3D 诊断不可用", "No 3D"),
                    feature_unavailable_label(diag, lang)
                ),
                palette::TEXT_SECONDARY,
            ),
            (Err(replay), Err(_)) => (
                format!(
                    "{}（{}）",
                    tr(lang, "回放与 3D 诊断不可用", "No replay or 3D"),
                    feature_unavailable_label(replay, lang)
                ),
                palette::TEXT_MUTED,
            ),
        };
        ui.label(RichText::new(txt).size(9.5).color(col));
    });
}

/// 单条对局卡片：来源标记 + 场景名（按抽屉宽度截断）+ 右对齐分数 + 来源/命中率/日期副行。
fn render_drawer_run_row(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    is_selected: bool,
) -> egui::Response {
    let zh = lang == UiLang::Zh;
    let frame = egui::Frame::none()
        .fill(if is_selected {
            palette::accent_soft(26)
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
        .inner_margin(Margin::symmetric(9.0, 7.0));

    let resp = frame
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("{:.1}", row.score))
                                .size(type_scale::CAPTION)
                                .bold()
                                .color(if is_selected {
                                    palette::accent()
                                } else {
                                    palette::TEXT_PRIMARY
                                }),
                        )
                        .extend(),
                    );
                    ui.add_space(2.0);
                    // 分数先占位，场景名只在剩余宽度内截断，保证任何抽屉宽度下都不折行、不压分数。
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                        draw_drawer_source_marker(ui, row.badge.is_complete());
                        ui.add(
                            egui::Label::new(
                                RichText::new(&row.scenario_name)
                                    .size(type_scale::CAPTION)
                                    .bold()
                                    .color(palette::TEXT_PRIMARY),
                            )
                            .truncate(),
                        );
                    });
                });
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 3.0);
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
                    .filter(|v| v.is_finite())
                    .map(|v| format!("{:.1}%", v))
                    .unwrap_or_else(|| "—".to_string());
                ui.add(egui::Label::new(
                    RichText::new(format!("{} · {}", acc_str, row.date_label))
                        .size(10.0)
                        .color(palette::TEXT_MUTED),
                ));
            });
            if is_selected {
                render_drawer_run_details(ui, lang, row);
            }
        })
        .response
        .interact(Sense::click());

    if resp.hovered() && !is_selected {
        ui.painter().rect_filled(
            resp.rect,
            Rounding::same(8.0),
            palette::tint(Color32::WHITE, 7),
        );
    }
    if is_selected {
        let bar_h = (resp.rect.height() - 16.0).max(10.0);
        ui.painter().rect_filled(
            Rect::from_min_size(
                Pos2::new(resp.rect.min.x + 3.0, resp.rect.min.y + 8.0),
                Vec2::new(2.0, bar_h),
            ),
            Rounding::same(1.0),
            palette::accent(),
        );
    }

    resp.on_hover_ui(|ui| {
        ui.label(
            RichText::new(&row.scenario_name)
                .size(type_scale::CAPTION)
                .bold()
                .color(palette::TEXT_PRIMARY),
        );
        ui.label(
            RichText::new(format!(
                "{}: {} · {}",
                tr(lang, "来源", "Source"),
                row.badge.short_label(zh),
                row.date_label
            ))
            .size(type_scale::FOOTNOTE)
            .color(palette::TEXT_SECONDARY),
        );
        let mut line = format!("{} {:.1}", tr(lang, "分数", "Score"), row.score);
        if let Some(acc) = row.accuracy_pct.filter(|v| v.is_finite()) {
            line.push_str(&format!(" · {} {:.1}%", tr(lang, "命中率", "Acc"), acc));
        }
        if let Some(ttk) = row.avg_ttk_ms.filter(|v| v.is_finite() && *v > 0.0) {
            line.push_str(&format!(" · TTK {:.0}ms", ttk));
        }
        ui.label(
            RichText::new(line)
                .size(type_scale::FOOTNOTE)
                .color(palette::TEXT_SECONDARY),
        );
    })
}

/// 渲染右侧单栏控制抽屉（3 KPI + 时间流/仅本项目 + 来源过滤 + 搜索 + 手风琴列表）。
///
/// 只读消费 `&[HistoryRunRow]` 与 `&DualPbSummary`：不重算 PB、不再次去重、不读磁盘；
/// 点击行仅发出 `HistoryShellAction::SelectRun(RunId)`，由宿主统一原子提交。
pub(crate) fn render_history_right_drawer(
    ui: &mut egui::Ui,
    lang: UiLang,
    rows: &[HistoryRunRow],
    dual_pb: &DualPbSummary,
    state: &mut HistoryShellState,
    action_out: &mut Option<HistoryShellAction>,
) {
    let filtered = filter_drawer_rows(rows, state);
    let kpi = summarize_drawer_rows(&filtered);

    // —— 抽屉标题行：名称 + 当前可见局数 ——
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(
            RichText::new(tr(lang, "对局列表", "Runs"))
                .size(type_scale::SECTION_TITLE)
                .bold()
                .color(palette::TEXT_PRIMARY),
        ));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            render_mini_pill(ui, &format!("{}", kpi.total), palette::accent());
        });
    });
    ui.add_space(7.0);

    if rows.is_empty() {
        show_inset(ui, |ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "暂无可展示的对局，完成训练或扫描官方记录后自动出现",
                    "No runs yet — finish a run or scan official records",
                ))
                .size(type_scale::CAPTION)
                .color(palette::TEXT_MUTED),
            );
        });
        return;
    }

    render_drawer_kpi(ui, lang, dual_pb, &kpi);

    ui.add_space(8.0);
    // —— 浏览模式：全部最近（时间流）↔ 仅看本项目 ——
    let _ = render_segmented_pill_bar(
        ui,
        &mut state.drawer_mode,
        &[
            (
                HistoryDrawerMode::AllRecent,
                tr(lang, "全部最近（时间流）", "All Recent"),
            ),
            (
                HistoryDrawerMode::ScenarioOnly,
                tr(lang, "仅看本项目", "This Scenario"),
            ),
        ],
    );

    ui.add_space(6.0);
    // —— 来源筛选：全部来源 / ● 仅完整 / ○ 仅官方 ——
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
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
            if drawer_filter_chip(ui, lbl, active).clicked() {
                state.source_filter = flt;
            }
        }
        if drawer_filters_active(state)
            && ui
                .add(
                    egui::Button::new(
                        RichText::new(tr(lang, "重置", "Reset"))
                            .size(type_scale::FOOTNOTE)
                            .color(palette::TEXT_MUTED),
                    )
                    .frame(false),
                )
                .on_hover_text(tr(
                    lang,
                    "清除搜索与来源筛选",
                    "Clear search and source filter",
                ))
                .clicked()
        {
            state.drawer_search.clear();
            state.source_filter = HistorySourceFilter::All;
        }
    });

    ui.add_space(6.0);
    // —— 搜索框（带就地清除按钮，宽度按剩余空间精确预留，绝不被挤出面板）——
    let has_query = !state.drawer_search.trim().is_empty();
    ui.horizontal(|ui| {
        let clear_w = if has_query { 22.0 } else { 0.0 };
        let gap = if has_query {
            ui.spacing().item_spacing.x
        } else {
            0.0
        };
        let field_w = (ui.available_width() - clear_w - gap).max(80.0);
        ui.add_sized(
            [field_w, 22.0],
            egui::TextEdit::singleline(&mut state.drawer_search).hint_text(tr(
                lang,
                "搜索场景 / 灵敏度 / 日期…",
                "Search scenario / sens / date…",
            )),
        );
        if has_query
            && ui
                .add(
                    egui::Button::new(RichText::new("×").size(13.0).color(palette::TEXT_SECONDARY))
                        .frame(false),
                )
                .on_hover_text(tr(lang, "清除搜索", "Clear search"))
                .clicked()
        {
            state.drawer_search.clear();
        }
    });

    ui.add_space(7.0);
    ui.separator();
    ui.add_space(5.0);

    // —— 手风琴列表（仅列表滚动，KPI 与筛选区固定不动）——
    egui::ScrollArea::vertical()
        .id_source("history_right_drawer_list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if filtered.is_empty() {
                show_inset(ui, |ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "当前筛选条件下无匹配对局",
                            "No runs match the current filter",
                        ))
                        .size(type_scale::CAPTION)
                        .color(palette::TEXT_MUTED),
                    );
                    if drawer_filters_active(state) {
                        ui.add_space(4.0);
                        if ui
                            .small_button(tr(lang, "清除搜索与筛选", "Clear filters"))
                            .clicked()
                        {
                            state.drawer_search.clear();
                            state.source_filter = HistorySourceFilter::All;
                        }
                    }
                });
                return;
            }

            for row in filtered.iter().take(DRAWER_MAX_VISIBLE_ROWS) {
                let is_selected = state.selected_run_id.as_ref() == Some(&row.id);
                let resp = render_drawer_run_row(ui, lang, row, is_selected);
                if resp.clicked() {
                    *action_out = Some(HistoryShellAction::SelectRun(row.id.clone()));
                }
                ui.add_space(5.0);
            }

            if filtered.len() > DRAWER_MAX_VISIBLE_ROWS {
                ui.add_space(2.0);
                let cap_note = format!(
                    "{}{}{}",
                    tr(lang, "列表仅显示前 ", "Showing first "),
                    DRAWER_MAX_VISIBLE_ROWS,
                    tr(
                        lang,
                        " 局，请用搜索或来源筛选缩小范围",
                        " runs — narrow with search or source filter"
                    )
                );
                ui.label(RichText::new(cap_note).size(9.5).color(palette::TEXT_MUTED));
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

    // —— 包 B3b：右侧控制抽屉的只读聚合、过滤与交互契约 ——

    #[test]
    fn summarize_drawer_rows_ignores_empty_runs_and_non_finite() {
        let mut empty = mk_row(
            RunId::Telemetry(PathBuf::from("empty.json")),
            "Pasu",
            1000,
            999.0,
            DisplaySourceBadge::Complete,
        );
        empty.is_empty_run = true;
        let mut nan_row = mk_row(
            RunId::Telemetry(PathBuf::from("nan.json")),
            "Pasu",
            1400,
            f32::NAN,
            DisplaySourceBadge::Complete,
        );
        nan_row.accuracy_pct = Some(f32::NAN);

        let rows = [
            mk_row(
                RunId::Telemetry(PathBuf::from("a.json")),
                "Pasu",
                3000,
                100.0,
                DisplaySourceBadge::Complete,
            ),
            mk_row(
                RunId::Official("off".into()),
                "Pasu",
                2000,
                120.0,
                DisplaySourceBadge::OfficialPerf,
            ),
            empty,
            nan_row,
        ];
        let filtered: Vec<&HistoryRunRow> = rows.iter().collect();
        let kpi = summarize_drawer_rows(&filtered);
        assert_eq!(kpi.total, 4);
        assert_eq!(kpi.complete, 3);
        assert_eq!(kpi.official, 1);
        assert!((kpi.avg_score.unwrap() - 110.0).abs() < 1e-4);
        assert!((kpi.avg_accuracy.unwrap() - 82.0).abs() < 1e-4);

        // 空输入不得产生假零值
        let none: Vec<&HistoryRunRow> = Vec::new();
        let empty_kpi = summarize_drawer_rows(&none);
        assert_eq!(empty_kpi.total, 0);
        assert!(empty_kpi.avg_score.is_none());
        assert!(empty_kpi.avg_accuracy.is_none());
    }

    #[test]
    fn filter_drawer_rows_honours_mode_source_and_search() {
        let rows = vec![
            mk_row(
                RunId::Telemetry(PathBuf::from("a.json")),
                "Pasu",
                3000,
                100.0,
                DisplaySourceBadge::Complete,
            ),
            mk_row(
                RunId::Official("off".into()),
                "Pasu",
                2500,
                120.0,
                DisplaySourceBadge::OfficialPerf,
            ),
            mk_row(
                RunId::Telemetry(PathBuf::from("b.json")),
                "1wall 6targets small",
                2000,
                90.0,
                DisplaySourceBadge::Complete,
            ),
        ];

        let mut state = HistoryShellState::default();
        assert_eq!(filter_drawer_rows(&rows, &state).len(), 3);

        state.drawer_mode = HistoryDrawerMode::ScenarioOnly;
        state.active_scenario_key = Some("pasu".into());
        assert_eq!(filter_drawer_rows(&rows, &state).len(), 2);
        // 尚未选定项目时「仅看本项目」表现为全部，不伪装成空列表
        state.active_scenario_key = None;
        assert_eq!(filter_drawer_rows(&rows, &state).len(), 3);

        state.drawer_mode = HistoryDrawerMode::AllRecent;
        state.source_filter = HistorySourceFilter::CompleteOnly;
        assert_eq!(filter_drawer_rows(&rows, &state).len(), 2);
        state.source_filter = HistorySourceFilter::OfficialOnly;
        assert_eq!(filter_drawer_rows(&rows, &state).len(), 1);

        state.source_filter = HistorySourceFilter::All;
        state.drawer_search = "34.6".into();
        assert_eq!(filter_drawer_rows(&rows, &state).len(), 2);
        state.drawer_search = "无此项目".into();
        assert!(filter_drawer_rows(&rows, &state).is_empty());
    }

    #[test]
    fn drawer_run_metric_pairs_omit_missing_values() {
        let complete = mk_row(
            RunId::Telemetry(PathBuf::from("a.json")),
            "Pasu",
            3000,
            100.0,
            DisplaySourceBadge::Complete,
        );
        let labels: Vec<String> = drawer_run_metric_pairs(UiLang::Zh, &complete)
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(labels, vec!["时长", "击杀", "灵敏度", "TTK"]);

        // 官方局无灵敏度与 TTK：只展示真实存在的指标，绝不补零
        let official = mk_row(
            RunId::Official("off".into()),
            "Pasu",
            2000,
            120.0,
            DisplaySourceBadge::OfficialCsv,
        );
        let pairs = drawer_run_metric_pairs(UiLang::Zh, &official);
        assert_eq!(pairs.len(), 2);
        assert!(pairs.iter().all(|(_, v)| v != "0ms" && v != "0.0cm"));
    }

    #[test]
    fn drawer_capability_view_forwards_run_capabilities_without_fabrication() {
        let complete = mk_row(
            RunId::Telemetry(PathBuf::from("a.json")),
            "Pasu",
            3000,
            100.0,
            DisplaySourceBadge::Complete,
        );
        let view = drawer_capability_view(&complete);
        assert!(view.replay.is_ok());
        assert!(view.diagnostics.is_ok());

        let perf = mk_row(
            RunId::Official("off".into()),
            "Pasu",
            2000,
            120.0,
            DisplaySourceBadge::OfficialPerf,
        );
        let view = drawer_capability_view(&perf);
        assert_eq!(view.replay, Err(FeatureUnavailableReason::OfficialPerfOnly));
        assert_eq!(
            view.diagnostics,
            Err(FeatureUnavailableReason::OfficialPerfOnly)
        );

        let csv = mk_row(
            RunId::Official("off2".into()),
            "Pasu",
            1800,
            118.0,
            DisplaySourceBadge::OfficialCsv,
        );
        assert_eq!(
            drawer_capability_view(&csv).replay,
            Err(FeatureUnavailableReason::OfficialCsvOnly)
        );

        // 完整采集但缺侧车：只有回放降级，3D 诊断仍可用
        let mut no_sidecar = mk_row(
            RunId::Telemetry(PathBuf::from("c.json")),
            "Pasu",
            1500,
            99.0,
            DisplaySourceBadge::Complete,
        );
        no_sidecar.evidence.has_replay_sidecar = false;
        no_sidecar.capabilities = compute_capabilities(no_sidecar.badge, &no_sidecar.evidence);
        let view = drawer_capability_view(&no_sidecar);
        assert_eq!(
            view.replay,
            Err(FeatureUnavailableReason::MissingReplaySidecar)
        );
        assert!(view.diagnostics.is_ok());
    }

    #[test]
    fn drawer_filters_active_ignores_browse_mode() {
        let mut state = HistoryShellState::default();
        assert!(!drawer_filters_active(&state));
        state.drawer_mode = HistoryDrawerMode::ScenarioOnly;
        assert!(!drawer_filters_active(&state));
        state.source_filter = HistorySourceFilter::CompleteOnly;
        assert!(drawer_filters_active(&state));
        state.source_filter = HistorySourceFilter::All;
        state.drawer_search = "   ".into();
        assert!(!drawer_filters_active(&state));
        state.drawer_search = "pasu".into();
        assert!(drawer_filters_active(&state));
    }

    #[test]
    fn headless_narrow_drawer_stays_inside_min_panel_width() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        let rows = vec![
            mk_row(
                RunId::Telemetry(PathBuf::from("a.json")),
                "Pasu",
                3000,
                100.0,
                DisplaySourceBadge::Complete,
            ),
            mk_row(
                RunId::Official("off".into()),
                "Pasu",
                2500,
                120.0,
                DisplaySourceBadge::OfficialPerf,
            ),
            mk_row(
                RunId::Official("off2".into()),
                "Pasu",
                2200,
                118.0,
                DisplaySourceBadge::OfficialCsv,
            ),
        ];
        let dual_pb = compute_dual_pb(&rows, "pasu");
        let mut state = HistoryShellState {
            selected_run_id: Some(rows[0].id.clone()),
            active_scenario_key: Some("pasu".into()),
            ..Default::default()
        };

        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 760.0))),
            ..Default::default()
        };

        // 276pt = app.rs 中 SidePanel 的 min_width，即窄窗 + 大字体下的最坏可用宽度
        let out = ctx.run(raw_input, |ctx| {
            egui::SidePanel::right("drawer_narrow_probe")
                .resizable(false)
                .exact_width(276.0)
                .show(ctx, |ui| {
                    let mut action = None;
                    render_history_right_drawer(
                        ui,
                        UiLang::Zh,
                        &rows,
                        &dual_pb,
                        &mut state,
                        &mut action,
                    );
                    assert!(
                        action.is_none()
                            || matches!(action, Some(HistoryShellAction::SelectRun(_))),
                        "抽屉只能发出 SelectRun"
                    );
                });
        });

        assert!(!out.shapes.is_empty());
        let max_x = out
            .shapes
            .iter()
            .map(|cs| cs.shape.visual_bounding_rect().max.x)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max_x <= 901.0,
            "276pt 抽屉内容溢出窗口右边界: max_x = {max_x}"
        );
    }

    #[test]
    fn headless_drawer_row_click_reports_clicked() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        let rows = [mk_row(
            RunId::Telemetry(PathBuf::from("a.json")),
            "Pasu",
            3000,
            100.0,
            DisplaySourceBadge::Complete,
        )];
        let hit = std::cell::Cell::new(Rect::NOTHING);
        let clicked = std::cell::Cell::new(false);

        let base_input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 400.0))),
            ..Default::default()
        };

        let draw = |raw: egui::RawInput| {
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let resp = render_drawer_run_row(ui, UiLang::Zh, &rows[0], false);
                    hit.set(resp.rect);
                    if resp.clicked() {
                        clicked.set(true);
                    }
                });
            });
        };

        draw(base_input());
        let center = hit.get().center();
        assert!(hit.get().width() > 0.0);

        let mut press = base_input();
        press.events.push(egui::Event::PointerMoved(center));
        press.events.push(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        });
        draw(press);

        let mut release = base_input();
        release.events.push(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        });
        draw(release);

        assert!(
            clicked.get(),
            "整块卡片必须响应点击（内层标签不得吞掉 SelectRun 手势）"
        );
    }
}
