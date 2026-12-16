use crate::math::projection_3d::DetectedShot;
use crate::types::{
    AccuracyHeatmap, MissDirectionRoseDeg, QuadrantDistributionPct, RadialZonePct, SpreadStd,
    TrackingHeatmapGrid, UvPoint,
};

/// 默认靶面停留密度网格尺寸（24×24）与半宽（2.5R，对应 Tab 1 外圈边界）
pub const DEFAULT_DENSITY_GRID_SIZE: u16 = 24;
pub const DEFAULT_DENSITY_GRID_EXTENT_R: f32 = 2.5;

/// 将 `(u_norm, v_norm)` 样本序列栅格化为 2D 靶面停留密度网格。
///
/// 仅将位于 `[-extent_r, +extent_r]^2` 内的点计入 `cells`，避免远距切靶飞点堆积在网格边缘；
/// `total_samples` 统计全部有限样本总数，便于 GUI 计算真实停留百分比。
pub fn build_uv_density_grid<I>(
    samples: I,
    grid_size: u16,
    extent_r: f32,
) -> Option<TrackingHeatmapGrid>
where
    I: IntoIterator<Item = (f32, f32)>,
{
    if grid_size == 0 || !extent_r.is_finite() || extent_r <= 0.0 {
        return None;
    }

    let n = grid_size as usize;
    let mut cells = vec![0_u32; n * n];
    let mut total_samples = 0_u32;
    let mut in_bounds_samples = 0_u32;
    let span = 2.0 * extent_r;

    for (u, v) in samples {
        if !u.is_finite() || !v.is_finite() {
            continue;
        }
        total_samples = total_samples.saturating_add(1);
        if u.abs() <= extent_r && v.abs() <= extent_r {
            // row = 0 对应顶部 +extent_r，col = 0 对应左侧 -extent_r
            let nx = ((u + extent_r) / span).clamp(0.0, 1.0);
            let ny = ((extent_r - v) / span).clamp(0.0, 1.0);
            let col = ((nx * n as f32).floor() as usize).min(n - 1);
            let row = ((ny * n as f32).floor() as usize).min(n - 1);
            let idx = row * n + col;
            cells[idx] = cells[idx].saturating_add(1);
            in_bounds_samples = in_bounds_samples.saturating_add(1);
        }
    }

    if total_samples == 0 {
        return None;
    }

    Some(TrackingHeatmapGrid {
        grid_size,
        extent_r,
        total_samples,
        in_bounds_samples,
        cells,
    })
}

/// 依据启动时的目标角距归入屏幕十五格，正俯仰在上方。
pub(crate) fn fov_cell(x: f32, y: f32) -> usize {
    let col = if x < -18.0 {
        0
    } else if x < -6.0 {
        1
    } else if x <= 6.0 {
        2
    } else if x <= 18.0 {
        3
    } else {
        4
    };
    let row = if y > 6.0 {
        0
    } else if y < -6.0 {
        2
    } else {
        1
    };
    row * 5 + col
}

/// 合并逐发或逐局数据，平均耗时始终以实际发数作分母。
pub(crate) fn build_fov_grid(
    samples: impl IntoIterator<Item = (usize, crate::types::FovZoneCell)>,
    estimated: bool,
) -> Option<crate::types::FovZoneHeatmapGrid> {
    let mut cells = vec![crate::types::FovZoneCell::default(); 15];
    for (idx, src) in samples {
        let dest = cells.get_mut(idx)?;
        dest.shots += src.shots;
        dest.hits += src.hits;
        dest.avg_ttfm_ms += src.avg_ttfm_ms * src.shots as f32;
        dest.avg_ttfs_ms += src.avg_ttfs_ms * src.shots as f32;
    }
    if cells.iter().all(|c| c.shots == 0) {
        return None;
    }
    let mut outer_time = 0.0;
    let mut outer_count = 0;
    for (idx, c) in cells.iter_mut().enumerate() {
        if c.shots == 0 {
            continue;
        }
        if idx / 5 != 1 || idx % 5 == 0 || idx % 5 == 4 {
            outer_time += c.avg_ttfm_ms;
            outer_count += c.shots;
        }
        c.acc_pct = 100.0 * c.hits as f32 / c.shots as f32;
        c.avg_ttfm_ms /= c.shots as f32;
        c.avg_ttfs_ms /= c.shots as f32;
    }
    Some(crate::types::FovZoneHeatmapGrid {
        center_ttfm_ms: cells[7].avg_ttfm_ms,
        peripheral_ttfm_ms: outer_time / outer_count.max(1) as f32,
        cells,
        estimated,
    })
}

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

    let mut all_u_sum = 0.0_f64;
    let mut all_v_sum = 0.0_f64;
    let mut spatial_total = 0_usize;
    let mut hit_u_sum = 0.0_f64;
    let mut hit_v_sum = 0.0_f64;
    let mut hit_count = 0_usize;

    let mut miss_u_sum = 0.0_f64;
    let mut miss_v_sum = 0.0_f64;
    let mut miss_count = 0_usize;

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
        let is_backward = s.projection.angle_to_center_deg >= 90.0;

        if !is_backward {
            spatial_total += 1;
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
        }

        // 径向环带分布（背向 >= 90° 的脱靶强制归入远脱靶，绝不计入靶心/方向/质心）
        if is_backward || r > 1.5 {
            z_far += 1;
        } else if r < 0.33 {
            z_bull += 1;
        } else if r < 0.66 {
            z_inner += 1;
        } else if r <= 1.0 {
            z_outer += 1;
        } else {
            z_near += 1;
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

    // 总体散布标准差与象限分布（仅统计非背向样本）
    if spatial_total > 0 {
        let st = spatial_total as f64;
        let mean_u = all_u_sum / st;
        let mean_v = all_v_sum / st;
        let mut var_u = 0.0_f64;
        let mut var_v = 0.0_f64;
        for s in shots {
            if s.projection.angle_to_center_deg >= 90.0 {
                continue;
            }
            let du = s.projection.u_norm as f64 - mean_u;
            let dv = s.projection.v_norm as f64 - mean_v;
            var_u += du * du;
            var_v += dv * dv;
        }
        heatmap.spread_std = SpreadStd {
            u_std: (var_u / st).sqrt() as f32,
            v_std: (var_v / st).sqrt() as f32,
        };

        heatmap.quadrant_distribution_pct = QuadrantDistributionPct {
            top_right: (q_tr as f64 * 100.0 / st) as f32,
            top_left: (q_tl as f64 * 100.0 / st) as f32,
            bottom_left: (q_bl as f64 * 100.0 / st) as f32,
            bottom_right: (q_br as f64 * 100.0 / st) as f32,
        };
    }

    heatmap.radial_zone_pct = RadialZonePct {
        bullseye_0_to_0_33: (z_bull as f64 * 100.0 / n_total) as f32,
        inner_ring_0_33_to_0_66: (z_inner as f64 * 100.0 / n_total) as f32,
        outer_edge_0_66_to_1_0: (z_outer as f64 * 100.0 / n_total) as f32,
        near_miss_1_0_to_1_5: (z_near as f64 * 100.0 / n_total) as f32,
        far_miss_gt_1_5: (z_far as f64 * 100.0 / n_total) as f32,
    };

    // 主目标碰撞体形态（众数）与纵横比：供热力图 UI 按真实几何绘制同心方框 / 胶囊框。
    //
    // 混合靶场景（Air Pure 的 3 个 Box + 8 个 Sphere + 1 个 Capsule）不能把 12 个靶的
    // 纵横比直接平均；先按射击数取众数形态，再只平均该形态簇内的 H/R。
    let mut kind_counts = [0usize; 3];
    let mut kind_aspect_sums = [0.0_f64; 3];
    for s in shots {
        let k = (s.projection.collider_kind as usize).min(2);
        kind_counts[k] += 1;
        let r_cm = s.projection.target_radius_cm.max(0.5) as f64;
        let h_cm = s.projection.target_half_height_cm.max(0.5) as f64;
        let mut aspect = h_cm / r_cm;
        // 胶囊总半高必须 >= 半径；旧采样把 CylBody 躯干半高（H<R）写进 half_height 时，
        // 按 `1 + H/R` 还原为含球帽的真实比例，避免 UI 再次退化成球。
        if k == 1 && aspect < 1.0 {
            aspect = (1.0 + aspect).clamp(1.0, 5.0);
        }
        kind_aspect_sums[k] += aspect.clamp(0.2, 5.0);
    }
    heatmap.primary_collider_kind = if kind_counts[2] >= kind_counts[1]
        && kind_counts[2] > kind_counts[0]
    {
        2
    } else if kind_counts[1] > kind_counts[0] {
        1
    } else {
        0
    };
    let dominant_kind = heatmap.primary_collider_kind as usize;
    heatmap.primary_target_aspect = if kind_counts[dominant_kind] > 0 {
        (kind_aspect_sums[dominant_kind] / kind_counts[dominant_kind] as f64) as f32
    } else {
        0.0
    };

    heatmap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_uv_density_grid_mapping_and_bounds() {
        let samples = vec![
            (0.0, 0.0),   // 中心点
            (-2.4, 2.4),  // 左上角 (row = 0, col = 0)
            (2.4, -2.4),  // 右下角 (row = 23, col = 23)
            (4.2, 0.0),   // 超出 extent_r，仅计入 total_samples
            (f32::NAN, 0.0),
        ];
        let grid = build_uv_density_grid(
            samples,
            DEFAULT_DENSITY_GRID_SIZE,
            DEFAULT_DENSITY_GRID_EXTENT_R,
        )
        .expect("应成功生成 2D 停留密度网格");

        assert_eq!(grid.grid_size, 24);
        assert_eq!(grid.cells.len(), 24 * 24);
        assert_eq!(grid.total_samples, 4);
        assert_eq!(grid.in_bounds_samples, 3);
        assert_eq!(grid.cells.iter().sum::<u32>(), 3);

        // 左上角 (-2.4, +2.4) -> row=0, col=0
        assert_eq!(grid.cells[0], 1);
        // 右下角 (+2.4, -2.4) -> row=23, col=23
        assert_eq!(grid.cells[23 * 24 + 23], 1);
        // 原点 (0.0, 0.0) 落入中心格 (row=12, col=12)
        assert_eq!(grid.cells[12 * 24 + 12], 1);
    }
}

#[cfg(test)]
mod fov_tests {
    use super::*;
    #[test]
    fn exact_zone_edges_and_legacy_defaults() {
        assert_eq!(fov_cell(-6.0, 6.0), 7);
        assert_eq!(fov_cell(18.0, -6.0), 8);
        assert_eq!(fov_cell(-18.1, 7.0), 0);
        let mut old = serde_json::to_value(AccuracyHeatmap::default()).unwrap();
        old.as_object_mut().unwrap().remove("fov_zone_grid");
        assert!(serde_json::from_value::<AccuracyHeatmap>(old)
            .unwrap()
            .fov_zone_grid
            .is_none());
        let mut old = serde_json::to_value(crate::types::TrackingAnalysis::default()).unwrap();
        old.as_object_mut().unwrap().remove("observed_ms");
        assert_eq!(
            serde_json::from_value::<crate::types::TrackingAnalysis>(old)
                .unwrap()
                .observed_ms,
            0.0
        );
    }
}
