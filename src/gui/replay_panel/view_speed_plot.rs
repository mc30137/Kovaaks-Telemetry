//! Native replay-clock fallback when no official-clock pairing can be proven.
use super::{egui, tr, ReplaySequence, UiLang};
use egui::{Color32, Pos2, Sense, Stroke, Vec2};

pub(super) fn show(ui: &mut egui::Ui, lang: UiLang, seq: &ReplaySequence, playhead: f32) {
    egui::CollapsingHeader::new(tr(
        lang,
        "视角角速度 · 回放时间",
        "View speed · replay time",
    ))
    .id_source("replay-local-view-speed")
    .default_open(false)
    .show(ui, |ui| {
        let v = &seq.view_speed;
        if v.segments.is_empty() && v.jumps.is_empty() {
            ui.weak(tr(
                lang,
                "没有连续、有效的视角样本。",
                "No continuous, valid camera samples.",
            ));
            return;
        }
        let max = if v.max_mean.is_finite() {
            v.max_mean.max(1.)
        } else {
            1.
        };
        ui.weak(format!(
            "{}  ·  0–{max:.0} °/s",
            tr(
                lang,
                "80 ms 平滑 · 本局回放时钟，不代表鼠标速度",
                "80 ms average · replay clock, not mouse speed"
            )
        ));
        let width = ui.available_width();
        if !(1.0..=65_536.0).contains(&width) {
            return;
        }
        let (area, resp) = ui.allocate_exact_size(Vec2::new(width, 76.), Sense::hover());
        let plot = area.shrink(3.);
        if !super::valid_viewport(plot) {
            return;
        }
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 3., ui.visuals().faint_bg_color);
        let xy = |t: f32, s: f32| {
            Pos2::new(
                plot.left() + t / seq.duration_ms.max(1) as f32 * plot.width(),
                plot.bottom() - (s / max).clamp(0., 1.) * plot.height(),
            )
        };
        let color = Color32::from_rgb(250, 140, 128);
        let mut remaining = 32_768;
        for run in v.segments.iter().take(32_768) {
            let len = run.len().min(remaining);
            remaining -= len;
            // A missing sample is a break, never a line across a gap.
            for span in run[..len].split(|p| !p.mean.is_finite() || p.t_ms > seq.duration_ms) {
                match span {
                    [] => {}
                    [p] => {
                        painter.circle_filled(xy(p.t_ms as f32, p.mean), 1.5, color);
                    }
                    _ => {
                        let points = span.iter().map(|p| xy(p.t_ms as f32, p.mean)).collect();
                        painter.add(egui::Shape::line(points, Stroke::new(1.6, color)));
                    }
                }
            }
            if remaining == 0 {
                break;
            }
        }
        for j in v
            .jumps
            .iter()
            .take(32_768)
            .filter(|j| j.end_ms <= seq.duration_ms)
        {
            let x = xy(j.end_ms as f32, max).x;
            painter.circle_filled(
                Pos2::new(x, plot.top() + 3.),
                2.,
                ui.visuals().warn_fg_color,
            );
        }
        let x = xy(playhead.max(0.).min(seq.duration_ms as f32), 0.).x;
        painter.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1., ui.visuals().weak_text_color()),
        );
        if let Some(pos) = resp.hover_pos() {
            let t = ((pos.x - plot.left()) / plot.width()).clamp(0., 1.) * seq.duration_ms as f32;
            let msg = if let Some(j) = v.jumps.iter().find(|j| {
                t >= j.start_ms.saturating_sub(25) as f32 && t <= j.end_ms.saturating_add(25) as f32
            }) {
                format!(
                    "{}  {:.1} °/s",
                    tr(
                        lang,
                        "异常跳变，不能确认为真实甩枪；原区间观测",
                        "Unverified jump; observed interval"
                    ),
                    j.observed_deg_s
                )
            } else if let Some(point) = v.nearest(t.round() as u32) {
                format!(
                    "{:.2}s  ·  {} {:.1} °/s\n{} {:.1} °/s  ·  {:.0} ms",
                    point.t_ms as f32 / 1000.,
                    tr(lang, "平滑", "Mean"),
                    point.mean,
                    tr(lang, "窗内采样区间最高", "Peak observed interval"),
                    point.peak,
                    point.end_ms - point.start_ms
                )
            } else {
                tr(
                    lang,
                    "此时没有连续视角证据",
                    "No continuous camera evidence here",
                )
                .to_owned()
            };
            resp.on_hover_text(msg);
        }
    });
}

#[test]
fn w7_speed_plot_splits_invalid_runs_and_zero_duration_is_finite() {
    use crate::types::{ReplayFrameTuple, SessionReplayData};
    let mut seq = ReplaySequence::build(&SessionReplayData {
        frames: vec![ReplayFrameTuple(8, 0, 0, 0, vec![], vec![]); 100],
        duration_ms: 800,
        ..Default::default()
    });
    let run = &mut seq.view_speed.segments[0];
    run[5].mean = f32::NAN;
    seq.view_speed.max_mean = f32::INFINITY;
    for duration in [800, 0] {
        seq.duration_ms = duration;
        let ctx = egui::Context::default();
        ctx.memory_mut(|m| m.set_everything_is_visible(true));
        let out = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| show(ui, UiLang::En, &seq, f32::NAN));
        });
        let mut curves = 0;
        for s in out.shapes {
            match s.shape {
                egui::Shape::Path(path) => {
                    assert!(path.points.iter().all(|p| p.is_finite()));
                    if path.stroke.color
                        == egui::epaint::ColorMode::Solid(Color32::from_rgb(250, 140, 128))
                    {
                        curves += 1;
                    }
                }
                egui::Shape::LineSegment { points, .. } => {
                    assert!(points.iter().all(|p| p.is_finite()));
                }
                _ => {}
            }
        }
        assert_eq!(curves, if duration == 0 { 0 } else { 2 });
    }
}
