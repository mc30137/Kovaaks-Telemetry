use crate::analytics::flick_analyzer::AnalyzedShotFlick;
use crate::analytics::switching_analyzer::KillEvent;
use crate::types::{FatigueSegment, ReactionTimeFunnelMs, WorldFrameSnapshot};

/// 聚合 4 阶段反应时间漏斗（TTFM -> 主拉枪 -> 微调 -> 扳机确认 -> 总 TTFS）
pub fn compute_reaction_funnel(flicks: &[AnalyzedShotFlick]) -> ReactionTimeFunnelMs {
    if flicks.is_empty() {
        return ReactionTimeFunnelMs::default();
    }

    let n = flicks.len() as f64;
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

        ttfm_sum += ttfm;
        primary_sum += primary;
        micro_sum += micro;
        trigger_sum += trigger;
        total_sum += ttfm + primary + micro + trigger;
    }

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
    if duration_s <= 1e-6 {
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
                ttfm_sum += f.sub.ttfm_ms as f64;
                if let Some(val) = f.ldlj {
                    ldlj_sum += val;
                    ldlj_cnt += 1;
                }
            }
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
                if let Some(ttk) = k.ttk_ms {
                    ttk_sum += ttk as f64;
                    ttk_cnt += 1;
                }
            }
        }

        segments.push(FatigueSegment {
            window_sec: [w_start - t_start_s, w_end - t_start_s],
            acc_pct: if shots_cnt > 0 {
                (hits_cnt as f64 * 100.0 / shots_cnt as f64) as f32
            } else {
                0.0
            },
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
            ttfm_ms: if shots_cnt > 0 {
                (ttfm_sum / shots_cnt as f64) as f32
            } else {
                0.0
            },
        });
    }

    segments
}
