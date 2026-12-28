//! 本局自动诊断引擎统计可靠性蒙特卡洛实验套件（固定种子 `xorshift64`，纯 `std` 零外部依赖）。
//!
//! 量化评估各规则的误报率（FPR）、检出率（TPR）、弃权率及抗混杂/防基线污染能力。

use std::collections::{BTreeMap, BTreeSet};

use kovaaks_telemetry::diagnosis::{
    diagnose_session, DiagnosisCode, DiagnosisInput, DiagnosisReport, FindingPolarity, GateStatus,
};
use kovaaks_telemetry::types::{
    AiCoachSessionReport, DirectionalSectorStats, SensitivityMeta, ShotEventRecord,
};

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / ((1u64 << 53) as f64))
    }

    fn normal(&mut self) -> f64 {
        let u1 = self.next_f64().max(1e-12);
        let u2 = self.next_f64();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
}

const SECTORS: [&str; 8] = ["E", "NE", "N", "NW", "W", "SW", "S", "SE"];

fn set_sector_stats(r: &mut AiCoachSessionReport, shots: &[ShotEventRecord]) {
    let mut stats = [DirectionalSectorStats::default(); 8];
    let mut hits = [0u32; 8];
    let mut ov = [0u32; 8];
    let mut un = [0u32; 8];
    for s in shots {
        if let Some(idx) = SECTORS.iter().position(|name| *name == s.direction_sector) {
            stats[idx].count += 1;
            if s.is_hit {
                hits[idx] += 1;
            }
            if s.landing_type == "OVERSHOOT" {
                ov[idx] += 1;
            } else if s.landing_type == "UNDERSHOOT" {
                un[idx] += 1;
            }
        }
    }
    for i in 0..8 {
        if stats[i].count > 0 {
            let n = stats[i].count as f32;
            stats[i].acc_pct = 100.0 * hits[i] as f32 / n;
            stats[i].overshoot_pct = 100.0 * ov[i] as f32 / n;
            stats[i].undershoot_pct = 100.0 * un[i] as f32 / n;
        }
    }
    let d = &mut r.directional_anisotropy_8way;
    d.e = stats[0];
    d.ne = stats[1];
    d.n = stats[2];
    d.nw = stats[3];
    d.w = stats[4];
    d.sw = stats[5];
    d.s = stats[6];
    d.se = stats[7];
}

fn build_click_run(
    ts: &str,
    cm: f32,
    shots: Vec<ShotEventRecord>,
    score_override: Option<f32>,
) -> AiCoachSessionReport {
    let n = shots.len() as u32;
    let h = shots.iter().filter(|s| s.is_hit).count() as u32;
    let mut r = AiCoachSessionReport {
        schema_version: "1.0.0".to_string(),
        ..Default::default()
    };
    r.session_meta.scenario_name = "1wall 6targets small".to_string();
    r.session_meta.scenario_hash = "mc_static_hash".to_string();
    r.session_meta.timestamp_utc = ts.to_string();
    r.session_meta.duration_sec = 60.0;
    r.session_meta.fov_horizontal = 103.0;
    r.session_meta.integrity_check.perf_file_matched = true;
    r.session_meta.integrity_check.official_shots_fired = n;
    r.session_meta.integrity_check.telemetry_shots_fired = n;
    r.session_meta.integrity_check.official_shots_hit = h;
    r.session_meta.integrity_check.telemetry_shots_hit = h;
    let score = score_override.unwrap_or(h as f32 * 10.0);
    r.session_meta.integrity_check.official_score = score;
    r.session_meta.sensitivity = Some(SensitivityMeta {
        cm_per_360: cm,
        dpi: 1600,
        ..Default::default()
    });
    r.accuracy_heatmap.coordinate_system =
        "view_aligned_target_plane_normalized_uv".to_string();
    r.overall_summary.accuracy_pct = if n > 0 { 100.0 * h as f32 / n as f32 } else { 0.0 };
    r.overall_summary.kills_total = h;
    r.flick_kinetics.total_flicks_analyzed = n;
    let ov_n = shots.iter().filter(|s| s.landing_type == "OVERSHOOT").count() as u32;
    let un_n = shots.iter().filter(|s| s.landing_type == "UNDERSHOOT").count() as u32;
    let on_n = n.saturating_sub(ov_n + un_n);
    if n > 0 {
        r.flick_kinetics.initial_landing_classification_pct.overshoot = 100.0 * ov_n as f32 / n as f32;
        r.flick_kinetics.initial_landing_classification_pct.undershoot = 100.0 * un_n as f32 / n as f32;
        r.flick_kinetics.initial_landing_classification_pct.on_target_initial = 100.0 * on_n as f32 / n as f32;
    }
    set_sector_stats(&mut r, &shots);
    r.shot_events = shots;
    r
}

fn gen_null_static_shots(rng: &mut Rng, n: usize) -> Vec<ShotEventRecord> {
    let mut shots = Vec::with_capacity(n);
    let mut t = 400.0;
    let base_step = 58_000.0 / n.max(1) as f64;
    for i in 0..n {
        let jitter = rng.normal() * 55.0;
        if i > 0 {
            t += (base_step + jitter).max(180.0);
        }
        let u_land = rng.next_f64();
        let landing_type = if u_land < 0.73 {
            "UNDERSHOOT"
        } else if u_land < 0.91 {
            "OVERSHOOT"
        } else {
            "ON_TARGET"
        };
        let is_hit = rng.next_f64() < 0.90;
        shots.push(ShotEventRecord {
            shot_id: i as u32 + 1,
            t_ms: t.min(59_800.0),
            is_hit,
            flick_angle_deg: (12.0 + rng.normal() * 3.0).clamp(3.0, 28.0) as f32,
            shot_angular_speed_deg_s: (24.0 + rng.normal() * 6.0).clamp(6.0, 60.0) as f32,
            direction_sector: SECTORS[(rng.next_u64() % 8) as usize].to_string(),
            ttfm_ms: (145.0 + rng.normal() * 18.0).clamp(90.0, 260.0) as f32,
            primary_flick_ms: (155.0 + rng.normal() * 20.0).clamp(80.0, 280.0) as f32,
            micro_corr_ms: (85.0 + rng.normal() * 14.0).clamp(20.0, 190.0) as f32,
            trigger_delay_ms: (42.0 + rng.normal() * 8.0).clamp(10.0, 110.0) as f32,
            landing_type: landing_type.to_string(),
            path_eff: (0.91 + rng.normal() * 0.04).clamp(0.70, 0.99) as f32,
            ..Default::default()
        });
    }
    shots
}

fn gen_null_tracking_run(rng: &mut Rng, ts: &str) -> AiCoachSessionReport {
    let mut r = AiCoachSessionReport {
        schema_version: "1.0.0".to_string(),
        is_beam_tracking_session: true,
        ..Default::default()
    };
    r.session_meta.scenario_name = "Smoothbot Voltaic".to_string();
    r.session_meta.scenario_hash = "mc_track_hash".to_string();
    r.session_meta.timestamp_utc = ts.to_string();
    r.session_meta.duration_sec = 60.0;
    r.session_meta.fov_horizontal = 103.0;
    r.session_meta.integrity_check.perf_file_matched = true;
    r.session_meta.integrity_check.official_shots_fired = 1000;
    r.session_meta.integrity_check.telemetry_shots_fired = 1000;
    r.session_meta.integrity_check.official_shots_hit = 500;
    r.session_meta.integrity_check.telemetry_shots_hit = 500;
    r.session_meta.integrity_check.official_score = (5000.0 + rng.normal() * 140.0) as f32;
    r.session_meta.sensitivity = Some(SensitivityMeta {
        cm_per_360: 33.2,
        dpi: 1600,
        ..Default::default()
    });
    r.accuracy_heatmap.coordinate_system =
        "view_aligned_target_plane_normalized_uv".to_string();
    let tot = (50.0 + rng.normal() * 2.5).clamp(35.0, 68.0) as f32;
    let core_share = (0.56 + rng.normal() * 0.03).clamp(0.46, 0.68) as f32;
    r.tracking_analysis.applicable = true;
    r.tracking_analysis.observed_ms = 55_000.0;
    r.tracking_analysis.time_on_target_pct = tot;
    r.tracking_analysis.core_tracking_pct = tot * core_share;
    r.tracking_analysis.edge_tracking_pct = tot * (1.0 - core_share);
    r.tracking_analysis.velocity_gain_mean = (1.0 + rng.normal() * 0.04) as f32;
    r.tracking_analysis.exits_by_position = true;
    r.tracking_analysis.exit_count = 40;
    let lead = (50.0 + rng.normal() * 5.0).clamp(20.0, 80.0) as f32;
    r.tracking_analysis.leading_exit_pct = lead;
    r.tracking_analysis.lagging_exit_pct = 100.0 - lead;
    r.tracking_analysis.reacquisition_count = 20;
    r.tracking_analysis.avg_reacquisition_ms = (220.0 + rng.normal() * 18.0).clamp(120.0, 340.0) as f32;
    r.tracking_analysis.reversal_count = 15;
    r.tracking_analysis.reversal_reaction_latency_ms_avg =
        (145.0 + rng.normal() * 12.0).clamp(95.0, 220.0) as f32;
    r.tracking_analysis.max_on_target_streak_ms = (2500.0 + rng.normal() * 250.0).max(600.0) as f32;
    r
}

fn ts_for(day: usize, min: usize) -> String {
    format!("2026-11-{:02}T10:{:02}:00Z", 1 + (day % 28), min % 60)
}

fn collect_code_rates(
    runs: Vec<(usize, Vec<DiagnosisCode>, Vec<DiagnosisCode>, GateStatus)>,
    label: &str,
) -> (BTreeMap<String, f64>, BTreeMap<String, f64>, f64) {
    let total = runs.len() as f64;
    let mut primary_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut strength_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut abstained = 0usize;
    for (_, p, s, g) in &runs {
        if *g == GateStatus::Abstained {
            abstained += 1;
        }
        for c in p {
            *primary_counts.entry(format!("{c:?}")).or_insert(0) += 1;
        }
        for c in s {
            *strength_counts.entry(format!("{c:?}")).or_insert(0) += 1;
        }
    }
    let p_rates: BTreeMap<String, f64> = primary_counts
        .into_iter()
        .map(|(k, v)| (k, 100.0 * v as f64 / total))
        .collect();
    let s_rates: BTreeMap<String, f64> = strength_counts
        .into_iter()
        .map(|(k, v)| (k, 100.0 * v as f64 / total))
        .collect();
    let abs_rate = 100.0 * abstained as f64 / total;
    println!("[MC] {label} (n={}): abstain={abs_rate:.1}%", runs.len());
    println!("     primary_pct={p_rates:?}");
    println!("     strength_pct={s_rates:?}");
    (p_rates, s_rates, abs_rate)
}

#[test]
fn monte_carlo_reliability_audit_report() {
    let mut rng = Rng(LEGACY_SEED);
    let n_null = 200usize;
    let n_plant = 100usize;

    // 1. 零假设：稳定静态点击（10 局同类历史基线）
    let baseline: Vec<AiCoachSessionReport> = (0..10)
        .map(|i| build_click_run(&ts_for(i, 0), 33.2, gen_null_static_shots(&mut rng, 100), None))
        .collect();
    let base_refs: Vec<&AiCoachSessionReport> = baseline.iter().collect();

    let mut null_click_res = Vec::with_capacity(n_null);
    for i in 0..n_null {
        let cur = build_click_run(
            &ts_for(12 + (i / 20), i % 60),
            33.2,
            gen_null_static_shots(&mut rng, 100),
            None,
        );
        let d = diagnose_session(&DiagnosisInput {
            report: &cur,
            history_reports: &base_refs,
            perf_run: None,
            prior_perf_runs: &[],
        });
        null_click_res.push((
            i,
            d.primary_findings.iter().map(|f| f.code).collect(),
            d.strengths.iter().map(|f| f.code).collect(),
            d.gate.status,
        ));
    }
    let (null_p, null_s, null_abs) = collect_code_rates(null_click_res, "null_static_click");
    assert_eq!(null_abs, 0.0, "完整合成静态局不应被全局弃权");
    assert!(*null_s.get("PeakPerformanceStretch").unwrap_or(&0.0) <= 5.0, "高光规则零假设误报率须 <= 5%");
    assert!(*null_p.get("OpeningDip").unwrap_or(&0.0) <= 5.0, "开局偏低零假设误报率须 <= 5%");
    assert!(*null_p.get("DirectionalWeakness").unwrap_or(&0.0) <= 5.0, "八方向多重比较 FWER 须 <= 5%");
    assert!(*null_p.get("SecondHalfAccuracyDrop").unwrap_or(&0.0) <= 5.0, "后半程下降零假设误报率须 <= 5%");
    assert!(*null_p.get("SpeedAccuracyTradeoffIntraRun").unwrap_or(&0.0) <= 5.0, "局内速度命中零假设误报率须 <= 5%");
    assert!(*null_p.get("LandingErrorImpact").unwrap_or(&0.0) <= 6.0, "过冲欠冲零假设误报率须 <= 6%");

    // 2. 零假设：稳定连续跟枪
    let tr_base: Vec<AiCoachSessionReport> = (0..10)
        .map(|i| gen_null_tracking_run(&mut rng, &ts_for(i, 0)))
        .collect();
    let tr_refs: Vec<&AiCoachSessionReport> = tr_base.iter().collect();
    let mut null_track_res = Vec::with_capacity(n_null);
    for i in 0..n_null {
        let cur = gen_null_tracking_run(&mut rng, &ts_for(12 + (i / 20), i % 60));
        let d = diagnose_session(&DiagnosisInput {
            report: &cur,
            history_reports: &tr_refs,
            perf_run: None,
            prior_perf_runs: &[],
        });
        null_track_res.push((
            i,
            d.primary_findings.iter().map(|f| f.code).collect(),
            d.strengths.iter().map(|f| f.code).collect(),
            d.gate.status,
        ));
    }
    let _ = collect_code_rates(null_track_res, "null_tracking");

    // 3. 角度混杂零假设（大角度更快更难更慢主拉枪，但同角度无速度惩罚）
    let mut conf_res = Vec::with_capacity(n_null);
    for i in 0..n_null {
        let mut shots = Vec::with_capacity(80);
        for j in 0..80 {
            let big = j >= 40;
            let fast = j % 2 == 1;
            let angle = if big { 24.0 } else { 6.0 };
            let spd = if big {
                if fast { 115.0 } else { 95.0 }
            } else if fast { 42.0 } else { 22.0 };
            let acc_p = if big { 0.70 } else { 0.94 };
            shots.push(ShotEventRecord {
                shot_id: j as u32 + 1,
                t_ms: 400.0 + j as f64 * 720.0,
                is_hit: rng.next_f64() < acc_p,
                flick_angle_deg: angle,
                shot_angular_speed_deg_s: spd,
                direction_sector: SECTORS[j % 8].to_string(),
                ttfm_ms: 145.0,
                primary_flick_ms: if big { 220.0 } else { 110.0 },
                micro_corr_ms: 85.0,
                trigger_delay_ms: 42.0,
                landing_type: "UNDERSHOOT".to_string(),
                path_eff: 0.91,
                ..Default::default()
            });
        }
        let cur = build_click_run(&ts_for(20, i % 60), 33.2, shots, None);
        let d = diagnose_session(&DiagnosisInput {
            report: &cur,
            history_reports: &base_refs,
            perf_run: None,
            prior_perf_runs: &[],
        });
        conf_res.push((
            i,
            d.primary_findings.iter().map(|f| f.code).collect(),
            d.strengths.iter().map(|f| f.code).collect(),
            d.gate.status,
        ));
    }
    let (conf_p, conf_s, _) = collect_code_rates(conf_res, "confounded_angle_null");
    assert!(*conf_p.get("SpeedAccuracyTradeoffIntraRun").unwrap_or(&0.0) <= 5.0, "角度混杂下速度-命中误报率须 <= 5%");
    assert!(*conf_p.get("DirectionalWeakness").unwrap_or(&0.0) <= 5.0, "角度混杂下八方向误报率须 <= 5%");
    assert!(*conf_s.get("PeakPerformanceStretch").unwrap_or(&0.0) <= 5.0, "角度混杂下高光误报率须 <= 5%");

    // 4. 连中/连空自相关 + 局末 3s 空窗零假设
    let mut burst_res = Vec::with_capacity(n_null);
    for i in 0..n_null {
        let mut shots = gen_null_static_shots(&mut rng, 96);
        let mut prev_hit = true;
        for (idx, s) in shots.iter_mut().enumerate() {
            let p_hit = if prev_hit { 0.92 } else { 0.72 };
            s.is_hit = rng.next_f64() < p_hit;
            prev_hit = s.is_hit;
            s.t_ms = 400.0 + idx as f64 * (56_000.0 / 96.0);
        }
        let cur = build_click_run(&ts_for(22, i % 60), 33.2, shots, None);
        let d = diagnose_session(&DiagnosisInput {
            report: &cur,
            history_reports: &base_refs,
            perf_run: None,
            prior_perf_runs: &[],
        });
        burst_res.push((
            i,
            d.primary_findings.iter().map(|f| f.code).collect(),
            d.strengths.iter().map(|f| f.code).collect(),
            d.gate.status,
        ));
    }
    let _ = collect_code_rates(burst_res, "bursty_spawn_gap_null");

    // 5. 基线污染测试（仅 3 局合法 + 未来局 + 异灵敏度 + 缺失灵敏度 + 重复副本）
    let mut contam_hist = vec![
        build_click_run("2026-11-01T10:00:00Z", 33.2, gen_null_static_shots(&mut rng, 100), None),
        build_click_run("2026-11-02T10:00:00Z", 33.2, gen_null_static_shots(&mut rng, 100), None),
        build_click_run("2026-11-03T10:00:00Z", 33.2, gen_null_static_shots(&mut rng, 100), None),
    ];
    let dup = contam_hist[0].clone();
    let future = build_click_run("2026-12-30T10:00:00Z", 33.2, gen_null_static_shots(&mut rng, 100), Some(999.0));
    let diff_cm = build_click_run("2026-11-04T10:00:00Z", 47.2, gen_null_static_shots(&mut rng, 100), Some(950.0));
    let mut no_cm = build_click_run("2026-11-05T10:00:00Z", 0.0, gen_null_static_shots(&mut rng, 100), Some(920.0));
    no_cm.session_meta.sensitivity = None;
    contam_hist.extend([dup, future, diff_cm, no_cm]);
    let contam_refs: Vec<&AiCoachSessionReport> = contam_hist.iter().collect();
    let cur_mid = build_click_run("2026-11-10T10:00:00Z", 33.2, gen_null_static_shots(&mut rng, 100), None);
    let d_contam = diagnose_session(&DiagnosisInput {
        report: &cur_mid,
        history_reports: &contam_refs,
        perf_run: None,
        prior_perf_runs: &[],
    });
    let comp_n = d_contam.history_comparison.as_ref().map(|h| h.comparable_runs).unwrap_or(99);
    let bl_ready = d_contam.history_comparison.as_ref().map(|h| h.baseline_ready).unwrap_or(true);
    println!("[MC] contaminated_baseline_check: comparable_runs={comp_n} baseline_ready={bl_ready}");
    assert_eq!(comp_n, 3, "必须严格剔除重复、未来时间、异灵敏度和缺失灵敏度污染局");
    assert!(!bl_ready, "有效可比局仅 3 局时基线不应就绪");

    // 6. 植入明确弱点实验：保留原随机流/注入强度及主卡 TPR 口径。
    // 概率与实际植入效应只由 STRONG_HIT_PLANTS 定义。
    for plant in &STRONG_HIT_PLANTS[..4] {
        audit_strong_hit_plant(*plant, &mut rng, &base_refs, n_plant);
    }

    check_legacy_tpr("TtfsStageBottleneck(micro +45ms)", DiagnosisCode::TtfsStageBottleneck, false, &mut rng, &base_refs, n_plant, |rng| {
        let mut s = gen_null_static_shots(rng, 100);
        for x in s.iter_mut() {
            x.micro_corr_ms += 45.0;
        }
        (s, Some(850.0))
    });

    audit_strong_hit_plant(STRONG_HIT_PLANTS[4], &mut rng, &base_refs, n_plant);

    check_legacy_tpr("PeakPerformanceStretch(10s burst)", DiagnosisCode::PeakPerformanceStretch, true, &mut rng, &base_refs, n_plant, |rng| {
        let mut s = Vec::with_capacity(110);
        let mut t = 400.0;
        for i in 0..110 {
            let in_burst = (20_000.0..=30_000.0).contains(&t);
            if i > 0 {
                t += if in_burst { 360.0 } else { 620.0 };
            }
            if t > 59_500.0 {
                break;
            }
            let _ = rng.next_f64();
            s.push(ShotEventRecord {
                shot_id: i as u32 + 1,
                t_ms: t,
                is_hit: in_burst || rng.next_f64() < 0.85,
                flick_angle_deg: 12.0,
                shot_angular_speed_deg_s: 24.0,
                direction_sector: SECTORS[i % 8].to_string(),
                ttfm_ms: 145.0,
                primary_flick_ms: 155.0,
                micro_corr_ms: 85.0,
                trigger_delay_ms: 42.0,
                landing_type: "UNDERSHOOT".to_string(),
                path_eff: 0.91,
                ..Default::default()
            });
        }
        (s, None)
    });

    // 跟枪 TPR
    let track_seed = rng.0;
    let mut track_hit = 0usize;
    for i in 0..n_plant {
        let mut cur = gen_null_tracking_run(&mut rng, &ts_for(25, i % 60));
        cur.tracking_analysis.velocity_gain_mean = 1.25;
        cur.tracking_analysis.leading_exit_pct = 75.0;
        cur.tracking_analysis.lagging_exit_pct = 25.0;
        let d = diagnose_session(&DiagnosisInput {
            report: &cur,
            history_reports: &tr_refs,
            perf_run: None,
            prior_perf_runs: &[],
        });
        if d.primary_findings
            .iter()
            .any(|f| f.code == DiagnosisCode::TrackingVelocityBias)
        {
            track_hit += 1;
        }
    }
    println!(
        "[MC] TPR TrackingVelocityBias(1.25/75%): {}; root_seed={LEGACY_SEED:#x}; start_state={track_seed:#x}",
        rate(track_hit, n_plant)
    );
}

// 第三轮统计审计（纯测试代码）。不向产品传递自定义门禁或阈值。
const LEGACY_SEED: u64 = 0x2026_1225_0534_A2F1;
const AUDIT_SEEDS: [u64; 3] = [11, 29, 101];
const SHOT_COUNTS: [usize; 4] = [12, 40, 100, 180];
const RUNS_PER_SEED: usize = 100;
const PRIOR_RUNS: usize = 10;
const Z95: f64 = 1.959_963_984_540_054;

fn wilson95(k: usize, n: usize) -> Option<(f64, f64)> {
    assert!(k <= n);
    if n == 0 {
        return None;
    }
    let n = n as f64;
    let p = k as f64 / n;
    let z2 = Z95 * Z95;
    let den = 1.0 + z2 / n;
    let center = (p + z2 / (2.0 * n)) / den;
    let margin = Z95 * (p * (1.0 - p) / n + z2 / (4.0 * n * n)).sqrt() / den;
    Some(((center - margin).max(0.0), (center + margin).min(1.0)))
}

fn rate(k: usize, n: usize) -> String {
    match wilson95(k, n) {
        Some((lo, hi)) => format!(
            "{k}/{n} ({:.2}%; Wilson95 [{:.2}%, {:.2}%])",
            100.0 * k as f64 / n as f64,
            lo * 100.0,
            hi * 100.0,
        ),
        None => "0/0 (NA; Wilson95 NA)".to_string(),
    }
}

#[derive(Clone, Copy, Debug)]
enum PlantGroup {
    OpeningWindow { end_ms: f64 },
    LastHalfShots,
    FastAlternating,
    SouthWest,
    Overshoot { first: usize },
    FirstQuarterShots,
}

impl PlantGroup {
    // 只设置植入实验的协变量、返回所属概率组，不自行持有第二套命中概率。
    fn assign(self, idx: usize, n: usize, shot: &mut ShotEventRecord) -> bool {
        match self {
            Self::OpeningWindow { end_ms } => shot.t_ms <= end_ms,
            Self::LastHalfShots => idx >= n / 2,
            Self::FastAlternating => {
                let fast = idx % 2 == 1;
                shot.flick_angle_deg = if idx < n / 2 { 10.0 } else { 20.0 };
                shot.shot_angular_speed_deg_s = if fast { 60.0 } else { 18.0 };
                fast
            }
            Self::SouthWest => {
                shot.direction_sector = SECTORS[idx % 8].to_string();
                shot.direction_sector == "SW"
            }
            Self::Overshoot { first } => {
                let overshoot = idx < first;
                shot.landing_type = if overshoot { "OVERSHOOT" } else { "UNDERSHOOT" }.into();
                overshoot
            }
            Self::FirstQuarterShots => idx < n / 4,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct HitPlant {
    code: DiagnosisCode,
    group: PlantGroup,
    n_shots: usize,
    control_p: f64,
    plant_p: f64,
}

const STRONG_HIT_PLANTS: [HitPlant; 5] = [
    HitPlant {
        code: DiagnosisCode::OpeningDip,
        group: PlantGroup::OpeningWindow { end_ms: 10_000.0 },
        n_shots: 100,
        control_p: 0.92,
        plant_p: 0.65,
    },
    HitPlant {
        code: DiagnosisCode::SecondHalfAccuracyDrop,
        group: PlantGroup::LastHalfShots,
        n_shots: 100,
        control_p: 0.94,
        plant_p: 0.72,
    },
    HitPlant {
        code: DiagnosisCode::SpeedAccuracyTradeoffIntraRun,
        group: PlantGroup::FastAlternating,
        n_shots: 96,
        control_p: 0.95,
        plant_p: 0.65,
    },
    HitPlant {
        code: DiagnosisCode::DirectionalWeakness,
        group: PlantGroup::SouthWest,
        n_shots: 112,
        control_p: 0.93,
        plant_p: 0.60,
    },
    HitPlant {
        code: DiagnosisCode::LandingErrorImpact,
        group: PlantGroup::Overshoot { first: 30 },
        n_shots: 100,
        control_p: 0.92,
        plant_p: 0.62,
    },
];

impl HitPlant {
    fn weak_opening(n_shots: usize) -> Self {
        Self {
            code: DiagnosisCode::OpeningDip,
            group: PlantGroup::FirstQuarterShots,
            n_shots,
            control_p: 0.90,
            plant_p: 0.82,
        }
    }
    fn effect_pp(self) -> f64 {
        100.0 * (self.plant_p - self.control_p)
    }
    fn label(self) -> String {
        format!(
            "{:?}({:+.0}pp; {:?})",
            self.code,
            self.effect_pp(),
            self.group
        )
    }
    fn generate(self, rng: &mut Rng) -> (Vec<ShotEventRecord>, [f64; 2]) {
        let mut shots = gen_null_static_shots(rng, self.n_shots);
        let mut totals = [0usize; 2];
        let mut hits = [0usize; 2];
        for (idx, shot) in shots.iter_mut().enumerate() {
            let planted = self.group.assign(idx, self.n_shots, shot);
            let p = if planted {
                self.plant_p
            } else {
                self.control_p
            };
            shot.is_hit = rng.next_f64() < p;
            let g = usize::from(planted);
            totals[g] += 1;
            hits[g] += usize::from(shot.is_hit);
        }
        assert!(
            totals.iter().all(|&x| x > 0),
            "植入实验每局必须同时具备两组样本"
        );
        (
            shots,
            [
                100.0 * hits[0] as f64 / totals[0] as f64,
                100.0 * hits[1] as f64 / totals[1] as f64,
            ],
        )
    }
}

#[derive(Default)]
struct PlantCounts {
    runs: usize,
    tpr_primary: usize,
    tpr_candidates: usize,
    global_abstained: usize,
    opening_notice: usize,
    // 等权逐局原始命中比例之和，不把同局射击误当成独立的检出样本。
    control_acc_sum: f64,
    plant_acc_sum: f64,
}

impl PlantCounts {
    fn observe(&mut self, d: &DiagnosisReport, code: DiagnosisCode, rates: [f64; 2]) {
        self.runs += 1;
        self.control_acc_sum += rates[0];
        self.plant_acc_sum += rates[1];
        self.global_abstained += usize::from(d.gate.status == GateStatus::Abstained);
        if code == DiagnosisCode::OpeningDip {
            self.opening_notice +=
                usize::from(d.abstentions.iter().any(|a| a.topic == "opening_state"));
        }
        let hit = |f: &kovaaks_telemetry::diagnosis::DiagnosisFinding| {
            f.code == code && f.polarity == FindingPolarity::Issue
        };
        let primary = d.primary_findings.iter().any(hit);
        let candidate = primary || d.secondary_findings.iter().any(hit);
        self.tpr_primary += usize::from(primary);
        self.tpr_candidates += usize::from(candidate);
    }
    fn merge(&mut self, x: &Self) {
        self.runs += x.runs;
        self.tpr_primary += x.tpr_primary;
        self.tpr_candidates += x.tpr_candidates;
        self.global_abstained += x.global_abstained;
        self.opening_notice += x.opening_notice;
        self.control_acc_sum += x.control_acc_sum;
        self.plant_acc_sum += x.plant_acc_sum;
    }
    fn print(&self, group: &str, seeds: &str, plant: HitPlant) {
        assert!(self.runs > 0 && self.tpr_primary <= self.tpr_candidates);
        let opening_notice = if plant.code == DiagnosisCode::OpeningDip {
            rate(self.opening_notice, self.runs)
        } else {
            "NA (not OpeningDip)".to_string()
        };
        let bc = self.control_acc_sum / self.runs as f64;
        let pc = self.plant_acc_sum / self.runs as f64;
        println!(
            "[PLANT] group={group} seed={seeds} label={} shots={} p_control={:.3} p_plant={:.3} intended_pp={:+.2} measured_control_pct={bc:.3} measured_plant_pct={pc:.3} measured_effect_pp={:+.3} TPR_primary={} TPR_candidates={} global_abstained={} opening_state_notice={opening_notice}",
            plant.label(), plant.n_shots, plant.control_p, plant.plant_p, plant.effect_pp(),
            pc - bc, rate(self.tpr_primary, self.runs), rate(self.tpr_candidates, self.runs),
            rate(self.global_abstained, self.runs),
        );
    }
}

fn audit_strong_hit_plant(
    plant: HitPlant,
    rng: &mut Rng,
    history: &[&AiCoachSessionReport],
    runs: usize,
) {
    let start_state = rng.0;
    let mut counts = PlantCounts::default();
    for i in 0..runs {
        let (shots, measured) = plant.generate(rng);
        let cur = build_click_run(&ts_for(24, i % 60), 33.2, shots, None);
        let d = diagnose_session(&DiagnosisInput {
            report: &cur,
            history_reports: history,
            perf_run: None,
            prior_perf_runs: &[],
        });
        counts.observe(&d, plant.code, measured);
    }
    assert_eq!(counts.global_abstained, 0);
    let label = plant.label();
    if plant.code == DiagnosisCode::SecondHalfAccuracyDrop {
        assert!(
            counts.tpr_primary * 100 >= runs * 78,
            "strong half-drop sensitivity: {}/{}", counts.tpr_primary, runs
        );
    }
    println!("[MC] TPR {label}: {}", rate(counts.tpr_primary, runs));
    counts.print(
        "legacy_strong",
        &format!("{LEGACY_SEED:#x}/start_state={start_state:#x}"),
        plant,
    );
}

// 非本轮错误标签的旧有耗时/亮点实验仍按原顺序和原生成器运行。
fn check_legacy_tpr(
    label: &str,
    code: DiagnosisCode,
    in_strength: bool,
    rng: &mut Rng,
    history: &[&AiCoachSessionReport],
    runs: usize,
    mut make_shots: impl FnMut(&mut Rng) -> (Vec<ShotEventRecord>, Option<f32>),
) {
    let start_state = rng.0;
    let mut hit = 0;
    for i in 0..runs {
        let (shots, score_ov) = make_shots(rng);
        let cur = build_click_run(&ts_for(24, i % 60), 33.2, shots, score_ov);
        let d = diagnose_session(&DiagnosisInput {
            report: &cur,
            history_reports: history,
            perf_run: None,
            prior_perf_runs: &[],
        });
        let list = if in_strength {
            &d.strengths
        } else {
            &d.primary_findings
        };
        hit += usize::from(list.iter().any(|f| f.code == code));
    }
    println!(
        "[MC] TPR {label}: {}; root_seed={LEGACY_SEED:#x}; start_state={start_state:#x}",
        rate(hit, runs)
    );
}

#[test]
fn plant_parameter_and_wilson_contract() {
    // 这五个数字是原实验实际注入强度的冻结回归，防止只改标签或偷改生成器。
    for (plant, expected) in STRONG_HIT_PLANTS
        .iter()
        .zip([-27.0_f64, -22.0, -30.0, -33.0, -30.0])
    {
        assert!((plant.effect_pp() - expected).abs() < 1e-9);
        assert!(plant.label().contains(&format!("{expected:+.0}pp")));
        assert!((0.0..=1.0).contains(&plant.control_p) && (0.0..=1.0).contains(&plant.plant_p));
    }
    assert!((HitPlant::weak_opening(40).effect_pp() + 8.0).abs() < 1e-9);
    assert_eq!(wilson95(0, 0), None);
    let (_, u) = wilson95(0, 100).unwrap();
    let (l, _) = wilson95(100, 100).unwrap();
    let (a, b) = wilson95(50, 100).unwrap();
    assert!((u - 0.0369935).abs() < 1e-6 && (l - (1.0 - u)).abs() < 1e-12);
    assert!((a - 0.4038315).abs() < 1e-6 && (b - (1.0 - a)).abs() < 1e-12);
}

#[derive(Clone, Copy, Debug)]
enum NullModel {
    Independent = 1,
    ContinuousCorrelated = 2,
    StreakyMarkov = 3,
}
const MODELS: [NullModel; 3] = [
    NullModel::Independent,
    NullModel::ContinuousCorrelated,
    NullModel::StreakyMarkov,
];
const HIT_MEAN: f64 = 0.90;
const LATENT_RHO: f64 = 0.90;
const LATENT_PROB_AMPLITUDE: f64 = 0.09;
const MARKOV_HIT_AFTER_HIT: f64 = 0.95;
const MARKOV_HIT_AFTER_MISS: f64 = 0.45;

impl NullModel {
    fn name(self) -> &'static str {
        match self {
            Self::Independent => "independent",
            Self::ContinuousCorrelated => "continuous_correlated",
            Self::StreakyMarkov => "streaky_markov",
        }
    }
    fn sample_hits(self, shots: &mut [ShotEventRecord], rng: &mut Rng) {
        match self {
            Self::Independent => {
                for s in shots {
                    s.is_hit = rng.next_f64() < HIT_MEAN;
                }
            }
            Self::ContinuousCorrelated => {
                // z0 ~ N(0,1)，z_t=ρ z_{t-1}+sqrt(1-ρ²)ε，
                // 对称的 tanh(z) 保证长期 E[p]=.90，p 在 [.81,.99]，
                // ρ 是连续潜变量而不是二值命中序列的相关系数。
                let mut z = rng.normal();
                let innovation_sd = (1.0 - LATENT_RHO * LATENT_RHO).sqrt();
                for (i, s) in shots.iter_mut().enumerate() {
                    if i != 0 {
                        z = LATENT_RHO * z + innovation_sd * rng.normal();
                    }
                    let p = HIT_MEAN + LATENT_PROB_AMPLITUDE * z.tanh();
                    s.is_hit = rng.next_f64() < p;
                }
            }
            Self::StreakyMarkov => {
                // 平稳初态 π_H=p01/(1-p11+p01)=.90；命中/脱靶的 lag-1 相关约 .50。
                let pi =
                    MARKOV_HIT_AFTER_MISS / (1.0 - MARKOV_HIT_AFTER_HIT + MARKOV_HIT_AFTER_MISS);
                let mut previous = false;
                for (i, s) in shots.iter_mut().enumerate() {
                    let p = if i == 0 {
                        pi
                    } else if previous {
                        MARKOV_HIT_AFTER_HIT
                    } else {
                        MARKOV_HIT_AFTER_MISS
                    };
                    s.is_hit = rng.next_f64() < p;
                    previous = s.is_hit;
                }
            }
        }
    }
}

// 将主种子、模型/实验域、样本量、试验编号与用途编码为互不重叠的位域，
// 经 SplitMix64 置换得到 xorshift64 的独立起始状态。每次试验 10 局历史和本局
// 都分别生成，而非复用一组共同的历史记录造成跨试验相关。
fn trial_seed(seed: u64, domain: u8, n: usize, trial: usize, stream: u8) -> u64 {
    assert!(seed < (1 << 16) && n < 256 && trial < (1 << 16));
    let mut x = (seed << 48)
        | (u64::from(domain) << 40)
        | ((n as u64) << 32)
        | ((trial as u64) << 8)
        | u64::from(stream);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    let x = x ^ (x >> 31);
    assert_ne!(x, 0);
    x
}

fn null_report(
    model: NullModel,
    seed: u64,
    domain: u8,
    n: usize,
    trial: usize,
    stream: u8,
    ts: &str,
) -> AiCoachSessionReport {
    let mut feature_rng = Rng(trial_seed(seed, domain, n, trial, stream));
    let mut hit_rng = Rng(trial_seed(seed, domain, n, trial, stream + 1));
    let mut shots = gen_null_static_shots(&mut feature_rng, n);
    model.sample_hits(&mut shots, &mut hit_rng);
    build_click_run(ts, 33.2, shots, None)
}

fn prior_reports(
    model: NullModel,
    seed: u64,
    domain: u8,
    n: usize,
    trial: usize,
) -> Vec<AiCoachSessionReport> {
    (0..PRIOR_RUNS)
        .map(|j| {
            let ts = format!("2026-12-20T00:{j:02}:00Z");
            null_report(model, seed, domain, n, trial, (2 + j * 2) as u8, &ts)
        })
        .collect()
}

fn diagnose_with_independent_priors(
    cur: &AiCoachSessionReport,
    prior: &[AiCoachSessionReport],
) -> DiagnosisReport {
    assert_eq!(prior.len(), PRIOR_RUNS);
    assert!(prior
        .iter()
        .all(|h| h.session_meta.timestamp_utc < cur.session_meta.timestamp_utc));
    let refs: Vec<_> = prior.iter().collect();
    let d = diagnose_session(&DiagnosisInput {
        report: cur,
        history_reports: &refs,
        perf_run: None,
        prior_perf_runs: &[],
    });
    if d.gate.status != GateStatus::Abstained {
        let h = d.history_comparison.as_ref().unwrap();
        assert_eq!(h.comparable_runs, PRIOR_RUNS);
        assert!(h.baseline_ready);
    }
    d
}

#[derive(Default, Debug, PartialEq, Eq)]
struct CalibrationCounts {
    runs: usize,
    hits: usize,
    shots: usize,
    issue_pre: usize,
    issue_post: usize,
    issue_or_strength_pre: usize,
    issue_or_strength_post: usize,
    global_abstained: usize,
    zero_cards: usize,
    zero_cards_nonglobal: usize,
    codes_pre: BTreeMap<String, usize>,
    codes_post: BTreeMap<String, usize>,
    topics: BTreeMap<String, usize>,
}

impl CalibrationCounts {
    fn observe(&mut self, d: &DiagnosisReport, shots: usize, hits: usize) {
        self.runs += 1;
        self.shots += shots;
        self.hits += hits;
        let global = d.gate.status == GateStatus::Abstained;
        // 先做局内按码去重：同一码出现在主/次时不能把一局当成两局。
        let pre: BTreeSet<_> = d
            .primary_findings
            .iter()
            .chain(&d.secondary_findings)
            .filter(|f| f.polarity == FindingPolarity::Issue)
            .map(|f| format!("{:?}", f.code))
            .collect();
        let post: BTreeSet<_> = d
            .primary_findings
            .iter()
            .filter(|f| f.polarity == FindingPolarity::Issue)
            .map(|f| format!("{:?}", f.code))
            .collect();
        assert!(post.is_subset(&pre));
        assert!(
            !pre.contains("ScoreChangeContributors"),
            "事实分差卡不得计入训练问题 FWER"
        );
        self.issue_pre += usize::from(!pre.is_empty());
        self.issue_post += usize::from(!post.is_empty());
        for key in pre {
            *self.codes_pre.entry(key).or_default() += 1;
        }
        for key in post {
            *self.codes_post.entry(key).or_default() += 1;
        }
        let noncontext_post = d.primary_findings.iter().chain(&d.strengths).any(|f| {
            matches!(
                f.polarity,
                FindingPolarity::Issue | FindingPolarity::Strength
            )
        });
        let noncontext_pre = noncontext_post
            || d.secondary_findings.iter().any(|f| {
                matches!(
                    f.polarity,
                    FindingPolarity::Issue | FindingPolarity::Strength
                )
            });
        self.issue_or_strength_pre += usize::from(noncontext_pre);
        self.issue_or_strength_post += usize::from(noncontext_post);
        let zero = d.primary_findings.is_empty() && d.strengths.is_empty();
        self.zero_cards += usize::from(zero);
        self.zero_cards_nonglobal += usize::from(zero && !global);
        self.global_abstained += usize::from(global);
        let topics: BTreeSet<_> = d.abstentions.iter().map(|a| a.topic.as_str()).collect();
        if global {
            assert!(zero && !noncontext_pre && d.secondary_findings.is_empty());
            assert!(
                topics.is_empty(),
                "全局门禁退出，不将未检查的局部规则虚报为已弃权"
            );
        }
        for t in topics {
            *self.topics.entry(t.to_string()).or_default() += 1;
        }
    }

    fn merge(&mut self, x: &Self) {
        self.runs += x.runs;
        self.hits += x.hits;
        self.shots += x.shots;
        self.issue_pre += x.issue_pre;
        self.issue_post += x.issue_post;
        self.issue_or_strength_pre += x.issue_or_strength_pre;
        self.issue_or_strength_post += x.issue_or_strength_post;
        self.global_abstained += x.global_abstained;
        self.zero_cards += x.zero_cards;
        self.zero_cards_nonglobal += x.zero_cards_nonglobal;
        for (dst, src) in [
            (&mut self.codes_pre, &x.codes_pre),
            (&mut self.codes_post, &x.codes_post),
            (&mut self.topics, &x.topics),
        ] {
            for (k, v) in src {
                *dst.entry(k.clone()).or_default() += v;
            }
        }
    }

    fn check_invariants(&self, n_shots: usize) {
        assert!(self.issue_pre >= self.issue_post && self.issue_pre <= self.runs);
        assert!(self.codes_pre.values().all(|v| *v <= self.issue_pre));
        assert!(self.codes_post.values().all(|v| *v <= self.issue_post));
        assert!(self.codes_pre.values().sum::<usize>() >= self.issue_pre);
        assert!(self.codes_post.values().sum::<usize>() >= self.issue_post);
        assert!(self.codes_post.iter().all(|(k, v)| *v <= self.codes_pre[k]));
        assert!(
            self.issue_or_strength_pre >= self.issue_pre
                && self.issue_or_strength_pre >= self.issue_or_strength_post
        );
        assert!(self.issue_or_strength_post >= self.issue_post);
        assert!(self.issue_or_strength_pre <= self.runs);
        assert_eq!(
            self.zero_cards,
            self.zero_cards_nonglobal + self.global_abstained
        );
        assert!(self
            .topics
            .values()
            .all(|v| *v <= self.runs - self.global_abstained));
        assert_eq!(self.shots, self.runs * n_shots);
        if n_shots == 12 {
            assert_eq!(self.global_abstained, self.runs);
            assert_eq!(self.issue_pre, 0);
            assert_eq!(self.zero_cards, self.runs);
            assert_eq!(self.issue_or_strength_pre, 0);
        } else {
            assert_eq!(self.global_abstained, 0, "完整合成点击局不应全局弃权");
        }
    }

    fn print(&self, model: NullModel, n: usize, seed_label: &str) {
        let name = model.name();
        let m = self.runs;
        println!(
            "[CAL] model={name} shots={n} seed={seed_label} runs={m} hit_tot={}/{} hit_pct={:.3} any_issue_pre={} any_issue_post={} global_abstained={} zero_cards={} zero_nonglobal={} issue_strength_pre={} issue_strength_post={}",
            self.hits, self.shots, 100.0 * self.hits as f64 / self.shots as f64,
            rate(self.issue_pre,m), rate(self.issue_post,m), rate(self.global_abstained,m),
            rate(self.zero_cards,m), rate(self.zero_cards_nonglobal,m-self.global_abstained),
            rate(self.issue_or_strength_pre,m), rate(self.issue_or_strength_post,m),
        );
        // topic 以全局未弃权局为实际可执行局部规则的条件分母，也同时保留全样本分母。
        for (topic, &k) in &self.topics {
            println!("[TOPIC] model={name} shots={n} seed={seed_label} topic={topic} all={} nonglobal={}",
                rate(k,m), rate(k,m-self.global_abstained));
        }
        if n == 100 {
            let keys: BTreeSet<_> = self
                .codes_pre
                .keys()
                .chain(self.codes_post.keys())
                .collect();
            for code in keys {
                let pre = self.codes_pre.get(code).copied().unwrap_or(0);
                let post = self.codes_post.get(code).copied().unwrap_or(0);
                println!("[CODE] model={name} shots={n} seed={seed_label} code={code} pre_all={} pre_share_of_flagged={} post_all={} post_share_of_flagged={}",
                    rate(pre,m), rate(pre,self.issue_pre), rate(post,m), rate(post,self.issue_post));
            }
        }
    }
}

fn calibration_trial(
    model: NullModel,
    seed: u64,
    n: usize,
    trial: usize,
) -> (DiagnosisReport, usize) {
    let domain = model as u8;
    let cur = null_report(model, seed, domain, n, trial, 0, "2026-12-21T00:00:00Z");
    let history = prior_reports(model, seed, domain, n, trial);
    let hits = cur.shot_events.iter().filter(|s| s.is_hit).count();
    (diagnose_with_independent_priors(&cur, &history), hits)
}

// 基准 24a9987 的未修改产品引擎，使用本文件固定模型/种子首次实测的 pooled
// 前/后 Any-Issue 次数（每格 300 局）。防恶化上限=历史实测 Wilson95 上界 + 2pp；
// 这不代表产品目标或“通过统计校准”，也不改变任何诊断阈值。
// 保留原始参考值；未来不得直接用变更后引擎的回测结果重写。
const FWER_REFERENCE_RUNS: usize = 300;
const FWER_REFERENCE: [[(usize, usize); 4]; 3] = [
    [(0, 0), (7, 7), (24, 24), (23, 23)],
    [(0, 0), (5, 5), (40, 40), (38, 38)],
    [(0, 0), (5, 5), (67, 67), (66, 66)],
];
const REGRESSION_SLACK: f64 = 0.02;

fn check_fwer_reference_envelope(model: NullModel, n: usize, counts: &CalibrationCounts) {
    assert_eq!(
        counts.runs, FWER_REFERENCE_RUNS,
        "校准采样数改变须独立评估回归表"
    );
    let n_idx = SHOT_COUNTS.iter().position(|&x| x == n).unwrap();
    let (ref_pre, ref_post) = FWER_REFERENCE[(model as usize) - 1][n_idx];
    let cap = |k| (wilson95(k, FWER_REFERENCE_RUNS).unwrap().1 + REGRESSION_SLACK).min(1.0);
    let pre_cap = cap(ref_pre);
    let post_cap = cap(ref_post);
    let name = model.name();
    println!("[GUARD] model={name} shots={n} seed=pooled ref_pre={ref_pre}/{FWER_REFERENCE_RUNS} ref_post={ref_post}/{FWER_REFERENCE_RUNS} cap_pre_pct={:.2} cap_post_pct={:.2}", pre_cap * 100.0, post_cap * 100.0);
    assert!(
        counts.issue_pre as f64 / counts.runs as f64 <= pre_cap,
        "{name}/{n}: any-issue candidates exceeded reference regression envelope"
    );
    assert!(
        counts.issue_post as f64 / counts.runs as f64 <= post_cap,
        "{name}/{n}: primary any-issue exceeded reference regression envelope"
    );
}

#[test]
fn whole_session_null_calibration() {
    println!("[CAL_METHOD] seeds={AUDIT_SEEDS:?} repetitions_per_seed={RUNS_PER_SEED} fresh_strict_prior_per_trial={PRIOR_RUNS} hit_mean={HIT_MEAN} latent_rho={LATENT_RHO} latent_prob_amplitude={LATENT_PROB_AMPLITUDE} stationary_markov_p11={MARKOV_HIT_AFTER_HIT} p01={MARKOV_HIT_AFTER_MISS}");
    println!("[CAL_METHOD] pre=engine_returned_primary+secondary_issue_after_internal_dedup; post=primary_issue; context_and_strength_excluded_from_FWER; issue_strength is NOT FWER. Unlisted code/topic=0, global abstained has no local notices. Conditional code shares overlap and need not sum to 100%.");
    assert!(
        (MARKOV_HIT_AFTER_MISS / (1.0 - MARKOV_HIT_AFTER_HIT + MARKOV_HIT_AFTER_MISS) - HIT_MEAN)
            .abs()
            < 1e-12
    );
    for model in MODELS {
        for n in SHOT_COUNTS {
            let mut pool = CalibrationCounts::default();
            for seed in AUDIT_SEEDS {
                let mut counts = CalibrationCounts::default();
                for trial in 0..RUNS_PER_SEED {
                    let (report, hits) = calibration_trial(model, seed, n, trial);
                    if trial == 0 {
                        // 同一全量报告（包括基线、排序、局部弃权）及命中数确定性重现。
                        let repeated = calibration_trial(model, seed, n, trial);
                        assert_eq!(repeated, (report.clone(), hits));
                    }
                    counts.observe(&report, n, hits);
                }
                counts.check_invariants(n);
                counts.print(model, n, &seed.to_string());
                pool.merge(&counts);
            }
            assert_eq!(pool.runs, RUNS_PER_SEED * AUDIT_SEEDS.len());
            pool.check_invariants(n);
            assert!(
                (pool.hits as f64 / pool.shots as f64 - HIT_MEAN).abs() < 0.04,
                "零模型观测整体命中率偏离平稳均值"
            );
            pool.print(model, n, "pooled");
            check_fwer_reference_envelope(model, n, &pool);
            if n == 100 {
                // 严于历史回归包络。候选含次要问题，不能靠降级排名通过。
                assert!(pool.issue_pre <= 36, "{model:?}: >12% Any-Issue");
            }
        }
    }
}

#[test]
fn markov_holdout_calibration() {
    let mut counts = CalibrationCounts::default();
    for seed in [137, 211, 307] {
        for trial in 0..RUNS_PER_SEED {
            let (report, hits) = calibration_trial(NullModel::StreakyMarkov, seed, 100, trial);
            counts.observe(&report, 100, hits);
        }
    }
    counts.check_invariants(100);
    counts.print(NullModel::StreakyMarkov, 100, "holdout");
    assert_eq!(counts.runs, 300);
    assert!(counts.issue_pre <= 36);
}

#[test]
fn angle_mix_null_calibration() {
    // Equal overall difficulty. Shift the proportion of hard targets between halves
    // only in the dense case. Same hit law conditional on angle in both halves.
    for (domain, name, easy_per_half) in [
        (5, "balanced", [25, 25]),
        (6, "dense", [40, 10]),
    ] {
        let mut counts = CalibrationCounts::default();
        for seed in AUDIT_SEEDS {
            for trial in 0..RUNS_PER_SEED {
                let mut rng = Rng(trial_seed(seed, domain, 100, trial, 0));
                let mut shots = gen_null_static_shots(&mut rng, 100);
                for (i, s) in shots.iter_mut().enumerate() {
                    let k = i % 50;
                    let easy = easy_per_half[i / 50];
                    let hard = (k + 1) * easy / 50 == k * easy / 50;
                    s.t_ms = (i as f64 + 0.5) * 600.0;
                    s.flick_angle_deg = if easy_per_half[0] == easy_per_half[1] {
                        if hard { 24. } else { 6. }
                    } else {
                        12. + f32::from(hard) + rng.next_f64() as f32
                    };
                    s.is_hit = rng.next_f64() < if hard { 0.81 } else { 0.99 };
                }
                let cur = build_click_run("2026-12-21T00:00:00Z", 33.2, shots, None);
                let history = prior_reports(NullModel::Independent, seed, domain, 100, trial);
                let report = diagnose_with_independent_priors(&cur, &history);
                let hits = cur.shot_events.iter().filter(|s| s.is_hit).count();
                counts.observe(&report, 100, hits);
            }
        }
        counts.check_invariants(100);
        println!("[ANGLE] {name} any={} codes={:?}",
            rate(counts.issue_pre, counts.runs), counts.codes_pre);
        assert_eq!(counts.runs, 300);
        assert!(counts.issue_pre <= 36);
    }
}

#[test]
fn weak_opening_effect_observation() {
    // 独立于原强效应；前1/4枪 .82 vs 其余 .90。仍由真实 diagnose_session
    // 的实际开局时间窗判断，而非把规则改成前1/4枪。历史每局独立生成。
    const DOMAIN: u8 = 4;
    for n in [40, 100, 180] {
        let plant = HitPlant::weak_opening(n);
        let mut pool = PlantCounts::default();
        for seed in AUDIT_SEEDS {
            let mut counts = PlantCounts::default();
            for trial in 0..RUNS_PER_SEED {
                let mut rng = Rng(trial_seed(seed, DOMAIN, n, trial, 0));
                let (shots, measured) = plant.generate(&mut rng);
                let cur = build_click_run("2026-12-21T00:00:00Z", 33.2, shots, None);
                let history = prior_reports(NullModel::Independent, seed, DOMAIN, n, trial);
                let d = diagnose_with_independent_priors(&cur, &history);
                counts.observe(&d, plant.code, measured);
            }
            counts.print("weak_first_quarter", &seed.to_string(), plant);
            pool.merge(&counts);
        }
        pool.print("weak_first_quarter", "pooled", plant);
        assert_eq!(pool.global_abstained, 0);
        assert_eq!(pool.runs, RUNS_PER_SEED * AUDIT_SEEDS.len());
    }
}

#[test]
fn half_accuracy_is_not_an_artifact_of_the_five_degree_boundary() {
    for (upper, jitter, easy_counts, half_size, drop_pp) in [
        (14.8, 0.0, [90, 10], 100, 0),       // same 5° bin: 88% -> 72% raw, no conditional gap
        (14.8, 0.09, [90, 10], 100, 0),      // continuous angles within both target populations
        (14.999, 0.0, [90, 10], 100, 0),
        (15.0, 0.0, [90, 10], 100, 0),
        (15.2, 0.0, [90, 10], 100, 0),
        (14.8, 0.0, [50, 50], 100, 20),      // genuine decline on a balanced distribution
        (14.8, 0.0, [270, 30], 300, 20),     // genuine decline despite a changing target mix
    ] {
        let mut shots = Vec::new();
        for (half, easy) in easy_counts.into_iter().enumerate() {
            let hard = half_size - easy;
            let mut seen = [0usize; 2];
            for i in 0..half_size {
                let group = usize::from((i + 1) * easy / half_size == i * easy / half_size);
                let count = [easy, hard][group];
                let p = [90, 70][group] - half * drop_pp;
                let k = seen[group];
                seen[group] += 1;
                shots.push(ShotEventRecord {
                    shot_id: (shots.len() + 1) as u32,
                    t_ms: (shots.len() as f64 + 0.5) * (30_000.0 / half_size as f64),
                    is_hit: (k + 1) * p / 100 > k * p / 100,
                    flick_angle_deg: [10.2, upper][group] + jitter * k as f32 / count as f32,
                    shot_angular_speed_deg_s: 24.0,
                    ttfm_ms: 145.0,
                    direction_sector: "E".into(),
                    ..Default::default()
                });
            }
        }
        let report = build_click_run("2026-01-01T12:00:00Z", 35.0, shots, None);
        let d = diagnose_session(&DiagnosisInput {
            report: &report, history_reports: &[], perf_run: None, prior_perf_runs: &[],
        });
        assert_ne!(d.gate.status, GateStatus::Abstained);
        let finding = d.primary_findings.iter().chain(&d.secondary_findings).find(|f|
            matches!(f.code, DiagnosisCode::SecondHalfAccuracyDrop | DiagnosisCode::SecondHalfPaceMismatch));
        if drop_pp == 0 {
            assert!(finding.is_none(), "mix alone, upper={upper}, jitter={jitter}: {finding:?}");
        } else {
            let ev = finding.expect("genuine decline should survive angle adjustment")
                .evidence.iter().find(|m| m.metric_key == "angle_adjusted_half_diff_pp").unwrap();
            assert!((ev.observed_value + drop_pp as f64).abs() < 1e-9, "{ev:?}");
        }
    }
}

#[test]
fn several_sparse_angle_bands_do_not_hide_repeated_target_mix_changes() {
    // In each 5° band the short population always hits, the long population misses.
    // Swapping 8:2 to 2:8 in every band creates a 60 pp raw drop, with no time effect.
    let shots = (0..200).map(|i| {
        let second = i >= 100;
        let j = i % 10;
        let short = j < if second { 2 } else { 8 };
        let start = 5.0 * ((i % 100 / 10) + 1) as f32;
        ShotEventRecord {
            shot_id: i as u32 + 1,
            t_ms: (i as f64 + 0.5) * 300.0,
            is_hit: short,
            flick_angle_deg: start + if short { 0.2 } else { 4.2 }
                + j as f32 * 0.01 + if second { 0.003 } else { 0.0 },
            ttfm_ms: 145.0,
            ..Default::default()
        }
    }).collect();
    let report = build_click_run("2026-01-01T12:00:00Z", 35.0, shots, None);
    let d = diagnose_session(&DiagnosisInput {
        report: &report, history_reports: &[], perf_run: None, prior_perf_runs: &[],
    });
    assert_ne!(d.gate.status, GateStatus::Abstained);
    assert!(!d.primary_findings.iter().chain(&d.secondary_findings).any(|f|
        matches!(f.code, DiagnosisCode::SecondHalfAccuracyDrop | DiagnosisCode::SecondHalfPaceMismatch)));
}

#[test]
fn modest_discrete_mix_shifts_within_a_single_angle_band() {
    for jitter in [0.0, 0.004] {
        let mut shots = Vec::new();
        for (half, counts) in [[8, 4, 4, 2, 2], [2, 2, 4, 4, 8]].iter().enumerate() {
            for (group, &n) in counts.iter().enumerate() {
                for j in 0..n {
                    shots.push(ShotEventRecord {
                        shot_id: shots.len() as u32 + 1,
                        t_ms: (shots.len() as f64 + 0.5) * 1500.0,
                        is_hit: group < 2,
                        flick_angle_deg: 10.5 + group as f32
                            + jitter * (2 * j + half) as f32,
                        ttfm_ms: 145.0,
                        ..Default::default()
                    });
                }
            }
        }
        let report = build_click_run("2026-01-01T12:00:00Z", 35.0, shots, None);
        let d = diagnose_session(&DiagnosisInput {
            report: &report, history_reports: &[], perf_run: None, prior_perf_runs: &[],
        });
        assert_ne!(d.gate.status, GateStatus::Abstained);
        let issue = d.primary_findings.iter().chain(&d.secondary_findings).find(|f|
            matches!(f.code, DiagnosisCode::SecondHalfAccuracyDrop | DiagnosisCode::SecondHalfPaceMismatch));
        assert!(issue.is_none(), "jitter={jitter}, got {issue:?}");
    }
}


#[test]
fn a_monotone_angle_only_response_is_not_a_half_issue() {
    // Sweep continuous angles across different outer bands in either direction.
    // Each half has the same hit rule (a single angle cutoff); only its mix changes.
    let mut rng = Rng(0x2026_1228_0040);
    for n in [20usize, 40, 100] {
        for (center, span) in [(12.5f32, 2.3f32), (15.0, 3.0), (35.0, 28.0)] {
            for sign in [-1.0, 1.0] {
                let shots = (0..2 * n).map(|i| {
                    let easy = i % n < if i < n { 3 * n / 5 } else { n / 5 };
                    let distance = (0.01 + 0.99 * rng.next_f64() as f32) * span;
                    let angle = center + if easy { -sign } else { sign } * distance;
                    ShotEventRecord {
                        shot_id: i as u32 + 1,
                        t_ms: (i as f64 + 0.5) * 30_000.0 / n as f64,
                        flick_angle_deg: angle,
                        is_hit: sign * (angle - center) < 0.0,
                        ttfm_ms: 145.0,
                        ..Default::default()
                    }
                }).collect();
                let report = build_click_run("2026-01-01T12:00:00Z", 35.0, shots, None);
                let d = diagnose_session(&DiagnosisInput {
                    report: &report, history_reports: &[], perf_run: None, prior_perf_runs: &[],
                });
                assert_ne!(d.gate.status, GateStatus::Abstained);
                assert!(d.abstentions.iter().any(|a| a.topic == "intra_run_halves"));
                assert!(!d.primary_findings.iter().chain(&d.secondary_findings).any(|f|
                    matches!(f.code, DiagnosisCode::SecondHalfAccuracyDrop | DiagnosisCode::SecondHalfPaceMismatch)),
                    "n={n}, center={center}, span={span}, sign={sign}");
            }
        }
    }
}
