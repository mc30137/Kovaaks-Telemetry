//! 任务包 A 集成回放测试：时间戳 ISO-8601 契约 + 快速重开/断流截断的对账修复。
//!
//! 回放基准源自实机问题会话 `output/sessions/2026-11-22/1wall_6targets_small_EXAMPLE_EPOCH.json`
//! （遥测 57/64 vs 官方 97/105）：同一回合的帧窗被拆成两段后，对账选择器应能
//! 依据计数器连续性合并恢复完整开火数，且导出时间戳必须为 ISO-8601 UTC。

use kovaaks_telemetry::collector::perf_watcher::{
    format_epoch_ms_iso8601, parse_perf_protobuf, pick_frames_for_perf, span_shots,
    stash_matches_perf,
};
use kovaaks_telemetry::{analyze_session, BotSnapshot, OfficialPerfSummary, WorldFrameSnapshot};

/// 构造 60s @ 500Hz 的静态靶点击合成回合：105 发开火 / 97 发命中，
/// 计数器逐帧单调递增，靶标固定于 +X 8000cm、半径 60cm。
fn make_full_run_frames() -> Vec<WorldFrameSnapshot> {
    let bot = BotSnapshot {
        actor_id: 9001,
        pos: [8000.0, 0.0, 0.0],
        vel: [0.0, 0.0, 0.0],
        radius: 60.0,
        half_height: 60.0,
        collider_kind: 0,
        health: 100.0,
        max_health: 100.0,
    };
    let total = 30_000usize; // 60s @ 500Hz
    let mut frames = Vec::with_capacity(total);
    let mut prev_shots = 0u32;
    for i in 0..total {
        let shots = ((i + 1) * 105 / total) as u32;
        let hits = shots * 97 / 105;
        let mut f = WorldFrameSnapshot {
            timestamp_ms: i as f64 * 2.0,
            cam_pos: [0.0, 0.0, 0.0],
            cam_rot: [0.0, 0.0, 0.0],
            cam_fov: 103.0,
            shots_fired_total: shots,
            shots_hit_total: hits,
            lmb_pressed: shots > prev_shots,
            active_bots_count: 1,
            ..Default::default()
        };
        f.bots[0] = bot;
        prev_shots = shots;
        frames.push(f);
    }
    frames
}

fn official_perf() -> OfficialPerfSummary {
    OfficialPerfSummary {
        perf_file_matched: true,
        scenario_name: "1wall 6targets small".to_string(),
        scenario_hash: "7378a811f430b6072d052a75896afb98".to_string(),
        timestamp_utc: format_epoch_ms_iso8601(1795372990000),
        duration_sec: 60.0,
        official_shots_fired: 105,
        official_shots_hit: 97,
        official_kills: 97,
        official_score: 896.0952,
        ..Default::default()
    }
}

/// 回放 ①：连续拆分（假重置把同一回合拆成 stash + ring，无时间空洞）。
/// 合并后导出报告的回账开火数应恢复到官方 105（±1），时间戳为 ISO-8601 UTC。
#[test]
fn test_split_run_continuous_merge_restores_official_count() {
    let frames = make_full_run_frames();
    let split = 18_000usize; // 36s 处拆分
    let stash = frames[..split].to_vec();
    let ring = frames[split..].to_vec();

    // stash 单独只有 63 发，不满足直接匹配（官方 105）
    assert!(!stash_matches_perf(&stash, 4000.0, 105));

    let pick = pick_frames_for_perf(Some((4000.0, stash)), ring, 105);
    assert_eq!(span_shots(&pick.frames), 105, "合并后计数器增量应恢复 105 发");
    assert!(pick.ring_leftover.is_empty());

    let perf = official_perf();
    let report = analyze_session(&pick.frames, Some(&perf));
    let ic = &report.session_meta.integrity_check;
    assert!(
        ic.telemetry_shots_fired.abs_diff(105) <= 1,
        "连续合并后遥测开火数应≈105，实际 {}",
        ic.telemetry_shots_fired
    );
    assert!(
        ic.telemetry_shots_hit.abs_diff(97) <= 1,
        "连续合并后遥测命中数应≈97，实际 {}",
        ic.telemetry_shots_hit
    );
    assert_eq!(report.session_meta.timestamp_utc, "2026-11-22T18:43:10Z");
    assert_eq!(report.shot_events.len() as u32, ic.telemetry_shots_fired);
}

/// 回放 ②：带 4s 采样空洞的拆分（模拟 Bot 句柄短暂丢失导致中段断流）。
/// 计数器对账口径（span）应恢复 105；空洞内的射击事件物理上不可恢复，
/// 但不得再像旧实现那样只导出前半段 64 发。
#[test]
fn test_split_run_with_gap_recovers_counter_span() {
    let frames = make_full_run_frames();
    let stash = frames[..18_000].to_vec(); // 0~36s
    let ring = frames[20_000..].to_vec(); // 40~60s（中间 4s 断流）

    let pick = pick_frames_for_perf(Some((4000.0, stash)), ring, 105);
    assert_eq!(span_shots(&pick.frames), 105, "计数器口径应恢复完整 105 发");
    assert!(
        pick.frames.windows(2).all(|w| w[1].timestamp_ms >= w[0].timestamp_ms),
        "合并帧序必须保持时间单调"
    );
    // 空洞导致部分射击事件缺失，但远多于旧实现截断的 64 发
    let perf = official_perf();
    let report = analyze_session(&pick.frames, Some(&perf));
    assert!(
        report.session_meta.integrity_check.telemetry_shots_fired > 90,
        "断流合并后遥测开火数应显著高于截断的 64 发，实际 {}",
        report.session_meta.integrity_check.telemetry_shots_fired
    );
}

/// 回放 ③：快速重开时 stash 属于上一回合、ring 属于本回合（计数器已重置）。
/// 不得跨回合合并（ring 首帧开火数 0 < stash 末帧 105），应选用 ring。
#[test]
fn test_no_cross_run_merge_after_restart() {
    let prev_run = make_full_run_frames(); // 上一回合 0→105
    let cur_run: Vec<WorldFrameSnapshot> = make_full_run_frames()
        .into_iter()
        .take(15_000)
        .map(|mut f| {
            f.timestamp_ms += 120_000.0; // 下一回合时间轴
            f
        })
        .collect(); // 本回合前 30s，0→52 发

    // 官方汇总对应本回合完整 105 发；ring 只有前 30s（span 52），
    // stash 是上一回合（span 105）——此时 stash 反而精确匹配官方总数，
    // 但时间连续性检查必须阻止把下一回合的 ring 拼到上一回合后面。
    let pick = pick_frames_for_perf(Some((1000.0, prev_run)), cur_run, 105);
    let merged_crosses = pick
        .frames
        .windows(2)
        .any(|w| w[1].shots_fired_total < w[0].shots_fired_total);
    assert!(!merged_crosses, "严禁跨回合拼接导致计数器回退");
}

/// 契约 ④：ISO-8601 格式与实机 `.perf` 只读抽检。
/// 若本机存在 KovaaK's perf 目录，则抽取最新一个真实 `.perf` 验证时间戳契约；
/// 不存在时仅用合成锚点验证（保证无游戏环境的 CI 也能通过）。
#[test]
fn test_timestamp_contract_iso8601() {
    assert_eq!(format_epoch_ms_iso8601(0), "1970-01-01T00:00:00Z");
    assert_eq!(
        format_epoch_ms_iso8601(1795372990000),
        "2026-11-22T18:43:10Z"
    );

    let perf_dir = std::path::Path::new(
        r"D:\STEAM\steamapps\common\FPSAimTrainer\FPSAimTrainer\performances",
    );
    if let Ok(rd) = std::fs::read_dir(perf_dir) {
        let mut perfs: Vec<_> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("perf"))
            .collect();
        perfs.sort();
        if let Some(latest) = perfs.last() {
            let s = parse_perf_protobuf(latest).expect("真实 .perf 应可解析");
            let ts = &s.timestamp_utc;
            assert!(
                ts.len() == 20
                    && ts.as_bytes()[4] == b'-'
                    && ts.as_bytes()[7] == b'-'
                    && ts.as_bytes()[10] == b'T'
                    && ts.as_bytes()[13] == b':'
                    && ts.as_bytes()[16] == b':'
                    && ts.ends_with('Z'),
                "真实 .perf 时间戳必须为 YYYY-MM-DDTHH:MM:SSZ，实际 {}",
                ts
            );
        }
    }
}
