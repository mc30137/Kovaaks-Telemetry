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

/// 计算帧序列中武器计数器的累计正向增量跨度 `(fired_span, hit_span)`。
/// 用于连续光束/追踪武器（~50Hz 批量写内存，每批 ~10 tick）的对账口径对齐。
fn compute_counter_spans(frames: &[WorldFrameSnapshot]) -> (u32, u32) {
    let mut fired_span = 0u32;
    let mut hit_span = 0u32;
    for w in frames.windows(2) {
        if w[1].shots_fired_total > w[0].shots_fired_total {
            fired_span =
                fired_span.saturating_add(w[1].shots_fired_total - w[0].shots_fired_total);
        }
        if w[1].shots_hit_total > w[0].shots_hit_total {
            hit_span = hit_span.saturating_add(w[1].shots_hit_total - w[0].shots_hit_total);
        }
    }
    (fired_span, hit_span)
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

    // 汇总每发开火明细记录（光束场景下保持 ~50Hz 批事件采样点，供热力图与时间轴使用）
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

    // 统计遥测总开火与总命中：
    // 点击/常规场景下每次开火计数器 +1，event_fired == counter_fired_span；
    // 连续光束武器（如 Whisphere）下游戏按 ~50Hz 批量写入计数器（每次 +10），
    // 当 counter_fired_span > event_fired * 2 时，IntegrityCheck 采用帧计数器跨度对账。
    let event_fired = detected_shots.len() as u32;
    let event_hit = detected_shots.iter().filter(|s| s.is_hit).count() as u32;
    let (counter_fired_span, counter_hit_span) = compute_counter_spans(frames);
    let (telemetry_shots_fired, telemetry_shots_hit) =
        if counter_fired_span > event_fired.saturating_mul(2) {
            (counter_fired_span, counter_hit_span)
        } else {
            (event_fired, event_hit)
        };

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
        // 当已匹配官方成绩文件（或官方开火计数 > 0）时，无条件信任官方击杀数 p.official_kills
        // （即使 0 击杀连续跟靶场景 p.official_kills == 0，也绝不回退到启发式 kills.len()）；
        // 仅在未匹配官方成绩时才回退启发式击杀数。
        let total_kills = if p.perf_file_matched || p.official_shots_fired > 0 {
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

    // TTK 均值、中位数、P90：
    // 若 kills_total == 0（如 0 击杀连续跟靶局），三项 TTK 指标强制归零，
    // 忽略启发式 detect_kills 因单帧位移 >50cm 误触发的伪击杀事件。
    let (avg_ttk_ms, median_ttk_ms, p90_ttk_ms) = if kills_total == 0 {
        (0.0, 0.0, 0.0)
    } else {
        let mut ttks: Vec<f32> = kills.iter().filter_map(|k| k.ttk_ms).collect();
        ttks.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let avg = if !ttks.is_empty() {
            (ttks.iter().map(|&v| v as f64).sum::<f64>() / ttks.len() as f64) as f32
        } else {
            0.0
        };
        (avg, percentile_f32(&ttks, 0.50), percentile_f32(&ttks, 0.90))
    };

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
        // 临时占位：光束会话判定逻辑随任务书（一）完整文件应用后替换（当前回传文件被截断）
        is_beam_tracking_session: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::BotSnapshot;

    /// 验证连续光束武器（~50Hz 批量写入，每次 +10 发）下：
    /// `shot_events` 保持 ~50Hz 批事件列表，而 `integrity_check` 采用帧计数器总跨度（span）对账。
    #[test]
    fn test_beam_weapon_batched_counter_integrity_uses_span() {
        let bot = BotSnapshot {
            actor_id: 5001,
            pos: [3000.0, 0.0, 0.0],
            vel: [0.0, 400.0, 0.0],
            radius: 70.0,
            half_height: 70.0,
            health: 100.0,
            max_health: 100.0,
        };

        // 构造 301 帧（600ms @ 500Hz）：每 10 帧（20ms）批量增加 10 发开火、4 发命中，共 30 批 = 300 发 / 120 命中
        let mut frames = Vec::with_capacity(301);
        let mut fired = 0u32;
        let mut hit = 0u32;
        for i in 0..=300 {
            if i > 0 && i % 10 == 0 {
                fired += 10;
                hit += 4;
            }
            let mut f = WorldFrameSnapshot {
                timestamp_ms: i as f64 * 2.0,
                cam_pos: [0.0, 0.0, 0.0],
                cam_rot: [0.0, 0.0, 0.0],
                cam_fov: 103.0,
                lmb_pressed: true,
                shots_fired_total: fired,
                shots_hit_total: hit,
                damage_total: hit as f32,
                active_bots_count: 1,
                ..Default::default()
            };
            f.bots[0] = bot;
            frames.push(f);
        }

        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            scenario_name: "Whisphere Viscose Easier".to_string(),
            scenario_hash: "684cf97b1840961fa62be90b299754fd".to_string(),
            timestamp_utc: "2026-11-22T20:10:16Z".to_string(),
            duration_sec: 0.6,
            official_shots_fired: 300,
            official_shots_hit: 120,
            official_kills: 0,
            official_score: 120.0,
        };

        let report = analyze_session(&frames, Some(&perf));
        assert_eq!(
            report.shot_events.len(),
            30,
            "shot_events 应保留 30 个 ~50Hz 批量采样点"
        );
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_fired, 300,
            "光束场景 telemetry_shots_fired 应采用帧计数器 span (300)"
        );
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_hit, 120,
            "光束场景 telemetry_shots_hit 应采用帧计数器 span (120)"
        );
    }

    /// 验证当官方成绩已匹配且 `official_kills == 0`（如 0 击杀连续跟靶场景 `VT Controlsphere`）时：
    /// 即使帧序列中 Bot 坐标发生 >50cm 跳变触发启发式伪击杀，导出报告的
    /// `overall_summary.kills_total` 仍严格为 `0`，且 `avg_ttk_ms / median_ttk_ms / p90_ttk_ms` 强制归零。
    #[test]
    fn test_zero_official_kills_suppresses_heuristic_false_kills() {
        let base_bot = BotSnapshot {
            actor_id: 6001,
            pos: [1000.0, 0.0, 0.0],
            vel: [0.0, 200.0, 0.0],
            radius: 50.0,
            half_height: 50.0,
            health: 100.0,
            max_health: 100.0,
        };

        let mut frames = Vec::with_capacity(200);
        let mut fired = 0u32;
        let mut hit = 0u32;
        for i in 0..200 {
            let mut bot = base_bot;
            // 在第 20 帧与第 80 帧连续命中同一目标，并在第 80 帧及第 150 帧制造 >50cm 单帧坐标跳变，
            // 使启发式 detect_kills 产生伪击杀与非零 TTK 样本
            if i == 20 || i == 80 || i == 110 || i == 150 {
                fired += 1;
                hit += 1;
            }
            if i >= 80 && i < 150 {
                bot.pos = [1000.0, 400.0, 0.0]; // 单帧位移 400cm (> 50cm)
            } else if i >= 150 {
                bot.pos = [1000.0, -400.0, 0.0]; // 再次单帧位移 800cm (> 50cm)
            }
            let mut f = WorldFrameSnapshot {
                timestamp_ms: i as f64 * 2.0,
                cam_pos: [0.0, 0.0, 0.0],
                cam_rot: [0.0, 0.0, 0.0],
                cam_fov: 103.0,
                lmb_pressed: true,
                shots_fired_total: fired,
                shots_hit_total: hit,
                damage_total: hit as f32,
                active_bots_count: 1,
                ..Default::default()
            };
            f.bots[0] = bot;
            frames.push(f);
        }

        // 对照组：无官方 perf 时，启发式 detect_kills 会因 >50cm 跳变误检出伪击杀
        let unverified_report = analyze_session(&frames, None);
        assert!(
            unverified_report.overall_summary.kills_total > 0,
            "对照组在无官方 perf 时应触发启发式击杀"
        );

        // 实验组：官方 perf 已匹配且 official_kills == 0，必须压制启发式伪击杀并将 TTK 归零
        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            scenario_name: "VT Controlsphere Viscose Easier".to_string(),
            scenario_hash: "2458be04be3c4d6923295d790c3e7e06".to_string(),
            timestamp_utc: "2026-11-22T20:32:57Z".to_string(),
            duration_sec: 0.4,
            official_shots_fired: 4,
            official_shots_hit: 4,
            official_kills: 0,
            official_score: 400.0,
        };

        let report = analyze_session(&frames, Some(&perf));
        assert_eq!(
            report.overall_summary.kills_total, 0,
            "已匹配官方 0 击杀的跟靶局不得回退到启发式伪击杀数"
        );
        assert_eq!(
            report.overall_summary.avg_ttk_ms, 0.0,
            "0 击杀跟靶局 avg_ttk_ms 必须强制为 0.0"
        );
        assert_eq!(report.overall_summary.median_ttk_ms, 0.0);
        assert_eq!(report.overall_summary.p90_ttk_ms, 0.0);
    }
}