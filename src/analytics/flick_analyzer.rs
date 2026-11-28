use crate::math::kinematics::{compute_ldlj, KinematicsSeries};
use crate::math::projection_3d::{active_bots, DetectedShot};
use crate::math::submovement::{analyze_submovement, LandingType, SubmovementResult};
use crate::types::{
    DirectionalAnisotropy8Way, DirectionalSectorStats, FlickKinetics,
    InitialLandingClassificationPct, WorldFrameSnapshot,
};

#[derive(Debug, Clone)]
pub struct AnalyzedShotFlick {
    pub shot: DetectedShot,
    pub sub: SubmovementResult,
    pub ldlj: Option<f64>,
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

    for (idx, shot) in shots.iter().enumerate() {
        let seg_start = find_segment_start(frames, shots, idx);
        let sub = analyze_submovement(
            frames,
            kin,
            seg_start,
            shot.frame_idx,
            shot.projection.target_pos,
            shot.projection.target_radius_cm,
            shot.projection.target_dist_cm,
        );
        let ldlj = compute_ldlj(kin, sub.move_onset_idx, sub.shot_idx);
        analyzed.push(AnalyzedShotFlick {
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
