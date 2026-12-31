use std::fs;
use std::path::Path;

use super::{
    canonical_session_key, load_companion_replay, AiReplayDetailTier, Tier3ConfirmState,
    WebAiExportFormat,
};
use crate::gui::data::{kpi_metric_mode, KpiMetricMode, ScenarioCategory, SessionSummaryEntry};
use crate::gui::replay_math::ReplaySequence;
use crate::types::{replay_collider_kind, AiCoachSessionReport, SessionReplayData};

/// 将归一化切平面坐标 `(u_r, v_r)` 按目标碰撞体形状（球体/胶囊体/盒体）计算归一化半径 `r_norm <= 1.0` 为在靶
pub(super) fn compute_replay_shape_r_norm(
    du_cm: f32,
    dv_cm: f32,
    r_cm: f32,
    h_cm: f32,
    collider_kind: u8,
) -> (f32, f32, f32) {
    let r_safe = r_cm.max(0.5);
    let h_safe = h_cm.max(0.5);
    let u_r = du_cm / r_safe;
    let v_r = dv_cm / r_safe;
    let r_norm = match collider_kind {
        replay_collider_kind::BOX => (du_cm.abs() / r_safe).max(dv_cm.abs() / h_safe),
        replay_collider_kind::CAPSULE => {
            let spine = (h_safe - r_safe).max(0.0);
            let dy_clamped = dv_cm.abs().saturating_sub_f32(spine);
            ((du_cm * du_cm + dy_clamped * dy_clamped).sqrt()) / r_safe
        }
        _ => ((du_cm * du_cm + dv_cm * dv_cm).sqrt()) / r_safe,
    };
    (u_r, v_r, r_norm)
}

trait SaturatingSubF32 {
    fn saturating_sub_f32(self, other: f32) -> f32;
}
impl SaturatingSubF32 for f32 {
    #[inline]
    fn saturating_sub_f32(self, other: f32) -> f32 {
        if self > other {
            self - other
        } else {
            0.0
        }
    }
}

/// 从同目录 `.replay.json` 加载并构建 [`ReplaySequence`]（无侧车或解析失败时返回 `None`）
pub(super) fn load_replay_sequence_for_session(
    session_path: &Path,
    report: &AiCoachSessionReport,
) -> Option<(SessionReplayData, ReplaySequence)> {
    let (data, _) = load_companion_replay(session_path, report)?;
    let seq = ReplaySequence::build(&data);
    if seq.is_playable() {
        Some((data, seq))
    } else {
        None
    }
}

// Approximate the UTF-8 payload, not UTF-16 code units. Round up even for a single
// short scalar. The fixed per-run budgets already include a typical 48-byte name.
fn name_overhead(name: &str) -> usize {
    name.len().saturating_sub(48).div_ceil(3)
}

fn usable_duration(seconds: f64) -> f64 {
    if seconds.is_finite() {
        seconds.max(1.0)
    } else {
        1.0
    }
}

/// 估算单局在三档导出下的 Token 开销，供单局列表行上的「导出完整回放」确认弹窗实时展示
pub fn estimate_session_tier_tokens(entry: &SessionSummaryEntry) -> Tier3ConfirmState {
    let raw_main = fs::read_to_string(&entry.path).unwrap_or_default();
    let parsed_report = serde_json::from_str::<AiCoachSessionReport>(&raw_main).ok();
    let is_beam_or_tracking = parsed_report
        .as_ref()
        .map(|r| kpi_metric_mode(r) != KpiMetricMode::Click)
        .unwrap_or(entry.category == ScenarioCategory::Tracking);
    // 旧光束局的逐 tick 事件会在导出时移除，不计入离散点击。
    let shot_count = parsed_report
        .as_ref()
        .filter(|_| !is_beam_or_tracking)
        .map_or(0, |r| r.shot_events.len());
    let duration_sec = usable_duration(
        parsed_report
            .as_ref()
            .map(|r| r.session_meta.duration_sec)
            .filter(|d| d.is_finite() && *d > 0.0)
            .unwrap_or(entry.duration_sec),
    );

    let (replay_ms, frame_count, target_count, raw_rep_bytes) = parsed_report
        .as_ref()
        .and_then(|report| load_companion_replay(&entry.path, report))
        .map(|(data, bytes)| {
            (
                data.duration_ms,
                data.frames.len(),
                data.target_catalog.len(),
                bytes,
            )
        })
        .unwrap_or_default();
    let has_replay = replay_ms > 0;

    // 一档：全局统计表 + 3D 靶面指标摘要 ≈ 1,050 tokens
    let name = parsed_report
        .as_ref()
        .map_or(entry.scenario_name.as_str(), |r| {
            r.session_meta.scenario_name.as_str()
        });
    let est_tier1_tokens = 1_050usize.saturating_add(name_overhead(name));
    // 二档：一档 + 紧凑 CSV 逐发表（每发 ~22 tokens，省去 87% JSON 键名）+ 2s 时间轴 + 关键失误前 350ms 微回放
    let compact_shots_tokens = shot_count.saturating_mul(22);
    let micro_replay_tokens = if has_replay { 1_450 } else { 0 };
    let est_tier2_tokens = est_tier1_tokens
        .saturating_add(compact_shots_tokens)
        .saturating_add(micro_replay_tokens + 450);
    // 三档：二档 + 全程 10Hz（每 100ms 一点）预投影连续靶面轨迹与目标运动流（每秒约 125 tokens）
    // 超长局只导出保留的回放窗口。旧报告的时长还可能是场景预算。
    let full_10hz_tokens = (f64::from(replay_ms) * 0.125).round() as usize;
    let est_tier3_tokens = est_tier2_tokens.saturating_add(full_10hz_tokens);
    let est_raw_125hz_tokens = raw_main
        .len()
        .div_ceil(3)
        .saturating_add(raw_rep_bytes.div_ceil(3));

    Tier3ConfirmState {
        session_key: canonical_session_key(entry),
        scenario_name: entry.scenario_name.clone(),
        date_label: entry.date_label.clone(),
        duration_sec,
        is_beam_or_tracking,
        has_replay_sidecar: has_replay,
        replay_frame_count: frame_count,
        target_count,
        shot_event_count: shot_count,
        est_tier1_tokens,
        est_tier2_tokens,
        est_tier3_tokens,
        est_raw_125hz_tokens,
    }
}

/// 将 Token 数格式化为带千分位逗号的字符串（如 `1050` -> `"1,050"`）
pub fn format_token_count(tokens: usize) -> String {
    let s = tokens.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

/// 基于内存中的 `SessionSummaryEntry` 快速估算单局导出交给 AI 分析的约估 Token（零磁盘 I/O，用于 GUI 实时渲染）
pub(super) fn estimate_single_entry_tokens_fast(
    entry: &SessionSummaryEntry,
    tier: AiReplayDetailTier,
) -> usize {
    let base_l1 = 1_050usize.saturating_add(name_overhead(&entry.scenario_name));
    if tier == AiReplayDetailTier::Tier1Summary {
        return base_l1;
    }

    let est_shots = if entry.category == ScenarioCategory::Tracking || entry.is_backfill {
        0usize
    } else if entry.accuracy_pct > 5.0 && entry.kills_total > 0 {
        ((entry.kills_total as f64) / ((entry.accuracy_pct as f64) / 100.0))
            .round()
            .max(entry.kills_total as f64)
            // The upper cap still applies when a long run has more than 400 kills.
            .min(400.0) as usize
    } else {
        (usable_duration(entry.duration_sec) * 1.5).round() as usize
    };
    let compact_shots_tokens = est_shots.min(260) * 22;
    let micro_replay_tokens = if !entry.is_backfill { 1_450 } else { 0 };
    let tier2 = base_l1.saturating_add(compact_shots_tokens + micro_replay_tokens + 450);

    if tier == AiReplayDetailTier::Tier2KeyReplay {
        return tier2;
    }

    let full_10hz_tokens = if !entry.is_backfill {
        (usable_duration(entry.duration_sec) * 125.0).round() as usize
    } else {
        0
    };
    tier2.saturating_add(full_10hz_tokens)
}

/// 批量估算一次导出交给 AI 分析所需的约估 Token（`web_format == None` 为本地 Agent；`Some(...)` 为网页端打包）
pub fn estimate_batch_export_tokens(
    entries: &[&SessionSummaryEntry],
    tier: AiReplayDetailTier,
    web_format: Option<WebAiExportFormat>,
) -> usize {
    if entries.is_empty() {
        return 0;
    }
    if web_format == Some(WebAiExportFormat::CsvSummary) {
        return entries.iter().fold(200usize, |sum, e| {
            sum.saturating_add(120)
                .saturating_add(name_overhead(&e.scenario_name))
        });
    }
    let sum: usize = entries
        .iter()
        .map(|e| estimate_single_entry_tokens_fast(e, tier))
        .fold(0, usize::saturating_add);
    let prompt_overhead = if web_format.is_some() { 450 } else { 0 };
    sum.saturating_add(prompt_overhead)
}
