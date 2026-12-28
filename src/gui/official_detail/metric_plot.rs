//! egui presentation of the independently measured score, count and view clocks.
use super::{
    counts::{CountPoint, CountQuality},
    local_counts::{CountClockTier, CountSeriesSource, LocalCountContext},
    metric_model::Model,
    pb::PriorAccuracy,
    view_speed::ViewSpeed,
    PerfCurveUiState,
};
use crate::gui::{
    i18n::{tr, UiLang},
    theme::palette,
};
use eframe::egui::{self, Color32, Pos2, Rect, Stroke};
#[derive(Clone, Copy, Default)]
pub(crate) struct References<'a> {
    pub prior: Option<&'a PriorAccuracy>,
    pub view: Option<&'a ViewSpeed>,
    pub local_counts: Option<LocalCountContext<'a>>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Metric {
    Score,
    Accuracy,
    Spm,
    Rate,
    View,
    Prior,
    Cumulative,
}
use Metric::*;
impl Metric {
    fn label(self, l: UiLang) -> &'static str {
        match self {
            Score => tr(l, "等效分数", "Equivalent score"),
            Accuracy => tr(l, "局部命中率", "Local accuracy"),
            Spm => tr(l, "局部 SPM", "Local SPM"),
            Rate => tr(l, "射击频率", "Firing rate"),
            View => tr(l, "视角角速度", "View speed"),
            Prior => tr(l, "历史最高分局命中率", "Prior PB accuracy"),
            Cumulative => tr(l, "累计命中率", "Cumulative accuracy"),
        }
    }
    fn flag(self, s: &mut PerfCurveUiState) -> &mut bool {
        match self {
            Score => &mut s.show_score,
            Accuracy => &mut s.show_acc,
            Spm => &mut s.extra.spm,
            Rate => &mut s.extra.fire_rate,
            View => &mut s.extra.view_speed,
            Prior => &mut s.extra.prior_accuracy,
            Cumulative => &mut s.show_cumulative_acc,
        }
    }
    fn color(self) -> Color32 {
        match self {
            Score => palette::accent(),
            Accuracy => palette::ACC_CYAN,
            Spm => Color32::from_rgb(253, 164, 76),
            Rate => palette::CURVE_RATE_PINK,
            View => palette::CURVE_VIEW_RED,
            Prior => palette::CURVE_PRIOR_BLUE,
            Cumulative => palette::CURVE_CUMUL_SLATE,
        }
    }
}
pub(super) fn presets(ui: &mut egui::Ui, s: &mut PerfCurveUiState, l: UiLang) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.weak(tr(l, "曲线预设", "Presets"));
        for (label, items) in [
            (tr(l, "默认", "Default"), &[Score, Accuracy][..]),
            (tr(l, "状态", "Form"), &[Accuracy, Spm][..]),
            (tr(l, "甩枪", "Flicks"), &[View, Accuracy, Rate][..]),
            (tr(l, "节奏", "Rhythm"), &[Spm, Rate][..]),
        ] {
            if ui.small_button(label).clicked() {
                for m in [Score, Accuracy, Spm, Rate, View, Prior, Cumulative] {
                    *m.flag(s) = items.contains(&m);
                }
                changed = true;
            }
        }
    });
    s.extra.hide_score = !s.show_score;
    changed
}

// Exercise the same controls together without needing a popup in the interaction harness.
#[cfg(test)]
fn controls(ui: &mut egui::Ui, s: &mut PerfCurveUiState, l: UiLang) -> (bool, Option<Metric>) {
    let preset = presets(ui, s, l);
    let (changed, focus) = legend(ui, s, l);
    (preset || changed, focus)
}

pub(super) fn legend(
    ui: &mut egui::Ui,
    s: &mut PerfCurveUiState,
    l: UiLang,
) -> (bool, Option<Metric>) {
    let mut changed = false;
    let mut focus = None;
    let mouse = !ui.input(|i| i.any_touches());
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(3., 3.);
        for m in [Score, Spm, Accuracy, Cumulative, Prior, Rate, View] {
            let on = m.flag(s);
            let fg = if *on {
                palette::TEXT_PRIMARY
            } else {
                palette::TEXT_SECONDARY
            };
            let label =
                ui.painter()
                    .layout_no_wrap(m.label(l).into(), egui::FontId::proportional(11.), fg);
            let (rect, resp) =
                ui.allocate_exact_size(egui::vec2(label.size().x + 25., 23.), egui::Sense::click());
            if *on || resp.hovered() {
                ui.painter().rect(
                    rect.shrink(0.5),
                    5.,
                    palette::BG_CARD,
                    Stroke::new(1., palette::BORDER_SUBTLE),
                );
            }
            let center = rect.left_center() + egui::vec2(10., 0.);
            ui.painter().rect_filled(
                Rect::from_center_size(center, egui::vec2(7., 7.)),
                2.,
                if *on {
                    m.color()
                } else {
                    palette::tint(m.color(), 100)
                },
            );
            ui.painter()
                .galley(center + egui::vec2(8., -label.size().y * 0.5), label, fg);
            if resp.clicked() {
                *on = !*on;
                changed = true;
            }
            if mouse && resp.hovered() && *on {
                focus = Some(m);
            }
            resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        }
        if s.mode == super::ScoreCurveMode::Performance {
            let (low, _) = super::pace_label(l, super::Pace::Below);
            let (mid, _) = super::pace_label(l, super::Pace::Near);
            let (high, _) = super::pace_label(l, super::Pace::Above);
            let txt = |t: &str| {
                ui.painter().layout_no_wrap(
                    t.to_owned(),
                    egui::FontId::proportional(10.),
                    palette::TEXT_SECONDARY,
                )
            };
            let (a, b) = (txt(low), txt(high));
            let w = a.size().x + b.size().x + 76.;
            let free = ui.available_size_before_wrap().x;
            if free > w + 5. {
                ui.add_space(free - w - 4.);
            }
            let (r, resp) = ui.allocate_exact_size(egui::vec2(w, 23.), egui::Sense::hover());
            let x = r.left() + a.size().x + 6.;
            let y = r.center().y;
            ui.painter().galley(
                egui::pos2(r.left(), y - a.size().y / 2.),
                a,
                palette::TEXT_SECONDARY,
            );
            ui.painter().galley(
                egui::pos2(x + 70., y - b.size().y / 2.),
                b,
                palette::TEXT_SECONDARY,
            );
            for i in 0..64 {
                let t = i as f32 / 32.;
                let c = if t < 1. {
                    super::lerp_color(palette::PACE_YELLOW, palette::PACE_GREEN, t)
                } else {
                    super::lerp_color(palette::PACE_GREEN, palette::RECORD_PURPLE, t - 1.)
                };
                ui.painter().rect_filled(
                    Rect::from_min_size(egui::pos2(x + i as f32, y + 5.), egui::vec2(1.2, 3.)),
                    0.,
                    c,
                );
            }
            ui.painter().text(
                egui::pos2(x + 32., y - 4.),
                egui::Align2::CENTER_CENTER,
                mid,
                egui::FontId::proportional(9.),
                palette::TEXT_SECONDARY,
            );
            resp.on_hover_text(tr(
                l,
                "灰色表示样本不足",
                "Gray indicates insufficient data",
            ));
        }
    });
    s.extra.hide_score = !s.show_score;
    (changed, focus)
}
pub(super) fn timing_without_history(ui: &mut egui::Ui, l: UiLang, m: &Model) {
    let Some(thirds) = m.thirds() else {
        ui.weak(tr(
            l,
            "S1 / S2 / S3：有效局长未确认，暂不划分。",
            "S1 / S2 / S3: effective duration unverified.",
        ));
        return;
    };
    ui.horizontal_wrapped(|ui| {
        for (idx, (a, b, delta)) in thirds.into_iter().enumerate() {
            let val = delta.map_or_else(|| "—".to_string(), |v| format!("{v:.2}"));
            ui.label(format!("S{} · {a:.2}–{b:.2}s · {val}", idx + 1))
                .on_hover_text(tr(
                    l,
                    "本局实得分；分段边界没有原始观测时不拆分得分。",
                    "Actual points; a source packet is never split at an unobserved boundary.",
                ));
        }
    });
}
pub(super) fn source_note(
    ui: &mut egui::Ui,
    l: UiLang,
    s: &PerfCurveUiState,
    m: &Model,
    r: References<'_>,
) {
    ui.horizontal_wrapped(|ui| {
        if s.show_score || s.extra.spm {
            ui.weak(if m.duration.is_some() && m.score.is_empty() {
                tr(l,"局长已核实，分数证据不足：不绘制等效分数 / SPM。","Duration verified, score evidence insufficient: no equivalent score / SPM.")
            }else if m.duration.is_some() {
                tr(
                    l,
                    "左轴：等效分数 / SPM（同一零点、同一比例）",
                    "Left: equivalent score / SPM · identical scale and zero",
                )
            } else {
                tr(
                    l,
                    "有效局长未核实：不画等效分数 / SPM，实得分见摘要",
                    "Duration unverified: no equivalent score / SPM; see the actual score above",
                )
            });
        }
        if s.show_score && m.preview.is_some() {
            ui.weak(tr(
                l,
                "浅色虚线为本地高频预览，仅供观察，不参与纪录",
                "Light dashed line · local preview only · excluded from records",
            ));
        }
        if s.show_acc || s.extra.prior_accuracy || s.show_cumulative_acc {
            ui.weak(tr(l, "命中率：0–100%", "Accuracy: 0–100%"));
        }
        if s.show_acc || s.show_cumulative_acc || s.extra.fire_rate {
            match &m.count_source {
                CountSeriesSource::LocalHighRes {
                    step_ms,
                    tier,
                    offset_ms,
                    has_opening_baseline,
                } => {
                    let badge = match l {
                        UiLang::Zh => format!("计数源：本地高频 ({step_ms}ms)"),
                        UiLang::En => format!("Counts: Local telemetry ({step_ms}ms)"),
                    };
                    let tier_label = match tier {
                        CountClockTier::KillAnchored => tr(l, "击杀时间戳对钟", "kill-anchored clock"),
                        CountClockTier::CounterCorrelated => {
                            tr(l, "1Hz 计数包络互相关对钟", "1Hz counter-envelope correlation")
                        }
                    };
                    let blind_note = if *has_opening_baseline {
                        tr(l, " · 含开局盲窗基线（仅计入累计）", " · opening baseline (cumulative only)")
                    } else {
                        ""
                    };
                    ui.weak(badge).on_hover_text(format!(
                        "{tier_label} · {} {offset_ms:+}ms{blind_note}",
                        tr(l, "偏移", "offset")
                    ));
                }
                CountSeriesSource::OfficialPerf {
                    merged_span_count,
                    fallback,
                    ..
                } => {
                    if *merged_span_count > 0 {
                        let resp = ui.weak(tr(
                            l,
                            "计数源：官方 .perf（含已核验合并段）",
                            "Counts: Official .perf (reconciled spans)",
                        ));
                        if let Some(reason) = fallback {
                            resp.on_hover_text(reason.summary(l));
                        }
                    } else if let Some(reason) = fallback {
                        ui.weak(tr(
                            l,
                            "计数源：官方 .perf（已回退）",
                            "Counts: Official .perf (fallback)",
                        ))
                        .on_hover_text(reason.summary(l));
                    }
                }
            }
        }
        if s.extra.fire_rate {
            ui.weak(format!(
                "{} 0–{:.1} /s",
                tr(l, "射击", "Shots"),
                rate_limit(m, s)
            ));
        }
        if s.extra.view_speed {
            if let Some(v) = r.view {
                ui.weak(format!("{} 0–{:.0} °/s", View.label(l), view_limit(v, s)));
                if !v.jumps.is_empty() {
                    ui.colored_label(
                        View.color(),
                        format!(
                            "◇ {}: {}",
                            tr(l, "未核实的跳变", "Unverified jumps"),
                            v.jumps.len()
                        ),
                    );
                }
            } else {
                ui.weak(tr(
                    l,
                    "无已对齐视角；有回放时可在「回放」查看",
                    "No aligned view data; see Replay for its own clock",
                ));
            }
        }
        if s.extra.prior_accuracy {
            if let Some(p) = r.prior {
                ui.weak(format!("{}: {} · {:.1}", Prior.label(l), p.source, p.score));
            } else {
                ui.weak(tr(l, "本地同规则历史中无可核实的最高分局命中率", "No verified PB accuracy in indexed same-rule runs"))
                    .on_hover_text(tr(l,"最高分并列、先后不明或命中证据不足时不取次高。","Ties, ambiguous ordering or missing evidence do not fall back to the runner-up."));

            }
        }
        if (s.extra.fire_rate || s.extra.view_speed) && !s.extra.full_aux_range {
            ui.weak(tr(
                l,
                "△ 超出常用量程，悬停看原值",
                "△ Beyond typical range; hover for raw values",
            ));
        }
    });
}
fn rate_limit(m: &Model, s: &PerfCurveUiState) -> f32 {
    if s.extra.full_aux_range {
        m.rate_max
    } else {
        m.rate_p98
    }
    .max(1.)
}
fn view_limit(v: &ViewSpeed, s: &PerfCurveUiState) -> f32 {
    if s.extra.full_aux_range {
        v.max_mean
    } else {
        v.p98_mean
    }
    .max(1.)
}
pub(super) fn opacity(m: Metric, focus: Option<Metric>) -> f32 {
    if focus.is_none_or(|x| x == m) {
        1.
    } else {
        0.24
    }
}
struct Axes<'a> {
    p: &'a egui::Painter,
    rect: Rect,
    t: f64,
    focus: Option<Metric>,
}
impl Axes<'_> {
    fn line(
        &self,
        which: Metric,
        points: impl IntoIterator<Item = (f64, Option<f64>)>,
        lo: f32,
        hi: f32,
        style: bool,
    ) {
        let mut pp = self.p.with_clip_rect(self.rect);
        pp.multiply_opacity(opacity(which, self.focus));
        let stroke = Stroke::new(if which == Spm { 1.8 } else { 1.45 }, which.color());
        let mut run = Vec::new();
        let flush = |v: &mut Vec<Pos2>| {
            if let [p] = v.as_slice() {
                pp.circle_filled(*p, 1.6, stroke.color);
            } else if !v.is_empty() {
                let path = std::mem::take(v);
                if style {
                    pp.extend(egui::Shape::dashed_line(&path, stroke, 5., 3.))
                } else {
                    pp.add(egui::Shape::line(path, stroke));
                }
            }
            v.clear();
        };
        let mut prev_t = None;
        for (t, val) in points {
            let Some(y) = val.filter(|x| x.is_finite()) else {
                flush(&mut run);
                prev_t = None;
                continue;
            };
            if t < 0. || t > self.t + 1e-7 {
                continue;
            }
            if prev_t.is_some_and(|v| t <= v) {
                flush(&mut run);
            }
            let x = self.rect.left() + (t / self.t) as f32 * self.rect.width();
            let frac = ((y as f32 - lo) / (hi - lo).max(1e-6)).clamp(0., 1.);
            let pt = Pos2::new(x, self.rect.bottom() - frac * self.rect.height());
            run.push(pt);
            if y > f64::from(hi) {
                let tip = Pos2::new(x, self.rect.top() + 1.);
                pp.add(egui::Shape::convex_polygon(
                    vec![tip, tip + egui::vec2(-3., 5.), tip + egui::vec2(3., 5.)],
                    stroke.color,
                    Stroke::NONE,
                ));
            }
            prev_t = Some(t);
        }
        flush(&mut run);
    }
}
fn accuracy_path(c: &[CountPoint], width: f32, t: f64) -> Vec<(f64, Option<f64>)> {
    // Source knots remain exact. Re-use the monotone interpolation only across uniform 1s runs.
    let mut out = Vec::new();
    let mut run = Vec::<[f32; 2]>::new();
    let mut prev_cell_hi: Option<f64> = None;
    let steps = (width / t.max(1.) as f32 / 2.).ceil().clamp(1., 8.) as usize;
    let flush = |out: &mut Vec<(f64, Option<f64>)>, r: &mut Vec<[f32; 2]>| {
        let z = if r.len() > 2 && steps > 1 {
            super::accuracy_path::curve(r, steps)
        } else {
            r.clone()
        };
        out.extend(
            z.into_iter()
                .map(|p| (f64::from(p[0]), Some(f64::from(p[1])))),
        );
        r.clear();
    };
    for p in c {
        if let Some(y) = p.accuracy {
            if let Some(hi) = prev_cell_hi {
                if (p.cell_lo - hi).abs() > 1e-5 {
                    flush(&mut out, &mut run);
                    out.push((0.5 * (hi + p.cell_lo), None));
                } else if run
                    .last()
                    .is_some_and(|q| (p.t - f64::from(q[0]) - 1.).abs() > 1e-5)
                {
                    // Adjacent cell with non-1s step (e.g. reconciled 2s span or fractional tail):
                    // flush without emitting None so Axes::line joins linearly without cubic knots.
                    flush(&mut out, &mut run);
                }
            }
            run.push([p.t as f32, y as f32]);
            prev_cell_hi = Some(p.cell_hi);
        } else {
            flush(&mut out, &mut run);
            out.push((p.t, None));
            prev_cell_hi = None;
        }
    }
    flush(&mut out, &mut run);
    out
}
pub(super) fn paint(
    p: &egui::Painter,
    rect: Rect,
    t: f64,
    m: &Model,
    r: References<'_>,
    s: &PerfCurveUiState,
    focus: Option<Metric>,
) {
    let a = Axes { p, rect, t, focus };
    if let Some(preview) = m.preview.as_ref().filter(|_| s.show_score) {
        let mut painter = p.with_clip_rect(rect);
        painter.multiply_opacity(opacity(Score, focus));
        let stroke = Stroke::new(1.2, palette::tint(palette::TEXT_PRIMARY, 155));
        let (lo, hi) = m.bounds;
        for run in &preview.segments {
            let mut path: Vec<Pos2> = Vec::new();
            for (time, actual) in super::curve_data::preview_columns(run, t, rect.width()) {
                let Some(value) = super::spm::equivalent_score(actual, t) else { continue };
                let x = rect.left() + (time / t) as f32 * rect.width();
                let y = rect.bottom() - ((value as f32).clamp(lo, hi) - lo)
                    / (hi - lo).max(1e-3) * rect.height();
                if let Some(last) = path.last() {
                    path.push(Pos2::new(x, last.y));
                }
                path.push(Pos2::new(x, y));
            }
            if path.len() > 1 {
                painter.extend(egui::Shape::dashed_line(&path, stroke, 4., 3.));
            }
        }
    }
    if s.show_acc {
        a.line(
            Accuracy,
            accuracy_path(&m.counts, rect.width(), t),
            0.,
            100.,
            false,
        )
    }
    if s.extra.prior_accuracy {
        if let Some(h) = r.prior {
            a.line(
                Prior,
                accuracy_path(&h.points, rect.width(), t),
                0.,
                100.,
                true,
            )
        }
    }
    if s.extra.spm {
        a.line(
            Spm,
            m.spm.iter().map(|(t, v)| (*t, v.map(|x| x.value))),
            m.bounds.0,
            m.bounds.1,
            false,
        )
    }
    if s.extra.fire_rate {
        a.line(
            Rate,
            m.counts.iter().map(|p| (p.rate_t, p.rate)),
            0.,
            rate_limit(m, s),
            false,
        )
    }
    if s.extra.view_speed {
        if let Some(v) = r.view {
            for seg in &v.segments {
                a.line(
                    View,
                    seg.iter()
                        .map(|p| (f64::from(p.t_ms) / 1000., Some(f64::from(p.mean)))),
                    0.,
                    view_limit(v, s),
                    false,
                )
            }
            for jump in &v.jumps {
                let x = rect.left()
                    + rect.width() * (f64::from(jump.end_ms) / 1000. / t).clamp(0., 1.) as f32;
                let y = rect.top() + 6.;
                p.add(egui::Shape::closed_line(
                    vec![
                        Pos2::new(x, y - 3.),
                        Pos2::new(x + 3., y),
                        Pos2::new(x, y + 3.),
                        Pos2::new(x - 3., y),
                    ],
                    Stroke::new(1., View.color()),
                ));
            }
        }
    }
}
fn observation(c: &[CountPoint], t: f64) -> Option<&CountPoint> {
    let i = c.partition_point(|p| p.t < t);
    let best = [i.checked_sub(1).and_then(|i| c.get(i)), c.get(i)]
        .into_iter()
        .flatten()
        .min_by(|a, b| (a.t - t).abs().total_cmp(&(b.t - t).abs()))?;
    (t >= best.rate_start_s - 1e-7 && t <= best.rate_end_s + 1e-7).then_some(best)
}
pub(super) fn hover(
    l: UiLang,
    s: &PerfCurveUiState,
    m: &Model,
    r: References<'_>,
    t: f64,
) -> Vec<String> {
    let mut lines = vec![];
    if s.show_score {
        if let Some((p, d)) = m.at(t).zip(m.duration) {
            lines.push(format!(
                "{} {:.2} · {} {:.2} @ {:.2}s",
                tr(l, "实得", "Actual"),
                p.actual,
                Score.label(l),
                p.actual * 60. / d,
                p.t
            ));
        }
    }
    let is_local = matches!(m.count_source, CountSeriesSource::LocalHighRes { .. });
    fn acc(l: UiLang, c: Option<&CountPoint>, name: Metric, tag: &str) -> String {
        c.and_then(|p| {
            p.accuracy.map(|y| {
                format!(
                    "{} {y:.1}% · {}/{} [{:.2},{:.2}]s{}{}",
                    name.label(l),
                    p.hits,
                    p.shots,
                    p.start_s,
                    p.end_s,
                    if p.quality == CountQuality::LowSample {
                        tr(l, " 低样本", " low n")
                    } else {
                        ""
                    },
                    if p.is_merged_span || p.window_uses_merged {
                        tr(l, " · 官方合并", " · reconciled")
                    } else {
                        tag
                    }
                )
            })
        })
        .unwrap_or_else(|| {
            let status = if c.is_some_and(|p| p.is_opening_blind) {
                tr(l, "开局盲窗 · 仅计入累计", "opening blind window · cumulative only")
            } else {
                match c.map(|p| p.quality) {
                    Some(CountQuality::NoFire) => tr(l, "本段未开火", "no fire in this interval"),
                    Some(CountQuality::InvalidCounts) => {
                        tr(l, "命中计数不一致", "inconsistent hit counts")
                    }
                    _ => tr(l, "无可靠采样", "no reliable sample"),
                }
            };
            format!("{} — · {status}", name.label(l))
        })
    }
    let c = observation(&m.counts, t);
    let cur_tag = if is_local {
        tr(l, " · 本地", " · local")
    } else {
        ""
    };
    if s.show_acc {
        lines.push(acc(l, c, Accuracy, cur_tag))
    }
    if s.show_cumulative_acc {
        let idx = m.cumulative.partition_point(|p| p.0 <= t + 1e-8);
        let value = idx
            .checked_sub(1)
            .and_then(|i| {
                let (when, v) = m.cumulative[i];
                // The break marker is for drawing only. Never carry the preceding
                // value into an unknown interval before the marker or past the end.
                if t > when + 1e-7 && m.cumulative.get(i + 1).is_none_or(|q| q.1.is_none()) {
                    return None;
                }
                Some(format!("{:.1}% @ {:.2}s{cur_tag}", v?, when))
            })
            .unwrap_or_else(|| "—".into());
        lines.push(format!("{} {value}", Cumulative.label(l)));
    }
    if s.extra.prior_accuracy {
        let pb_tag = if is_local {
            tr(l, " · 官方", " · official")
        } else {
            ""
        };
        lines.push(acc(
            l,
            r.prior.and_then(|p| observation(&p.points, t)),
            Prior,
            pb_tag,
        ))
    }
    if s.extra.spm {
        let i = m.spm.partition_point(|p| p.0 < t);
        let best = [i.checked_sub(1).and_then(|j| m.spm.get(j)), m.spm.get(i)]
            .into_iter()
            .flatten()
            .min_by(|a, b| (a.0 - t).abs().total_cmp(&(b.0 - t).abs()));
        lines.push(best.and_then(|(_, v)| *v).map_or_else(
            || "SPM —".into(),
            |x| format!("SPM {:.1} [{:.2},{:.2}]s", x.value, x.start_s, x.end_s),
        ));
    }
    if s.extra.fire_rate {
        lines.push(
            c.and_then(|p| {
                p.rate.map(|y| {
                    format!(
                        "{} {y:.2}/s [{:.2},{:.2}]s{}",
                        Rate.label(l),
                        p.rate_start_s,
                        p.rate_end_s,
                        if p.is_merged_span {
                            tr(l, " · 官方合并", " · reconciled")
                        } else {
                            cur_tag
                        }
                    )
                })
            })
            .unwrap_or_else(|| format!("{} —", Rate.label(l))),
        )
    }
    if s.extra.view_speed {
        lines.push(
            r.view
                .and_then(|v| v.nearest((t * 1000.).round() as u32))
                .map(|p| {
                    format!(
                        "{:.0}°/s · {} {:.0}°/s [{:.2},{:.2}]s",
                        p.mean,
                        tr(l, "窗内峰", "observed peak"),
                        p.peak,
                        p.start_ms / 1000.,
                        p.end_ms / 1000.
                    )
                })
                .unwrap_or_else(|| format!("{} —", View.label(l))),
        )
    }
    if s.extra.view_speed {
        if let Some(v) = r.view {
            if let Some(j) = v.jumps.iter().find(|x| {
                t >= f64::from(x.start_ms) / 1000. - 0.025
                    && t <= f64::from(x.end_ms) / 1000. + 0.025
            }) {
                lines.push(format!(
                    "◇ {} {:.0}°/s",
                    tr(l, "疑似跳变，未计为甩枪", "Unverified jump, not a flick"),
                    j.observed_deg_s
                ));
            }
        }
    }
    lines
}

pub(super) fn paint_cumulative(
    p: &egui::Painter,
    rect: Rect,
    t: f64,
    series: &[(f64, Option<f64>)],
    focus: Option<Metric>,
) {
    let axes = Axes { p, rect, t, focus };
    axes.line(Cumulative, series.iter().copied(), 0., 100., true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::settings::{AppSettings, ScoreCurveMode};
    fn frame(
        ctx: &egui::Context,
        state: &mut PerfCurveUiState,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1050., 400.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    controls(ui, state, UiLang::En);
                });
            },
        )
    }
    fn click(ctx: &egui::Context, state: &mut PerfCurveUiState, label: &str) {
        let out = frame(ctx, state, Vec::new());
        let p = out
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
            frame(
                ctx,
                state,
                vec![
                    egui::Event::PointerMoved(p),
                    egui::Event::PointerButton {
                        pos: p,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
    }
    #[test]
    fn actual_legend_can_enable_every_curve_then_none_and_preserves_modes() {
        let ctx = egui::Context::default();
        let mut s = PerfCurveUiState {
            mode: ScoreCurveMode::Performance,
            ..Default::default()
        };
        let enabled = |s: &mut PerfCurveUiState| {
            [Score, Accuracy, Spm, Rate, View, Prior, Cumulative].map(|m| *m.flag(s))
        };
        assert_eq!(
            enabled(&mut s),
            [true, true, false, false, false, false, false]
        );
        for m in [Spm, Rate, View, Prior, Cumulative] {
            click(&ctx, &mut s, m.label(UiLang::En));
        }
        assert_eq!(enabled(&mut s), [true; 7]);
        assert_eq!(s.mode, ScoreCurveMode::Performance);
        for m in [Score, Accuracy, Spm, Rate, View, Prior, Cumulative] {
            click(&ctx, &mut s, m.label(UiLang::En));
        }
        assert_eq!(enabled(&mut s), [false; 7]);
        let mut pref = AppSettings::default();
        s.apply_to_settings(&mut pref);
        let mut restored = PerfCurveUiState::from_settings(
            &serde_json::from_str(&serde_json::to_string(&pref).unwrap()).unwrap(),
        );
        assert_eq!(enabled(&mut restored), [false; 7]);
        click(&ctx, &mut s, "Flicks");
        assert_eq!(
            enabled(&mut s),
            [false, true, false, true, true, false, false]
        );
        click(&ctx, &mut s, "Rhythm");
        assert_eq!(
            enabled(&mut s),
            [false, false, true, true, false, false, false]
        );
        click(&ctx, &mut s, "Form");
        assert_eq!(
            enabled(&mut s),
            [false, true, true, false, false, false, false]
        );
        click(&ctx, &mut s, "Default");
        assert_eq!(
            enabled(&mut s),
            [true, true, false, false, false, false, false]
        );
    }

    #[test]
    fn accuracy_path_bridges_adjacent_merged_span_linearly_and_hover_labels_it() {
        let mk = |lo: f64, hi: f64, y: f64, merged: bool| CountPoint {
            t: 0.5 * (lo + hi),
            rate_t: 0.5 * (lo + hi),
            accuracy: Some(y),
            rate: Some(if merged { 5.0 } else { 4.0 }),
            hits: 8,
            shots: 10,
            start_s: lo,
            end_s: hi,
            rate_start_s: lo,
            rate_end_s: hi,
            cell_lo: lo,
            cell_hi: hi,
            is_merged_span: merged,
            window_uses_merged: merged,
            is_opening_blind: false,
            quality: CountQuality::Observed,
        };
        let pts = vec![
            mk(0., 1., 60., false),
            mk(1., 2., 70., false),
            mk(2., 4., 80., true),
            mk(4., 5., 90., false),
            mk(5., 6., 85., false),
        ];
        let path = accuracy_path(&pts, 600., 6.);
        assert!(path.iter().all(|(_, v)| v.is_some()));
        assert!(path.iter().any(|&(t, v)| (t - 3.0).abs() < 1e-6 && v == Some(80.)));
        assert!(path.iter().all(|&(t, _)| t <= 1.5 || t >= 3.0 || (t - 3.0).abs() < 1e-6));

        let m = Model {
            counts: pts,
            count_source: CountSeriesSource::OfficialPerf {
                merged_span_count: 1,
                suffix_recovered: false,
                fallback: None,
            },
            ..Default::default()
        };
        let mut state = PerfCurveUiState::default();
        state.extra.fire_rate = true;
        let zh = hover(UiLang::Zh, &state, &m, References::default(), 3.0).join("\n");
        let en = hover(UiLang::En, &state, &m, References::default(), 3.0).join("\n");
        assert!(zh.contains("官方合并"), "{zh}");
        assert!(en.contains("reconciled"), "{en}");
    }
}
