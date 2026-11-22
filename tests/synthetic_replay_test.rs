use kovaaks_telemetry::{
    analyze_session, BotSnapshot, OfficialPerfSummary, WorldFrameSnapshot,
};

fn make_bot(actor_id: u64, pos: [f32; 3], vel: [f32; 3], radius: f32) -> BotSnapshot {
    BotSnapshot {
        actor_id,
        pos,
        vel,
        radius,
        half_height: radius,
        health: 100.0,
        max_health: 100.0,
    }
}

fn make_frame(t_ms: f64, pitch: f32, yaw: f32, bots: &[BotSnapshot]) -> WorldFrameSnapshot {
    let mut frame = WorldFrameSnapshot {
        timestamp_ms: t_ms,
        cam_pos: [0.0, 0.0, 0.0],
        cam_rot: [pitch, yaw, 0.0],
        cam_fov: 103.0,
        ..Default::default()
    };
    let count = bots.len().min(16);
    frame.active_bots_count = count as u8;
    for i in 0..count {
        frame.bots[i] = bots[i];
    }
    frame
}

/// 单元测试 ①：靶面偏左 -0.8R 命中与 -1.2R 脱靶投影验证（含击杀瞬移回溯验证）
#[test]
fn test_target_plane_projection_left_hit_and_miss() {
    let dist_cm = 1000.0_f32;
    let radius_cm = 50.0_f32;
    let bot = make_bot(101, [dist_cm, 0.0, 0.0], [0.0, 0.0, 0.0], radius_cm);

    // 偏左 -0.8R 对应 Y = -40cm，偏左 -1.2R 对应 Y = -60cm
    let yaw_hit_deg = (-0.8_f64 * radius_cm as f64).atan2(dist_cm as f64).to_degrees() as f32;
    let yaw_miss_deg = (-1.2_f64 * radius_cm as f64).atan2(dist_cm as f64).to_degrees() as f32;

    let mut frames = Vec::new();
    let mut shots_fired = 0_u32;
    let mut shots_hit = 0_u32;

    for i in 0..100 {
        let t_ms = (i as f64) * 2.0;
        let yaw = if i < 40 { yaw_hit_deg } else { yaw_miss_deg };

        // 在第 30 帧开火命中，并模拟同帧目标瞬移 500cm（触发 k-1 帧回溯保护）
        let mut cur_bot = bot;
        if i == 30 {
            shots_fired += 1;
            shots_hit += 1;
            cur_bot.pos = [dist_cm, 500.0, 0.0];
        }
        // 在第 70 帧开火脱靶
        if i == 70 {
            shots_fired += 1;
        }

        let mut f = make_frame(t_ms, 0.0, yaw, &[cur_bot]);
        f.shots_fired_total = shots_fired;
        f.shots_hit_total = shots_hit;
        f.lmb_pressed = i == 30 || i == 70;
        frames.push(f);
    }

    let report = analyze_session(&frames, None);
    assert_eq!(report.shot_events.len(), 2);

    let s1 = &report.shot_events[0];
    assert!(s1.is_hit, "第一发应判定为命中");
    assert!(
        (s1.u_norm - (-0.8)).abs() < 1e-3,
        "命中点 u_norm 应为 -0.8，实际 {}",
        s1.u_norm
    );
    assert!(s1.v_norm.abs() < 1e-3, "命中点 v_norm 应为 0.0");
    assert!(
        (s1.r_norm - 0.8).abs() < 1e-3,
        "命中点 r_norm 应为 0.8，实际 {}",
        s1.r_norm
    );

    let s2 = &report.shot_events[1];
    assert!(!s2.is_hit, "第二发应判定为脱靶");
    assert!(
        (s2.u_norm - (-1.2)).abs() < 1e-3,
        "脱靶点 u_norm 应为 -1.2，实际 {}",
        s2.u_norm
    );
    assert!(s2.v_norm.abs() < 1e-3, "脱靶点 v_norm 应为 0.0");
    assert!(
        (s2.r_norm - 1.2).abs() < 1e-3,
        "脱靶点 r_norm 应为 1.2，实际 {}",
        s2.r_norm
    );

    // 验证脱靶方向玫瑰图指向正西 (W_180 = 100%)
    assert!((report.accuracy_heatmap.miss_direction_rose_deg.w_180 - 100.0).abs() < 1e-3);
    assert!((report.accuracy_heatmap.radial_zone_pct.outer_edge_0_66_to_1_0 - 50.0).abs() < 1e-3);
    assert!((report.accuracy_heatmap.radial_zone_pct.near_miss_1_0_to_1_5 - 50.0).abs() < 1e-3);
}

/// 单元测试 ②：15° 拉枪过冲 2°（η_land ≈ 1.133，OVERSHOOT）验证
#[test]
fn test_flick_15deg_overshoot_2deg() {
    let dist_cm = 1000.0_f64;
    let target_yaw_deg = 15.0_f64;
    let overshoot_yaw_deg = 17.0_f64;
    let rad = target_yaw_deg.to_radians();

    // 目标角半径约 0.57°（radius = 10cm, dist = 1000cm），2° 过冲明确落于靶外
    let bot = make_bot(
        202,
        [(dist_cm * rad.cos()) as f32, (dist_cm * rad.sin()) as f32, 0.0],
        [0.0, 0.0, 0.0],
        10.0,
    );

    let mut frames = Vec::new();
    let total_frames = 200; // 400ms @ 500Hz
    let shot_frame = 180; // t = 360ms

    for i in 0..total_frames {
        let t_ms = (i as f64) * 2.0;
        let yaw = if t_ms < 100.0 {
            // 0~100ms：视觉确认静默期
            0.0
        } else if t_ms <= 260.0 {
            // 100~260ms：平滑主拉枪 0° -> 17°（最小加加速度 S 曲线）
            let s = (t_ms - 100.0) / 160.0;
            let poly = 10.0 * s.powi(3) - 15.0 * s.powi(4) + 6.0 * s.powi(5);
            overshoot_yaw_deg * poly
        } else if t_ms <= 340.0 {
            // 260~340ms：反向微调 17° -> 15°
            let s = (t_ms - 260.0) / 80.0;
            let poly = 10.0 * s.powi(3) - 15.0 * s.powi(4) + 6.0 * s.powi(5);
            overshoot_yaw_deg - (overshoot_yaw_deg - target_yaw_deg) * poly
        } else {
            // 340~400ms：稳定并开火
            target_yaw_deg
        };

        let mut f = make_frame(t_ms, 0.0, yaw as f32, &[bot]);
        if i >= shot_frame {
            f.shots_fired_total = 1;
            f.shots_hit_total = 1;
            f.lmb_pressed = i == shot_frame;
        }
        frames.push(f);
    }

    let perf = OfficialPerfSummary {
        perf_file_matched: true,
        scenario_name: "1w4ts_synthetic".to_string(),
        scenario_hash: "deadbeef".to_string(),
        timestamp_utc: "2026-11-21T00:00:00Z".to_string(),
        duration_sec: 0.4,
        official_shots_fired: 1,
        official_shots_hit: 1,
        official_kills: 1,
        official_score: 100.0,
    };

    let report = analyze_session(&frames, Some(&perf));
    assert_eq!(report.shot_events.len(), 1);

    let shot = &report.shot_events[0];
    assert_eq!(shot.landing_type, "OVERSHOOT");
    assert!(
        (shot.landing_ratio - (17.0 / 15.0)).abs() < 0.03,
        "η_land 应接近 1.133，实际 {}",
        shot.landing_ratio
    );
    assert!(
        (report.flick_kinetics.avg_overshoot_magnitude_deg - 2.0).abs() < 0.4,
        "过冲幅值应接近 2.0°，实际 {}",
        report.flick_kinetics.avg_overshoot_magnitude_deg
    );
    assert!((report.flick_kinetics.initial_landing_classification_pct.overshoot - 100.0).abs() < 1e-3);
    assert_eq!(shot.direction_sector, "E");

    // 校验 JSON Schema 序列化与带小数点键名
    let json_str = serde_json::to_string(&report).expect("报告应能成功序列化为 JSON");
    assert!(json_str.contains("\"bullseye_0_to_0.33\""));
    assert!(json_str.contains("\"inner_ring_0.33_to_0.66\""));
    assert!(json_str.contains("\"outer_edge_0.66_to_1.0\""));
    assert!(json_str.contains("\"near_miss_1.0_to_1.5\""));
    assert!(json_str.contains("\"far_miss_gt_1.5\""));
    assert!(json_str.contains("\"E_0\""));
    assert!(json_str.contains("\"W_180\""));
}

/// 单元测试 ③：正弦波水平跟靶滞后 180ms 的 reversal_reaction_latency_ms_avg 与 velocity_gain_mean 验证
#[test]
fn test_sine_wave_tracking_180ms_lag() {
    let dist_cm = 1000.0_f64;
    let freq_hz = 0.25_f64; // 周期 4.0s，6.0s 内包含多次清晰变向
    let omega = 2.0 * std::f64::consts::PI * freq_hz;
    let amp_deg = 15.0_f64;
    let lag_sec = 0.180_f64;

    let total_frames = 3000; // 6000ms @ 500Hz
    let mut frames = Vec::with_capacity(total_frames);

    for i in 0..total_frames {
        let t_ms = (i as f64) * 2.0;
        let t_s = t_ms * 1e-3;

        // 目标沿半径 1000cm 圆弧做水平正弦运动：yaw_t(t) = A * sin(ω t)
        let yaw_t_deg = amp_deg * (omega * t_s).sin();
        let yaw_t_rad = yaw_t_deg.to_radians();
        let yaw_t_dot_rad_s = (amp_deg * omega * (omega * t_s).cos()).to_radians();

        let pos = [
            (dist_cm * yaw_t_rad.cos()) as f32,
            (dist_cm * yaw_t_rad.sin()) as f32,
            0.0,
        ];
        // 圆弧切向速度矢量 (Vx, Vy, 0) cm/s
        let vel = [
            (-dist_cm * yaw_t_rad.sin() * yaw_t_dot_rad_s) as f32,
            (dist_cm * yaw_t_rad.cos() * yaw_t_dot_rad_s) as f32,
            0.0,
        ];

        // 玩家以 180ms 纯滞后跟随目标：yaw_p(t) = A * sin(ω (t - 0.180))
        let yaw_p_deg = amp_deg * (omega * (t_s - lag_sec)).sin();

        let bot = make_bot(303, pos, vel, 35.0);
        let mut f = make_frame(t_ms, 0.0, yaw_p_deg as f32, &[bot]);
        f.lmb_pressed = true;
        frames.push(f);
    }

    let report = analyze_session(&frames, None);
    let trk = &report.tracking_analysis;

    assert!(trk.applicable, "持续移动目标场景应启用跟靶分析");
    assert!(
        (trk.reversal_reaction_latency_ms_avg - 180.0).abs() < 8.0,
        "变向反应延迟应接近 180ms，实际 {}ms",
        trk.reversal_reaction_latency_ms_avg
    );
    // 理论稳态投影增益 ≈ cos(ω * lag) = cos(2π * 0.25 * 0.18) ≈ 0.960
    assert!(
        trk.velocity_gain_mean > 0.85 && trk.velocity_gain_mean < 1.05,
        "稳态速度增益应在 [0.85, 1.05] 区间，实际 {}",
        trk.velocity_gain_mean
    );
    assert!(
        trk.velocity_gain_p25_p75.is_some(),
        "应输出 velocity_gain_p25_p75 四分位区间"
    );
}
