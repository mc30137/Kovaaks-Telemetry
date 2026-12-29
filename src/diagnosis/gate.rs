//! 全局可信度门禁、场景机制识别与字段能力核验。
//!
//! 复用 `crate::gui::data` 中既有的场景分类与旧版光束两层判定逻辑，
//! 避免在仓库内复制第二套场景关键词词典。

use crate::collector::perf_watcher::PerfDecodedRun;
use crate::gui::data::{
    classify_scenario_category, is_backfill_coordinate_system, is_beam_tick_session,
    is_synthetic_scenario_hash, ScenarioCategory,
};
use crate::types::AiCoachSessionReport;

use super::schema::{BilingualText, DiagnosisConfig, GateStatus, MechanismProfile, QualityGateResult};

/// 识别本局真实训练机制（确保动态点射不被短时跟靶段误判为连续跟枪）
pub fn resolve_mechanism_profile(
    report: &AiCoachSessionReport,
    perf_run: Option<&PerfDecodedRun>,
) -> MechanismProfile {
    if report.session_meta.integrity_check.mixed_weapon_mechanism {
        return MechanismProfile::OfficialScoreOnly;
    }
    if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system)
        && report.shot_events.is_empty()
        && !report.tracking_analysis.applicable
    {
        return MechanismProfile::OfficialScoreOnly;
    }

    let is_beam = is_beam_tick_session(report);
    let max_shots = report
        .session_meta
        .integrity_check
        .official_shots_fired
        .max(report.session_meta.integrity_check.telemetry_shots_fired)
        .max(report.shot_events.len() as u32);
    let cat = classify_scenario_category(
        &report.session_meta.scenario_name,
        report.tracking_analysis.applicable,
        is_beam,
        report.overall_summary.kills_total,
        max_shots,
        report.overall_summary.avg_ttk_ms,
    );

    if is_beam {
        return match cat {
            ScenarioCategory::TargetSwitching => MechanismProfile::BeamSwitching,
            _ if report.tracking_analysis.applicable => MechanismProfile::ContinuousTracking,
            _ => MechanismProfile::BeamSwitching,
        };
    }

    match cat {
        ScenarioCategory::Static => MechanismProfile::StaticClick,
        ScenarioCategory::TargetSwitching => MechanismProfile::TargetSwitching,
        ScenarioCategory::Tracking => {
            if report.tracking_analysis.applicable {
                MechanismProfile::ContinuousTracking
            } else if !report.shot_events.is_empty() {
                MechanismProfile::DynamicClick
            } else {
                MechanismProfile::OfficialScoreOnly
            }
        }
        ScenarioCategory::Other => {
            if !report.shot_events.is_empty() {
                MechanismProfile::DynamicClick
            } else if report.tracking_analysis.applicable {
                MechanismProfile::ContinuousTracking
            } else if perf_run.is_some() {
                MechanismProfile::OfficialScoreOnly
            } else {
                MechanismProfile::DynamicClick
            }
        }
    }
}

/// 判定是否为离散逐发可分析机制（静态点击 / 动态点射 / 非光束目标切换）
#[inline]
pub fn is_discrete_click_mechanism(mechanism: MechanismProfile) -> bool {
    matches!(
        mechanism,
        MechanismProfile::StaticClick
            | MechanismProfile::DynamicClick
            | MechanismProfile::TargetSwitching
    )
}

/// 判定 `.perf` 逐秒时间轴是否可安全用于得分/射速比较
pub fn has_verified_perf_timeline(perf_run: Option<&PerfDecodedRun>) -> bool {
    let Some(p) = perf_run else {
        return false;
    };
    !p.summary.has_pause()
        && p.complete_score_ticks
        && p.time_scale.is_finite()
        && (p.time_scale - 1.0).abs() <= 1e-3
        && !p.timeline.is_empty()
}

/// 执行全局可信度门禁评估（不通过时主动弃权）
pub fn evaluate_quality_gate(
    report: &AiCoachSessionReport,
    mechanism: MechanismProfile,
    perf_run: Option<&PerfDecodedRun>,
    config: &DiagnosisConfig,
) -> QualityGateResult {
    let meta = &report.session_meta;
    let ic = &meta.integrity_check;
    let mut hard_reasons = Vec::new();
    let mut limited_reasons = Vec::new();
    let mut available = Vec::new();
    let mut missing = Vec::new();

    if is_synthetic_scenario_hash(&meta.scenario_hash) {
        hard_reasons.push(BilingualText::new(
            "该记录标记为合成测试或实时验证样本，不参与正式诊断。",
            "This record is marked as synthetic or live-verify data and is excluded from diagnosis.",
        ));
    }
    if ic.has_pause() {
        hard_reasons.push(BilingualText::new(
            "本局检测到中途暂停，时间轴与节奏指标不可比。",
            "A mid-run pause was detected; timing and pace metrics are not comparable.",
        ));
    }
    if ic.incomplete_frames() {
        hard_reasons.push(BilingualText::new(
            "本局存在缺帧或本地与官方开火/命中计数对账不一致，已主动弃权。",
            "Frame gaps or shot/hit count mismatch with official totals detected; abstaining.",
        ));
    }
    if ic.duration_unverified {
        hard_reasons.push(BilingualText::new(
            "本局缺少可独立核验的实际时长，无法可靠分析局内变化。",
            "Verified active duration is unavailable for this run; abstaining from trend claims.",
        ));
    }
    if meta.sensitivity.as_ref().is_some_and(|s| s.mid_run_changed) {
        hard_reasons.push(BilingualText::new(
            "本局检测到中途灵敏度发生变更，已排除出诊断。",
            "Sensitivity changed mid-run; excluded from diagnosis.",
        ));
    }
    if !meta.duration_sec.is_finite() || meta.duration_sec < config.min_duration_sec {
        hard_reasons.push(BilingualText::new(
            format!(
                "有效时长过短（{:.1} 秒，至少需要 {:.0} 秒）。",
                meta.duration_sec.max(0.0),
                config.min_duration_sec
            ),
            format!(
                "Effective duration is too short ({:.1}s; requires at least {:.0}s).",
                meta.duration_sec.max(0.0),
                config.min_duration_sec
            ),
        ));
    }

    let is_beam = is_beam_tick_session(report);
    let perf_ok = has_verified_perf_timeline(perf_run);
    if perf_ok {
        available.push("perf_timeline".to_string());
    } else {
        missing.push("perf_timeline".to_string());
    }

    if is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system) {
        missing.push("3d_target_projection".to_string());
        limited_reasons.push(BilingualText::new(
            "本局仅含 RawInput 回填数据，不含 3D 靶面落点与目标投影。",
            "RawInput-only backfill record; 3D target projection is unavailable.",
        ));
    } else {
        available.push("3d_target_projection".to_string());
    }

    if ic.mixed_weapon_mechanism {
        missing.push("shot_events".to_string());
        hard_reasons.push(BilingualText::new(
            "武器机制混合或证据冲突，本局逐发分析证据不足。",
            "Mixed weapon mechanisms or conflicting evidence. Per-shot analysis is unavailable.",
        ));
    } else if is_discrete_click_mechanism(mechanism) {
        if !report.shot_events.is_empty() && !is_beam {
            available.push("shot_events".to_string());
            // A reconciled raw counter does not prove the geometry-projected
            // event sample is complete: when no target can be located, the
            // projection can omit misses preferentially. Compare the evidence
            // actually consumed by discrete rules, including historical runs.
            if ic.telemetry_shots_fired > 0
                && (report.shot_events.len() != ic.telemetry_shots_fired as usize
                    || report.shot_events.iter().filter(|s| s.is_hit).count()
                        != ic.telemetry_shots_hit as usize)
            {
                hard_reasons.push(BilingualText::new(
                    "逐发定位事件与本地开火/命中总数不一致，样本可能有选择性缺失，已主动弃权。",
                    "Located shot events do not match local fired/hit totals; the sample may be selectively missing observations.",
                ));
            }
            let ang_n = report
                .shot_events
                .iter()
                .filter(|s| s.shot_angular_speed_deg_s > 0.0 && s.shot_angular_speed_deg_s.is_finite())
                .count();
            if ang_n >= config.speed_tradeoff_min_shots {
                available.push("shot_angular_speed".to_string());
            } else {
                missing.push("shot_angular_speed".to_string());
                limited_reasons.push(BilingualText::new(
                    "旧版报告缺少开火帧角速度字段，将跳过局内速度-命中分层检验。",
                    "Legacy report lacks shot angular speed; intra-run speed-accuracy check skipped.",
                ));
            }
            if report.flick_kinetics.miss_timing_breakdown.total_misses_analyzed
                >= config.miss_timing_min_analyzed
            {
                available.push("miss_timing".to_string());
            } else {
                missing.push("miss_timing".to_string());
            }
        } else if !perf_ok {
            hard_reasons.push(BilingualText::new(
                "本局缺少可用的逐发事件与官方逐秒曲线，无法完成有效诊断。",
                "Neither shot events nor a verified .perf timeline is available for diagnosis.",
            ));
        }
        if !report.shot_events.is_empty() && report.shot_events.len() < config.min_click_shots && !perf_ok
        {
            hard_reasons.push(BilingualText::new(
                format!(
                    "逐发样本不足（{} 发，至少需要 {} 发）。",
                    report.shot_events.len(),
                    config.min_click_shots
                ),
                format!(
                    "Too few shot events ({}; requires at least {}).",
                    report.shot_events.len(),
                    config.min_click_shots
                ),
            ));
        }
    } else if matches!(
        mechanism,
        MechanismProfile::ContinuousTracking | MechanismProfile::BeamSwitching
    ) {
        let ta = &report.tracking_analysis;
        if ta.applicable {
            available.push("tracking_analysis".to_string());
            if ta.observed_ms >= config.tracking_min_observed_ms {
                available.push("tracking_observed_ms".to_string());
            } else {
                missing.push("tracking_observed_ms".to_string());
                limited_reasons.push(BilingualText::new(
                    "旧版跟枪报告未记录观测时长 observed_ms，部分贴边与在靶结论将降级或弃权。",
                    "Legacy tracking report lacks observed_ms; some tracking checks may abstain.",
                ));
            }
            if ta.exits_by_position && ta.exit_count >= config.tracking_min_exit_count {
                available.push("tracking_exits_by_position".to_string());
            } else {
                missing.push("tracking_exits_by_position".to_string());
                limited_reasons.push(BilingualText::new(
                    "报告缺少按位置判定的脱靶方位（exits_by_position），不将旧版领前/拖后占比作为直接证据。",
                    "Position-based exit directions are unavailable; legacy leading/lagging exits are ignored.",
                ));
            }
        } else if !perf_ok && report.intra_run_fatigue_segments.len() < 3 {
            hard_reasons.push(BilingualText::new(
                "本局为光束/跟枪类型，但缺少有效跟枪观测段与逐秒曲线。",
                "Beam/tracking session lacks usable tracking segments and verified .perf timeline.",
            ));
        } else {
            limited_reasons.push(BilingualText::new(
                "本局无持续跟靶段，仅保留分段节奏与总分相关分析。",
                "No sustained tracking segment found; limiting diagnosis to segment/score evidence.",
            ));
        }
    } else if !perf_ok {
        hard_reasons.push(BilingualText::new(
            "本局仅含汇总成绩，缺少可用于诊断的时间序列或遥测证据。",
            "Only summary metrics are available; insufficient timeline or telemetry evidence.",
        ));
    }

    if ic.opening_baseline_compensated_fired > 2 {
        missing.push("clean_opening_window".to_string());
        limited_reasons.push(BilingualText::new(
            format!(
                "开局存在挂载盲窗补偿（{} 发），开局表现将主动弃权。",
                ic.opening_baseline_compensated_fired
            ),
            format!(
                "Opening blind-window compensation applied ({} shots); opening diagnosis abstained.",
                ic.opening_baseline_compensated_fired
            ),
        ));
    }

    if !hard_reasons.is_empty() {
        QualityGateResult {
            status: GateStatus::Abstained,
            reasons: hard_reasons,
            available_signals: available,
            missing_signals: missing,
        }
    } else if !limited_reasons.is_empty() {
        QualityGateResult {
            status: GateStatus::LimitedEvidence,
            reasons: limited_reasons,
            available_signals: available,
            missing_signals: missing,
        }
    } else {
        QualityGateResult {
            status: GateStatus::Trusted,
            reasons: Vec::new(),
            available_signals: available,
            missing_signals: missing,
        }
    }
}

#[cfg(test)]
#[test]
fn continuous_analysis_and_diagnosis_agree_on_time_evidence() {
    let perf = PerfDecodedRun {
        complete_score_ticks: true,
        time_scale: 1.0,
        timeline: vec![Default::default(); 60],
        ..Default::default()
    };
    let mut report = AiCoachSessionReport::default();
    report.session_meta.duration_sec = 60.0;
    for (pauses, unverified, blocked) in [
        (Some((1, 0.2)), false, true),
        (Some((1, 0.0)), false, true),
        (Some((0, 0.2)), false, true),
        (None, true, true),
        (None, false, false),
        (Some((0, 0.0)), false, false),
    ] {
        let ic = &mut report.session_meta.integrity_check;
        ic.official_pauses = pauses;
        ic.duration_unverified = unverified;
        assert_eq!(ic.frame_analysis_unavailable(), blocked);
        assert_eq!(ic.analysis_unavailable_with_backfill(true), blocked);
        let gate = evaluate_quality_gate(
            &report, MechanismProfile::OfficialScoreOnly, Some(&perf), &DiagnosisConfig::default(),
        );
        assert_eq!(gate.status == GateStatus::Abstained, blocked);
    }
}
