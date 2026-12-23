use super::*;

/// 顶部 7-Tab 切换栏：直接复用 Apple 分段滑块组件（不再手写第二套逻辑）。
pub(super) fn render_tab_bar(ui: &mut egui::Ui, active_tab: &mut ActiveTabId, tabs: &[(ActiveTabId, &str)]) {
    render_segmented_tab_bar(ui, active_tab, tabs);
}

pub(super) fn render_collector_status_badge(
    ui: &mut egui::Ui,
    status: &CollectorStatus,
    mem_hz: u32,
    raw_hz: u32,
    lang: UiLang,
) {
    let (label, color) = match status {
        CollectorStatus::WaitingForGame => (
            tr(lang, "等待游戏", "Waiting"),
            palette::TEXT_MUTED,
        ),
        CollectorStatus::IdleInMenu => (
            tr(lang, "已连接", "Connected"),
            palette::GREEN,
        ),
        CollectorStatus::InChallenge { .. } => {
            (tr(lang, "采集中", "Live"), palette::accent())
        }
        CollectorStatus::Exporting => (
            tr(lang, "导出中", "Saving"),
            palette::AMBER,
        ),
    };

    let resp = egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(8.0, 5.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                ui.painter().circle_filled(
                    dot_rect.center(),
                    4.5,
                    palette::tint(color, 44),
                );
                ui.painter().circle_filled(dot_rect.center(), 2.8, color);
                ui.add(
                    egui::Label::new(
                        RichText::new(label)
                            .size(11.5)
                            .bold()
                            .color(if matches!(status, CollectorStatus::WaitingForGame) {
                                palette::TEXT_SECONDARY
                            } else {
                                color
                            }),
                    )
                    .truncate(),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{mem_hz}Hz"))
                            .size(10.5)
                            .monospace()
                            .color(palette::TEXT_MUTED),
                    );
                });
            });
        })
        .response;
    resp.on_hover_text(format!("Mem: {} Hz • RawInput: {} Hz", mem_hz, raw_hz));
}

pub(super) fn collector_diagnostic_text(
    diag: &CollectorDiagnostic,
    lang: UiLang,
) -> (&'static str, String, Color32) {
    match diag {
        CollectorDiagnostic::AttachAccessDenied { pid } => (
            tr(lang, "读取权限被拒绝", "Process Access Denied"),
            if lang == UiLang::Zh {
                format!(
                    "已找到游戏进程 (PID {})，但无法实时采集。两种启动方式见「设置 → 游戏与外设 → 启动方式」；无需关闭安全软件。",
                    pid
                )
            } else {
                format!(
                    "Game found (PID {}), but live capture is unavailable. See Settings → Game & Gear → Launch Mode for both startup options. Keep security software on.",
                    pid
                )
            },
            palette::RED,
        ),
        CollectorDiagnostic::AttachFailed(err) => (
            tr(lang, "进程连接失败", "Attach Failed"),
            err.clone(),
            palette::RED,
        ),
        CollectorDiagnostic::AobScanFailed(detail) => (
            tr(lang, "游戏特征扫描失败", "AOB Scan Failed"),
            if lang == UiLang::Zh {
                format!(
                    "未定位到 UE4 内存入口（{}），可能是游戏刚更新或内存读取受限。",
                    detail
                )
            } else {
                format!(
                    "UE4 globals not found ({}); game may have updated or memory read is blocked.",
                    detail
                )
            },
            palette::RED,
        ),
        CollectorDiagnostic::ReflectionFailed(detail) => (
            tr(lang, "偏移反射未就绪", "Reflection Incomplete"),
            if lang == UiLang::Zh {
                format!(
                    "UE4 关键类反射未完成（{}），若游戏刚启动请稍候 2 秒自动重试。",
                    detail
                )
            } else {
                format!(
                    "UE4 class reflection incomplete ({}); auto-retrying in 2s if game is still loading.",
                    detail
                )
            },
            palette::RED,
        ),
        CollectorDiagnostic::ReadStalled {
            consecutive_failures,
        } => (
            tr(lang, "内存采样断流 (0 Hz)", "Memory Sampling Stalled (0 Hz)"),
            if lang == UiLang::Zh {
                format!(
                    "已连接游戏进程，但连续 {} 次未能读取到有效相机/控制器数据，正在自动刷新偏移缓存。",
                    consecutive_failures
                )
            } else {
                format!(
                    "Attached to game, but failed to read camera/controller for {} ticks; auto-rebuilding offset cache.",
                    consecutive_failures
                )
            },
            palette::RED,
        ),
        CollectorDiagnostic::GameDirMissing => (
            tr(lang, "未找到游戏结算目录", "Game Path Missing"),
            tr(
                lang,
                "500Hz 实时内存正常，但未找到 performances/stats；请到「设置 → KovaaK's 游戏目录」手动指定以保存结算报告。",
                "500Hz memory OK, but performances/stats not found. Set KovaaK's Game Path in Settings to save reports.",
            )
            .to_string(),
            palette::AMBER,
        ),
    }
}

pub(super) fn render_collector_diagnostic_banner(
    ui: &mut egui::Ui,
    diag: &CollectorDiagnostic,
    lang: UiLang,
) -> bool {
    let (title, hint, color) = collector_diagnostic_text(diag, lang);
    let sub = tr(
        lang,
        "悬停查看详情 · 点击前往设置",
        "Hover details · Click Settings",
    );

    let resp = egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, color))
        .rounding(Rounding::same(8.0))
        .inner_margin(Margin::symmetric(8.0, 5.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(title)
                    .size(type_scale::FOOTNOTE)
                    .bold()
                    .color(color),
            );
            ui.label(
                RichText::new(sub)
                    .size(10.0)
                    .color(palette::TEXT_SECONDARY),
            );
        })
        .response
        .interact(egui::Sense::click())
        .on_hover_text(hint);
    resp.clicked()
}

/// 场景元信息栏：只渲染状态徽章与时间 / 时长 / 采样率行。
///
/// **不得再画项目名**：历史页项目名的唯一入口是 `history_shell::render_scenario_trigger`。
pub(super) fn render_session_header_bar(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    lang: UiLang,
    agg_opt: Option<&AggregatedSessionView>,
    run_highlights: Option<&crate::gui::sector_best::RunHighlights>,
    selected_window_sec: &mut usize,
) -> bool {
    let cur_lang = lang;
    let mut window_changed = false;
    let meta = &report.session_meta;
    let ic = &meta.integrity_check;
    let coord = &report.accuracy_heatmap.coordinate_system;
    let is_backfill = is_backfill_coordinate_system(coord);
    let is_synth = is_synthetic_scenario_hash(&meta.scenario_hash);
    let is_beam_batched = is_beam_batched_session(report);
    let is_beam_tick = is_beam_tick_session(report);
    let is_tracking_session = is_continuous_beam_tracking(report);

    ui.vertical(|ui| {
        ui.vertical(|ui| {
            ui.horizontal_wrapped(|ui| {
                if let Some(agg) = agg_opt {
                    render_mini_pill(
                        ui,
                        &if cur_lang == UiLang::Zh {
                            format!("{} 局聚合视图", agg.run_count)
                        } else {
                            format!("Aggregated {} Runs", agg.run_count)
                        },
                        palette::accent(),
                    );
                }
                render_mini_pill(
                    ui,
                    if ic.perf_file_matched {
                        tr(cur_lang, "官方对齐", "Official Aligned")
                    } else {
                        tr(cur_lang, "未匹配官方成绩", "Unmatched Perf")
                    },
                    if ic.perf_file_matched {
                        palette::GREEN
                    } else {
                        palette::AMBER
                    },
                )
                .on_hover_ui(|ui| {
                    ui.set_max_width(320.0);
                    ui.label(
                        RichText::new(crate::gui::glossary::texts::PERF_ALIGNMENT)
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                    );
                });
                crate::gui::glossary::help_marker(
                    ui,
                    crate::gui::glossary::texts::PERF_ALIGNMENT,
                );
                if is_backfill {
                    render_mini_pill(
                        ui,
                        tr(cur_lang, "RawInput 回填", "RawInput Backfill"),
                        palette::AMBER,
                    );
                } else if is_valid_3d_coordinate_system(coord) {
                    render_mini_pill(
                        ui,
                        tr(cur_lang, "3D 靶面遥测", "3D Target Telemetry"),
                        palette::accent(),
                    );
                }
                if is_synth {
                    render_mini_pill(
                        ui,
                        tr(cur_lang, "合成数据", "Synthetic"),
                        palette::ORANGE,
                    );
                }
                if is_tracking_session {
                    render_mini_pill(
                        ui,
                        tr(cur_lang, "连续跟靶口径", "Tracking Mode"),
                        palette::TEAL,
                    );
                } else if is_beam_tick {
                    render_mini_pill(
                        ui,
                        tr(cur_lang, "光束转火口径", "Beam Switching Mode"),
                        palette::TEAL,
                    );
                } else if !has_shot_events(report) {
                    render_mini_pill(
                        ui,
                        tr(cur_lang, "未产出逐发事件", "No Click Events"),
                        palette::AMBER,
                    );
                }
                if is_beam_batched {
                    render_mini_pill(
                        ui,
                        &format!(
                            "~50Hz ({}/{})",
                            report.shot_events.len(),
                            ic.official_shots_fired
                        ),
                        palette::chart_secondary(),
                    );
                }
                if let Some((comp_fired, comp_hit)) = opening_baseline_compensation(report) {
                    render_mini_pill(
                        ui,
                        &format!("{}+{}", tr(cur_lang, "开局补偿 ", "Startup +"), comp_fired),
                        palette::AMBER,
                    )
                    .on_hover_text(if cur_lang == UiLang::Zh {
                        format!(
                            "挑战开始瞬间武器 / Bot 句柄尚未挂载，任务包 E 以首帧计数器基线补偿 +{} 发开火 / +{} 发命中（官方 {} 发）。",
                            comp_fired, comp_hit, ic.official_shots_fired
                        )
                    } else {
                        format!(
                            "Opening mount blind-window compensation: +{} fired / +{} hit (Official {}).",
                            comp_fired, comp_hit, ic.official_shots_fired
                        )
                    });
                }
                // 逐帧数据不完整（仅官方成绩 / 暂停未对齐 / 计数器对不上）时显式提示：
                // 否则用户会疑惑「这局有分数，为什么没有热力球、也不进 7D 聚合」。
                // 仅限单局视图：1D/7D/30D/AllTime 聚合视图把回填局与无 `.perf` 局的官方计数
                // 合并到一条报告，`official_shots_fired != telemetry_shots_fired` 是聚合口径的
                // 正常结果，不能据此给整个聚合视图挂「不完整」红牌。
                if agg_opt.is_none() && ic.incomplete_frames() && !is_backfill {
                    render_mini_pill(
                        ui,
                        tr(
                            cur_lang,
                            "逐帧数据不完整（仅保留官方成绩）",
                            "Incomplete Frames (Official Score Only)",
                        ),
                        palette::RED,
                    )
                    .on_hover_text(crate::gui::review_charts::describe_incomplete_frame_reason(
                        report, cur_lang,
                    ));
                }
                if agg_opt.is_none() {
                    if let Some(hl) = run_highlights.and_then(|h| h.get(*selected_window_sec)) {
                        let start_s = format!("{}:{:02}", hl.start_sec / 60, hl.start_sec % 60);
                        let end_s = format!("{}:{:02}", hl.end_sec / 60, hl.end_sec % 60);
                        let pill_txt = match cur_lang {
                            UiLang::Zh => {
                                format!("★ 本局最佳 {}s · {}–{}", hl.window_sec, start_s, end_s)
                            }
                            UiLang::En => {
                                format!("★ Best {}s · {}–{}", hl.window_sec, start_s, end_s)
                            }
                        };
                        render_mini_pill(ui, &pill_txt, palette::GOLD);
                    }
                }
            });
            ui.add_space(2.0);
            let time_span_text = if let Some(agg) = agg_opt {
                if !agg.date_start.is_empty() {
                    format!("{} ~ {}", agg.date_start, agg.date_end)
                } else {
                    format_timestamp_short(&meta.timestamp_utc)
                }
            } else {
                format_timestamp_short(&meta.timestamp_utc)
            };
            let legacy_budget =
                (meta.duration_sec - 1000.0).abs() < 0.5 && report.replay_file.is_some();
            let duration_text = if meta.scenario_budget_sec > meta.duration_sec + 5.0 {
                format!(
                    "{:.1}s（{} {:.0}s）",
                    meta.duration_sec,
                    tr(cur_lang, "场景预算", "budget"),
                    meta.scenario_budget_sec
                )
            } else if legacy_budget {
                // 旧存档只把 `.perf` 的 1000s 预算写进 duration_sec；实际回合长度
                // 已由旧侧车 GUI 自愈裁剪，这里明确标成预算，不能再写“总时长”。
                format!(
                    "{:.0}s（{}{}）",
                    meta.duration_sec,
                    tr(cur_lang, "旧存档场景预算，", "legacy scenario budget; "),
                    tr(cur_lang, "实际时长见回放", "see replay for actual duration")
                )
            } else {
                format!("{:.1}s", meta.duration_sec)
            };
            let duration_label = if legacy_budget {
                tr(cur_lang, "场景预算", "Budget")
            } else {
                tr(cur_lang, "总时长", "Duration")
            };
            ui.label(
                RichText::new(format!(
                    "{}  •  {} {}  •  FOV {:.1}°  •  {:.0}Hz / Raw {:.0}Hz  •  v{}",
                    time_span_text,
                    duration_label,
                    duration_text,
                    meta.fov_horizontal,
                    meta.sampling_rate_hz,
                    meta.raw_input_rate_hz,
                    report.schema_version
                ))
                .size(11.0)
                .color(palette::TEXT_MUTED),
            );
        });
        if agg_opt.is_none() {
            if let Some(hls) = run_highlights.filter(|h| !h.is_empty()) {
                egui::Frame::none()
                        .fill(palette::BG_PANEL)
                        .stroke(Stroke::new(1.0, palette::BORDER))
                        .rounding(Rounding::same(7.0))
                        .inner_margin(Margin::symmetric(2.0, 2.0))
                        .show(ui, |ui| ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(2.0, 0.0);
                            // Small windows or large text: keep all four switches in reading order.
                            for &w in &crate::gui::sector_best::WINDOW_SIZES {
                                let has_hl = hls.get(w).is_some();
                                let active = *selected_window_sec == w;
                                let label = match cur_lang {
                                    UiLang::Zh => {
                                        if has_hl && !active {
                                            format!("最佳 {w}s•")
                                        } else {
                                            format!("最佳 {w}s")
                                        }
                                    }
                                    UiLang::En => {
                                        if has_hl && !active {
                                            format!("Best {w}s•")
                                        } else {
                                            format!("Best {w}s")
                                        }
                                    }
                                };
                                let color = if active {
                                    palette::GOLD
                                } else if has_hl {
                                    palette::tint(palette::GOLD, 190)
                                } else {
                                    palette::TEXT_MUTED
                                };
                                let btn = egui::Button::new(
                                    RichText::new(label).size(type_scale::FOOTNOTE).color(color),
                                )
                                .fill(if active {
                                    palette::tint(palette::GOLD, 50)
                                } else {
                                    Color32::TRANSPARENT
                                })
                                .stroke(if active {
                                    Stroke::new(1.0, palette::tint(palette::GOLD, 110))
                                } else {
                                    Stroke::NONE
                                })
                                .rounding(Rounding::same(5.0))
                                .min_size(Vec2::new(0.0, 20.0));
                                if ui.add(btn).clicked() && *selected_window_sec != w {
                                    *selected_window_sec = w;
                                    window_changed = true;
                                }
                            }
                        }));
            }
        }
    });
    window_changed
}

/// 同练习项目数据范围切换栏（默认当前对局，可选 1天 / 1周 / 1月 / 1年 / 全部时间 / 自定义）
#[allow(clippy::too_many_arguments)]
pub(super) fn render_time_scope_bar(
    ui: &mut egui::Ui,
    lang: UiLang,
    time_scope: &mut ScenarioTimeScope,
    custom_start: &mut String,
    custom_end: &mut String,
    available_dates: &[(String, usize)],
    agg_view: Option<&AggregatedSessionView>,
    cache_key: &mut Option<String>,
) {
    let options: [(ScenarioTimeScope, &str); 7] = [
        (
            ScenarioTimeScope::CurrentRun,
            ScenarioTimeScope::CurrentRun.label_i18n(lang),
        ),
        (
            ScenarioTimeScope::Last1Day,
            ScenarioTimeScope::Last1Day.label_i18n(lang),
        ),
        (
            ScenarioTimeScope::Last1Week,
            ScenarioTimeScope::Last1Week.label_i18n(lang),
        ),
        (
            ScenarioTimeScope::Last1Month,
            ScenarioTimeScope::Last1Month.label_i18n(lang),
        ),
        (
            ScenarioTimeScope::Last1Year,
            ScenarioTimeScope::Last1Year.label_i18n(lang),
        ),
        (
            ScenarioTimeScope::AllTime,
            ScenarioTimeScope::AllTime.label_i18n(lang),
        ),
        (
            ScenarioTimeScope::CustomDateRange,
            ScenarioTimeScope::CustomDateRange.label_i18n(lang),
        ),
    ];

    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(tr(lang, "数据范围:", "Data Scope:"))
                .size(11.5)
                .color(palette::TEXT_SECONDARY),
        );
        render_segmented_pill_bar(ui, time_scope, &options);

        if *time_scope != ScenarioTimeScope::CurrentRun {
            if let Some(agg) = agg_view {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let msg = if lang == UiLang::Zh {
                        format!(
                            "已合并同项目 {} 局 ({} 局有效3D)  •  {} ~ {}",
                            agg.run_count, agg.valid_3d_runs, agg.date_start, agg.date_end
                        )
                    } else {
                        format!(
                            "Merged {} runs ({} 3D)  •  {} ~ {}",
                            agg.run_count, agg.valid_3d_runs, agg.date_start, agg.date_end
                        )
                    };
                    render_mini_pill(ui, &msg, palette::accent());
                });
            }
        }
    });

    if *time_scope == ScenarioTimeScope::CustomDateRange {
        ui.add_space(4.0);
        egui::Frame::none()
            .fill(palette::BG_PANEL)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(10.0))
            .inner_margin(Margin::symmetric(10.0, 6.0))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "自定义起止日期:", "Custom Dates:"))
                            .size(11.5)
                            .color(palette::TEXT_SECONDARY),
                    );
                    ui.add(
                        egui::TextEdit::singleline(custom_start)
                            .hint_text("YYYY-MM-DD")
                            .desired_width(96.0),
                    );
                    if !available_dates.is_empty() {
                        egui::ComboBox::from_id_source("custom_start_day_pick")
                            .selected_text(tr(lang, "选", "Pick"))
                            .width(56.0)
                            .show_ui(ui, |ui| {
                                for (day, cnt) in available_dates {
                                    if ui
                                        .selectable_label(
                                            custom_start == day,
                                            format!("{} ({})", day, cnt),
                                        )
                                        .clicked()
                                    {
                                        *custom_start = day.clone();
                                        *cache_key = None;
                                    }
                                }
                            });
                    }
                    ui.label(RichText::new("~").color(palette::TEXT_MUTED));
                    ui.add(
                        egui::TextEdit::singleline(custom_end)
                            .hint_text("YYYY-MM-DD")
                            .desired_width(96.0),
                    );
                    if !available_dates.is_empty() {
                        egui::ComboBox::from_id_source("custom_end_day_pick")
                            .selected_text(tr(lang, "选", "Pick"))
                            .width(56.0)
                            .show_ui(ui, |ui| {
                                for (day, cnt) in available_dates {
                                    if ui
                                        .selectable_label(
                                            custom_end == day,
                                            format!("{} ({})", day, cnt),
                                        )
                                        .clicked()
                                    {
                                        *custom_end = day.clone();
                                        *cache_key = None;
                                    }
                                }
                            });
                    }
                    if ui
                        .small_button(RichText::new(tr(lang, "应用", "Apply")).color(palette::accent()))
                        .clicked()
                    {
                        *cache_key = None;
                    }
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "（留空一端表示不限最早/最晚）",
                            "(Leave blank for open start/end)",
                        ))
                        .size(10.5)
                        .color(palette::TEXT_MUTED),
                    );
                });
            });
    }
}

/// 当选择的时间范围内没有任何同练习项目对局时的引导空态卡
pub(super) fn render_empty_scope_notice(
    ui: &mut egui::Ui,
    lang: UiLang,
    scenario_name: &str,
    cur_scope: ScenarioTimeScope,
    time_scope: &mut ScenarioTimeScope,
    cache_key: &mut Option<String>,
) {
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(20.0, 22.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new(if lang == UiLang::Zh {
                        format!(
                            "在「{}」范围内暂无「{}」的有效对局",
                            cur_scope.label_i18n(lang),
                            scenario_name
                        )
                    } else {
                        format!(
                            "No valid runs for \"{}\" in {}",
                            scenario_name,
                            cur_scope.label_i18n(lang)
                        )
                    })
                    .size(15.0)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
                );
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui
                        .button(tr(lang, "切到「全部时间」", "Switch to All Time"))
                        .clicked()
                    {
                        *time_scope = ScenarioTimeScope::AllTime;
                        *cache_key = None;
                    }
                    if ui
                        .button(tr(lang, "返回「当前对局」", "Back to Current Run"))
                        .clicked()
                    {
                        *time_scope = ScenarioTimeScope::CurrentRun;
                        *cache_key = None;
                    }
                });
            });
        });
}

/// 同练习项目对局对比控制栏（支持选择同项目任意一局进行对比，并可一键选择该项目历史最高记录 PB）。
#[allow(clippy::too_many_arguments)]
pub(super) fn render_session_comparison_bar(
    ui: &mut egui::Ui,
    lang: UiLang,
    allow_detail_table: bool,
    scenario_name: &str,
    sessions: &[SessionSummaryEntry],
    current_session_path: Option<&Path>,
    compare_session_path: Option<&Path>,
    compare_report: Option<&AiCoachSessionReport>,
    can_compare_replay: bool,
    dual_replay_active: bool,
    show_detail_table: &mut bool,
    pending_compare_load: &mut Option<PathBuf>,
    pending_compare_clear: &mut bool,
    pending_open_dual_replay: &mut bool,
    requested_session_jump: &mut Option<PathBuf>,
) {
    let candidates =
        crate::gui::data::collect_same_scenario_comparison_candidates(sessions, scenario_name);
    let pb_entry = crate::gui::data::find_same_scenario_pb_entry(sessions, scenario_name);

    egui::Frame::none()
        .fill(palette::BG_PANEL)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(10.0))
        .inner_margin(Margin::symmetric(10.0, 6.0))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(tr(lang, "对局对比:", "Compare Run:"))
                        .size(11.5)
                        .color(palette::TEXT_SECONDARY),
                );

                let selected_summary = compare_session_path.and_then(|cp| {
                    candidates
                        .iter()
                        .copied()
                        .find(|e| e.path.as_path() == cp)
                });
                let combo_text = if let Some(ent) = selected_summary {
                    let is_pb = pb_entry
                        .map(|pb| pb.path == ent.path)
                        .unwrap_or(false);
                    let pb_tag = if is_pb { " ★PB" } else { "" };
                    format!(
                        "{} · {:.1} ({:.1}%){}",
                        ent.date_label, ent.official_score, ent.accuracy_pct, pb_tag
                    )
                } else if let Some(rep) = compare_report {
                    format!(
                        "{} · {:.1} ({:.1}%)",
                        format_timestamp_short(&rep.session_meta.timestamp_utc),
                        rep.session_meta.integrity_check.official_score,
                        rep.overall_summary.accuracy_pct
                    )
                } else {
                    tr(lang, "选择同项目对局进行对比…", "Select same-scenario run…").to_string()
                };

                egui::ComboBox::from_id_source("history_same_scenario_compare_pick")
                    .selected_text(combo_text)
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(
                                compare_session_path.is_none(),
                                tr(lang, "— 关闭对局对比 —", "— Disable Comparison —"),
                            )
                            .clicked()
                        {
                            *pending_compare_clear = true;
                        }
                        for (idx, ent) in candidates.iter().enumerate() {
                            let is_cur = current_session_path
                                .map(|p| p == ent.path.as_path())
                                .unwrap_or(false);
                            let is_pb = pb_entry
                                .map(|pb| pb.path == ent.path)
                                .unwrap_or(false);
                            let is_selected = compare_session_path
                                .map(|p| p == ent.path.as_path())
                                .unwrap_or(false);
                            let ttk_txt = if ent.category == ScenarioCategory::Tracking {
                                if ent.max_on_target_streak_ms > 0.0 {
                                    format!(
                                        " · {} {}",
                                        tr(lang, "最长在靶", "Streak"),
                                        crate::gui::data::format_streak_duration(
                                            ent.max_on_target_streak_ms
                                        )
                                    )
                                } else {
                                    String::new()
                                }
                            } else if ttk_sample_valid(ent.avg_ttk_ms, ent.kills_total) {
                                format!(" · TTK {:.0}ms", ent.avg_ttk_ms)
                            } else {
                                String::new()
                            };
                            let cur_tag = if is_cur {
                                tr(lang, " [当前局]", " [Current]")
                            } else {
                                ""
                            };
                            let pb_tag = if is_pb { " ★PB" } else { "" };
                            let row_label = format!(
                                "#{} {} · Score {:.1} · Acc {:.1}%{}{}{}",
                                idx + 1,
                                ent.date_label,
                                ent.official_score,
                                ent.accuracy_pct,
                                ttk_txt,
                                pb_tag,
                                cur_tag
                            );
                            if ui.selectable_label(is_selected, row_label).clicked() {
                                *pending_compare_load = Some(ent.path.clone());
                            }
                        }
                    });

                // 一键选择该项目的历史最高记录 (PB)
                if let Some(pb) = pb_entry {
                    let is_pb_selected = compare_session_path
                        .map(|p| p == pb.path.as_path())
                        .unwrap_or(false);
                    let is_cur_already_pb = current_session_path
                        .map(|p| p == pb.path.as_path())
                        .unwrap_or(false);
                    let pb_btn_label = if lang == UiLang::Zh {
                        format!("★ 历史最高记录 (PB {:.1})", pb.official_score)
                    } else {
                        format!("★ Personal Best (PB {:.1})", pb.official_score)
                    };
                    let pb_btn = egui::Button::new(
                        RichText::new(pb_btn_label)
                            .size(11.5)
                            .bold()
                            .color(if is_pb_selected {
                                palette::TEXT_DARK
                            } else {
                                palette::GOLD
                            }),
                    )
                    .fill(if is_pb_selected {
                        palette::GOLD
                    } else {
                        palette::tint(palette::GOLD, 22)
                    })
                    .stroke(Stroke::new(1.0, palette::GOLD))
                    .rounding(Rounding::same(12.0));

                    if ui
                        .add(pb_btn)
                        .on_hover_text(if is_cur_already_pb {
                            tr(
                                lang,
                                "当前查看的对局已是该项目历史最高分；点击仍可将其设为对比基准或与聚合均值对比",
                                "Current run is already the scenario Personal Best; click to pin it as comparison target",
                            )
                        } else {
                            tr(
                                lang,
                                "一键加载该项目历史最高分对局进行全指标对比",
                                "One-click compare against the scenario's highest-score run",
                            )
                        })
                        .clicked()
                    {
                        *pending_compare_load = Some(pb.path.clone());
                    }
                    if is_cur_already_pb {
                        render_mini_pill(
                            ui,
                            tr(lang, "本局即 PB", "Current is PB"),
                            palette::GOLD,
                        );
                    }
                }

                if compare_report.is_some() {
                    let dual_btn = egui::Button::new(
                        RichText::new(tr(lang, "▶ 双局回放对比", "▶ Compare Replays"))
                            .size(11.5)
                            .bold()
                            .color(if !can_compare_replay {
                                palette::TEXT_MUTED
                            } else if dual_replay_active {
                                palette::TEXT_DARK
                            } else {
                                palette::accent()
                            }),
                    )
                    .fill(if dual_replay_active && can_compare_replay {
                        palette::accent()
                    } else {
                        palette::accent_soft(if can_compare_replay { 22 } else { 8 })
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if can_compare_replay {
                            palette::accent()
                        } else {
                            palette::BORDER
                        },
                    ))
                    .rounding(Rounding::same(12.0));
                    if ui
                        .add_enabled(can_compare_replay, dual_btn)
                        .on_hover_text(if can_compare_replay {
                            tr(
                                lang,
                                "进入回放页并排同步播放当前对局与对比对局",
                                "Open Replay tab and play both runs side by side in sync",
                            )
                        } else {
                            tr(
                                lang,
                                "当前局或对比局缺少 .replay.json 回放侧车，无法双局同播",
                                "Current or compared run lacks a .replay.json sidecar",
                            )
                        })
                        .clicked()
                    {
                        *pending_open_dual_replay = true;
                    }
                    if allow_detail_table {
                        let detail_lbl = if *show_detail_table {
                            tr(lang, "收起对比明细 ▲", "Hide Details ▲")
                        } else {
                            tr(lang, "展开全维对比 ▼", "Full Comparison ▼")
                        };
                        if ui
                            .button(RichText::new(detail_lbl).size(11.5).color(palette::accent()))
                            .clicked()
                        {
                            *show_detail_table = !*show_detail_table;
                        }
                    }
                    if let Some(cp) = compare_session_path {
                        let is_same_as_cur = current_session_path
                            .map(|p| p == cp)
                            .unwrap_or(false);
                        if !is_same_as_cur
                            && ui
                                .button(
                                    RichText::new(tr(lang, "跳转至对比局", "Jump to Target"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                )
                                .clicked()
                        {
                            *requested_session_jump = Some(cp.to_path_buf());
                        }
                    }
                    if ui
                        .button(
                            RichText::new(tr(lang, "清除对比", "Clear"))
                                .size(11.5)
                                .color(palette::TEXT_MUTED),
                        )
                        .clicked()
                    {
                        *pending_compare_clear = true;
                    }
                }
            });
        });
}

/// 格式化 KPI 卡片底部的对比差值行 `(文本, 颜色)`。
pub(super) fn format_kpi_compare_delta(
    lang: UiLang,
    cur_val: f32,
    cmp_val: f32,
    unit: &str,
    higher_is_better: Option<bool>,
    decimals: usize,
) -> (String, Color32) {
    let diff = cur_val - cmp_val;
    let color = match higher_is_better {
        Some(true) => {
            if diff > 1e-3 {
                palette::GREEN
            } else if diff < -1e-3 {
                palette::RED
            } else {
                palette::TEXT_SECONDARY
            }
        }
        Some(false) => {
            if diff < -1e-3 {
                palette::GREEN
            } else if diff > 1e-3 {
                palette::RED
            } else {
                palette::TEXT_SECONDARY
            }
        }
        None => palette::chart_secondary(),
    };
    let prefix = tr(lang, "对比", "vs");
    let text = match decimals {
        0 => format!("{prefix} {:+.0}{unit} ({:.0}{unit})", diff, cmp_val),
        1 => format!("{prefix} {:+.1}{unit} ({:.1}{unit})", diff, cmp_val),
        2 => format!("{prefix} {:+.2}{unit} ({:.2}{unit})", diff, cmp_val),
        _ => format!("{prefix} {:+.3}{unit} ({:.3}{unit})", diff, cmp_val),
    };
    (text, color)
}

/// 展开式「当前对局 vs 对比对局」全维度并排对比表。
pub(super) fn render_head_to_head_comparison_panel(
    ui: &mut egui::Ui,
    lang: UiLang,
    cur_report: &AiCoachSessionReport,
    cur_replay: Option<&ReplaySequence>,
    cmp_report: &AiCoachSessionReport,
    cmp_replay: Option<&ReplaySequence>,
    is_agg_mode: bool,
) {
    let cur_ts = format_timestamp_short(&cur_report.session_meta.timestamp_utc);
    let cmp_ts = format_timestamp_short(&cmp_report.session_meta.timestamp_utc);
    let title = if lang == UiLang::Zh {
        format!(
            "同项目对局全维对比  —  {} ({})  vs  对比基准 ({})",
            if is_agg_mode {
                "当前聚合均值"
            } else {
                "当前对局"
            },
            cur_ts,
            cmp_ts
        )
    } else {
        format!(
            "Head-to-Head Comparison  —  {} ({})  vs  Target ({})",
            if is_agg_mode {
                "Aggregated Mean"
            } else {
                "Current Run"
            },
            cur_ts,
            cmp_ts
        )
    };

    render_section_card(ui, &title, |ui| {
        let cur_spd =
            crate::gui::data::resolve_crosshair_angular_speed_deg_s(cur_report, cur_replay);
        let cmp_spd =
            crate::gui::data::resolve_crosshair_angular_speed_deg_s(cmp_report, cmp_replay);
        let cur_ttk_ok = ttk_sample_valid(
            cur_report.overall_summary.avg_ttk_ms,
            cur_report.overall_summary.kills_total,
        );
        let cmp_ttk_ok = ttk_sample_valid(
            cmp_report.overall_summary.avg_ttk_ms,
            cmp_report.overall_summary.kills_total,
        );
        let is_tracking = kpi_metric_mode(cur_report) == KpiMetricMode::BeamTracking;
        let cur_streak =
            crate::gui::data::resolve_max_on_target_streak_ms(cur_report, cur_replay);
        let cmp_streak =
            crate::gui::data::resolve_max_on_target_streak_ms(cmp_report, cmp_replay);

        // (指标名, 当前值, 对比值, 单位, 精度, Some(true)=越高越好 / Some(false)=越低越好 / None=中性, 是否有效)
        type ComparisonRow<'a> = (&'a str, f32, f32, &'a str, usize, Option<bool>, bool);
        let rows: Vec<ComparisonRow<'_>> = vec![
            (
                tr(lang, "官方分数 (Score)", "Official Score"),
                cur_report.session_meta.integrity_check.official_score,
                cmp_report.session_meta.integrity_check.official_score,
                "",
                1,
                Some(true),
                true,
            ),
            (
                tr(lang, "命中率 (Accuracy)", "Accuracy"),
                cur_report.overall_summary.accuracy_pct,
                cmp_report.overall_summary.accuracy_pct,
                "%",
                1,
                Some(true),
                true,
            ),
            (
                tr(lang, "总击杀 (Kills)", "Total Kills"),
                cur_report.overall_summary.kills_total as f32,
                cmp_report.overall_summary.kills_total as f32,
                "",
                0,
                Some(true),
                true,
            ),
            (
                tr(lang, "平均 TTK (Avg TTK)", "Avg TTK"),
                cur_report.overall_summary.avg_ttk_ms,
                cmp_report.overall_summary.avg_ttk_ms,
                " ms",
                0,
                Some(false),
                !is_tracking && cur_ttk_ok && cmp_ttk_ok,
            ),
            (
                tr(lang, "最长不脱靶时间 (Max Streak)", "Max On-Target Streak"),
                cur_streak.unwrap_or(0.0) / 1000.0,
                cmp_streak.unwrap_or(0.0) / 1000.0,
                " s",
                2,
                Some(true),
                is_tracking && cur_streak.is_some() && cmp_streak.is_some(),
            ),
            (
                tr(lang, "准心平均移速 (Avg Speed)", "Crosshair Avg Speed"),
                cur_spd.map(|(a, _)| a).unwrap_or(0.0),
                cmp_spd.map(|(a, _)| a).unwrap_or(0.0),
                " °/s",
                0,
                None,
                cur_spd.is_some() && cmp_spd.is_some(),
            ),
            (
                tr(lang, "准心最高移速 (Max Speed)", "Crosshair Max Speed"),
                cur_spd.map(|(_, m)| m).unwrap_or(0.0),
                cmp_spd.map(|(_, m)| m).unwrap_or(0.0),
                " °/s",
                0,
                None,
                cur_spd.is_some() && cmp_spd.is_some(),
            ),
            (
                tr(
                    lang,
                    "首次落点在靶 (Initial On-Target)",
                    "Initial On-Target",
                ),
                cur_report
                    .flick_kinetics
                    .initial_landing_classification_pct
                    .on_target_initial,
                cmp_report
                    .flick_kinetics
                    .initial_landing_classification_pct
                    .on_target_initial,
                "%",
                1,
                Some(true),
                !is_beam_tick_session(cur_report) && !is_beam_tick_session(cmp_report),
            ),
            (
                tr(lang, "过冲率 (Overshoot)", "Overshoot"),
                cur_report
                    .flick_kinetics
                    .initial_landing_classification_pct
                    .overshoot,
                cmp_report
                    .flick_kinetics
                    .initial_landing_classification_pct
                    .overshoot,
                "%",
                1,
                Some(false),
                !is_beam_tick_session(cur_report) && !is_beam_tick_session(cmp_report),
            ),
            (
                tr(lang, "在靶保持率 (Time on Target)", "Time on Target"),
                cur_report.tracking_analysis.time_on_target_pct,
                cmp_report.tracking_analysis.time_on_target_pct,
                "%",
                1,
                Some(true),
                cur_report.tracking_analysis.applicable && cmp_report.tracking_analysis.applicable,
            ),
            (
                tr(lang, "转火路径效率 (Switch Path Eff)", "Switch Path Eff"),
                cur_report.target_switching.avg_path_efficiency_ratio * 100.0,
                cmp_report.target_switching.avg_path_efficiency_ratio * 100.0,
                "%",
                1,
                Some(true),
                !is_tracking
                    && cur_report.target_switching.avg_path_efficiency_ratio > 0.0
                    && cmp_report.target_switching.avg_path_efficiency_ratio > 0.0,
            ),
            (
                tr(lang, "过杀停火延迟 (Overkill Delay)", "Overkill Stop Delay"),
                cur_report.target_switching.avg_overkill_stop_delay_ms,
                cmp_report.target_switching.avg_overkill_stop_delay_ms,
                " ms",
                0,
                Some(false),
                cur_report.overall_summary.kills_total > 0
                    && cmp_report.overall_summary.kills_total > 0,
            ),
            (
                tr(lang, "平滑度 (LDLJ)", "Smoothness (LDLJ)"),
                cur_report
                    .smoothness_and_mechanics
                    .log_dimensionless_jerk_avg,
                cmp_report
                    .smoothness_and_mechanics
                    .log_dimensionless_jerk_avg,
                "",
                2,
                Some(true),
                has_smoothness_metrics(cur_report) && has_smoothness_metrics(cmp_report),
            ),
            (
                tr(lang, "8-25Hz 生理震颤比", "8-25Hz Tremor Ratio"),
                cur_report
                    .smoothness_and_mechanics
                    .high_freq_tremor_8_25hz_power_ratio,
                cmp_report
                    .smoothness_and_mechanics
                    .high_freq_tremor_8_25hz_power_ratio,
                "",
                3,
                Some(false),
                has_smoothness_metrics(cur_report) && has_smoothness_metrics(cmp_report),
            ),
        ];

        egui::Grid::new("history_head_to_head_compare_grid")
            .striped(true)
            .spacing([24.0, 6.0])
            .show(ui, |ui| {
                for hdr in [
                    tr(lang, "对比维度", "Metric"),
                    if is_agg_mode {
                        tr(lang, "当前聚合均值", "Current Mean")
                    } else {
                        tr(lang, "当前对局", "Current Run")
                    },
                    tr(lang, "对比对局", "Compared Run"),
                    tr(lang, "绝对差值 (Δ)", "Delta (Δ)"),
                    tr(lang, "相对变化 (%)", "Rel Change (%)"),
                ] {
                    ui.label(RichText::new(hdr).size(11.5).bold().color(palette::accent()));
                }
                ui.end_row();

                for (name, cur_v, cmp_v, unit, dec, polarity, avail) in rows {
                    if !avail {
                        continue;
                    }
                    let diff = cur_v - cmp_v;
                    let rel_pct = if cmp_v.abs() > 1e-4 {
                        Some((diff / cmp_v.abs()) * 100.0)
                    } else {
                        None
                    };
                    let col = match polarity {
                        Some(true) => {
                            if diff > 1e-3 {
                                palette::GREEN
                            } else if diff < -1e-3 {
                                palette::RED
                            } else {
                                palette::TEXT_SECONDARY
                            }
                        }
                        Some(false) => {
                            if diff < -1e-3 {
                                palette::GREEN
                            } else if diff > 1e-3 {
                                palette::RED
                            } else {
                                palette::TEXT_SECONDARY
                            }
                        }
                        None => palette::chart_secondary(),
                    };
                    let fmt_v = |v: f32| match dec {
                        0 => format!("{:.0}{unit}", v),
                        1 => format!("{:.1}{unit}", v),
                        2 => format!("{:.2}{unit}", v),
                        _ => format!("{:.3}{unit}", v),
                    };
                    let fmt_d = |v: f32| match dec {
                        0 => format!("{:+.0}{unit}", v),
                        1 => format!("{:+.1}{unit}", v),
                        2 => format!("{:+.2}{unit}", v),
                        _ => format!("{:+.3}{unit}", v),
                    };

                    ui.label(RichText::new(name).bold().color(palette::TEXT_PRIMARY));
                    ui.label(
                        RichText::new(fmt_v(cur_v))
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                    ui.label(RichText::new(fmt_v(cmp_v)).color(palette::TEXT_SECONDARY));
                    ui.label(RichText::new(fmt_d(diff)).bold().color(col));
                    ui.label(
                        RichText::new(
                            rel_pct
                                .map(|p| format!("{:+.1}%", p))
                                .unwrap_or_else(|| "—".to_string()),
                        )
                        .color(col),
                    );
                    ui.end_row();
                }
            });
    });
}

/// 根据 KPI 卡片总数与可用宽度决定每行卡片数，避免窗口化模式下单行挤入过多窄卡导致文字拥挤。
pub(super) fn kpi_ribbon_row_splits(card_count: usize, available_width: f32) -> &'static [usize] {
    match card_count {
        6 => {
            if available_width >= 1140.0 {
                &[6]
            } else if available_width >= 560.0 {
                &[3, 3]
            } else {
                &[2, 2, 2]
            }
        }
        7 => {
            if available_width >= 1320.0 {
                &[7]
            } else if available_width >= 720.0 {
                &[4, 3]
            } else {
                &[3, 2, 2]
            }
        }
        _ => &[],
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_history_top_verdict_banner(
    ui: &mut egui::Ui,
    ins: &crate::gui::local_insights::LocalSessionInsights,
    lang: UiLang,
    single: bool,
    replay: Option<&ReplaySequence>,
    report: &AiCoachSessionReport,
    simple: bool,
    best_highlight: Option<&crate::gui::sector_best::WindowHighlight>,
) -> PageNavActions {
    let mut actions = PageNavActions::default();
    let grade_color = crate::gui::pages::score_accent(ins.overall_score);
    let banner_color = if ins.issues.first().is_some_and(|i| i.severity == "high") {
        palette::AMBER
    } else if !ins.issues.is_empty() {
        palette::accent()
    } else {
        grade_color
    };

    let banner = crate::gui::widgets::show_card(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;

        // 第一行：总评徽章 + 模式胶囊 + 15.5pt 头号结论大标题 + 指标胶囊
        ui.horizontal_wrapped(|ui| {
            crate::gui::widgets::render_mini_pill(
                ui,
                &format!(
                    "{} {} · {}/100",
                    tr(lang, "总评", "Grade"),
                    ins.overall_grade,
                    ins.overall_score
                ),
                grade_color,
            );
            crate::gui::widgets::render_mini_pill(ui, &ins.mode_label, palette::accent());
            if let Some(hl) = best_highlight.filter(|_| single) {
                let badge_txt = match lang {
                    UiLang::Zh => format!("★ 最佳 {}s", hl.window_sec),
                    UiLang::En => format!("★ Best {}s", hl.window_sec),
                };
                crate::gui::widgets::render_mini_pill(ui, &badge_txt, palette::GOLD);
            }

            if let Some(issue) = ins.issues.first() {
                ui.label(
                    RichText::new(format!("▲ {}", issue.title))
                        .size(15.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                crate::gui::widgets::render_mini_pill(ui, &issue.metric, banner_color);
                ui.label(
                    RichText::new(&issue.detail)
                        .size(12.5)
                        .color(palette::TEXT_SECONDARY),
                );
            } else if let Some(hi) = ins.highlights.first() {
                ui.label(
                    RichText::new(format!("◆ {}", hi.title))
                        .size(15.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                crate::gui::widgets::render_mini_pill(ui, &hi.badge, palette::GREEN);
                ui.label(
                    RichText::new(&hi.detail)
                        .size(12.5)
                        .color(palette::TEXT_SECONDARY),
                );
            }
        });

        // 第二行：下局唯一动作重点 + 问题发一键 0.25× 慢放按钮 + 六维评分详情
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("💡 {}", ins.next_session_goal))
                    .size(13.0)
                    .bold()
                    .color(palette::accent()),
            );

            if let Some(hl) = best_highlight.filter(|hl| {
                single
                    && replay
                        .filter(|r| r.is_playable())
                        .is_some_and(|r| {
                            r.window_time_ms(hl.start_sec as u32, hl.end_sec as u32, report)
                                .is_some()
                        })
            }) {
                let lbl = match lang {
                    UiLang::Zh => format!("▶ 0.25× 慢放最佳 {}s", hl.window_sec),
                    UiLang::En => format!("▶ 0.25× Best {}s", hl.window_sec),
                };
                let btn = egui::Button::new(
                    RichText::new(lbl)
                        .size(11.5)
                        .bold()
                        .color(palette::GOLD),
                )
                .fill(palette::tint(palette::GOLD, 30))
                .stroke(Stroke::new(1.0, palette::tint(palette::GOLD, 95)))
                .rounding(Rounding::same(5.0));
                if ui.add(btn).clicked() {
                    actions.jump_to_replay_window = Some((hl.start_sec as u32, hl.end_sec as u32));
                }
            }

            if let Some(issue) = ins.issues.first().filter(|_| single) {
                for &id in issue.example_shots.iter().take(3) {
                    let playable = replay.is_some_and(|s| s.shot_time_ms(id, report).is_some());
                    let label = if playable {
                        tr(lang, "▶ 0.25× 慢放问题枪", "▶ 0.25× Slow-mo")
                    } else if simple {
                        tr(lang, "专业模式 · 查看问题枪", "Pro timeline")
                    } else {
                        tr(lang, "查看问题枪", "Inspect shot")
                    };
                    if ui
                        .button(
                            RichText::new(format!("{label} #{id}"))
                                .size(11.5)
                                .bold()
                                .color(palette::AMBER),
                        )
                        .clicked()
                    {
                        if playable {
                            actions.jump_to_replay_shot = Some(id);
                        } else {
                            actions.jump_to_shot = Some((id, issue.focus_axis));
                        }
                    }
                }
            }
            if ui
                .button(RichText::new(tr(lang, "六维评分详情 →", "Rating details →")).size(11.5).bold())
                .clicked()
            {
                actions.go_rating = true;
            }
        });

        // 第三行：v1.3.4 高阶诊断指标置顶摘要胶囊（旧存档诚实降级展示，不伪造新指标）
        let is_beam = crate::gui::data::is_beam_tick_session(report);
        ui.horizontal_wrapped(|ui| {
            if !is_beam {
                let b = &report.flick_kinetics.miss_timing_breakdown;
                if b.total_misses_analyzed > 0 {
                    crate::gui::widgets::render_mini_pill(
                        ui,
                        &format!(
                            "{}: {} {:.0}% · {} {:.0}% · {} {:.0}%",
                            tr(lang, "空枪死因", "Miss Timing"),
                            tr(lang, "早按抢射", "Early"),
                            b.early_click_pct,
                            tr(lang, "晚按滑过", "Late"),
                            b.late_click_pct,
                            tr(lang, "轨迹偏离", "Off-path"),
                            b.trajectory_miss_pct,
                        ),
                        palette::AMBER,
                    );
                }
                if let Some(g) = report
                    .accuracy_heatmap
                    .fov_zone_grid
                    .as_ref()
                    .filter(|g| g.cells.len() == 15)
                {
                    if g.center_ttfm_ms > 0.0 && g.peripheral_ttfm_ms > 0.0 {
                        let diff = g.peripheral_ttfm_ms - g.center_ttfm_ms;
                        crate::gui::widgets::render_mini_pill(
                            ui,
                            &format!(
                                "{}: {:.0}ms vs {:.0}ms ({:+.0}ms)",
                                tr(lang, "视野中央 vs 外缘初动", "FOV Center vs Edge TTFM"),
                                g.center_ttfm_ms,
                                g.peripheral_ttfm_ms,
                                diff
                            ),
                            if diff >= 35.0 {
                                palette::AMBER
                            } else {
                                palette::TEAL
                            },
                        );
                    }
                }
                if let Some(sens) = report
                    .session_meta
                    .sensitivity
                    .as_ref()
                    .filter(|s| s.sensor_angle_sample_count >= 6)
                {
                    let grip_txt = if sens.wrist_arc_suspected {
                        tr(lang, "握鼠轨迹: 手腕画弧", "Grip: Wrist Arc").to_string()
                    } else if sens.empirical_sensor_angle_deg.abs() >= 1.8 {
                        format!(
                            "{}: {:+.1}° ({}: {:+.1}°)",
                            tr(lang, "握鼠偏角", "Grip Tilt"),
                            sens.empirical_sensor_angle_deg,
                            tr(lang, "建议驱动补偿", "Driver Offset"),
                            -sens.empirical_sensor_angle_deg
                        )
                    } else {
                        tr(lang, "握鼠偏角: 端正 (<1.8°)", "Grip Tilt: Neutral").to_string()
                    };
                    crate::gui::widgets::render_mini_pill(ui, &grip_txt, palette::accent());
                }
            } else if report.tracking_analysis.applicable {
                let t = &report.tracking_analysis;
                if t.core_tracking_pct + t.edge_tracking_pct > 0.0 {
                    crate::gui::widgets::render_mini_pill(
                        ui,
                        &format!(
                            "{}: {:.1}% / {}: {:.1}%",
                            tr(lang, "靶心锁定", "Core Hold"),
                            t.core_tracking_pct,
                            tr(lang, "靶边擦边", "Edge Hold"),
                            t.edge_tracking_pct
                        ),
                        palette::GREEN,
                    );
                    if t.reacquisition_count > 0 {
                        let mut recovery = format!("{}: {:.0}ms", tr(lang, "脱靶追回", "Recovery"), t.avg_reacquisition_ms);
                        if t.exits_by_position && t.exit_count > 0 {
                            recovery.push_str(&format!(" ({} {:.0}% / {} {:.0}%)",
                                tr(lang, "超前滑出", "Lead"), t.leading_exit_pct,
                                tr(lang, "掉队", "Lag"), t.lagging_exit_pct));
                        }
                        crate::gui::widgets::render_mini_pill(
                            ui,
                            &recovery,
                            if t.avg_reacquisition_ms >= 250.0 {
                                palette::AMBER
                            } else {
                                palette::TEAL
                            },
                        );
                    }
                    if t.reversal_count > 0 {
                        crate::gui::widgets::render_mini_pill(
                            ui,
                            &format!(
                                "{}: {:.0}%",
                                tr(lang, "折返预判抢拉率", "Early Turn Guess"),
                                t.anticipation_reversal_pct
                            ),
                            if t.anticipation_reversal_pct >= 25.0 {
                                palette::AMBER
                            } else {
                                palette::accent()
                            },
                        );
                    }
                } else if t.time_on_target_pct > 0.0 {
                    crate::gui::widgets::render_mini_pill(
                        ui,
                        &format!(
                            "{}: {:.1}%",
                            tr(lang, "在靶率", "On-Target"),
                            t.time_on_target_pct
                        ),
                        palette::GREEN,
                    );
                    if crate::gui::data::has_tracking_gain(t) {
                        crate::gui::widgets::render_mini_pill(
                            ui,
                            &format!(
                                "{}: {:.2}",
                                tr(lang, "速度增益", "Vel Gain"),
                                t.velocity_gain_mean
                            ),
                            palette::TEAL,
                        );
                    }
                    crate::gui::widgets::render_mini_pill(
                        ui,
                        tr(
                            lang,
                            "旧版存档 · 需 v1.3.4 新局采集靶心/重捕明细",
                            "Legacy save · v1.3.4 run needed for core/recovery",
                        ),
                        palette::TEXT_MUTED,
                    );
                }
            }
        });
    });
    crate::gui::widgets::paint_left_accent_bar(ui, banner.rect, banner_color);
    ui.add_space(8.0);
    actions
}

/// 仅对单局视图检查逐帧数据完整性；`1D/7D/30D/AllTime` 聚合视图已把回填局与无 `.perf` 局的
/// 官方计数合并到同一份报告，`official_shots_fired != telemetry_shots_fired` 属于正常聚合口径，
/// 不能因此屏蔽综合评级或弹出「本局帧数据不完整」。
#[inline]
pub(crate) fn is_single_run_incomplete(is_aggregated: bool, report: &AiCoachSessionReport) -> bool {
    !is_aggregated && report.session_meta.integrity_check.incomplete_frames()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_global_kpi_ribbon(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    replay: Option<&ReplaySequence>,
    lang: UiLang,
    agg_opt: Option<&AggregatedSessionView>,
    (compare_report, compare_replay): (Option<&AiCoachSessionReport>, Option<&ReplaySequence>),
    collapse_secondary: bool,
    celebration: Option<(&crate::gui::celebration::CelebrationFrame, f64)>,
) {
    let mode = kpi_metric_mode(report);
    let ic = &report.session_meta.integrity_check;
    let sum = &report.overall_summary;
    let fk = &report.flick_kinetics;
    let ilc = &fk.initial_landing_classification_pct;
    let sw = &report.target_switching;
    let sm = &report.smoothness_and_mechanics;
    let tr_data = &report.tracking_analysis;

    // 1. Official Score / Avg Score
    let (score_title, score_sub) = if let Some(agg) = agg_opt {
        (
            tr(lang, "平均分数 (Avg Score)", "Avg Score"),
            if lang == UiLang::Zh {
                format!(
                    "{} 局 · PB {:.1} · 总击杀 {}",
                    agg.run_count, agg.best_score, sum.kills_total
                )
            } else {
                format!(
                    "{} runs · PB {:.1} · Kills {}",
                    agg.run_count, agg.best_score, sum.kills_total
                )
            },
        )
    } else {
        (
            tr(lang, "官方分数 (Score)", "Official Score"),
            if lang == UiLang::Zh {
                format!(
                    "Kills: {}  •  官方命中 {}/{}",
                    sum.kills_total, ic.official_shots_hit, ic.official_shots_fired
                )
            } else {
                format!(
                    "Kills: {}  •  Hits {}/{}",
                    sum.kills_total, ic.official_shots_hit, ic.official_shots_fired
                )
            },
        )
    };
    let cmp_delta_1 = compare_report.map(|cmp| {
        format_kpi_compare_delta(
            lang,
            ic.official_score,
            cmp.session_meta.integrity_check.official_score,
            "",
            Some(true),
            1,
        )
    });
    let card1 = (
        score_title,
        format!("{:.1}", ic.official_score),
        score_sub,
        palette::GOLD,
        cmp_delta_1,
        None,
    );

    // 2. Accuracy
    let acc_color = if sum.accuracy_pct >= 85.0 {
        palette::GREEN
    } else if sum.accuracy_pct >= 65.0 {
        palette::accent()
    } else {
        palette::AMBER
    };
    let acc_sub = if let Some(agg) = agg_opt.filter(|agg| agg.accuracy_shots > 0) {
        format!(
            "{} {}/{}",
            tr(lang, "累计命中", "Total Hits"),
            agg.accuracy_hits,
            agg.accuracy_shots
        )
    } else if is_beam_batched_session(report)
        && ic.telemetry_shots_fired < ic.official_shots_fired / 2
    {
        format!(
            "{} {}/{} (~50Hz)",
            tr(lang, "光束批采样", "Beam Batch"),
            ic.telemetry_shots_hit,
            ic.telemetry_shots_fired
        )
    } else {
        format!(
            "{} {}/{}",
            tr(lang, "遥测", "Telemetry"),
            ic.telemetry_shots_hit,
            ic.telemetry_shots_fired
        )
    };
    let cmp_delta_2 = compare_report.map(|cmp| {
        format_kpi_compare_delta(
            lang,
            sum.accuracy_pct,
            cmp.overall_summary.accuracy_pct,
            "%",
            Some(true),
            1,
        )
    });
    let card2 = (
        tr(lang, "命中率 (Accuracy)", "Accuracy"),
        format!("{:.1}%", sum.accuracy_pct),
        acc_sub,
        acc_color,
        cmp_delta_2,
        None,
    );

    // 3. 跟枪项目展示「最长不脱靶时间」，其他项目展示 TTK (Avg / Med / P90)
    let card3 = if mode == KpiMetricMode::BeamTracking {
        let cur_streak = crate::gui::data::resolve_max_on_target_streak_ms(report, replay);
        let cmp_streak = compare_report.and_then(|cmp| {
            crate::gui::data::resolve_max_on_target_streak_ms(cmp, compare_replay)
        });
        let streak_head = cur_streak
            .map(crate::gui::data::format_streak_duration)
            .unwrap_or_else(|| "—".to_string());
        let streak_sub = if cur_streak.is_some() {
            tr(lang, "单次连续锁靶最久时长", "Longest continuous lock").to_string()
        } else {
            tr(lang, "旧存档无连续在靶数据", "No streak data (legacy)").to_string()
        };
        let cmp_delta_3 = match (cur_streak, cmp_streak) {
            (Some(c), Some(b)) => Some(format_kpi_compare_delta(
                lang,
                c / 1000.0,
                b / 1000.0,
                " s",
                Some(true),
                2,
            )),
            _ => None,
        };
        (
            tr(lang, "最长不脱靶时间", "Max On-Target Streak"),
            streak_head,
            streak_sub,
            palette::accent(),
            cmp_delta_3,
            Some(crate::gui::glossary::texts::MAX_ON_TARGET_STREAK),
        )
    } else {
        let ttk_valid = ttk_sample_valid(sum.avg_ttk_ms, sum.kills_total);
        let ttk_head = if ttk_valid {
            format!("{:.0} ms", sum.avg_ttk_ms)
        } else {
            "—".to_string()
        };
        let ttk_sub = if ttk_valid {
            format!(
                "Med {:.0}  •  P90 {:.0} ms",
                sum.median_ttk_ms, sum.p90_ttk_ms
            )
        } else if lang == UiLang::Zh {
            format!("{} 击杀 · 无 TTK 样本", sum.kills_total)
        } else {
            format!("{} kills · No TTK", sum.kills_total)
        };
        let cmp_delta_3 = compare_report.and_then(|cmp| {
            if ttk_valid
                && ttk_sample_valid(
                    cmp.overall_summary.avg_ttk_ms,
                    cmp.overall_summary.kills_total,
                )
            {
                Some(format_kpi_compare_delta(
                    lang,
                    sum.avg_ttk_ms,
                    cmp.overall_summary.avg_ttk_ms,
                    " ms",
                    Some(false),
                    0,
                ))
            } else {
                None
            }
        });
        (
            "TTK (Avg / Med / P90)",
            ttk_head,
            ttk_sub,
            palette::accent(),
            cmp_delta_3,
            Some(crate::gui::glossary::texts::TTK_FUNNEL),
        )
    };

    // 4 ~ 6 按会话口径分流（连续跟靶删除「转火路径效率」，共 6 张核心卡）
    let mid_cards = match mode {
        KpiMetricMode::Click => {
            let ont_color = if ilc.on_target_initial >= 55.0 {
                palette::GREEN
            } else if ilc.on_target_initial >= 35.0 {
                palette::AMBER
            } else {
                palette::RED
            };
            let cmp_d4 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    ilc.on_target_initial,
                    cmp.flick_kinetics
                        .initial_landing_classification_pct
                        .on_target_initial,
                    "%",
                    Some(true),
                    1,
                )
            });
            let c4 = (
                tr(lang, "首发落点在靶 (On-Target)", "Initial On-Target"),
                format!("{:.1}%", ilc.on_target_initial),
                format!(
                    "{} {:.1}%  •  {} {:.1}%",
                    tr(lang, "过冲", "Over"),
                    ilc.overshoot,
                    tr(lang, "不足", "Under"),
                    ilc.undershoot
                ),
                if ilc.overshoot > 30.0 {
                    palette::AMBER
                } else {
                    ont_color
                },
                cmp_d4,
                Some(crate::gui::glossary::texts::INITIAL_ACQUISITION),
            );

            let eff_pct = sw.avg_path_efficiency_ratio * 100.0;
            let cmp_d5 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    eff_pct,
                    cmp.target_switching.avg_path_efficiency_ratio * 100.0,
                    "%",
                    Some(true),
                    1,
                )
            });
            let c5 = (
                tr(lang, "转火路径效率", "Switch Path Eff"),
                format!("{:.1}%", eff_pct),
                format!(
                    "{} {:.0} ms",
                    tr(lang, "停火迟滞", "Stop Delay"),
                    sw.avg_overkill_stop_delay_ms
                ),
                if sw.avg_overkill_stop_delay_ms > 60.0 {
                    palette::AMBER
                } else {
                    palette::TEXT_SECONDARY
                },
                cmp_d5,
                Some(crate::gui::glossary::texts::PATH_EFFICIENCY),
            );

            let click_misses = sm.click_disturbance.click_tension_induced_misses_count;
            let mech_color = if sm.high_freq_tremor_8_25hz_power_ratio > 0.18 || click_misses >= 5 {
                palette::RED
            } else if click_misses >= 2 || sm.click_disturbance.avg_pre_click_12ms_drift_norm > 0.15
            {
                palette::AMBER
            } else {
                palette::TEAL
            };
            let cmp_d6 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    sm.log_dimensionless_jerk_avg,
                    cmp.smoothness_and_mechanics.log_dimensionless_jerk_avg,
                    "",
                    Some(true),
                    2,
                )
            });
            let c6 = (
                tr(lang, "平滑度 (LDLJ)", "Smoothness (LDLJ)"),
                format!("{:.2}", sm.log_dimensionless_jerk_avg),
                format!(
                    "{} {}",
                    tr(lang, "点击牵拉空枪", "Pull Misses"),
                    click_misses
                ),
                mech_color,
                cmp_d6,
                Some(crate::gui::glossary::texts::JERK),
            );
            vec![c4, c5, c6]
        }
        KpiMetricMode::BeamTracking => {
            let tot_color = if tr_data.time_on_target_pct >= 50.0 {
                palette::GREEN
            } else if tr_data.time_on_target_pct >= 25.0 {
                palette::accent()
            } else {
                palette::AMBER
            };
            let gain_sub = match tr_data.velocity_gain_p25_p75 {
                Some([p25, p75]) => format!(
                    "Gain {:.3}  [{:.2}~{:.2}]",
                    tr_data.velocity_gain_mean, p25, p75
                ),
                None => format!(
                    "{} {}",
                    tr(lang, "速度增益", "Gain"),
                    crate::gui::widgets::tracking_gain_text(tr_data)
                ),
            };
            let cmp_d4 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    tr_data.time_on_target_pct,
                    cmp.tracking_analysis.time_on_target_pct,
                    "%",
                    Some(true),
                    1,
                )
            });
            let c4 = (
                tr(lang, "在靶保持率 / 增益", "Time on Target / Gain"),
                format!("{:.1}%", tr_data.time_on_target_pct),
                gain_sub,
                tot_color,
                cmp_d4,
                Some(crate::gui::glossary::texts::TIME_ON_TARGET_AND_GAIN),
            );

            let tremor = sm.high_freq_tremor_8_25hz_power_ratio;
            let mech_color = if tremor > 0.18 {
                palette::RED
            } else if tremor > 0.10 {
                palette::AMBER
            } else {
                palette::TEAL
            };
            let cmp_d6 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    sm.log_dimensionless_jerk_avg,
                    cmp.smoothness_and_mechanics.log_dimensionless_jerk_avg,
                    "",
                    Some(true),
                    2,
                )
            });
            let c6 = (
                tr(lang, "平滑度 (LDLJ)", "Smoothness (LDLJ)"),
                format!("{:.2}", sm.log_dimensionless_jerk_avg),
                format!("{} {:.3}", tr(lang, "8-25Hz 震颤", "Tremor"), tremor),
                mech_color,
                cmp_d6,
                Some(crate::gui::glossary::texts::JERK),
            );
            vec![c4, c6]
        }
        KpiMetricMode::BeamSwitching => {
            let overkill = sw.avg_overkill_stop_delay_ms;
            let ok_color = if overkill <= 60.0 {
                palette::GREEN
            } else if overkill <= 120.0 {
                palette::AMBER
            } else {
                palette::RED
            };
            let cmp_d4 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    overkill,
                    cmp.target_switching.avg_overkill_stop_delay_ms,
                    " ms",
                    Some(false),
                    0,
                )
            });
            let c4 = (
                tr(lang, "过杀停火延迟", "Overkill Stop Delay"),
                format!("{:.0} ms", overkill),
                tr(lang, "击杀后停火切靶耗时", "Post-kill stop delay").to_string(),
                ok_color,
                cmp_d4,
                None,
            );

            let cmp_d5 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    sm.log_dimensionless_jerk_avg,
                    cmp.smoothness_and_mechanics.log_dimensionless_jerk_avg,
                    "",
                    Some(true),
                    2,
                )
            });
            let c5 = (
                tr(lang, "轨迹平滑度 (LDLJ)", "Smoothness (LDLJ)"),
                format!("{:.2}", sm.log_dimensionless_jerk_avg),
                format!(
                    "{} {:.3}",
                    tr(lang, "速度 CV", "Vel CV"),
                    sm.velocity_cv_steady
                ),
                palette::accent(),
                cmp_d5,
                Some(crate::gui::glossary::texts::JERK),
            );

            let tremor = sm.high_freq_tremor_8_25hz_power_ratio;
            let tremor_color = if tremor > 0.18 {
                palette::RED
            } else if tremor > 0.10 {
                palette::AMBER
            } else {
                palette::GREEN
            };
            let cmp_d6 = compare_report.map(|cmp| {
                format_kpi_compare_delta(
                    lang,
                    tremor,
                    cmp.smoothness_and_mechanics
                        .high_freq_tremor_8_25hz_power_ratio,
                    "",
                    Some(false),
                    3,
                )
            });
            let c6 = (
                tr(lang, "8-25Hz 震颤比", "8-25Hz Tremor"),
                format!("{:.3}", tremor),
                if tremor > 0.18 {
                    tr(lang, "⚠ 超过 0.18 预警", "⚠ > 0.18 alert")
                } else {
                    tr(lang, "正常 (≤ 0.18)", "Normal (≤ 0.18)")
                }
                .to_string(),
                tremor_color,
                cmp_d6,
                Some(crate::gui::glossary::texts::TREMOR),
            );
            vec![c4, c5, c6]
        }
    };

    // 7. 准心移动速度（主数字展示平均速度，下方小字展示最高速度）
    let cur_speed = crate::gui::data::resolve_crosshair_angular_speed_deg_s(report, replay);
    let cmp_speed = compare_report.and_then(|cmp| {
        crate::gui::data::resolve_crosshair_angular_speed_deg_s(cmp, compare_replay)
    });
    let (speed_head, speed_sub) = match cur_speed {
        Some((avg_deg_s, max_deg_s)) => (
            format!("{:.0} °/s", avg_deg_s),
            format!("{} {:.0} °/s", tr(lang, "最高速度", "Max Speed"), max_deg_s),
        ),
        None => (
            "—".to_string(),
            tr(lang, "最高速度 —", "Max Speed —").to_string(),
        ),
    };
    let cmp_delta_7 = match (cur_speed, cmp_speed) {
        (Some((cur_avg, cur_max)), Some((cmp_avg, cmp_max))) => {
            let d_avg = cur_avg - cmp_avg;
            let d_max = cur_max - cmp_max;
            let txt = if lang == UiLang::Zh {
                format!("对比 均{:+.0} / 峰{:+.0} °/s", d_avg, d_max)
            } else {
                format!("vs Avg{:+.0} / Max{:+.0} °/s", d_avg, d_max)
            };
            Some((txt, palette::chart_secondary()))
        }
        _ => None,
    };
    let card7 = (
        tr(lang, "准心移动速度", "Crosshair Speed"),
        speed_head,
        speed_sub,
        palette::chart_secondary(),
        cmp_delta_7,
        None,
    );

    let mut cards = vec![card1, card2, card3];
    cards.extend(mid_cards);
    cards.push(card7);
    for (_, _, _, color, _, _) in &mut cards {
        if *color != palette::RED && *color != palette::AMBER {
            *color = palette::TEXT_SECONDARY;
        }
    }

    let has_compare_row = compare_report.is_some();
    type KpiRow<'a> = (
        &'a str,
        String,
        String,
        Color32,
        Option<(String, Color32)>,
        Option<&'static str>,
    );
    let render_slice = |ui: &mut egui::Ui, slice: &[KpiRow<'_>], offset: usize| {
        ui.columns(slice.len(), |cols| {
            for (idx, (title, val, sub, color, delta, help)) in slice.iter().enumerate() {
                crate::gui::widgets::render_kpi_card_emphasized(
                    &mut cols[idx],
                    title,
                    (val, sub),
                    *color,
                    delta.as_ref().map(|(s, c)| (s.as_str(), *c)),
                    *help,
                    has_compare_row,
                    celebration.filter(|_| offset + idx == 0 && agg_opt.is_none()),
                );
            }
        });
    };

    let expand_id = ui.make_persistent_id("history_kpi_expand_all_7");
    // 专业模式默认展开全部运动学指标；仅简洁模式提供「展开其余指标」折叠开关。
    let mut show_all_kpis = ui.data(|d| d.get_temp::<bool>(expand_id).unwrap_or(false));
    let visible_cards = if !collapse_secondary
        || show_all_kpis
        || has_compare_row
        || cards.len() <= 4
    {
        &cards[..]
    } else {
        &cards[..4]
    };

    let splits = if visible_cards.len() == 7 && ui.available_width() < 520. {
        &[2, 2, 2, 1][..]
    } else if visible_cards.len() == 4 {
        if ui.available_width() >= 680.0 {
            &[4][..]
        } else {
            &[2, 2][..]
        }
    } else {
        kpi_ribbon_row_splits(visible_cards.len(), ui.available_width())
    };
    if ui.available_width() < 330. {
        for (idx, card) in visible_cards.iter().enumerate() {
            render_slice(ui, std::slice::from_ref(card), idx);
        }
    } else if splits.is_empty() {
        if !visible_cards.is_empty() {
            render_slice(ui, visible_cards, 0);
        }
    } else {
        let mut offset = 0usize;
        for (row_idx, &count) in splits.iter().enumerate() {
            if row_idx > 0 {
                ui.add_space(8.0);
            }
            let end = (offset + count).min(visible_cards.len());
            if offset < end {
                render_slice(ui, &visible_cards[offset..end], offset);
            }
            offset = end;
        }
    }
    if collapse_secondary && !has_compare_row && cards.len() > 4 {
        let hidden_cnt = cards.len() - 4;
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let toggle_txt = if show_all_kpis {
                tr(
                    lang,
                    "▼ 收起次要运动学卡片（仅保留 4 项核心指标）",
                    "▼ Collapse secondary KPI cards (keep 4 core metrics)",
                )
                .to_string()
            } else {
                match lang {
                    UiLang::Zh => format!("▶ 展开其余 {hidden_cnt} 项运动学指标（平滑度 / 准心移速等）"),
                    UiLang::En => format!("▶ Show {hidden_cnt} more kinematics KPIs"),
                }
            };
            if ui.small_button(toggle_txt).clicked() {
                show_all_kpis = !show_all_kpis;
            }
        });
        ui.data_mut(|d| d.insert_temp(expand_id, show_all_kpis));
    }
}
