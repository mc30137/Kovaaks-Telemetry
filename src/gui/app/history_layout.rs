//! 历史页局部布局。抽屉和标签栏仅接受各自的状态与只读视图输入。
use super::*;
use crate::gui::official_history::DualPbSummary;

pub(super) fn render_drawer(
    ctx: &egui::Context,
    lang: UiLang,
    docked_drawer: bool,
    rows: &[HistoryRunRow],
    dual_pb: &DualPbSummary,
    shell: &mut HistoryShellState,
    shell_action: &mut Option<HistoryShellAction>,
) {
    if docked_drawer {
        crate::gui::history_shell::show_docked_drawer(ctx, shell.right_drawer_collapsed, |ui| {
            render_history_right_drawer(ui, lang, rows, dual_pb, shell, shell_action);
        });
    } else if shell.narrow_drawer_open {
        let avail = ctx.available_rect();
        let overlay_w = (avail.width() - 24.0).clamp(240.0, 320.0);
        let overlay_h = (avail.height() - 24.0).max(260.0);
        egui::Area::new(egui::Id::new("history_narrow_drawer_overlay"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_TOP, Vec2::new(-10.0, 12.0))
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(palette::BG_PANEL)
                    .stroke(Stroke::new(1.0, palette::BORDER_STRONG))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(Margin::symmetric(10.0, 10.0))
                    .show(ui, |ui| {
                        ui.set_width(overlay_w);
                        ui.set_max_height(overlay_h);
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(tr(lang, "对局记录列表", "Runs List"))
                                    .size(type_scale::CAPTION)
                                    .bold()
                                    .color(palette::TEXT_PRIMARY),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button("×").clicked() {
                                    shell.narrow_drawer_open = false;
                                }
                            });
                        });
                        ui.add_space(4.0);
                        render_history_right_drawer(ui, lang, rows, dual_pb, shell, shell_action);
                    });
            });
    }
}

pub(super) fn render_history_tabs(
    ui: &mut egui::Ui,
    lang: UiLang,
    mode: AppUiMode,
    active_tab: &mut ActiveTabId,
    report: &AiCoachSessionReport,
    active_agg: Option<&AggregatedSessionView>,
    cur_replay_for_kpi: Option<&ReplaySequence>,
) -> bool {
    // 功能标签栏（支持中英文瞬时切换；「回放」为最后一页）
    // 简洁模式只保留 Heatmap / Replay 两个入口，
    // 逐发时序与高阶图表入口（Polar8Way / ReactionFitts / MechanicsFatigue）仅在专业模式显示。
    let is_simple_mode = mode.is_simple();
    if is_simple_mode && !matches!(*active_tab, ActiveTabId::Heatmap | ActiveTabId::Replay) {
        *active_tab = ActiveTabId::Heatmap;
    }
    let tab_titles: Vec<(ActiveTabId, &str)> = if is_simple_mode {
        vec![
            (
                ActiveTabId::Heatmap,
                tr(lang, "热力图 & 结论", "Heatmap & Insights"),
            ),
            (ActiveTabId::Replay, tr(lang, "回放", "Replay")),
        ]
    } else {
        vec![
            (
                ActiveTabId::Heatmap,
                tr(lang, "热力图 & 结论", "Heatmap & Insights"),
            ),
            (
                ActiveTabId::Polar8Way,
                tr(lang, "八方向雷达", "8-Way Polar"),
            ),
            (
                ActiveTabId::ReactionFitts,
                tr(lang, "反应 & 动力学", "Reaction & Kinetics"),
            ),
            (
                ActiveTabId::MechanicsFatigue,
                tr(lang, "平滑 & 疲劳", "Smoothness & Fatigue"),
            ),
            (
                ActiveTabId::TimelineInspector,
                tr(lang, "逐发时序", "Shot Timeline"),
            ),
            (
                ActiveTabId::Progression,
                tr(lang, "历史进化", "Progression"),
            ),
            (ActiveTabId::Replay, tr(lang, "回放", "Replay")),
        ]
    };
    render_tab_bar(
        ui,
        active_tab,
        &tab_titles,
        report,
        active_agg,
        cur_replay_for_kpi,
        lang,
    );
    is_simple_mode
}

/// 官方局只读舞台：保留能力降级和曲线状态交互，不负责设置写盘。
pub(super) struct OfficialStage<'a> {
    pub(super) off_row: &'a HistoryRunRow,
    pub(super) rows: &'a [HistoryRunRow],
    pub(super) pb: &'a DualPbSummary,
    pub(super) scenario: &'a str,
    pub(super) perf_result:
        Option<&'a Result<crate::collector::perf_watcher::PerfDecodedRun, String>>,
    pub(super) review: Option<&'a crate::gui::score_sectors::Review>,
    pub(super) prior_accuracy: Option<&'a crate::gui::official_detail::pb::PriorAccuracy>,
    pub(super) f1_pair: Option<(
        &'a crate::gui::f1_reveal::F1CardMeta<'a>,
        &'a crate::gui::f1_reveal::F1RevealFrame,
    )>,
}

pub(super) fn render_official_stage(
    ui: &mut egui::Ui,
    lang: UiLang,
    shell: &mut HistoryShellState,
    shell_action: &mut Option<HistoryShellAction>,
    input: OfficialStage<'_>,
) -> crate::gui::official_detail::PerfCurveAction {
    use crate::gui::official_detail;
    let OfficialStage {
        off_row,
        rows,
        pb,
        scenario,
        perf_result,
        review,
        prior_accuracy,
        f1_pair,
    } = input;
    render_official_summary_header(
        ui,
        lang,
        off_row,
        pb,
        shell.official_degraded_tab,
        f1_pair,
        shell_action,
    );
    ui.add_space(8.0);
    if shell.official_degraded_tab.is_some() {
        render_official_degradation_card(
            ui,
            lang,
            rows,
            off_row,
            &off_row.capabilities,
            shell_action,
        );
        official_detail::PerfCurveAction::default()
    } else {
        history_stage(
            ui,
            lang,
            shell,
            shell_action,
            HistoryStageView {
                rows, scenario, pb,
                row: Some(off_row), highlights: None, has_review: review.is_some(),
            },
            |ui, row, state, focus| {
                official_detail::render_metrics(
                    ui,
                    lang,
                    row,
                    state,
                    official_detail::MetricsContext {
                        perf_result,
                        highlights: None,
                        review,
                        can_replay: false,
                        is_official_only: true,
                        celebration: None,
                        f1_reveal: f1_pair.map(|(_, frame)| frame),
                        refs: official_detail::References {
                            prior: prior_accuracy,
                            view: None,
                            local_counts: None,
                        },
                    },
                    focus,
                )
            },
        )
    }
}

/// 遥测局的曲线舞台输入。配对证据只读，所有设置和回放跳转仍由宿主处理。
pub(super) struct TelemetryStage<'a> {
    pub(super) selected_row: Option<&'a HistoryRunRow>,
    pub(super) rows: &'a [HistoryRunRow],
    pub(super) pb: &'a DualPbSummary,
    pub(super) scenario: &'a str,
    pub(super) perf_result:
        Option<&'a Result<crate::collector::perf_watcher::PerfDecodedRun, String>>,
    pub(super) review: Option<&'a crate::gui::score_sectors::Review>,
    pub(super) prior_accuracy: Option<&'a crate::gui::official_detail::pb::PriorAccuracy>,
    pub(super) highlights: Option<&'a crate::gui::sector_best::RunHighlights>,
    pub(super) celebration: Option<&'a crate::gui::celebration::CelebrationFrame>,
    pub(super) f1_frame: Option<&'a crate::gui::f1_reveal::F1RevealFrame>,
    pub(super) selected_session_path: Option<&'a Path>,
    pub(super) current_report: Option<&'a AiCoachSessionReport>,
    pub(super) current_replay: Option<&'a ReplaySequence>,
    pub(super) official_history: &'a OfficialHistoryManager,
}

pub(super) fn render_telemetry_stage(
    ui: &mut egui::Ui,
    lang: UiLang,
    shell: &mut HistoryShellState,
    shell_action: &mut Option<HistoryShellAction>,
    input: TelemetryStage<'_>,
) -> crate::gui::official_detail::PerfCurveAction {
    use crate::gui::official_detail;
    let TelemetryStage {
        selected_row,
        rows,
        pb,
        scenario,
        perf_result,
        review,
        prior_accuracy,
        highlights,
        celebration,
        f1_frame,
        selected_session_path,
        current_report,
        current_replay,
        official_history,
    } = input;
    history_stage(
        ui,
        lang,
        shell,
        shell_action,
        HistoryStageView {
            rows, scenario, pb,
            row: selected_row, highlights, has_review: review.is_some(),
        },
        |ui, perf_row, state, focus| {
            let can_replay_win = current_replay
                .filter(|r| r.is_playable())
                .zip(current_report)
                .is_some_and(|(r, rep)| {
                    highlights
                        .and_then(|h| h.get(state.window_sec))
                        .is_some_and(|hl| {
                            r.window_time_ms(hl.start_sec as u32, hl.end_sec as u32, rep)
                                .is_some()
                        })
                });
            let view = if state.extra.view_speed {
                selected_session_path
                    .zip(current_report)
                    .zip(current_replay)
                    .zip(perf_result.and_then(|p| p.as_ref().ok()))
                    .and_then(|(((path, rep), r), d)| {
                        let record = official_history.chart_record(perf_row.chart_perf_path()?)?;
                        official_detail::view_speed::for_score_clock(
                            perf_row,
                            path,
                            rep,
                            r,
                            d,
                            std::slice::from_ref(record),
                        )
                    })
            } else {
                None
            };
            let local_counts = selected_session_path
                .zip(current_report)
                .zip(current_replay)
                .and_then(|((path, rep), r)| {
                    r.count_timeline.as_ref()?;
                    let record = official_history.chart_record(perf_row.chart_perf_path()?)?;
                    Some(official_detail::local_counts::LocalCountContext {
                        loaded_path: path,
                        report: rep,
                        replay: r,
                        record,
                    })
                });
            official_detail::render_metrics(
                ui,
                lang,
                perf_row,
                state,
                official_detail::MetricsContext {
                    perf_result,
                    highlights,
                    review,
                    can_replay: can_replay_win,
                    is_official_only: false,
                    celebration,
                    f1_reveal: f1_frame,
                    refs: official_detail::References {
                        prior: prior_accuracy,
                        view,
                        local_counts,
                    },
                },
                focus,
            )
        },
    )
}
