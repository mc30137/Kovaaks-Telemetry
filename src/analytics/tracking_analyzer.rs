use crate::analytics::heatmap::{
    build_uv_density_grid, DEFAULT_DENSITY_GRID_EXTENT_R, DEFAULT_DENSITY_GRID_SIZE,
};
use crate::math::kinematics::KinematicsSeries;
use crate::math::projection_3d::{
    active_bots, project_aim_onto_bot, sightline_angle_deg, target_pitch_yaw_deg, to_f64_3,
    vec3_dot, vec3_norm, vec3_scale, vec3_sub, wrap_angle_deg, ViewAlignedPlane,
};
use crate::types::{
    BotSnapshot, TrackingAnalysis, TrackingDirectional8Way, TrackingDirectionalSectorStats,
    TrackingHeatmapGrid, WorldFrameSnapshot,
};

#[derive(Debug, Clone, Copy)]
struct TrackedSample {
    t_ms: f64,
    actor_id: u64,
    u_norm: f32,
    v_norm: f32,
    target_vx_deg_s: f64,
    target_vy_deg_s: f64,
    player_vx_deg_s: f64,
    player_vy_deg_s: f64,
    ang_err_deg: f64,
    on_target: bool,
    local: bool,
}

fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let idx = p.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    let frac = idx - lo as f64;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

/// 提取超过噪声门限的同轴变向，零速停顿只产生一次过零。
fn crossings(
    samples: &[TrackedSample],
    velocity: impl Fn(&TrackedSample) -> f64,
    threshold: f64,
) -> Vec<(f64, bool)> {
    let mut out = Vec::new();
    let mut previous: Option<(f64, f64)> = None;
    for s in samples {
        let v = velocity(s);
        if v.abs() <= threshold {
            continue;
        }
        if let Some((last_t, last_v)) = previous {
            if v.signum() != last_v.signum() {
                let t = last_t + (s.t_ms - last_t) * last_v.abs() / (v - last_v).abs();
                out.push((t, v > 0.0));
            }
        }
        previous = Some((s.t_ms, v));
    }
    out
}

/// 同一连续靶段中一对一匹配过零。提前 60ms 到滞后 75ms 的样本单列。
fn compute_reversal_stats(samples: &[TrackedSample]) -> (u32, Vec<f64>) {
    let targets = crossings(samples, |s| s.target_vx_deg_s, 2.0);
    let players = crossings(samples, |s| s.player_vx_deg_s, 0.01);
    let mut positive = players
        .iter()
        .filter(|(_, positive)| *positive)
        .map(|(t, _)| *t)
        .peekable();
    let mut negative = players
        .iter()
        .filter(|(_, positive)| !*positive)
        .map(|(t, _)| *t)
        .peekable();
    let mut last = f64::NEG_INFINITY;
    let mut early = 0;
    let mut reactive = Vec::new();
    for (t, dir) in targets {
        if t - last < 150.0 {
            continue;
        }
        last = t;
        fn take_match(
            it: &mut std::iter::Peekable<impl Iterator<Item = f64>>,
            t: f64,
        ) -> Option<f64> {
            while it.next_if(|p| *p < t - 60.0).is_some() {}
            it.next_if(|p| *p <= t + 600.0).map(|p| p - t)
        }
        let delay = if dir {
            take_match(&mut positive, t)
        } else {
            take_match(&mut negative, t)
        };
        if let Some(d) = delay {
            if d < 75.0 {
                early += 1;
            } else {
                reactive.push(d);
            }
        }
    }
    (early, reactive)
}

fn analyze_tracking_segments(samples: &[TrackedSample], nominal_ms: f64) -> TrackingAnalysis {
    let mut out = TrackingAnalysis::default();
    let mut i = 0;
    while i < samples.len() {
        let start = i;
        i += 1;
        while i < samples.len()
            && samples[i].actor_id == samples[start].actor_id
            && samples[i].t_ms - samples[i - 1].t_ms <= 5.0 * nominal_ms
        {
            i += 1;
        }
        let segment = &samples[start..i];
        let (early, reactive) = compute_reversal_stats(segment);
        out.reactive_count += reactive.len() as u32;
        out.reversal_count += early + reactive.len() as u32;
        out.reversal_reaction_latency_ms_avg += reactive.iter().sum::<f64>() as f32;
        let mut exit = None;
        let mut streak = 0;
        let mut first_on = 0.0;
        for pair in segment.windows(2) {
            let (p, s) = (&pair[0], &pair[1]);
            if !s.on_target {
                if p.on_target {
                    exit.get_or_insert(s.t_ms);
                    let speed_sq = s.target_vx_deg_s.powi(2) + s.target_vy_deg_s.powi(2);
                    let dot = s.player_vx_deg_s * s.target_vx_deg_s
                        + s.player_vy_deg_s * s.target_vy_deg_s;
                    if speed_sq > 1e-8 {
                        out.exit_count += 1;
                        if dot > 1.05 * speed_sq {
                            out.leading_exit_pct += 1.0;
                        }
                    }
                }
                streak = 0;
            } else if let Some(t) = exit {
                if streak == 0 {
                    first_on = s.t_ms;
                }
                streak += 1;
                if streak == 3 {
                    let dt = first_on - t;
                    // 回到靶面的第一帧为重捕终点，后两帧只用于确认。
                    if (8.0..=2500.0).contains(&dt) {
                        out.reacquisition_count += 1;
                        out.avg_reacquisition_ms += dt as f32;
                    }
                    exit = None;
                }
            }
        }
    }
    out.anticipation_reversal_pct =
        100.0 * (out.reversal_count - out.reactive_count) as f32 / out.reversal_count.max(1) as f32;
    out.reversal_reaction_latency_ms_avg /= out.reactive_count.max(1) as f32;
    out.leading_exit_pct *= 100.0 / out.exit_count.max(1) as f32;
    if out.exit_count > 0 {
        out.lagging_exit_pct = 100.0 - out.leading_exit_pct;
    }
    out.avg_reacquisition_ms /= out.reacquisition_count.max(1) as f32;
    out
}

/// 世界速度必须减去相机平移速度后才能投影到视线切平面。用一小段连续采样做
/// 中心差分（500 Hz 时最多 16 ms），降低连续读取同一画面造成的跳变；不跨采集缺口。
fn camera_velocity(frames: &[WorldFrameSnapshot], i: usize, nominal_ms: f64) -> [f64; 3] {
    let continuous = |a: usize, b: usize| {
        let dt = frames[b].timestamp_ms - frames[a].timestamp_ms;
        !frames[b].capture_gap && dt > 0.0 && dt <= 5.0 * nominal_ms
    };
    let mut left = i;
    let mut right = i;
    while left > i.saturating_sub(4) && continuous(left - 1, left) {
        left -= 1;
    }
    while right + 1 < frames.len() && right - i < 4 && continuous(right, right + 1) {
        right += 1;
    }
    let dt_ms = frames[right].timestamp_ms - frames[left].timestamp_ms;
    if dt_ms <= 1e-6 || !dt_ms.is_finite() {
        return [0.0; 3];
    }
    let displacement = vec3_sub(to_f64_3(frames[right].cam_pos), to_f64_3(frames[left].cam_pos));
    vec3_scale(displacement, 1000.0 / dt_ms)
}

/// 跟靶分析（同时产出 2D 靶面停留密度网格）：速度增益、变向反应延迟、稳态 RMSE、在靶率与八方向各向异性
pub fn analyze_tracking_with_heatmap(
    frames: &[WorldFrameSnapshot],
    kin: &KinematicsSeries,
) -> (TrackingAnalysis, Option<TrackingHeatmapGrid>) {
    if frames.len() < 10 {
        return (TrackingAnalysis::default(), None);
    }

    let mut samples: Vec<TrackedSample> = Vec::with_capacity(frames.len());
    let mut moving_duration_ms = 0.0;
    let mut observed_ms = 0.0;
    let mut core_ms = 0.0;
    let mut on_target_ms = 0.0;
    let nominal_ms = kin.dt_sec * 1000.0;

    for i in 0..frames.len() {
        let bots = active_bots(&frames[i]);
        if bots.is_empty() {
            continue;
        }

        // 选择当前视线夹角最小的目标
        let mut best_bot: Option<&BotSnapshot> = None;
        let mut best_ang = f64::INFINITY;
        for b in bots {
            let ang = sightline_angle_deg(frames[i].cam_pos, frames[i].cam_rot, b.pos);
            if ang < best_ang {
                best_ang = ang;
                best_bot = Some(b);
            }
        }

        let Some(bot) = best_bot else {
            continue;
        };

        let Some(plane) = ViewAlignedPlane::build(frames[i].cam_pos, bot.pos) else {
            continue;
        };

        // 计算目标相对相机的角速度 (deg/s)：优先使用世界速度投影，若速度字段为 0 则用位置差分兜底
        let vel_world = to_f64_3(bot.vel);
        let (target_vx, target_vy) = if vec3_norm(vel_world) > 1e-3 {
            let relative = vec3_sub(vel_world, camera_velocity(frames, i, nominal_ms));
            let v_right = vec3_dot(relative, plane.right);
            let v_up = vec3_dot(relative, plane.up);
            (
                (v_right / plane.distance).to_degrees(),
                (v_up / plane.distance).to_degrees(),
            )
        } else if i > 0 {
            if let Some(prev_bot) = active_bots(&frames[i - 1])
                .iter()
                .find(|b| b.actor_id == bot.actor_id)
            {
                let dt = ((frames[i].timestamp_ms - frames[i - 1].timestamp_ms) * 1e-3).max(1e-6);
                let (p0, y0) = target_pitch_yaw_deg(frames[i - 1].cam_pos, prev_bot.pos);
                let (p1, y1) = target_pitch_yaw_deg(frames[i].cam_pos, bot.pos);
                let cp = ((p0 + p1) * 0.5).to_radians().cos();
                (wrap_angle_deg(y1 - y0) * cp / dt, (p1 - p0) / dt)
            } else {
                (0.0, 0.0)
            }
        } else {
            (0.0, 0.0)
        };

        let target_speed_deg_s = (target_vx * target_vx + target_vy * target_vy).sqrt();
        // 按每帧自身观测时间步长累计整局可观测时长；采样断档期间不计入瞄准证据
        let dt = frames
            .get(i + 1)
            .map(|f| f.timestamp_ms - frames[i].timestamp_ms)
            .filter(|dt| *dt > 0.0 && *dt <= 5.0 * nominal_ms)
            .unwrap_or(nominal_ms);
        observed_ms += dt;
        if target_speed_deg_s >= 3.0 {
            moving_duration_ms += dt;
        }
        let Some(proj) = project_aim_onto_bot(frames[i].cam_pos, frames[i].cam_rot, bot) else {
            continue;
        };
        if proj.r_norm <= 1.0 && best_ang < 90.0 {
            on_target_ms += dt;
            if proj.r_norm <= 0.65 {
                core_ms += dt;
            }
        }

        let ang_err_deg = ((proj.delta_yaw_deg as f64).powi(2)
            + (proj.delta_pitch_deg as f64).powi(2))
        .sqrt();

        samples.push(TrackedSample {
            t_ms: frames[i].timestamp_ms,
            actor_id: bot.actor_id,
            u_norm: proj.u_norm,
            v_norm: proj.v_norm,
            target_vx_deg_s: target_vx,
            target_vy_deg_s: target_vy,
            player_vx_deg_s: kin.yaw_eff_vel_deg_s[i],
            player_vy_deg_s: kin.pitch_vel_deg_s[i],
            ang_err_deg,
            local: best_ang <= 25.0,
            on_target: proj.r_norm <= 1.0 && best_ang < 90.0,
        });
    }

    // 判定场景是否适用跟靶分析：存在至少 300ms 以上的移动目标跟踪帧
    let applicable = moving_duration_ms >= 300.0;
    if !applicable {
        return (
            TrackingAnalysis {
                applicable: false,
                ..Default::default()
            },
            None,
        );
    }

    // 1. 变向反应延迟
    let advanced = analyze_tracking_segments(&samples, nominal_ms);
    let max_on_target_streak_ms = compute_max_on_target_streak_ms(&samples, nominal_ms);
    // 25° 门限仅限制局部动力学样本；先处理脱靶帧，避免拼接两段在靶时间。
    samples.retain(|s| s.local);

    // 2. 速度增益：在目标角速度足够大且同向跟靶的稳态帧上计算投影增益 (v_p · v_t) / ||v_t||^2
    let max_t_speed = samples
        .iter()
        .map(|s| (s.target_vx_deg_s * s.target_vx_deg_s + s.target_vy_deg_s * s.target_vy_deg_s).sqrt())
        .fold(0.0_f64, f64::max);
    let vel_thresh = (0.25 * max_t_speed).max(5.0);

    let mut gains: Vec<f64> = Vec::new();
    for s in &samples {
        let vt_sq = s.target_vx_deg_s * s.target_vx_deg_s + s.target_vy_deg_s * s.target_vy_deg_s;
        let vt_mag = vt_sq.sqrt();
        if vt_mag < vel_thresh {
            continue;
        }
        let dot = s.player_vx_deg_s * s.target_vx_deg_s + s.player_vy_deg_s * s.target_vy_deg_s;
        if dot > 0.0 {
            let g = (dot / vt_sq).clamp(0.0, 3.0);
            gains.push(g);
        }
    }

    let (velocity_gain_mean, velocity_gain_p25_p75) = if !gains.is_empty() {
        let mean = gains.iter().sum::<f64>() / gains.len() as f64;
        gains.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let p25 = percentile_sorted(&gains, 0.25) as f32;
        let p75 = percentile_sorted(&gains, 0.75) as f32;
        (mean as f32, Some([p25, p75]))
    } else {
        (0.0, None)
    };

    // 3. 稳态 RMSE 与在靶时间占比
    let n = samples.len().max(1) as f64;
    let rmse_sq_sum: f64 = samples.iter().map(|s| s.ang_err_deg * s.ang_err_deg).sum();
    let steady_state_rmse_deg = (rmse_sq_sum / n).sqrt() as f32;
    let time_on_target_pct = if observed_ms > 0.0 {
        (100.0 * on_target_ms / observed_ms) as f32
    } else {
        0.0
    };

    // 4. 按目标瞬时屏幕运动方向划分八方向跟靶动力学，并构建 2D 靶面停留密度网格
    let directional_8way = Some(compute_tracking_directional_8way(
        &samples,
        kin.dt_sec,
        vel_thresh,
    ));
    let density_grid = build_uv_density_grid(
        samples.iter().map(|s| (s.u_norm, s.v_norm)),
        DEFAULT_DENSITY_GRID_SIZE,
        DEFAULT_DENSITY_GRID_EXTENT_R,
    );

    (
        TrackingAnalysis {
            applicable: true,
            velocity_gain_mean,
            velocity_gain_p25_p75,
            observed_ms: observed_ms as f32,
            core_tracking_pct: (100.0 * core_ms / observed_ms) as f32,
            edge_tracking_pct: (100.0 * (on_target_ms - core_ms) / observed_ms) as f32,
            steady_state_rmse_deg,
            time_on_target_pct,
            max_on_target_streak_ms,
            directional_8way,
            ..advanced
        },
        density_grid,
    )
}

/// 计算单次连续在靶（不脱靶）的最长持续时间（ms）。
///
/// 要求相邻在靶帧属于同一目标 `actor_id` 且时间间隔 `<= 100 ms`，
/// 遇到脱靶帧、目标切换或采样断档时重新计数；每次连续段补齐一帧采样步长 `frame_dt_ms`。
fn compute_max_on_target_streak_ms(samples: &[TrackedSample], frame_dt_ms: f64) -> f32 {
    let dt_pad = frame_dt_ms.max(0.0);
    let mut streak_start_ms: Option<f64> = None;
    let mut streak_last_ms = 0.0_f64;
    let mut streak_actor: Option<u64> = None;
    let mut max_streak_ms = 0.0_f64;

    for s in samples {
        if s.on_target {
            let cont = streak_start_ms.is_some()
                && streak_actor == Some(s.actor_id)
                && s.t_ms >= streak_last_ms
                && (s.t_ms - streak_last_ms) <= 100.0;
            if !cont {
                streak_start_ms = Some(s.t_ms);
                streak_actor = Some(s.actor_id);
            }
            streak_last_ms = s.t_ms;
            let dur = (streak_last_ms - streak_start_ms.unwrap_or(s.t_ms)) + dt_pad;
            if dur > max_streak_ms {
                max_streak_ms = dur;
            }
        } else {
            streak_start_ms = None;
            streak_actor = None;
        }
    }

    max_streak_ms as f32
}

/// 兼容既有签名：只返回 `TrackingAnalysis`（内部复用 [`analyze_tracking_with_heatmap`]）
pub fn analyze_tracking(
    frames: &[WorldFrameSnapshot],
    kin: &KinematicsSeries,
) -> TrackingAnalysis {
    analyze_tracking_with_heatmap(frames, kin).0
}

#[derive(Debug, Clone, Copy, Default)]
struct TrackingSectorAcc {
    frames: u32,
    on_target_frames: u32,
    err_sq_sum: f64,
    target_speed_sum: f64,
    gain_count: u32,
    gain_sum: f64,
    lag_count: u32,
    lead_count: u32,
}

impl TrackingSectorAcc {
    fn finalize(self, dt_sec: f64) -> TrackingDirectionalSectorStats {
        if self.frames == 0 {
            return TrackingDirectionalSectorStats::default();
        }
        let nf = self.frames as f64;
        let (velocity_gain_mean, lag_pct, lead_pct) = if self.gain_count > 0 {
            let ng = self.gain_count as f64;
            (
                (self.gain_sum / ng) as f32,
                (self.lag_count as f64 * 100.0 / ng) as f32,
                (self.lead_count as f64 * 100.0 / ng) as f32,
            )
        } else {
            (0.0, 0.0, 0.0)
        };
        TrackingDirectionalSectorStats {
            sample_frames: self.frames,
            duration_sec: (nf * dt_sec) as f32,
            time_on_target_pct: (self.on_target_frames as f64 * 100.0 / nf) as f32,
            velocity_gain_mean,
            rmse_deg: (self.err_sq_sum / nf).sqrt() as f32,
            avg_target_speed_deg_s: (self.target_speed_sum / nf) as f32,
            lag_pct,
            lead_pct,
        }
    }
}

/// 按目标在屏幕切平面上的瞬时运动方向（E/NE/N/NW/W/SW/S/SE）统计跟枪各向异性
fn compute_tracking_directional_8way(
    samples: &[TrackedSample],
    dt_sec: f64,
    vel_thresh: f64,
) -> TrackingDirectional8Way {
    let mut acc = [TrackingSectorAcc::default(); 8];

    for s in samples {
        let vt_sq =
            s.target_vx_deg_s * s.target_vx_deg_s + s.target_vy_deg_s * s.target_vy_deg_s;
        let vt_mag = vt_sq.sqrt();
        // 排除目标静止停顿帧，仅在有明确移动方向时划分扇区
        if vt_mag < 3.0 {
            continue;
        }

        let mut deg = s.target_vy_deg_s.atan2(s.target_vx_deg_s).to_degrees();
        if deg < 0.0 {
            deg += 360.0;
        }
        let idx = (((deg + 22.5) / 45.0).floor() as usize) % 8;
        let slot = &mut acc[idx];
        slot.frames = slot.frames.saturating_add(1);
        if s.on_target {
            slot.on_target_frames = slot.on_target_frames.saturating_add(1);
        }
        slot.err_sq_sum += s.ang_err_deg * s.ang_err_deg;
        slot.target_speed_sum += vt_mag;

        if vt_mag >= vel_thresh {
            let dot =
                s.player_vx_deg_s * s.target_vx_deg_s + s.player_vy_deg_s * s.target_vy_deg_s;
            if dot > 0.0 {
                let g = (dot / vt_sq).clamp(0.0, 3.0);
                slot.gain_count = slot.gain_count.saturating_add(1);
                slot.gain_sum += g;
                if g < 0.85 {
                    slot.lag_count = slot.lag_count.saturating_add(1);
                } else if g > 1.15 {
                    slot.lead_count = slot.lead_count.saturating_add(1);
                }
            }
        }
    }

    TrackingDirectional8Way {
        e: acc[0].finalize(dt_sec),
        ne: acc[1].finalize(dt_sec),
        n: acc[2].finalize(dt_sec),
        nw: acc[3].finalize(dt_sec),
        w: acc[4].finalize(dt_sec),
        sw: acc[5].finalize(dt_sec),
        s: acc[6].finalize(dt_sec),
        se: acc[7].finalize(dt_sec),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moving_frames(camera_speed: f32) -> Vec<WorldFrameSnapshot> {
        (0..400)
            .map(|i| {
                let t = i as f32 * 0.002;
                let mut f = WorldFrameSnapshot {
                    timestamp_ms: f64::from(i) * 2.0,
                    cam_pos: [0.0, camera_speed * t, 0.0],
                    active_bots_count: 1,
                    ..Default::default()
                };
                f.bots[0] = BotSnapshot {
                    actor_id: 1,
                    pos: [800.0, 200.0 * t, 0.0],
                    vel: [0.0, 200.0, 0.0],
                    radius: 20.0,
                    half_height: 20.0,
                    health: 100.0,
                    max_health: 100.0,
                    ..Default::default()
                };
                f.cam_rot[1] = target_pitch_yaw_deg(f.cam_pos, f.bots[0].pos).1 as f32;
                f
            })
            .collect()
    }

    #[test]
    fn centered_tracking_gain_is_invariant_to_camera_translation() {
        for speed in [0.0, 100.0, -100.0] {
            let frames = moving_frames(speed);
            let kin = crate::math::kinematics::compute_kinematics(&frames);
            let result = analyze_tracking(&frames, &kin);
            assert!(result.applicable);
            assert_eq!(result.time_on_target_pct, 100.0);
            assert!(
                (result.velocity_gain_mean - 1.0).abs() < 0.01,
                "camera={speed}, gain={}",
                result.velocity_gain_mean
            );
        }
        let frames = moving_frames(200.0);
        let kin = crate::math::kinematics::compute_kinematics(&frames);
        assert!(!analyze_tracking(&frames, &kin).applicable);
    }

    #[test]
    fn short_off_target_excursion_outside_local_window_breaks_streak() {
        let mut frames = moving_frames(0.0);
        for frame in &mut frames[190..210] {
            frame.cam_rot[1] += 30.0;
        }
        let kin = crate::math::kinematics::compute_kinematics(&frames);
        let result = analyze_tracking(&frames, &kin);
        assert_eq!(result.time_on_target_pct, 95.0);
        assert_eq!(result.max_on_target_streak_ms, 380.0);
    }

    fn mk_sample(t_ms: f64, actor_id: u64, on_target: bool) -> TrackedSample {
        TrackedSample {
            t_ms,
            actor_id,
            u_norm: 0.0,
            v_norm: 0.0,
            target_vx_deg_s: 0.0,
            target_vy_deg_s: 0.0,
            player_vx_deg_s: 0.0,
            player_vy_deg_s: 0.0,
            ang_err_deg: 0.0,
            on_target,
            local: true,
        }
    }

    #[test]
    fn reacquisition_needs_three_frames_on_the_same_target() {
        let mut samples: Vec<_> = (0..25)
            .map(|i| mk_sample(2.0 * i as f64, 1, i < 2 || i == 4 || i >= 12))
            .collect();
        let result = analyze_tracking_segments(&samples, 2.0);
        assert_eq!(result.reacquisition_count, 1);
        assert_eq!(result.avg_reacquisition_ms, 20.0);
        for s in &mut samples[10..] {
            s.actor_id = 2;
        }
        assert_eq!(
            analyze_tracking_segments(&samples, 2.0).reacquisition_count,
            0
        );
    }

    #[test]
    fn test_compute_max_on_target_streak_ms() {
        // 全部脱靶应返回 0.0
        let none_hit = vec![mk_sample(0.0, 1, false), mk_sample(2.0, 1, false)];
        assert_eq!(compute_max_on_target_streak_ms(&none_hit, 2.0), 0.0);

        // 两段连续在靶（中间脱靶断开），取较长段：1000..=1498 + 2 = 500ms
        let mut split = Vec::new();
        for i in 0..50 {
            split.push(mk_sample(i as f64 * 2.0, 1, true));
        }
        split.push(mk_sample(100.0, 1, false));
        for i in 0..250 {
            split.push(mk_sample(1000.0 + i as f64 * 2.0, 1, true));
        }
        let s1 = compute_max_on_target_streak_ms(&split, 2.0);
        assert!((s1 - 500.0).abs() < 1e-3, "期望 500ms，实际 {}", s1);

        // 目标切换（actor_id 变化）与超过 100ms 断档均应打断连续段
        let broken = vec![
            mk_sample(0.0, 1, true),
            mk_sample(20.0, 1, true),
            mk_sample(40.0, 2, true),  // 切换目标
            mk_sample(60.0, 2, true),
            mk_sample(200.0, 2, true), // >100ms 断档
            mk_sample(220.0, 2, true),
        ];
        let s2 = compute_max_on_target_streak_ms(&broken, 2.0);
        assert!((s2 - 22.0).abs() < 1e-3, "期望 22ms，实际 {}", s2);
    }
}

#[cfg(test)]
mod reversal_tests {
    use super::*;
    #[test]
    fn guessed_turns_are_excluded_from_reaction_mean() {
        let samples: Vec<_> = (0..500)
            .map(|i| {
                let dir = |a, b| if i >= a && i < b { -6.0 } else { 6.0 };
                TrackedSample {
                    t_ms: i as f64 * 2.0,
                    actor_id: 1,
                    u_norm: 0.0,
                    v_norm: 0.0,
                    target_vx_deg_s: dir(100, 300),
                    player_vx_deg_s: dir(85, 350),
                    target_vy_deg_s: 0.0,
                    player_vy_deg_s: 0.0,
                    ang_err_deg: 0.0,
                    on_target: true,
                    local: true,
                }
            })
            .collect();
        let result = analyze_tracking_segments(&samples, 2.0);
        assert_eq!(result.reversal_count, 2);
        assert_eq!(result.anticipation_reversal_pct, 50.0);
        assert_eq!(result.reversal_reaction_latency_ms_avg, 100.0);
    }
}
