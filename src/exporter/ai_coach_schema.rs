use crate::analytics::{
    flick_analyzer::analyze_flicks,
    heatmap::compute_accuracy_heatmap,
    reaction_analyzer::{compute_fatigue_segments, compute_reaction_funnel},
    smoothness_analyzer::analyze_smoothness,
    switching_analyzer::{analyze_target_switching, detect_kills},
    tracking_analyzer::analyze_tracking,
};
use crate::math::{kinematics::compute_kinematics, projection_3d::detect_and_project_shots};
use crate::types::{
    AiCoachSessionReport, IntegrityCheck, OfficialPerfSummary, OverallSummary, SessionMeta,
    ShotEventRecord, WorldFrameSnapshot,
};

fn percentile_f32(sorted: &[f32], p: f64) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let idx = p.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    let frac = (idx - lo as f64) as f32;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

/// 估算 RawInput 有效上报率（Hz）：统计存在非零鼠标位移的帧率或与采样率对齐
fn estimate_raw_input_rate_hz(frames: &[WorldFrameSnapshot], sampling_rate_hz: f32) -> f32 {
    if frames.len() < 2 {
        return sampling_rate_hz;
    }
    let duration_s = (frames.last().unwrap().timestamp_ms - frames.first().unwrap().timestamp_ms)
        * 1e-3;
    if duration_s <= 1e-6 {
        return sampling_rate_hz;
    }
    let nonzero_mouse_frames = frames
        .iter()
        .filter(|f| f.mouse_dx != 0 || f.mouse_dy != 0)
        .count();
    if nonzero_mouse_frames == 0 {
        sampling_rate_hz
    } else {
        let active_rate = (nonzero_mouse_frames as f64 / duration_s) as f32;
        // 若多数帧均有 RawInput 计数，说明底层轮询率至少达到采样率
        active_rate.max(sampling_rate_hz)
    }
}

/// KovaaK's 瞄准遥测纯算法解算层总入口
pub fn analyze_session(
    frames: &[WorldFrameSnapshot],
    perf: Option<&OfficialPerfSummary>,
) -> AiCoachSessionReport {
    let kin = compute_kinematics(frames);
    let detected_shots = detect_and_project_shots(frames);
    let kills = detect_kills(frames, &detected_shots);

    let accuracy_heatmap = compute_accuracy_heatmap(&detected_shots);
    let (analyzed_flicks, flick_kinetics, directional_anisotropy_8way) =
        analyze_flicks(frames, &kin, &detected_shots);
    let reaction_time_funnel_ms = compute_reaction_funnel(&analyzed_flicks);
    let tracking_analysis = analyze_tracking(frames, &kin);
    let (smoothness_and_mechanics, per_shot_drifts) =
        analyze_smoothness(frames, &kin, &analyzed_flicks);
    let target_switching = analyze_target_switching(frames, &analyzed_flicks, &kills);
    let intra_run_fatigue_segments = compute_fatigue_segments(frames, &analyzed_flicks, &kills);

    // 汇总每发开火明细记录
    let mut shot_events = Vec::with_capacity(analyzed_flicks.len());
    for (idx, item) in analyzed_flicks.iter().enumerate() {
        let drift = per_shot_drifts.get(idx).copied().unwrap_or(0.0);
        shot_events.push(ShotEventRecord {
            shot_id: item.shot.shot_id,
            t_ms: item.shot.timestamp_ms,
            is_hit: item.shot.is_hit,
            u_norm: item.shot.projection.u_norm,
            v_norm: item.shot.projection.v_norm,
            r_norm: item.shot.projection.r_norm,
            target_dist_cm: item.shot.projection.target_dist_cm,
            target_radius_cm: item.shot.projection.target_radius_cm,
            flick_angle_deg: item.sub.flick_angle_deg,
            direction_sector: item.sub.direction_sector.clone(),
            ttfm_ms: item.sub.ttfm_ms,
            primary_flick_ms: item.sub.primary_flick_ms,
            micro_corr_ms: item.sub.micro_corr_ms,
            trigger_delay_ms: item.sub.trigger_delay_ms,
            landing_type: item.sub.landing_type.as_str().to_string(),
            landing_ratio: item.sub.landing_ratio,
            path_eff: item.sub.path_eff,
            pre_click_drift_norm: drift,
        });
    }

    // 统计遥测总开火与总命中
    let telemetry_shots_fired = detected_shots.len() as u32;
    let telemetry_shots_hit = detected_shots.iter().filter(|s| s.is_hit).count() as u32;

    let duration_sec_telemetry = if frames.len() >= 2 {
        ((frames.last().unwrap().timestamp_ms - frames.first().unwrap().timestamp_ms) * 1e-3)
            .max(0.0)
    } else {
        0.0
    };

    let fov_horizontal = frames.first().map(|f| f.cam_fov).unwrap_or(103.0);
    let sampling_rate_hz = kin.sampling_rate_hz as f32;
    let raw_input_rate_hz = estimate_raw_input_rate_hz(frames, sampling_rate_hz);

    let (session_meta, kills_total, accuracy_pct) = if let Some(p) = perf {
        let acc = if p.official_shots_fired > 0 {
            (p.official_shots_hit as f64 * 100.0 / p.official_shots_fired as f64) as f32
        } else if telemetry_shots_fired > 0 {
            (telemetry_shots_hit as f64 * 100.0 / telemetry_shots_fired as f64) as f32
        } else {
            0.0
        };
        let meta = SessionMeta {
            scenario_name: p.scenario_name.clone(),
            scenario_hash: p.scenario_hash.clone(),
            timestamp_utc: p.timestamp_utc.clone(),
            duration_sec: if p.duration_sec > 0.0 {
                p.duration_sec
            } else {
                duration_sec_telemetry
            },
            sampling_rate_hz,
            raw_input_rate_hz,
            fov_horizontal,
            integrity_check: IntegrityCheck {
                perf_file_matched: p.perf_file_matched,
                official_shots_fired: p.official_shots_fired,
                telemetry_shots_fired,
                official_shots_hit: p.official_shots_hit,
                telemetry_shots_hit,
                official_score: p.official_score,
            },
        };
        let total_kills = if p.official_kills > 0 {
            p.official_kills
        } else {
            kills.len() as u32
        };
        (meta, total_kills, acc)
    } else {
        let acc = if telemetry_shots_fired > 0 {
            (telemetry_shots_hit as f64 * 100.0 / telemetry_shots_fired as f64) as f32
        } else {
            0.0
        };
        let meta = SessionMeta {
            scenario_name: "Unknown".to_string(),
            scenario_hash: String::new(),
            timestamp_utc: String::new(),
            duration_sec: duration_sec_telemetry,
            sampling_rate_hz,
            raw_input_rate_hz,
            fov_horizontal,
            integrity_check: IntegrityCheck {
                perf_file_matched: false,
                official_shots_fired: 0,
                telemetry_shots_fired,
                official_shots_hit: 0,
                telemetry_shots_hit,
                official_score: 0.0,
            },
        };
        (meta, kills.len() as u32, acc)
    };

    // TTK 均值、中位数、P90
    let mut ttks: Vec<f32> = kills.iter().filter_map(|k| k.ttk_ms).collect();
    ttks.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let avg_ttk_ms = if !ttks.is_empty() {
        (ttks.iter().map(|&v| v as f64).sum::<f64>() / ttks.len() as f64) as f32
    } else {
        0.0
    };
    let median_ttk_ms = percentile_f32(&ttks, 0.50);
    let p90_ttk_ms = percentile_f32(&ttks, 0.90);

    let overall_summary = OverallSummary {
        accuracy_pct,
        kills_total,
        avg_ttk_ms,
        median_ttk_ms,
        p90_ttk_ms,
    };

    AiCoachSessionReport {
        schema_version: "1.0.0".to_string(),
        session_meta,
        overall_summary,
        accuracy_heatmap,
        flick_kinetics,
        reaction_time_funnel_ms,
        tracking_analysis,
        smoothness_and_mechanics,
        target_switching,
        directional_anisotropy_8way,
        intra_run_fatigue_segments,
        shot_events,
    }
}
