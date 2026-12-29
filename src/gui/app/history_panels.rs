use super::*;

pub(super) fn render_tab_bar(
    ui: &mut egui::Ui,
    active_tab: &mut ActiveTabId,
    tabs: &[(ActiveTabId, &str)],
    report: &AiCoachSessionReport,
    agg: Option<&AggregatedSessionView>,
    replay: Option<&ReplaySequence>,
    lang: UiLang,
) {
    let misses = if kpi_metric_mode(report) != KpiMetricMode::Click {
        None // 光束连续采样次数不能当作离散空枪数。
    } else if let Some(a) = agg {
        a.accuracy_shots.checked_sub(a.accuracy_hits)
    } else {
        crate::gui::review_charts::recorded_misses(report)
    };
    let replay_badge = replay.filter(|seq| agg.is_none() && seq.is_playable()).and_then(|seq| {
        // 与 FPV 画布一致，必须至少有一帧存活目标能匹配几何元数据。
        let id = ui.id().with("history_replay_capability");
        let cached = ui.data(|d| d.get_temp::<(u64, bool)>(id));
        let spatial = match cached {
            Some((key, spatial)) if key == seq.sequence_id => spatial,
            _ => {
                let spatial = !seq.catalog.is_empty() && seq.frames.iter().any(|frame| {
                    frame.targets.iter().any(|(uid, _)| seq.target_meta(*uid).is_some())
                });
                ui.data_mut(|d| d.insert_temp(id, (seq.sequence_id, spatial)));
                spatial
            }
        };
        if spatial { Some("3D") } else { (seq.trace_2d.len() >= 2).then_some("2D") }
    });
    let items: Vec<_> = tabs.iter().map(|&(tab, title)| {
        let badge = match tab {
            ActiveTabId::Heatmap => misses
                .filter(|&count| count > 0)
                .map(|count| format!("{} {count}", tr(lang, "空枪", "Misses"))),
            ActiveTabId::Replay => replay_badge.map(str::to_owned),
            _ => None,
        };
        (tab, title, badge)
    }).collect();
    render_underline_tab_bar(ui, active_tab, &items);
}

pub(super) fn render_collector_status_badge(
    ui: &mut egui::Ui,
    status: &CollectorStatus,
    mem_hz: u32,
    raw_hz: u32,
    lang: UiLang,
    alert: Option<Color32>,
) -> egui::Response {
    let (label, color) = match status {
        CollectorStatus::WaitingForGame => (tr(lang, "等待游戏", "Waiting"), palette::TEXT_MUTED),
        CollectorStatus::IdleInMenu => (tr(lang, "已连接", "Connected"), palette::GREEN),
        CollectorStatus::InChallenge { .. } => (tr(lang, "采集中", "Live"), palette::accent()),
        CollectorStatus::Exporting => (tr(lang, "导出中", "Saving"), palette::AMBER),
    };

    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.), Sense::click());
    let color = alert.unwrap_or(color);
    let t = egui::remap_clamp(rect.width(), 40.0..=130.0, 0.0..=1.0);
    let dot = Pos2::new(rect.left() + 20. - t * 7., rect.center().y);
    ui.painter().rect(
        rect,
        6.,
        if resp.hovered() {
            palette::BG_CARD_ALT
        } else {
            palette::BG_CARD
        },
        Stroke::new(
            1.,
            if resp.hovered() {
                palette::BORDER_STRONG
            } else {
                palette::BORDER_SUBTLE
            },
        ),
    );
    ui.painter().circle_filled(dot, 3.5, color);
    if rect.width() > 104. {
        let mut painter = ui.painter().with_clip_rect(rect);
        painter.multiply_opacity(egui::remap_clamp(rect.width(), 104.0..=148.0, 0.0..=1.0));
        let hz = painter.text(
            Pos2::new(rect.right() - 9., rect.center().y),
            Align2::RIGHT_CENTER,
            format!("{mem_hz}Hz"),
            egui::FontId::monospace(type_scale::FOOTNOTE),
            palette::TEXT_MUTED,
        );
        painter.set_clip_rect(painter.clip_rect().intersect(Rect::from_min_max(
            rect.min,
            Pos2::new(hz.left() - 5., rect.bottom()),
        )));
        painter.text(
            dot + Vec2::new(10., 0.),
            Align2::LEFT_CENTER,
            label,
            egui::FontId::proportional(type_scale::CAPTION),
            palette::TEXT_SECONDARY,
        );
    }
    let hint = if alert.is_some() {
        tr(
            lang,
            "点击前往设置查看诊断",
            "Click for diagnostics in Settings",
        )
    } else {
        tr(lang, "点击预览静默休眠", "Click to preview sleep mode")
    };
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!(
            "{label} · Mem {mem_hz} Hz · Raw Input {raw_hz} Hz\n{hint}"
        ))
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

/// 一行采集摘要，完整的来源、校准和诊断信息按需打开。
///
/// **不得再画项目名**：历史页项目名的唯一入口是 `history_shell::render_scenario_trigger`。
pub(super) struct SessionHeaderView<'a> {
    pub(super) report: &'a AiCoachSessionReport,
    pub(super) agg_opt: Option<&'a AggregatedSessionView>,
    pub(super) run_highlights: Option<&'a crate::gui::sector_best::RunHighlights>,
    pub(super) selected_window_sec: usize,
    pub(super) paired_paused: bool,
}

pub(super) fn render_session_header_bar(
    ui: &mut egui::Ui,
    lang: UiLang,
    open: &mut bool,
    view: SessionHeaderView<'_>,
) {
    let SessionHeaderView { report, agg_opt, run_highlights, selected_window_sec, paired_paused } = view;
    let cur_lang = lang;
    let meta = &report.session_meta;
    let ic = &meta.integrity_check;
    let paused = ic.pause_detected || paired_paused;
    let legacy_paused = paired_paused && !ic.pause_detected;
    let coord = &report.accuracy_heatmap.coordinate_system;
    let is_backfill = is_backfill_coordinate_system(coord);
    let is_synth = is_synthetic_scenario_hash(&meta.scenario_hash);
    let is_beam_batched = is_beam_batched_session(report);
    let is_beam_tick = is_beam_tick_session(report);
    let is_tracking_session = is_continuous_beam_tracking(report);

    let valid = |v: f32, d: usize| {
        if v.is_finite() && v > 0. {
            format!("{v:.d$}")
        } else {
            "—".into()
        }
    };
    let sens = meta.sensitivity.as_ref();
    let calibration = if sens.is_some_and(|v| v.mid_run_changed) {
        tr(lang, "局中变更", "Changed mid-run")
    } else if sens.is_some_and(|v| v.empirical_cm_per_360 > 0.) {
        tr(lang, "已实测", "Measured")
    } else {
        tr(lang, "未实测", "Unmeasured")
    };
    let source = if is_synth {
        tr(lang, "合成数据", "Synthetic")
    } else if is_backfill {
        tr(lang, "RawInput 回填", "RawInput backfill")
    } else if legacy_paused && ic.incomplete_frames() {
        tr(lang, "含暂停 · 旧完整性待复核", "Paused · legacy integrity unverified")
    } else if ic.incomplete_frames() {
        tr(lang, "逐帧数据不完整", "Incomplete frames")
    } else if paused {
        tr(lang, "含暂停 · 不计纪录", "Paused · unranked")
    } else if is_valid_3d_coordinate_system(coord) {
        tr(lang, "3D 遥测", "3D telemetry")
    } else {
        tr(lang, "本地遥测", "Local telemetry")
    };
    let settings = format!(
        "{}  {} · {} DPI · FOV {}°",
        tr(lang, "灵敏度", "Sens"),
        valid(sens.map_or(0., |s| s.horizontal_sens), 3),
        valid(sens.map_or(0., |s| s.dpi as f32), 0),
        valid(meta.fov_horizontal, 1)
    );
    let summary = if let Some(a) = agg_opt {
        format!(
            "{} {} · {} 3D  /  {} ~ {}",
            a.run_count,
            tr(lang, "局聚合", "runs merged"),
            a.valid_3d_runs,
            a.date_start,
            a.date_end
        )
    } else {
        let hz_text = if meta.raw_input_rate_hz.is_finite() && meta.raw_input_rate_hz > 0.0 {
            format!(
                "{} Hz · Raw {} Hz",
                valid(meta.sampling_rate_hz, 0),
                valid(meta.raw_input_rate_hz, 0)
            )
        } else {
            format!("{} Hz", valid(meta.sampling_rate_hz, 0))
        };
        let detail = format!("{source} · {calibration}  /  {hz_text}  /  {settings}");
        if ic.mixed_weapon_mechanism {
            format!("{} · {detail}", crate::gui::data::mixed_mechanism_label(lang))
        } else {
            detail
        }
    };
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(8.), Sense::hover());
        ui.painter().circle_filled(
            r.center(),
            3.,
            if agg_opt.is_some() {
                palette::accent()
            } else if is_synth || is_backfill || paused || ic.incomplete_frames() || !ic.perf_file_matched {
                palette::AMBER
            } else {
                palette::GREEN
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if crate::gui::official_detail::disclosure_button(
                ui,
                tr(lang, "采集详情", "Capture details"),
                false,
            )
            .clicked()
            {
                *open = !*open;
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(&summary)
                            .size(11.5)
                            .color(palette::TEXT_SECONDARY),
                    )
                    .truncate(),
                )
                .on_hover_text(&summary);
            });
        });
    });
    if !*open {
        return;
    }
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        *open = false;
        return;
    }
    egui::Window::new(tr(lang,"采集与校准元数据","Capture & calibration metadata")).id(egui::Id::new("history-capture-metadata"))
        .open(open).collapsible(false).default_width(465.).vscroll(true).show(ui.ctx(),|ui|{
        ui.label(&summary);
        if agg_opt.is_some(){
            ui.weak(tr(lang,"切换到当前对局可查看单局采样率和校准数据。","Select Current Run for its sampling and calibration details."));
            return;
        }
        if let Some(s)=sens{
            ui.label(format!("{} · {} · {} cm/360°",s.sens_scale,s.source,valid(s.cm_per_360,2)));
            ui.label(format!("{} {} cm/360° · R² {}  /  {} {} cm/360° · R² {}",
                tr(lang,"实测水平","Measured yaw"),valid(s.empirical_cm_per_360,2),valid(s.empirical_yaw_r2,3),
                tr(lang,"实测垂直","Measured pitch"),valid(s.empirical_pitch_cm_per_360,2),valid(s.empirical_pitch_r2,3)));
            if s.accel_suspected{ui.colored_label(palette::AMBER,tr(lang,"疑似存在非线性缩放","Possible non-linear scaling"));}
        }
        ui.separator();
        ui.vertical(|ui| {
            ui.horizontal_wrapped(|ui| {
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
                if ic.mixed_weapon_mechanism {
                    render_mini_pill(ui, crate::gui::data::mixed_mechanism_label(cur_lang), palette::AMBER);
                } else if is_tracking_session {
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
                if agg_opt.is_none() && paused {
                    let paused_label = ic.official_pauses.filter(|(n, t)| *n > 0 && t.is_finite() && *t >= 0.0)
                        .map(|(n, t)| match cur_lang {
                            UiLang::Zh => format!("中途暂停 {n} 次 / {t:.1}s"),
                            UiLang::En => format!("Paused {n} / {t:.1}s"),
                        }).unwrap_or_else(|| tr(cur_lang, "本局中途暂停", "Paused run").into());
                    render_mini_pill(ui, &paused_label, palette::AMBER).on_hover_text(tr(
                        cur_lang, "暂停局保留实际成绩和计数，不参与历史纪录、连续时间分析或教练评估。",
                        "Actual score and counts are retained; paused runs are excluded from records, continuous-time analysis and coaching.",
                    ));
                }
                if agg_opt.is_none() && ic.incomplete_frames() && !is_backfill {
                    render_mini_pill(
                        ui,
                        if legacy_paused {
                            tr(cur_lang, "旧版完整性标记未复核", "Legacy integrity flag not rechecked")
                        } else {
                            tr(cur_lang, "逐帧数据不完整（仅保留官方成绩）", "Incomplete Frames (Official Score Only)")
                        },
                        palette::RED,
                    )
                    .on_hover_text(crate::gui::review_charts::describe_incomplete_frame_reason(
                        report, cur_lang,
                    ));
                }
                if agg_opt.is_none() {
                    if let Some(hl) = run_highlights.and_then(|h| h.get(selected_window_sec)) {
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
            let time_span_text = format_timestamp_short(&meta.timestamp_utc);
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
                    "{}  ·  {} {}  ·  v{}", time_span_text, duration_label, duration_text, report.schema_version
                ))
                .size(11.0)
                .color(palette::TEXT_MUTED),
            );
        });
        extra_diagnostics(ui,report,lang);
    });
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

/// 命令栏只读视图；对局范围及选择结果仍由宿主处理。
struct CommandRowView<'a> {
    display: &'a str,
    docked: bool,
    scanning: bool,
    scenario: Option<&'a str>,
    can_compare: bool,
    sessions: &'a [SessionSummaryEntry],
    target: Option<&'a Path>,
    score: Option<f32>,
    current_path: Option<&'a Path>,
}

/// 返回新选择的对比基准，允许显式清空。
fn command_row(
    ui: &mut egui::Ui,
    lang: UiLang,
    state: &mut HistoryShellState,
    scope_value: &mut ScenarioTimeScope,
    view: CommandRowView<'_>,
) -> Option<Option<PathBuf>> {
    let CommandRowView { display, docked, scanning, scenario, can_compare, sessions, target, score, current_path } = view;
    let mut selection = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.;
        let width = ui.available_width();
        let combo = ((width - 135.) * 0.5).clamp(54., if lang == UiLang::Zh { 135. } else { 162. });
        ui.scope(|ui| {
            ui.set_max_width((width - 2. * combo - 56.).max(96.));
            render_scenario_trigger(ui, lang, state, display);
        });
        let (r, _) = ui.allocate_exact_size(Vec2::new(1., 17.), Sense::hover());
        ui.painter().vline(
            r.center().x,
            r.y_range(),
            Stroke::new(1., palette::BORDER_SUBTLE),
        );
        let current = if scenario.is_some() {
            *scope_value
        } else {
            ScenarioTimeScope::CurrentRun
        };
        let scope = if combo >= 125. {
            format!(
                "{}  {}",
                tr(lang, "范围", "Scope"),
                current.label_i18n(lang)
            )
        } else {
            current.label_i18n(lang).to_string()
        };
        ui.add_enabled_ui(scenario.is_some(), |ui| {
            egui::ComboBox::from_id_source("history-scope")
                .width(combo)
                .truncate()
                .selected_text(RichText::new(scope).size(12.))
                .show_ui(ui, |ui| {
                    for option in ScenarioTimeScope::ALL {
                        ui.selectable_value(scope_value, option, option.label_i18n(lang));
                    }
                })
                .response
                .on_hover_text(tr(lang, "数据范围", "Data scope"));
        });
        ui.add_enabled_ui(can_compare, |ui| {
            let pb = scenario
                .and_then(|name| crate::gui::data::find_same_scenario_pb_entry(sessions, name));
            let name = if target.is_none() {
                tr(lang, "无", "None").to_string()
            } else if pb.is_some_and(|v| Some(v.path.as_path()) == target) {
                "★ PB".to_owned()
            } else {
                score.map_or_else(|| "—".into(), |v| format!("{v:.1}"))
            };
            let text = if combo >= 125. {
                format!("{}  {name}", tr(lang, "对比", "Compare"))
            } else {
                name
            };
            egui::ComboBox::from_id_source("history_same_scenario_compare_pick")
                .width(combo)
                .truncate()
                .selected_text(RichText::new(text).size(12.))
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(target.is_none(), tr(lang, "无", "None"))
                        .clicked()
                    {
                        selection = Some(None);
                    }
                    if let Some(pb) = pb {
                        if ui
                            .selectable_label(
                                Some(pb.path.as_path()) == target,
                                RichText::new(format!("★ PB   {:.1}", pb.official_score))
                                    .color(palette::GOLD),
                            )
                            .clicked()
                        {
                            selection = Some(Some(pb.path.clone()));
                        }
                    }
                    ui.separator();
                    ui.weak(tr(lang, "同项目对局", "Same scenario"));
                    for ent in crate::gui::data::collect_same_scenario_comparison_candidates(
                        sessions,
                        scenario.unwrap_or_default(),
                    ) {
                        let tag = if current_path == Some(ent.path.as_path()) {
                            tr(lang, " · 当前", " · Current")
                        } else {
                            ""
                        };
                        let label = format!(
                            "{} · {} · {:.1}%{tag}",
                            ent.date_label,
                            if ent.score_known { format!("{:.1}", ent.official_score) } else { "—".into() },
                            ent.accuracy_pct
                        );
                        if ui
                            .selectable_label(Some(ent.path.as_path()) == target, label)
                            .clicked()
                        {
                            selection = Some(Some(ent.path.clone()));
                        }
                    }
                })
                .response
                .on_hover_text(tr(lang, "选择对比基准", "Select baseline"));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            crate::gui::history_shell::drawer_toggle(ui, lang, state, docked);
            if scanning && ui.available_width() > 130. {
                ui.weak(tr(lang, "扫描官方记录…", "Scanning…"));
            }
        });
    });
    selection
}

impl KovaaksCoachApp {
    pub(super) fn history_commands(
        &mut self,
        ui: &mut egui::Ui,
        display: &str,
        docked: bool,
        can_compare: bool,
        requested_session: &mut Option<PathBuf>,
    ) {
        let lang = self.lang;
        let scenario = self
            .current_report
            .as_ref()
            .map(|r| r.session_meta.scenario_name.clone());
        let previous = self.time_scope;
        let mut dirty = false;
        let selection = command_row(
            ui,
            lang,
            &mut self.history_shell,
            &mut self.time_scope,
            CommandRowView {
                display,
                docked,
                scanning: self.official_history.is_scanning(),
                scenario: scenario.as_deref(),
                can_compare,
                sessions: &self.sessions,
                target: self.compare_session_path.as_deref(),
                score: self.compare_report.as_ref().and_then(|c| crate::gui::data::measured_score(&c.session_meta.integrity_check)),
                current_path: self.selected_session_path.as_deref(),
            },
        );
        if !can_compare || selection == Some(None) {
            self.clear_compare_session();
            self.show_compare_detail_table = false;
        }
        if let Some(Some(p)) = selection {
            self.load_compare_session(&p);
        }
        if let Some(name) = scenario {
            if self.time_scope == ScenarioTimeScope::CustomDateRange {
                if previous != self.time_scope
                    && self.custom_date_start.is_empty()
                    && self.custom_date_end.is_empty()
                {
                    self.init_custom_date_bounds_for_scenario(&name);
                }
                let dates = collect_available_dates(&self.sessions);
                ui.horizontal_wrapped(|ui| {
                    for (i, date) in [&mut self.custom_date_start, &mut self.custom_date_end]
                        .into_iter()
                        .enumerate()
                    {
                        if i == 1 {
                            ui.weak("~");
                        }
                        dirty |= ui
                            .add(
                                egui::TextEdit::singleline(date)
                                    .desired_width(94.)
                                    .hint_text("YYYY-MM-DD"),
                            )
                            .changed();
                        if !dates.is_empty() {
                            egui::ComboBox::from_id_source(("history-date", i))
                                .width(30.)
                                .selected_text("")
                                .show_ui(ui, |ui| {
                                    for (day, count) in &dates {
                                        dirty |= ui
                                            .selectable_value(
                                                date,
                                                day.clone(),
                                                format!("{day} ({count})"),
                                            )
                                            .changed();
                                    }
                                });
                        }
                    }
                });
            }
        }
        if let Some(path) = self.compare_session_path.as_ref() {
            ui.horizontal_wrapped(|ui| {
                if let Some(c) = &self.compare_report {
                    ui.weak(format!(
                        "{} · {}",
                        format_timestamp_short(&c.session_meta.timestamp_utc),
                        crate::gui::data::measured_score(&c.session_meta.integrity_check)
                            .map_or_else(|| "—".into(), |v| format!("{v:.1}"))
                    ));
                }
                let label = if self.show_compare_detail_table {
                    tr(lang, "收起全维对比", "Hide comparison")
                } else {
                    tr(lang, "展开全维对比", "Full comparison")
                };
                if ui.small_button(label).clicked() {
                    self.show_compare_detail_table = !self.show_compare_detail_table;
                    if self.show_compare_detail_table && self.active_tab == ActiveTabId::Replay {
                        self.replay_compact_header_override = Some(false);
                    }
                }
                if self
                    .current_replay
                    .as_ref()
                    .is_some_and(|v| v.is_playable())
                    && self
                        .compare_replay
                        .as_ref()
                        .is_some_and(|v| v.is_playable())
                    && ui
                        .small_button(tr(lang, "双局同步回放", "Sync replays"))
                        .clicked()
                {
                    self.time_scope = ScenarioTimeScope::CurrentRun;
                    self.active_tab = ActiveTabId::Replay;
                    self.tab_replay.compare_sync_enabled = true;
                }
                if self.selected_session_path.as_ref() != Some(path)
                    && ui
                        .small_button(tr(lang, "跳转至对比局", "Open baseline"))
                        .clicked()
                {
                    *requested_session = Some(path.clone());
                }
            });
        }
        if previous != self.time_scope || dirty {
            self.aggregated_cache_key = None;
            self.ensure_aggregated_view();
            self.history_shell.focused_sector = None;
            self.history_shell.curve_popover_open = false;
        }
        let (_, line) = ui.allocate_space(Vec2::new(ui.available_width(), 1.));
        ui.painter().hline(
            line.x_range(),
            line.center().y,
            Stroke::new(1., palette::BORDER_SUBTLE),
        );
    }
}

/// 历史舞台只读资料，不包含设置写盘或选择修改权限。
pub(super) struct HistoryStageView<'a> {
    pub(super) rows: &'a [HistoryRunRow],
    pub(super) scenario: &'a str,
    pub(super) pb: &'a crate::gui::official_history::DualPbSummary,
    pub(super) row: Option<&'a HistoryRunRow>,
    pub(super) highlights: Option<&'a crate::gui::sector_best::RunHighlights>,
    pub(super) has_review: bool,
}

pub(super) fn history_stage(
    ui: &mut egui::Ui,
    lang: UiLang,
    state: &mut HistoryShellState,
    action: &mut Option<HistoryShellAction>,
    view: HistoryStageView<'_>,
    draw: impl FnOnce(
        &mut egui::Ui,
        &HistoryRunRow,
        &mut crate::gui::official_detail::PerfCurveUiState,
        &mut Option<usize>,
    ) -> crate::gui::official_detail::PerfCurveAction,
) -> crate::gui::official_detail::PerfCurveAction {
    let HistoryStageView { rows, scenario, pb, row, highlights, has_review } = view;
    use crate::gui::{
        history_shell::HistoryStageMode::*, official_detail::*, settings::ScoreCurveMode,
    };
    let mut result = PerfCurveAction::default();
    let old = state.perf_curve.clone();
    let previous = state.stage_mode;
    if row.is_none() {
        state.stage_mode = Trend;
    }
    if state.stage_mode == Trend && ui.available_width() < 560.0 {
        state.curve_popover_open = false;
        if row.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6., 4.);
                render_segmented_pill_bar(
                    ui,
                    &mut state.stage_mode,
                    &[
                        (Intra, tr(lang, "本局走势", "In-run")),
                        (Trend, tr(lang, "同项目历史趋势", "Scenario trend")),
                        (Dual, tr(lang, "双图并排", "Side by side")),
                    ],
                );
            });
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6., 4.);
            render_history_top_controls(ui, lang, state, false, false);
            let s = &mut state.perf_curve;
            if ui
                .small_button(if s.collapsed {
                    tr(lang, "展开", "Expand")
                } else {
                    tr(lang, "收起", "Collapse")
                })
                .clicked()
            {
                s.collapsed = !s.collapsed;
                s.chip_hover_sec = None;
            }
        });
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6., 4.);
            if row.is_some() {
                render_segmented_pill_bar(
                    ui,
                    &mut state.stage_mode,
                    &[
                        (Intra, tr(lang, "本局走势", "In-run")),
                        (Trend, tr(lang, "同项目历史趋势", "Scenario trend")),
                        (Dual, tr(lang, "双图并排", "Side by side")),
                    ],
                );
            }
            if state.stage_mode == Trend {
                state.curve_popover_open = false;
                render_history_top_controls(ui, lang, state, false, false);
            } else {
                render_segmented_pill_bar(
                    ui,
                    &mut state.perf_curve.mode,
                    &[
                        (ScoreCurveMode::Record, tr(lang, "纪录模式", "Record")),
                        (
                            ScoreCurveMode::Performance,
                            tr(lang, "表现模式", "Performance"),
                        ),
                    ],
                );
            }
            let buttons = |ui: &mut egui::Ui| {
                let s = &mut state.perf_curve;
                if ui
                    .small_button(if s.collapsed {
                        tr(lang, "展开", "Expand")
                    } else {
                        tr(lang, "收起", "Collapse")
                    })
                    .clicked()
                {
                    s.collapsed = !s.collapsed;
                    state.curve_popover_open = false;
                    s.chip_hover_sec = None;
                }
                if let Some(row) = row.filter(|_| state.stage_mode != Trend) {
                    curve_options(
                        ui,
                        lang,
                        row,
                        s,
                        &mut state.curve_popover_open,
                        highlights,
                        has_review,
                    );
                }
            };
            let right = if state.stage_mode == Trend {
                74.
            } else if lang == UiLang::Zh {
                152.
            } else {
                218.
            };
            if ui.available_size_before_wrap().x < right {
                ui.end_row();
            }
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_size_before_wrap().x.max(1.), 28.),
                Layout::right_to_left(Align::Center),
                buttons,
            );
        });
    }
    if !state.perf_curve.collapsed {
        let mut trend = |ui: &mut egui::Ui, state: &HistoryShellState| {
            render_history_trend_strip(ui, lang, rows, scenario, pb, state, action)
        };
        match (state.stage_mode, row) {
            (Trend, _) | (_, None) => trend(ui, state),
            (Intra, Some(r)) => {
                result = draw(ui, r, &mut state.perf_curve, &mut state.focused_sector)
            }
            (Dual, Some(r)) => {
                let w = ui.available_width();
                if w >= 820. {
                    ui.horizontal_top(|ui| {
                        let inner = w - ui.spacing().item_spacing.x;
                        let layout = Layout::top_down(Align::Min);
                        ui.allocate_ui_with_layout(
                            Vec2::new(inner * 1.22 / 2.22, 0.),
                            layout,
                            |ui| {
                                result =
                                    draw(ui, r, &mut state.perf_curve, &mut state.focused_sector);
                            },
                        );
                        ui.allocate_ui_with_layout(Vec2::new(inner / 2.22, 0.), layout, |ui| {
                            trend(ui, state)
                        });
                    });
                } else {
                    result = draw(ui, r, &mut state.perf_curve, &mut state.focused_sector);
                    trend(ui, state);
                }
            }
        }
    }
    if row.is_none() {
        state.stage_mode = previous;
    }
    result.window_changed = old.window_sec != state.perf_curve.window_sec;
    result.settings_changed |= old.mode != state.perf_curve.mode
        || old.collapsed != state.perf_curve.collapsed
        || old.extra != state.perf_curve.extra
        || old.show_best != state.perf_curve.show_best
        || old.show_acc != state.perf_curve.show_acc
        || old.show_cumulative_acc != state.perf_curve.show_cumulative_acc;
    result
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
        let cur_streak = crate::gui::data::resolve_max_on_target_streak_ms(cur_report, cur_replay);
        let cmp_streak = crate::gui::data::resolve_max_on_target_streak_ms(cmp_report, cmp_replay);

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
                crate::gui::data::measured_score(&cur_report.session_meta.integrity_check).is_some()
                    && crate::gui::data::measured_score(&cmp_report.session_meta.integrity_check).is_some(),
            ),
            (
                tr(lang, "命中率 (Accuracy)", "Accuracy"),
                cur_report.overall_summary.accuracy_pct,
                cmp_report.overall_summary.accuracy_pct,
                "%",
                1,
                Some(true),
                kpi_metric_mode(cur_report) == kpi_metric_mode(cmp_report)
                    && crate::gui::data::evidenced_accuracy(cur_report).is_some()
                    && crate::gui::data::evidenced_accuracy(cmp_report).is_some(),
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
                kpi_metric_mode(cur_report) == KpiMetricMode::Click && kpi_metric_mode(cmp_report) == KpiMetricMode::Click,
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
                kpi_metric_mode(cur_report) == KpiMetricMode::Click && kpi_metric_mode(cmp_report) == KpiMetricMode::Click,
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

        egui::ScrollArea::horizontal()
            .id_source("history-h2h-scroll")
            .show(ui, |ui| {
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
                            ui.label(
                                RichText::new(hdr)
                                    .size(11.5)
                                    .bold()
                                    .color(palette::accent()),
                            );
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
    });
}

/// KPI 右栏每行卡片数：广播结算使用实际右栏宽度，普通英雄卡沿用整体窄窗判定。
pub(super) fn kpi_ribbon_columns(use_f1: bool, available_width: f32, narrow: bool) -> usize {
    if use_f1 {
        if available_width >= 660.0 { 6 } else { 3 }
    } else if narrow {
        2
    } else {
        4
    }
}

fn render_history_top_verdict_banner(
    ui: &mut egui::Ui,
    ins: &crate::gui::local_insights::LocalSessionInsights,
    lang: UiLang,
    single: bool,
    replay: Option<&ReplaySequence>,
    report: &AiCoachSessionReport,
    best: Option<&crate::gui::sector_best::WindowHighlight>,
) -> PageNavActions {
    let mut a = PageNavActions::default();
    let issue = ins.issues.first();
    let summary = if let Some(v) = issue {
        format!("{} · {}", v.title, v.metric)
    } else if let Some(v) = ins.highlights.first() {
        format!("{} · {}", v.title, v.badge)
    } else {
        format!("{} · {}", ins.mode_label, ins.overall_grade)
    };
    let detail = issue
        .map(|v| &v.detail)
        .or_else(|| ins.highlights.first().map(|v| &v.detail));
    let banner = egui::Frame::none()
        .fill(palette::BG_CARD)
        .rounding(5.)
        .inner_margin(Margin::symmetric(9., 6.))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.;
            ui.add(egui::Label::new(RichText::new(&summary).size(12.).bold()).truncate())
                .on_hover_text(format!(
                    "{}\n{}",
                    summary,
                    detail.map_or("", String::as_str)
                ));
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), 20.),
                Layout::right_to_left(Align::Center).with_main_wrap(true),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 4.;
                    if ui.small_button(tr(lang, "评分详情", "Rating")).clicked() {
                        a.go_rating = true;
                    }
                    if let Some((v, &id)) = issue
                        .filter(|_| single)
                        .and_then(|v| Some((v, v.example_shots.first()?)))
                    {
                        if replay.is_some_and(|s| s.shot_time_ms(id, report).is_some())
                            && ui
                                .small_button(tr(lang, "问题枪回放", "Replay shot"))
                                .clicked()
                        {
                            a.jump_to_replay_shot = Some(id);
                        }
                        if ui.small_button(tr(lang, "逐发时序", "Timeline")).clicked() {
                            a.jump_to_shot = Some((id, v.focus_axis));
                        }
                    }
                    if let Some(h) = best.filter(|h| {
                        single
                            && replay.is_some_and(|s| {
                                s.is_playable()
                                    && s.window_time_ms(
                                        h.start_sec as u32,
                                        h.end_sec as u32,
                                        report,
                                    )
                                    .is_some()
                            })
                    }) {
                        if ui
                            .small_button(format!(
                                "{} {}s",
                                tr(lang, "慢放最佳", "Replay best"),
                                h.window_sec
                            ))
                            .clicked()
                        {
                            a.jump_to_replay_window = Some((h.start_sec as u32, h.end_sec as u32));
                        }
                    }
                    if ui.available_size_before_wrap().x > 100. {
                        ui.allocate_ui_with_layout(
                            Vec2::new(ui.available_size_before_wrap().x, 18.),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&ins.next_session_goal)
                                            .size(11.)
                                            .color(palette::TEXT_SECONDARY),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(&ins.next_session_goal);
                            },
                        );
                    }
                },
            );
        })
        .response
        .rect;
    ui.painter().rect_filled(
        Rect::from_min_size(banner.min, Vec2::new(2.5, banner.height())),
        1.,
        palette::accent(),
    );
    a
}

fn extra_diagnostics(ui: &mut egui::Ui, report: &AiCoachSessionReport, lang: UiLang) {
    ui.horizontal_wrapped(|ui| {
        if kpi_metric_mode(report) == KpiMetricMode::Click {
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
                    let mut recovery = format!(
                        "{}: {:.0}ms",
                        tr(lang, "脱靶追回", "Recovery"),
                        t.avg_reacquisition_ms
                    );
                    if t.exits_by_position && t.exit_count > 0 {
                        recovery.push_str(&format!(
                            " ({} {:.0}% / {} {:.0}%)",
                            tr(lang, "超前滑出", "Lead"),
                            t.leading_exit_pct,
                            tr(lang, "掉队", "Lag"),
                            t.lagging_exit_pct
                        ));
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
}

/// 仅对单局视图检查逐帧数据完整性；`1D/7D/30D/AllTime` 聚合视图已把回填局与无 `.perf` 局的
/// 官方计数合并到同一份报告，`official_shots_fired != telemetry_shots_fired` 属于正常聚合口径，
/// 不能因此屏蔽综合评级或弹出「本局帧数据不完整」。
#[inline]
pub(crate) fn is_single_run_incomplete(is_aggregated: bool, report: &AiCoachSessionReport) -> bool {
    !is_aggregated && report.session_meta.integrity_check.frame_analysis_unavailable()
}

struct Readout<'a> {
    title: &'a str,
    value: String,
    sub: String,
    color: Color32,
    delta: Option<(String, Color32)>,
    help: &'a str,
}

fn readout(ui: &mut egui::Ui, v: &Readout<'_>, size: f32, matrix: bool) {
    let width = ui.available_width();
    let top = ui.cursor().top();
    let left = ui.cursor().left();
    let pad = if matrix { 9. } else { 0. };
    egui::Frame::none()
        .inner_margin(Margin {
            left: pad,
            ..Default::default()
        })
        .show(ui, |ui| {
            ui.set_width((width - pad).max(1.));
            ui.spacing_mut().item_spacing.y = 1.;
            let title = if v.help.is_empty() {
                v.title.to_owned()
            } else {
                format!("{} (?)", v.title)
            };
            ui.add(
                egui::Label::new(
                    RichText::new(title)
                        .size(11.)
                        .color(palette::TEXT_SECONDARY),
                )
                .truncate(),
            )
            .on_hover_text(format!("{}\n{}", v.title, v.help));
            let font = crate::gui::theme::semibold_font(ui.ctx(), size);
            let len = ui
                .painter()
                .layout_no_wrap(v.value.clone(), font, v.color)
                .size()
                .x;
            let sz = size * (ui.available_width() / len.max(1.)).clamp(0.5, 1.);
            let h = if matrix { 24. } else { 38. };
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), h),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(&v.value).size(sz).bold().color(v.color))
                            .truncate(),
                    )
                    .on_hover_text(&v.value);
                },
            );
            ui.add(
                egui::Label::new(RichText::new(&v.sub).size(10.5).color(palette::TEXT_MUTED))
                    .truncate(),
            )
            .on_hover_text(&v.sub);
            if let Some((delta, c)) = &v.delta {
                ui.add(egui::Label::new(RichText::new(delta).size(10.5).color(*c)).truncate())
                    .on_hover_text(delta);
            }
        });
    if matrix {
        ui.painter().vline(
            left,
            top..=ui.min_rect().bottom(),
            Stroke::new(1., palette::BORDER_SUBTLE),
        );
    }
}

fn missing_verdict_summary_text(
    ic: &crate::types::IntegrityCheck,
    paired_paused: bool,
    lang: UiLang,
) -> &'static str {
    let paused = ic.pause_detected || paired_paused;
    let legacy_paused = paired_paused && !ic.pause_detected;
    if paused && !ic.incomplete_frames() {
        tr(
            lang,
            "本局中途存在暂停，暂无诊断摘要。",
            "Paused run. No diagnostic summary.",
        )
    } else if legacy_paused && ic.incomplete_frames() {
        tr(
            lang,
            "本局中途存在暂停（旧档完整性待复核），暂无诊断摘要。",
            "Paused run (legacy integrity unverified). No diagnostic summary.",
        )
    } else {
        tr(
            lang,
            "逐帧数据不完整，暂无诊断摘要。",
            "Incomplete frames. No diagnostic summary.",
        )
    }
}

/// 单局及对比 KPI 的只读展示证据；导航意图由 PageNavActions 回传。
pub(super) struct GlobalKpiView<'a> {
    pub(super) report: &'a AiCoachSessionReport,
    pub(super) replay: Option<&'a ReplaySequence>,
    pub(super) agg: Option<&'a AggregatedSessionView>,
    pub(super) cmp: Option<&'a AiCoachSessionReport>,
    pub(super) cmp_replay: Option<&'a ReplaySequence>,
    pub(super) review: Option<&'a crate::gui::score_sectors::Review>,
    pub(super) celebration: Option<&'a crate::gui::celebration::CelebrationFrame>,
    pub(super) insights: Option<&'a crate::gui::local_insights::LocalSessionInsights>,
    pub(super) best: Option<&'a crate::gui::sector_best::WindowHighlight>,
    pub(super) f1: Option<(
        &'a crate::gui::f1_reveal::F1CardMeta<'a>,
        &'a crate::gui::f1_reveal::F1RevealFrame,
    )>,
    pub(super) paired_paused: bool,
}

pub(super) fn render_global_kpi_ribbon(
    ui: &mut egui::Ui,
    lang: UiLang,
    view: GlobalKpiView<'_>,
) -> PageNavActions {
    let GlobalKpiView { report, replay, agg, cmp, cmp_replay, review, celebration, insights, best, f1, paired_paused } = view;
    use crate::gui::{data, glossary::texts, motion, widgets::lerp_color};
    let mut actions = PageNavActions::default();
    let mode = kpi_metric_mode(report);
    let ic = &report.session_meta.integrity_check;
    let paused = paired_paused || ic.pause_detected;
    let sum = &report.overall_summary;
    let theory = review
        .and_then(|r| r.theory_before)
        .filter(|v| v.is_finite());
    let score = agg.map_or_else(|| data::measured_score(ic), |a| (a.scored_runs > 0).then_some(ic.official_score));
    let ratio = theory
        .filter(|t| *t > 0.)
        .zip(score).map(|(t, score)| score as f64 / t)
        .filter(|v| v.is_finite());
    let tween = |name: &str, n: f32| {
        motion::animate_number(
            ui.ctx(),
            egui::Id::new(("history-hero", name)),
            n,
            motion::MotionTokens::NUMBER_TWEEN_SEC,
        )
    };
    let fmt = |v: Option<f32>, digits: usize, unit: &str| {
        v.filter(|n| n.is_finite())
            .map_or_else(|| "—".into(), |n| format!("{n:.digits$}{unit}"))
    };
    let delta = |a: Option<f32>, b: Option<f32>, unit: &str, good: Option<bool>, d: usize| {
        a.zip(b)
            .filter(|(a, b)| a.is_finite() && b.is_finite())
            .map(|(a, b)| format_kpi_compare_delta(lang, a, b, unit, good, d))
    };
    let (hits, shots) = agg.map(|a| (a.accuracy_hits, a.accuracy_shots))
        .or_else(|| data::hit_evidence(ic)).unwrap_or((0, 0));
    let score_cmp = delta(
        score,
        cmp.and_then(|c| data::measured_score(&c.session_meta.integrity_check)),
        "",
        Some(true),
        1,
    );
    let score_sub = if paused {
        tr(lang, "含暂停 · 不计纪录", "Paused · unranked").to_string()
    } else if let Some((s, _)) = &score_cmp {
        s.clone()
    } else if let Some(a) = agg.filter(|_| score.is_some()) {
        format!("{} · PB {:.1}", a.scored_runs, a.best_score)
    } else {
        format!(
            "{} {}",
            tr(lang, "距赛前理论", "vs theory"),
            theory.zip(score).map_or_else(|| "—".into(), |(t, v)| format!("{:+.1}", v as f64 - t))
        )
    };
    let score_color = lerp_color(
        palette::GOLD,
        palette::RECORD_PURPLE,
        celebration.map_or(0., |v| v.score_purple),
    );
    let primary = Readout {
        title: if agg.is_some() {
            tr(lang, "平均得分", "Avg score")
        } else {
            tr(lang, "实际得分 · Score", "Actual score")
        },
        value: fmt(score.map(|s| tween("score", s)), 1, ""),
        sub: score_sub,
        color: score_color,
        delta: None,
        help: "",
    };
    let acc = (shots > 0 && hits <= shots).then_some(sum.accuracy_pct).filter(|v| (0.0..=100.0).contains(v));
    let accuracy = Readout {
        title: tr(lang, "命中率", "Accuracy"),
        value: fmt(acc.map(|v| tween("acc", v)), 1, "%"),
        color: palette::ACC_CYAN,
        sub: if shots > 0 && mode == KpiMetricMode::Mixed {
            format!("{} {hits} / {shots}", tr(lang, "命中 / 开火计数", "Hit / fire counts"))
        } else if shots > 0 && mode != KpiMetricMode::Click {
            format!("{} {hits} / {shots}", tr(lang, "命中采样", "Hit ticks"))
        } else if shots > 0 && hits <= shots {
            format!(
                "{} {hits} / {} {}",
                tr(lang, "命中", "Hits"),
                tr(lang, "空枪", "Miss"),
                shots - hits
            )
        } else {
            "—".into()
        },
        delta: delta(
            acc,
            cmp.filter(|c| kpi_metric_mode(c) == mode).and_then(data::evidenced_accuracy),
            "%",
            Some(true),
            1,
        ),
        help: "",
    };
    let cmp = cmp.filter(|v| kpi_metric_mode(v) == mode);
    let tracking = mode == KpiMetricMode::BeamTracking;
    let time = |r: &AiCoachSessionReport, p: Option<&ReplaySequence>| {
        if tracking {
            data::resolve_max_on_target_streak_ms(r, p)
        } else {
            let s = &r.overall_summary;
            ttk_sample_valid(s.avg_ttk_ms, s.kills_total).then_some(s.avg_ttk_ms)
        }
    };
    let ms = (!paused).then(|| time(report, replay)).flatten();
    let shown = ms.map(|n| tween(if tracking { "streak" } else { "ttk" }, n));
    let third = Readout {
        title: if tracking {
            tr(lang, "最长不脱靶", "Max streak")
        } else {
            tr(lang, "平均 TTK", "Avg TTK")
        },
        value: if tracking {
            shown.map_or_else(|| "—".into(), data::format_streak_duration)
        } else {
            fmt(shown, 0, " ms")
        },
        sub: if !tracking && ms.is_some() && sum.median_ttk_ms > 0. && sum.p90_ttk_ms > 0. {
            format!("Med {:.0} / P90 {:.0}", sum.median_ttk_ms, sum.p90_ttk_ms)
        } else {
            format!("{} {}", sum.kills_total, tr(lang, "击杀", "kills"))
        },
        color: palette::TEXT_PRIMARY,
        delta: delta(
            ms,
            cmp.and_then(|c| time(c, cmp_replay)),
            " ms",
            Some(tracking),
            0,
        ),
        help: if tracking {
            texts::MAX_ON_TARGET_STREAK
        } else {
            ""
        },
    };
    let progress = ratio.map(|r| tween("theory", r.clamp(0., 1.) as f32));
    let smooth = |r: &AiCoachSessionReport| {
        has_smoothness_metrics(r).then_some(r.smoothness_and_mechanics.log_dimensionless_jerk_avg)
    };
    // Zero is also the export sentinel when no kill sampled a stop delay.
    let delay = |r: &AiCoachSessionReport| {
        let ms = r.target_switching.avg_overkill_stop_delay_ms;
        (r.overall_summary.kills_total > 0 && ms > 0.).then_some(ms)
    };
    let path = |r: &AiCoachSessionReport| {
        let v = r.target_switching.avg_path_efficiency_ratio;
        (v > 0.).then_some(100. * v)
    };
    let on_target = |r: &AiCoachSessionReport| {
        r.tracking_analysis
            .applicable
            .then_some(r.tracking_analysis.time_on_target_pct)
    };
    let sm = &report.smoothness_and_mechanics;
    let (title, value, sub, change, help) = match mode {
        KpiMetricMode::Click => (
            tr(lang, "转火路径效率", "Path efficiency"),
            fmt(path(report), 1, "%"),
            format!(
                "{} {}",
                tr(lang, "停火滞后", "Stop delay"),
                fmt(delay(report), 0, " ms")
            ),
            delta(path(report), cmp.and_then(path), "%", Some(true), 1),
            texts::PATH_EFFICIENCY,
        ),
        KpiMetricMode::BeamTracking => (
            tr(lang, "在靶保持率", "Time on target"),
            fmt(on_target(report), 1, "%"),
            format!(
                "{} {}",
                tr(lang, "速度增益", "Gain"),
                crate::gui::widgets::tracking_gain_text(&report.tracking_analysis)
            ),
            delta(
                on_target(report),
                cmp.and_then(on_target),
                "%",
                Some(true),
                1,
            ),
            texts::TIME_ON_TARGET_AND_GAIN,
        ),
        KpiMetricMode::Mixed => {
            let (label, metric) = if let Some(ms) = delay(report) {
                (tr(lang, "停火滞后", "Stop delay"), fmt(Some(ms), 0, " ms"))
            } else {
                (tr(lang, "在靶保持率", "Time on target"), fmt(on_target(report), 1, "%"))
            };
            (label, metric, crate::gui::data::mixed_mechanism_label(lang).into(), None, "")
        }
        KpiMetricMode::BeamSwitching => (
            tr(lang, "停火滞后", "Stop delay"),
            fmt(delay(report), 0, " ms"),
            format!(
                "{} {}",
                tr(lang, "路径效率", "Path"),
                fmt(path(report), 1, "%")
            ),
            delta(delay(report), cmp.and_then(delay), " ms", Some(false), 0),
            tr(
                lang,
                "击杀后停止射击的平均延迟",
                "Mean delay to stop firing after a kill",
            ),
        ),
    };
    let first = Readout {
        title,
        value: if paused { "—".into() } else { value },
        sub: if paused { "—".into() } else { sub },
        delta: if paused { None } else { change },
        color: palette::TEXT_PRIMARY,
        help,
    };
    let mechanics = Readout {
        title: tr(lang, "平滑度 LDLJ", "Smoothness LDLJ"),
        value: fmt((!paused).then(|| smooth(report)).flatten(), 2, ""),
        sub: if paused || smooth(report).is_none() {
            "—".into()
        } else {
            match mode {
                KpiMetricMode::Click if has_shot_events(report) => format!(
                    "{} {}",
                    tr(lang, "牵拉空枪", "Pull misses"),
                    sm.click_disturbance.click_tension_induced_misses_count
                ),
                KpiMetricMode::Click => "—".into(),
                KpiMetricMode::BeamTracking => format!(
                    "{} {:.3}",
                    tr(lang, "震颤比", "Tremor"),
                    sm.high_freq_tremor_8_25hz_power_ratio
                ),
                KpiMetricMode::Mixed | KpiMetricMode::BeamSwitching => format!(
                    "{} {:.3}",
                    tr(lang, "速度 CV", "Velocity CV"),
                    sm.velocity_cv_steady
                ),
            }
        },
        color: palette::TEXT_PRIMARY,
        delta: delta(smooth(report), cmp.and_then(smooth), "", Some(true), 2),
        help: texts::JERK,
    };
    let speed = (!paused).then(|| data::resolve_crosshair_angular_speed_deg_s(report, replay)).flatten();
    let other = cmp.and_then(|c| data::resolve_crosshair_angular_speed_deg_s(c, cmp_replay));
    let velocity = Readout {
        title: tr(lang, "准心移动速度", "Crosshair speed"),
        value: fmt(speed.map(|v| v.0), 0, " °/s"),
        sub: format!(
            "{} {}",
            tr(lang, "峰值", "Peak"),
            fmt(speed.map(|v| v.1), 0, " °/s")
        ),
        color: palette::TEXT_PRIMARY,
        delta: delta(speed.map(|v| v.0), other.map(|v| v.0), " °/s", None, 0),
        help: tr(
            lang,
            "平均和峰值角速度。旧存档可能使用回放或报告估算。",
            "Mean and peak angular speed. Legacy data may use replay or report estimates.",
        ),
    };
    let final_visible = f1.is_none_or(|(_, frame)| frame.final_locked);
    let composite = review.filter(|_| final_visible).and_then(|r| r.composite_after());
    let sectors = Readout {
        title: tr(lang, "三段组合成绩", "Composite"),
        value: composite.map_or_else(|| "—".into(), |v| format!("{v:.2}")),
        sub: if composite.is_some() {
            tr(lang, "含本局 · 各段最佳", "Best of each sector")
        } else if paused {
            tr(lang, "暂停局不计纪录", "Paused run unranked")
        } else {
            tr(lang, "缺少可核验赛段", "Unverified sectors")
        }
        .into(),
        color: palette::RECORD_PURPLE,
        delta: None,
        help: tr(
            lang,
            "截至本局的三段最佳得分之和，可能来自不同对局。",
            "Sum of the three sector bests through this run, possibly from different runs.",
        ),
    };
    let narrow = ui.available_width() < 820.;
    let use_f1 = agg.is_none() && f1.is_some();
    let f1_theory_ratio = f1.and_then(|(_, frame)| {
        theory
            .filter(|t| *t > 0.0)
            .and_then(|t| frame.current_score.map(|s| s / t))
            .filter(|v| v.is_finite())
    });
    let f1_theory_color = f1.map_or_else(palette::accent, |(_, frame)| frame.theory_bar_color);
    let theory_ratio = if use_f1 { f1_theory_ratio } else { ratio };
    let theory_progress = if use_f1 {
        f1_theory_ratio.map(|r| r.clamp(0.0, 1.0) as f32)
    } else {
        progress
    };
    let mut replay_f1_clicked = false;
    crate::gui::official_detail::hero_columns(
        ui,
        |ui| {
            if let Some((meta, frame)) = f1.filter(|_| use_f1) {
                if crate::gui::f1_reveal::paint_f1_broadcast_card(ui, lang, meta, frame, narrow) {
                    replay_f1_clicked = true;
                }
                ui.add_space(if narrow { 3. } else { 5. });
            } else {
                ui.spacing_mut().item_spacing = Vec2::new(5., 3.);
                ui.columns(3, |cols| {
                    for (i, v) in [&primary, &accuracy, &third].into_iter().enumerate() {
                        readout(
                            &mut cols[i],
                            v,
                            if i == 0 { type_scale::HERO_SCORE } else { 21. },
                            false,
                        );
                    }
                });
                ui.add_space(6.);
            }
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.), Sense::hover());
            ui.painter().rect_filled(rect, 2., palette::BG_CARD_ALT);
            if let Some(t) = theory_progress {
                ui.painter().rect_filled(
                    Rect::from_min_size(rect.min, Vec2::new(rect.width() * t, 4.)),
                    2.,
                    theory_progress.map_or_else(palette::accent, |_| f1_theory_color),
                );
            }
            ui.horizontal_wrapped(|ui| {
                let pct = theory_ratio.map_or_else(|| "—".into(), |r| format!("{:.1}%", r * 100.));
                let val = theory.map_or_else(|| "—".into(), |v| format!("{v:.1}"));
                ui.label(
                    RichText::new(format!("{} {pct}", tr(lang, "达成理论最佳", "Conversion")))
                        .size(11.)
                        .color(palette::TEXT_SECONDARY),
                );
                let label = format!("{} {val}", tr(lang, "赛前理论最佳", "Pre-run best"));
                let size = ui
                    .painter()
                    .layout_no_wrap(
                        label.clone(),
                        egui::FontId::proportional(11.),
                        palette::RECORD_PURPLE,
                    )
                    .size()
                    .x;
                ui.add_space((ui.available_size_before_wrap().x - size - 6.).max(0.));
                let theory_lbl = ui.label(RichText::new(label).size(11.).color(palette::RECORD_PURPLE));
                if use_f1 && theory_ratio.is_none() {
                    theory_lbl.on_hover_text(tr(
                        lang,
                        "暂无可用的赛前理论基准",
                        "No verified pre-run baseline",
                    ));
                }
            });
            if !use_f1 && theory_ratio.is_none() {
                ui.weak(if agg.is_some() {
                    tr(lang, "聚合视图不计算单局达成率", "Conversion is per run")
                } else {
                    tr(
                        lang,
                        "暂无可用的赛前理论基准",
                        "No verified pre-run baseline",
                    )
                });
            }
        },
        |ui| {
            ui.spacing_mut().item_spacing = if use_f1 && narrow {
                Vec2::new(6., 2.)
            } else {
                Vec2::new(6., 5.)
            };
            if use_f1 {
                let kpis = [&accuracy, &third, &first, &mechanics, &velocity, &sectors];
                let per_row = kpi_ribbon_columns(true, ui.available_width(), narrow);
                for group in kpis.chunks(per_row) {
                    ui.columns(group.len(), |cols| {
                        for (col, v) in cols.iter_mut().zip(group.iter().copied()) {
                            readout(col, v, 17., true);
                        }
                    });
                }
            } else {
                for group in [&first, &mechanics, &velocity, &sectors].chunks(kpi_ribbon_columns(false, ui.available_width(), narrow))
                {
                    ui.columns(group.len(), |cols| {
                        for (col, v) in cols.iter_mut().zip(group.iter().copied()) {
                            readout(col, v, 17., true);
                        }
                    });
                }
            }
            if !final_visible {
                ui.weak(tr(lang, "结算后揭晓", "Revealed at settlement"));
            } else if let Some(ins) = insights {
                actions = render_history_top_verdict_banner(
                    ui,
                    ins,
                    lang,
                    agg.is_none(),
                    replay,
                    report,
                    best,
                );
            } else {
                ui.weak(missing_verdict_summary_text(ic, paired_paused, lang));
            }
        },
    );
    actions.replay_f1 |= replay_f1_clicked;
    actions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::{
        history_shell::{tests::mk_row, HistoryStageMode},
        official_history::DisplaySourceBadge,
    };

    #[test]
    fn heatmap_and_replay_badges_follow_the_current_record() {
        use crate::types::{ReplayFrameTuple, ReplayTargetMeta};
        let ctx = egui::Context::default();
        let mut report = AiCoachSessionReport::default();
        report.session_meta.integrity_check.official_shots_fired = 31;
        report.session_meta.integrity_check.official_shots_hit = 26;
        let mut data = SessionReplayData {
            replay_version: crate::types::REPLAY_SCHEMA_VERSION.into(),
            source_start_ms: None,
            scenario_name: "QA".into(),
            session_start_utc_ms: 0,
            duration_ms: 8,
            base_interval_ms: 8,
            cam_origin_cm: [0; 3],
            cam_keys: vec![],
            target_catalog: vec![],
            frames: vec![ReplayFrameTuple(0, 0, 0, 1, vec![1], vec![])],
            events: vec![],
            is_truncated_window: false,
            map_boxes: vec![],
            count_timeline: None,
        };
        let labels = |report: &AiCoachSessionReport, data: &SessionReplayData| {
            let seq = ReplaySequence::build(data);
            let out = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_tab_bar(
                        ui, &mut ActiveTabId::Heatmap,
                        &[(ActiveTabId::Heatmap, "Heatmap"), (ActiveTabId::Replay, "Replay")],
                        report, None, Some(&seq), UiLang::En,
                    );
                });
            });
            out.shapes.into_iter().filter_map(|shape| match shape.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            }).collect::<Vec<_>>()
        };
        let initial = labels(&report, &data);
        assert!(initial.iter().any(|s| s == "Misses 5"));
        assert!(!initial.iter().any(|s| s == "2D" || s == "3D"));
        data.frames.push(ReplayFrameTuple(8, 0, 100, 1, vec![], vec![]));
        assert!(labels(&report, &data).iter().any(|s| s == "2D"));
        report.session_meta.integrity_check.official_shots_hit = 31;
        data.target_catalog.push(ReplayTargetMeta {
            target_uid: 1,
            collider_kind: crate::types::replay_collider_kind::SPHERE,
            radius_cm: 20.,
            half_height_cm: 20.,
            anchor_pos_cm: [500, 0, 0],
        });
        let spatial = labels(&report, &data);
        assert!(spatial.iter().any(|s| s == "3D"));
        assert!(!spatial.iter().any(|s| s.starts_with("Misses")));
    }

    #[test]
    fn history_shell_stage_popup_and_selection_lifetime() {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        crate::gui::motion::sync_context_config(&ctx, false);
        let row = mk_row(
            RunId::Telemetry("a.json".into()),
            "QA",
            5000,
            50.,
            DisplaySourceBadge::Complete,
        );
        let mut state = HistoryShellState {
            selected_run_id: Some(row.id.clone()),
            ..Default::default()
        };
        state.sync_stage_selection();
        let draw = |state: &mut HistoryShellState, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(850., 640.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        history_stage(
                            ui,
                            UiLang::En,
                            state,
                            &mut None,
                            HistoryStageView {
                                rows: std::slice::from_ref(&row),
                                scenario: &row.scenario_key,
                                pb: &Default::default(),
                                row: Some(&row),
                                highlights: None,
                                has_review: false,
                            },
                            |_, _, _, _| Default::default(),
                        );
                    });
                },
            )
        };
        let click = |state: &mut HistoryShellState, label: &str| {
            let _ = draw(state, vec![]);
            let out = draw(state, vec![]);
            let pos = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        Some(s.shape.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .expect(label);
            for pressed in [true, false] {
                let _ = draw(
                    state,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            pressed,
                            button: egui::PointerButton::Primary,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
        };
        click(&mut state, "Presets & options");
        assert!(state.curve_popover_open);
        click(&mut state, "Rhythm");
        assert!(state.perf_curve.extra.spm && state.perf_curve.extra.fire_rate);
        assert!(!state.perf_curve.show_score);
        state.metadata_modal_open = true;
        state.focused_sector = Some(2);
        state.selected_run_id = Some(RunId::Official("other".into()));
        state.sync_stage_selection();
        assert!(
            !state.curve_popover_open
                && !state.metadata_modal_open
                && state.focused_sector.is_none()
        );
    }

    #[test]
    fn history_shell_stage_and_hero_fit_both_layouts() {
        let row = mk_row(
            RunId::Telemetry("layout.json".into()),
            "Layout",
            5000,
            1234.5,
            DisplaySourceBadge::Complete,
        );
        let mut report = AiCoachSessionReport::default();
        report.session_meta.integrity_check.official_score = row.score;
        report.session_meta.integrity_check.official_shots_hit = 60;
        report.session_meta.integrity_check.official_shots_fired = 100;
        report.overall_summary.accuracy_pct = 60.;
        report.overall_summary.kills_total = 40;
        report.overall_summary.avg_ttk_ms = 357.;
        for lang in [UiLang::Zh, UiLang::En] {
            let insights =
                crate::gui::local_insights::compute_local_session_insights(&report, None, "", lang);
            let ctx = egui::Context::default();
            configure_visuals_and_fonts(&ctx);
            crate::gui::motion::sync_context_config(&ctx, false);
            for width in [320., 400., 512., 680., 819., 820., 1180.] {
                for mode in [
                    HistoryStageMode::Intra,
                    HistoryStageMode::Dual,
                    HistoryStageMode::Trend,
                ] {
                    let size = Vec2::new(width, 1000.);
                    let mut state = HistoryShellState {
                        stage_mode: mode,
                        ..Default::default()
                    };
                    let mut curve = None;
                    let out = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default()
                                .frame(egui::Frame::none().fill(palette::BG_ROOT))
                                .show(ctx, |ui| {
                                    command_row(
                                        ui,
                                        lang,
                                        &mut state,
                                        &mut ScenarioTimeScope::CurrentRun,
                                        CommandRowView {
                                            display: "A very long scenario name that must fit",
                                            docked: width >= 820.,
                                            scanning: false,
                                            scenario: Some("Layout"),
                                            can_compare: true,
                                            sessions: &[],
                                            target: None,
                                            score: None,
                                            current_path: None,
                                        },
                                    );
                                    render_session_header_bar(
                                        ui, lang, &mut false,
                                        SessionHeaderView {
                                            report: &report, agg_opt: None, run_highlights: None,
                                            selected_window_sec: 10, paired_paused: false,
                                        },
                                    );
                                    let f1_inputs = crate::gui::f1_reveal::F1RevealInputs::fallback(
                                        Some(f64::from(row.score)),
                                        Some(60.0),
                                        Some(1400.0),
                                        [
                                            crate::gui::f1_reveal::F1Verdict::Yellow,
                                            crate::gui::f1_reveal::F1Verdict::Green,
                                            crate::gui::f1_reveal::F1Verdict::Purple,
                                        ],
                                    );
                                    let f1_tl = crate::gui::f1_reveal::F1Timeline::new(
                                        0.20,
                                        0.55,
                                        crate::gui::settings::F1SectorBarMode::Expand,
                                    );
                                    let f1_frame = crate::gui::f1_reveal::F1RevealClock::default()
                                        .sample(
                                            &f1_inputs,
                                            &f1_tl,
                                            crate::gui::settings::F1SectorBarMode::Expand,
                                        );
                                    let f1_meta = crate::gui::f1_reveal::F1CardMeta {
                                        rank: Some(1),
                                        rank_total: Some(10),
                                        scenario_name: "Layout",
                                        duration_sec: Some(60.0),
                                        pb_score: Some(1400.0),
                                        score_known: true,
                                        can_replay: true,
                                    };
                                    render_global_kpi_ribbon(
                                        ui,
                                        lang,
                                        GlobalKpiView {
                                            report: &report, replay: None, agg: None, cmp: None,
                                            cmp_replay: None, review: None, celebration: None,
                                            insights: Some(&insights), best: None,
                                            f1: Some((&f1_meta, &f1_frame)), paired_paused: false,
                                        },
                                    );
                                    assert!(
                                        ui.cursor().top() < if width >= 820. { 260. } else { 430. },
                                        "Hero too tall at {width}"
                                    );
                                    history_stage(
                                        ui,
                                        lang,
                                        &mut state,
                                        &mut None,
                                        HistoryStageView {
                                            rows: std::slice::from_ref(&row),
                                            scenario: &row.scenario_key,
                                            pb: &Default::default(),
                                            row: Some(&row), highlights: None, has_review: false,
                                        },
                                        |ui, _, _, _| {
                                            curve = Some(ui.available_width());
                                            Default::default()
                                        },
                                    );
                                    assert!(
                                        ui.min_rect().right() <= width + 1.,
                                        "{lang:?} {mode:?} {width} {:?}",
                                        ui.min_rect()
                                    );
                                });
                        },
                    );
                    assert_eq!(curve.is_some(), mode != HistoryStageMode::Trend);
                    if mode == HistoryStageMode::Dual && width >= 820. {
                        let trend = out
                            .shapes
                            .iter()
                            .find_map(|s| match &s.shape {
                                egui::Shape::Rect(r) if r.fill == palette::BG_CANVAS => {
                                    Some(r.rect)
                                }
                                _ => None,
                            })
                            .unwrap();
                        assert_eq!(trend.height(), 420.);
                        assert!((curve.unwrap() / trend.width() - 1.22).abs() < 0.01);
                    }
                    if let Some(dir) = std::env::var_os("KVK_UI_QA_PNG_DIR")
                        .filter(|_| lang == UiLang::Zh && mode == HistoryStageMode::Trend)
                    {
                        crate::gui::screenshot::render_to_png(
                            &ctx,
                            out,
                            size,
                            1.,
                            palette::BG_ROOT,
                            &PathBuf::from(dir).join(format!("wave2-{width}.png")),
                        )
                        .unwrap();
                    }
                }
            }
        }
    }

    #[test]
    fn missing_verdict_summary_distinguishes_pause_from_incomplete() {
        use crate::types::IntegrityCheck;

        // 1) 新版完整暂停局
        let paused_ok = IntegrityCheck {
            pause_detected: true,
            incomplete_frame_data: false,
            ..Default::default()
        };
        let zh_paused = missing_verdict_summary_text(&paused_ok, false, UiLang::Zh);
        let en_paused = missing_verdict_summary_text(&paused_ok, false, UiLang::En);
        assert!(zh_paused.contains("暂停") && !zh_paused.contains("不完整"));
        assert!(en_paused.contains("Paused") && !en_paused.contains("Incomplete"));

        // 2) 旧档暂停且完整性待复核
        let legacy_paused = IntegrityCheck {
            pause_detected: false,
            incomplete_frame_data: true,
            ..Default::default()
        };
        let zh_legacy = missing_verdict_summary_text(&legacy_paused, true, UiLang::Zh);
        let en_legacy = missing_verdict_summary_text(&legacy_paused, true, UiLang::En);
        assert!(zh_legacy.contains("暂停") && zh_legacy.contains("待复核"));
        assert!(en_legacy.contains("Paused") && en_legacy.contains("legacy"));

        // 3) 新版暂停局同时存在真实缺帧
        let paused_incomplete = IntegrityCheck {
            pause_detected: true,
            incomplete_frame_data: true,
            ..Default::default()
        };
        assert!(missing_verdict_summary_text(&paused_incomplete, true, UiLang::Zh).contains("不完整"));
        assert!(missing_verdict_summary_text(&paused_incomplete, true, UiLang::En).contains("Incomplete"));

        // 4) 普通缺帧局
        let incomplete = IntegrityCheck {
            pause_detected: false,
            incomplete_frame_data: true,
            ..Default::default()
        };
        assert!(missing_verdict_summary_text(&incomplete, false, UiLang::Zh).contains("不完整"));
        assert!(missing_verdict_summary_text(&incomplete, false, UiLang::En).contains("Incomplete"));
    }
}
