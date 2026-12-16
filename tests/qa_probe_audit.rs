//! 审计确认缺陷的复现探针（均走公开 API / 真实文件入口；写队列时挂 `#[ignore]`，修复后移除忽略）。
use std::path::PathBuf;

use kovaaks_telemetry::collector::perf_watcher::{
    parse_iso8601_epoch_ms, parse_stats_csv_standalone,
};
use kovaaks_telemetry::collector::sensitivity::{
    compute_cm_per_360_with_fov, parse_weaponsettings_ini, DetectedKovaaksSens,
};
use kovaaks_telemetry::gui::settings::{resolve_effective_sensitivity_meta, AppSettings};
use kovaaks_telemetry::replay_recorder::{build_session_replay, MAX_REPLAY_FRAMES};
use kovaaks_telemetry::temp_util::StagingTempDir;
use kovaaks_telemetry::types::{BotSnapshot, WorldFrameSnapshot};

// ---------------------------------------------------------------------------
// QA-BUG-011：零灵敏度合法化与「0 = 未设置」哨兵冲突
// ---------------------------------------------------------------------------

#[test]
fn qa_bug_011_zero_sens_must_not_be_treated_as_unset() {
    let s = AppSettings {
        mouse_dpi: 800,
        horizontal_sens: 0.0,
        manual_sens_is_zero: true,
        sens_scale: "gta5".to_string(),
        fov_deg: 103.0,
        ..Default::default()
    };

    let expected_cm = compute_cm_per_360_with_fov(800, 0.0, "gta5", 103.0).unwrap();
    println!("[QA-BUG-011] 设置页预览 pill 用 0 灵敏度算得 {expected_cm} cm/360");

    let meta = resolve_effective_sensitivity_meta(&s, None);
    println!("[QA-BUG-011] resolve(None detected) = {:?}", meta);
    assert!(
        meta.is_some(),
        "手动 0 灵敏度（gta5 合法值）被当成未设置：resolve 返回 None"
    );

    let detected = DetectedKovaaksSens {
        horizontal_sens: 0.35,
        sens_scale: "valorant".to_string(),
        source_path: PathBuf::from("weaponsettings.ini"),
        dpi: Some(1600),
    };
    let meta2 = resolve_effective_sensitivity_meta(&s, Some(&detected));
    println!("[QA-BUG-011] resolve(Some detected) = {:?}", meta2);
    let m2 = meta2.expect("应解析手动 0 灵敏度");
    assert_eq!(
        m2.source, "manual_settings",
        "手动 0 灵敏度被当作未设置而回退自动探测：scale={} sens={} cm={}",
        m2.sens_scale, m2.horizontal_sens, m2.cm_per_360
    );
    assert!(
        (m2.cm_per_360 - expected_cm).abs() < 0.01,
        "cm 错算: {} vs {}",
        m2.cm_per_360,
        expected_cm
    );

    // 自动读取 weaponsettings.ini 同样把 0 灵敏度丢弃
    let ini = "[WeaponSettings]\nHorizontalSens=0.000000\nSensScale=GTA 5\n";
    println!(
        "[QA-BUG-011] parse_weaponsettings_ini = {:?}",
        parse_weaponsettings_ini(ini)
    );
    assert!(
        parse_weaponsettings_ini(ini).is_some(),
        "自动读取 weaponsettings.ini 时 GTA5 的合法 0 灵敏度被丢弃"
    );

    // 显式 manual_sens_is_zero=false（自动跟踪态）不得在探测丢失或比例变化时误升为 manual_settings
    let auto_s = AppSettings {
        mouse_dpi: 800,
        horizontal_sens: 0.0,
        manual_sens_is_zero: false,
        sens_scale: "pubg".to_string(),
        ..Default::default()
    };
    assert!(resolve_effective_sensitivity_meta(&auto_s, None).is_none());
    let auto_meta = resolve_effective_sensitivity_meta(&auto_s, Some(&detected)).unwrap();
    assert_eq!(auto_meta.source, "auto_weaponsettings_ini");
}

// ---------------------------------------------------------------------------
// QA-BUG-015：回放环形截断把末帧状态烘焙到新队首
// ---------------------------------------------------------------------------

fn replay_frame(t_ms: f64, with_second: bool) -> WorldFrameSnapshot {
    let mut f = WorldFrameSnapshot {
        timestamp_ms: t_ms,
        cam_pos: [0.0, 0.0, 0.0],
        cam_rot: [0.0, 0.0, 0.0],
        cam_fov: 103.0,
        active_bots_count: if with_second { 2 } else { 1 },
        ..Default::default()
    };
    f.bots[0] = BotSnapshot {
        actor_id: 101,
        pos: [500.0, 0.0, 0.0],
        radius: 30.0,
        half_height: 30.0,
        collider_kind: 0,
        health: 100.0,
        max_health: 100.0,
        ..Default::default()
    };
    if with_second {
        f.bots[1] = BotSnapshot {
            actor_id: 202,
            pos: [900.0, 200.0, 0.0],
            radius: 45.0,
            half_height: 45.0,
            collider_kind: 0,
            health: 100.0,
            max_health: 100.0,
            ..Default::default()
        };
    }
    f
}

#[test]
fn qa_bug_015_truncated_replay_front_state_must_match_source_time() {
    // 源帧：前 500 帧双靶 → 中段 19500 帧单靶 → 末 1000 帧重新双靶。
    // 截断后新队首位于第 1000 帧（源时刻 8000ms），该时刻真实存活集合 = 单靶。
    let total = MAX_REPLAY_FRAMES + 1000;
    let frames: Vec<WorldFrameSnapshot> = (0..total)
        .map(|i| replay_frame(i as f64 * 8.0, !(500..20000).contains(&i)))
        .collect();
    let replay = build_session_replay(&frames, "Long Run", 0, false).expect("应能生成回放");
    assert!(replay.is_truncated_window, "应触发环形截断");
    assert_eq!(replay.frames.len(), MAX_REPLAY_FRAMES);
    let first = &replay.frames[0];
    println!(
        "[QA-BUG-015] source_start_ms={:?} first.alive={:?} catalog={}",
        replay.source_start_ms,
        first.4,
        replay.target_catalog.len()
    );
    assert_eq!(
        first.4.len(),
        1,
        "截断后新队首存活集合应等于源窗口起点时刻（单靶），实际被末帧双靶状态覆盖: {:?}",
        first.4
    );
}

// ---------------------------------------------------------------------------
// QA-BUG-016：CSV-only 长局 timestamp_utc 被 300s 上限截断
// ---------------------------------------------------------------------------

#[test]
fn qa_bug_016_csv_only_long_run_timestamp_span_not_clamped_to_300s() {
    let dir = StagingTempDir::with_prefix("kw-qa-csv-long-").unwrap();
    let csv_path = dir.path().join("Long Stats.csv");
    std::fs::write(
        &csv_path,
        "Scenario,Long Run\nScore,100\nKills,10\nHit Count,10\nMiss Count,0\nFight Time,390.0\n",
    )
    .unwrap();
    let summary = parse_stats_csv_standalone(&csv_path).unwrap();
    let end_ms = summary.wall_end_epoch_ms.expect("应有落盘时间") as u64;
    let start_ms = parse_iso8601_epoch_ms(&summary.timestamp_utc).expect("应写出 ISO 时间戳");
    let span_sec = (end_ms.saturating_sub(start_ms)) as f64 / 1000.0;
    println!(
        "[QA-BUG-016] duration={} wall_end={} ts={} span_sec={span_sec}",
        summary.duration_sec, end_ms, summary.timestamp_utc
    );
    assert!(
        (span_sec - 390.0).abs() <= 2.0,
        "390s 长局起点应回推约 390s，实际仅回推 {span_sec}s（被 300s 上限钳制）"
    );
}

// ---------------------------------------------------------------------------
// QA-BUG-029：非有限相机旋转/坐标 + 开火帧触发 lock_intended_target 空切片 panic
// ---------------------------------------------------------------------------

#[test]
fn qa_bug_029_non_finite_camera_frame_must_not_panic_export() {
    let mut f0 = WorldFrameSnapshot {
        timestamp_ms: 0.0,
        cam_pos: [0.0, 0.0, 0.0],
        cam_rot: [0.0, 0.0, 0.0],
        cam_fov: 103.0,
        active_bots_count: 1,
        shots_fired_total: 0,
        weapon_counter_valid: true,
        weapon_actor_id: 7,
        ..Default::default()
    };
    f0.bots[0] = BotSnapshot {
        actor_id: 42,
        pos: [500.0, 0.0, 0.0],
        radius: 30.0,
        half_height: 30.0,
        collider_kind: 0,
        health: 100.0,
        max_health: 100.0,
        ..Default::default()
    };
    let mut f1 = f0;
    f1.timestamp_ms = 2.0;
    f1.shots_fired_total = 1;
    f1.cam_rot = [f32::NAN, 0.0, 0.0];
    let frames = vec![f0, f1];
    let result = std::panic::catch_unwind(|| {
        let _ = kovaaks_telemetry::analyze_session(&frames, None);
    });
    println!(
        "[QA-BUG-029] cam_rot NaN + shot frame: catch_unwind is_ok={}",
        result.is_ok()
    );
    assert!(
        result.is_ok(),
        "非有限相机旋转导致 analyze_session panic（导出线程崩溃）"
    );
}

// ---------------------------------------------------------------------------
// QA-BUG-034：官方 0 击杀时非光束分支仍泄漏启发式伪击杀到过杀/疲劳分段 TTK
// ---------------------------------------------------------------------------

#[test]
fn qa_bug_034_zero_official_kills_must_not_leak_into_overkill_and_fatigue_ttk() {
    use kovaaks_telemetry::types::OfficialPerfSummary;
    let base_bot = BotSnapshot {
        actor_id: 6001,
        pos: [1000.0, 0.0, 0.0],
        vel: [0.0, 200.0, 0.0],
        radius: 50.0,
        half_height: 50.0,
        collider_kind: 0,
        health: 100.0,
        max_health: 100.0,
    };
    let mut frames = Vec::with_capacity(200);
    let mut fired = 0u32;
    let mut hit = 0u32;
    for i in 0..200 {
        let mut bot = base_bot;
        if i == 20 || i == 80 || i == 110 || i == 150 {
            fired += 1;
            hit += 1;
        }
        if (80..150).contains(&i) {
            bot.pos = [1000.0, 400.0, 0.0];
        } else if i >= 150 {
            bot.pos = [1000.0, -400.0, 0.0];
        }
        let mut f = WorldFrameSnapshot {
            timestamp_ms: i as f64 * 2.0,
            cam_pos: [0.0, 0.0, 0.0],
            cam_rot: [0.0, 0.0, 0.0],
            cam_fov: 103.0,
            active_bots_count: 1,
            shots_fired_total: fired,
            shots_hit_total: hit,
            weapon_counter_valid: true,
            weapon_actor_id: 7,
            ..Default::default()
        };
        f.bots[0] = bot;
        frames.push(f);
    }
    let perf = OfficialPerfSummary {
        perf_file_matched: true,
        scenario_name: "VT Controlsphere Viscose Easier".to_string(),
        scenario_hash: "2458be04be3c4d6923295d790c3e7e06".to_string(),
        timestamp_utc: "2026-11-22T20:32:57Z".to_string(),
        duration_sec: 0.4,
        official_shots_fired: 4,
        official_shots_hit: 4,
        official_kills: 0,
        official_score: 400.0,
        ..Default::default()
    };
    let report = kovaaks_telemetry::analyze_session(&frames, Some(&perf));
    let seg_ttk: Vec<f32> = report
        .intra_run_fatigue_segments
        .iter()
        .map(|s| s.avg_ttk_ms)
        .collect();
    println!(
        "[QA-BUG-034] kills={} ttk=({},{},{}) overkill={} seg_ttk={:?}",
        report.overall_summary.kills_total,
        report.overall_summary.avg_ttk_ms,
        report.overall_summary.median_ttk_ms,
        report.overall_summary.p90_ttk_ms,
        report.target_switching.avg_overkill_stop_delay_ms,
        seg_ttk
    );
    assert_eq!(report.overall_summary.kills_total, 0);
    assert_eq!(
        report.target_switching.avg_overkill_stop_delay_ms, 0.0,
        "官方 0 击杀局不得由启发式伪击杀派生过杀停火延迟"
    );
    assert!(
        seg_ttk.iter().all(|v| *v == 0.0),
        "官方 0 击杀局疲劳分段 avg_ttk_ms 必须为 0：{:?}",
        seg_ttk
    );
}

// ---------------------------------------------------------------------------
// QA-BUG-035：180° 反向开火的投影落到靶心 (r_norm≈0)
// ---------------------------------------------------------------------------

#[test]
fn qa_bug_035_backward_shot_must_not_project_to_bullseye() {
    let mut frames = Vec::new();
    for i in 0..10u32 {
        let mut f = WorldFrameSnapshot {
            timestamp_ms: i as f64 * 2.0,
            cam_pos: [0.0, 0.0, 0.0],
            cam_rot: [0.0, 180.0, 0.0],
            cam_fov: 103.0,
            active_bots_count: 1,
            shots_fired_total: if i >= 3 { 1 } else { 0 },
            weapon_counter_valid: true,
            weapon_actor_id: 7,
            ..Default::default()
        };
        f.bots[0] = BotSnapshot {
            actor_id: 42,
            pos: [1000.0, 0.0, 0.0],
            radius: 30.0,
            half_height: 30.0,
            collider_kind: 0,
            health: 100.0,
            max_health: 100.0,
            ..Default::default()
        };
        frames.push(f);
    }
    let report = kovaaks_telemetry::analyze_session(&frames, None);
    let shot = report.shot_events.first().expect("应产生一发逐发记录");
    println!(
        "[QA-BUG-035] is_hit={} r_norm={} u={} v={} radial={:?}",
        shot.is_hit, shot.r_norm, shot.u_norm, shot.v_norm, report.accuracy_heatmap.radial_zone_pct
    );
    assert!(
        shot.r_norm > 1.5,
        "180° 反向脱靶不应投影到 r_norm≈0 靶心（r_norm={}，bullseye={}%）",
        shot.r_norm,
        report.accuracy_heatmap.radial_zone_pct.bullseye_0_to_0_33
    );
    assert_eq!(
        report.accuracy_heatmap.radial_zone_pct.bullseye_0_to_0_33,
        0.0
    );
    assert_eq!(
        report.accuracy_heatmap.radial_zone_pct.far_miss_gt_1_5,
        100.0
    );
    assert_eq!(report.accuracy_heatmap.miss_direction_rose_deg.w_180, 0.0);
    assert_eq!(
        report.accuracy_heatmap.quadrant_distribution_pct.top_left,
        0.0
    );
    assert_eq!(
        report
            .accuracy_heatmap
            .quadrant_distribution_pct
            .bottom_left,
        0.0
    );
    assert_eq!(report.accuracy_heatmap.miss_centroid.u, 0.0);
}

// ---------------------------------------------------------------------------
// QA-BUG-036：光束疲劳分段 acc_pct 跨段边界归属错误，可 >100%
// ---------------------------------------------------------------------------

#[test]
fn qa_bug_036_beam_fatigue_segment_acc_must_stay_within_100() {
    let mut frames = Vec::with_capacity(3001);
    let mut fired = 0u32;
    let mut hit = 0u32;
    for i in 0..3001u32 {
        if i == 1999 {
            fired += 1;
        } else if i == 2000 {
            hit += 1;
        } else if i >= 10 && (i - 10) % 10 == 0 {
            fired += 1;
            hit += 1;
        }
        let mut f = WorldFrameSnapshot {
            timestamp_ms: i as f64 * 2.0,
            cam_pos: [0.0, 0.0, 0.0],
            cam_rot: [0.0, 0.0, 0.0],
            cam_fov: 103.0,
            active_bots_count: 1,
            shots_fired_total: fired,
            shots_hit_total: hit,
            weapon_counter_valid: true,
            weapon_actor_id: 7,
            ..Default::default()
        };
        f.bots[0] = BotSnapshot {
            actor_id: 42,
            pos: [1000.0, 0.0, 0.0],
            radius: 30.0,
            half_height: 30.0,
            collider_kind: 0,
            health: 100.0,
            max_health: 100.0,
            ..Default::default()
        };
        frames.push(f);
    }
    let report = kovaaks_telemetry::analyze_session(&frames, None);
    let segs: Vec<f32> = report
        .intra_run_fatigue_segments
        .iter()
        .map(|s| s.acc_pct)
        .collect();
    println!(
        "[QA-BUG-036] is_beam={} segs={:?}",
        report.is_beam_tracking_session, segs
    );
    assert!(report.is_beam_tracking_session, "应判为光束");
    assert_eq!(segs.len(), 3, "应产出 3 个疲劳分段：{segs:?}");
    assert!(
        segs.iter()
            .all(|v| v.is_finite() && *v >= 0.0 && *v <= 100.0),
        "疲劳分段 acc_pct 越界（>100%）：{:?}",
        segs
    );
}
