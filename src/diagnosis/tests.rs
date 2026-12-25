//! 核心本局自动诊断引擎单元测试（全部使用纯合成夹具，零个人数据依赖）。

use super::*;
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
    let p1 = make_perf(10.0, 10.0, 10.0);
    let p2 = make_perf(9.0, 10.0, 10.0);
    let p3 = make_perf(10.0, 9.0, 10.0);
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
    assert_no_forbidden_claims(&d);
}
