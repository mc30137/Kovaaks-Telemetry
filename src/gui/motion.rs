//! Per-context motion. Only unfinished transitions schedule another frame.
use eframe::egui::{Context, Id};
use std::time::Duration;

pub(super) struct MotionTokens;
impl MotionTokens {
    pub const HOVER_SEC: f32 = 0.12;
    pub const PRESS_SEC: f32 = 0.08;
    pub const TAB_SWITCH_SEC: f32 = 0.15;
    pub const SELECTION_SEC: f32 = 0.15;
    pub const CARD_UPDATE_SEC: f32 = 0.20;
    pub const RUN_SWITCH_SEC: f32 = 0.22;
    pub const CURVE_REVEAL_SEC: f32 = 0.38;
    pub const OVERLAY_SEC: f32 = 0.14;
}

pub(super) fn ease_out_cubic(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}

pub(super) fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    if t < 0.5 {
        4. * t.powi(3)
    } else {
        1. - 4. * (1. - t).powi(3)
    }
}

pub(super) fn ease_out_quart(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(4)
}

const CONFIG: &str = "telemetry-motion-enabled";

pub(super) fn sync_context_config(ctx: &Context, enabled: bool) {
    ctx.data_mut(|d| d.insert_temp(Id::new(CONFIG), enabled));
}

pub(super) fn animations_enabled(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp(Id::new(CONFIG)).unwrap_or(true))
}

pub(super) fn animate_bool(ctx: &Context, id: Id, value: bool, duration_sec: f32) -> f32 {
    if animations_enabled(ctx) {
        ctx.animate_bool_with_time(id, value, duration_sec)
    } else {
        u8::from(value) as f32
    }
}

pub(super) fn animate_value(ctx: &Context, id: Id, target: f32, duration_sec: f32) -> f32 {
    if animations_enabled(ctx) {
        ctx.animate_value_with_time(id, target, duration_sec)
    } else {
        target
    }
}

pub(super) fn reveal_progress(ctx: &Context, key: Id, trigger_id: Id, duration_sec: f32) -> f32 {
    let now = ctx.input(|i| i.time);
    let enabled = animations_enabled(ctx) && duration_sec > 0.;
    let start = ctx.data_mut(|d| {
        let state = d.get_temp_mut_or_insert_with(key, || (trigger_id, now));
        if state.0 != trigger_id {
            *state = (trigger_id, now);
        }
        if !enabled {
            state.1 = f64::NEG_INFINITY;
        }
        state.1
    });
    let elapsed = (now - start).max(0.) as f32;
    if enabled && elapsed < duration_sec {
        ctx.request_repaint_after(Duration::from_millis(16));
        elapsed / duration_sec
    } else {
        1.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settled_and_disabled_frames_do_not_schedule_repaints() {
        let ctx = Context::default();
        let key = Id::new("idle");
        for i in 0..8 {
            let enabled = i < 5;
            let out = ctx.run(
                eframe::egui::RawInput {
                    time: Some(i as f64),
                    ..Default::default()
                },
                |ctx| {
                    sync_context_config(ctx, enabled);
                    let trigger = if enabled { key } else { key.with(i) };
                    reveal_progress(ctx, key, trigger, MotionTokens::CURVE_REVEAL_SEC);
                    animate_bool(ctx, key.with("hover"), !enabled, MotionTokens::HOVER_SEC);
                    animate_value(
                        ctx,
                        key.with("value"),
                        if enabled { 0. } else { 1. },
                        MotionTokens::CARD_UPDATE_SEC,
                    );
                },
            );
            if i >= 3 {
                assert_eq!(
                    out.viewport_output[&eframe::egui::ViewportId::ROOT].repaint_delay,
                    Duration::MAX
                );
            }
        }
    }

    #[test]
    fn isolation_reveal_switch_and_settle() {
        let ctx = Context::default();
        let other = Context::default();
        let key = Id::new("reveal");
        sync_context_config(&other, false);
        assert!(animations_enabled(&ctx));
        assert_eq!(animate_bool(&other, key, true, 0.1), 1.);
        assert_eq!(animate_value(&other, key, 42., 0.1), 42.);
        assert_eq!(reveal_progress(&other, key, key, 0.38), 1.);
        let frame = |time, run, expected| {
            let _ = ctx.run(
                eframe::egui::RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    assert_eq!(reveal_progress(ctx, key, Id::new(run), 0.38), expected);
                },
            );
        };
        frame(0., 1, 0.);
        frame(0.19, 1, 0.5);
        frame(0.4, 1, 1.);
        frame(0.5, 2, 0.);
        sync_context_config(&ctx, false);
        frame(0.51, 2, 1.);
        sync_context_config(&ctx, true);
        frame(0.52, 2, 1.);
        for ease in [ease_in_out_cubic, ease_out_cubic, ease_out_quart] {
            assert_eq!(ease(-1.), 0.);
            assert_eq!(ease(2.), 1.);
            assert!(ease(0.3) < ease(0.7));
        }
    }
}
