use crate::analytics::flick_analyzer::AnalyzedShotFlick;
use crate::math::kinematics::{compute_ldlj, compute_tremor_power_ratio, KinematicsSeries};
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
    let mut ldlj_vals: Vec<f64> = flicks.iter().filter_map(|f| f.ldlj).collect();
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
        .filter(|v| v.is_finite() && *v >= 0.0)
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
        .filter(|v| v.is_finite() && *v >= 0.0)
        .fold(0.0_f64, f64::max)
        .max(avg_angular_velocity_deg_s as f64) as f32;

    // 3. 8~25 Hz 震颤功率比 R_tremor（基于平滑角速度序列）
    let high_freq_tremor_8_25hz_power_ratio =
        compute_tremor_power_ratio(&kin.angular_speed_deg_s, kin.sampling_rate_hz);

    // 4. 点击前 12ms 扰动（Click Disturbance）
    let mut per_shot_drifts: Vec<f32> = Vec::with_capacity(flicks.len());
    let mut drift_sum = 0.0_f64;
    let mut tension_misses = 0_u32;
    let mut pull_du_sum = 0.0_f64;
    let mut pull_dv_sum = 0.0_f64;
    let mut pull_count = 0_usize;

    for f in flicks {
        let k = f.shot.frame_idx;
        let t_shot = frames[k].timestamp_ms;
        let target_id = f.shot.projection.actor_id;

        // 寻找最接近 t_shot - 12ms 的前置帧
        let mut pre_idx = k;
        for j in (0..k).rev() {
            pre_idx = j;
            if t_shot - frames[j].timestamp_ms >= 12.0 {
                break;
            }
        }

        let pre_bot = active_bots(&frames[pre_idx])
            .iter()
            .find(|b| b.actor_id == target_id)
            .copied()
            .unwrap_or(crate::types::BotSnapshot {
                actor_id: target_id,
                pos: f.shot.projection.target_pos,
                vel: f.shot.projection.target_vel,
                radius: f.shot.projection.target_radius_cm,
                half_height: f.shot.projection.target_half_height_cm,
                collider_kind: 0,
                health: 100.0,
                max_health: 100.0,
            });

        let (drift_norm, was_on_target_pre, du, dv) = if pre_idx < k {
            if let Some(pre_proj) =
                project_aim_onto_bot(frames[pre_idx].cam_pos, frames[pre_idx].cam_rot, &pre_bot)
            {
                let du = f.shot.projection.u_norm as f64 - pre_proj.u_norm as f64;
                let dv = f.shot.projection.v_norm as f64 - pre_proj.v_norm as f64;
                let d = (du * du + dv * dv).sqrt();
                (d, pre_proj.r_norm <= 1.0, du, dv)
            } else {
                (0.0, false, 0.0, 0.0)
            }
        } else {
            (0.0, false, 0.0, 0.0)
        };

        per_shot_drifts.push(drift_norm as f32);
        drift_sum += drift_norm;

        if drift_norm > 1e-4 {
            pull_du_sum += du;
            pull_dv_sum += dv;
            pull_count += 1;
        }

        // 点击前 12ms 在靶内，但开火瞬间漂移出靶外导致脱靶
        if was_on_target_pre && !f.shot.is_hit && f.shot.projection.r_norm > 1.0 {
            tension_misses += 1;
        }
    }

    let avg_pre_click_12ms_drift_norm = if !per_shot_drifts.is_empty() {
        (drift_sum / per_shot_drifts.len() as f64) as f32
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
