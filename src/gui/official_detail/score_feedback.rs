//! Presentation only: qualifying, ordering, deduplication and cooldowns belong to the model.
mod cards;

use super::{pace_label, palette, tr, HistoryRunRow, Review, UiLang};
use crate::gui::data::format_epoch_ms_short_local as when;
use crate::gui::score_sectors::{
    progress::{GapPattern, Metric, MetricKind},
    Calibration, Highlight, HighlightKind, Record, Sector,
};
use crate::gui::{
    celebration::{CelebrationFrame, CelebrationMode, CelebrationThresholds, CelebrationTier},
    f1_reveal::{
        cubic_bezier_ease_out, mix_color, paint_rolling_bar_gradient, rolling_bar_color,
        F1RevealFrame, F1SectorStage,
    },
    motion::{self, MotionTokens},
    theme::{semibold_font, type_scale, RichTextExt},
    widgets::{lerp_color, show_inset},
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
    f1_reveal: Option<&F1RevealFrame>,
) {
    let locked = f1_reveal.is_none_or(|f| f.final_locked);
    let purple = palette::RECORD_PURPLE;
    let actual = if !locked {
        palette::TEXT_MUTED
    } else {
        lerp_color(
            palette::TEXT_PRIMARY,
            purple,
            frame.map_or(0., |f| f.score_purple),
        )
    };
    let gap = r.theory_before.map(|t| r.actual - t);
    let gap_color = if !locked {
        palette::TEXT_MUTED
    } else {
        match gap {
            Some(v) if v > 0. => palette::PACE_GREEN,
            Some(v) if v < 0. => palette::PACE_YELLOW,
            _ => palette::TEXT_SECONDARY,
        }
    };
    let readings = [
        (
            tr(lang, "本局实际得分", "Actual score"),
            if locked {
                format!("{:.2}", r.actual)
            } else {
                "—".into()
            },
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
            if locked {
                gap.map_or_else(|| "—".into(), |v| format!("{v:+.2}"))
            } else {
                "—".into()
            },
            gap_color,
        ),
    ];
    let compact = ui.available_width() < 480.0;
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(egui::Stroke::new(1.0, palette::BORDER_SUBTLE))
        .rounding(6.0)
        .inner_margin(egui::Margin::symmetric(if compact { 8.0 } else { 12.0 }, 7.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if compact {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    for (title, value, color) in readings {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(
                                egui::RichText::new(title)
                                    .size(11.0)
                                    .color(palette::TEXT_SECONDARY),
                            );
                            ui.label(egui::RichText::new(value).size(13.5).bold().color(color));
                        });
                    }
                });
            } else {
                let show_hint = ui.available_width() >= 680.0;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(18.0, 4.0);
                    for (title, value, color) in readings {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(5.0, 0.0);
                            ui.label(
                                egui::RichText::new(title)
                                    .size(11.5)
                                    .color(palette::TEXT_SECONDARY),
                            );
                            ui.label(egui::RichText::new(value).size(14.0).bold().color(color));
                        });
                    }
                    if show_hint {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(tr(
                                    lang,
                                    "三段组合成绩 · 点击上方 S1 / S2 / S3 赛段可在曲线高亮对应区间",
                                    "Composite sum · Click S1 / S2 / S3 above to highlight on curve",
                                ))
                                .size(type_scale::FOOTNOTE)
                                .color(palette::TEXT_MUTED),
                            );
                        });
                    }
                });
            }
        });
    if locked && (r.overall_pb.is_some() || r.all_purple) {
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
    if r.composite_after().is_none() {
        ui.weak(tr(
            lang,
            "有赛段缺少已核验得分，暂不计算组合成绩。",
            "Missing verified sector points; no three-sector composite yet.",
        ));
    }
    if let Some(pb) = r.overall_pb.filter(|_| locked) {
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
        ui.add(
            egui::Label::new(
                egui::RichText::new(info)
                    .size(type_scale::CAPTION)
                    .color(palette::tint(palette::TEXT_SECONDARY, (255. * alpha) as u8)),
            )
            .wrap(),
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

/// One observation per cell, sampled at the middle second of its own interval.
/// Never stretch a sparse trace, carry a pace forward, or substitute the sector mean.
pub(super) fn pace_cells<'a>(
    r: &'a Review,
    s: &Sector,
) -> [Option<&'a crate::gui::score_sectors::local_pace::LocalPacePoint>; 10] {
    let span = s.end.saturating_sub(s.start);
    std::array::from_fn(|i| {
        let a = s.start + span * i / 10;
        let b = s.start + span * (i + 1) / 10;
        if !s.observed || a >= b {
            return None;
        }
        let sec = a + (b - a) / 2;
        r.local_pace
            .get(sec)
            .filter(|p| p.sec == sec)
    })
}

pub(super) fn dock(
    ui: &mut egui::Ui,
    lang: UiLang,
    r: &Review,
    frame: Option<&CelebrationFrame>,
    f1_reveal: Option<&F1RevealFrame>,
    focused: &mut Option<usize>,
) {
    use egui::{pos2, vec2, Align2, Rect, Stroke};
    let width = ui.available_width();
    let cell = (width - super::CURVE_AXIS_LEFT - super::CURVE_AXIS_RIGHT) / 3.;
    if cell <= 0. {
        return;
    }
    let narrow = cell < 183.;
    let height = if narrow { 134. } else { 106. };
    let (outer, _) = ui.allocate_exact_size(vec2(width, height), egui::Sense::hover());
    let p = ui.painter_at(outer);
    p.rect_filled(
        outer,
        egui::Rounding {
            sw: 8.,
            se: 8.,
            ..Default::default()
        },
        palette::BG_DOCK,
    );
    for (i, s) in r.sectors.iter().enumerate() {
        let plot_width = 3. * cell;
        let total = r.sectors[2].end.max(1) as f32;
        let x = |sec: usize| outer.left() + super::CURVE_AXIS_LEFT + plot_width * (sec as f32 / total).clamp(0., 1.);
        let rect = Rect::from_min_max(pos2(x(s.start), outer.top()), pos2(x(s.end), outer.bottom()));
        let cell = rect.width();
        if cell <= 0. { continue; }
        let id = ui.make_persistent_id(("sector-update", i));
        let resp = ui
            .interact(rect, id, egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            *focused = if *focused == Some(i) { None } else { Some(i) };
            ui.ctx().request_repaint();
        }
        let hover = motion::animate_bool(ui.ctx(), id, resp.hovered(), MotionTokens::HOVER_SEC);
        let glow = frame.map_or(0., |f| match f.mode {
            CelebrationMode::AllPurple => f.sector_glow[i],
            CelebrationMode::PersonalBest => {
                let t = (f.elapsed - [0.30, 0.55, 0.80][i]).max(0.);
                motion::ease_out_cubic(t / 0.25) * (1. - motion::ease_out_cubic((t - 0.25) / 0.8))
            }
        });
        let f1_stage = f1_reveal
            .filter(|f| !f.finished)
            .map(|f| f.sectors[i].stage);
        let settled = || {
            if !s.observed {
                (tr(lang, "缺测", "Missing"), palette::TEXT_MUTED)
            } else if s.is_pb {
                (tr(lang, "分段纪录", "Sector PB"), palette::RECORD_PURPLE)
            } else {
                s.pace.map(|v| pace_label(lang, v))
                    .unwrap_or((tr(lang, "待比较", "Not rated"), palette::TEXT_SECONDARY))
            }
        };
        let rolling_accent = rolling_bar_color();
        let (status, color) = match f1_stage {
            Some(F1SectorStage::Unstarted) => (tr(lang, "未揭晓", "Pending"), palette::TEXT_SECONDARY),
            Some(F1SectorStage::Rolling { .. }) => (tr(lang, "结算中", "Rolling"), rolling_accent),
            Some(F1SectorStage::Settled { snap }) => {
                let (text, color) = settled();
                (text, mix_color(rolling_accent, color, cubic_bezier_ease_out(snap)))
            }
            None => settled(),
        };
        let mut bg = lerp_color(palette::BG_DOCK, palette::BG_RAISED, hover * 0.6);
        if matches!(f1_stage, Some(F1SectorStage::Rolling { .. })) {
            bg = lerp_color(bg, rolling_accent, 0.03);
        }
        p.rect_filled(rect, 0., lerp_color(bg, color, glow * 0.10));
        match f1_stage {
            Some(F1SectorStage::Unstarted) => {
                p.rect_filled(
                    Rect::from_min_size(rect.min, vec2(cell, 3.)),
                    0.,
                    palette::tint(egui::Color32::WHITE, 22),
                );
            }
            Some(F1SectorStage::Rolling { progress }) => {
                p.rect_filled(
                    Rect::from_min_size(rect.min, vec2(cell, 3.)),
                    0.,
                    palette::tint(egui::Color32::WHITE, 22),
                );
                let fill = Rect::from_min_size(
                    rect.min,
                    vec2(cell * progress.clamp(0., 1.), 3.),
                );
                paint_rolling_bar_gradient(&p, fill, rolling_accent, 14.0, 0.85);
            }
            Some(F1SectorStage::Settled { .. }) => {
                p.rect_filled(Rect::from_min_size(rect.min, vec2(cell, 3.)), 0., color);
            }
            None => {
                let dim = frame.map_or(0., |f| {
                    0.42 * (1. - motion::ease_out_cubic((f.elapsed - [0.30, 0.55, 0.80][i]) / 0.25))
                });
                p.rect_filled(
                    Rect::from_min_size(rect.min, vec2(cell, 3.)),
                    0.,
                    lerp_color(color, bg, dim),
                );
            }
        }
        if i > 0 {
            p.vline(
                rect.left(),
                rect.y_range(),
                Stroke::new(1., palette::BORDER_SUBTLE),
            );
        }
        if *focused == Some(i) {
            p.rect_filled(rect, 0., palette::accent_soft(16));
            p.hline(
                rect.x_range(),
                rect.bottom() - 1.,
                Stroke::new(2., palette::accent()),
            );
        }
        let pad = (cell * 0.05).clamp(2., 12.);
        let x = rect.left() + pad;
        let w = cell - 2. * pad;
        let line = |text: &str, y: f32, sz: f32, c: egui::Color32, right: bool, limit: f32| {
            let font = semibold_font(ui.ctx(), sz);
            let measured = p.layout_no_wrap(text.into(), font.clone(), c).size().x;
            let scale = (limit / measured.max(1.)).clamp(0.1, 1.);
            p.text(
                pos2(if right { x + w } else { x }, rect.top() + y),
                if right {
                    Align2::RIGHT_CENTER
                } else {
                    Align2::LEFT_CENTER
                },
                text,
                semibold_font(ui.ctx(), sz * scale),
                c,
            );
        };
        let title = format!("S{} · {}–{}s", i + 1, s.start, s.end);
        line(
            &title,
            16.,
            11.,
            palette::TEXT_PRIMARY,
            false,
            if narrow { w } else { w * 0.54 },
        );
        let text_w = p
            .layout_no_wrap(status.into(), semibold_font(ui.ctx(), 10.), color)
            .size()
            .x;
        let tag_w = (text_w + 12.).min(if narrow { w } else { w * 0.44 });
        let tag = Rect::from_min_size(
            pos2(
                if narrow { x } else { x + w - tag_w },
                rect.top() + if narrow { 26. } else { 8. },
            ),
            vec2(tag_w, 16.),
        );
        p.rect_filled(
            tag,
            4.,
            palette::tint(
                color,
                if matches!(f1_stage, Some(F1SectorStage::Rolling { .. })) {
                    26
                } else {
                    24
                },
            ),
        );
        let size = 10. * ((tag_w - 5.) / text_w.max(1.)).clamp(0.2, 1.);
        p.text(
            tag.center(),
            Align2::CENTER_CENTER,
            status,
            semibold_font(ui.ctx(), size),
            color,
        );
        let (value, val_color) = match f1_stage {
            Some(F1SectorStage::Unstarted) => ("—".into(), palette::TEXT_SECONDARY),
            Some(F1SectorStage::Rolling { progress }) => (
                if s.observed {
                    format!("{:.2}", s.current * progress as f64)
                } else {
                    "—".into()
                },
                palette::TEXT_PRIMARY,
            ),
            _ => (
                if s.observed {
                    format!("{:.2}", s.current)
                } else {
                    "—".into()
                },
                palette::TEXT_PRIMARY,
            ),
        };
        line(
            &value,
            if narrow { 56. } else { 43. },
            18.,
            val_color,
            false,
            if narrow { w } else { w * 0.50 },
        );
        let show_delta = !matches!(
            f1_stage,
            Some(F1SectorStage::Unstarted | F1SectorStage::Rolling { .. })
        );
        if show_delta {
            if let Some(avg) = s.mean.filter(|_| s.observed) {
                let delta = s.current - avg;
                line(
                    &format!("{} {delta:+.2}", tr(lang, "较均值", "vs avg")),
                    if narrow { 76. } else { 44. },
                    11.,
                    s.pace
                        .map_or(palette::TEXT_SECONDARY, |v| pace_label(lang, v).1),
                    !narrow,
                    if narrow { w } else { w * 0.49 },
                );
            }
        }
        let dim_cell = egui::Color32::from_rgb(44, 49, 61);
        for (j, point) in pace_cells(r, s).into_iter().enumerate() {
            let pace = point.filter(|p| p.insufficient.is_none()).and_then(|p| p.pace);
            let target_col = pace.map_or(dim_cell, |v| pace_label(lang, v).1);
            let c = match f1_stage {
                Some(F1SectorStage::Unstarted) => dim_cell,
                Some(F1SectorStage::Rolling { progress }) => {
                    let pos = progress.clamp(0., 1.) * 10.0;
                    let lit = pos.floor() as usize;
                    let frac = pos.fract();
                    if j < lit {
                        palette::tint(rolling_accent, 145)
                    } else if j == lit && lit < 10 {
                        lerp_color(dim_cell, palette::tint(egui::Color32::WHITE, 225), frac)
                    } else {
                        dim_cell
                    }
                }
                Some(F1SectorStage::Settled { snap }) => {
                    lerp_color(
                        palette::tint(rolling_accent, 145),
                        target_col,
                        cubic_bezier_ease_out(snap),
                    )
                }
                None => target_col,
            };
            let step = w / 10.;
            let bar = Rect::from_min_size(
                pos2(x + j as f32 * step, rect.bottom() - 41.),
                vec2((step - 2.).max(1.), 6.),
            );
            p.rect_filled(bar, 1., c);
            if let Some(point) = point.filter(|p| {
                f1_reveal.is_none_or(|f| f.finished || p.win_end as f64 <= f.t)
                    && !matches!(f1_stage, Some(F1SectorStage::Unstarted | F1SectorStage::Rolling { .. }))
                    && resp.hover_pos().is_some_and(|pos| bar.contains(pos))
            }) {
                // 复用赛段响应，避免覆盖赛段点击区域。
                let label = pace.map_or(tr(lang, "样本不足", "Insufficient data"), |v| pace_label(lang, v).0);
                let _ = resp.clone().on_hover_text(format!(
                    "{}–{}s · {label} · {} {}",
                    point.win_start,
                    point.win_end,
                    point.prior_n,
                    tr(lang, "局历史同期", "aligned prior runs"),
                ));
            }
        }
        let best = if show_delta && (s.observed || s.prior_n > 0) {
            format!("{:.2}", s.best)
        } else {
            "—".into()
        };
        line(
            &format!("{} {best}", tr(lang, "历史最佳", "Best")),
            height - 18.,
            11.,
            palette::TEXT_SECONDARY,
            false,
            w,
        );
    }
    for (i, s) in r.sectors.iter().enumerate().filter(|(_, s)| !s.observed) {
        let reason = if s.prior_n == 0 {
            tr(
                lang,
                "本局和历史均缺该段记录",
                "no verified current or prior segment",
            )
            .to_owned()
        } else {
            format!(
                "{} {:.2}",
                tr(
                    lang,
                    "本局未完整记录 · 已知历史最佳",
                    "Incomplete this run · known prior best"
                ),
                s.best
            )
        };
        ui.weak(format!("S{} · {reason}", i + 1));
    }
}

#[cfg(test)]
pub(super) fn render(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    r: Option<&Review>,
    frame: Option<&CelebrationFrame>,
) {
    feedback(ui, lang, row, r, frame, None, true, &mut None)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn feedback(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    r: Option<&Review>,
    frame: Option<&CelebrationFrame>,
    f1_reveal: Option<&F1RevealFrame>,
    show_dock: bool,
    focused: &mut Option<usize>,
) {
    let Some(r) = r else {
        ui.weak(tr(
            lang,
            "历史分段需要同设置、计时和结算分均可核对的完整对局。",
            "Sector history needs matching settings, verified timing and a reconciled final score.",
        ));
        return;
    };
    if show_dock {
        dock(ui, lang, r, frame, f1_reveal, focused);
    }
    ui.add_space(5.);
    summary(ui, lang, row, r, frame, f1_reveal);
    if r.prior < 3 {
        ui.weak(match lang {
            UiLang::Zh => format!("已有 {} 局可比历史；累计 3 局后显示表现对比色。", r.prior),
            UiLang::En => format!("{} prior matched runs; pace colors need 3.", r.prior),
        });
    }
    if f1_reveal.is_none_or(|f| f.final_locked) {
        cards::render(ui, lang, r, row.epoch_ms);
    }
    egui::CollapsingHeader::new(tr(lang,"纪录来源与长期趋势说明","Record sources and long-term trends"))
        .icon(|ui,t,resp|{
            let paint=if t>0.5{crate::gui::widgets::paint_caret_down}else{crate::gui::widgets::paint_caret_right};
            paint(ui.painter(),resp.rect.center(),8.,palette::TEXT_SECONDARY);
        }).id_source(("score-feedback-evidence",&row.id)).show(ui,|ui| show_inset(ui, |ui|{
        if let Some(v)=r.composite_after() {
            ui.weak(format!("{} {v:.2}",tr(lang,"三段组合成绩 · 各段最佳之和","Composite · sum of sector bests")));
        }
        if let Some(overall) = r.highlights.iter().find(|h| h.kind == HighlightKind::Overall) {
            if let Some(text) = event_text(lang, r, overall) {
                ui.label(text);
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
