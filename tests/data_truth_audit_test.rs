//! 第五阶段独立数据真实性审计：全部夹具为合成，不含真实对局或进程地址。
//! 已证实缺陷的目标契约设为 ignored，默认门禁不把旧缺陷固化为正常行为。
//! 使用 --ignored --nocapture 单独运行，修复后应转为普通回归。

use kovaaks_telemetry::analytics::switching_analyzer::detect_kills;
use kovaaks_telemetry::collector::ring_buffer::FrameRingBuffer;
use kovaaks_telemetry::diagnosis::{diagnose_session, DiagnosisInput, GateStatus};
use kovaaks_telemetry::math::projection_3d::detect_and_project_shots;
use kovaaks_telemetry::replay_recorder::{build_local_count_timeline, build_session_replay};
use kovaaks_telemetry::types::{CounterReadQuality, WorldFrameSnapshot};
use kovaaks_telemetry::{analyze_session, BotSnapshot, OfficialPerfSummary};

fn rng(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

#[test]
fn irregular_live_and_held_counter_samples_preserve_independent_segment_totals() {
    // 64 条独立随机流，每条 600 帧。两次已知武器切换，每次切换基线非零；
    // 每隔一段模拟短暂读失败，记录后续实读恢复，独立 oracle 不使用生产段逻辑。
    for seed in 1..=64u64 {
        let mut x = seed;
        let mut time = 0.0;
        let mut frames = Vec::new();
        let mut expected = (0u32, 0u32);
        let mut raw = (0u32, 0u32);
        // 三段基线不同；只把本段真实累计增量计入 oracle。
        for i in 0..600 {
            let switched = i % 200 == 0;
            if switched {
                raw = (20 + i as u32, 10 + i as u32);
            } else if i % 19 != 0 && i % 19 != 1 {
                let f = (rng(&mut x) % 4) as u32;
                let h = (rng(&mut x) % (u64::from(f) + 1)) as u32;
                raw.0 += f; raw.1 += h;
                expected.0 += f; expected.1 += h;
            }
            let held = !switched && (i % 19 == 0 || i % 19 == 1);
            frames.push(WorldFrameSnapshot {
                timestamp_ms: time,
                weapon_actor_id: 1 + (i / 200) as u64,
                shots_fired_total: raw.0,
                shots_hit_total: raw.1,
                weapon_counter_quality: if held { CounterReadQuality::HeldFallback } else { CounterReadQuality::LiveRead },
                ..Default::default()
            });
            time += 1.0 + (rng(&mut x) % 5) as f64 * 0.5;
        }
        // 已知切枪紧邻 held 时，不得把跨武器的保持段当作已恢复。
        let t = build_local_count_timeline(&frames, 0, true, (0, 0), 0).unwrap();
        assert_eq!((t.clock.total_fired,t.clock.total_hit), expected, "seed={seed}");
        assert_eq!(t.segments.len(), 3);
        let mut previous_end = 0;
        let mut fsum = 0u32;
        let mut hsum = 0u32;
        for seg in &t.segments {
            assert!(seg.start_ms >= previous_end);
            assert_eq!((seg.base_fired, seg.base_hit), (fsum, hsum));
            let first = seg.samples.first().unwrap();
            let last = seg.samples.last().unwrap();
            assert_eq!((first.0,first.1,first.2), (seg.start_ms,0,0));
            assert_eq!(last.0, seg.end_ms);
            assert!(seg.samples.windows(2).all(|p| p[0].0<=p[1].0 && p[0].1<=p[1].1 && p[0].2<=p[1].2));
            fsum += last.1; hsum += last.2;
            previous_end = seg.end_ms;
        }
        assert_eq!((fsum,hsum),expected);
        assert_eq!(t.duration_ms,frames.last().unwrap().timestamp_ms.round() as u32);
        assert!(!t.held_spans.is_empty());
        let expected_max = frames.windows(2).map(|w| (w[1].timestamp_ms-w[0].timestamp_ms).round() as u16).max().unwrap();
        assert_eq!(t.clock.max_frame_dt_ms,expected_max);
    }
}

#[test]
fn ring_fifo_matches_independent_model_across_wrap_and_drain() {
    use std::collections::VecDeque;
    for cap in [1,2,17,64,257] {
        let mut actual=FrameRingBuffer::with_capacity(cap);
        let mut expected=VecDeque::new();
        let mut state=cap as u64;
        for i in 0..2048 {
            actual.push(WorldFrameSnapshot { timestamp_ms: i as f64*2.0, ..Default::default() });
            expected.push_back(i as f64*2.0);
            if expected.len()>cap { expected.pop_front(); }
            assert_eq!(actual.len(),expected.len());
            if rng(&mut state).is_multiple_of(29) || i==2047 {
                let frame_times:Vec<_>=actual.drain_to_vec().iter().map(|f|f.timestamp_ms).collect();
                assert_eq!(frame_times,expected.drain(..).collect::<Vec<_>>());
                assert!(actual.is_empty());
            }
        }
    }
}

/// 16s 的合成离散点击局，40次独立开火，前/后局均有事件。
/// 每第2次命中；固定靶位置只用于验证计数与时间证据，不用于训练效果推断。
fn synthetic_click() -> (Vec<WorldFrameSnapshot>, OfficialPerfSummary) {
    let bot = BotSnapshot {
        actor_id: 901,
        pos: [8000.0,0.0,0.0],
        radius: 60.0,
        half_height: 60.0,
        health: 100.0,
        max_health: 100.0,
        ..Default::default()
    };
    let mut frames=Vec::new();
    for i in 0..=8000 {
        let t=i*2;
        let f=if t<400 {0} else {((t-400)/380+1).min(40)};
        let mut x=WorldFrameSnapshot {
            timestamp_ms:t as f64, cam_fov:103.0, weapon_actor_id:1,
            shots_fired_total:f,shots_hit_total:f/2,
            damage_total:(f/2) as f32*10.0, active_bots_count:1,
            ..Default::default()
        };
        x.bots[0]=bot;
        frames.push(x);
    }
    let perf=OfficialPerfSummary {
        perf_file_matched:true, scenario_name:"1wall synthetic audit".into(),
        scenario_hash:"audit56_click".into(), timestamp_utc:"2026-01-01T00:00:00Z".into(),
        duration_sec:16.0, official_shots_fired:40, official_shots_hit:20,
        official_score:200.0, official_kills:0,official_kills_verified:true,
        ..Default::default()
    };
    (frames,perf)
}

#[test]
fn official_total_and_raw_timeline_agree_for_complete_clicks() {
    let (frames,perf)=synthetic_click();
    let report=analyze_session(&frames,Some(&perf));
    let ic=&report.session_meta.integrity_check;
    assert!(!ic.incomplete_frames());
    assert_eq!((ic.telemetry_shots_fired,ic.telemetry_shots_hit),(40,20));
    assert_eq!(report.overall_summary.kills_total,0);
    assert_eq!(report.overall_summary.accuracy_pct,50.0);
    assert_eq!(report.shot_events.len(),40);
    let t=build_local_count_timeline(&frames,0,false,(0,0),0).unwrap();
    assert_eq!((t.clock.total_fired,t.clock.total_hit),(40,20));
    assert_eq!(t.clock.max_frame_dt_ms,2);
    assert!(t.invalid_spans.is_empty() && t.held_spans.is_empty());
}

#[test]
fn jittered_replay_serialization_preserves_duration_clock_and_uid_bounds() {
    // 32 个不同时间抖动种子；以帧增量独立重建时间轴，检查事件和目录，不复用生产解释器。
    for seed in 1..=32u64 {
        let (mut frames,_)=synthetic_click();
        frames.truncate(1800);
        let mut rng_state=seed;
        let mut t=0.;
        for (i,frame) in frames.iter_mut().enumerate() {
            frame.timestamp_ms=t;
            frame.cam_rot[1]=((i as f32*0.25+179.)%360.)-180.;
            t+=1.0+(rng(&mut rng_state)%9) as f64*0.25;
        }
        let replay=build_session_replay(&frames,"synthetic",0,false).unwrap();
        let encoded=serde_json::to_vec(&replay).unwrap();
        let decoded:kovaaks_telemetry::types::SessionReplayData=serde_json::from_slice(&encoded).unwrap();
        let sum:u32=decoded.frames.iter().map(|f|u32::from(f.dt_ms())).sum();
        assert_eq!(sum,decoded.duration_ms);
        assert!(decoded.events.windows(2).all(|w|w[0].t_offset_ms<=w[1].t_offset_ms));
        assert!(decoded.events.iter().all(|e|e.t_offset_ms<=sum && e.target_uid as usize<=decoded.target_catalog.len()));
        assert!(decoded.frames.iter().all(|f|f.primary_uid() as usize<=decoded.target_catalog.len() && f.alive_uids().iter().all(|&u|u as usize<=decoded.target_catalog.len())));
    }
}

#[test]
fn official_kill_total_stays_authoritative_even_if_other_target_disappears() {
    let (mut frames,mut perf)=synthetic_click();
    frames.truncate(4);
    perf.duration_sec=0.006;
    let original=frames[0].bots[0];
    // A 单纯离开快照，B 上同一帧发生非致命伤，合成真值没有击杀。
    // 引擎当前依据全局计数推断 A 消失可能为击杀；这构成归属歧义，不证明游戏真机这样重生。
    for f in &mut frames[..2] {
        f.active_bots_count=2;
        f.bots[1]=BotSnapshot{actor_id:902,pos:[8000.,100.,0.],..original};
    }
    for f in &mut frames[2..] {
        f.bots[0]=BotSnapshot{actor_id:902,pos:[8000.,100.,0.],health:80.,..original};
        f.shots_fired_total=1;f.shots_hit_total=1;
    }
    perf.official_shots_fired=1;perf.official_shots_hit=1;
    let inferred=detect_kills(&frames,&detect_and_project_shots(&frames));
    let report=analyze_session(&frames,Some(&perf));
    println!("AUDIT other-target-disappearance inferred={} confirmed={} official_total={}",inferred.len(),inferred.iter().filter(|x|x.confirmed).count(),report.overall_summary.kills_total);
    assert_eq!(report.overall_summary.kills_total,0);
}

#[test]
fn audit_unmarked_interior_sampling_gap_must_not_be_exact_local_evidence() {
    let (mut frames,perf)=synthetic_click();
    // 500ms 内采样完全缺失，计数器恢复后仍与官方总账相符。
    frames.retain(|f| !(5000.0<f.timestamp_ms && f.timestamp_ms<5500.0));
    let report=analyze_session(&frames,Some(&perf));
    let ic=&report.session_meta.integrity_check;
    let tl=build_local_count_timeline(&frames,0,false,(0,0),0).unwrap();
    println!("AUDIT gap max_dt={} invalid_spans={} segments={} telemetry={}/{} incomplete={} shot_events={}",tl.clock.max_frame_dt_ms,tl.invalid_spans.len(),tl.segments.len(),ic.telemetry_shots_fired,ic.telemetry_shots_hit,ic.incomplete_frames(),report.shot_events.len());
    assert_eq!(tl.invalid_spans, vec![[5000,5500]], "500ms 无观测必须显式分断本地计数时间轴");
    assert_eq!(tl.segments.len(), 2);
    assert_eq!((ic.official_shots_fired,ic.official_shots_hit),(40,20));
    assert!(tl.clock.total_fired < 40, "跨缺口增量不能假装精确落在恢复帧");
}

#[test]
fn audit_missing_discrete_events_must_not_be_treated_as_full_diagnosis_sample() {
    let (mut frames,perf)=synthetic_click();
    // 仅缺少空枪的靶标几何观察（且前帧也无靶）；计数器仍然全部实读。
    // 真实总体为20/40；筛后可定位事件若只剩命中，则逐枪命中比例有选择性偏差。
    for f in &mut frames {
        let t=f.timestamp_ms as i64;
        for shot in (0..40).step_by(2) {
            let when=400+shot*380;
            if (t-when).abs()<=6 {
                f.active_bots_count=0;
                break;
            }
        }
    }
    let report=analyze_session(&frames,Some(&perf));
    let ic=&report.session_meta.integrity_check;
    let d=diagnose_session(&DiagnosisInput{report:&report,history_reports:&[],perf_run:None,prior_perf_runs:&[]});
    let shot_hits=report.shot_events.iter().filter(|s|s.is_hit).count();
    println!("AUDIT missing-locations official={}/{} projected={}/{} telemetry={}/{} incomplete={} gate={:?} mechanism={:?}",ic.official_shots_hit,ic.official_shots_fired,shot_hits,report.shot_events.len(),ic.telemetry_shots_hit,ic.telemetry_shots_fired,ic.incomplete_frames(),d.gate.status,d.mechanism);
    assert_eq!(shot_hits,20);
    assert_eq!(report.shot_events.len(),20);
    assert_eq!(d.gate.status,GateStatus::Abstained,"明显选择性缺少逐发事件的完整总账不能直接授权完整局内诊断样本");
}
