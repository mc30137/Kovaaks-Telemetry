//! 概览页的独立 Bento 统计卡。只读对局汇总与页面状态，导航通过 PageNavActions 返回。
use super::*;

pub(super) struct OverviewCards<'a> {
    pub(super) lang: UiLang,
    pub(super) top_card_h: f32,
    pub(super) module_card_h: f32,
    pub(super) spline_card_h: f32,
    pub(super) streak_days: usize,
    pub(super) latest_day_dur_sec: f64,
    pub(super) valid_sessions: &'a [&'a SessionSummaryEntry],
    pub(super) today_days: i64,
    pub(super) day_run_counts: &'a BTreeMap<i64, usize>,
    pub(super) anchor_entry: Option<&'a SessionSummaryEntry>,
    pub(super) same_scen_runs: &'a [&'a SessionSummaryEntry],
    pub(super) latest_day_runs: &'a [&'a SessionSummaryEntry],
    pub(super) perf_delta_opt: Option<f32>,
    pub(super) perf_badge: &'static str,
}

impl OverviewCards<'_> {
    pub(super) fn draw_top_kpi_row(&self, ui: &mut egui::Ui, acts: &mut PageNavActions) {
        let lang = self.lang;
        let top_card_h = self.top_card_h;
        let streak_days = self.streak_days;
        let latest_day_dur_sec = self.latest_day_dur_sec;
        let valid_sessions = self.valid_sessions;
        let today_days = self.today_days;
        let anchor_entry = self.anchor_entry;
        let same_scen_runs = self.same_scen_runs;
        let perf_delta_opt = self.perf_delta_opt;
        let perf_badge = self.perf_badge;
        let draw_c2 = |ui: &mut egui::Ui| {
            bento_card(ui, top_card_h, |ui| {
                ui.horizontal(|ui| {
                    draw_micro_icon(ui, MicroIcon::Flame, palette::ORANGE);
                    ui.label(
                        RichText::new(tr(lang, "连续训练与时长", "Streak & Volume"))
                            .size(12.0)
                            .bold()
                            .color(palette::TEXT_SECONDARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(tr(lang, "近 7 天", "Last 7d"))
                                .size(10.0)
                                .color(palette::TEXT_MUTED),
                        );
                    });
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(match lang {
                            UiLang::Zh => format!("{} 天", streak_days),
                            UiLang::En => format!("{}d", streak_days),
                        })
                        .size(22.0)
                        .bold()
                        .color(palette::ORANGE),
                    );
                    ui.label(
                        RichText::new(format!(
                            "{} {}",
                            tr(lang, "当日", "Day"),
                            format_duration_compact(latest_day_dur_sec)
                        ))
                        .size(11.0)
                        .color(palette::TEXT_MUTED),
                    );
                });
                // 底部最近连续 7 个本地自然日训练量（0 局休息日如实落回基线）
                let mut day_stats: BTreeMap<String, (usize, f64)> = BTreeMap::new();
                for s in valid_sessions {
                    if !s.date_day.is_empty() {
                        let entry = day_stats.entry(s.date_day.clone()).or_insert((0, 0.0));
                        entry.0 += 1;
                        entry.1 += s.duration_sec.max(0.0);
                    }
                }
                let recent7: Vec<(String, usize, f64)> = (0..7_i64)
                    .rev()
                    .map(|offset| {
                        let key = format_day_key(today_days - offset);
                        let (runs, dur) = day_stats.get(&key).copied().unwrap_or((0, 0.0));
                        (key, runs, dur)
                    })
                    .collect();
                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    let sw = ui.available_width().max(80.0);
                    let (sr, sp) = ui.allocate_painter(Vec2::new(sw, 28.0), Sense::hover());
                    draw_sparkline_ribbon(&sr, &sp, &recent7, palette::AMBER, lang);
                });
            });
        };

        let draw_c3 = |ui: &mut egui::Ui, acts: &mut PageNavActions| {
            let resp = bento_card(ui, top_card_h, |ui| {
                ui.horizontal(|ui| {
                    draw_micro_icon(ui, MicroIcon::Wave, palette::TEXT_SECONDARY);
                    ui.label(
                        RichText::new(tr(lang, "上次训练", "Last Run"))
                            .size(12.0)
                            .bold()
                            .color(palette::TEXT_SECONDARY),
                    );
                    if let Some(e) = anchor_entry {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(truncate_str(&e.scenario_name, 16))
                                    .size(10.5)
                                    .color(palette::TEXT_MUTED),
                            );
                        });
                    }
                });
                ui.add_space(6.0);
                if let Some(e) = anchor_entry {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format_compact_number(e.official_score))
                                .size(22.0)
                                .bold()
                                .color(palette::TEXT_PRIMARY),
                        );
                        draw_micro_icon(ui, MicroIcon::Target, palette::TEXT_MUTED);
                        ui.label(
                            RichText::new(format!("{:.1}%", e.accuracy_pct))
                                .size(14.5)
                                .bold()
                                .color(palette::TEXT_SECONDARY),
                        );
                    });
                } else {
                    ui.label(RichText::new("—").size(22.0).color(palette::TEXT_MUTED));
                }
                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr(lang, "分数和准确率", "Score & Accuracy"))
                                .size(10.5)
                                .color(palette::TEXT_MUTED),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(match lang {
                                    UiLang::Zh => format!("{} 次训练", same_scen_runs.len()),
                                    UiLang::En => format!("{} runs", same_scen_runs.len()),
                                })
                                .size(10.5)
                                .color(palette::TEXT_SECONDARY),
                            );
                        });
                    });
                });
            });
            paint_card_hover_affordance(ui, &resp);
            if resp.interact(Sense::click()).clicked() {
                acts.go_history = true;
            }
        };

        let draw_c4 = |ui: &mut egui::Ui, acts: &mut PageNavActions| {
            let resp = bento_card(ui, top_card_h, |ui| {
                ui.horizontal(|ui| {
                    draw_micro_icon(ui, MicroIcon::Gauge, palette::TEXT_SECONDARY);
                    ui.label(
                        RichText::new(tr(lang, "表现", "Performance"))
                            .size(12.0)
                            .bold()
                            .color(palette::TEXT_SECONDARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let badge_col = match perf_delta_opt {
                            Some(p) if p >= 2.0 => palette::GREEN,
                            Some(p) if p <= -2.0 => palette::AMBER,
                            _ => palette::TEXT_MUTED,
                        };
                        ui.label(RichText::new(perf_badge).size(10.5).color(badge_col));
                    });
                });
                ui.add_space(6.0);
                let (big_txt, col, sub_txt) = match perf_delta_opt {
                    Some(p) => {
                        let p_norm = if p.abs() < 0.05 { 0.0 } else { p };
                        (
                            format!("{:+.1}%", p_norm),
                            if p_norm >= 0.0 {
                                palette::GREEN
                            } else {
                                palette::AMBER
                            },
                            tr(lang, "近 5 局较此前均值", "Last 5 runs vs prior").to_string(),
                        )
                    }
                    None => (
                        "--".to_string(),
                        palette::TEXT_PRIMARY,
                        tr(lang, "需要更多同项目历史记录", "Need >=4 runs for trend").to_string(),
                    ),
                };
                ui.label(RichText::new(big_txt).size(22.0).bold().color(col));
                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.label(RichText::new(sub_txt).size(10.5).color(palette::TEXT_MUTED));
                });
            });
            paint_card_hover_affordance(ui, &resp);
            if resp.interact(Sense::click()).clicked() {
                acts.go_rating = true;
            }
        };

        if ui.available_width() >= 560.0 {
            ui.columns(3, |c| {
                c[0].vertical(draw_c2);
                c[1].vertical(|ui| draw_c3(ui, acts));
                c[2].vertical(|ui| draw_c4(ui, acts));
            });
        } else {
            draw_c2(ui);
            ui.add_space(8.0);
            draw_c3(ui, acts);
            ui.add_space(8.0);
            draw_c4(ui, acts);
        }
    }

    pub(super) fn draw_recent_projects_card(
        &self,
        ui: &mut egui::Ui,
        state: &mut OverviewUiState,
        acts: &mut PageNavActions,
    ) {
        let lang = self.lang;
        let module_card_h = self.module_card_h;
        let today_days = self.today_days;
        let valid_sessions = self.valid_sessions;
        bento_card(ui, module_card_h, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.horizontal(|ui| {
                    draw_micro_icon(ui, MicroIcon::Gamepad, palette::accent());
                    ui.label(
                        RichText::new(tr(lang, "最近训练项目", "Recent Scenarios"))
                            .size(13.5)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    render_segmented_pill_bar(
                        ui,
                        &mut state.trend_scope,
                        &[
                            (OverviewTrendScope::Day, tr(lang, "一天", "1D")),
                            (OverviewTrendScope::Week, tr(lang, "一周", "7D")),
                            (OverviewTrendScope::Month, tr(lang, "一个月", "30D")),
                            (OverviewTrendScope::Custom, tr(lang, "自定义", "Custom")),
                        ],
                    );
                });
            });

            // 自定义范围：首次切换时填入近 7 天默认值，格式非法时红字提示并安全回退
            if state.trend_scope == OverviewTrendScope::Custom {
                if state.trend_custom_start.is_empty() {
                    state.trend_custom_start = format_day_key(today_days - 6);
                }
                if state.trend_custom_end.is_empty() {
                    state.trend_custom_end = format_day_key(today_days);
                }
                let start_ok = parse_ymd_days(&state.trend_custom_start).is_some();
                let end_ok = parse_ymd_days(&state.trend_custom_end).is_some();
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "从", "From"))
                            .size(10.5)
                            .color(palette::TEXT_MUTED),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut state.trend_custom_start)
                            .desired_width(86.0)
                            .hint_text("YYYY-MM-DD")
                            .text_color(if start_ok {
                                palette::TEXT_PRIMARY
                            } else {
                                palette::RED
                            }),
                    );
                    ui.label(
                        RichText::new(tr(lang, "至", "To"))
                            .size(10.5)
                            .color(palette::TEXT_MUTED),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut state.trend_custom_end)
                            .desired_width(86.0)
                            .hint_text("YYYY-MM-DD")
                            .text_color(if end_ok {
                                palette::TEXT_PRIMARY
                            } else {
                                palette::RED
                            }),
                    );
                    if !start_ok || !end_ok {
                        ui.label(
                            RichText::new(tr(lang, "日期格式需为 YYYY-MM-DD", "Use YYYY-MM-DD"))
                                .size(10.0)
                                .color(palette::RED),
                        );
                    }
                });
            }

            let (d0, d1) = resolve_trend_range(
                state.trend_scope,
                &state.trend_custom_start,
                &state.trend_custom_end,
                today_days,
            );
            let pool: Vec<&SessionSummaryEntry> = valid_sessions
                .iter()
                .copied()
                .filter(|s| {
                    parse_ymd_days(&s.date_day)
                        .map(|d| d >= d0 && d <= d1)
                        .unwrap_or(false)
                })
                .collect();
            let mut rows = aggregate_scenario_trend(&pool);
            let metric = state.trend_metric;
            rows.sort_by(|a, b| {
                b.metric_value(metric)
                    .partial_cmp(&a.metric_value(metric))
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| b.runs.cmp(&a.runs))
                    .then_with(|| a.name.cmp(&b.name))
            });

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} ~ {}  ·  {} {}  ·  {} {}",
                        format_day_key(d0),
                        format_day_key(d1),
                        pool.len(),
                        tr(lang, "局", "runs"),
                        rows.len(),
                        tr(lang, "个项目", "scenarios"),
                    ))
                    .size(10.5)
                    .color(palette::TEXT_MUTED),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    render_segmented_pill_bar(
                        ui,
                        &mut state.trend_metric,
                        &[
                            (OverviewTrendMetric::Runs, tr(lang, "局数", "Runs")),
                            (OverviewTrendMetric::Playtime, tr(lang, "时长", "Time")),
                            (OverviewTrendMetric::AvgScore, tr(lang, "均分", "Score")),
                        ],
                    );
                });
            });
            ui.add_space(6.0);

            let w = ui.available_width().max(220.0);
            let ch = (ui.available_height() - 2.0).clamp(60.0, 240.0);
            let (resp, painter) = ui.allocate_painter(Vec2::new(w, ch), Sense::hover());
            if let Some(idx) = draw_scenario_bar_chart(&resp, &painter, &rows, metric, lang) {
                if let Some(row) = rows.get(idx) {
                    acts.select_session_path = Some(row.latest_path.clone());
                    acts.go_history = true;
                }
            }
        });
    }

    pub(super) fn draw_training_calendar_card(
        &self,
        ui: &mut egui::Ui,
        state: &mut OverviewUiState,
        acts: &mut PageNavActions,
    ) {
        let lang = self.lang;
        let module_card_h = self.module_card_h;
        let today_days = self.today_days;
        let day_run_counts = self.day_run_counts;
        let valid_sessions = self.valid_sessions;
        bento_card(ui, module_card_h, |ui| {
            let (cur_y, cur_m, _) = civil_from_days(today_days);
            let (view_y, view_m) = state.calendar_month.unwrap_or((cur_y, cur_m));
            let month_first =
                parse_ymd_days(&format!("{:04}-{:02}-01", view_y, view_m)).unwrap_or(today_days);
            let month_len = days_in_month(view_y, view_m) as i64;
            let mut month_runs = 0usize;
            let mut trained_days = 0usize;
            let mut goal_days = 0usize;
            for d in month_first..month_first + month_len {
                let cnt = day_run_counts.get(&d).copied().unwrap_or(0);
                month_runs += cnt;
                if cnt > 0 {
                    trained_days += 1;
                }
                if cnt >= state.daily_goal.max(1) {
                    goal_days += 1;
                }
            }

            ui.horizontal_wrapped(|ui| {
                ui.horizontal(|ui| {
                    draw_micro_icon(ui, MicroIcon::Clock, palette::AMBER);
                    ui.label(
                        RichText::new(tr(lang, "训练日历", "Training Calendar"))
                            .size(13.5)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .small_button("+")
                        .on_hover_text(tr(lang, "提高每日目标局数", "Raise daily goal"))
                        .clicked()
                    {
                        state.daily_goal = (state.daily_goal + 1).min(200);
                        acts.daily_goal_changed = true;
                    }
                    ui.label(
                        RichText::new(format!(
                            "{} {}",
                            state.daily_goal,
                            tr(lang, "局/天", "runs/day")
                        ))
                        .size(11.0)
                        .bold()
                        .color(palette::TEXT_SECONDARY),
                    );
                    if ui
                        .small_button("-")
                        .on_hover_text(tr(lang, "降低每日目标局数", "Lower daily goal"))
                        .clicked()
                    {
                        state.daily_goal = state.daily_goal.saturating_sub(1).max(1);
                        acts.daily_goal_changed = true;
                    }
                    ui.label(
                        RichText::new(tr(lang, "每日目标", "Daily goal"))
                            .size(10.5)
                            .color(palette::TEXT_MUTED),
                    );
                });
            });
            ui.add_space(2.0);

            ui.horizontal_wrapped(|ui| {
                if ui.small_button("‹").clicked() {
                    let (ny, nm) = if view_m == 1 {
                        (view_y - 1, 12)
                    } else {
                        (view_y, view_m - 1)
                    };
                    state.calendar_month = Some((ny, nm));
                }
                ui.label(
                    RichText::new(match lang {
                        UiLang::Zh => format!("{}年{}月", view_y, view_m),
                        UiLang::En => format!("{:04}-{:02}", view_y, view_m),
                    })
                    .size(11.5)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
                );
                if ui.small_button("›").clicked() {
                    let (ny, nm) = if view_m == 12 {
                        (view_y + 1, 1)
                    } else {
                        (view_y, view_m + 1)
                    };
                    state.calendar_month = Some((ny, nm));
                }
                if (view_y, view_m) != (cur_y, cur_m)
                    && ui
                        .small_button(tr(lang, "回到本月", "This month"))
                        .clicked()
                {
                    state.calendar_month = None;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} {}  ·  {}/{} {}",
                            month_runs,
                            tr(lang, "局", "runs"),
                            goal_days,
                            trained_days,
                            tr(lang, "天达标", "days on goal"),
                        ))
                        .size(10.5)
                        .color(palette::TEXT_MUTED),
                    );
                });
            });
            ui.add_space(4.0);

            let w = ui.available_width().max(220.0);
            // 预留底部配色图例与其间距后再分配日历网格
            let gh = (ui.available_height() - 36.0).clamp(60.0, 240.0);
            let (resp, painter) = ui.allocate_painter(Vec2::new(w, gh), Sense::hover());
            if let Some(day) = draw_calendar_grid(
                &resp,
                &painter,
                (view_y, view_m),
                today_days,
                state.daily_goal,
                day_run_counts,
                lang,
            ) {
                let key = format_day_key(day);
                if let Some(e) = valid_sessions.iter().copied().find(|s| s.date_day == key) {
                    acts.select_session_path = Some(e.path.clone());
                    acts.go_history = true;
                }
            }

            // 底部三段配色图例
            ui.horizontal_wrapped(|ui| {
                for (col, label) in [
                    (palette::BG_CARD_ALT, tr(lang, "未训练", "None")),
                    (palette::ORANGE, tr(lang, "接近目标", "Close")),
                    (palette::GREEN, tr(lang, "已达标", "On goal")),
                ] {
                    let (dr, _) = ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
                    ui.painter().rect_filled(dr, Rounding::same(2.0), col);
                    ui.label(RichText::new(label).size(10.0).color(palette::TEXT_MUTED));
                }
            });
        });
    }

    pub(super) fn draw_recent_scores_card(&self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let spline_card_h = self.spline_card_h;
        let anchor_entry = self.anchor_entry;
        let same_scen_runs = self.same_scen_runs;
        bento_card(ui, spline_card_h, |ui| {
            ui.horizontal(|ui| {
                draw_micro_icon(ui, MicroIcon::Wave, palette::TEAL);
                ui.label(
                    RichText::new(tr(lang, "最近分数", "Recent Scores"))
                        .size(13.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                if let Some(e) = anchor_entry {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(truncate_str(&e.scenario_name, 16))
                                .size(10.5)
                                .color(palette::TEXT_MUTED),
                        );
                    });
                }
            });
            ui.add_space(4.0);

            // 取同场景最近 14 局并反转成时间正序
            let mut pts_src: Vec<&SessionSummaryEntry> =
                same_scen_runs.iter().copied().take(14).collect();
            pts_src.reverse();
            let w = ui.available_width().max(140.0);
            let sh = (ui.available_height() - 2.0).clamp(50.0, 220.0);
            let (resp, painter) = ui.allocate_painter(Vec2::new(w, sh), Sense::hover());
            draw_recent_score_spline(&resp, &painter, &pts_src, lang);
        });
    }

    pub(super) fn draw_bottom_left(&self, ui: &mut egui::Ui, state: &mut OverviewUiState) {
        let lang = self.lang;
        let valid_sessions = self.valid_sessions;
        let same_scen_runs = self.same_scen_runs;
        let anchor_entry = self.anchor_entry;
        let big_h = 310.0;
        bento_card(ui, big_h, |ui| {
            let scope_ms: Option<u64> = match state.scatter_scope {
                OverviewScatterScope::Last7Days => Some(7 * 86_400_000),
                OverviewScatterScope::Last30Days => Some(30 * 86_400_000),
                OverviewScatterScope::AllTime => None,
            };
            let max_epoch = valid_sessions.first().map(|s| s.epoch_ms).unwrap_or(0);
            let mut scoped_runs: Vec<&SessionSummaryEntry> = same_scen_runs
                .iter()
                .copied()
                .filter(|s| match scope_ms {
                    Some(win) if max_epoch > win => s.epoch_ms >= max_epoch - win,
                    _ => true,
                })
                .collect();
            scoped_runs.reverse(); // 时间升序

            let distinct_cm: BTreeSet<i32> = scoped_runs
                .iter()
                .filter_map(|s| s.cm_per_360.map(|v| (v * 10.0).round() as i32))
                .collect();
            let multi_sens_mode = distinct_cm.len() >= 2;

            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        draw_micro_icon(ui, MicroIcon::Scatter, palette::accent());
                        ui.label(
                            RichText::new(if multi_sens_mode {
                                tr(lang, "表现与灵敏度", "Performance vs Sensitivity")
                            } else {
                                tr(lang, "同场景表现分布", "Scenario Performance Scatter")
                            })
                            .size(13.5)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                        );
                    });
                    let scen_title = anchor_entry
                        .map(|e| truncate_str(&e.scenario_name, 26))
                        .unwrap_or_else(|| "—".to_string());
                    ui.label(
                        RichText::new(format!(
                            "{} · {} {} · {}",
                            scen_title,
                            scoped_runs.len(),
                            tr(lang, "次训练", "runs"),
                            if state.scatter_metric == OverviewScatterMetric::Score {
                                tr(lang, "分数", "Score")
                            } else {
                                tr(lang, "命中率", "Acc")
                            }
                        ))
                        .size(10.5)
                        .color(palette::TEXT_MUTED),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    render_segmented_pill_bar(
                        ui,
                        &mut state.scatter_metric,
                        &[
                            (OverviewScatterMetric::Score, tr(lang, "分数", "Score")),
                            (OverviewScatterMetric::Accuracy, tr(lang, "命中", "Acc")),
                        ],
                    );
                    render_segmented_pill_bar(
                        ui,
                        &mut state.scatter_scope,
                        &[
                            (OverviewScatterScope::Last7Days, tr(lang, "7天", "7D")),
                            (OverviewScatterScope::Last30Days, tr(lang, "30天", "30D")),
                            (OverviewScatterScope::AllTime, tr(lang, "全部", "All")),
                        ],
                    );
                });
            });
            ui.add_space(6.0);

            let w = ui.available_width().max(220.0);
            let ch = (ui.available_height() - 4.0).max(195.0);
            let (resp, painter) = ui.allocate_painter(Vec2::new(w, ch), Sense::hover());
            draw_overview_scatter_plot(
                &resp,
                &painter,
                &scoped_runs,
                state.scatter_metric,
                multi_sens_mode,
                lang,
            );
        });
    }

    pub(super) fn draw_bottom_right(&self, ui: &mut egui::Ui, state: &mut OverviewUiState) {
        let lang = self.lang;
        let latest_day_runs = self.latest_day_runs;
        let valid_sessions = self.valid_sessions;
        let big_h = 310.0;
        bento_card(ui, big_h, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        draw_micro_icon(ui, MicroIcon::Donut, palette::VIOLET);
                        ui.label(
                            RichText::new(tr(lang, "会话场景构成", "Session Composition"))
                                .size(13.5)
                                .bold()
                                .color(palette::TEXT_PRIMARY),
                        );
                    });
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "所选范围内运行过的场景及每个场景的运行量。",
                            "Scenarios played and share of runs in range.",
                        ))
                        .size(10.5)
                        .color(palette::TEXT_MUTED),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    render_segmented_pill_bar(
                        ui,
                        &mut state.comp_scope,
                        &[
                            (OverviewCompScope::LatestDay, tr(lang, "最近一天", "Latest")),
                            (OverviewCompScope::AllTime, tr(lang, "全部", "All")),
                        ],
                    );
                });
            });
            ui.add_space(6.0);

            let pool: &[&SessionSummaryEntry] = match state.comp_scope {
                OverviewCompScope::LatestDay => latest_day_runs,
                OverviewCompScope::AllTime => valid_sessions,
            };
            draw_composition_donut(ui, pool, lang);
        });
    }
}
