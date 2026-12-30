use super::*;
use crate::collector::sensitivity::to_cm_per_360;

fn mk_bucket(cm: f64, over: f64, under: f64, micro: f64, tremor: f64, gain: f64) -> SensBucketMetrics {
    SensBucketMetrics {
        cm_per_360: cm,
        total_runs: 3,
        scored_runs: 2,
        clicking_runs: 2,
        accuracy_median_pct: 90.0,
        score_median: 100.0,
        on_target_initial_pct: (100.0 - over - under).max(0.0),
        overshoot_pct: over,
        undershoot_pct: under,
        micro_corr_ms: micro,
        tremor_8_25hz_ratio: tremor,
        ldlj_smoothness: -14.2,
        click_drift_norm: 0.04,
        tracking_runs: 2,
        tracking_gain_runs: 2,
        tracking_gain_mean: gain,
        tracking_rmse_deg: 2.0 + (cm - 34.0).abs() * 0.12,
        tracking_reversal_ms: 165.0 + (cm - 34.0).abs() * 3.0,
        gain_micro_under_3deg: 1.0,
        gain_wrist_3_to_18deg: 1.0,
        gain_arm_over_18deg: 1.0,
        fatigue_acc_drift_pp: -1.2,
        empirical_r2_median: 0.996,
        any_accel_suspected: false,
        scenarios: vec!["1wall 6targets small".to_string()],
    }
}

use confidence::{SensEstimateEvidence,SensEstimateStatus as Status,SensRecommendation};
use experiment::Experiment;
use TargetGameProfile::{HybridArena,PureTracking,TacticalFlick};
use std::sync::atomic::AtomicBool;

fn estimate(exp:&Experiment,profile:TargetGameProfile,base:f64)->SensRecommendation{
    let pending=SensRecommendation::pending(exp,&[base],profile);
    confidence::estimate(exp,profile,base,pending,&AtomicBool::new(false))
}

fn experiment(runs:&[CachedSensRun],plan:Option<&[f64]>)->Experiment{
    Experiment::new(&runs.iter().collect::<Vec<_>>(),plan)
}

// Recreate the original bucket fixtures at run granularity, including one warmup.
fn from_steps(steps:&[SensBucketMetrics],profile:TargetGameProfile,base:f64)->SensRecommendation{
    let mut runs=vec![];
    for b in steps {
        for n in 0..=b.scored_runs{
            let click=n<=b.clicking_runs;
            let track=n<=b.tracking_gain_runs;
            runs.push(CachedSensRun{
                cm_per_360:Some(b.cm_per_360),scenario_name:b.scenarios[0].clone(),
                on_target_initial_pct:b.on_target_initial_pct,
                is_beam_tracking:!click,
                overshoot_pct:b.overshoot_pct,undershoot_pct:b.undershoot_pct,
                micro_corr_ms:b.micro_corr_ms,click_drift_norm:b.click_drift_norm,
                tremor_8_25hz_ratio:b.tremor_8_25hz_ratio,
                tracking_applicable:track,tracking_gain_mean:track.then_some(b.tracking_gain_mean),
                tracking_rmse_deg:b.tracking_rmse_deg,tracking_reversal_ms:b.tracking_reversal_ms,
                tot:track.then_some(75.0),..Default::default()
            });
        }
    }
    estimate(&experiment(&runs,None),profile,base)
}

fn assert_abstained(m:&SensRecommendation){
    assert!(!m.hero.has_sweet_spot);
    assert!(m.hero.optimal_cm.is_none() && m.hero.recommended_band_cm.is_none() && m.curve.is_none());
}

fn convex(blocks:usize)->Vec<CachedSensRun>{
    let mut runs=vec![];
    for pass in 0..blocks{
        for position in 0..5{
            let j=[0,-1,1,-2,2][(position+pass)%5];
            let x=0.1*j as f64;
            let cm=40.0*x.exp();
            let y=0.20+8.0*x*x;
            for _ in 0..3{
                let mut r=mk_cached_run(50.0*y,50.0*y,0.12*y,1.0,false);
                r.click_drift_norm=0.15*y;
                r.micro_corr_ms=150.0*y;
                r.cm_per_360=Some(cm);
                r.has_recorded_start=true;
                r.epoch_ms+=60000*runs.len() as u64;
                r.fov=103.0;
                r.calibration=Some(SensitivityMeta{cm_per_360:cm as f32,dpi:800,sens_scale:"cm360".into(),..Default::default()});
                runs.push(r);
            }
        }
    }
    runs
}

fn fixture_plan()->[f64;5]{
    [0,-1,1,-2,2].map(|j|40.0*(0.1*j as f64).exp())
}
fn formal(runs:&[CachedSensRun])->SensRecommendation{
    estimate(&experiment(runs,Some(&fixture_plan())),TacticalFlick,40.0)
}

#[test]
fn test_quadratic_fitter_gate_and_minimum() {
    // 门禁校验：< 3 档梯度绝不可返回 FittedSweetSpot
    let two_buckets = vec![
        mk_bucket(30.0, 26.0, 12.0, 110.0, 0.06, 1.09),
        mk_bucket(38.0, 10.0, 25.0, 115.0, 0.03, 0.92),
    ];
    let m=from_steps(&two_buckets,HybridArena,34.0);
    assert_eq!(m.evidence.eligible_buckets,2);
    assert_abstained(&m);

    // 在对数空间围绕 34.0 cm 构造严格对称 U 型生物力学损失分布
    let center = 34.0_f64;
    let ratios = [0.82_f64, 0.91, 1.0, 1.0 / 0.91, 1.0 / 0.82];
    let five_buckets: Vec<SensBucketMetrics> = ratios
        .iter()
        .map(|&r| {
            let cm = center * r;
            let d = r.ln().abs(); // 对数距离
            let over = 10.0 + 90.0 * d * d;
            let under = 10.0 + 90.0 * d * d;
            let micro = 70.0 + 280.0 * d * d;
            let tremor = 0.025 + 0.18 * d * d;
            let gain = 1.0 + 0.65 * d * d;
            let mut b = mk_bucket(cm, over, under, micro, tremor, gain);
            b.tracking_rmse_deg = 1.6 + 6.0 * d * d;
            b.tracking_reversal_ms = 145.0 + 180.0 * d * d;
            b
        })
        .collect();

    let m=from_steps(&five_buckets,HybridArena,34.0);
    assert_eq!(m.evidence.status,Status::Candidate);
    assert_eq!(m.next_probe_cm,Some(34.0));
    assert_abstained(&m);
}

#[test]
fn fit_requires_a_single_observed_valley_and_profile_evidence() {
    let steps = |errors: [f64; 5]| {
        [30.60, 32.87, 35.50, 38.59, 42.26]
            .into_iter()
            .zip(errors)
            .map(|(cm, over)| SensBucketMetrics {
                cm_per_360: cm,
                micro_corr_ms: 70.0,
                scored_runs: 2,
                clicking_runs: 2,
                overshoot_pct: over,
                undershoot_pct: 10.0,
                on_target_initial_pct: 90.0 - over,
                scenarios: vec!["Static".into()],
                ..Default::default()
            })
            .collect::<Vec<_>>()
    };
    let profile = TargetGameProfile::TacticalFlick;
    for errors in [
        [39.0, 32.0, 27.0, 23.0, 20.0], // 边界
        [25.0; 5],                       // 平坦
        [37.0, 18.0, 35.0, 21.0, 36.0], // 双谷
        [37.0, 18.0, 18.0, 22.0, 36.0], // 并列
    ] {
        let result=from_steps(&steps(errors),profile,35.5);
        assert_eq!(result.evidence.status,Status::Explore);
        assert_abstained(&result);
    }
    let mut u=steps([42.0,23.0,14.0,23.0,42.0]);
    u.reverse();
    let m=from_steps(&u,profile,35.5);
    assert_eq!(m.next_probe_cm,Some(35.5));
    assert_eq!(m.evidence.status,Status::Candidate);
    assert_eq!(from_steps(&u,PureTracking,35.5).evidence.status,Status::Explore);
    u[0].clicking_runs=1;
    let m=from_steps(&u,profile,35.5);
    assert_eq!((m.evidence.eligible_buckets,m.evidence.scored_runs),(4,8));
    assert_eq!(from_steps(&u[..3],profile,35.5).evidence.status,Status::Explore);
}

#[test]
fn switching_scenario_or_losing_reversals_cannot_create_a_valley() {
    let mut buckets = [32.0, 35.0, 38.0].map(|cm| {
        let mut b = mk_bucket(cm, 10.0, 10.0, 40.0, 0.02, 1.0);
        b.tracking_rmse_deg = 1.0;
        b.tracking_reversal_ms = 230.0;
        b
    });
    let profile = TargetGameProfile::PureTracking;
    buckets[1].tracking_reversal_ms = 0.0;
    assert_eq!(from_steps(&buckets,profile,35.0).evidence.status,Status::Explore);
    buckets[1].tracking_reversal_ms = 150.0;
    assert_eq!(from_steps(&buckets,profile,35.0).evidence.status,Status::Candidate);
    buckets[1].scenarios = vec!["Easier Task".into()];
    assert_eq!(from_steps(&buckets,profile,35.0).evidence.status,Status::Explore);
}

#[test]
fn probe_direction_follows_current_base_not_fastest_bucket() {
    let mut pair = [
        mk_bucket(30.60, 35.0, 10.0, 80.0, 0.03, 1.0),
        mk_bucket(35.50, 35.0, 10.0, 80.0, 0.03, 1.0),
    ];
    let probe = |buckets: &[SensBucketMetrics], base| {
        let result=from_steps(buckets,TacticalFlick,base);
        assert_abstained(&result);
        result.next_probe_cm
    };
    assert_eq!(probe(&pair, 35.5), Some(39.05));
    assert_eq!(probe(&pair, 32.0), None);
    pair[1].overshoot_pct = 5.0;
    pair[1].undershoot_pct = 30.0;
    assert_eq!(probe(&pair, 35.5), Some(31.95));
}

/// Hero 卡仅在有实测支持的谷底下展示估计；其他情况不把试探档位伪装成结论。
#[test]
fn test_sens_hero_viewmodel_separates_probe_from_fit() {
    let low=formal(&convex(1));
    assert_abstained(&low);
    assert_eq!(low.next_probe_cm,Some(40.0));
    let m=formal(&convex(6));
    assert!(m.hero.has_sweet_spot);
    let (lo,hi)=m.hero.recommended_band_cm.unwrap();
    assert!(lo<40.0 && 40.0<hi);
    assert!(m.next_probe_cm.is_none());
}

#[test]
fn test_objective_ai_packet_contains_zero_subjective_recommendations() {
    let hw = HardwareContextExport {
        target_game_profile: TargetGameProfile::HybridArena.objective_tag().to_string(),
        sens_scale_name: SensScale::Strinova.display_name().to_string(),
        dpi: 800,
        grip_style: "抓握 (Claw)".to_string(),
        mouse_model: "GPX2".to_string(),
        mousepad: "Artisan Zero Soft".to_string(),
        scenario_scope: "1wall 6targets small".to_string(),
        current_in_game_sens: Some(1.24),
        effective_fov_deg: None,
        current_cm_per_360: 29.51,
        weakest_octant_summary:
            "`E` 扇区（正右/东）命中率 `42.1%`（样本 120 发）为最弱象限".to_string(),
    };
    let buckets = vec![
        mk_bucket(28.0, 32.0, 10.0, 105.0, 0.085, 1.14),
        mk_bucket(34.0, 14.0, 14.0, 78.0, 0.032, 1.01),
        mk_bucket(42.0, 8.0, 30.0, 96.0, 0.022, 0.89),
    ];

    let md = build_objective_ai_sensitivity_packet(&hw, &buckets);

    // 有效 0 与缺失值必须可区分，换算时用到的 FOV 要随基准一并导出。
    let mut pubg = HardwareContextExport {
        sens_scale_name: SensScale::Pubg.display_name().to_string(),
        current_in_game_sens: Some(0.0),
        effective_fov_deg: Some(90.25),
        current_cm_per_360: to_cm_per_360_with_fov(SensScale::Pubg, 0.0, 800.0, 90.25).unwrap(),
        ..hw
    };
    let zero = build_objective_ai_sensitivity_packet(&pubg, &[]);
    assert!(zero.contains("`0.0000`") && zero.contains("90.25°"));
    assert!(!zero.contains("未检测到游戏内数值"));
    pubg.current_in_game_sens = None;
    assert!(build_objective_ai_sensitivity_packet(&pubg, &[]).contains("未检测到游戏内数值"));

    // 确认包含客观物理数据
    assert!(md.contains("28.00"));
    assert!(md.contains("34.00"));
    assert!(md.contains("42.00"));
    assert!(md.contains("Strinova"));

    // 客观上下文补全：当前基准灵敏度、八方向薄弱象限与五条审核问题
    assert!(md.contains("当前基准灵敏度"), "缺少当前基准灵敏度上下文");
    assert!(md.contains("八方向极坐标薄弱象限"), "缺少八方向薄弱象限上下文");
    assert!(md.contains("42.1%"), "应包含八方向最弱象限的具体命中率");
    assert!(md.contains("5. **最终定量处方**"), "应包含第五项定量问题");
    assert!(md.contains("证据不足"));
    assert!(!md.contains("请判定为"));

    // 严格防污染红线断言：禁止出现任何本地拟合值、损失值或主观推荐词
    for forbidden in [
        "FittedSweetSpot",
        "optimal_cm_per_360",
        "推荐灵敏度为",
        "kinematic_loss",
        "overall_score",
        "local_insights",
    ] {
        assert!(
            !md.contains(forbidden),
            "客观 AI 灵敏度数据包不得包含主观/拟合词: {}",
            forbidden
        );
    }

    // 额外验证往返换算函数已被正常链接
    let cm = to_cm_per_360(SensScale::Strinova, 1.2, 800.0).unwrap();
    assert!(cm > 40.0);
}

#[test]
fn test_weakest_octant_summary_requires_volume_and_picks_min_accuracy() {
    // 样本不足（< 30 发）时不输出任何象限结论，避免误导 AI 裁判
    let sparse = CachedSensRun {
        octant_counts: [0, 0, 5, 0, 0, 0, 0, 0],
        octant_hits: [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        ..Default::default()
    };
    let sparse_refs: Vec<&CachedSensRun> = vec![&sparse];
    assert!(summarize_weakest_octant(&sparse_refs).is_empty());

    let one_direction = CachedSensRun {
        octant_counts: [100, 0, 0, 0, 0, 0, 0, 0],
        ..Default::default()
    };
    assert!(summarize_weakest_octant(&[&one_direction]).is_empty());

    // 足量样本：E 扇区命中率最低，应被判定为最弱象限
    let run = CachedSensRun {
        octant_counts: [100, 100, 100, 100, 100, 100, 100, 100],
        octant_hits: [35.0, 60.0, 66.0, 71.0, 78.0, 64.0, 59.0, 52.0],
        ..Default::default()
    };
    let refs: Vec<&CachedSensRun> = vec![&run];
    let summary = summarize_weakest_octant(&refs);
    assert!(summary.contains("`E`"), "实际摘要: {}", summary);
    assert!(summary.contains("正右/东"), "实际摘要: {}", summary);
    assert!(summary.contains("35.0%"), "实际摘要: {}", summary);
}

fn mk_cached_run(over: f64, under: f64, tremor: f64, gain: f64, tracking: bool) -> CachedSensRun {
    CachedSensRun {
        calibration: None,
        epoch_ms: 1_795_900_000_000,
        scenario_name: "TestScenario".to_string(),
        cm_per_360: Some(66.40),
        is_beam_tracking: tracking,
        accuracy_pct: 90.0,
        official_score: 100.0,
        on_target_initial_pct: (100.0 - over - under).max(0.0),
        overshoot_pct: over,
        undershoot_pct: under,
        micro_corr_ms: 110.0,
        tremor_8_25hz_ratio: tremor,
        ldlj: -14.0,
        click_drift_norm: if over > 25.0 { 0.13 } else { 0.04 },
        tot: tracking.then_some(80.0),
        tracking_applicable: tracking,
        tracking_gain_mean: (tracking && gain > 0.0).then_some(gain),
        tracking_rmse_deg: 2.1,
        tracking_reversal_ms: 170.0,
        gain_micro_under_3deg: Some(1.0),
        gain_wrist_3_to_18deg: Some(1.0),
        gain_arm_over_18deg: Some(if under > 25.0 { 0.82 } else { 1.0 }),
        fatigue_acc_drift_pp: Some(0.0),
        empirical_r2: 0.996,
        accel_suspected: false,
        mid_run_changed: false,
        ..Default::default()
    }
}

#[test]
fn fast_clicking_keeps_click_evidence_and_legacy_beams_stay_excluded() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("sens-history-").unwrap();
    let mut report = AiCoachSessionReport::default();
    report.session_meta.integrity_check.telemetry_shots_fired = 300;
    report.session_meta.integrity_check.official_shots_fired = 300;
    report.session_meta.duration_sec = 60.0;
    report.shot_events = (0..300)
        .map(|i| crate::types::ShotEventRecord {
            t_ms: f64::from(i) * 200.0,
            primary_flick_ms: 150.0,
            flick_angle_deg: 1.0,
            landing_ratio: 1.1,
            ..Default::default()
        })
        .collect();
    fs::write(dir.path().join("clicking.json"), serde_json::to_vec(&report).unwrap()).unwrap();
    let mut entries = Vec::new();
    crate::gui::data::scan_sessions_recursive_one_level(dir.path(), &mut entries);
    let entry = entries.first().unwrap();
    let click_run = extract_sens_run_from_report(entry, &report).unwrap();
    assert!(!click_run.is_beam_tracking);
    assert!(click_run.gain_micro_under_3deg.is_some());
    for ev in &mut report.shot_events {
        ev.primary_flick_ms = 15.0;
    }
    let beam_run = extract_sens_run_from_report(entry, &report).unwrap();
    assert!(beam_run.is_beam_tracking);
    assert!(beam_run.gain_micro_under_3deg.is_none());

    // 合格速度下准星静止有实测零值，低速无观测则不能把占位零当证据。
    report.tracking_analysis.applicable = true;
    report.tracking_analysis.velocity_gain_mean = 0.0;
    for (quartiles, measured) in [(None, false), (Some([0.0, 0.0]), true)] {
        report.tracking_analysis.velocity_gain_p25_p75 = quartiles;
        let mut run = extract_sens_run_from_report(entry, &report).unwrap();
        run.cm_per_360 = Some(35.5);
        let b = &cluster_runs_into_buckets(&[&run,&run])[0];
        assert_eq!(b.has_tracking_gain(), measured);
        assert!(b.tracking_summary().starts_with(if measured { "0.00 /" } else { "— /" }));
        let exp=Experiment::new(&[&run;4],None);
        let d=diagnosis::describe(&estimate(&exp,PureTracking,35.5),&exp.buckets,35.5);
        assert_eq!(d.tracking_runs,if measured{3}else{0});
    }
}

#[test]
fn beam_placeholders_do_not_dilute_click_medians() {
    let click = mk_cached_run(15.0, 5.0, 0.03, 0.0, false);
    let mut beam = mk_cached_run(0.0, 0.0, 0.02, 1.05, true);
    beam.on_target_initial_pct = 0.0;
    beam.micro_corr_ms = 0.0;
    beam.tracking_reversal_ms = 0.0;
    let mut reversal = beam.clone();
    reversal.tracking_reversal_ms = 180.0;

    let buckets = cluster_runs_into_buckets(&[&click, &click, &beam, &reversal]);
    let b = &buckets[0];
    assert_eq!((b.scored_runs, b.clicking_runs, b.tracking_runs), (3, 1, 2));
    assert_eq!((b.on_target_initial_pct, b.micro_corr_ms), (80.0, 110.0));
    assert_eq!(b.tracking_reversal_ms, 180.0);
}

#[test]
fn tracking_metrics_have_independent_denominators() {
    let mut slow = mk_cached_run(0.0, 0.0, 0.03, 0.0, true);
    slow.tracking_rmse_deg = 1.8;
    slow.tracking_reversal_ms = 160.0;
    let mut fast = slow.clone();
    fast.tracking_gain_mean = Some(1.05);
    fast.tracking_rmse_deg = 2.2;
    fast.tracking_reversal_ms = 0.0;
    let buckets = cluster_runs_into_buckets(&[&slow, &slow, &fast]);
    let b = &buckets[0];
    assert_eq!((b.tracking_runs, b.tracking_gain_runs), (2, 1));
    assert_eq!(b.tracking_gain_mean, 1.05);
    assert_eq!(b.tracking_reversal_ms, 160.0);
    assert_eq!(b.tracking_rmse_deg, 2.0);
    assert_eq!(b.tracking_gain_runs, 1);
    assert_eq!(cluster_runs_into_buckets(&[&slow,&slow])[0].tracking_summary(), "— / 1.80°");
}

#[test]
fn low_dpi_legal_zero_keeps_real_base_outside_ladder_range() {
    let live = SensitivityMeta {
        dpi: 400,
        horizontal_sens: 0.0,
        sens_scale: "pubg".into(),
        cm_per_360: 455.98,
        source: "manual_settings".into(),
        ..Default::default()
    };
    let mut state = SensLabState::default();
    state.apply_live_sensitivity(&live, 90.25, None);
    assert_eq!(state.base_cm_text, "455.98");
    assert!(generate_guided_ladder(state.base_cm, state.scale, 400.0).is_empty());
    let edit = state.on_in_game_sens_text_changed(400).unwrap();
    assert_eq!(edit.horizontal_sens, Some(0.0));
    assert!((edit.base_cm - 455.98).abs() < 0.005);
}

#[test]
fn no_eligible_click_or_tracking_sample_cannot_produce_optimal() {
    let no_gain = mk_cached_run(0.0, 0.0, 0.0, 0.0, true);
    let exp=Experiment::new(&[&no_gain;3],None);
    let m=estimate(&exp,HybridArena,66.4);
    let d=diagnosis::describe(&m,&exp.buckets,66.4);
    assert_eq!(d.level,SilentSensVerdictLevel::InsufficientData);
    assert_eq!((d.click_runs,d.tracking_runs),(0,0));
    assert!(m.next_probe_cm.is_none());
}

#[test]
fn history_needs_actual_evidence_for_the_selected_profile(){
    let click=mk_cached_run(36.0,9.0,0.03,0.0,false);
    let empty=mk_cached_run(0.0,0.0,0.0,0.0,true);
    for (runs,profile) in [([&click,&empty,&empty],HybridArena),([&click;3],PureTracking)]{
        let m=estimate(&Experiment::new(&runs,None),profile,66.4);
        assert!(m.next_probe_cm.is_none());
        assert_abstained(&m);
    }
}

#[test]
fn history_requires_three_runs_at_current_setting(){
    let old=mk_cached_run(36.0,9.0,0.03,1.0,false);
    let mut current=old.clone();
    current.cm_per_360=Some(50.8);
    let mut runs=vec![&old;30];
    for n in 0usize..=3{
        let exp=Experiment::new(&runs,None);
        let m=estimate(&exp,TacticalFlick,50.8);
        let d=diagnosis::describe(&m,&exp.buckets,50.8);
        assert_eq!(d.analyzed_runs,n.saturating_sub(1));
        assert_eq!(m.next_probe_cm.is_some(),n==3);
        runs.push(&current);
    }
}

#[test]
fn mixed_click_errors_follow_the_larger_median(){
    for (over,under,direction) in [(28.03,50.76,-1),(50.76,28.03,1),(35.0,35.0,0)]{
        let run=mk_cached_run(over,under,0.03,1.0,false);
        let exp=Experiment::new(&[&run;3],None);
        let m=estimate(&exp,TacticalFlick,66.4);
        assert_eq!(m.next_probe_cm.map_or(0,|cm|(cm-66.4).signum() as i32),direction);
        assert_abstained(&m);
    }
}

#[test]
fn silent_sensitivity_diagnosis_never_overrides_the_shared_probe(){
    for (over,under,gain) in [(36.0,9.0,1.15),(8.0,35.0,0.83),(14.0,13.0,1.01)]{
        let click=mk_cached_run(over,under,0.085,gain,false);
        // Hybrid 需要在靶观测。缺这一项时连方向试探也不应给出。
        let mut beam=mk_cached_run(over,under,0.080,gain,true);
        beam.tot=None;
        let missing=Experiment::new(&[&click,&click,&click,&beam,&beam],None);
        assert!(estimate(&missing,HybridArena,66.4).next_probe_cm.is_none());
        beam.tot=Some(80.0);
        let exp=Experiment::new(&[&click,&click,&click,&beam,&beam],None);
        let m=estimate(&exp,HybridArena,66.4);
        let d=diagnosis::describe(&m,&exp.buckets,66.4);
        assert_eq!(d.level,SilentSensVerdictLevel::InsufficientData);
        assert_eq!(d.action_en,m.reason.1);
        assert_eq!(m.next_probe_cm.map_or(0,|cm|(cm-66.4).signum() as i32),if gain>1.08{1}else if gain<0.92{-1}else{0});
    }
}

#[test]
fn test_render_sensor_calibration_plain_language_and_widths() {
    let mut tilted = mk_cached_run(14.0, 14.0, 0.03, 1.0, false);
    tilted.calibration = Some(crate::types::SensitivityMeta {
        sensor_angle_east_median_deg: 3.5,
        sensor_angle_west_median_deg: 3.1,
        sensor_angle_sample_count: 14,
        empirical_cm_per_360: 42.0,
        empirical_pitch_cm_per_360: 38.0,
        ..Default::default()
    });
    let mut wrist_arc = mk_cached_run(14.0, 14.0, 0.03, 1.0, false);
    wrist_arc.calibration = Some(crate::types::SensitivityMeta {
        sensor_angle_east_median_deg: 4.0,
        sensor_angle_west_median_deg: -4.2,
        sensor_angle_sample_count: 12,
        empirical_cm_per_360: 40.0,
        empirical_pitch_cm_per_360: 40.0,
        ..Default::default()
    });
    let empty = mk_cached_run(14.0, 14.0, 0.03, 1.0, false);

    for (lang, width, runs_slice) in [
        (UiLang::Zh, 960.0, vec![&tilted]),
        (UiLang::En, 960.0, vec![&wrist_arc]),
        (UiLang::Zh, 520.0, vec![&empty]),
    ] {
        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(width, 400.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let viewport = ui.max_rect();
                    render_sensor_calibration(ui, lang, cards::summarize_calibration(&runs_slice));
                    assert!(
                        ui.min_rect().right() <= viewport.right() + 4.0,
                        "sensor calibration overflowed at width={width}"
                    );
                });
            },
        );
        assert!(!out.shapes.is_empty());
    }
}

#[test]
fn test_tremor_and_drift_without_overshoot_do_not_trigger_too_high_or_biased_probe() {
    // 1. 过冲/欠冲均衡，但高频震颤 + 按键牵拉偏高 -> 不得误报 TooHigh，保留握持自查提示
    let mut tense_runs = [
        mk_cached_run(14.0, 14.0, 0.11, 1.00, false),
        mk_cached_run(15.0, 15.0, 0.10, 0.99, false),
        mk_cached_run(13.0, 14.0, 0.12, 1.01, true),
    ];
    for r in &mut tense_runs {
        r.click_drift_norm = 0.16;
    }
    let refs: Vec<&CachedSensRun> = tense_runs.iter().collect();
    let exp=Experiment::new(&refs,None);
    let m=estimate(&exp,HybridArena,66.4);
    let diag=diagnosis::describe(&m,&exp.buckets,66.4);
    assert_eq!(diag.level,SilentSensVerdictLevel::InsufficientData);
    assert!(m.next_probe_cm.is_none());
    assert!(diag.evidence_zh.iter().any(|e|e.contains("握持")));
    assert_abstained(&m);
}

fn click_sens_control(
    frame: &mut impl FnMut(Vec<Event>) -> FullOutput,
    label: &str,
) -> FullOutput {
    frame(vec![]);
    let pos = frame(vec![])
        .shapes
        .into_iter()
        .find_map(|c| match c.shape {
            Shape::Text(t) if t.galley.text().contains(label) => {
                let pos = t.galley.rect.translate(t.pos.to_vec2()).center();
                assert!(c.clip_rect.contains(pos), "{label} 裁切");
                Some(pos)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("未找到 {label}"));
    let click = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Modifiers::default(),
    };
    frame(vec![Event::PointerMoved(pos)]);
    frame(vec![click(true)]);
    frame(vec![click(false)])
}

fn round_sessions(dir: &Path) -> Vec<SessionSummaryEntry> {
    let mut report = AiCoachSessionReport::default();
    report.session_meta.duration_sec = 60.0;
    report.session_meta.integrity_check.telemetry_shots_fired = 100;
    report.session_meta.integrity_check.official_shots_fired = 100;
    report.reaction_time_funnel_ms.micro_correction_avg=75.0;
    report.session_meta.sensitivity = Some(SensitivityMeta {
        cm_per_360: 35.0,
        ..Default::default()
    });
    report
        .flick_kinetics
        .initial_landing_classification_pct
        .on_target_initial = 75.0;
    for (i, (scene, stamp, acc)) in [
        ("Test", "2023-01-01T23:55:00Z", 10.0),
        ("Test", "2023-01-01T23:59:59Z", 20.0), // 同秒截断，无法证明在点击之后
        ("Test", "2023-01-01T23:59:59.500Z", 30.0), // 精确起点，本轮热身
        ("Test", "2023-01-02T00:00:00Z", 80.0), // 下一整秒
        ("Test", "2023-01-02T08:00:01+08:00", 100.0),
        ("Test", "", 40.0),
        ("Test", "invalid", 50.0),
        ("Test", "2099-01-01T00:00:00Z", 60.0),
        ("Other", "2023-01-02T00:00:00Z", 70.0),
        ("Old", "2023-01-01T23:55:00Z", 10.0),
    ]
    .into_iter()
    .enumerate()
    {
        report.session_meta.scenario_name = scene.into();
        report.session_meta.timestamp_utc = stamp.into();
        report.overall_summary.accuracy_pct = acc;
        fs::write(
            dir.join(format!("{i}.json")),
            serde_json::to_vec(&report).unwrap(),
        )
        .unwrap();
    }
    let mut sessions = vec![];
    crate::gui::data::scan_sessions_recursive_one_level(dir, &mut sessions);
    sessions
}

#[test]
fn s04_round_uses_recorded_starts_across_midnight_before_warmup_and_scenario_counts() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("sens-round-").unwrap();
    let mut sessions = round_sessions(dir.path());
    let start = parse_timestamp_utc_to_epoch_ms("2023-01-01T23:59:59.500Z").unwrap();
    // 模拟历史报告全在本轮复制过，且缺少时间戳的列表行已回退至新的文件时间。
    for entry in &mut sessions {
        entry.modified_epoch_secs = start / 1000 + 1;
        if parse_timestamp_utc_to_epoch_ms(&entry.timestamp_utc).is_none() {
            entry.epoch_ms = entry.modified_epoch_secs * 1000;
        }
    }
    let mut state = SensLabState::default();
    assert_eq!(state.round_started_ms, None);
    state.refresh_cache(&sessions,1,&SessionScanCache::default());
    let (runs, counts) = select_sens_runs(
        &sessions,
        &state.run_cache,
        "Test",
        Some(start..=start + 1500),
    );
    assert_eq!((counts["Test"], counts["Other"], counts["Old"]), (3, 1, 0));
    let buckets = cluster_runs_into_buckets(&runs);
    assert_eq!((runs.len(), buckets.len()), (3, 1));
    assert_eq!(buckets[0].scored_runs, 2);
    assert_eq!(buckets[0].accuracy_median_pct, 90.0);
    assert_eq!(
        select_sens_runs(&sessions, &state.run_cache, "", None)
            .0
            .len(),
        10
    );
}

#[test]
fn round_controls_filter_real_ladder_and_packet_then_restore_history() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("sens-round-ui-").unwrap();
    let sessions = round_sessions(dir.path());
    for zoom in [1.0, 1.35] {
        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);
        let mut state = SensLabState {
            scenario_filter: "Test".into(),
            profile:TacticalFlick,
            round_started_ms: parse_timestamp_utc_to_epoch_ms("2023-01-01T23:59:59.500Z"),
            ..Default::default()
        };
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(720.0, 3000.0) / zoom,
                )),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                let actions = render_sens_lab_page(
                    ctx,
                    UiLang::En,
                    dir.path(),
                    &sessions,
                    None,
                    800,
                    "cm360",
                    103.0,
                    "",
                    "",
                    "",
                    1u64, &SessionScanCache::default(),
                    &mut state,
                );
                assert!(actions.synced_profile.is_none());
            })
        };
        let copy = "Copy Packet for Web AI";
        let ladder_done = |out: &FullOutput| {
            out.shapes.iter().any(|c| {
                matches!(&c.shape, Shape::Text(t) if t.galley.text().contains("Scored 2/2 · Done"))
            })
        };
        let scoped = click_sens_control(&mut frame, copy);
        assert!(ladder_done(&scoped));
        let bounds = |prefix: &str| {
            scoped
                .shapes
                .iter()
                .find_map(|c| match &c.shape {
                    Shape::Text(t) if t.galley.text().starts_with(prefix) => {
                        Some(t.galley.rect.translate(t.pos.to_vec2()))
                    }
                    _ => None,
                })
                .unwrap()
        };
        assert!(!bounds("Show All History").intersects(bounds("This round only")));
        let md = scoped.platform_output.copied_text;
        assert!(md.contains("Test · 仅本轮实验 · 有效 3 局"));
        assert!(md.contains("| 35.00 | 2 (3) | 90.0%"));
        assert!(!md.contains("2023-01"));
        click_sens_control(&mut frame, "Show All History");
        let all = click_sens_control(&mut frame, copy)
            .platform_output
            .copied_text;
        assert!(all.contains("| 35.00 | 7 (8) |"));
        assert!(!all.contains("仅本轮实验"));
        click_sens_control(&mut frame, "Start New Round");
        let fresh = click_sens_control(&mut frame, copy);
        assert!(fresh
            .platform_output
            .copied_text
            .contains("Test · 仅本轮实验 · 有效 0 局"));
        assert!(!ladder_done(&fresh));
        click_sens_control(&mut frame, "Show All History");
        assert_eq!(
            click_sens_control(&mut frame, copy)
                .platform_output
                .copied_text,
            all
        );
        assert_eq!(state.round_started_ms, None);
        assert_eq!(state.scenario_filter, "Test");
    }
}

#[test]
fn round_button_sits_in_control_bar_and_shows_hover_tooltip() {
    for lang in [UiLang::Zh, UiLang::En] {
        for (round_started_ms, btn_label, expected_tip) in [
            (
                None,
                tr(lang, "开始本轮实验", "Start New Round"),
                tr(
                    lang,
                    "开启新一轮灵敏度对比实验",
                    "Start a fresh sensitivity test round",
                ),
            ),
            (
                Some(1_705_869_523_512),
                tr(lang, "恢复全部历史", "Show All History"),
                tr(lang, "结束本轮实验筛选", "End this round filter"),
            ),
        ] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            ctx.style_mut(|s| s.interaction.tooltip_delay = 0.0);
            let mut state = SensLabState {
                round_started_ms,
                ..Default::default()
            };
            let mut t = 0.0_f64;
            let mut frame = |events| {
                t += 0.1;
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 900.0))),
                    time: Some(t),
                    events,
                    ..Default::default()
                };
                ctx.run(input, |ctx| {
                    render_sens_lab_page(
                        ctx, lang, Path::new("."), &[], None, 1600, "Quake",
                        100.0, "", "", "", 1, &SessionScanCache::default(), &mut state,
                    );
                })
            };
            frame(vec![]);
            let out = frame(vec![]);
            let find_text = |label: &str| {
                out.shapes
                    .iter()
                    .find_map(|c| match &c.shape {
                        Shape::Text(t) if t.galley.text() == label => {
                            Some(t.galley.rect.translate(t.pos.to_vec2()))
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("未找到 {label}"))
            };
            let export_rect = find_text(tr(
                lang,
                "导出客观 AI 裁判包 (.md)",
                "Export Objective AI Packet (.md)",
            ));
            let btn_rect = find_text(btn_label);
            assert!(
                btn_rect.top() > export_rect.bottom(),
                "{lang:?} {btn_label} 应位于导出按钮下方：{btn_rect:?} vs {export_rect:?}"
            );
            frame(vec![Event::PointerMoved(btn_rect.center())]);
            let hovered = frame(vec![]);
            let tip_visible = hovered.shapes.iter().any(|c| match &c.shape {
                Shape::Text(t) => t.galley.text().contains(expected_tip),
                _ => false,
            });
            assert!(
                tip_visible,
                "{lang:?} 悬停 {btn_label} 未显示预期注释：{expected_tip}"
            );
        }
    }
}

#[test]
fn objective_export_buttons_fit_narrow_viewports() {
    for lang in [UiLang::Zh, UiLang::En] {
        for (width, scale) in [
            (1360.0, 1.0), (640.0, 1.5), (520.0, 1.35), (480.0, 1.5),
            // Physical viewport minus the navigation rail, in logical points.
            (720.0 / 1.35 - 88.0, 1.35), (960.0 / 1.35 - 88.0, 1.35),
            (480.0 / 1.35 - 88.0, 1.35),
        ] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            crate::gui::settings::apply_ui_font_scale_for_test(&ctx, scale);
            let frame = |state: &mut SensLabState| {
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 620.0))),
                    ..Default::default()
                };
                ctx.run(input, |ctx| {
                    render_sens_lab_page(
                        ctx, lang, Path::new("."), &[], None, 1600, "Quake",
                        100.0, "", "", "", 1, &SessionScanCache::default(), state,
                    );
                })
            };
            for round_started_ms in [None, Some(1_705_869_523_512)] {
                let mut state = SensLabState { round_started_ms, ..Default::default() };
                frame(&mut state);
                let out = frame(&mut state);
                let mut previous = None;
                for label in [
                    tr(lang, "导出客观 AI 裁判包 (.md)", "Export Objective AI Packet (.md)"),
                    tr(lang, "复制客观包给网页 AI", "Copy Packet for Web AI"),
                ] {
                    let bounds = out.shapes.iter().find_map(|s| match &s.shape {
                        Shape::Text(t) if t.galley.text() == label => {
                            let text = t.galley.mesh_bounds.translate(t.pos.to_vec2());
                            assert!(s.clip_rect.expand(1.).contains_rect(text),
                                "{label} {width}pt {scale}x: {text:?} vs {:?}", s.clip_rect);
                            Some(text)
                        }
                        _ => None,
                    }).unwrap_or_else(|| panic!("{lang:?} {width}pt {scale}x 缺少 {label}"));
                    let button = out.shapes.iter().find_map(|s| match &s.shape {
                        Shape::Rect(r) if r.rect.height() >= 30. && r.rect.height() < 75.
                            && r.rect.contains_rect(bounds) => {
                            assert!(s.clip_rect.expand(1.).contains_rect(r.rect), "{label}: {r:?}");
                            Some(r.rect)
                        }
                        _ => None,
                    }).unwrap_or_else(|| panic!("{label}: {bounds:?} 不在按钮内"));
                    assert!(previous.is_none_or(|r: Rect| !r.intersects(button)));
                    previous = Some(button);
                }
            }
        }
    }
}

#[test]
fn use_live_fills_the_calculator_without_writing_a_manual_override() {
    let live = SensitivityMeta {
        dpi: 1600,
        horizontal_sens: 35.5,
        sens_scale: "cm360".into(),
        cm_per_360: 35.5,
        source: "auto_weaponsettings_ini".into(),
        ..Default::default()
    };
    for zoom in [1.0, 1.35] {
        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);
        let mut state = SensLabState {
            initialized_from_settings: true,
            ..Default::default()
        };
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 850.0) / zoom)),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                let actions = render_sens_lab_page(
                    ctx, UiLang::En, Path::new("."), &[], Some(&live), live.dpi, "cm360",
                    90.25, "", "", "", 1, &SessionScanCache::default(), &mut state,
                );
                assert!(actions.synced_profile.is_none());
            })
        };
        click_sens_control(&mut frame, "Use Live");
        assert_eq!(state.base_cm, 35.5);
        assert_eq!(state.effective_fov(), 90.25);
    }
}

#[test]
fn sens_lab_calculator_roundtrips_without_drift_and_keeps_cm_on_dpi_and_fov_changes() {
    let mut st = SensLabState {
        dpi_text: "800".into(),
        scale: SensScale::Valorant,
        in_game_sens_text: "0.35".into(),
        ..Default::default()
    };
    let sync1 = st.on_in_game_sens_text_changed(800).unwrap();
    let expected_cm = to_cm_per_360_with_fov(SensScale::Valorant, 0.35, 800.0, 103.0).unwrap();
    assert!((st.base_cm - expected_cm).abs() < 1e-6);
    assert!((sync1.base_cm - expected_cm).abs() < 1e-6);

    // 连续跨 7 款游戏（含仿射 BF6 与 FOV Splitgate）切换再切回 Valorant，base_cm 零漂移
    for sc in [
        SensScale::CounterStrike,
        SensScale::Overwatch,
        SensScale::Strinova,
        SensScale::Battlefield6,
        SensScale::Splitgate,
        SensScale::TheFinals,
        SensScale::Valorant,
    ] {
        let sync = st.on_scale_changed(sc, 800).unwrap();
        assert!((sync.base_cm - expected_cm).abs() < 1e-6);
    }
    let back_val: f64 = st.in_game_sens_text.parse().unwrap();
    assert!((back_val - 0.35).abs() < 1e-4, "back_val={back_val}");

    // 改 DPI 800 -> 1600：保持 base_cm 不变，游戏内灵敏度精确减半
    st.dpi_text = "1600".into();
    let dpi_sync = st.on_dpi_text_changed().unwrap();
    assert!((dpi_sync.base_cm - expected_cm).abs() < 1e-6);
    let half_val: f64 = st.in_game_sens_text.parse().unwrap();
    assert!((half_val - 0.175).abs() < 1e-4, "half_val={half_val}");

    // 切到 GTA 5（@1600 DPI 最慢约 17.42cm），46.65cm 超出范围：诚实警告且不破坏 base_cm
    let gta_sync = st.on_scale_changed(SensScale::Gta5, 1600).unwrap();
    assert!(gta_sync.horizontal_sens.is_none());
    assert!(st.conversion_warning.is_some());
    assert!((st.base_cm - expected_cm).abs() < 1e-6);
    // 切回 Valorant 立即恢复
    let rec_sync = st.on_scale_changed(SensScale::Valorant, 1600).unwrap();
    assert!(st.conversion_warning.is_none());
    assert!(rec_sync.horizontal_sens.is_some());

    // PUBG 改 FOV (90 -> 103)：保持 base_cm 不变，游戏内灵敏度同步更新
    st.on_scale_changed(SensScale::Pubg, 1600);
    let pubg_90: f64 = st.in_game_sens_text.parse().unwrap();
    st.fov_text = "103".into();
    let fov_sync = st.on_fov_text_changed(1600).unwrap();
    assert!((fov_sync.base_cm - expected_cm).abs() < 1e-6);
    let pubg_103: f64 = st.in_game_sens_text.parse().unwrap();
    assert!(pubg_103 < pubg_90, "增大 FOV 应降低 PUBG 灵敏度滑块以维持同 cm/360°");
}

#[test]
fn top_config_bar_has_no_overlap_or_clipping_across_widths() {
    let live = SensitivityMeta {
        dpi: 800,
        horizontal_sens: 35.0,
        sens_scale: "Pubg".into(),
        cm_per_360: 42.5,
        ..Default::default()
    };
    // 场景名来自用户的训练记录，不能用默认短选项代替长名称边界。
    let long_scenario = "VT Smoothbot Advanced Tracking - ".repeat(8);
    let widths = [480.0, 560.0, 640.0, 760.0, 840.0, 900.0, 1020.0, 1123.0, 1200.0, 1378.0];
    for lang in [UiLang::Zh, UiLang::En] {
        for scale in [1.0_f32, 1.35_f32] {
            for &width in &widths {
                let ctx = egui::Context::default();
                crate::gui::theme::configure_visuals_and_fonts(&ctx);
                let _ = ctx.run(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 900.0))),
                        ..Default::default()
                    },
                    |_| {},
                );
                let applied = crate::gui::settings::apply_ui_font_scale_for_test(&ctx, scale);
                let points = vec2(width, 900.0) / applied;
                let mut state = SensLabState {
                    scenario_filter: long_scenario.clone(),
                    scale: SensScale::Pubg,
                    dpi_text: "800".into(),
                    fov_text: "103".into(),
                    in_game_sens_text: "35".into(),
                    base_cm_text: "42.5".into(),
                    base_cm: 42.5,
                    ..Default::default()
                };
                let mut run = || {
                    ctx.run(
                        RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, points)),
                            ..Default::default()
                        },
                        |ctx| {
                            render_sens_lab_page(
                                ctx,
                                lang,
                                Path::new("."),
                                &[],
                                Some(&live),
                                800,
                                "Pubg",
                                42.5,
                                "",
                                "",
                                "",
                                1u64, &SessionScanCache::default(),
                                &mut state,
                            );
                        },
                    )
                };
                let _ = run();
                let out = run();

                // 只检查顶部配置区域内的文字（以「游戏侧重 / Profile」到「样本范围 / Sample Scope」附近为止）
                let anchor_top = out.shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text().contains(tr(lang, "游戏侧重", "Profile:")) => {
                        Some(t.pos.y - 8.0)
                    }
                    _ => None,
                }).unwrap_or(0.0);
                let anchor_bottom = out.shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text().contains(tr(lang, "样本范围", "Sample Scope:")) => {
                        Some(t.pos.y + 40.0)
                    }
                    _ => None,
                }).unwrap_or(anchor_top + 220.0);

                let rects: Vec<(String, Rect, Rect)> = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        Shape::Text(t) => {
                            let r = t.galley.rect.translate(t.pos.to_vec2());
                            if r.top() >= anchor_top && r.bottom() <= anchor_bottom && !t.galley.text().trim().is_empty() {
                                Some((t.galley.text().to_string(), r, s.clip_rect))
                            } else {
                                None
                            }
                        }
                        _ => None,
                    })
                    .collect();

                for label in [
                    tr(lang, "游戏侧重:", "Profile:"),
                    tr(lang, "换算比例:", "Scale:"),
                    tr(lang, "游戏内灵敏度:", "In-Game Sens:"),
                    "DPI:",
                    tr(lang, "基准 cm/360°:", "Base cm/360°:"),
                    tr(lang, "分析场景:", "Scenario:"),
                    long_scenario.as_str(),
                ] {
                    let hit = rects.iter().find(|(txt, _, _)| txt == label);
                    let (_, r, clip) = hit.unwrap_or_else(|| {
                        panic!("missing label {label} at lang={lang:?} width={width} scale={scale}")
                    });
                    assert!(
                        r.right() <= points.x + 2.0 && clip.expand(1.5).contains_rect(*r),
                        "clipped/overflowed label {label:?} at lang={lang:?} width={width} scale={scale}: rect={r:?}, clip={clip:?}, viewport={points:?}"
                    );
                }

                assert!(
                    out.shapes.iter().any(|s| matches!(
                        &s.shape,
                        Shape::Text(t) if t.galley.text() == long_scenario && t.galley.elided
                    )),
                    "long scenario name should use ellipsis at lang={lang:?} width={width} scale={scale}"
                );

                for i in 0..rects.len() {
                    for j in (i + 1)..rects.len() {
                        let (ta, ra, _) = &rects[i];
                        let (tb, rb, _) = &rects[j];
                        let inter = ra.intersect(*rb);
                        if inter.width() > 1.5 && inter.height() > 1.5 {
                            panic!(
                                "text overlap at lang={lang:?} width={width} scale={scale}: {ta:?} {ra:?} vs {tb:?} {rb:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}

// W2-2b · run-level regression matrix. All samples are synthetic and kept in memory.
fn settings(cms:&[f64])->Vec<CachedSensRun>{
    cms.iter().enumerate().map(|(i,&cm)|{
        let mut r=mk_cached_run(12.0,10.0,0.02,1.0,false);
        r.cm_per_360=Some(cm);
        r.epoch_ms+=i as u64;
        r
    }).collect()
}

#[test]
fn w6_small_samples_and_flat_large_history_never_suggest_a_valley() {
    let runs = settings(&[40.; 2]);
    for n in 0..=2 {
        let e = experiment(&runs[..n], None);
        let m = estimate(&e, TacticalFlick, 40.);
        assert_abstained(&m);
        assert_eq!(m.progress, vec![(n, n.saturating_sub(1))]);
        assert_eq!(m.next_probe_cm, None);
    }
    let steps = [32., 36., 40., 44., 48.];
    let runs = settings(&steps.repeat(2001));
    let exp = experiment(&runs, None);
    let m = estimate(&exp, TacticalFlick, 40.);
    assert_eq!(m.evidence.scored_runs, 10_000);
    assert_eq!(m.evidence.status, Status::Explore);
    assert_abstained(&m);
    assert!(m.next_probe_cm.is_none());
    let d = diagnosis::describe(&m, &exp.buckets, 40.);
    assert_eq!(d.level, SilentSensVerdictLevel::InsufficientData);
    assert_eq!(d.action_zh, m.reason.0);
}

#[test]
fn w6_missing_gain_cannot_be_displayed_as_measured_zero() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("sens-missing-").unwrap();
    let entry = &round_sessions(dir.path())[0];
    let mut report: AiCoachSessionReport = serde_json::from_slice(&fs::read(&entry.path).unwrap()).unwrap();
    report.tracking_analysis.applicable = true;
    for (gain, quartiles) in [
        (f32::NAN, None), (f32::INFINITY, None), (0., Some([0., f32::NAN])),
    ] {
        report.tracking_analysis.velocity_gain_mean = gain;
        report.tracking_analysis.velocity_gain_p25_p75 = quartiles;
        let run = extract_sens_run_from_report(entry, &report).unwrap();
        let exp = Experiment::new(&[&run; 3], None);
        let b = &exp.buckets[0];
        assert_eq!(b.tracking_gain_runs, 0);
        assert!(b.tracking_summary().starts_with("— /"));
        let m = estimate(&exp, PureTracking, b.cm_per_360);
        assert_abstained(&m);
        assert_eq!(m.next_probe_cm, None);
    }
}

#[test]
fn w6_tied_or_invalid_sectors_have_no_unique_weakest_direction() {
    let mut run = CachedSensRun {
        octant_counts: [20; 8], octant_hits: [10.; 8], ..Default::default()
    };
    assert!(summarize_weakest_octant(&[&run]).is_empty());
    run.octant_hits = [5., 5., 10., 10., 10., 10., 10., 10.];
    assert!(summarize_weakest_octant(&[&run]).is_empty());
    run.octant_hits = [f32::NAN; 8];
    run.octant_hits[0] = 5.;
    assert!(summarize_weakest_octant(&[&run]).is_empty());
}

#[test]
fn w6_nonfinite_physical_values_do_not_match_or_confirm() {
    for bad in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        assert!(!experiment::within(40., bad));
        assert_eq!(experiment::nearest(bad, &[40.]), None);
        let mut runs = convex(6);
        let s = runs[0].calibration.as_mut().unwrap();
        s.empirical_cm_per_360 = s.cm_per_360;
        s.empirical_yaw_r2 = bad as f32;
        let m = formal(&runs);
        assert_abstained(&m);
        assert!(m.reason.0.contains("校准") && m.next_probe_cm.is_none() && !m.allow_practice);
    }
}

#[test]
fn s01_inclusive_boundary_and_nearest_fixed_target(){
    assert!(experiment::within(f64::from(10.35_f32), 10.0));
    assert!(!experiment::within(f64::from(10.35_f32.next_up()), 10.0));
    let runs=settings(&[40.0,40.35,40.0]);
    let e=experiment(&runs,None);
    assert_eq!(e.buckets.len(),1);
    assert_eq!(e.buckets[0].scored_runs,2);
    let e=experiment(&settings(&[39.65,40.25,40.35,40.5]),Some(&[40.5,40.0]));
    assert_eq!(e.buckets.iter().map(|b|b.total_runs).collect::<Vec<_>>(),[2,2]);
}

#[test]
fn s02_no_chaining_or_duplicate_membership(){
    let runs=settings(&[40.0,40.350001,40.66,40.9,41.0,41.33]);
    let e=experiment(&runs,None);
    assert_eq!(e.buckets[0].total_runs,1);
    assert!(e.buckets.len()>=3);
    assert_eq!(e.buckets.iter().map(|b|b.total_runs).sum::<usize>(),runs.len());
    assert_eq!(e.buckets[1].cm_per_360,(40.350001+40.66)/2.0);
    let mut rev=runs.clone();
    rev.reverse();
    assert_eq!(serde_json::to_vec(&e.buckets).unwrap(),serde_json::to_vec(&experiment(&rev,None).buckets).unwrap());
}

#[test]
fn s03_warmups_are_not_scored_even_after_switching_back(){
    let e=experiment(&settings(&[30.0,40.0,50.0,40.0]),Some(&[]));
    assert!(e.buckets.iter().all(|b|b.scored_runs==0 && b.clicking_runs==0));
    let m=estimate(&e,TacticalFlick,40.0);
    assert_abstained(&m);
    assert_eq!(m.evidence.eligible_buckets,0);
    assert!(m.next_probe_cm.is_none());
}

// S04 is covered by round_uses_recorded_starts_across_midnight_before_warmup_and_scenario_counts.
#[test]
fn s05_changed_run_excluded_before_assignment(){
    let mut runs=settings(&[35.0,35.0,36.0]);
    runs[2].mid_run_changed=true;
    runs[2].accel_suspected=true;
    let e=experiment(&runs,None);
    assert_eq!((e.runs.len(),e.buckets.len(),e.calibration),(2,1,false));
}

#[test]
fn s06_acceleration_unreliable_empirical_or_conflict_stops_fitting(){
    for kind in 0..3{
        let mut runs=convex(6);
        let r=&mut runs[0]; // Even a warmup is a calibration warning.
        let s=r.calibration.as_mut().unwrap();
        match kind{
            0=>r.accel_suspected=true,
            1=>{s.empirical_cm_per_360=48.0;s.empirical_yaw_r2=0.99;}
            _=>{s.cm_per_360=0.0;s.empirical_cm_per_360=40.0;s.empirical_yaw_r2=0.93;}
        }
        let m=formal(&runs);
        assert_abstained(&m);
        assert!(m.reason.0.contains("校准") && m.next_probe_cm.is_none());
    }
    let mut runs=convex(6);
    runs[2].fov=90.0;
    assert_abstained(&formal(&runs));
    let mut runs=convex(6);
    runs[2].has_recorded_start=false;
    assert_eq!(formal(&runs).evidence.status,Status::Candidate);
}

#[test]
fn s07_s08_s09_angle_edges_and_beam_exclusion(){
    let dir=crate::temp_util::StagingTempDir::with_prefix("sens-angles-").unwrap();
    let entries=round_sessions(dir.path());
    let mut rep:AiCoachSessionReport=serde_json::from_str(&fs::read_to_string(&entries[0].path).unwrap()).unwrap();
    rep.shot_events = [
        (0.25, 1.0), (f32::NAN, 1.0), (3.0, 0.8), (18.0, 1.2),
        (18.01, 1.4), (0.5, 0.1), (0.6, 3.1),
    ].map(|(flick_angle_deg, landing_ratio)| crate::types::ShotEventRecord {
        flick_angle_deg, landing_ratio, ..Default::default()
    }).to_vec();
    let r = extract_sens_run_from_report(&entries[0], &rep).unwrap();
    assert_eq!(r.events, [0, 2, 1]);
    assert!(r.gain_micro_under_3deg.is_none());
    assert!((r.gain_wrist_3_to_18deg.unwrap() - 1.0).abs() < 1e-6);
    rep.is_beam_tracking_session = true;
    let beam = extract_sens_run_from_report(&entries[0], &rep).unwrap();
    assert!(!beam.has_click_data());
    assert_eq!(beam.events, [0; 3]);
    assert!(beam.gain_arm_over_18deg.is_none() && beam.gain_wrist_3_to_18deg.is_none());
}

#[test]
fn s10_common_mask_drops_reversals_and_requires_on_target() {
    let mut runs = convex(6);
    for r in &mut runs {
        r.is_beam_tracking = true;
        r.tracking_applicable = true;
        r.tracking_gain_mean = Some(1.0);
        r.tracking_rmse_deg = 3.5 * (r.tremor_8_25hz_ratio / 0.12);
        r.tot = Some(80.0);
        if r.cm_per_360 == Some(40.0) {
            r.tracking_reversal_ms = 0.0;
        }
    }
    let fit = |rs: &[CachedSensRun]| estimate(&experiment(rs, Some(&fixture_plan())), PureTracking, 40.0);
    let m = fit(&runs);
    assert_eq!(m.evidence.status, Status::Confirmed, "{m:?}");
    for r in &mut runs {
        r.tracking_reversal_ms = 0.0;
    }
    let all_missing = fit(&runs);
    assert_eq!(m.evidence.mask, all_missing.evidence.mask);
    assert_eq!(m.hero.optimal_cm, all_missing.hero.optimal_cm);
    for r in &mut runs {
        r.tot = None;
    }
    assert_abstained(&fit(&runs));
}

#[test]
fn s11_hybrid_requires_both_modalities() {
    let mut runs = convex(6);
    let m = estimate(&experiment(&runs, Some(&fixture_plan())), HybridArena, 40.0);
    assert_abstained(&m);
    assert_eq!(m.evidence.eligible_buckets, 0);
    assert_eq!(m.progress[0].1, 0);
    for r in &mut runs {
        r.tracking_applicable = true;
        r.tracking_gain_mean = Some(1.0);
        r.tot = Some(75.0);
    }
    assert!(estimate(&experiment(&runs, Some(&fixture_plan())), HybridArena, 40.0).hero.has_sweet_spot);
}

#[test]
fn s12_three_steps_two_runs_candidate_only() {
    let m = formal(&convex(1)[..9]);
    assert_eq!((m.evidence.status, m.evidence.scored_runs), (Status::Candidate, 6));
    assert_eq!(m.next_probe_cm, Some(40.0));
    assert_abstained(&m);
}

#[test]
fn s13_log_quadratic_recovers_40_with_paired_bootstrap() {
    let runs = convex(7);
    let m = formal(&runs);
    assert_eq!(m.evidence.status, Status::Confirmed, "{m:?}");
    assert!((m.hero.optimal_cm.unwrap() - 40.0).abs() < 1e-8);
    assert_eq!(m.evidence.effective_blocks, 5);
    assert_eq!(m.evidence.scored_runs, 50);
    assert_eq!(m.evidence.valid_fit_ratio, 1.0);
    assert_eq!(m.evidence.neighborhood_ratio, 1.0);
    let (lo, hi) = m.evidence.confidence_interval_cm.unwrap();
    assert!((hi - lo).abs() < 1e-7);
    assert_ne!(m.hero.recommended_band_cm, m.evidence.confidence_interval_cm);
    assert_eq!(formal(&runs).evidence.confidence_interval_cm, Some((lo, hi)));
    assert_abstained(&formal(&runs[..45]));
    assert_abstained(&estimate(&experiment(&runs, None), TacticalFlick, 40.0));
}

#[test]
fn s14_monotone_flat_double_and_edge_valleys_abstain() {
    for loss in [
        [1., 2., 3., 4., 5.], [1.; 5], [4., 2., 3., 1., 3.],
        [1., 4., 3., 2., 3.], [4., 2., 2., 3., 4.],
    ] {
        let pts = loss.iter().enumerate()
            .map(|(i, &y)| robust_fit::Point::new(32.0 + i as f64 * 4.0, &[y], 6).unwrap())
            .collect::<Vec<_>>();
        assert!(robust_fit::fit(&pts, 40.0).is_none());
    }
}

#[test]
fn s15_pb_cannot_rank_steps_and_repeated_decline_only_vetoes() {
    let mut runs = convex(6);
    let before = formal(&runs);
    runs[4].official_score *= 100.0;
    let after = formal(&runs);
    assert!(before.hero.has_sweet_spot);
    assert_eq!(before.hero.optimal_cm, after.hero.optimal_cm);
    assert_eq!(before.curve.unwrap().measured, after.curve.unwrap().measured);
    for r in &mut runs {
        r.official_score = if r.cm_per_360 == Some(40.0) { -5.0 } else { 0.0 };
    }
    let m = estimate(&experiment(&runs, Some(&fixture_plan())), TacticalFlick, 40.0 * 0.1_f64.exp());
    assert_abstained(&m);
    assert!(m.reason.0.contains("官方"));
}

#[test]
fn s16_extreme_run_and_independent_confirmation() {
    let mut runs = convex(7);
    runs[1].micro_corr_ms = 1e8;
    let short = formal(&runs[..60]);
    assert_abstained(&short);
    assert!(short.evidence.valid_fit_ratio < 0.85);
    let m = formal(&runs);
    assert!(m.hero.has_sweet_spot);
    assert!(m.evidence.leave_one_out_shift_pct.unwrap() <= 5.0);
    assert!((m.hero.optimal_cm.unwrap() - 40.0).abs() < 1e-6);
    for r in &mut runs[90..] {
        r.micro_corr_ms = if r.cm_per_360 == Some(40.0) { 10000.0 } else { 5.0 };
    }
    let failed = formal(&runs);
    assert_abstained(&failed);
    assert!(failed.reason.0.contains("确认组"));
}

#[test]
fn s17_repeated_angle_disagreement_uses_minimum_denominators() {
    let mut runs = convex(6);
    for r in &mut runs {
        r.events = [0, 5, 3];
        r.gain_arm_over_18deg = Some(0.86);
        r.gain_wrist_3_to_18deg = Some(1.14);
    }
    let m = formal(&runs);
    assert_abstained(&m);
    assert!(m.reason.0.contains("手腕") && m.reason.0.contains("手臂"));
    for r in &mut runs {
        r.events = [0, 1, 1];
    }
    assert!(formal(&runs).hero.has_sweet_spot);
}

#[test]
fn s18_wide_paired_bootstrap_interval_blocks_precision() {
    let mut runs = convex(6);
    for (block, shift) in runs.as_chunks_mut::<15>().0.iter_mut().zip([-0.08, -0.08, 0.0, 0.08, 0.08, 0.0]) {
        for r in block {
            let y = 0.2 + 8.0 * ((r.cm_per_360.unwrap() / 40.0).ln() - shift).powi(2);
            r.overshoot_pct = 50.0 * y;
            r.undershoot_pct = 50.0 * y;
            r.micro_corr_ms = 150.0 * y;
            r.tremor_8_25hz_ratio = 0.12 * y;
            r.click_drift_norm = 0.15 * y;
        }
    }
    let m = formal(&runs);
    let (lo, hi) = m.evidence.confidence_interval_cm.expect("bootstrap interval");
    assert!((hi - lo) / 40.0 > 0.12);
    assert_abstained(&m);
    let mut e = SensEstimateEvidence {
        confidence_interval_cm: Some((lo, hi)),
        valid_fit_ratio: 1.0,
        neighborhood_ratio: 1.0,
        ..Default::default()
    };
    assert!(!confidence::stable_interval(&e, 40.0));
    e.confidence_interval_cm = Some((39.0, 41.0));
    assert!(confidence::stable_interval(&e, 40.0));
    e.valid_fit_ratio = 0.849;
    assert!(!confidence::stable_interval(&e, 40.0));
}

#[test]
fn s19_hero_chart_and_silent_card_agree_for_every_status() {
    for (n, status, level) in [
        (3, Status::Explore, SilentSensVerdictLevel::InsufficientData),
        (9, Status::Candidate, SilentSensVerdictLevel::Candidate),
        (90, Status::Confirmed, SilentSensVerdictLevel::Confirmed),
    ] {
        let e = experiment(&convex(6)[..n], Some(&fixture_plan()));
        let m = estimate(&e, TacticalFlick, 40.0);
        let d = diagnosis::describe(&m, &e.buckets, 40.0);
        assert_eq!((m.evidence.status, d.level), (status, level));
        assert_eq!(d.action_zh, m.reason.0);
        assert_eq!(m.curve.is_some(), m.hero.has_sweet_spot);
        assert_eq!(m.hero.optimal_cm.is_some(), status == Status::Confirmed);
        assert_eq!(m.next_probe_cm.is_some(), status == Status::Candidate);
        let current = e.buckets.iter().find(|b| b.cm_per_360 == 40.0).unwrap();
        assert_eq!(m.progress[0].1, current.scored_runs);
    }
}

#[test]
fn s20_zero_roundtrip_after_dpi_and_fov_change() {
    let mut s = SensLabState {
        scale: SensScale::Pubg,
        dpi_text: "400".into(),
        in_game_sens_text: "0".into(),
        fov_text: "90.25".into(),
        ..Default::default()
    };
    let base = s.on_in_game_sens_text_changed(400).unwrap().base_cm;
    for (dpi, fov) in [(800, 103.0), (400, 90.25)] {
        s.dpi_text = dpi.to_string();
        s.on_dpi_text_changed().unwrap();
        s.fov_text = fov.to_string();
        s.on_fov_text_changed(dpi).unwrap();
        assert_eq!(s.base_cm, base);
    }
    assert_eq!(s.in_game_sens_text.parse::<f64>().unwrap(), 0.0);
}

#[test]
fn e06_e10_clipboard_is_the_exact_objective_packet_for_any_provider() {
    let exp = experiment(&convex(6), Some(&fixture_plan()));
    let before = serde_json::to_vec(&exp.buckets).unwrap();
    let hw = HardwareContextExport { current_cm_per_360: 40.0, ..Default::default() };
    let export = |provider: fn(&Experiment) -> SensRecommendation| {
        let model = provider(&exp);
        let markdown = build_objective_ai_sensitivity_packet(&hw, &exp.buckets);
        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);
        let mut feedback = None;
        let copied = click_sens_control(&mut |events| {
            ctx.run(RawInput { events, ..Default::default() }, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    export_controls::render_export_buttons(
                        ui, ctx, UiLang::En, Path::new("."), &hw, &exp.buckets, &mut feedback,
                    );
                });
            })
        }, "Copy Packet for Web AI").platform_output.copied_text;
        assert_eq!(markdown, copied);
        assert!(copied.contains("官方分中位") && copied.contains("跟枪 Gain") && copied.contains("cm/360°"));
        let lower = copied.to_lowercase();
        for key in [
            "kinematic_loss", "quad_a", "quad_b", "quad_c", "optimal_cm", "sweet_spot",
            "recommended_band", "confidence_interval", "next_probe", "pivot_fault",
            "sens_recommendation", "损失", "拟合", "甜点", "最佳", "推荐",
        ] {
            assert!(!lower.contains(key), "{key}");
        }
        assert_eq!(before, serde_json::to_vec(&exp.buckets).unwrap());
        (model.hero.has_sweet_spot, copied)
    };
    let (real, a) = export(|e| estimate(e, TacticalFlick, 40.0));
    let (mock, b) = export(|_| SensRecommendation { next_probe_cm: Some(123.456), ..Default::default() });
    assert!(real && !mock);
    assert_eq!(a, b);
    assert!(!b.contains("123.456"));
}

#[test]
fn cached_selection_expires_when_recorded_starts_cross_the_clock() {
    let starts = [300, 100, 200, 400];
    assert_eq!(cache::selection_window(200, starts.into_iter()), 200..300);
    assert_eq!(cache::selection_window(199, starts.into_iter()), 100..200);
    assert_eq!(cache::selection_window(300, starts.into_iter()), 300..400);
}

#[test]
fn cache_generation_invalidates_content_even_with_identical_list_timestamp() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("sens-version-").unwrap();
    let mut entries = round_sessions(dir.path());
    let mut state = SensLabState::default();
    let mut scan = SessionScanCache::default();
    scan.refresh(dir.path(), dir.path(), &mut entries);
    let path = entries[0].path.clone();
    let secs = entries[0].modified_epoch_secs;
    state.refresh_cache(&entries, 1, &scan);
    let mut report: AiCoachSessionReport = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    report.reaction_time_funnel_ms.micro_correction_avg = 125.0;
    fs::write(&path, serde_json::to_vec(&report).unwrap()).unwrap();
    scan.refresh(dir.path(), dir.path(), &mut entries);
    entries.iter_mut().find(|e| e.path == path).unwrap().modified_epoch_secs = secs;
    state.refresh_cache(&entries, 2, &scan);
    assert_eq!(state.run_cache[&path].1.as_ref().unwrap().micro_corr_ms, 125.0);
}

/// Compare planned progress and confirmation using the actual five guide settings.
pub(super) fn guided_evidence(passes: usize, rotate: bool, setting_signal: bool, time_slope: f64) -> (Vec<CachedSensRun>, [f64;5]) {
    let targets = [0.0, -0.08, 0.08, -0.16, 0.16].map(|v| 40.0 / (1.0 + v));
    let mut runs = Vec::new();
    for pass in 0..passes {
        for pos in 0..5 {
            let j = if rotate {(pos+pass)%5} else {pos};
            let cm = targets[j];
            let y = 0.20 + time_slope * pos as f64 + if setting_signal { 8.0 * (cm/40.0_f64).ln().powi(2) } else { 0.0 };
            for _ in 0..3 {
                let mut r=mk_cached_run(50.0*y,50.0*y,0.12*y,1.0,false);
                r.scenario_hash="map".into();
                r.click_drift_norm=0.15*y;
                r.micro_corr_ms=150.0*y;
                r.cm_per_360=Some(cm);
                r.has_recorded_start=true;
                r.epoch_ms+=60000*runs.len() as u64;
                r.fov=103.0;
                r.calibration=Some(SensitivityMeta{cm_per_360:cm as f32,dpi:800,sens_scale:"cm360".into(),..Default::default()});
                runs.push(r);
            }
        }
    }
    (runs, targets)
}

#[test]
fn fixed_order_is_not_confirmation_and_balancing_rejects_time_only_valley() {
    let (runs, plan) = guided_evidence(7, false, false, 0.07);
    let m = estimate(&experiment(&runs,Some(&plan)),TacticalFlick,40.0);
    assert_eq!(m.evidence.status, Status::Candidate);
    assert_abstained(&m);
    let (runs, plan) = guided_evidence(6, true, false, 0.07);
    assert_abstained(&estimate(&experiment(&runs,Some(&plan)),TacticalFlick,40.0));
    let (runs, plan) = guided_evidence(6, true, true, 0.001);
    let m = estimate(&experiment(&runs,Some(&plan)),TacticalFlick,40.0);
    assert_eq!(m.evidence.status, Status::Confirmed, "{m:?}");
    assert!((m.hero.optimal_cm.unwrap()-40.0).abs()<0.1);
    let m = estimate(&experiment(&runs[..45],Some(&plan)),TacticalFlick,40.0);
    assert_eq!(m.evidence.status, Status::Candidate);
    assert_eq!(m.evidence.effective_blocks, 3);
    assert_abstained(&m);
}

#[test]
fn only_planned_steps_contribute_to_confirmation_and_stray_tail_cannot_erase_passes() {
    let (mut runs, plan) = guided_evidence(6, true, true, 0.0);
    let e = experiment(&runs,Some(&plan));
    let before = estimate(&e,TacticalFlick,40.0);
    assert_eq!(before.evidence.status,Status::Confirmed,"{before:?}");
    let mut stray = runs.last().unwrap().clone();
    stray.epoch_ms += 60000;
    stray.cm_per_360 = Some(60.0);
    stray.calibration.as_mut().unwrap().cm_per_360=60.0;
    runs.push(stray);
    let after = estimate(&experiment(&runs,Some(&plan)),TacticalFlick,40.0);
    assert_eq!(after.hero.optimal_cm,before.hero.optimal_cm);
    assert_eq!(after.evidence.confidence_interval_cm,before.evidence.confidence_interval_cm);
    assert_eq!(after.evidence.effective_blocks,before.evidence.effective_blocks);

    // Four unplanned settings are substitutes, never completed guide steps.
    let (mut runs, plan) = guided_evidence(6,true,true,0.0);
    for r in &mut runs {
        let i = plan.iter().position(|&v|r.cm_per_360==Some(v)).unwrap();
        let cm = [40.0,44.5,36.0,51.0,31.0][i];
        r.cm_per_360=Some(cm);
        r.calibration.as_mut().unwrap().cm_per_360=cm as f32;
    }
    let e=experiment(&runs,Some(&plan));
    let pending=SensRecommendation::pending(&e,&plan,TacticalFlick);
    let m=confidence::estimate(&e,TacticalFlick,40.0,pending,&AtomicBool::new(false));
    assert_eq!(&m.progress[1..], &[(0,0);4]);
    assert_abstained(&m);
}
