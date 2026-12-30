use super::*;

fn perf_at(ts: &str, scores: [f32; 3]) -> PerfDecodedRun {
    PerfDecodedRun {
        summary: OfficialPerfSummary {
            scenario_hash: "round2".into(),
            timestamp_utc: ts.into(),
            perf_file_matched: true,
            ..Default::default()
        },
        timeline: (0..60)
            .map(|sec| PerfSecondBucket {
                sec,
                score_delta: scores[sec as usize / 20],
                shots_fired: 2,
                shots_hit: if sec < 10 { 0 } else { 2 },
                ..Default::default()
            })
            .collect(),
        time_scale: 1.0,
        complete_score_ticks: true,
        ..Default::default()
    }
}

fn with_perf(
    r: &AiCoachSessionReport,
    p: &PerfDecodedRun,
    prior: &[&PerfDecodedRun],
) -> DiagnosisReport {
    diagnose_session(&DiagnosisInput {
        report: r,
        history_reports: &[],
        perf_run: Some(p),
        prior_perf_runs: prior,
    })
}

#[test]
fn perf_pause_is_global_but_a_foreign_or_incomplete_curve_cannot_supply_evidence() {
    let mut r = round2_report("1704067300");
    let mut p = perf_at("1704067300", [1.0; 3]);
    p.summary.pauses = Some((0, 0.3));
    let paused = with_perf(&r, &p, &[]);
    assert_eq!(paused.gate.status, GateStatus::Abstained);
    assert!(all_findings(&paused).next().is_none() && paused.history_comparison.is_none());

    p.summary.scenario_hash = "foreign".into();
    assert_eq!(with_perf(&r, &p, &[]), round2_diag(&r, &[]));
    r.shot_events.clear();
    p.summary.pauses = None;
    assert_eq!(with_perf(&r, &p, &[]).gate.status, GateStatus::Abstained);
    p.summary.scenario_hash = "round2".into();
    p.complete_score_ticks = false;
    assert_eq!(with_perf(&r, &p, &[]).gate.status, GateStatus::Abstained);
}

#[test]
fn perf_opening_obeys_blind_window_and_rejects_invalid_counts() {
    let mut r = round2_report("1704067300");
    r.shot_events.clear();
    let mut p = perf_at("1704067300", [1.0; 3]);
    let ic = &mut r.session_meta.integrity_check;
    ic.telemetry_shots_fired = 120;
    ic.official_shots_fired = 120;
    ic.telemetry_shots_hit = 100;
    ic.official_shots_hit = 100;
    assert!(all_findings(&with_perf(&r, &p, &[])).any(|f| f.code == DiagnosisCode::OpeningDip));
    r.session_meta
        .integrity_check
        .opening_baseline_compensated_fired = 3;
    let d = with_perf(&r, &p, &[]);
    assert!(d.abstentions.iter().any(|a| a.topic == "opening_state"));
    assert!(!all_findings(&d).any(|f| f.code == DiagnosisCode::OpeningDip));
    p.timeline[0].shots_fired = u32::MAX;
    assert_eq!(with_perf(&r, &p, &[]).gate.status, GateStatus::Abstained);
}

#[test]
fn sector_comparison_uses_seconds_distinct_runs_and_a_stable_tied_pb() {
    let r = round2_report("1704067300");
    let mut cur = perf_at("1704067300", [12., 6., 6.]);
    let a = perf_at("1704067201", [10., 12., 8.]);
    let b = perf_at("1704067202", [10., 8., 12.]);
    let mut c = perf_at("1704067203", [10.; 3]);
    let d = with_perf(&r, &cur, &[&a, &b, &c]);
    assert!(all_findings(&d).any(|f| f.code == DiagnosisCode::SectorOffsetScoreLoss));
    assert_eq!(d, with_perf(&r, &cur, &[&c, &b, &a]));
    cur.timeline.reverse();
    assert_eq!(d, with_perf(&r, &cur, &[&a, &b, &c]));
    c.timeline[0].score_delta = f32::NAN;
    for priors in [[&a, &a, &b], [&a, &b, &c]] {
        let d = with_perf(&r, &cur, &priors);
        assert!(d.abstentions.iter().any(|a| a.topic == "sector_offset"));
    }
}

#[test]
fn invalid_sector_is_not_zero_accuracy_and_large_counts_do_not_overflow() {
    let mut r = round2_report("1704067300");
    let good = DirectionalSectorStats {
        count: 20,
        acc_pct: 100.,
        ..Default::default()
    };
    r.directional_anisotropy_8way.e = good;
    r.directional_anisotropy_8way.n = good;
    for value in [f32::NAN, f32::NEG_INFINITY, f32::INFINITY] {
        r.directional_anisotropy_8way.w = DirectionalSectorStats {
            acc_pct: value,
            ..good
        };
        let d = round2_diag(&r, &[]);
        assert!(!all_findings(&d).any(|f| f.code == DiagnosisCode::DirectionalWeakness));
    }
    r.directional_anisotropy_8way.w = DirectionalSectorStats {
        count: u32::MAX,
        ..good
    };
    assert!(round2_diag(&r, &[])
        .abstentions
        .iter()
        .any(|a| a.topic == "directional_weakness"));
}

#[test]
fn click_ties_and_examples_are_independent_of_input_order() {
    let shots = (0..60)
        .map(|i| {
            let mut s = make_shot(i, (i / 2) as f64 * 1900., i % 2 == 0);
            s.shot_angular_speed_deg_s = if s.is_hit { 10. } else { 90. };
            s
        })
        .collect();
    let mut r = make_click_report("Target Switching", "h", "1704067300", 50., shots);
    r.target_switching.avg_overkill_stop_delay_ms = f32::INFINITY;
    let d = round2_diag(&r, &[]);
    assert!(all_findings(&d).any(|f| f.code == DiagnosisCode::SpeedAccuracyTradeoffIntraRun));
    r.shot_events.reverse();
    assert_eq!(d, round2_diag(&r, &[]));
    assert!(!all_findings(&d).any(|f| f.code == DiagnosisCode::SwitchingOverkillDelay));
}

#[test]
fn invalid_tracking_inputs_cannot_promote_or_corrupt_an_independent_finding() {
    let mut r = make_tracking_report("Smoothbot", "ht", "1704067300");
    let ta = &mut r.tracking_analysis;
    ta.observed_ms = f32::NAN;
    ta.core_tracking_pct = 5.;
    ta.velocity_gain_mean = 1.2;
    ta.leading_exit_pct = f32::INFINITY;
    ta.avg_reacquisition_ms = f32::INFINITY;
    ta.directional_reacquisition_count = 5;
    ta.recovery_overshoot_count = 6;
    ta.steady_tracking_sec = 30.;
    ta.unprompted_reversal_count = 5;
    ta.unprompted_reversal_timestamps_ms = vec![f32::NAN, -10., 8000., 2000., f32::INFINITY];
    let d = round2_diag(&r, &[]);
    let f = all_findings(&d)
        .find(|f| f.code == DiagnosisCode::TrackingUnpromptedReversal)
        .unwrap();
    assert_eq!(
        f.time_ranges,
        [
            TimeRangeSec {
                start_sec: 1.5,
                end_sec: 2.5
            },
            TimeRangeSec {
                start_sec: 7.5,
                end_sec: 8.5
            },
        ]
    );
    assert_eq!(all_findings(&d).count(), 1);
    assert!(d
        .gate
        .missing_signals
        .iter()
        .any(|s| s == "tracking_exits_by_position"));
}

#[test]
fn segment_fallback_follows_time_and_counts_only_valid_segments() {
    let mut r = make_tracking_report("Smoothbot", "ht", "1704067300");
    r.tracking_analysis.applicable = false;
    r.intra_run_fatigue_segments[0].acc_pct = 90.;
    let d = round2_diag(&r, &[]);
    assert!(all_findings(&d).any(|f| f.evidence[0].metric_key == "segment_last_minus_first_pp"));
    r.intra_run_fatigue_segments.reverse();
    assert_eq!(d, round2_diag(&r, &[]));
    r.intra_run_fatigue_segments[0].window_sec[1] = f64::INFINITY;
    assert_eq!(round2_diag(&r, &[]).gate.status, GateStatus::Abstained);
}

#[test]
fn invalid_score_and_accuracy_do_not_enter_history_deltas_or_attribution() {
    let prior: Vec<_> = (0..5)
        .map(|i| round2_report(&format!("170406720{i}")))
        .collect();
    let mut r = round2_report("1704067300");
    r.session_meta.integrity_check.official_score = f32::INFINITY;
    r.overall_summary.accuracy_pct = f32::NAN;
    r.tracking_analysis.applicable = true;
    r.tracking_analysis.time_on_target_pct = 80.;
    let d = round2_diag(&r, &prior);
    assert!(d.history_comparison.unwrap().accuracy_delta_pp.is_none());
    assert!(d.score_attribution.is_none());
    assert!(d.strengths.is_empty());
}

#[test]
fn stats_filter_invalid_times_and_handle_degenerate_samples() {
    use stats::*;
    assert_eq!(median(&[]), None);
    assert_eq!(median(&[f64::INFINITY, 4.]), Some(4.));
    assert_eq!(two_proportion_test(0, 0, 1, 1), None);
    assert_eq!(quantile(&[1.], f64::NAN), None);
    assert_eq!(median(&[-f64::MAX, f64::MAX]), Some(0.));
    assert_eq!(
        active_fire_rate_from_times(&[0., f64::NAN, 1000.]),
        Some(1.)
    );
    assert_eq!(active_fire_rate_from_times(&[0., f64::INFINITY]), None);
    assert_eq!(poisson_window_rate_z(3, 5., 2, 30.), None);
    assert_eq!(poisson_window_rate_z(1, 5., 10, f64::INFINITY), None);
    assert_eq!(active_fire_rate_from_times(&[]), None);
    assert_eq!(active_fire_rate_from_times(&[1.]), None);
    assert_eq!(robust_deviation(f64::MAX, &[-f64::MAX]), None);
    assert_eq!(wilson_interval_pct(1, 2, f64::NAN), (0., 100.));
    assert_eq!(
        wilson_interval_pct(1, 2, -1.96),
        wilson_interval_pct(1, 2, 1.96)
    );
}

#[test]
fn decoded_file_alone_cannot_prove_a_run_match() {
    let mut r = round2_report("1704067300");
    r.shot_events.clear();
    let mut p = perf_at("1704067300", [1.; 3]);
    r.session_meta.integrity_check.perf_file_matched = false;
    assert_eq!(with_perf(&r, &p, &[]).gate.status, GateStatus::Abstained);
    r.session_meta.integrity_check.perf_file_matched = true;
    p.summary.timestamp_utc = "1704067299".into();
    assert_eq!(with_perf(&r, &p, &[]).gate.status, GateStatus::Abstained);
    p.summary.timestamp_utc = "1704067300".into();
    // Reported 100/90 shots and hits contradict the 120/100 bucket totals.
    assert_eq!(with_perf(&r, &p, &[]).gate.status, GateStatus::Abstained);
    // A legacy beam record can still contain pseudo-shots. Those cannot
    // substitute for reconciling the buckets used by the temporal rules.
    let mut beam = make_tracking_report("Smoothbot", "round2", "1704067300");
    beam.shot_events.push(make_shot(1, 100., true));
    assert_eq!(with_perf(&beam, &p, &[]), round2_diag(&beam, &[]));
    p.timeline[1].sec = 0;
    assert!(!gate::has_verified_perf_timeline(Some(&p)));
}

#[test]
fn mixed_click_report_does_not_supply_tracking_evidence_or_invalid_timing() {
    let mut r = round2_report("1704067300");
    r.tracking_analysis.applicable = true;
    r.tracking_analysis.time_on_target_pct = 60.;
    r.flick_kinetics.miss_timing_breakdown = MissTimingBreakdown {
        total_misses_analyzed: 10,
        early_click_pct: 70.,
        avg_early_lead_ms: f32::NAN,
        ..Default::default()
    };
    for shot in &mut r.shot_events {
        shot.flick_angle_deg = f32::NAN;
    }
    let d = round2_diag(&r, &[]);
    assert_eq!(d.mechanism, MechanismProfile::StaticClick);
    let features = baseline::extract_run_features(&r, d.mechanism, &DiagnosisConfig::default());
    assert_eq!(features.tracking_tot_pct, None);
    for key in ["shot_angular_speed", "miss_timing"] {
        assert!(d.gate.missing_signals.iter().any(|s| s == key));
    }
    for topic in ["speed_accuracy_intra", "firing_timing"] {
        let a = d.abstentions.iter().find(|a| a.topic == topic).unwrap();
        assert!(!a.reason.zh.is_empty() && !a.reason.en.is_empty());
    }
    assert!(!all_findings(&d).any(|f| f.code == DiagnosisCode::EarlyClickDominance));
}

#[test]
fn slip_has_a_shot_denominator_and_none_is_not_a_direction() {
    let mut r = round2_report("1704067300");
    r.smoothness_and_mechanics.click_disturbance = ClickDisturbance {
        click_tension_induced_misses_count: 6,
        dominant_pull_direction: "NONE".into(),
        ..Default::default()
    };
    let d = round2_diag(&r, &[]);
    let slip = all_findings(&d)
        .find(|f| f.code == DiagnosisCode::ClickMomentSlip)
        .unwrap();
    for lang in [DiagnosisLang::Zh, DiagnosisLang::En] {
        let text = slip.observation.get(lang);
        assert!(text.contains("6.0%") && !text.contains("NONE"));
    }
    assert_eq!(slip.evidence[0].sample_size, 100);
    assert_eq!(slip.evidence[0].observed_value, 6.);
}

#[test]
fn longer_median_interval_can_coexist_with_a_higher_whole_half_rate() {
    // In H1 a single gap increases the span without changing the median interval.
    let shots = (0..60)
        .map(|i| {
            let t = if i < 30 {
                i * 600 + if i >= 15 { 10_000 } else { 0 }
            } else {
                30_000 + (i - 30) * 800
            };
            make_shot(i, f64::from(t), true)
        })
        .collect();
    let r = make_click_report("1wall 6targets small", "h", "1704067300", 50., shots);
    let d = round2_diag(&r, &[]);
    let f = all_findings(&d)
        .find(|f| f.code == DiagnosisCode::SecondHalfCadenceDrop)
        .unwrap();
    let ev = &f.evidence[0];
    assert_eq!(ev.unit, "ms");
    assert_eq!((ev.baseline_value, ev.observed_value), (Some(600.), 800.));
    for lang in [DiagnosisLang::Zh, DiagnosisLang::En] {
        let text = f.observation.get(lang);
        assert!(text.contains("600") && text.contains("800") && text.contains("ms"));
    }
}

#[test]
fn configured_history_requirement_is_the_same_in_both_languages() {
    let r = round2_report("1704067300");
    let config = DiagnosisConfig {
        min_baseline_runs: 7,
        ..Default::default()
    };
    let d = diagnose_session_with_config(
        &DiagnosisInput {
            report: &r,
            history_reports: &[],
            perf_run: None,
            prior_perf_runs: &[],
        },
        &config,
    );
    let reason = &d
        .abstentions
        .iter()
        .find(|a| a.topic == "history_baseline")
        .unwrap()
        .reason;
    assert!(reason.zh.contains("≥7") && reason.en.contains("≥7"));
}

#[test]
fn malformed_shot_clock_cannot_support_an_opening_or_historical_rate() {
    let shots = (0..100)
        .map(|i| make_shot(i, f64::from(i * 600), i >= 17))
        .collect();
    let mut r = make_click_report("1wall 6targets small", "h", "1704067300", 50., shots);
    assert!(all_findings(&round2_diag(&r, &[])).any(|f| f.code == DiagnosisCode::OpeningDip));
    for t in [f64::NAN, f64::INFINITY, -1., 61_000.] {
        r.shot_events[99].t_ms = t;
        let d = round2_diag(&r, &[]);
        assert!(d.abstentions.iter().any(|a| a.topic == "opening_state"));
        assert!(!all_findings(&d).any(|f| f.code == DiagnosisCode::OpeningDip));
        let f = baseline::extract_run_features(&r, d.mechanism, &DiagnosisConfig::default());
        assert_eq!(
            (f.active_fire_rate, f.open_minus_rest_pp, f.peak_window_hps),
            (None, None, None)
        );
    }
}

#[test]
fn sparse_grid_keeps_closed_endpoints_and_counts_empty_windows() {
    let shots: Vec<_> = (0..24)
        .map(|i| make_shot(i, f64::from(i / 8 * 5000), true))
        .collect();
    let refs: Vec<_> = shots.iter().rev().collect();
    for duration in [60., 1.0e12] {
        let (start, _, hits, count, _, _, windows) =
            baseline::best_grid_hit_window(&refs, duration).unwrap();
        assert_eq!((start, hits, count), (0., 24, 24));
        assert_eq!(windows, (duration / 5.) as usize - 1);
    }
    for duration in [f64::NAN, f64::INFINITY, f64::MAX] {
        assert!(baseline::best_grid_hit_window(&refs, duration).is_none());
    }
}
