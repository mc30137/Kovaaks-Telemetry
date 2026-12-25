use super::*;

impl KovaaksCoachApp {
    #[allow(dead_code)]
    fn render_left_sidebar(&mut self, ctx: &egui::Context) {
        let mut clicked_path: Option<PathBuf> = None;
        let lang = self.lang;

        egui::SidePanel::left("sessions_sidebar")
            .resizable(true)
            .default_width(252.0)
            .min_width(205.0)
            .max_width(360.0)
            .frame(
                egui::Frame::none()
                    .fill(palette::BG_PANEL)
                    .stroke(Stroke::NONE)
                    .inner_margin(Margin::symmetric(12.0, 12.0)),
            )
            .show(ctx, |ui| {
                // 二级边栏标题：历史对局 + 刷新
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "历史对局记录", "Session History"))
                            .size(type_scale::PAGE_TITLE)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button(
                                RichText::new(tr(lang, "刷新", "Refresh"))
                                    .color(palette::TEXT_PRIMARY),
                            )
                            .clicked()
                        {
                            self.refresh_sessions();
                        }
                    });
                });

                ui.add_space(8.0);

                // 场景搜索过滤框
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "搜索:", "Search:"))
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                    );
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .hint_text(tr(
                                lang,
                                "输入场景名 / 日期 / 文件名...",
                                "Scenario / date / file...",
                            ))
                            .desired_width(f32::INFINITY),
                    );
                    if !self.search_query.is_empty() && resp.lost_focus() {
                        // 保持过滤状态
                    }
                });

                ui.add_space(6.0);

                // 按日期筛选（日历选择器：可筛选日期用青绿色高亮标记，带局数展示）
                let available_dates = collect_available_dates(&self.sessions);
                let run_unit = tr(lang, "局", " runs");
                let selected_date_text = match self.selected_date_filter.as_deref() {
                    Some(day) => {
                        let cnt = available_dates
                            .iter()
                            .find(|(d, _)| d == day)
                            .map(|(_, c)| *c)
                            .unwrap_or(0);
                        format!("{} ({}{})", day, cnt, run_unit)
                    }
                    None => format!(
                        "{} ({}{})",
                        tr(lang, "全部日期", "All Dates"),
                        self.sessions.len(),
                        run_unit
                    ),
                };
                let calendar_popup_id = ui.make_persistent_id("sidebar_date_calendar_popup");
                let mut date_btn_resp_opt: Option<egui::Response> = None;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "日期:", "Date:"))
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                    );
                    let clear_reserve = if self.selected_date_filter.is_some() {
                        26.0
                    } else {
                        0.0
                    };
                    let btn_w = (ui.available_width() - clear_reserve).max(90.0);
                    let is_filtered = self.selected_date_filter.is_some();
                    let (btn_rect, resp) =
                        ui.allocate_exact_size(Vec2::new(btn_w, 24.0), egui::Sense::click());
                    if ui.is_rect_visible(btn_rect) {
                        let bg = if is_filtered {
                            palette::accent_soft(if resp.hovered() { 54 } else { 38 })
                        } else if resp.hovered() {
                            palette::BG_RAISED
                        } else {
                            palette::BG_CARD_ALT
                        };
                        let fg = if is_filtered {
                            palette::accent()
                        } else {
                            palette::TEXT_PRIMARY
                        };
                        ui.painter().rect_filled(btn_rect, Rounding::same(7.0), bg);
                        if resp.has_focus() {
                            ui.painter().rect_stroke(
                                btn_rect,
                                Rounding::same(7.0),
                                Stroke::new(1.0, palette::border_accent()),
                            );
                        }
                        let font = egui::FontId::proportional(type_scale::CAPTION);
                        let max_lbl_w = (btn_rect.width() - 26.0).max(24.0);
                        let mut lbl = selected_date_text.clone();
                        let mut g = ui.painter().layout_no_wrap(lbl.clone(), font.clone(), fg);
                        while g.size().x > max_lbl_w && lbl.chars().count() > 1 {
                            lbl = lbl.trim_end_matches('…').to_string();
                            lbl.pop();
                            lbl.push('…');
                            g = ui.painter().layout_no_wrap(lbl.clone(), font.clone(), fg);
                        }
                        ui.painter().galley(
                            Pos2::new(
                                btn_rect.left() + 8.0,
                                btn_rect.center().y - g.size().y * 0.5,
                            ),
                            g,
                            fg,
                        );
                        crate::gui::widgets::paint_caret_down(
                            ui.painter(),
                            Pos2::new(btn_rect.right() - 11.0, btn_rect.center().y),
                            7.5,
                            fg,
                        );
                    }
                    if resp.clicked() {
                        if self.sidebar_calendar_month.is_none() {
                            let seed_day = self
                                .selected_date_filter
                                .as_deref()
                                .and_then(parse_ymd_days)
                                .or_else(|| {
                                    available_dates.first().and_then(|(d, _)| parse_ymd_days(d))
                                })
                                .unwrap_or_else(today_days_local);
                            let (sy, sm, _) = civil_from_days(seed_day);
                            self.sidebar_calendar_month = Some((sy, sm));
                        }
                        ui.memory_mut(|mem| mem.toggle_popup(calendar_popup_id));
                    }
                    date_btn_resp_opt = Some(resp);
                    if self.selected_date_filter.is_some()
                        && ui
                            .small_button("×")
                            .on_hover_text(tr(lang, "清除日期筛选", "Clear date filter"))
                            .clicked()
                    {
                        self.selected_date_filter = None;
                        ui.memory_mut(|mem| mem.close_popup());
                    }
                });

                if let Some(ref anchor_resp) = date_btn_resp_opt {
                    egui::popup_below_widget(
                        ui,
                        calendar_popup_id,
                        anchor_resp,
                        egui::PopupCloseBehavior::CloseOnClickOutside,
                        |ui| {
                            render_sidebar_calendar_popup(
                                ui,
                                lang,
                                &available_dates,
                                &mut self.selected_date_filter,
                                &mut self.sidebar_calendar_month,
                            );
                        },
                    );
                }

                ui.add_space(6.0);

                // 按练习项目筛选下拉框（按每个项目最近游玩时间降序：最新打的排在最上方）
                let available_scenarios = collect_available_scenarios_by_recency(&self.sessions);
                let selected_scen_text = match self.selected_scenario_filter.as_deref() {
                    Some(scen) => {
                        let cnt = available_scenarios
                            .iter()
                            .find(|(name, _)| name == scen)
                            .map(|(_, c)| *c)
                            .unwrap_or(0);
                        format!("{} ({}{})", scen, cnt, run_unit)
                    }
                    None => format!(
                        "{} ({}{})",
                        tr(lang, "全部项目", "All Scenarios"),
                        self.sessions.len(),
                        run_unit
                    ),
                };
                let prev_scenario = self.selected_scenario_filter.clone();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "项目:", "Scenario:"))
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                    );
                    egui::ComboBox::from_id_source("sidebar_scenario_filter")
                        .selected_text(selected_scen_text)
                        .width(ui.available_width())
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.selected_scenario_filter,
                                None,
                                format!(
                                    "{} ({}{})",
                                    tr(lang, "全部项目", "All Scenarios"),
                                    self.sessions.len(),
                                    run_unit
                                ),
                            );
                            for (scen, count) in &available_scenarios {
                                ui.selectable_value(
                                    &mut self.selected_scenario_filter,
                                    Some(scen.clone()),
                                    format!("{} ({}{})", scen, count, run_unit),
                                );
                            }
                        });
                });
                if self.selected_scenario_filter != prev_scenario {
                    if let (Some(ref scen), Some(cat)) = (
                        &self.selected_scenario_filter,
                        self.selected_category_filter,
                    ) {
                        let has_match = self
                            .sessions
                            .iter()
                            .any(|s| s.scenario_name.trim() == scen.trim() && s.category == cat);
                        if !has_match {
                            self.selected_category_filter = None;
                        }
                    }
                }

                ui.add_space(6.0);

                // 按项目类型筛选药丸栏（全部 / 跟枪 / 静态 / 目标选择 / 其他）
                let query_lower = self.search_query.trim().to_lowercase();
                let selected_date_ref = self.selected_date_filter.as_deref();
                let selected_scen_ref = self.selected_scenario_filter.as_deref();
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    let all_in_date_query = self
                        .sessions
                        .iter()
                        .filter(|s| {
                            matches_session_filters_with_scenario(
                                s,
                                &query_lower,
                                selected_date_ref,
                                selected_scen_ref,
                                None,
                            )
                        })
                        .count();
                    let all_active = self.selected_category_filter.is_none();
                    if render_category_filter_chip(
                        ui,
                        &format!("{} {}", tr(lang, "全部", "All"), all_in_date_query),
                        all_active,
                        palette::accent(),
                    )
                    .clicked()
                    {
                        self.selected_category_filter = None;
                    }
                    for cat in ScenarioCategory::ALL {
                        let cat_cnt = self
                            .sessions
                            .iter()
                            .filter(|s| {
                                matches_session_filters_with_scenario(
                                    s,
                                    &query_lower,
                                    selected_date_ref,
                                    selected_scen_ref,
                                    Some(cat),
                                )
                            })
                            .count();
                        let active = self.selected_category_filter == Some(cat);
                        let resp = render_category_filter_chip(
                            ui,
                            &format!("{} {}", cat.label_i18n(lang), cat_cnt),
                            active,
                            category_accent_color(cat),
                        )
                        .on_hover_text(cat.hint_i18n(lang));
                        if resp.clicked() {
                            self.selected_category_filter = if active { None } else { Some(cat) };
                        }
                    }
                });

                let selected_category = self.selected_category_filter;
                let filtered_count = self
                    .sessions
                    .iter()
                    .filter(|s| {
                        matches_session_filters_with_scenario(
                            s,
                            &query_lower,
                            selected_date_ref,
                            selected_scen_ref,
                            selected_category,
                        )
                    })
                    .count();
                let has_active_filter = !query_lower.is_empty()
                    || self.selected_date_filter.is_some()
                    || self.selected_scenario_filter.is_some()
                    || self.selected_category_filter.is_some();

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} ({}/{})",
                            tr(lang, "历史对局", "Sessions"),
                            filtered_count,
                            self.sessions.len()
                        ))
                        .size(11.0)
                        .color(palette::TEXT_MUTED),
                    );
                    if has_active_filter {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .small_button(
                                    RichText::new(tr(lang, "重置筛选", "Reset"))
                                        .size(10.5)
                                        .color(palette::AMBER),
                                )
                                .clicked()
                            {
                                self.search_query.clear();
                                self.selected_date_filter = None;
                                self.selected_scenario_filter = None;
                                self.selected_category_filter = None;
                            }
                        });
                    }
                });
                ui.add_space(6.0);

                // 历史对局卡片列表
                let selected_date_ref = self.selected_date_filter.as_deref();
                let selected_scen_ref = self.selected_scenario_filter.as_deref();
                let selected_category = self.selected_category_filter;
                let query_lower = self.search_query.trim().to_lowercase();
                egui::ScrollArea::vertical()
                    .id_source("sidebar_session_list")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if filtered_count == 0 && !self.sessions.is_empty() {
                            ui.add_space(16.0);
                            ui.vertical_centered(|ui| {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "当前筛选条件下暂无匹配对局",
                                        "No matching sessions for active filters",
                                    ))
                                    .size(12.0)
                                    .color(palette::TEXT_SECONDARY),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "可切换日期 / 项目 / 项目类型或点击「重置筛选」",
                                        "Change date / scenario / category or click Reset",
                                    ))
                                    .size(10.5)
                                    .color(palette::TEXT_MUTED),
                                );
                            });
                            return;
                        }
                        for entry in &self.sessions {
                            if !matches_session_filters_with_scenario(
                                entry,
                                &query_lower,
                                selected_date_ref,
                                selected_scen_ref,
                                selected_category,
                            ) {
                                continue;
                            }
                            let is_selected = self
                                .selected_session_path
                                .as_deref()
                                .map(|p| p == entry.path.as_path())
                                .unwrap_or(false);

                            // 指标行：1 枚类别彩色小圆点 + 纯净次级灰指标（Score · Acc · TTK）
                            let third_metric =
                                if entry.category == ScenarioCategory::Tracking {
                                    if entry.max_on_target_streak_ms > 0.0 {
                                        format!(
                                            "{} {}",
                                            tr(lang, "最长在靶", "Streak"),
                                            crate::gui::data::format_streak_duration(
                                                entry.max_on_target_streak_ms
                                            )
                                        )
                                    } else {
                                        tr(lang, "最长在靶 —", "Streak —").to_string()
                                    }
                                } else if ttk_sample_valid(entry.avg_ttk_ms, entry.kills_total) {
                                    format!("TTK {:.0}ms", entry.avg_ttk_ms)
                                } else {
                                    "TTK —".to_string()
                                };
                            let metrics_line = format!(
                                "{}   ·   Score {:.0}   ·   Acc {:.1}%   ·   {}",
                                entry.category.label_i18n(lang),
                                entry.official_score,
                                entry.accuracy_pct,
                                third_metric
                            );
                            let flag = if entry.is_backfill {
                                Some((tr(lang, "Raw回填", "Backfill"), palette::AMBER))
                            } else if entry.is_synthetic {
                                Some((tr(lang, "合成演示", "Synthetic"), palette::ORANGE))
                            } else if entry.is_empty_run {
                                Some((tr(lang, "0发空局", "Empty"), palette::TEXT_MUTED))
                            } else {
                                None
                            };

                            let frame_resp = render_session_list_row(
                                ui,
                                entry.path.as_os_str().to_string_lossy().as_ref(),
                                &entry.scenario_name,
                                category_accent_color(entry.category),
                                &metrics_line,
                                &entry.date_label,
                                &entry.file_name,
                                flag,
                                is_selected,
                            );

                            let frame_resp = frame_resp.on_hover_text({
                                let ts_display = if entry.timestamp_utc.is_empty() {
                                    entry.date_label.clone()
                                } else {
                                    format!("{} (UTC: {})", entry.date_label, entry.timestamp_utc)
                                };
                                format!(
                                    "{}: {}\n{} hash: {}\n{}: {}\n{}: {}\n{}: {}",
                                    tr(lang, "项目类型", "Category"),
                                    entry.category.label_i18n(lang),
                                    tr(lang, "场景", "Scenario"),
                                    entry.scenario_hash,
                                    tr(lang, "时间戳", "Timestamp"),
                                    ts_display,
                                    tr(lang, "坐标口径", "Coord"),
                                    entry.coordinate_system,
                                    tr(lang, "文件", "File"),
                                    entry.file_name
                                )
                            });

                            if frame_resp.clicked() {
                                clicked_path = Some(entry.path.clone());
                            }
                            if frame_resp.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }

                            ui.add_space(2.0);
                        }
                    });
            });

        if let Some(path) = clicked_path {
            self.load_session(&path);
        }
    }
}

/// 历史对局列表行（Apple 化）。
///
/// - 默认**无描边、无底色**，仅悬停时浮现 5% 白色圆角底；
/// - 选中态给柔和强调色圆角高亮 + 左侧胶囊指示条（约 120ms 淡入淡出）；
/// - 第 1 行：场景名（Semibold）；仅异常状态才追加一枚克制的文字小标；
/// - 第 2 行：1 枚类别彩色小圆点 + 纯净次级灰指标行（Score · Acc · TTK）；
/// - 第 3 行：日期（左）+ 文件名（右），弱化到脚注灰。
///
/// 抽出为独立函数，供侧边栏列表与设计系统截图画廊共用，保证两处视觉完全一致。
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_session_list_row(
    ui: &mut egui::Ui,
    anim_key: &str,
    title: &str,
    category_color: Color32,
    metrics_line: &str,
    date_label: &str,
    file_name: &str,
    flag: Option<(&str, Color32)>,
    is_selected: bool,
) -> egui::Response {
    let anim_id = ui.make_persistent_id(("graphite_session_row", anim_key));
    let t = crate::gui::motion::animate_bool(ui.ctx(), anim_id, is_selected, 0.12);

    let row_w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(row_w, 64.0), Sense::click());
    let rounding = Rounding::same(8.0);
    let painter = ui.painter().with_clip_rect(rect);

    if resp.hovered() && !is_selected {
        painter.rect_filled(
            rect,
            rounding,
            palette::tint(Color32::WHITE, 12),
        );
    }
    if t > 0.002 {
        painter.rect_filled(
            rect,
            rounding,
            palette::accent_soft((52.0 * t).round().clamp(0.0, 255.0) as u8),
        );
        let half = 11.0 * t;
        let bar = Rect::from_min_max(
            Pos2::new(rect.min.x + 4.0, rect.center().y - half),
            Pos2::new(rect.min.x + 7.0, rect.center().y + half),
        );
        painter.rect_filled(bar, Rounding::same(1.5), palette::accent());
    }

    let inner_left = rect.min.x + 13.0;

    painter.text(
        Pos2::new(inner_left, rect.min.y + 15.0),
        Align2::LEFT_CENTER,
        truncate_str(title, 30),
        crate::gui::theme::semibold_font(ui.ctx(), type_scale::BODY),
        palette::TEXT_PRIMARY,
    );
    if let Some((flag_text, flag_col)) = flag {
        painter.text(
            Pos2::new(rect.max.x - 10.0, rect.min.y + 15.0),
            Align2::RIGHT_CENTER,
            flag_text,
            crate::gui::theme::semibold_font(ui.ctx(), type_scale::FOOTNOTE),
            flag_col,
        );
    }

    let y2 = rect.min.y + 34.0;
    painter.circle_filled(Pos2::new(inner_left + 3.0, y2), 3.0, category_color);
    painter.text(
        Pos2::new(inner_left + 11.0, y2),
        Align2::LEFT_CENTER,
        metrics_line,
        egui::FontId::proportional(type_scale::FOOTNOTE),
        palette::TEXT_SECONDARY,
    );

    let y3 = rect.min.y + 51.0;
    painter.text(
        Pos2::new(inner_left, y3),
        Align2::LEFT_CENTER,
        date_label,
        egui::FontId::proportional(type_scale::FOOTNOTE),
        palette::TEXT_MUTED,
    );
    painter.text(
        Pos2::new(rect.max.x - 10.0, y3),
        Align2::RIGHT_CENTER,
        truncate_str(file_name, 22),
        egui::FontId::proportional(type_scale::FOOTNOTE),
        palette::TEXT_MUTED,
    );

    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// 项目类型对应的主题强调色
pub(crate) fn category_accent_color(cat: ScenarioCategory) -> Color32 {
    match cat {
        ScenarioCategory::Tracking => palette::accent(),
        ScenarioCategory::Static => palette::GREEN,
        ScenarioCategory::TargetSwitching => palette::VIOLET,
        ScenarioCategory::Other => palette::AMBER,
    }
}

/// 渲染侧边栏项目类型筛选药丸按钮（Apple 化：无描边，激活态为柔和强调色底 + 强调色文字）
pub(crate) fn render_category_filter_chip(
    ui: &mut egui::Ui,
    text: &str,
    active: bool,
    accent: Color32,
) -> egui::Response {
    let btn = egui::Button::new(
        RichText::new(text)
            .size(type_scale::FOOTNOTE)
            .bold()
            .color(if active {
                accent
            } else {
                palette::TEXT_SECONDARY
            }),
    )
    .fill(if active {
        palette::tint(accent, 52)
    } else {
        palette::BG_CARD_ALT
    })
    .stroke(Stroke::NONE)
    .rounding(Rounding::same(11.0))
    .min_size(Vec2::new(0.0, 22.0));
    ui.add(btn)
}

/// 历史侧栏「按日期筛选」弹出日历面板：有训练记录的可筛选日期用青绿色高亮着色并标注局数
pub(super) fn render_sidebar_calendar_popup(
    ui: &mut egui::Ui,
    lang: UiLang,
    available_dates: &[(String, usize)],
    selected_date_filter: &mut Option<String>,
    calendar_month: &mut Option<(i64, u32)>,
) {
    let today = today_days_local();
    let (cur_y, cur_m, _) = civil_from_days(today);
    let (view_y, view_m) = calendar_month.unwrap_or((cur_y, cur_m));

    let mut day_counts: std::collections::BTreeMap<i64, usize> = std::collections::BTreeMap::new();
    for (day_str, cnt) in available_dates {
        if let Some(d) = parse_ymd_days(day_str) {
            *day_counts.entry(d).or_insert(0) += *cnt;
        }
    }
    let selected_day_abs = selected_date_filter.as_deref().and_then(parse_ymd_days);

    let month_first = parse_ymd_days(&format!("{:04}-{:02}-01", view_y, view_m)).unwrap_or(today);
    let month_len = days_in_month(view_y, view_m) as i64;
    let offset = weekday_mon0(month_first) as i64;
    let n_rows = ((offset + month_len + 6) / 7).max(1);

    let mut month_runs = 0usize;
    let mut month_active_days = 0usize;
    for d in month_first..month_first + month_len {
        let cnt = day_counts.get(&d).copied().unwrap_or(0);
        if cnt > 0 {
            month_runs += cnt;
            month_active_days += 1;
        }
    }

    ui.set_min_width(260.0);
    ui.set_max_width(284.0);

    // 顶栏：翻月与快捷操作
    ui.horizontal(|ui| {
        if ui
            .small_button("‹")
            .on_hover_text(tr(lang, "上一个月", "Previous month"))
            .clicked()
        {
            *calendar_month = Some(if view_m == 1 {
                (view_y - 1, 12)
            } else {
                (view_y, view_m - 1)
            });
        }
        ui.label(
            RichText::new(match lang {
                UiLang::Zh => format!("{} 年 {} 月", view_y, view_m),
                UiLang::En => format!("{:04}-{:02}", view_y, view_m),
            })
            .size(12.5)
            .bold()
            .color(palette::TEXT_PRIMARY),
        );
        if ui
            .small_button("›")
            .on_hover_text(tr(lang, "下一个月", "Next month"))
            .clicked()
        {
            *calendar_month = Some(if view_m == 12 {
                (view_y + 1, 1)
            } else {
                (view_y, view_m + 1)
            });
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui
                .small_button(tr(lang, "全部", "All"))
                .on_hover_text(tr(lang, "清除日期筛选，查看全部对局", "Clear date filter"))
                .clicked()
            {
                *selected_date_filter = None;
                ui.memory_mut(|mem| mem.close_popup());
            }
            if (view_y, view_m) != (cur_y, cur_m)
                && ui
                    .small_button(tr(lang, "本月", "Today"))
                    .on_hover_text(tr(lang, "回到当前月份", "Jump to current month"))
                    .clicked()
            {
                *calendar_month = Some((cur_y, cur_m));
            }
        });
    });

    ui.add_space(4.0);

    // 7 列日历网格
    let gap = 3.0_f32;
    let cell_w = 34.0_f32;
    let cell_h = 32.0_f32;
    let header_h = 16.0_f32;
    let grid_w = cell_w * 7.0 + gap * 6.0;
    let grid_h = header_h + n_rows as f32 * cell_h + (n_rows as f32 - 1.0) * gap;
    let (resp, painter) = ui.allocate_painter(Vec2::new(grid_w, grid_h), Sense::click());
    let rect = resp.rect;

    let weekdays = match lang {
        UiLang::Zh => ["一", "二", "三", "四", "五", "六", "日"],
        UiLang::En => ["M", "T", "W", "T", "F", "S", "S"],
    };
    let col_x = |c: i64| rect.min.x + c as f32 * (cell_w + gap);
    for (c, lbl) in weekdays.iter().enumerate() {
        painter.text(
            Pos2::new(col_x(c as i64) + cell_w * 0.5, rect.min.y + 7.0),
            egui::Align2::CENTER_CENTER,
            *lbl,
            egui::FontId::proportional(10.0),
            palette::TEXT_MUTED,
        );
    }

    let hover = resp.hover_pos();
    let clicked_pos = if resp.clicked() {
        resp.interact_pointer_pos().or(hover)
    } else {
        None
    };

    for d in 1..=month_len {
        let idx = offset + d - 1;
        let r = idx / 7;
        let c = idx % 7;
        let cell = egui::Rect::from_min_size(
            Pos2::new(col_x(c), rect.min.y + header_h + r as f32 * (cell_h + gap)),
            Vec2::new(cell_w, cell_h),
        );
        let day_abs = month_first + d - 1;
        let runs = day_counts.get(&day_abs).copied().unwrap_or(0);
        let is_selected = selected_day_abs == Some(day_abs);
        let is_today = day_abs == today;

        // 配色：可筛选日期（runs > 0）用青绿色梯度高亮标记；已选中日期为亮青色；无记录日期为暗灰不可选
        let (fill_col, border_stroke, day_txt_col) = if is_selected {
            (
                palette::accent(),
                Stroke::new(1.5, palette::TEXT_PRIMARY),
                palette::TEXT_DARK,
            )
        } else if runs > 0 {
            let t = (runs as f32 / 12.0).clamp(0.25, 1.0);
            let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
            let emerald = Color32::from_rgb(
                mix(22, palette::GREEN.r()),
                mix(92, palette::GREEN.g()),
                mix(78, palette::GREEN.b()),
            );
            (
                emerald,
                Stroke::new(
                    1.0,
                    if is_today {
                        palette::AMBER
                    } else {
                        palette::TEAL
                    },
                ),
                if t >= 0.55 {
                    palette::TEXT_DARK
                } else {
                    palette::TEXT_PRIMARY
                },
            )
        } else if is_today {
            (
                palette::BG_CANVAS,
                Stroke::new(1.0, palette::border_accent()),
                palette::TEXT_SECONDARY,
            )
        } else {
            (
                palette::BG_CANVAS,
                Stroke::new(0.6, palette::tint(Color32::from_rgb(148, 159, 178), 25)),
                palette::TEXT_MUTED,
            )
        };

        painter.rect_filled(cell, Rounding::same(5.0), fill_col);
        painter.rect_stroke(cell, Rounding::same(5.0), border_stroke);

        painter.text(
            Pos2::new(
                cell.center().x,
                cell.min.y + if runs > 0 { 9.5 } else { cell_h * 0.5 },
            ),
            egui::Align2::CENTER_CENTER,
            format!("{}", d),
            egui::FontId::proportional(11.0),
            day_txt_col,
        );
        if runs > 0 {
            let chip_c = Pos2::new(cell.center().x, cell.min.y + 23.0);
            let chip_rect = egui::Rect::from_center_size(chip_c, Vec2::new(cell_w - 4.0, 12.0));
            painter.rect_filled(
                chip_rect,
                Rounding::same(3.0),
                Color32::from_rgba_premultiplied(8, 10, 14, 195),
            );
            painter.text(
                chip_c,
                egui::Align2::CENTER_CENTER,
                match lang {
                    UiLang::Zh => format!("{}局", runs),
                    UiLang::En => format!("{}r", runs),
                },
                egui::FontId::proportional(9.0),
                palette::accent(),
            );
        }

        if let Some(hp) = hover {
            if cell.contains(hp) && runs > 0 {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                painter.rect_stroke(
                    cell,
                    Rounding::same(5.0),
                    Stroke::new(1.5, palette::TEXT_PRIMARY),
                );
                let day_key = format_day_key(day_abs);
                let tip = match lang {
                    UiLang::Zh => format!("{} · {} 局记录\n点击筛选该日（再次点击取消）", day_key, runs),
                    UiLang::En => format!("{} · {} runs\nClick to filter (click again to clear)", day_key, runs),
                };
                resp.clone().on_hover_text(tip);
            }
        }
        if let Some(cp) = clicked_pos {
            if cell.contains(cp) && runs > 0 {
                let day_key = format_day_key(day_abs);
                if selected_date_filter.as_deref() == Some(day_key.as_str()) {
                    *selected_date_filter = None;
                } else {
                    *selected_date_filter = Some(day_key);
                }
                ui.memory_mut(|mem| mem.close_popup());
            }
        }
    }

    ui.add_space(6.0);
    // 底栏图例与当月统计
    ui.horizontal_wrapped(|ui| {
        let (s1, p1) = ui.allocate_painter(Vec2::splat(9.0), Sense::hover());
        p1.rect_filled(s1.rect, Rounding::same(2.0), palette::GREEN);
        ui.label(
            RichText::new(tr(lang, "可筛选日期", "Has Runs"))
                .size(10.0)
                .color(palette::TEXT_SECONDARY),
        );
        let (s2, p2) = ui.allocate_painter(Vec2::splat(9.0), Sense::hover());
        p2.rect_filled(s2.rect, Rounding::same(2.0), palette::accent());
        ui.label(
            RichText::new(tr(lang, "已选中", "Selected"))
                .size(10.0)
                .color(palette::TEXT_SECONDARY),
        );
        ui.label(
            RichText::new(match lang {
                UiLang::Zh => format!("· 当月 {} 天 / {} 局", month_active_days, month_runs),
                UiLang::En => format!("· {}d / {} runs", month_active_days, month_runs),
            })
            .size(10.0)
            .color(palette::TEXT_MUTED),
        );
    });

    if month_runs == 0 {
        if let Some((latest_day, _)) = available_dates.first() {
            if let Some(d_abs) = parse_ymd_days(latest_day) {
                let (ly, lm, _) = civil_from_days(d_abs);
                ui.add_space(4.0);
                if ui
                    .small_button(match lang {
                        UiLang::Zh => format!("跳至最近有记录月份 ({:04}-{:02})", ly, lm),
                        UiLang::En => format!("Jump to latest ({:04}-{:02})", ly, lm),
                    })
                    .clicked()
                {
                    *calendar_month = Some((ly, lm));
                }
            }
        }
    }
}
