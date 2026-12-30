use crate::analytics::heatmap::{
    build_uv_density_grid, DEFAULT_DENSITY_GRID_EXTENT_R, DEFAULT_DENSITY_GRID_SIZE,
};
use crate::math::kinematics::{continuous_interval_ms, KinematicsSeries};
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
    frame_idx: usize,
    target_pos: [f32; 3],
    break_before: bool,
    dt_ms: f64,
    t_ms: f64,
    actor_id: u64,
    u_norm: f32,
    v_norm: f32,
    height_over_radius: f64,
    target_vx_deg_s: f64,
    target_vy_deg_s: f64,
    player_vx_deg_s: f64,
    player_vy_deg_s: f64,
    ang_err_deg: f64,
    on_target: bool,
    local: bool,
}

/// 目标达到测量门槛时，准星静止、正交或者反向移动都构成已观测的零同向增益。
/// “增益不足”描述速度而非相位延迟；低速和非有限样本保持缺测。
fn qualified_velocity_gain(s: &TrackedSample, min_speed: f64) -> Option<f64> {
    let speed_sq = s.target_vx_deg_s.powi(2) + s.target_vy_deg_s.powi(2);
    if !speed_sq.is_finite() || speed_sq < min_speed * min_speed {
        return None;
    }
    let dot = s.player_vx_deg_s * s.target_vx_deg_s + s.player_vy_deg_s * s.target_vy_deg_s;
    dot.is_finite().then(|| (dot / speed_sq).clamp(0.0, 3.0))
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
    let players = crossings(samples, |s| s.player_vx_deg_s, 1.0);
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

fn collect_target_turn_times(segment: &[TrackedSample]) -> Vec<f64> {
    let mut turns: Vec<f64> = crossings(segment, |s| s.target_vx_deg_s, 2.0)
        .into_iter()
        .chain(crossings(segment, |s| s.target_vy_deg_s, 2.0))
        .map(|(t, _)| t)
        .collect();
    // 补充约 100ms 跨度内单位速度向量转向超过 45°（点积 < 0.7）的拐点
    let mut left = 0_usize;
    for right in 1..segment.len() {
        while left < right && segment[right].t_ms - segment[left].t_ms > 120.0 {
            left += 1;
        }
        if segment[right].t_ms - segment[left].t_ms < 80.0 {
            continue;
        }
        let s0 = &segment[left];
        let s1 = &segment[right];
        let v0 = s0.target_vx_deg_s.hypot(s0.target_vy_deg_s);
        let v1 = s1.target_vx_deg_s.hypot(s1.target_vy_deg_s);
        if v0 >= 5.0 && v1 >= 5.0 {
            let dot = (s0.target_vx_deg_s * s1.target_vx_deg_s
                + s0.target_vy_deg_s * s1.target_vy_deg_s)
                / (v0 * v1);
            if dot < 0.7 {
                turns.push(0.5 * (s0.t_ms + s1.t_ms));
            }
        }
    }
    turns.sort_by(|a, b| a.total_cmp(b));
    turns
}

fn in_turn_guard_window(turns: &[f64], t_ms: f64) -> bool {
    let idx = turns.partition_point(|&turn| turn < t_ms - 320.0);
    for &turn in &turns[idx..] {
        if turn > t_ms + 120.0 {
            break;
        }
        if t_ms >= turn - 120.0 && t_ms <= turn + 320.0 {
            return true;
        }
    }
    false
}

/// 在目标同向稳定移动子段内统计：额外反向（疑似提前反拉）、中心穿越拉锯与垂直偏移。
fn analyze_steady_tracking_habits(
    segment: &[TrackedSample],
    out: &mut TrackingAnalysis,
    steady_ms_acc: &mut f64,
    cross_sq_sum: &mut f64,
    cross_ms_acc: &mut f64,
) {
    if segment.is_empty() {
        return;
    }
    let turns = collect_target_turn_times(segment);
    let seg_start_t = segment[0].t_ms;
    let is_steady: Vec<bool> = segment
        .iter()
        .map(|s| {
            let t_speed = s.target_vx_deg_s.hypot(s.target_vy_deg_s);
            s.local
                && s.t_ms - seg_start_t >= 200.0
                && t_speed >= 5.0
                && !in_turn_guard_window(&turns, s.t_ms)
        })
        .collect();

    let next_turn_after = |t_ms: f64| -> f64 {
        let idx = turns.partition_point(|&turn| turn <= t_ms);
        turns.get(idx).copied().unwrap_or(f64::INFINITY)
    };

    let mut last_event_end_t = f64::NEG_INFINITY;
    let mut r_start = 0_usize;
    while r_start < segment.len() {
        if !is_steady[r_start] {
            r_start += 1;
            continue;
        }
        let mut r_end = r_start + 1;
        while r_end < segment.len() && is_steady[r_end] {
            r_end += 1;
        }
        let run = &segment[r_start..r_end];
        let run_dur = run.last().unwrap().t_ms - run[0].t_ms + run.last().unwrap().dt_ms;
        if run_dur >= 350.0 {
            *steady_ms_acc += run_dur;

            let mut along_pos = Vec::with_capacity(run.len());
            let mut along_p_vel = Vec::with_capacity(run.len());
            let mut cross_side = 0_i8;

            for s in run {
                let speed = s.target_vx_deg_s.hypot(s.target_vy_deg_s).max(1e-6);
                let dx = s.target_vx_deg_s / speed;
                let dy = s.target_vy_deg_s / speed;
                let u = f64::from(s.u_norm);
                // 与角速度投影使用同一坐标度量：两轴均以水平靶半径为单位。
                let v = f64::from(s.v_norm) * s.height_over_radius;
                let ap = u * dx + v * dy;
                let cp = -u * dy + v * dx;
                let apv = s.player_vx_deg_s * dx + s.player_vy_deg_s * dy;
                along_pos.push(ap);
                along_p_vel.push(apv);

                if u.hypot(v) <= 3.0 {
                    *cross_sq_sum += cp * cp * s.dt_ms;
                    *cross_ms_acc += s.dt_ms;
                }

                // 前后拉锯（中心穿越）：±0.25R 滞回状态机
                if ap <= -0.25 {
                    if cross_side == 1 {
                        out.steady_center_crossings += 1;
                    }
                    cross_side = -1;
                } else if ap >= 0.25 {
                    if cross_side == -1 {
                        out.steady_center_crossings += 1;
                    }
                    cross_side = 1;
                }
            }

            // 稳定期额外反向（Unprompted Reversals）
            let mut k = 0_usize;
            while k < run.len() {
                if along_p_vel[k] >= -3.0 {
                    k += 1;
                    continue;
                }
                let a = k;
                let mut b = k;
                let mut j = k + 1;
                while j < run.len() {
                    if along_p_vel[j] < -3.0 {
                        b = j;
                        j += 1;
                    } else if j + 1 < run.len()
                        && run[j].dt_ms < 16.0
                        && along_p_vel[j + 1] < -3.0
                    {
                        b = j + 1;
                        j += 2;
                    } else {
                        break;
                    }
                }
                k = b + 1;

                // 冷却防重复
                if run[a].t_ms - last_event_end_t < 250.0 {
                    continue;
                }
                // 门禁 1：持续时长 >= 20ms 且反向累计角位移 >= 0.25°
                let rev_dur = run[b].t_ms - run[a].t_ms;
                let rev_deg: f64 = (a..=b)
                    .map(|idx| (-along_p_vel[idx]).max(0.0) * run[idx].dt_ms * 1e-3)
                    .sum();
                if rev_dur < 20.0 || rev_deg < 0.25 {
                    continue;
                }
                // 门禁 2：原本基本在跟（a 前 80ms 内曾 <= 1.5R，且 a 本身 <= 2.0R）
                let r_at_a = f64::from(run[a].u_norm).hypot(f64::from(run[a].v_norm));
                if r_at_a > 2.0 {
                    continue;
                }
                let had_close_before = (0..=a).rev().take_while(|&idx| run[a].t_ms - run[idx].t_ms <= 80.0).any(|idx| {
                    f64::from(run[idx].u_norm).hypot(f64::from(run[idx].v_norm)) <= 1.5
                });
                if !had_close_before {
                    continue;
                }
                // 门禁 3：排除“冲过头后合理回拉”，必须确实导致落后加剧
                let start_along = along_pos[a];
                let mut min_along = along_pos[a];
                for (idx, &ap) in along_pos.iter().enumerate().skip(a) {
                    if idx > b && run[idx].t_ms - run[b].t_ms > 20.0 {
                        break;
                    }
                    min_along = min_along.min(ap);
                }
                if start_along > 0.35 && min_along >= -0.35 {
                    continue;
                }
                let worsened = (min_along < -0.35 && min_along < start_along - 0.15)
                    || (min_along < 0.0 && min_along.abs() > start_along.abs() + 0.15);
                if !worsened {
                    continue;
                }
                // 门禁 4：b 后 600ms 内（且在下一真实目标变向之前）重新出现正向追回 >= 20ms
                let seg_a = r_start + a;
                let seg_b = r_start + b;
                let t_end = segment[seg_b].t_ms;
                let t_limit = (t_end + 600.0).min(next_turn_after(t_end));
                let mut recovered = false;
                let mut rec_start = None;
                for s in &segment[(seg_b + 1)..] {
                    if s.t_ms > t_limit {
                        break;
                    }
                    let speed = s.target_vx_deg_s.hypot(s.target_vy_deg_s).max(1e-6);
                    let dx = s.target_vx_deg_s / speed;
                    let dy = s.target_vy_deg_s / speed;
                    let apv = s.player_vx_deg_s * dx + s.player_vy_deg_s * dy;
                    if apv > 3.0 {
                        let st = *rec_start.get_or_insert(s.t_ms);
                        if s.t_ms - st >= 20.0 {
                            recovered = true;
                            break;
                        }
                    } else {
                        rec_start = None;
                    }
                }
                if !recovered {
                    continue;
                }

                // 统计从 a 起直到脱离后再连续 3 帧 on_target（上限 b 后 600ms）内的脱靶时长
                let mut off_ms = 0.0;
                let mut on_streak = 0_u32;
                let mut saw_off = false;
                let off_limit = t_limit;
                for s in &segment[seg_a..] {
                    if s.t_ms > off_limit {
                        break;
                    }
                    if s.on_target {
                        if saw_off {
                            on_streak += 1;
                            if on_streak >= 3 {
                                break;
                            }
                        } else if s.t_ms > t_end {
                            break;
                        }
                    } else {
                        saw_off = true;
                        on_streak = 0;
                        off_ms += s.dt_ms;
                    }
                }
                out.unprompted_reversal_count += 1;
                out.unprompted_reversal_off_target_ms += off_ms as f32;
                if out.unprompted_reversal_timestamps_ms.len() < 5 {
                    // 与完整回放共享源帧时钟，晚出靶时也不能把第一个有效目标当作零点。
                    out.unprompted_reversal_timestamps_ms
                        .push(segment[seg_a].t_ms.max(0.0) as f32);
                }
                last_event_end_t = t_end;
            }
        }
        r_start = r_end;
    }
}

fn analyze_tracking_segments(samples: &[TrackedSample], nominal_ms: f64) -> TrackingAnalysis {
    let mut out = TrackingAnalysis { exits_by_position: true, ..Default::default() };
    let mut steady_ms_acc = 0.0_f64;
    let mut cross_sq_sum = 0.0_f64;
    let mut cross_ms_acc = 0.0_f64;
    let mut i = 0;
    while i < samples.len() {
        let start = i;
        i += 1;
        while i < samples.len()
            && !samples[i].break_before
            && samples[i].actor_id == samples[start].actor_id
            && samples[i].t_ms - samples[i - 1].t_ms <= 5.0 * nominal_ms
            && vec3_norm(vec3_sub(
                to_f64_3(samples[i].target_pos),
                to_f64_3(samples[i - 1].target_pos),
            )) <= 200.0
        {
            i += 1;
        }
        let segment = &samples[start..i];
        let (early, reactive) = compute_reversal_stats(segment);
        out.reactive_count += reactive.len() as u32;
        out.reversal_count += early + reactive.len() as u32;
        out.reversal_reaction_latency_ms_avg += reactive.iter().sum::<f64>() as f32;
        let mut exit: Option<(f64, f64)> = None;
        let mut last_reacq: Option<(f64, f64)> = None;
        let mut streak = 0;
        let mut first_on = 0.0;
        for pair in segment.windows(2) {
            let (p, s) = (&pair[0], &pair[1]);
            if !s.on_target {
                if p.on_target {
                    // 一次确认回靶只能与紧接着的第一次滑出配对。
                    let prior_reacq = last_reacq.take();
                    let speed = s.target_vx_deg_s.hypot(s.target_vy_deg_s);
                    let mut exit_side = 0.0;
                    if speed > 2.0 {
                        let (dx, dy) = (s.target_vx_deg_s / speed, s.target_vy_deg_s / speed);
                        let along_pos = f64::from(s.u_norm) * dx + f64::from(s.v_norm) * s.height_over_radius * dy;
                        out.exit_count += 1;
                        exit_side = if along_pos > 0.0 {
                            out.leading_exit_pct += 1.0;
                            1.0
                        } else {
                            -1.0
                        };
                        if let Some((reacq_t, prev_side)) = prior_reacq {
                            if s.t_ms - reacq_t <= 350.0 && exit_side * prev_side < 0.0 {
                                out.recovery_overshoot_count += 1;
                            }
                        }
                    }
                    exit.get_or_insert((s.t_ms, exit_side));
                }
                streak = 0;
            } else if let Some((t, exit_side)) = exit {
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
                        last_reacq = (exit_side != 0.0).then_some((first_on, exit_side));
                        out.directional_reacquisition_count += u32::from(exit_side != 0.0);
                    }
                    exit = None;
                }
            }
        }
        analyze_steady_tracking_habits(
            segment,
            &mut out,
            &mut steady_ms_acc,
            &mut cross_sq_sum,
            &mut cross_ms_acc,
        );
    }
    out.anticipation_reversal_pct =
        100.0 * (out.reversal_count - out.reactive_count) as f32 / out.reversal_count.max(1) as f32;
    out.reversal_reaction_latency_ms_avg /= out.reactive_count.max(1) as f32;
    out.leading_exit_pct *= 100.0 / out.exit_count.max(1) as f32;
    if out.exit_count > 0 {
        out.lagging_exit_pct = 100.0 - out.leading_exit_pct;
    }
    out.avg_reacquisition_ms /= out.reacquisition_count.max(1) as f32;
    out.steady_tracking_sec = (steady_ms_acc / 1000.0) as f32;
    out.cross_track_observed_sec = (cross_ms_acc / 1000.0) as f32;
    out.cross_track_rmse_r = if cross_ms_acc > 0.0 {
        (cross_sq_sum / cross_ms_acc).sqrt() as f32
    } else {
        0.0
    };
    out
}

/// 世界速度必须减去相机平移速度后才能投影到视线切平面。用一小段连续采样做
/// 中心差分（500 Hz 时最多 16 ms），降低连续读取同一画面造成的跳变；不跨采集缺口。
fn camera_velocity(frames: &[WorldFrameSnapshot], i: usize, nominal_ms: f64) -> [f64; 3] {
    let continuous = |a: usize, b: usize| {
        continuous_interval_ms(&frames[a], &frames[b], nominal_ms).is_some()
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

fn angular_velocity((p0, y0): (f64, f64), (p1, y1): (f64, f64), dt: f64) -> (f64, f64) {
    let cp = ((p0 + p1) * 0.5).to_radians().cos();
    (wrap_angle_deg(y1 - y0) * cp / dt, (p1 - p0) / dt)
}

/// 同一渲染画面可能被读到多次。若逐帧对阶梯求导再只取正向样本，
/// 平台被丢弃、跳变被放大。仅当相机与目标均重复时，按同一画面更新间隔
/// 计算准星与目标两者的角速度，不改变单独静止瞄准或正常连续采样的定义。
fn resolve_held_velocities(frames: &[WorldFrameSnapshot], samples: &mut [TrackedSample]) {
    let mut start = 0;
    while start < samples.len() {
        let first = &samples[start];
        let a = &frames[first.frame_idx];
        let mut end = start + 1;
        while end < samples.len() {
            let next = &samples[end];
            let b = &frames[next.frame_idx];
            if next.break_before || next.actor_id != first.actor_id
                || b.cam_rot != a.cam_rot || b.cam_pos != a.cam_pos
                || next.target_pos != first.target_pos
            {
                break;
            }
            end += 1;
        }
        // 超过 50 ms 的不变画面按停顿处理，不能把停顿后的起步均摊到整段。
        if end - start > 1 && samples[end - 1].t_ms - first.t_ms < 50. {
            let mut aim = (0., 0.);
            // 保留最后一次读到的世界速度，而非平台首帧上被压缩的差分尖峰。
            let last = &samples[end - 1];
            let mut target = (last.target_vx_deg_s, last.target_vy_deg_s);
            if let Some(next) = samples.get(end).filter(|s| {
                !s.break_before && s.actor_id == first.actor_id && s.t_ms - first.t_ms <= 50.
            }) {
                let b = &frames[next.frame_idx];
                let dt = (next.t_ms - first.t_ms) * 1e-3;
                // 极小的正毫秒差换算为秒后可能下溢。无有效差分时保留原观测。
                if dt <= 0.0 {
                    start = end;
                    continue;
                }
                let rotation = |f: &WorldFrameSnapshot| (f64::from(f.cam_rot[0]), f64::from(f.cam_rot[1]));
                if a.cam_pos != b.cam_pos || first.target_pos != next.target_pos {
                    aim = angular_velocity(rotation(a), rotation(b), dt);
                    target = angular_velocity(
                        target_pitch_yaw_deg(a.cam_pos, first.target_pos),
                        target_pitch_yaw_deg(b.cam_pos, next.target_pos),
                        dt,
                    );
                    if !(target.0.hypot(target.1) as f32).is_finite()
                        || !(aim.0.hypot(aim.1) as f32).is_finite()
                    {
                        start = end;
                        continue;
                    }
                }
            }
            for s in &mut samples[start..end] {
                (s.target_vx_deg_s, s.target_vy_deg_s) = target;
                (s.player_vx_deg_s, s.player_vy_deg_s) = aim;
            }
        }
        start = end;
    }
}

/// 跟靶分析（同时产出 2D 靶面停留密度网格）：速度增益、变向反应延迟、稳态 RMSE、在靶率与八方向各向异性
pub fn analyze_tracking_with_heatmap(
    frames: &[WorldFrameSnapshot],
    kin: &KinematicsSeries,
) -> (TrackingAnalysis, Option<TrackingHeatmapGrid>) {
    let nominal_ms = kin.dt_sec * 1000.0;
    if frames.len() < 10
        || kin.yaw_eff_vel_deg_s.len() < frames.len()
        || kin.pitch_vel_deg_s.len() < frames.len()
        || !(nominal_ms as f32).is_finite()
        || nominal_ms <= 0.0
    {
        return (TrackingAnalysis::default(), None);
    }

    let mut samples: Vec<TrackedSample> = Vec::with_capacity(frames.len());
    let mut observed_ms = 0.0;
    let mut core_ms = 0.0;
    let mut on_target_ms = 0.0;

    for i in 0..frames.len() {
        let bots = active_bots(&frames[i]);
        if bots.is_empty() || !frames[i].timestamp_ms.is_finite() {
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
        } else if i > 0 && continuous_interval_ms(&frames[i - 1], &frames[i], nominal_ms).is_some() {
            if let Some(prev_bot) = active_bots(&frames[i - 1])
                .iter()
                .find(|b| b.actor_id == bot.actor_id)
            {
                let dt = ((frames[i].timestamp_ms - frames[i - 1].timestamp_ms) * 1e-3).max(1e-6);
                angular_velocity(
                    target_pitch_yaw_deg(frames[i - 1].cam_pos, prev_bot.pos),
                    target_pitch_yaw_deg(frames[i].cam_pos, bot.pos),
                    dt,
                )
            } else {
                (0.0, 0.0)
            }
        } else {
            (0.0, 0.0)
        };

        // 非有限速度或无法以 f32 表示的角速度不能参与方向统计和增益门限。
        if !(target_vx.hypot(target_vy) as f32).is_finite()
            || !kin.yaw_eff_vel_deg_s[i].is_finite()
            || !kin.pitch_vel_deg_s[i].is_finite()
        {
            continue;
        }
        // 按每帧自身观测时间步长累计整局可观测时长；采样断档期间不计入瞄准证据
        let dt = frames
            .get(i + 1)
            .and_then(|f| continuous_interval_ms(&frames[i], f, nominal_ms))
            .unwrap_or(nominal_ms);
        let Some(proj) = project_aim_onto_bot(frames[i].cam_pos, frames[i].cam_rot, bot) else {
            continue;
        };
        observed_ms += dt;
        if proj.r_norm <= 1.0 && best_ang < 90.0 {
            on_target_ms += dt;
            if proj.r_norm <= 0.65 {
                core_ms += dt;
            }
        }

        let break_before = samples.last().is_none_or(|prev| {
            prev.frame_idx + 1 != i
                || continuous_interval_ms(&frames[prev.frame_idx], &frames[i], nominal_ms).is_none()
        });
        samples.push(TrackedSample {
            frame_idx: i,
            target_pos: bot.pos,
            break_before,
            dt_ms: dt,
            t_ms: frames[i].timestamp_ms,
            actor_id: bot.actor_id,
            u_norm: proj.u_norm,
            v_norm: proj.v_norm,
            height_over_radius: f64::from(proj.target_half_height_cm) / f64::from(proj.target_radius_cm).max(1e-3),
            target_vx_deg_s: target_vx,
            target_vy_deg_s: target_vy,
            player_vx_deg_s: kin.yaw_eff_vel_deg_s[i],
            player_vy_deg_s: kin.pitch_vel_deg_s[i],
            ang_err_deg: best_ang,
            local: best_ang <= 25.0,
            on_target: proj.r_norm <= 1.0 && best_ang < 90.0,
        });
    }

    // 判定场景是否适用跟靶分析：存在至少 300ms 以上的移动目标跟踪帧
    resolve_held_velocities(frames, &mut samples);
    let moving_duration_ms: f64 = samples.iter()
        .filter(|s| s.target_vx_deg_s.hypot(s.target_vy_deg_s) >= 3.)
        .map(|s| s.dt_ms)
        .sum();
    let applicable = moving_duration_ms >= 300.0 && (observed_ms as f32).is_finite();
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
    let max_on_target_streak_ms = compute_max_on_target_streak_ms(&samples);
    // 25° 门限仅限制局部动力学样本；先处理脱靶帧，避免拼接两段在靶时间。
    samples.retain(|s| s.local);

    // 2. 目标角速度足够时计算同向投影增益；不丢弃其中的真实零值。
    let max_t_speed = samples
        .iter()
        .map(|s| (s.target_vx_deg_s * s.target_vx_deg_s + s.target_vy_deg_s * s.target_vy_deg_s).sqrt())
        .fold(0.0_f64, f64::max);
    let vel_thresh = (0.25 * max_t_speed).max(5.0);

    let mut gains: Vec<_> = samples
        .iter()
        .filter_map(|s| qualified_velocity_gain(s, vel_thresh))
        .collect();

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

/// 累计同一目标的可观测时长，遇到缺靶、采样断档或显式脱靶即断开。
fn compute_max_on_target_streak_ms(samples: &[TrackedSample]) -> f32 {
    let mut streak = 0.;
    let mut best = 0.0_f64;
    let mut actor_id = None;
    for s in samples {
        if s.break_before || actor_id != Some(s.actor_id) || !s.on_target {
            streak = 0.;
        }
        if s.on_target {
            streak += s.dt_ms;
            best = best.max(streak);
        }
        actor_id = Some(s.actor_id);
    }
    best as f32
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

        if let Some(g) = qualified_velocity_gain(s, vel_thresh) {
            slot.gain_count = slot.gain_count.saturating_add(1);
            slot.gain_sum += g;
            if g < 0.85 {
                slot.lag_count = slot.lag_count.saturating_add(1);
            } else if g > 1.15 {
                slot.lead_count = slot.lead_count.saturating_add(1);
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
    fn observation_gaps_split_streaks_and_do_not_generate_velocity_spikes() {
        for remove in [true, false] {
            let mut frames = moving_frames(0.);
            if remove {
                frames.drain(190..210);
            } else {
                for f in &mut frames[190..210] {
                    f.active_bots_count = 0;
                }
            }
            let kin = crate::math::kinematics::compute_kinematics(&frames);
            let result = analyze_tracking(&frames, &kin);
            assert_eq!(result.observed_ms, 760.);
            assert_eq!(result.max_on_target_streak_ms, 380.);
            assert!(kin.angular_speed_deg_s.iter().all(|&s| s < 15.));
        }
    }

    #[test]
    fn flagged_and_single_frame_gaps_also_split_streaks() {
        for flagged in [false, true] {
            let mut frames = moving_frames(0.);
            if flagged {
                frames[200].capture_gap = true;
            } else {
                frames[200].active_bots_count = 0;
            }
            let kin = crate::math::kinematics::compute_kinematics(&frames);
            let result = analyze_tracking(&frames, &kin);
            assert_eq!(result.max_on_target_streak_ms, 400.);
        }
    }

    #[test]
    fn tracking_error_uses_sightline_angle_at_elevation() {
        let mut frames = moving_frames(0.);
        for f in &mut frames {
            f.bots[0].pos[2] = f.bots[0].pos[0].hypot(f.bots[0].pos[1]) * 3_f32.sqrt();
            f.cam_rot[0] = 60.;
            f.cam_rot[1] += 2.;
        }
        let kin = crate::math::kinematics::compute_kinematics(&frames);
        let result = analyze_tracking(&frames, &kin);
        assert!((result.steady_state_rmse_deg - 1.).abs() < 0.01);
        assert!((result.directional_8way.unwrap().e.rmse_deg - 1.).abs() < 0.01);
    }

    #[test]
    fn repeated_reads_of_a_render_frame_do_not_inflate_gain() {
        for (speed, use_world) in [(0., true), (100., true), (-100., false)] {
            for hold in [1, 4, 8, 10] {
                let mut frames = moving_frames(speed);
                for i in 0..frames.len() {
                    let original = frames[i / hold * hold];
                    frames[i].bots = original.bots;
                    frames[i].cam_pos = original.cam_pos;
                    frames[i].cam_rot = original.cam_rot;
                    if !use_world {
                        frames[i].bots[0].vel = [0.; 3];
                    }
                }
                let kin = crate::math::kinematics::compute_kinematics(&frames);
                let result = analyze_tracking(&frames, &kin);
                assert!((result.velocity_gain_mean - 1.).abs() < 0.05, "hold={hold}, speed={speed}");
            }
        }
    }

    #[test]
    fn measured_zero_and_half_run_without_pursuit_are_not_discarded() {
        for (stops_at, expected) in [(0, 0.), (200, 0.5), (400, 1.)] {
            let mut frames = moving_frames(0.);
            if stops_at < frames.len() {
                let yaw = frames[stops_at].cam_rot[1];
                for f in &mut frames[stops_at..] {
                    f.cam_rot[1] = yaw;
                }
            }
            let kin = crate::math::kinematics::compute_kinematics(&frames);
            let result = analyze_tracking(&frames, &kin);
            assert!(result.applicable);
            assert!((result.velocity_gain_mean - expected).abs() < 0.02);
            let quartiles = result.velocity_gain_p25_p75.unwrap();
            let east = result.directional_8way.unwrap().e;
            assert!((east.lag_pct - 100. * (1. - expected)).abs() < 2.);
            if stops_at == 0 {
                assert_eq!(quartiles, [0., 0.]);
            }
        }
    }

    #[test]
    fn slow_tracking_has_coverage_but_no_gain_estimate() {
        let frames = moving_frames(145.);
        let kin = crate::math::kinematics::compute_kinematics(&frames);
        let result = analyze_tracking(&frames, &kin);
        assert!(result.applicable);
        assert_eq!(result.time_on_target_pct, 100.);
        assert_eq!(result.velocity_gain_p25_p75, None);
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
            frame_idx: 0,
            target_pos: [0.; 3],
            break_before: false,
            dt_ms: 2.,
            t_ms,
            actor_id,
            u_norm: 0.0,
            v_norm: 0.0,
            height_over_radius: 1.0,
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
        assert_eq!(compute_max_on_target_streak_ms(&none_hit), 0.0);

        // 两段连续在靶（中间脱靶断开），取较长段：1000..=1498 + 2 = 500ms
        let mut split = Vec::new();
        for i in 0..50 {
            split.push(mk_sample(i as f64 * 2.0, 1, true));
        }
        split.push(mk_sample(100.0, 1, false));
        for i in 0..250 {
            split.push(mk_sample(1000.0 + i as f64 * 2.0, 1, true));
        }
        let s1 = compute_max_on_target_streak_ms(&split);
        assert!((s1 - 500.0).abs() < 1e-3, "期望 500ms，实际 {}", s1);

        // 目标切换（actor_id 变化）与超过 100ms 断档均应打断连续段
        let mut broken = vec![
            mk_sample(0.0, 1, true),
            mk_sample(20.0, 1, true),
            mk_sample(40.0, 2, true),  // 切换目标
            mk_sample(60.0, 2, true),
            mk_sample(200.0, 2, true), // >100ms 断档
            mk_sample(220.0, 2, true),
        ];
        broken[4].break_before = true;
        for i in [0, 2, 4] {
            broken[i].dt_ms = 20.;
        }
        let s2 = compute_max_on_target_streak_ms(&broken);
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
                    frame_idx: i,
                    target_pos: [0.; 3],
                    break_before: false,
                    dt_ms: 2.,
                    t_ms: i as f64 * 2.0,
                    actor_id: 1,
                    u_norm: 0.0,
                    v_norm: 0.0,
                    height_over_radius: 1.0,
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

    #[test]
    fn tiny_player_noise_crossings_are_ignored() {
        let samples: Vec<_> = (0..500)
            .map(|i| {
                let target_vx = if (100..300).contains(&i) { -6.0 } else { 6.0 };
                let player_vx = if i % 2 == 0 { 0.3 } else { -0.3 };
                TrackedSample {
                    frame_idx: i,
                    target_pos: [0.; 3],
                    break_before: false,
                    dt_ms: 2.,
                    t_ms: i as f64 * 2.0,
                    actor_id: 1,
                    u_norm: 0.0,
                    v_norm: 0.0,
                    height_over_radius: 1.0,
                    target_vx_deg_s: target_vx,
                    player_vx_deg_s: player_vx,
                    target_vy_deg_s: 0.0,
                    player_vy_deg_s: 0.0,
                    ang_err_deg: 0.0,
                    on_target: true,
                    local: true,
                }
            })
            .collect();
        let result = analyze_tracking_segments(&samples, 2.0);
        assert_eq!(result.reversal_count, 0);
    }

    fn mk_steady_sample(
        i: usize,
        u_norm: f32,
        v_norm: f32,
        target_vx: f64,
        player_vx: f64,
    ) -> TrackedSample {
        TrackedSample {
            frame_idx: i,
            target_pos: [0.; 3],
            break_before: false,
            dt_ms: 2.,
            t_ms: i as f64 * 2.0,
            actor_id: 1,
            u_norm,
            v_norm,
            height_over_radius: 1.0,
            target_vx_deg_s: target_vx,
            target_vy_deg_s: 0.0,
            player_vx_deg_s: player_vx,
            player_vy_deg_s: 0.0,
            ang_err_deg: u_norm.hypot(v_norm) as f64,
            on_target: u_norm.hypot(v_norm) <= 1.0,
            local: true,
        }
    }

    #[test]
    fn p1_perfect_steady_tracking_triggers_zero_habits() {
        let samples: Vec<_> = (0..1000)
            .map(|i| mk_steady_sample(i, 0.0, 0.0, 20.0, 20.0))
            .collect();
        let res = analyze_tracking_segments(&samples, 2.0);
        assert!(res.steady_tracking_sec > 1.5);
        assert_eq!(res.unprompted_reversal_count, 0);
        assert_eq!(res.steady_center_crossings, 0);
        assert_eq!(res.recovery_overshoot_count, 0);
        assert!(res.cross_track_rmse_r < 1e-4);
    }

    #[test]
    fn p1_normal_reactive_delay_on_random_turns_is_not_unprompted() {
        let samples: Vec<_> = (0..1500)
            .map(|i| {
                let t = i as f64 * 2.0;
                let target_vx = if (800.0..1800.0).contains(&t) { -20.0 } else { 20.0 };
                let player_vx = if (950.0..1950.0).contains(&t) { -20.0 } else { 20.0 };
                mk_steady_sample(i, 0.0, 0.0, target_vx, player_vx)
            })
            .collect();
        let res = analyze_tracking_segments(&samples, 2.0);
        assert_eq!(res.anticipation_reversal_pct, 0.0);
        assert_eq!(res.unprompted_reversal_count, 0);
    }

    #[test]
    fn p1_short_ad_strafe_does_not_trigger_unprompted_reversals() {
        let samples: Vec<_> = (0..1500)
            .map(|i| {
                let t = i as f64 * 2.0;
                let t_phase = (t / 140.0).floor() as i32;
                let p_phase = ((t - 80.0).max(0.0) / 140.0).floor() as i32;
                let target_vx = if t_phase % 2 == 0 { 25.0 } else { -25.0 };
                let player_vx = if p_phase % 2 == 0 { 25.0 } else { -25.0 };
                mk_steady_sample(i, 0.0, 0.0, target_vx, player_vx)
            })
            .collect();
        let res = analyze_tracking_segments(&samples, 2.0);
        assert_eq!(res.unprompted_reversal_count, 0);
    }

    #[test]
    fn p1_unprompted_reverse_during_steady_travel_is_detected_with_timestamp() {
        let samples: Vec<_> = (0..1500)
            .map(|i| {
                let t = i as f64 * 2.0;
                let (u, pv) = if (1000.0..1120.0).contains(&t) {
                    let frac = (t - 1000.0) / 120.0;
                    (-(frac * 1.4) as f32, -18.0)
                } else if (1120.0..1300.0).contains(&t) {
                    let frac = (t - 1120.0) / 180.0;
                    ((-1.4 + frac * 1.4) as f32, 30.0)
                } else {
                    (0.0, 20.0)
                };
                mk_steady_sample(i, u, 0.0, 20.0, pv)
            })
            .collect();
        let res = analyze_tracking_segments(&samples[100..], 2.0);
        assert_eq!(res.unprompted_reversal_count, 1);
        assert!(res.unprompted_reversal_off_target_ms > 0.0);
        assert_eq!(res.unprompted_reversal_timestamps_ms.len(), 1);
        assert!((res.unprompted_reversal_timestamps_ms[0] - 1000.0).abs() < 20.0);
    }

    #[test]
    fn p1_overshoot_correction_pullback_is_not_unprompted_reversal() {
        let samples: Vec<_> = (0..1000)
            .map(|i| {
                let t = i as f64 * 2.0;
                let (u, pv) = if (900.0..1000.0).contains(&t) {
                    let frac = (t - 900.0) / 100.0;
                    ((1.1 - frac * 1.1) as f32, -15.0)
                } else if t < 900.0 {
                    (1.1, 20.0)
                } else {
                    (0.0, 20.0)
                };
                mk_steady_sample(i, u, 0.0, 20.0, pv)
            })
            .collect();
        let res = analyze_tracking_segments(&samples, 2.0);
        assert_eq!(res.unprompted_reversal_count, 0);
    }

    #[test]
    fn p1_leading_vs_lagging_exit_uses_position_not_speed() {
        let mut samples = Vec::new();
        for i in 0..40 {
            let t = i as f64 * 2.0;
            let (u, pv) = if i == 10 {
                (-1.1_f32, 35.0) // 后方加速追赶脱靶 -> lagging_exit
            } else if i == 25 {
                (1.1_f32, 5.0) // 前方减速脱靶 -> leading_exit
            } else {
                (0.0_f32, 20.0)
            };
            let mut s = mk_steady_sample(i, u, 0.0, 20.0, pv);
            s.t_ms = t;
            samples.push(s);
        }
        let res = analyze_tracking_segments(&samples, 2.0);
        assert_eq!(res.exit_count, 2);
        assert!((res.leading_exit_pct - 50.0).abs() < 1e-3);
        assert!((res.lagging_exit_pct - 50.0).abs() < 1e-3);
    }

    #[test]
    fn p1_recovery_overshoot_detects_opposite_side_reexit() {
        let samples: Vec<_> = (0..200)
            .map(|i| {
                let u = if (10..30).contains(&i) {
                    1.2_f32 // 右侧滑出
                } else if (30..100).contains(&i) {
                    0.0_f32 // 追回并确认 3 帧
                } else if (100..120).contains(&i) {
                    -1.2_f32 // 140ms 后从左侧再次滑出
                } else {
                    0.0_f32
                };
                mk_steady_sample(i, u, 0.0, 20.0, 20.0)
            })
            .collect();
        let res = analyze_tracking_segments(&samples, 2.0);
        assert_eq!(res.recovery_overshoot_count, 1);
        assert_eq!(res.directional_reacquisition_count, 2);
    }

    #[test]
    fn diagonal_tracking_uses_the_same_units_on_a_tall_target() {
        // At 45 degrees, (1R right, 1R up) is on the motion axis, even on a 4:1 target.
        let samples: Vec<_> = (0..600).map(|i| {
            let mut s = mk_steady_sample(i, 1.0, 0.25, 20.0, 20.0);
            s.height_over_radius = 4.0;
            s.target_vy_deg_s = 20.0;
            s.player_vy_deg_s = 20.0;
            s
        }).collect();
        let result = analyze_tracking_segments(&samples, 2.0);
        assert!(result.cross_track_observed_sec >= 1.0);
        assert!(result.cross_track_rmse_r < 1e-5);
    }

    #[test]
    fn off_axis_error_requires_qualified_samples_not_just_steady_time() {
        let samples: Vec<_> = (0..1000)
            .map(|i| mk_steady_sample(i, 0.0, 4.0, 20.0, 20.0))
            .collect();
        let result = analyze_tracking_segments(&samples, 2.0);
        assert!(result.steady_tracking_sec > 1.5);
        assert_eq!(result.cross_track_observed_sec, 0.0);
    }

    #[test]
    fn p1_horizontal_tracking_vertical_drift_and_center_crossings_detected() {
        let samples: Vec<_> = (0..1000)
            .map(|i| {
                let t = i as f64 * 2.0;
                let u = (t * std::f64::consts::TAU / 400.0).sin() as f32 * 0.8;
                mk_steady_sample(i, u, 1.1, 20.0, 20.0)
            })
            .collect();
        let res = analyze_tracking_segments(&samples, 2.0);
        assert!(res.cross_track_rmse_r > 0.8, "cross_track_rmse_r={}", res.cross_track_rmse_r);
        assert!(
            res.steady_center_crossings >= 4,
            "steady_center_crossings={}",
            res.steady_center_crossings
        );
    }
}
