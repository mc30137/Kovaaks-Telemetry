use crate::math::kinematics::{compute_ldlj, KinematicsSeries};
use crate::math::projection_3d::{active_bots, DetectedShot};
use crate::math::submovement::{analyze_target_submovement, LandingType, SubmovementResult};
use crate::types::{
    DirectionalAnisotropy8Way, DirectionalSectorStats, FlickKinetics,
    InitialLandingClassificationPct, WorldFrameSnapshot,
};

#[derive(Debug, Clone)]
pub struct AnalyzedShotFlick {
    pub shot: DetectedShot,
    pub sub: SubmovementResult,
    pub miss_timing_kind: &'static str,
    pub ldlj: Option<f64>,
}

/// 仅跟踪同一存活目标。命中矛盾、缺失投影与缺少邻帧证据时保留未知。
fn classify_timing(
    frames: &[WorldFrameSnapshot],
    shot: &DetectedShot,
    onset: usize,
    next: usize,
) -> (&'static str, f32) {
    if shot.is_hit {
        return ("HIT", 0.0);
    }
    if shot.used_backtrack
        || shot.projection.angle_to_center_deg >= 90.0
        || shot.projection.r_norm <= 1.0
    {
        return ("", 0.0);
    }
    let k = shot.frame_idx;
    let radius = |i: usize| {
        let f = &frames[i];
        let b = active_bots(f)
            .iter()
            .find(|b| b.actor_id == shot.projection.actor_id && b.health > 0.0)?;
        crate::math::projection_3d::project_aim_onto_bot(f.cam_pos, f.cam_rot, b).map(|p| {
            if p.angle_to_center_deg < 90.0 {
                p.r_norm
            } else {
                f32::INFINITY
            }
        })
    };
    let mut observed = false;
    for i in k + 1..next.min(frames.len()).min(k + 31) {
        let dt = frames[i].timestamp_ms - frames[k].timestamp_ms;
        if !(0.0..=60.0).contains(&dt) {
            break;
        }
        let Some(r) = radius(i) else { break };
        observed = true;
        if r <= 1.0 {
            return ("EARLY_CLICK", dt as f32);
        }
    }
    for i in (onset.max(k.saturating_sub(30))..k).rev() {
        let dt = frames[k].timestamp_ms - frames[i].timestamp_ms;
        if !(0.0..=60.0).contains(&dt) {
            break;
        }
        let Some(r) = radius(i) else { break };
        observed = true;
        if r <= 1.0 {
            return ("LATE_CLICK", dt as f32);
        }
    }
    (if observed { "TRAJECTORY_MISS" } else { "" }, 0.0)
}

/// 双向各至少三发，避免由孤立的一次横拉生成驱动校准建议。
pub(crate) fn sensor_angles(
    samples: impl IntoIterator<Item = (bool, f32)>,
) -> Option<crate::types::SensitivityMeta> {
    let (mut east, mut west) = (Vec::new(), Vec::new());
    for (right, bias) in samples {
        if right {
            east.push(bias);
        } else {
            west.push(bias);
        }
    }
    if east.len() < 3 || west.len() < 3 {
        return None;
    }
    let median = |v: &mut [f32]| {
        v.sort_by(f32::total_cmp);
        (v[(v.len() - 1) / 2] + v[v.len() / 2]) * 0.5
    };
    let (e, w) = (median(&mut east), median(&mut west));
    Some(crate::types::SensitivityMeta {
        empirical_sensor_angle_deg: if e * w > 0.0 && (e - w).abs() < 3.0 {
            (e + w) * 0.5
        } else {
            0.0
        },
        sensor_angle_east_median_deg: e,
        sensor_angle_west_median_deg: w,
        sensor_angle_sample_count: (east.len() + west.len()) as u32,
        wrist_arc_suspected: e * w < 0.0 && (e - w).abs() >= 3.0,
        ..Default::default()
    })
}

/// 确定单发开火对应的拉枪起始帧索引 t_0
fn find_segment_start(
    frames: &[WorldFrameSnapshot],
    shots: &[DetectedShot],
    shot_pos: usize,
) -> usize {
    let shot = &shots[shot_pos];
    let shot_idx = shot.frame_idx;
    let target_id = shot.projection.actor_id;

    let min_idx = if shot_pos == 0 {
        0
    } else {
        shots[shot_pos - 1].frame_idx
    };

    // 若目标在 [min_idx, shot_idx] 期间才首次出现，则以目标出现帧作为视觉刺激起点 t_0
    let mut first_seen = min_idx;
    for i in min_idx..=shot_idx {
        if active_bots(&frames[i])
            .iter()
            .any(|b| b.actor_id == target_id)
        {
            first_seen = i;
            break;
        }
    }

    // 上限回溯窗口 2000ms，避免超长空闲期拉偏起始点
    let t_shot = frames[shot_idx].timestamp_ms;
    let mut start_idx = first_seen;
    while start_idx < shot_idx && (t_shot - frames[start_idx].timestamp_ms) > 2000.0 {
        start_idx += 1;
    }
    start_idx
}

#[derive(Default)]
struct SectorAccum {
    count: u32,
    hits: u32,
    overshoots: u32,
    undershoots: u32,
    peak_vel_sum: f64,
    path_eff_sum: f64,
}

impl SectorAccum {
    fn push(&mut self, item: &AnalyzedShotFlick) {
        self.count += 1;
        if item.shot.is_hit {
            self.hits += 1;
        }
        match item.sub.landing_type {
            LandingType::Overshoot => self.overshoots += 1,
            LandingType::Undershoot => self.undershoots += 1,
            LandingType::OnTarget => {}
        }
        self.peak_vel_sum += item.sub.peak_angular_velocity_deg_s as f64;
        self.path_eff_sum += item.sub.path_eff as f64;
    }

    fn finalize(&self) -> DirectionalSectorStats {
        if self.count == 0 {
            return DirectionalSectorStats::default();
        }
        let c = self.count as f64;
        DirectionalSectorStats {
            count: self.count,
            acc_pct: (self.hits as f64 * 100.0 / c) as f32,
            overshoot_pct: (self.overshoots as f64 * 100.0 / c) as f32,
            undershoot_pct: (self.undershoots as f64 * 100.0 / c) as f32,
            avg_peak_vel: (self.peak_vel_sum / c) as f32,
            path_eff: (self.path_eff_sum / c) as f32,
        }
    }
}

/// 执行全部开火事件的拉枪动力学分析与 8 方向各向异性汇总
pub fn analyze_flicks(
    frames: &[WorldFrameSnapshot],
    kin: &KinematicsSeries,
    shots: &[DetectedShot],
) -> (
    Vec<AnalyzedShotFlick>,
    FlickKinetics,
    DirectionalAnisotropy8Way,
) {
    let mut analyzed = Vec::with_capacity(shots.len());

    let mut breakdown = crate::types::MissTimingBreakdown::default();
    let (mut early, mut late) = (0u32, 0u32);
    for (idx, shot) in shots.iter().enumerate() {
        let seg_start = find_segment_start(frames, shots, idx);
        let sub = analyze_target_submovement(
            frames,
            kin,
            seg_start,
            shot.frame_idx,
            shot.projection.actor_id,
            shot.projection.target_pos,
            shot.projection.target_radius_cm,
            shot.projection.target_dist_cm,
        );
        let ldlj = compute_ldlj(kin, sub.move_onset_idx, sub.shot_idx);
        let next = shots.get(idx + 1).map_or(frames.len(), |s| s.frame_idx);
        let (kind, delay) = classify_timing(frames, shot, sub.move_onset_idx, next);
        match kind {
            "EARLY_CLICK" => {
                early += 1;
                breakdown.avg_early_lead_ms += delay;
            }
            "LATE_CLICK" => {
                late += 1;
                breakdown.avg_late_lag_ms += delay;
            }
            _ => {}
        }
        if matches!(kind, "EARLY_CLICK" | "LATE_CLICK" | "TRAJECTORY_MISS") {
            breakdown.total_misses_analyzed += 1;
        }
        analyzed.push(AnalyzedShotFlick {
            miss_timing_kind: kind,
            shot: shot.clone(),
            sub,
            ldlj,
        });
    }

    // 筛选有效拉枪（flick_angle >= 0.5°）；若全部小于阈值则退回全部开火以保持非空统计
    let valid_flicks: Vec<&AnalyzedShotFlick> = {
        let filtered: Vec<&AnalyzedShotFlick> = analyzed
            .iter()
            .filter(|a| a.sub.flick_angle_deg >= 0.5)
            .collect();
        if filtered.is_empty() {
            analyzed.iter().collect()
        } else {
            filtered
        }
    };

    let mut kinetics = FlickKinetics::default();
    let total = breakdown.total_misses_analyzed;
    if total > 0 {
        breakdown.early_click_pct = 100.0 * early as f32 / total as f32;
        breakdown.late_click_pct = 100.0 * late as f32 / total as f32;
        breakdown.trajectory_miss_pct = 100.0 * (total - early - late) as f32 / total as f32;
        breakdown.avg_early_lead_ms /= early.max(1) as f32;
        breakdown.avg_late_lag_ms /= late.max(1) as f32;
    }
    kinetics.miss_timing_breakdown = breakdown;
    if !valid_flicks.is_empty() {
        let n = valid_flicks.len() as f64;
        let mut angle_sum = 0.0_f64;
        let mut peak_vel_sum = 0.0_f64;
        let mut micro_sum = 0.0_f64;

        let mut on_target_cnt = 0_usize;
        let mut overshoot_cnt = 0_usize;
        let mut undershoot_cnt = 0_usize;
        let mut overshoot_mag_sum = 0.0_f64;
        let mut undershoot_mag_sum = 0.0_f64;

        for f in &valid_flicks {
            angle_sum += f.sub.flick_angle_deg as f64;
            peak_vel_sum += f.sub.peak_angular_velocity_deg_s as f64;
            micro_sum += f.sub.micro_corr_ms as f64;

            match f.sub.landing_type {
                LandingType::OnTarget => on_target_cnt += 1,
                LandingType::Overshoot => {
                    overshoot_cnt += 1;
                    overshoot_mag_sum += f.sub.overshoot_magnitude_deg as f64;
                }
                LandingType::Undershoot => {
                    undershoot_cnt += 1;
                    undershoot_mag_sum += f.sub.undershoot_magnitude_deg as f64;
                }
            }
        }

        kinetics.total_flicks_analyzed = valid_flicks.len() as u32;
        kinetics.avg_flick_angle_deg = (angle_sum / n) as f32;
        kinetics.avg_peak_angular_velocity_deg_s = (peak_vel_sum / n) as f32;
        kinetics.initial_landing_classification_pct = InitialLandingClassificationPct {
            on_target_initial: (on_target_cnt as f64 * 100.0 / n) as f32,
            overshoot: (overshoot_cnt as f64 * 100.0 / n) as f32,
            undershoot: (undershoot_cnt as f64 * 100.0 / n) as f32,
        };
        kinetics.avg_overshoot_magnitude_deg = if overshoot_cnt > 0 {
            (overshoot_mag_sum / overshoot_cnt as f64) as f32
        } else {
            0.0
        };
        kinetics.avg_undershoot_magnitude_deg = if undershoot_cnt > 0 {
            (undershoot_mag_sum / undershoot_cnt as f64) as f32
        } else {
            0.0
        };
        kinetics.avg_micro_correction_duration_ms = (micro_sum / n) as f32;
    }

    // 8 方向各向异性统计
    let mut e = SectorAccum::default();
    let mut ne = SectorAccum::default();
    let mut n_sec = SectorAccum::default();
    let mut nw = SectorAccum::default();
    let mut w = SectorAccum::default();
    let mut sw = SectorAccum::default();
    let mut s = SectorAccum::default();
    let mut se = SectorAccum::default();

    for item in &analyzed {
        match item.sub.direction_sector.as_str() {
            "E" => e.push(item),
            "NE" => ne.push(item),
            "N" => n_sec.push(item),
            "NW" => nw.push(item),
            "W" => w.push(item),
            "SW" => sw.push(item),
            "S" => s.push(item),
            "SE" => se.push(item),
            _ => e.push(item),
        }
    }

    let anisotropy = DirectionalAnisotropy8Way {
        e: e.finalize(),
        ne: ne.finalize(),
        n: n_sec.finalize(),
        nw: nw.finalize(),
        w: w.finalize(),
        sw: sw.finalize(),
        s: s.finalize(),
        se: se.finalize(),
    };

    (analyzed, kinetics, anisotropy)
}

#[cfg(test)]
mod timing_tests {
    use super::*;
    use crate::{math::projection_3d::project_aim_onto_bot, types::BotSnapshot};

    fn classify(yaws: &[f32; 5], next: usize) -> (&'static str, f32) {
        let bot = BotSnapshot {
            actor_id: 1,
            pos: [100.0, 0.0, 0.0],
            radius: 2.0,
            health: 1.0,
            ..Default::default()
        };
        let frames: Vec<_> = yaws
            .iter()
            .enumerate()
            .map(|(i, &yaw)| {
                let mut f = WorldFrameSnapshot {
                    active_bots_count: 1,
                    cam_rot: [0.0, yaw, 0.0],
                    timestamp_ms: i as f64 * 2.0,
                    ..Default::default()
                };
                f.bots[0] = bot;
                f
            })
            .collect();
        let shot = DetectedShot {
            shot_id: 1,
            frame_idx: 2,
            timestamp_ms: 4.0,
            is_hit: false,
            projection: project_aim_onto_bot(frames[2].cam_pos, frames[2].cam_rot, &bot).unwrap(),
            candidate_count: 1,
            used_backtrack: false,
        };
        classify_timing(&frames, &shot, 0, next)
    }

    #[test]
    fn early_entry_has_priority_and_stops_before_next_shot() {
        let yaws = [4.0, 0.0, 4.0, 4.0, 0.0];
        assert_eq!(classify(&yaws, 5), ("EARLY_CLICK", 4.0));
        assert_eq!(classify(&yaws, 4), ("LATE_CLICK", 2.0));
    }
    #[test]
    fn trajectory_stays_outside() {
        assert_eq!(classify(&[4.0; 5], 5), ("TRAJECTORY_MISS", 0.0));
    }
    #[test]
    fn angle_requires_two_directions_and_distinguishes_mirrored_arcs() {
        let measure =
            |w| sensor_angles([(true, 4.0), (false, w)].into_iter().cycle().take(6)).unwrap();
        assert_eq!(measure(4.0).empirical_sensor_angle_deg, 4.0);
        assert!(measure(-4.0).wrist_arc_suspected);
        assert_eq!(measure(-4.0).empirical_sensor_angle_deg, 0.0);
        assert!(sensor_angles([(true, 4.0); 8]).is_none());
    }
}
