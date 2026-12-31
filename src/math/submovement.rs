use crate::math::kinematics::{continuous_interval_ms, KinematicsSeries};
use crate::math::projection_3d::{
    active_bots, angle_deg_to_sector_8way, project_aim_onto_bot, respawn_jump,
    target_pitch_yaw_deg, wrap_angle_deg,
};
use crate::types::{BotSnapshot, WorldFrameSnapshot};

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
    /// 输入越界、缺测或数值不可表示时为 false，此时全部数值仅为占位，不参与汇总。
    pub valid: bool,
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
    /// 零路径没有可度量的效率；区分「未移动」和真正绕回起点的零效率。
    pub has_path: bool,
    pub path_eff: f32,
}

impl SubmovementResult {
    fn unavailable(index: usize) -> Self {
        Self {
            valid: false,
            onset_offset_deg: None,
            ballistic_angle_bias_deg: None,
            is_east_horizontal: None,
            segment_start_idx: index,
            move_onset_idx: index,
            peak_vel_idx: index,
            primary_end_idx: index,
            settle_idx: index,
            shot_idx: index,
            flick_angle_deg: 0.,
            peak_angular_velocity_deg_s: 0.,
            direction_sector: String::new(),
            ttfm_ms: 0.,
            primary_flick_ms: 0.,
            micro_corr_ms: 0.,
            trigger_delay_ms: 0.,
            landing_type: LandingType::Undershoot,
            landing_ratio: 0.,
            overshoot_magnitude_deg: 0.,
            undershoot_magnitude_deg: 0.,
            has_path: false,
            path_eff: 0.,
        }
    }

    pub(crate) fn is_finite(&self) -> bool {
        self.valid
            && self.flick_angle_deg.is_finite()
            && self.peak_angular_velocity_deg_s.is_finite()
            && self.ttfm_ms.is_finite()
            && self.primary_flick_ms.is_finite()
            && self.micro_corr_ms.is_finite()
            && self.trigger_delay_ms.is_finite()
            && self.landing_ratio.is_finite()
            && self.overshoot_magnitude_deg.is_finite()
            && self.undershoot_magnitude_deg.is_finite()
            && self.path_eff.is_finite()
            && self
                .onset_offset_deg
                .is_none_or(|[x, y]| x.is_finite() && y.is_finite())
            && self.ballistic_angle_bias_deg.is_none_or(f32::is_finite)
    }
}

/// Meyer 亚运动分割与落点分类：
/// 在 [segment_start_idx, shot_idx] 内：
/// 1. 定位峰值角速度 ω_peak 时刻 t_peak；
/// 2. 确定运动启动时刻 t_move（视觉确认结束 / TTFM 终点）；
/// 3. 主拉枪结束点 t_primary_end 为 t > t_peak 后首个满足：
///    ω(t) < max(0.08 * ω_peak, 15.0 deg/s) 或 速度方向与主拉枪方向点积 < 0 的时刻；
/// 4. 计算落点比例 η_land，并分类 ON_TARGET / OVERSHOOT / UNDERSHOOT；
/// 5. 计算微调阶段与扳机确认延迟以及路径效率。
///
/// 无可用射击样本时返回 valid=false、空方向和零度量。所有索引收拢到可用范围内，
/// 空序列以 0 占位。合法的静止样本仍为 valid=true、has_path=false。
pub fn analyze_submovement(
    frames: &[WorldFrameSnapshot],
    kin: &KinematicsSeries,
    segment_start_idx: usize,
    shot_idx: usize,
    target_pos: [f32; 3],
    target_radius_cm: f32,
    _target_dist_cm: f32, // 保留旧接口，距离由落点时刻的实际投影决定
) -> SubmovementResult {
    let target = frames
        .get(shot_idx)
        .and_then(|frame| active_bots(frame).iter().find(|b| b.pos == target_pos))
        .copied()
        .unwrap_or(BotSnapshot {
            pos: target_pos,
            radius: target_radius_cm,
            ..Default::default()
        });
    analyze_target_submovement(frames, kin, (segment_start_idx, shot_idx), target)
}

/// 内部入口保留本发的实际目标标识和击杀回溯后的碰撞体。
pub(crate) fn analyze_target_submovement(
    frames: &[WorldFrameSnapshot],
    kin: &KinematicsSeries,
    (segment_start_idx, shot_idx): (usize, usize),
    target: BotSnapshot,
) -> SubmovementResult {
    let available = frames
        .len()
        .min(kin.timestamps_ms.len())
        .min(kin.pitch_deg.len())
        .min(kin.unwrapped_yaw_deg.len())
        .min(kin.angular_speed_deg_s.len())
        .min(kin.yaw_eff_vel_deg_s.len())
        .min(kin.pitch_vel_deg_s.len());
    let fallback = || SubmovementResult::unavailable(shot_idx.min(available.saturating_sub(1)));
    let valid_sample = |i: usize| {
        frames[i].timestamp_ms.is_finite()
            && frames[i].cam_pos.iter().all(|v| v.is_finite())
            && kin.timestamps_ms[i].is_finite()
            && kin.angular_speed_deg_s[i] >= 0.
            && [
                kin.pitch_deg[i],
                kin.unwrapped_yaw_deg[i],
                kin.angular_speed_deg_s[i],
                kin.yaw_eff_vel_deg_s[i],
                kin.pitch_vel_deg_s[i],
            ]
            .iter()
            .all(|&v| (v as f32).is_finite())
    };
    let nominal_ms = kin.dt_sec * 1000.;
    if shot_idx >= available
        || segment_start_idx > shot_idx
        || !nominal_ms.is_finite()
        || nominal_ms <= 0.
        || !valid_sample(shot_idx)
        || project_aim_onto_bot(frames[shot_idx].cam_pos, frames[shot_idx].cam_rot, &target)
            .is_none()
    {
        return fallback();
    }
    let actor_id = target.actor_id;
    // 从已回溯的开火靶面倒序收集同一目标。不得跨缺靶、采样断档或重生向前猜位置。
    // 仅旧接口提供的无 ID 静态几何可复用，不把射击时的位置填进历史帧。
    let static_anchor = actor_id == 0
        && !active_bots(&frames[shot_idx])
            .iter()
            .any(|b| b.pos == target.pos);
    let mut history = vec![&target];
    let mut current = &target;
    for i in (segment_start_idx..shot_idx).rev() {
        let frame = &frames[i];
        if !valid_sample(i)
            || frames[shot_idx].timestamp_ms - frame.timestamp_ms > 2000.0
            || kin.timestamps_ms[i] >= kin.timestamps_ms[i + 1]
            || kin.timestamps_ms[shot_idx] - kin.timestamps_ms[i] > 2000.
            || continuous_interval_ms(frame, &frames[i + 1], nominal_ms).is_none()
        {
            break;
        }
        if !static_anchor {
            let Some(bot) = active_bots(frame).iter().find(|b| b.actor_id == actor_id) else {
                break;
            };
            if !bot.pos.iter().all(|v| v.is_finite())
                || respawn_jump(bot, current)
                || (bot.max_health > 0. && bot.health <= 0.)
            {
                break;
            }
            current = bot;
        }
        history.push(current);
    }
    let seg_start = shot_idx + 1 - history.len();
    let target_at = |i: usize| history[shot_idx - i];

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

    // 仅判断点积符号，无需归一化；峰速近零时下方的停速条件总会先命中。
    let dir_x = kin.yaw_eff_vel_deg_s[peak_idx];
    let dir_y = kin.pitch_vel_deg_s[peak_idx];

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
    // 不能用开火时的位置倒推初落点：期间目标和相机都可能已经移动。
    let projected_radius = |i: usize| {
        let f = &frames[i];
        project_aim_onto_bot(f.cam_pos, f.cam_rot, target_at(i)).map(|p| p.r_norm)
    };
    let Some(landing_radius) = projected_radius(primary_end_idx) else {
        return fallback();
    };
    let (target_pitch, target_yaw) = target_pitch_yaw_deg(
        frames[primary_end_idx].cam_pos,
        target_at(primary_end_idx).pos,
    );
    let start_pitch = kin.pitch_deg[move_onset_idx];
    let start_yaw = kin.unwrapped_yaw_deg[move_onset_idx];
    let cos_p_ref = ((start_pitch + target_pitch) * 0.5).to_radians().cos();
    let req_dyaw_eff = wrap_angle_deg(target_yaw - start_yaw) * cos_p_ref;
    let req_dpitch = target_pitch - start_pitch;
    let flick_angle_deg = req_dyaw_eff.hypot(req_dpitch);
    let land_dyaw_eff = (kin.unwrapped_yaw_deg[primary_end_idx] - start_yaw) * cos_p_ref;
    let land_dpitch = kin.pitch_deg[primary_end_idx] - start_pitch;

    let landing_ratio = if flick_angle_deg > 0.25 {
        (land_dyaw_eff * req_dyaw_eff + land_dpitch * req_dpitch)
            / (flick_angle_deg * flick_angle_deg)
    } else {
        1.0
    };

    let (landing_type, overshoot_mag, undershoot_mag) = if landing_radius <= 1. {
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
        for (i, &speed) in kin
            .angular_speed_deg_s
            .iter()
            .enumerate()
            .take(shot_idx + 1)
            .skip(primary_end_idx)
        {
            if speed >= 15.0 && projected_radius(i).is_some_and(|r| r > 0.5) {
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
    let straight_dy = (kin.unwrapped_yaw_deg[shot_idx] - start_yaw)
        * ((start_pitch + kin.pitch_deg[shot_idx]) * 0.5)
            .to_radians()
            .cos();
    let straight_dp = kin.pitch_deg[shot_idx] - start_pitch;
    let straight_deg = (straight_dy * straight_dy + straight_dp * straight_dp).sqrt();
    let has_path = actual_path_deg > 1e-6;
    let path_eff = if has_path {
        (straight_deg / actual_path_deg).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };

    // 8 方向拉枪扇区（屏幕坐标系：+Yaw 向右为 E=0°, +Pitch 向上为 N=90°）
    let dir_angle_deg = req_dpitch.atan2(req_dyaw_eff).to_degrees();
    let direction_sector = angle_deg_to_sector_8way(dir_angle_deg).to_string();

    let onset = &frames[move_onset_idx];
    let onset_offset_deg = active_bots(onset)
        .iter()
        .find(|b| {
            b.actor_id == actor_id
                && b.health.is_finite()
                && b.health > 0.0
                && b.pos.iter().all(|v| v.is_finite())
                && b.pos != onset.cam_pos
        })
        .map(|b| {
            let (pitch, yaw) = target_pitch_yaw_deg(onset.cam_pos, b.pos);
            let cos_ref = ((start_pitch + pitch) * 0.5).to_radians().cos();
            [
                (wrap_angle_deg(yaw - start_yaw) * cos_ref) as f32,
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

    let result = SubmovementResult {
        valid: true,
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
        has_path,
        path_eff,
    };
    // 有限的 f64 差值在转为逐发 f32 度量时仍可能溢出。
    if result.is_finite() {
        result
    } else {
        fallback()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn landing_does_not_use_history_across_missing_reused_or_gapped_targets() {
        let target = BotSnapshot {
            actor_id: 7,
            pos: [1000., 0., 0.],
            radius: 10.,
            ..Default::default()
        };
        for case in 0..3 {
            let mut frames = vec![WorldFrameSnapshot::default(); 10];
            for (i, f) in frames.iter_mut().enumerate() {
                f.timestamp_ms = i as f64 * 2.;
                f.active_bots_count = 1;
                f.bots[0] = target;
            }
            match case {
                0 => frames[4].active_bots_count = 0,
                1 => frames[4].bots[0].pos[1] += 80.,
                _ => frames[5].capture_gap = true,
            }
            let kin = crate::math::kinematics::compute_kinematics(&frames);
            let sub = analyze_target_submovement(&frames, &kin, (0, 9), target);
            assert_eq!(sub.segment_start_idx, 5);
            assert!(sub.primary_end_idx >= 5);
        }
    }

    #[test]
    fn first_landing_uses_contemporaneous_collider_not_shot_position_or_spherical_radius() {
        for moving in [true, false] {
            let mut frames = vec![WorldFrameSnapshot::default(); 100];
            for (i, f) in frames.iter_mut().enumerate() {
                let shift = if moving { (i as f32 - 60.).max(0.) } else { 0. };
                f.timestamp_ms = i as f64 * 2.;
                f.active_bots_count = 1;
                f.bots[0] = crate::types::BotSnapshot {
                    actor_id: 1,
                    pos: [1000., shift, 0.],
                    radius: 10.,
                    half_height: if moving { 10. } else { 40. },
                    health: 100.,
                    ..Default::default()
                };
                f.cam_rot[1] = (i as f32 * 0.2 - 10.).min(0.) + shift.atan2(1000.).to_degrees();
                f.cam_rot[0] = if moving { 0. } else { 1.5 };
            }
            frames[99].shots_fired_total = 1;
            frames[99].shots_hit_total = 1;
            let report = crate::analyze_session(&frames, None);
            let shot = &report.shot_events[0];
            assert_eq!(shot.landing_type, "ON_TARGET");
            // 胶囊样本沿目标上方 1.5° 横移：投影比例为 10² / (10² + 1.5²)。
            let expected = if moving { 1. } else { 100. / 102.25 };
            assert!((shot.landing_ratio - expected).abs() < 0.01);
        }
    }
}
