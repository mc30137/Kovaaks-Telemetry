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

#[test]
fn test_quadratic_fitter_gate_and_minimum() {
    // 门禁校验：< 3 档梯度绝不可返回 FittedSweetSpot
    let two_buckets = vec![
        mk_bucket(30.0, 26.0, 12.0, 110.0, 0.06, 1.09),
        mk_bucket(38.0, 10.0, 25.0, 115.0, 0.03, 0.92),
    ];
    match fit_sensitivity_curve(&two_buckets, TargetGameProfile::HybridArena) {
        SensFitVerdict::ProbeOnly { bucket_count, .. } => {
            assert_eq!(bucket_count, 2);
        }
        SensFitVerdict::FittedSweetSpot { .. } => {
            panic!("少于 3 个灵敏度档位时必须被门禁拦截，不能输出 FittedSweetSpot");
        }
    }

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

    match fit_sensitivity_curve(&five_buckets, TargetGameProfile::HybridArena) {
        SensFitVerdict::FittedSweetSpot {
            optimal_cm_per_360,
            quad_a,
            ..
        } => {
            assert!(quad_a > 0.0, "对称 U 型分布应拟合出凸抛物线");
            assert!(
                (33.5..=34.5).contains(&optimal_cm_per_360),
                "拟合谷底应落在 [33.5, 34.5]，实际为 {:.3}",
                optimal_cm_per_360
            );
        }
        SensFitVerdict::ProbeOnly { .. } => {
            panic!("5 档有效梯度应成功拟合 FittedSweetSpot");
        }
    }
}

#[test]
fn fit_requires_a_single_observed_valley_and_profile_evidence() {
    let steps = |errors: [f64; 5]| {
        [30.60, 32.87, 35.50, 38.59, 42.26]
            .into_iter()
            .zip(errors)
            .map(|(cm, over)| SensBucketMetrics {
                cm_per_360: cm,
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
        let verdict = fit_sensitivity_curve(&steps(errors), profile);
        assert!(matches!(verdict, SensFitVerdict::ProbeOnly { .. }), "{verdict:?}");
    }
    let mut u = steps([42.0, 23.0, 14.0, 23.0, 42.0]);
    u.reverse(); // 不能依赖调用方的档位排序
    let SensFitVerdict::FittedSweetSpot {
        optimal_cm_per_360, band_min_cm, band_max_cm, ..
    } = fit_sensitivity_curve(&u, profile) else {
        panic!("有实测支持的单谷曲线应允许插值");
    };
    assert_eq!((band_min_cm, band_max_cm), (32.87, 38.59));
    assert!(band_min_cm < optimal_cm_per_360 && optimal_cm_per_360 < band_max_cm);
    assert!(matches!(
        fit_sensitivity_curve(&u, TargetGameProfile::PureTracking),
        SensFitVerdict::ProbeOnly { .. }
    ));
    // 一档偶然试用不应毁掉其他四档已经完成的实验，也不应虚增展示的样本量。
    u[0].clicking_runs = 1;
    assert!(matches!(
        fit_sensitivity_curve(&u, profile),
        SensFitVerdict::FittedSweetSpot { fitted_buckets: 4, scored_runs: 8, .. }
    ));
    assert!(matches!(fit_sensitivity_curve(&u[..3], profile), SensFitVerdict::ProbeOnly { .. }));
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
    assert!(matches!(fit_sensitivity_curve(&buckets, profile), SensFitVerdict::ProbeOnly { .. }));
    buckets[1].tracking_reversal_ms = 150.0;
    assert!(matches!(fit_sensitivity_curve(&buckets, profile), SensFitVerdict::FittedSweetSpot { .. }));
    buckets[1].scenarios = vec!["Easier Task".into()];
    assert!(matches!(fit_sensitivity_curve(&buckets, profile), SensFitVerdict::ProbeOnly { .. }));
}

#[test]
fn probe_direction_follows_current_base_not_fastest_bucket() {
    let mut pair = [
        mk_bucket(30.60, 35.0, 10.0, 80.0, 0.03, 1.0),
        mk_bucket(35.50, 35.0, 10.0, 80.0, 0.03, 1.0),
    ];
    let probe = |buckets: &[SensBucketMetrics], base| {
        let result = fit_sensitivity_curve_at(buckets, TargetGameProfile::TacticalFlick, Some(base));
        let SensFitVerdict::ProbeOnly { suggested_next_cm, .. } = result else {
            panic!("两档不能拟合");
        };
        suggested_next_cm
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
    let low = SensFitVerdict::ProbeOnly {
        bucket_count: 2,
        suggested_next_cm: Some(30.5),
        reason_zh: "样本只有 2 档".to_string(),
        reason_en: "Only 2 buckets".to_string(),
    };
    let vm_low = build_sens_hero_viewmodel(&low);
    assert!(!vm_low.has_sweet_spot, "低置信态不得标记为已拟合");
    assert!(vm_low.optimal_cm.is_none(), "低置信态不得携带谷底数值");
    assert!(vm_low.recommended_band_cm.is_none());

    let convex = SensFitVerdict::FittedSweetSpot {
        fitted_buckets: 5,
        scored_runs: 10,
        optimal_cm_per_360: 34.2,
        band_min_cm: 32.8,
        band_max_cm: 35.7,
        quad_a: 0.42,
        quad_b: -1.1,
        quad_c: 2.0,
        pivot_fault_detected: false,
        pivot_fault_delta: 0.03,
    };
    let vm_convex = build_sens_hero_viewmodel(&convex);
    assert!(vm_convex.has_sweet_spot);
    assert_eq!(vm_convex.optimal_cm, Some(34.2));
    assert_eq!(vm_convex.recommended_band_cm, Some((32.8, 35.7)));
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
        let b = &cluster_runs_into_buckets(&[&run])[0];
        assert_eq!(b.has_tracking_gain(), measured);
        assert!(b.tracking_summary().starts_with(if measured { "0.00 /" } else { "— /" }));
        let d = evaluate_current_sensitivity_from_history(
            &[&run; 3], 35.5, TargetGameProfile::PureTracking, "", "",
        );
        assert_eq!(d.tracking_runs, if measured { 3 } else { 0 });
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
    assert_eq!(b.eligible_runs(TargetGameProfile::PureTracking), 1);
    assert_eq!(cluster_runs_into_buckets(&[&slow])[0].tracking_summary(), "— / 1.80°");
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
    let d = evaluate_current_sensitivity_from_history(
        &[&no_gain; 3], 66.4, TargetGameProfile::HybridArena, "", "",
    );
    assert_eq!(d.level, SilentSensVerdictLevel::InsufficientData);
    assert_eq!((d.click_runs, d.tracking_runs), (0, 0));
    assert!(d.suggested_cm_per_360.is_none());
}

#[test]
fn history_needs_actual_evidence_for_the_selected_profile() {
    let click = mk_cached_run(36.0, 9.0, 0.03, 0.0, false);
    let empty = mk_cached_run(0.0, 0.0, 0.0, 0.0, true);
    for (runs, profile) in [
        ([&click, &empty, &empty], TargetGameProfile::HybridArena),
        ([&click; 3], TargetGameProfile::PureTracking),
    ] {
        let d = evaluate_current_sensitivity_from_history(&runs, 66.4, profile, "", "");
        assert_eq!(d.level, SilentSensVerdictLevel::InsufficientData);
        assert!(d.suggested_cm_per_360.is_none());
    }
}

#[test]
fn history_requires_three_runs_at_current_setting() {
    let old = mk_cached_run(36.0, 9.0, 0.03, 1.0, false);
    let mut current = old.clone();
    current.cm_per_360 = Some(50.8);
    let mut runs = vec![&old; 30];
    for n in 0..=3 {
        let d = evaluate_current_sensitivity_from_history(
            &runs,
            50.8,
            TargetGameProfile::HybridArena,
            "",
            "",
        );
        assert_eq!(d.analyzed_runs, n);
        assert_eq!(d.level == SilentSensVerdictLevel::InsufficientData, n < 3);
        runs.push(&current);
    }
}

#[test]
fn mixed_click_errors_follow_the_larger_median() {
    for (over, under, evidence) in [
        (28.03, 50.76, "median undershoot"),
        (50.76, 28.03, "median overshoot"),
        (35.0, 35.0, "Both overshoot"),
    ] {
        let run = mk_cached_run(over, under, 0.03, 1.0, false);
        let d = evaluate_current_sensitivity_from_history(
            &[&run; 3],
            66.4,
            TargetGameProfile::HybridArena,
            "",
            "",
        );
        assert!(d.evidence_en.iter().any(|line| line.contains(evidence)));
    }
}

#[test]
fn test_silent_sensitivity_diagnosis_detects_high_low_and_optimal() {
    // 1. 过高案例：严重过冲 + 震颤偏高 + 牵拉偏高 -> 判定 TooHigh 并建议增大 cm/360°
    let high_runs = [
        mk_cached_run(36.0, 9.0, 0.085, 1.15, false),
        mk_cached_run(33.0, 11.0, 0.075, 1.13, false),
        mk_cached_run(38.0, 8.0, 0.080, 1.16, true),
    ];
    let high_refs: Vec<&CachedSensRun> = high_runs.iter().collect();
    let d_high = evaluate_current_sensitivity_from_history(
        &high_refs,
        66.4,
        TargetGameProfile::HybridArena,
        "hard",
        "speed",
    );
    assert_eq!(d_high.level, SilentSensVerdictLevel::TooHigh);
    assert!(d_high.suggested_cm_per_360.unwrap() > 66.4);

    // 2. 过低案例：严重欠冲 + 手臂增益短 + 跟枪滞后 -> 判定 TooLow 并建议缩小 cm/360°
    let low_runs = [
        mk_cached_run(8.0, 35.0, 0.025, 0.83, false),
        mk_cached_run(9.0, 33.0, 0.030, 0.85, false),
        mk_cached_run(10.0, 32.0, 0.028, 0.84, true),
    ];
    let low_refs: Vec<&CachedSensRun> = low_runs.iter().collect();
    let d_low = evaluate_current_sensitivity_from_history(
        &low_refs,
        66.4,
        TargetGameProfile::HybridArena,
        "soft",
        "control",
    );
    assert_eq!(d_low.level, SilentSensVerdictLevel::TooLow);
    assert!(d_low.suggested_cm_per_360.unwrap() < 66.4);

    // 3. 合适案例：过冲/欠冲均衡、低震颤、跟枪同步接近 1.0 -> 判定 Optimal
    let ok_runs = [
        mk_cached_run(14.0, 13.0, 0.032, 1.01, false),
        mk_cached_run(15.0, 15.0, 0.035, 0.99, false),
        mk_cached_run(13.0, 14.0, 0.031, 1.02, true),
    ];
    let ok_refs: Vec<&CachedSensRun> = ok_runs.iter().collect();
    let d_ok = evaluate_current_sensitivity_from_history(
        &ok_refs,
        66.4,
        TargetGameProfile::HybridArena,
        "soft",
        "balanced",
    );
    assert_eq!(d_ok.level, SilentSensVerdictLevel::Optimal);
    assert!(d_ok.suggested_cm_per_360.is_none());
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
                    render_sensor_calibration(ui, lang, &runs_slice);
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
    // 1. 过冲/欠冲均衡，但高频震颤 + 按键牵拉偏高 -> 不得误报 TooHigh，保持 Optimal 并提示排查握持
    let mut tense_runs = [
        mk_cached_run(14.0, 14.0, 0.11, 1.00, false),
        mk_cached_run(15.0, 15.0, 0.10, 0.99, false),
        mk_cached_run(13.0, 14.0, 0.12, 1.01, true),
    ];
    for r in &mut tense_runs {
        r.click_drift_norm = 0.16;
    }
    let refs: Vec<&CachedSensRun> = tense_runs.iter().collect();
    let diag = evaluate_current_sensitivity_from_history(
        &refs,
        66.4,
        TargetGameProfile::HybridArena,
        "soft",
        "balanced",
    );
    assert_eq!(diag.level, SilentSensVerdictLevel::Optimal);
    assert!(diag.suggested_cm_per_360.is_none());
    assert!(diag.action_zh.contains("握持"));

    // 2. <3 档且过冲/欠冲均衡时，不误报「偏欠冲/滞后」
    let balanced_bucket = vec![SensBucketMetrics {
        cm_per_360: 40.0,
        total_runs: 3,
        scored_runs: 3,
        overshoot_pct: 14.0,
        undershoot_pct: 14.0,
        on_target_initial_pct: 72.0,
        tremor_8_25hz_ratio: 0.04,
        ..Default::default()
    }];
    let verdict = fit_sensitivity_curve(&balanced_bucket, TargetGameProfile::HybridArena);
    match verdict {
        SensFitVerdict::ProbeOnly {
            suggested_next_cm,
            reason_zh,
            ..
        } => {
            assert!(suggested_next_cm.is_none());
            assert!(!reason_zh.contains("偏欠冲"));
        }
        _ => panic!("expected ProbeOnly"),
    }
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
fn round_uses_recorded_starts_across_midnight_before_warmup_and_scenario_counts() {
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
    state.refresh_cache(&sessions);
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
                    "",
                    "",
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
                        100.0, "", "", "", "", "", &mut state,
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
        for (width, scale) in [(1360.0, 1.0), (640.0, 1.5), (520.0, 1.35), (480.0, 1.5)] {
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
                        100.0, "", "", "", "", "", state,
                    );
                })
            };
            for round_started_ms in [None, Some(1_705_869_523_512)] {
                let mut state = SensLabState { round_started_ms, ..Default::default() };
                frame(&mut state);
                let out = frame(&mut state);
                for label in [
                    tr(lang, "导出客观 AI 裁判包 (.md)", "Export Objective AI Packet (.md)"),
                    tr(lang, "复制客观包给网页 AI", "Copy Packet for Web AI"),
                ] {
                    let visible = out.shapes.iter().any(|s| match &s.shape {
                        Shape::Text(t) if t.galley.text() == label => s.clip_rect
                            .expand(1.0)
                            .contains_rect(t.galley.mesh_bounds.translate(t.pos.to_vec2())),
                        _ => false,
                    });
                    assert!(visible, "{lang:?} {width}pt {scale}x 按钮 {label} 缺失或被裁切");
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
                    90.25, "", "", "", "", "", &mut state,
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
                                "",
                                "",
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
