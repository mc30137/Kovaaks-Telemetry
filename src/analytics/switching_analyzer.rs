use crate::analytics::flick_analyzer::AnalyzedShotFlick;
use crate::math::projection_3d::{
    active_bots, project_aim_onto_bot, sightline_angle_deg, to_f64_3, vec3_norm, vec3_sub,
    DetectedShot,
};
use crate::types::{BotSnapshot, TargetSwitching, WorldFrameSnapshot};

#[derive(Debug, Clone)]
pub struct KillEvent {
    pub frame_idx: usize,
    pub timestamp_ms: f64,
    pub actor_id: u64,
    pub dead_bot_snapshot: BotSnapshot,
    pub ttk_ms: Option<f32>,
    /// 是否为明确确认的击杀（血量归零或连续采样帧中目标消失），用于区分跨缺口启发式推测
    pub confirmed: bool,
}

/// 击杀因果守卫窗口（ms）：击杀判定帧之前这段时间内必须存在射击证据。
///
/// 「目标消失 / 血量归零」本身不是击杀——零开火时的目标槽位换批、回合重置、场景切换
/// 都会让 Bot 从快照里消失（QA-BUG-004：零开火 10s、每 500ms 换一批 Actor 可伪造 304 击杀）。
/// 只有在窗口内观测到开火 / 命中 / 伤害计数增量或左键按下，才认定该消失由射击造成。
const KILL_EVIDENCE_WINDOW_MS: f64 = 250.0;

/// 预计算「射击证据」时间戳（升序）：武器计数器正增量（开火 / 命中 / 伤害）或左键按下。
///
/// 计数器回绕 / 换武器导致读数下降时不算证据（负增量不参与），避免把重置当成射击。
fn collect_shot_evidence_times(frames: &[WorldFrameSnapshot]) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    for k in 1..frames.len() {
        let prev = &frames[k - 1];
        let curr = &frames[k];
        let counter_delta = curr.shots_fired_total > prev.shots_fired_total
            || curr.shots_hit_total > prev.shots_hit_total
            || curr.damage_total > prev.damage_total;
        if counter_delta || curr.lmb_pressed {
            let t = curr.timestamp_ms;
            if t.is_finite() {
                out.push(t);
            }
        }
    }
    out
}

/// 判定 `[start_ms, end_ms]` 窗口内是否存在射击证据（`evidence` 需按时间升序）。
fn has_shot_evidence(evidence: &[f64], start_ms: f64, end_ms: f64) -> bool {
    // 时间轴损坏（非有限时间戳）时退化为「整局至少存在一次射击证据」
    let (start, end) = if start_ms.is_finite() && end_ms.is_finite() {
        (start_ms, end_ms)
    } else {
        (f64::NEG_INFINITY, f64::INFINITY)
    };
    let idx = evidence.partition_point(|t| *t < start);
    evidence.get(idx).is_some_and(|t| *t <= end)
}

/// 从帧序列中检测目标击杀事件（目标消失、血量归零或同 actor_id 瞬移重生）并估算 TTK。
///
/// **因果前置条件**：击杀必须由射击造成——判定帧前 [`KILL_EVIDENCE_WINDOW_MS`]（含跨采集缺口时
/// 向前扩展到上一帧）内必须存在开火 / 命中 / 伤害计数增量或左键按下证据；
/// 否则目标消失只会记为「无射击证据」，不产生击杀事件。
pub fn detect_kills(frames: &[WorldFrameSnapshot], shots: &[DetectedShot]) -> Vec<KillEvent> {
    if frames.len() < 2 {
        return Vec::new();
    }

    let evidence = collect_shot_evidence_times(frames);
    let mut kills = Vec::new();
    let mut last_kill_t_ms: Option<f64> = None;

    for k in 1..frames.len() {
        let dt_ms = frames[k].timestamp_ms - frames[k - 1].timestamp_ms;
        let has_capture_gap = frames[k].capture_gap || !dt_ms.is_finite() || dt_ms > 50.0;
        let prev_bots = active_bots(&frames[k - 1]);
        let curr_bots = active_bots(&frames[k]);

        for prev_bot in prev_bots {
            if prev_bot.health <= 0.0 && prev_bot.max_health > 0.0 {
                continue;
            }
            let (killed, confirmed) = match curr_bots.iter().find(|b| b.actor_id == prev_bot.actor_id) {
                None => (true, !has_capture_gap),
                Some(curr_bot) => {
                    let hp_dropped_to_zero = prev_bot.health > 0.0 && curr_bot.health <= 0.0;
                    // 仅在相邻帧连续且无采集断档时才允许通过 >50cm 位移判定同 Actor 瞬移重生
                    let respawn_jump = !has_capture_gap
                        && vec3_norm(vec3_sub(to_f64_3(curr_bot.pos), to_f64_3(prev_bot.pos)))
                            > 50.0;
                    if hp_dropped_to_zero {
                        (true, true)
                    } else if respawn_jump {
                        (true, false)
                    } else {
                        (false, false)
                    }
                }
            };

            if killed {
                // 因果守卫：窗口起点取上一帧时间戳，覆盖跨采集缺口时缺失的那段时间
                let window_start = frames[k - 1].timestamp_ms - KILL_EVIDENCE_WINDOW_MS;
                if !has_shot_evidence(&evidence, window_start, frames[k].timestamp_ms) {
                    continue;
                }
                let t_kill = frames[k].timestamp_ms;
                // 计算 TTK：优先用距上一次击杀的时间差，首杀用首枪或对局起始到击杀的时间
                let ttk_ms = if let Some(prev_t) = last_kill_t_ms {
                    Some((t_kill - prev_t).max(0.0) as f32)
                } else {
                    let first_ref = shots
                        .iter()
                        .find(|s| s.projection.actor_id == prev_bot.actor_id)
                        .map(|s| s.timestamp_ms)
                        .unwrap_or(frames[0].timestamp_ms);
                    let dt = t_kill - first_ref;
                    if dt > 0.0 {
                        Some(dt as f32)
                    } else {
                        Some((t_kill - frames[0].timestamp_ms).max(0.0) as f32)
                    }
                };
                last_kill_t_ms = Some(t_kill);
                kills.push(KillEvent {
                    frame_idx: k,
                    timestamp_ms: t_kill,
                    actor_id: prev_bot.actor_id,
                    dead_bot_snapshot: *prev_bot,
                    ttk_ms,
                    confirmed,
                });
            }
        }
    }

    kills
}

/// 目标切换分析：平均路径效率、过杀停火延迟、最近邻目标选择最优率
pub fn analyze_target_switching(
    frames: &[WorldFrameSnapshot],
    flicks: &[AnalyzedShotFlick],
    kills: &[KillEvent],
) -> TargetSwitching {
    // 1. 平均路径效率
    let avg_path_efficiency_ratio = if !flicks.is_empty() {
        let sum: f64 = flicks.iter().map(|f| f.sub.path_eff as f64).sum();
        (sum / flicks.len() as f64) as f32
    } else {
        0.0
    };

    // 2. 过杀停火延迟 (Overkill Stop Delay)：
    //    在击杀发生后，若玩家仍按住 LMB 且瞄准点仍停留在已死亡目标位置上，
    //    测量从击杀时刻到松开 LMB 或准星离开已死目标 (r_norm > 1.0) 的耗时
    let mut overkill_delays: Vec<f64> = Vec::new();
    for kill in kills {
        let k = kill.frame_idx;
        if k >= frames.len() || !frames[k].lmb_pressed {
            continue;
        }
        let mut stop_t = frames[k].timestamp_ms;
        for j in (k + 1)..frames.len() {
            let dt = frames[j].timestamp_ms - frames[k].timestamp_ms;
            if dt > 500.0 {
                stop_t = frames[j].timestamp_ms;
                break;
            }
            if !frames[j].lmb_pressed {
                stop_t = frames[j].timestamp_ms;
                break;
            }
            if let Some(proj) = project_aim_onto_bot(
                frames[j].cam_pos,
                frames[j].cam_rot,
                &kill.dead_bot_snapshot,
            ) {
                if proj.r_norm > 1.0 {
                    stop_t = frames[j].timestamp_ms;
                    break;
                }
            } else {
                stop_t = frames[j].timestamp_ms;
                break;
            }
            stop_t = frames[j].timestamp_ms;
        }
        overkill_delays.push((stop_t - frames[k].timestamp_ms).max(0.0));
    }

    let avg_overkill_stop_delay_ms = if !overkill_delays.is_empty() {
        (overkill_delays.iter().sum::<f64>() / overkill_delays.len() as f64) as f32
    } else {
        0.0
    };

    // 3. 最近邻目标选择最优率 (Nearest-Neighbor Selection Optimality)
    let mut switch_total = 0_usize;
    let mut switch_optimal = 0_usize;

    for i in 1..flicks.len() {
        let prev_id = flicks[i - 1].shot.projection.actor_id;
        let curr_id = flicks[i].shot.projection.actor_id;
        if curr_id == prev_id {
            continue;
        }

        let start_idx = flicks[i].sub.segment_start_idx;
        let start_frame = &frames[start_idx];
        let candidates: Vec<&BotSnapshot> = active_bots(start_frame)
            .iter()
            .filter(|b| b.actor_id != prev_id)
            .collect();
        if candidates.len() < 2 {
            continue;
        }

        // 计算切换起点时视线到每个候选目标的夹角
        let mut min_ang = f64::INFINITY;
        let mut chosen_ang = None;
        for b in &candidates {
            let ang = sightline_angle_deg(start_frame.cam_pos, start_frame.cam_rot, b.pos);
            if ang < min_ang {
                min_ang = ang;
            }
            if b.actor_id == curr_id {
                chosen_ang = Some(ang);
            }
        }

        if let Some(c_ang) = chosen_ang {
            switch_total += 1;
            // 允许 1.5° 容差视为最优最近邻选择
            if (c_ang - min_ang) <= 1.5 {
                switch_optimal += 1;
            }
        }
    }

    let nearest_neighbor_selection_optimality_pct = if switch_total > 0 {
        (switch_optimal as f64 * 100.0 / switch_total as f64) as f32
    } else {
        0.0
    };

    TargetSwitching {
        avg_path_efficiency_ratio,
        avg_overkill_stop_delay_ms,
        nearest_neighbor_selection_optimality_pct,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bot_frame(t_ms: f64, pos_y: f32, active: u8, capture_gap: bool) -> WorldFrameSnapshot {
        let mut f = WorldFrameSnapshot {
            timestamp_ms: t_ms,
            capture_gap,
            active_bots_count: active,
            ..Default::default()
        };
        if active > 0 {
            f.bots[0] = BotSnapshot {
                actor_id: 42,
                pos: [1000.0, pos_y, 100.0],
                health: 100.0,
                max_health: 100.0,
                radius: 30.0,
                half_height: 30.0,
                ..Default::default()
            };
        }
        f
    }

    #[test]
    fn detect_kills_ignores_respawn_jump_across_capture_gap_and_records_final_kill_once() {
        let mut frames = vec![
            bot_frame(0.0, 0.0, 1, false),
            // 跨 80ms 缺口且发生 >50cm 位移，不得误判为一次击杀
            bot_frame(80.0, 200.0, 1, false),
            bot_frame(82.0, 200.0, 1, false),
            // 最后一靶死亡并保留空靶尾帧，只应记录一次末杀
            bot_frame(84.0, 200.0, 0, false),
            bot_frame(86.0, 200.0, 0, false),
        ];
        // 末杀由一次开火造成：给判定帧补上开火计数增量（因果守卫的前置条件）
        frames[3].shots_fired_total = 1;
        let kills = detect_kills(&frames, &[]);
        assert_eq!(kills.len(), 1);
        assert_eq!(kills[0].frame_idx, 3);
        assert!(kills[0].confirmed);
    }

    /// QA-BUG-004 回归：零射击证据时目标消失不得记为击杀。
    #[test]
    fn detect_kills_requires_shot_evidence() {
        let frames = vec![
            bot_frame(0.0, 0.0, 1, false),
            bot_frame(2.0, 0.0, 1, false),
            bot_frame(4.0, 0.0, 0, false),
            bot_frame(6.0, 0.0, 0, false),
        ];
        assert!(
            detect_kills(&frames, &[]).is_empty(),
            "零开火 / 零命中 / 零伤害且左键未按下时，目标消失不得产生击杀"
        );
    }

    /// QA-BUG-004 回归：左键按下可作为击杀因果证据，真实对局不应被误杀。
    #[test]
    fn detect_kills_accepts_kill_backed_by_shot_evidence() {
        let mut frames = vec![
            bot_frame(0.0, 0.0, 1, false),
            bot_frame(2.0, 0.0, 1, false),
            bot_frame(4.0, 0.0, 0, false),
        ];
        frames[2].lmb_pressed = true;
        let kills = detect_kills(&frames, &[]);
        assert_eq!(kills.len(), 1, "左键按下的击杀必须保留");
        assert_eq!(kills[0].frame_idx, 2);
    }

    /// QA-BUG-004 回归：开火计数增量可作为击杀因果证据。
    #[test]
    fn detect_kills_accepts_kill_backed_by_counter_delta() {
        let mut frames = vec![
            bot_frame(0.0, 0.0, 1, false),
            bot_frame(2.0, 0.0, 1, false),
            bot_frame(4.0, 0.0, 0, false),
        ];
        frames[2].shots_hit_total = 3;
        let kills = detect_kills(&frames, &[]);
        assert_eq!(kills.len(), 1, "命中计数增量的击杀必须保留");
        assert_eq!(kills[0].frame_idx, 2);
    }
}
