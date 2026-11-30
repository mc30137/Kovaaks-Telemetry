use crate::analytics::heatmap::{
    build_uv_density_grid, DEFAULT_DENSITY_GRID_EXTENT_R, DEFAULT_DENSITY_GRID_SIZE,
};
use crate::math::kinematics::KinematicsSeries;
use crate::math::projection_3d::{
    active_bots, project_aim_onto_bot, sightline_angle_deg, target_pitch_yaw_deg, to_f64_3,
    vec3_dot, vec3_norm, wrap_angle_deg, ViewAlignedPlane,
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

/// 在区间内寻找目标与玩家的主轴（水平优先）角速度过零点，计算变向反应延迟 (ms)
fn compute_reversal_latencies_ms(samples: &[TrackedSample]) -> Vec<f64> {
    if samples.len() < 10 {
        return Vec::new();
    }

    // 选择能量更大的主轴（水平 vs 垂直）
    let mut sum_x2 = 0.0_f64;
    let mut sum_y2 = 0.0_f64;
    for s in samples {
        sum_x2 += s.target_vx_deg_s * s.target_vx_deg_s;
        sum_y2 += s.target_vy_deg_s * s.target_vy_deg_s;
    }
    let use_horizontal = sum_x2 >= sum_y2;

    let get_t_vel = |s: &TrackedSample| -> f64 {
        if use_horizontal {
            s.target_vx_deg_s
        } else {
            s.target_vy_deg_s
        }
    };
    let get_p_vel = |s: &TrackedSample| -> f64 {
        if use_horizontal {
            s.player_vx_deg_s
        } else {
            s.player_vy_deg_s
        }
    };

    // 1. 提取目标速度变向时刻 (t_rev_ms, sign_dir: +1 表示由负转正，-1 表示由正转负)
    let mut target_reversals: Vec<(usize, f64, i8)> = Vec::new();
    let mut last_rev_t = f64::NEG_INFINITY;

    for i in 1..samples.len() {
        if samples[i].actor_id != samples[i - 1].actor_id {
            continue;
        }
        let v0 = get_t_vel(&samples[i - 1]);
        let v1 = get_t_vel(&samples[i]);

        let dir: i8 = if v0 > 0.0 && v1 <= 0.0 {
            -1
        } else if v0 < 0.0 && v1 >= 0.0 {
            1
        } else {
            0
        };
        if dir == 0 {
            continue;
        }

        // 线性插值精确过零时刻
        let denom = (v0 - v1).abs();
        let frac = if denom > 1e-9 {
            (v0.abs() / denom).clamp(0.0, 1.0)
        } else {
            0.5
        };
        let t_rev = samples[i - 1].t_ms + frac * (samples[i].t_ms - samples[i - 1].t_ms);

        // 最小变向间隔防抖 150ms
        if t_rev - last_rev_t < 150.0 {
            continue;
        }

        // 确认变向前/后 200ms 窗口内目标具备足够角速度幅值（排除静止噪声）
        let pre_start = i.saturating_sub(100);
        let post_end = (i + 100).min(samples.len());
        let pre_peak = samples[pre_start..i]
            .iter()
            .map(|s| get_t_vel(s).abs())
            .fold(0.0_f64, f64::max);
        let post_peak = samples[i..post_end]
            .iter()
            .map(|s| get_t_vel(s).abs())
            .fold(0.0_f64, f64::max);

        if pre_peak >= 2.0 && post_peak >= 2.0 {
            target_reversals.push((i, t_rev, dir));
            last_rev_t = t_rev;
        }
    }

    // 2. 为每次目标变向向后匹配 20ms ~ 600ms 内的首个同向玩家角速度过零时刻
    let mut latencies = Vec::new();
    for (idx_start, t_rev_target, dir) in target_reversals {
        let actor_id = samples[idx_start].actor_id;
        for j in (idx_start + 1)..samples.len() {
            if samples[j].actor_id != actor_id {
                break;
            }
            if samples[j].t_ms - t_rev_target > 600.0 {
                break;
            }
            let pv0 = get_p_vel(&samples[j - 1]);
            let pv1 = get_p_vel(&samples[j]);

            let matched = (dir < 0 && pv0 > 0.0 && pv1 <= 0.0)
                || (dir > 0 && pv0 < 0.0 && pv1 >= 0.0);
            if matched {
                let denom = (pv0 - pv1).abs();
                let frac = if denom > 1e-9 {
                    (pv0.abs() / denom).clamp(0.0, 1.0)
                } else {
                    0.5
                };
                let t_rev_player =
                    samples[j - 1].t_ms + frac * (samples[j].t_ms - samples[j - 1].t_ms);
                let lat = t_rev_player - t_rev_target;
                if (20.0..=600.0).contains(&lat) {
                    latencies.push(lat);
                }
                break;
            }
        }
    }

    latencies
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
            let v_right = vec3_dot(vel_world, plane.right);
            let v_up = vec3_dot(vel_world, plane.up);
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
        }
        // 25° 门限仅限制局部跟靶动力学样本，不影响整局在靶率分母
        if best_ang > 25.0 {
            continue;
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
            on_target: proj.r_norm <= 1.0,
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
    let latencies = compute_reversal_latencies_ms(&samples);
    let reversal_reaction_latency_ms_avg = if !latencies.is_empty() {
        (latencies.iter().sum::<f64>() / latencies.len() as f64) as f32
    } else {
        0.0
    };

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

    // 3. 稳态 RMSE、在靶时间占比与最长连续不脱靶时长
    let n = samples.len().max(1) as f64;
    let rmse_sq_sum: f64 = samples.iter().map(|s| s.ang_err_deg * s.ang_err_deg).sum();
    let steady_state_rmse_deg = (rmse_sq_sum / n).sqrt() as f32;
    let time_on_target_pct = if observed_ms > 0.0 {
        (100.0 * on_target_ms / observed_ms) as f32
    } else {
        0.0
    };
    let max_on_target_streak_ms = compute_max_on_target_streak_ms(&samples, nominal_ms);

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
            reversal_reaction_latency_ms_avg,
            steady_state_rmse_deg,
            time_on_target_pct,
            max_on_target_streak_ms,
            directional_8way,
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
        }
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
