//! 同项目多局的只读、按指标域汇总；调用方负责筛选同规则的非空样本。
use super::*;

pub(super) fn target_heatmap(reports: &[AiCoachSessionReport], is_beam_agg: bool) -> (crate::types::AccuracyHeatmap, usize) {
    // 2. 合并 3D 靶面热力图与 24×24 停留密度网格（严禁纳入 RawInput 回填局）
    let mut valid_3d_runs = 0_usize;
    // 光束密度网格及只有摘要的存档没有逐发命中分母，保留原摘要加权近似；
    // 可用逐发记录时，改按各局真实事件数合并，不能拿官方总开火数代替有效投影。
    let use_events = !is_beam_agg
        && reports.iter().any(|r| {
            has_shot_events(r)
                && !is_backfill_coordinate_system(&r.accuracy_heatmap.coordinate_system)
        });
    let mut hm_w_sum = 0.0_f64;
    let mut hit_w_sum = 0.0_f64;
    let mut miss_w_sum = 0.0_f64;
    let mut hc_u = 0.0_f64;
    let mut hc_v = 0.0_f64;
    let mut mc_u = 0.0_f64;
    let mut mc_v = 0.0_f64;
    let mut std_u_sq = 0.0_f64;
    let mut std_v_sq = 0.0_f64;
    let mut q_tr = 0.0_f64;
    let mut q_tl = 0.0_f64;
    let mut q_bl = 0.0_f64;
    let mut q_br = 0.0_f64;
    let mut z_bull = 0.0_f64;
    let mut z_inner = 0.0_f64;
    let mut z_outer = 0.0_f64;
    let mut z_near = 0.0_f64;
    let mut z_far = 0.0_f64;
    let mut rose = [0.0_f64; 8];

    let grid_n = DEFAULT_DENSITY_GRID_SIZE as usize;
    let mut merged_cells = vec![0_u32; grid_n * grid_n];
    let mut merged_total_samples = 0_u32;
    let mut merged_in_bounds = 0_u32;
    let mut has_merged_grid = false;

    for r in reports {
        let hm = &r.accuracy_heatmap;
        if is_backfill_coordinate_system(&hm.coordinate_system) {
            continue;
        }
        let has_3d = is_valid_3d_coordinate_system(&hm.coordinate_system)
            || hm.tracking_density_grid.is_some()
            || !r.shot_events.is_empty();
        if !has_3d {
            continue;
        }
        valid_3d_runs += 1;

        let grid_samples = hm
            .tracking_density_grid
            .as_ref()
            .map(|g| g.total_samples)
            .unwrap_or(0);
        let (w, hits, misses) = if use_events {
            let n = r.shot_events.len() as f64;
            let h = r.shot_events.iter().filter(|s| s.is_hit).count() as f64;
            (n, h, n - h)
        } else {
            let n = (r.shot_events.len() as u32)
                .max(grid_samples)
                .max(r.session_meta.integrity_check.official_shots_fired)
                .max(1) as f64;
            (n, n, n)
        };
        hm_w_sum += w;
        hit_w_sum += hits;
        miss_w_sum += misses;
        hc_u += hm.hit_centroid.u as f64 * hits;
        hc_v += hm.hit_centroid.v as f64 * hits;
        mc_u += hm.miss_centroid.u as f64 * misses;
        mc_v += hm.miss_centroid.v as f64 * misses;

        // 合并二阶矩 E[X²] = Var(X) + E[X]²。采用解算层排除背向投影后的
        // 质心与标准差，避免直接从缺少背向标记的逐发坐标重算而重新纳入异常点。
        let second_moment = |std: f32, hit: f32, miss: f32| {
            let mean = if use_events && w > 0.0 {
                (hit as f64 * hits + miss as f64 * misses) / w
            } else {
                0.0
            };
            ((std as f64).powi(2) + mean.powi(2)) * w
        };
        std_u_sq += second_moment(hm.spread_std.u_std, hm.hit_centroid.u, hm.miss_centroid.u);
        std_v_sq += second_moment(hm.spread_std.v_std, hm.hit_centroid.v, hm.miss_centroid.v);

        q_tr += hm.quadrant_distribution_pct.top_right as f64 * w;
        q_tl += hm.quadrant_distribution_pct.top_left as f64 * w;
        q_bl += hm.quadrant_distribution_pct.bottom_left as f64 * w;
        q_br += hm.quadrant_distribution_pct.bottom_right as f64 * w;

        z_bull += hm.radial_zone_pct.bullseye_0_to_0_33 as f64 * w;
        z_inner += hm.radial_zone_pct.inner_ring_0_33_to_0_66 as f64 * w;
        z_outer += hm.radial_zone_pct.outer_edge_0_66_to_1_0 as f64 * w;
        z_near += hm.radial_zone_pct.near_miss_1_0_to_1_5 as f64 * w;
        z_far += hm.radial_zone_pct.far_miss_gt_1_5 as f64 * w;

        rose[0] += hm.miss_direction_rose_deg.e_0 as f64 * misses;
        rose[1] += hm.miss_direction_rose_deg.ne_45 as f64 * misses;
        rose[2] += hm.miss_direction_rose_deg.n_90 as f64 * misses;
        rose[3] += hm.miss_direction_rose_deg.nw_135 as f64 * misses;
        rose[4] += hm.miss_direction_rose_deg.w_180 as f64 * misses;
        rose[5] += hm.miss_direction_rose_deg.sw_225 as f64 * misses;
        rose[6] += hm.miss_direction_rose_deg.s_270 as f64 * misses;
        rose[7] += hm.miss_direction_rose_deg.se_315 as f64 * misses;

        if let Some(ref g) = hm.tracking_density_grid {
            if g.grid_size == DEFAULT_DENSITY_GRID_SIZE
                && (g.extent_r - DEFAULT_DENSITY_GRID_EXTENT_R).abs() < 0.05
                && g.cells.len() == merged_cells.len()
            {
                for (dst, &src) in merged_cells.iter_mut().zip(g.cells.iter()) {
                    *dst = dst.saturating_add(src);
                }
                merged_total_samples = merged_total_samples.saturating_add(g.total_samples);
                merged_in_bounds = merged_in_bounds.saturating_add(g.in_bounds_samples);
                has_merged_grid = true;
            }
        } else if (is_beam_agg || r.tracking_analysis.applicable) && !r.shot_events.is_empty() {
            // 新旧混排跟枪合并时，把旧版局里的 3D shot_events 栅格化并累加到统一 24×24 密度网格
            if let Some(g) = build_uv_density_grid(
                r.shot_events.iter().map(|s| (s.u_norm, s.v_norm)),
                DEFAULT_DENSITY_GRID_SIZE,
                DEFAULT_DENSITY_GRID_EXTENT_R,
            ) {
                for (dst, &src) in merged_cells.iter_mut().zip(g.cells.iter()) {
                    *dst = dst.saturating_add(src);
                }
                merged_total_samples = merged_total_samples.saturating_add(g.total_samples);
                merged_in_bounds = merged_in_bounds.saturating_add(g.in_bounds_samples);
                has_merged_grid = true;
            }
        }
    }

    let mut accuracy_heatmap = crate::types::AccuracyHeatmap::default();
    let grids: Vec<_> = reports
        .iter()
        .filter_map(|r| r.accuracy_heatmap.fov_zone_grid.as_ref())
        .collect();
    accuracy_heatmap.fov_zone_grid = crate::analytics::heatmap::build_fov_grid(
        grids
            .iter()
            .flat_map(|g| g.cells.iter().cloned().enumerate()),
        grids.iter().any(|g| g.estimated),
    );
    if valid_3d_runs > 0 && hm_w_sum > 0.0 {
        accuracy_heatmap.coordinate_system = "view_aligned_target_plane_normalized_uv".to_string();
        accuracy_heatmap.hit_centroid.u = (hc_u / hit_w_sum.max(1.0)) as f32;
        accuracy_heatmap.hit_centroid.v = (hc_v / hit_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_centroid.u = (mc_u / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_centroid.v = (mc_v / miss_w_sum.max(1.0)) as f32;
        let pooled_std = |second: f64, sum: f64| {
            let mean = if use_events { sum / hm_w_sum } else { 0.0 };
            (second / hm_w_sum - mean.powi(2)).max(0.0).sqrt() as f32
        };
        accuracy_heatmap.spread_std.u_std = pooled_std(std_u_sq, hc_u + mc_u);
        accuracy_heatmap.spread_std.v_std = pooled_std(std_v_sq, hc_v + mc_v);

        accuracy_heatmap.quadrant_distribution_pct.top_right = (q_tr / hm_w_sum) as f32;
        accuracy_heatmap.quadrant_distribution_pct.top_left = (q_tl / hm_w_sum) as f32;
        accuracy_heatmap.quadrant_distribution_pct.bottom_left = (q_bl / hm_w_sum) as f32;
        accuracy_heatmap.quadrant_distribution_pct.bottom_right = (q_br / hm_w_sum) as f32;

        accuracy_heatmap.radial_zone_pct.bullseye_0_to_0_33 = (z_bull / hm_w_sum) as f32;
        accuracy_heatmap.radial_zone_pct.inner_ring_0_33_to_0_66 = (z_inner / hm_w_sum) as f32;
        accuracy_heatmap.radial_zone_pct.outer_edge_0_66_to_1_0 = (z_outer / hm_w_sum) as f32;
        accuracy_heatmap.radial_zone_pct.near_miss_1_0_to_1_5 = (z_near / hm_w_sum) as f32;
        accuracy_heatmap.radial_zone_pct.far_miss_gt_1_5 = (z_far / hm_w_sum) as f32;

        accuracy_heatmap.miss_direction_rose_deg.e_0 = (rose[0] / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_direction_rose_deg.ne_45 = (rose[1] / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_direction_rose_deg.n_90 = (rose[2] / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_direction_rose_deg.nw_135 = (rose[3] / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_direction_rose_deg.w_180 = (rose[4] / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_direction_rose_deg.sw_225 = (rose[5] / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_direction_rose_deg.s_270 = (rose[6] / miss_w_sum.max(1.0)) as f32;
        accuracy_heatmap.miss_direction_rose_deg.se_315 = (rose[7] / miss_w_sum.max(1.0)) as f32;

        if has_merged_grid && merged_total_samples > 0 {
            accuracy_heatmap.tracking_density_grid = Some(TrackingHeatmapGrid {
                grid_size: DEFAULT_DENSITY_GRID_SIZE,
                extent_r: DEFAULT_DENSITY_GRID_EXTENT_R,
                total_samples: merged_total_samples,
                in_bounds_samples: merged_in_bounds,
                cells: merged_cells,
            });
        }
    } else {
        accuracy_heatmap.coordinate_system = reports[0].accuracy_heatmap.coordinate_system.clone();
    }

    // 汇总多局主目标碰撞体形态（取众数）与平均纵横比：
    // 新局按实测 primary_collider_kind / primary_target_aspect 统计，
    // 旧局由 resolve_report_collider_kind 按场景名回填，避免聚合视图退回 Sphere。
    let mut agg_kind_counts = [0usize; 3];
    let mut agg_aspect_sum = 0.0_f64;
    let mut agg_aspect_cnt = 0_usize;
    for r in reports {
        let kind = resolve_report_collider_kind(r) as usize;
        if kind < 3 {
            agg_kind_counts[kind] += 1;
        }
        let aspect = if kind == replay_collider_kind::CAPSULE as usize {
            resolve_report_target_aspect(r)
        } else {
            r.accuracy_heatmap.primary_target_aspect
        };
        if aspect > 0.01 && aspect.is_finite() {
            agg_aspect_sum += aspect as f64;
            agg_aspect_cnt += 1;
        }
    }
    accuracy_heatmap.primary_collider_kind = if agg_kind_counts[2] >= agg_kind_counts[1]
        && agg_kind_counts[2] > agg_kind_counts[0]
    {
        replay_collider_kind::BOX
    } else if agg_kind_counts[1] > agg_kind_counts[0] {
        replay_collider_kind::CAPSULE
    } else {
        replay_collider_kind::SPHERE
    };
    if agg_aspect_cnt > 0 {
        accuracy_heatmap.primary_target_aspect =
            (agg_aspect_sum / agg_aspect_cnt as f64) as f32;
    }
    (accuracy_heatmap, valid_3d_runs)
}

pub(super) fn chronological_shots(reports: &mut [AiCoachSessionReport], is_beam_agg: bool) -> Vec<crate::types::ShotEventRecord> {
    // 3. 拼接离散事件（跟枪光束局保持为空以免数万条逐 tick 污染图表）
    let mut shot_events = Vec::new();
    if !is_beam_agg {
        shot_events.reserve_exact(reports.iter()
            .filter(|r| !is_backfill_coordinate_system(&r.accuracy_heatmap.coordinate_system))
            .map(|r| r.shot_events.len())
            .sum());
        let mut t_offset_ms = 0.0_f64;
        let mut next_id = 1_u32;
        for r in reports {
            if is_backfill_coordinate_system(&r.accuracy_heatmap.coordinate_system) {
                continue;
            }
            let mut max_ev_t = 0.0_f64;
            for mut ev in std::mem::take(&mut r.shot_events) {
                max_ev_t = max_ev_t.max(ev.t_ms);
                ev.shot_id = next_id;
                ev.t_ms += t_offset_ms;
                shot_events.push(ev);
                next_id = next_id.saturating_add(1);
            }
            let run_ms = (r.session_meta.duration_sec * 1000.0).max(max_ev_t + 500.0);
            t_offset_ms += run_ms;
        }
    }
    shot_events
}

pub(super) fn flick_and_reaction(reports: &[AiCoachSessionReport]) -> (FlickKinetics, ReactionTimeFunnelMs, DirectionalAnisotropy8Way) {
    // 4. 甩枪动力学与四段反应漏斗加权汇总
    let mut flick_n_sum = 0_u32;
    let mut flick_w_sum = 0.0_f64;
    let mut fk_ang = 0.0_f64;
    let mut fk_vel = 0.0_f64;
    let mut fk_ont = 0.0_f64;
    let mut fk_over = 0.0_f64;
    let mut fk_under = 0.0_f64;
    let mut fk_over_mag = 0.0_f64;
    let mut fk_under_mag = 0.0_f64;
    let mut fk_micro_ms = 0.0_f64;

    let mut rf_w_sum = 0.0_f64;
    let mut rf_ttfm = 0.0_f64;
    let mut rf_prim = 0.0_f64;
    let mut rf_micro = 0.0_f64;
    let mut rf_trig = 0.0_f64;
    let mut rf_tot = 0.0_f64;

    for r in reports {
        // 反应漏斗基于全部分析事件，甩枪统计另有角度筛选，二者分母不可混用。
        let rf = &r.reaction_time_funnel_ms;
        if rf.total_ttfs_avg > 0.0 && !is_beam_tick_session(r) {
            let w = r.shot_events.len() as f64;
            rf_w_sum += w;
            rf_ttfm += rf.ttfm_visual_confirmation_avg as f64 * w;
            rf_prim += rf.primary_flick_transit_avg as f64 * w;
            rf_micro += rf.micro_correction_avg as f64 * w;
            rf_trig += rf.trigger_confirmation_delay_avg as f64 * w;
            rf_tot += rf.total_ttfs_avg as f64 * w;
        }
        let fk = &r.flick_kinetics;
        let n = fk.total_flicks_analyzed;
        if n == 0 {
            continue;
        }
        let w = n as f64;
        flick_n_sum = flick_n_sum.saturating_add(n);
        flick_w_sum += w;
        fk_ang += fk.avg_flick_angle_deg as f64 * w;
        fk_vel += fk.avg_peak_angular_velocity_deg_s as f64 * w;
        fk_ont += fk.initial_landing_classification_pct.on_target_initial as f64 * w;
        let over = fk.initial_landing_classification_pct.overshoot as f64 * w;
        let under = fk.initial_landing_classification_pct.undershoot as f64 * w;
        fk_over += over;
        fk_under += under;
        fk_over_mag += fk.avg_overshoot_magnitude_deg as f64 * over;
        fk_under_mag += fk.avg_undershoot_magnitude_deg as f64 * under;
        fk_micro_ms += fk.avg_micro_correction_duration_ms as f64 * w;
    }

    let flick_kinetics = if flick_w_sum > 0.0 {
        let magnitude = |sum, weight| {
            if weight > 0.0 {
                (sum / weight) as f32
            } else {
                0.0
            }
        };
        FlickKinetics {
            miss_timing_breakdown: aggregate_miss_timing(reports),
            total_flicks_analyzed: flick_n_sum,
            avg_flick_angle_deg: (fk_ang / flick_w_sum) as f32,
            avg_peak_angular_velocity_deg_s: (fk_vel / flick_w_sum) as f32,
            initial_landing_classification_pct: crate::types::InitialLandingClassificationPct {
                on_target_initial: (fk_ont / flick_w_sum) as f32,
                overshoot: (fk_over / flick_w_sum) as f32,
                undershoot: (fk_under / flick_w_sum) as f32,
            },
            avg_overshoot_magnitude_deg: magnitude(fk_over_mag, fk_over),
            avg_undershoot_magnitude_deg: magnitude(fk_under_mag, fk_under),
            avg_micro_correction_duration_ms: (fk_micro_ms / flick_w_sum) as f32,
        }
    } else {
        FlickKinetics::default()
    };
    let reaction_time_funnel_ms = if rf_w_sum > 0.0 {
        ReactionTimeFunnelMs {
            ttfm_visual_confirmation_avg: (rf_ttfm / rf_w_sum) as f32,
            primary_flick_transit_avg: (rf_prim / rf_w_sum) as f32,
            micro_correction_avg: (rf_micro / rf_w_sum) as f32,
            trigger_confirmation_delay_avg: (rf_trig / rf_w_sum) as f32,
            total_ttfs_avg: (rf_tot / rf_w_sum) as f32,
        }
    } else {
        ReactionTimeFunnelMs::default()
    };

    // 5. 点击八方向极坐标矩阵汇总
    let directional_anisotropy_8way = DirectionalAnisotropy8Way {
        e: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.e).collect::<Vec<_>>()),
        ne: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.ne).collect::<Vec<_>>()),
        n: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.n).collect::<Vec<_>>()),
        nw: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.nw).collect::<Vec<_>>()),
        w: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.w).collect::<Vec<_>>()),
        sw: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.sw).collect::<Vec<_>>()),
        s: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.s).collect::<Vec<_>>()),
        se: aggregate_click_sector(&reports.iter().map(|r| &r.directional_anisotropy_8way.se).collect::<Vec<_>>()),
    };
    (flick_kinetics, reaction_time_funnel_ms, directional_anisotropy_8way)
}

pub(super) fn tracking(reports: &[AiCoachSessionReport]) -> TrackingAnalysis {
    // 6. 跟靶分析与目标运动八方向合并
    let mut advanced = TrackingAnalysis::default();
    let mut tr_w_sum = 0.0_f64;
    let mut tr_gain_w = 0.0_f64;
    let mut tr_gain = 0.0_f64;
    let mut tr_p25 = 0.0_f64;
    let mut tr_p75 = 0.0_f64;
    let mut tr_p_cnt = 0.0_f64;
    let mut tr_lat_w = 0.0_f64;
    let mut tr_lat = 0.0_f64;
    let mut tr_rmse_sq = 0.0_f64;
    let mut tr_tot = 0.0_f64;
    let mut tr_max_streak_ms = 0.0_f32;
    let mut tr_cross_sq_sum = 0.0_f64;
    let mut tr_cross_w_sum = 0.0_f64;
    let mut d8_list: Vec<&TrackingDirectional8Way> = Vec::new();

    for r in reports {
        let tr = &r.tracking_analysis;
        if !tr.applicable {
            continue;
        }
        let w = r.session_meta.duration_sec.max(1.0);
        tr_w_sum += w;
        advanced.observed_ms += tr.observed_ms;
        advanced.core_tracking_pct += tr.core_tracking_pct * tr.observed_ms;
        advanced.edge_tracking_pct += tr.edge_tracking_pct * tr.observed_ms;
        if tr.exits_by_position {
            advanced.exits_by_position = true;
            advanced.exit_count += tr.exit_count;
            advanced.leading_exit_pct += tr.leading_exit_pct * tr.exit_count as f32;
            advanced.lagging_exit_pct += tr.lagging_exit_pct * tr.exit_count as f32;
        }
        advanced.reacquisition_count += tr.reacquisition_count;
        advanced.avg_reacquisition_ms += tr.avg_reacquisition_ms * tr.reacquisition_count as f32;
        advanced.reversal_count += tr.reversal_count;
        advanced.reactive_count += tr.reactive_count;
        advanced.anticipation_reversal_pct +=
            tr.anticipation_reversal_pct * tr.reversal_count as f32;
        advanced.reversal_reaction_latency_ms_avg +=
            tr.reversal_reaction_latency_ms_avg * tr.reactive_count as f32;
        advanced.steady_tracking_sec += tr.steady_tracking_sec;
        advanced.unprompted_reversal_count += tr.unprompted_reversal_count;
        advanced.unprompted_reversal_off_target_ms += tr.unprompted_reversal_off_target_ms;
        advanced.steady_center_crossings += tr.steady_center_crossings;
        if tr.directional_reacquisition_count > 0 {
            advanced.directional_reacquisition_count += tr.directional_reacquisition_count;
            advanced.recovery_overshoot_count += tr.recovery_overshoot_count;
        }
        if tr.cross_track_observed_sec > 0.0 {
            let sw = f64::from(tr.cross_track_observed_sec);
            tr_cross_sq_sum += f64::from(tr.cross_track_rmse_r).powi(2) * sw;
            tr_cross_w_sum += sw;
        }
        tr_rmse_sq += (tr.steady_state_rmse_deg as f64).powi(2) * w;
        tr_tot += tr.time_on_target_pct as f64 * w;
        if tr.max_on_target_streak_ms > tr_max_streak_ms {
            tr_max_streak_ms = tr.max_on_target_streak_ms;
        }
        if has_tracking_gain(tr) {
            tr_gain_w += w;
            tr_gain += tr.velocity_gain_mean as f64 * w;
        }
        if let Some([p25, p75]) = tr.velocity_gain_p25_p75 {
            tr_p_cnt += w;
            tr_p25 += p25 as f64 * w;
            tr_p75 += p75 as f64 * w;
        }
        if tr.reversal_reaction_latency_ms_avg > 0.0 {
            tr_lat_w += w;
            tr_lat += tr.reversal_reaction_latency_ms_avg as f64 * w;
        }
        if let Some(ref d8) = tr.directional_8way {
            d8_list.push(d8);
        }
    }

    advanced.core_tracking_pct /= advanced.observed_ms.max(1.0);
    advanced.edge_tracking_pct /= advanced.observed_ms.max(1.0);
    advanced.leading_exit_pct /= advanced.exit_count.max(1) as f32;
    advanced.lagging_exit_pct /= advanced.exit_count.max(1) as f32;
    advanced.avg_reacquisition_ms /= advanced.reacquisition_count.max(1) as f32;
    advanced.anticipation_reversal_pct /= advanced.reversal_count.max(1) as f32;
    advanced.cross_track_observed_sec = tr_cross_w_sum as f32;
    advanced.cross_track_rmse_r = if tr_cross_w_sum > 0.0 {
        (tr_cross_sq_sum / tr_cross_w_sum).sqrt() as f32
    } else {
        0.0
    };
    let tracking_analysis = if tr_w_sum > 0.0 {
        let directional_8way = if !d8_list.is_empty() {
            Some(TrackingDirectional8Way {
                e: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.e).collect::<Vec<_>>()),
                ne: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.ne).collect::<Vec<_>>()),
                n: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.n).collect::<Vec<_>>()),
                nw: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.nw).collect::<Vec<_>>()),
                w: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.w).collect::<Vec<_>>()),
                sw: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.sw).collect::<Vec<_>>()),
                s: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.s).collect::<Vec<_>>()),
                se: aggregate_tracking_sector(&d8_list.iter().map(|d| &d.se).collect::<Vec<_>>()),
            })
        } else {
            None
        };
        TrackingAnalysis {
            applicable: true,
            velocity_gain_mean: if tr_gain_w > 0.0 {
                (tr_gain / tr_gain_w) as f32
            } else {
                0.0
            },
            velocity_gain_p25_p75: if tr_p_cnt > 0.0 {
                Some([(tr_p25 / tr_p_cnt) as f32, (tr_p75 / tr_p_cnt) as f32])
            } else {
                None
            },
            // 有效折返次数才是分母。新档只有观测时长、没有折返时，仍保留旧档实测值。
            reversal_reaction_latency_ms_avg: if advanced.reactive_count > 0 {
                advanced.reversal_reaction_latency_ms_avg / advanced.reactive_count as f32
            } else if tr_lat_w > 0.0 {
                (tr_lat / tr_lat_w) as f32
            } else {
                0.0
            },
            steady_state_rmse_deg: (tr_rmse_sq / tr_w_sum).sqrt() as f32,
            time_on_target_pct: if reports
                .iter()
                .filter(|r| r.tracking_analysis.applicable)
                .all(|r| r.tracking_analysis.observed_ms > 0.0)
            {
                advanced.core_tracking_pct + advanced.edge_tracking_pct
            } else {
                (tr_tot / tr_w_sum) as f32
            },
            max_on_target_streak_ms: tr_max_streak_ms,
            directional_8way,
            ..advanced
        }
    } else {
        TrackingAnalysis::default()
    };
    tracking_analysis
}

pub(super) fn mechanics_and_switching(reports: &[AiCoachSessionReport], is_beam_agg: bool) -> (SmoothnessAndMechanics, TargetSwitching) {
    // 7. 平滑度、准心移速、点击牵拉与转火效率合并
    let mut sm_w = 0.0_f64;
    let mut ldlj_sum = 0.0_f64;
    let mut cv_sum = 0.0_f64;
    let mut tremor_sum = 0.0_f64;
    let mut vel_w = 0.0_f64;
    let mut avg_vel_sum = 0.0_f64;
    let mut max_vel_peak = 0.0_f32;
    let mut drift_w = 0.0_f64;
    let mut drift_sum = 0.0_f64;
    let mut tension_misses_sum = 0_u32;
    let mut dir_counts: BTreeMap<String, usize> = BTreeMap::new();

    let mut sw_eff_w = 0.0_f64;
    let mut sw_eff = 0.0_f64;
    let mut sw_nn_w = 0.0_f64;
    let mut sw_nn = 0.0_f64;
    let mut sw_over_w = 0.0_f64;
    let mut sw_over = 0.0_f64;

    for r in reports {
        let w = r.session_meta.duration_sec.max(1.0);
        if has_smoothness_metrics(r) {
            let sm = &r.smoothness_and_mechanics;
            sm_w += w;
            ldlj_sum += sm.log_dimensionless_jerk_avg as f64 * w;
            cv_sum += sm.velocity_cv_steady as f64 * w;
            tremor_sum += sm.high_freq_tremor_8_25hz_power_ratio as f64 * w;
        }
        if let Some((avg_spd, max_spd)) = resolve_crosshair_angular_speed_deg_s(r, None) {
            vel_w += w;
            avg_vel_sum += avg_spd as f64 * w;
            if max_spd > max_vel_peak {
                max_vel_peak = max_spd;
            }
        }
        let cd = &r.smoothness_and_mechanics.click_disturbance;
        // 与逐发事件拼接保持相同样本集，真实零漂移也参与平均。
        if !is_beam_agg
            && has_shot_events(r)
            && !is_backfill_coordinate_system(&r.accuracy_heatmap.coordinate_system)
        {
            let dw = r.shot_events.len() as f64;
            drift_w += dw;
            drift_sum += cd.avg_pre_click_12ms_drift_norm as f64 * dw;
            tension_misses_sum =
                tension_misses_sum.saturating_add(cd.click_tension_induced_misses_count);
        }
        let d_trimmed = cd.dominant_pull_direction.trim();
        if !d_trimmed.is_empty() && d_trimmed != "NONE" {
            *dir_counts.entry(d_trimmed.to_string()).or_insert(0) += 1;
        }

        let sw = &r.target_switching;
        let kw = r.overall_summary.kills_total.max(1) as f64;
        if sw.avg_path_efficiency_ratio > 0.0 {
            sw_eff_w += kw;
            sw_eff += sw.avg_path_efficiency_ratio as f64 * kw;
        }
        if sw.nearest_neighbor_selection_optimality_pct > 0.0 {
            sw_nn_w += kw;
            sw_nn += sw.nearest_neighbor_selection_optimality_pct as f64 * kw;
        }
        if sw.avg_overkill_stop_delay_ms > 0.0 {
            sw_over_w += kw;
            sw_over += sw.avg_overkill_stop_delay_ms as f64 * kw;
        }
    }

    let dominant_pull_direction = dir_counts
        .into_iter()
        .max_by_key(|(_, c)| *c)
        .map(|(k, _)| k)
        .unwrap_or_default();

    let smoothness_and_mechanics = SmoothnessAndMechanics {
        log_dimensionless_jerk_avg: if sm_w > 0.0 {
            (ldlj_sum / sm_w) as f32
        } else {
            0.0
        },
        velocity_cv_steady: if sm_w > 0.0 {
            (cv_sum / sm_w) as f32
        } else {
            0.0
        },
        high_freq_tremor_8_25hz_power_ratio: if sm_w > 0.0 {
            (tremor_sum / sm_w) as f32
        } else {
            0.0
        },
        click_disturbance: if is_beam_agg {
            ClickDisturbance::default()
        } else {
            ClickDisturbance {
                avg_pre_click_12ms_drift_norm: if drift_w > 0.0 {
                    (drift_sum / drift_w) as f32
                } else {
                    0.0
                },
                click_tension_induced_misses_count: tension_misses_sum,
                dominant_pull_direction,
            }
        },
        avg_angular_velocity_deg_s: if vel_w > 0.0 {
            (avg_vel_sum / vel_w) as f32
        } else {
            0.0
        },
        max_angular_velocity_deg_s: max_vel_peak,
    };

    let target_switching = TargetSwitching {
        avg_path_efficiency_ratio: if sw_eff_w > 0.0 {
            (sw_eff / sw_eff_w) as f32
        } else {
            0.0
        },
        avg_overkill_stop_delay_ms: if sw_over_w > 0.0 {
            (sw_over / sw_over_w) as f32
        } else {
            0.0
        },
        nearest_neighbor_selection_optimality_pct: if sw_nn_w > 0.0 {
            (sw_nn / sw_nn_w) as f32
        } else {
            0.0
        },
    };
    (smoothness_and_mechanics, target_switching)
}

pub(super) fn fatigue_windows(reports: &[AiCoachSessionReport]) -> Vec<FatigueSegment> {
    // 8. 无开火窗不参与疲劳统计。按等长窗口的原始序号对齐，不能用压缩后的数组下标。
    let mut windows = BTreeMap::<usize, Vec<&FatigueSegment>>::new();
    for r in reports {
        for (i, seg) in r.intra_run_fatigue_segments.iter().enumerate() {
            let [start, end] = seg.window_sec;
            let index = if end > start {
                (start / (end - start)).round() as usize
            } else {
                i // 旧档没有有效的窗口边界
            };
            windows.entry(index).or_default().push(seg);
        }
    }
    let mut intra_run_fatigue_segments = Vec::with_capacity(windows.len());
    for group in windows.values() {
        let n = group.len() as f64;
        let mean =
            |value: fn(&FatigueSegment) -> f64| group.iter().map(|s| value(s)).sum::<f64>() / n;
        let mut ttk_sum = 0.0_f64;
        let mut ttk_count = 0;
        for s in group {
            if s.avg_ttk_ms > 0.0 {
                ttk_sum += s.avg_ttk_ms as f64;
                ttk_count += 1;
            }
        }
        intra_run_fatigue_segments.push(FatigueSegment {
            window_sec: [mean(|s| s.window_sec[0]), mean(|s| s.window_sec[1])],
            acc_pct: mean(|s| s.acc_pct as f64) as f32,
            avg_ttk_ms: (ttk_sum / ttk_count.max(1) as f64) as f32,
            ldlj: mean(|s| s.ldlj as f64) as f32,
            ttfm_ms: mean(|s| s.ttfm_ms as f64) as f32,
        });
    }
    intra_run_fatigue_segments
}
