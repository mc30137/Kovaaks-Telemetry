//! Deterministic, in-memory adversarial tests. Import the private replay modules
//! directly so this target needs neither a public GUI API nor the desktop app.
#![allow(dead_code)]

use eframe::egui::{Pos2, Rect, Vec2};
use kovaaks_telemetry::{collector, math, types};
use replay_math::*;
use replay_spatial_overlay::*;
use types::*;

#[path = "../src/gui/i18n.rs"]
mod i18n;
#[path = "../src/gui/replay_math.rs"]
mod replay_math;
#[path = "../src/gui/replay_spatial_overlay.rs"]
mod replay_spatial_overlay;

// Minimal adapters for unrelated private GUI dependencies. The production
// speed plot and theme are exercised in the library tests.
mod gui {
    pub(crate) use super::{i18n, replay_math, replay_spatial_overlay};
    pub mod data {
        pub fn normalize_scenario_key(name: &str) -> String {
            name.replace("(Live Capture)", "").trim().to_lowercase()
        }
    }
    pub mod theme {
        pub mod palette {
            use eframe::egui::Color32;
            pub fn tint(c: Color32, alpha: u8) -> Color32 {
                Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha)
            }
        }
    }
}
mod official_detail {
    pub mod view_speed {
        #[derive(Debug, Clone, Default)]
        pub struct ViewSpeed;
        pub fn from_replay(_: &crate::types::SessionReplayData) -> ViewSpeed {
            ViewSpeed
        }
    }
}

fn replay(n: usize) -> SessionReplayData {
    SessionReplayData {
        source_start_ms: None,
        replay_version: REPLAY_SCHEMA_VERSION.to_owned(),
        scenario_name: "synthetic".into(),
        session_start_utc_ms: 0,
        duration_ms: n.saturating_sub(1) as u32 * 2,
        base_interval_ms: 2,
        cam_origin_cm: [0; 3],
        cam_keys: vec![],
        target_catalog: vec![ReplayTargetMeta {
            target_uid: 1,
            collider_kind: 0,
            radius_cm: 25.,
            half_height_cm: 25.,
            anchor_pos_cm: [500, 0, 0],
        }],
        frames: (0..n)
            .map(|i| {
                ReplayFrameTuple(
                    if i == 0 { 0 } else { 2 },
                    0,
                    0,
                    1,
                    if i == 0 { vec![1] } else { vec![] },
                    vec![],
                )
            })
            .collect(),
        events: vec![],
        is_truncated_window: false,
        map_boxes: vec![],
        count_timeline: None,
    }
}

fn event(t_offset_ms: u32, event_kind: u8) -> ReplayCombatEvent {
    ReplayCombatEvent {
        t_offset_ms,
        event_kind,
        target_uid: 1,
        plane_du_mm: 0,
        plane_dv_mm: 0,
        pitch_centi_deg: 0,
        yaw_centi_deg: 0,
    }
}

#[test]
fn empty_single_and_duplicate_stamps() {
    let empty = ReplaySequence::build(&replay(0));
    assert!(empty.sample_at(0.).is_none() && empty.sample_trace_2d_at(0.).is_none());
    let one = ReplaySequence::build(&replay(1));
    assert!(!one.is_playable());
    assert_eq!(one.sample_at(99.).unwrap().t_ms, 0.);
    assert_eq!(one.sample_trace_2d_at(99.).unwrap().speed_deg_s, 0.);
    let mut data = replay(3);
    data.frames[1].0 = 0;
    data.frames[1].2 = 100;
    data.frames[2].2 = 300;
    data.duration_ms = 2;
    data.base_interval_ms = 0;
    let seq = ReplaySequence::build(&data);
    assert_eq!(seq.sample_at(0.).unwrap().yaw_deg, 1.);
    assert_eq!(seq.sample_at(1.).unwrap().yaw_deg, 2.);
    assert_eq!(seq.sample_trace_2d_at(0.).unwrap().speed_deg_s, 0.);
    assert!(seq.sample_rate_hz().is_finite());
    let a = seq.sample_at(1.).unwrap();
    let b = seq.sample_at(0.).unwrap();
    assert_eq!(angular_speed_deg_s(&a, &b), 0.);
    assert_eq!(angular_speed_deg_s(&a, &a), 0.);
}

#[test]
fn nonfinite_samples_and_backwards_overlay_clocks_are_rejected() {
    let mut seq = ReplaySequence::build(&replay(4));
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(seq.sample_at(bad).is_none());
        assert!(seq.sample_trace_2d_at(bad).is_none());
        assert!(project_ray_to_target_plane([0.; 3], [500., 0., 0.], bad, 0.).is_none());
        assert!(project_ray_to_target_plane([0.; 3], [bad, 0., 0.], 0., 0.).is_none());
        let a = seq.sample_at(0.).unwrap();
        let mut b = seq.sample_at(2.).unwrap();
        b.pitch_deg = bad;
        assert_eq!(angular_speed_deg_s(&a, &b), 0.);
        let view = FpvViewCamera::from_frame_with_offset(&a, bad, bad);
        assert_eq!((view.pitch_deg, view.yaw_deg), (0., 0.));
    }
    seq.trace_2d.last_mut().unwrap().t_ms = -1.;
    assert!(seq.sample_trace_2d_at(1.).is_none());
    seq.frames[2].t_ms = 1.;
    let data = build_spatial_shot_overlay_with_exclusions(
        &seq.frames,
        &seq.catalog,
        &[event(0, 0)],
        &[],
        false,
    );
    assert!(data.points.is_empty());
}

#[test]
fn extreme_map_anchors_and_out_of_window_kill() {
    let mut data = replay(4);
    data.target_catalog[0].anchor_pos_cm = [i32::MAX, i32::MIN, 0];
    data.frames[0].5.push((1, 100, -100, 1));
    data.map_boxes.push(ReplayMapBox {
        min_cm: [i32::MIN; 3],
        max_cm: [i32::MIN + 1; 3],
        surface_kind: 0,
    });
    data.events.push(event(u32::MAX, 2));
    let seq = ReplaySequence::build(&data);
    assert_eq!(
        seq.frames[0].targets[0].1,
        [i32::MAX as f32, i32::MIN as f32, 1.]
    );
    assert!(seq.trace_2d_kills[0].end_idx < seq.trace_2d.len());
    assert!(seq.spatial_overlay.points.is_empty());
}

#[test]
fn long_500hz_constant_signal_and_sparse_corrupt_duration() {
    let mut data = replay(80_001);
    data.events = (0..12_000).map(|i| event(i * 10, (i % 3) as u8)).collect();
    let seq = ReplaySequence::build(&data);
    assert_eq!(seq.trace_2d.len(), 80_001);
    assert!(seq.trace_2d.iter().all(|p| p.speed_deg_s == 0.));
    let perf = ReplayPerformance::build(&seq, true);
    assert_eq!(perf.samples.len(), 641);
    assert!(perf.samples.iter().all(|&(_, y)| y == 1.));
    let overlay = &seq.spatial_overlay;
    assert_eq!(overlay.located_count, 12_000);
    assert_eq!(overlay.points.len(), MAX_SPATIAL_OVERLAY_POINTS);
    for (kind, quota) in [(0, 360), (1, 100), (2, 140)] {
        let ids: Vec<_> = overlay
            .points
            .iter()
            .filter(|p| p.event_kind == kind)
            .map(|p| p.event_index)
            .collect();
        let expected: Vec<_> = (0..quota)
            .map(|i| (i * 3999 / (quota - 1)) * 3 + kind as usize)
            .collect();
        assert_eq!(ids, expected);
    }
    let mut empty = replay(0);
    empty.duration_ms = u32::MAX;
    empty.events.push(event(0, 1));
    assert!(
        ReplayPerformance::build(&ReplaySequence::build(&empty), false)
            .samples
            .is_empty()
    );
    let mut oversized = replay(3);
    oversized.frames[0].4 = (1..=65_535).collect();
    assert!(!ReplaySequence::build(&oversized).is_playable());
}

#[test]
fn viewport_and_degenerate_geometry() {
    let cam = [0.; 3];
    let a = [100., 0., 0.];
    let b = [100., 1., 0.];
    let c = [100., 2., 0.];
    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.));
    assert_eq!(
        project_world_to_screen(a, cam, 0., 0., 90., rect)
            .unwrap()
            .0,
        rect.center()
    );
    assert!(project_world_segment_clipped(a, a, cam, 0., 0., 90., rect).is_none());
    for poly in [
        vec![a, b, c],
        vec![a, b, b],
        vec![a; 100_000],
        vec![a, b, [f32::NAN, 1., 0.]],
    ] {
        assert!(project_world_polygon_clipped(&poly, cam, 0., 0., 90., rect).is_empty());
    }
    let tri = [a, b, [100., 1., 1.]];
    let normal = project_world_polygon_clipped(&tri, cam, 0., 0., 90., rect);
    assert_eq!(normal.len(), 3);
    for (world, p) in tri.into_iter().zip(normal) {
        assert_eq!(
            p,
            project_world_to_screen(world, cam, 0., 0., 90., rect)
                .unwrap()
                .0
        );
    }
    for bad in [0., -1., f32::NAN, f32::INFINITY, f32::MAX] {
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(100., bad));
        assert!(project_world_to_screen(a, cam, 0., 0., 90., viewport).is_none());
        assert!(project_direction_to_screen(a, 0., 0., 90., viewport).is_none());
        assert!(project_world_segment_clipped(a, b, cam, 0., 0., 90., viewport).is_none());
        assert!(project_world_polygon_clipped(&tri, cam, 0., 0., 90., viewport).is_empty());
    }
}

#[test]
fn fixed_seed_angle_projection_and_scale_fuzz() {
    let mut seed = 0x7b49_23edu32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        f32::from_bits(seed)
    };
    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920., 1080.));
    assert_eq!(wrap_angle_180(f32::MAX), 0.);
    assert_eq!(wrap_angle_180(180.), -180.);
    assert!(lerp_angle_deg(f32::MAX, f32::MIN, 0.5).is_finite());
    for _ in 0..10_000 {
        let (x, y, z) = (next(), next(), next());
        let wrap = wrap_angle_180(x);
        assert!((-180.0..180.0).contains(&wrap));
        if x.is_finite() && x.abs() >= 16_777_216. {
            let r = f64::from(x) % 360.;
            assert_eq!(wrap, ((r + 180.).rem_euclid(360.) - 180.) as f32);
        }
        assert!(lerp_angle_deg(x, y, z).is_finite());
        let bounds = TraceBounds2D::from_points(&[TracePoint2D {
            x,
            y,
            t_ms: 0.,
            speed_deg_s: 0.,
        }]);
        assert!(bounds.valid());
        let scale = trace_fit_scale(x, y, bounds, z);
        assert!(scale > 0. && scale.is_finite());
        let a = [500., x, y];
        let b = [z, 1., 2.];
        let cam = [0.; 3];
        if let Some((p, d, f)) = project_world_to_screen(a, cam, 0., 0., z, rect) {
            assert!(p.is_finite() && d.is_finite() && f.is_finite());
        }
        if let Some([p, q]) = project_world_segment_clipped(a, b, cam, 0., 0., 90., rect) {
            assert!(p.is_finite() && q.is_finite() && p != q);
        }
        let poly = project_world_polygon_clipped(&[a, b, [100., 5., 9.]], cam, 0., 0., 90., rect);
        assert!(poly.is_empty() || (poly.len() >= 3 && poly.iter().all(|p| p.is_finite())));
    }
}

#[test]
fn reversed_source_shots_do_not_become_trusted_after_alignment() {
    let mut data = replay(100);
    data.events = vec![event(10, 1), event(80, 0), event(40, 1)];
    let seq = ReplaySequence::build(&data);
    let mut report = AiCoachSessionReport::default();
    report.session_meta.integrity_check.official_shots_fired = 3;
    report.session_meta.integrity_check.telemetry_shots_fired = 3;
    assert_eq!(seq.shot_time_ms(2, &report), None);
}

#[test]
fn large_window_rounding_and_stalled_clocks() {
    let mut seq = ReplaySequence::build(&replay(4));
    seq.duration_ms = 4_294_959_001;
    let report = AiCoachSessionReport::default();
    // The f32 representation of the starting time rounds up by 104ms.
    assert!(seq.window_time_ms(4_294_959, 4_294_960, &report).is_none());
    for frame in &mut seq.frames {
        frame.t_ms = 10.;
    }
    assert!(!seq.is_playable());
    assert!(ReplayPerformance::build(&seq, true).samples.is_empty());
    seq.frames[1].t_ms = f32::NAN;
    assert!(ReplayPerformance::build(&seq, false).samples.is_empty());
    assert!(direction_from_pitch_yaw(f32::INFINITY, 0.)
        .into_iter()
        .all(f32::is_finite));
    assert!(project_world_to_screen(
        [100., 0., 0.],
        [0.; 3],
        f32::NAN,
        0.,
        90.,
        Rect::from_min_size(Pos2::ZERO, Vec2::splat(1024.))
    )
    .is_none());
}

#[test]
fn normal_angles_scales_and_pinhole_are_bit_exact() {
    let rect = Rect::from_min_size(Pos2::new(17., 32.), Vec2::new(1920., 1080.));
    for i in -3600..=3600 {
        let a = i as f32 * 0.1;
        assert_eq!(
            wrap_angle_180(a).to_bits(),
            ((a + 180.).rem_euclid(360.) - 180.).to_bits()
        );
    }
    for zoom in [0.2, 1., 2., 10., 40.] {
        let scale = trace_fit_scale(rect.width(), rect.height(), TraceBounds2D::default(), zoom);
        assert_eq!(
            scale.to_bits(),
            ((1080.0_f32 - 32.) / 10. * 0.90 * zoom).to_bits()
        );
    }
    for fov in [90.0_f32, 103., 120.] {
        let focal = rect.width() * 0.5 / (fov.to_radians() * 0.5).tan();
        for y in [-100., 0., 33.5] {
            let (p, d, f) =
                project_world_to_screen([500., y, 12.], [0.; 3], 0., 0., fov, rect).unwrap();
            assert_eq!((d, f), (500., focal));
            assert_eq!(
                p,
                Pos2::new(
                    rect.center().x + y / 500. * focal,
                    rect.center().y - 12. / 500. * focal
                )
            );
        }
    }
}
