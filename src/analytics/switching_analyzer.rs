use crate::analytics::flick_analyzer::AnalyzedShotFlick;
use crate::math::projection_3d::{
    active_bots, project_aim_onto_bot, respawn_jump, sightline_angle_deg,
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
pub(crate) const KILL_EVIDENCE_WINDOW_MS: f64 = 250.0;

fn damage_increased(prev: f32, curr: f32) -> bool {
    prev.is_finite() && curr.is_finite() && curr > prev
}

/// 预计算「射击证据」=(时间戳, 帧索引)（按时间升序）：武器计数器正增量（开火 / 命中 / 伤害）或左键按下。
///
/// 计数器证据的口径与 `exporter::ai_coach_schema`（`compute_counter_spans` /
/// `detect_beam_tracking_session`）**完全一致**：
/// 1. `weapon_counter_valid == false` 的帧既不产生证据，也不更新基线（单帧无效读数回 0 后恢复
///    不得被当成射击）；
/// 2. 仅在**同武器**（任一 `weapon_actor_id == 0` 或两者相等）时计算正增量，换武器导致的计数跳升不算证据；
/// 3. 计数器读数下降（回绕 / 重置）不算证据。
///
/// 证据同时携带**帧索引**：时间戳乱序 / 回拨时，帧 `k` 之后的帧可能带着更早的时间戳落进
/// 判定窗口，仅按时间过滤会放行「事后证据」，因此 [`has_shot_evidence`] 必须额外校验帧索引。
/// 收集完成后统一按 `f64::total_cmp` 升序排序，保证 `partition_point` 的二分查找前提成立
/// （时间戳乱序 / 回拨帧是 `seed_mutation_stress_test` 明确覆盖的工况）。
fn collect_shot_evidence_times(frames: &[WorldFrameSnapshot]) -> Vec<(f64, usize)> {
    let mut out: Vec<(f64, usize)> = Vec::new();

    let mut prev_valid: Option<&WorldFrameSnapshot> = None;
    for (idx, f) in frames.iter().enumerate() {
        let mut counter_delta = false;
        if f.weapon_counter_valid {
            if let Some(prev) = prev_valid {
                let same_weapon = prev.weapon_actor_id == 0
                    || f.weapon_actor_id == 0
                    || prev.weapon_actor_id == f.weapon_actor_id;
                counter_delta = same_weapon
                    && (f.shots_fired_total > prev.shots_fired_total
                        || f.shots_hit_total > prev.shots_hit_total
                        || damage_increased(prev.damage_total, f.damage_total));
            }
            // 基线只跟随「有效读数帧」，无效帧不参与也不污染基线
            prev_valid = Some(f);
        }

        // 左键证据覆盖**全部帧**（含 frames[0]）：首帧按下、次帧松开并完成击杀时不能漏判
        if counter_delta || f.lmb_pressed {
            let t = f.timestamp_ms;
            if t.is_finite() {
                out.push((t, idx));
            }
        }
    }

    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

/// 判定 `[start_ms, end_ms]` 窗口内是否存在**帧索引不晚于 `kill_frame_idx`** 的射击证据
/// （`evidence` 需按时间升序）。
///
/// 帧索引约束用于禁止「帧 `k` 之后才出现的证据」为帧 `k` 的消失作证：时间戳乱序 / 回拨时，
/// 后续帧可能带着更早的时间戳落进窗口，仅按时间过滤会把事后证据当成因果前置。
/// 非有限窗口端点直接返回 `false`，**不得**退化为「整局至少存在一次射击证据」的放宽口径。
fn has_shot_evidence(
    evidence: &[(f64, usize)],
    start_ms: f64,
    end_ms: f64,
    kill_frame_idx: usize,
) -> bool {
    if !start_ms.is_finite() || !end_ms.is_finite() {
        return false;
    }
    let (start, end) = if start_ms <= end_ms {
        (start_ms, end_ms)
    } else {
        (end_ms, start_ms)
    };
    let first = evidence.partition_point(|(t, _)| *t < start);
    evidence[first..]
        .iter()
        .take_while(|(t, _)| *t <= end)
        .any(|(_, frame_idx)| *frame_idx <= kill_frame_idx)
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
    // UE4 池化靶标被击杀时会先在帧 k 血量归零（HpDroppedToZero），数毫秒后（实测 4–6ms）
    // 再瞬移到出生点。武器总量不指明命中哪一个靶；窗口内只有该 actor 新一轮
    // 存活期间确实掉过血，才允许用武器增量佐证第二次推断击杀。再次明确归零不受此限制。
    #[derive(Clone, Copy)]
    struct PendingRespawn {
        dead_t_ms: f64,
        weapon_actor_id: u64,
        shots_hit_total: u32,
        damage_total: f32,
        counter_valid: bool,
        saw_actor_damage: bool,
    }
    let mut pending_respawn_after_hp_zero: std::collections::HashMap<u64, PendingRespawn> =
        std::collections::HashMap::new();

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum KillTrigger {
        Disappeared,
        HpDroppedToZero,
        RespawnJump,
    }

    let has_new_actor_hit = |p: PendingRespawn, curr: &WorldFrameSnapshot| -> bool {
        if !p.saw_actor_damage || !p.counter_valid || !curr.weapon_counter_valid {
            return false;
        }
        let same_weapon = p.weapon_actor_id == 0
            || curr.weapon_actor_id == 0
            || p.weapon_actor_id == curr.weapon_actor_id;
        same_weapon
            && (curr.shots_hit_total > p.shots_hit_total
                || damage_increased(p.damage_total, curr.damage_total))
    };

    for k in 1..frames.len() {
        let dt_ms = frames[k].timestamp_ms - frames[k - 1].timestamp_ms;
        let has_capture_gap = frames[k].capture_gap || !dt_ms.is_finite() || dt_ms > 50.0;
        let prev_bots = active_bots(&frames[k - 1]);
        let curr_bots = active_bots(&frames[k]);

        for prev_bot in prev_bots {
            if prev_bot.health <= 0.0 && prev_bot.max_health > 0.0 {
                continue;
            }
            let (trigger, confirmed) = match curr_bots.iter().find(|b| b.actor_id == prev_bot.actor_id) {
                None => (Some(KillTrigger::Disappeared), !has_capture_gap),
                Some(curr_bot) => {
                    let hp_dropped_to_zero = prev_bot.health.is_finite()
                        && curr_bot.health.is_finite()
                        && prev_bot.health > 0.0 && curr_bot.health <= 0.0;
                    // 仅在相邻帧连续且无采集断档时才允许通过 >50cm 位移判定同 Actor 瞬移重生
                    let respawn_jump =
                        !has_capture_gap && dt_ms > 0.0 && respawn_jump(prev_bot, curr_bot);
                    if hp_dropped_to_zero {
                        (Some(KillTrigger::HpDroppedToZero), true)
                    } else if respawn_jump {
                        (Some(KillTrigger::RespawnJump), false)
                    } else {
                        // 只认连续帧中同一存活靶自身的正血量下降。0 → 满血是旧死亡的
                        // 重生过程；换靶命中、未知武器及采样缺口均不能替它作证。
                        if !has_capture_gap
                            && dt_ms > 0.0
                            && curr_bot.health > 0.0
                            && curr_bot.health < prev_bot.health
                            && prev_bot.health <= prev_bot.max_health
                            && prev_bot.max_health == curr_bot.max_health
                            && prev_bot.max_health.is_finite()
                        {
                            if let Some(pending) =
                                pending_respawn_after_hp_zero.get_mut(&prev_bot.actor_id)
                            {
                                pending.saw_actor_damage = true;
                            }
                        }
                        (None, false)
                    }
                }
            };

            if let Some(trigger) = trigger {
                let t_prev = frames[k - 1].timestamp_ms;
                let t_curr = frames[k].timestamp_ms;
                // 非有限的判定帧时间戳无法定位击杀时刻，直接跳过，不得凭残缺时间轴生成击杀
                if !t_curr.is_finite() {
                    continue;
                }
                // 因果守卫：窗口起点取上一帧时间戳（覆盖跨采集缺口时缺失的那段时间）；
                // 时间戳乱序 / 回拨时用 min/max 归一化，避免 `window_start > end` 窗口反转。
                // 上一帧时间戳非有限（NaN / ±Inf）时不得让 min/max 把端点传播成非有限值，
                // 只用 `[t_curr - KILL_EVIDENCE_WINDOW_MS, t_curr]` 建窗（绝不退化为整局）。
                let (window_start, window_end) = if t_prev.is_finite() {
                    (
                        t_prev.min(t_curr) - KILL_EVIDENCE_WINDOW_MS,
                        t_prev.max(t_curr),
                    )
                } else {
                    (t_curr - KILL_EVIDENCE_WINDOW_MS, t_curr)
                };
                if !has_shot_evidence(&evidence, window_start, window_end, k) {
                    continue;
                }
                match trigger {
                    KillTrigger::RespawnJump => {
                        if let Some(pending) =
                            pending_respawn_after_hp_zero.remove(&prev_bot.actor_id)
                        {
                            let within_echo_window =
                                t_curr >= pending.dead_t_ms && t_curr - pending.dead_t_ms <= 100.0;
                            if within_echo_window && !has_new_actor_hit(pending, &frames[k]) {
                                continue;
                            }
                        }
                    }
                    KillTrigger::Disappeared => {
                        if let Some(pending) =
                            pending_respawn_after_hp_zero.remove(&prev_bot.actor_id)
                        {
                            let within_echo_window =
                                t_curr >= pending.dead_t_ms && t_curr - pending.dead_t_ms <= 25.0;
                            if within_echo_window && !has_new_actor_hit(pending, &frames[k]) {
                                continue;
                            }
                        }
                    }
                    KillTrigger::HpDroppedToZero => {
                        pending_respawn_after_hp_zero.insert(
                            prev_bot.actor_id,
                            PendingRespawn {
                                dead_t_ms: t_curr,
                                weapon_actor_id: frames[k].weapon_actor_id,
                                shots_hit_total: frames[k].shots_hit_total,
                                damage_total: frames[k].damage_total,
                                counter_valid: frames[k].weapon_counter_valid,
                                saw_actor_damage: false,
                            },
                        );
                    }
                }
                let t_kill = t_curr;
                // 计算 TTK：优先用距上一次击杀的时间差，首杀用首枪或对局起始到击杀的时间
                let elapsed = if let Some(prev_t) = last_kill_t_ms {
                    t_kill - prev_t
                } else {
                    let first_ref = shots
                        .iter()
                        .find(|s| s.projection.actor_id == prev_bot.actor_id)
                        .map(|s| s.timestamp_ms)
                        .unwrap_or(frames[0].timestamp_ms);
                    let dt = t_kill - first_ref;
                    if dt > 0.0 {
                        dt
                    } else {
                        t_kill - frames[0].timestamp_ms
                    }
                };
                let ttk_ms = (elapsed as f32).is_finite().then(|| elapsed.max(0.0) as f32);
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
    // 1. 只统计实际转火路径。首发、同一靶的补枪、零长度路径不参与平均。
    // 同一 actor_id 可能在上一发击杀后被新靶复用。击杀按帧号升序生成。
    let mut path_count = 0_u32;
    let mut path_sum = 0.0;
    for pair in flicks.windows(2) {
        let (prev, curr) = (&pair[0], &pair[1]);
        if !curr.sub.has_path || !(0.0..=1.0).contains(&curr.sub.path_eff) {
            continue;
        }
        let id = curr.shot.projection.actor_id;
        if prev.shot.projection.actor_id == id {
            let first = kills.partition_point(|k| k.frame_idx < prev.shot.frame_idx);
            let reused = kills[first..]
                .iter()
                .take_while(|k| k.frame_idx < curr.shot.frame_idx)
                .any(|k| k.actor_id == id);
            if !reused {
                continue;
            }
        }
        path_sum += f64::from(curr.sub.path_eff);
        path_count += 1;
    }
    let avg_path_efficiency_ratio = (path_sum / f64::from(path_count.max(1))) as f32;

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
            if !(dt as f32).is_finite() || dt < 0.0 || frames[j].capture_gap {
                break;
            }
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
        let Some(start_frame) = frames.get(start_idx) else {
            continue;
        };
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
    fn only_switch_paths_contribute_to_switch_efficiency() {
        let frames: Vec<_> = (0..=300)
            .map(|i| {
                let mut f = bot_frame(i as f64 * 2., 0., 2, false);
                f.cam_pos[2] = 100.;
                f.bots[1] = BotSnapshot { actor_id: 43, pos: [1000., 180., 100.], ..f.bots[0] };
                let t = ((i as f32 - 210.) / 80.).clamp(0., 1.);
                f.cam_rot[1] = 10. * t;
                f.cam_rot[0] = 5. * (t * std::f32::consts::PI).sin();
                f.shots_fired_total = i / 100;
                f.shots_hit_total = f.shots_fired_total;
                f
            })
            .collect();
        let report = crate::analyze_session(&frames, None);
        let switching = report.shot_events[2].path_eff;
        assert!((0.6..0.8).contains(&switching));
        assert_eq!(report.target_switching.avg_path_efficiency_ratio, switching);
        let same = crate::analyze_session(&frames[..=200], None);
        assert_eq!(same.target_switching.avg_path_efficiency_ratio, 0.);
    }

    #[test]
    fn switching_to_a_reused_actor_after_a_kill_counts_but_followup_shots_do_not() {
        let mut frames: Vec<_> = (0..=200)
            .map(|i| {
                let mut f = bot_frame(i as f64 * 2., if i < 100 { 0. } else { 180. }, 1, false);
                f.cam_pos[2] = 100.;
                f.cam_rot[1] = ((i as f32 - 110.) / 8.).clamp(0., 10.);
                f.shots_fired_total = i / 100;
                f.shots_hit_total = f.shots_fired_total;
                f
            })
            .collect();
        assert!(crate::analyze_session(&frames, None).target_switching.avg_path_efficiency_ratio > 0.95);
        for f in &mut frames {
            f.bots[0].pos[1] = 0.;
        }
        assert_eq!(crate::analyze_session(&frames, None).target_switching.avg_path_efficiency_ratio, 0.);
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

    /// QA-BUG-004 返工回归 ①：单帧 `weapon_counter_valid = false` 读数回 0 后恢复，
    /// **不得**被当成射击证据（与 `ai_coach_schema` 的 `prev_valid` 口径一致）。
    #[test]
    fn detect_kills_ignores_counter_recovery_after_invalid_frame() {
        let mut frames = vec![
            bot_frame(0.0, 0.0, 1, false),
            bot_frame(2.0, 0.0, 1, false),
            bot_frame(4.0, 0.0, 1, false),
            bot_frame(6.0, 0.0, 1, false),
            bot_frame(8.0, 0.0, 0, false),
        ];
        // 基线：前两帧有效且计数为 5
        frames[0].shots_fired_total = 5;
        frames[1].shots_fired_total = 5;
        // 第 3 帧无效读数回 0；第 4 帧恢复为 5（无真实增量）
        frames[2].weapon_counter_valid = false;
        frames[2].shots_fired_total = 0;
        frames[3].shots_fired_total = 5;

        assert!(
            detect_kills(&frames, &[]).is_empty(),
            "无效读数回 0 后的恢复不得伪造射击证据，目标消失不得产生击杀"
        );
    }

    /// QA-BUG-004 返工回归 ②：换武器导致的计数器跳升**不得**被当成射击证据。
    #[test]
    fn detect_kills_ignores_counter_jump_across_weapon_switch() {
        let mut frames = vec![
            bot_frame(0.0, 0.0, 1, false),
            bot_frame(2.0, 0.0, 1, false),
            bot_frame(4.0, 0.0, 0, false),
        ];
        frames[0].weapon_actor_id = 1;
        frames[0].shots_fired_total = 0;
        // 换到另一把武器实例：计数从 0 跳到 500，但不是玩家在本窗口内的射击
        frames[1].weapon_actor_id = 2;
        frames[1].shots_fired_total = 500;
        frames[2].weapon_actor_id = 2;
        frames[2].shots_fired_total = 500;

        assert!(
            detect_kills(&frames, &[]).is_empty(),
            "换武器导致的计数跳升不得伪造击杀"
        );
    }

    /// 帧索引绑定回归：判定帧之后才出现的射击证据不得为「更早的消失」作证。
    #[test]
    fn detect_kills_rejects_evidence_from_frames_after_disappearance() {
        let mut frames = vec![
            bot_frame(0.0, 0.0, 1, false),
            bot_frame(2.0, 0.0, 1, false),
            bot_frame(4.0, 0.0, 0, false),
            // 时间戳回拨到窗口内（3.8 < 窗口末端 4.0），但帧索引晚于判定帧 k=2
            bot_frame(3.8, 0.0, 0, false),
        ];
        frames[3].lmb_pressed = true;

        let evidence = collect_shot_evidence_times(&frames);
        assert_eq!(evidence.len(), 1);
        assert!(
            detect_kills(&frames, &[]).is_empty(),
            "仅消失帧之后的后续帧开火时不得判杀（禁止用帧 k 之后的帧为帧 k 的消失作证）"
        );
    }

    /// 非有限时间戳负例：NaN / ±Inf 判定帧不得生成击杀。
    #[test]
    fn detect_kills_rejects_non_finite_kill_timestamp() {
        for t_bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut frames = vec![
                bot_frame(0.0, 0.0, 1, false),
                bot_frame(2.0, 0.0, 1, false),
                bot_frame(t_bad, 0.0, 0, false),
                bot_frame(6.0, 0.0, 0, false),
            ];
            frames[1].lmb_pressed = true;
            assert!(
                !collect_shot_evidence_times(&frames).is_empty(),
                "应采到有限前帧的左键证据"
            );
            assert!(
                detect_kills(&frames, &[]).is_empty(),
                "判定帧时间戳 {t_bad} 非有限时不得生成击杀"
            );
        }
    }

    /// 非有限上一帧时间戳：窗口必须收缩为 `[t_curr - WINDOW, t_curr]`，不得放宽到整局。
    #[test]
    fn detect_kills_with_non_finite_prev_timestamp_uses_bounded_window() {
        for t_prev_bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut frames = vec![
                bot_frame(0.0, 0.0, 1, false),
                bot_frame(t_prev_bad, 0.0, 1, false),
                bot_frame(1000.0, 0.0, 0, false),
            ];
            // 整局唯一的射击证据在 t=0，远在 [750, 1000] 窗口之外
            frames[0].lmb_pressed = true;
            assert!(
                detect_kills(&frames, &[]).is_empty(),
                "t_prev={t_prev_bad} 非有限时不得放宽到整局射击证据，早于窗口的射击不得作证"
            );

            // 同一场景把左键证据放到判定帧本身，窗口内证据必须正常判杀
            frames[2].lmb_pressed = true;
            let kills = detect_kills(&frames, &[]);
            assert_eq!(
                kills.len(),
                1,
                "t_prev={t_prev_bad} 非有限时，窗口 [t_curr - 250, t_curr] 内的判定帧证据必须正常判杀"
            );
            assert_eq!(kills[0].frame_idx, 2);
        }
    }

    /// QA-BUG-004 返工回归 ③：时间戳乱序 / 回拨帧不得破坏守卫（证据须排序、窗口不得反转）。
    ///
    /// 证据原始收集顺序为 490 → 10 → 5（含 **2 个逆序证据点**）；删掉 `collect_shot_evidence_times`
    /// 的排序后 `has_shot_evidence` 的 `partition_point` 前提被破坏，本用例必然失败。
    #[test]
    fn detect_kills_survives_out_of_order_timestamps() {
        let mut frames = vec![
            bot_frame(0.0, 0.0, 1, false),
            bot_frame(490.0, 0.0, 1, false),
            // 时间轴回拨：后续帧时间戳早于上一帧（逆序证据点 ①）
            bot_frame(10.0, 0.0, 1, false),
            // 再次回拨（逆序证据点 ②）
            bot_frame(5.0, 0.0, 1, false),
            bot_frame(12.0, 0.0, 0, false),
        ];
        frames[1].shots_fired_total = 1;
        frames[2].shots_fired_total = 2;
        frames[3].shots_fired_total = 3;

        let evidence = collect_shot_evidence_times(&frames);
        assert_eq!(evidence.len(), 3);
        assert!(
            evidence.windows(2).all(|w| w[0].0 <= w[1].0),
            "证据时间戳必须升序（`has_shot_evidence` 的二分查找前提）：{evidence:?}"
        );

        let kills = detect_kills(&frames, &[]);
        assert_eq!(
            kills.len(),
            1,
            "乱序时间戳下窗口不得反转，真实射击证据支撑的击杀必须保留"
        );
        assert_eq!(kills[0].frame_idx, 4);
    }

    #[test]
    fn detect_kills_suppresses_pooled_actor_respawn_jump_after_hp_zero() {
        let mut f0 = bot_frame(0.0, 0.0, 1, false);
        f0.bots[0].health = 100.0;
        f0.bots[0].max_health = 100.0;

        let mut f1 = bot_frame(2.0, 0.0, 1, false);
        f1.bots[0].health = 0.0;
        f1.bots[0].max_health = 100.0;
        f1.shots_hit_total = 1;

        let mut f2 = bot_frame(4.0, 0.0, 1, false);
        f2.bots[0].health = 100.0;
        f2.bots[0].max_health = 100.0;
        f2.shots_hit_total = 1;

        // 4–6ms 后池化靶标瞬移到新出生点，不得二次判杀
        let mut f3 = bot_frame(6.0, 200.0, 1, false);
        f3.bots[0].health = 100.0;
        f3.bots[0].max_health = 100.0;
        f3.shots_hit_total = 1;

        let kills = detect_kills(&[f0, f1, f2, f3], &[]);
        assert_eq!(kills.len(), 1, "血量归零后的池化重生瞬移不得重复计杀");
        assert_eq!(kills[0].frame_idx, 1);
    }

    #[test]
    fn detect_kills_still_records_subsequent_real_kill_after_consumed_respawn() {
        let mut f0 = bot_frame(0.0, 0.0, 1, false);
        f0.bots[0].health = 100.0;
        f0.bots[0].max_health = 100.0;

        let mut f1 = bot_frame(2.0, 0.0, 1, false);
        f1.bots[0].health = 0.0;
        f1.bots[0].max_health = 100.0;
        f1.shots_hit_total = 1;

        let mut f2 = bot_frame(4.0, 0.0, 1, false);
        f2.bots[0].health = 100.0;
        f2.bots[0].max_health = 100.0;
        f2.shots_hit_total = 1;

        let mut f3 = bot_frame(6.0, 200.0, 1, false);
        f3.bots[0].health = 100.0;
        f3.bots[0].max_health = 100.0;
        f3.shots_hit_total = 1;

        // 消费完重生瞬移后，t=300ms 同一 actor_id 再次被真击杀
        let mut f4 = bot_frame(298.0, 200.0, 1, false);
        f4.bots[0].health = 100.0;
        f4.bots[0].max_health = 100.0;
        f4.shots_hit_total = 1;

        let mut f5 = bot_frame(300.0, 200.0, 1, false);
        f5.bots[0].health = 0.0;
        f5.bots[0].max_health = 100.0;
        f5.shots_hit_total = 2;

        let kills = detect_kills(&[f0, f1, f2, f3, f4, f5], &[]);
        assert_eq!(kills.len(), 2, "消费重生瞬移后，后续真实击杀必须正常记录");
        assert_eq!(kills[0].frame_idx, 1);
        assert_eq!(kills[1].frame_idx, 5);
    }

    #[test]
    fn detect_kills_keeps_same_frame_multikill_across_distinct_actors() {
        let mk_bot = |id: u64, x: f32, hp: f32| BotSnapshot {
            actor_id: id,
            pos: [x, 0.0, 0.0],
            health: hp,
            max_health: 100.0,
            radius: 25.0,
            ..Default::default()
        };
        let f0 = WorldFrameSnapshot {
            timestamp_ms: 0.0,
            active_bots_count: 2,
            bots: {
                let mut b = [BotSnapshot::default(); 16];
                b[0] = mk_bot(10, 0.0, 100.0);
                b[1] = mk_bot(20, 100.0, 100.0);
                b
            },
            ..Default::default()
        };
        // 同帧内两个不同 actor_id 同时血量归零（霰弹/多杀），必须保留 2 次击杀
        let f1 = WorldFrameSnapshot {
            timestamp_ms: 2.0,
            shots_hit_total: 2,
            active_bots_count: 2,
            bots: {
                let mut b = [BotSnapshot::default(); 16];
                b[0] = mk_bot(10, 0.0, 0.0);
                b[1] = mk_bot(20, 100.0, 0.0);
                b
            },
            ..Default::default()
        };
        // actor 10 在 4ms 后池化重生瞬移，actor 20 仍留原地；应只抑制 actor 10 回声
        let f2 = WorldFrameSnapshot {
            timestamp_ms: 4.0,
            shots_hit_total: 2,
            active_bots_count: 2,
            bots: {
                let mut b = [BotSnapshot::default(); 16];
                b[0] = mk_bot(10, 260.0, 100.0);
                b[1] = mk_bot(20, 100.0, 0.0);
                b
            },
            ..Default::default()
        };
        let kills = detect_kills(&[f0, f1, f2], &[]);
        assert_eq!(kills.len(), 2, "同帧多杀必须完整保留且仅抑制各 actor 自身的重生回声");
        assert_eq!(kills[0].actor_id, 10);
        assert_eq!(kills[1].actor_id, 20);
    }

    #[test]
    fn detect_kills_does_not_suppress_rapid_second_kill_with_actor_hit_evidence() {
        let mut f0 = bot_frame(0.0, 0.0, 1, false);
        f0.bots[0].health = 100.0;
        f0.bots[0].max_health = 100.0;

        let mut f1 = bot_frame(2.0, 0.0, 1, false);
        f1.bots[0].health = 0.0;
        f1.bots[0].max_health = 100.0;
        f1.shots_hit_total = 1;
        f1.damage_total = 100.0;

        // 先复活，再在原处观察到本靶掉血；随后重生瞬移，不得误吞第二次击杀。
        let mut f1b = bot_frame(4.0, 0.0, 1, false);
        f1b.bots[0].health = 100.0;
        f1b.bots[0].max_health = 100.0;
        f1b.shots_hit_total = 1;
        f1b.damage_total = 100.0;

        let mut f2 = bot_frame(22.0, 220.0, 1, false);
        f2.bots[0].health = 100.0;
        f2.bots[0].max_health = 100.0;
        f2.shots_hit_total = 2;
        f2.damage_total = 200.0;

        let mut wounded = f1b;
        wounded.timestamp_ms = 20.0;
        wounded.bots[0].health = 40.0;
        wounded.shots_hit_total = 2;
        wounded.damage_total = 160.0;

        // 原来仅凭武器总量的样本没有任何定靶证据，即使只采到一靶也不能推断第二杀。
        assert_eq!(kill_trace(&[f0, f1, f1b, f2]), [(42, 1, true)]);
        let kills = detect_kills(&[f0, f1, f1b, wounded, f2], &[]);
        assert_eq!(kills.len(), 2);
        assert_eq!((kills[0].frame_idx, kills[0].confirmed), (1, true));
        assert_eq!((kills[1].frame_idx, kills[1].confirmed), (4, false));

        let mut frames = [f0, f1, f1b, wounded, f2];
        for frame in &mut frames {
            frame.weapon_actor_id = 10;
        }
        frames[4].weapon_actor_id = 11;
        assert_eq!(kill_trace(&frames), [(42, 1, true)]);
        frames[4].weapon_actor_id = 10;
        frames[4].weapon_counter_valid = false;
        assert_eq!(kill_trace(&frames), [(42, 1, true)]);
    }

    fn kill_trace(frames: &[WorldFrameSnapshot]) -> Vec<(u64, usize, bool)> {
        detect_kills(frames, &[])
            .into_iter()
            .map(|k| (k.actor_id, k.frame_idx, k.confirmed))
            .collect()
    }

    fn cross_target_frames(weapon: u64, b_after_hit: f32) -> [WorldFrameSnapshot; 4] {
        std::array::from_fn(|i| {
            let mut f = bot_frame(2.0 * i as f64, if i == 3 { 220.0 } else { 0.0 }, 2, false);
            f.weapon_actor_id = weapon;
            f.bots[1] = BotSnapshot {
                actor_id: 43,
                pos: [1000.0, -250.0, 100.0],
                health: if i >= 2 { b_after_hit } else { 100.0 },
                ..f.bots[0]
            };
            f.bots[0].health = if i == 1 { 0.0 } else { 100.0 };
            f.shots_hit_total = [0, 1, 2, 2][i];
            f.shots_fired_total = f.shots_hit_total;
            f.damage_total = f.shots_hit_total as f32 * 100.0
                - if i >= 2 { b_after_hit } else { 0.0 };
            f
        })
    }

    #[test]
    fn other_actor_hit_does_not_add_a_respawn_kill_or_a_replay_timestamp() {
        for weapon in [10, 0] {
            let frames = cross_target_frames(weapon, 40.0);
            assert_eq!(kill_trace(&frames), [(42, 1, true)]);
            let timeline = crate::replay_recorder::build_local_count_timeline(
                &frames, 0, false, (0, 0), 0,
            )
            .unwrap();
            assert_eq!(timeline.clock.kill_timestamps_ms, [2]);
        }
    }

    #[test]
    fn other_actor_death_keeps_both_kills_without_a_third_timestamp() {
        for weapon in [10, 0] {
            let frames = cross_target_frames(weapon, 0.0);
            assert_eq!(kill_trace(&frames), [(42, 1, true), (43, 2, true)]);
            let timeline = crate::replay_recorder::build_local_count_timeline(
                &frames, 0, false, (0, 0), 0,
            )
            .unwrap();
            assert_eq!(timeline.clock.kill_timestamps_ms, [2, 4]);
        }
    }

    #[test]
    fn other_actor_damage_does_not_rearm_disappearing_pooled_target() {
        let mut frames = cross_target_frames(10, 40.0);
        frames[3].bots[0] = frames[3].bots[1];
        frames[3].active_bots_count = 1;
        assert_eq!(kill_trace(&frames), [(42, 1, true)]);
    }

    #[test]
    fn rapid_new_hp_zero_edge_and_same_frame_death_both_survive() {
        let mut frames = cross_target_frames(10, 40.0);
        frames[3].bots[0].health = 0.0;
        frames[3].bots[1].health = 0.0;
        frames[3].shots_hit_total += 2;
        frames[3].shots_fired_total += 2;
        assert_eq!(kill_trace(&frames), [(42, 1, true), (42, 3, true), (43, 3, true)]);
    }

    #[test]
    fn cross_target_local_kills_never_override_a_matched_official_total() {
        let mut frames = cross_target_frames(10, 40.0);
        // B 移出原位且未观测到归零，本地有一个确认项和一个推断项。
        frames[3].bots[1].pos[1] += 220.0;
        assert_eq!(kill_trace(&frames), [(42, 1, true), (43, 3, false)]);
        assert_eq!(
            crate::analyze_session(&frames, None).overall_summary.kills_total,
            2
        );
        for official_kills in [0, 3] {
            let perf = crate::OfficialPerfSummary {
                perf_file_matched: true,
                official_kills,
                ..Default::default()
            };
            assert_eq!(
                crate::analyze_session(&frames, Some(&perf)).overall_summary.kills_total,
                official_kills
            );
        }
    }

    #[test]
    fn detect_kills_handles_tracking_pooled_actor_respawn_without_double_count() {
        // 跟枪场景连续命中多帧导致 damage_total 在死亡前持续增长，但死亡后重生瞬移帧无新伤害
        let mut f0 = bot_frame(0.0, 0.0, 1, false);
        f0.bots[0].health = 10.0;
        f0.bots[0].max_health = 300.0;
        f0.lmb_pressed = true;
        f0.shots_hit_total = 50;
        f0.damage_total = 290.0;

        let mut f1 = bot_frame(2.0, 0.0, 1, false);
        f1.bots[0].health = 0.0;
        f1.bots[0].max_health = 300.0;
        f1.lmb_pressed = true;
        f1.shots_hit_total = 51;
        f1.damage_total = 300.0;

        let mut f2 = bot_frame(6.0, 250.0, 1, false);
        f2.bots[0].health = 300.0;
        f2.bots[0].max_health = 300.0;
        f2.lmb_pressed = true;
        f2.shots_hit_total = 51;
        f2.damage_total = 300.0;

        let kills = detect_kills(&[f0, f1, f2], &[]);
        assert_eq!(kills.len(), 1, "跟枪场景死亡后无新伤害的池化瞬移不得重复计杀");
        assert_eq!(kills[0].frame_idx, 1);
    }
}
