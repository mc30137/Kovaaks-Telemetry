//! 红队定向测试 B：机制切换 / 连续性守卫 / 冷启动外部输入（真实数据锚定）。
//!
//! 覆盖三个高危面：
//! - **面 2（光束签名三新增连续性守卫）**：`ai_coach_schema.rs` 给签名三叠加了
//!   「覆盖率 ≥ 50%」+「断档占比 ≤ 35%」两条守卫。必须验证**真实慢放光束时间轴不被误伤**，
//!   且离散点射仍被阻断（互为约束对）。
//! - **面 3（多武器 / 换弹计数器基线）**：BUG-PATTERN-04 复发核查。
//! - **面 4（冷启动外部输入）**：`parse_timestamp_utc_to_epoch_ms` 的 `str::get()` 改造
//!   与历史 JSON 的 `#[serde(default)]` 向后兼容（BUG-PATTERN-01 / 06 / 11）。
//!
//! **真实数据锚定**（不凭空造数）：
//! - 真实会话 `KOVAAKS_SLOWMO_FIXTURE`：
//!   其 `shot_events[].t_ms` 由与 `detect_fire_mode` **完全相同**的计数器增量
//!   检测逻辑产出（`projection_3d.rs::detect_and_project_shots` 与 `ai_coach_schema.rs`
//!   的 `inc_timestamps` 采集逐条同构），因此可无损还原该局的真实开火事件时间轴。
//! - 真实场景 `Skeet Tracking.sce`（本机已安装）：`time_between_shots_s = 0.05`、
//!   `hits_to_kill = 14`、`instances = 4`、`min_respawn_s ≈ 0`，用于构造**物理可达**的
//!   定频点射边界工况。
//!
//! 红线：全程只读真实会话 / 场景；合成帧仅在内存中；不写 `output/sessions/`。

use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;

use kovaaks_telemetry::analyze_session;
use kovaaks_telemetry::gui::data::parse_timestamp_utc_to_epoch_ms;
use kovaaks_telemetry::types::{
    AiCoachSessionReport, BotSnapshot, OfficialPerfSummary, WorldFrameSnapshot,
};

// ---------------------------------------------------------------------------
// 真实会话定位（只读）
// ---------------------------------------------------------------------------

/// 本机真实慢放光束会话（`SmoothBot Invincible Goated 75%`）。
/// 该局由 v1.3.8 之前的二进制导出（`duration_sec = 45.0` 未做 time_scale 还原、
/// `is_beam_tracking_session = false`），其 `shot_events` 保留了完整的真实开火事件时间轴。
fn load_slowmo_beam_report() -> Option<AiCoachSessionReport> {
    // 未配置时允许公开仓独立测试；已配置的样本不可用时，不能把跳过计作通过。
    let path = PathBuf::from(std::env::var_os("KOVAAKS_SLOWMO_FIXTURE")?);
    assert!(
        path.is_file(),
        "KOVAAKS_SLOWMO_FIXTURE 已设置，但未指向有效文件"
    );
    let text = fs::read_to_string(path).expect("无法读取 KOVAAKS_SLOWMO_FIXTURE");
    Some(serde_json::from_str(&text).expect("KOVAAKS_SLOWMO_FIXTURE 不是有效的会话报告"))
}

// ---------------------------------------------------------------------------
// 合成帧工具（500Hz 物理可达状态）
// ---------------------------------------------------------------------------

/// `SmoothBot Invincible Goated 75%` 的真实靶标参数（取自 `.sce`：radius 72 / maxHealth 300）。
fn real_smoothbot() -> BotSnapshot {
    BotSnapshot {
        actor_id: 0x5000_0001,
        pos: [1000.0, 0.0, 100.0],
        vel: [0.0, 0.0, 0.0],
        radius: 72.0,
        half_height: 72.0,
        health: 300.0,
        max_health: 300.0,
        collider_kind: 0,
    }
}

/// 按给定开火事件时刻表合成 500Hz 帧序列。
///
/// - `fire_times_ms` 必须升序；每个事件对应一次 `shots_fired_total` +1。
/// - `hit_flags[i] == true` 时同一帧 `shots_hit_total` +1。
/// - `weapon_actor_id` 全程同一实例（真实单武器对局）。
fn build_frames_from_fire_times(
    window_ms: f64,
    fire_times_ms: &[f64],
    hit_flags: &[bool],
    weapon_actor_id: u64,
) -> Vec<WorldFrameSnapshot> {
    let bot = real_smoothbot();
    let dt = 2.0f64; // 500Hz
    let steps = (window_ms / dt).ceil() as usize;
    let mut frames = Vec::with_capacity(steps + 1);
    let mut fired = 0u32;
    let mut hit = 0u32;
    let mut next_event = 0usize;

    for step in 0..=steps {
        let t_ms = step as f64 * dt;
        while next_event < fire_times_ms.len() && fire_times_ms[next_event] <= t_ms {
            fired += 1;
            if hit_flags.get(next_event).copied().unwrap_or(false) {
                hit += 1;
            }
            next_event += 1;
        }
        // 靶标在视野内小幅横移，模拟真实跟靶（使 tracking_analysis 可用）
        let bot_pos = [
            1000.0,
            (t_ms / 1000.0 * std::f64::consts::PI).sin() as f32 * 40.0,
            100.0,
        ];
        let mut b = bot;
        b.pos = bot_pos;
        frames.push(WorldFrameSnapshot {
            timestamp_ms: t_ms,
            cam_pos: [0.0, 0.0, 100.0],
            cam_rot: [0.0, 0.0, 0.0],
            cam_fov: 103.0,
            mouse_dx: 0,
            mouse_dy: 0,
            raw_input_events: step as u64,
            capture_gap: false,
            lmb_pressed: false,
            shots_fired_total: fired,
            shots_hit_total: hit,
            damage_total: 0.0,
            active_bots_count: 1,
            bots: {
                let mut arr = [BotSnapshot::default(); 16];
                arr[0] = b;
                arr
            },
            weapon_counter_valid: true,
            weapon_actor_id,
            ..Default::default()
        });
    }
    frames
}

/// 构造「定频自动武器 + 逐靶点射」的开火时刻表。
///
/// 参数取自真实场景 `Skeet Tracking.sce`：`time_between_shots_s = 0.05`、`hits_to_kill = 14`。
/// 每击杀一个靶需 `shots_per_kill` 发连续射击，击杀后 `pause_ms` 毫秒用于转火（期间不开火）。
fn build_burst_fire_times(
    interval_ms: f64,
    shots_per_kill: usize,
    pause_ms: f64,
    kills: usize,
) -> Vec<f64> {
    let mut times = Vec::new();
    let mut t = 100.0;
    for _ in 0..kills {
        for _ in 0..shots_per_kill {
            times.push(t);
            t += interval_ms;
        }
        t += pause_ms;
    }
    times
}

// ---------------------------------------------------------------------------
// 面 2 · 用例 1：真实慢放光束事件时间轴必须仍判为连续光束（守卫不得误伤）
// ---------------------------------------------------------------------------

#[test]
fn real_slowmo_beam_timeline_must_still_be_detected_as_beam() {
    let Some(report) = load_slowmo_beam_report() else {
        assert_pure_beam(61.59);
        return;
    };

    let fire_times: Vec<f64> = report.shot_events.iter().map(|s| s.t_ms).collect();
    let hit_flags: Vec<bool> = report.shot_events.iter().map(|s| s.is_hit).collect();
    assert!(
        fire_times.len() >= 30,
        "真实会话事件数不足以进入光束判定：{}",
        fire_times.len()
    );

    let window_ms = fire_times.last().copied().unwrap_or(0.0) + 50.0;
    let frames = build_frames_from_fire_times(window_ms, &fire_times, &hit_flags, 0xA11CE);
    let perf = OfficialPerfSummary {
        perf_file_matched: true,
        scenario_name: report.session_meta.scenario_name.clone(),
        duration_sec: report.session_meta.duration_sec,
        official_shots_fired: report.session_meta.integrity_check.official_shots_fired,
        official_shots_hit: report.session_meta.integrity_check.official_shots_hit,
        official_kills: 0,
        ..Default::default()
    };

    let out = analyze_session(&frames, Some(&perf));

    println!(
        "[真实时间轴] 事件={} 中位间隔≈{:.2}ms 帧数={} 窗口={:.1}s",
        fire_times.len(),
        {
            let mut iv: Vec<f64> = fire_times.windows(2).map(|w| w[1] - w[0]).collect();
            iv.sort_by(|a, b| a.partial_cmp(b).unwrap());
            iv[iv.len() / 2]
        },
        frames.len(),
        window_ms / 1000.0
    );
    println!(
        "[判定结果] is_beam_tracking_session={} shot_events={} telemetry_fired={}",
        out.is_beam_tracking_session,
        out.shot_events.len(),
        out.session_meta.integrity_check.telemetry_shots_fired
    );

    assert!(
        out.is_beam_tracking_session,
        "真实慢放光束会话（SmoothBot Invincible Goated 75%，中位 61.59ms、规律性 99.7%、覆盖率 99.8%、断档 0%）\
         的事件时间轴在新增连续性守卫后被误判为非光束：逐发口径会污染 shot_events / 甩枪 / 反应漏斗 / 八方向 / 点击牵拉"
    );
}

// ---------------------------------------------------------------------------
// 面 2 · 用例 2（互为约束）：真实场景参数的定频点射 + 高断档必须不判光束
// ---------------------------------------------------------------------------

#[test]
fn real_scenario_fixed_rate_bursts_with_high_silence_must_not_be_beam() {
    // `Skeet Tracking.sce`：tbs = 50ms、hits_to_kill = 14 → 每击杀 14 发（13 个间隔 = 650ms）
    let interval_ms = 50.0;
    let shots_per_kill = 14;
    // 转火停顿 1000ms（4 个靶同时在场、respawn ≈ 0，停顿完全由玩家转火耗时决定）
    let pause_ms = 1000.0;
    let fire_times = build_burst_fire_times(interval_ms, shots_per_kill, pause_ms, 20);
    let hit_flags = vec![true; fire_times.len()];
    let window_ms = fire_times.last().copied().unwrap_or(0.0) + 50.0;
    let frames = build_frames_from_fire_times(window_ms, &fire_times, &hit_flags, 0xB0B);

    let out = analyze_session(&frames, None);

    // 断档占比 = 1000 / (650 + 1000) ≈ 60.6%
    println!(
        "[定频点射] 事件={} 间隔={}ms 每击杀={}发 停顿={}ms 断档占比≈{:.1}% → is_beam={} shot_events={}",
        fire_times.len(),
        interval_ms,
        shots_per_kill,
        pause_ms,
        1000.0 / (13.0 * interval_ms + pause_ms) * 100.0,
        out.is_beam_tracking_session,
        out.shot_events.len()
    );

    assert!(
        !out.is_beam_tracking_session,
        "定频 50ms 点射（14 发/击杀 + 1s 转火停顿，断档 ≈ 60%）被误判为连续光束，逐发数据被清空"
    );
    assert!(
        out.shot_events.len() == 280 && !out.session_meta.integrity_check.mixed_weapon_mechanism,
        "非光束会话必须保留逐发 shot_events"
    );
}

// ---------------------------------------------------------------------------
#[test]
fn silence_ratio_boundary_is_conflicting() {
    for pause_ms in [348.0, 350.0, 352.0, 400.0] {
        let times = build_burst_fire_times(50.0, 14, pause_ms, 20);
        let frames = build_frames_from_fire_times(times[279] + 50.0, &times, &[true; 280], 1);
        let report = analyze_session(&frames, None);
        assert_suppressed(&report);
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_fired,
            280
        );
    }
}

// 面 3 · 用例 4：局中切换武器实例（真实多武器场景）→ 计数器跨度不得归因漂移
// ---------------------------------------------------------------------------

#[test]
fn mid_session_weapon_switch_must_not_corrupt_counter_span() {
    let bot = real_smoothbot();
    let dt = 2.0f64;
    let weapon_a: u64 = 0xAAAA_0001;
    let weapon_b: u64 = 0xBBBB_0002;

    // 0–10s 用武器 A（半自动，人手点击节奏 500ms）打 20 发；
    // 10–20s 换武器 B（半自动，500ms）打 20 发。
    // 两把都是**真实点击射速**（实机 1wall6Targets 中位 563ms），不落入任何光束签名区间，
    // 因此本用例只检验「跨武器实例的计数器跨度归因」。
    let mut frames = Vec::new();
    let mut fired_a = 0u32;
    let mut fired_b = 0u32;
    let steps = 10_000usize; // 20s @ 500Hz，t 最大 20000ms
    for step in 0..=steps {
        let t_ms = step as f64 * dt;
        let (weapon, fired) = if t_ms <= 10_000.0 {
            // t = 10000ms 时恰好累计到 20
            fired_a = ((t_ms / 500.0) as u32).min(20);
            (weapon_a, fired_a)
        } else {
            // t = 20000ms 时恰好累计到 20
            fired_b = (((t_ms - 10_000.0) / 500.0) as u32).min(20);
            (weapon_b, fired_b)
        };
        let mut b = bot;
        b.pos = [1000.0, 0.0, 100.0];
        frames.push(WorldFrameSnapshot {
            timestamp_ms: t_ms,
            cam_pos: [0.0, 0.0, 100.0],
            cam_rot: [0.0, 0.0, 0.0],
            cam_fov: 103.0,
            mouse_dx: 0,
            mouse_dy: 0,
            raw_input_events: step as u64,
            capture_gap: false,
            lmb_pressed: false,
            shots_fired_total: fired,
            shots_hit_total: fired / 2,
            damage_total: 0.0,
            active_bots_count: 1,
            bots: {
                let mut arr = [BotSnapshot::default(); 16];
                arr[0] = b;
                arr
            },
            weapon_counter_valid: true,
            weapon_actor_id: weapon,
            ..Default::default()
        });
    }

    let out = analyze_session(&frames, None);
    let fired_span = out.session_meta.integrity_check.telemetry_shots_fired;
    assert_eq!(out.shot_events.len(), 40);
    assert!(!out.session_meta.integrity_check.mixed_weapon_mechanism);
    println!(
        "[多武器] A 打 {} 发 + B 打 {} 发 → telemetry_shots_fired={} （期望 40）",
        fired_a, fired_b, fired_span
    );

    assert_eq!(
        fired_span, 40,
        "局中切换武器实例后计数器跨度归因错误：武器 A 的 20 发与武器 B 的 20 发应合计 40"
    );
    assert!(
        !out.is_beam_tracking_session,
        "两把点击射速武器的切换局不得被判为连续光束"
    );
}

// ---------------------------------------------------------------------------
// 面 3 · 用例 5：同一武器实例计数器回落（换弹重建实例）→ 不得下溢或丢增量
// ---------------------------------------------------------------------------

#[test]
fn same_actor_counter_reset_must_not_underflow_or_lose_increments() {
    let bot = real_smoothbot();
    let dt = 2.0f64;
    let weapon: u64 = 0xDDDD_0003;

    // 0–10s 计数 0→20（半自动 500ms 节奏）；10s 处同 actor 归零（换弹重建实例）；
    // 10–20s 重新 0→20（500ms 节奏）。两段都是真实点击射速。
    let mut frames = Vec::new();
    let steps = 10_000usize;
    for step in 0..=steps {
        let t_ms = step as f64 * dt;
        let fired = if t_ms <= 10_000.0 {
            ((t_ms / 500.0) as u32).min(20)
        } else {
            (((t_ms - 10_000.0) / 500.0) as u32).min(20)
        };
        let mut b = bot;
        b.pos = [1000.0, 0.0, 100.0];
        frames.push(WorldFrameSnapshot {
            timestamp_ms: t_ms,
            cam_pos: [0.0, 0.0, 100.0],
            cam_rot: [0.0, 0.0, 0.0],
            cam_fov: 103.0,
            mouse_dx: 0,
            mouse_dy: 0,
            raw_input_events: step as u64,
            capture_gap: false,
            lmb_pressed: false,
            shots_fired_total: fired,
            shots_hit_total: fired / 2,
            damage_total: 0.0,
            active_bots_count: 1,
            bots: {
                let mut arr = [BotSnapshot::default(); 16];
                arr[0] = b;
                arr
            },
            weapon_counter_valid: true,
            weapon_actor_id: weapon,
            ..Default::default()
        });
    }

    let out = analyze_session(&frames, None);
    let fired_span = out.session_meta.integrity_check.telemetry_shots_fired;
    assert_eq!(out.shot_events.len(), 40);
    assert!(!out.session_meta.integrity_check.mixed_weapon_mechanism);
    println!(
        "[同 actor 回落] 20 发后归零再打 20 发 → telemetry_shots_fired={} shot_events={}",
        fired_span,
        out.shot_events.len()
    );

    assert_eq!(
        fired_span, 40,
        "同一武器实例计数器回落（20→0→20）后跨度应重置高水位并累计为 40，不得下溢或丢失回落后的增量"
    );
    assert!(
        out.session_meta.integrity_check.telemetry_shots_hit <= fired_span,
        "命中数不得超过开火数"
    );
}

// ---------------------------------------------------------------------------
// 面 4 · 用例 6：冷启动扫描的外部时间戳不得 panic（BUG-PATTERN-01 复发核查）
// ---------------------------------------------------------------------------

#[test]
fn cold_start_timestamp_parser_must_never_panic_on_external_input() {
    // 覆盖：非 ASCII 落在字节切片边界、多字节字符、emoji、超长、空、纯 ASCII 合法值。
    let cases: Vec<String> = vec![
        String::new(),
        " ".into(),
        "2026-12-09".into(),
        "2026-12-09T11:11:43Z".into(),
        "2026-12-09 11:11:43".into(),
        "2026-12-09T11:11:43.123Z".into(),
        "2026-12-09T11:11:43+08:00".into(),
        "2026-12-09T11:11:43-05:00".into(),
        "2026-12-09T11:11:4中".into(),
        "2026-12-09T11:11:43中".into(),
        "2026-12-09T11:11:43.中".into(),
        "2026-12-09T11:11:43.12中".into(),
        "2026-12-09T11:11:43+中8:00".into(),
        "2026-12-09T11:11:43+08:0中".into(),
        "2026-12-09T11:11:43😀".into(),
        "中2026-12-09T11:11:43Z".into(),
        "2026-12-09T11:11:43Z中".into(),
        "２０２６-１２-０９T１１:１１:４３Z".into(),
        "2026-12-09T11:11:43\u{0}".into(),
        "2026-12-09T11:11:43".repeat(200),
        "中文项目名 2026-12-09T11:11:43Z".into(),
        "\u{feff}2026-12-09T11:11:43Z".into(),
    ];

    let mut panicked: Vec<String> = Vec::new();
    for case in &cases {
        let r = catch_unwind(AssertUnwindSafe(|| parse_timestamp_utc_to_epoch_ms(case)));
        if r.is_err() {
            panicked.push(case.clone());
        }
    }
    assert!(
        panicked.is_empty(),
        "外部时间戳输入触发了 panic（冷启动扫描历史目录会整体崩溃）：\n{:?}",
        panicked
    );

    // 合法值必须仍能正确解析（`str::get()` 改造不得误伤正常路径）
    // 期望值由 `DateTimeOffset.Parse("2026-12-09T11:11:43Z")` 独立换算：1796814703000
    let valid = "2026-12-09T11:11:43Z";
    assert_eq!(
        parse_timestamp_utc_to_epoch_ms(valid),
        Some(1_796_814_703_000),
        "合法 ISO-8601 UTC 时间戳必须解析为正确 epoch 毫秒"
    );
    println!(
        "[时间戳] {} 个外部输入全部零 panic；合法值解析正确",
        cases.len()
    );
}

// ---------------------------------------------------------------------------
// 面 4 · 用例 7：历史 JSON 兼容后加字段缺失，但拒绝非法 null
// ---------------------------------------------------------------------------

#[test]
fn legacy_session_json_missing_later_added_fields_must_still_load() {
    // 合成旧版结构快照；不读取或提交个人对局，夹具缺失时直接编译失败。
    let text = include_str!("fixtures/synthetic_legacy_session.json");
    let mut v: serde_json::Value = serde_json::from_str(text).expect("旧版合成会话必须是合法 JSON");

    // 顶层后加字段
    for key in ["is_beam_tracking_session", "replay_file"] {
        v.as_object_mut().map(|o| o.remove(key));
    }
    // session_meta 后加字段
    if let Some(meta) = v.get_mut("session_meta").and_then(|m| m.as_object_mut()) {
        for key in ["scenario_budget_sec", "sensitivity"] {
            meta.remove(key);
        }
        if let Some(ic) = meta
            .get_mut("integrity_check")
            .and_then(|i| i.as_object_mut())
        {
            for key in [
                "incomplete_frame_data",
                "opening_baseline_compensated_fired",
                "opening_baseline_compensated_hit",
                "duration_unverified",
            ] {
                ic.remove(key);
            }
        }
    }
    let stripped = serde_json::to_string(&v).expect("重新序列化");

    let r = catch_unwind(AssertUnwindSafe(|| {
        serde_json::from_str::<AiCoachSessionReport>(&stripped)
    }));
    assert!(r.is_ok(), "删掉后加字段的历史 JSON 反序列化触发了 panic");
    let parsed = r.unwrap();
    assert!(
        parsed.is_ok(),
        "删掉后加字段的历史 JSON 反序列化失败（读取历史存档会整局丢失）：{:?}",
        parsed.err()
    );
    println!("[历史 JSON] 合成会话移除后加字段后仍成功加载");

    let mut invalid: serde_json::Value = serde_json::from_str(text).unwrap();
    invalid["overall_summary"]["accuracy_pct"] = serde_json::Value::Null;
    assert!(serde_json::from_value::<AiCoachSessionReport>(invalid).is_err());
    let old = parsed.unwrap();
    assert!(!old.session_meta.integrity_check.mixed_weapon_mechanism);
    assert!(!serde_json::to_string(&old)
        .unwrap()
        .contains("mixed_weapon_mechanism"));
}

fn assert_pure_beam(dt: f64) {
    let times: Vec<_> = (1..=160).map(|i| dt * i as f64).collect();
    let frames = build_frames_from_fire_times(dt * 161., &times, &[true; 160], 42);
    let report = analyze_session(&frames, None);
    assert!(report.is_beam_tracking_session);
    assert!(report.shot_events.is_empty());
    assert_eq!(report.session_meta.integrity_check.telemetry_shots_hit, 160);
    assert!(!serde_json::to_string(&report)
        .unwrap()
        .contains("mixed_weapon_mechanism"));
}

#[test]
fn pure_mechanisms_remain_distinct() {
    for dt in [10., 61.59, 54.34] {
        assert_pure_beam(dt);
    }
    let times: Vec<_> = (1..=40).map(|i| i as f64 * 500.).collect();
    let frames = build_frames_from_fire_times(20000., &times, &[true; 40], 7);
    let report = analyze_session(&frames, None);
    assert_eq!(report.shot_events.len(), 40);
    assert!(!report.is_beam_tracking_session);
    assert!(!serde_json::to_string(&report)
        .unwrap()
        .contains("mixed_weapon_mechanism"));
}

fn assert_suppressed(report: &AiCoachSessionReport) {
    use kovaaks_telemetry::diagnosis::{diagnose_session, DiagnosisInput, GateStatus};
    assert!(report.session_meta.integrity_check.mixed_weapon_mechanism);
    assert!(!report.is_beam_tracking_session);
    assert!(report.shot_events.is_empty());
    let json = serde_json::to_value(report).unwrap();
    let default = serde_json::to_value(AiCoachSessionReport::default()).unwrap();
    for field in [
        "flick_kinetics",
        "directional_anisotropy_8way",
        "reaction_time_funnel_ms",
    ] {
        assert_eq!(json[field], default[field]);
    }
    assert_eq!(
        json["smoothness_and_mechanics"]["click_disturbance"],
        default["smoothness_and_mechanics"]["click_disturbance"]
    );
    let decoded: AiCoachSessionReport = serde_json::from_value(json).unwrap();
    let diagnosis = diagnose_session(&DiagnosisInput {
        report: &decoded,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    });
    assert_eq!(diagnosis.gate.status, GateStatus::Abstained);
    assert!(diagnosis
        .gate
        .reasons
        .iter()
        .any(|r| r.zh.contains("逐发") && r.en.contains("Per-shot")));
    assert!(diagnosis.primary_findings.is_empty());
    assert!(!report.intra_run_fatigue_segments.is_empty());
}

#[test]
fn irregular_batched_beam_followed_by_clicks_is_not_discrete() {
    // 交替 30/44 ms，既不是 <=25 ms 高频，亦非 ±10% 定频。
    let mut t = 0.;
    let mut times = Vec::new();
    for i in 0..60 {
        t += if i % 2 == 0 { 30. } else { 44. };
        times.push(t);
    }
    let end = t;
    times.extend((1..=12).map(|i| end + 500. * i as f64));
    let mut input = build_frames_from_fire_times(end + 6000., &times, &[true; 72], 1);
    for frame in &mut input {
        frame.shots_fired_total += 2 * frame.shots_fired_total.min(60);
    }
    let report = analyze_session(&input, None);
    assert_suppressed(&report);
    assert_eq!(
        report.session_meta.integrity_check.telemetry_shots_fired,
        192
    );
}

#[test]
fn mixed_mechanisms_both_orders_same_or_different_actor() {
    for (beam_sec, click_sec) in [(10, 10), (20, 10), (10, 20), (5, 25)] {
        for reverse in [false, true] {
            for same_actor in [false, true] {
                let mut segments = [(beam_sec * 1000, 10), (click_sec * 1000, 500)];
                if reverse {
                    segments.reverse();
                }
                let duration = (beam_sec + click_sec) * 1000;
                let mut frames = build_frames_from_fire_times(duration as f64, &[], &[], 1);
                let (split, first_dt) = segments[0];
                for f in &mut frames {
                    let t = f.timestamp_ms as u32;
                    let fired = if t <= split {
                        t / first_dt
                    } else {
                        let base = if same_actor {
                            split / first_dt
                        } else {
                            f.weapon_actor_id = 2;
                            0
                        };
                        base + (t - split) / segments[1].1
                    };
                    f.shots_fired_total = fired;
                    f.shots_hit_total = fired / 2;
                    f.cam_rot[1] = (t as f32 / 400.).sin();
                }
                let total = beam_sec * 100 + click_sec * 2;
                let perf = OfficialPerfSummary {
                    perf_file_matched: true,
                    official_score: 911.,
                    official_shots_fired: total,
                    official_shots_hit: total / 2,
                    duration_sec: duration as f64 / 1000.,
                    scenario_name: "Pasu".into(),
                    ..Default::default()
                };
                let report = analyze_session(&frames, Some(&perf));
                assert_suppressed(&report);
                let ic = &report.session_meta.integrity_check;
                assert_eq!(
                    (ic.telemetry_shots_fired, ic.telemetry_shots_hit),
                    (total, total / 2)
                );
                assert_eq!(
                    (
                        ic.official_shots_fired,
                        ic.official_shots_hit,
                        ic.official_score
                    ),
                    (total, total / 2, 911.)
                );
                assert!(!ic.frame_analysis_unavailable());
                assert_eq!(report.overall_summary.accuracy_pct, 50.);
                assert!(report.tracking_analysis.applicable);
                assert!(report.smoothness_and_mechanics.avg_angular_velocity_deg_s > 0.);
                assert_eq!(report.target_switching.avg_overkill_stop_delay_ms, 0.);
            }
        }
    }
}
