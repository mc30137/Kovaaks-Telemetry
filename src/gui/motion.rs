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
    pub const RAIL_COLLAPSE_SEC: f32 = 0.20;
    pub const DRAWER_COLLAPSE_SEC: f32 = 0.20;
    pub const PAGE_SWITCH_SEC: f32 = 0.18;
    pub const TAB_SLIDE_SEC: f32 = 0.18;
    pub const NUMBER_TWEEN_SEC: f32 = 0.24;
    pub const POPOVER_SEC: f32 = 0.14;
    pub const OVERLAY_SEC: f32 = Self::POPOVER_SEC;
    pub const SLEEP_FADE_SEC: f32 = 0.22;
}

pub(super) fn ease_out_expo(t: f32) -> f32 {
    if t >= 1.0 {
        1.0
    } else {
        1.0 - (-10.0 * t.max(0.0)).exp2()
    }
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
    ctx.data_mut(|d| {
        let id = Id::new(CONFIG);
        if d.get_temp::<bool>(id) == Some(false) && enabled {
            *d.get_temp_mut_or_default::<u64>(id) += 1;
        }
        d.insert_temp(id, enabled);
    });
}

/// Unknown viewport state is treated as visible/focused (headless callers).
pub(super) fn window_activity(ctx: &Context) -> (bool, bool) {
    ctx.input(|i| {
        let viewport = i.viewport();
        let minimized = viewport.minimized == Some(true);
        (minimized, !minimized && viewport.focused.unwrap_or(true))
    })
}

pub(super) fn foreground(ctx: &Context) -> bool {
    window_activity(ctx).1
}

pub(super) fn animations_enabled(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp(Id::new(CONFIG)).unwrap_or(true))
}

// Scope egui tweens to the current enabled interval. Disabled frames never tick old tweens.
fn tween_id(ctx: &Context, id: Id) -> Option<Id> {
    if !foreground(ctx) {
        return None;
    }
    ctx.data(|d| {
        let config = Id::new(CONFIG);
        d.get_temp::<bool>(config)
            .unwrap_or(true)
            .then(|| id.with(d.get_temp::<u64>(config).unwrap_or_default()))
    })
}

pub(super) fn animate_bool(ctx: &Context, id: Id, value: bool, duration_sec: f32) -> f32 {
    if let Some(id) = tween_id(ctx, id) {
        ctx.animate_bool_with_time(id, value, duration_sec)
    } else {
        u8::from(value) as f32
    }
}

pub(super) fn animate_value(ctx: &Context, id: Id, target: f32, duration_sec: f32) -> f32 {
    if let Some(id) = tween_id(ctx, id).filter(|_| duration_sec > 0.0 && target.is_finite()) {
        ctx.animate_value_with_time(id, target, duration_sec)
    } else {
        target
    }
}

pub(super) fn animate_number(ctx: &Context, id: Id, target: f32, duration_sec: f32) -> f32 {
    animate_value(ctx, id, target, duration_sec)
}

/// Use local x coordinates so moving a parent panel never drags the slider out of its track.
pub(super) fn sliding_indicator_x(
    ctx: &Context,
    id: Id,
    target_min_x: f32,
    target_w: f32,
    duration_sec: f32,
) -> (f32, f32) {
    (
        animate_value(ctx, id.with("x"), target_min_x, duration_sec),
        animate_value(ctx, id.with("width"), target_w, duration_sec),
    )
}

pub(super) fn panel_reveal(
    ctx: &Context,
    key: Id,
    trigger_id: Id,
    duration_sec: f32,
) -> (f32, f32) {
    let alpha = ease_out_cubic(reveal_progress(ctx, key, trigger_id, duration_sec));
    (alpha, 5.0 * (1.0 - alpha))
}

/// Only for foreground, time-based effects. egui 0.28 subtracts predicted_dt
/// from the delay, which otherwise turns a 16 ms request into an immediate one.
pub(super) fn request_effect_frame(ctx: &Context, remaining_sec: f32) {
    let predicted = ctx.input(|i| Duration::try_from_secs_f32(i.predicted_dt).unwrap_or_default());
    let delay = Duration::from_secs_f32(remaining_sec.min(0.016));
    ctx.request_repaint_after(predicted.saturating_add(delay));
}

pub(super) fn reveal_progress(ctx: &Context, key: Id, trigger_id: Id, duration_sec: f32) -> f32 {
    // A background selection can display its final state, but must not
    // consume the reveal trigger before the user returns.
    if !foreground(ctx) {
        return 1.;
    }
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
        request_effect_frame(ctx, duration_sec - elapsed);
        elapsed / duration_sec
    } else {
        1.
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_keeps_a_real_delay_until_the_last_frame() {
        use eframe::egui::{RawInput, ViewportId};
        for predicted_dt in [1. / 60., 1. / 170.] {
            let ctx = Context::default();
            let key = Id::new("paced-reveal");
            let frame = |ms| {
                let input = RawInput {
                    time: Some(f64::from(ms) / 1000.),
                    predicted_dt,
                    ..Default::default()
                };
                let out = ctx.run(input, |ctx| {
                    reveal_progress(ctx, key, key, 0.1);
                });
                out.viewport_output[&ViewportId::ROOT].repaint_delay
            };
            frame(0);
            frame(10);
            for (ms, expected) in [(20, 16), (95, 5)] {
                let error = frame(ms).abs_diff(Duration::from_millis(expected));
                assert!(error < Duration::from_micros(1));
            }
            assert_eq!(frame(110), Duration::MAX);
        }
    }

    #[test]
    fn background_tweens_do_not_schedule_frames_or_consume_new_reveal() {
        use eframe::egui::{RawInput, ViewportId};
        let ctx = Context::default();
        let key = Id::new("background-reveal");
        for i in 0..6 {
            let visible = i >= 4;
            let minimized = i == 2;
            let mut input = RawInput {
                time: Some(f64::from(i)),
                ..Default::default()
            };
            let viewport = input.viewports.get_mut(&ViewportId::ROOT).unwrap();
            viewport.minimized = Some(minimized);
            viewport.focused = Some(visible);
            let out = ctx.run(input, |ctx| {
                sync_context_config(ctx, true);
                assert_eq!(window_activity(ctx), (minimized, visible));
                let reveal = reveal_progress(ctx, key, key, 0.38);
                assert_eq!(reveal, if i == 4 { 0. } else { 1. });
                if !visible {
                    assert_eq!(animate_bool(ctx, key.with("bool"), true, 0.12), 1.);
                    assert_eq!(animate_value(ctx, key.with("value"), i as f32, 0.2), i as f32);
                }
            });
            if (2..4).contains(&i) {
                assert_eq!(out.viewport_output[&ViewportId::ROOT].repaint_delay, Duration::MAX);
            }
        }
    }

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
    fn number_slider_and_panel_reach_targets_and_stop() {
        let ctx = Context::default();
        let key = Id::new("panel");
        for (i, t) in [0., 1., 1.09, 1.5, 2., 3., 4., 5.].into_iter().enumerate() {
            let out = ctx.run(
                eframe::egui::RawInput {
                    time: Some(t),
                    ..Default::default()
                },
                |ctx| {
                    sync_context_config(ctx, i != 6);
                    let target = if i == 0 {
                        0.
                    } else if i >= 6 {
                        70.
                    } else {
                        40.
                    };
                    let trigger = Id::new(target as u32);
                    let n =
                        animate_number(ctx, key.with("n"), target, MotionTokens::NUMBER_TWEEN_SEC);
                    let slider = sliding_indicator_x(
                        ctx,
                        key,
                        target,
                        20. + target,
                        MotionTokens::TAB_SLIDE_SEC,
                    );
                    let panel = panel_reveal(ctx, key, trigger, MotionTokens::PAGE_SWITCH_SEC);
                    if i == 1 {
                        assert_eq!(panel, (0., 5.));
                    } else if i == 2 {
                        assert!(n > 0. && n < target);
                        assert!(slider.0 > 0. && slider.0 < target);
                        assert!(slider.1 > 20. && slider.1 < 20. + target);
                        assert!((panel.0 - 0.875).abs() < 1e-5);
                        assert!((panel.1 - 0.625).abs() < 1e-5);
                    } else if i >= 3 {
                        assert_eq!(n, target);
                        assert_eq!(slider, (target, 20. + target));
                        assert_eq!(panel, (1., 0.));
                    }
                },
            );
            if i >= 5 {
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
        for ease in [
            ease_in_out_cubic,
            ease_out_cubic,
            ease_out_quart,
            ease_out_expo,
        ] {
            assert_eq!(ease(-1.), 0.);
            assert_eq!(ease(2.), 1.);
            assert!(ease(0.3) < ease(0.7));
        }
    }
}
