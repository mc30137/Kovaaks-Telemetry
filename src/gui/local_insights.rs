//! 纯 GUI 运行时评估引擎：六维评分、0–100 手部紧张度、即时教练速览与灵敏度参考（`src/gui/local_insights.rs`）。
//!
//! # 绝对隔离声明
//! 本模块中所有结构体**禁止派生 `serde::Serialize`**，仅在桌面界面展示与单文件离线 HTML 战报导出时于内存中即时计算，
//! **绝不会写入 `sessions/`、也不会随对局打包进入 `AI Coach/exported_sessions/` 影响本地 AI Agent 的独立判断**。

#![allow(float_literal_f32_fallback)]

use crate::collector::sensitivity::scale_display_name;
use crate::gui::comparison_insights::compute_smoothness_score;
use crate::gui::data::{
    has_shot_events, has_tracking_gain, is_beam_tick_session, kpi_metric_mode, KpiMetricMode,
};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::settings::find_grip_preset;
use crate::types::{AiCoachSessionReport, SensitivityMeta, ShotEventRecord};

/// 跳转至 Tab 5 逐发时序图时建议自动切换的纵轴维度
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum FocusYAxisHint {
    TotalTimeMs,
    RadialError,
    LandingRatio,
    PreClickDrift,
    FlickAngleDeg,
}

/// 手部紧张度拆解单项信号
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct TensionSignalItem {
    pub key: &'static str,
    pub name: &'static str,
    pub score: u8,
    pub value_text: String,
    pub status: &'static str,
    pub detail: String,
}

/// 0–100 手部紧张度与 10 段全程走势
#[derive(Debug, Clone)]
pub(crate) struct HandTensionInsight {
    pub index: u8,
    pub level: &'static str,
    pub label: &'static str,
    pub verdict: String,
    pub segment_tension: [u8; 10],
    pub signals: Vec<TensionSignalItem>,
    pub relaxation_tips: Vec<String>,
}

/// 单项能力维度得分（0–100 + 评级）
#[derive(Debug, Clone)]
pub(crate) struct DimensionScore {
    pub key: &'static str,
    pub name: &'static str,
    pub score: u8,
    pub grade: &'static str,
    pub metric_value: String,
    pub summary: String,
    pub weight: f32,
}

/// 正向亮点鼓励条
#[derive(Debug, Clone)]
pub(crate) struct CoachHighlight {
    pub title: String,
    pub badge: String,
    pub detail: String,
}

/// 瓶颈诊断条（带可点击跳转的典型问题发号 `example_shots`）
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct CoachIssue {
    pub title: String,
    pub severity: &'static str,
    pub metric: String,
    pub detail: String,
    pub example_shots: Vec<u32>,
    pub focus_axis: FocusYAxisHint,
}

/// 仅限应用内展示的灵敏度舒适适配参考（±8% 区间）
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct InAppSensitivityHint {
    pub dpi: u32,
    pub sens: f32,
    pub scale: String,
    pub cm_per_360: f32,
    pub band_label: String,
    pub direction: &'static str,
    pub direction_label: String,
    pub suggested_delta_pct: i32,
    pub range_min_cm360: f32,
    pub range_max_cm360: f32,
    pub summary: String,
}

/// 单局即时综合评分与教练速览总结构（永不序列化导出）
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub(crate) struct LocalSessionInsights {
    pub mode_label: String,
    /// 单局和同模式周期共用 KPI 口径；混合周期为 None。
    mode: Option<KpiMetricMode>,
    pub overall_score: u8,
    pub overall_grade: &'static str,
    pub dimensions: Vec<DimensionScore>,
    pub highlights: Vec<CoachHighlight>,
    pub issues: Vec<CoachIssue>,
    pub next_session_goal: String,
    /// 本局实测触发的 P0/P1 动作习惯 `(问题标题, 白话动作建议)`，供周期汇总统计高频反复习惯
    measured_habit_goals: Vec<(String, String)>,
    pub tension: HandTensionInsight,
    pub sensitivity_hint: Option<InAppSensitivityHint>,
}

fn grade_of(score: u8) -> &'static str {
    if score >= 93 {
        "S+"
    } else if score >= 86 {
        "S"
    } else if score >= 78 {
        "A"
    } else if score >= 68 {
        "B"
    } else if score >= 55 {
        "C"
    } else {
        "D"
    }
}

fn clamp_score(v: f32, min_v: f32, max_v: f32) -> u8 {
    v.clamp(min_v, max_v).round() as u8
}

/// 单局与周期共用同一套分项和权重。转火沿用光束权重，仅保留实际观测到的项目。
fn dimension_specs(
    mode: Option<KpiMetricMode>,
    lang: UiLang,
) -> [(&'static str, &'static str, f32); 6] {
    let smooth = tr(lang, "动作平滑", "Smoothness");
    let stable = tr(lang, "全程稳定", "Consistency");
    match mode {
        Some(KpiMetricMode::BeamTracking | KpiMetricMode::BeamSwitching) => [
            (
                "accuracy_or_tot",
                if mode == Some(KpiMetricMode::BeamTracking) {
                    tr(lang, "在靶保持", "On-Target")
                } else {
                    tr(lang, "命中精度", "Accuracy")
                },
                0.26,
            ),
            (
                "stopping_or_rmse",
                tr(lang, "跟靶贴合", "Steady Lock"),
                0.20,
            ),
            ("micro_or_gain", tr(lang, "速度同步", "Velocity Sync"), 0.16),
            (
                "tempo_or_reversal",
                tr(lang, "折返响应", "Reversal Lag"),
                0.12,
            ),
            ("smoothness", smooth, 0.16),
            ("consistency", stable, 0.10),
        ],
        Some(KpiMetricMode::Click) => [
            ("accuracy_or_tot", tr(lang, "命中精度", "Accuracy"), 0.22),
            (
                "stopping_or_rmse",
                tr(lang, "急停控枪", "Stop Control"),
                0.22,
            ),
            (
                "micro_or_gain",
                tr(lang, "直度与微调", "Path & Micro"),
                0.18,
            ),
            (
                "tempo_or_reversal",
                tr(lang, "反应与节奏", "Reaction Tempo"),
                0.16,
            ),
            ("smoothness", smooth, 0.12),
            ("consistency", stable, 0.10),
        ],
        None => [
            (
                "accuracy_or_tot",
                tr(lang, "精准 / 在靶", "Acc / On-Target"),
                0.24,
            ),
            (
                "stopping_or_rmse",
                tr(lang, "急停 / 跟靶", "Stop / Lock"),
                0.21,
            ),
            (
                "micro_or_gain",
                tr(lang, "微调 / 同步", "Micro / Sync"),
                0.17,
            ),
            (
                "tempo_or_reversal",
                tr(lang, "节奏 / 变向", "Tempo / Reversal"),
                0.14,
            ),
            ("smoothness", smooth, 0.14),
            ("consistency", stable, 0.10),
        ],
    }
}

/// 缺样本的分项不入榜，也不参与短板、目标或总分。至少有命中率或在靶率。
fn weighted_score(dimensions: &[DimensionScore]) -> u8 {
    let weighted: f32 = dimensions.iter().map(|d| d.score as f32 * d.weight).sum();
    let weights: f32 = dimensions.iter().map(|d| d.weight).sum();
    clamp_score(weighted / weights, 0.0, 100.0)
}

/// 计算单局应用内即时评分、手部紧张度、教练速览与灵敏度参考。
pub(crate) fn compute_local_session_insights(
    report: &AiCoachSessionReport,
    fallback_sens: Option<&SensitivityMeta>,
    grip_key: &str,
    lang: UiLang,
) -> LocalSessionInsights {
    let mode = kpi_metric_mode(report);
    let is_beam_tick = mode != KpiMetricMode::Click;
    let is_tracking_cont = mode == KpiMetricMode::BeamTracking;
    let has_shots = !is_beam_tick && has_shot_events(report);

    let mode_label = if is_tracking_cont {
        tr(lang, "连续跟靶 · Tracking", "Continuous Tracking").to_string()
    } else if is_beam_tick {
        tr(lang, "光束转火 · Beam Switching", "Beam Switching").to_string()
    } else if report.target_switching.nearest_neighbor_selection_optimality_pct > 0.0
        && report.overall_summary.kills_total >= 10
        && report.shot_events.len() > report.overall_summary.kills_total as usize * 2
    {
        tr(lang, "目标切换 / 动态点射", "Switching / Dynamic Click").to_string()
    } else {
        tr(lang, "静态点射 / 定位甩枪", "Clicking & Flicking").to_string()
    };

    let sum = &report.overall_summary;
    let fk = &report.flick_kinetics;
    let funnel = &report.reaction_time_funnel_ms;
    let tr_data = &report.tracking_analysis;
    let sm = &report.smoothness_and_mechanics;
    let sw = &report.target_switching;
    let segs = &report.intra_run_fatigue_segments;

    // ------------------------------------------------------------------------
    // 1. 六维能力评分
    // ------------------------------------------------------------------------
    let [accuracy, stop, micro, tempo, smooth, consistency] = dimension_specs(Some(mode), lang);
    let mut dimensions = Vec::with_capacity(6);
    let mut add = |(key, name, weight), score, metric_value, summary: &str| {
        dimensions.push(DimensionScore {
            key,
            name,
            weight,
            score,
            grade: grade_of(score),
            metric_value,
            summary: summary.to_string(),
        });
    };
    if is_tracking_cont {
        let tot = tr_data.time_on_target_pct;
        let sc = clamp_score(25.0 + tot * 0.95, 25.0, 99.0);
        let summary = if sc >= 82 {
            tr(
                lang,
                "在靶停留比例优秀，能够持续锁定目标主体完成稳态跟枪。",
                "Strong time-on-target; you keep the crosshair locked smoothly on moving bots.",
            )
        } else if sc >= 65 {
            tr(
                lang,
                "在靶保持率处于中上水平，折返瞬间丢失目标后补齐速度可继续压低。",
                "Solid time-on-target; tighten re-acquisition speed right after bot reversals.",
            )
        } else {
            tr(
                lang,
                "跟靶在靶率偏低，建议先放慢跟枪节奏并盯紧目标本体而非准星。",
                "Low time-on-target; focus visual attention on target body edges rather than your crosshair.",
            )
        };
        add(accuracy, sc, format!("{:.1}%", tot), summary);
    } else {
        let acc = sum.accuracy_pct;
        let sc = clamp_score(30.0 + (acc - 35.0) * 1.15, 25.0, 99.0);
        let summary = if is_beam_tick {
            tr(
                lang,
                "按光束命中次数与开火次数计算，不计作逐发点击。",
                "Beam hits divided by firing ticks, not discrete clicks.",
            )
        } else if sc >= 85 {
            tr(
                lang,
                "命中率非常扎实，整体落点集中在靶内有效区，废枪率极低。",
                "High accuracy with minimal wasted shots outside target radius.",
            )
        } else if sc >= 68 {
            tr(
                lang,
                "命中率基本达标，仍有部分近边脱靶（1.0–1.5R）可通过停稳微调挽回。",
                "Decent accuracy; trimming near-miss edge shots (1.0–1.5R) will boost score cleanly.",
            )
        } else {
            tr(
                lang,
                "命中率偏低，存在较多未确认即开火导致的边缘脱靶。",
                "Accuracy needs tightening; slow down trigger confirmation until settled on target.",
            )
        };
        add(accuracy, sc, format!("{:.1}%", acc), summary);
    }

    if is_tracking_cont && (tr_data.steady_state_rmse_deg > 0.0 || tr_data.time_on_target_pct > 0.0)
    {
        let rmse = tr_data.steady_state_rmse_deg;
        let sc = clamp_score(98.0 - rmse * 16.0, 28.0, 99.0);
        let summary = if sc >= 82 {
            tr(
                lang,
                "稳态角误差控制极小，跟靶贴合中心非常细腻。",
                "Tight steady-state RMSE; tracking stays closely centered on the target.",
            )
        } else if sc >= 66 {
            tr(
                lang,
                "稳态误差尚可，变向后贴合收敛阶段可进一步减少过度修正。",
                "Manageable steady-state RMSE; reduce over-corrective swings after direction shifts.",
            )
        } else {
            tr(
                lang,
                "稳态角误差偏大，跟枪过程中存在明显来回摆动。",
                "Elevated tracking RMSE; work on matching target velocity rather than oscillating across it.",
            )
        };
        add(stop, sc, format!("{:.2}°", rmse), summary);
    } else if !is_beam_tick && fk.total_flicks_analyzed >= 5 {
        let over = fk.initial_landing_classification_pct.overshoot;
        let mag = fk.avg_overshoot_magnitude_deg;
        let sc = clamp_score(97.0 - over * 1.18 - mag * 4.5, 28.0, 99.0);
        let summary = if sc >= 85 {
            tr(
                lang,
                "初段急停刹得非常干脆，极少出现甩过头后再往回拖拽的过冲。",
                "Crisp flick braking; very little overshoot rebound after initial landing.",
            )
        } else if sc >= 68 {
            tr(
                lang,
                "急停控枪总体稳健，略微提早半拍减速即可明显压缩过冲回拉。",
                "Solid braking overall; start decelerating a fraction earlier to cut overshoot.",
            )
        } else {
            tr(
                lang,
                "过冲比例偏高，初段惯性过大或接近靶位时刹停偏晚，建议练习轻微欠冲两段停。",
                "High overshoot rate; brake earlier at ~95% distance and finish with a light micro-step.",
            )
        };
        add(stop, sc, format!("{:.1}% / {:.2}°", over, mag), summary);
    }

    if is_tracking_cont && has_tracking_gain(tr_data) {
        let gain_err = (tr_data.velocity_gain_mean - 1.0).abs();
        let sc = clamp_score(96.0 - gain_err * 95.0, 30.0, 99.0);
        let summary = if sc >= 82 {
            tr(
                lang,
                "目标同向速度增益接近 1.0，手眼速度同步非常自然。",
                "Velocity gain is tightly locked near 1.0, showing natural hand-eye speed matching.",
            )
        } else if tr_data.velocity_gain_mean < 1.0 {
            tr(
                lang,
                "同向速度增益低于 1.0，准星同向速度低于目标角速度。",
                "Velocity gain < 1.0: the crosshair moves more slowly than the target in its direction.",
            )
        } else {
            tr(
                lang,
                "同向速度增益高于 1.0，准星同向速度高于目标角速度。",
                "Velocity gain > 1.0: the crosshair moves faster than the target in its direction.",
            )
        };
        add(
            micro,
            sc,
            format!("Gain {:.2}", tr_data.velocity_gain_mean),
            summary,
        );
    } else if has_shots {
        let drift = sm.click_disturbance.avg_pre_click_12ms_drift_norm;
        let path_eff = sw.avg_path_efficiency_ratio;
        let raw = if path_eff > 0.0 {
            58.0 + (path_eff - 0.72) * 145.0 - (drift - 0.05).max(0.0) * 110.0
        } else {
            88.0 - (drift - 0.05).max(0.0) * 140.0
        };
        let sc = clamp_score(raw, 30.0, 99.0);
        let summary = if path_eff <= 0.0 {
            tr(
                lang,
                "没有有效转火路径，仅按开火前 12ms 漂移评分。",
                "No measured switch paths. Scored on 12ms pre-click drift only.",
            )
        } else if sc >= 84 {
            tr(
                lang,
                "路径直度与开火前 12ms 静稳度俱佳，点击动作很少拽偏准星。",
                "Clean flick straightness and calm 12ms pre-click stability.",
            )
        } else if sc >= 68 {
            tr(
                lang,
                "直度与微调可控，注意按键瞬间抑制无名指/拇指同步夹紧带来的牵拉漂移。",
                "Controllable micro-aim; keep thumb and ring finger relaxed during LMB actuation.",
            )
        } else {
            tr(
                lang,
                "路径绕弧或开火前 12ms 牵拉漂移明显，需把“停稳确认”与“食指轻点”解耦。",
                "Noticeable curvature or pre-click tension pull; isolate index clicking after stopping.",
            )
        };
        add(micro, sc, format!("{:.3}R", drift), summary);
    }

    if is_tracking_cont && tr_data.reversal_reaction_latency_ms_avg > 0.0 {
        let lat = tr_data.reversal_reaction_latency_ms_avg;
        let sc = clamp_score(98.0 - (lat - 140.0).max(0.0) * 0.25, 32.0, 99.0);
        let summary = if sc >= 82 {
            tr(
                lang,
                "目标变向折返的反应极快，几乎无无效反向拖延。",
                "Fast reversal reaction latency right as targets change direction.",
            )
        } else if sc >= 66 {
            tr(
                lang,
                "目标变向后的反应延迟处于中等区间，保持纯视觉确认后再跟进（避免提前猜向）有助于稳住换向贴合。",
                "Moderate reversal latency; react purely to visual direction changes rather than guessing.",
            )
        } else {
            tr(
                lang,
                "折返反应偏慢，目标换向后准星惯性继续冲出较多时间。",
                "Slow reversal latency; reduce arm momentum so direction flips respond cleanly.",
            )
        };
        add(tempo, sc, format!("{:.0} ms", lat), summary);
    } else if funnel.total_ttfs_avg > 0.0 && has_shots {
        let ttfs = funnel.total_ttfs_avg;
        let sc = if ttfs <= 280.0 {
            clamp_score(96.0, 40.0, 99.0)
        } else if ttfs <= 460.0 {
            clamp_score(96.0 - (ttfs - 280.0) * 0.11, 35.0, 99.0)
        } else {
            clamp_score(76.2 - (ttfs - 460.0) * 0.09, 32.0, 99.0)
        };
        let summary = if sc >= 84 {
            tr(
                lang,
                "从视觉确认到开火的四段总耗时非常紧凑，出手果断且节奏高效。",
                "Compact total reaction funnel; decisive launch and crisp confirmation tempo.",
            )
        } else if sc >= 68 {
            tr(
                lang,
                "定位节奏偏稳健，适当加快初段大甩可释放更多得分空间。",
                "Steady pacing; slightly faster primary transit can lift score tempo.",
            )
        } else {
            tr(
                lang,
                "单次从看靶到开火的耗时偏长，可关注视觉确认或微调是否反复犹豫。",
                "Slow total reaction time; watch for hesitation during visual lock or micro-settling.",
            )
        };
        add(tempo, sc, format!("{:.0} ms", ttfs), summary);
    }

    // (5) 平滑度与防震颤（点击与跟靶共用）
    let score = compute_smoothness_score(
        sm.log_dimensionless_jerk_avg,
        sm.high_freq_tremor_8_25hz_power_ratio,
        sm.velocity_cv_steady,
    );
    if score > 0.0 {
        let sc = score as u8;
        let summary = if sc >= 84 {
            tr(
                lang,
                "轨迹加减速曲线平顺，8–25Hz 高频准星波动很低，动作衔接干净。",
                "Fluid acceleration profile with very low 8–25Hz crosshair fluctuation.",
            )
        } else if sc >= 68 {
            tr(
                lang,
                "平滑度良好，部分时段存在轻微速度波纹，保持前臂滑行连续性即可。",
                "Good smoothness overall; keep forearm glide light to avoid minor ripples.",
            )
        } else {
            tr(
                lang,
                "检测到较多高频准星波动或速度突变，可能与连续快速变向、频繁修正或握持用力偏大有关。",
                "Elevated high-frequency crosshair fluctuation or speed spikes detected; may reflect rapid changes, frequent corrections, or excess grip force.",
            )
        };
        add(
            smooth,
            sc,
            format!("LDLJ {:.2}", sm.log_dimensionless_jerk_avg),
            summary,
        );
    }

    // (6) 动作稳定与抗疲劳（结合分段 ACC / LDLJ 漂移）
    if segs.len() >= 2 {
        let first_acc = segs.first().map(|s| s.acc_pct).unwrap_or(0.0);
        let last_acc = segs.last().map(|s| s.acc_pct).unwrap_or(0.0);
        let acc_drift = last_acc - first_acc;
        let spread = segs
            .iter()
            .map(|s| s.acc_pct)
            .fold(0.0_f32, f32::max)
            - segs
                .iter()
                .map(|s| s.acc_pct)
                .fold(100.0_f32, f32::min);
        let drop_pen = (-acc_drift).max(0.0) * 1.6;
        let sc = clamp_score(95.0 - spread * 0.9 - drop_pen, 32.0, 99.0);
        let metric = if acc_drift.abs() < 0.05 {
            "0.0%".to_string()
        } else if acc_drift > 0.0 {
            format!("+{:.1}%", acc_drift)
        } else {
            format!("{:.1}%", acc_drift)
        };
        let summary = if sc >= 84 {
            tr(
                lang,
                "各有效时段命中率稳定，未见明显下降。",
                "Accuracy stayed consistent across measured intervals.",
            )
        } else if sc >= 68 {
            tr(
                lang,
                "局内表现小幅波动，后半程留意保持呼吸与手腕轻握节奏。",
                "Mild intra-run variance; maintain steady breathing and grip relaxation late in the run.",
            )
        } else {
            tr(
                lang,
                "各有效时段命中率波动偏大，建议每打 2–3 轮短暂松手抖腕 15 秒。",
                "Large variation across measured intervals; pause briefly between runs to shake out wrist tension.",
            )
        };
        add(consistency, sc, metric, summary);
    }

    let overall_score = weighted_score(&dimensions);
    let overall_grade = grade_of(overall_score);

    // ------------------------------------------------------------------------
    // 2. 0–100 手部紧张度模型 & 10 段走势
    // ------------------------------------------------------------------------
    let tension = build_hand_tension_insight(report, mode, grip_key, lang);

    // ------------------------------------------------------------------------
    // 3. 即时教练速览（先鼓励 -> 再短板与问题发号跳转 -> 下局可量化目标）
    // ------------------------------------------------------------------------
    let mut ranked_desc = dimensions.clone();
    ranked_desc.sort_by_key(|entry| std::cmp::Reverse(entry.score));
    let mut highlights = Vec::new();
    for best in ranked_desc.iter().take(2) {
        if best.score < 70 {
            break;
        }
        highlights.push(CoachHighlight {
            title: match lang {
                UiLang::Zh => format!("{} 表现突出（{} 分）", best.name, best.score),
                UiLang::En => format!("{} Stands Out ({})", best.name, best.score),
            },
            badge: format!("{} · {}", best.grade, best.metric_value),
            detail: best.summary.clone(),
        });
    }
    if highlights.is_empty() {
        highlights.push(CoachHighlight {
            title: tr(lang, "遥测基线已建立", "Telemetry Baseline Established").to_string(),
            badge: format!("{} {}", overall_score, overall_grade),
            detail: tr(
                lang,
                "已完整采集 3D 靶面落点与运动学轨迹，定位核心短板后下一轮即可对照验证提升。",
                "Full 3D target plane & kinematics recorded; isolate the top bottleneck next run.",
            )
            .to_string(),
        });
    }

    let mut ranked_asc = dimensions.clone();
    ranked_asc.sort_by_key(|a| a.score);
    let mut issues = Vec::new();
    for weak in ranked_asc.iter().take(2) {
        if weak.score >= 88 {
            break;
        }
        let (example_shots, focus_axis) =
            pick_example_shots_for_dimension(weak.key, &report.shot_events);
        issues.push(CoachIssue {
            title: match lang {
                UiLang::Zh => format!("短板优先关注：{}（{} 分）", weak.name, weak.score),
                UiLang::En => format!("Priority Focus: {} ({})", weak.name, weak.score),
            },
            severity: if weak.score < 68 {
                "high"
            } else if weak.score < 82 {
                "medium"
            } else {
                "low"
            },
            metric: weak.metric_value.clone(),
            detail: weak.summary.clone(),
            example_shots,
            focus_axis,
        });
    }

    let weakest = &ranked_asc[0];
    let fallback_goal = match weakest.key {
        "stopping_or_rmse"
            if !is_tracking_cont
                && !is_beam_tick
                && fk.total_flicks_analyzed >= 5
                && fk.initial_landing_classification_pct.overshoot > 8.0 =>
        {
            let cur = fk.initial_landing_classification_pct.overshoot;
            match lang {
                UiLang::Zh => format!(
                    "下局试试：甩枪快到位前早点收一点劲，减少甩过头再往回拉（本局过冲 {:.1}%）。",
                    cur
                ),
                UiLang::En => format!(
                    "Try next run: Ease off slightly before arriving on target to reduce overshooting ({:.1}% this run).",
                    cur
                ),
            }
        }
        "micro_or_gain" if !is_tracking_cont && !is_beam_tick && has_shots => {
            let drift = sm.click_disturbance.avg_pre_click_12ms_drift_norm;
            let path_eff = sw.avg_path_efficiency_ratio;
            if drift > 0.12 {
                match lang {
                    UiLang::Zh => format!(
                        "下局试试：开枪时轻一点按左键、减少其他手指顺带发力，或换键盘键开火打 1 局对照（本局 12ms 偏移 {:.3}R）。",
                        drift
                    ),
                    UiLang::En => format!(
                        "Try next run: Press LMB lighter with less extra finger force, or test 1 run with a keyboard fire key (12 ms drift {:.3}R).",
                        drift
                    ),
                }
            } else if path_eff > 0.0 && path_eff < 0.88 {
                match lang {
                    UiLang::Zh => format!(
                        "下局试试：起手直接对准目标连线拉枪，减少中段绕远路（本局路径直度 {:.0}%）。",
                        path_eff * 100.0
                    ),
                    UiLang::En => format!(
                        "Try next run: Launch straighter toward the target to cut mid-flick arc (straightness {:.0}%).",
                        path_eff * 100.0
                    ),
                }
            } else if weakest.score >= 84 || overall_score >= 84 {
                tr(
                    lang,
                    "这局动作很干净，没有测到明显坏习惯；下局可以在稳住命中率的前提下，试着稍微提一点速度。",
                    "Clean run with no clear bad habits measured; try nudging speed up slightly while keeping accuracy steady.",
                )
                .to_string()
            } else {
                tr(
                    lang,
                    "下局试试：快速移动时可以短暂发力，快到位前早点收一点劲，给最后小微调留出余力。",
                    "Try next run: Use brief force on fast moves, then ease off slightly before landing so micro-adjustments stay fluid.",
                )
                .to_string()
            }
        }
        "tempo_or_reversal"
            if !is_tracking_cont
                && !is_beam_tick
                && has_shots
                && funnel.total_ttfs_avg > 275.0
                && weakest.score < 84 =>
        {
            tr(
                lang,
                "下局试试：稳住命中率的前提下稍微加快第一下起手速度，瞄准后别停太久再开枪。",
                "Try next run: Launch the initial flick a bit quicker while keeping accuracy steady, and avoid lingering after settling.",
            )
            .to_string()
        }
        _ if is_tracking_cont => {
            if weakest.score < 84 {
                tr(
                    lang,
                    "下局试试：跟枪时尽量让准星和目标移动得一样快，减少“落后→猛追→冲过头”的拉锯。",
                    "Try next run: Match your crosshair speed to the target to reduce the lag-snap-overshoot cycle.",
                )
                .to_string()
            } else {
                tr(
                    lang,
                    "这局跟枪动作很干净，没有测到明显坏习惯；下局可以保持节奏，或尝试更快、更小的目标进阶。",
                    "Clean tracking run with no clear bad habits measured; keep this rhythm or step up to faster/smaller targets.",
                )
                .to_string()
            }
        }
        _ if is_beam_tick && !is_tracking_cont => {
            if weakest.score < 84 {
                tr(
                    lang,
                    "下局试试：击杀当前目标后立刻顺势移向下一个，切换快到位前早点收一点劲。",
                    "Try next run: Transition smoothly to the next target right after elimination, easing off slightly before landing.",
                )
                .to_string()
            } else {
                tr(
                    lang,
                    "这局转火衔接很干净，没有测到明显坏习惯；下局可以在稳住命中率的前提下，试着再提一点切换节奏。",
                    "Clean target switching run with no clear bad habits measured; try pushing transition pace slightly while staying accurate.",
                )
                .to_string()
            }
        }
        _ if weakest.score >= 84 || overall_score >= 84 => tr(
            lang,
            "这局动作很干净，没有测到明显坏习惯；下局可以在稳住命中率的前提下，试着稍微提一点速度。",
            "Clean run with no clear bad habits measured; try nudging speed up slightly while keeping accuracy steady.",
        )
        .to_string(),
        _ => tr(
            lang,
            "下局试试：快速移动时可以短暂发力，快到位前早点收一点劲，给最后小微调留出余力。",
            "Try next run: Use brief force on fast moves, then ease off slightly before landing so micro-adjustments stay fluid.",
        )
        .to_string(),
    };

    // ------------------------------------------------------------------------
    // 4. 应用内灵敏度参考（基于当前或全局注入的客观 SensitivityMeta）
    // ------------------------------------------------------------------------
    let new_issues = measured_issues(report, lang);
    let measured_habit_goals: Vec<(String, String)> = new_issues
        .iter()
        .map(|(issue, goal)| (issue.title.clone(), (*goal).to_string()))
        .collect();
    let next_session_goal = if let Some((_, goal)) = new_issues.first() {
        match lang {
            UiLang::Zh => {
                let body = goal
                    .strip_prefix("下局")
                    .map(str::trim_start)
                    .unwrap_or(*goal);
                format!("下局试试：{body}")
            }
            UiLang::En => format!("Try next run: {goal}"),
        }
    } else {
        fallback_goal
    };
    issues.splice(0..0, new_issues.into_iter().map(|(issue, _)| issue));
    let effective_sens = report.session_meta.sensitivity.as_ref().or(fallback_sens);
    let sensitivity_hint = effective_sens.and_then(|s| build_sensitivity_hint(report, &tension, s, lang));

    LocalSessionInsights {
        mode_label,
        mode: Some(mode),
        overall_score,
        overall_grade,
        dimensions,
        highlights,
        issues,
        next_session_goal,
        measured_habit_goals,
        tension,
        sensitivity_hint,
    }
}

fn wilson_lower_bound_pct(k: u32, n: u32) -> f32 {
    if n == 0 {
        return 0.0;
    }
    let nf = n as f32;
    let p = (k as f32 / nf).clamp(0.0, 1.0);
    let z = 1.96_f32;
    let z2 = z * z;
    let denom = 1.0 + z2 / nf;
    let center = p + z2 / (2.0 * nf);
    let margin = z * ((p * (1.0 - p) + z2 / (4.0 * nf)) / nf).sqrt();
    (((center - margin) / denom) * 100.0).clamp(0.0, 100.0)
}

fn format_mmss_tenths(ms: f32) -> String {
    let total_tenths = (ms.max(0.0) / 100.0).round() as u64;
    let mins = total_tenths / 600;
    let secs = (total_tenths % 600) / 10;
    let tenths = total_tenths % 10;
    format!("{mins:02}:{secs:02}.{tenths}")
}

/// 结论及动作只在界面内生成。样本数不足时保留基础诊断。
fn measured_issues(report: &AiCoachSessionReport, lang: UiLang) -> Vec<(CoachIssue, &'static str)> {
    let mut result = Vec::new();
    let mut add_sev = |title: &str,
                       severity: &'static str,
                       metric: String,
                       detail: String,
                       goal,
                       kind: &str| {
        let examples = report
            .shot_events
            .iter()
            .filter(|s| !kind.is_empty() && s.miss_timing_kind == kind)
            .take(3)
            .map(|s| s.shot_id)
            .collect();
        result.push((
            CoachIssue {
                title: title.into(),
                severity,
                metric,
                detail,
                example_shots: examples,
                focus_axis: FocusYAxisHint::TotalTimeMs,
            },
            goal,
        ));
    };
    let t = &report.tracking_analysis;
    if t.applicable && t.steady_tracking_sec >= 6.0 && t.unprompted_reversal_count >= 3 {
        let rate_per_min = t.unprompted_reversal_count as f32 * 60.0 / t.steady_tracking_sec;
        if rate_per_min >= 5.0 {
            let sev = if rate_per_min >= 10.0 { "high" } else { "medium" };
            let off_sec = t.unprompted_reversal_off_target_ms / 1000.0;
            let replay_hint = if t.unprompted_reversal_timestamps_ms.is_empty() {
                String::new()
            } else {
                let stamps: Vec<String> = t
                    .unprompted_reversal_timestamps_ms
                    .iter()
                    .take(3)
                    .map(|&ms| format_mmss_tenths(ms))
                    .collect();
                match lang {
                    UiLang::Zh => format!(" · 局内时间 {}", stamps.join(" / ")),
                    UiLang::En => format!(" · Session time {}", stamps.join(" / ")),
                }
            };
            add_sev(
                tr(
                    lang,
                    "目标还没掉头，准星就往回拉了",
                    "Crosshair reversed before target turned",
                ),
                sev,
                match lang {
                    UiLang::Zh => format!(
                        "{} 次 ({:.1}/分 · 稳态 {:.0}s)",
                        t.unprompted_reversal_count, rate_per_min, t.steady_tracking_sec
                    ),
                    UiLang::En => format!(
                        "{}x ({:.1}/min · {:.0}s steady)",
                        t.unprompted_reversal_count, rate_per_min, t.steady_tracking_sec
                    ),
                },
                match lang {
                    UiLang::Zh => format!(
                        "在目标保持同向移动的 {:.0} 秒里，准星提前反向拉动 {} 次并拉大误差（伴随脱靶约 {:.1} 秒）；可能是在猜目标何时掉头，也可能是修正幅度偏大{replay_hint}",
                        t.steady_tracking_sec, t.unprompted_reversal_count, off_sec
                    ),
                    UiLang::En => format!(
                        "During {:.0}s of steady same-direction travel, crosshair reversed {} times and widened error (~{:.1}s off target); may reflect guessing turns or oversized corrections{replay_hint}",
                        t.steady_tracking_sec, t.unprompted_reversal_count, off_sec
                    ),
                },
                tr(
                    lang,
                    "目标还在往前走就继续顺着跟，看到它真的掉头再跟着转。",
                    "Keep following the target's current direction until you clearly see it turn.",
                ),
                "",
            );
        }
    }
    if t.applicable && t.steady_tracking_sec >= 8.0 && t.steady_center_crossings >= 8 {
        let crossing_per_min = t.steady_center_crossings as f32 * 60.0 / t.steady_tracking_sec;
        if crossing_per_min >= 18.0 && t.time_on_target_pct < 82.0 {
            add_sev(
                tr(
                    lang,
                    "跟枪时在目标前后反复拉锯",
                    "Back-and-forth speed sawtooth on target",
                ),
                "medium",
                match lang {
                    UiLang::Zh => format!(
                        "{} 次 ({:.0}/分 · 稳态 {:.0}s)",
                        t.steady_center_crossings, crossing_per_min, t.steady_tracking_sec
                    ),
                    UiLang::En => format!(
                        "{}x ({:.0}/min · {:.0}s steady)",
                        t.steady_center_crossings, crossing_per_min, t.steady_tracking_sec
                    ),
                },
                match lang {
                    UiLang::Zh => format!(
                        "目标稳定移动 {:.0} 秒内，准星沿运动方向反复穿越靶心 {} 次，容易在落后与追过头之间来回摆动",
                        t.steady_tracking_sec, t.steady_center_crossings
                    ),
                    UiLang::En => format!(
                        "During {:.0}s of steady motion, crosshair crossed target center {} times along the travel axis",
                        t.steady_tracking_sec, t.steady_center_crossings
                    ),
                },
                tr(
                    lang,
                    "下局尽量让鼠标和目标保持相近的移动速度，减少猛追急停。",
                    "Match your crosshair speed to the target to reduce lagging and surging.",
                ),
                "",
            );
        }
    }
    if t.applicable
        && t.directional_reacquisition_count >= 4
        && t.recovery_overshoot_count >= 3
        && (t.recovery_overshoot_count as f32 / t.directional_reacquisition_count as f32) >= 0.35
    {
        let ratio_pct = 100.0 * t.recovery_overshoot_count as f32 / t.directional_reacquisition_count as f32;
        add_sev(
            tr(
                lang,
                "追回目标后容易从另一侧滑出",
                "Overshooting past target on recovery",
            ),
            "medium",
            format!(
                "{}/{} ({:.0}%)",
                t.recovery_overshoot_count, t.directional_reacquisition_count, ratio_pct
            ),
            match lang {
                UiLang::Zh => format!(
                    "{} 次脱靶追回中，有 {} 次（{:.0}%）在 350 ms 内从另一侧再次滑出",
                    t.directional_reacquisition_count, t.recovery_overshoot_count, ratio_pct
                ),
                UiLang::En => format!(
                    "In {} reacquisitions, {} ({:.0}%) exited from the opposite side within 350 ms",
                    t.directional_reacquisition_count, t.recovery_overshoot_count, ratio_pct
                ),
            },
            tr(
                lang,
                "追回目标快到位前早点收一点劲，再顺着目标速度接上。",
                "Ease off slightly before re-entering the target, then match its speed.",
            ),
            "",
        );
    }
    if t.applicable
        && t.cross_track_observed_sec >= 8.0
        && t.cross_track_rmse_r >= 0.85
        && t.time_on_target_pct < 75.0
    {
        add_sev(
            tr(
                lang,
                "跟枪时无关方向偏移偏大",
                "Elevated off-axis tracking drift",
            ),
            "medium",
            format!("{:.2} R (n={:.0}s)", t.cross_track_rmse_r, t.cross_track_observed_sec),
            match lang {
                UiLang::Zh => format!(
                    "稳态跟枪时垂直于目标运动方向的均方根偏移为 {:.2} R（例如左右跟枪时上下飘移偏多）",
                    t.cross_track_rmse_r
                ),
                UiLang::En => format!(
                    "Perpendicular drift RMSE during steady tracking is {:.2} R",
                    t.cross_track_rmse_r
                ),
            },
            tr(
                lang,
                "跟枪时留意稳住垂直于移动的方向（如左右跟枪时减少上下飘移）。",
                "Keep the axis perpendicular to target motion steady (e.g. less vertical drift on horizontal strafes).",
            ),
            "",
        );
    }
    if t.applicable && t.reversal_count >= 5 && t.anticipation_reversal_pct >= 25.0 {
        let early_k = t.reversal_count.saturating_sub(t.reactive_count);
        let sev = if wilson_lower_bound_pct(early_k, t.reversal_count) >= 25.0 {
            "high"
        } else {
            "medium"
        };
        add_sev(
            tr(
                lang,
                "目标掉头前后容易提前转向",
                "Turning early around target reversals",
            ),
            sev,
            format!(
                "{:.0}% ({} n={})",
                t.anticipation_reversal_pct,
                tr(lang, "已配对", "matched"),
                t.reversal_count
            ),
            match lang {
                UiLang::Zh => format!(
                    "目标变向前 60 ms 至后 75 ms 内就跟着转向的已配对占比 {:.0}%（可能是在猜方向，也可能是短折返节奏重合）",
                    t.anticipation_reversal_pct
                ),
                UiLang::En => format!(
                    "Matched turns from 60 ms before to 75 ms after target reversal: {:.0}% (may reflect guessing or tight strafe overlap)",
                    t.anticipation_reversal_pct
                ),
            },
            tr(
                lang,
                "目标还在往前走时继续顺着跟，看到它真的掉头再跟着调整方向。",
                "Keep following the target's current direction until you clearly see it reverse.",
            ),
            "",
        );
    }
    let b = &report.flick_kinetics.miss_timing_breakdown;
    if !is_beam_tick_session(report) && b.total_misses_analyzed >= 5 {
        let total_shots = report.session_meta.integrity_check.official_shots_fired;
        if b.early_click_pct >= 38.0 && b.late_click_pct >= 38.0 {
            add_sev(
                tr(
                    lang,
                    "开火时机分散（早按与晚按并存）",
                    "Inconsistent click timing (early & late)",
                ),
                "high",
                format!(
                    "{:.0}% / {:.0}% ({} n={})",
                    b.early_click_pct,
                    b.late_click_pct,
                    tr(lang, "空枪", "misses"),
                    b.total_misses_analyzed
                ),
                match lang {
                    UiLang::Zh => {
                        if total_shots > 0 {
                            format!(
                                "被分析空枪 {} 次（本局 {} 枪）中，早按 {:.0}% 与晚按 {:.0}% 均较高，出手节奏不够稳定",
                                b.total_misses_analyzed, total_shots, b.early_click_pct, b.late_click_pct
                            )
                        } else {
                            format!(
                                "被分析空枪 {} 次中，早按 {:.0}% 与晚按 {:.0}% 均较高，出手节奏不够稳定",
                                b.total_misses_analyzed, b.early_click_pct, b.late_click_pct
                            )
                        }
                    }
                    UiLang::En => {
                        if total_shots > 0 {
                            format!(
                                "Across {} analyzed misses ({} shots total), both early ({:.0}%) and late ({:.0}%) clicks are elevated",
                                b.total_misses_analyzed, total_shots, b.early_click_pct, b.late_click_pct
                            )
                        } else {
                            format!(
                                "Across {} analyzed misses, both early ({:.0}%) and late ({:.0}%) clicks are elevated",
                                b.total_misses_analyzed, b.early_click_pct, b.late_click_pct
                            )
                        }
                    }
                },
                tr(
                    lang,
                    "下局放慢半拍，统一在准星稳定落入靶面后再按左键。",
                    "Slow the tempo slightly and click consistently once settled on target.",
                ),
                "",
            );
        } else if b.early_click_pct >= 42.0 && b.early_click_pct >= b.late_click_pct + 12.0 {
            add_sev(
                tr(lang, "还没瞄到就开枪", "Clicking before entering target"),
                "high",
                format!(
                    "{:.0}% ({} n={})",
                    b.early_click_pct,
                    tr(lang, "空枪", "misses"),
                    b.total_misses_analyzed
                ),
                match lang {
                    UiLang::Zh => {
                        if total_shots > 0 {
                            format!(
                                "被分析空枪 {} 次（本局 {} 枪）中，{:.0}% 开火后才进靶，平均早按 {:.0} ms",
                                b.total_misses_analyzed, total_shots, b.early_click_pct, b.avg_early_lead_ms
                            )
                        } else {
                            format!(
                                "被分析空枪 {} 次中，{:.0}% 开火后才进靶，平均早按 {:.0} ms",
                                b.total_misses_analyzed, b.early_click_pct, b.avg_early_lead_ms
                            )
                        }
                    }
                    UiLang::En => {
                        if total_shots > 0 {
                            format!(
                                "Across {} analyzed misses ({} shots total), {:.0}% crossed onto target after firing (avg {:.0} ms early)",
                                b.total_misses_analyzed, total_shots, b.early_click_pct, b.avg_early_lead_ms
                            )
                        } else {
                            format!(
                                "Across {} analyzed misses, {:.0}% crossed onto target after firing (avg {:.0} ms early)",
                                b.total_misses_analyzed, b.early_click_pct, b.avg_early_lead_ms
                            )
                        }
                    }
                },
                tr(
                    lang,
                    "下局等准星确实进入目标后再按左键。",
                    "Wait until the crosshair is clearly inside the target before clicking.",
                ),
                "EARLY_CLICK",
            );
        } else if b.late_click_pct >= 42.0 && b.late_click_pct >= b.early_click_pct + 12.0 {
            add_sev(
                tr(lang, "划过目标才开枪", "Clicking after passing target"),
                "high",
                format!(
                    "{:.0}% ({} n={})",
                    b.late_click_pct,
                    tr(lang, "空枪", "misses"),
                    b.total_misses_analyzed
                ),
                match lang {
                    UiLang::Zh => {
                        if total_shots > 0 {
                            format!(
                                "被分析空枪 {} 次（本局 {} 枪）中，{:.0}% 开火前已经滑出，平均晚按 {:.0} ms",
                                b.total_misses_analyzed, total_shots, b.late_click_pct, b.avg_late_lag_ms
                            )
                        } else {
                            format!(
                                "被分析空枪 {} 次中，{:.0}% 开火前已经滑出，平均晚按 {:.0} ms",
                                b.total_misses_analyzed, b.late_click_pct, b.avg_late_lag_ms
                            )
                        }
                    }
                    UiLang::En => {
                        if total_shots > 0 {
                            format!(
                                "Across {} analyzed misses ({} shots total), {:.0}% passed through before firing (avg {:.0} ms late)",
                                b.total_misses_analyzed, total_shots, b.late_click_pct, b.avg_late_lag_ms
                            )
                        } else {
                            format!(
                                "Across {} analyzed misses, {:.0}% passed through before firing (avg {:.0} ms late)",
                                b.total_misses_analyzed, b.late_click_pct, b.avg_late_lag_ms
                            )
                        }
                    }
                },
                tr(
                    lang,
                    "下局试着在准星仍留在目标内时开枪，别等划出再按。",
                    "Try clicking while the crosshair is still inside the target rather than after sliding off.",
                ),
                "LATE_CLICK",
            );
        }
    }
    if t.applicable && t.reacquisition_count >= 3 && t.avg_reacquisition_ms >= 250.0 {
        add_sev(
            tr(
                lang,
                "跟丢后重新追上较慢",
                "Slow reacquisition after losing target",
            ),
            "high",
            format!("{:.0} ms (n={})", t.avg_reacquisition_ms, t.reacquisition_count),
            match lang {
                UiLang::Zh => format!(
                    "脱靶后重新站稳目标平均用时 {:.0} ms（不同目标速度与大小差异较大，建议优先对比自己同项目历史）",
                    t.avg_reacquisition_ms
                ),
                UiLang::En => format!(
                    "Average time to settle back on target: {:.0} ms (varies widely by target speed and size; compare against your own history)",
                    t.avg_reacquisition_ms
                ),
            },
            tr(
                lang,
                "跟丢后按实际距离追回目标，尽量避免连续修正过头。",
                "Recover proportionally to the gap and avoid repeated over-corrections.",
            ),
            "",
        );
    }
    if let Some(g) = report
        .accuracy_heatmap
        .fov_zone_grid
        .as_ref()
        .filter(|g| !g.estimated)
    {
        let outer: u32 = g
            .cells
            .iter()
            .enumerate()
            .filter(|(i, _)| !matches!(*i, 6..=8))
            .map(|(_, c)| c.shots)
            .sum();
        let delta = g.peripheral_ttfm_ms - g.center_ttfm_ms;
        if g.cells.get(7).is_some_and(|c| c.shots >= 5) && outer >= 5 && delta >= 40.0 {
            add_sev(
                tr(
                    lang,
                    "视野边缘起动较慢",
                    "Slower starts at the edge of vision",
                ),
                "high",
                format!("+{delta:.0} ms"),
                match lang {
                    UiLang::Zh => format!(
                        "外围目标比中央目标起动平均慢 +{delta:.0} ms（也可能受目标距离与刷新条件影响）"
                    ),
                    UiLang::En => format!(
                        "Peripheral targets started +{delta:.0} ms slower on average than center (may also reflect distance and spawn conditions)"
                    ),
                },
                tr(
                    lang,
                    "可以试着先把视线移到新目标，再带动鼠标起步。",
                    "Try shifting your focus to the new target before launching the mouse.",
                ),
                "",
            );
        }
    }
    result
}

fn pick_example_shots_for_dimension(
    dim_key: &str,
    shots: &[ShotEventRecord],
) -> (Vec<u32>, FocusYAxisHint) {
    if shots.is_empty() {
        return (Vec::new(), FocusYAxisHint::TotalTimeMs);
    }
    let mut ranked: Vec<(f32, u32)> = match dim_key {
        "stopping_or_rmse" => {
            let overshoots: Vec<(f32, u32)> = shots
                .iter()
                .filter(|s| s.landing_type.eq_ignore_ascii_case("overshoot") || s.landing_ratio > 1.05)
                .map(|s| (s.landing_ratio, s.shot_id))
                .collect();
            if !overshoots.is_empty() {
                let mut v = overshoots;
                v.sort_by(|a, b| b.0.total_cmp(&a.0));
                return (
                    v.into_iter().take(5).map(|(_, id)| id).collect(),
                    FocusYAxisHint::LandingRatio,
                );
            }
            shots.iter().map(|s| ((s.landing_ratio - 1.0).abs(), s.shot_id)).collect()
        }
        "micro_or_gain" => {
            let mut v: Vec<(f32, u32)> = shots
                .iter()
                .map(|s| (s.pre_click_drift_norm, s.shot_id))
                .collect();
            v.sort_by(|a, b| b.0.total_cmp(&a.0));
            return (
                v.into_iter().take(5).map(|(_, id)| id).collect(),
                FocusYAxisHint::PreClickDrift,
            );
        }
        "tempo_or_reversal" => {
            let mut v: Vec<(f32, u32)> = shots
                .iter()
                .map(|s| (s.ttfm_ms + s.primary_flick_ms + s.micro_corr_ms + s.trigger_delay_ms, s.shot_id))
                .collect();
            v.sort_by(|a, b| b.0.total_cmp(&a.0));
            return (
                v.into_iter().take(5).map(|(_, id)| id).collect(),
                FocusYAxisHint::TotalTimeMs,
            );
        }
        _ => {
            let misses: Vec<(f32, u32)> = shots
                .iter()
                .filter(|s| !s.is_hit)
                .map(|s| (s.r_norm, s.shot_id))
                .collect();
            let mut v = if !misses.is_empty() {
                misses
            } else {
                shots.iter().map(|s| (s.r_norm, s.shot_id)).collect()
            };
            v.sort_by(|a, b| b.0.total_cmp(&a.0));
            return (
                v.into_iter().take(5).map(|(_, id)| id).collect(),
                FocusYAxisHint::RadialError,
            );
        }
    };
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    (
        ranked.into_iter().take(5).map(|(_, id)| id).collect(),
        FocusYAxisHint::LandingRatio,
    )
}

fn build_hand_tension_insight(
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
    let s_brake = if mode == KpiMetricMode::Click && fk.total_flicks_analyzed >= 5 {
        clamp_score(overshoot * 2.2 + fk.avg_overshoot_magnitude_deg * 8.0, 5.0, 98.0)
    } else if mode == KpiMetricMode::BeamTracking && has_tracking_gain(&report.tracking_analysis) {
        // 跟枪场景以稳态速度增益超前与 RMSE 估算紧绷刹车
        let lead_excess = (report.tracking_analysis.velocity_gain_mean - 1.0).max(0.0);
        clamp_score(lead_excess * 140.0 + report.tracking_analysis.steady_state_rmse_deg * 9.0, 10.0, 92.0)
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
                let t = &report.tracking_analysis;
                format!(
                    "Gain {:.2} / {:.2}°",
                    t.velocity_gain_mean, t.steady_state_rmse_deg
                )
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

    signals.retain(|signal| signal.score > 0);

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

fn status_of(score: u8) -> &'static str {
    if score <= 38 {
        "good"
    } else if score <= 64 {
        "warn"
    } else {
        "bad"
    }
}

/// 根据 0–100 动作波动指数返回 `(等级键, 状态标签, 总结评语)`
fn tension_level_meta(index: u8, lang: UiLang) -> (&'static str, &'static str, &'static str) {
    if index < 32 {
        (
            "relaxed",
            tr(lang, "平稳流畅", "Steady & Fluid"),
            tr(
                lang,
                "本局轨迹波动、开火前偏移与后程变化都保持在较低水平，动作衔接顺畅。",
                "Trajectory fluctuation, pre-click drift, and late-run variance all stayed low.",
            ),
        )
    } else if index < 54 {
        (
            "mild",
            tr(lang, "轻微波动", "Mild Fluctuation"),
            tr(
                lang,
                "整体比较稳定，部分阶段出现小幅速度或偏移波动，可结合回放留意收劲时机。",
                "Generally steady with minor speed or drift variation; notice when you ease off after fast moves.",
            ),
        )
    } else if index < 74 {
        (
            "high",
            tr(lang, "波动偏高", "Elevated Fluctuation"),
            tr(
                lang,
                "高频波动、过冲或开火前偏移偏高；可能与高难度快速变向有关，也可自查是否在快到位后仍持续绷紧。",
                "Higher fluctuation, overshoot, or pre-click drift; may reflect fast targets, or staying tense after landing.",
            ),
        )
    } else {
        (
            "severe",
            tr(lang, "波动显著（建议自查）", "High Fluctuation (Self-Check)"),
            tr(
                lang,
                "多项轨迹波动指标偏高（仅反映动作数据，不直接测握力）；建议对照回放检查发力收劲与开火稳定性。",
                "Multiple trajectory fluctuation indicators are elevated (data only, not direct grip force); review replay for pacing and click stability.",
            ),
        )
    }
}

/// 将多局应用内单局评分聚合成周期综合评分（仅内存展示，不序列化）
pub(crate) fn aggregate_period_insights(
    runs: &[&LocalSessionInsights],
    lang: UiLang,
) -> Option<LocalSessionInsights> {
    if runs.is_empty() {
        return None;
    }
    let n = runs.len();
    let mode = runs[0]
        .mode
        .filter(|&m| runs.iter().all(|r| r.mode == Some(m)));
    let mode_label = if let Some(mode) = mode {
        let label = match mode {
            KpiMetricMode::Click => tr(lang, "定位点射周期", "Clicking Period"),
            KpiMetricMode::BeamTracking => tr(lang, "连续跟靶周期", "Tracking Period"),
            KpiMetricMode::BeamSwitching => tr(lang, "光束转火周期", "Beam Switching Period"),
        };
        format!("{label} · {n} {}", tr(lang, "局", "runs"))
    } else {
        let count = |m| runs.iter().filter(|r| r.mode == Some(m)).count();
        let clicks = count(KpiMetricMode::Click);
        let tracking = count(KpiMetricMode::BeamTracking);
        let switching = count(KpiMetricMode::BeamSwitching);
        match lang {
            UiLang::Zh => {
                format!("综合周期 · {n} 局 ({clicks} 定位 / {tracking} 跟枪 / {switching} 转火)")
            }
            UiLang::En => {
                format!("Mixed · {n} runs ({clicks} Click / {tracking} Track / {switching} Switch)")
            }
        }
    };

    let mut dimensions = Vec::with_capacity(6);
    for (key, name, weight) in dimension_specs(mode, lang) {
        let mut sum = 0.0_f32;
        let mut min_s = u8::MAX;
        let mut max_s = 0_u8;
        let mut cnt = 0usize;
        let mut single_metric = String::new();
        for run in runs {
            if let Some(d) = run.dimensions.iter().find(|d| d.key == key) {
                sum += d.score as f32;
                min_s = min_s.min(d.score);
                max_s = max_s.max(d.score);
                if cnt == 0 {
                    single_metric = d.metric_value.clone();
                }
                cnt += 1;
            }
        }
        if cnt == 0 {
            continue;
        }
        let avg_score = clamp_score(sum / cnt as f32, 0.0, 100.0);
        let metric_value = if n == 1 {
            single_metric
        } else {
            match lang {
                UiLang::Zh => format!("均值 {avg_score} · 区间 {min_s}-{max_s} · {cnt}/{n} 局"),
                UiLang::En => format!("Avg {avg_score} · Range {min_s}-{max_s} · {cnt}/{n} runs"),
            }
        };
        let summary = if avg_score >= 84 {
            match lang {
                UiLang::Zh => format!("统计周期内 {} 均值达到 {}（最高 {}），属于当前稳定强势项。", name, avg_score, max_s),
                UiLang::En => format!("{} averages {} (peak {}) across this period — a clear strength.", name, avg_score, max_s),
            }
        } else if avg_score >= 70 {
            match lang {
                UiLang::Zh => format!("{} 周期均值 {}（波动 {}-{}），整体稳健，可通过针对性热身继续拔高上限。", name, avg_score, min_s, max_s),
                UiLang::En => format!("{} averages {} ({}-{} range); steady overall with room to raise your ceiling.", name, avg_score, min_s, max_s),
            }
        } else {
            match lang {
                UiLang::Zh => format!("{} 周期均值偏低（{}，最低 {}），建议下一阶段列为优先专项突破。", name, avg_score, min_s),
                UiLang::En => format!("{} averages {} (low {}); prioritize this dimension in your next block.", name, avg_score, min_s),
            }
        };
        dimensions.push(DimensionScore {
            key,
            name,
            score: avg_score,
            grade: grade_of(avg_score),
            metric_value,
            summary,
            weight,
        });
    }

    let overall_score = weighted_score(&dimensions);
    let overall_grade = grade_of(overall_score);

    // 聚合手部紧张度与 10 段全程走势
    let avg_tension_f = runs.iter().map(|r| r.tension.index as f32).sum::<f32>() / n as f32;
    let t_index = clamp_score(avg_tension_f, 5.0, 98.0);
    let (t_level, t_label, t_verdict) = tension_level_meta(t_index, lang);
    let mut segment_tension = [t_index; 10];
    for (seg_i, slot) in segment_tension.iter_mut().enumerate() {
        let seg_avg = runs
            .iter()
            .map(|r| r.tension.segment_tension[seg_i] as f32)
            .sum::<f32>()
            / n as f32;
        *slot = clamp_score(seg_avg, 5.0, 98.0);
    }

    let signal_specs: [(&str, &str, &str); 5] = [
        (
            "tremor",
            tr(lang, "8-25Hz 高频准星波动", "8-25Hz Crosshair Fluctuation"),
            tr(
                lang,
                "周期平均高频准星波动占比（快速变向、频繁修正或握持用力都可能推高该值）。",
                "Period average high-frequency crosshair fluctuation (rapid changes, corrections, or grip force may raise it).",
            ),
        ),
        (
            "twitch",
            tr(lang, "开火前 12ms 偏移", "Pre-Click 12ms Drift"),
            tr(
                lang,
                "周期平均开火前约 12ms 的准星偏移强度（仅反映轨迹偏移）。",
                "Period average pre-click 12 ms trajectory drift intensity.",
            ),
        ),
        (
            "brake",
            tr(lang, "过冲 / 跟靶误差", "Overshoot / Tracking Error"),
            tr(
                lang,
                "周期平均过冲比例与跟靶速度比、稳态误差。",
                "Period average overshoot and tracking gain / steady-state error.",
            ),
        ),
        (
            "stiction",
            tr(lang, "轨迹急动与速度波动", "Jerk & Speed Variation"),
            tr(
                lang,
                "周期平均轨迹平滑度（LDLJ）与移动速度波动（仅供参考）。",
                "Period average trajectory smoothness (LDLJ) and speed variation (reference only).",
            ),
        ),
        (
            "creep",
            tr(lang, "后半程表现变化", "Late-Run Change"),
            tr(
                lang,
                "周期平均前后有效时段的命中率与平滑度变化。",
                "Period average change in accuracy and smoothness between early and late intervals.",
            ),
        ),
    ];

    let mut signals = Vec::with_capacity(5);
    let mut s_tremor_avg = 0_u8;
    let mut s_twitch_avg = 0_u8;
    let mut s_stiction_avg = 0_u8;
    for (skey, sname, sdetail) in signal_specs {
        let mut ssum = 0.0_f32;
        let mut scnt = 0usize;
        for r in runs {
            if let Some(sig) = r.tension.signals.iter().find(|s| s.key == skey) {
                ssum += sig.score as f32;
                scnt += 1;
            }
        }
        if scnt == 0 {
            continue;
        }
        let sc = clamp_score(ssum / scnt as f32, 5.0, 98.0);
        match skey {
            "tremor" => s_tremor_avg = sc,
            "twitch" => s_twitch_avg = sc,
            "stiction" => s_stiction_avg = sc,
            _ => {}
        }
        signals.push(TensionSignalItem {
            key: skey,
            name: sname,
            score: sc,
            value_text: match lang {
                UiLang::Zh => format!("均分 {}/100", sc),
                UiLang::En => format!("Avg {}/100", sc),
            },
            status: status_of(sc),
            detail: sdetail.to_string(),
        });
    }

    let mut relaxation_tips = Vec::new();
    if let Some(first_tip) = runs.first().and_then(|r| r.tension.relaxation_tips.first()) {
        relaxation_tips.push(first_tip.clone());
    }
    if s_twitch_avg > 45 {
        relaxation_tips.push(
            tr(
                lang,
                "【周期重点 · 开火稳定性自查】统计期内开火前 12ms 偏移偏高，可尝试轻按左键或用键盘开火对照 1 局。",
                "[Period Focus · Fire Stability] Elevated average pre-click 12 ms drift; try lighter LMB presses or test a keyboard fire key for 1 run.",
            )
            .to_string(),
        );
    }
    if s_tremor_avg > 45 || s_stiction_avg > 45 {
        relaxation_tips.push(
            tr(
                lang,
                "【周期重点 · 发力与收劲】统计期内轨迹波动偏高；快到位前早点收劲，追上目标后别一直绷着，给微调留余力。",
                "[Period Focus · Effort & Release] Elevated trajectory fluctuation across runs; ease off before landing and avoid staying tense once settled.",
            )
            .to_string(),
        );
    }
    if relaxation_tips.len() < 2 {
        relaxation_tips.push(
            tr(
                lang,
                "【保持周期节奏】当前统计周期整体轨迹平稳度稳定，继续保持“该发力时发力、用完及时泄力”的节奏。",
                "[Steady Rhythm] Trajectory stability stayed solid across this period; keep cycling brief effort with timely release.",
            )
            .to_string(),
        );
    }

    let tension = HandTensionInsight {
        index: t_index,
        level: t_level,
        label: t_label,
        verdict: t_verdict.to_string(),
        segment_tension,
        signals,
        relaxation_tips,
    };

    // 周期亮点与瓶颈诊断
    let mut ranked_desc = dimensions.clone();
    ranked_desc.sort_by_key(|entry| std::cmp::Reverse(entry.score));
    let mut highlights = Vec::new();
    for best in ranked_desc.iter().take(2) {
        if best.score < 70 {
            break;
        }
        highlights.push(CoachHighlight {
            title: match lang {
                UiLang::Zh => format!("{} 周期表现突出（均分 {}）", best.name, best.score),
                UiLang::En => format!("{} Strong Over Period (Avg {})", best.name, best.score),
            },
            badge: format!("{} · {}", best.grade, best.metric_value),
            detail: best.summary.clone(),
        });
    }

    let mut ranked_asc = dimensions.clone();
    ranked_asc.sort_by_key(|a| a.score);
    let mut issues = Vec::new();
    for weak in ranked_asc.iter().take(2) {
        if weak.score >= 82 {
            break;
        }
        if weak.score >= 78 && !issues.is_empty() {
            break;
        }
        issues.push(CoachIssue {
            title: match lang {
                UiLang::Zh => format!("周期主要短板：{}（均分 {}）", weak.name, weak.score),
                UiLang::En => format!("Period Bottleneck: {} (Avg {})", weak.name, weak.score),
            },
            severity: if weak.score < 64 { "high" } else { "medium" },
            metric: weak.metric_value.clone(),
            detail: weak.summary.clone(),
            example_shots: Vec::new(),
            focus_axis: FocusYAxisHint::TotalTimeMs,
        });
    }

    // 统计跨局反复出现的 P0/P1 实测动作习惯（每局按标题去重）
    let mut habit_counts: Vec<(String, String, usize)> = Vec::new();
    for r in runs {
        let mut seen_this_run: Vec<&str> = Vec::new();
        for (title, goal) in &r.measured_habit_goals {
            if seen_this_run.contains(&title.as_str()) {
                continue;
            }
            seen_this_run.push(title.as_str());
            if let Some(entry) = habit_counts.iter_mut().find(|(t, _, _)| t == title) {
                entry.2 += 1;
            } else {
                habit_counts.push((title.clone(), goal.clone(), 1));
            }
        }
    }
    habit_counts.sort_by_key(|entry| std::cmp::Reverse(entry.2));

    let mut period_habit_goals = Vec::new();
    let next_session_goal = if n == 1 {
        period_habit_goals = runs[0].measured_habit_goals.clone();
        runs[0].next_session_goal.clone()
    } else if let Some((top_title, top_goal, hit_count)) = habit_counts.first().filter(|e| e.2 >= 2)
    {
        let hit_count = *hit_count;
        issues.insert(
            0,
            CoachIssue {
                title: match lang {
                    UiLang::Zh => format!("{top_title}（{hit_count}/{n} 局重复出现）"),
                    UiLang::En => format!("{top_title} ({hit_count}/{n} runs)"),
                },
                severity: if hit_count * 2 >= n {
                    "high"
                } else {
                    "medium"
                },
                metric: format!("{hit_count}/{n} {}", tr(lang, "局", "runs")),
                detail: match lang {
                    UiLang::Zh => format!(
                        "统计周期内 {n} 局中有 {hit_count} 局反复出现该现象，比单局偶发更值得优先调整。"
                    ),
                    UiLang::En => format!(
                        "Observed repeatedly in {hit_count} of {n} runs in this period — higher priority than a single-run dip."
                    ),
                },
                example_shots: Vec::new(),
                focus_axis: FocusYAxisHint::TotalTimeMs,
            },
        );
        period_habit_goals.push((top_title.clone(), top_goal.clone()));
        match lang {
            UiLang::Zh => {
                let body = top_goal
                    .strip_prefix("下局")
                    .map(str::trim_start)
                    .unwrap_or(top_goal.as_str());
                format!("阶段试试（{hit_count}/{n} 局出现「{top_title}」）：{body}")
            }
            UiLang::En => {
                format!("Period focus ({hit_count}/{n} runs: {top_title}): {top_goal}")
            }
        }
    } else if overall_score >= 84 || issues.is_empty() {
        tr(
            lang,
            "这阶段动作整体很稳，没有反复出现的明显坏习惯；可以在稳住命中率的前提下，逐步提速或尝试更高难度场景。",
            "Solid consistency this period with no recurring bad habits; gradually push speed or step up scenario difficulty.",
        )
        .to_string()
    } else {
        match mode {
            Some(KpiMetricMode::BeamTracking) => tr(
                lang,
                "阶段试试：这阶段跟枪没有高频固定坏习惯；可重点把移动速度与目标对上，减少反复追赶。",
                "Period focus: No recurring tracking habit stood out; focus on matching target speed smoothly to reduce chasing.",
            )
            .to_string(),
            Some(KpiMetricMode::BeamSwitching) => tr(
                lang,
                "阶段试试：击杀后立刻顺势切向下一目标，切换快到位前早点收劲，保持节奏连贯。",
                "Period focus: Transition right after each kill and ease off slightly before landing to keep switches flowing.",
            )
            .to_string(),
            Some(KpiMetricMode::Click) => tr(
                lang,
                "阶段试试：保持“快甩靠近 + 早点收劲 + 轻按微调”的节奏，准了以后再逐步提速。",
                "Period focus: Keep cycling fast launch, early ease-off, and light micro-adjustments; push speed once accuracy holds.",
            )
            .to_string(),
            None => tr(
                lang,
                "阶段试试：这阶段未见固定高频坏习惯；快速移动后记得早点收劲，并在稳住命中率后逐步提速。",
                "Period focus: No single recurring habit stood out; ease off after fast moves and push speed once accuracy holds.",
            )
            .to_string(),
        }
    };

    let sensitivity_hint = runs.iter().find_map(|r| {
        r.sensitivity_hint.as_ref().map(|sh| {
            let mut cloned = sh.clone();
            if n > 1 {
                cloned.summary = match lang {
                    UiLang::Zh => format!("（基于最近对局灵敏度 · 本周期共 {} 局）{}", n, sh.summary),
                    UiLang::En => format!("(Latest run sens · {} runs in period) {}", n, sh.summary),
                };
            }
            cloned
        })
    });

    Some(LocalSessionInsights {
        mode_label,
        mode,
        overall_score,
        overall_grade,
        dimensions,
        highlights,
        issues,
        next_session_goal,
        measured_habit_goals: period_habit_goals,
        tension,
        sensitivity_hint,
    })
}

fn build_sensitivity_hint(
    report: &AiCoachSessionReport,
    tension: &HandTensionInsight,
    s: &SensitivityMeta,
    lang: UiLang,
) -> Option<InAppSensitivityHint> {
    if s.cm_per_360 <= 0.0 || !s.cm_per_360.is_finite() {
        return None;
    }
    let cm = s.cm_per_360;
    let band_label = if cm >= 48.0 {
        match lang {
            UiLang::Zh => format!("低敏臂流 ({:.1} cm/360°)", cm),
            UiLang::En => format!("Low Arm ({:.1} cm/360°)", cm),
        }
    } else if cm >= 33.0 {
        match lang {
            UiLang::Zh => format!("中低敏均衡 ({:.1} cm/360°)", cm),
            UiLang::En => format!("Balanced ({:.1} cm/360°)", cm),
        }
    } else if cm >= 23.0 {
        match lang {
            UiLang::Zh => format!("中高敏腕流 ({:.1} cm/360°)", cm),
            UiLang::En => format!("Mid-High Wrist ({:.1} cm/360°)", cm),
        }
    } else {
        match lang {
            UiLang::Zh => format!("高敏指腕 ({:.1} cm/360°)", cm),
            UiLang::En => format!("High Finger/Wrist ({:.1} cm/360°)", cm),
        }
    };

    let over = report.flick_kinetics.initial_landing_classification_pct.overshoot;
    let under = report.flick_kinetics.initial_landing_classification_pct.undershoot;
    let tremor = report.smoothness_and_mechanics.high_freq_tremor_8_25hz_power_ratio;
    let is_beam = is_beam_tick_session(report);
    let min_cm = (cm * 0.92 * 10.0).round() / 10.0;
    let max_cm = (cm * 1.08 * 10.0).round() / 10.0;

    // 单局仅供观察与 ±8% 舒适区参考，不根据单局震颤/紧张或少样本直接给出调参百分比指令
    let (direction, direction_label, summary) = if !is_beam
        && report.flick_kinetics.total_flicks_analyzed >= 10
        && over >= 28.0
        && over > under + 10.0
    {
        (
            "lower",
            tr(lang, "单局偏过冲 · 仅供观察", "Single-Run Overshoot · Observe").to_string(),
            match lang {
                UiLang::Zh => format!(
                    "本局过冲明显高于欠冲（{:.1}% vs {:.1}%），先练急停减速；若多局均如此，可去灵敏度实验室在 {:.1}–{:.1} cm/360°（±8%）内做跨局对照。",
                    over, under, min_cm, max_cm
                ),
                UiLang::En => format!(
                    "Single-run overshoot exceeded undershoot ({:.1}% vs {:.1}%). Practice braking first; check Sensitivity Lab across runs within {:.1}–{:.1} cm/360° (±8%).",
                    over, under, min_cm, max_cm
                ),
            },
        )
    } else if !is_beam
        && report.flick_kinetics.total_flicks_analyzed >= 10
        && under >= 38.0
        && over < 15.0
    {
        (
            "higher",
            tr(lang, "单局偏欠冲 · 仅供观察", "Single-Run Undershoot · Observe").to_string(),
            match lang {
                UiLang::Zh => format!(
                    "本局欠冲偏多（{:.1}%）且过冲很少，先看是否因初段启动保守；若多局均如此，可去灵敏度实验室在 {:.1}–{:.1} cm/360°（±8%）内对照。",
                    under, min_cm, max_cm
                ),
                UiLang::En => format!(
                    "Single-run undershoot was high ({:.1}%) with low overshoot. Check Sensitivity Lab across runs within {:.1}–{:.1} cm/360° (±8%) before changing sens.",
                    under, min_cm, max_cm
                ),
            },
        )
    } else if tremor > 0.20 || tension.index >= 72 {
        (
            "keep",
            tr(
                lang,
                "先排查动作波动与发力",
                "Check Motion Stability First",
            )
            .to_string(),
            match lang {
                UiLang::Zh => format!(
                    "本局高频波动或波动指数偏高，暂不建议仅凭单局就调低灵敏度；先结合回放自查发力收劲与点击稳定性，当前舒适参考区间为 {:.1}–{:.1} cm/360°（±8%）。",
                    min_cm, max_cm
                ),
                UiLang::En => format!(
                    "Elevated motion fluctuation in this run; check replay for pacing and click stability before changing sens. Reference ±8% band: {:.1}–{:.1} cm/360°.",
                    min_cm, max_cm
                ),
            },
        )
    } else {
        (
            "keep",
            tr(lang, "当前灵敏度表现平稳", "Sensitivity Balanced").to_string(),
            match lang {
                UiLang::Zh => format!(
                    "当前 {} ({:.1} cm/360°) 在控制与节奏间处于平稳区间，参考舒适范围为 {:.1}–{:.1} cm/360°（±8%）。",
                    scale_display_name(&s.sens_scale), cm, min_cm, max_cm
                ),
                UiLang::En => format!(
                    "Current {} ({:.1} cm/360°) sits steadily inside your {:.1}–{:.1} cm/360° (±8%) comfort band.",
                    scale_display_name(&s.sens_scale), cm, min_cm, max_cm
                ),
            },
        )
    };

    Some(InAppSensitivityHint {
        dpi: s.dpi,
        sens: s.horizontal_sens,
        scale: s.sens_scale.clone(),
        cm_per_360: cm,
        band_label,
        direction,
        direction_label,
        suggested_delta_pct: 0,
        range_min_cm360: min_cm,
        range_max_cm360: max_cm,
        summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::*;

    fn sample_click_report() -> AiCoachSessionReport {
        AiCoachSessionReport {
            schema_version: "3.0".to_string(),
            session_meta: SessionMeta {
                scenario_name: "1wall 6targets small".to_string(),
                duration_sec: 60.0,
                sensitivity: Some(SensitivityMeta {
                    dpi: 800,
                    horizontal_sens: 0.35,
                    sens_scale: "valorant".to_string(),
                    cm_per_360: 46.65,
                    source: "manual_settings".to_string(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            overall_summary: OverallSummary {
                accuracy_pct: 91.2,
                kills_total: 105,
                avg_ttk_ms: 520.0,
                median_ttk_ms: 495.0,
                p90_ttk_ms: 680.0,
            },
            flick_kinetics: FlickKinetics {
                total_flicks_analyzed: 110,
                initial_landing_classification_pct: InitialLandingClassificationPct {
                    on_target_initial: 52.0,
                    overshoot: 31.0,
                    undershoot: 17.0,
                },
                avg_overshoot_magnitude_deg: 2.1,
                ..Default::default()
            },
            reaction_time_funnel_ms: ReactionTimeFunnelMs {
                total_ttfs_avg: 365.0,
                ..Default::default()
            },
            smoothness_and_mechanics: SmoothnessAndMechanics {
                log_dimensionless_jerk_avg: -5.1,
                velocity_cv_steady: 0.25,
                high_freq_tremor_8_25hz_power_ratio: 0.14,
                click_disturbance: ClickDisturbance {
                    avg_pre_click_12ms_drift_norm: 0.16,
                    click_tension_induced_misses_count: 3,
                    dominant_pull_direction: "SE".to_string(),
                },
                ..Default::default()
            },
            target_switching: TargetSwitching {
                avg_path_efficiency_ratio: 0.89,
                ..Default::default()
            },
            intra_run_fatigue_segments: vec![
                FatigueSegment {
                    window_sec: [0.0, 30.0],
                    acc_pct: 93.0,
                    ldlj: -4.8,
                    ..Default::default()
                },
                FatigueSegment {
                    window_sec: [30.0, 60.0],
                    acc_pct: 88.0,
                    ldlj: -5.5,
                    ..Default::default()
                },
            ],
            shot_events: vec![
                ShotEventRecord {
                    shot_id: 1,
                    t_ms: 1200.0,
                    is_hit: true,
                    landing_type: "on_target".to_string(),
                    landing_ratio: 1.01,
                    pre_click_drift_norm: 0.05,
                    r_norm: 0.4,
                    ..Default::default()
                },
                ShotEventRecord {
                    shot_id: 2,
                    t_ms: 28500.0,
                    is_hit: false,
                    landing_type: "overshoot".to_string(),
                    landing_ratio: 1.42,
                    pre_click_drift_norm: 0.32,
                    r_norm: 1.35,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn fatigue_compares_observed_windows_not_idle_time() {
        // 6 s × 500 Hz：停手与继续点击但全错，前两个窗口的命中完全相同。
        let analyze = |shots: u32| {
            let frames: Vec<_> = (0..=3000_u32)
                .map(|i| {
                    let fired = (i / 100).min(shots);
                    let mut frame = WorldFrameSnapshot {
                        timestamp_ms: i as f64 * 2.0,
                        active_bots_count: 1,
                        shots_fired_total: fired,
                        shots_hit_total: fired.min(19),
                        lmb_pressed: i > 0 && i % 100 == 0 && i / 100 <= shots,
                        weapon_counter_valid: true,
                        weapon_actor_id: 8,
                        ..Default::default()
                    };
                    frame.bots[0] = BotSnapshot {
                        actor_id: 1,
                        pos: [1000.0, 0.0, 0.0],
                        radius: 10.0,
                        half_height: 10.0,
                        health: 100.0,
                        max_health: 100.0,
                        ..Default::default()
                    };
                    if fired > 19 {
                        frame.cam_rot[1] = 2.0;
                    }
                    frame
                })
                .collect();
            let report = crate::analyze_session(&frames, None);
            assert_eq!(report.shot_events.len(), shots as usize);
            let ins = compute_local_session_insights(&report, None, "palm", UiLang::Zh);
            let consistency = ins.dimensions.iter().find(|d| d.key == "consistency");
            let creep = ins.tension.signals.iter().find(|s| s.key == "creep");
            (consistency.map(|d| d.score), creep.map(|s| s.score))
        };
        assert_eq!(analyze(9), (None, None));
        let idle = analyze(19);
        let miss = analyze(30);
        assert!(idle.0.unwrap() > miss.0.unwrap());
        assert!(idle.1.unwrap() < miss.1.unwrap());
    }

    #[test]
    fn test_compute_local_insights_clicking_and_sensitivity_band() {
        let rep = sample_click_report();
        let ins_zh = compute_local_session_insights(&rep, None, "relaxed_claw", UiLang::Zh);
        assert_eq!(ins_zh.dimensions.len(), 6);
        assert!(ins_zh.overall_score > 40 && ins_zh.overall_score <= 99);
        assert!(ins_zh.tension.index > 5 && ins_zh.tension.index <= 98);
        assert_eq!(ins_zh.tension.segment_tension.len(), 10);
        assert!(ins_zh.issues.iter().any(|i| i.example_shots.contains(&2)));
        let sens = ins_zh.sensitivity_hint.expect("应产出 ±8% 灵敏度舒适区间");
        assert!(sens.range_min_cm360 < sens.range_max_cm360);

        let ins_en = compute_local_session_insights(&rep, None, "fingertip", UiLang::En);
        assert_ne!(ins_en.mode_label, ins_zh.mode_label);
    }

    #[test]
    fn tracking_scores_only_measured_axes_and_preserves_legacy_gain() {
        let mut r = AiCoachSessionReport {
            is_beam_tracking_session: true,
            tracking_analysis: TrackingAnalysis {
                applicable: true,
                time_on_target_pct: 100.0,
                steady_state_rmse_deg: 0.5,
                ..Default::default()
            },
            ..Default::default()
        };
        let rate = |rep: &AiCoachSessionReport| {
            compute_local_session_insights(rep, None, "palm", UiLang::Zh)
        };
        let missing = rate(&r);
        assert_eq!(missing.dimensions.len(), 2);
        assert_eq!(missing.overall_score, 95); // (99 × 26 + 90 × 20) / 46
        assert!(missing.issues.is_empty());

        r.tracking_analysis.velocity_gain_mean = 1.0;
        let legacy = rate(&r);
        let period = aggregate_period_insights(&[&missing, &legacy], UiLang::Zh).unwrap();
        assert_eq!(period.dimensions.len(), 3);
        let gain = period
            .dimensions
            .iter()
            .find(|d| d.key == "micro_or_gain")
            .unwrap();
        assert_eq!(gain.score, 96);
        assert!(gain.metric_value.contains("1/2"));

        r.tracking_analysis.velocity_gain_mean = 0.0;
        r.tracking_analysis.velocity_gain_p25_p75 = Some([0.0, 0.0]);
        r.tracking_analysis.reversal_reaction_latency_ms_avg = 180.0;
        let measured = rate(&r);
        assert!(measured
            .dimensions
            .iter()
            .any(|d| d.key == "micro_or_gain" && d.score == 30));
        assert!(measured
            .dimensions
            .iter()
            .any(|d| d.metric_value == "180 ms"));
    }

    #[test]
    fn switching_period_does_not_invent_tracking_or_click_measurements() {
        let mut r = sample_click_report();
        // 旧版光束报告可能带有逐 tick 事件和伪甩枪数据。
        r.is_beam_tracking_session = true;
        let switching = compute_local_session_insights(&r, None, "palm", UiLang::Zh);
        let period = aggregate_period_insights(&[&switching], UiLang::Zh).unwrap();
        assert!(period.mode_label.contains("光束转火"));
        assert_eq!(period.dimensions.len(), 3);
        assert!(period
            .tension
            .signals
            .iter()
            .all(|s| !matches!(s.key, "brake" | "twitch")));
        assert_eq!(period.overall_score, switching.overall_score);
        assert!(period
            .dimensions
            .iter()
            .all(|d| matches!(d.key, "accuracy_or_tot" | "smoothness" | "consistency")));
        assert!(!period.next_session_goal.contains("跟靶"));
        r.is_beam_tracking_session = false;
        let click = compute_local_session_insights(&r, None, "palm", UiLang::Zh);
        let mixed = aggregate_period_insights(&[&switching, &click], UiLang::Zh).unwrap();
        assert!(mixed.mode_label.contains("1 转火"));
        assert_eq!(mixed.dimensions.len(), 6);
    }

    #[test]
    fn comparison_and_rating_use_the_same_smoothness_scale() {
        use crate::gui::comparison_insights::CompareMetrics;
        let mut r = sample_click_report();
        for (ldlj, ratio, expected) in [(-13.0, 0.02, 62), (-7.0, 0.25, 60)] {
            let sm = &mut r.smoothness_and_mechanics;
            sm.log_dimensionless_jerk_avg = ldlj;
            sm.high_freq_tremor_8_25hz_power_ratio = ratio;
            sm.velocity_cv_steady = 0.20;
            let ins = compute_local_session_insights(&r, None, "palm", UiLang::Zh);
            let axis = ins
                .dimensions
                .iter()
                .find(|d| d.key == "smoothness")
                .unwrap();
            assert_eq!(axis.score, expected);
            assert_eq!(
                CompareMetrics::from_report(&r).smoothness_score,
                expected as f32
            );
        }
    }

    #[test]
    fn repeated_runs_do_not_inflate_click_pull() {
        let mut r = sample_click_report();
        r.shot_events = vec![
            ShotEventRecord {
                ttfm_ms: 100.0,
                ..Default::default()
            };
            100
        ];
        let disturbance = &mut r.smoothness_and_mechanics.click_disturbance;
        disturbance.avg_pre_click_12ms_drift_norm = 0.1;
        disturbance.click_tension_induced_misses_count = 2;
        let one = compute_local_session_insights(&r, None, "palm", UiLang::Zh);
        let merged =
            crate::gui::data::aggregate_same_scenario_reports(&vec![r; 10], "test").unwrap();
        let many = compute_local_session_insights(&merged.report, None, "palm", UiLang::Zh);
        let pull = |ins: &LocalSessionInsights| {
            ins.tension
                .signals
                .iter()
                .find(|s| s.key == "twitch")
                .unwrap()
                .score
        };
        assert_eq!(pull(&one), 41);
        assert_eq!(pull(&many), pull(&one));
    }

    #[test]
    fn test_compute_local_insights_continuous_tracking() {
        let mut rep = AiCoachSessionReport {
            is_beam_tracking_session: true,
            tracking_analysis: TrackingAnalysis {
                applicable: true,
                velocity_gain_mean: 0.94,
                reversal_reaction_latency_ms_avg: 185.0,
                steady_state_rmse_deg: 1.15,
                time_on_target_pct: 64.0,
                ..Default::default()
            },
            smoothness_and_mechanics: SmoothnessAndMechanics {
                log_dimensionless_jerk_avg: -4.6,
                velocity_cv_steady: 0.21,
                high_freq_tremor_8_25hz_power_ratio: 0.08,
                ..Default::default()
            },
            ..Default::default()
        };
        rep.session_meta.duration_sec = 60.0;
        let ins = compute_local_session_insights(&rep, None, "palm", UiLang::Zh);
        assert_eq!(ins.mode, Some(KpiMetricMode::BeamTracking));
        assert!(ins.overall_score >= 60);
        assert!(ins.tension.relaxation_tips[0].contains("标准趴握"));
    }

    #[test]
    fn test_aggregate_period_insights_single_and_mixed_modes() {
        let click_rep = sample_click_report();
        let click_ins = compute_local_session_insights(&click_rep, None, "relaxed_claw", UiLang::Zh);

        let mut track_rep = AiCoachSessionReport {
            is_beam_tracking_session: true,
            tracking_analysis: TrackingAnalysis {
                applicable: true,
                velocity_gain_mean: 0.96,
                reversal_reaction_latency_ms_avg: 165.0,
                steady_state_rmse_deg: 1.05,
                time_on_target_pct: 70.0,
                ..Default::default()
            },
            smoothness_and_mechanics: SmoothnessAndMechanics {
                log_dimensionless_jerk_avg: -4.4,
                velocity_cv_steady: 0.19,
                high_freq_tremor_8_25hz_power_ratio: 0.07,
                ..Default::default()
            },
            ..Default::default()
        };
        track_rep.session_meta.duration_sec = 60.0;
        let track_ins = compute_local_session_insights(&track_rep, None, "relaxed_claw", UiLang::Zh);

        assert!(aggregate_period_insights(&[], UiLang::Zh).is_none());

        let click_only = aggregate_period_insights(&[&click_ins, &click_ins], UiLang::Zh)
            .expect("纯定位周期应返回聚合评分");
        assert_eq!(click_only.mode, Some(KpiMetricMode::Click));
        assert_eq!(click_only.dimensions.len(), 6);
        assert_eq!(click_only.overall_score, click_ins.overall_score);

        let mixed = aggregate_period_insights(&[&click_ins, &track_ins], UiLang::Zh)
            .expect("混合模式周期应返回聚合评分");
        assert_eq!(mixed.dimensions.len(), 6);
        assert!(mixed.mode_label.contains("2 局"));
        assert_eq!(mixed.tension.signals.len(), 5);
    }

    #[test]
    fn test_misleading_advice_gates_prevent_contradictions_and_false_goals() {
        // 1. 光束转火局不会生成点击过冲/漂移/TTFS 虚假目标
        let mut beam_sw = AiCoachSessionReport {
            is_beam_tracking_session: true,
            overall_summary: OverallSummary {
                accuracy_pct: 68.0,
                kills_total: 25,
                ..Default::default()
            },
            ..Default::default()
        };
        beam_sw.session_meta.duration_sec = 60.0;
        let ins_beam = compute_local_session_insights(&beam_sw, None, "relaxed_claw", UiLang::Zh);
        assert!(!ins_beam.next_session_goal.contains("0.0%"));
        assert!(!ins_beam.next_session_goal.contains("0.000R"));
        assert!(!ins_beam.next_session_goal.contains("240 ms"));

        // 2. 早按与晚按同高（45% vs 45%）只报一条「分散」，不同时输出两条矛盾建议
        let mut tied_miss = sample_click_report();
        tied_miss.flick_kinetics.miss_timing_breakdown = MissTimingBreakdown {
            total_misses_analyzed: 10,
            early_click_pct: 45.0,
            late_click_pct: 45.0,
            trajectory_miss_pct: 10.0,
            avg_early_lead_ms: 18.0,
            avg_late_lag_ms: 16.0,
        };
        let ins_tied = compute_local_session_insights(&tied_miss, None, "relaxed_claw", UiLang::Zh);
        let early_hit = ins_tied.issues.iter().any(|i| i.title.contains("还没瞄到"));
        let late_hit = ins_tied.issues.iter().any(|i| i.title.contains("划过目标"));
        assert!(!(early_hit && late_hit));
        assert!(ins_tied.issues.iter().any(|i| i.title.contains("分散")));

        // 3. 小样本折返（n=2）与估算 FOV 网格不触发高严重度抢拉/边缘建议
        let mut small_track = AiCoachSessionReport {
            is_beam_tracking_session: true,
            tracking_analysis: TrackingAnalysis {
                applicable: true,
                reversal_count: 2,
                reactive_count: 1,
                anticipation_reversal_pct: 50.0,
                time_on_target_pct: 72.0,
                velocity_gain_mean: 1.0,
                ..Default::default()
            },
            smoothness_and_mechanics: SmoothnessAndMechanics {
                high_freq_tremor_8_25hz_power_ratio: 0.25,
                ..Default::default()
            },
            ..Default::default()
        };
        small_track.session_meta.sensitivity = Some(SensitivityMeta {
            dpi: 800,
            horizontal_sens: 1.0,
            sens_scale: "Source".to_string(),
            cm_per_360: 40.0,
            ..Default::default()
        });
        small_track.accuracy_heatmap.fov_zone_grid = crate::analytics::heatmap::build_fov_grid(
            [(7, FovZoneCell { shots: 5, avg_ttfm_ms: 100.0, ..Default::default() }),
             (0, FovZoneCell { shots: 5, avg_ttfm_ms: 190.0, ..Default::default() })],
            true,
        );
        let ins_small = compute_local_session_insights(&small_track, None, "relaxed_claw", UiLang::Zh);
        assert!(!ins_small.issues.iter().any(|i| i.title.contains("提前转向")));
        assert!(!ins_small.issues.iter().any(|i| i.title.contains("视野边缘")));
        let sh = ins_small.sensitivity_hint.expect("应保留舒适区参考");
        assert_eq!(sh.suggested_delta_pct, 0);
    }

    #[test]
    fn p0_advice_copy_removes_unmeasured_pressure_and_early_entry_claims() {
        let mut rep = sample_click_report();
        rep.smoothness_and_mechanics.high_freq_tremor_8_25hz_power_ratio = 0.28;
        rep.smoothness_and_mechanics.click_disturbance.avg_pre_click_12ms_drift_norm = 0.22;
        rep.flick_kinetics.miss_timing_breakdown = MissTimingBreakdown {
            total_misses_analyzed: 12,
            early_click_pct: 10.0,
            late_click_pct: 70.0,
            trajectory_miss_pct: 20.0,
            avg_early_lead_ms: 8.0,
            avg_late_lag_ms: 21.0,
        };
        let ins = compute_local_session_insights(&rep, None, "relaxed_claw", UiLang::Zh);
        let mut all_text = String::new();
        all_text.push_str(&ins.tension.verdict);
        for s in &ins.tension.signals {
            all_text.push_str(s.name);
            all_text.push_str(&s.detail);
        }
        for t in &ins.tension.relaxation_tips {
            all_text.push_str(t);
        }
        for d in &ins.dimensions {
            all_text.push_str(&d.summary);
        }
        assert!(!all_text.contains("垂直下压"));
        assert!(!all_text.contains("静摩擦"));
        assert!(!all_text.contains("肌肉震颤"));
        assert!(!ins.next_session_goal.contains("第一次进靶"));
        let late_issue = ins
            .issues
            .iter()
            .find(|i| i.title.contains("划过目标"))
            .expect("应生成晚按提示");
        assert!(late_issue.metric.contains("n=12"));

        let mut rev = AiCoachSessionReport {
            is_beam_tracking_session: true,
            tracking_analysis: TrackingAnalysis {
                applicable: true,
                reversal_count: 10,
                reactive_count: 4,
                anticipation_reversal_pct: 60.0,
                time_on_target_pct: 65.0,
                velocity_gain_mean: 1.0,
                ..Default::default()
            },
            ..Default::default()
        };
        rev.session_meta.duration_sec = 45.0;
        let rev_ins = compute_local_session_insights(&rev, None, "relaxed_claw", UiLang::Zh);
        assert!(!rev_ins.next_session_goal.contains("先看清目标掉头，再移动鼠标"));
        assert!(rev_ins.next_session_goal.contains("继续顺着跟"));
    }

    #[test]
    fn p1_unprompted_reversal_issue_triggers_with_timestamps_and_gates_small_samples() {
        let mut rep = AiCoachSessionReport {
            is_beam_tracking_session: true,
            tracking_analysis: TrackingAnalysis {
                applicable: true,
                steady_tracking_sec: 20.0,
                unprompted_reversal_count: 5,
                unprompted_reversal_off_target_ms: 1400.0,
                unprompted_reversal_timestamps_ms: vec![12_400.0, 26_800.0],
                time_on_target_pct: 62.0,
                velocity_gain_mean: 0.95,
                ..Default::default()
            },
            ..Default::default()
        };
        rep.session_meta.duration_sec = 45.0;
        let ins = compute_local_session_insights(&rep, None, "relaxed_claw", UiLang::Zh);
        let issue = ins
            .issues
            .iter()
            .find(|i| i.title.contains("目标还没掉头"))
            .expect("达标时应产出 P1-1 诊断");
        assert!(issue.detail.contains("00:12.4"));
        assert!(issue.detail.contains("00:26.8"));

        // 低稳态时长或低次数不应误报
        rep.tracking_analysis.steady_tracking_sec = 4.0;
        let low = compute_local_session_insights(&rep, None, "relaxed_claw", UiLang::Zh);
        assert!(!low.issues.iter().any(|i| i.title.contains("目标还没掉头")));
    }

    #[test]
    fn p1_next_session_goal_uses_plain_action_cues_and_positive_feedback() {
        // 1. 高分无坏习惯单局：产出正向反馈，不含旧版凑分/盯靶心/握力文案
        let mut clean = sample_click_report();
        clean.overall_summary.accuracy_pct = 96.0;
        clean.overall_summary.avg_ttk_ms = 220.0;
        clean.flick_kinetics.initial_landing_classification_pct.overshoot = 2.0;
        clean.flick_kinetics.avg_overshoot_magnitude_deg = 0.2;
        clean.reaction_time_funnel_ms.micro_correction_avg = 70.0;
        clean.reaction_time_funnel_ms.total_ttfs_avg = 230.0;
        clean.smoothness_and_mechanics.log_dimensionless_jerk_avg = -3.8;
        clean.smoothness_and_mechanics.high_freq_tremor_8_25hz_power_ratio = 0.04;
        clean.smoothness_and_mechanics.velocity_cv_steady = 0.15;
        clean.smoothness_and_mechanics.click_disturbance.avg_pre_click_12ms_drift_norm = 0.03;
        clean.target_switching.avg_path_efficiency_ratio = 0.96;
        clean.flick_kinetics.miss_timing_breakdown = MissTimingBreakdown::default();
        let clean_ins = compute_local_session_insights(&clean, None, "relaxed_claw", UiLang::Zh);
        assert!(clean_ins.next_session_goal.contains("动作很干净"));
        assert!(clean_ins.next_session_goal.contains("提一点速度"));
        assert!(!clean_ins.next_session_goal.contains("冲刺综合评分"));
        assert!(!clean_ins.next_session_goal.contains("死盯目标轮廓中心"));
        assert!(!clean_ins.next_session_goal.contains("控制握鼠力度"));

        // 2. 周期汇总：3 局里有 2 局出现 P1-1，应置顶提示并直接给出白话建议
        let mut bad_track = AiCoachSessionReport {
            is_beam_tracking_session: true,
            tracking_analysis: TrackingAnalysis {
                applicable: true,
                steady_tracking_sec: 20.0,
                unprompted_reversal_count: 5,
                unprompted_reversal_off_target_ms: 1200.0,
                time_on_target_pct: 60.0,
                velocity_gain_mean: 0.95,
                ..Default::default()
            },
            ..Default::default()
        };
        bad_track.session_meta.duration_sec = 45.0;
        let mut good_track = bad_track.clone();
        good_track.tracking_analysis.unprompted_reversal_count = 0;

        let r1 = compute_local_session_insights(&bad_track, None, "relaxed_claw", UiLang::Zh);
        let r2 = compute_local_session_insights(&bad_track, None, "relaxed_claw", UiLang::Zh);
        let r3 = compute_local_session_insights(&good_track, None, "relaxed_claw", UiLang::Zh);
        let period = aggregate_period_insights(&[&r1, &r2, &r3], UiLang::Zh)
            .expect("周期汇总应返回结果");
        assert!(period.issues[0].title.contains("2/3 局重复出现"));
        assert!(period.next_session_goal.contains("2/3 局出现"));
        assert!(period.next_session_goal.contains("继续顺着跟"));
    }

    /// QA-BUG-032：六维全低分时首项因 `!highlights.is_empty()` 恒假绕过 <70 门禁，
    /// 最高分维度（如 32 分）仍被标成「表现突出」；中性兜底不可达；全强时短板门禁同构失效。
    #[test]
    fn qa_bug_032_all_low_dimensions_must_not_claim_stands_out() {
        let mut rep = AiCoachSessionReport::default();
        rep.session_meta.duration_sec = 60.0;
        rep.overall_summary.accuracy_pct = 0.0;
        rep.overall_summary.kills_total = 10;
        rep.overall_summary.avg_ttk_ms = 500.0;
        rep.flick_kinetics.total_flicks_analyzed = 100;
        rep.flick_kinetics.initial_landing_classification_pct.overshoot = 100.0;
        rep.flick_kinetics.avg_overshoot_magnitude_deg = 10.0;
        rep.smoothness_and_mechanics.log_dimensionless_jerk_avg = -20.0;
        rep.smoothness_and_mechanics.high_freq_tremor_8_25hz_power_ratio = 1.0;
        rep.smoothness_and_mechanics.velocity_cv_steady = 1.0;
        rep.smoothness_and_mechanics.click_disturbance.avg_pre_click_12ms_drift_norm = 1.0;
        rep.target_switching.avg_path_efficiency_ratio = 0.0;
        rep.reaction_time_funnel_ms.total_ttfs_avg = 2000.0;
        rep.intra_run_fatigue_segments = vec![
            crate::types::FatigueSegment { acc_pct: 80.0, ..Default::default() },
            crate::types::FatigueSegment { acc_pct: 0.0, ..Default::default() },
        ];
        rep.shot_events.push(crate::types::ShotEventRecord::default());
        let ins = compute_local_session_insights(&rep, None, "relaxed_claw", UiLang::Zh);
        let dims: Vec<(&str, u8)> = ins.dimensions.iter().map(|d| (d.name, d.score)).collect();
        let titles: Vec<String> = ins.highlights.iter().map(|h| h.title.clone()).collect();
        println!("[QA-BUG-032] dims={dims:?} highlights={titles:?}");
        let max_score = ins.dimensions.iter().map(|d| d.score).max().unwrap_or(0);
        assert!(
            !(max_score < 70 && titles.iter().any(|t| t.contains("表现突出"))),
            "六维全低分仍产出「表现突出」亮点：max_score={max_score}, highlights={titles:?}"
        );
    }

    /// QA-BUG-033：acc_drift ∈ [-1.0, 0) 时 `format!("+{:.1}%", acc_drift)` 产生 "+-0.5%"。
    #[test]
    fn qa_bug_033_negative_acc_drift_must_not_render_plus_minus() {
        let mut rep = sample_click_report();
        rep.intra_run_fatigue_segments = vec![
            crate::types::FatigueSegment { acc_pct: 80.0, ..Default::default() },
            crate::types::FatigueSegment { acc_pct: 79.5, ..Default::default() },
        ];
        let ins = compute_local_session_insights(&rep, None, "relaxed_claw", UiLang::Zh);
        let metric = ins
            .dimensions
            .iter()
            .find(|d| d.key == "consistency")
            .map(|d| d.metric_value.clone())
            .unwrap_or_default();
        println!("[QA-BUG-033] consistency metric_value={metric:?}");
        assert!(!metric.contains("+-"), "负向小漂移显示为非法符号 {metric:?}");
    }
}
