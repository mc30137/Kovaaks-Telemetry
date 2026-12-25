//! 本局自动诊断引擎统计可靠性蒙特卡洛实验套件（固定种子 `xorshift64`，纯 `std` 零外部依赖）。
//!
//! 量化评估各规则的误报率（FPR）、检出率（TPR）、弃权率及抗混杂/防基线污染能力。

use std::collections::BTreeMap;

use kovaaks_telemetry::diagnosis::{
    diagnose_session, DiagnosisCode, DiagnosisInput, GateStatus,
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
    let mut rng = Rng(0x2026_1225_0534_A2F1);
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

    // 6. 植入明确弱点实验（量化 TPR）
    type ShotGen = Box<dyn FnMut(&mut Rng) -> (Vec<ShotEventRecord>, Option<f32>)>;
    let mut check_tpr = |label: &str, code: DiagnosisCode, in_strength: bool, mut make_shots: ShotGen| {
        let mut hit = 0usize;
        for i in 0..n_plant {
            let (shots, score_ov) = make_shots(&mut rng);
            let cur = build_click_run(&ts_for(24, i % 60), 33.2, shots, score_ov);
            let d = diagnose_session(&DiagnosisInput {
                report: &cur,
                history_reports: &base_refs,
                perf_run: None,
                prior_perf_runs: &[],
            });
            let list = if in_strength { &d.strengths } else { &d.primary_findings };
            if list.iter().any(|f| f.code == code) {
                hit += 1;
            }
        }
        println!("[MC] TPR {label}: {hit}/{n_plant} ({:.1}%)", 100.0 * hit as f64 / n_plant as f64);
    };

    check_tpr("OpeningDip(-20pp)", DiagnosisCode::OpeningDip, false, Box::new(|rng| {
        let mut s = gen_null_static_shots(rng, 100);
        for x in s.iter_mut() {
            let p = if x.t_ms <= 10_000.0 { 0.65 } else { 0.92 };
            x.is_hit = rng.next_f64() < p;
        }
        (s, None)
    }));

    check_tpr("SecondHalfAccuracyDrop(-16pp)", DiagnosisCode::SecondHalfAccuracyDrop, false, Box::new(|rng| {
        let mut s = gen_null_static_shots(rng, 100);
        for (idx, x) in s.iter_mut().enumerate() {
            x.is_hit = rng.next_f64() < if idx < 50 { 0.94 } else { 0.72 };
        }
        (s, None)
    }));

    check_tpr("SpeedAccuracyTradeoffIntraRun(-22pp)", DiagnosisCode::SpeedAccuracyTradeoffIntraRun, false, Box::new(|rng| {
        let mut s = gen_null_static_shots(rng, 96);
        for (idx, x) in s.iter_mut().enumerate() {
            let fast = idx % 2 == 1;
            x.flick_angle_deg = if idx < 48 { 10.0 } else { 20.0 };
            x.shot_angular_speed_deg_s = if fast { 60.0 } else { 18.0 };
            x.is_hit = rng.next_f64() < if fast { 0.65 } else { 0.95 };
        }
        (s, None)
    }));

    check_tpr("DirectionalWeakness(SW -26pp)", DiagnosisCode::DirectionalWeakness, false, Box::new(|rng| {
        let mut s = gen_null_static_shots(rng, 112);
        for (idx, x) in s.iter_mut().enumerate() {
            x.direction_sector = SECTORS[idx % 8].to_string();
            x.is_hit = rng.next_f64() < if x.direction_sector == "SW" { 0.60 } else { 0.93 };
        }
        (s, None)
    }));

    check_tpr("TtfsStageBottleneck(micro +45ms)", DiagnosisCode::TtfsStageBottleneck, false, Box::new(|rng| {
        let mut s = gen_null_static_shots(rng, 100);
        for x in s.iter_mut() {
            x.micro_corr_ms += 45.0;
        }
        (s, Some(850.0))
    }));

    check_tpr("LandingErrorImpact(overshoot -25pp)", DiagnosisCode::LandingErrorImpact, false, Box::new(|rng| {
        let mut s = gen_null_static_shots(rng, 100);
        for (idx, x) in s.iter_mut().enumerate() {
            let ov = idx < 30;
            x.landing_type = if ov { "OVERSHOOT".to_string() } else { "UNDERSHOOT".to_string() };
            x.is_hit = rng.next_f64() < if ov { 0.62 } else { 0.92 };
        }
        (s, None)
    }));

    check_tpr("PeakPerformanceStretch(10s burst)", DiagnosisCode::PeakPerformanceStretch, true, Box::new(|rng| {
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
    }));

    // 跟枪 TPR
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
        "[MC] TPR TrackingVelocityBias(1.25/75%): {track_hit}/{n_plant} ({:.1}%)",
        100.0 * track_hit as f64 / n_plant as f64
    );
}
