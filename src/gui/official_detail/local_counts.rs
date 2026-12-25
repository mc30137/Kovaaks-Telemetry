//! P2 local high-resolution count projection and two-tier clock certification.
//!
//! Only activates when a full `LocalCountTimeline` passes strict identity, ledger,
//! duration, monotonicity/async-settle, and clock-alignment gates. On any failure
//! it returns a concrete [`LocalFallbackReason`] so callers fail closed to P0.
use std::path::Path;

use super::counts::{CountPoint, CountQuality};
use crate::collector::perf_watcher::PerfDecodedRun;
use crate::gui::data::{normalize_scenario_key, parse_timestamp_utc_to_epoch_ms};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::official_history::{HistoryRunRow, OfficialRunRecord, RunId};
use crate::gui::replay_math::ReplaySequence;
use crate::types::{
    AiCoachSessionReport, LocalCountSegment, LocalCountTimeline, COUNT_TIMELINE_SCHEMA_VERSION,
};

pub(crate) const LOCAL_STEP_MS: u32 = 100;
const ACCURACY_BASE_MS: f64 = 3_000.0;
const ACCURACY_MAX_MS: f64 = 4_000.0;
const ACCURACY_TARGET_SHOTS: u64 = 12;
const DELAYED_HIT_EXPAND_MS: f64 = 250.0;
const ASYNC_SETTLE_MS: u32 = 120;
const RATE_WINDOW_MS: f64 = 1_000.0;
const NO_FIRE_MIN_SPAN_MS: f64 = 1_500.0;
const MAX_DURATION_DIFF_MS: f64 = 120.0;
const MAX_INVALID_RATIO: f64 = 0.15;
const TIER2_SEARCH_MAX_MS: i32 = 150;
const TIER2_ACCEPT_MAX_MS: i32 = 100;
const TIER2_EXCLUSION_BUFFER_MS: f64 = 150.0;
const TIER2_MAX_DRIFT_MS: i32 = 60;
const KILL_ECHO_MAX_GAP_MS: u32 = 10;
const KILL_CLOCK_OFFSET_MAX_MS: f64 = 80.0;
const KILL_CLOCK_RESIDUAL_MAX_MS: f64 = 50.0;
const KILL_CROSS_PAIR_MAX_DELTA_MS: f64 = KILL_CLOCK_OFFSET_MAX_MS + KILL_CLOCK_RESIDUAL_MAX_MS;
const EPS: f64 = 1e-6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CountClockTier {
    /// Tier 1: verified kill timestamps aligned to official `Stats.csv`.
    KillAnchored,
    /// Tier 2: kill-less / low-kill 1 Hz counter-envelope cross-correlation.
    CounterCorrelated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LocalFallbackReason {
    UnsupportedSchema(u16),
    IdentityOrContextMismatch,
    PausedOrNonUnitTimeScale,
    DurationUnverifiedOrMismatch {
        local_ms: u32,
        official_ms: u32,
    },
    LedgerMismatch {
        local_fired: u32,
        official_fired: u32,
        local_hit: u32,
        official_hit: u32,
    },
    ExcessiveInvalidSpans {
        invalid_ms: u32,
        duration_ms: u32,
    },
    SegmentBoundsMismatch,
    CountsOutsideOfficialClock,
    NonMonotonicOrAsyncOverflow,
    KillClockMismatch,
    InsufficientOfficialBins,
    CounterCorrelationFailed,
}

impl LocalFallbackReason {
    pub(crate) fn summary(&self, lang: UiLang) -> String {
        match self {
            Self::UnsupportedSchema(v) => match lang {
                UiLang::Zh => format!("本地计数流版本不兼容（v{v}），已回退官方 .perf"),
                UiLang::En => format!("Unsupported local count schema (v{v}); fell back to official .perf"),
            },
            Self::IdentityOrContextMismatch => tr(
                lang,
                "本地计数流与当前官方对局身份不一致，已回退官方 .perf",
                "Local count timeline identity mismatch; fell back to official .perf",
            )
            .into(),
            Self::PausedOrNonUnitTimeScale => tr(
                lang,
                "存在暂停或非 1.0x 时钟倍率，已回退官方 .perf",
                "Run is paused or non-1.0x time scale; fell back to official .perf",
            )
            .into(),
            Self::DurationUnverifiedOrMismatch {
                local_ms,
                official_ms,
            } => match lang {
                UiLang::Zh => format!(
                    "本地时长 ({local_ms}ms) 与官方时长 ({official_ms}ms) 超出容差，已回退官方 .perf"
                ),
                UiLang::En => format!(
                    "Duration mismatch (local {local_ms}ms vs official {official_ms}ms); fell back to official .perf"
                ),
            },
            Self::LedgerMismatch {
                local_fired,
                official_fired,
                local_hit,
                official_hit,
            } => match lang {
                UiLang::Zh => format!(
                    "计数总账未闭合（本地 {local_hit}/{local_fired} vs 官方 {official_hit}/{official_fired}），已回退官方 .perf"
                ),
                UiLang::En => format!(
                    "Ledger mismatch (local {local_hit}/{local_fired} vs official {official_hit}/{official_fired}); fell back to official .perf"
                ),
            },
            Self::ExcessiveInvalidSpans {
                invalid_ms,
                duration_ms,
            } => match lang {
                UiLang::Zh => format!(
                    "本地采集断档占比过高（{invalid_ms}/{duration_ms}ms），已回退官方 .perf"
                ),
                UiLang::En => format!(
                    "Too many local capture gaps ({invalid_ms}/{duration_ms}ms); fell back to official .perf"
                ),
            },
            Self::CountsOutsideOfficialClock => tr(
                lang,
                "对钟后计数落在官方有效对局之外，已回退官方 .perf",
                "Clock alignment places counts outside official play time; using official .perf",
            ).into(),
            Self::SegmentBoundsMismatch => tr(
                lang,
                "采样段起止与实际记录不符，已回退官方 .perf",
                "Local segment bounds do not match recorded samples; fell back to official .perf",
            ).into(),
            Self::NonMonotonicOrAsyncOverflow => tr(
                lang,
                "本地计数非单调或命中超前未在 120ms 内收敛，已回退官方 .perf",
                "Local counters non-monotonic or hit overflow unsettled (>120ms); fell back to official .perf",
            )
            .into(),
            Self::KillClockMismatch => tr(
                lang,
                "击杀时间戳不完整或对钟误差超限，已回退官方 .perf",
                "Kill-timestamp clock alignment failed; fell back to official .perf",
            )
            .into(),
            Self::InsufficientOfficialBins => tr(
                lang,
                "可用于无击杀互相关对钟的官方 1s 桶不足，已回退官方 .perf",
                "Insufficient official 1s bins for correlation alignment; fell back to official .perf",
            )
            .into(),
            Self::CounterCorrelationFailed => tr(
                lang,
                "无击杀计数包络互相关对钟未通过，已回退官方 .perf",
                "Counter-envelope clock correlation failed; fell back to official .perf",
            )
            .into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CountSeriesSource {
    /// P2: local 500 Hz sparse count timeline projected onto a regular high-res grid.
    LocalHighRes {
        step_ms: u16,
        tier: CountClockTier,
        offset_ms: i16,
        has_opening_baseline: bool,
    },
    /// P0: official `.perf` counters (optionally containing reconciled 2s spans).
    OfficialPerf {
        merged_span_count: usize,
        suffix_recovered: bool,
        fallback: Option<LocalFallbackReason>,
    },
}

impl Default for CountSeriesSource {
    fn default() -> Self {
        Self::OfficialPerf {
            merged_span_count: 0,
            suffix_recovered: false,
            fallback: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct LocalCountContext<'a> {
    pub loaded_path: &'a Path,
    pub report: &'a AiCoachSessionReport,
    pub replay: &'a ReplaySequence,
    pub record: &'a OfficialRunRecord,
}

pub(crate) struct LocalCountProjection {
    pub counts: Vec<CountPoint>,
    pub cumulative: Vec<(f64, Option<f64>)>,
    pub source: CountSeriesSource,
}

/// Right-continuous step lookup inside a single segment (counts strictly exclude `opening_baseline`).
fn seg_cum_at(seg: &LocalCountSegment, t_ms: f64) -> (u64, u64) {
    let idx = seg
        .samples
        .partition_point(|s| (s.0 as f64) <= t_ms + EPS);
    if idx == 0 {
        (0, 0)
    } else {
        let s = seg.samples[idx - 1];
        (u64::from(s.1), u64::from(s.2))
    }
}

fn seg_delta(seg: &LocalCountSegment, a_ms: f64, b_ms: f64) -> (u64, u64) {
    let (f0, h0) = seg_cum_at(seg, a_ms);
    let (f1, h1) = seg_cum_at(seg, b_ms);
    (f1.saturating_sub(f0), h1.saturating_sub(h0))
}

/// Cumulative observed counts across segments (strictly excludes `opening_baseline`).
fn global_obs_at(timeline: &LocalCountTimeline, t_ms: f64) -> (u64, u64) {
    let mut last_before: Option<&LocalCountSegment> = None;
    for seg in &timeline.segments {
        if (seg.start_ms as f64) > t_ms + EPS {
            break;
        }
        if (seg.end_ms as f64) >= t_ms - EPS {
            let (rf, rh) = seg_cum_at(seg, t_ms);
            return (u64::from(seg.base_fired) + rf, u64::from(seg.base_hit) + rh);
        }
        last_before = Some(seg);
    }
    if let Some(seg) = last_before {
        if let Some(last) = seg.samples.last() {
            return (
                u64::from(seg.base_fired) + u64::from(last.1),
                u64::from(seg.base_hit) + u64::from(last.2),
            );
        }
        return (u64::from(seg.base_fired), u64::from(seg.base_hit));
    }
    (0, 0)
}

fn global_obs_delta(timeline: &LocalCountTimeline, a_ms: f64, b_ms: f64) -> (u64, u64) {
    let (f0, h0) = global_obs_at(timeline, a_ms);
    let (f1, h1) = global_obs_at(timeline, b_ms);
    (f1.saturating_sub(f0), h1.saturating_sub(h0))
}

fn total_invalid_ms(timeline: &LocalCountTimeline) -> u64 {
    let mut spans = timeline.invalid_spans.clone();
    spans.retain(|&[a, b]| b > a);
    if spans.is_empty() {
        return 0;
    }
    spans.sort_unstable();
    let mut sum = 0u64;
    let (mut cur_a, mut cur_b) = (spans[0][0], spans[0][1]);
    for &[a, b] in &spans[1..] {
        if a <= cur_b {
            cur_b = cur_b.max(b);
        } else {
            sum = sum.saturating_add(u64::from(cur_b - cur_a));
            cur_a = a;
            cur_b = b;
        }
    }
    sum.saturating_add(u64::from(cur_b - cur_a))
}

fn validate_segments(timeline: &LocalCountTimeline) -> Result<(), LocalFallbackReason> {
    if timeline.segments.is_empty() || timeline.duration_ms == 0 {
        return Err(LocalFallbackReason::ExcessiveInvalidSpans {
            invalid_ms: timeline.duration_ms,
            duration_ms: timeline.duration_ms,
        });
    }
    let inv_ms = total_invalid_ms(timeline);
    if (inv_ms as f64) > MAX_INVALID_RATIO * (timeline.duration_ms as f64) + EPS {
        return Err(LocalFallbackReason::ExcessiveInvalidSpans {
            invalid_ms: inv_ms.min(u32::MAX as u64) as u32,
            duration_ms: timeline.duration_ms,
        });
    }
    if timeline.opening_baseline.hit > timeline.opening_baseline.fired {
        return Err(LocalFallbackReason::NonMonotonicOrAsyncOverflow);
    }

    let mut expected_base_fired = 0u64;
    let mut expected_base_hit = 0u64;
    let mut prev_end = 0u32;
    for (idx, seg) in timeline.segments.iter().enumerate() {
        // 稀疏段的起止必须由实际锚点见证；不向缺证的尾端推演轨迹。
        if seg.start_ms > seg.end_ms
            || seg.end_ms > timeline.duration_ms
            || seg.samples.first().is_none_or(|s| s.0 != seg.start_ms || s.1 != 0 || s.2 != 0)
            || seg.samples.last().is_none_or(|s| s.0 != seg.end_ms)
        {
            return Err(LocalFallbackReason::SegmentBoundsMismatch);
        }
        if idx > 0 && seg.start_ms < prev_end {
            return Err(LocalFallbackReason::NonMonotonicOrAsyncOverflow);
        }
        if u64::from(seg.base_fired) != expected_base_fired
            || u64::from(seg.base_hit) != expected_base_hit
        {
            return Err(LocalFallbackReason::NonMonotonicOrAsyncOverflow);
        }
        let mut prev_t = 0u32;
        let mut prev_f = 0u32;
        let mut prev_h = 0u32;
        let mut overflow_since: Option<u32> = None;
        for (si, s) in seg.samples.iter().enumerate() {
            if (si > 0 && s.0 < prev_t) || s.1 < prev_f || s.2 < prev_h {
                return Err(LocalFallbackReason::NonMonotonicOrAsyncOverflow);
            }
            if s.2 > s.1 {
                let since = *overflow_since.get_or_insert(s.0);
                if s.0.saturating_sub(since) > ASYNC_SETTLE_MS {
                    return Err(LocalFallbackReason::NonMonotonicOrAsyncOverflow);
                }
            } else if let Some(since) = overflow_since.take() {
                if s.0.saturating_sub(since) > ASYNC_SETTLE_MS {
                    return Err(LocalFallbackReason::NonMonotonicOrAsyncOverflow);
                }
            }
            prev_t = s.0;
            prev_f = s.1;
            prev_h = s.2;
        }
        if overflow_since.is_some() {
            return Err(LocalFallbackReason::NonMonotonicOrAsyncOverflow);
        }
        expected_base_fired = expected_base_fired.saturating_add(u64::from(prev_f));
        expected_base_hit = expected_base_hit.saturating_add(u64::from(prev_h));
        prev_end = seg.end_ms;
    }

    if u64::from(timeline.opening_baseline.fired).saturating_add(expected_base_fired)
        != u64::from(timeline.clock.total_fired)
        || u64::from(timeline.opening_baseline.hit).saturating_add(expected_base_hit)
            != u64::from(timeline.clock.total_hit)
        || timeline.clock.total_hit > timeline.clock.total_fired
    {
        return Err(LocalFallbackReason::NonMonotonicOrAsyncOverflow);
    }
    Ok(())
}

fn median_f64(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) {
        0.5 * (values[mid - 1] + values[mid])
    } else {
        values[mid]
    }
}

fn exact_subsequence_passes(
    local: &[u32],
    csv: &[f64],
    indices: &[usize],
    duration_ms: f64,
) -> bool {
    if indices.len() != csv.len() || indices.is_empty() {
        return false;
    }
    if f64::from(local[indices[0]]) > 0.15 * duration_ms
        || f64::from(local[indices[indices.len() - 1]]) < 0.85 * duration_ms
    {
        return false;
    }
    let mut diffs = Vec::with_capacity(csv.len());
    for (&idx, &y) in indices.iter().zip(csv) {
        diffs.push(y - f64::from(local[idx]));
    }
    let offset = median_f64(&mut diffs);
    if offset.abs() > KILL_CLOCK_OFFSET_MAX_MS {
        return false;
    }
    indices
        .iter()
        .zip(csv)
        .all(|(&idx, &y)| (f64::from(local[idx]) + offset - y).abs() <= KILL_CLOCK_RESIDUAL_MAX_MS)
}

fn find_cross_cluster_matching(
    local: &[u32],
    csv: &[f64],
    cluster_of: &[usize],
    duration_ms: f64,
    offset: f64,
    residual_limit: f64,
) -> Option<Vec<usize>> {
    let n = csv.len();
    let mut same_idx = vec![None; n];
    let mut diff_idx = vec![None; n];
    let mut diff_from_same = vec![false; n];
    let mut lo = 0usize;
    let mut hi = 0usize;

    for (k, &y) in csv.iter().enumerate() {
        let min_x = y - offset - residual_limit;
        let max_x = y - offset + residual_limit;
        while lo < local.len() && f64::from(local[lo]) < min_x - EPS {
            lo += 1;
        }
        while hi < local.len() && f64::from(local[hi]) <= max_x + EPS {
            hi += 1;
        }
        hi = hi.max(lo);

        let mut cur_same = None;
        let mut cur_diff = None;
        let mut cur_from_same = false;
        let prev_same = if k > 0 { same_idx[k - 1] } else { None };
        let prev_diff = if k > 0 { diff_idx[k - 1] } else { None };

        for i in lo..hi {
            let x = f64::from(local[i]);
            if (x + offset - y).abs() > residual_limit {
                continue;
            }
            if k == 0 && x > 0.15 * duration_ms {
                continue;
            }
            if k + 1 == n && x < 0.85 * duration_ms {
                continue;
            }
            if k == 0 {
                if cluster_of[i] == 0 && cur_same.is_none() {
                    cur_same = Some(i);
                }
                if cluster_of[i] != 0 && cur_diff.is_none() {
                    cur_diff = Some(i);
                }
            } else {
                if cur_same.is_none() && cluster_of[i] == k && prev_same.is_some_and(|p| p < i) {
                    cur_same = Some(i);
                }
                if cur_diff.is_none() {
                    if cluster_of[i] != k && prev_same.is_some_and(|p| p < i) {
                        cur_diff = Some(i);
                        cur_from_same = true;
                    } else if prev_diff.is_some_and(|p| p < i) {
                        cur_diff = Some(i);
                        cur_from_same = false;
                    }
                }
            }
        }
        if cur_same.is_none() && cur_diff.is_none() {
            return None;
        }
        same_idx[k] = cur_same;
        diff_idx[k] = cur_diff;
        diff_from_same[k] = cur_from_same;
    }

    diff_idx[n - 1]?;
    let mut out = vec![0usize; n];
    let mut in_diff = true;
    for k in (0..n).rev() {
        if in_diff {
            out[k] = diff_idx[k]?;
            if k > 0 && diff_from_same[k] {
                in_diff = false;
            }
        } else {
            out[k] = same_idx[k]?;
        }
    }
    Some(out)
}

fn has_cross_cluster_candidate(local: &[u32], csv: &[f64], cluster_of: &[usize]) -> bool {
    let mut j = 0usize;
    for (i, &t) in local.iter().enumerate() {
        let x = f64::from(t);
        while j < csv.len() && csv[j] < x - KILL_CROSS_PAIR_MAX_DELTA_MS - EPS {
            j += 1;
        }
        let mut k = j;
        while k < csv.len() && csv[k] <= x + KILL_CROSS_PAIR_MAX_DELTA_MS + EPS {
            if cluster_of[i] != k && (csv[k] - x).abs() <= KILL_CROSS_PAIR_MAX_DELTA_MS {
                return true;
            }
            k += 1;
        }
    }
    false
}

fn verify_kill_clock(local: &[u32], csv: &[f64], duration_ms: f64) -> Option<i16> {
    if local.len() < 3
        || csv.len() < 3
        || !local.windows(2).all(|w| w[0] < w[1])
        || !csv.windows(2).all(|w| w[0] < w[1])
        || csv
            .iter()
            .any(|&y| !y.is_finite() || y < 0.0 || y > duration_ms + MAX_DURATION_DIFF_MS)
    {
        return None;
    }

    if local.len() == csv.len() {
        if local[0] as f64 > 0.15 * duration_ms
            || (local[local.len() - 1] as f64) < 0.85 * duration_ms
        {
            return None;
        }
        let mut diffs = Vec::with_capacity(local.len());
        for (&x, &y) in local.iter().zip(csv) {
            diffs.push(y - f64::from(x));
        }
        let offset = median_f64(&mut diffs);
        if offset.abs() > KILL_CLOCK_OFFSET_MAX_MS {
            return None;
        }
        for (&x, &y) in local.iter().zip(csv) {
            if (f64::from(x) + offset - y).abs() > KILL_CLOCK_RESIDUAL_MAX_MS {
                return None;
            }
        }
        return Some(offset.round() as i16);
    }

    if local.len() > csv.len()
        && csv
            .windows(2)
            .all(|w| w[1] - w[0] > f64::from(KILL_ECHO_MAX_GAP_MS))
    {
        // 兼容旧版侧车：在官方 CSV 无 <=10ms 同帧多杀的前提下，仅折叠成对（<=2 条/簇）的
        // <=10ms 池化靶标重生回声双计（保留首帧时间戳）；3+ 条紧凑簇拒绝折叠以防误吞快速连杀。
        let mut clusters: Vec<(usize, usize)> = Vec::with_capacity(csv.len());
        let mut cluster_of = vec![0usize; local.len()];
        let mut i = 0;
        while i < local.len() {
            let mut j = i + 1;
            while j < local.len() && local[j].saturating_sub(local[j - 1]) <= KILL_ECHO_MAX_GAP_MS
            {
                j += 1;
            }
            if j - i > 2 {
                return None;
            }
            let cid = clusters.len();
            for slot in &mut cluster_of[i..j] {
                *slot = cid;
            }
            clusters.push((i, j - i));
            i = j;
        }
        if clusters.len() != csv.len() {
            return None;
        }

        let collapsed: Vec<u32> = clusters.iter().map(|&(start, _)| local[start]).collect();
        if collapsed[0] as f64 > 0.15 * duration_ms
            || (collapsed[collapsed.len() - 1] as f64) < 0.85 * duration_ms
        {
            return None;
        }

        // 优先使用无歧义的孤立单点锚点估计时钟偏移；不足 3 个时回退到全量折叠中位数。
        let mut unambiguous_diffs = Vec::new();
        for (k, &(idx, len)) in clusters.iter().enumerate() {
            if len != 1 {
                continue;
            }
            let x = f64::from(local[idx]);
            let y = csv[k];
            let isolated = (y - x).abs() <= KILL_CROSS_PAIR_MAX_DELTA_MS
                && (idx == 0 || (y - f64::from(local[idx - 1])).abs() > KILL_CROSS_PAIR_MAX_DELTA_MS)
                && (idx + 1 == local.len()
                    || (f64::from(local[idx + 1]) - y).abs() > KILL_CROSS_PAIR_MAX_DELTA_MS)
                && (k == 0 || (x - csv[k - 1]).abs() > KILL_CROSS_PAIR_MAX_DELTA_MS)
                && (k + 1 == csv.len() || (csv[k + 1] - x).abs() > KILL_CROSS_PAIR_MAX_DELTA_MS);
            if isolated {
                unambiguous_diffs.push(y - x);
            }
        }
        let offset = if unambiguous_diffs.len() >= 3 {
            median_f64(&mut unambiguous_diffs)
        } else {
            let mut all_diffs: Vec<f64> = collapsed
                .iter()
                .zip(csv)
                .map(|(&x, &y)| y - f64::from(x))
                .collect();
            median_f64(&mut all_diffs)
        };
        if offset.abs() > KILL_CLOCK_OFFSET_MAX_MS {
            return None;
        }
        for (&x, &y) in collapsed.iter().zip(csv) {
            if (f64::from(x) + offset - y).abs() > KILL_CLOCK_RESIDUAL_MAX_MS {
                return None;
            }
        }

        // 唯一性与稳定性检验：若存在任何跨簇候选配对能在残差/偏移门禁内形成合法替代解释，
        // 说明局部折叠存在多解歧义，拒绝赋予 Tier 1 高置信身份。
        if !has_cross_cluster_candidate(local, csv, &cluster_of) {
            return Some(offset.round() as i16);
        }
        if find_cross_cluster_matching(
            local,
            csv,
            &cluster_of,
            duration_ms,
            offset,
            KILL_CLOCK_RESIDUAL_MAX_MS,
        )
        .is_some()
        {
            return None;
        }
        let max_probe = KILL_CLOCK_OFFSET_MAX_MS as i32;
        for probe_ms in -max_probe..=max_probe {
            if let Some(alt) = find_cross_cluster_matching(
                local,
                csv,
                &cluster_of,
                duration_ms,
                f64::from(probe_ms),
                KILL_CLOCK_RESIDUAL_MAX_MS + 0.5,
            ) {
                if exact_subsequence_passes(local, csv, &alt, duration_ms) {
                    return None;
                }
            }
        }
        return Some(offset.round() as i16);
    }

    None
}

fn pearson_r(a: &[f64], b: &[f64]) -> Option<f64> {
    if a.len() != b.len() || a.len() < 2 {
        return None;
    }
    let n = a.len() as f64;
    let ma = a.iter().sum::<f64>() / n;
    let mb = b.iter().sum::<f64>() / n;
    let mut cov = 0.0;
    let mut va = 0.0;
    let mut vb = 0.0;
    for (&x, &y) in a.iter().zip(b) {
        let dx = x - ma;
        let dy = y - mb;
        cov += dx * dy;
        va += dx * dx;
        vb += dy * dy;
    }
    if va <= 1e-6 || vb <= 1e-6 {
        return None;
    }
    Some(cov / (va * vb).sqrt())
}

fn verify_counter_correlation(
    decoded: &PerfDecodedRun,
    timeline: &LocalCountTimeline,
    verified_end_s: f64,
) -> Result<i16, LocalFallbackReason> {
    let mut excl: Vec<(f64, f64)> = Vec::new();
    if timeline.opening_baseline.fired > 0 {
        excl.push((
            0.0,
            timeline.opening_baseline.first_live_ms as f64 + TIER2_EXCLUSION_BUFFER_MS,
        ));
    }
    for &[a, b] in &timeline.invalid_spans {
        excl.push((
            a as f64 - TIER2_EXCLUSION_BUFFER_MS,
            b as f64 + TIER2_EXCLUSION_BUFFER_MS,
        ));
    }

    // Only independent official 1s bins outside the ±150ms buffered exclusion zones.
    let b_obs: Vec<(f64, f64, f64, f64)> = decoded
        .chart_clock
        .bins
        .iter()
        .filter(|b| !b.needs_verified_end && (b.end_s - b.start_s - 1.0).abs() <= EPS)
        .filter_map(|b| {
            let lo = b.start_s * 1000.0;
            let hi = b.end_s * 1000.0;
            let excluded = excl.iter().any(|&(za, zb)| lo < zb - EPS && hi > za + EPS);
            (!excluded).then_some((lo, hi, b.fired as f64, b.hits as f64))
        })
        .collect();

    let min_bins = 10usize.max((0.75 * verified_end_s).floor() as usize);
    let sum_p_fired: f64 = b_obs.iter().map(|b| b.2).sum();
    let sum_p_hits: f64 = b_obs.iter().map(|b| b.3).sum();
    let active_bounds = b_obs
        .iter()
        .filter(|b| b.2 > 0.0)
        .fold(None::<(f64, f64)>, |acc, b| {
            Some(match acc {
                None => (b.0, b.1),
                Some((lo, hi)) => (lo.min(b.0), hi.max(b.1)),
            })
        });
    let active_span_ok =
        active_bounds.is_some_and(|(lo, hi)| hi - lo >= 0.60 * verified_end_s * 1000.0 - EPS);
    if b_obs.len() < min_bins || sum_p_fired < 20.0 || !active_span_ok {
        return Err(LocalFallbackReason::InsufficientOfficialBins);
    }

    let p_fired: Vec<f64> = b_obs.iter().map(|b| b.2).collect();
    let p_hits: Vec<f64> = b_obs.iter().map(|b| b.3).collect();
    let var_p_fired = {
        let m = sum_p_fired / p_fired.len() as f64;
        p_fired.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / p_fired.len() as f64
    };
    let use_hits_mode = var_p_fired <= 1e-6;

    let score_slice = |bins: &[(f64, f64, f64, f64)], delta: i32| -> (f64, f64) {
        let d = delta as f64;
        let mut l1_f = 0.0;
        let mut l1_h = 0.0;
        for &(lo, hi, pf, ph) in bins {
            let (lf, lh) = global_obs_delta(timeline, lo - d, hi - d);
            l1_f += (lf as f64 - pf).abs();
            l1_h += (lh as f64 - ph).abs();
        }
        (l1_f, l1_h)
    };

    let mut best_delta = 0i32;
    let mut best_key = (f64::INFINITY, f64::INFINITY, i32::MAX);
    for delta in (-TIER2_SEARCH_MAX_MS..=TIER2_SEARCH_MAX_MS).step_by(10) {
        let (l1_f, l1_h) = score_slice(&b_obs, delta);
        let key = if use_hits_mode {
            (l1_h, l1_f, delta.abs())
        } else {
            (l1_f, l1_h, delta.abs())
        };
        if key.0 + 1e-9 < best_key.0
            || ((key.0 - best_key.0).abs() <= 1e-9
                && (key.1 + 1e-9 < best_key.1
                    || ((key.1 - best_key.1).abs() <= 1e-9 && key.2 < best_key.2)))
        {
            best_key = key;
            best_delta = delta;
        }
    }
    if best_delta.abs() > TIER2_ACCEPT_MAX_MS {
        return Err(LocalFallbackReason::CounterCorrelationFailed);
    }

    let d = best_delta as f64;
    let mut l_fired = Vec::with_capacity(b_obs.len());
    let mut l_hits = Vec::with_capacity(b_obs.len());
    let mut l1_f = 0.0;
    let mut l1_h = 0.0;
    for &(lo, hi, pf, ph) in &b_obs {
        let (lf, lh) = global_obs_delta(timeline, lo - d, hi - d);
        l_fired.push(lf as f64);
        l_hits.push(lh as f64);
        l1_f += (lf as f64 - pf).abs();
        l1_h += (lh as f64 - ph).abs();
    }

    if use_hits_mode {
        if sum_p_hits < 10.0 || l1_h / sum_p_hits > 0.05 {
            return Err(LocalFallbackReason::CounterCorrelationFailed);
        }
        let r_h = pearson_r(&l_hits, &p_hits).ok_or(LocalFallbackReason::CounterCorrelationFailed)?;
        if r_h < 0.92 {
            return Err(LocalFallbackReason::CounterCorrelationFailed);
        }
    } else {
        if l1_f / sum_p_fired > 0.04 {
            return Err(LocalFallbackReason::CounterCorrelationFailed);
        }
        let r_f =
            pearson_r(&l_fired, &p_fired).ok_or(LocalFallbackReason::CounterCorrelationFailed)?;
        if r_f < 0.94 {
            return Err(LocalFallbackReason::CounterCorrelationFailed);
        }
    }

    // Half-split drift check (|delta_1 - delta_2| <= 60ms).
    let mid = b_obs.len() / 2;
    let best_for = |slice: &[(f64, f64, f64, f64)]| -> i32 {
        let mut bd = 0i32;
        let mut bk = (f64::INFINITY, f64::INFINITY, i32::MAX);
        for delta in (-TIER2_SEARCH_MAX_MS..=TIER2_SEARCH_MAX_MS).step_by(10) {
            let (lf, lh) = score_slice(slice, delta);
            let k = if use_hits_mode {
                (lh, lf, delta.abs())
            } else {
                (lf, lh, delta.abs())
            };
            if k.0 + 1e-9 < bk.0
                || ((k.0 - bk.0).abs() <= 1e-9
                    && (k.1 + 1e-9 < bk.1 || ((k.1 - bk.1).abs() <= 1e-9 && k.2 < bk.2)))
            {
                bk = k;
                bd = delta;
            }
        }
        bd
    };
    let d1 = best_for(&b_obs[..mid]);
    let d2 = best_for(&b_obs[mid..]);
    if (d1 - d2).abs() > TIER2_MAX_DRIFT_MS {
        return Err(LocalFallbackReason::CounterCorrelationFailed);
    }

    Ok(best_delta as i16)
}

fn align_count_window(
    timeline: &LocalCountTimeline,
    mut ra: f64,
    mut rb: f64,
    eff_lo: f64,
    eff_hi: f64,
) -> Option<(f64, f64)> {
    let blind_end = (timeline.opening_baseline.fired > 0)
        .then_some(timeline.opening_baseline.first_live_ms as f64);
    let hits_invalid = |lo: f64, hi: f64| {
        timeline
            .invalid_spans
            .iter()
            .any(|&[ia, ib]| lo < ib as f64 - EPS && hi > ia as f64 + EPS)
    };
    if hits_invalid(ra, rb) {
        return None;
    }
    let max_iters = timeline.held_spans.len() + 1;
    for _ in 0..max_iters {
        let mut changed = false;
        for &[h0, h1] in &timeline.held_spans {
            let (h0, h1) = (h0 as f64, h1 as f64);
            // Only expand when an endpoint falls *strictly inside* a held_span.
            if h0 + EPS < ra && ra < h1 - EPS {
                if h0 < eff_lo - EPS
                    || blind_end.is_some_and(|be| h0 < be - EPS)
                    || hits_invalid(h0, rb)
                {
                    return None;
                }
                ra = h0;
                changed = true;
            }
            if h0 + EPS < rb && rb < h1 - EPS {
                if h1 > eff_hi + EPS || hits_invalid(ra, h1) {
                    return None;
                }
                rb = h1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    (rb > ra + EPS).then_some((ra, rb))
}

fn project_local_counts(
    timeline: &LocalCountTimeline,
    tier: CountClockTier,
    offset_ms: i16,
    verified_end_s: f64,
) -> LocalCountProjection {
    let off = f64::from(offset_ms);
    let to_axis_s = |ms: f64| ((ms + off) / 1000.0).clamp(0.0, verified_end_s);
    let has_blind = timeline.opening_baseline.fired > 0;
    let blind_ms = timeline.opening_baseline.first_live_ms as f64;
    let step = f64::from(LOCAL_STEP_MS);

    let mut counts = Vec::new();
    let mut cumulative = Vec::new();

    if has_blind && blind_ms > EPS {
        let blind_end_s = to_axis_s(blind_ms);
        counts.push(CountPoint {
            t: 0.5 * blind_end_s,
            rate_t: 0.5 * blind_end_s,
            accuracy: None,
            rate: None,
            hits: 0,
            shots: 0,
            start_s: 0.0,
            end_s: blind_end_s,
            rate_start_s: 0.0,
            rate_end_s: blind_end_s,
            cell_lo: 0.0,
            cell_hi: blind_end_s,
            is_merged_span: false,
            window_uses_merged: false,
            is_opening_blind: true,
            quality: CountQuality::Missing,
        });
    }

    let mut prev_seg_hi_s: Option<f64> = has_blind.then(|| to_axis_s(blind_ms)).filter(|&v| v > 0.0);

    for seg in &timeline.segments {
        let eff_lo = if has_blind {
            (seg.start_ms as f64).max(blind_ms)
        } else {
            seg.start_ms as f64
        };
        // Clip in the source clock before taking any deltas. Clamping timestamps
        // only at display time would fold out-of-match shots onto the endpoints.
        let eff_lo = eff_lo.max(-off);
        let eff_hi = f64::from(seg.end_ms).min(verified_end_s * 1000.0 - off);
        if eff_hi < eff_lo - EPS {
            continue;
        }
        let eff_lo_s = to_axis_s(eff_lo);
        let eff_hi_s = to_axis_s(eff_hi);
        if let Some(prev_hi) = prev_seg_hi_s {
            if eff_lo_s > prev_hi + 1e-4 && counts.last().is_none_or(|p| !p.is_opening_blind) {
                counts.push(CountPoint {
                    t: 0.5 * (prev_hi + eff_lo_s),
                    rate_t: 0.5 * (prev_hi + eff_lo_s),
                    accuracy: None,
                    rate: None,
                    hits: 0,
                    shots: 0,
                    start_s: prev_hi,
                    end_s: eff_lo_s,
                    rate_start_s: prev_hi,
                    rate_end_s: eff_lo_s,
                    cell_lo: prev_hi,
                    cell_hi: eff_lo_s,
                    is_merged_span: false,
                    window_uses_merged: false,
                    is_opening_blind: false,
                    quality: CountQuality::Missing,
                });
                if !cumulative.is_empty() {
                    cumulative.push((0.5 * (prev_hi + eff_lo_s), None));
                }
            }
        }

        let mut ts = Vec::new();
        let mut cur = eff_lo;
        while cur + EPS < eff_hi {
            ts.push(cur);
            cur += step;
        }
        ts.push(eff_hi);

        let seg_len = eff_hi - eff_lo;
        for (i, &t_ms) in ts.iter().enumerate() {
            let cell_lo_ms = if i == 0 {
                eff_lo
            } else {
                0.5 * (ts[i - 1] + t_ms)
            };
            let cell_hi_ms = if i + 1 == ts.len() {
                eff_hi
            } else {
                0.5 * (t_ms + ts[i + 1])
            };

            // Cumulative accuracy: add opening_baseline strictly once from first_live_ms onward.
            let (rf, rh) = seg_cum_at(seg, t_ms);
            let cum_f = u64::from(timeline.opening_baseline.fired)
                + u64::from(seg.base_fired)
                + rf;
            let cum_h =
                u64::from(timeline.opening_baseline.hit) + u64::from(seg.base_hit) + rh;
            let t_s = to_axis_s(t_ms);
            let t_in_held = timeline.held_spans.iter().any(|&[lo, hi]| {
                f64::from(lo) < t_ms && t_ms < f64::from(hi)
            });
            if cum_f > 0 && cum_h <= cum_f && !t_in_held {
                cumulative.push((t_s, Some(100.0 * cum_h as f64 / cum_f as f64)));
            } else if !cumulative.is_empty() {
                // 读数保持或异步未收敛，不能把上次有效值画成这一刻的新测量。
                cumulative.push((t_s, None));
            }

            // Local accuracy window: 3–4 s shot-weighted, shifted inside [eff_lo, eff_hi].
            let (mut a_ms, mut b_ms) = if seg_len <= ACCURACY_BASE_MS {
                (eff_lo, eff_hi)
            } else {
                let start = (t_ms - 0.5 * ACCURACY_BASE_MS)
                    .min(eff_hi - ACCURACY_BASE_MS)
                    .max(eff_lo);
                (start, start + ACCURACY_BASE_MS)
            };
            // 保持段内无法定位计数跳变：与射速共用真实窗口端点，显示实际跨度。
            let aligned = |a, b| align_count_window(timeline, a, b, eff_lo, eff_hi);
            let nominal = |a,b| aligned(a,b).filter(|(x,y)| y-x <= ACCURACY_MAX_MS+EPS);
            let mut window = nominal(a_ms, b_ms);
            let read = |w: Option<(f64,f64)>| w.map_or((0,0), |(a,b)| seg_delta(seg,a,b));
            let (mut df, mut dh) = read(window);
            if df < ACCURACY_TARGET_SHOTS && seg_len > ACCURACY_BASE_MS {
                let want = ACCURACY_MAX_MS.min(seg_len);
                let start = (t_ms - 0.5 * want).min(eff_hi - want).max(eff_lo);
                // Growth is optional: do not drop an observed short window solely
                // because a held edge makes its longer replacement uncertifiable.
                if let Some(w) = nominal(start, start + want) {
                    window = Some(w);
                    (df, dh) = read(window);
                }
            }
            if let Some((a,b)) = window { a_ms=a; b_ms=b; }
            // Refinement #4: delayed-hit ΔHit > ΔFired -> expand left boundary up to 250ms first.
            if dh > df {
                let limit_lo = (a_ms - DELAYED_HIT_EXPAND_MS).max(eff_lo);
                let mut try_lo = a_ms;
                while try_lo > limit_lo + EPS && dh > df {
                    try_lo = (try_lo - 10.0).max(limit_lo);
                    let Some((a,b)) = aligned(try_lo,b_ms) else { break };
                    if a < limit_lo - EPS { break; }
                    (df,dh) = seg_delta(seg,a,b);
                    a_ms=a;
                    try_lo=a;
                }
            }
            let acc_overlaps_held = timeline
                .held_spans
                .iter()
                .any(|&[h0, h1]| a_ms < h1 as f64 - EPS && b_ms > h0 as f64 + EPS);
            let quality = if window.is_none() {
                CountQuality::Missing
            } else if dh > df {
                CountQuality::InvalidCounts
            } else if df == 0 {
                if !acc_overlaps_held && b_ms - a_ms >= NO_FIRE_MIN_SPAN_MS - EPS {
                    CountQuality::NoFire
                } else {
                    CountQuality::Missing
                }
            } else if df < ACCURACY_TARGET_SHOTS {
                CountQuality::LowSample
            } else {
                CountQuality::Observed
            };
            let accuracy = match quality {
                CountQuality::Observed | CountQuality::LowSample => {
                    Some(100.0 * dh as f64 / df as f64)
                }
                _ => None,
            };

            // Firing-rate window: 1.0 s with HeldFallback outward endpoint alignment + guard.
            let (rate, rate_start_s, rate_end_s) = if seg_len < RATE_WINDOW_MS - EPS {
                (None, to_axis_s(eff_lo), to_axis_s(eff_hi))
            } else {
                let r_start = (t_ms - 0.5 * RATE_WINDOW_MS)
                    .min(eff_hi - RATE_WINDOW_MS)
                    .max(eff_lo);
                let r_end = r_start + RATE_WINDOW_MS;
                match align_count_window(timeline, r_start, r_end, eff_lo, eff_hi) {
                    None => (None, to_axis_s(r_start), to_axis_s(r_end)),
                    Some((ra, rb)) => {
                        let (rf, _) = seg_delta(seg, ra, rb);
                        let overlaps_held = timeline
                            .held_spans
                            .iter()
                            .any(|&[h0, h1]| ra < h1 as f64 - EPS && rb > h0 as f64 + EPS);
                        let r = if rf == 0 && (overlaps_held || t_in_held) {
                            None
                        } else {
                            Some(rf as f64 / ((rb - ra) / 1000.0))
                        };
                        (r, to_axis_s(ra), to_axis_s(rb))
                    }
                }
            };

            counts.push(CountPoint {
                t: t_s,
                rate_t: t_s,
                accuracy,
                rate,
                hits: dh,
                shots: df,
                start_s: to_axis_s(a_ms),
                end_s: to_axis_s(b_ms),
                rate_start_s,
                rate_end_s,
                cell_lo: to_axis_s(cell_lo_ms),
                cell_hi: to_axis_s(cell_hi_ms),
                is_merged_span: false,
                window_uses_merged: false,
                is_opening_blind: false,
                quality,
            });
        }
        prev_seg_hi_s = Some(eff_hi_s);
    }

    LocalCountProjection {
        counts,
        cumulative,
        source: CountSeriesSource::LocalHighRes {
            step_ms: LOCAL_STEP_MS as u16,
            tier,
            offset_ms,
            has_opening_baseline: has_blind,
        },
    }
}

/// Full P2 admission, two-tier clock certification, and high-res projection.
pub(crate) fn verify_and_project(
    row: &HistoryRunRow,
    decoded: &PerfDecodedRun,
    ctx: LocalCountContext<'_>,
    timeline: &LocalCountTimeline,
) -> Result<LocalCountProjection, LocalFallbackReason> {
    if timeline.schema_version != COUNT_TIMELINE_SCHEMA_VERSION {
        return Err(LocalFallbackReason::UnsupportedSchema(
            timeline.schema_version,
        ));
    }

    let meta = &ctx.report.session_meta;
    let ic = &meta.integrity_check;
    let key = normalize_scenario_key(&meta.scenario_name);
    let Some(path) = row.evidence.perf_path.as_deref() else {
        return Err(LocalFallbackReason::IdentityOrContextMismatch);
    };
    let report_stem = ctx
        .loaded_path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or(LocalFallbackReason::IdentityOrContextMismatch)?;
    let epoch = parse_timestamp_utc_to_epoch_ms(&meta.timestamp_utc)
        .and_then(|v| i64::try_from(v).ok())
        .ok_or(LocalFallbackReason::IdentityOrContextMismatch)?;

    // Identity binding (same rigor as view_speed::for_score_clock, without rejecting >160s replay truncation).
    if !matches!(&row.id, RunId::Telemetry(p) if p == ctx.loaded_path)
        || row.evidence.telemetry_path.as_deref() != Some(ctx.loaded_path)
        || !row.badge.is_complete()
        || row.is_synthetic
        || row.is_empty_run
        || !ic.perf_file_matched
        || ic.duration_unverified
        || key.is_empty()
        || row.scenario_key != key
        || normalize_scenario_key(&ctx.replay.scenario_name) != key
        || normalize_scenario_key(&decoded.summary.scenario_name) != key
        || ctx.record.perf_path.as_deref() != Some(path)
        || row.evidence.csv_path.is_none()
        || row.evidence.csv_path != ctx.record.csv_path
        || ctx.record.scenario_key != key
        || ctx.record.stem_tag20.len() != 20
        || !report_stem
            .rsplit_once('_')
            .is_some_and(|(lhs, _)| lhs.ends_with(&format!("_{}", ctx.record.stem_tag20)))
        || ctx
            .report
            .replay_file
            .as_deref()
            != Some(format!("{report_stem}.replay.json").as_str())
        || epoch <= 0
        || epoch != timeline.clock.session_start_utc_ms
        || (!meta.scenario_hash.is_empty()
            && !decoded.summary.scenario_hash.is_empty()
            && meta.scenario_hash != decoded.summary.scenario_hash)
    {
        return Err(LocalFallbackReason::IdentityOrContextMismatch);
    }

    let official = &ctx.record.summary;
    if !decoded.chart_clock.score_clock_ok
        || decoded.chart_clock.paused
        || !decoded.summary.perf_file_matched
        || !official.perf_file_matched
        || !decoded.time_scale.is_finite()
        || (decoded.time_scale - 1.0).abs() > 1e-6
        || official.pauses != Some((0, 0.0))
        || !decoded.summary.official_score.is_finite()
        || !official.official_score.is_finite()
        || (decoded.summary.official_score - official.official_score).abs() > 0.001
    {
        return Err(LocalFallbackReason::PausedOrNonUnitTimeScale);
    }

    let verified_end_s = decoded
        .chart_clock
        .verified_end_s
        .filter(|v| v.is_finite() && *v >= 1.0)
        .ok_or(LocalFallbackReason::DurationUnverifiedOrMismatch {
            local_ms: timeline.duration_ms,
            official_ms: 0,
        })?;
    let official_ms = (verified_end_s * 1000.0).round() as u32;
    if (timeline.duration_ms as f64 - verified_end_s * 1000.0).abs() > MAX_DURATION_DIFF_MS {
        return Err(LocalFallbackReason::DurationUnverifiedOrMismatch {
            local_ms: timeline.duration_ms,
            official_ms,
        });
    }

    if decoded.chart_clock.fired_conflict
        || decoded.chart_clock.hits_conflict
        || timeline.clock.total_fired != decoded.summary.official_shots_fired
        || timeline.clock.total_hit != decoded.summary.official_shots_hit
    {
        return Err(LocalFallbackReason::LedgerMismatch {
            local_fired: timeline.clock.total_fired,
            official_fired: decoded.summary.official_shots_fired,
            local_hit: timeline.clock.total_hit,
            official_hit: decoded.summary.official_shots_hit,
        });
    }

    validate_segments(timeline)?;

    // Tier 1 (kill-anchored) when official verified kill timestamps are available (>= 3).
    let (tier, offset_ms) = if official.official_kills_verified && official.official_kills >= 3 {
        // 高击杀局不能把不完整的证据当作完整时钟，也不能降级绕过核验。
        if official.csv_kill_timestamps_ms.len() != official.official_kills as usize {
            return Err(LocalFallbackReason::KillClockMismatch);
        }
        let off = verify_kill_clock(
            &timeline.clock.kill_timestamps_ms,
            &official.csv_kill_timestamps_ms,
            verified_end_s * 1000.0,
        )
        .ok_or(LocalFallbackReason::KillClockMismatch)?;
        (CountClockTier::KillAnchored, off)
    } else {
        // Tier 2 (kill-less / low-kill counter-envelope cross-correlation).
        let off = verify_counter_correlation(decoded, timeline, verified_end_s)?;
        (CountClockTier::CounterCorrelated, off)
    };

    // A good clock fit and equal headline totals are not enough when a
    // nonzero event would be dropped by the official bounds. An empty tail
    // marker is harmless. Events exactly at 0 or T remain in the ledger.
    let first = -f64::from(offset_ms);
    let last = verified_end_s * 1000.0 - f64::from(offset_ms);
    let opening_unknown = timeline.opening_baseline.fired > 0
        && (first > 0.0 || f64::from(timeline.opening_baseline.first_live_ms) > last);
    if opening_unknown
        || (first > 0.0 && global_obs_at(timeline, first - 1.0) != (0, 0))
        || (last < f64::from(timeline.duration_ms)
            && global_obs_at(timeline, last) != global_obs_at(timeline, f64::from(timeline.duration_ms)))
    {
        return Err(LocalFallbackReason::CountsOutsideOfficialClock);
    }

    Ok(project_local_counts(timeline, tier, offset_ms, verified_end_s))
}

/// Helper for future same-grid PB comparisons: re-aggregate local high-res counts
/// onto exact 1-second buckets `[sec, sec+1]` in official clock coordinates.
/// Returns `(sec_index, fired, hits)`.
#[allow(dead_code, reason = "同期比较未来共用的整数秒投影接口，现有回归检查实际计数守恒")]
pub(crate) fn project_to_1s_grid(
    timeline: &LocalCountTimeline,
    offset_ms: i16,
    verified_end_s: f64,
) -> Vec<(u32, u32, u32)> {
    let n = verified_end_s.ceil().max(0.0) as u32;
    let d = f64::from(offset_ms);
    let mut out = Vec::with_capacity(n as usize);
    for sec in 0..n {
        let lo = sec as f64 * 1000.0 - d;
        let hi = ((sec + 1) as f64).min(verified_end_s) * 1000.0 - d;
        let (f, h) = global_obs_delta(timeline, lo, hi);
        out.push((sec, f.min(u32::MAX as u64) as u32, h.min(u32::MAX as u64) as u32));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::perf_watcher::chart_clock::PerfChartBin;
    use crate::gui::official_history::{
        compute_capabilities, official_stem_tag20, DisplaySourceBadge, RunEvidence,
    };
    use crate::types::{
        count_sample_flags, CountDeltaTuple, LocalClockEvidence, LocalOpeningBaseline,
    };
    use std::path::PathBuf;

    fn mk_fixture(
        tl: LocalCountTimeline,
        bins: Vec<PerfChartBin>,
        official_kills: u32,
        csv_kills: Vec<f64>,
    ) -> (
        HistoryRunRow,
        PathBuf,
        AiCoachSessionReport,
        ReplaySequence,
        PerfDecodedRun,
        OfficialRunRecord,
    ) {
        let tag = official_stem_tag20("synthetic - Challenge - #1");
        let p = PathBuf::from(format!("scene_{tag}_100001.json"));
        let evidence = RunEvidence {
            telemetry_path: Some(p.clone()),
            perf_path: Some("one.perf".into()),
            csv_path: Some("one.csv".into()),
            has_replay_sidecar: true,
            had_pause: false,
        };
        let badge = DisplaySourceBadge::Complete;
        let name = "Synthetic";
        let row = HistoryRunRow {
            id: RunId::Telemetry(p.clone()),
            scenario_name: name.into(),
            scenario_key: normalize_scenario_key(name),
            epoch_ms: 100_001_000,
            date_label: String::new(),
            date_day: String::new(),
            score: 100.0,
            accuracy_pct: Some(75.0),
            kills_total: Some(official_kills),
            avg_ttk_ms: None,
            duration_sec: Some(tl.duration_ms as f64 / 1000.0),
            cm_per_360: None,
            is_empty_run: false,
            is_synthetic: false,
            badge,
            capabilities: compute_capabilities(badge, &evidence),
            evidence,
            telemetry_index: Some(0),
        };
        let mut report = AiCoachSessionReport::default();
        report.session_meta.scenario_name = name.into();
        report.session_meta.timestamp_utc = "1970-01-02T03:46:41Z".into();
        report.session_meta.duration_sec = tl.duration_ms as f64 / 1000.0;
        report.session_meta.integrity_check.perf_file_matched = true;
        report.replay_file = Some(format!(
            "{}.replay.json",
            p.file_stem().unwrap().to_str().unwrap()
        ));
        let replay = ReplaySequence::build(&crate::types::SessionReplayData {
            scenario_name: name.into(),
            session_start_utc_ms: 100_001_000,
            duration_ms: tl.duration_ms,
            count_timeline: Some(tl.clone()),
            ..Default::default()
        });
        let mut decoded = PerfDecodedRun::default();
        decoded.summary.perf_file_matched = true;
        decoded.summary.scenario_name = name.into();
        decoded.summary.official_score = 100.0;
        decoded.summary.official_shots_fired = tl.clock.total_fired;
        decoded.summary.official_shots_hit = tl.clock.total_hit;
        decoded.time_scale = 1.0;
        decoded.chart_clock.score_clock_ok = true;
        decoded.chart_clock.verified_end_s = Some(tl.duration_ms as f64 / 1000.0);
        decoded.chart_clock.bins = bins.into();

        let mut summary = decoded.summary.clone();
        summary.pauses = Some((0, 0.0));
        summary.official_kills = official_kills;
        summary.official_kills_verified = true;
        summary.csv_kill_timestamps_ms = csv_kills;
        let record = OfficialRunRecord {
            verified_sectors: 0,
            score_trace: None,
            stem: "synthetic - Challenge - #1".into(),
            stem_tag20: tag,
            scenario_name: name.into(),
            scenario_key: normalize_scenario_key(name),
            epoch_ms: 100_001_000,
            perf_path: Some("one.perf".into()),
            csv_path: Some("one.csv".into()),
            summary,
        };
        (row, p, report, replay, decoded, record)
    }

    fn simple_timeline(samples: Vec<CountDeltaTuple>, duration_ms: u32) -> LocalCountTimeline {
        let last = samples.last().copied().unwrap();
        LocalCountTimeline {
            schema_version: COUNT_TIMELINE_SCHEMA_VERSION,
            source_hz: 500,
            duration_ms,
            is_beam_tracking: false,
            opening_baseline: LocalOpeningBaseline::default(),
            clock: LocalClockEvidence {
                session_start_utc_ms: 100_001_000,
                trim_head_ms: 0,
                kill_timestamps_ms: Vec::new(),
                total_fired: last.1,
                total_hit: last.2,
                max_frame_dt_ms: 4,
            },
            segments: vec![LocalCountSegment {
                segment_id: 0,
                start_ms: samples[0].0,
                end_ms: last.0,
                base_fired: 0,
                base_hit: 0,
                samples,
            }],
            held_spans: Vec::new(),
            invalid_spans: Vec::new(),
        }
    }

    #[test]
    fn t3_held_fallback_endpoint_alignment_and_boundary_guard() {
        let mut samples = vec![CountDeltaTuple(0, 0, 0, count_sample_flags::SEGMENT_START)];
        for sec in 1..=20u32 {
            samples.push(CountDeltaTuple(
                sec * 1000,
                sec * 4,
                sec * 3,
                count_sample_flags::COUNTER_CHANGE,
            ));
        }
        let mut tl = simple_timeline(samples, 20_000);
        // (a) held_span cuts right endpoint of [9500, 10500] -> expands to [9500, 10700] (1.2s)
        tl.held_spans.push([10_200, 10_700]);
        let proj = project_local_counts(&tl, CountClockTier::KillAnchored, 0, 20.0);
        let cut_pt = proj.counts.iter().find(|p| (p.t - 10.0).abs() < 0.01).unwrap();
        assert!((cut_pt.rate_start_s - 9.5).abs() < 1e-6);
        assert!((cut_pt.rate_end_s - 10.7).abs() < 1e-6);
        assert!(cut_pt.rate.is_some());

        // (b) held_span strictly inside [14500, 15500] -> window untouched
        tl.held_spans = vec![[14_700, 15_100]];
        let proj2 = project_local_counts(&tl, CountClockTier::KillAnchored, 0, 20.0);
        let inner_pt = proj2.counts.iter().find(|p| (p.t - 15.0).abs() < 0.01).unwrap();
        assert!((inner_pt.rate_start_s - 14.5).abs() < 1e-6);
        assert!((inner_pt.rate_end_s - 15.5).abs() < 1e-6);

        // (c) outward expansion crossing segment boundary or invalid_span -> rate = None
        tl.held_spans = vec![[100, 600]];
        tl.invalid_spans = vec![[0, 150]];
        let aligned = align_count_window(&tl, 300.0, 1_300.0, 200.0, 20_000.0);
        assert!(aligned.is_none());
        // Crossing opening blind window
        tl.invalid_spans.clear();
        tl.opening_baseline = LocalOpeningBaseline {
            fired: 5,
            hit: 3,
            first_live_ms: 400,
        };
        assert!(align_count_window(&tl, 500.0, 1_500.0, 400.0, 20_000.0).is_none());
    }

    #[test]
    fn t4_delayed_hit_leftward_expand_beam_batch_and_unsettled_overflow() {
        // (a) Projectile hit lands 45ms after fire; leftward expansion <= 250ms recovers it.
        let mut s = vec![CountDeltaTuple(0, 0, 0, count_sample_flags::SEGMENT_START)];
        let mut f = 0;
        let mut h = 0;
        for sec in 0..8u32 {
            let base = sec * 1000;
            f += 1;
            s.push(CountDeltaTuple(base + 100, f, h, count_sample_flags::COUNTER_CHANGE));
            h += 1;
            s.push(CountDeltaTuple(base + 145, f, h, count_sample_flags::COUNTER_CHANGE));
        }
        s.push(CountDeltaTuple(8_000, f, h, count_sample_flags::SEGMENT_END));
        let tl = simple_timeline(s, 8_000);
        let proj = project_local_counts(&tl, CountClockTier::KillAnchored, 0, 8.0);
        assert!(proj.counts.iter().all(|p| p.quality != CountQuality::InvalidCounts));
        assert!(proj
            .counts
            .iter()
            .filter_map(|p| p.accuracy)
            .all(|y| (0.0..=100.0).contains(&y)));

        // (b) Beam batch skew where hit briefly leads fire by 4ms and settles within 120ms.
        let skew = vec![
            CountDeltaTuple(0, 0, 0, count_sample_flags::SEGMENT_START),
            CountDeltaTuple(500, 0, 2, count_sample_flags::COUNTER_CHANGE),
            CountDeltaTuple(504, 3, 2, count_sample_flags::COUNTER_CHANGE),
            CountDeltaTuple(4_000, 3, 2, count_sample_flags::SEGMENT_END),
        ];
        assert!(validate_segments(&simple_timeline(skew, 4_000)).is_ok());

        // (c) Unsettled hit > fired beyond 120ms is rejected fail-closed.
        let bad = vec![
            CountDeltaTuple(0, 0, 0, count_sample_flags::SEGMENT_START),
            CountDeltaTuple(500, 0, 2, count_sample_flags::COUNTER_CHANGE),
            CountDeltaTuple(650, 3, 2, count_sample_flags::COUNTER_CHANGE),
            CountDeltaTuple(4_000, 3, 2, count_sample_flags::SEGMENT_END),
        ];
        assert_eq!(
            validate_segments(&simple_timeline(bad, 4_000)),
            Err(LocalFallbackReason::NonMonotonicOrAsyncOverflow)
        );
    }

    #[test]
    fn t5_tier2_kill_less_correlation_with_buffer_and_fail_closed() {
        let build_tracking = |offset_ms: f64, stretch: f64, const_fire: bool| {
            let mut s = vec![CountDeltaTuple(0, 0, 0, count_sample_flags::SEGMENT_START)];
            let mut bins = Vec::new();
            let mut lf = 0u32;
            let mut lh = 0u32;
            for sec in 0..60u32 {
                let pf = if const_fire {
                    20
                } else {
                    10 + ((sec * 7) % 15)
                };
                let ph = if const_fire {
                    4 + ((sec * 5) % 14)
                } else {
                    (pf * (4 + (sec % 5))) / 10
                };
                // Include shots near bucket edges so boundary crossings make the true offset exact.
                for k in 0..pf {
                    let frac = if pf <= 1 {
                        0.5
                    } else {
                        k as f64 / (pf - 1) as f64
                    };
                    let t_off = sec as f64 * 1000.0 + 5.0 + frac * 990.0;
                    let t_local = ((t_off - offset_ms) / stretch)
                        .clamp(1.0, 59_999.0)
                        .round() as u32;
                    lf += 1;
                    let hit_inc = if (k + 1) * ph / pf > k * ph / pf { 1 } else { 0 };
                    lh += hit_inc;
                    s.push(CountDeltaTuple(t_local, lf, lh, count_sample_flags::COUNTER_CHANGE));
                }
                bins.push(PerfChartBin {
                    start_s: sec as f64,
                    end_s: (sec + 1) as f64,
                    fired: pf,
                    hits: ph,
                    ..Default::default()
                });
            }
            s.push(CountDeltaTuple(60_000, lf, lh, count_sample_flags::SEGMENT_END));
            s.sort_by_key(|x| x.0);
            // Ensure monotonic counts if sorting reordered same-ms samples
            let mut mf = 0;
            let mut mh = 0;
            for x in &mut s {
                mf = mf.max(x.1);
                mh = mh.max(x.2);
                x.1 = mf;
                x.2 = mh;
            }
            let tl = simple_timeline(s, 60_000);
            (tl, bins)
        };

        // (a) +40ms offset, 0-kill varying-fire tracking -> Tier 2 passes near +40ms
        let (tl, bins) = build_tracking(40.0, 1.0, false);
        let (row, p, rep, repl, dec, rec) = mk_fixture(tl.clone(), bins, 0, vec![]);
        let ctx = LocalCountContext {
            loaded_path: &p,
            report: &rep,
            replay: &repl,
            record: &rec,
        };
        let proj = verify_and_project(&row, &dec, ctx, &tl).unwrap();
        match proj.source {
            CountSeriesSource::LocalHighRes {
                tier: CountClockTier::CounterCorrelated,
                offset_ms,
                ..
            } => assert!((offset_ms - 40).abs() <= 10, "got offset_ms={offset_ms}"),
            other => panic!("unexpected source: {other:?}"),
        }

        // (b) Constant-fire full-hold beam run with varying hits -> Tier 2 passes via hits correlation
        let (tl_c, bins_c) = build_tracking(30.0, 1.0, true);
        let (row, p, rep, repl, dec, rec) = mk_fixture(tl_c.clone(), bins_c, 0, vec![]);
        let ctx = LocalCountContext {
            loaded_path: &p,
            report: &rep,
            replay: &repl,
            record: &rec,
        };
        assert!(verify_and_project(&row, &dec, ctx, &tl_c).is_ok());

        // (c) +140ms offset (beyond ±100ms accept gate) -> fail closed
        let (tl_bad, bins_bad) = build_tracking(140.0, 1.0, false);
        let (row, p, rep, repl, dec, rec) = mk_fixture(tl_bad.clone(), bins_bad, 0, vec![]);
        let ctx = LocalCountContext {
            loaded_path: &p,
            report: &rep,
            replay: &repl,
            record: &rec,
        };
        assert_eq!(
            verify_and_project(&row, &dec, ctx, &tl_bad).err(),
            Some(LocalFallbackReason::CounterCorrelationFailed)
        );

        // (d) 1.02x clock stretch -> fail closed
        let (tl_str, bins_str) = build_tracking(0.0, 1.02, false);
        let (row, p, rep, repl, dec, rec) = mk_fixture(tl_str.clone(), bins_str, 0, vec![]);
        let ctx = LocalCountContext {
            loaded_path: &p,
            report: &rep,
            replay: &repl,
            record: &rec,
        };
        assert!(verify_and_project(&row, &dec, ctx, &tl_str).is_err());

        // (e) Constraint 2: ±150ms buffer excludes buckets adjacent to invalid_span
        // Corrupt bucket [9, 10] (overlaps [9850, 10350]) with a massive fake spike;
        // exclusion buffer must drop it so correlation still passes.
        let (mut tl_buf, mut bins_buf) = build_tracking(0.0, 1.0, false);
        tl_buf.invalid_spans = vec![[10_000, 10_200]];
        bins_buf[9].fired = 999;
        assert!(verify_counter_correlation(
            &mk_fixture(tl_buf.clone(), bins_buf, 0, vec![]).4,
            &tl_buf,
            60.0
        )
        .is_ok());
    }

    #[test]
    fn t6_opening_blind_window_isolated_and_cumulative_starts_with_baseline() {
        let mut s = vec![CountDeltaTuple(800, 0, 0, count_sample_flags::SEGMENT_START)];
        for sec in 1..=5u32 {
            s.push(CountDeltaTuple(
                sec * 1000,
                sec * 10,
                sec * 8,
                count_sample_flags::COUNTER_CHANGE,
            ));
        }
        let mut tl = simple_timeline(s, 5_000);
        tl.opening_baseline = LocalOpeningBaseline {
            fired: 20,
            hit: 15,
            first_live_ms: 800,
        };
        tl.clock.total_fired = 70;
        tl.clock.total_hit = 55;
        let proj = project_local_counts(&tl, CountClockTier::KillAnchored, 0, 5.0);
        let blind = &proj.counts[0];
        assert!(blind.is_opening_blind);
        assert_eq!(blind.accuracy, None);
        assert_eq!(blind.rate, None);
        assert!((blind.end_s - 0.8).abs() < 1e-6);
        assert!((proj.cumulative[0].0 - 0.8).abs() < 1e-6);
        assert!((proj.cumulative[0].1.unwrap() - 75.0).abs() < 1e-6);
    }

    #[test]
    fn fallback_reasons_and_1s_grid_projection_are_specific() {
        let samples = vec![
            CountDeltaTuple(0, 0, 0, count_sample_flags::SEGMENT_START),
            CountDeltaTuple(500, 5, 4, count_sample_flags::COUNTER_CHANGE),
            CountDeltaTuple(2_000, 10, 7, count_sample_flags::SEGMENT_END),
        ];
        let mut tl = simple_timeline(samples, 2_000);
        assert_eq!(project_to_1s_grid(&tl, 0, 2.0), vec![(0, 5, 4), (1, 5, 3)]);

        // Schema mismatch
        tl.schema_version = 99;
        let (row, p, rep, repl, dec, rec) = mk_fixture(tl.clone(), vec![], 0, vec![]);
        let ctx = LocalCountContext {
            loaded_path: &p,
            report: &rep,
            replay: &repl,
            record: &rec,
        };
        assert_eq!(
            verify_and_project(&row, &dec, ctx, &tl).err(),
            Some(LocalFallbackReason::UnsupportedSchema(99))
        );

        // Ledger mismatch
        tl.schema_version = COUNT_TIMELINE_SCHEMA_VERSION;
        let (row, p, rep, repl, mut dec, rec) = mk_fixture(tl.clone(), vec![], 0, vec![]);
        dec.summary.official_shots_fired += 1;
        let ctx = LocalCountContext {
            loaded_path: &p,
            report: &rep,
            replay: &repl,
            record: &rec,
        };
        assert!(matches!(
            verify_and_project(&row, &dec, ctx, &tl).err(),
            Some(LocalFallbackReason::LedgerMismatch { .. })
        ));

        // Duration mismatch
        let (row, p, rep, repl, mut dec, rec) = mk_fixture(tl.clone(), vec![], 0, vec![]);
        dec.chart_clock.verified_end_s = Some(3.0);
        let ctx = LocalCountContext {
            loaded_path: &p,
            report: &rep,
            replay: &repl,
            record: &rec,
        };
        assert!(matches!(
            verify_and_project(&row, &dec, ctx, &tl).err(),
            Some(LocalFallbackReason::DurationUnverifiedOrMismatch { .. })
        ));
    }

    #[test]
    fn review_segment_evidence_must_cover_its_declared_extent() {
        let tl = simple_timeline(vec![CountDeltaTuple(0,0,0,0),CountDeltaTuple(2000,4,2,0)],2000);
        assert!(validate_segments(&tl).is_ok());
        for (lo,hi) in [(0,2100),(100,2000),(0,1950)] {
            let mut stale=tl.clone(); stale.segments[0].start_ms=lo; stale.segments[0].end_ms=hi;
            assert!(validate_segments(&stale).is_err(),"unwitnessed range {lo}..{hi}");
        }
    }
    #[test]
    fn review_held_interval_is_not_a_cumulative_observation_or_accuracy_cutoff() {
        let mut samples=vec![CountDeltaTuple(0,0,0,0)];
        for i in 1..=10u32 {samples.push(CountDeltaTuple(i*1000,i*8,i*4,0));}
        let mut tl=simple_timeline(samples,10000);
        tl.held_spans=vec![[2400,2800]];
        let p=project_local_counts(&tl,CountClockTier::KillAnchored,0,10.);
        assert!(p.cumulative.iter().any(|v|(v.0-2.6).abs()<1e-6 && v.1.is_none()));
        let v=p.counts.iter().find(|v|(v.t-4.1).abs()<1e-6).unwrap();
        assert!(v.accuracy.is_some());
        assert!((v.start_s-2.4).abs()<1e-6,"unobserved left edge {}",v.start_s);
    }
    #[test]
    fn review_incomplete_high_kill_witness_cannot_certify_tier_one() {
        let mut tl = simple_timeline(vec![CountDeltaTuple(0,0,0,0),CountDeltaTuple(10000,100,50,0)],10000);
        tl.clock.kill_timestamps_ms=vec![200,5000,9400];
        let (row,path,report,replay,decoded,record)=mk_fixture(tl.clone(),vec![],5,vec![200.,5000.,9400.]);
        let c=LocalCountContext{loaded_path:&path,report:&report,replay:&replay,record:&record};
        assert!(matches!(verify_and_project(&row,&decoded,c,&tl),Err(LocalFallbackReason::KillClockMismatch)));
    }


    #[test]
    fn offset_must_not_fold_postmatch_shots_into_last_anchor() {
        let tl = simple_timeline(vec![
            CountDeltaTuple(0, 0, 0, 0), CountDeltaTuple(2000, 4, 2, 0),
            CountDeltaTuple(9900, 8, 4, 0), CountDeltaTuple(10000, 40, 4, 0),
        ], 10000);
        let p = project_local_counts(&tl, CountClockTier::KillAnchored, 100, 10.);
        assert!(p.counts.windows(2).all(|w| w[0].t < w[1].t));
        assert_eq!(p.cumulative.last().unwrap().1, Some(50.));
    }

    #[test]
    fn optional_accuracy_window_growth_keeps_valid_shorter_evidence() {
        let samples = (0..=10).map(|i| CountDeltaTuple(i * 1000, i, i, 0)).collect();
        let mut tl = simple_timeline(samples, 10000);
        tl.held_spans = vec![[2800, 3200]];
        let p = project_local_counts(&tl, CountClockTier::KillAnchored, 0, 10.);
        let v = p.counts.iter().find(|v| (v.t - 5.).abs() < 1e-6).unwrap();
        assert_eq!(v.accuracy, Some(100.));
        assert!((v.end_s - v.start_s - 3.).abs() < 1e-6);
    }

    #[test]
    fn clock_cannot_certify_counts_outside_official_play_time() {
        for (off, event, kept) in [(50, 9990, false), (-50, 10, false), (50, 9950, true), (-50, 50, true)] {
            let mut events = [(event, false), (200, true), (5000, true), (9400, true)];
            events.sort_by_key(|e| e.0);
            let mut samples = vec![CountDeltaTuple(0, 0, 0, 0)];
            let (mut shots, mut hits) = (0, 0);
            for (ms, hit) in events {
                shots += 1;
                hits += u32::from(hit);
                samples.push(CountDeltaTuple(ms, shots, hits, 0));
            }
            samples.push(CountDeltaTuple(10000, shots, hits, 0));
            let mut tl = simple_timeline(samples, 10000);
            tl.clock.kill_timestamps_ms = vec![200, 5000, 9400];
            let csv = tl.clock.kill_timestamps_ms.iter().map(|&ms| f64::from(ms) + f64::from(off)).collect();
            let (row,path,report,replay,decoded,record) = mk_fixture(tl.clone(),vec![],3,csv);
            let c = LocalCountContext { loaded_path: &path, report: &report, replay: &replay, record: &record };
            let got = verify_and_project(&row, &decoded, c, &tl).map(|_| ());
            let want = if kept { Ok(()) } else { Err(LocalFallbackReason::CountsOutsideOfficialClock) };
            assert_eq!(got, want, "offset={off} event={event}");
        }
    }

    #[test]
    fn verify_kill_clock_collapses_legacy_respawn_echo_pairs_safely() {
        // 正例：旧侧车含 4ms / 6ms 池化重生回声双计，折叠后与官方严格对齐。
        let local = vec![800, 3000, 3004, 6000, 6006, 9400];
        let csv = vec![793.0, 2993.0, 5993.0, 9393.0];
        assert_eq!(verify_kill_clock(&local, &csv, 10_000.0), Some(-7));

        // 反例 ①：间隔 > 10ms 的多余假杀不得折叠。
        let local_wide = vec![800, 3000, 3015, 6000, 9400];
        assert_eq!(verify_kill_clock(&local_wide, &csv, 10_000.0), None);

        // 反例 ②：官方 CSV 自身含 <= 10ms 真多杀时禁止折叠。
        let csv_multi = vec![793.0, 2993.0, 3001.0, 9393.0];
        let local_multi = vec![800, 3000, 3004, 3008, 9400];
        assert_eq!(verify_kill_clock(&local_multi, &csv_multi, 10_000.0), None);

        // 反例 ③：折叠后残差 > 50ms 或整体偏移 > 80ms 仍被拒。
        let csv_residual = vec![793.0, 3060.0, 5993.0, 9393.0];
        assert_eq!(verify_kill_clock(&local, &csv_residual, 10_000.0), None);
        let csv_offset = vec![900.0, 3100.0, 6100.0, 9500.0];
        assert_eq!(verify_kill_clock(&local, &csv_offset, 10_000.0), None);

        // 反例 ④：3 条及以上 <=10ms 紧凑簇不得被误折成单次击杀。
        let local_triple = vec![800, 3000, 3004, 3008, 6000, 9400];
        assert_eq!(verify_kill_clock(&local_triple, &csv, 10_000.0), None);
    }

    #[test]
    fn verify_kill_clock_rejects_ambiguous_local_collapse_counterexample() {
        let local = vec![800, 3000, 3008, 3021, 9400];
        let csv = vec![800.0, 3000.0, 3012.0, 9400.0];
        assert_eq!(verify_kill_clock(&local, &csv, 10_000.0), None);

        // 非零时钟偏移（-7 ms）下同样必须拒绝歧义折叠。
        let csv_shifted = vec![793.0, 2993.0, 3005.0, 9393.0];
        assert_eq!(verify_kill_clock(&local, &csv_shifted, 10_000.0), None);

        // 端到端 verify_and_project：不得赋予 Tier 1 高置信身份，且不得改写原始时间戳。
        let mut tl = simple_timeline(
            vec![
                CountDeltaTuple(0, 0, 0, count_sample_flags::SEGMENT_START),
                CountDeltaTuple(10_000, 40, 20, count_sample_flags::SEGMENT_END),
            ],
            10_000,
        );
        tl.clock.kill_timestamps_ms = local.clone();
        let (row, path, report, replay, decoded, record) =
            mk_fixture(tl.clone(), vec![], 4, csv.clone());
        let c = LocalCountContext {
            loaded_path: &path,
            report: &report,
            replay: &replay,
            record: &record,
        };
        assert_eq!(
            verify_and_project(&row, &decoded, c, &tl).err(),
            Some(LocalFallbackReason::KillClockMismatch)
        );
        assert_eq!(tl.clock.kill_timestamps_ms, local);
        assert_eq!(record.summary.csv_kill_timestamps_ms, csv);
    }

    #[test]
    fn verify_kill_clock_degrades_on_multi_solution_anchor_ambiguities() {
        // 含 3 个无歧义锚点（800, 6000, 9400）但局部仍存在多解歧义时必须降级拒绝。
        assert_eq!(
            verify_kill_clock(
                &[800, 3000, 3008, 3021, 6000, 9400],
                &[800.0, 3000.0, 3012.0, 6000.0, 9400.0],
                10_000.0,
            ),
            None
        );

        // 镜像歧义：双点簇之前存在可替代单点。
        assert_eq!(
            verify_kill_clock(
                &[800, 2987, 3000, 3008, 9400],
                &[800.0, 2996.0, 3008.0, 9400.0],
                10_000.0,
            ),
            None
        );

        // 链式歧义：双点簇之后连续多点均可跨簇错配通过残差检查。
        assert_eq!(
            verify_kill_clock(
                &[800, 3000, 3008, 3045, 3080, 9400],
                &[800.0, 3000.0, 3045.0, 3080.0, 9400.0],
                10_000.0,
            ),
            None
        );

        // 偏移平移下的多解歧义：探针偏移扫描可发现另一组满足门禁的跨簇匹配。
        assert_eq!(
            verify_kill_clock(
                &[800, 808, 860, 9400],
                &[825.0, 860.0, 9400.0],
                10_000.0,
            ),
            None
        );
    }

    #[test]
    fn verify_kill_clock_prefers_unambiguous_anchors_and_accepts_clear_legacy_runs() {
        // 3 个以上无歧义锚点锁定精确 -7 ms 偏移，即使回声簇带小幅抖动仍准确对钟。
        assert_eq!(
            verify_kill_clock(
                &[800, 3000, 3004, 5500, 7500, 7506, 9400],
                &[793.0, 2999.0, 5493.0, 7499.0, 9393.0],
                10_000.0,
            ),
            Some(-7)
        );

        // 合法相邻真击杀（相距 40 ms）与他处孤立回声簇并存，仍应无歧义通过。
        assert_eq!(
            verify_kill_clock(
                &[800, 3000, 3040, 6000, 6004, 9400],
                &[793.0, 2993.0, 3033.0, 5993.0, 9393.0],
                10_000.0,
            ),
            Some(-7)
        );

        // 孤立回声簇尾帧（3008）与下一真击杀（3060）相距 > 50 ms，不应误拒。
        assert_eq!(
            verify_kill_clock(
                &[800, 3000, 3008, 3060, 9400],
                &[800.0, 3000.0, 3060.0, 9400.0],
                10_000.0,
            ),
            Some(0)
        );
    }
}
