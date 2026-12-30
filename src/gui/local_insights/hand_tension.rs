//! 根据当前局观测生成手部紧张度提示。
use super::*;

pub(super) fn build_hand_tension_insight(
    report: &AiCoachSessionReport,
    mode: KpiMetricMode,
    grip_key: &str,
    lang: UiLang,
) -> HandTensionInsight {
    let sm = &report.smoothness_and_mechanics;
    let fk = &report.flick_kinetics;
    let segs = &report.intra_run_fatigue_segments;
    let shots = if mode == KpiMetricMode::Click {
        report.shot_events.as_slice()
    } else {
        &[]
    };

    // 1. 8–25Hz 高频震颤信号 (threshold 0.18 -> ~60)
    let tremor = sm.high_freq_tremor_8_25hz_power_ratio;
    let s_tremor = clamp_score((tremor / 0.28) * 90.0, 5.0, 98.0);

    // 2. 点击瞬间 12ms 牵拉信号
    let drift = sm.click_disturbance.avg_pre_click_12ms_drift_norm;
    let pull_misses = sm.click_disturbance.click_tension_induced_misses_count;
    // 以每百发牵拉次数计分，避免历史视图拼接多局后把累计次数当成单局强度。
    let s_twitch = if shots.is_empty() {
        0
    } else {
        let pull_pct = 100.0 * pull_misses as f32 / shots.len() as f32;
        clamp_score(drift * 340.0 + pull_pct * 3.5, 5.0, 98.0)
    };

    // 3. 急停僵硬反弹 / 过冲张力
    let overshoot = fk.initial_landing_classification_pct.overshoot;
    let tracking = &report.tracking_analysis;
    let rmse = tracking.steady_state_rmse_deg;
    let valid_rmse = rmse.is_finite() && rmse >= 0.0;
    let valid_gain = has_tracking_gain(tracking);
    let s_brake = if mode == KpiMetricMode::Click && fk.total_flicks_analyzed >= 5 {
        clamp_score(overshoot * 2.2 + fk.avg_overshoot_magnitude_deg * 8.0, 5.0, 98.0)
    } else if mode == KpiMetricMode::BeamTracking && valid_gain && valid_rmse {
        // 跟枪场景以稳态速度增益超前与 RMSE 估算紧绷刹车
        let lead_excess = (tracking.velocity_gain_mean - 1.0).max(0.0);
        clamp_score(lead_excess * 140.0 + rmse * 9.0, 10.0, 92.0)
    } else {
        0
    };

    // 4. 速度波动与平滑失衡 (LDLJ / CV)
    let ldlj_abs = sm.log_dimensionless_jerk_avg.abs();
    let s_stiction = if sm.log_dimensionless_jerk_avg != 0.0 || sm.velocity_cv_steady != 0.0 {
        clamp_score(
            (ldlj_abs - 3.5).max(0.0) * 8.5 + sm.velocity_cv_steady * 48.0,
            6.0,
            98.0,
        )
    } else {
        22
    };

    // 5. 后半程紧绷累积 (疲劳片段前后半程 LDLJ/命中恶化 + 后期高漂移占比)
    let (late_creep_val, s_creep) = if segs.len() >= 2 {
        let mid = segs.len() / 2;
        let avg_first_acc: f32 =
            segs[..mid].iter().map(|s| s.acc_pct).sum::<f32>() / mid.max(1) as f32;
        let avg_last_acc: f32 =
            segs[mid..].iter().map(|s| s.acc_pct).sum::<f32>() / (segs.len() - mid).max(1) as f32;
        let avg_first_ldlj: f32 =
            segs[..mid].iter().map(|s| s.ldlj.abs()).sum::<f32>() / mid.max(1) as f32;
        let avg_last_ldlj: f32 =
            segs[mid..].iter().map(|s| s.ldlj.abs()).sum::<f32>() / (segs.len() - mid).max(1) as f32;
        let acc_drop = (avg_first_acc - avg_last_acc).max(0.0);
        let ldlj_worsen = (avg_last_ldlj - avg_first_ldlj).max(0.0);
        let delta_pct = avg_last_acc - avg_first_acc;
        let sc = clamp_score(16.0 + acc_drop * 2.8 + ldlj_worsen * 14.0, 6.0, 98.0);
        (delta_pct, sc)
    } else {
        (0.0, 0)
    };

    // 各有效分项的分数下限大于零。缺失的点击/急停数据不抵扣也不抬高总分。
    let mut weighted = 0.0;
    let mut weights = 0.0;
    for (score, weight) in [
        (s_tremor, 0.28),
        (s_twitch, 0.24),
        (s_brake, 0.20),
        (s_stiction, 0.16),
        (s_creep, 0.12),
    ] {
        if score > 0 {
            weighted += score as f32 * weight;
            weights += weight;
        }
    }
    let index = clamp_score(weighted / weights, 5.0, 98.0);

    let (level, label, verdict) = tension_level_meta(index, lang);

    // 构建全程 10 段紧张走势
    let mut segment_tension = [index; 10];
    let dur_ms = (report.session_meta.duration_sec * 1000.0).max(1000.0);
    if !shots.is_empty() {
        let mut counts = [0usize; 10];
        let mut drift_sum = [0.0_f32; 10];
        let mut over_sum = [0usize; 10];
        for s in shots {
            let idx = (((s.t_ms / dur_ms) * 10.0).floor() as isize).clamp(0, 9) as usize;
            counts[idx] += 1;
            drift_sum[idx] += s.pre_click_drift_norm;
            if s.landing_type.eq_ignore_ascii_case("overshoot") || s.landing_ratio > 1.08 {
                over_sum[idx] += 1;
            }
        }
        for i in 0..10 {
            if counts[i] > 0 {
                let d_avg = drift_sum[i] / counts[i] as f32;
                let o_rate = over_sum[i] as f32 / counts[i] as f32;
                let local_sc = (index as f32) * 0.45 + d_avg * 220.0 + o_rate * 48.0;
                segment_tension[i] = clamp_score(local_sc, 8.0, 98.0);
            }
        }
    } else if segs.len() >= 2 {
        for (i, slot) in segment_tension.iter_mut().enumerate() {
            let seg_idx = (i * segs.len() / 10).min(segs.len() - 1);
            let seg = &segs[seg_idx];
            let local = (index as f32) * 0.55
                + (seg.ldlj.abs() - 3.5).max(0.0) * 6.5
                + (100.0 - seg.acc_pct).max(0.0) * 0.35;
            *slot = clamp_score(local, 8.0, 98.0);
        }
    }

    let mut signals = vec![
        TensionSignalItem {
            key: "tremor",
            name: tr(lang, "8-25Hz 高频准星波动", "8-25Hz Crosshair Fluctuation"),
            score: s_tremor,
            value_text: format!("{:.3}", tremor),
            status: status_of(s_tremor),
            detail: tr(
                lang,
                "准星运动中较快的小幅波动占比。快速变向、频繁修正或握持用力都可能推高该值，仅供参考。",
                "Share of fast, small fluctuations in crosshair velocity. Rapid direction changes, frequent corrections, or grip force may all raise it.",
            )
            .to_string(),
        },
        TensionSignalItem {
            key: "twitch",
            name: tr(lang, "开火前 12ms 偏移", "Pre-Click 12ms Drift"),
            score: s_twitch,
            value_text: format!("{:.3}R ({}/{})", drift, pull_misses, shots.len()),
            status: status_of(s_twitch),
            detail: tr(
                lang,
                "统计开火前约 12ms 仍在目标内、开火瞬间偏出目标的空枪占比与平均偏移；仅反映轨迹偏移，无法直接断定攥鼠。",
                "Tracks misses that were on target ~12 ms before firing and drifted off at click; reflects trajectory shift only, not proven grip squeezing.",
            )
            .to_string(),
        },
        TensionSignalItem {
            key: "brake",
            name: tr(lang, "过冲 / 跟靶误差", "Overshoot / Tracking Error"),
            score: s_brake,
            value_text: if mode == KpiMetricMode::BeamTracking {
                let gain = if valid_gain {
                    format!("{:.2}", tracking.velocity_gain_mean)
                } else {
                    "—".to_owned()
                };
                if valid_rmse {
                    format!("Gain {gain} / {rmse:.2}°")
                } else {
                    format!("Gain {gain} / —")
                }
            } else {
                format!("{:.1}%", overshoot)
            },
            status: status_of(s_brake),
            detail: tr(
                lang,
                "点射参考过冲比例与幅度，跟靶参考同向速度比和稳态误差。",
                "Based on click overshoot or tracking velocity gain and steady-state error.",
            )
            .to_string(),
        },
        TensionSignalItem {
            key: "stiction",
            name: tr(lang, "轨迹急动与速度波动", "Jerk & Speed Variation"),
            score: s_stiction,
            value_text: format!("CV {:.2}", sm.velocity_cv_steady),
            status: status_of(s_stiction),
            detail: tr(
                lang,
                "衡量轨迹平滑度（LDLJ）与移动速度波动（快速变向场景也会自然拉高该值，不代表一定用力下压）。",
                "Measures trajectory smoothness (LDLJ) and speed variation (fast direction-change scenarios naturally raise it; does not prove downward pressure).",
            )
            .to_string(),
        },
        TensionSignalItem {
            key: "creep",
            name: tr(lang, "后半程表现变化", "Late-Run Change"),
            score: s_creep,
            value_text: format!("{:+.1}% ACC", late_creep_val),
            status: status_of(s_creep),
            detail: tr(
                lang,
                "对比有效时段中前后两组命中率和平滑度的变化（可能受节奏、目标刷新或状态波动影响）。",
                "Change in accuracy and smoothness between early and late intervals (may reflect pacing, target spawns, or state shifts).",
            )
            .to_string(),
        },
    ];

    // 跟靶的增益缺测时仍可展示独立的角误差，但不能给急停分项打分。
    signals.retain(|signal| {
        signal.score > 0 || (mode == KpiMetricMode::BeamTracking && signal.key == "brake")
    });

    let mut relaxation_tips = Vec::new();
    let grip = find_grip_preset(grip_key);
    relaxation_tips.push(match lang {
        UiLang::Zh => format!("【握法适配 · {}】{}", grip.zh_name, grip.zh_brief),
        UiLang::En => format!("[Grip · {}] {}", grip.en_name, grip.en_brief),
    });
    if s_twitch > 45 {
        relaxation_tips.push(
            tr(
                lang,
                "【开火稳定性自查】开火前 12ms 偏移偏高：试着轻一点按左键、减少其他手指顺带发力，或临时改用键盘键开火打 1 局对照，看偏移是否明显下降。",
                "[Fire Stability Check] Pre-click 12 ms drift is elevated: try pressing LMB lighter with less extra finger force, or test 1 run with a keyboard fire key to compare.",
            )
            .to_string(),
        );
    }
    if s_tremor > 45 || s_stiction > 45 {
        relaxation_tips.push(
            tr(
                lang,
                "【发力与收劲自查（张力管理）】快速移动和追变向时可以短暂发力，但快到位前试着早点收一点劲，追上目标后别一直绷着，给最后微调留出余力。",
                "[Effort & Release Check] Brief force is fine for fast flicks or sudden turns, but ease off slightly before landing and stop staying tense once settled so micro-adjustments stay fluid.",
            )
            .to_string(),
        );
    }
    if relaxation_tips.len() < 3 {
        relaxation_tips.push(
            tr(
                lang,
                "【节奏与恢复】不必强求整只手完全松垮，重点是“该发力时发力，用完及时泄力”；每打 2–3 局可松手活动几秒。",
                "[Pacing & Reset] No need to stay completely limp—use brief effort when moving fast, then release it; shake out your hand for a few seconds every 2–3 runs.",
            )
            .to_string(),
        );
    }

    HandTensionInsight {
        index,
        level,
        label,
        verdict: verdict.to_string(),
        segment_tension,
        signals,
        relaxation_tips,
    }
}
