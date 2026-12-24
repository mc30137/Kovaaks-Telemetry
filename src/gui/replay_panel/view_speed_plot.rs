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
        let max = v.max_mean.max(1.);
        ui.weak(format!(
            "{}  ·  0–{max:.0} °/s",
            tr(
                lang,
                "80 ms 平滑 · 本局回放时钟，不代表鼠标速度",
                "80 ms average · replay clock, not mouse speed"
            )
        ));
        let (area, resp) =
            ui.allocate_exact_size(Vec2::new(ui.available_width().max(1.), 76.), Sense::hover());
        let plot = area.shrink(3.);
        if plot.width() < 1. || plot.height() < 1. {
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
        for run in &v.segments {
            let points = run
                .iter()
                .map(|p| xy(p.t_ms as f32, p.mean))
                .collect::<Vec<_>>();
            if points.len() == 1 {
                painter.circle_filled(points[0], 1.5, color);
            } else {
                painter.add(egui::Shape::line(points, Stroke::new(1.6, color)));
            }
        }
        for j in &v.jumps {
            let x = xy(j.end_ms as f32, max).x;
            painter.circle_filled(
                Pos2::new(x, plot.top() + 3.),
                2.,
                ui.visuals().warn_fg_color,
            );
        }
        let x = xy(playhead.clamp(0., seq.duration_ms as f32), 0.).x;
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
