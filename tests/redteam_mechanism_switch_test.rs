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
//! - 真实会话 `output/sessions/2026-12-09/SmoothBot_Invincible_Goated_75_*`：
//!   其 `shot_events[].t_ms` 由与 `detect_beam_tracking_session` **完全相同**的计数器增量
//!   检测逻辑产出（`projection_3d.rs::detect_and_project_shots` 与 `ai_coach_schema.rs`
//!   的 `inc_timestamps` 采集逐条同构），因此可无损还原该局的真实开火事件时间轴。
//! - 真实场景 `Skeet Tracking.sce`（本机已安装）：`time_between_shots_s = 0.05`、
//!   `hits_to_kill = 14`、`instances = 4`、`min_respawn_s ≈ 0`，用于构造**物理可达**的
//!   定频点射边界工况。
//!
//! 红线：全程只读真实会话 / 场景；合成帧仅在内存中；不写 `output/sessions/`。

use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use kovaaks_telemetry::analyze_session;
use kovaaks_telemetry::gui::data::parse_timestamp_utc_to_epoch_ms;
use kovaaks_telemetry::types::{
    AiCoachSessionReport, BotSnapshot, OfficialPerfSummary, WorldFrameSnapshot,
};

// ---------------------------------------------------------------------------
// 真实会话定位（只读）
// ---------------------------------------------------------------------------

/// 本机真实慢放光束会话（`SmoothBot Invincible Goated 75%`，2026-12-09）。
/// 该局由 v1.3.8 之前的二进制导出（`duration_sec = 45.0` 未做 time_scale 还原、
/// `is_beam_tracking_session = false`），其 `shot_events` 保留了完整的真实开火事件时间轴。
fn real_slowmo_beam_session_path() -> Option<PathBuf> {
    let rel = "output/sessions/2026-12-09/SmoothBot_Invincible_Goated_75_87280b4bcfaf44819f98_1796814703.json";
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = manifest_dir.join(rel);
    path.is_file().then_some(path)
}

fn load_real_report(path: &Path) -> Option<AiCoachSessionReport> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str::<AiCoachSessionReport>(&text).ok()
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
    let Some(path) = real_slowmo_beam_session_path() else {
        println!("[SKIP] 未找到真实慢放光束会话，跳过");
        return;
    };
    let Some(report) = load_real_report(&path) else {
        panic!("真实会话 JSON 反序列化失败：{}", path.display());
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
        !out.shot_events.is_empty(),
        "非光束会话必须保留逐发 shot_events"
    );
}

// ---------------------------------------------------------------------------
// 面 2 · 用例 3（边界测量，不做断言）：断档占比刚好低于 35% 阈值时的实际判定
// ---------------------------------------------------------------------------

#[test]
fn measure_silence_ratio_boundary_behavior() {
    let interval_ms = 50.0;
    let shots_per_kill = 14;
    println!("[边界测量] 真实场景 Skeet Tracking（tbs=50ms / htk=14）不同转火停顿下的判定：");
    println!("  停顿(ms)  断档占比   is_beam  shot_events  逐发指标是否被销毁");
    for pause_ms in [100.0, 200.0, 300.0, 350.0, 400.0, 500.0, 700.0, 1000.0] {
        let fire_times = build_burst_fire_times(interval_ms, shots_per_kill, pause_ms, 20);
        let hit_flags = vec![true; fire_times.len()];
        let window_ms = fire_times.last().copied().unwrap_or(0.0) + 50.0;
        let frames = build_frames_from_fire_times(window_ms, &fire_times, &hit_flags, 0xC0C);
        let out = analyze_session(&frames, None);
        let silence = pause_ms / (13.0 * interval_ms + pause_ms);
        println!(
            "  {:>8}  {:>7.1}%  {:>7}  {:>11}  {}",
            pause_ms,
            silence * 100.0,
            out.is_beam_tracking_session,
            out.shot_events.len(),
            if out.is_beam_tracking_session {
                "是（shot_events 清空 + 四项归零）"
            } else {
                "否"
            }
        );
    }
}

// ---------------------------------------------------------------------------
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
        });
    }

    let out = analyze_session(&frames, None);
    let fired_span = out.session_meta.integrity_check.telemetry_shots_fired;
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
        });
    }

    let out = analyze_session(&frames, None);
    let fired_span = out.session_meta.integrity_check.telemetry_shots_fired;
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
    // （与真实会话文件名中的 epoch 后缀 `1796814703` 一致）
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
// 面 4 · 用例 7：历史 JSON 向后兼容（缺字段 / null 数值）不得反序列化失败
// ---------------------------------------------------------------------------

#[test]
fn legacy_session_json_missing_later_added_fields_must_still_load() {
    // 真实入口：拿本机**真实历史会话 JSON**，逐个删除「后加字段」（AGENTS.md §4.1 标注
    // `#[serde(default)]` 的那些），断言仍能反序列化 —— 这是 BUG-PATTERN-11 的真实回归守卫。
    // 不使用凭空构造的空对象：`IntegrityCheck` 的 `perf_file_matched` / `official_*` 是**原始字段**，
    // 真实导出永远带全，凭空删掉它们属于「不可能出现的非法状态」。
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let rel = "output/sessions/2026-11-22/1wall_6targets_small_1795372743.json";
    let path = manifest_dir.join(rel);
    if !path.is_file() {
        println!("[SKIP] 未找到真实历史会话 {rel}，跳过");
        return;
    }
    let text = fs::read_to_string(&path).expect("读取真实会话 JSON");
    let mut v: serde_json::Value =
        serde_json::from_str(&text).expect("真实会话 JSON 必须是合法 JSON");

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
    println!("[历史 JSON] 真实会话删掉 8 个后加字段后仍成功加载");

    // 数值字段为 null（serde 对 NaN 的序列化产物）时的行为：只要求不 panic，
    // 并把实际结果打印出来供人工判断是否属于「静默丢局」。
    let mut v2: serde_json::Value = serde_json::from_str(&text).expect("真实会话 JSON");
    if let Some(sum) = v2
        .get_mut("overall_summary")
        .and_then(|s| s.as_object_mut())
    {
        sum.insert("accuracy_pct".into(), serde_json::Value::Null);
    }
    let with_null = serde_json::to_string(&v2).expect("重新序列化");
    let r2 = catch_unwind(AssertUnwindSafe(|| {
        serde_json::from_str::<AiCoachSessionReport>(&with_null)
    }));
    assert!(r2.is_ok(), "含 null 数值字段的 JSON 反序列化触发了 panic");
    println!(
        "[历史 JSON] accuracy_pct=null → {}",
        match r2.unwrap() {
            Ok(_) => "加载成功".to_string(),
            Err(e) => format!("加载失败（该局会被静默跳过）：{e}"),
        }
    );
}

// ---------------------------------------------------------------------------
// 面 3 · 用例 8（边界测量，不做断言）：光束武器 + 点击武器混用的真实多武器场景
// ---------------------------------------------------------------------------

/// 本机 45 个真实多武器场景中，存在「光束级射速 + 点击级射速」共存组合，例如：
/// `Smooth Tracking` = [0.01, 1.0, 0.8, 0.01]、`Thin Gauntlet V2` = [0.01, 1.0, 0.8, 0.05]、
/// `POPCORN` = [0.1, 0.01]、`Amare Dynamic TAF Micro` = [0.1, 0.01]。
/// 本用例测量「局中先用光束武器、后换点击武器」时整局的光束判定与逐发数据留存情况。
#[test]
fn measure_mixed_beam_and_click_weapon_session() {
    let bot = real_smoothbot();
    let dt = 2.0f64;
    let beam_weapon: u64 = 0x1111_0001;
    let click_weapon: u64 = 0x2222_0002;

    println!("[混用武器] 光束武器(10ms) + 点击武器(500ms) 同局，测量整局判定：");
    println!("  光束段时长(s)  点击段时长(s)  光束事件数  点击事件数  is_beam  shot_events");

    for (beam_sec, click_sec) in [(10.0, 10.0), (20.0, 10.0), (10.0, 20.0), (5.0, 25.0)] {
        let mut frames = Vec::new();
        let total_ms = (beam_sec + click_sec) * 1000.0;
        let steps = (total_ms / dt).ceil() as usize;
        let mut beam_events = 0u32;
        let mut click_events = 0u32;
        for step in 0..=steps {
            let t_ms = step as f64 * dt;
            let (weapon, fired) = if t_ms <= beam_sec * 1000.0 {
                beam_events = (t_ms / 10.0) as u32;
                (beam_weapon, beam_events)
            } else {
                click_events = ((t_ms - beam_sec * 1000.0) / 500.0) as u32;
                (click_weapon, click_events)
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
            });
        }
        let out = analyze_session(&frames, None);
        println!(
            "  {:>12}  {:>13}  {:>10}  {:>11}  {:>7}  {:>11}",
            beam_sec,
            click_sec,
            beam_events,
            click_events,
            out.is_beam_tracking_session,
            out.shot_events.len()
        );
    }
}
