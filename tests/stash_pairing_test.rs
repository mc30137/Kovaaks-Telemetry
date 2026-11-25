//! 任务包 H：帧窗与 `.perf` 时间轴配对的集成测试。
//!
//! 覆盖三类回归：
//! 1. **废局孤儿不再污染后续配对**（实机 2026-11-24 14:04:25 的错位事故）；
//! 2. **时间窗优先于开火数亲和度**，避免跨场景误配；
//! 3. **计数器瞬时回落不被误判为回合重置**（4.6 的 45 帧短窗截断）。

use kovaaks_telemetry::collector::perf_watcher::{
    insert_round_sorted, parse_iso8601_epoch_ms, perf_end_epoch_ms, pick_frames_for_perf,
    prune_expired_rounds, select_round_index_for_perf, split_frames_at_reset, CompletedRoundFrames,
    CounterDropGuard, CounterDropOutcome,
};
use kovaaks_telemetry::types::{OfficialPerfSummary, WorldFrameSnapshot};
use std::collections::VecDeque;

/// 守护进程启动墙钟锚点（任意固定值，仅用于换算，不影响断言语义）
const DAEMON_START_EPOCH_MS: u64 = 1_797_000_000_000;

/// 构造最小帧：`t_ms` 为相对守护进程启动的单调毫秒，`fired` 为累计开火计数器
fn frame(t_ms: f64, fired: u32) -> WorldFrameSnapshot {
    WorldFrameSnapshot {
        timestamp_ms: t_ms,
        shots_fired_total: fired,
        ..Default::default()
    }
}

/// 构造「从 0 单调爬到 span」的帧窗（500Hz，`frames` 帧，每帧 +step）
fn ramp_frames(frames: usize, step: u32, start_fired: u32) -> Vec<WorldFrameSnapshot> {
    let mut out = Vec::with_capacity(frames);
    let mut fired = start_fired;
    for i in 0..frames {
        if i > 0 {
            fired = fired.saturating_add(step);
        }
        out.push(frame(i as f64 * 2.0, fired));
    }
    out
}

/// 构造候选：`offset_ms` 为该帧窗相对守护进程启动的起始偏移
fn candidate(offset_ms: f64, frames: Vec<WorldFrameSnapshot>) -> CompletedRoundFrames {
    let shifted: Vec<WorldFrameSnapshot> = frames
        .into_iter()
        .map(|mut f| {
            f.timestamp_ms += offset_ms;
            f
        })
        .collect();
    CompletedRoundFrames::new(0, shifted, DAEMON_START_EPOCH_MS)
}

// ---------------------------------------------------------------------------
// 1. ISO-8601 解析与 `.perf` 结束时刻
// ---------------------------------------------------------------------------

#[test]
fn test_iso8601_parse_known_anchors() {
    assert_eq!(
        parse_iso8601_epoch_ms("2026-11-24T14:03:26Z"),
        Some(1_795_529_006_000),
        "标准 ISO-8601 UTC 应解析为对应 epoch 毫秒"
    );
    assert_eq!(
        parse_iso8601_epoch_ms("2026-11-24T14:03:26.250Z"),
        Some(1_795_529_006_250),
        "小数秒应保留毫秒精度"
    );
    assert_eq!(
        parse_iso8601_epoch_ms("1970-01-01T00:00:00Z"),
        Some(0)
    );
    // 空格分隔同样接受（部分工具输出使用空格）
    assert_eq!(
        parse_iso8601_epoch_ms("2026-11-24 14:03:26"),
        Some(1_795_529_006_000)
    );
    // 非零时区偏移必须拒绝，避免把本地时间误当 UTC
    assert_eq!(parse_iso8601_epoch_ms("2026-11-24T14:03:26+08:00"), None);
    // 明显非法输入
    assert_eq!(parse_iso8601_epoch_ms(""), None);
    assert_eq!(parse_iso8601_epoch_ms("2026-13-24T14:03:26Z"), None);
    assert_eq!(parse_iso8601_epoch_ms("not-a-timestamp"), None);
}

#[test]
fn test_perf_end_epoch_ms_is_start_plus_duration() {
    let perf = OfficialPerfSummary {
        timestamp_utc: "2026-11-24T14:03:26Z".to_string(),
        duration_sec: 54.0,
        ..Default::default()
    };
    assert_eq!(
        perf_end_epoch_ms(&perf),
        Some(1_795_529_006_000 + 54_000),
        "回合结束时刻应为开始时刻 + 官方时长"
    );

    // 时间戳缺失时应返回 None，由调用方退化为当前墙钟锚点
    let bad = OfficialPerfSummary {
        timestamp_utc: "invalid".to_string(),
        duration_sec: 60.0,
        ..Default::default()
    };
    assert_eq!(perf_end_epoch_ms(&bad), None);
}

// ---------------------------------------------------------------------------
// 2. 候选择取：废局孤儿 / 时间窗优先 / 并列取最新
// ---------------------------------------------------------------------------

#[test]
fn test_select_prefers_matching_span_over_orphan() {
    // 复现实机事故：队列中先有一个中断废局（跨度 199 发），后有一个正常完赛局（跨度 5391 发），
    // 官方 5601 发。旧实现 pop_front() 会选中废局，导致偏差 −5402。
    let orphan = candidate(60_000.0, ramp_frames(200, 1, 0));
    let real = candidate(120_000.0, ramp_frames(600, 9, 0));

    let queue = vec![orphan, real];
    let perf_end = Some(DAEMON_START_EPOCH_MS + 130_000); // 落在正常局帧窗之后
    let idx = select_round_index_for_perf(&queue, 5_601, perf_end, DAEMON_START_EPOCH_MS + 130_000);
    assert_eq!(
        idx,
        Some(1),
        "应选中跨度与官方接近的正常完赛局，而不是队首的废局（span={}）",
        queue[0].counter_fired_span
    );
}

#[test]
fn test_select_prefers_time_window_over_span_coincidence() {
    // 远窗候选的跨度与官方完全相同，近窗候选偏差 200 发：
    // 时间窗优先策略必须选中近窗候选，避免跨场景误配。
    let mut far_frames = ramp_frames(100, 10, 0);
    let mut fired = 0u32;
    for f in far_frames.iter_mut() {
        f.shots_fired_total = fired;
        fired += 56; // 跨度 ≈ 5544
    }
    let far = candidate(0.0, far_frames);
    let near = candidate(300_000.0, ramp_frames(100, 54, 0)); // 跨度 5346，偏差 255

    let queue = vec![far, near];
    let perf_end = Some(DAEMON_START_EPOCH_MS + 300_200);
    let idx = select_round_index_for_perf(
        &queue,
        5_601,
        perf_end,
        DAEMON_START_EPOCH_MS + 300_200,
    );
    assert_eq!(
        idx,
        Some(1),
        "近时间窗候选应优先于「跨度恰好相同但时间远离」的候选"
    );
}

#[test]
fn test_select_tie_prefers_later_window() {
    // 两个候选跨度完全相同且都落在时间邻近范围内 => 必须取帧窗更晚者
    let a = candidate(10_000.0, ramp_frames(100, 10, 0));
    let b = candidate(13_000.0, ramp_frames(100, 10, 0));
    let queue = vec![a, b];
    let now = DAEMON_START_EPOCH_MS + 13_100;
    let idx = select_round_index_for_perf(&queue, 990, Some(now), now);
    assert_eq!(idx, Some(1), "跨度并列时应取帧窗更晚（刚结束）的回合");
}

#[test]
fn test_select_falls_back_without_time_anchor() {
    let a = candidate(0.0, ramp_frames(100, 1, 0)); // span 99
    let b = candidate(50_000.0, ramp_frames(100, 10, 0)); // span 990
    let queue = vec![a, b];
    // 时间锚点缺失时，退化为全候选按开火数亲和度择优
    let idx = select_round_index_for_perf(&queue, 990, None, DAEMON_START_EPOCH_MS + 60_000);
    assert_eq!(idx, Some(1));
}

#[test]
fn test_select_returns_none_on_empty_queue() {
    let idx = select_round_index_for_perf(&[], 100, None, DAEMON_START_EPOCH_MS);
    assert_eq!(idx, None);
}

// ---------------------------------------------------------------------------
// 3. 队列维护：过期淘汰与有序插入
// ---------------------------------------------------------------------------

#[test]
fn test_prune_expired_rounds_keeps_fresh() {
    let stale = candidate(0.0, ramp_frames(50, 10, 0));
    let fresh = candidate(130_000.0, ramp_frames(50, 10, 0));
    let fresh_start = fresh.window_start_epoch_ms;
    let mut queue: VecDeque<CompletedRoundFrames> = VecDeque::new();
    queue.push_back(stale);
    queue.push_back(fresh);

    // 当前时刻 = 新鲜帧窗结束后 1s，陈旧帧窗已超过 STASH_EXPIRE_MS(120s)
    let now = DAEMON_START_EPOCH_MS + 131_000;
    let pruned = prune_expired_rounds(&mut queue, now);
    assert_eq!(pruned, 1, "只应淘汰超过 120s 的陈旧候选");
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].window_start_epoch_ms, fresh_start);
}

#[test]
fn test_insert_round_sorted_orders_by_window_start() {
    let mut queue: VecDeque<CompletedRoundFrames> = VecDeque::new();
    let late = candidate(20_000.0, ramp_frames(50, 10, 0));
    let early = candidate(10_000.0, ramp_frames(50, 10, 0));
    let mid = candidate(15_000.0, ramp_frames(50, 10, 0));

    insert_round_sorted(&mut queue, late);
    insert_round_sorted(&mut queue, early);
    insert_round_sorted(&mut queue, mid);

    let starts: Vec<u64> = queue.iter().map(|c| c.window_start_epoch_ms).collect();
    let mut expected = starts.clone();
    expected.sort();
    assert_eq!(starts, expected, "候选应按帧窗起始时间升序排列");
}

// ---------------------------------------------------------------------------
// 4. `pick_frames_for_perf` 的未采用回填信号
// ---------------------------------------------------------------------------

#[test]
fn test_pick_reports_unused_stash_for_refill() {
    // ring 跨度与官方精确匹配 => 旧 stash 视为孤儿，但必须通过 unused_stash 交还调用方回填
    let stash = ramp_frames(100, 10, 0); // span 990
    let ring = ramp_frames(100, 10, 990); // 从 990 起，跨度仍 990
    let pick = pick_frames_for_perf(Some((1_000.0, stash)), ring, 990);
    assert!(
        !pick.used_stash,
        "ring 精确匹配时不应采用 stash: {}",
        pick.reason
    );
    let unused = pick.unused_stash.expect("未采用的 stash 必须交还调用方");
    assert_eq!(unused.len(), 100, "交还的帧窗应保持完整，供后续 .perf 配对");
    assert_eq!(unused[0].shots_fired_total, 0);
}

// ---------------------------------------------------------------------------
// 5. 计数器回落确认状态机
// ---------------------------------------------------------------------------

#[test]
fn test_counter_drop_guard_recovered_is_jitter() {
    let mut guard = CounterDropGuard::default();
    // 正常推进
    assert_eq!(guard.observe(0.0, 5601, 5600), CounterDropOutcome::Idle);
    // 单帧误读回落
    assert_eq!(guard.observe(2.0, 0, 5601), CounterDropOutcome::Pending);
    assert!(guard.has_pending());
    // 下一帧立即恢复：判定为抖动，不切分
    assert_eq!(
        guard.observe(4.0, 5601, 0),
        CounterDropOutcome::Recovered { prev_value: 5601 }
    );
    assert!(!guard.has_pending());
}

#[test]
fn test_counter_drop_guard_confirms_real_reset_after_window() {
    let mut guard = CounterDropGuard::default();
    assert_eq!(guard.observe(100.0, 0, 5601), CounterDropOutcome::Pending);
    // 确认窗口内仍为低值：继续等待，不切分
    assert_eq!(guard.observe(110.0, 0, 0), CounterDropOutcome::Pending);
    assert_eq!(guard.observe(128.0, 10, 0), CounterDropOutcome::Pending);
    // 超过 30ms 仍未恢复：确认真实重置，并回传回落发生时刻供帧窗切分
    assert_eq!(
        guard.observe(131.0, 20, 10),
        CounterDropOutcome::Confirmed {
            reset_t_ms: 100.0,
            prev_value: 5601
        }
    );
    assert!(!guard.has_pending());
    // 确认后状态清空，后续帧不再重复触发
    assert_eq!(guard.observe(133.0, 30, 20), CounterDropOutcome::Idle);
}

#[test]
fn test_counter_drop_guard_ignores_startup_zero() {
    let mut guard = CounterDropGuard::default();
    // 开局计数器本就是 0，不应被视为回落
    assert_eq!(guard.observe(0.0, 0, 0), CounterDropOutcome::Idle);
    assert!(!guard.has_pending());
}

#[test]
fn test_split_frames_at_reset_excludes_drop_frame_from_completed() {
    // 模拟主循环真实顺序：先 observe(frame) 再 push(frame) 到环形缓冲。
    // t=100.0 是上一局最后一帧（shots=5601），t=102.0 是新回合首帧（shots=0）。
    let mut guard = CounterDropGuard::default();
    let seq = [
        (96.0, 5599u32),
        (98.0, 5600),
        (100.0, 5601),
        (102.0, 0),
        (104.0, 0),
        (132.0, 1),
    ];
    let mut ring = Vec::new();
    let mut prev = 0u32;
    let mut confirmed_reset_t = None;

    for (t, shots) in seq {
        match guard.observe(t, shots, prev) {
            CounterDropOutcome::Confirmed { reset_t_ms, .. } => {
                confirmed_reset_t = Some(reset_t_ms);
            }
            _ => {}
        }
        prev = shots;
        ring.push(frame(t, shots));
    }

    let reset_t = confirmed_reset_t.expect("超过 30ms 后应确认真实重置");
    assert_eq!(reset_t, 102.0);
    let (completed, next_round) = split_frames_at_reset(ring, reset_t);
    let cand = CompletedRoundFrames::new(0, completed, DAEMON_START_EPOCH_MS);

    assert_eq!(cand.frames.len(), 3, "t=102.0 归零帧不得划入 completed");
    assert_eq!(cand.counter_fired_span, 2, "completed 末帧应仍保留 5601（span=5601-5599=2）");
    assert_eq!(next_round.len(), 3, "t=102.0 及之后帧应完整保留到新回合");
    assert_eq!(next_round[0].shots_fired_total, 0);
}
