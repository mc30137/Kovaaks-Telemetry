//! Tab 5 —— 局内逐发时序波形与全字段详情表（`src/gui/tabs/timeline.rs`）。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{self, *};

use crate::gui::app::{TabSharedContext, TelemetryTab};
use crate::gui::data::is_beam_tick_session;
use crate::gui::i18n::{tr, UiLang};
use crate::gui::local_insights::FocusYAxisHint;
use crate::gui::tabs::*;
use crate::gui::theme::{palette, RichTextExt};
use crate::gui::widgets::*;
use crate::types::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimelineYAxis {
    TotalTimeMs,
    RadialError,
    LandingRatio,
    PreClickDrift,
    FlickAngleDeg,
}

impl TimelineYAxis {
    fn label_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::TotalTimeMs => tr(lang, "四段总耗时 (ms)", "Total Reaction (ms)"),
            Self::RadialError => tr(lang, "径向误差 r_norm (R)", "Radial Error r_norm (R)"),
            Self::LandingRatio => tr(lang, "着陆比 (ratio)", "Landing Ratio"),
            Self::PreClickDrift => tr(lang, "点击前12ms漂移 (R)", "Pre-Click 12ms Drift (R)"),
            Self::FlickAngleDeg => tr(lang, "拉枪幅度 (°)", "Flick Angle (°)"),
        }
    }

    fn extract(self, s: &ShotEventRecord) -> f32 {
        match self {
            Self::TotalTimeMs => {
                s.ttfm_ms + s.primary_flick_ms + s.micro_corr_ms + s.trigger_delay_ms
            }
            Self::RadialError => s.r_norm,
            Self::LandingRatio => s.landing_ratio,
            Self::PreClickDrift => s.pre_click_drift_norm,
            Self::FlickAngleDeg => s.flick_angle_deg,
        }
    }

    fn reference_line_i18n(self, lang: UiLang) -> Option<(f32, &'static str, Color32)> {
        match self {
            Self::TotalTimeMs => None,
            Self::RadialError => Some((1.0, tr(lang, "命中边界 r=1.0R", "Hit Edge r=1.0R"), palette::AMBER)),
            Self::LandingRatio => Some((1.0, tr(lang, "理想着陆 1.0", "Ideal Landing 1.0"), palette::accent())),
            Self::PreClickDrift => Some((0.15, tr(lang, "牵拉警戒 0.15R", "Pull Alert 0.15R"), palette::RED)),
            Self::FlickAngleDeg => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShotSort {
    IdAsc,
    TotalTimeDesc,
    RadialErrorDesc,
    FlickAngleDesc,
}

impl ShotSort {
    fn label_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::IdAsc => tr(lang, "按序号", "By #"),
            Self::TotalTimeDesc => tr(lang, "按总耗时降序", "Total Time ↓"),
            Self::RadialErrorDesc => tr(lang, "按脱靶误差降序", "Radial Err ↓"),
            Self::FlickAngleDesc => tr(lang, "按拉枪角度降序", "Flick Angle ↓"),
        }
    }
}

// ============================================================================
// Tab 5: 局内 60s 逐发时序波形图与全字段详情表 (Timeline & Shot Inspector)
// ============================================================================

// 只读取逐发报告的扇区。3D 局记录起点到主拉枪结束时目标的方向，不是准心实际轨迹。
const FLICK_DIRECTIONS: [(&str, &str, &str); 8] = [
    ("E", "右 E", "Right E"),
    ("NE", "右上 NE", "Up-right NE"),
    ("N", "上 N", "Up N"),
    ("NW", "左上 NW", "Up-left NW"),
    ("W", "左 W", "Left W"),
    ("SW", "左下 SW", "Down-left SW"),
    ("S", "下 S", "Down S"),
    ("SE", "右下 SE", "Down-right SE"),
];

/// 官方时长可能略短于末发。显示上界按滑杆的 0.1 秒精度向上取整，避免拖到头仍漏掉末发。
fn timeline_end_sec(report: &AiCoachSessionReport) -> f32 {
    let end = std::iter::once(report.session_meta.duration_sec)
        .chain(report.shot_events.iter().map(|shot| shot.t_ms / 1000.0))
        .filter(|&t| (t as f32).is_finite())
        .fold(10.0, f64::max);
    ((end * 10.0).ceil() / 10.0) as f32
}

pub(crate) struct TimelineInspectorTab {
    y_axis: TimelineYAxis,
    filter: ShotFilter,
    direction: Option<&'static str>,
    sort: ShotSort,
    time_window_sec: [f32; 2],
    decimate_waveform: bool,
}

impl Default for TimelineInspectorTab {
    fn default() -> Self {
        Self {
            y_axis: TimelineYAxis::TotalTimeMs,
            filter: ShotFilter::All,
            direction: None,
            sort: ShotSort::IdAsc,
            time_window_sec: [0.0, 60.0],
            decimate_waveform: true,
        }
    }
}

impl TimelineInspectorTab {
    fn reset_filters(&mut self) {
        self.filter = ShotFilter::All;
        self.direction = None;
    }

    fn matches(&self, shot: &ShotEventRecord) -> bool {
        self.filter.matches(shot) && self.direction.is_none_or(|d| shot.direction_sector == d)
    }

    fn render_filters(&mut self, ui: &mut Ui, report: &AiCoachSessionReport, lang: UiLang) {
        let click = !is_beam_tick_session(report);
        let has_sector =
            |d: &str| click && report.shot_events.iter().any(|s| s.direction_sector == d);
        // 切到无此扇区的报告时，不能留下不可撤销的隐藏条件。
        if self.direction.is_some_and(|d| !has_sector(d)) {
            self.direction = None;
        }
        ui.horizontal_wrapped(|ui| {
            // ComboBox 内部使用不换行的横排容器，置首让后面的单项按钮自然换行。
            let mut choices = FLICK_DIRECTIONS
                .into_iter()
                .filter(|(d, _, _)| has_sector(d))
                .peekable();
            if choices.peek().is_some() {
                let label = tr(lang, "拉枪方向", "Flick");
                let value = self.direction.unwrap_or(tr(lang, "全部", "All"));
                egui::ComboBox::from_id_source("timeline_flick_direction")
                    .selected_text(format!("{label}: {value}"))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.direction,
                            None,
                            tr(lang, "全部方向", "All directions"),
                        );
                        for (d, zh, en) in choices {
                            ui.selectable_value(&mut self.direction, Some(d), tr(lang, zh, en));
                        }
                    })
                    .response
                    .on_hover_text(tr(
                        lang,
                        "按报告记录的扇区筛选。3D 局从拉枪起点指向主拉枪结束时的目标，不是目标运动或脱靶偏移方向。",
                        "Uses the recorded sector. In 3D runs it points from the starting aim to the target at the end of the primary flick, not the target’s motion or miss offset.",
                    ));
            }
            ui.label(
                RichText::new(tr(lang, "筛选:", "Filter:"))
                    .size(12.0)
                    .color(palette::TEXT_SECONDARY),
            );
            for f in [
                ShotFilter::All,
                ShotFilter::HitsOnly,
                ShotFilter::MissesOnly,
                ShotFilter::OvershootOnly,
                ShotFilter::UndershootOnly,
                ShotFilter::HighClickDrift,
            ] {
                ui.selectable_value(&mut self.filter, f, f.label_i18n(lang));
            }
        });
    }

    /// 外部卡片点击问题发号时调用：自动切换到对应诊断纵轴，并将时间窗口聚焦到该发前后 ±4 秒。
    pub(crate) fn focus_shot(
        &mut self,
        shot_id: u32,
        axis_hint: FocusYAxisHint,
        report: &AiCoachSessionReport,
    ) {
        self.reset_filters();
        self.sort = ShotSort::IdAsc;
        self.y_axis = match axis_hint {
            FocusYAxisHint::TotalTimeMs => TimelineYAxis::TotalTimeMs,
            FocusYAxisHint::RadialError => TimelineYAxis::RadialError,
            FocusYAxisHint::LandingRatio => TimelineYAxis::LandingRatio,
            FocusYAxisHint::PreClickDrift => TimelineYAxis::PreClickDrift,
            FocusYAxisHint::FlickAngleDeg => TimelineYAxis::FlickAngleDeg,
        };
        if let Some(shot) = report.shot_events.iter().find(|s| s.shot_id == shot_id) {
            let t_sec = (shot.t_ms / 1000.0) as f32;
            if !t_sec.is_finite() {
                return;
            }
            let max_dur = timeline_end_sec(report);
            let mut start = (t_sec - 4.0).max(0.0);
            let mut end = (t_sec + 4.0).min(max_dur);
            if end - start < 2.0 {
                end = (start + 2.0).min(max_dur);
                start = (end - 2.0).max(0.0);
            }
            self.time_window_sec = [start, end];
        }
    }
}

impl TelemetryTab for TimelineInspectorTab {
    fn name(&self) -> &'static str {
        "逐发时序"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let lang = ctx_state.lang;

        if report.session_meta.integrity_check.mixed_weapon_mechanism {
            ui.label(crate::gui::data::mixed_mechanism_label(lang));
            return;
        }
        // 其他页也能直接选中某发。先让外部选中项可见，再响应本页新的筛选。
        if let Some(id) = *ctx_state.selected_shot_id {
            if report
                .shot_events
                .iter()
                .find(|s| s.shot_id == id)
                .is_some_and(|s| !self.matches(s))
            {
                self.reset_filters();
            }
        }
        self.render_filters(ui, report, lang);
        ui.add_space(6.0);
        let max_dur = timeline_end_sec(report);
        // 图表、前后跳转、详情表共用同一批事件。图表再按时间窗裁剪，仅详情表按列排序。
        let mut rows: Vec<_> = report
            .shot_events
            .iter()
            .filter(|s| self.matches(s))
            .collect();

        // 若从即时诊断卡片点击跳转或选中了某发，在顶部高亮展示该发焦点检查条
        if let Some(sel_id) = *ctx_state.selected_shot_id {
            if let Some(idx) = rows.iter().position(|s| s.shot_id == sel_id) {
                let s = rows[idx];
                let total_ms =
                    s.ttfm_ms + s.primary_flick_ms + s.micro_corr_ms + s.trigger_delay_ms;
                egui::Frame::none()
                    .fill(palette::BG_CARD_ALT)
                    .stroke(Stroke::new(1.2, palette::GOLD))
                    .rounding(Rounding::same(10.0))
                    .inner_margin(Margin::symmetric(14.0, 10.0))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            render_mini_pill(
                                ui,
                                &format!("#{} @ {:.2}s", s.shot_id, s.t_ms / 1000.0),
                                palette::GOLD,
                            );
                            render_mini_pill(
                                ui,
                                if s.is_hit {
                                    tr(lang, "命中 HIT", "HIT")
                                } else {
                                    tr(lang, "脱靶 MISS", "MISS")
                                },
                                if s.is_hit {
                                    palette::GREEN
                                } else {
                                    palette::RED
                                },
                            );
                            ui.label(
                                RichText::new(format!(
                                    "(u={:+.2}R, v={:+.2}R, r={:.2}R)  •  TTFS {:.0}ms  •  {} ({:.2})  •  12ms={:.3}R",
                                    s.u_norm,
                                    s.v_norm,
                                    s.r_norm,
                                    total_ms,
                                    s.landing_type,
                                    s.landing_ratio,
                                    s.pre_click_drift_norm
                                ))
                                .size(11.5)
                                .color(palette::TEXT_PRIMARY),
                            );
                        });
                        // 详情文字可能跨行，导航独占一行，避免覆盖末行。
                        ui.horizontal_wrapped(|ui| {
                            if idx > 0
                                && ui.small_button(tr(lang, "← 上一发", "← Prev")).clicked()
                            {
                                *ctx_state.selected_shot_id = Some(rows[idx - 1].shot_id);
                            }
                            if idx + 1 < rows.len()
                                && ui.small_button(tr(lang, "下一发 →", "Next →")).clicked()
                            {
                                *ctx_state.selected_shot_id = Some(rows[idx + 1].shot_id);
                            }
                            if ui.small_button(tr(lang, "查看全时段", "Full Run")).clicked() {
                                self.time_window_sec = [0.0, max_dur];
                            }
                            if ui.small_button(tr(lang, "取消聚焦", "Clear")).clicked() {
                                *ctx_state.selected_shot_id = None;
                            }
                        });
                    });
                ui.add_space(8.0);
            } else {
                *ctx_state.selected_shot_id = None;
            }
        }

        // 上半部：局内逐发时序图（支持时间区间缩放与大体积 Tracking 会话自适应抽稀）
        render_section_card(
            ui,
            tr(
                lang,
                "局内逐发时序波形图 (Shot-by-Shot Timeline)",
                "Shot-by-Shot Timeline",
            ),
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "纵轴指标:", "Y Axis:"))
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                    );
                    for mode in [
                        TimelineYAxis::TotalTimeMs,
                        TimelineYAxis::RadialError,
                        TimelineYAxis::LandingRatio,
                        TimelineYAxis::PreClickDrift,
                        TimelineYAxis::FlickAngleDeg,
                    ] {
                        ui.selectable_value(&mut self.y_axis, mode, mode.label_i18n(lang));
                    }
                    if report.shot_events.len() > 800 {
                        ui.add_space(8.0);
                        ui.checkbox(
                            &mut self.decimate_waveform,
                            tr(lang, "大样本包络抽稀渲染", "Decimate Large Waveform"),
                        );
                    }
                });
                ui.add_space(4.0);
                if self.time_window_sec[1] > max_dur + 5.0
                    || self.time_window_sec[1] <= self.time_window_sec[0]
                {
                    self.time_window_sec = [0.0, max_dur];
                }
                let start_t = self.time_window_sec[0];
                let end_min = (start_t + 1.0).min(max_dur);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "时间轴缩放窗口 (s):", "Time Window (s):"))
                            .size(11.5)
                            .color(palette::TEXT_SECONDARY),
                    );
                    let [start, end] = &mut self.time_window_sec;
                    for (value, range, label) in [
                        (
                            start,
                            0.0..=(max_dur - 2.0).max(1.0),
                            tr(lang, "起点", "Start"),
                        ),
                        (end, end_min..=max_dur, tr(lang, "终点", "End")),
                    ] {
                        // 让滑杆、数值与标签作为一个整体自然换行，避免撑宽下方波形。
                        let size = vec2(
                            ui.spacing().slider_width + 120.0,
                            ui.spacing().interact_size.y,
                        );
                        ui.allocate_ui_with_layout(
                            size,
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.add(
                                    egui::Slider::new(value, range)
                                        .text(label)
                                        .fixed_decimals(1),
                                );
                            },
                        );
                    }
                    if ui.small_button(tr(lang, "全时段", "Full")).clicked() {
                        self.time_window_sec = [0.0, max_dur];
                    }
                    if max_dur >= 60.0 {
                        if ui.small_button(tr(lang, "前20s", "0-20s")).clicked() {
                            self.time_window_sec = [0.0, 20.0];
                        }
                        if ui.small_button(tr(lang, "中20s", "20-40s")).clicked() {
                            self.time_window_sec = [20.0, 40.0];
                        }
                        if ui.small_button(tr(lang, "后20s", "40s+")).clicked() {
                            self.time_window_sec = [40.0, max_dur];
                        }
                    }
                });
                ui.add_space(6.0);
                self.draw_timeline_chart(ui, report, &rows, max_dur, ctx_state);
            },
        );

        ui.add_space(10.0);

        // 下半部：全字段逐发详情表
        render_section_card(
            ui,
            tr(
                lang,
                "全字段逐发详情表 (Shot Events Inspector)",
                "Shot Events Inspector",
            ),
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(lang, "排序:", "Sort:"))
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                    );
                    for s in [
                        ShotSort::IdAsc,
                        ShotSort::TotalTimeDesc,
                        ShotSort::RadialErrorDesc,
                        ShotSort::FlickAngleDesc,
                    ] {
                        ui.selectable_value(&mut self.sort, s, s.label_i18n(lang));
                    }
                });
                ui.add_space(6.0);

                match self.sort {
                    ShotSort::IdAsc => rows.sort_by_key(|s| s.shot_id),
                    ShotSort::TotalTimeDesc => rows.sort_by(|a, b| {
                        let ta =
                            a.ttfm_ms + a.primary_flick_ms + a.micro_corr_ms + a.trigger_delay_ms;
                        let tb =
                            b.ttfm_ms + b.primary_flick_ms + b.micro_corr_ms + b.trigger_delay_ms;
                        tb.total_cmp(&ta)
                    }),
                    ShotSort::RadialErrorDesc => rows.sort_by(|a, b| b.r_norm.total_cmp(&a.r_norm)),
                    ShotSort::FlickAngleDesc => {
                        rows.sort_by(|a, b| b.flick_angle_deg.total_cmp(&a.flick_angle_deg))
                    }
                }

                ui.label(
                    RichText::new(match lang {
                        UiLang::Zh => format!(
                            "匹配 {} / {} 发记录",
                            rows.len(),
                            report.shot_events.len()
                        ),
                        UiLang::En => format!(
                            "Matched {} / {} shots",
                            rows.len(),
                            report.shot_events.len()
                        ),
                    })
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                );
                ui.add_space(4.0);

                egui::ScrollArea::both()
                    .id_source("shot_events_table_scroll")
                    .max_height(340.0)
                    .show(ui, |ui| {
                        egui::Grid::new("shot_events_detail_grid")
                            .striped(true)
                            .spacing([10.0, 5.0])
                            .show(ui, |ui| {
                                for h in [
                                    "#",
                                    tr(lang, "时间(s)", "Time(s)"),
                                    tr(lang, "结果", "Res"),
                                    "(u, v, r)",
                                    tr(lang, "靶距/半径(cm)", "Dist/Rad(cm)"),
                                    tr(lang, "拉枪角(°)", "Angle(°)"),
                                    tr(lang, "方向", "Dir"),
                                    tr(lang, "着陆类型(比例)", "Landing(Ratio)"),
                                    "TTFM",
                                    tr(lang, "主拉枪", "Flick"),
                                    tr(lang, "微调", "Micro"),
                                    tr(lang, "扳机", "Trig"),
                                    tr(lang, "总耗时", "Total"),
                                    tr(lang, "路径效率", "Path Eff"),
                                    tr(lang, "点击漂移", "Drift"),
                                    tr(lang, "定位", "Locate"),
                                ] {
                                    ui.label(
                                        RichText::new(h).size(11.0).bold().color(palette::accent()),
                                    );
                                }
                                ui.end_row();

                                for shot in rows.iter().copied().take(600) {
                                    let is_sel = *ctx_state.selected_shot_id == Some(shot.shot_id);
                                    let total_ms = shot.ttfm_ms
                                        + shot.primary_flick_ms
                                        + shot.micro_corr_ms
                                        + shot.trigger_delay_ms;

                                    let id_color = if is_sel {
                                        palette::GOLD
                                    } else {
                                        palette::TEXT_PRIMARY
                                    };
                                    ui.label(
                                        RichText::new(if is_sel {
                                            format!("▶ {}", shot.shot_id)
                                        } else {
                                            format!("{}", shot.shot_id)
                                        })
                                        .bold()
                                        .color(id_color),
                                    );

                                    ui.label(format!("{:.2}", shot.t_ms / 1000.0));

                                    ui.label(
                                        RichText::new(if shot.is_hit { "HIT" } else { "MISS" })
                                            .bold()
                                            .color(if shot.is_hit {
                                                palette::GREEN
                                            } else {
                                                palette::RED
                                            }),
                                    );

                                    ui.label(format!(
                                        "({:+.2}, {:+.2}, {:.2})",
                                        shot.u_norm, shot.v_norm, shot.r_norm
                                    ));
                                    ui.label(format!(
                                        "{:.0}/{:.1}",
                                        shot.target_dist_cm, shot.target_radius_cm
                                    ));
                                    ui.label(format!("{:.1}°", shot.flick_angle_deg));
                                    ui.label(&shot.direction_sector);

                                    ui.label(
                                        RichText::new(format!(
                                            "{} ({:.2})",
                                            short_landing_label(&shot.landing_type, lang),
                                            shot.landing_ratio
                                        ))
                                        .color(landing_type_color(&shot.landing_type)),
                                    );

                                    ui.label(format!("{:.0}", shot.ttfm_ms));
                                    ui.label(format!("{:.0}", shot.primary_flick_ms));
                                    ui.label(format!("{:.0}", shot.micro_corr_ms));
                                    ui.label(format!("{:.0}", shot.trigger_delay_ms));
                                    ui.label(
                                        RichText::new(format!("{:.0}ms", total_ms))
                                            .bold()
                                            .color(palette::TEXT_PRIMARY),
                                    );
                                    ui.label(format!("{:.1}%", shot.path_eff * 100.0));
                                    ui.label(
                                        RichText::new(format!("{:.3}R", shot.pre_click_drift_norm))
                                            .color(if shot.pre_click_drift_norm > 0.15 {
                                                palette::RED
                                            } else {
                                                palette::TEXT_SECONDARY
                                            }),
                                    );

                                    ui.horizontal(|ui| {
                                        if ctx_state.replay.is_some_and(|r| {
                                            r.shot_time_ms(shot.shot_id, report).is_some()
                                        }) && !ctx_state.is_aggregated_view
                                            && ui
                                                .small_button(tr(lang, "▶ 慢放", "▶ Slow motion"))
                                                .clicked()
                                        {
                                            *ctx_state.requested_replay_shot = Some(shot.shot_id);
                                        }
                                        if ui.small_button(tr(lang, "定位", "Locate")).clicked() {
                                            *ctx_state.selected_shot_id = Some(shot.shot_id);
                                            *ctx_state.requested_tab = Some(ActiveTabId::Heatmap);
                                        }
                                    });
                                    ui.end_row();
                                }
                            });
                    });
            },
        );
    }
}

impl TimelineInspectorTab {
    fn draw_timeline_chart(
        &self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        rows: &[&ShotEventRecord],
        full_dur: f32,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let lang = ctx_state.lang;
        let width = ui.available_width().max(320.0);
        let height = 220.0;
        let (response, painter) = ui.allocate_painter(Vec2::new(width, height), Sense::click());
        let rect = response.rect;

        painter.rect_filled(rect, Rounding::same(10.0), palette::BG_CANVAS);
        painter.rect_stroke(rect, Rounding::same(10.0), Stroke::new(1.0, palette::BORDER));

        let plot_rect = Rect::from_min_max(
            Pos2::new(rect.min.x + 54.0, rect.min.y + 16.0),
            Pos2::new(rect.max.x - 18.0, rect.max.y - 32.0),
        );

        let x_min = self.time_window_sec[0].clamp(0.0, full_dur - 0.5);
        let x_max = self.time_window_sec[1].clamp(x_min + 0.5, full_dur);

        // 仅收集当前时间窗口且符合筛选条件的事件
        let mut window_shots: Vec<&ShotEventRecord> = rows
            .iter()
            .copied()
            .filter(|s| {
                let ts = (s.t_ms / 1000.0) as f32;
                ts >= x_min && ts <= x_max
            })
            .collect();
        if window_shots.is_empty() {
            let message = if report.shot_events.is_empty() {
                tr(lang, "暂无逐发事件数据", "No shot event data")
            } else if rows.is_empty() {
                tr(
                    lang,
                    "没有符合筛选条件的记录",
                    "No shots match these filters",
                )
            } else {
                tr(
                    lang,
                    "当前时间窗内无匹配记录，可查看全时段",
                    "No matches in this window. Try Full.",
                )
            };
            painter.text(
                plot_rect.center(),
                Align2::CENTER_CENTER,
                message,
                FontId::proportional(13.0),
                palette::TEXT_MUTED,
            );
            return;
        }
        window_shots.sort_by(|a, b| a.t_ms.total_cmp(&b.t_ms));

        let mut y_max = window_shots
            .iter()
            .map(|s| self.y_axis.extract(s))
            .fold(0.5_f32, f32::max)
            * 1.12;
        if let Some((ref_v, _, _)) = self.y_axis.reference_line_i18n(lang) {
            y_max = y_max.max(ref_v * 1.25);
        }
        let y_min = 0.0_f32;

        let to_screen = |t_sec: f32, yv: f32| -> Pos2 {
            let tx = ((t_sec - x_min) / (x_max - x_min).max(1e-4)).clamp(0.0, 1.0);
            let ty = ((yv - y_min) / (y_max - y_min).max(1e-4)).clamp(0.0, 1.0);
            Pos2::new(
                plot_rect.min.x + tx * plot_rect.width(),
                plot_rect.max.y - ty * plot_rect.height(),
            )
        };

        draw_cartesian_grid(
            &painter,
            plot_rect,
            crate::gui::widgets::PlotAxis {
                min: x_min, max: x_max, label: tr(lang, "对局时间 (s)", "Time (s)"),
            },
            crate::gui::widgets::PlotAxis {
                min: y_min, max: y_max, label: self.y_axis.label_i18n(lang),
            },
        );

        // 连续跟靶 / 无击杀场景（光束武器逐 tick 间隔 ~10ms/20ms 或低耗时）自动提示：避免被误读为单发点击反应耗时
        if matches!(self.y_axis, TimelineYAxis::TotalTimeMs) {
            let mut totals: Vec<f32> = window_shots.iter().map(|s| self.y_axis.extract(s)).collect();
            totals.sort_by(|a, b| a.total_cmp(b));
            let med = totals[totals.len() / 2];
            if (report.tracking_analysis.applicable && med < 35.0) || med < 5.0 {
                painter.text(
                    Pos2::new(plot_rect.min.x + 8.0, plot_rect.min.y + 6.0),
                    Align2::LEFT_TOP,
                    match lang {
                        UiLang::Zh => format!(
                            "连续跟靶/光束武器：逐 tick 间隔中位 {:.1} ms（非单发点击反应耗时）· 建议切换 r_norm / 拉枪幅度纵轴",
                            med
                        ),
                        UiLang::En => format!(
                            "Beam/tracking tick interval median {:.1} ms (not reaction time) · switch Y-axis to r_norm / Flick Angle",
                            med
                        ),
                    },
                    FontId::proportional(10.0),
                    palette::TEXT_MUTED,
                );
            }
        }

        // 阈值参考线
        if let Some((ref_v, ref_lbl, ref_col)) = self.y_axis.reference_line_i18n(lang) {
            let y_ref = to_screen(x_min, ref_v).y;
            draw_dashed_line(
                &painter,
                Pos2::new(plot_rect.min.x, y_ref),
                Pos2::new(plot_rect.max.x, y_ref),
                Stroke::new(1.4, ref_col),
                6.0,
                4.0,
            );
            painter.text(
                Pos2::new(plot_rect.max.x - 4.0, y_ref - 4.0),
                Align2::RIGHT_BOTTOM,
                ref_lbl,
                FontId::proportional(10.0),
                ref_col,
            );
        }

        // 大体积 Tracking 会话（如 Whisphere 3003 条、SmoothBot 4788 条）自适应抽稀预算
        let n_win = window_shots.len();
        let stride = if self.decimate_waveform && n_win > 600 {
            (n_win / 500).max(1)
        } else {
            1
        };

        let mut prev_pt: Option<Pos2> = None;
        for (idx, shot) in window_shots.iter().enumerate() {
            let is_sel = *ctx_state.selected_shot_id == Some(shot.shot_id);
            if stride > 1 && idx % stride != 0 && !is_sel {
                continue;
            }
            let pt = to_screen((shot.t_ms / 1000.0) as f32, self.y_axis.extract(shot));
            if let Some(pp) = prev_pt {
                painter.line_segment(
                    [pp, pt],
                    Stroke::new(1.0, palette::AXIS_LINE),
                );
            }
            prev_pt = Some(pt);
        }

        // 散点与交互
        let hover_pos = response.hover_pos();
        let mut hovered_shot: Option<&ShotEventRecord> = None;
        let mut best_dist = 10.0_f32;

        for (idx, shot) in window_shots.iter().enumerate() {
            let is_sel = *ctx_state.selected_shot_id == Some(shot.shot_id);
            if stride > 1 && idx % stride != 0 && !is_sel {
                continue;
            }
            let pt = to_screen((shot.t_ms / 1000.0) as f32, self.y_axis.extract(shot));
            let col = if shot.is_hit {
                palette::GREEN
            } else {
                palette::RED
            };
            let r = if is_sel { 5.6 } else { 3.3 };
            painter.circle_filled(pt, r, col);
            if is_sel {
                painter.circle_stroke(pt, r + 3.0, Stroke::new(2.0, palette::GOLD));
            }

            if let Some(hp) = hover_pos {
                let d = hp.distance(pt);
                if d < best_dist {
                    best_dist = d;
                    hovered_shot = Some(shot);
                }
            }
        }

        if response.clicked() {
            if let Some(shot) = hovered_shot {
                *ctx_state.selected_shot_id = Some(shot.shot_id);
            }
        }
        if let Some(shot) = hovered_shot {
            response.on_hover_ui_at_pointer(|ui| {
                render_shot_tooltip(ui, shot, lang);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flick_direction_intersects_result_without_guessing_missing_sectors() {
        let mut tab = TimelineInspectorTab {
            filter: ShotFilter::MissesOnly,
            ..Default::default()
        };
        for (d, _, _) in FLICK_DIRECTIONS {
            tab.direction = Some(d);
            let mut shot = ShotEventRecord {
                direction_sector: d.into(),
                ..Default::default()
            };
            assert!(tab.matches(&shot));
            shot.is_hit = true;
            assert!(!tab.matches(&shot));
            shot.is_hit = false;
            for other in ["E", "NE", "UNKNOWN", ""] {
                shot.direction_sector = other.into();
                assert_eq!(tab.matches(&shot), d == other);
            }
        }
        tab.direction = None;
        assert!(tab.matches(&ShotEventRecord::default()));
    }

    #[test]
    fn external_focus_restores_both_filters_and_time_window() {
        let mut tab = TimelineInspectorTab {
            direction: Some("NW"),
            filter: ShotFilter::OvershootOnly,
            ..Default::default()
        };
        let report = AiCoachSessionReport {
            shot_events: vec![ShotEventRecord {
                shot_id: 42,
                t_ms: 5000.0,
                ..Default::default()
            }],
            ..Default::default()
        };
        tab.focus_shot(42, FocusYAxisHint::RadialError, &report);
        assert!(tab.matches(&report.shot_events[0]));
        assert_eq!(tab.filter, ShotFilter::All);
        assert_eq!(tab.direction, None);
        assert_eq!(tab.time_window_sec, [1.0, 9.0]);
    }

    #[test]
    fn full_window_and_focus_include_recorded_shots_after_the_official_end() {
        let mut report = AiCoachSessionReport::default();
        report.session_meta.duration_sec = 60.0;
        report.shot_events.push(ShotEventRecord {
            shot_id: 3,
            direction_sector: "NE".into(),
            t_ms: 60_200.0,
            ..Default::default()
        });
        let mut tab = TimelineInspectorTab::default();
        assert_eq!(timeline_end_sec(&report), 60.2);
        tab.focus_shot(3, FocusYAxisHint::TotalTimeMs, &report);
        assert_eq!(tab.time_window_sec[1], 60.2);
        report.shot_events[0].t_ms = 60_201.0;
        assert_eq!(timeline_end_sec(&report), 60.3);
        report.shot_events[0].t_ms = f64::INFINITY;
        assert_eq!(timeline_end_sec(&report), 60.0);
        assert_eq!(report.session_meta.duration_sec, 60.0);
    }

    #[test]
    fn narrow_filter_bar_resets_absent_and_beam_directions() {
        for lang in [UiLang::Zh, UiLang::En] {
            for zoom in [1.0, 1.35] {
                let ctx = egui::Context::default();
                crate::gui::theme::configure_visuals_and_fonts(&ctx);
                ctx.set_zoom_factor(zoom);
                let _ = ctx.run(Default::default(), |_| {});
                for (d, beam, expected) in [
                    ("NW", false, Some("NW")),
                    ("NE", false, None),
                    ("UNKNOWN", false, None),
                    ("NW", true, None),
                ] {
                    let mut tab = TimelineInspectorTab {
                        direction: Some("NW"),
                        filter: ShotFilter::UndershootOnly,
                        ..Default::default()
                    };
                    let report = AiCoachSessionReport {
                        shot_events: vec![ShotEventRecord {
                            direction_sector: d.into(),
                            ..Default::default()
                        }],
                        is_beam_tracking_session: beam,
                        ..Default::default()
                    };
                    let input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            vec2(720.0, 840.0) / zoom,
                        )),
                        ..Default::default()
                    };
                    let _ = ctx.run(input, |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let right = ui.max_rect().right();
                            tab.render_filters(ui, &report, lang);
                            assert!(
                                ui.min_rect().right() <= right + 1.0,
                                "{lang:?} {zoom} {d} {beam} {:?} > {right}",
                                ui.min_rect()
                            );
                        });
                    });
                    assert_eq!(tab.direction, expected);
                    assert_eq!(tab.filter, ShotFilter::UndershootOnly);
                }
            }
        }
    }
}
