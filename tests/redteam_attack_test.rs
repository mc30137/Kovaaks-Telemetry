//! 红队健壮性与边界不变量测试。
//!
//! 五个高危场景：
//!
//! | 编号 | 场景 | 攻击面 |
//! | :--- | :--- | :--- |
//! | S1 | 冷启动 / 空状态 + 异常外部数据 | 会话 JSON 的 `timestamp_utc` 被污染时 GUI 启动即崩 |
//! | S2 | 边界极值 / 判定逻辑 | `detect_beam_tracking_session` 签名三误判离散点射 vs 容忍慢放换弹 |
//! | S3 | 异常外部数据 | `.perf` protobuf `f5.f10` 越界改写权威时长 / 畸形 blob |
//! | S4 | 边界极值 / 时间轴 | 回放 `dt_ms: u16` 空洞桥接、时间轴对齐与朝向零阶保持 |
//! | S5 | 资源增长 / 溢出 | `UidAllocator` 常规稠密性（容量上限单元测试见 `replay_recorder`） |
//!
//! 所有断言均为**不变量**（不应被破坏的契约），不是对当前实现的复述。

use kovaaks_telemetry::analyze_session;
use kovaaks_telemetry::collector::perf_watcher::parse_perf_protobuf;
use kovaaks_telemetry::gui::parse_timestamp_utc_to_epoch_ms;
use kovaaks_telemetry::replay_recorder::build_session_replay;
use kovaaks_telemetry::types::{BotSnapshot, SessionReplayData, WorldFrameSnapshot};

// ---------------------------------------------------------------------------
// 公共构造器
// ---------------------------------------------------------------------------

/// 单个靶标，位置 `x` 轴正前方
fn bot(actor_id: u64, x_cm: f32) -> BotSnapshot {
    BotSnapshot {
        actor_id,
        pos: [x_cm, 0.0, 0.0],
        vel: [0.0, 0.0, 0.0],
        radius: 30.0,
        half_height: 30.0,
        health: 100.0,
        max_health: 100.0,
        collider_kind: 0,
    }
}

/// 一帧：计数器有效、靶标存活、玩家在原点朝 +X
fn frame(t_ms: f64, fired: u32, hit: u32, b: BotSnapshot) -> WorldFrameSnapshot {
    let mut f = WorldFrameSnapshot {
        timestamp_ms: t_ms,
        cam_pos: [0.0, 0.0, 0.0],
        cam_rot: [0.0, 0.0, 0.0],
        cam_fov: 103.0,
        lmb_pressed: true,
        shots_fired_total: fired,
        shots_hit_total: hit,
        damage_total: hit as f32,
        active_bots_count: 1,
        weapon_counter_valid: true,
        weapon_actor_id: 0,
        ..Default::default()
    };
    f.bots[0] = b;
    f
}

/// protobuf `bytes` 字段编码（field number + wire type 2 + varint 长度 + 载荷）
fn put_bytes_field(out: &mut Vec<u8>, field: u32, payload: &[u8]) {
    out.push(((field << 3) | 2) as u8);
    let mut len = payload.len();
    loop {
        let mut byte = (len & 0x7F) as u8;
        len >>= 7;
        if len != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if len == 0 {
            break;
        }
    }
    out.extend_from_slice(payload);
}

/// protobuf `fixed32` 字段编码（wire type 5）
fn put_fixed32_field(out: &mut Vec<u8>, field: u32, value: f32) {
    out.push(((field << 3) | 5) as u8);
    out.extend_from_slice(&value.to_le_bytes());
}

/// 构造一个最小 `.perf` blob：`f1` = header，`header.f5` = params（含 `f1` 时长与可选 `f10` time_scale）
fn build_perf_blob(duration: f32, time_scale: Option<f32>) -> Vec<u8> {
    let mut params = Vec::new();
    put_fixed32_field(&mut params, 1, duration);
    if let Some(ts) = time_scale {
        put_fixed32_field(&mut params, 10, ts);
    }
    let mut header = Vec::new();
    put_bytes_field(&mut header, 1, b"RedTeam Synthetic Scenario");
    put_bytes_field(&mut header, 5, &params);
    let mut blob = Vec::new();
    put_bytes_field(&mut blob, 1, &header);
    blob
}

struct TempPerfDir(std::path::PathBuf);

impl TempPerfDir {
    fn new(tag: &str) -> Self {
        let mut dir = std::env::temp_dir();
        dir.push(format!("kovaaks_redteam_{}_{}", std::process::id(), tag));
        std::fs::create_dir_all(&dir).expect("应能创建临时目录");
        Self(dir)
    }

    fn write(&self, name: &str, blob: &[u8]) -> std::path::PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, blob).expect("应能写入临时 .perf");
        path
    }
}

impl Drop for TempPerfDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ===========================================================================
// S1 —— 冷启动 / 空状态 + 异常外部数据
// ===========================================================================

/// **攻击点**：`parse_timestamp_utc_to_epoch_ms` 对 `timestamp_utc` 做**字节下标切片**，
/// 而该字段来自磁盘上的会话 JSON（`output/sessions/**/*.json`，可被手改 / 损坏 / 第三方写入）。
///
/// 不变量：**任何** `timestamp_utc` 字符串都只能返回 `Some` / `None`，绝不允许 panic。
/// 一旦 panic，`scan_sessions_recursive_one_level` → `parse_session_summary` 会在
/// GUI 冷启动扫描历史目录时直接终止整个进程（单份脏 JSON 即可让应用无法启动）。
#[test]
fn s1_malformed_timestamp_must_never_panic() {
    let hostile = [
        // 字节 16 起是一个 4 字节 emoji：下标 19 落在字符内部 → `&s[19..]` 越界
        "2026-12-09T12:00\u{1F600}x",
        // 时区段紧跟多字节字符：`rest[1..3]` 落在字符内部
        "2026-12-09T12:00:00+\u{1F600}\u{1F600}",
        "2026-12-09T12:00:00-\u{4E2D}\u{6587}",
        // 字节 16 非 ':' 且后续为多字节字符
        "2026-12-09T12:00\u{4E2D}\u{6587}\u{4E2D}",
        // 纯多字节 / 截断 / 空
        "\u{1F600}\u{1F600}\u{1F600}\u{1F600}",
        "",
        "   ",
        "2026-12-09T12:00:00.123456789Z",
        "2026-12-09T12:00:00+99:99",
        "0000-00-00T00:00:00Z",
        "9999-99-99T99:99:99Z",
        "2026-12-09T12:00:00\u{0000}",
    ];

    for ts in hostile {
        let result = std::panic::catch_unwind(|| parse_timestamp_utc_to_epoch_ms(ts));
        assert!(
            result.is_ok(),
            "timestamp_utc = {:?} 触发了 panic；GUI 冷启动扫描历史目录时会因单份脏 JSON 直接崩溃",
            ts
        );
    }
}

/// **攻击点**：空状态 / 极短帧窗必须安全返回，不得 panic 也不得产出非有限值。
#[test]
fn s1_empty_and_single_frame_sessions_are_safe() {
    for frames in [
        vec![],
        vec![frame(0.0, 0, 0, bot(1, 1000.0))],
        vec![
            frame(0.0, 0, 0, bot(1, 1000.0)),
            frame(2.0, 0, 0, bot(1, 1000.0)),
        ],
    ] {
        let mut report = analyze_session(&frames, None);
        // 序列化必须成功（外部 AI 消费端不允许拿到 null / NaN）
        let json = serde_json::to_string(&report).expect("空状态报告必须可序列化");
        assert!(!json.contains("NaN"), "空状态报告不得含 NaN：{json}");
        assert!(
            !json.contains("Infinity"),
            "空状态报告不得含 Infinity：{json}"
        );
        // 反复调用不得 panic
        report = analyze_session(&frames, None);
        assert!(report.session_meta.duration_sec.is_finite());
    }
}

// ===========================================================================
// S2 —— 边界极值 / 光束判定逻辑
// ===========================================================================

/// **攻击点**：`detect_beam_tracking_session` 新增「签名三」只要求
/// 「中位间隔 ≤ 75ms 且 ≥80% 间隔落在 ±10% 窗口内」，**完全不校验开火连续性**。
///
/// 构造一个**离散点射 / 转火**会话：6 个目标，每目标用固定射速武器连射 20 发
/// （间隔 66ms ≈ 900 RPM），然后停火 6 秒找下一个目标。
/// 间隔统计：114 个 66ms + 5 个 6000ms = 119 个，中位数 66ms，
/// 规律占比 114/119 ≈ 95.8% ≥ 80% → 现行实现会判为「连续光束」。
///
/// 不变量：**明显不连续**（存在数秒级停火）的离散点射会话不得被判定为连续光束，
/// 否则 `shot_events` 被清空、`flick_kinetics` / `reaction_time_funnel_ms` /
/// `click_disturbance` 全部归零 —— 逐发分析被静默且不可恢复地销毁。
#[test]
fn s2_burst_and_pause_click_session_must_not_be_beam() {
    const SHOTS_PER_TARGET: u32 = 20;
    const TARGET_COUNT: u32 = 6;
    const SHOT_INTERVAL_MS: f64 = 66.0;
    const ACQUIRE_GAP_MS: f64 = 6_000.0;

    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t = 0.0_f64;
    let mut fired = 0u32;
    let mut hit = 0u32;

    // 起始静默帧（建立基准）
    frames.push(frame(t, fired, hit, bot(1, 1000.0)));

    for target in 0..TARGET_COUNT {
        let b = bot(u64::from(target) + 1, 1000.0);
        for _ in 0..SHOTS_PER_TARGET {
            t += SHOT_INTERVAL_MS;
            fired += 1;
            hit += 1;
            frames.push(frame(t, fired, hit, b));
        }
        // 停火找下一个目标（真实转火间隔）
        if target + 1 < TARGET_COUNT {
            t += ACQUIRE_GAP_MS;
            frames.push(frame(t, fired, hit, b));
        }
    }

    let report = analyze_session(&frames, None);

    assert!(
        !report.is_beam_tracking_session,
        "6 段各 20 发、段间停火 6s 的离散点射会话被误判为连续光束：\
         间隔 114×66ms + 5×6000ms，中位 66ms、规律占比 95.8%，\
         触发签名三后会清空 shot_events 并归零甩枪 / 反应 / 点击牵拉"
    );
    assert!(
        !report.shot_events.is_empty(),
        "离散点射会话必须保留逐发事件（当前 {} 条），否则 Shot Timeline 与反应漏斗整页失效",
        report.shot_events.len()
    );
}

/// **攻击点**：签名三的 `75.0 ms` 上界是**闭区间**，且只要求节拍规律。
/// 13.33 cps 的定频离散点射（人手极限达不到，但固定射速武器 / 宏 / 场景射速上限可达）
/// 恰好落在边界上。
///
/// 不变量：固定射速的**离散**开火不得仅凭「节拍规律 + 中位 ≤ 75ms」被判为连续光束，
/// 必须额外要求开火在整局时间轴上连续。
#[test]
fn s2_fixed_rate_discrete_fire_at_threshold_must_not_be_beam() {
    // 10 个目标，每个 20 发定频 75ms，段间停火 5s
    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t = 0.0_f64;
    let mut fired = 0u32;
    let mut hit = 0u32;
    frames.push(frame(t, fired, hit, bot(1, 1000.0)));
    for target in 0..10u32 {
        let b = bot(u64::from(target) + 1, 1000.0);
        for _ in 0..20u32 {
            t += 75.0;
            fired += 1;
            hit += 1;
            frames.push(frame(t, fired, hit, b));
        }
        if target < 9 {
            t += 5_000.0;
            frames.push(frame(t, fired, hit, b));
        }
    }

    let report = analyze_session(&frames, None);
    assert!(
        !report.is_beam_tracking_session,
        "75ms 定频 + 段间 5s 停火的离散点射被误判为连续光束（阈值 75.0 为闭区间）"
    );
}

/// **回归守卫**：真正连续的变速光束（75% SlowMo LG，中位 ~62ms、IQR 4.6%）必须仍被判为光束。
/// 这条用例与上面两条互为约束，防止修复时把真实光束一起否掉。
#[test]
fn s2_continuous_slowmo_beam_must_still_be_detected() {
    let b = bot(1, 1000.0);
    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut fired = 0u32;
    let mut hit = 0u32;
    frames.push(frame(0.0, 0, 0, b));
    // 连续 30 秒开火，62ms 节拍，±4% 抖动（模拟 75% 慢放 LG）
    let jitter = [0.0, 1.2, -1.0, 0.8, -0.6, 1.5, -1.3, 0.4];
    let mut t = 0.0_f64;
    let mut i = 0usize;
    while t < 30_000.0 {
        t += 62.0 + jitter[i % jitter.len()];
        i += 1;
        fired += 1;
        if fired.is_multiple_of(2) {
            hit += 1;
        }
        frames.push(frame(t, fired, hit, b));
    }

    let report = analyze_session(&frames, None);
    assert!(
        report.is_beam_tracking_session,
        "连续 30s、62ms 节拍的变速光束必须仍被判为连续光束（修复不得误伤真实光束）"
    );
}

/// **回归守卫**：60s 75% SlowMo LG 带 5 次 2s 换弹（约 17% 断档）仍必须被判为连续光束，
/// 防止连续性断档上限过严把真实慢放换弹场景误判回点击模式。
#[test]
fn s2_slowmo_beam_with_reloads_must_still_be_detected() {
    let b = bot(1, 1000.0);
    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut fired = 0u32;
    let mut hit = 0u32;
    let jitter = [0.0, 1.2, -1.0, 0.8, -0.6, 1.5, -1.3, 0.4];
    let mut t = 0.0_f64;
    let mut idx = 0usize;
    frames.push(frame(0.0, 0, 0, b));

    // 6 段开火（共 ~50s）+ 5 次 2000ms 换弹停火（共 10s，约 16.7% 断档）
    for seg in 0..6u32 {
        let seg_end = t + 8_300.0;
        while t < seg_end {
            t += 62.0 + jitter[idx % jitter.len()];
            idx += 1;
            fired += 1;
            if fired.is_multiple_of(2) {
                hit += 1;
            }
            frames.push(frame(t, fired, hit, b));
        }
        if seg < 5 {
            t += 2_000.0;
            frames.push(frame(t, fired, hit, b));
        }
    }

    let report = analyze_session(&frames, None);
    assert!(
        report.is_beam_tracking_session,
        "60s 75% 慢放光束带 5 次 2s 换弹（约 17% 断档）必须仍被判为连续光束"
    );
}

// ===========================================================================
// S3 —— 异常外部数据：`.perf` protobuf 的 time_scale
// ===========================================================================

/// **攻击点**：新增代码把 `.perf` 的 `f5.f10` 当作全局 `time_scale`，
/// 并接受 `0.05..=20.0` 的**任意**取值来改写权威 `duration_sec`。
///
/// `duration_sec` 是帧窗裁剪的权威输入：
/// - `main.rs::prepare_round_frames(frames, duration_sec)` 按它截断帧窗；
/// - `main.rs::trim_frames_to_actual_round(frames, duration_sec * 1000)` 按它裁剪；
/// - `replay` 侧车用 `(duration_sec * 1000) as u32` 做尾部补齐。
///
/// 因此一个 `time_scale = 20.0` 的 `.perf` 会把 45s 场景压成 **2.25s**，
/// 直接砍掉约 96% 的真实帧；`time_scale = 0.05` 则把 45s 放大成 **900s**，
/// 让 `duration_unverified` 与时长对账全部失真。
///
/// 不变量：`f5.f10` 无法被验证语义时，只允许在**合理慢放区间**内改写时长；
/// 区间外的取值必须保留原始 `f5.f1`，不得让权威时长发生数量级跳变。
#[test]
fn s3_implausible_time_scale_must_not_rewrite_authoritative_duration() {
    let temp = TempPerfDir::new("s3_scale");
    let raw_duration = 45.0_f32;

    // 1) 合理慢放（0.75 = 75% SlowMo）必须仍然还原墙钟时长
    let ok_path = temp.write("ok_075.perf", &build_perf_blob(raw_duration, Some(0.75)));
    let ok = parse_perf_protobuf(&ok_path).expect("合法 .perf 应解析成功");
    assert!(
        (ok.duration_sec - 60.0).abs() < 1e-3,
        "75% 慢放应还原 60s 墙钟时长，实际 {:.4}",
        ok.duration_sec
    );

    // 2) 数量级外推必须被拒绝：20.0 → 2.25s，0.05 → 900s
    for (scale, what) in [(20.0_f32, "20x 加速"), (0.05_f32, "0.05x 慢放")] {
        let p = temp.write(
            &format!("hostile_{}.perf", scale.to_string().replace('.', "_")),
            &build_perf_blob(raw_duration, Some(scale)),
        );
        let parsed = parse_perf_protobuf(&p).expect("恶意 .perf 仍应能解析（不能崩）");
        assert!(
            (parsed.duration_sec - f64::from(raw_duration)).abs() < 1e-3,
            "time_scale = {}（{}）被接受并把权威时长从 {:.1}s 改写为 {:.2}s；\
             prepare_round_frames / trim_frames_to_actual_round 会据此砍掉或拉长真实帧窗",
            scale,
            what,
            raw_duration,
            parsed.duration_sec
        );
    }

    // 3) 非有限 / 非正 time_scale 必须安全回退（不得产出 NaN / Inf）
    for scale in [f32::NAN, f32::INFINITY, -1.0_f32, 0.0_f32] {
        let p = temp.write(
            "nonfinite.perf",
            &build_perf_blob(raw_duration, Some(scale)),
        );
        let parsed = parse_perf_protobuf(&p).expect("非有限 time_scale 不应导致解析失败");
        assert!(
            parsed.duration_sec.is_finite() && parsed.duration_sec > 0.0,
            "time_scale = {} 产出了非法时长 {}",
            scale,
            parsed.duration_sec
        );
    }
}

// ===========================================================================
// S4 —— 边界极值：回放 `dt_ms: u16` 饱和导致时间轴错位
// ===========================================================================

/// **攻击点**：`build_session_replay` 把帧间增量写成 `dt_ms: u16`，
/// 并在 `> u16::MAX` 时用 `.min(u16::MAX as u32)` **静默饱和**（`replay_recorder.rs`）。
///
/// 但同一份侧车里：
/// - `cam_keys` 用**绝对**时间戳 `t_ms.max(0.0).round() as u32`；
/// - `events` 用**绝对** 500Hz 时间戳；
/// - 帧时间轴靠 `dt_ms` 累加还原。
///
/// 一旦出现 >65.535s 的帧间空洞（暂停 / 采集断档 / 长时间无存活靶标），
/// 帧时间轴就永久落后于事件与相机关键帧；后续帧的 `target - emitted` 又会被撑到 65535，
/// 把真实 8ms 的间隔记成 65 秒假冻结。
///
/// 不变量：侧车帧时间轴上必须能找到**每一个源帧**的真实绝对时间戳（±1ms 量化），
/// 帧时间轴、相机关键帧、事件流三者必须共用同一条时间轴。
#[test]
fn s4_replay_frame_timeline_must_match_absolute_source_timestamps() {
    const GAP_MS: f64 = 70_000.0; // > u16::MAX (65535)

    let b = bot(1, 1000.0);
    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t = 0.0_f64;
    // 段 A：0..=800ms，8ms 一帧（空洞前朝向）
    for _ in 0..=100 {
        let mut f = frame(t, 0, 0, b);
        f.cam_rot = [5.0, 20.0, 0.0];
        frames.push(f);
        t += 8.0;
    }
    // 70 秒空洞（暂停 / 断档）
    t = 800.0 + GAP_MS;
    // 段 B：70800..=71600ms（空洞后朝向显著变化）
    for _ in 0..=100 {
        let mut f = frame(t, 0, 0, b);
        f.cam_rot = [-15.0, 120.0, 0.0];
        frames.push(f);
        t += 8.0;
    }

    let replay: SessionReplayData =
        build_session_replay(&frames, "RedTeam Gap", 0, false).expect("应能生成侧车");

    // 累加还原帧时间轴
    let mut acc_times: Vec<u64> = Vec::with_capacity(replay.frames.len());
    let mut acc: u64 = 0;
    for f in &replay.frames {
        acc += u64::from(f.dt_ms());
        acc_times.push(acc);
    }

    // 每个源帧都必须能在帧时间轴上找到自己的真实绝对时间戳
    let mut missing: Option<(usize, u64)> = None;
    for (k, src) in frames.iter().enumerate() {
        let expected = src.timestamp_ms.max(0.0).round() as u64;
        if !acc_times.iter().any(|&x| x.abs_diff(expected) <= 1) {
            missing = Some((k, expected));
            break;
        }
    }

    assert!(
        missing.is_none(),
        "源帧 #{} (t={}ms) 在侧车帧时间轴上找不到对应位置；\
         dt_ms 在 >65535ms 空洞处被静默饱和，事件流与相机关键帧（绝对时间戳）\
         会与帧时间轴永久错位",
        missing.map(|m| m.0).unwrap_or(0),
        missing.map(|m| m.1).unwrap_or(0)
    );

    // 桥接帧数量必须与空洞长度相称（70s 空洞只需 1 帧 65535ms 桥接），且朝向沿用空洞前最后一帧（零阶保持）
    let bridge_idx = replay
        .frames
        .iter()
        .position(|f| f.dt_ms() == u16::MAX)
        .expect("70s 空洞应生成 u16::MAX 桥接帧");
    let bridging = replay
        .frames
        .iter()
        .filter(|f| f.dt_ms() == u16::MAX)
        .count();
    assert!(
        bridging <= 2,
        "70s 空洞只需要 ≤2 帧零阶保持桥接帧，实际 {} 帧",
        bridging
    );
    let pre_gap = &replay.frames[bridge_idx - 1];
    let bridge = &replay.frames[bridge_idx];
    let post_gap = &replay.frames[bridge_idx + bridging];
    assert_eq!(
        (bridge.1, bridge.2),
        (pre_gap.1, pre_gap.2),
        "桥接帧相机朝向应零阶保持空洞前最后一帧，不得提前跳变到空洞后朝向"
    );
    assert_ne!(
        (bridge.1, bridge.2),
        (post_gap.1, post_gap.2),
        "桥接帧相机朝向不应等于空洞后帧朝向"
    );
}

/// **攻击点**：同一缺陷在空洞 > 2×u16::MAX 时连 `duration_ms` 都无法修正，
/// 侧车声明时长会短于真实时长。
#[test]
fn s4_replay_duration_must_cover_full_source_span() {
    const GAP_MS: f64 = 200_000.0; // 远超 u16::MAX，末尾修正也救不回来

    let b = bot(1, 1000.0);
    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t = 0.0_f64;
    for _ in 0..=50 {
        frames.push(frame(t, 0, 0, b));
        t += 8.0;
    }
    t = 400.0 + GAP_MS;
    for _ in 0..=50 {
        frames.push(frame(t, 0, 0, b));
        t += 8.0;
    }
    let true_span =
        (frames.last().unwrap().timestamp_ms - frames.first().unwrap().timestamp_ms).round() as i64;

    let replay = build_session_replay(&frames, "RedTeam Huge Gap", 0, false).expect("应能生成侧车");

    assert_eq!(
        i64::from(replay.duration_ms),
        true_span,
        "侧车 duration_ms = {} 与源帧真实跨度 {}ms 不一致：\
         200s 空洞被 dt_ms u16 饱和吞掉，末尾修正被 clamp 到 65535 无法补齐",
        replay.duration_ms,
        true_span
    );
}

// ===========================================================================
// S5 —— 常规规模下 `UidAllocator` 稠密性与 `meta(uid)` 反查约定
// ===========================================================================
// （`u16::MAX` 容量上限单元测试见 `src/replay_recorder.rs::tests::test_uid_allocator_caps_at_u16_max_without_wrapping`）

/// **回归守卫**：常规规模（远小于 65535）下 UID 必须严格等于 `index + 1`，
/// 保证 `meta(uid)` 的 `catalog[uid - 1]` 反查约定不被修复破坏。
#[test]
fn s5_uid_allocator_is_dense_for_normal_sessions() {
    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    for i in 0..200u64 {
        frames.push(frame(i as f64 * 8.0, 0, 0, bot(500 + i, 1000.0)));
    }
    let replay = build_session_replay(&frames, "RedTeam Normal", 0, false).expect("应能生成侧车");
    for (idx, meta) in replay.target_catalog.iter().enumerate() {
        assert_eq!(
            usize::from(meta.target_uid),
            idx + 1,
            "常规会话的 UID 必须稠密且从 1 起（meta() 依赖 catalog[uid-1]）"
        );
    }
}

// ===========================================================================
// 附：`.perf` 解析器健壮性（截断 / 畸形 protobuf 不得 panic）
// ===========================================================================

/// **攻击点**：`parse_perf_protobuf` 直接读磁盘上的 `.perf`（外部可控）。
/// 截断、长度前缀越界、嵌套超深的 blob 只能返回 `Err`，不得 panic。
#[test]
fn s3_truncated_and_malformed_perf_blobs_must_not_panic() {
    let temp = TempPerfDir::new("s3_malformed");
    let good = build_perf_blob(45.0, Some(0.75));

    let mut cases: Vec<Vec<u8>> = vec![
        Vec::new(),
        vec![0x0A],                   // 声称有 bytes 字段但无长度
        vec![0x0A, 0xFF],             // varint 长度被截断
        vec![0x0A, 0x7F],             // 长度 127 > 实际载荷
        vec![0xFF, 0xFF, 0xFF, 0xFF], // 非法 tag
    ];
    // 逐字节截断
    for cut in 0..good.len() {
        cases.push(good[..cut].to_vec());
    }
    // 长度前缀声明远超实际
    let mut lying = good.clone();
    lying[1] = 0x7F;
    cases.push(lying);

    for (i, blob) in cases.iter().enumerate() {
        let p = temp.write(&format!("malformed_{i}.perf"), blob);
        let result = std::panic::catch_unwind(|| parse_perf_protobuf(&p));
        assert!(
            result.is_ok(),
            "畸形 .perf（用例 #{i}，{} 字节）导致 panic：{:?}",
            blob.len(),
            blob
        );
    }
}
