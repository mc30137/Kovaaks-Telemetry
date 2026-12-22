//! Presentation only: qualifying, ordering, deduplication and cooldowns belong to the model.
use super::{pace_label, palette, tr, HistoryRunRow, Review, UiLang};
use crate::gui::data::format_epoch_ms_short_local as when;
use crate::gui::score_sectors::{
    progress::{GapPattern, Metric, MetricKind},
    Calibration, Highlight, HighlightKind, Record, Sector,
};
use crate::gui::{
    celebration::{CelebrationFrame, CelebrationMode, CelebrationThresholds, CelebrationTier},
    motion::{self, MotionTokens},
    theme::{semibold_font, type_scale, RichTextExt},
    widgets::{lerp_color, paint_left_accent_bar, show_inset},
};
use eframe::egui;

fn metric_name(lang: UiLang, kind: MetricKind) -> &'static str {
    match kind {
        MetricKind::PeakHold => tr(lang, "巅峰维持时间", "Peak hold"),
        MetricKind::Floor => tr(lang, "得分下限（P10）", "Score floor (P10)"),
        MetricKind::Stability => tr(lang, "得分离散度（MAD）", "Score spread (MAD)"),
        MetricKind::RepeatRate => tr(lang, "高分复现率", "High-score repeat rate"),
        MetricKind::Realization => tr(lang, "理论分兑现率", "Theoretical conversion"),
    }
}

fn metric_text(lang: UiLang, m: &Metric) -> String {
    let unit = match m.kind {
        MetricKind::PeakHold => tr(lang, " 秒", "s"),
        MetricKind::Stability | MetricKind::Floor => tr(lang, " 分", " pts"),
        MetricKind::RepeatRate | MetricKind::Realization => "%",
    };
    format!(
        "{} · {:.2}{unit} → {:.2}{unit}",
        metric_name(lang, m.kind),
        m.before,
        m.after
    )
}

fn record_note(lang: UiLang, old: &Record, now: u64, value: f64) -> Option<String> {
    if old.at == 0 || old.at >= now {
        return None;
    }
    let days = (now - old.at) / 86_400_000;
    let count = old.attempts;
    let mut note = match lang {
        UiLang::Zh => format!("已核验记录：原纪录保持 {days} 天，期间 {count} 次同条件挑战。"),
        UiLang::En => {
            format!("Verified history: held {days} days, with {count} intervening attempts.")
        }
    };
    if old.previous > 0. && value > old.previous {
        let pct = (value - old.previous) / old.previous * 100.;
        note.push_str(&format!(" +{pct:.2}%"));
    }
    Some(note)
}

fn event_text(lang: UiLang, r: &Review, h: &Highlight) -> Option<String> {
    use HighlightKind::*;
    if let Progress(i) = h.kind {
        return r.progress.metrics.get(i).map(|m| metric_text(lang, m));
    }
    if h.kind == Bottleneck {
        let b = r.progress.bottleneck.as_ref()?;
        let pattern = match b.pattern {
            GapPattern::Occasional => tr(lang, "偶发", "occasional"),
            GapPattern::Mixed => tr(lang, "间歇", "intermittent"),
            GapPattern::Persistent => tr(lang, "持续", "persistent"),
        };
        return Some(match lang{
            UiLang::Zh=>format!("可改善 S{} · {}–{} 秒：本局 {:.2}，历史 P90 {:.2}（{} 局参照），差 {:.2} 分（{pattern}，此前 5 局中 {} 局）。",b.sector+1,h.start,h.end,b.score,b.target,b.reference_count,b.gap,b.repeated),
            UiLang::En=>format!("Opportunity S{} · {}–{}s: {:.2} vs P90 {:.2} ({} reference runs), {:.2} pts short ({pattern}; {} of the previous 5).",b.sector+1,h.start,h.end,b.score,b.target,b.reference_count,b.gap,b.repeated),
        });
    }
    let title = match h.kind {
        Overall => tr(lang, "本局刷新总分纪录", "New overall best").into(),
        AllTime => tr(lang, "历史赛段新纪录", "New all-time stint").into(),
        Recent => tr(lang, "近期赛段新纪录", "New recent stint").into(),
        Exceptional => tr(lang, "卓越赛段", "Exceptional stint").into(),
        Fixed(i) => format!("S{} {}", i + 1, tr(lang, "赛段新纪录", "sector best")),
        _ => return None,
    };
    let ref_name = match h.kind {
        Exceptional => tr(lang, "同期 P95", "aligned P95"),
        AllTime | Recent | Fixed(_) => tr(lang, "原同期纪录", "prior best at this interval"),
        _ => tr(lang, "原纪录", "prior best"),
    };
    let len = h.end.saturating_sub(h.start);
    let delta = h.score - h.reference;
    Some(match lang{
        UiLang::Zh=>format!("{title} · {}–{} 秒（{len} 秒）\n{:.2} 分，{ref_name} {:.2}，提升 {delta:.2} 分（{} 局可比记录）。",h.start,h.end,h.score,h.reference,h.n),
        UiLang::En=>format!("{title} · {}–{}s ({len}s)\n{:.2} pts, {ref_name} {:.2}; +{delta:.2} pts ({} matched runs).",h.start,h.end,h.score,h.reference,h.n),
    })
}

fn inspect_progress(ui: &mut egui::Ui, lang: UiLang, r: &Review) {
    let p = &r.progress;
    if p.per_window == 0 {
        ui.weak(match lang{
            UiLang::Zh=>format!("近期目标 {} 局，目前 {} 局。长期趋势至少需要两组各 20 局。",p.target_n,p.recent_count),
            UiLang::En=>format!("Recent target: {} runs; {} available. Trends need two windows of at least 20 each.",p.target_n,p.recent_count),
        });
        return;
    }
    ui.weak(match lang{
        UiLang::Zh=>format!("前后两组各 {} 局，更早参照 {} 局。变化按窗口统计，并非单局表现。",p.per_window,p.reference_count),
        UiLang::En=>format!("{} runs per window; {} earlier reference runs. These are window summaries, not single-run results.",p.per_window,p.reference_count),
    });
    for kind in [
        MetricKind::PeakHold,
        MetricKind::Floor,
        MetricKind::Stability,
        MetricKind::RepeatRate,
        MetricKind::Realization,
    ] {
        let Some(m) = p.metrics.iter().find(|m| m.kind == kind) else {
            ui.weak(format!(
                "{} · {}",
                metric_name(lang, kind),
                tr(lang, "参照不足", "insufficient reference")
            ));
            continue;
        };
        ui.label(metric_text(lang, m));
        let basis=match (kind,m.reference,lang){
            (MetricKind::PeakHold,_,UiLang::Zh)=>"每局最长维持时间的中位数。每个 5 秒窗口只能用同期历史最佳均速的 95% 作门槛，容许一次短暂回落。".into(),
            (MetricKind::PeakHold,_,UiLang::En)=>"Median longest hold. Each 5s window uses 95% of past best pace at that exact start; one short dip is tolerated.".into(),
            (MetricKind::Floor,_,UiLang::Zh)=>"每组单局总分的第 10 百分位；越高越好。".into(),
            (MetricKind::Floor,_,UiLang::En)=>"10th percentile of run scores; higher is better.".into(),
            (MetricKind::Stability,_,UiLang::Zh)=>"分数相对中位数的绝对偏差中位数；越低越稳，均分下滑不算进步。".into(),
            (MetricKind::Stability,_,UiLang::En)=>"Median absolute deviation; smaller means tighter scores. A falling mean is not progress.".into(),
            (MetricKind::RepeatRate,Some(v),UiLang::Zh)=>format!("达到前期纪录 95%（{v:.2} 分）的对局占比。"),
            (MetricKind::RepeatRate,Some(v),UiLang::En)=>format!("Share at or above 95% of the earlier PB ({v:.2} pts)."),
            (MetricKind::Realization,Some(v),UiLang::Zh)=>format!("单局分数 ÷ 固定理论分 {v:.2} 的中位数；突破旧参照时可超过 100%。"),
            (MetricKind::Realization,Some(v),UiLang::En)=>format!("Median score / fixed theoretical {v:.2}; beating the old reference can exceed 100%."),
            _=>continue,
        };
        if m.reference_count > 0 {
            ui.weak(match lang {
                UiLang::Zh => format!("{basis} 参照 {} 局。", m.reference_count),
                UiLang::En => format!("{basis} Reference: {} runs.", m.reference_count),
            });
        } else {
            ui.weak(basis);
        }
        if kind == MetricKind::PeakHold && !p.peak_pace_by_start.is_empty() {
            egui::CollapsingHeader::new(tr(
                lang,
                "核对各起点的 5 秒门槛",
                "Inspect aligned 5s thresholds",
            ))
            .id_source("aligned-peak-threshold")
            .show(ui, |ui| {
                let key = ui.make_persistent_id("peak-window-start");
                let last = p.peak_pace_by_start.len() - 1;
                let mut a = ui
                    .ctx()
                    .data(|d| d.get_temp::<usize>(key))
                    .unwrap_or(0)
                    .min(last);
                if last > 0
                    && ui
                        .add(egui::Slider::new(&mut a, 0..=last).text(tr(
                            lang,
                            "起点（秒）",
                            "Start (s)",
                        )))
                        .changed()
                {
                    ui.ctx().data_mut(|d| d.insert_temp(key, a));
                }
                ui.label(match (lang, p.peak_pace_by_start[a]) {
                    (UiLang::Zh, Some(v)) => format!("{}–{} 秒：{v:.2} 分/秒", a, a + 5),
                    (UiLang::En, Some(v)) => format!("{}–{}s: {v:.2} pts/s", a, a + 5),
                    (UiLang::Zh, None) => format!("{}–{} 秒：无可信正门槛", a, a + 5),
                    (UiLang::En, None) => {
                        format!("{}–{}s: no verified positive reference", a, a + 5)
                    }
                });
            });
        }
        if kind == MetricKind::Stability {
            if let Some((old, new, sd0, sd1)) = p.stability_guard {
                ui.weak(match lang {
                    UiLang::Zh => format!("均分 {old:.2} → {new:.2}，标准差 {sd0:.2} → {sd1:.2}。"),
                    UiLang::En => {
                        format!("Mean {old:.2} → {new:.2}; standard deviation {sd0:.2} → {sd1:.2}.")
                    }
                });
            }
        }
    }
}

fn badge(ui: &mut egui::Ui, label: &str, color: egui::Color32, alpha: f32, double_line: bool) {
    let font = semibold_font(ui.ctx(), type_scale::FOOTNOTE);
    let fg = palette::tint(color, (255. * alpha) as u8);
    let galley = ui.painter().layout_no_wrap(label.into(), font, fg);
    let padding = if double_line { egui::vec2(8., 4.) } else { egui::vec2(5., 1.) };
    let size = galley.size() + padding * 2.;
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let fill = if double_line { 57. } else { 36. };
    ui.painter()
        .rect_filled(rect, 4., palette::tint(color, (fill * alpha) as u8));
    if double_line {
        let stroke = egui::Stroke::new(1., palette::tint(color, (185. * alpha) as u8));
        ui.painter().rect_stroke(rect.shrink(0.5), 4., stroke);
        ui.painter().rect_stroke(rect.shrink(2.5), 2., stroke);
    }
    ui.painter().galley(rect.min + padding, galley, fg);
}

fn summary(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    r: &Review,
    frame: Option<&CelebrationFrame>,
) {
    let purple = palette::RECORD_PURPLE;
    let actual = lerp_color(
        palette::TEXT_PRIMARY,
        purple,
        frame.map_or(0., |f| f.score_purple),
    );
    let gap = r.theory_before.map(|t| r.actual - t);
    let gap_color = match gap {
        Some(v) if v > 0. => palette::PACE_GREEN,
        Some(v) if v < 0. => palette::PACE_YELLOW,
        _ => palette::TEXT_SECONDARY,
    };
    let readings = [
        (
            tr(lang, "本局实际得分", "Actual score"),
            format!("{:.2}", r.actual),
            actual,
        ),
        (
            tr(lang, "赛前理论最佳", "Pre-run theoretical best"),
            r.theory_before
                .map_or_else(|| "—".into(), |v| format!("{v:.2}")),
            purple,
        ),
        (
            tr(lang, "与理论差距", "Gap to theoretical"),
            gap.map_or_else(|| "—".into(), |v| format!("{v:+.2}")),
            gap_color,
        ),
    ];
    let reading = |ui: &mut egui::Ui, i: usize| {
        let (title, value, color) = &readings[i];
        egui::Frame::none()
            .fill(palette::BG_CARD_ALT)
            .rounding(6.)
            .inner_margin(egui::Margin::symmetric(10., 5.))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 1.;
                ui.label(
                    egui::RichText::new(*title)
                        .size(type_scale::CAPTION)
                        .color(palette::TEXT_SECONDARY),
                );
                ui.label(
                    egui::RichText::new(value)
                        .color(*color)
                        .font(semibold_font(ui.ctx(), type_scale::HERO_SCORE)),
                );
            });
    };
    let min_width = readings
        .iter()
        .map(|(title, value, color)| {
            let measure = |text: &str, font| {
                ui.painter()
                    .layout_no_wrap(text.to_owned(), font, *color)
                    .size()
                    .x
            };
            measure(title, egui::FontId::proportional(type_scale::CAPTION)).max(measure(
                value,
                semibold_font(ui.ctx(), type_scale::HERO_SCORE),
            )) + 24.
        })
        .fold(144., f32::max);
    if ui.available_width() >= 3. * min_width + 2. * ui.spacing().item_spacing.x {
        ui.columns(3, |cols| {
            for (i, col) in cols.iter_mut().enumerate() {
                reading(col, i);
            }
        });
    } else {
        for i in 0..3 {
            reading(ui, i);
        }
    }
    if r.overall_pb.is_some() || r.all_purple {
        ui.horizontal_wrapped(|ui| {
            if let Some(pb) = r.overall_pb {
                badge(
                    ui,
                    &format!("PB  +{:.2}", pb.margin),
                    purple,
                    frame.map_or(1., |f| f.pb_badge_alpha),
                    false,
                );
            }
            if r.all_purple {
                let alpha = frame
                    .filter(|f| f.mode == CelebrationMode::AllPurple)
                    .map_or(1., |f| f.all_purple_badge_alpha);
                badge(
                    ui,
                    tr(lang, "ALL PURPLE · 三段全紫", "ALL PURPLE"),
                    purple,
                    alpha,
                    true,
                );
            }
        });
    }
    if let Some(theory) = r.composite_after() {
        ui.weak(match lang {
            UiLang::Zh => format!("三段组合成绩 {theory:.2} · 各段最佳之和，非单局纪录"),
            UiLang::En => format!("Composite {theory:.2} · sum of sector bests, not a run PB"),
        });
    } else {
        ui.weak(tr(
            lang,
            "有赛段缺少已核验得分，暂不计算组合成绩。",
            "Missing verified sector points; no three-sector composite yet.",
        ));
    }
    if let Some(pb) = r.overall_pb {
        let alpha = frame.map_or(1., |f| f.record_meta_alpha);
        let mut info = match lang {
            UiLang::Zh => format!(
                "原纪录 {:.2} → 新纪录 {:.2} · 提升 {:.2} 分 · {} 局可比",
                pb.previous, pb.score, pb.margin, pb.prior_n
            ),
            UiLang::En => format!(
                "PB {:.2} → {:.2} · +{:.2} pts · {} prior runs",
                pb.previous, pb.score, pb.margin, pb.prior_n
            ),
        };
        if let Some(note) = pb
            .record
            .and_then(|old| record_note(lang, &old, row.epoch_ms, pb.score))
        {
            info.push_str("  ·  ");
            info.push_str(&note);
        }
        ui.label(
            egui::RichText::new(info)
                .size(type_scale::CAPTION)
                .color(palette::tint(palette::TEXT_SECONDARY, (255. * alpha) as u8)),
        );
    }
    match CelebrationThresholds::tier(r.prior) {
        CelebrationTier::Baseline => {
            ui.weak(tr(lang, "已建立个人基准", "Personal baseline established"));
        }
        CelebrationTier::Subtle => {
            ui.weak(tr(
                lang,
                "样本积累中，正常记录成绩",
                "Building history · scores are recorded",
            ));
        }
        _ => {}
    }
}

fn sector_card(
    ui: &mut egui::Ui,
    lang: UiLang,
    index: usize,
    s: &Sector,
    frame: Option<&CelebrationFrame>,
) {
    let glow = frame.map_or(0., |f| f.sector_glow[index]);
    let (pace, pace_color) = s
        .pace
        .map(|p| pace_label(lang, p))
        .unwrap_or((tr(lang, "待比较", "Not rated"), palette::TEXT_SECONDARY));
    let record = s.observed && s.is_pb;
    let color = if record {
        palette::RECORD_PURPLE
    } else if !s.observed || s.pace.is_none() {
        palette::BORDER_STRONG
    } else {
        pace_color
    };
    let bar_color = match frame {
        Some(f) if record && f.mode == CelebrationMode::AllPurple => lerp_color(
            palette::RECORD_PURPLE,
            palette::BG_CARD_ALT,
            0.55 * (1. - glow) * (1. - f.all_purple_badge_alpha),
        ),
        _ => color,
    };
    let id = ui.make_persistent_id(("sector-update", index));
    let hover = ui.ctx().read_response(id).is_some_and(|r| r.hovered());
    let emphasis = motion::animate_value(
        ui.ctx(),
        id,
        if hover { 1. } else { 0. },
        MotionTokens::CARD_UPDATE_SEC,
    );
    let base = lerp_color(palette::BG_CARD_ALT, palette::BG_RAISED, 0.55 * emphasis);
    let bg = lerp_color(base, palette::RECORD_PURPLE, 0.19 * glow);
    let bar_height = 3. + ((glow - 0.01) / 0.99).clamp(0., 1.);
    let rect = egui::Frame::none()
        .fill(bg)
        .rounding(3.)
        .inner_margin(egui::Margin {
            left: 8.,
            right: 8.,
            top: 5.,
            bottom: 3.,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = egui::vec2(5., 1.);
            let title = format!("S{} · {}–{}s", index + 1, s.start, s.end);
            let status = if record {
                tr(lang, "段纪录 · PB", "Sector PB")
            } else {
                pace
            };
            let status_color = if record {
                palette::RECORD_PURPLE
            } else {
                pace_color
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(title)
                        .size(type_scale::FOOTNOTE)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                if s.observed {
                    let font = semibold_font(ui.ctx(), type_scale::FOOTNOTE);
                    let width = ui
                        .painter()
                        .layout_no_wrap(status.into(), font, status_color)
                        .size()
                        .x
                        + 11.;
                    ui.add_space((ui.available_size_before_wrap().x - width - 6.).max(0.));
                    badge(ui, status, status_color, 1., false);
                }
            });
            if !s.observed {
                if s.prior_n == 0 {
                    ui.weak(tr(
                        lang,
                        "本局和历史均缺该段记录",
                        "no verified current or prior segment",
                    ));
                } else {
                    ui.weak(format!(
                        "{} {:.2}",
                        tr(
                            lang,
                            "本局未完整记录 · 已知历史最佳",
                            "Incomplete this run · known prior best"
                        ),
                        s.best
                    ));
                }
                return;
            }
            let font = semibold_font(ui.ctx(), 18.);
            let height = ui.fonts(|fonts| fonts.row_height(&font));
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), height),
                egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                |ui| {
                    ui.label(
                        egui::RichText::new(format!("{:.2}", s.current))
                            .font(font)
                            .color(palette::TEXT_PRIMARY),
                    );
                    if let Some(avg) = s.mean {
                        let delta = format!("{} {:+.2}", tr(lang, "较均值", "vs avg"), s.current - avg);
                        ui.add(egui::Label::new(
                            egui::RichText::new(delta).size(type_scale::FOOTNOTE).color(pace_color),
                        ).wrap_mode(egui::TextWrapMode::Extend));
                    }
                },
            );
            ui.label(
                egui::RichText::new(format!("{} {:.2}", tr(lang, "历史最佳", "Best"), s.best))
                    .size(type_scale::FOOTNOTE)
                    .color(palette::TEXT_SECONDARY),
            );
        })
        .response
        .rect;
    ui.interact(rect, id, egui::Sense::hover());
    ui.painter().rect_filled(
        egui::Rect::from_min_size(rect.min, egui::vec2(rect.width(), bar_height)),
        1.,
        bar_color,
    );
}

fn locate_button(ui: &mut egui::Ui, lang: UiLang, selected: bool) -> bool {
    let (fill, border, text) = if selected {
        (palette::accent_soft(46), palette::accent_soft(130), palette::TEXT_PRIMARY)
    } else {
        (palette::BG_PANEL, palette::BORDER, palette::TEXT_SECONDARY)
    };
    let label = tr(lang, "在曲线上定位", "Locate on curve");
    let font = semibold_font(ui.ctx(), type_scale::FOOTNOTE);
    let galley = ui.painter().layout_no_wrap(label.into(), font, text);
    let size = egui::vec2(galley.size().x + 16., 22.);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    ui.painter().rect(rect.shrink(0.5), 6., fill, egui::Stroke::new(1., border));
    ui.painter().galley(rect.center() - galley.size() * 0.5, galley, text);
    response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

fn event_card(
    ui: &mut egui::Ui,
    lang: UiLang,
    text: &str,
    note: Option<String>,
    color: egui::Color32,
    locate: Option<bool>,
    record: bool,
) -> bool {
    let mut clicked = false;
    let frame = if record {
        egui::Frame::none()
            .fill(palette::tint(palette::RECORD_PURPLE, 22))
            .stroke(egui::Stroke::new(
                1.,
                palette::tint(palette::RECORD_PURPLE, 110),
            ))
            .inner_margin(egui::Margin::symmetric(12., 8.))
    } else {
        egui::Frame::none()
            .fill(palette::BG_CARD_ALT)
            .inner_margin(egui::Margin {
                left: 16.,
                right: 10.,
                top: 3.,
                bottom: 3.,
            })
    };
    let rect = frame
        .rounding(7.)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 1.;
            let (title, body) = text.split_once('\n').unwrap_or((text, ""));
            let size = if record {
                type_scale::SECTION_TITLE
            } else {
                type_scale::BODY
            };
            ui.label(egui::RichText::new(title).size(size).bold().color(color));
            if !body.is_empty() {
                let body = egui::RichText::new(body);
                ui.label(if record { body.size(16.).bold() } else { body });
            }
            ui.horizontal_wrapped(|ui| {
                if let Some(selected) = locate {
                    clicked = locate_button(ui, lang, selected);
                }
                if let Some(note) = note {
                    ui.weak(note);
                }
            });
        })
        .response
        .rect;
    if record {
        let start = rect.left_top() + egui::vec2(2., 6.);
        let end = rect.left_bottom() + egui::vec2(2., -6.);
        ui.painter()
            .line_segment([start, end], egui::Stroke::new(3.5, super::BRIGHT_PURPLE));
    } else {
        paint_left_accent_bar(ui, rect, color);
    }
    clicked
}

// One focus across the currently presented events; a record sourced from another run
// is never drawn on this trace. The key follows the run, not the row's list position.
pub(super) fn render(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    r: Option<&Review>,
    frame: Option<&CelebrationFrame>,
) -> Option<(usize, usize)> {
    let Some(r) = r else {
        ui.weak(tr(
            lang,
            "历史分段需要同设置、计时和结算分均可核对的完整对局。",
            "Sector history needs matching settings, verified timing and a reconciled final score.",
        ));
        return None;
    };
    summary(ui, lang, row, r, frame);
    if ui.available_width() < 520. {
        for (i, s) in r.sectors.iter().enumerate() {
            sector_card(ui, lang, i, s, frame);
        }
    } else {
        ui.columns(3, |cols| {
            for (i, s) in r.sectors.iter().enumerate() {
                sector_card(&mut cols[i], lang, i, s, frame);
            }
        });
    }
    if r.prior < 3 {
        ui.weak(match lang {
            UiLang::Zh => format!("已有 {} 局可比历史；累计 3 局后显示表现对比色。", r.prior),
            UiLang::En => format!("{} prior matched runs; pace colors need 3.", r.prior),
        });
    }
    let key = ui.make_persistent_id(("score-stint-focus", &row.id));
    let is_drawable = |h: &Highlight| {
        h.at == row.epoch_ms && h.start < h.end && !matches!(h.kind, HighlightKind::Progress(_))
    };
    // A long aligned record can be absent from the overlap-filtered event list.
    let record = r
        .record_stint
        .as_ref()
        .filter(|h| h.kind == HighlightKind::AllTime && is_drawable(h));
    let events: Vec<_> = record
        .into_iter()
        .chain(r.highlights.iter().filter(|h| {
            h.kind != HighlightKind::AllTime
                && (h.kind != HighlightKind::Overall || r.overall_pb.is_none())
        }))
        .take(3 - usize::from(r.winning_sector.is_some()))
        .collect();
    let win = r.winning_sector.map(|w| (w.start, w.end));
    let ranges: Vec<_> = events
        .iter()
        .map(|h| is_drawable(h).then_some((h.start, h.end)))
        .chain(win.map(Some))
        .collect();
    let mut selected = ui
        .ctx()
        .data(|d| d.get_temp::<(usize, usize)>(key))
        .filter(|range| {
            ranges.contains(&Some(*range))
                || r.highlights.iter().any(|h| {
                    h.kind == HighlightKind::Overall && is_drawable(h) && (h.start, h.end) == *range
                })
        })
        .or_else(|| record.map(|h| (h.start, h.end)))
        .or(win)
        .or_else(|| ranges.iter().flatten().next().copied());
    let mut locate = |ui: &mut egui::Ui, text: &str, note, color, range: Option<(usize, usize)>, record| {
        if event_card(
            ui,
            lang,
            text,
            note,
            color,
            range.map(|v| Some(v) == selected),
            record,
        ) {
            selected = range;
            if let Some(range) = range {
                ui.ctx().data_mut(|d| d.insert_temp(key, range));
            }
        }
    };
    let previous_spacing = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 4.;
    for (h, range) in events.iter().zip(&ranges) {
        let Some(text) = event_text(lang, r, h) else {
            continue;
        };
        let note = h
            .source
            .as_ref()
            .and_then(|s| record_note(lang, s, h.at, h.score));
        let color = match h.kind {
            HighlightKind::AllTime | HighlightKind::Fixed(_) => palette::RECORD_PURPLE,
            HighlightKind::Exceptional | HighlightKind::Bottleneck => palette::PACE_YELLOW,
            _ => palette::PACE_GREEN,
        };
        locate(ui, &text, note, color, *range, h.kind == HighlightKind::AllTime);
    }
    if let Some(w) = r.winning_sector {
        let text = match lang {
            UiLang::Zh => format!("制胜赛段 · 相对原 PB  {}–{} 秒\n本局 {:.2} · 原 PB {:.2} · 净胜 {:+.2} 分，占总优势 {:+.2} 分的 {:.1}%",
                w.start,w.end,w.current_pts,w.prior_pb_pts,w.advantage,w.total_pb_margin,w.share*100.),
            UiLang::En => format!("Winning sector · vs previous PB  {}–{}s\nNow {:.2} · previous PB {:.2} · {:+.2} pts, {:.1}% of the total gain ({:+.2} pts)",
                w.start,w.end,w.current_pts,w.prior_pb_pts,w.advantage,w.share*100.,w.total_pb_margin),
        };
        locate(ui, &text, None, palette::ACC_CYAN, win, false);
    }
    ui.spacing_mut().item_spacing.y = previous_spacing;
    egui::CollapsingHeader::new(tr(lang,"纪录来源与长期趋势","Record sources and long-term trends"))
        .id_source(("score-feedback-evidence",&row.id)).show(ui,|ui| show_inset(ui, |ui|{
        if let Some(overall) = r.highlights.iter().find(|h| h.kind == HighlightKind::Overall) {
            if let Some(text) = event_text(lang, r, overall) {
                ui.label(text);
            }
            if is_drawable(overall) && ui.selectable_label(
                selected == Some((overall.start, overall.end)),
                tr(lang, "定位整局", "Locate full run"),
            ).clicked() {
                let range = (overall.start, overall.end);
                ui.ctx().data_mut(|d| d.insert_temp(key, range));
                selected = Some(range);
            }
        }
        ui.weak(match lang{
            UiLang::Zh=>format!("以下为截至本局的三项纪录来源（含本局，共 {} 局）。",r.prior+1),
            UiLang::En=>format!("Sources of the three sector bests through this run ({} runs, including this one).",r.prior+1),
        });
        for (i,s) in r.sectors.iter().enumerate(){
            if !s.observed && s.prior_n==0{continue;}
            let time=when(s.best_at);
            ui.label(match lang{
                UiLang::Zh=>format!("S{} · {}–{} 秒 · 最佳 {:.2} 分 · {time}",i+1,s.start,s.end,s.best),
                UiLang::En=>format!("S{} · {}–{}s · best {:.2} pts · {time}",i+1,s.start,s.end,s.best),
            });
            if let Some(mean)=s.mean.filter(|_|s.observed){
                ui.weak(match lang{
                    UiLang::Zh=>format!("本局 {:.2}，此前 {} 局平均 {mean:.2}，接近平均范围 ±{:.2}。",s.current,s.prior_n,s.margin),
                    UiLang::En=>format!("Now {:.2}; mean {mean:.2} over {} earlier runs, near-average band ±{:.2}.",s.current,s.prior_n,s.margin),
                });
            }else if s.observed{
                ui.weak(match lang{
                    UiLang::Zh=>format!("此前有 {} 局完整记录了这一段；至少 3 局才能比较平均表现。",s.prior_n),
                    UiLang::En=>format!("{} prior runs cover this sector; at least 3 are needed for a pace comparison.",s.prior_n),
                });
            }
        }
        if let Some(w)=&r.longest{
            let time=when(w.at); let len=w.end-w.start;
            ui.label(match lang{
                UiLang::Zh=>format!("历史最长最佳赛段 · {}–{} 秒（{len} 秒）· {:.2} 分；超过其他对局同期最佳 {:.2} 分。来源 {time}。",w.start,w.end,w.score,w.lead),
                UiLang::En=>format!("Longest record stint · {}–{}s ({len}s), {:.2} pts; {:.2} ahead of other runs at the exact same interval. Source: {time}.",w.start,w.end,w.score,w.lead),
            });
        } else{
            ui.weak(tr(lang,"还没有可核验的同期领先区间。","No verified outright record stint yet."));
        }
        ui.weak(match lang{
            UiLang::Zh=>format!("近期候选 {} 局；每个区间只比较相同起止之间完整记录的对局，样本数以该条为准。",r.recent_n),
            UiLang::En=>format!("Recent pool: {} matches. Each stint uses only runs fully observed over that exact interval; see that result for its sample size.",r.recent_n),
        });
        ui.weak(match r.calibration {
            Calibration::Insufficient=>tr(lang,"卓越赛段：完整历史不足，暂不判定。","Exceptional stints: not enough fully observed history."),
            Calibration::Split=>tr(lang,"卓越赛段：同期 P95，加上独立历史样本估计的多区间门槛。","Exceptional stints: aligned P95 plus a multiple-window threshold from held-out prior runs."),
            Calibration::Bonferroni=>tr(lang,"卓越赛段：采用按搜索区间数校正的秩检验；样本不能区分时不提示。","Exceptional stints: rank test adjusted for the number of candidate intervals; no result if sample resolution is insufficient."),
        });
        inspect_progress(ui,lang,r);
    }));
    selected
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tenure_requires_ordered_source_and_real_positive_denominator() {
        let mut r = Record {
            previous: 100.,
            at: 86_400_000,
            attempts: 326,
        };
        let now = r.at + 47 * 86_400_000;
        let msg = record_note(UiLang::En, &r, now, 102.31).unwrap();
        assert!(
            msg.contains("47 days") && msg.contains("326 intervening") && msg.contains("+2.31%")
        );
        r.previous = 0.;
        assert!(!record_note(UiLang::En, &r, now, 3.).unwrap().contains('%'));
        assert!(record_note(UiLang::En, &r, r.at, 3.).is_none());
        r.at = 0;
        assert!(record_note(UiLang::Zh, &r, now, 3.).is_none());
    }
}
