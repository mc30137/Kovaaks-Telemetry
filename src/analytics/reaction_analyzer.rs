use crate::analytics::flick_analyzer::AnalyzedShotFlick;
use crate::analytics::switching_analyzer::KillEvent;
use crate::math::kinematics::{compute_ldlj, KinematicsSeries};
use crate::types::{FatigueSegment, ReactionTimeFunnelMs, WorldFrameSnapshot};

/// 聚合 4 阶段反应时间漏斗（TTFM -> 主拉枪 -> 微调 -> 扳机确认 -> 总 TTFS）
pub fn compute_reaction_funnel(flicks: &[AnalyzedShotFlick]) -> ReactionTimeFunnelMs {
    let mut count = 0_usize;
    let mut ttfm_sum = 0.0_f64;
    let mut primary_sum = 0.0_f64;
    let mut micro_sum = 0.0_f64;
    let mut trigger_sum = 0.0_f64;
    let mut total_sum = 0.0_f64;

    for f in flicks {
        let ttfm = f.sub.ttfm_ms as f64;
        let primary = f.sub.primary_flick_ms as f64;
        let micro = f.sub.micro_corr_ms as f64;
        let trigger = f.sub.trigger_delay_ms as f64;
        let total = ttfm + primary + micro + trigger;
        // 四个阶段必须来自同一批可测的完整事件。
        if !(total as f32).is_finite()
            || ttfm < 0.0
            || primary < 0.0
            || micro < 0.0
            || trigger < 0.0
        {
            continue;
        }

        count += 1;
        ttfm_sum += ttfm;
        primary_sum += primary;
        micro_sum += micro;
        trigger_sum += trigger;
        total_sum += total;
    }

    if count == 0 {
        return ReactionTimeFunnelMs::default();
    }
    let n = count as f64;
    ReactionTimeFunnelMs {
        ttfm_visual_confirmation_avg: (ttfm_sum / n) as f32,
        primary_flick_transit_avg: (primary_sum / n) as f32,
        micro_correction_avg: (micro_sum / n) as f32,
        trigger_confirmation_delay_avg: (trigger_sum / n) as f32,
        total_ttfs_avg: (total_sum / n) as f32,
    }
}

/// 对局内疲劳分段分析（将对局按时间均匀切分为 3 段或 20s 窗口，追踪命中率/TTK/LDLJ/TTFM 衰减）
pub fn compute_fatigue_segments(
    frames: &[WorldFrameSnapshot],
    flicks: &[AnalyzedShotFlick],
    kills: &[KillEvent],
) -> Vec<FatigueSegment> {
    if frames.len() < 2 {
        return Vec::new();
    }

    let t_start_s = frames.first().map(|f| f.timestamp_ms * 1e-3).unwrap_or(0.0);
    let t_end_s = frames.last().map(|f| f.timestamp_ms * 1e-3).unwrap_or(0.0);
    let duration_s = (t_end_s - t_start_s).max(0.0);
    if !duration_s.is_finite() || duration_s <= 1e-6 {
        return Vec::new();
    }

    // 常规 60s 场景切分为 3 段（每段 20s）；较短测试场景按 3 段或 1 段切分
    let num_segments: usize = if duration_s >= 30.0 {
        ((duration_s / 20.0).round() as usize).clamp(3, 6)
    } else if duration_s >= 3.0 {
        3
    } else {
        1
    };

    let seg_len = duration_s / (num_segments as f64);
    let mut segments = Vec::with_capacity(num_segments);

    for seg_i in 0..num_segments {
        let w_start = t_start_s + (seg_i as f64) * seg_len;
        let w_end = if seg_i + 1 == num_segments {
            t_end_s
        } else {
            w_start + seg_len
        };

        let mut shots_cnt = 0_usize;
        let mut hits_cnt = 0_usize;
        let mut ttfm_sum = 0.0_f64;
        let mut ttfm_cnt = 0_usize;
        let mut ldlj_sum = 0.0_f64;
        let mut ldlj_cnt = 0_usize;

        for f in flicks {
            let t_s = f.shot.timestamp_ms * 1e-3;
            let in_window = if seg_i + 1 == num_segments {
                t_s >= w_start && t_s <= w_end
            } else {
                t_s >= w_start && t_s < w_end
            };
            if in_window {
                shots_cnt += 1;
                if f.shot.is_hit {
                    hits_cnt += 1;
                }
                if f.sub.ttfm_ms.is_finite() && f.sub.ttfm_ms >= 0.0 {
                    ttfm_sum += f.sub.ttfm_ms as f64;
                    ttfm_cnt += 1;
                }
                if let Some(val) = f.ldlj.filter(|v| (*v as f32).is_finite()) {
                    ldlj_sum += val;
                    ldlj_cnt += 1;
                }
            }
        }

        // 无开火不等于全未命中；保留原时间窗，不向后挪动其余样本。
        if shots_cnt == 0 {
            continue;
        }

        let mut ttk_sum = 0.0_f64;
        let mut ttk_cnt = 0_usize;
        for k in kills {
            let t_s = k.timestamp_ms * 1e-3;
            let in_window = if seg_i + 1 == num_segments {
                t_s >= w_start && t_s <= w_end
            } else {
                t_s >= w_start && t_s < w_end
            };
            if in_window {
                if let Some(ttk) = k.ttk_ms.filter(|v| v.is_finite() && *v >= 0.0) {
                    ttk_sum += ttk as f64;
                    ttk_cnt += 1;
                }
            }
        }

        segments.push(FatigueSegment {
            window_sec: [w_start - t_start_s, w_end - t_start_s],
            acc_pct: (hits_cnt as f64 * 100.0 / shots_cnt as f64) as f32,
            avg_ttk_ms: if ttk_cnt > 0 {
                (ttk_sum / ttk_cnt as f64) as f32
            } else {
                0.0
            },
            ldlj: if ldlj_cnt > 0 {
                (ldlj_sum / ldlj_cnt as f64) as f32
            } else {
                0.0
            },
            ttfm_ms: (ttfm_sum / ttfm_cnt.max(1) as f64) as f32,
        });
    }

    segments
}

/// 连续光束跟靶会话的对局内疲劳分段分析（按时间窗统计全帧/计数器口径，不依赖伪甩枪事件）：
/// - `acc_pct`：分段内武器计数器跨度命中率（hit_span / fired_span * 100）
/// - `ldlj`：分段内按 ~500ms（250 帧）子窗切分计算的 LDLJ 均值
/// - `avg_ttk_ms` / `ttfm_ms`：连续光束无离散击杀 TTK 与甩枪 TTFM，固定为 0.0
pub fn compute_beam_fatigue_segments(
    frames: &[WorldFrameSnapshot],
    kin: &KinematicsSeries,
) -> Vec<FatigueSegment> {
    if frames.len() < 2 {
        return Vec::new();
    }

    let t_start_s = frames.first().map(|f| f.timestamp_ms * 1e-3).unwrap_or(0.0);
    let t_end_s = frames.last().map(|f| f.timestamp_ms * 1e-3).unwrap_or(0.0);
    let duration_s = (t_end_s - t_start_s).max(0.0);
    if !duration_s.is_finite() || duration_s <= 1e-6 {
        return Vec::new();
    }

    let num_segments: usize = if duration_s >= 30.0 {
        ((duration_s / 20.0).round() as usize).clamp(3, 6)
    } else if duration_s >= 3.0 {
        3
    } else {
        1
    };

    let seg_len = duration_s / (num_segments as f64);
    let mut segments = Vec::with_capacity(num_segments);

    // 只重置每窗的增量，保留计数基线，否则恰在边界发生的首次变化会丢失。
    let mut cur_weapon: Option<u64> = None;
    let mut prev_fired = 0u32;
    let mut prev_hit = 0u32;
    for seg_i in 0..num_segments {
        let w_start = t_start_s + (seg_i as f64) * seg_len;
        let w_end = if seg_i + 1 == num_segments {
            t_end_s
        } else {
            w_start + seg_len
        };

        let mut fired_span = 0u32;
        let mut hit_span = 0u32;
        let mut first_idx: Option<usize> = None;
        let mut last_idx: Option<usize> = None;

        for (k, f) in frames.iter().enumerate() {
            let t_s = f.timestamp_ms * 1e-3;
            let in_window = if seg_i + 1 == num_segments {
                t_s >= w_start && t_s <= w_end
            } else {
                t_s >= w_start && t_s < w_end
            };
            if !in_window {
                continue;
            }
            if first_idx.is_none() {
                first_idx = Some(k);
            }
            last_idx = Some(k);
            if !f.weapon_counter_valid {
                continue;
            }
            if let Some(prev_w) = cur_weapon {
                if f.weapon_actor_id != 0 && prev_w != 0 && f.weapon_actor_id != prev_w {
                    cur_weapon = Some(f.weapon_actor_id);
                    prev_fired = f.shots_fired_total;
                    prev_hit = f.shots_hit_total;
                    continue;
                }
                if f.shots_fired_total > prev_fired {
                    fired_span = fired_span.saturating_add(f.shots_fired_total - prev_fired);
                }
                if f.shots_hit_total > prev_hit {
                    hit_span = hit_span.saturating_add(f.shots_hit_total - prev_hit);
                }
                prev_fired = f.shots_fired_total;
                prev_hit = f.shots_hit_total;
                if prev_w == 0 && f.weapon_actor_id != 0 {
                    cur_weapon = Some(f.weapon_actor_id);
                }
            } else {
                cur_weapon = Some(f.weapon_actor_id);
                prev_fired = f.shots_fired_total;
                prev_hit = f.shots_hit_total;
            }
        }

        if fired_span == 0 {
            continue;
        }

        // 在当前分段内按 ~500ms（250 帧）子窗计算 LDLJ 均值，复用平滑度分析的整局切窗口径
        let mut ldlj_sum = 0.0_f64;
        let mut ldlj_cnt = 0_usize;
        if let (Some(s_idx), Some(e_idx)) = (first_idx, last_idx) {
            if e_idx >= s_idx + 25 {
                let win = 250_usize;
                let mut start = s_idx;
                while start + 25 <= e_idx {
                    let end = (start + win).min(e_idx);
                    if let Some(val) = compute_ldlj(kin, start, end) {
                        ldlj_sum += val;
                        ldlj_cnt += 1;
                    }
                    if end == e_idx {
                        break;
                    }
                    start += win;
                }
            }
        }

        segments.push(FatigueSegment {
            window_sec: [w_start - t_start_s, w_end - t_start_s],
            acc_pct: ((hit_span as f64 * 100.0 / fired_span as f64) as f32).clamp(0.0, 100.0),
            avg_ttk_ms: 0.0,
            ldlj: if ldlj_cnt > 0 {
                (ldlj_sum / ldlj_cnt as f64) as f32
            } else {
                0.0
            },
            ttfm_ms: 0.0,
        });
    }

    segments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beam_fatigue_includes_boundary_miss_but_skips_idle_window() {
        let mut frames = [0, 1, 2, 2, 2, 2, 2].map(|shots| WorldFrameSnapshot {
            weapon_counter_valid: true,
            weapon_actor_id: 1,
            shots_fired_total: shots,
            shots_hit_total: shots.min(1),
            ..Default::default()
        });
        for (i, frame) in frames.iter_mut().enumerate() {
            frame.timestamp_ms = i as f64 * 1000.0;
        }
        let kin = crate::math::kinematics::compute_kinematics(&frames);
        let segs = compute_beam_fatigue_segments(&frames, &kin);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].acc_pct, 100.0);
        assert_eq!(segs[1].window_sec, [2.0, 4.0]);
        assert_eq!(segs[1].acc_pct, 0.0);
    }
}
