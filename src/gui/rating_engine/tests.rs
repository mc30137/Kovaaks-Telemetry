use super::anchors::{Scale, Scene};
use super::features::{extract, gain_error};
use super::*;
use crate::types::{IntegrityCheck, SessionMeta, TrackingAnalysis};
use AbilityAxis::*;

fn click(hits: u32) -> AiCoachSessionReport {
    let mut r = AiCoachSessionReport {
        session_meta: SessionMeta {
            scenario_name: "Tile Frenzy".into(),
            scenario_hash: "map-v1".into(),
            timestamp_utc: "2026-01-01T08:00:00Z".into(),
            duration_sec: 60.,
            integrity_check: IntegrityCheck {
                telemetry_shots_fired: 100,
                official_shots_fired: 100,
                telemetry_shots_hit: hits,
                official_shots_hit: hits,
                analyzed_frame_span_sec: Some(60.),
                ..Default::default()
            },
            ..Default::default()
        },
        ..Default::default()
    };
    r.overall_summary.accuracy_pct = hits as f32;
    r.flick_kinetics.total_flicks_analyzed = 80;
    r.flick_kinetics.avg_flick_angle_deg = 10.;
    r.flick_kinetics
        .initial_landing_classification_pct
        .on_target_initial = 80.;
    r.flick_kinetics
        .initial_landing_classification_pct
        .overshoot = 20.;
    r
}

fn tracking() -> AiCoachSessionReport {
    AiCoachSessionReport {
        is_beam_tracking_session: true,
        tracking_analysis: TrackingAnalysis {
            applicable: true,
            observed_ms: 45000.,
            time_on_target_pct: 70.,
            cross_track_observed_sec: 20.,
            cross_track_rmse_r: 0.1,
            ..Default::default()
        },
        session_meta: SessionMeta {
            scenario_name: "SmoothSphere".into(),
            ..click(70).session_meta
        },
        ..click(70)
    }
}

fn add_run(h: &mut History, day: usize, run: usize, hits: u32, map: usize) {
    let mut r = click(hits);
    r.session_meta.scenario_name = format!("Static {map}");
    r.session_meta.scenario_hash = format!("map-{map}");
    r.session_meta.timestamp_utc =
        (1_770_000_000_000_u64 + day as u64 * 86_400_000 + run as u64 * 1000).to_string();
    h.push(&r);
}

fn history(maps: usize, days: usize) -> (History, (i64, i64)) {
    let mut history = History::default();
    for map in 0..maps {
        for d in 0..4 + days {
            for i in 0..3 {
                let hits = if d < 4 { 60 + d } else { 61 + d % 5 };
                add_run(&mut history, d, i, hits as u32, map);
            }
        }
    }
    let first = *history
        .groups
        .values()
        .next()
        .unwrap()
        .keys()
        .next()
        .unwrap();
    (history, (first + 4, first + 3 + days as i64))
}
fn evaluate(h: &History, range: (i64, i64)) -> RatingViewModel {
    h.evaluate(Some(range), HALF_LIFE_DAYS, || false).unwrap()
}

#[test]
fn r01_excludes_incomplete_paused_empty_backfilled_synthetic_and_unverified() {
    assert!(complete(&click(50)));
    let invalid: [fn(&mut AiCoachSessionReport); 8] = [
        |r| r.session_meta.integrity_check = Default::default(),
        |r| r.session_meta.integrity_check.official_pauses = Some((1, 0.)),
        |r| r.session_meta.integrity_check.incomplete_frame_data = true,
        |r| {
            r.accuracy_heatmap.coordinate_system =
                "backfilled_rawinput_only_no_3d_target_pos".into()
        },
        |r| r.session_meta.scenario_hash = "live_telemetry_verify".into(),
        |r| r.session_meta.integrity_check.official_shots_hit += 1,
        |r| r.session_meta.duration_sec = f64::NAN,
        |r| r.session_meta.integrity_check.duration_unverified = true,
    ];
    for invalidate in invalid {
        let mut r = click(50);
        invalidate(&mut r);
        assert!(!complete(&r));
        assert!(RatingViewModel::single(&r)
            .axes
            .iter()
            .all(|a| a.status == EstimateStatus::NoData));
    }
}

#[test]
fn r02_zero_accuracy_and_throughput_are_measured_empty_funnel_is_not() {
    let mut r = click(0);
    assert!(complete(&r));
    assert_eq!(extract(&r)[0].values, [Some(0.), Some(0.), Some(80.), None]);
    r.flick_kinetics.initial_landing_classification_pct = Default::default();
    assert!(extract(&r).is_empty());
    r = click(60);
    r.flick_kinetics.avg_flick_angle_deg = 0.25;
    assert!(extract(&r).is_empty());
    r = click(50);
    r.session_meta.scenario_name = "Unknown".into();
    assert!(extract(&r).is_empty());
    r.session_meta.scenario_name = "Pasu".into();
    assert_eq!(extract(&r)[0].axis, DynamicClick);
    r.session_meta.scenario_name = "Target Switching".into();
    assert!(extract(&r).is_empty());
    r.target_switching.avg_path_efficiency_ratio = 0.95;
    assert_eq!(extract(&r)[0].axis, DiscreteSwitch);
    assert_eq!(extract(&r)[0].values[3], None);
}

#[test]
fn r03_default_zero_gain_is_missing_and_legacy_nonzero_is_measured() {
    let mut r = tracking();
    assert_eq!(gain_error(&r.tracking_analysis), None);
    r.tracking_analysis.velocity_gain_mean = 0.95;
    assert!((gain_error(&r.tracking_analysis).unwrap() - 0.05).abs() < 1e-6);
}

#[test]
fn r04_measured_zero_gain_is_maximal_lag() {
    let mut r = tracking();
    r.tracking_analysis.velocity_gain_p25_p75 = Some([0., 0.]);
    assert_eq!(extract(&r)[0].values[2], Some(1.));
}

#[test]
fn r05_no_reversals_supports_precision_only() {
    let mut r = tracking();
    let s = extract(&r);
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].axis, PrecisionTracking);
    assert_eq!(s[0].values[1], Some(0.));
    let t = &mut r.tracking_analysis;
    t.reversal_count = 10;
    t.reactive_count = 8;
    t.reacquisition_count = 5;
    t.avg_reacquisition_ms = 123.;
    t.reversal_reaction_latency_ms_avg = 120.;
    assert_eq!(extract(&r)[1].axis, ReactiveTracking);
    r.tracking_analysis.reacquisition_count = 4;
    assert_eq!(extract(&r).len(), 1);
    r.tracking_analysis.observed_ms = 0.;
    assert!(extract(&r).is_empty());
}

#[test]
fn r06_beam_switch_with_stop_has_no_discrete_evidence() {
    let mut r = tracking();
    r.session_meta.scenario_name = "Beam switching".into();
    r.overall_summary.kills_total = 30;
    r.target_switching.avg_overkill_stop_delay_ms = 24.;
    let samples = extract(&r);
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].axis, BeamSwitch);
    assert_eq!(samples[0].values[2], Some(24.));
    r.target_switching.avg_overkill_stop_delay_ms = 0.;
    assert_eq!(extract(&r)[0].values[2], None);
    r.overall_summary.kills_total = 0;
    assert!(extract(&r).is_empty());
}

#[test]
fn r07_independent_difficulties_same_standardized_gain() {
    let easy = Scale::fit(&[92.; 12], 3.).unwrap();
    let hard = Scale::fit(&[52.; 12], 6.).unwrap();
    assert_eq!(easy.z(95.), 1.);
    assert_eq!(easy.z(95.), hard.z(58.));
}

#[test]
fn r08_frozen_window_cannot_see_future_or_calibrate_on_current_runs() {
    let (mut h, range) = history(1, 6);
    let before = evaluate(&h, range);
    assert!(before.axes[0].score.is_some());
    assert_eq!(before.axes[0].calibration.unwrap().1, range.0 - 1);
    for d in 10..18 {
        add_run(&mut h, d, 0, 100, 0);
    }
    assert_eq!(before, evaluate(&h, range));
    let all = h.evaluate(None, 28., || false).unwrap();
    assert_eq!(all.axes[0].calibration, before.axes[0].calibration);
    assert_eq!(evaluate(&h, (range.0 - 1, range.1)).axes[0].score, None);
}

#[test]
fn r09_duplicate_identity_does_not_count_twice() {
    let (mut h, range) = history(1, 3);
    add_run(&mut h, 4, 0, 65, 0);
    assert_eq!(evaluate(&h, range).axes[0].distinct_runs, 9);
}

#[test]
fn r10_farming_a_day_is_one_block() {
    let (mut h, range) = history(1, 1);
    for i in 3..100 {
        add_run(&mut h, 4, i, 65, 0);
    }
    let a = &evaluate(&h, range).axes[0];
    assert_eq!(a.distinct_runs, 100);
    assert_eq!(a.effective_days, 1.);
    assert_eq!(a.score, None);
    assert_eq!(a.ci95, None);
    assert_eq!(aggregate::decay(28, 28.), 0.5);
}

#[test]
fn r11_extreme_day_is_clipped_and_shrunk() {
    let base = extract(&click(50))[0];
    let mut extreme = base;
    extreme.values = base.values.map(|v| v.map(|x| x + 1000.));
    let scene = Scene {
        name: "Static",
        axis: StaticClick,
        mask: base.mask(),
        history: (-4..0).map(|d| (d, vec![base; 3])).collect(),
        current: (0..8)
            .map(|d| (d, vec![if d == 7 { extreme } else { base }]))
            .collect(),
    };
    let result = aggregate::point(&[scene], 7, 28., None).unwrap();
    assert!((result.score - 54.08).abs() < 0.02);
}

#[test]
fn r12_zero_mad_iqr_use_finite_signed_floor() {
    let scale = Scale::fit(&[10.; 12], -15.).unwrap();
    assert_eq!(scale.z(10.), 0.);
    assert_eq!(scale.z(25.), -1.);
    assert_eq!(scale.z(10000.), -3.);
}

#[test]
fn r13_fixed_slots_and_abstention_even_with_six_scene_scores() {
    let mut axes = AbilityAxis::ALL.map(AbilityEstimate::empty);
    for a in &mut axes[..4] {
        a.status = EstimateStatus::Preliminary;
        a.score = Some(55.25);
    }
    let partial = RatingViewModel::from_axes(axes.clone());
    assert_eq!(partial.overall_score, None);
    assert_eq!(
        partial.axes.map(|a| a.axis),
        [
            StaticClick,
            DynamicClick,
            PrecisionTracking,
            ReactiveTracking,
            DiscreteSwitch,
            BeamSwitch
        ]
    );
    for a in &mut axes[4..] {
        a.status = EstimateStatus::Scene;
        a.score = Some(55.25);
    }
    assert_eq!(RatingViewModel::from_axes(axes.clone()).overall_score, None);
    for a in &mut axes[4..] {
        a.status = EstimateStatus::Stable;
    }
    assert_eq!(RatingViewModel::from_axes(axes).overall_score, Some(55.25));
}

#[test]
fn r14_slower_accuracy_gain_is_capped() {
    let base = extract(&click(50))[0];
    let mut slower = extract(&click(80))[0];
    slower.values[1] = Some(0.);
    let scene = Scene {
        name: "Static",
        axis: StaticClick,
        mask: base.mask(),
        history: vec![],
        current: vec![],
    };
    assert_eq!(scene.fit(&[&[base; 12]]).standardize(&slower), (0., true));
}

#[test]
fn r15_reproducible_day_bootstrap_and_cancellation() {
    let (h, range) = history(3, 8);
    let a = evaluate(&h, range);
    let (lo, hi) = a.axes[0].ci95.unwrap();
    assert!(lo < hi);
    assert_eq!(a.axes[0].status, EstimateStatus::Stable);
    assert_eq!(a, evaluate(&h, range));
    assert!(h.evaluate(Some(range), 28., || true).is_none());
}

#[test]
fn anchors_require_twelve_recent_runs_after_daily_cap_and_matching_rules() {
    let mut h = History::default();
    for i in 0..100 {
        add_run(&mut h, 0, i, 50, 0);
    }
    for day in 1..4 {
        add_run(&mut h, day, 0, 50, 0);
    }
    for day in 4..7 {
        for i in 0..3 {
            add_run(&mut h, day, i, 65, 0);
        }
    }
    let start = *h.groups.values().next().unwrap().keys().next().unwrap() + 4;
    assert_eq!(evaluate(&h, (start, start + 2)).axes[0].score, None);
    for day in 1..4 {
        for i in 1..=3 {
            add_run(&mut h, day, i, 50, 0);
        }
    }
    let a = &evaluate(&h, (start, start + 2)).axes[0];
    assert!(a.score.is_some());
    assert_eq!(a.ci95, None);
    for day in 100..103 {
        for i in 0..3 {
            add_run(&mut h, day, i, 65, 0);
        }
    }
    assert_eq!(evaluate(&h, (start + 96, start + 98)).axes[0].score, None);
    let (key, days) = h.groups.pop_first().unwrap();
    let mut history = Days::new();
    let mut current = days;
    while current.first_key_value().is_some_and(|(&d, _)| d < start) {
        let (d, block) = current.pop_first().unwrap();
        history.insert(d, block);
    }
    h.groups.insert(
        AnchorKey {
            fov: 103_f32.to_bits(),
            name: key.name.clone(),
            hash: key.hash.clone(),
            ..key
        },
        history,
    );
    h.groups.insert(key, current);
    assert_eq!(evaluate(&h, (start, start + 2)).axes[0].score, None);
}

#[test]
fn broad_intervals_abstain_and_sparse_days_hide_intervals() {
    let (mut h, range) = history(1, 6);
    let days = h.groups.values_mut().next().unwrap();
    for (index, (_, runs)) in days.range_mut(range.0..).enumerate() {
        for sample in runs.values_mut() {
            sample.values = sample
                .values
                .map(|v| v.map(|x| x + if index < 3 { -50. } else { 50. }));
        }
    }
    let a = &evaluate(&h, range).axes[0];
    assert_eq!(a.status, EstimateStatus::Unstable);
    assert_eq!(a.score, None);
    let (lo, hi) = a.ci95.unwrap();
    assert!(hi - lo > 30.);
    let (h, range) = history(2, 5);
    let a = &evaluate(&h, range).axes[0];
    assert_eq!(a.status, EstimateStatus::Preliminary);
    assert!(a.effective_days < 5.);
    assert_eq!(a.ci95, None);
}

#[test]
fn shared_day_bootstrap_preserves_cross_map_correlation() {
    let base = features::Sample{axis:StaticClick,quality:1.,values:[Some(70.),Some(0.7),Some(72.),Some(120.)]};
    let up = features::Sample{values:[Some(79.),Some(0.85),Some(81.),Some(75.)],..base};
    let down = features::Sample{values:[Some(61.),Some(0.55),Some(63.),Some(165.)],..base};
    let names:Vec<_>=(0..6).map(|i|format!("shared-map-{i}")).collect();
    let make_scenes=|independent:bool| -> Vec<Scene<'_>> {
        names.iter().enumerate().map(|(i,name)|Scene{
            name,axis:StaticClick,mask:15,
            history:(0..4).map(|d|(d,vec![base;3])).collect(),
            current:(0..8).map(|d|{
                let sign=if independent { (d as usize & (i+1)).count_ones().is_multiple_of(2) } else { d%2==0 };
                (4+d,vec![if sign {up}else{down};3])
            }).collect()
        }).collect()
    };
    let scenes=make_scenes(false);
    let mut one=AbilityEstimate::empty(StaticClick);
    let mut six=AbilityEstimate::empty(StaticClick);
    aggregate::estimate(&mut one,&scenes[..1],11,HALF_LIFE_DAYS,&||false).unwrap();
    aggregate::estimate(&mut six,&scenes,11,HALF_LIFE_DAYS,&||false).unwrap();
    let (lo1,hi1)=one.ci95.unwrap();
    let (lo6,hi6)=six.ci95.unwrap();
    assert!((lo1-lo6).abs()<1e-9 && (hi1-hi6).abs()<1e-9, "{one:?} {six:?}");
    assert_eq!(six.status,EstimateStatus::Unstable);
    let scenes=make_scenes(true);
    let independent=confidence::interval(&scenes,11,HALF_LIFE_DAYS,&||false).unwrap().unwrap();
    assert!(independent.1-independent.0<hi6-lo6);
}

#[test]
fn a_cluster_sample_without_a_map_or_its_history_is_not_a_score() {
    let sample=extract(&click(50))[0];
    let scenes=[
        Scene{name:"a",axis:StaticClick,mask:sample.mask(),history:vec![(0,vec![sample])],current:vec![(2,vec![sample])]},
        Scene{name:"b",axis:StaticClick,mask:sample.mask(),history:vec![(1,vec![sample])],current:vec![(3,vec![sample])]},
    ];
    let counts=BTreeMap::from([(0,2),(2,2)]);
    assert!(aggregate::point(&scenes,3,28.,Some(&counts)).is_none());
    assert!(aggregate::point(&scenes,3,28.,None).is_some());
}

#[test]
fn w6_tiny_histories_and_nonfinite_clicks_cannot_rate() {
    let mut h = History::default();
    for runs in 0..=2 {
        let v = h.evaluate(None, HALF_LIFE_DAYS, || false).unwrap();
        assert!(v.overall_score.is_none());
        assert!(v.axes.iter().all(|a| a.score.is_none() && a.ci95.is_none()));
        assert_eq!(v.axes[0].status, if runs == 0 {
            EstimateStatus::NoData
        } else {
            EstimateStatus::Observation
        });
        add_run(&mut h, runs, 0, 80, 0);
    }
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut report = click(80);
        report.overall_summary.accuracy_pct = bad;
        assert!(extract(&report).is_empty());
    }
}

#[test]
fn w6_equal_mass_days_keep_the_midpoint_in_shared_date_bootstrap() {
    let base = extract(&click(50))[0];
    let shifted = |sign: f64| features::Sample {
        values: base.values.map(|v| v.map(|x| x + sign * 0.15)),
        ..base
    };
    let scene = |name, count| Scene {
        name, axis: StaticClick, mask: base.mask(),
        history: (-4..0).map(|d| (d, vec![base; 3])).collect(),
        current: (0..6).map(|d| {
            let mut runs = vec![shifted(-1.); count];
            runs.extend(vec![shifted(1.); count]);
            (d, runs)
        }).collect(),
    };
    let large = scene("large", 10_000);
    let p = aggregate::point(&[large], 5, HALF_LIFE_DAYS, None).unwrap();
    assert!((p.score - 50.).abs() < 1e-10, "{}", p.score);
    let scenes = [scene("a", 50), scene("b", 50)];
    let (lo, hi) = confidence::interval(&scenes, 5, HALF_LIFE_DAYS, &|| false).unwrap().unwrap();
    assert!((lo - 50.).abs() < 1e-10 && (hi - 50.).abs() < 1e-10);
}
