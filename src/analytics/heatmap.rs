use crate::math::projection_3d::DetectedShot;
use crate::types::{
    AccuracyHeatmap, MissDirectionRoseDeg, QuadrantDistributionPct, RadialZonePct, SpreadStd,
    UvPoint,
};

/// 基于 3D 靶面归一化投影 (u_norm, v_norm, r_norm) 构建命中热力图与脱靶方向玫瑰图
pub fn compute_accuracy_heatmap(shots: &[DetectedShot]) -> AccuracyHeatmap {
    let mut heatmap = AccuracyHeatmap {
        coordinate_system: "view_aligned_target_plane_normalized_uv".to_string(),
        ..Default::default()
    };

    if shots.is_empty() {
        return heatmap;
    }

    let n_total = shots.len() as f64;
    let mut hit_u_sum = 0.0_f64;
    let mut hit_v_sum = 0.0_f64;
    let mut hit_count = 0_usize;

    let mut miss_u_sum = 0.0_f64;
    let mut miss_v_sum = 0.0_f64;
    let mut miss_count = 0_usize;

    let mut all_u_sum = 0.0_f64;
    let mut all_v_sum = 0.0_f64;

    let mut q_tr = 0_usize;
    let mut q_tl = 0_usize;
    let mut q_bl = 0_usize;
    let mut q_br = 0_usize;

    let mut z_bull = 0_usize;
    let mut z_inner = 0_usize;
    let mut z_outer = 0_usize;
    let mut z_near = 0_usize;
    let mut z_far = 0_usize;

    let mut rose_bins = [0_usize; 8];

    for s in shots {
        let u = s.projection.u_norm as f64;
        let v = s.projection.v_norm as f64;
        let r = s.projection.r_norm as f64;

        all_u_sum += u;
        all_v_sum += v;

        if s.is_hit {
            hit_u_sum += u;
            hit_v_sum += v;
            hit_count += 1;
        } else {
            miss_u_sum += u;
            miss_v_sum += v;
            miss_count += 1;

            let mut deg = v.atan2(u).to_degrees() % 360.0;
            if deg < 0.0 {
                deg += 360.0;
            }
            let bin = (((deg + 22.5) / 45.0).floor() as usize) % 8;
            rose_bins[bin] += 1;
        }

        // 象限分布
        if u >= 0.0 && v >= 0.0 {
            q_tr += 1;
        } else if u < 0.0 && v >= 0.0 {
            q_tl += 1;
        } else if u < 0.0 && v < 0.0 {
            q_bl += 1;
        } else {
            q_br += 1;
        }

        // 径向环带分布
        if r < 0.33 {
            z_bull += 1;
        } else if r < 0.66 {
            z_inner += 1;
        } else if r <= 1.0 {
            z_outer += 1;
        } else if r <= 1.5 {
            z_near += 1;
        } else {
            z_far += 1;
        }
    }

    if hit_count > 0 {
        heatmap.hit_centroid = UvPoint {
            u: (hit_u_sum / hit_count as f64) as f32,
            v: (hit_v_sum / hit_count as f64) as f32,
        };
    }

    if miss_count > 0 {
        heatmap.miss_centroid = UvPoint {
            u: (miss_u_sum / miss_count as f64) as f32,
            v: (miss_v_sum / miss_count as f64) as f32,
        };

        let mc = miss_count as f64;
        heatmap.miss_direction_rose_deg = MissDirectionRoseDeg {
            e_0: (rose_bins[0] as f64 * 100.0 / mc) as f32,
            ne_45: (rose_bins[1] as f64 * 100.0 / mc) as f32,
            n_90: (rose_bins[2] as f64 * 100.0 / mc) as f32,
            nw_135: (rose_bins[3] as f64 * 100.0 / mc) as f32,
            w_180: (rose_bins[4] as f64 * 100.0 / mc) as f32,
            sw_225: (rose_bins[5] as f64 * 100.0 / mc) as f32,
            s_270: (rose_bins[6] as f64 * 100.0 / mc) as f32,
            se_315: (rose_bins[7] as f64 * 100.0 / mc) as f32,
        };
    }

    // 总体散布标准差
    let mean_u = all_u_sum / n_total;
    let mean_v = all_v_sum / n_total;
    let mut var_u = 0.0_f64;
    let mut var_v = 0.0_f64;
    for s in shots {
        let du = s.projection.u_norm as f64 - mean_u;
        let dv = s.projection.v_norm as f64 - mean_v;
        var_u += du * du;
        var_v += dv * dv;
    }
    heatmap.spread_std = SpreadStd {
        u_std: (var_u / n_total).sqrt() as f32,
        v_std: (var_v / n_total).sqrt() as f32,
    };

    heatmap.quadrant_distribution_pct = QuadrantDistributionPct {
        top_right: (q_tr as f64 * 100.0 / n_total) as f32,
        top_left: (q_tl as f64 * 100.0 / n_total) as f32,
        bottom_left: (q_bl as f64 * 100.0 / n_total) as f32,
        bottom_right: (q_br as f64 * 100.0 / n_total) as f32,
    };

    heatmap.radial_zone_pct = RadialZonePct {
        bullseye_0_to_0_33: (z_bull as f64 * 100.0 / n_total) as f32,
        inner_ring_0_33_to_0_66: (z_inner as f64 * 100.0 / n_total) as f32,
        outer_edge_0_66_to_1_0: (z_outer as f64 * 100.0 / n_total) as f32,
        near_miss_1_0_to_1_5: (z_near as f64 * 100.0 / n_total) as f32,
        far_miss_gt_1_5: (z_far as f64 * 100.0 / n_total) as f32,
    };

    heatmap
}
