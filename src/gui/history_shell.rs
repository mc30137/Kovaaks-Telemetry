//! 历史记录页双栏壳层、多局趋势图、右侧抽屉与官方局诚实降级视图（`src/gui/history_shell.rs`）。
//!
//! 职责边界：
//! - 仅只读消费 `&[HistoryRunRow]`、`&DualPbSummary` 与按需解码的 `PerfDecodedRun`，
//!   不直接读写磁盘、不自行去重、不持有 `&mut KovaaksCoachApp`。
//! - 所有选局/切项目/跳转动作统一通过 `Option<HistoryShellAction>` 返回给调用方原子提交。

#![allow(float_literal_f32_fallback)]

// 任务包 B3a：趋势画布拆分为独立子模块 `src/gui/history_trend.rs`。
// 以 `#[path]` 子模块方式挂载，避免改动 `src/gui/mod.rs`（派工单文件白名单只含本文件与 `history_trend.rs`）。
#[path = "history_trend.rs"]
mod history_trend;
#[cfg(test)]
mod perf_history;
mod index;

use std::collections::BTreeMap;

use eframe::egui::{
    self, Align, Color32, FontId, Layout, Margin, Pos2, Rect, RichText, Rounding, Sense, Stroke,
    Vec2,
};

use crate::gui::i18n::{tr, UiLang};
use crate::gui::official_history::{
    DisplaySourceBadge, DualPbSummary, FeatureUnavailableReason, HistoryRunRow, RunId,
};
use crate::gui::tabs::ActiveTabId;
use crate::gui::theme::{palette, semibold_font, type_scale, RichTextExt};
use crate::gui::widgets::{
    paint_right_panel_toggle_btn, render_filter_segments, render_mini_pill, show_inset, truncate_str,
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

/// 同项目趋势图的日期范围筛选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum HistoryTrendDateRange {
    /// 近 30 天（含今日，共 30 个本地自然日：`today - 29 ..= today`）
    Last30Days,
    /// 全部日期（不按日期与 60 局上限截断）
    #[default]
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum HistoryStageMode {
    #[default]
    Intra,
    Trend,
    Dual,
}

/// 历史页壳层交互状态（独立于 `KovaaksCoachApp` 其余字段）。
#[derive(Debug, Clone)]
pub(crate) struct HistoryShellState {
    pub(crate) index: index::HistoryIndex,
    pub(crate) stage_mode: HistoryStageMode,
    pub(crate) curve_popover_open: bool,
    pub(crate) focused_sector: Option<usize>,
    pub(crate) metadata_modal_open: bool,
    pub(crate) stage_run: Option<RunId>,
    pub(crate) selected_run_id: Option<RunId>,
    pub(crate) active_scenario_key: Option<String>,
    pub(crate) drawer_mode: HistoryDrawerMode,
    pub(crate) source_filter: HistorySourceFilter,
    pub(crate) drawer_search: String,
    pub(crate) scenario_popup_open: bool,
    pub(crate) scenario_popup_search: String,
    pub(crate) trend_include_official: bool,
    pub(crate) trend_metric: HistoryTrendMetric,
    pub(crate) trend_date_range: HistoryTrendDateRange,
    pub(crate) trend_show_ma: bool,
    pub(crate) narrow_drawer_open: bool,
    pub(crate) right_drawer_collapsed: bool,
    /// 查看官方局时若用户点击了置灰纯遥测 Tab，记录该 Tab 以展示诚实降级说明卡；`None` 表示查看局内曲线/摘要。
    pub(crate) official_degraded_tab: Option<ActiveTabId>,
    /// 局内得分与命中率走势图交互状态（图例开关 / 折叠 / 最佳赛段窗口 / 芯片悬停联动）。
    pub(crate) perf_curve: crate::gui::official_detail::PerfCurveUiState,
    /// F1 广播计分卡与全局同步揭晓动效控制器（仅用于本地 GUI 渲染）。
    pub(crate) f1_reveal: crate::gui::f1_reveal::F1RevealController,
}

impl Default for HistoryShellState {
    fn default() -> Self {
        Self {
            index: Default::default(),
            stage_mode: HistoryStageMode::default(),
            curve_popover_open: false,
            focused_sector: None,
            metadata_modal_open: false,
            stage_run: None,
            selected_run_id: None,
            active_scenario_key: None,
            drawer_mode: HistoryDrawerMode::AllRecent,
            source_filter: HistorySourceFilter::All,
            drawer_search: String::new(),
            scenario_popup_open: false,
            scenario_popup_search: String::new(),
            trend_include_official: true,
            trend_metric: HistoryTrendMetric::Score,
            trend_date_range: HistoryTrendDateRange::All,
            trend_show_ma: true,
            narrow_drawer_open: false,
            right_drawer_collapsed: false,
            official_degraded_tab: None,
            perf_curve: crate::gui::official_detail::PerfCurveUiState::default(),
            f1_reveal: crate::gui::f1_reveal::F1RevealController::default(),
        }
    }
}

impl HistoryShellState {
    pub(crate) fn sync_stage_selection(&mut self) {
        if self.stage_run != self.selected_run_id {
            self.stage_run.clone_from(&self.selected_run_id);
            self.focused_sector = None;
            self.curve_popover_open = false;
            self.metadata_modal_open = false;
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
    SetTrendDateRange(HistoryTrendDateRange),
    ToggleTrendMa,
    SelectScenario(String),
    ReplayF1Reveal,
}

/// 仅当中央可用逻辑宽度 `>= 680 pt` 时常驻右侧抽屉，防止窄窗或 `1.35x` 缩放下压扁回放画布。
pub(crate) fn should_dock_right_drawer(central_logical_width: f32) -> bool {
    central_logical_width >= 680.0
}

/// 滑动时保持内容宽度不变，让面板裁切画布。收起后完全释放布局空间。
pub(super) fn show_docked_drawer(
    ctx: &egui::Context,
    collapsed: bool,
    contents: impl FnOnce(&mut egui::Ui),
) {
    const WIDTH: f32 = 304.;
    let width = super::motion::animate_value(
        ctx,
        egui::Id::new("history-drawer-width"),
        if collapsed { 0. } else { WIDTH },
        super::motion::MotionTokens::DRAWER_COLLAPSE_SEC,
    );
    if width > 0. {
        egui::SidePanel::right("history_right_drawer")
            .resizable(false)
            .show_separator_line(false)
            .exact_width(width)
            .frame(egui::Frame::none().fill(palette::BG_RAIL))
            .show(ctx, |ui| {
                crate::gui::widgets::paint_panel_edge_hairline(ui, true, Vec2::ZERO);
                // 固定内容宽度并裁切，避免收放时压缩 KPI、搜索框或改变列表行高。
                let mut bounds = ui.max_rect();
                bounds.max.x = bounds.left() + WIDTH;
                let mut drawer =
                    ui.child_ui(bounds.shrink(12.), Layout::top_down(Align::Min), None);
                drawer.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                contents(&mut drawer);
            });
    }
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
        if !r.is_empty_run && !r.is_synthetic && !r.evidence.had_pause && r.score.is_finite() && r.score > entry.best_score {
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

/// 项目名触发器字号（对齐原型 `.scenario-trigger` 的 `19.5px`）。
const SCENARIO_TRIGGER_FONT: f32 = 19.5;
/// 触发器右侧手绘下三角的宽度（对齐原型 `▾` 的 `12px`）。
const SCENARIO_TRIGGER_CARET: f32 = 12.0;
/// 名称与三角之间的间距（对齐原型 `gap: 7px`）。
const SCENARIO_TRIGGER_GAP: f32 = 7.0;
/// 触发器左右内边距（hover 底色内缩，避免文字贴边）。
const SCENARIO_TRIGGER_PAD_X: f32 = 6.0;
/// 触发器上下内边距。
const SCENARIO_TRIGGER_PAD_Y: f32 = 2.0;

// 在 `center` 处绘制一枚朝下的实心小三角（复用 [`crate::gui::widgets::paint_caret_down`]）。

/// 渲染历史页**唯一**的项目名入口：标题式触发器（无底色无描边，hover 才出底色）
/// + 右侧手绘下三角，点击切换 [`HistoryShellState::scenario_popup_open`]。
///
/// 下拉面板由 [`render_scenario_popup`] 绘制。空列表也保留这个项目选择入口。
pub(crate) fn render_scenario_trigger(
    ui: &mut egui::Ui,
    lang: UiLang,
    state: &mut HistoryShellState,
    active_scenario_name: &str,
) {
    let full_name = active_scenario_name.trim().to_string();
    let mut display = if full_name.is_empty() {
        tr(lang, "选择练习项目", "Select Scenario").to_string()
    } else {
        truncate_str(active_scenario_name, 34)
    };
    let font = semibold_font(ui.ctx(), SCENARIO_TRIGGER_FONT);
    // 按整行可用宽度预留三角与内边距后做像素级省略，保证右侧三角永不被裁掉
    let max_text_w = (ui.available_width()
        - SCENARIO_TRIGGER_PAD_X * 2.0
        - SCENARIO_TRIGGER_GAP
        - SCENARIO_TRIGGER_CARET)
        .max(48.0);
    let mut galley = ui
        .painter()
        .layout_no_wrap(display.clone(), font.clone(), palette::TEXT_PRIMARY);
    while galley.size().x > max_text_w && display.chars().count() > 1 {
        display = display.trim_end_matches('…').to_string();
        display.pop();
        display.push('…');
        galley = ui
            .painter()
            .layout_no_wrap(display.clone(), font.clone(), palette::TEXT_PRIMARY);
    }
    let desired = Vec2::new(
        galley.size().x
            + SCENARIO_TRIGGER_GAP
            + SCENARIO_TRIGGER_CARET
            + SCENARIO_TRIGGER_PAD_X * 2.0,
        galley.size().y + SCENARIO_TRIGGER_PAD_Y * 2.0,
    );
    let (rect, resp) = ui.allocate_exact_size(desired, Sense::click());
    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            ui.painter()
                .rect_filled(rect, Rounding::same(7.0), palette::BG_CARD);
        }
        let text_pos = Pos2::new(
            rect.min.x + SCENARIO_TRIGGER_PAD_X,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter()
            .galley(text_pos, galley.clone(), palette::TEXT_PRIMARY);
        let caret_center = Pos2::new(
            rect.min.x
                + SCENARIO_TRIGGER_PAD_X
                + galley.size().x
                + SCENARIO_TRIGGER_GAP
                + SCENARIO_TRIGGER_CARET * 0.5,
            rect.center().y,
        );
        crate::gui::widgets::paint_caret_down(
            ui.painter(),
            caret_center,
            SCENARIO_TRIGGER_CARET,
            palette::TEXT_SECONDARY,
        );
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rect,
                Rounding::same(7.0),
                Stroke::new(1.5, palette::border_accent()),
            );
        }
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let hint = tr(lang, "点击切换练习项目", "Click to switch scenario");
    let tip = if full_name.is_empty() {
        hint.to_string()
    } else {
        format!("{full_name}\n{hint}")
    };
    if resp.on_hover_text(tip).clicked() {
        state.scenario_popup_open = !state.scenario_popup_open;
    }
}

/// 渲染项目名触发器的下拉列表（即时搜索 + 按最近游玩置顶），仅在弹窗打开时绘制。
///
/// 必须由调用方放在**触发器所在行之后**渲染，保证列表紧贴名称下方。
pub(crate) fn render_scenario_popup(
    ui: &mut egui::Ui,
    lang: UiLang,
    rows: &[HistoryRunRow],
    state: &mut HistoryShellState,
    action_out: &mut Option<HistoryShellAction>,
    official_scanning: bool,
) {
    if !state.scenario_popup_open {
        return;
    }
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.scenario_popup_open = false;
        return;
    }
    ui.add_space(4.0);
    show_inset(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr(lang, "按最近游玩排序：", "Recent Scenarios:"))
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_SECONDARY),
            );
            ui.add(
                egui::TextEdit::singleline(&mut state.scenario_popup_search)
                    .hint_text(tr(lang, "即时搜索项目…", "Search scenario…"))
                    .desired_width((ui.available_width() - 170.0).clamp(110.0, 220.0)),
            );
            if ui.small_button(tr(lang, "关闭", "Close")).clicked() {
                state.scenario_popup_open = false;
            }
        });
        ui.add_space(4.0);
        let q = state.scenario_popup_search.trim().to_ascii_lowercase();
        let list = collect_scenario_popup_list(rows);
        if list.is_empty() {
            ui.label(
                RichText::new(if official_scanning {
                    tr(lang, "正在扫描官方历史记录…", "Scanning official history…")
                } else {
                    tr(lang, "暂无历史记录", "No history yet")
                })
                .size(type_scale::CAPTION)
                .color(palette::TEXT_MUTED),
            );
        } else if !q.is_empty()
            && !list
                .iter()
                .any(|it| it.display_name.to_ascii_lowercase().contains(&q))
        {
            ui.label(
                RichText::new(tr(lang, "没有匹配的项目", "No matching scenarios"))
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_MUTED),
            );
        }
        egui::ScrollArea::vertical()
            .id_source("history_scenario_popup_scroll")
            .max_height(210.0)
            .show(ui, |ui| {
                for item in list {
                    if !q.is_empty() && !item.display_name.to_ascii_lowercase().contains(&q) {
                        continue;
                    }
                    let is_cur =
                        state.active_scenario_key.as_deref() == Some(item.scenario_key.as_str());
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
                        *action_out = Some(HistoryShellAction::SelectScenario(item.scenario_key));
                    }
                }
            });
    });
}

pub(crate) fn drawer_toggle(
    ui: &mut egui::Ui,
    lang: UiLang,
    state: &mut HistoryShellState,
    docked: bool,
) {
    let expanded = if docked {
        !state.right_drawer_collapsed
    } else {
        state.narrow_drawer_open
    };
    if paint_right_panel_toggle_btn(ui, lang, expanded).clicked() {
        if docked {
            state.right_drawer_collapsed = expanded;
        } else {
            state.narrow_drawer_open = !expanded;
        }
    }
}

/// 趋势筛选与舞台共用。没有选中局时也可独立显示筛选及列表入口。
pub(crate) fn render_history_top_controls(
    ui: &mut egui::Ui,
    lang: UiLang,
    state: &mut HistoryShellState,
    docked_drawer: bool,
    official_scanning: bool,
) {
    if state.stage_mode == HistoryStageMode::Trend {
        render_trend_metric_switcher(ui, lang, &mut state.trend_metric);
        let active = state.trend_include_official;
        let button = egui::Button::new(
            RichText::new(tr(lang, "含官方历史", "Official"))
                .size(type_scale::CAPTION)
                .color(if active {
                    palette::TEXT_PRIMARY
                } else {
                    palette::TEXT_MUTED
                }),
        )
        .fill(if active {
            palette::accent_soft(28)
        } else {
            palette::BG_CARD
        })
        .stroke(Stroke::new(
            1.,
            if active {
                palette::border_accent()
            } else {
                palette::BORDER_SUBTLE
            },
        ))
        .rounding(6.);
        if ui.add(button).clicked() {
            state.trend_include_official = !active;
        }
        history_trend::trend_options(ui, lang, state);
        return;
    }
    let scope_label = if state.trend_include_official {
        tr(lang, "趋势含官方历史", "Trend: All Sources")
    } else {
        tr(lang, "仅完整遥测趋势", "Trend: Complete Only")
    };
    if ui
        .add(
            egui::Button::new(RichText::new(scope_label).size(type_scale::CAPTION).color(
                if state.trend_include_official {
                    palette::TEXT_SECONDARY
                } else {
                    palette::accent()
                },
            ))
            .fill(if state.trend_include_official {
                palette::BG_CARD
            } else {
                palette::accent_soft(22)
            })
            .stroke(Stroke::new(
                1.0,
                if state.trend_include_official {
                    palette::BORDER
                } else {
                    palette::border_accent()
                },
            ))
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

    let right_group = |ui: &mut egui::Ui| {
        if docked_drawer {
            drawer_toggle(ui, lang, state, true);
        } else {
            let open = &mut state.narrow_drawer_open;
            let label = if *open {
                tr(lang, "收起记录列表", "Hide Runs")
            } else {
                tr(lang, "记录列表", "Runs")
            };
            if ui.small_button(label).clicked() {
                *open = !*open;
            }
        }
        render_trend_metric_switcher(ui, lang, &mut state.trend_metric);
    };
    // 自动换行布局的 available_width 返回整行宽度，这里只看本行剩余空间。
    let right_group_min_w = if docked_drawer { 228.0 } else { 275.0 };
    if ui.available_size_before_wrap().x >= right_group_min_w {
        ui.with_layout(Layout::right_to_left(Align::Center), right_group);
    } else {
        // horizontal 默认按剩余宽度申请空间，须先让父布局按整组宽度决定换行。
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width().max(right_group_min_w), 28.0),
            Layout::right_to_left(Align::Center),
            right_group,
        );
    }
}

fn render_trend_metric_switcher(
    ui: &mut egui::Ui,
    lang: UiLang,
    selected: &mut HistoryTrendMetric,
) {
    egui::Frame::none()
        .fill(palette::BG_CARD_ALT)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(2.0, 1.0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);
            // horizontal 会继承父级方向。按实际按钮宽度右靠后，内部始终从左到右排列。
            let labels = [
                (HistoryTrendMetric::Score, tr(lang, "分数", "Score")),
                (HistoryTrendMetric::Accuracy, tr(lang, "命中率", "Acc")),
                (HistoryTrendMetric::Ttk, "TTK"),
            ]
            .map(|(metric, label)| {
                let text = RichText::new(label).size(type_scale::CAPTION).bold().color(
                    if *selected == metric {
                        palette::TEXT_PRIMARY
                    } else {
                        palette::TEXT_MUTED
                    },
                );
                let galley = egui::WidgetText::from(text).into_galley(
                    ui,
                    Some(egui::TextWrapMode::Extend),
                    f32::INFINITY,
                    egui::TextStyle::Button,
                );
                (metric, galley)
            });
            let width = labels
                .iter()
                .map(|(_, g)| g.size().x + 2.0 * ui.spacing().button_padding.x)
                .sum::<f32>()
                + (labels.len() - 1) as f32 * ui.spacing().item_spacing.x;
            ui.allocate_ui_with_layout(
                Vec2::new(width, ui.spacing().interact_size.y),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.horizontal(|ui| {
                        for (metric, label) in labels {
                            let active = *selected == metric;
                            let btn = egui::Button::new(label)
                                .fill(if active {
                                    palette::BG_RAISED
                                } else {
                                    Color32::TRANSPARENT
                                })
                                .stroke(if active {
                                    Stroke::new(1.0, palette::BORDER_STRONG)
                                } else {
                                    Stroke::NONE
                                })
                                .rounding(Rounding::same(6.0));
                            if ui.add(btn).clicked() {
                                *selected = metric;
                            }
                        }
                    });
                },
            );
        });
}

/// 渲染左主画布上半区的多局趋势图（任务包 B3a 精修版，绘图实现在 `history_trend` 子模块）。
///
/// 本函数只做接线：过滤口径、轴范围、PB 参考线、断线与命中判定全部下沉到
/// [`history_trend::render_trend_strip`]，避免同一套图表逻辑出现两份实现。
/// 语义：实心点 `●` = 完整采集、空心环 `○` = 官方历史、金色/次级虚线 = 全历史 PB 与完整 PB（仅分数轴）。
pub(crate) fn render_history_trend_strip(
    ui: &mut egui::Ui,
    lang: UiLang,
    rows: &[HistoryRunRow],
    scenario_key: &str,
    dual_pb: &DualPbSummary,
    state: &HistoryShellState,
    action_out: &mut Option<HistoryShellAction>,
) {
    history_trend::render_trend_strip(ui, lang, rows, scenario_key, dual_pb, state, action_out);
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
        FeatureUnavailableReason::UnverifiedOfficialLink => {
            tr(lang, "未核实是否对应本局", "Official run identity unverified")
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
fn draw_drawer_source_marker(ui: &mut egui::Ui, source: DisplaySourceBadge) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(10.0, 12.0), Sense::hover());
    let center = rect.center();
    if !source.is_official() {
        let color = if source.is_complete() {
            palette::accent()
        } else {
            palette::AMBER
        };
        ui.painter().circle_filled(center, 3.2, color);
    } else {
        ui.painter()
            .circle_stroke(center, 2.7, Stroke::new(1.2, palette::TEXT_SECONDARY));
    }
}

/// 抽屉顶部无边框 3 列摘要条：全历史 PB（+ 完整 PB 副标）/ 平均分数 / 平均命中率。
///
/// 采用极细 `1px` 竖向/底部发丝分隔线（替代嵌套外框），与原型 `.summary-strip` 对齐。
fn render_drawer_kpi(
    ui: &mut egui::Ui,
    lang: UiLang,
    dual_pb: &DualPbSummary,
    kpi: &DrawerKpiSnapshot,
) {
    let col_gap = 8.0;
    let number = |name, value: Option<f32>, unit: &str| {
        value.filter(|x| x.is_finite()).map_or_else(
            || "—".to_owned(),
            |v| {
                let display = super::motion::animate_number(
                    ui.ctx(),
                    ui.id().with(name),
                    v,
                    super::motion::MotionTokens::NUMBER_TWEEN_SEC,
                );
                format!("{display:.1}{unit}")
            },
        )
    };
    let pb_main = number(
        "drawer-pb",
        dual_pb.all_history_pb.as_ref().map(|p| p.score),
        "",
    );
    let pb_sub = dual_pb
        .complete_pb
        .as_ref()
        .filter(|p| p.score.is_finite())
        .map(|p| format!("{} {:.1}", tr(lang, "完整", "Full"), p.score))
        .unwrap_or_else(|| format!("{} —", tr(lang, "完整", "Full")));
    let cells: [(&str, String, Color32, String); 3] = [
        (
            tr(lang, "全历史 PB", "All-Time PB"),
            pb_main,
            palette::GOLD,
            pb_sub,
        ),
        (
            tr(lang, "平均分数", "Avg Score"),
            number("drawer-mean", kpi.avg_score, ""),
            palette::TEXT_PRIMARY,
            format!("{} {}", tr(lang, "筛选", "Filtered"), kpi.total),
        ),
        (
            tr(lang, "平均命中率", "Avg Acc"),
            number("drawer-accuracy", kpi.avg_accuracy, "%"),
            palette::GREEN,
            format!("● {} · ○ {}", kpi.complete, kpi.official),
        ),
    ];

    let strip_resp = egui::Frame::none()
        .fill(Color32::TRANSPARENT)
        .inner_margin(Margin::symmetric(2.0, 6.0))
        .show(ui, |ui| {
            // 在 Frame 内扣减内边距后再等分 3 列宽度，防止窄抽屉向右溢出
            let col_w = ((ui.available_width() - col_gap * 2.0) / 3.0).max(36.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(col_gap, 0.0);
                for (col_idx, (label, value, color, sub)) in cells.iter().enumerate() {
                    let cell_resp = ui.allocate_ui_with_layout(
                        Vec2::new(col_w, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(col_w);
                            ui.spacing_mut().item_spacing = Vec2::new(4.0, 1.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(*label)
                                        .size(type_scale::FOOTNOTE)
                                        .color(palette::TEXT_MUTED),
                                )
                                .truncate(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(value.as_str())
                                        .size(14.0)
                                        .bold()
                                        .color(*color),
                                )
                                .truncate(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(sub.as_str())
                                        .size(type_scale::FOOTNOTE)
                                        .color(palette::TEXT_MUTED),
                                )
                                .truncate(),
                            );
                        },
                    );
                    if col_idx > 0 {
                        let r = cell_resp.response.rect;
                        let vx = r.left() - col_gap * 0.5;
                        ui.painter().vline(
                            vx,
                            (r.top() + 5.0)..=(r.bottom() - 5.0),
                            Stroke::new(1.0, palette::BORDER),
                        );
                    }
                }
            });
        })
        .response;
    ui.painter().hline(
        strip_resp.rect.x_range(),
        strip_resp.rect.bottom(),
        Stroke::new(1.0, palette::BORDER),
    );
}

/// 选中局就地展开的手风琴详情：顶部分隔发丝 + 轻量指标对 + 诚实能力说明。
fn render_drawer_run_details(ui: &mut egui::Ui, lang: UiLang, row: &HistoryRunRow) {
    crate::gui::widgets::hairline_h(ui);
    ui.scope(|ui| {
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

fn visible_score_max(filtered: &[&HistoryRunRow]) -> f32 {
    filtered
        .iter()
        .take(DRAWER_MAX_VISIBLE_ROWS)
        .filter(|r| !r.is_empty_run && r.score.is_finite())
        .fold(0.0, |max, r| max.max(r.score))
}

fn score_fraction(row: &HistoryRunRow, max_score: f32) -> Option<f32> {
    if row.is_empty_run || !row.score.is_finite() || max_score <= 0. {
        None
    } else {
        Some((row.score / max_score).clamp(0., 1.))
    }
}

/// A folded row can wrap at high DPI, so measure it once rather than assuming
/// a fixed height. Reserve its exact layout when offscreen. Keep at most one
/// entry per source row across filter changes. Never skip a visible row or a selection animation.
fn render_measured_drawer_row(
    ui: &mut egui::Ui, height: &mut Option<(egui::Id, f32)>, lang: UiLang, row: &HistoryRunRow,
    selected: bool, max_score: f32,
) -> bool {
    let width = ui.available_width();
    // Heights belong to this immutable snapshot. Only layout inputs can change.
    let key = egui::Id::new((
        score_fraction(row, max_score).is_some(), lang == UiLang::Zh,
        width.to_bits(), ui.ctx().pixels_per_point().to_bits(),
    ));
    let id = ui.make_persistent_id(("drawer-row", &row.id));
    let folded = super::motion::animate_bool(ui.ctx(), id.with("details"), selected,
        super::motion::MotionTokens::SELECTION_SEC) == 0.0 && !selected;
    if folded {
        if let Some((_, h)) = height.filter(|(k, _)| *k == key) {
            let size = Vec2::new(width, h);
            let rect = Rect::from_min_size(ui.next_widget_position(), size);
            if !rect.intersects(ui.clip_rect().expand(12.0)) {
                ui.allocate_space(size);
                return false;
            }
        }
    }
    let resp = render_drawer_run_row(ui, lang, row, selected, max_score);
    if folded {
        *height = Some((key, resp.rect.height()));
    }
    resp.clicked()
}

fn render_drawer_run_row(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    is_selected: bool,
    max_score: f32,
) -> egui::Response {
    use super::motion::{animate_bool, ease_out_cubic, MotionTokens};
    let zh = lang == UiLang::Zh;
    let id = ui.make_persistent_id(("drawer-row", &row.id));
    let open = ease_out_cubic(animate_bool(
        ui.ctx(),
        id.with("details"),
        is_selected,
        MotionTokens::SELECTION_SEC,
    ));
    let score = if row.score.is_finite() {
        format!("{:.1}", row.score)
    } else {
        "—".to_owned()
    };
    let bg = ui.painter().add(egui::Shape::Noop);
    let frame = egui::Frame::none().inner_margin(Margin::symmetric(11., 9.));

    let resp = frame
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 3.0);
            ui.style_mut().interaction.selectable_labels = false;
            ui.spacing_mut().interact_size.y = 16.;
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&score)
                                .size(type_scale::SECTION_TITLE)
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
                        draw_drawer_source_marker(ui, row.badge);
                        ui.add(
                            egui::Label::new(
                                RichText::new(&row.scenario_name)
                                    .size(type_scale::BODY)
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
                    if row.evidence.had_pause { tr(lang, "含暂停", "Paused") } else { row.badge.short_label(zh) },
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
                        .size(type_scale::FOOTNOTE)
                        .color(palette::TEXT_MUTED),
                ));
            });
            if let Some(fraction) = score_fraction(row, max_score) {
                ui.add_space(2.);
                let (track, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 2.), Sense::hover());
                ui.painter().rect_filled(track, 1., palette::BORDER_SUBTLE);
                if fraction > 0. {
                    let fill =
                        Rect::from_min_size(track.min, Vec2::new(track.width() * fraction, 2.));
                    let color = if is_selected {
                        palette::accent()
                    } else {
                        palette::tint(Color32::WHITE, 56)
                    };
                    ui.painter().rect_filled(fill, 1., color);
                }
            }
            if open > 0. {
                // 在独立布局内测量真实高度，父级只为当前可见部分留位。
                let bounds = ui.available_rect_before_wrap();
                let mut details = ui.child_ui(bounds, Layout::top_down(Align::Min), None);
                if open < 1. {
                    let height = ui.ctx().data(|d| d.get_temp::<f32>(id)).unwrap_or(40.);
                    let mut clip = ui.clip_rect();
                    clip.max.y = clip.bottom().min(bounds.top() + height * open);
                    details.set_clip_rect(clip);
                    details.multiply_opacity(open);
                }
                render_drawer_run_details(&mut details, lang, row);
                let height = details.min_rect().height();
                ui.ctx().data_mut(|d| d.insert_temp(id, height));
                ui.add_space(height * open);
            }
        })
        .response
        .interact(Sense::click());

    let hover = animate_bool(
        ui.ctx(),
        id.with("hover"),
        resp.hovered(),
        MotionTokens::HOVER_SEC,
    );
    if is_selected || hover > 0. {
        let fill = if is_selected {
            palette::BG_CARD
        } else {
            palette::tint(palette::BG_CARD, (255. * hover) as u8)
        };
        ui.painter()
            .set(bg, egui::Shape::rect_filled(resp.rect, 6., fill));
    }
    if is_selected {
        ui.painter()
            .rect_stroke(resp.rect, 6., Stroke::new(1., palette::BORDER));
        let bar = Rect::from_min_size(
            resp.rect.min + Vec2::new(0., 4.),
            Vec2::new(2.5, resp.rect.height() - 8.),
        );
        ui.painter().rect_filled(bar, 1.25, palette::accent());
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
                if row.evidence.had_pause { tr(lang, "含暂停", "Paused") } else { row.badge.short_label(zh) },
                row.date_label
            ))
            .size(type_scale::FOOTNOTE)
            .color(palette::TEXT_SECONDARY),
        );
        let mut line = format!("{} {score}", tr(lang, "分数", "Score"));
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
    let kpi = state.drawer_view(rows).kpi;

    // —— 抽屉标题行：名称 + 轻量化右对齐总数胶囊 ——
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(
            RichText::new(tr(lang, "对局列表", "Runs"))
                .size(type_scale::SECTION_TITLE)
                .bold()
                .color(palette::TEXT_PRIMARY),
        ));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            egui::Frame::none()
                .fill(palette::BG_CARD_ALT)
                .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
                .rounding(Rounding::same(99.0))
                .inner_margin(Margin::symmetric(7.0, 2.0))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!("{}", kpi.total))
                            .size(type_scale::FOOTNOTE)
                            .monospace()
                            .color(palette::TEXT_SECONDARY),
                    );
                });
        });
    });
    ui.add_space(2.0);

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

    render_filter_segments(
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
        false,
    );
    render_filter_segments(
        ui,
        &mut state.source_filter,
        &[
            (HistorySourceFilter::All, tr(lang, "全部来源", "All")),
            (
                HistorySourceFilter::CompleteOnly,
                tr(lang, "● 仅完整", "● Full"),
            ),
            (
                HistorySourceFilter::OfficialOnly,
                tr(lang, "○ 仅官方", "○ Official"),
            ),
        ],
        true,
    );

    ui.horizontal(|ui| {
        let reset = state.source_filter != HistorySourceFilter::All;
        let clear = !state.drawer_search.is_empty();
        let buttons = if reset { 58. } else { 0. } + if clear { 26. } else { 0. };
        let width = (ui.available_width() - buttons).max(60.);
        ui.spacing_mut().item_spacing.x = 4.;
        egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1., palette::BORDER_SUBTLE))
            .rounding(6.)
            .inner_margin(Margin::symmetric(9., 5.))
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut state.drawer_search)
                        .frame(false)
                        .desired_width(width - 18.)
                        .hint_text(tr(
                            lang,
                            "搜索场景 / 灵敏度 / 日期…",
                            "Scenario / sens / date…",
                        )),
                );
            });
        if clear
            && ui
                .add_sized([22., 22.], egui::Button::new("×").frame(false))
                .on_hover_text(tr(lang, "清除搜索", "Clear search"))
                .clicked()
        {
            state.drawer_search.clear();
        }
        if reset
            && ui
                .small_button(tr(lang, "重置", "Reset"))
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
    crate::gui::widgets::hairline_h(ui);

    // —— 手风琴列表（仅列表滚动，KPI 与筛选区固定不动）——
    egui::ScrollArea::vertical()
        .id_source("history_right_drawer_list")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if kpi.total == 0 {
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

            let view = state.index.drawer.as_ref().unwrap();
            let max_score = view.max_score;
            ui.spacing_mut().item_spacing.y = 4.;
            for &i in &view.visible {
                let row = &rows[i];
                let is_selected = state.selected_run_id.as_ref() == Some(&row.id);
                if render_measured_drawer_row(ui, &mut state.index.heights[i], lang, row, is_selected, max_score) {
                    *action_out = Some(HistoryShellAction::SelectRun(row.id.clone()));
                }
                ui.add_space(1.0);
            }

            if kpi.total > DRAWER_MAX_VISIBLE_ROWS {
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

// 官方局详情视图（摘要头 / 局内逐秒曲线 / 诚实降级卡）已拆至 `src/gui/official_detail.rs`，
// 此处保留再导出，调用方（`app.rs`）无需改动导入路径。
pub(crate) use crate::gui::official_detail::{
    render_official_degradation_card, render_official_summary_header,
};

#[cfg(test)]
use crate::gui::official_detail::{render_metrics, MetricsContext};

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::gui::data::normalize_scenario_key;
    use crate::gui::official_history::{compute_capabilities, compute_dual_pb, RunEvidence};
    use crate::gui::theme::configure_visuals_and_fonts;
    use eframe::egui::Rect;
    use std::path::PathBuf;

    /// 先按物理尺寸预热，再切换缩放，保证测到的是指定的逻辑宽度。
    pub(crate) fn visible_texts(
        width: f32,
        scale: f32,
        render: impl FnOnce(&mut egui::Ui),
    ) -> Vec<(String, Rect, usize)> {
        fn collect(shape: &egui::Shape, clip: Rect, texts: &mut Vec<(String, Rect, usize)>) {
            match shape {
                egui::Shape::Vec(items) => {
                    for item in items {
                        collect(item, clip, texts);
                    }
                }
                egui::Shape::Text(t) => {
                    let rect = t.galley.rect.translate(t.pos.to_vec2()).intersect(clip);
                    if rect.is_positive() {
                        texts.push((t.galley.text().to_owned(), rect, t.galley.rows.len()));
                    }
                }
                _ => {}
            }
        }

        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        let size = Vec2::new(width, 1200.0);
        let input = |size| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            ..Default::default()
        };
        let _ = ctx.run(input(size * scale), |_| {});
        assert_eq!(
            crate::gui::settings::apply_ui_font_scale_for_test(&ctx, scale),
            scale
        );
        let out = ctx.run(input(size), |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none())
                .show(ctx, |ui| {
                    assert!((ui.available_width() - width).abs() < 0.01);
                    render(ui);
                });
        });
        let mut texts = Vec::new();
        for clipped in &out.shapes {
            collect(&clipped.shape, clipped.clip_rect, &mut texts);
        }
        texts
    }

    #[test]
    fn test_history_top_controls_never_overlap_at_max_font_narrow_width() {
        for (width, scale) in [(397.0, 1.50), (320.0, 1.50), (320.0, 1.0), (800.0, 1.0)] {
            for docked in [true, false] {
                for lang in [UiLang::Zh, UiLang::En] {
                    let name = "1wall 6targets";
                    let texts = visible_texts(width, scale, |ui| {
                        let mut state = HistoryShellState::default();
                        ui.horizontal_wrapped(|ui| {
                            render_scenario_trigger(ui, lang, &mut state, name);
                            render_history_top_controls(ui, lang, &mut state, docked, false);
                        });
                    });
                    let rect = |label: &str| {
                        texts
                            .iter()
                            .find(|(s, _, _)| s == label)
                            .unwrap_or_else(|| {
                                panic!("{width} / {lang:?} 未显示 {label}：{texts:?}")
                            })
                            .1
                    };
                    let scope = rect(tr(lang, "趋势含官方历史", "Trend: All Sources"));
                    assert!(!rect(name).intersects(scope), "{texts:?}");
                    let metrics =
                        [tr(lang, "分数", "Score"), tr(lang, "命中率", "Acc"), "TTK"].map(rect);
                    for metric in metrics {
                        assert!(!scope.intersects(metric), "{texts:?}");
                    }
                    assert!(
                        metrics
                            .windows(2)
                            .all(|pair| pair[0].right() < pair[1].left()),
                        "{texts:?}"
                    );
                    if !docked {
                        assert!(
                            !scope.intersects(rect(tr(lang, "记录列表", "Runs"))),
                            "{texts:?}"
                        );
                    }
                }
            }
        }
    }

    pub(crate) fn mk_row(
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
            had_pause: false,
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
    fn score_bar_uses_only_valid_scores_in_the_visible_filter() {
        let sample = |n, score| {
            mk_row(
                RunId::Official(format!("{n}")),
                "Pasu",
                n,
                score,
                DisplaySourceBadge::OfficialPerf,
            )
        };
        let mut empty = sample(1, 900.);
        empty.is_empty_run = true;
        let invalid = sample(2, f32::INFINITY);
        let small = sample(3, 25.);
        let large = sample(4, 100.);
        let hidden = sample(5, 1000.);
        let mut filtered = vec![&empty, &invalid, &small, &large];
        filtered.resize(DRAWER_MAX_VISIBLE_ROWS, &small);
        filtered.push(&hidden);
        let max = visible_score_max(&filtered);
        assert_eq!(max, 100.);
        assert_eq!(score_fraction(&small, max), Some(0.25));
        assert_eq!(score_fraction(&empty, max), None);
        assert_eq!(score_fraction(&invalid, max), None);
        assert_eq!(
            score_fraction(&small, visible_score_max(&[&small])),
            Some(1.)
        );
        assert_eq!(
            score_fraction(&small, visible_score_max(&[&empty, &invalid])),
            None
        );
    }

    #[test]
    fn docked_drawer_clips_without_reflow_and_releases_all_space() {
        let ctx = egui::Context::default();
        for (i, t) in [0., 1., 1.10, 1.25, 2., 3., 4.].into_iter().enumerate() {
            let input = egui::RawInput {
                time: Some(t),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 600.))),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                crate::gui::motion::sync_context_config(ctx, i < 5);
                let mut painted = false;
                show_docked_drawer(ctx, (1..5).contains(&i), |ui| {
                    painted = true;
                    assert!((ui.available_width() - 280.).abs() < 0.001);
                    assert!(ui.clip_rect().right() <= 1000.);
                    ui.label("Runs");
                });
                let width = 1000. - ctx.available_rect().width();
                assert_eq!(painted, width > 0.);
                match i {
                    2 => assert!(width > 0. && width < 304.),
                    3 | 4 => assert_eq!(width, 0.),
                    _ => assert_eq!(width, 304.),
                }
            });
            if i >= 5 {
                assert_eq!(
                    out.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
                    std::time::Duration::MAX
                );
            }
        }
    }

    #[test]
    fn docked_toggle_click_does_not_open_the_narrow_overlay() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        let mut state = HistoryShellState::default();
        let pos = Pos2::new(786., 14.);
        for pressed in [None, Some(true), Some(false), Some(true), Some(false)] {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 500.))),
                ..Default::default()
            };
            if let Some(pressed) = pressed {
                input.events.push(egui::Event::PointerMoved(pos));
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
            }
            let before = state.right_drawer_collapsed;
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::none())
                    .show(ctx, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            render_scenario_trigger(ui, UiLang::Zh, &mut state, "Pasu");
                            render_history_top_controls(ui, UiLang::Zh, &mut state, true, false);
                        });
                    });
            });
            assert_eq!(
                state.right_drawer_collapsed != before,
                pressed == Some(false)
            );
            assert!(!state.narrow_drawer_open);
        }
    }

    #[test]
    fn drawer_segments_stay_on_one_line_at_fractional_widths() {
        for width in [240., 258.25, 280., 302.75] {
            let texts = visible_texts(width, 1.5, |ui| {
                let row = mk_row(
                    RunId::Official("a".into()),
                    "Pasu",
                    1,
                    120.,
                    DisplaySourceBadge::OfficialPerf,
                );
                let rows = [row];
                render_history_right_drawer(
                    ui,
                    UiLang::Zh,
                    &rows,
                    &compute_dual_pb(&rows, "pasu"),
                    &mut HistoryShellState::default(),
                    &mut None,
                );
            });
            let center = |label| {
                texts
                    .iter()
                    .find(|(s, _, _)| s == label)
                    .unwrap_or_else(|| panic!("missing {label} at {width}: {texts:?}"))
                    .1
                    .center()
            };
            for labels in [
                &["全部来源", "● 仅完整", "○ 仅官方"][..],
                &["全部最近（时间流）", "仅看本项目"][..],
            ] {
                for pair in labels.windows(2) {
                    let a = center(pair[0]);
                    let b = center(pair[1]);
                    assert!((a.y - b.y).abs() < 1., "{width} {a:?} {b:?}");
                    assert!((b.x - a.x - (width - 2.) / labels.len() as f32).abs() < 2.);
                }
            }
        }
    }

    #[test]
    fn should_dock_right_drawer_respects_narrow_and_135x_zoom_width() {
        // 900px 窗口 × 1.35x 缩放扣掉 172px 导航 = 494.6pt < 680pt -> 必须折叠
        let central_narrow = (900.0 / 1.35) - crate::gui::nav_icons::NAV_WIDTH_EXPANDED;
        assert!(!should_dock_right_drawer(central_narrow));
        // 1360px 默认窗口扣掉 172px 导航 = 1188pt >= 680pt -> 常驻右栏
        assert!(should_dock_right_drawer(1360.0 - crate::gui::nav_icons::NAV_WIDTH_EXPANDED));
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

        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 760.0))),
            ..Default::default()
        };

        let _ = ctx.run(raw_input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut action = None;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    render_scenario_trigger(ui, UiLang::Zh, &mut state, "1wall 6targets small");
                    render_history_top_controls(ui, UiLang::Zh, &mut state, true, false);
                });
                render_scenario_popup(ui, UiLang::Zh, &rows, &mut state, &mut action, false);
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
                    None,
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
                let mut curve_state = crate::gui::official_detail::PerfCurveUiState::default();
                render_metrics(
                    ui,
                    UiLang::Zh,
                    &rows[1],
                    &mut curve_state,
                    MetricsContext {
                        is_official_only: true,
                        ..Default::default()
                    },
                    &mut None,
                );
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

    fn collect_shape_texts(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Vec(items) => items.iter().for_each(|s| collect_shape_texts(s, out)),
            egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
            _ => {}
        }
    }

    #[test]
    fn test_long_scenario_trigger_clamps_to_narrow_width_and_popup_empty_states() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        let long_name = "这是一个非常非常长的中文练习项目名称用来验证窄栏下的像素级省略与三角不溢出的情况第二段";
        let mut state = HistoryShellState::default();
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0))),
            ..Default::default()
        };
        let out = ctx.run(raw_input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let origin_x = ui.min_rect().min.x;
                ui.allocate_ui(Vec2::new(260.0, 80.0), |ui| {
                    render_scenario_trigger(ui, UiLang::Zh, &mut state, long_name);
                });
                let _ = origin_x;
            });
        });
        let panel_left = 8.0_f32;
        for clipped in &out.shapes {
            let r = clipped.shape.visual_bounding_rect();
            if r == Rect::NOTHING || !r.is_finite() {
                continue;
            }
            // 触发器（含三角）必须收在 260pt 宽的槽位内（容许面板内边距与抗锯齿）。
            if r.min.x >= panel_left && r.height() < 60.0 && r.width() < 400.0 {
                assert!(
                    r.max.x <= panel_left + 260.0 + 2.0,
                    "触发器图元溢出 260pt 槽位: {r:?}"
                );
            }
        }

        // 弹窗空态：无历史 / 扫描中 / 搜索零匹配。
        let render_popup = |rows: &[HistoryRunRow], search: &str, scanning: bool| -> Vec<String> {
            let ctx = egui::Context::default();
            configure_visuals_and_fonts(&ctx);
            let mut st = HistoryShellState {
                scenario_popup_open: true,
                scenario_popup_search: search.to_string(),
                ..Default::default()
            };
            let raw_input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0))),
                ..Default::default()
            };
            let mut action = None;
            let out = ctx.run(raw_input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_scenario_popup(ui, UiLang::Zh, rows, &mut st, &mut action, scanning);
                });
            });
            let mut texts = Vec::new();
            for c in &out.shapes {
                collect_shape_texts(&c.shape, &mut texts);
            }
            texts
        };
        assert!(render_popup(&[], "", false)
            .iter()
            .any(|t| t.contains("暂无历史记录")));
        assert!(render_popup(&[], "", true)
            .iter()
            .any(|t| t.contains("正在扫描官方历史记录")));
        let rows = vec![mk_row(
            RunId::Telemetry(PathBuf::from("a.json")),
            "Pasu",
            1000,
            100.0,
            DisplaySourceBadge::Complete,
        )];
        assert!(render_popup(&rows, "zzz_not_found", false)
            .iter()
            .any(|t| t.contains("没有匹配的项目")));
    }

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
    #[ignore = "offline drawer workload; print empirical cold/warm times with --nocapture"]
    fn measure_ui_v2_history_drawer() {
        use std::time::Instant;
        for n in [250, 2_000, 10_000] {
            let rows: Vec<_> = (0..n).map(|i| mk_row(
                RunId::Official(format!("synthetic-{i}")), "Synthetic",
                i as u64 + 1, i as f32 + 1., DisplaySourceBadge::OfficialCsv
            )).collect();
            let ctx = egui::Context::default();
            super::super::motion::sync_context_config(&ctx, false);
            let mut state = HistoryShellState::default();
            let mut costs = Vec::new();
            for i in 0..16 {
                let now = Instant::now();
                let out = ctx.run(egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(320., 840.))),
                    time: Some(i as f64 / 60.), ..Default::default()
                }, |ctx| { egui::CentralPanel::default().show(ctx, |ui| {
                    render_history_right_drawer(ui, UiLang::En, &rows, &DualPbSummary::default(),
                        &mut state, &mut None);
                }); });
                assert!(!out.shapes.is_empty());
                costs.push(now.elapsed().as_secs_f64() * 1000.);
            }
            if let Some(dir) = std::env::var_os("KT_PERF_DIR") {
                let case = format!("drawer_{n}");
                let dest = std::path::PathBuf::from(dir).join(format!("{case}.json"));
                let file = std::fs::File::create_new(dest).unwrap();
                let row = serde_json::json!({"case":case, "metrics":{"first_ms":[costs[0]], "warm_ms": costs[2..]}, "meta":{"rows":n}});
                serde_json::to_writer(file, &row).unwrap();
            }
            let cold = costs[0];
            let mut warm = costs[2..].to_vec();
            warm.sort_by(f64::total_cmp);
            println!("UI_V2_DRAWER n={n} cold_ms={cold:.3} warm_median_ms={:.3} warm_max_ms={:.3} cap={DRAWER_MAX_VISIBLE_ROWS}", warm[warm.len()/2], warm[warm.len()-1]);
        }
    }

    #[test]
    fn w5_index_preserves_first_id_order_and_field_local_search() {
        let id = RunId::Telemetry(PathBuf::from("same.json"));
        let mut rows = vec![
            mk_row(id.clone(), "ÄPasU", 12, 1., DisplaySourceBadge::Complete),
            mk_row(id.clone(), "ÄPasU", 11, 2., DisplaySourceBadge::Complete),
            mk_row(RunId::Official("c".into()), "b", 11, 3., DisplaySourceBadge::OfficialCsv),
        ];
        rows[0].date_label = "Dec 1".into();
        rows[0].cm_per_360 = Some(-0.);
        rows[1].cm_per_360 = Some(f32::NAN);
        let mut shell = HistoryShellState::default();
        shell.rebuild_index(&rows);
        assert_eq!(shell.index.find(&rows, &id).unwrap().epoch_ms, 12);
        let order: Vec<_> = shell.index.scenario_rows(&rows, "äpasu").map(|r| r.epoch_ms).collect();
        assert_eq!(order, [12, 11]);
        for raw in ["", " PASU ", "Äp", "äp", "dEC", "uDEC", "1-0", "-0.0", "NaN", "18:00"] {
            shell.drawer_search = raw.into();
            let q = raw.trim().to_ascii_lowercase();
            let expected: Vec<_> = rows.iter().enumerate().filter_map(|(i, r)| {
                let fields = [
                    r.scenario_name.to_ascii_lowercase(),
                    r.date_label.to_ascii_lowercase(),
                    r.cm_per_360.map_or_else(String::new, |cm| format!("{cm:.1}")),
                ];
                fields.iter().any(|s| s.contains(&q)).then_some(i)
            }).collect();
            assert_eq!(shell.drawer_view(&rows).visible, expected, "{raw}");
        }
        rows[0].date_label = "18:00".into();
        shell.rebuild_index(&rows);
        assert_eq!(shell.drawer_view(&rows).visible, [0, 1, 2]);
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
        assert_eq!(state.drawer_view(&rows).kpi.total, 3);
        state.drawer_mode = HistoryDrawerMode::ScenarioOnly;
        state.active_scenario_key = Some("pasu".into());
        assert_eq!(state.drawer_view(&rows).visible, [0, 1]);
        // 尚未选定项目时「仅看本项目」表现为全部，不伪装成空列表
        state.active_scenario_key = None;
        assert_eq!(state.drawer_view(&rows).kpi.total, 3);

        state.drawer_mode = HistoryDrawerMode::AllRecent;
        state.source_filter = HistorySourceFilter::CompleteOnly;
        assert_eq!(state.drawer_view(&rows).visible, [0, 2]);
        state.source_filter = HistorySourceFilter::OfficialOnly;
        assert_eq!(state.drawer_view(&rows).visible, [1]);

        state.source_filter = HistorySourceFilter::All;
        state.drawer_search = "34.6".into();
        assert_eq!(state.drawer_view(&rows).visible, [0, 2]);
        state.drawer_search = "无此项目".into();
        assert!(state.drawer_view(&rows).visible.is_empty());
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

        // 保留 276pt 窄抽屉回归样本，覆盖小于宽屏 304pt 的浮层。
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
        let mut texts = Vec::new();
        for cs in &out.shapes {
            collect_shape_texts(&cs.shape, &mut texts);
        }
        assert!(
            texts
                .iter()
                .all(|t| !t.contains("★ 最佳") && !t.contains("★ Best")),
            "抽屉不应再显示最佳秒数徽章: {texts:?}"
        );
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
                    let resp = render_drawer_run_row(ui, UiLang::Zh, &rows[0], false, 100.);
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
