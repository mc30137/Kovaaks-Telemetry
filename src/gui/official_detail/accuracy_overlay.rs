//! Optional accuracy overlays on the history chart's fixed 0–100% right axis.
//! Interpolated vertices are display-only; the tooltip uses actual sample values.

use super::{accuracy_path, DerivedPerfPoint, PerfCurveUiState, SampleKind, ACCURACY_WINDOW_SECS};
use crate::gui::{
    i18n::{tr, UiLang},
    theme::palette,
};
use eframe::egui::{self, Color32, Pos2, Rect, RichText, Stroke};

#[derive(Clone, Copy, PartialEq, Eq)]
enum AccuracyLine {
    Recent,
    Cumulative,
}
use AccuracyLine::*;

impl AccuracyLine {
    fn enabled(self, state: &PerfCurveUiState) -> bool {
        match self {
            Recent => state.show_acc,
            Cumulative => state.show_cumulative_acc,
        }
    }
    fn color(self) -> Color32 {
        match self {
            Recent => palette::ACC_CYAN,
            Cumulative => Color32::from_rgb(220, 225, 232),
        }
    }
    fn value(self, p: &DerivedPerfPoint<'_>) -> Option<f32> {
        match self {
            Recent => p.recent_accuracy_pct,
            Cumulative => p.cumulative_accuracy_pct,
        }
    }
    fn label(self, lang: UiLang) -> String {
        match self {
            Recent => match lang {
                UiLang::Zh => format!("实时命中率（近 {ACCURACY_WINDOW_SECS} 秒）"),
                UiLang::En => format!("Recent accuracy ({ACCURACY_WINDOW_SECS}s)"),
            },
            Cumulative => tr(lang, "累计命中率", "Cumulative accuracy").to_owned(),
        }
    }
    fn hint(self, lang: UiLang) -> &'static str {
        match self {
            Recent => tr(lang, "青色实线。按近期实际开火数计算；圆滑连线只用于显示，悬停看实测点。",
                "Solid cyan. Recent hits divided by shots; curves between samples are visual only."),
            Cumulative => tr(lang, "浅色虚线。从开局累计命中数除以累计开火数；无法核验的位置留空。",
                "Light dashed line. Hits divided by shots since the start; unverified points are blank."),
        }
    }
}

pub(super) fn controls(ui: &mut egui::Ui, state: &mut PerfCurveUiState, lang: UiLang) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8., 4.);
        ui.weak(tr(lang, "命中率 · 右轴", "Accuracy · right axis"));
        for (line, value) in [
            (Recent, &mut state.show_acc),
            (Cumulative, &mut state.show_cumulative_acc),
        ] {
            let color = if *value {
                line.color()
            } else {
                palette::TEXT_SECONDARY
            };
            changed |= ui
                .checkbox(value, RichText::new(line.label(lang)).color(color))
                .on_hover_text(line.hint(lang))
                .changed();
        }
    });
    changed
}

pub(super) fn any_enabled(s: &PerfCurveUiState) -> bool {
    s.show_acc || s.show_cumulative_acc
}

pub(super) fn has_value(s: &PerfCurveUiState, p: &DerivedPerfPoint<'_>) -> bool {
    [Recent, Cumulative]
        .iter()
        .any(|line| line.enabled(s) && line.value(p).is_some())
}

pub(super) fn paint(
    painter: &egui::Painter,
    series: &[DerivedPerfPoint<'_>],
    s: &PerfCurveUiState,
    plot: Rect,
    last_sec: u32,
) {
    let step = plot.width() / last_sec.max(1) as f32;
    let x = if last_sec == 0 {
        plot.center().x
    } else {
        plot.left()
    };
    let project =
        |[t, pct]: [f32; 2]| Pos2::new(x + step * t, plot.bottom() - plot.height() * pct / 100.);
    for line in [Recent, Cumulative] {
        if !line.enabled(s) {
            continue;
        }
        let runs = accuracy_path::display_runs(
            series
                .iter()
                .map(|p| (p.bucket.sec, line.value(p), p.sample == SampleKind::Second)),
            if line == Recent { step } else { 0. },
        );
        let stroke = Stroke::new(
            if line == Recent { 1.7 } else { 1.5 },
            palette::tint(line.color(), 228),
        );
        for run in runs {
            if let [single] = run.as_slice() {
                painter.circle_filled(project(*single), 1.9, stroke.color);
            } else {
                let path: Vec<_> = run.into_iter().map(project).collect();
                if line == Recent {
                    painter.add(egui::Shape::line(path, stroke));
                } else {
                    painter.extend(egui::Shape::dashed_line(&path, stroke, 5., 3.));
                }
            }
        }
    }
}

pub(super) fn hover(
    s: &PerfCurveUiState,
    p: &DerivedPerfPoint<'_>,
    painter: &egui::Painter,
    x: f32,
    y: impl Fn(f32) -> f32,
) {
    for line in [Recent, Cumulative] {
        if let Some(v) = line.value(p).filter(|_| line.enabled(s)) {
            let pos = Pos2::new(x, y(v));
            if line == Recent {
                painter.circle_filled(pos, 3., line.color());
            } else {
                painter.circle_stroke(pos, 4.5, Stroke::new(1.5, line.color()));
            }
        }
    }
}

pub(super) fn hover_values(
    s: &PerfCurveUiState,
    p: &DerivedPerfPoint<'_>,
    lang: UiLang,
) -> Vec<String> {
    [Recent, Cumulative]
        .into_iter()
        .filter(move |line| line.enabled(s))
        .map(move |line| {
            let val = line
                .value(p)
                .map(|v| format!("{v:.1}%"))
                .unwrap_or_else(|| "—".into());
            format!("{} {val}", line.label(lang))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::settings::ScoreCurveMode;
    use crate::gui::theme::configure_visuals_and_fonts;

    #[test]
    fn each_native_checkbox_toggles_only_its_own_line_and_wraps_on_narrow_screens() {
        for lang in [UiLang::En, UiLang::Zh] {
            for width in [370., 800.] {
                let ctx = egui::Context::default();
                configure_visuals_and_fonts(&ctx);
                let mut state = PerfCurveUiState::default();
                let frame = |state: &mut PerfCurveUiState, events| {
                    let mut changed = false;
                    let out = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                Pos2::ZERO,
                                egui::vec2(width, 200.),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default()
                                .show(ctx, |ui| changed = controls(ui, state, lang));
                        },
                    );
                    (out, changed)
                };
                for (line, expected) in [
                    (Cumulative, (true, true)),
                    (Recent, (false, true)),
                    (Cumulative, (false, false)),
                    (Recent, (true, false)),
                ] {
                    let (out, _) = frame(&mut state, vec![]);
                    let find = |name: &str| {
                        out.shapes
                            .iter()
                            .find_map(|s| match &s.shape {
                                egui::Shape::Text(text) if text.galley.text() == name => {
                                    let bounds = s.shape.visual_bounding_rect();
                                    assert!(
                                        s.clip_rect.expand(1.).contains_rect(bounds),
                                        "{name} clipped at {width}"
                                    );
                                    Some(bounds.center())
                                }
                                _ => None,
                            })
                            .expect("checkbox text must be visible")
                    };
                    let pos = find(&line.label(lang));
                    let click = |pressed| egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    };
                    frame(
                        &mut state,
                        vec![egui::Event::PointerMoved(pos), click(true)],
                    );
                    assert!(frame(&mut state, vec![click(false)]).1);
                    assert_eq!((state.show_acc, state.show_cumulative_acc), expected);
                    assert_eq!(state.mode, ScoreCurveMode::Record);
                }
            }
        }
    }
}
