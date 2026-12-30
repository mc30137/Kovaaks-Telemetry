//! 仅用内存合成帧，直接检查分析器输出，避免导出层清理掩盖非有限值。
use kovaaks_telemetry::{
    analytics::{
        flick_analyzer::analyze_flicks,
        reaction_analyzer::{
            compute_beam_fatigue_segments, compute_fatigue_segments, compute_reaction_funnel,
        },
        smoothness_analyzer::analyze_smoothness,
        switching_analyzer::{analyze_target_switching, detect_kills},
        tracking_analyzer::analyze_tracking_with_heatmap,
    },
    math::{
        kinematics::{compute_kinematics, compute_ldlj},
        projection_3d::detect_and_project_shots,
    },
    BotSnapshot, WorldFrameSnapshot as Frame,
};

fn trace(n: usize) -> Vec<Frame> {
    (0..n)
        .map(|i| {
            let y = (i as f32 * 0.05).sin() * 12.;
            let mut f = Frame {
                timestamp_ms: i as f64 * 2.,
                cam_rot: [0., (y / 1000.).atan().to_degrees(), 0.],
                active_bots_count: 1,
                weapon_actor_id: 7,
                shots_fired_total: (i / 40) as u32,
                shots_hit_total: (i / 80) as u32,
                ..Default::default()
            };
            f.bots[0] = BotSnapshot {
                actor_id: 1,
                pos: [1000., y, 0.],
                vel: [0., 180., 0.],
                radius: 10.,
                health: 100.,
                max_health: 100.,
                ..Default::default()
            };
            f
        })
        .collect()
}

#[test]
fn stale_shot_and_short_kinematics_do_not_index_past_end() {
    let frames = trace(201);
    let kin = compute_kinematics(&frames);
    let mut shots = detect_and_project_shots(&frames);
    assert_eq!(shots.len(), 5);
    shots[0].frame_idx = usize::MAX;
    let (valid, ..) = analyze_flicks(&frames, &kin, &shots);
    assert_eq!(valid.len(), 4);
    let empty = compute_kinematics(&[]);
    assert!(analyze_flicks(&frames, &empty, &shots).0.is_empty());
    assert!(!analyze_tracking_with_heatmap(&frames, &empty).0.applicable);
    assert_eq!(analyze_smoothness(&[], &empty, &valid).1, vec![0.; 4]);
}

#[test]
fn incomplete_event_inputs_preserve_alignment_and_abstain() {
    let frames = trace(201);
    let kin = compute_kinematics(&frames);
    let shots = detect_and_project_shots(&frames);
    let (mut flicks, ..) = analyze_flicks(&frames, &kin, &shots);
    flicks[1].shot.projection.actor_id = 2;
    flicks[1].sub.segment_start_idx = usize::MAX;
    let switching = analyze_target_switching(&frames, &flicks, &[]);
    assert_eq!(switching.nearest_neighbor_selection_optimality_pct, 0.);
    flicks[0].shot.frame_idx = usize::MAX;
    let drifts = analyze_smoothness(&frames, &kin, &flicks).1;
    assert_eq!(drifts.len(), shots.len());
    assert_eq!(drifts[0], 0.);
}

#[test]
fn ldlj_requires_complete_aligned_samples() {
    let mut kin = compute_kinematics(&trace(101));
    assert!(compute_ldlj(&kin, 0, 100).is_some());
    assert!(compute_ldlj(&kin, usize::MAX, 100).is_none());
    kin.timestamps_ms[50] = f64::NAN;
    assert!(compute_ldlj(&kin, 0, 100).is_none());
    kin.timestamps_ms[50] = 100.;
    kin.angular_jerk_deg_s3.pop();
    assert!(compute_ldlj(&kin, 0, 100).is_none());
}

#[test]
fn invalid_hp_and_damage_are_not_kill_evidence() {
    let mut frames = trace(2);
    frames[1].lmb_pressed = true;
    frames[1].bots[0].health = f32::NEG_INFINITY;
    assert!(detect_kills(&frames, &[]).is_empty());
    frames[1].bots[0].health = 0.;
    frames[1].lmb_pressed = false;
    frames[1].damage_total = f32::INFINITY;
    assert!(detect_kills(&frames, &[]).is_empty());
}

#[test]
fn extreme_intervals_cannot_become_infinite_ttk_or_stop_delay() {
    let mut frames = trace(4);
    frames[1].timestamp_ms = 1e100;
    frames[1].lmb_pressed = true;
    frames[1].bots[0].health = 0.;
    frames[2].timestamp_ms = f64::INFINITY;
    let kills = detect_kills(&frames, &[]);
    assert_eq!(kills.len(), 1);
    assert_eq!(kills[0].ttk_ms, None);
    assert_eq!(
        analyze_target_switching(&frames, &[], &kills).avg_overkill_stop_delay_ms,
        0.
    );
}

#[test]
fn invalid_window_endpoints_produce_no_fatigue_windows() {
    let mut frames = trace(201);
    frames[200].timestamp_ms = f64::INFINITY;
    let kin = compute_kinematics(&frames);
    let shots = detect_and_project_shots(&frames);
    let (flicks, ..) = analyze_flicks(&frames, &kin, &shots);
    assert!(compute_beam_fatigue_segments(&frames, &kin).is_empty());
    assert!(compute_fatigue_segments(&frames, &flicks, &[]).is_empty());
}

#[test]
fn nonfinite_yaw_does_not_poison_later_flicks_or_tremor() {
    let mut frames = trace(321);
    frames[39].cam_rot[1] = f32::NAN;
    let kin = compute_kinematics(&frames);
    assert!(kin.unwrapped_yaw_deg[200].is_finite());
    let shots = detect_and_project_shots(&frames);
    let (flicks, ..) = analyze_flicks(&frames, &kin, &shots);
    assert_eq!(flicks.last().unwrap().shot.frame_idx, 320);
    assert!(flicks.iter().all(|f| f.sub.flick_angle_deg.is_finite()));
    let smooth = analyze_smoothness(&frames, &kin, &flicks).0;
    assert!((0.0..=1.0).contains(&smooth.high_freq_tremor_8_25hz_power_ratio));
}

#[test]
fn invalid_velocity_is_not_directional_evidence() {
    let mut frames = trace(321);
    frames[50].bots[0].vel[1] = f32::INFINITY;
    let t = analyze_tracking_with_heatmap(&frames, &compute_kinematics(&frames)).0;
    let e = t.directional_8way.unwrap().e;
    assert!(e.avg_target_speed_deg_s.is_finite());
    assert_eq!(e.sample_frames, 320);
    for f in &mut frames {
        f.bots[0].vel[1] = f32::NAN;
    }
    assert!(
        !analyze_tracking_with_heatmap(&frames, &compute_kinematics(&frames))
            .0
            .applicable
    );
}

#[test]
fn invalid_shot_projection_or_time_is_not_a_measurement() {
    let mut frames = trace(121);
    frames[40].timestamp_ms = f64::NAN;
    frames[80].bots[0].radius = f32::INFINITY;
    let shots = detect_and_project_shots(&frames);
    assert_eq!(shots.iter().map(|s| s.frame_idx).collect::<Vec<_>>(), [120]);
}

#[test]
fn reused_actor_and_weapon_switch_do_not_duplicate_kills_or_hits() {
    let mut frames = trace(6);
    for f in &mut frames[1..] {
        f.shots_fired_total = 1;
    }
    frames[1].bots[0].health = 0.;
    for f in &mut frames[2..] {
        f.weapon_actor_id = 8;
        f.shots_fired_total = u32::MAX;
        f.shots_hit_total = u32::MAX;
    }
    for f in &mut frames[3..] {
        f.bots[0].pos[1] += 100.;
    }
    frames[5].capture_gap = true;
    frames[5].timestamp_ms += 60_000.;
    frames[5].bots[0].pos[1] -= 100.;
    let shots = detect_and_project_shots(&frames);
    assert_eq!(shots.len(), 1);
    assert!(!shots[0].is_hit);
    let kills = detect_kills(&frames, &shots);
    assert_eq!(kills.len(), 1);
    assert_eq!(kills[0].frame_idx, 1);
    assert!(kills[0].confirmed);
    let beam = compute_beam_fatigue_segments(&frames, &compute_kinematics(&frames));
    assert_eq!(beam.len(), 1);
    assert_eq!(beam[0].acc_pct, 0.);
}

// 浮点 NaN/Inf 会被 serde_json 写成 null，必填数值反序列化必须成功。
// 可选的逐发、击杀与跟靶字段另外检查，不能让 null 冒充科学弃权。
fn metrics(frames: &[Frame]) -> Vec<u8> {
    let kin = compute_kinematics(frames);
    let shots = detect_and_project_shots(frames);
    let kills = detect_kills(frames, &shots);
    let (flicks, flick, sectors) = analyze_flicks(frames, &kin, &shots);
    let (tracking, grid) = analyze_tracking_with_heatmap(frames, &kin);
    let (smooth, drifts) = analyze_smoothness(frames, &kin, &flicks);
    let switching = analyze_target_switching(frames, &flicks, &kills);
    let funnel = compute_reaction_funnel(&flicks);
    let fatigue = compute_fatigue_segments(frames, &flicks, &kills);
    let beam = compute_beam_fatigue_segments(frames, &kin);
    assert_eq!(drifts.len(), flicks.len());
    assert!(drifts.iter().all(|d| d.is_finite() && *d >= 0.));
    assert!(kills.iter().all(|k| k.frame_idx < frames.len()
        && k.timestamp_ms.is_finite()
        && k.ttk_ms.is_none_or(|v| v.is_finite() && v >= 0.)));
    for item in &flicks {
        let s = &item.sub;
        assert!(item.shot.timestamp_ms.is_finite());
        assert!(item.ldlj.is_none_or(f64::is_finite));
        assert!(s
            .onset_offset_deg
            .is_none_or(|xy| xy.into_iter().all(f32::is_finite)));
        assert!(s.ballistic_angle_bias_deg.is_none_or(f32::is_finite));
        assert!([
            s.segment_start_idx,
            s.move_onset_idx,
            s.peak_vel_idx,
            s.primary_end_idx,
            s.settle_idx,
            s.shot_idx
        ]
        .is_sorted());
        assert_eq!(s.shot_idx, item.shot.frame_idx);
        assert!(
            [
                s.ttfm_ms,
                s.primary_flick_ms,
                s.micro_corr_ms,
                s.trigger_delay_ms,
                s.flick_angle_deg,
                s.peak_angular_velocity_deg_s,
                s.overshoot_magnitude_deg,
                s.undershoot_magnitude_deg
            ]
            .iter()
            .all(|v| v.is_finite() && *v >= 0.),
            "{s:?}"
        );
        assert!(s.landing_ratio.is_finite() && (0.0..=1.).contains(&s.path_eff));
    }
    if let Some(g) = &grid {
        assert_eq!(g.cells.iter().sum::<u32>(), g.in_bounds_samples);
        assert!(g.in_bounds_samples <= g.total_samples);
    }
    if let Some([lo, hi]) = tracking.velocity_gain_p25_p75 {
        assert!(0. <= lo && lo <= hi && hi <= 3.);
    }
    assert!(tracking.reactive_count <= tracking.reversal_count);
    assert!((0.0..=3.).contains(&tracking.velocity_gain_mean));
    for pct in [
        tracking.time_on_target_pct,
        tracking.core_tracking_pct,
        tracking.edge_tracking_pct,
        tracking.anticipation_reversal_pct,
        switching.nearest_neighbor_selection_optimality_pct,
    ] {
        assert!((0.0..=100.).contains(&pct));
    }
    assert!(smooth.max_angular_velocity_deg_s >= smooth.avg_angular_velocity_deg_s);
    assert!(smooth.avg_angular_velocity_deg_s >= 0.);
    assert!(switching.avg_overkill_stop_delay_ms >= 0.);
    assert!(funnel.total_ttfs_avg >= 0.);
    assert!(tracking.max_on_target_streak_ms <= tracking.observed_ms);
    assert!(
        (tracking.core_tracking_pct + tracking.edge_tracking_pct - tracking.time_on_target_pct)
            .abs()
            < 1e-4
    );
    assert!((0.0..=1.).contains(&smooth.high_freq_tremor_8_25hz_power_ratio));
    assert!((0.0..=1.).contains(&switching.avg_path_efficiency_ratio));
    for seg in fatigue.iter().chain(&beam) {
        assert!(seg.window_sec[0] >= 0. && seg.window_sec[1] >= seg.window_sec[0]);
        assert!((0.0..=100.).contains(&seg.acc_pct));
    }
    fn checked<T: serde::Serialize + serde::de::DeserializeOwned>(v: T) -> Vec<u8> {
        let json = serde_json::to_vec(&v).unwrap();
        serde_json::from_slice::<T>(&json).unwrap();
        bincode::serialize(&v).unwrap()
    }
    checked((
        flick, sectors, tracking, grid, smooth, drifts, switching, funnel, fatigue, beam,
    ))
}

#[test]
fn normal_trace_and_out_of_range_fov_are_identical() {
    let mut frames = trace(401);
    let baseline = metrics(&frames);
    println!(
        "control {:x}",
        <sha2::Sha256 as sha2::Digest>::digest(&baseline)
    );
    for fov in [0., 180., -5., f32::INFINITY, f32::NAN] {
        for f in &mut frames {
            f.cam_fov = fov;
        }
        assert_eq!(baseline, metrics(&frames));
    }
}

#[test]
fn deterministic_extreme_mutations() {
    let mut seed = 0x06b2_2026_1229_u64;
    let mut next = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize
    };
    for case in 0..4096 {
        let mut frames = trace(321);
        for _ in 0..=case % 13 {
            let i = next() % frames.len();
            let f = &mut frames[i];
            let axis = next() % 3;
            let v = [
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::MAX,
                -f32::MAX,
                0.,
            ][next() % 6];
            match next() % 13 {
                0 => f.cam_pos[axis] = v,
                1 => f.cam_rot[axis] = v,
                2 => f.bots[0].pos[axis] = v,
                3 => f.bots[0].vel[axis] = v,
                4 => f.bots[0].health = v,
                5 => f.bots[0].radius = v,
                6 => f.bots[0].half_height = v,
                7 => {
                    f.timestamp_ms =
                        [f64::MAX, -f64::MAX, f64::from(v), 0., f.timestamp_ms - 2.][next() % 5]
                }
                8 => f.active_bots_count = u8::MAX,
                9 => f.capture_gap = true,
                10 => f.weapon_actor_id = u64::MAX,
                11 => f.shots_fired_total = u32::MAX,
                _ => f.damage_total = v,
            }
        }
        if let Err(error) = std::panic::catch_unwind(|| metrics(&frames)) {
            eprintln!("mutation case {case}");
            std::panic::resume_unwind(error);
        }
    }
}

#[test]
fn length_boundaries_pauses_and_repeated_clocks() {
    for n in [
        0, 1, 2, 4, 5, 9, 10, 15, 16, 24, 25, 26, 149, 150, 250, 251, 65537,
    ] {
        let mut frames = trace(n);
        for i in (5..n).step_by(127) {
            frames[i].timestamp_ms = frames[i - 1].timestamp_ms;
            if i + 1 < n {
                frames[i + 1].timestamp_ms = 0.;
            }
        }
        if n > 250 {
            frames[250].capture_gap = true;
            for f in &mut frames[250..] {
                f.timestamp_ms += 1e12;
            }
        }
        metrics(&frames);
    }
}

#[test]
fn discontinuities_cannot_supply_hit_or_respawn_evidence() {
    for bad in [f64::NAN, f64::NEG_INFINITY, -100.] {
        let mut frames = trace(3);
        frames[1].shots_fired_total = 1;
        frames[2].shots_fired_total = 1;
        frames[2].timestamp_ms = bad;
        frames[2].shots_hit_total = 1;
        assert!(!detect_and_project_shots(&frames)[0].is_hit);
    }
    for (time, y) in [(2., f32::INFINITY), (-100., 100.), (0., 100.)] {
        let mut frames = trace(2);
        frames[1].timestamp_ms = time;
        frames[1].bots[0].pos[1] = y;
        frames[1].lmb_pressed = true;
        assert!(detect_kills(&frames, &[]).is_empty(), "{time} {y}");
    }
}

#[test]
fn gaps_cannot_supply_early_click_or_inflate_stop_delay() {
    let mut frames = trace(42);
    frames[40].cam_rot[1] = 5.;
    frames[41].capture_gap = true;
    let shots = detect_and_project_shots(&frames);
    let (flicks, ..) = analyze_flicks(&frames, &compute_kinematics(&frames), &shots);
    assert_eq!(flicks.len(), 1);
    assert_ne!(flicks[0].miss_timing_kind, "EARLY_CLICK");
    frames[40].bots[0].health = 0.;
    frames[40].lmb_pressed = true;
    frames[41].timestamp_ms = 60_000.;
    let kills = detect_kills(&frames, &shots);
    assert_eq!(kills.len(), 1);
    assert_eq!(
        analyze_target_switching(&frames, &[], &kills).avg_overkill_stop_delay_ms,
        0.
    );
}

#[test]
fn invalid_intermediate_values_do_not_corrupt_valid_averages() {
    let frames = trace(81);
    let kin = compute_kinematics(&frames);
    let shots = detect_and_project_shots(&frames);
    let (mut flicks, ..) = analyze_flicks(&frames, &kin, &shots);
    flicks[0].sub.ttfm_ms = f32::NAN;
    flicks[0].ldlj = Some(f64::INFINITY);
    flicks[1].sub.ttfm_ms = 12.;
    flicks[1].ldlj = Some(-4.);
    flicks[1].sub.path_eff = f32::NAN;
    flicks[1].sub.has_path = true;
    flicks[1].shot.projection.actor_id = 2;
    let funnel = compute_reaction_funnel(&flicks);
    assert_eq!(funnel.ttfm_visual_confirmation_avg, 12.);
    let segs = compute_fatigue_segments(&frames, &flicks, &[]);
    assert_eq!(segs[0].ttfm_ms, 12.);
    assert_eq!(segs[0].ldlj, -4.);
    assert_eq!(
        analyze_smoothness(&frames, &kin, &flicks)
            .0
            .log_dimensionless_jerk_avg,
        -4.
    );
    assert_eq!(
        analyze_target_switching(&frames, &flicks, &[]).avg_path_efficiency_ratio,
        0.
    );
}

#[test]
fn held_frames_with_subnormal_elapsed_time_do_not_overflow_velocity() {
    let mut frames = trace(321);
    frames[1] = frames[0];
    frames[1].timestamp_ms = f64::from_bits(1);
    frames[2].timestamp_ms = f64::from_bits(2);
    metrics(&frames);
    frames[1].timestamp_ms = 1e-300;
    frames[2].timestamp_ms = 2e-300;
    metrics(&frames);
}

#[test]
fn missing_tracking_evidence_stays_distinct_from_observed_zero() {
    let mut frames = trace(150);
    for f in &mut frames {
        f.cam_rot = [0.; 3];
    }
    let tracking = |v: &[Frame]| analyze_tracking_with_heatmap(v, &compute_kinematics(v)).0;
    assert!(!tracking(&frames[..149]).applicable);
    assert_eq!(tracking(&frames).velocity_gain_p25_p75, Some([0., 0.]));
    for f in &mut frames {
        f.bots[0].vel[1] = 65.;
    }
    let slow = tracking(&frames);
    assert!(slow.applicable);
    assert!(slow.velocity_gain_p25_p75.is_none());
}

#[test]
fn corrupted_kinematics_cannot_create_unbounded_durations() {
    let frames = trace(201);
    let shots = detect_and_project_shots(&frames);
    let mut kin = compute_kinematics(&frames);
    kin.dt_sec = f64::MAX;
    let t = analyze_tracking_with_heatmap(&frames, &kin).0;
    assert!(!t.applicable);
    kin = compute_kinematics(&frames);
    kin.timestamps_ms[40] = f64::INFINITY;
    let (flicks, stats, ..) = analyze_flicks(&frames, &kin, &shots);
    assert_eq!(flicks.len(), shots.len() - 1);
    assert!(flicks[0].sub.segment_start_idx > 40);
    assert!(flicks.iter().all(|f| f.sub.trigger_delay_ms.is_finite()
        && f.sub.primary_flick_ms.is_finite()
        && f.sub.micro_corr_ms.is_finite()));
    assert!(stats.avg_micro_correction_duration_ms.is_finite());
}
