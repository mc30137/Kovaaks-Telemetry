use crate::analytics::flick_analyzer::AnalyzedShotFlick;
use crate::math::kinematics::{
    compute_ldlj, continuous_interval_ms, tremor_ratio_for_axes, KinematicsSeries,
};
use crate::math::projection_3d::{active_bots, angle_deg_to_sector_8way, project_aim_onto_bot};
use crate::types::{ClickDisturbance, SmoothnessAndMechanics, WorldFrameSnapshot};

/// 平滑度、高频震颤（8~25 Hz FFT 功率比）与点击扰动（Pre-Click 12ms Drift）分析
/// 同时返回每发开火对应的 pre_click_drift_norm 列表
pub fn analyze_smoothness(
    frames: &[WorldFrameSnapshot],
    kin: &KinematicsSeries,
    flicks: &[AnalyzedShotFlick],
) -> (SmoothnessAndMechanics, Vec<f32>) {
    // 1. 平均 LDLJ：优先使用各次拉枪的 LDLJ；若无开火则按整局切窗计算
    let mut ldlj_vals: Vec<f64> = flicks
        .iter()
        .filter_map(|f| f.ldlj)
        .filter(|v| (*v as f32).is_finite())
        .collect();
    if ldlj_vals.is_empty() && frames.len() >= 25 {
        let win = 250_usize; // ~500ms 窗口
        let mut start = 0;
        while start + 25 < frames.len() {
            let end = (start + win).min(frames.len() - 1);
            if let Some(v) = compute_ldlj(kin, start, end) {
                ldlj_vals.push(v);
            }
            start += win;
        }
    }
    let log_dimensionless_jerk_avg = if !ldlj_vals.is_empty() {
        (ldlj_vals.iter().sum::<f64>() / ldlj_vals.len() as f64) as f32
    } else {
        0.0
    };

    // 2. 稳态角速度变异系数 CV = std / mean（过滤静止帧与极端甩枪尖峰）
    let steady_speeds: Vec<f64> = kin
        .angular_speed_deg_s
        .iter()
        .copied()
        .filter(|&v| (5.0..=400.0).contains(&v))
        .collect();
    let velocity_cv_steady = if steady_speeds.len() >= 5 {
        let n = steady_speeds.len() as f64;
        let mean = steady_speeds.iter().sum::<f64>() / n;
        if mean > 1e-6 {
            let var = steady_speeds
                .iter()
                .map(|&v| (v - mean) * (v - mean))
                .sum::<f64>()
                / n;
            (var.sqrt() / mean) as f32
        } else {
            0.0
        }
    } else {
        0.0
    };

    // 2b. 整局准心平均移动速度与最高速度（°/s）：
    //     n >= 5 时峰值仅在 5 点 Savitzky-Golay 完全覆盖的内部帧 [2..n-2] 上取值，抑制首尾单边差分伪尖峰。
    let valid_speeds: Vec<f64> = kin
        .angular_speed_deg_s
        .iter()
        .copied()
        .filter(|v| (0.0..=f64::from(f32::MAX)).contains(v))
        .collect();
    let avg_angular_velocity_deg_s = if !valid_speeds.is_empty() {
        (valid_speeds.iter().sum::<f64>() / valid_speeds.len() as f64) as f32
    } else {
        0.0
    };
    let peak_slice = if kin.angular_speed_deg_s.len() >= 5 {
        &kin.angular_speed_deg_s[2..(kin.angular_speed_deg_s.len() - 2)]
    } else {
        &kin.angular_speed_deg_s[..]
    };
    let max_angular_velocity_deg_s = peak_slice
        .iter()
        .copied()
        .filter(|v| (0.0..=f64::from(f32::MAX)).contains(v))
        .fold(0.0_f64, f64::max)
        .max(avg_angular_velocity_deg_s as f64) as f32;

    // 3. 8~25 Hz 震颤功率比 R_tremor（基于平滑角速度序列）
    // f32 角度量化误差经差分约放大 1/dt 倍。若整轴去趋势后仅剩这个量级的
    // 数值噪声，近零分母会把匀速运动误报成接近 100% 高频震颤。
    let resolution_sq = |axis: usize| {
        let scale = f64::from(f32::EPSILON) * kin.sampling_rate_hz;
        frames
            .iter()
            .map(|f| (f64::from(f.cam_rot[axis]) * scale).powi(2))
            .sum()
    };
    let high_freq_tremor_8_25hz_power_ratio = tremor_ratio_for_axes(
        &[
            (&kin.yaw_eff_vel_deg_s, resolution_sq(1)),
            (&kin.pitch_vel_deg_s, resolution_sq(0)),
        ],
        kin.sampling_rate_hz,
    );

    // 4. 点击前 12ms 扰动（Click Disturbance）
    let mut per_shot_drifts: Vec<f32> = Vec::with_capacity(flicks.len());
    let mut drift_sum = 0.0_f64;
    let mut drift_count = 0_usize;
    let mut tension_misses = 0_u32;
    let mut pull_du_sum = 0.0_f64;
    let mut pull_dv_sum = 0.0_f64;
    let mut pull_count = 0_usize;

    for f in flicks {
        let k = f.shot.frame_idx;
        let Some(shot_frame) = frames.get(k) else {
            per_shot_drifts.push(0.0);
            continue;
        };
        let t_shot = shot_frame.timestamp_ms;
        let target_id = f.shot.projection.actor_id;

        // 固定开火时的靶面和相机位置，只比较两次朝向，排除靶子移动和玩家平移。
        // 若冻结朝向时也会脱靶，不能把这次脱靶归因于点击牵拉。
        let projection = &f.shot.projection;
        let mut pre_idx = k;
        while pre_idx > 0 && t_shot - frames[pre_idx].timestamp_ms < 12.0 {
            if continuous_interval_ms(&frames[pre_idx - 1], &frames[pre_idx], kin.dt_sec * 1000.)
                .is_none()
            {
                break;
            }
            pre_idx -= 1;
        }
        let pre = &frames[pre_idx];
        let frozen = if t_shot - pre.timestamp_ms >= 12.0 {
            project_aim_onto_bot(shot_frame.cam_pos, pre.cam_rot, &projection.geometry())
        } else {
            None
        };
        let before = active_bots(pre)
            .iter()
            .find(|b| b.actor_id == target_id)
            .and_then(|b| project_aim_onto_bot(pre.cam_pos, pre.cam_rot, b));
        let (Some(frozen), Some(before)) = (frozen, before) else {
            per_shot_drifts.push(0.0);
            continue;
        };

        // 准星相对靶心的实际位移，沿纯转向位移投影，并以纯转向幅度为上限。
        // 完美跟随时实际位移为零；靶子单独移动时纯转向位移为零。
        let ax = f64::from(projection.u_norm - frozen.u_norm);
        let ay = f64::from(projection.v_norm - frozen.v_norm);
        let dx = f64::from(projection.u_norm - before.u_norm);
        let dy = f64::from(projection.v_norm - before.v_norm);
        let norm_sq = ax * ax + ay * ay;
        let fraction = if norm_sq > 1e-12 {
            ((dx * ax + dy * ay) / norm_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let (du, dv) = (ax * fraction, ay * fraction);
        let drift_norm = du.hypot(dv);
        if !(drift_norm as f32).is_finite() {
            per_shot_drifts.push(0.0);
            continue;
        }
        per_shot_drifts.push(drift_norm as f32);
        drift_sum += drift_norm;
        drift_count += 1;

        if drift_norm > 1e-4 {
            pull_du_sum += du;
            pull_dv_sum += dv;
            pull_count += 1;
        }

        if !f.shot.is_hit
            && projection.r_norm > 1.0
            && frozen.r_norm <= 1.0
            && before.r_norm <= 1.0
            && drift_norm > 1e-4
        {
            tension_misses += 1;
        }
    }

    let avg_pre_click_12ms_drift_norm = if drift_count > 0 {
        (drift_sum / drift_count as f64) as f32
    } else {
        0.0
    };

    let dominant_pull_direction = if pull_count > 0 && (pull_du_sum.hypot(pull_dv_sum) > 1e-5) {
        let ang_deg = pull_dv_sum.atan2(pull_du_sum).to_degrees();
        angle_deg_to_sector_8way(ang_deg).to_string()
    } else {
        "NONE".to_string()
    };

    let result = SmoothnessAndMechanics {
        log_dimensionless_jerk_avg,
        velocity_cv_steady,
        high_freq_tremor_8_25hz_power_ratio,
        click_disturbance: ClickDisturbance {
            avg_pre_click_12ms_drift_norm,
            click_tension_induced_misses_count: tension_misses,
            dominant_pull_direction,
        },
        avg_angular_velocity_deg_s,
        max_angular_velocity_deg_s,
    };

    (result, per_shot_drifts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::kinematics::compute_kinematics;

    #[test]
    fn tremor_uses_signed_motion_and_weights_axes_by_power() {
        // 水平 5 Hz 往返；叠加垂直 10 Hz，振幅减半时两轴速度功率相等。
        for (height, expected) in [(0., 0.), (0.5, 0.5), (1., 0.8)] {
            let frames: Vec<_> = (0..1000)
                .map(|i| {
                    let t = i as f32 * std::f32::consts::TAU / 100.;
                    WorldFrameSnapshot {
                        timestamp_ms: i as f64 * 2.,
                        cam_rot: [height * (2. * t).sin(), t.sin(), 0.],
                        ..Default::default()
                    }
                })
                .collect();
            let kin = compute_kinematics(&frames);
            let ratio = analyze_smoothness(&frames, &kin, &[])
                .0
                .high_freq_tremor_8_25hz_power_ratio;
            assert!((ratio - expected).abs() < 0.01, "ratio={ratio}");
        }
    }

    #[test]
    fn float32_roundoff_on_constant_velocity_is_not_tremor() {
        for amplitude in [0., 0.001] {
            let frames: Vec<_> = (0..2000)
                .map(|i| {
                    let t = i as f32 * 0.002;
                    let yaw = 6. * t + amplitude * (std::f32::consts::TAU * 10. * t).sin();
                    WorldFrameSnapshot {
                        timestamp_ms: i as f64 * 2.,
                        cam_rot: [0., yaw, 0.],
                        ..Default::default()
                    }
                })
                .collect();
            let kin = compute_kinematics(&frames);
            let ratio = analyze_smoothness(&frames, &kin, &[])
                .0
                .high_freq_tremor_8_25hz_power_ratio;
            if amplitude == 0. {
                assert_eq!(ratio, 0.);
            } else {
                assert!(ratio > 0.99, "ratio={ratio}");
            }
        }
    }

    #[test]
    fn following_a_moving_target_perfectly_is_not_click_pull() {
        for speed in [-40., -20., 20., 40.] {
            let mut frames = vec![WorldFrameSnapshot::default(); 51];
            for (i, f) in frames.iter_mut().enumerate() {
                let yaw = i as f32 * 0.002 * speed;
                f.timestamp_ms = i as f64 * 2.;
                f.cam_rot[1] = yaw;
                f.active_bots_count = 1;
                f.bots[0] = crate::types::BotSnapshot {
                    actor_id: 1,
                    pos: [1000., 1000. * yaw.to_radians().tan(), 0.],
                    radius: 10.,
                    ..Default::default()
                };
            }
            frames[50].shots_fired_total = 1;
            frames[50].shots_hit_total = 1;
            let report = crate::analyze_session(&frames, None);
            assert!(report.shot_events[0].pre_click_drift_norm < 1e-4);
            assert_eq!(
                report
                    .smoothness_and_mechanics
                    .click_disturbance
                    .dominant_pull_direction,
                "NONE"
            );
        }
    }

    #[test]
    fn pre_click_pull_requires_camera_rotation_not_target_or_camera_translation() {
        for (target_dy, camera_dy, yaw) in [(12., 0., 0.), (0., 12., 0.), (0., 0., 0.7)] {
            let mut frames = vec![WorldFrameSnapshot::default(); 11];
            for (i, f) in frames.iter_mut().enumerate() {
                f.timestamp_ms = i as f64 * 2.;
                f.active_bots_count = 1;
                f.bots[0] = crate::types::BotSnapshot {
                    actor_id: 1,
                    pos: [1000., 0., 0.],
                    radius: 10.,
                    health: 100.,
                    ..Default::default()
                };
            }
            let shot = &mut frames[10];
            shot.shots_fired_total = 1;
            shot.bots[0].pos[1] = target_dy;
            shot.cam_pos[1] = camera_dy;
            shot.cam_rot[1] = yaw;
            let report = crate::analyze_session(&frames, None);
            let drift = report.smoothness_and_mechanics.click_disturbance;
            assert_eq!(
                drift.click_tension_induced_misses_count,
                u32::from(yaw > 0.)
            );
            assert_eq!(drift.avg_pre_click_12ms_drift_norm > 1., yaw > 0.);
            assert_eq!(
                report.shot_events[0].pre_click_drift_norm,
                drift.avg_pre_click_12ms_drift_norm
            );
        }
    }
}
