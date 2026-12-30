//! 核心本局自动诊断引擎单元测试（全部使用纯合成夹具，零个人数据依赖）。

use super::*;
mod edges;
use crate::collector::perf_watcher::{PerfDecodedRun, PerfSecondBucket};
use crate::types::{
    AiCoachSessionReport, ClickDisturbance, DirectionalSectorStats, FatigueSegment,
    MissTimingBreakdown, OfficialPerfSummary, SensitivityMeta, ShotEventRecord,
};

fn make_shot(id: u32, t_ms: f64, is_hit: bool) -> ShotEventRecord {
    ShotEventRecord {
        shot_id: id,
        t_ms,
        is_hit,
        flick_angle_deg: 12.0,
        shot_angular_speed_deg_s: 20.0,
        direction_sector: "E".to_string(),
        ttfm_ms: 140.0,
        primary_flick_ms: 150.0,
        micro_corr_ms: 80.0,
        trigger_delay_ms: 40.0,
        landing_type: "UNDERSHOOT".to_string(),
        path_eff: 0.92,
        ..Default::default()
    }
}

fn make_click_report(
    name: &str,
    hash: &str,
    ts: &str,
    score: f32,
    shots: Vec<ShotEventRecord>,
) -> AiCoachSessionReport {
    let n = shots.len() as u32;
    let h = shots.iter().filter(|s| s.is_hit).count() as u32;
    let mut r = AiCoachSessionReport {
        schema_version: "1.0.0".to_string(),
        ..Default::default()
    };
    r.session_meta.scenario_name = name.to_string();
    r.session_meta.scenario_hash = hash.to_string();
    r.session_meta.timestamp_utc = ts.to_string();
    r.session_meta.duration_sec = 60.0;
    r.session_meta.fov_horizontal = 103.0;
    r.session_meta.integrity_check.perf_file_matched = true;
    r.session_meta.integrity_check.official_shots_fired = n;
    r.session_meta.integrity_check.telemetry_shots_fired = n;
    r.session_meta.integrity_check.official_shots_hit = h;
    r.session_meta.integrity_check.telemetry_shots_hit = h;
    r.session_meta.integrity_check.official_score = score;
    r.session_meta.sensitivity = Some(SensitivityMeta {
        cm_per_360: 33.2,
        dpi: 1600,
        ..Default::default()
    });
    r.accuracy_heatmap.coordinate_system = "view_aligned_target_plane_normalized_uv".to_string();
    r.overall_summary.accuracy_pct = if n > 0 { 100.0 * h as f32 / n as f32 } else { 0.0 };
    r.overall_summary.kills_total = h;
    r.flick_kinetics.total_flicks_analyzed = n;
    r.flick_kinetics.initial_landing_classification_pct.undershoot = 75.0;
    r.flick_kinetics.initial_landing_classification_pct.overshoot = 15.0;
    r.flick_kinetics.initial_landing_classification_pct.on_target_initial = 10.0;
    r.shot_events = shots;
    r
}

fn make_steady_click_shots(count: usize, hit_every_n_miss: usize) -> Vec<ShotEventRecord> {
    (0..count)
        .map(|i| {
            let t_ms = 500.0 + i as f64 * (58_000.0 / count.max(1) as f64);
            let is_hit = hit_every_n_miss == 0 || (i + 1) % hit_every_n_miss != 0;
            make_shot(i as u32 + 1, t_ms, is_hit)
        })
        .collect()
}

fn make_tracking_report(name: &str, hash: &str, ts: &str) -> AiCoachSessionReport {
    let mut r = AiCoachSessionReport {
        schema_version: "1.0.0".to_string(),
        is_beam_tracking_session: true,
        ..Default::default()
    };
    r.session_meta.scenario_name = name.to_string();
    r.session_meta.scenario_hash = hash.to_string();
    r.session_meta.timestamp_utc = ts.to_string();
    r.session_meta.duration_sec = 60.0;
    r.session_meta.fov_horizontal = 103.0;
    r.session_meta.integrity_check.perf_file_matched = true;
    r.session_meta.integrity_check.official_shots_fired = 1000;
    r.session_meta.integrity_check.telemetry_shots_fired = 1000;
    r.session_meta.integrity_check.official_shots_hit = 500;
    r.session_meta.integrity_check.telemetry_shots_hit = 500;
    r.session_meta.integrity_check.official_score = 5000.0;
    r.accuracy_heatmap.coordinate_system = "view_aligned_target_plane_normalized_uv".to_string();
    r.tracking_analysis.applicable = true;
    r.tracking_analysis.observed_ms = 55_000.0;
    r.tracking_analysis.time_on_target_pct = 50.0;
    r.tracking_analysis.core_tracking_pct = 28.0;
    r.tracking_analysis.edge_tracking_pct = 22.0;
    r.tracking_analysis.velocity_gain_mean = 1.0;
    r.tracking_analysis.exits_by_position = true;
    r.tracking_analysis.exit_count = 40;
    r.tracking_analysis.leading_exit_pct = 50.0;
    r.tracking_analysis.lagging_exit_pct = 50.0;
    r.tracking_analysis.reacquisition_count = 20;
    r.tracking_analysis.avg_reacquisition_ms = 220.0;
    r.tracking_analysis.max_on_target_streak_ms = 2500.0;
    r.intra_run_fatigue_segments = vec![
        FatigueSegment {
            window_sec: [0.0, 20.0],
            acc_pct: 50.0,
            ..Default::default()
        },
        FatigueSegment {
            window_sec: [20.0, 40.0],
            acc_pct: 50.0,
            ..Default::default()
        },
        FatigueSegment {
            window_sec: [40.0, 60.0],
            acc_pct: 50.0,
            ..Default::default()
        },
    ];
    r
}

fn assert_no_forbidden_claims(diag: &DiagnosisReport) {
    assert_eq!(contains_forbidden_causal_claim(&diag.summary_line.zh), None);
    assert_eq!(contains_forbidden_causal_claim(&diag.summary_line.en), None);
    for f in diag
        .primary_findings
        .iter()
        .chain(&diag.strengths)
        .chain(&diag.secondary_findings)
    {
        for txt in [&f.headline.zh, &f.headline.en, &f.observation.zh, &f.observation.en] {
            assert_eq!(contains_forbidden_causal_claim(txt), None, "发现禁用因果词: {txt}");
        }
        for pf in &f.possible_factors {
            assert_eq!(contains_forbidden_causal_claim(&pf.zh), None, "{}", pf.zh);
            assert_eq!(contains_forbidden_causal_claim(&pf.en), None, "{}", pf.en);
        }
    }
}

#[test]
fn quality_gate_abstains_on_pause_mismatch_short_and_synthetic() {
    let shots = make_steady_click_shots(60, 0);
    let mut paused = make_click_report("1wall 6targets small", "hash1", "2026-12-20T10:00:00Z", 800.0, shots.clone());
    paused.session_meta.integrity_check.pause_detected = true;
    let d1 = diagnose_session(&DiagnosisInput {
        report: &paused,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert_eq!(d1.gate.status, GateStatus::Abstained);
    assert!(d1.primary_findings.is_empty());

    let mut mismatch = make_click_report("1wall 6targets small", "hash1", "2026-12-20T10:00:00Z", 800.0, shots.clone());
    mismatch.session_meta.integrity_check.telemetry_shots_hit -= 1;
    let d2 = diagnose_session(&DiagnosisInput {
        report: &mismatch,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert_eq!(d2.gate.status, GateStatus::Abstained);

    let mut short = make_click_report("1wall 6targets small", "hash1", "2026-12-20T10:00:00Z", 200.0, shots.clone());
    short.session_meta.duration_sec = 8.0;
    let d3 = diagnose_session(&DiagnosisInput {
        report: &short,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert_eq!(d3.gate.status, GateStatus::Abstained);

    let syn = make_click_report("1wall 6targets small", "live_telemetry_verify", "2026-12-20T10:00:00Z", 800.0, shots);
    let d4 = diagnose_session(&DiagnosisInput {
        report: &syn,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert_eq!(d4.gate.status, GateStatus::Abstained);
}

#[test]
fn mechanism_distinguishes_dynamic_click_and_legacy_beam() {
    let mut pasu = make_click_report("eth Pasu Micro Easier", "h_pasu", "2026-12-20T10:00:00Z", 1000.0, make_steady_click_shots(60, 10));
    pasu.tracking_analysis.applicable = true;
    let dp = diagnose_session(&DiagnosisInput {
        report: &pasu,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert_eq!(dp.mechanism, MechanismProfile::DynamicClick);

    // 旧版光束报告未设 is_beam_tracking_session，但包含大量极短伪事件
    let mut fake_events = Vec::new();
    for i in 0..350 {
        let mut s = make_shot(i, i as f64 * 150.0, i % 2 == 0);
        s.ttfm_ms = 4.0;
        s.primary_flick_ms = 4.0;
        s.micro_corr_ms = 4.0;
        s.trigger_delay_ms = 4.0;
        fake_events.push(s);
    }
    let mut beam_legacy = make_click_report("Whisphere Viscose Easier", "h_whis", "2026-12-20T10:00:00Z", 12000.0, fake_events);
    beam_legacy.is_beam_tracking_session = false;
    beam_legacy.tracking_analysis.applicable = true;
    beam_legacy.tracking_analysis.observed_ms = 50_000.0;
    let db = diagnose_session(&DiagnosisInput {
        report: &beam_legacy,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert_eq!(db.mechanism, MechanismProfile::ContinuousTracking);
    assert!(db
        .primary_findings
        .iter()
        .all(|f| f.code != DiagnosisCode::EarlyClickDominance));
}

#[test]
fn detects_opening_dip_and_second_half_drop_without_forbidden_claims() {
    // 场景 A：明显开局偏低（前 16 发 50%，其余 84 发约 92%）
    let open_shots: Vec<ShotEventRecord> = (0..100)
        .map(|i| {
            let t_ms = 400.0 + i as f64 * 580.0;
            let is_hit = if i < 16 { i % 2 == 0 } else { i % 12 != 0 };
            make_shot(i as u32 + 1, t_ms, is_hit)
        })
        .collect();
    let r_open = make_click_report("1wall 6targets small", "h1", "2026-12-20T10:00:00Z", 780.0, open_shots);
    let d_open = diagnose_session(&DiagnosisInput {
        report: &r_open,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert!(d_open.primary_findings.iter().any(|f| f.code == DiagnosisCode::OpeningDip));
    assert!(d_open.primary_findings.len() <= 3);
    assert_no_forbidden_claims(&d_open);

    // 场景 B：明显后半程下降（前半程 94%，后半程 66%）
    let half_shots: Vec<ShotEventRecord> = (0..100)
        .map(|i| {
            let t_ms = 400.0 + i as f64 * 580.0;
            let is_hit = if i < 50 { i % 17 != 0 } else { i % 3 != 0 };
            make_shot(i as u32 + 1, t_ms, is_hit)
        })
        .collect();
    let r_half = make_click_report("1wall 6targets small", "h1", "2026-12-20T10:10:00Z", 760.0, half_shots);
    let d_half = diagnose_session(&DiagnosisInput {
        report: &r_half,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert!(d_half
        .primary_findings
        .iter()
        .any(|f| f.code == DiagnosisCode::SecondHalfAccuracyDrop));
    assert!(d_half.primary_findings.len() <= 3);
    assert_no_forbidden_claims(&d_half);
}

#[test]
fn high_undershoot_alone_on_small_targets_does_not_false_positive() {
    // 模拟 1wall 6targets small：80% 欠冲但命中率一致（90%）
    let mut shots = Vec::new();
    for i in 0..100 {
        let mut s = make_shot(i as u32 + 1, 500.0 + i as f64 * 580.0, (i + 1) % 10 != 0);
        s.landing_type = if i < 80 {
            "UNDERSHOOT".to_string()
        } else {
            "OVERSHOOT".to_string()
        };
        shots.push(s);
    }
    let r = make_click_report("1wall 6targets small", "h1", "2026-12-20T10:00:00Z", 850.0, shots);
    let d = diagnose_session(&DiagnosisInput {
        report: &r,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert!(d
        .primary_findings
        .iter()
        .chain(&d.secondary_findings)
        .all(|f| f.code != DiagnosisCode::LandingErrorImpact));
}

#[test]
fn speed_accuracy_stratification_avoids_simpson_paradox() {
    // 小角度拉枪慢且准(90%)，大角度拉枪快且相对不准(65%)，但同一角度桶内快慢命中率完全相同！
    let mut shots = Vec::new();
    for i in 0..60 {
        let big = i >= 30;
        let angle = if big { 25.0 } else { 5.0 };
        let local_i = i % 30;
        let fast = local_i % 2 == 1;
        let spd = if big {
            if fast { 120.0 } else { 100.0 }
        } else if fast {
            40.0
        } else {
            20.0
        };
        let is_hit = if big {
            local_i % 3 != 0 // 约 67%
        } else {
            local_i % 10 != 0 // 约 90%
        };
        let mut s = make_shot(i as u32 + 1, 500.0 + i as f64 * 900.0, is_hit);
        s.flick_angle_deg = angle;
        s.shot_angular_speed_deg_s = spd;
        shots.push(s);
    }
    let r = make_click_report("1wall 6targets small", "h1", "2026-12-20T10:00:00Z", 800.0, shots);
    let d = diagnose_session(&DiagnosisInput {
        report: &r,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert!(d
        .primary_findings
        .iter()
        .chain(&d.secondary_findings)
        .all(|f| f.code != DiagnosisCode::SpeedAccuracyTradeoffIntraRun));
}

#[test]
fn speed_accuracy_triggers_when_fast_misses_within_same_angle_bucket() {
    let mut shots = Vec::new();
    for i in 0..60 {
        let angle = if i >= 30 { 22.0 } else { 8.0 };
        let fast = i % 2 == 1;
        let mut s = make_shot(i as u32 + 1, 500.0 + i as f64 * 900.0, if fast { i % 6 == 1 } else { true });
        s.flick_angle_deg = angle;
        s.shot_angular_speed_deg_s = if fast { 90.0 } else { 15.0 };
        shots.push(s);
    }
    let r = make_click_report("1wall 6targets small", "h1", "2026-12-20T10:00:00Z", 620.0, shots);
    let d = diagnose_session(&DiagnosisInput {
        report: &r,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert!(d
        .primary_findings
        .iter()
        .any(|f| f.code == DiagnosisCode::SpeedAccuracyTradeoffIntraRun));
    assert_no_forbidden_claims(&d);
}

#[test]
fn tracking_velocity_bias_requires_agreement_and_ignores_legacy_exits() {
    let mut agreed = make_tracking_report("Smoothbot Voltaic", "ht", "2026-12-20T10:00:00Z");
    agreed.tracking_analysis.velocity_gain_mean = 1.18;
    agreed.tracking_analysis.leading_exit_pct = 70.0;
    agreed.tracking_analysis.lagging_exit_pct = 30.0;
    let d1 = diagnose_session(&DiagnosisInput {
        report: &agreed,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    let found = d1
        .primary_findings
        .iter()
        .find(|f| f.code == DiagnosisCode::TrackingVelocityBias)
        .expect("同向互证应触发 T01");
    assert_eq!(found.epistemic, EpistemicLevel::DirectObservation);

    // 矛盾证据必须主动弃权
    let mut contra = agreed.clone();
    contra.tracking_analysis.leading_exit_pct = 30.0;
    contra.tracking_analysis.lagging_exit_pct = 70.0;
    let d2 = diagnose_session(&DiagnosisInput {
        report: &contra,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert!(d2
        .primary_findings
        .iter()
        .all(|f| f.code != DiagnosisCode::TrackingVelocityBias));
    assert!(d2
        .abstentions
        .iter()
        .any(|a| a.topic == "tracking_velocity_bias"));

    // 旧版缺少 exits_by_position 时只能做 StatisticalInference
    let mut legacy = agreed.clone();
    legacy.tracking_analysis.exits_by_position = false;
    legacy.tracking_analysis.leading_exit_pct = 10.0; // 旧版脏数据不应阻断或误导
    let d3 = diagnose_session(&DiagnosisInput {
        report: &legacy,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    let leg = d3
        .primary_findings
        .iter()
        .find(|f| f.code == DiagnosisCode::TrackingVelocityBias)
        .expect("旧版强增益偏离应降级为统计推断");
    assert_eq!(leg.epistemic, EpistemicLevel::StatisticalInference);
    assert_no_forbidden_claims(&d3);
}

#[test]
fn baseline_filtering_and_accuracy_up_cadence_down_and_score_attribution() {
    let mut history = Vec::new();
    for i in 0..6 {
        let mut r = make_click_report(
            "1wall 6targets small",
            "h_same",
            &format!("2026-12-1{i}T10:00:00Z"),
            830.0,
            make_steady_click_shots(100, 10), // 90% 命中, ~1.72 rps
        );
        r.session_meta.sensitivity = Some(SensitivityMeta {
            cm_per_360: 33.2,
            dpi: 1600,
            ..Default::default()
        });
        history.push(r);
    }
    // 混入不同灵敏度局，应被过滤
    let mut diff_cm = history[0].clone();
    diff_cm.session_meta.timestamp_utc = "2026-12-19T10:00:00Z".to_string();
    diff_cm.session_meta.sensitivity.as_mut().unwrap().cm_per_360 = 47.2;
    diff_cm.session_meta.integrity_check.official_score = 999.0;
    history.push(diff_cm);

    // 本局命中率 96% 但出手只有 82 发（射速下降），得分 790 < 830
    let cur = make_click_report(
        "1wall 6targets small",
        "h_same",
        "2026-12-21T10:00:00Z",
        790.0,
        make_steady_click_shots(82, 25),
    );
    let hist_refs: Vec<&AiCoachSessionReport> = history.iter().collect();
    let d = diagnose_session(&DiagnosisInput {
        report: &cur,
        history_reports: &hist_refs,
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert_eq!(d.history_comparison.as_ref().unwrap().comparable_runs, 6);
    assert!(d
        .primary_findings
        .iter()
        .any(|f| f.code == DiagnosisCode::AccuracyUpCadenceDown));
    assert!(d.score_attribution.is_some());
    assert_no_forbidden_claims(&d);
}

#[test]
fn firing_timing_slip_switching_and_directional_weakness() {
    let mut r = make_click_report("1wall 6targets small", "h1", "2026-12-20T10:00:00Z", 780.0, make_steady_click_shots(80, 5));
    r.flick_kinetics.miss_timing_breakdown = MissTimingBreakdown {
        total_misses_analyzed: 16,
        early_click_pct: 68.0,
        late_click_pct: 12.0,
        trajectory_miss_pct: 20.0,
        avg_early_lead_ms: 19.0,
        avg_late_lag_ms: 10.0,
    };
    r.smoothness_and_mechanics.click_disturbance = ClickDisturbance {
        avg_pre_click_12ms_drift_norm: 0.4,
        click_tension_induced_misses_count: 8,
        dominant_pull_direction: "DOWN".to_string(),
    };
    r.directional_anisotropy_8way.e = DirectionalSectorStats { count: 12, acc_pct: 92.0, ..Default::default() };
    r.directional_anisotropy_8way.n = DirectionalSectorStats { count: 12, acc_pct: 92.0, ..Default::default() };
    r.directional_anisotropy_8way.w = DirectionalSectorStats { count: 12, acc_pct: 92.0, ..Default::default() };
    r.directional_anisotropy_8way.s = DirectionalSectorStats { count: 12, acc_pct: 50.0, overshoot_pct: 65.0, ..Default::default() };

    let d = diagnose_session(&DiagnosisInput {
        report: &r,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert!(d
        .primary_findings
        .iter()
        .chain(&d.secondary_findings)
        .any(|f| f.code == DiagnosisCode::EarlyClickDominance));
    assert!(d
        .primary_findings
        .iter()
        .chain(&d.secondary_findings)
        .any(|f| f.code == DiagnosisCode::ClickMomentSlip));
    assert!(d
        .primary_findings
        .iter()
        .chain(&d.secondary_findings)
        .any(|f| f.code == DiagnosisCode::DirectionalWeakness));
    assert_no_forbidden_claims(&d);
}

#[test]
fn sector_offset_perf_detects_pb_sector_canceled_by_later_sector() {
    let make_perf = |s1: f32, s2: f32, s3: f32| {
        let mut timeline = Vec::new();
        for sec in 0..30u32 {
            let delta = if sec < 10 { s1 } else if sec < 20 { s2 } else { s3 };
            timeline.push(PerfSecondBucket {
                sec,
                shots_fired: 2,
                shots_hit: 2,
                shots_missed: 0,
                kills: 2,
                score_delta: delta,
                accuracy_pct: Some(100.0),
            });
        }
        PerfDecodedRun {
            summary: OfficialPerfSummary {
                scenario_hash: "h_perf".to_string(),
                ..Default::default()
            },
            timeline,
            complete_score_ticks: true,
            time_scale: 1.0,
            ..Default::default()
        }
    };
    let mut p1 = make_perf(10.0, 10.0, 10.0);
    let mut p2 = make_perf(9.0, 10.0, 10.0);
    let mut p3 = make_perf(10.0, 9.0, 10.0);
    p1.summary.timestamp_utc = "2026-12-19T09:00:00Z".into();
    p2.summary.timestamp_utc = "2026-12-19T10:00:00Z".into();
    p3.summary.timestamp_utc = "2026-12-19T11:00:00Z".into();
    let cur = make_perf(12.0, 10.0, 5.0); // S1 破纪录 +20，但 S3 丢 -50
    let r = make_click_report("1wall 6targets small", "h_perf", "2026-12-20T10:00:00Z", 270.0, make_steady_click_shots(60, 10));
    let priors = [&p1, &p2, &p3];
    let d = diagnose_session(&DiagnosisInput {
        report: &r,
        history_reports: &[],
        perf_run: Some(&cur),
        prior_perf_runs: &priors,
    });
    assert!(d
        .primary_findings
        .iter()
        .any(|f| f.code == DiagnosisCode::SectorOffsetScoreLoss));
    let mut undated = r.clone();
    undated.session_meta.timestamp_utc = "?".into();
    let gated = diagnose_session(&DiagnosisInput {
        report: &undated, history_reports: &[], perf_run: Some(&cur), prior_perf_runs: &priors,
    });
    assert!(!all_findings(&gated).any(|f| f.code == DiagnosisCode::SectorOffsetScoreLoss));
    assert_no_forbidden_claims(&d);
}

// Round-two regressions go through the same report entry point as the history panel.
fn round2_report(ts: &str) -> AiCoachSessionReport {
    make_click_report(
        "1wall 6targets small",
        "round2",
        ts,
        800.0,
        make_steady_click_shots(100, 10),
    )
}

fn round2_diag(current: &AiCoachSessionReport, prior: &[AiCoachSessionReport]) -> DiagnosisReport {
    diagnose_session(&DiagnosisInput {
        report: current,
        history_reports: &prior.iter().collect::<Vec<_>>(),
        perf_run: None,
        prior_perf_runs: &[],
    })
}

fn all_findings(d: &DiagnosisReport) -> impl Iterator<Item = &DiagnosisFinding> {
    d.primary_findings
        .iter()
        .chain(&d.strengths)
        .chain(&d.secondary_findings)
}

#[test]
fn unknown_current_or_nonprior_history_cannot_establish_a_baseline() {
    let history: Vec<_> = (20..25)
        .map(|day| round2_report(&format!("2026-12-{day}T10:00:00Z")))
        .collect();
    for ts in ["?", "", "2026-12-20T18:00:00+08:00"] {
        let d = round2_diag(&round2_report(ts), &history);
        assert_ne!(d.gate.status, GateStatus::Abstained);
        let h = d.history_comparison.unwrap();
        assert_eq!(
            (h.comparable_runs, h.baseline_ready, h.score_median),
            (0, false, None)
        );
    }
    let current = round2_report("2026-12-25T00:00:00Z");
    let h = round2_diag(
        &current,
        &[
            round2_report("?"),
            round2_report(""),
            round2_report("2026-12-25T08:00:00+08:00"),
        ],
    );
    assert_eq!(h.history_comparison.unwrap().comparable_runs, 0);
    assert!(baseline::earlier_epoch("1704067200001", "2024-01-01T08:00:00+08:00").is_some());
    assert!(baseline::earlier_epoch("1704067200", "2024-01-01T00:00:00Z").is_none());
}

#[test]
fn ui_pages_beyond_forty_rejected_files_and_matches_offline_engine() {
    use crate::gui::{
        data::scan_sessions_recursive_one_level, diagnosis_card::SessionDiagnosisCache,
    };
    let dir = crate::temp_util::StagingTempDir::with_prefix("kvk-diag-history-").unwrap();
    let current = round2_report("2026-12-25T12:00:00Z");
    let mut history = Vec::new();
    for minute in 0..45 {
        let mut r = round2_report(&format!("2026-12-24T12:{minute:02}:00Z"));
        if minute >= 5 {
            r.session_meta.fov_horizontal = 80.0;
        }
        std::fs::write(
            dir.path().join(format!("{minute:02}.json")),
            serde_json::to_vec(&r).unwrap(),
        )
        .unwrap();
        history.push(r);
    }
    let mut entries = Vec::new();
    scan_sessions_recursive_one_level(dir.path(), &mut entries);
    entries.sort_by_key(|e| std::cmp::Reverse(e.epoch_ms));
    assert_eq!(entries.len(), 45);
    let mut cache = SessionDiagnosisCache::default();
    let mut reads = 0;
    let ui = loop {
        reads += 1;
        assert!(reads <= entries.len() + 1);
        if let Some(r) = cache.get_or_compute(&current, None, &entries, None, 1) {
            break r.clone();
        }
    };
    assert!(reads > 1, "must page the disk reads");
    assert_eq!(ui.history_comparison.as_ref().unwrap().comparable_runs, 5);
    assert!(ui.history_comparison.as_ref().unwrap().baseline_ready);
    assert_eq!(ui, round2_diag(&current, &history));
}

#[test]
fn ui_prefilters_only_known_ineligible_metadata_and_matches_offline() {
    use crate::gui::{
        data::scan_sessions_recursive_one_level, diagnosis_card::SessionDiagnosisCache,
    };
    let dir = crate::temp_util::StagingTempDir::with_prefix("kvk-diag-prefilter-").unwrap();
    let current = round2_report("2026-12-25T12:00:00Z");
    let mut history = Vec::new();
    for minute in 0..47 {
        let mut r = round2_report(&format!("2026-12-24T12:{minute:02}:00Z"));
        if minute >= 5 {
            match (minute - 5) % 7 {
                0 => r.session_meta.scenario_hash = "other".into(),
                1 => r.accuracy_heatmap.coordinate_system = "backfilled_rawinput_only_no_3d_target_pos".into(),
                2 => r.session_meta.scenario_hash = "live_telemetry_verify".into(),
                3 => {
                    let ic = &mut r.session_meta.integrity_check;
                    ic.official_shots_fired = 0;
                    ic.telemetry_shots_fired = 0;
                    ic.official_shots_hit = 0;
                    ic.telemetry_shots_hit = 0;
                }
                4 => r.session_meta.integrity_check.incomplete_frame_data = true,
                5 => r.session_meta.integrity_check.pause_detected = true,
                _ => r.session_meta.sensitivity.as_mut().unwrap().mid_run_changed = true,
            }
        }
        std::fs::write(dir.path().join(format!("{minute:02}.json")), serde_json::to_vec(&r).unwrap()).unwrap();
        history.push(r);
    }
    let mut entries = Vec::new();
    scan_sessions_recursive_one_level(dir.path(), &mut entries);
    assert_eq!(entries.len(), 47);
    entries.sort_by_key(|e| std::cmp::Reverse(e.epoch_ms));
    let mut cache = SessionDiagnosisCache::default();
    // 36 份仅凭头部即可排除；6 份未知 mid-run sensitivity 仍需完整核验；
    // 5 份合格。每次最多 4 次读盘，11 份应在第 3 次更新结束。
    assert!(cache.get_or_compute(&current, None, &entries, None, 1).is_none());
    assert!(cache.get_or_compute(&current, None, &entries, None, 1).is_none());
    let ui = cache.get_or_compute(&current, None, &entries, None, 1).unwrap();
    assert_eq!(ui.history_comparison.as_ref().unwrap().comparable_runs, 5);
    assert_eq!(*ui, round2_diag(&current, &history));
}

#[test]
fn continuous_angles_detect_real_half_drop_including_all_hit_and_miss_strata() {
    // 100 发，连续浮点角度贯穿 5°–30°。两半有相近但逐枪不同的角度。
    // 共有五层，每半每层十发：第一层双方全中、末层双方全空；中间三层掉准。
    let shots = (0..100).map(|i| {
        let second = i >= 50;
        let k = i % 50;
        let bin = k / 10;
        let j = k % 10;
        let hit = bin == 0 || (bin < 4 && j < if second { 2 } else { 9 });
        let mut s = make_shot(i + 1, f64::from(i) * 600.0, hit);
        s.flick_angle_deg = 5.11 + bin as f32 * 5.0 + j as f32 * 0.48
            + if second { 0.32 } else { 0.0 };
        s
    }).collect();
    let d = round2_diag(&make_click_report("1wall 6targets small", "round2", "1704067200", 800.0, shots), &[]);
    let f = all_findings(&d).find(|f| f.code == DiagnosisCode::SecondHalfAccuracyDrop).unwrap();
    let m = f.evidence.iter().find(|m| m.metric_key == "angle_adjusted_half_diff_pp").unwrap();
    assert_eq!(m.sample_size, 50, "全中、全空层也计入共有样本");
    assert!((m.observed_value + 42.0).abs() < 1e-9);
    assert!(f.observation.zh.contains("37/50") && f.observation.zh.contains("16/50"));
}

#[test]
fn continuous_angle_mix_alone_does_not_create_a_half_drop_finding() {
    // 同一角度层内的命中率始终相同，只有小角度/大角度的比例交换。
    let shots = (0..100).map(|i| {
        let second = i >= 50;
        let k = i % 50;
        let small_count = if second { 10 } else { 40 };
        let small = k < small_count;
        let j = if small { k } else { k - small_count };
        let hit = small || j % 5 == 0;
        let mut s = make_shot(i + 1, f64::from(i) * 600.0, hit);
        s.flick_angle_deg = if small { 5.12 } else { 25.12 }
            + (j % 10) as f32 * 0.43 + (j / 10) as f32 * 0.04
            + if second { 0.2 } else { 0.0 };
        s
    }).collect();
    let d = round2_diag(&make_click_report("1wall 6targets small", "round2", "1704067200", 800.0, shots), &[]);
    assert!(!all_findings(&d).any(|f| matches!(f.code, DiagnosisCode::SecondHalfAccuracyDrop | DiagnosisCode::SecondHalfPaceMismatch)));
    let reason = &d.abstentions.iter().find(|a| a.topic == "intra_run_halves").unwrap().reason.zh;
    assert!(reason.contains("42/50") && reason.contains("18/50") && reason.contains("统一角度分布后"));
}

#[test]
fn time_half_index_tolerates_tail_jitter_and_requires_monotonic_times() {
    let mut shots: Vec<_> = (0..100).map(|i| make_shot(i + 1,
        if i == 99 { 60_010.0 } else { i as f64 * 600.0 },
        i < 50 || i % 2 == 0)).collect();
    let refs: Vec<_> = shots.iter().collect();
    assert_eq!(baseline::time_half_index(&refs, 60.0, 20), Some(50));
    let mut unordered = refs.clone();
    unordered.swap(10, 11);
    assert_eq!(baseline::time_half_index(&unordered, 60.0, 20), None);
    let d = round2_diag(&make_click_report("1wall 6targets small", "round2", "1704067200", 800.0, shots.clone()), &[]);
    assert!(all_findings(&d).any(|f| f.code == DiagnosisCode::SecondHalfAccuracyDrop));
    shots[99].t_ms = 60_500.0;
    let out_of_bounds: Vec<_> = shots.iter().collect();
    assert_eq!(baseline::time_half_index(&out_of_bounds, 60.0, 20), None);
}

#[test]
fn official_odd_duration_omits_only_the_midpoint_bucket() {
    for (duration, omitted) in [(59.98, 29u32), (60.02, 30u32)] {
        let mut r = round2_report("1704067200");
        r.session_meta.duration_sec = duration;
        r.shot_events.clear();
        let timeline = (0..60).rev().map(|sec| {
            let fired = if sec == omitted { 1000 } else { 4 };
            let hit = if sec < omitted { fired } else if sec == omitted { 0 } else { 1 };
            PerfSecondBucket { sec, shots_fired: fired, shots_hit: hit, shots_missed: fired - hit, ..Default::default() }
        }).collect::<Vec<_>>();
        let n = timeline.iter().map(|b| b.shots_fired).sum();
        let h = timeline.iter().map(|b| b.shots_hit).sum();
        let ic = &mut r.session_meta.integrity_check;
        ic.official_shots_fired = n;
        ic.telemetry_shots_fired = n;
        ic.official_shots_hit = h;
        ic.telemetry_shots_hit = h;
        let perf = PerfDecodedRun { timeline, time_scale: 1.0, complete_score_ticks: true, ..Default::default() };
        let d = diagnose_session(&DiagnosisInput { report: &r, history_reports: &[], perf_run: Some(&perf), prior_perf_runs: &[] });
        let f = all_findings(&d).find(|f| f.code == DiagnosisCode::SecondHalfAccuracyDrop).unwrap();
        assert_eq!(f.polarity, FindingPolarity::Context);
        assert!(f.suggestion.is_none());
        assert_eq!(f.evidence[0].sample_size, (59 - omitted) * 4);
        assert_eq!(f.evidence[0].observed_value, -75.0);
        assert!(f.observation.zh.contains("已剔除跨中点的秒桶"));
        assert!(f.observation.en.contains(&format!("{}/{}", omitted * 4, omitted * 4)));
        assert!(f.observation.en.contains(&format!("{}/{}", 59 - omitted, (59 - omitted) * 4)));
    }
}

#[test]
fn disjoint_angles_report_fractions_without_time_or_rest_attribution() {
    let shots = (0..100)
        .map(|i| {
            let first = i < 50;
            let mut s = make_shot(
                i + 1,
                f64::from(i) * 600.0,
                if first { i < 47 } else { i < 85 },
            );
            s.flick_angle_deg = if first { 6.0 } else { 24.0 };
            s
        })
        .collect();
    let d = round2_diag(
        &make_click_report("1wall 6targets small", "round2", "1704067200", 800.0, shots),
        &[],
    );
    assert!(!all_findings(&d).any(|f| matches!(
        f.code,
        DiagnosisCode::SecondHalfAccuracyDrop | DiagnosisCode::SecondHalfPaceMismatch
    )));
    let reason = &d
        .abstentions
        .iter()
        .find(|a| a.topic == "intra_run_halves")
        .unwrap()
        .reason;
    assert!(
        reason.zh.contains("47/50")
            && reason.zh.contains("35/50")
            && reason.zh.contains("无法区分")
    );
    assert!(reason.en.contains("47/50") && !reason.en.contains("rest"));
}

#[test]
fn standardized_gap_removes_composition_only_drop_on_common_support() {
    // In each half the 6-degree hit rate is 100%, 24-degree hit rate 50%.
    let shots = (0..200)
        .map(|i| {
            let short = if i < 100 { i < 80 } else { i < 120 };
            let mut s = make_shot(i + 1, f64::from(i) * 300.0, short || i % 2 == 0);
            s.flick_angle_deg = if short { 6.0 } else { 24.0 };
            s
        })
        .collect();
    let d = round2_diag(
        &make_click_report("1wall 6targets small", "round2", "1704067200", 800.0, shots),
        &[],
    );
    assert!(d
        .abstentions
        .iter()
        .any(|a| a.reason.zh.contains("统一角度分布后")));
    assert!(!all_findings(&d).any(|f| matches!(
        f.code,
        DiagnosisCode::SecondHalfAccuracyDrop | DiagnosisCode::SecondHalfPaceMismatch
    )));
}

#[test]
fn half_boundary_uses_effective_time_not_median_shot_number() {
    let shots = (0..100)
        .map(|i| {
            let t = if i < 70 {
                f64::from(i) * 420.0
            } else {
                30_000.0 + f64::from(i - 70) * 950.0
            };
            make_shot(i + 1, t, i < 70 || i % 2 == 0)
        })
        .collect();
    let d = round2_diag(
        &make_click_report("1wall 6targets small", "round2", "1704067200", 800.0, shots),
        &[],
    );
    let f = all_findings(&d)
        .find(|f| f.code == DiagnosisCode::SecondHalfAccuracyDrop)
        .unwrap();
    assert!(f.observation.zh.contains("70/70") && f.observation.en.contains("15/30"));
    assert!(f
        .evidence
        .iter()
        .any(|m| m.metric_key == "angle_adjusted_half_diff_pp"));
}

#[test]
fn score_decomposition_uses_whole_run_rates_ranges_and_factual_summary() {
    let mut current = round2_report("2026-12-25T12:00:00Z");
    current.session_meta.integrity_check.official_score = 600.0;
    // Same official counts/time, completely different shot cadence within the run.
    for s in &mut current.shot_events {
        s.t_ms *= 0.5;
    }
    let prior: Vec<_> = (0..5)
        .map(|i| round2_report(&format!("2026-12-24T12:0{i}:00Z")))
        .collect();
    let d = round2_diag(&current, &prior);
    let a = d.score_attribution.as_ref().unwrap();
    assert!(a.weakest_range.is_none());
    assert_eq!(
        a.contributors
            .iter()
            .find(|c| c.factor_key == "pace_contribution_hits")
            .unwrap()
            .estimated_impact,
        0.0
    );
    let card = all_findings(&d)
        .find(|f| f.code == DiagnosisCode::ScoreChangeContributors)
        .unwrap();
    let whole = TimeRangeSec {
        start_sec: 0.0,
        end_sec: 60.0,
    };
    assert_eq!(card.time_ranges, [whole]);
    assert!(card.evidence.iter().all(|e| e.time_range == Some(whole)));
    let summary = ranking::build_summary_line(d.gate.status, std::slice::from_ref(card), &[]);
    assert_eq!(summary, card.observation);
    assert!(summary.zh.contains("-200") && !summary.zh.contains("未出现"));
}

#[test]
fn early_click_shows_exact_numerators_even_below_majority() {
    for (k, n) in [(5, 10), (8, 18)] {
        let mut current = round2_report("1704067200");
        current.shot_events = make_steady_click_shots(100, 2);
        for (j, s) in current
            .shot_events
            .iter_mut()
            .filter(|s| !s.is_hit)
            .take(n)
            .enumerate()
        {
            s.miss_timing_kind = if j < k {
                "EARLY_CLICK"
            } else {
                "TRAJECTORY_MISS"
            }
            .into();
        }
        current.session_meta.integrity_check.official_shots_hit = 50;
        current.session_meta.integrity_check.telemetry_shots_hit = 50;
        current.flick_kinetics.miss_timing_breakdown = MissTimingBreakdown {
            total_misses_analyzed: n as u32,
            early_click_pct: 100.0 * k as f32 / n as f32,
            ..Default::default()
        };
        let d = round2_diag(&current, &[]);
        let f = all_findings(&d)
            .find(|f| f.code == DiagnosisCode::EarlyClickDominance)
            .unwrap();
        assert!(f
            .headline
            .zh
            .contains(&format!("{n} 次可判定空枪中有 {k} 次早按")));
        assert!(f.headline.en.contains(&format!("{k} of {n}")) && !f.headline.en.contains("Most"));
    }
}

#[test]
fn early_and_late_click_summary_has_no_double_period() {
    for (kind, pct_early, pct_late, exact_tags, expected_code) in [
        ("EARLY_CLICK", 50.0_f32, 0.0_f32, true, DiagnosisCode::EarlyClickDominance),
        ("EARLY_CLICK", 50.3_f32, 0.0_f32, false, DiagnosisCode::EarlyClickDominance),
        ("LATE_CLICK", 0.0_f32, 50.0_f32, true, DiagnosisCode::LateClickDominance),
        ("LATE_CLICK", 0.0_f32, 50.3_f32, false, DiagnosisCode::LateClickDominance),
    ] {
        let mut current = round2_report("1704067200");
        current.shot_events = make_steady_click_shots(100, 2);
        if exact_tags {
            for (j, s) in current
                .shot_events
                .iter_mut()
                .filter(|s| !s.is_hit)
                .take(10)
                .enumerate()
            {
                s.miss_timing_kind = if j < 5 { kind } else { "TRAJECTORY_MISS" }.into();
            }
        }
        current.session_meta.integrity_check.official_shots_hit = 50;
        current.session_meta.integrity_check.telemetry_shots_hit = 50;
        current.flick_kinetics.miss_timing_breakdown = MissTimingBreakdown {
            total_misses_analyzed: 10,
            early_click_pct: pct_early,
            late_click_pct: pct_late,
            ..Default::default()
        };
        let d = round2_diag(&current, &[]);
        let f = all_findings(&d)
            .find(|f| f.code == expected_code)
            .expect("expected click timing finding");
        assert!(!f.headline.zh.ends_with('。'), "unexpected trailing zh period: {}", f.headline.zh);
        assert!(!f.headline.en.ends_with('.'), "unexpected trailing en period: {}", f.headline.en);
        assert!(!d.summary_line.zh.contains("。。"), "double zh period: {}", d.summary_line.zh);
        assert!(!d.summary_line.zh.contains("。；"), "double zh punctuation: {}", d.summary_line.zh);
        assert!(!d.summary_line.en.contains(".."), "double en period: {}", d.summary_line.en);
        assert!(!d.summary_line.en.contains(".;"), "double en punctuation: {}", d.summary_line.en);
    }

    // Also verify the "finding + strength" summary separator path has no double punctuation.
    let mut current = round2_report("2026-12-25T12:00:00Z");
    current.shot_events = make_steady_click_shots(100, 2);
    for (j, s) in current
        .shot_events
        .iter_mut()
        .filter(|s| !s.is_hit)
        .take(10)
        .enumerate()
    {
        s.miss_timing_kind = if j < 5 {
            "EARLY_CLICK"
        } else {
            "TRAJECTORY_MISS"
        }
        .into();
    }
    current.session_meta.integrity_check.official_shots_hit = 50;
    current.session_meta.integrity_check.telemetry_shots_hit = 50;
    current.session_meta.integrity_check.official_score = 999.0;
    current.flick_kinetics.miss_timing_breakdown = MissTimingBreakdown {
        total_misses_analyzed: 10,
        early_click_pct: 50.0,
        ..Default::default()
    };
    let prior: Vec<_> = (0..6)
        .map(|i| {
            let mut r = round2_report(&format!("2026-12-24T12:0{i}:00Z"));
            r.session_meta.integrity_check.official_score = 700.0 + i as f32 * 5.0;
            r
        })
        .collect();
    let d = round2_diag(&current, &prior);
    let summary_with_strength = ranking::build_summary_line(
        d.gate.status,
        &d.primary_findings,
        &d.strengths,
    );
    assert!(!summary_with_strength.zh.contains("。。"));
    assert!(!summary_with_strength.zh.contains("。；"));
    assert!(!summary_with_strength.en.contains(".."));
    assert!(!summary_with_strength.en.contains(".;"));
}

#[test]
fn stage_with_one_valid_historical_value_cannot_trigger_and_stage_n_is_independent() {
    let mut current = round2_report("2026-12-25T12:00:00Z");
    for s in &mut current.shot_events {
        s.ttfm_ms += 80.0;
    }
    let prior: Vec<_> = (0..6)
        .map(|i| {
            let mut r = round2_report(&format!("2026-12-24T12:0{i}:00Z"));
            if i == 0 {
                for s in &mut r.shot_events {
                    s.ttfm_ms = 0.0;
                }
            }
            r
        })
        .collect();
    let mut sparse = prior[..5].to_vec();
    for r in &mut sparse[1..4] {
        for s in &mut r.shot_events {
            s.ttfm_ms = 0.0;
        }
    }
    let d = round2_diag(&current, &sparse);
    assert_eq!(d.history_comparison.as_ref().unwrap().comparable_runs, 5);
    assert!(!all_findings(&d).any(|f| f.code == DiagnosisCode::TtfsStageBottleneck));
    let positive = round2_diag(&current, &prior);
    let stage = all_findings(&positive)
        .find(|f| f.code == DiagnosisCode::TtfsStageBottleneck)
        .unwrap();
    assert_eq!(stage.evidence[0].sample_size, 5);
    assert!(
        !stage.observation.zh.contains("贡献") && !stage.observation.en.contains("contributed")
    );
}
