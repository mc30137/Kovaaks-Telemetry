use crate::math::kinematics::KinematicsSeries;
use crate::math::projection_3d::{angle_deg_to_sector_8way, target_pitch_yaw_deg, wrap_angle_deg};
use crate::types::WorldFrameSnapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LandingType {
    OnTarget,
    Overshoot,
    Undershoot,
}

impl LandingType {
    pub fn as_str(&self) -> &'static str {
        match self {
            LandingType::OnTarget => "ON_TARGET",
            LandingType::Overshoot => "OVERSHOOT",
            LandingType::Undershoot => "UNDERSHOOT",
        }
    }
}

/// 单次拉枪的 Meyer 亚运动分割与动力学特征
#[derive(Debug, Clone)]
pub struct SubmovementResult {
    /// 启动时同一目标的水平／垂直角距，用于视野分区。
    pub onset_offset_deg: Option<[f32; 2]>,
    pub ballistic_angle_bias_deg: Option<f32>,
    pub is_east_horizontal: Option<bool>,
    pub segment_start_idx: usize,
    pub move_onset_idx: usize,
    pub peak_vel_idx: usize,
    pub primary_end_idx: usize,
    pub settle_idx: usize,
    pub shot_idx: usize,

    pub flick_angle_deg: f32,
    pub peak_angular_velocity_deg_s: f32,
    pub direction_sector: String,

    pub ttfm_ms: f32,
    pub primary_flick_ms: f32,
    pub micro_corr_ms: f32,
    pub trigger_delay_ms: f32,

    pub landing_type: LandingType,
    pub landing_ratio: f32,
    pub overshoot_magnitude_deg: f32,
    pub undershoot_magnitude_deg: f32,
    pub path_eff: f32,
}

/// Meyer 亚运动分割与落点分类：
/// 在 [segment_start_idx, shot_idx] 内：
/// 1. 定位峰值角速度 ω_peak 时刻 t_peak；
/// 2. 确定运动启动时刻 t_move（视觉确认结束 / TTFM 终点）；
/// 3. 主拉枪结束点 t_primary_end 为 t > t_peak 后首个满足：
///    ω(t) < max(0.08 * ω_peak, 15.0 deg/s) 或 速度方向与主拉枪方向点积 < 0 的时刻；
/// 4. 计算落点比例 η_land，并分类 ON_TARGET / OVERSHOOT / UNDERSHOOT；
/// 5. 计算微调阶段与扳机确认延迟以及路径效率。
pub fn analyze_submovement(
    frames: &[WorldFrameSnapshot],
    kin: &KinematicsSeries,
    segment_start_idx: usize,
    shot_idx: usize,
    target_pos: [f32; 3],
    target_radius_cm: f32,
    target_dist_cm: f32,
) -> SubmovementResult {
    let actor_id = crate::math::projection_3d::active_bots(&frames[shot_idx])
        .iter()
        .find(|b| b.pos == target_pos)
        .map(|b| b.actor_id)
        .unwrap_or_default();
    analyze_target_submovement(
        frames,
        kin,
        (segment_start_idx, shot_idx),
        actor_id,
        target_pos,
        target_radius_cm,
        target_dist_cm,
    )
}

/// 内部入口使用本发实际锁定的目标标识，保证多靶情况下采到同一目标的起动方向。
pub(crate) fn analyze_target_submovement(
    frames: &[WorldFrameSnapshot],
    kin: &KinematicsSeries,
    (segment_start_idx, shot_idx): (usize, usize),
    actor_id: u64,
    target_pos: [f32; 3],
    target_radius_cm: f32,
    target_dist_cm: f32,
) -> SubmovementResult {
    let seg_start = segment_start_idx.min(shot_idx);

    // 1. 寻找区间 [seg_start, shot_idx] 内的峰值角速度 ω_peak
    let mut peak_idx = seg_start;
    let mut peak_vel = 0.0_f64;
    for (i, &speed) in kin
        .angular_speed_deg_s
        .iter()
        .enumerate()
        .take(shot_idx + 1)
        .skip(seg_start)
    {
        if speed > peak_vel {
            peak_vel = speed;
            peak_idx = i;
        }
    }

    // 2. 寻找运动启动点 t_move：从 seg_start 向 peak_idx 搜索，
    //    或从 peak_idx 向前回溯至首个低于 max(0.08 * peak_vel, 15.0) 的点后一帧
    let onset_thresh = (0.08 * peak_vel).max(15.0);
    let mut move_onset_idx = seg_start;
    if peak_vel > onset_thresh {
        let mut found = seg_start;
        for i in (seg_start..=peak_idx).rev() {
            if kin.angular_speed_deg_s[i] < onset_thresh {
                found = (i + 1).min(peak_idx);
                break;
            }
        }
        move_onset_idx = found;
    }

    // 主拉枪方向向量（使用峰值时刻角速度方向；若峰值极低则用起点到目标方向）
    let (target_pitch, target_yaw_wrapped) = target_pitch_yaw_deg(frames[shot_idx].cam_pos, target_pos);
    let start_pitch = kin.pitch_deg[move_onset_idx];
    let start_yaw = kin.unwrapped_yaw_deg[move_onset_idx];
    let cos_p_ref = ((start_pitch + target_pitch) * 0.5).to_radians().cos();

    // 将目标 yaw 展开到与 start_yaw 最近的连续分支
    let start_yaw_wrapped = frames[move_onset_idx].cam_rot[1] as f64;
    let req_dyaw_raw = wrap_angle_deg(target_yaw_wrapped - start_yaw_wrapped);
    let req_dyaw_eff = req_dyaw_raw * cos_p_ref;
    let req_dpitch = target_pitch - start_pitch;
    let flick_angle_deg = (req_dyaw_eff * req_dyaw_eff + req_dpitch * req_dpitch).sqrt();

    let (dir_x, dir_y) = {
        let vx = kin.yaw_eff_vel_deg_s[peak_idx];
        let vy = kin.pitch_vel_deg_s[peak_idx];
        let vm = (vx * vx + vy * vy).sqrt();
        if vm > 1e-6 {
            (vx / vm, vy / vm)
        } else if flick_angle_deg > 1e-6 {
            (req_dyaw_eff / flick_angle_deg, req_dpitch / flick_angle_deg)
        } else {
            (1.0, 0.0)
        }
    };

    // 3. Meyer 主拉枪结束点 t_primary_end：
    //    t > t_peak 后首个满足 ω(t) < max(0.08 * ω_peak, 15.0 deg/s) 或 v(t)·d_primary < 0 的时刻
    let stop_thresh = (0.08 * peak_vel).max(15.0);
    let mut primary_end_idx = shot_idx;
    if peak_idx < shot_idx {
        for i in (peak_idx + 1)..=shot_idx {
            let speed = kin.angular_speed_deg_s[i];
            let dot = kin.yaw_eff_vel_deg_s[i] * dir_x + kin.pitch_vel_deg_s[i] * dir_y;
            if speed < stop_thresh || dot < 0.0 {
                primary_end_idx = i;
                break;
            }
        }
    }

    // 4. 落点比例 η_land 与初始落点分类
    let land_dyaw_eff = (kin.unwrapped_yaw_deg[primary_end_idx] - start_yaw) * cos_p_ref;
    let land_dpitch = kin.pitch_deg[primary_end_idx] - start_pitch;

    let landing_ratio = if flick_angle_deg > 0.25 {
        (land_dyaw_eff * req_dyaw_eff + land_dpitch * req_dpitch)
            / (flick_angle_deg * flick_angle_deg)
    } else {
        1.0
    };

    // 落点与目标中心的角度误差及目标角半径
    let err_yaw = land_dyaw_eff - req_dyaw_eff;
    let err_pitch = land_dpitch - req_dpitch;
    let land_err_deg = (err_yaw * err_yaw + err_pitch * err_pitch).sqrt();
    let target_angular_radius_deg = if target_dist_cm > 1e-3 {
        ((target_radius_cm as f64) / (target_dist_cm as f64))
            .atan()
            .to_degrees()
    } else {
        0.5
    };

    let (landing_type, overshoot_mag, undershoot_mag) =
        if land_err_deg <= target_angular_radius_deg || flick_angle_deg <= 0.25 {
            (LandingType::OnTarget, 0.0_f64, 0.0_f64)
        } else if landing_ratio > 1.0 {
            let mag = (landing_ratio - 1.0) * flick_angle_deg;
            (LandingType::Overshoot, mag, 0.0_f64)
        } else {
            let mag = (1.0 - landing_ratio) * flick_angle_deg;
            (LandingType::Undershoot, 0.0_f64, mag)
        };

    // 5. 微调结束 / 稳定确认点 t_settle（用于拆分 micro_corr_ms 与 trigger_delay_ms）
    //    从 primary_end_idx 到 shot_idx，寻找最后一个速度 >= 15 deg/s 或首次稳定进入目标半径的时刻
    let mut settle_idx = primary_end_idx;
    if primary_end_idx < shot_idx {
        let mut last_active_corr = primary_end_idx;
        for i in primary_end_idx..=shot_idx {
            let dy_t = (kin.unwrapped_yaw_deg[i] - start_yaw) * cos_p_ref - req_dyaw_eff;
            let dp_t = kin.pitch_deg[i] - start_pitch - req_dpitch;
            let dist_t = (dy_t * dy_t + dp_t * dp_t).sqrt();
            if kin.angular_speed_deg_s[i] >= 15.0 && dist_t > target_angular_radius_deg * 0.5 {
                last_active_corr = i;
            }
        }
        settle_idx = last_active_corr.min(shot_idx);
    }

    let t0 = kin.timestamps_ms[seg_start];
    let t_move = kin.timestamps_ms[move_onset_idx];
    let t_primary = kin.timestamps_ms[primary_end_idx];
    let t_settle = kin.timestamps_ms[settle_idx];
    let t_shot = kin.timestamps_ms[shot_idx];

    let ttfm_ms = (t_move - t0).max(0.0) as f32;
    let primary_flick_ms = (t_primary - t_move).max(0.0) as f32;
    let micro_corr_ms = (t_settle - t_primary).max(0.0) as f32;
    let trigger_delay_ms = (t_shot - t_settle).max(0.0) as f32;

    // 6. 路径效率：起止点直线角距离 / 实际累计角轨迹弧长
    let mut actual_path_deg = 0.0_f64;
    for i in move_onset_idx..shot_idx {
        let cp = ((kin.pitch_deg[i] + kin.pitch_deg[i + 1]) * 0.5)
            .to_radians()
            .cos();
        let dy = (kin.unwrapped_yaw_deg[i + 1] - kin.unwrapped_yaw_deg[i]) * cp;
        let dp = kin.pitch_deg[i + 1] - kin.pitch_deg[i];
        actual_path_deg += (dy * dy + dp * dp).sqrt();
    }
    let straight_dy = (kin.unwrapped_yaw_deg[shot_idx] - start_yaw) * cos_p_ref;
    let straight_dp = kin.pitch_deg[shot_idx] - start_pitch;
    let straight_deg = (straight_dy * straight_dy + straight_dp * straight_dp).sqrt();
    let path_eff = if actual_path_deg > 1e-6 {
        (straight_deg / actual_path_deg).clamp(0.0, 1.0) as f32
    } else {
        1.0
    };

    // 8 方向拉枪扇区（屏幕坐标系：+Yaw 向右为 E=0°, +Pitch 向上为 N=90°）
    let dir_angle_deg = req_dpitch.atan2(req_dyaw_eff).to_degrees();
    let direction_sector = angle_deg_to_sector_8way(dir_angle_deg).to_string();

    let onset = &frames[move_onset_idx];
    let onset_offset_deg = crate::math::projection_3d::active_bots(onset)
        .iter()
        .find(|b| b.actor_id == actor_id && b.health > 0.0)
        .map(|b| {
            let (pitch, yaw) = target_pitch_yaw_deg(onset.cam_pos, b.pos);
            let cos_ref = ((start_pitch + pitch) * 0.5).to_radians().cos();
            [
                (wrap_angle_deg(yaw - start_yaw_wrapped) * cos_ref) as f32,
                (pitch - start_pitch) as f32,
            ]
        });
    let bias = onset_offset_deg.and_then(|[x, y]| {
        let target_angle = y.atan2(x).to_degrees();
        let cos_ref = (start_pitch + y as f64 * 0.5).to_radians().cos();
        let dx = (kin.unwrapped_yaw_deg[peak_idx] - start_yaw) * cos_ref;
        let dy = kin.pitch_deg[peak_idx] - start_pitch;
        let bias = wrap_angle_deg(dy.atan2(dx).to_degrees() - target_angle as f64);
        let horizontal = target_angle.abs() <= 15.0 || target_angle.abs() >= 165.0;
        (x.hypot(y) >= 4.0
            && horizontal
            && (14.0..=95.0).contains(&(kin.timestamps_ms[peak_idx] - t_move))
            && dx.hypot(dy) >= 1.2
            && bias.abs() <= 35.0)
            .then_some((bias as f32, x > 0.0))
    });

    SubmovementResult {
        onset_offset_deg,
        ballistic_angle_bias_deg: bias.map(|b| b.0),
        is_east_horizontal: bias.map(|b| b.1),
        segment_start_idx: seg_start,
        move_onset_idx,
        peak_vel_idx: peak_idx,
        primary_end_idx,
        settle_idx,
        shot_idx,
        flick_angle_deg: flick_angle_deg as f32,
        peak_angular_velocity_deg_s: peak_vel as f32,
        direction_sector,
        ttfm_ms,
        primary_flick_ms,
        micro_corr_ms,
        trigger_delay_ms,
        landing_type,
        landing_ratio: landing_ratio as f32,
        overshoot_magnitude_deg: overshoot_mag as f32,
        undershoot_magnitude_deg: undershoot_mag as f32,
        path_eff,
    }
}
