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
        collider_kind: 0,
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
        ..Default::default()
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

/// 单元测试 ⑤：方块靶四角命中必须按 `L∞` 边界判为靶内，并写入主目标几何元数据
#[test]
fn test_box_corner_shot_counts_as_hit() {
    use kovaaks_telemetry::types::replay_collider_kind;

    let dist_cm = 1000.0_f32;
    let radius_cm = 100.0_f32;
    let mut bot = make_bot(505, [dist_cm, 0.0, 0.0], [0.0; 3], radius_cm);
    bot.half_height = radius_cm;
    bot.collider_kind = replay_collider_kind::BOX;

    // (u, v) = (0.95, 0.92)：欧氏半径 1.322 会被旧圆形边界误判脱靶，方块边界 max(|u|,|v|)=0.95 为命中。
    let yaw = (0.95_f64 * radius_cm as f64)
        .atan2(dist_cm as f64)
        .to_degrees() as f32;
    let pitch = (0.92_f64 * radius_cm as f64)
        .atan2(dist_cm as f64)
        .to_degrees() as f32;

    let mut frames = Vec::new();
    for i in 0..100 {
        let mut f = make_frame((i as f64) * 2.0, pitch, yaw, &[bot]);
        if i >= 90 {
            f.shots_fired_total = 1;
            f.shots_hit_total = 1;
            f.lmb_pressed = i == 90;
        }
        frames.push(f);
    }

    let report = analyze_session(&frames, None);
    assert_eq!(report.shot_events.len(), 1);
    let shot = &report.shot_events[0];
    assert!(shot.is_hit, "方块四角命中必须判为 is_hit=true");
    assert!((shot.u_norm - 0.95).abs() < 0.01, "u_norm={}", shot.u_norm);
    assert!((shot.v_norm - 0.92).abs() < 0.01, "v_norm={}", shot.v_norm);
    assert!(
        (shot.r_norm - 0.95).abs() < 0.01,
        "方块边界 r_norm 应取 max(|u|,|v|)=0.95，实际 {}",
        shot.r_norm
    );
    assert_eq!(
        report.accuracy_heatmap.primary_collider_kind,
        replay_collider_kind::BOX
    );
    assert!(
        (report.accuracy_heatmap.primary_target_aspect - 1.0).abs() < 0.05,
        "立方体纵横比应接近 1.0，实际 {}",
        report.accuracy_heatmap.primary_target_aspect
    );
    assert!(
        (report.accuracy_heatmap.radial_zone_pct.outer_edge_0_66_to_1_0 - 100.0).abs() < 1e-3,
        "四角命中应落在 outer_edge 环带，实际 {}",
        report.accuracy_heatmap.radial_zone_pct.outer_edge_0_66_to_1_0
    );
    assert_eq!(
        report.accuracy_heatmap.radial_zone_pct.near_miss_1_0_to_1_5,
        0.0,
        "方块四角不得进入 near-miss 统计"
    );
    assert_eq!(report.is_beam_tracking_session, false);
}

/// 单元测试 ④：跟枪靶面停留密度网格 + 按目标瞬时运动方向划分的八方向雷达统计 + JSON 向后兼容
#[test]
fn test_tracking_density_grid_and_directional_8way() {
    let dist_cm = 1000.0_f64;
    let total_frames = 2000; // 4.0s @ 500Hz：前 2s 目标向东 (E) 移动，后 2s 目标向西 (W) 移动
    let mut frames = Vec::with_capacity(total_frames);

    // 半段行程：目标从 -15° 匀速向右 (+Yaw, 东向 E) 移动到 +15°，速度 15°/s；
    // 后半段：目标从 +15° 匀速向左 (-Yaw, 西向 W) 移动回 -15°，速度 15°/s。
    let omega_deg_s = 15.0_f64;
    let omega_rad_s = omega_deg_s.to_radians();

    for i in 0..total_frames {
        let t_ms = (i as f64) * 2.0;
        let t_s = t_ms * 1e-3;
        let (yaw_t_deg, dir_sign) = if t_s < 2.0 {
            (-15.0 + omega_deg_s * t_s, 1.0)
        } else {
            (15.0 - omega_deg_s * (t_s - 2.0), -1.0)
        };
        let yaw_t_rad = yaw_t_deg.to_radians();

        let pos = [
            (dist_cm * yaw_t_rad.cos()) as f32,
            (dist_cm * yaw_t_rad.sin()) as f32,
            0.0,
        ];
        // 切向速度方向与 dir_sign 一致（+1 向东 +Y，-1 向西 -Y）
        let speed_cm_s = dist_cm * omega_rad_s * dir_sign;
        let vel = [
            (-yaw_t_rad.sin() * speed_cm_s) as f32,
            (yaw_t_rad.cos() * speed_cm_s) as f32,
            0.0,
        ];

        // 玩家在东向 (E) 几乎精确跟枪（轻微偏移 0.2°，速度匹配 ~1.0x）；
        // 在西向 (W) 故意只按 0.55x 速度滞后跟枪且明显脱靶（角度落后超过 2.5°）。
        let yaw_p_deg = if t_s < 2.0 {
            yaw_t_deg - 0.1
        } else {
            15.0 - (omega_deg_s * 0.55) * (t_s - 2.0) + 3.2
        };

        let bot = make_bot(404, pos, vel, 30.0); // 目标角半径约 1.72°
        let mut f = make_frame(t_ms, 0.0, yaw_p_deg as f32, &[bot]);
        f.lmb_pressed = true;
        frames.push(f);
    }

    let report = analyze_session(&frames, None);
    let trk = &report.tracking_analysis;
    assert!(trk.applicable);

    // 1. 验证 2D 靶面停留密度网格
    let grid = report
        .accuracy_heatmap
        .tracking_density_grid
        .as_ref()
        .expect("跟枪会话应生成 tracking_density_grid");
    assert_eq!(grid.grid_size, 24);
    assert_eq!(grid.cells.len(), 24 * 24);
    assert!(grid.in_bounds_samples > 0);
    assert_eq!(grid.cells.iter().sum::<u32>(), grid.in_bounds_samples);

    // 2. 验证目标运动八方向动力学统计
    let d8 = trk
        .directional_8way
        .as_ref()
        .expect("跟枪会话应生成 directional_8way");
    assert!(d8.e.sample_frames > 500, "东向 (E) 应有充足跟靶帧");
    assert!(d8.w.sample_frames > 500, "西向 (W) 应有充足跟靶帧");
    assert_eq!(d8.n.sample_frames, 0, "纯水平运动下北向 (N) 应为 0 帧");

    assert!(
        d8.e.time_on_target_pct > d8.w.time_on_target_pct + 40.0,
        "东向在靶率 ({:.1}%) 应显著高于西向 ({:.1}%)",
        d8.e.time_on_target_pct,
        d8.w.time_on_target_pct
    );
    assert!(
        (d8.e.velocity_gain_mean - 1.0).abs() < 0.15,
        "东向速度增益应接近 1.0，实际 {:.3}",
        d8.e.velocity_gain_mean
    );
    assert!(
        d8.w.velocity_gain_mean < 0.75 && d8.w.lag_pct > 70.0,
        "西向应显式表现为滞后 (gain={:.3}, lag_pct={:.1}%)",
        d8.w.velocity_gain_mean,
        d8.w.lag_pct
    );
    assert!(
        d8.w.rmse_deg > d8.e.rmse_deg + 1.0,
        "西向 RMSE ({:.2}°) 应高于东向 ({:.2}°)",
        d8.w.rmse_deg,
        d8.e.rmse_deg
    );

    // 3. 验证 JSON 往返与旧版 JSON（无两项新字段）兼容反序列化
    let json = serde_json::to_string(&report).expect("应能序列化包含新字段的报告");
    let parsed: kovaaks_telemetry::AiCoachSessionReport =
        serde_json::from_str(&json).expect("应能反序列化包含新字段的报告");
    assert!(parsed.accuracy_heatmap.tracking_density_grid.is_some());
    assert!(parsed.tracking_analysis.directional_8way.is_some());

    let mut raw_val: serde_json::Value = serde_json::from_str(&json).unwrap();
    raw_val["accuracy_heatmap"]
        .as_object_mut()
        .unwrap()
        .remove("tracking_density_grid");
    raw_val["tracking_analysis"]
        .as_object_mut()
        .unwrap()
        .remove("directional_8way");
    let legacy: kovaaks_telemetry::AiCoachSessionReport =
        serde_json::from_value(raw_val).expect("旧版缺少两项字段的 JSON 必须可无损反序列化");
    assert!(legacy.accuracy_heatmap.tracking_density_grid.is_none());
    assert!(legacy.tracking_analysis.directional_8way.is_none());
}

#[test]
fn whole_run_tracking_and_input_rates_include_observed_misses_and_idle() {
    let bot = make_bot(1, [1000.0, 0.0, 0.0], [0.0, 200.0, 0.0], 20.0);
    let mut frames: Vec<_> = (0..1200)
        .map(|i| {
            let targets = if i < 1000 {
                std::slice::from_ref(&bot)
            } else {
                &[]
            };
            make_frame(
                i as f64 * 2.0,
                0.0,
                if i < 500 { 0.0 } else { 40.0 },
                targets,
            )
        })
        .collect();
    let report = analyze_session(&frames, None);
    assert!(report.tracking_analysis.applicable);
    assert!((report.tracking_analysis.time_on_target_pct - 50.0).abs() < 0.01);
    assert_eq!(report.session_meta.raw_input_rate_hz, 0.0);
    for (i, frame) in frames.iter_mut().enumerate() {
        frame.raw_input_events = 42 + 2 * i as u64;
    }
    assert_eq!(
        analyze_session(&frames, None)
            .session_meta
            .raw_input_rate_hz,
        1000.0
    );
}
