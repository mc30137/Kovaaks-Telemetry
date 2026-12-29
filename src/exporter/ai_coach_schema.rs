use crate::analytics::{
    flick_analyzer::analyze_flicks,
    heatmap::{
        build_uv_density_grid, compute_accuracy_heatmap, DEFAULT_DENSITY_GRID_EXTENT_R,
        DEFAULT_DENSITY_GRID_SIZE,
    },
    reaction_analyzer::{
        compute_beam_fatigue_segments, compute_fatigue_segments, compute_reaction_funnel,
    },
    smoothness_analyzer::analyze_smoothness,
    switching_analyzer::{analyze_target_switching, detect_kills},
    tracking_analyzer::analyze_tracking_with_heatmap,
};
use crate::collector::perf_watcher::compute_counter_spans;
use crate::math::{kinematics::compute_kinematics, projection_3d::detect_and_project_shots};
use crate::types::{
    AccuracyHeatmap, AiCoachSessionReport, ClickDisturbance, DirectionalAnisotropy8Way,
    FlickKinetics, IntegrityCheck, OfficialPerfSummary, OverallSummary, ReactionTimeFunnelMs,
    SessionMeta, ShotEventRecord, TargetSwitching, WorldFrameSnapshot,
};

/// 连续光束会话判定：所需的最小计数器正增量事件数（约 0.3s 持续开火，排除零散点射）
const BEAM_MIN_COUNTER_EVENTS: usize = 30;
/// 连续光束会话判定（高频连发签名）：相邻增量事件间隔中位数上限（ms）。
///
/// 实机标定：`SmoothBot Perfected Easier` ≈ 12.1ms、`VT Controlsphere Viscose` ≈ 10.1ms、
/// `Whisphere Viscose` ≈ 20.6ms；点击场景 `1wall6Targets` ≈ 563ms。
/// 阈值取 25ms（≥ 40 发/秒）在两侧分别留有 2.4 倍与 22 倍余量。
const BEAM_MAX_MEDIAN_TICK_MS: f64 = 25.0;
/// 连续光束会话判定（批量写入签名）：间隔中位数上限（ms），覆盖 `+N` 批量写内存的慢速光束武器
const BEAM_MAX_MEDIAN_BATCH_MS: f64 = 45.0;
/// 连续光束会话判定：单帧计数器正增量达到该值即视为批量写入（点击武器单帧恒为 1）
const BEAM_BATCH_DELTA_THRESHOLD: u32 = 2;
/// 连续光束会话判定：批量写入事件（delta >= 2）占全部正增量事件的最小比例
const BEAM_BATCH_EVENT_RATIO_MIN: f64 = 0.5;
/// 连续光束会话判定（批量写入签名）：计数器总跨度需超过事件数的该倍数
const BEAM_SPAN_TO_EVENT_MULTIPLIER: u32 = 2;
/// 连续光束会话判定（定频自动/变速光束签名）：间隔中位数上限（ms）。
///
/// 实机标定：`SmoothBot Invincible Goated 75%`（LG 75% 慢放）中位间隔 `61.59 ms`、
/// `IQR = 4.6%`、`±10%` 窗口内占比 `> 95%`；阈值 `75 ms`（≥ 13.3 发/秒）可覆盖
/// 65%–100% 变速连续光束，同时配合高周期规律性判据排除 100ms（10 cps）定频离散点击。
const BEAM_MAX_MEDIAN_AUTO_MS: f64 = 75.0;
/// 定频自动/变速光束签名：相对中位间隔的允许抖动容差（±10%）
const BEAM_AUTO_REGULARITY_TOL: f64 = 0.10;
/// 定频自动/变速光束签名：落在固定射速时钟窗口内的事件间隔最小占比（80%）
const BEAM_AUTO_REGULARITY_MIN_RATIO: f64 = 0.80;
/// 定频自动/变速光束签名（连续性判据）：超过「中位间隔 × 该倍数」且不小于下限的间隔视为停火断档
const BEAM_AUTO_GAP_MULTIPLIER: f64 = 8.0;
/// 定频自动/变速光束签名（连续性判据）：停火断档的绝对下限（ms），防止极小中位数把正常抖动算成断档
const BEAM_AUTO_GAP_FLOOR_MS: f64 = 250.0;
/// 定频自动/变速光束签名（连续性判据）：断档累计时长占事件总跨度的最大比例（35%）。
///
/// 光束的物理定义是「整局持续开火」，而固定射速的**离散点射 / 转火**同样能拿到极稳定的节拍
/// （通常断档占 50%–85%，例如 900 RPM 连射 20 发后停火 6 秒找下一个目标）。
/// 放宽至 35% 可阻断离散点射，同时容忍 75% 慢放光束场景中的换弹（约 17%）与短暂松键停火。
const BEAM_AUTO_MAX_SILENCE_RATIO: f64 = 0.35;
/// 定频自动/变速光束签名（覆盖率判据）：开火事件首尾跨度占整局帧窗跨度的最小比例。
///
/// 排除「30 发连射 1.8 秒后整局不再开火」这类短促爆发 —— 它没有任何间隔能体现断档，
/// 只能靠覆盖率识别。
const BEAM_AUTO_MIN_COVERAGE_RATIO: f64 = 0.50;

fn percentile_f32(sorted: &[f32], p: f64) -> f32 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let idx = p.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    let frac = (idx - lo as f64) as f32;
    sorted[lo] * (1.0 - frac) + sorted[hi] * frac
}

/// 按实际收到的 `WM_INPUT` 鼠标事件增量与采集墙钟时长估算 RawInput 事件率（Hz，含静止时段）
fn estimate_raw_input_rate_hz(frames: &[WorldFrameSnapshot]) -> f32 {
    let Some((first, last)) = frames.first().zip(frames.last()) else {
        return 0.0;
    };
    let dt = last.timestamp_ms - first.timestamp_ms;
    if dt > 0.0 {
        (last.raw_input_events.saturating_sub(first.raw_input_events) as f64 * 1000.0 / dt) as f32
    } else {
        0.0
    }
}

/// 取中位数（输入无需有序，空切片返回 `None`）
fn median_f64(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        Some(sorted[mid])
    } else {
        Some(0.5 * (sorted[mid - 1] + sorted[mid]))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FireMode {
    Discrete,
    Beam,
    Conflicting,
}

fn regular_auto_fire(intervals: &[f64], median: f64) -> bool {
    let tol = median * BEAM_AUTO_REGULARITY_TOL;
    let regular = intervals
        .iter()
        .filter(|&&dt| (dt - median).abs() <= tol)
        .count();
    regular as f64 / intervals.len() as f64 >= BEAM_AUTO_REGULARITY_MIN_RATIO
}

/// 换枪或回落时截断局部证据，已证实的段可跨实例匹配。
#[derive(Default)]
struct MechanismRuns {
    fast: usize,
    batches: usize,
    increments: u32,
    slow: usize,
    has_beam: bool,
    has_clicks: bool,
}

impl MechanismRuns {
    fn reset_fast(&mut self) {
        self.fast = 0;
        self.batches = 0;
        self.increments = 0;
    }

    fn observe(&mut self, times: &[f64], delta: u32) {
        let [.., prev, now] = times else { return };
        let dt = now - prev;
        if !self.has_beam && dt > 0.0 && dt <= BEAM_MAX_MEDIAN_AUTO_MS {
            self.fast += 1;
            self.batches += usize::from(delta >= BEAM_BATCH_DELTA_THRESHOLD);
            self.increments = self.increments.saturating_add(delta);
            if self.fast >= BEAM_MIN_COUNTER_EVENTS - 1 {
                // 按块复用高频及定频签名，避免每个 tick 重新排序。
                let intervals: Vec<_> = times[times.len() - BEAM_MIN_COUNTER_EVENTS..]
                    .windows(2)
                    .map(|w| w[1] - w[0])
                    .collect();
                if let Some(median) = median_f64(&intervals) {
                    let batch = median <= BEAM_MAX_MEDIAN_BATCH_MS
                        && self.batches as f64 / self.fast as f64 >= BEAM_BATCH_EVENT_RATIO_MIN
                        && self.increments >= self.fast as u32 * BEAM_SPAN_TO_EVENT_MULTIPLIER;
                    self.has_beam = batch
                        || median <= BEAM_MAX_MEDIAN_TICK_MS
                        || regular_auto_fire(&intervals, median);
                }
                self.reset_fast();
            }
        } else if self.fast > 0 {
            self.reset_fast();
        }
        // 100ms 为已有 10 CPS 点击对照。至少四个连续单增量间隔，排除孤立停火。
        if delta == 1 && dt >= 100.0 {
            self.slow += 1;
            self.has_clicks |= self.slow >= 4;
        } else {
            self.slow = 0;
        }
    }
}

/// 连续性守卫（签名一 / 二 / 三共用）：光束的物理定义是「整局持续开火」。
///
/// 1. 覆盖率：开火事件首尾跨度必须覆盖整局帧窗 ≥ [`BEAM_AUTO_MIN_COVERAGE_RATIO`]；
/// 2. 断档占比：超过「中位 × [`BEAM_AUTO_GAP_MULTIPLIER`] 倍（且 ≥ [`BEAM_AUTO_GAP_FLOOR_MS`]）」
///    的停火间隔累计不得超过事件总跨度的 [`BEAM_AUTO_MAX_SILENCE_RATIO`]。
///
/// QA-BUG-005：签名一 / 二原先只看间隔中位数，导致「高频爆发 + 长停火」的离散点射
/// （中位间隔极小、但大部分时间是停火）被误判为连续光束并清空逐发数据；
/// 现统一叠加本守卫，签名三不再单独内联实现。
fn beam_continuity_mode(
    frames: &[WorldFrameSnapshot],
    inc_timestamps: &[f64],
    intervals_ms: &[f64],
    median_interval_ms: f64,
) -> FireMode {
    // 判据 1：覆盖率（开火跨度 / 帧窗跨度）
    let coverage_ok = match (
        inc_timestamps.first(),
        inc_timestamps.last(),
        frames.first(),
        frames.last(),
    ) {
        (Some(first_t), Some(last_t), Some(first_f), Some(last_f)) => {
            let session_span = last_f.timestamp_ms - first_f.timestamp_ms;
            let fire_span = last_t - first_t;
            session_span > 0.0
                && fire_span > 0.0
                && fire_span / session_span >= BEAM_AUTO_MIN_COVERAGE_RATIO
        }
        _ => false,
    };

    // 判据 2：停火断档累计占比
    let gap_threshold = (median_interval_ms * BEAM_AUTO_GAP_MULTIPLIER).max(BEAM_AUTO_GAP_FLOOR_MS);
    let total_ms: f64 = intervals_ms.iter().sum();
    if !coverage_ok || total_ms <= 0.0 {
        return FireMode::Discrete;
    }
    let mut gaps = 0;
    let mut silence_ms = 0.0;
    let mut boundary_ms = 0.0;
    for &dt in intervals_ms {
        // 纳入一个 500 Hz 采样周期的量化误差，仅用于冲突检测。
        if dt >= gap_threshold - 2.0 {
            gaps += 1;
            boundary_ms += dt;
        }
        if dt > gap_threshold {
            silence_ms += dt;
        }
    }
    // 重复点射恰好落在 8 倍间隔时，单个采样的抖动就会翻转整局。
    // 对反复断档计入等号，35% 两侧各留 5 个百分点的冲突区。
    if gaps >= 3 && (boundary_ms / total_ms - BEAM_AUTO_MAX_SILENCE_RATIO).abs() <= 0.05 {
        FireMode::Conflicting
    } else if silence_ms / total_ms <= BEAM_AUTO_MAX_SILENCE_RATIO {
        FireMode::Beam
    } else {
        FireMode::Discrete
    }
}

/// 基于武器计数器写入特征判定是否为「连续光束武器跟靶会话」。
///
/// 实机标定（500Hz / dt ≈ 2ms 采样，`output/sessions/2026-11-22` 全部会话）：
/// | 场景 | 官方开火 | 遥测事件 | 事件间隔中位数 |
/// | :--- | :--- | :--- | :--- |
/// | SmoothBot Perfected Easier（光束） | 5311 | 4788 | 12.1 ms |
/// | VT Controlsphere Viscose（光束） | 5949 | 5945 | 10.1 ms |
/// | Whisphere Viscose（光束，`+10` 批量写） | 29730 | 2991 | 20.6 ms |
/// | 1wall 6Targets（点击） | 102 | 102 | 563 ms |
///
/// 因此采用三条互不依赖的签名，任一成立即判定为连续光束：
/// - **高频连发签名**：增量事件间隔中位数 ≤ 25ms。光束武器每个 tick（约 10–20ms）写入 1 发，
///   单帧增量恒为 1，`span == 事件数`，无法用跨度比识别；而人手点击中位间隔 ≥ 380ms；
/// - **批量写入签名**：中位间隔 ≤ 45ms 且单帧增量 ≥ 2 的事件占比 ≥ 50%、总跨度 > 事件数 × 2，
///   覆盖引擎按 `+N` 批量写内存的光束武器（如 Whisphere 每批约 +10）；
/// - **定频自动/变速光束签名**：中位间隔 ≤ 75ms 且落在中位 ±10% 窗口内的间隔占比 ≥ 80%。
///
/// **三条签名必须同时通过 [`beam_continuity_mode`]**：高频爆发 + 长停火的离散点射
/// 同样能拿到极小的中位间隔与极稳定的节拍（QA-BUG-005），只靠中位数会把逐发数据整片清空。
///
/// 判定完全不依赖 `tracking_analysis.applicable`，避免把「移动靶 + 离散点射」（Pasu）误判为连续光束。
fn detect_fire_mode(
    frames: &[WorldFrameSnapshot],
    counter_fired_span: u32,
    event_fired: u32,
) -> FireMode {
    let mut runs = MechanismRuns::default();
    let mut segment_start = 0;

    // 逐对有效帧扫描计数器正增量：记录事件时刻与「批量写入」（单帧增量 >= 2）事件数
    let mut inc_timestamps: Vec<f64> = Vec::new();
    let mut batch_events: usize = 0;
    let mut prev_valid: Option<&WorldFrameSnapshot> = None;
    for f in frames {
        if !f.weapon_counter_valid {
            continue;
        }
        if let Some(prev) = prev_valid {
            let same_weapon = prev.weapon_actor_id == 0
                || f.weapon_actor_id == 0
                || prev.weapon_actor_id == f.weapon_actor_id;
            if !same_weapon || f.shots_fired_total < prev.shots_fired_total {
                segment_start = inc_timestamps.len();
                runs.reset_fast();
                runs.slow = 0;
            } else if f.shots_fired_total > prev.shots_fired_total {
                let delta = f.shots_fired_total - prev.shots_fired_total;
                inc_timestamps.push(f.timestamp_ms);
                runs.observe(&inc_timestamps[segment_start..], delta);
                if runs.has_beam && runs.has_clicks {
                    return FireMode::Conflicting;
                }
                if delta >= BEAM_BATCH_DELTA_THRESHOLD {
                    batch_events += 1;
                }
            }
        }
        prev_valid = Some(f);
    }

    let total_inc_events = inc_timestamps.len();
    if total_inc_events < BEAM_MIN_COUNTER_EVENTS {
        return FireMode::Discrete;
    }

    // 增量事件间隔中位数（光束 ~10–20ms，点击 >= 380ms）
    let intervals_ms: Vec<f64> = inc_timestamps
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|&dt| dt > 0.0)
        .collect();
    let Some(median_interval_ms) = median_f64(&intervals_ms) else {
        return FireMode::Discrete;
    };

    let continuity =
        || beam_continuity_mode(frames, &inc_timestamps, &intervals_ms, median_interval_ms);

    // 签名一：高频连发（SmoothBot / VT Controlsphere 型）
    if median_interval_ms <= BEAM_MAX_MEDIAN_TICK_MS {
        return continuity();
    }

    // 签名二：批量写入（Whisphere 型），覆盖恰好 `+2` 连续批写使 span == 2x 的边界情况
    if median_interval_ms <= BEAM_MAX_MEDIAN_BATCH_MS {
        let span_matches_batch_inc = counter_fired_span
            >= (total_inc_events as u32).saturating_mul(BEAM_SPAN_TO_EVENT_MULTIPLIER);
        let span_matches_batch_proj = event_fired == 0
            || counter_fired_span >= event_fired.saturating_mul(BEAM_SPAN_TO_EVENT_MULTIPLIER);
        let batch_ratio = batch_events as f64 / total_inc_events as f64;
        if span_matches_batch_inc
            && span_matches_batch_proj
            && batch_ratio >= BEAM_BATCH_EVENT_RATIO_MIN
        {
            return continuity();
        }
    }

    // 签名三：定频慢速/变速自动光束（如 75% 慢放 LG，中位 ~62ms 且节拍极稳定）
    if median_interval_ms <= BEAM_MAX_MEDIAN_AUTO_MS
        && regular_auto_fire(&intervals_ms, median_interval_ms)
    {
        return continuity();
    }
    FireMode::Discrete
}

/// 开局盲窗首帧计数器基线补偿量 `(开火, 命中)`，单位：发
#[derive(Debug, Clone, Copy, Default)]
struct OpeningBaseline {
    fired: u32,
    hit: u32,
}

/// 判定首个遥测帧的计数器绝对值能否作为「开局挂载盲窗内已发生的开火/命中」计入对账 span。
///
/// 背景：环形缓冲只接收 `active_bots_count > 0` 的帧（`src/main.rs` 冻结门槛），而 Bot / 武器句柄
/// 挂载存在滞后，武器挂载后首次读到的 `ShotsFiredThisSession` 是游戏侧绝对累计值 N；
/// `compute_counter_spans` 只累计帧间正增量，这 N 发在吞吐口径下永久丢失
/// （实机 `SmoothBot Perfected Easier` 官方 5311 发 vs 遥测 span 4788 发，缺口 ≈ 523 发）。
///
/// 甄别规则（全部满足才补偿，宁可少补不可错补）：
/// 1. **仅连续光束跟靶会话**：点击场景缺口量级仅个位数（`1wall6Targets` 实测 0 发），
///    补偿收益不足以承担误判风险；
/// 2. **首帧开火计数 > 0**：为 0 说明盲窗内未发生开火，或武器晚于首帧挂载（其 N 会以帧间正增量计入）；
/// 3. **窗口内计数器单调不减**：任何回落都意味着帧窗跨越了回合边界（快速重开时上一回合残留帧混入），
///    此时首帧基线属于上一回合，严禁计入本局；
/// 4. **已匹配官方成绩且官方开火计数 > 0**：以官方 `.perf` 为唯一真值基准；
/// 5. **补偿量取 `min(首帧基线, 官方计数 − 遥测 span)`**：以官方计数为硬上界填补头部缺口，
///    保证补偿后遥测永不超出官方（超出说明帧窗并非同一回合尾部切片，此时差额自动收缩为 0）。
fn compute_opening_baseline(
    frames: &[WorldFrameSnapshot],
    is_beam_tracking_session: bool,
    counter_fired_span: u32,
    counter_hit_span: u32,
    perf: Option<&OfficialPerfSummary>,
) -> OpeningBaseline {
    if !is_beam_tracking_session {
        return OpeningBaseline::default();
    }

    let valid_frames: Vec<&WorldFrameSnapshot> =
        frames.iter().filter(|f| f.weapon_counter_valid).collect();
    if valid_frames.len() < 2 {
        return OpeningBaseline::default();
    }

    let first_fired = valid_frames[0].shots_fired_total;
    if first_fired == 0 {
        return OpeningBaseline::default();
    }
    let first_hit = valid_frames[0].shots_hit_total;
    if first_hit > first_fired {
        return OpeningBaseline::default();
    }

    // 有效帧窗内同武器计数器出现回落 => 混入上一回合残留帧，首帧基线不可采信
    let monotonic = valid_frames.windows(2).all(|w| {
        let same_weapon = w[0].weapon_actor_id == 0
            || w[1].weapon_actor_id == 0
            || w[0].weapon_actor_id == w[1].weapon_actor_id;
        same_weapon
            && w[1].shots_fired_total >= w[0].shots_fired_total
            && w[1].shots_hit_total >= w[0].shots_hit_total
    });
    if !monotonic {
        return OpeningBaseline::default();
    }

    let Some(p) = perf else {
        return OpeningBaseline::default();
    };
    if !(p.perf_file_matched || p.official_shots_fired > 0) || p.official_shots_fired == 0 {
        return OpeningBaseline::default();
    }

    let fired = first_fired.min(p.official_shots_fired.saturating_sub(counter_fired_span));
    if fired == 0 {
        return OpeningBaseline::default();
    }
    let hit = first_hit
        .min(p.official_shots_hit.saturating_sub(counter_hit_span))
        .min(fired);

    OpeningBaseline { fired, hit }
}

/// 供 `replay_recorder` 复用与主报告完全一致的开局盲窗基线补偿量 `(fired, hit)`。
pub(crate) fn compute_opening_baseline_counts(
    frames: &[WorldFrameSnapshot],
    is_beam_tracking_session: bool,
    official_fired: u32,
    official_hit: u32,
) -> (u32, u32) {
    let (span_f, span_h) = compute_counter_spans(frames);
    let perf = OfficialPerfSummary {
        perf_file_matched: official_fired > 0,
        official_shots_fired: official_fired,
        official_shots_hit: official_hit,
        ..Default::default()
    };
    let b = compute_opening_baseline(frames, is_beam_tracking_session, span_f, span_h, Some(&perf));
    (b.fired, b.hit)
}

/// 无逐发事件（光束跟枪 / 0 发局）时，按「准星最近、且在 25° 视锥内」的主目标统计形状。
///
/// 混合靶场景（如 Air Pure 同时有 Box / Sphere / Capsule）不能拿全场首个 Bot 当主形态；
/// 这里逐帧选与视线夹角最小的靶标，再按出现帧数取众数，纵横比只统计该众数簇。
fn infer_primary_geometry_from_frames(frames: &[WorldFrameSnapshot]) -> Option<(u8, f32)> {
    let mut counts = [0_usize; 3];
    let mut aspect_sums = [0.0_f64; 3];
    let mut first_bot: Option<(u8, f32)> = None;

    for frame in frames {
        let bots = crate::math::projection_3d::active_bots(frame);
        let mut primary: Option<(&crate::types::BotSnapshot, f64)> = None;
        for bot in bots {
            if first_bot.is_none() {
                let r = bot.radius.max(0.5);
                let h = bot.half_height.max(0.5);
                first_bot = Some((bot.collider_kind.min(2), (h / r).clamp(0.2, 5.0)));
            }
            let angle = crate::math::projection_3d::sightline_angle_deg(
                frame.cam_pos,
                frame.cam_rot,
                bot.pos,
            );
            if angle <= 25.0 && primary.map(|(_, best)| angle < best).unwrap_or(true) {
                primary = Some((bot, angle));
            }
        }
        if let Some((bot, _)) = primary {
            let k = (bot.collider_kind as usize).min(2);
            counts[k] += 1;
            let r = bot.radius.max(0.5) as f64;
            let h = bot.half_height.max(0.5) as f64;
            aspect_sums[k] += (h / r).clamp(0.2, 5.0);
        }
    }

    let dominant = if counts[2] >= counts[1] && counts[2] > counts[0] {
        2
    } else if counts[1] > counts[0] {
        1
    } else {
        0
    };
    if counts[dominant] > 0 {
        Some((
            dominant as u8,
            (aspect_sums[dominant] / counts[dominant] as f64) as f32,
        ))
    } else {
        first_bot
    }
}

/// 几何兜底自愈：优先用帧切片回溯主目标形态；帧切片不可用时，对**已明确标注为胶囊体**
/// （`primary_collider_kind == 1`）但纵横比 `< 1.0` 的旧存档原地按 `1.0 + aspect` 展开，
/// 还原 `CylBody` 总半高 `H = R + 半高偏移` 的真实比例（Task I/J 口径），避免 UI 继续画成球。
fn apply_geometry_fallback(heatmap: &mut AccuracyHeatmap, frames: &[WorldFrameSnapshot]) {
    if let Some((kind, aspect)) = infer_primary_geometry_from_frames(frames) {
        heatmap.primary_collider_kind = kind;
        heatmap.primary_target_aspect = if kind == 1 && aspect < 1.0 {
            (1.0 + aspect).clamp(1.0, 5.0)
        } else {
            aspect.clamp(0.2, 5.0)
        };
        return;
    }

    // 帧切片无法回溯主目标（0 帧局 / 目标未进入 25° 视锥 / 离线回填）：
    // 仅当已有可信胶囊标注时做原地自愈，球体与盒体（aspect 恒 1.0）保持不变。
    let kind = heatmap.primary_collider_kind;
    let aspect = heatmap.primary_target_aspect;
    if kind == 1 && aspect > 0.01 && aspect < 1.0 {
        heatmap.primary_target_aspect = (1.0 + aspect).clamp(1.0, 5.0);
    }
}

#[inline]
fn zero_if_non_finite_f32(v: &mut f32) {
    if !v.is_finite() {
        *v = 0.0;
    }
}

#[inline]
fn zero_if_non_finite_f64(v: &mut f64) {
    if !v.is_finite() {
        *v = 0.0;
    }
}

/// 递归清洗报告中所有浮点字段的非有限值（`NaN` / `±Inf` → `0.0`），
/// 防止 `serde_json` 序列化出 `null` 或非标准浮点导致外部 AI 判为数据损坏。
pub fn sanitize_report_non_finite(report: &mut AiCoachSessionReport) {
    zero_if_non_finite_f64(&mut report.session_meta.duration_sec);
    zero_if_non_finite_f64(&mut report.session_meta.scenario_budget_sec);
    zero_if_non_finite_f32(&mut report.session_meta.sampling_rate_hz);
    zero_if_non_finite_f32(&mut report.session_meta.raw_input_rate_hz);
    zero_if_non_finite_f32(&mut report.session_meta.fov_horizontal);
    zero_if_non_finite_f32(&mut report.session_meta.integrity_check.official_score);
    if let Some(ref mut sens) = report.session_meta.sensitivity {
        zero_if_non_finite_f32(&mut sens.empirical_sensor_angle_deg);
        zero_if_non_finite_f32(&mut sens.sensor_angle_east_median_deg);
        zero_if_non_finite_f32(&mut sens.sensor_angle_west_median_deg);
        zero_if_non_finite_f32(&mut sens.empirical_pitch_cm_per_360);
        zero_if_non_finite_f32(&mut sens.empirical_pitch_r2);
        zero_if_non_finite_f32(&mut sens.horizontal_sens);
        zero_if_non_finite_f32(&mut sens.cm_per_360);
        zero_if_non_finite_f32(&mut sens.empirical_cm_per_360);
        zero_if_non_finite_f32(&mut sens.empirical_yaw_r2);
    }

    zero_if_non_finite_f32(&mut report.overall_summary.accuracy_pct);
    zero_if_non_finite_f32(&mut report.overall_summary.avg_ttk_ms);
    zero_if_non_finite_f32(&mut report.overall_summary.median_ttk_ms);
    zero_if_non_finite_f32(&mut report.overall_summary.p90_ttk_ms);

    let hm = &mut report.accuracy_heatmap;
    zero_if_non_finite_f32(&mut hm.hit_centroid.u);
    zero_if_non_finite_f32(&mut hm.hit_centroid.v);
    zero_if_non_finite_f32(&mut hm.miss_centroid.u);
    zero_if_non_finite_f32(&mut hm.miss_centroid.v);
    zero_if_non_finite_f32(&mut hm.spread_std.u_std);
    zero_if_non_finite_f32(&mut hm.spread_std.v_std);
    zero_if_non_finite_f32(&mut hm.quadrant_distribution_pct.top_right);
    zero_if_non_finite_f32(&mut hm.quadrant_distribution_pct.top_left);
    zero_if_non_finite_f32(&mut hm.quadrant_distribution_pct.bottom_left);
    zero_if_non_finite_f32(&mut hm.quadrant_distribution_pct.bottom_right);
    zero_if_non_finite_f32(&mut hm.radial_zone_pct.bullseye_0_to_0_33);
    zero_if_non_finite_f32(&mut hm.radial_zone_pct.inner_ring_0_33_to_0_66);
    zero_if_non_finite_f32(&mut hm.radial_zone_pct.outer_edge_0_66_to_1_0);
    zero_if_non_finite_f32(&mut hm.radial_zone_pct.near_miss_1_0_to_1_5);
    zero_if_non_finite_f32(&mut hm.radial_zone_pct.far_miss_gt_1_5);
    zero_if_non_finite_f32(&mut hm.miss_direction_rose_deg.e_0);
    zero_if_non_finite_f32(&mut hm.miss_direction_rose_deg.ne_45);
    zero_if_non_finite_f32(&mut hm.miss_direction_rose_deg.n_90);
    zero_if_non_finite_f32(&mut hm.miss_direction_rose_deg.nw_135);
    zero_if_non_finite_f32(&mut hm.miss_direction_rose_deg.w_180);
    zero_if_non_finite_f32(&mut hm.miss_direction_rose_deg.sw_225);
    zero_if_non_finite_f32(&mut hm.miss_direction_rose_deg.s_270);
    zero_if_non_finite_f32(&mut hm.miss_direction_rose_deg.se_315);
    zero_if_non_finite_f32(&mut hm.primary_target_aspect);
    if let Some(ref mut grid) = hm.tracking_density_grid {
        zero_if_non_finite_f32(&mut grid.extent_r);
    }
    if let Some(ref mut fgrid) = hm.fov_zone_grid {
        zero_if_non_finite_f32(&mut fgrid.center_ttfm_ms);
        zero_if_non_finite_f32(&mut fgrid.peripheral_ttfm_ms);
        for c in &mut fgrid.cells {
            zero_if_non_finite_f32(&mut c.acc_pct);
            zero_if_non_finite_f32(&mut c.avg_ttfm_ms);
            zero_if_non_finite_f32(&mut c.avg_ttfs_ms);
        }
    }

    let fk = &mut report.flick_kinetics;
    zero_if_non_finite_f32(&mut fk.avg_flick_angle_deg);
    zero_if_non_finite_f32(&mut fk.avg_peak_angular_velocity_deg_s);
    zero_if_non_finite_f32(&mut fk.initial_landing_classification_pct.on_target_initial);
    zero_if_non_finite_f32(&mut fk.initial_landing_classification_pct.overshoot);
    zero_if_non_finite_f32(&mut fk.initial_landing_classification_pct.undershoot);
    zero_if_non_finite_f32(&mut fk.avg_overshoot_magnitude_deg);
    zero_if_non_finite_f32(&mut fk.avg_undershoot_magnitude_deg);
    zero_if_non_finite_f32(&mut fk.avg_micro_correction_duration_ms);
    zero_if_non_finite_f32(&mut fk.miss_timing_breakdown.early_click_pct);
    zero_if_non_finite_f32(&mut fk.miss_timing_breakdown.late_click_pct);
    zero_if_non_finite_f32(&mut fk.miss_timing_breakdown.trajectory_miss_pct);
    zero_if_non_finite_f32(&mut fk.miss_timing_breakdown.avg_early_lead_ms);
    zero_if_non_finite_f32(&mut fk.miss_timing_breakdown.avg_late_lag_ms);

    let rf = &mut report.reaction_time_funnel_ms;
    zero_if_non_finite_f32(&mut rf.ttfm_visual_confirmation_avg);
    zero_if_non_finite_f32(&mut rf.primary_flick_transit_avg);
    zero_if_non_finite_f32(&mut rf.micro_correction_avg);
    zero_if_non_finite_f32(&mut rf.trigger_confirmation_delay_avg);
    zero_if_non_finite_f32(&mut rf.total_ttfs_avg);

    let tr = &mut report.tracking_analysis;
    zero_if_non_finite_f32(&mut tr.steady_tracking_sec);
    zero_if_non_finite_f32(&mut tr.cross_track_observed_sec);
    zero_if_non_finite_f32(&mut tr.cross_track_rmse_r);
    zero_if_non_finite_f32(&mut tr.unprompted_reversal_off_target_ms);
    tr.unprompted_reversal_timestamps_ms.retain(|ms| ms.is_finite() && *ms >= 0.0);
    zero_if_non_finite_f32(&mut tr.core_tracking_pct);
    zero_if_non_finite_f32(&mut tr.edge_tracking_pct);
    zero_if_non_finite_f32(&mut tr.leading_exit_pct);
    zero_if_non_finite_f32(&mut tr.lagging_exit_pct);
    zero_if_non_finite_f32(&mut tr.avg_reacquisition_ms);
    zero_if_non_finite_f32(&mut tr.anticipation_reversal_pct);
    zero_if_non_finite_f32(&mut tr.observed_ms);
    zero_if_non_finite_f32(&mut tr.velocity_gain_mean);
    if let Some([p25, p75]) = tr.velocity_gain_p25_p75.as_mut() {
        zero_if_non_finite_f32(p25);
        zero_if_non_finite_f32(p75);
    }
    zero_if_non_finite_f32(&mut tr.reversal_reaction_latency_ms_avg);
    zero_if_non_finite_f32(&mut tr.steady_state_rmse_deg);
    zero_if_non_finite_f32(&mut tr.time_on_target_pct);
    zero_if_non_finite_f32(&mut tr.max_on_target_streak_ms);
    if let Some(ref mut d8) = tr.directional_8way {
        for s in [
            &mut d8.e, &mut d8.ne, &mut d8.n, &mut d8.nw, &mut d8.w, &mut d8.sw, &mut d8.s,
            &mut d8.se,
        ] {
            zero_if_non_finite_f32(&mut s.duration_sec);
            zero_if_non_finite_f32(&mut s.time_on_target_pct);
            zero_if_non_finite_f32(&mut s.velocity_gain_mean);
            zero_if_non_finite_f32(&mut s.rmse_deg);
            zero_if_non_finite_f32(&mut s.avg_target_speed_deg_s);
            zero_if_non_finite_f32(&mut s.lag_pct);
            zero_if_non_finite_f32(&mut s.lead_pct);
        }
    }

    let sm = &mut report.smoothness_and_mechanics;
    zero_if_non_finite_f32(&mut sm.log_dimensionless_jerk_avg);
    zero_if_non_finite_f32(&mut sm.velocity_cv_steady);
    zero_if_non_finite_f32(&mut sm.high_freq_tremor_8_25hz_power_ratio);
    zero_if_non_finite_f32(&mut sm.avg_angular_velocity_deg_s);
    zero_if_non_finite_f32(&mut sm.max_angular_velocity_deg_s);
    zero_if_non_finite_f32(&mut sm.click_disturbance.avg_pre_click_12ms_drift_norm);

    let sw = &mut report.target_switching;
    zero_if_non_finite_f32(&mut sw.avg_path_efficiency_ratio);
    zero_if_non_finite_f32(&mut sw.avg_overkill_stop_delay_ms);
    zero_if_non_finite_f32(&mut sw.nearest_neighbor_selection_optimality_pct);

    let d8 = &mut report.directional_anisotropy_8way;
    for s in [
        &mut d8.e, &mut d8.ne, &mut d8.n, &mut d8.nw, &mut d8.w, &mut d8.sw, &mut d8.s,
        &mut d8.se,
    ] {
        zero_if_non_finite_f32(&mut s.acc_pct);
        zero_if_non_finite_f32(&mut s.overshoot_pct);
        zero_if_non_finite_f32(&mut s.undershoot_pct);
        zero_if_non_finite_f32(&mut s.avg_peak_vel);
        zero_if_non_finite_f32(&mut s.path_eff);
    }

    for seg in &mut report.intra_run_fatigue_segments {
        zero_if_non_finite_f64(&mut seg.window_sec[0]);
        zero_if_non_finite_f64(&mut seg.window_sec[1]);
        zero_if_non_finite_f32(&mut seg.acc_pct);
        zero_if_non_finite_f32(&mut seg.avg_ttk_ms);
        zero_if_non_finite_f32(&mut seg.ldlj);
        zero_if_non_finite_f32(&mut seg.ttfm_ms);
    }

    for ev in &mut report.shot_events {
        zero_if_non_finite_f32(&mut ev.shot_angular_speed_deg_s);
        zero_if_non_finite_f64(&mut ev.t_ms);
        zero_if_non_finite_f32(&mut ev.u_norm);
        zero_if_non_finite_f32(&mut ev.v_norm);
        zero_if_non_finite_f32(&mut ev.r_norm);
        zero_if_non_finite_f32(&mut ev.target_dist_cm);
        zero_if_non_finite_f32(&mut ev.target_radius_cm);
        zero_if_non_finite_f32(&mut ev.flick_angle_deg);
        zero_if_non_finite_f32(&mut ev.ttfm_ms);
        zero_if_non_finite_f32(&mut ev.primary_flick_ms);
        zero_if_non_finite_f32(&mut ev.micro_corr_ms);
        zero_if_non_finite_f32(&mut ev.trigger_delay_ms);
        zero_if_non_finite_f32(&mut ev.landing_ratio);
        zero_if_non_finite_f32(&mut ev.path_eff);
        zero_if_non_finite_f32(&mut ev.pre_click_drift_norm);
    }
}

/// KovaaK's 瞄准遥测纯算法解算层总入口
pub fn analyze_session(
    frames: &[WorldFrameSnapshot],
    perf: Option<&OfficialPerfSummary>,
) -> AiCoachSessionReport {
    let kin = compute_kinematics(frames);
    let detected_shots = detect_and_project_shots(frames);
    let kills = detect_kills(frames, &detected_shots);

    // 击杀总数真值：当已匹配官方成绩文件（或官方开火计数 > 0）时，无条件信任官方击杀数
    // `official_kills`（即使 0 击杀连续跟靶场景也为 0，绝不回退到启发式 `kills.len()`）；
    // 仅在未匹配官方成绩时才回退启发式击杀数。提前解析以便光束分支的转火口径判定复用。
    let resolved_kills_total = match perf {
        Some(p) if p.perf_file_matched || p.official_shots_fired > 0 => p.official_kills,
        _ => kills.len() as u32,
    };

    // 统计遥测总开火与总命中，并优先识别连续光束跟靶会话：
    // 点击/常规场景下每次开火计数器 +1，event_fired == counter_fired_span；
    // 连续光束武器（Whisphere 型）下游戏按批量写入计数器（每次约 +10），跨度远大于事件数；
    // SmoothBot / VT Controlsphere 型光束虽每 tick 仅 +1，但 tick 间隔仅约 10–20ms，
    // 会被识别为连续光束，此时同样采用计数器跨度口径（span == 事件数，二者等价）。
    let event_fired = detected_shots.len() as u32;
    let event_hit = detected_shots.iter().filter(|s| s.is_hit).count() as u32;
    let (counter_fired_span, counter_hit_span) = compute_counter_spans(frames);
    let mode = detect_fire_mode(frames, counter_fired_span, event_fired);
    let is_beam_tracking_session = mode == FireMode::Beam;
    let mixed_weapon_mechanism = mode == FireMode::Conflicting;

    // 开局挂载盲窗首帧基线补偿（仅光束会话 + 官方计数一致时生效）
    let opening_baseline = compute_opening_baseline(
        frames,
        is_beam_tracking_session,
        counter_fired_span,
        counter_hit_span,
        perf,
    );
    let compensated_fired_span = counter_fired_span.saturating_add(opening_baseline.fired);
    let compensated_hit_span = counter_hit_span.saturating_add(opening_baseline.hit);

    // 官方对账包含无法投影的开火与迟到的命中。
    let (telemetry_shots_fired, telemetry_shots_hit) =
        if compensated_fired_span == 0 && event_fired > 0 {
            (event_fired, event_hit)
        } else {
            (compensated_fired_span, compensated_hit_span)
        };

    // 混合局不将 tick 与点击混合成落点分布，仍独立计算跟靶密度。
    let mut accuracy_heatmap = compute_accuracy_heatmap(if mixed_weapon_mechanism {
        &[]
    } else {
        &detected_shots
    });
    let (tracking_analysis, tracking_density_grid) = analyze_tracking_with_heatmap(frames, &kin);
    if tracking_analysis.applicable && tracking_density_grid.is_some() {
        accuracy_heatmap.tracking_density_grid = tracking_density_grid;
    } else if is_beam_tracking_session && !detected_shots.is_empty() {
        // 光束转火（如 StaticSwitchingVox）无持续 >300ms 跟靶段，但批采样射线仍可生成靶面停留密度网格
        accuracy_heatmap.tracking_density_grid = build_uv_density_grid(
            detected_shots
                .iter()
                .map(|s| (s.projection.u_norm, s.projection.v_norm)),
            DEFAULT_DENSITY_GRID_SIZE,
            DEFAULT_DENSITY_GRID_EXTENT_R,
        );
    }
    if accuracy_heatmap.tracking_density_grid.is_some()
        && accuracy_heatmap.coordinate_system.is_empty()
    {
        accuracy_heatmap.coordinate_system = "view_aligned_target_plane_normalized_uv".to_string();
    }

    // 无逐发事件（光束跟枪 / 0 发局）时，从帧窗主目标回填形状；若旧数据是
    // `CylBody H < R` 被压成球，则按 `1 + H/R` 自愈为真实胶囊比例，避免 UI 继续画成球。
    let needs_geometry_fill = accuracy_heatmap.primary_target_aspect <= 0.01
        || accuracy_heatmap.primary_collider_kind > 2
        || (accuracy_heatmap.primary_collider_kind == 1
            && accuracy_heatmap.primary_target_aspect < 1.0);
    if needs_geometry_fill {
        apply_geometry_fallback(&mut accuracy_heatmap, frames);
    }

    let mut angle_measurement = None;
    let (
        flick_kinetics,
        directional_anisotropy_8way,
        reaction_time_funnel_ms,
        smoothness_and_mechanics,
        target_switching,
        intra_run_fatigue_segments,
        shot_events,
    ) = if is_beam_tracking_session || mixed_weapon_mechanism {
        // 光束或机制冲突会话：不执行 Meyer 离散甩枪切分与点击前牵拉计算，
        // 复用平滑度分析的整局切窗 LDLJ 及全帧 CV / 震颤功率比，并将点击扰动三项归零/空串。
        let (mut smoothness, _) = analyze_smoothness(frames, &kin, &[]);
        smoothness.click_disturbance = ClickDisturbance::default();
        let fatigue = compute_beam_fatigue_segments(frames, &kin);

        // 转火分析：光束会话不切分离散甩枪，仅保留与武器模式无关的「过杀停火延迟」
        // （击杀后仍按住开火键且准星停留在已死目标上的时长）——它是光束扫掠转火场景
        // （如 StaticSwitchingVox）最核心的诊断指标。路径效率与最近邻最优率依赖离散子运动，
        // 光束 tick 下无物理意义，随 `flicks` 传空而保持 0.0。
        // 门槛取 `resolved_kills_total > 0`：0 击杀纯跟靶局（如 SmoothBot）不得因启发式伪击杀产生噪声值。
        let target_switching = if resolved_kills_total > 0 {
            analyze_target_switching(frames, &[], &kills)
        } else {
            TargetSwitching::default()
        };

        (
            FlickKinetics::default(),
            DirectionalAnisotropy8Way::default(),
            ReactionTimeFunnelMs::default(),
            smoothness,
            target_switching,
            fatigue,
            Vec::new(),
        )
    } else {
        let (analyzed_flicks, flick_kinetics, directional_anisotropy_8way) =
            analyze_flicks(frames, &kin, &detected_shots);
        angle_measurement = crate::analytics::flick_analyzer::sensor_angles(
            analyzed_flicks
                .iter()
                .filter_map(|f| f.sub.is_east_horizontal.zip(f.sub.ballistic_angle_bias_deg)),
        );
        accuracy_heatmap.fov_zone_grid = crate::analytics::heatmap::build_fov_grid(
            analyzed_flicks.iter().filter_map(|f| {
                let [x, y] = f.sub.onset_offset_deg?;
                Some((
                    crate::analytics::heatmap::fov_cell(x, y),
                    crate::types::FovZoneCell {
                        shots: 1,
                        hits: f.shot.is_hit as u32,
                        avg_ttfm_ms: f.sub.ttfm_ms,
                        avg_ttfs_ms: f.sub.ttfm_ms
                            + f.sub.primary_flick_ms
                            + f.sub.micro_corr_ms
                            + f.sub.trigger_delay_ms,
                        ..Default::default()
                    },
                ))
            }),
            false,
        );
        let reaction_time_funnel_ms = compute_reaction_funnel(&analyzed_flicks);
        let (smoothness_and_mechanics, per_shot_drifts) =
            analyze_smoothness(frames, &kin, &analyzed_flicks);
        let effective_kills = if resolved_kills_total > 0 {
            kills.as_slice()
        } else {
            &[]
        };
        let target_switching = analyze_target_switching(frames, &analyzed_flicks, effective_kills);
        let intra_run_fatigue_segments =
            compute_fatigue_segments(frames, &analyzed_flicks, effective_kills);

        // 汇总每发开火明细记录
        let mut shot_events = Vec::with_capacity(analyzed_flicks.len());
        for (idx, item) in analyzed_flicks.iter().enumerate() {
            let drift = per_shot_drifts.get(idx).copied().unwrap_or(0.0);
            shot_events.push(ShotEventRecord {
                miss_timing_kind: item.miss_timing_kind.to_owned(),
                shot_angular_speed_deg_s: kin.angular_speed_deg_s[item.shot.frame_idx] as f32,
                shot_id: item.shot.shot_id,
                t_ms: item.shot.timestamp_ms,
                is_hit: item.shot.is_hit,
                u_norm: item.shot.projection.u_norm,
                v_norm: item.shot.projection.v_norm,
                r_norm: item.shot.projection.r_norm,
                target_dist_cm: item.shot.projection.target_dist_cm,
                target_radius_cm: item.shot.projection.target_radius_cm,
                flick_angle_deg: item.sub.flick_angle_deg,
                direction_sector: item.sub.direction_sector.clone(),
                ttfm_ms: item.sub.ttfm_ms,
                primary_flick_ms: item.sub.primary_flick_ms,
                micro_corr_ms: item.sub.micro_corr_ms,
                trigger_delay_ms: item.sub.trigger_delay_ms,
                landing_type: item.sub.landing_type.as_str().to_string(),
                landing_ratio: item.sub.landing_ratio,
                path_eff: item.sub.path_eff,
                pre_click_drift_norm: drift,
            });
        }

        (
            flick_kinetics,
            directional_anisotropy_8way,
            reaction_time_funnel_ms,
            smoothness_and_mechanics,
            target_switching,
            intra_run_fatigue_segments,
            shot_events,
        )
    };

    let duration_sec_telemetry = if frames.len() >= 2 {
        ((frames.last().unwrap().timestamp_ms - frames.first().unwrap().timestamp_ms) * 1e-3)
            .max(0.0)
    } else {
        0.0
    };

    let fov_horizontal = frames.first().map(|f| f.cam_fov).unwrap_or(103.0);
    let sampling_rate_hz = kin.sampling_rate_hz as f32;
    let raw_input_rate_hz = estimate_raw_input_rate_hz(frames);

    let (session_meta, kills_total, accuracy_pct) = if let Some(p) = perf {
        let acc = if p.official_shots_fired > 0 {
            (p.official_shots_hit as f64 * 100.0 / p.official_shots_fired as f64) as f32
        } else if telemetry_shots_fired > 0 {
            (telemetry_shots_hit as f64 * 100.0 / telemetry_shots_fired as f64) as f32
        } else {
            0.0
        };
        // 区分「开局数十毫秒内的正常武器句柄挂载盲窗补偿」与「中途才启动采集器导致的整片开局缺失」：
        // 只有补偿量超过官方总开火数的 1/7（且下限兜底 350 发，避免小局误伤）才算真实缺帧。
        // 补偿后开火/命中已与官方 100% 对账的开局基线，不能再触发 `incomplete_frame_data`，
        // 否则所有触发了 Task E 开局补偿的光束跟枪局都会被 Rating / 聚合 / SensLab / AI Coach 永久拉黑。
        let excessive_opening_gap = (opening_baseline.fired > 0
            && opening_baseline.fired > (p.official_shots_fired / 7).max(350))
            || (p.official_shots_hit > 0
                && opening_baseline.hit > (p.official_shots_hit / 7).max(350));
        // 长预算场景（如 1000s Air Pure）若配套 Stats.csv 未能补全实测时长，
        // 且遥测计数与官方计数在 ±1 发内完全对账，则采用实测遥测时长并留存原预算，
        // 同时标记 `duration_unverified = true` 并检查内部大跨度无暂停空洞。
        let counts_reconciled = telemetry_shots_fired.abs_diff(p.official_shots_fired) <= 1
            && telemetry_shots_hit.abs_diff(p.official_shots_hit) <= 1;
        let has_usable_csv_dur =
            crate::collector::perf_watcher::is_usable_csv_duration(p.csv_wall_duration_sec)
                || crate::collector::perf_watcher::is_usable_csv_duration(p.csv_fight_time_sec);
        // Even in a paused round a hole cannot be excused without its own evidence.
        let has_internal_unpaused_hole = frames
                .windows(2)
                .any(|w| (w[1].timestamp_ms - w[0].timestamp_ms) > 2500.0);
        let is_uncorrected_long_budget = p.duration_sec > 300.0 && !p.has_pause()
            && !has_usable_csv_dur
            && duration_sec_telemetry >= 5.0
            && counts_reconciled;
        let (resolved_duration_sec, resolved_budget_sec) = if is_uncorrected_long_budget {
            (
                duration_sec_telemetry,
                if p.scenario_budget_sec > 0.0 {
                    p.scenario_budget_sec
                } else {
                    p.duration_sec
                },
            )
        } else {
            (
                if p.duration_sec > 0.0 {
                    p.duration_sec
                } else {
                    duration_sec_telemetry
                },
                p.scenario_budget_sec,
            )
        };

        // 真实的开局挂载盲窗（50ms 快扫，极端回退上限 < 2.0s）只会丢掉开局极短的一段；
        // 若官方时长 >= 5.0s 的对局却只采到 `官方时长 - 2.0s` 以内的帧跨度，说明采集器是
        // 对局中途才挂载（或中途断流）的残局，无论漏枪数是否超过 350 发都必须标记不完整。
        // 上界（`> 官方时长 + 1.0s`）与下界成对校验，避免「补偿后计数对账通过」放行残缺轨迹。
        // Check the clock actually supplied by acquisition. Accepting either
        // active OR wall duration would let an unaligned paused recording lose
        // a tail equal to its pause and still pass (even with matching counts).
        let duration_matches = |expected: f64| {
            duration_sec_telemetry <= expected + 1.0
                && (expected < 5.0 || duration_sec_telemetry + 2.0 >= expected)
        };
        let wall_duration_sec = p.pauses
            .filter(|(count, seconds)| *count > 0 && seconds.is_finite() && *seconds > 0.0)
            .map(|(_, seconds)| resolved_duration_sec + seconds);
        let expected_capture_sec = if p.pause_time_removed {
            resolved_duration_sec
        } else {
            wall_duration_sec.unwrap_or(resolved_duration_sec)
        };
        let duration_mismatch = resolved_duration_sec > 0.0
            && !duration_matches(expected_capture_sec);

        let meta = SessionMeta {
            scenario_name: p.scenario_name.clone(),
            scenario_hash: p.scenario_hash.clone(),
            timestamp_utc: p.timestamp_utc.clone(),
            duration_sec: resolved_duration_sec,
            scenario_budget_sec: resolved_budget_sec,
            sampling_rate_hz,
            raw_input_rate_hz,
            fov_horizontal,
            integrity_check: IntegrityCheck {
                mixed_weapon_mechanism,
                incomplete_frame_data: frames.is_empty()
                    || frames.iter().any(|f| f.capture_gap)
                    || has_internal_unpaused_hole
                    || telemetry_shots_fired != p.official_shots_fired
                    || telemetry_shots_hit != p.official_shots_hit
                    || excessive_opening_gap
                    || duration_mismatch,
                perf_file_matched: p.perf_file_matched,
                official_shots_fired: p.official_shots_fired,
                telemetry_shots_fired,
                official_shots_hit: p.official_shots_hit,
                telemetry_shots_hit,
                official_score: p.official_score,
                opening_baseline_compensated_fired: opening_baseline.fired,
                opening_baseline_compensated_hit: opening_baseline.hit,
                duration_unverified: is_uncorrected_long_budget,
                pause_detected: p.has_pause(),
                official_pauses: p.pauses.filter(|(_, seconds)| seconds.is_finite() && *seconds >= 0.0),
                analyzed_frame_span_sec: Some(duration_sec_telemetry),
            },
            sensitivity: angle_measurement,
        };
        // 击杀总数在函数入口已按「官方优先、未匹配才回退启发式」解析为 resolved_kills_total
        (meta, resolved_kills_total, acc)
    } else {
        let acc = if telemetry_shots_fired > 0 {
            (telemetry_shots_hit as f64 * 100.0 / telemetry_shots_fired as f64) as f32
        } else {
            0.0
        };
        let meta = SessionMeta {
            scenario_name: "Unknown".to_string(),
            scenario_hash: String::new(),
            timestamp_utc: String::new(),
            duration_sec: duration_sec_telemetry,
            scenario_budget_sec: 0.0,
            sampling_rate_hz,
            raw_input_rate_hz,
            fov_horizontal,
            integrity_check: IntegrityCheck {
                mixed_weapon_mechanism,
                incomplete_frame_data: frames.is_empty() || frames.iter().any(|f| f.capture_gap),
                perf_file_matched: false,
                official_shots_fired: 0,
                telemetry_shots_fired,
                official_shots_hit: 0,
                telemetry_shots_hit,
                official_score: 0.0,
                opening_baseline_compensated_fired: opening_baseline.fired,
                opening_baseline_compensated_hit: opening_baseline.hit,
                duration_unverified: false,
                analyzed_frame_span_sec: Some(duration_sec_telemetry),
                ..Default::default()
            },
            sensitivity: angle_measurement,
        };
        (meta, resolved_kills_total, acc)
    };

    // TTK 均值、中位数、P90：
    // 若 kills_total == 0（如 0 击杀连续跟靶局），三项 TTK 指标强制归零；
    // 若 Stats.csv 提供了有效击杀表时间且与官方击杀数一致，优先按 CSV 击杀表间隔计算，
    // 否则在遥测击杀中优先采信已确认击杀，避免跨盲窗位移假杀拉偏中位 TTK。
    let (avg_ttk_ms, median_ttk_ms, p90_ttk_ms) = if kills_total == 0
        || session_meta.integrity_check.pause_detected
    {
        (0.0, 0.0, 0.0)
    } else {
        let mut ttks: Vec<f32> = if let Some(p) = perf.filter(|p| {
            !p.csv_kill_timestamps_ms.is_empty()
                && p.csv_kill_timestamps_ms.len() as u32 == kills_total
        }) {
            let mut sorted_ts = p.csv_kill_timestamps_ms.clone();
            sorted_ts.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let mut out = Vec::with_capacity(sorted_ts.len());
            for (idx, &t) in sorted_ts.iter().enumerate() {
                let dt = if idx == 0 {
                    t.max(0.0)
                } else {
                    (t - sorted_ts[idx - 1]).max(0.0)
                };
                out.push(dt as f32);
            }
            out
        } else {
            let confirmed_ttks: Vec<f32> = kills
                .iter()
                .filter(|k| k.confirmed)
                .filter_map(|k| k.ttk_ms)
                .collect();
            if !confirmed_ttks.is_empty() {
                confirmed_ttks
            } else {
                kills.iter().filter_map(|k| k.ttk_ms).collect()
            }
        };
        ttks.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let avg = if !ttks.is_empty() {
            (ttks.iter().map(|&v| v as f64).sum::<f64>() / ttks.len() as f64) as f32
        } else {
            0.0
        };
        (avg, percentile_f32(&ttks, 0.50), percentile_f32(&ttks, 0.90))
    };

    let overall_summary = OverallSummary {
        accuracy_pct,
        kills_total,
        avg_ttk_ms,
        median_ttk_ms,
        p90_ttk_ms,
    };

    let mut report = AiCoachSessionReport {
        schema_version: "1.0.0".to_string(),
        session_meta,
        overall_summary,
        accuracy_heatmap,
        flick_kinetics,
        reaction_time_funnel_ms,
        tracking_analysis,
        smoothness_and_mechanics,
        target_switching,
        directional_anisotropy_8way,
        intra_run_fatigue_segments,
        shot_events,
        is_beam_tracking_session,
        beam_mode_resolved: false,
        // 回放侧车由守护进程导出阶段（`src/main.rs::save_session_report_json`）回填，
        // 纯解算函数不持有磁盘路径。
        replay_file: None,
    };
    // The captured wall clock may include a stationary or active mouse interval
    // whose exact pause boundaries are unknown. Retain official score and counts,
    // raw replay (saved by caller) and directly observed hit/miss geometry, but
    // never publish wall-clock-contaminated continuity diagnostics.
    if report.session_meta.integrity_check.pause_detected {
        report.flick_kinetics = Default::default();
        report.reaction_time_funnel_ms = Default::default();
        report.tracking_analysis = Default::default();
        report.smoothness_and_mechanics = Default::default();
        report.target_switching = Default::default();
        report.directional_anisotropy_8way = Default::default();
        report.intra_run_fatigue_segments = Default::default();
        report.shot_events.clear();
        report.accuracy_heatmap.tracking_density_grid = None;
        report.accuracy_heatmap.fov_zone_grid = None;
        report.session_meta.sensitivity = None;
    }
    sanitize_report_non_finite(&mut report);
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::BotSnapshot;

    /// 构造一帧最小可投影场景（玩家位于原点朝向 +X，单个靶标位于 `pos`）
    fn make_frame(
        t_ms: f64,
        cam_rot_yaw_deg: f32,
        fired: u32,
        hit: u32,
        bot: BotSnapshot,
    ) -> WorldFrameSnapshot {
        let mut f = WorldFrameSnapshot {
            timestamp_ms: t_ms,
            cam_pos: [0.0, 0.0, 0.0],
            cam_rot: [0.0, cam_rot_yaw_deg, 0.0],
            cam_fov: 103.0,
            lmb_pressed: true,
            shots_fired_total: fired,
            shots_hit_total: hit,
            damage_total: hit as f32,
            active_bots_count: 1,
            ..Default::default()
        };
        f.bots[0] = bot;
        f
    }

    fn click_frame(i: u32, fired: u32, hit: u32) -> WorldFrameSnapshot {
        let bot = BotSnapshot {
            actor_id: 1,
            pos: [1000.0, 0.0, 0.0],
            radius: 25.0,
            half_height: 25.0,
            health: 100.0,
            max_health: 100.0,
            ..Default::default()
        };
        let mut f = make_frame(i as f64 * 2.0, 0.0, fired, hit, bot);
        f.weapon_counter_valid = true;
        f
    }

    #[test]
    fn paused_round_wall_clock_is_not_capture_gap() {
        // Synthetic 60s active + 2.6s pause, continuous 500Hz wall-clock observations.
        let mut frames: Vec<_> = (0..=31_300).map(|i| {
            click_frame(i, (i / 250).min(107), (i / 250).min(94))
        }).collect();
        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            official_shots_fired: 107,
            official_shots_hit: 94,
            official_kills: 94,
            duration_sec: 60.0,
            pauses: Some((1, 2.6)),
            ..Default::default()
        };
        let report = analyze_session(&frames, Some(&perf));
        let check = &report.session_meta.integrity_check;
        assert_eq!(report.session_meta.duration_sec, 60.0);
        assert_eq!(check.analyzed_frame_span_sec, Some(62.6));
        assert_eq!(check.official_pauses, Some((1, 2.6)));
        assert!(check.pause_detected && check.frame_analysis_unavailable());
        assert!(!check.incomplete_frames());
        assert_eq!(check.telemetry_shots_fired, 107);
        assert_eq!(check.telemetry_shots_hit, 94);
        assert_eq!(report.overall_summary.kills_total, 94);
        assert!((report.overall_summary.accuracy_pct - (9400.0 / 107.0)).abs() < 1e-4);
        assert_eq!(report.overall_summary.avg_ttk_ms, 0.0);
        assert!(report.shot_events.is_empty());

        // Exact-match counter totals cannot certify a truncated wall-clock round.
        // Here all 107/94 counts occurred before the silent final 2.6 seconds.
        let truncated = &frames[..=30_000];
        let short = analyze_session(truncated, Some(&perf));
        assert_eq!(short.session_meta.integrity_check.telemetry_shots_fired, 107);
        assert!(short.session_meta.integrity_check.incomplete_frames());

        // The same observed 60s span is eligible for the integrity check only
        // when the capture pipeline independently verified successful folding.
        let mut folded_perf = perf.clone();
        folded_perf.pause_time_removed = true;
        let folded = analyze_session(truncated, Some(&folded_perf));
        assert!(!folded.session_meta.integrity_check.incomplete_frames());
        assert!(folded.session_meta.integrity_check.frame_analysis_unavailable());
        assert_eq!(folded.session_meta.integrity_check.analyzed_frame_span_sec, Some(60.0));

        // A physical capture gap or an unreconciled counter is never excused.
        frames[10].capture_gap = true;
        assert!(analyze_session(&frames, Some(&perf)).session_meta.integrity_check.incomplete_frames());
        frames[10].capture_gap = false;
        let mut wrong = perf.clone();
        wrong.official_shots_fired += 1;
        assert!(analyze_session(&frames, Some(&wrong)).session_meta.integrity_check.incomplete_frames());
        wrong.official_shots_fired = perf.official_shots_fired;
        wrong.pauses = Some((0, 0.0));
        assert!(analyze_session(&frames, Some(&wrong)).session_meta.integrity_check.incomplete_frames());
    }

    #[test]
    fn clicking_without_target_reconciles_all_ten_shots() {
        let frames: Vec<_> = (0..=1050u32).map(|i| {
            let fired = i / 100;
            let mut f = click_frame(i, fired, fired.min(9));
            if i >= 999 {
                f.active_bots_count = 0;
            }
            f
        }).collect();
        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            official_shots_fired: 10,
            official_shots_hit: 9,
            duration_sec: 2.1,
            ..Default::default()
        };
        let report = analyze_session(&frames, Some(&perf));
        assert!(!report.is_beam_tracking_session);
        assert_eq!(report.shot_events.len(), 9);
        let check = &report.session_meta.integrity_check;
        assert_eq!((check.telemetry_shots_fired, check.telemetry_shots_hit), (10, 9));
        assert!(!check.incomplete_frame_data);
        assert!(!check.incomplete_frames());
    }

    #[test]
    fn clicking_with_delayed_projectile_hit_reconciles_counter() {
        let frames: Vec<_> = (0..=150u32).map(|i| {
            click_frame(i, u32::from(i >= 100), u32::from(i >= 140))
        }).collect();
        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            official_shots_fired: 1,
            official_shots_hit: 1,
            duration_sec: 0.3,
            ..Default::default()
        };
        let report = analyze_session(&frames, Some(&perf));
        assert_eq!(report.shot_events.len(), 1);
        assert!(!report.shot_events[0].is_hit);
        let check = &report.session_meta.integrity_check;
        assert_eq!(check.telemetry_shots_hit, perf.official_shots_hit);
        assert!(!check.incomplete_frames());
    }

    /// 构造简化光束帧序列：首帧计数器即为 `baseline_fired / baseline_hit`（模拟开局盲窗后首个采样帧），
    /// 之后每 `batch_frames` 帧批量 +`batch_fired` 发开火 / +`batch_hit` 发命中。
    fn make_beam_frames(
        total_frames: usize,
        batch_frames: usize,
        baseline_fired: u32,
        baseline_hit: u32,
        batch_fired: u32,
        batch_hit: u32,
    ) -> Vec<WorldFrameSnapshot> {
        let bot = BotSnapshot {
            actor_id: 5001,
            pos: [1000.0, 0.0, 0.0],
            vel: [0.0, 300.0, 0.0],
            radius: 40.0,
            half_height: 40.0,
            collider_kind: 0,
            health: 100.0,
            max_health: 100.0,
        };
        let mut frames = Vec::with_capacity(total_frames);
        let mut fired = baseline_fired;
        let mut hit = baseline_hit;
        for i in 0..total_frames {
            if i > 0 && i % batch_frames == 0 {
                fired += batch_fired;
                hit += batch_hit;
            }
            frames.push(make_frame(i as f64 * 2.0, 0.0, fired, hit, bot));
        }
        frames
    }

    /// 验证连续光束武器（~50Hz 批量写入，每次 +10 发）下：
    /// 识别为连续光束跟靶会话（`is_beam_tracking_session == true`），不产出伪甩枪事件，
    /// 反应漏斗与点击牵拉归零，同时 `integrity_check` 仍采用帧计数器总跨度（span）对账。
    #[test]
    fn test_beam_weapon_batched_counter_integrity_uses_span() {
        let bot = BotSnapshot {
            actor_id: 5001,
            pos: [3000.0, 0.0, 0.0],
            vel: [0.0, 400.0, 0.0],
            radius: 70.0,
            half_height: 70.0,
            collider_kind: 0,
            health: 100.0,
            max_health: 100.0,
        };

        // 构造 301 帧（600ms @ 500Hz）：每 10 帧（20ms）批量增加 10 发开火、4 发命中，共 30 批 = 300 发 / 120 命中
        let mut frames = Vec::with_capacity(301);
        let mut fired = 0u32;
        let mut hit = 0u32;
        for i in 0..=300 {
            if i > 0 && i % 10 == 0 {
                fired += 10;
                hit += 4;
            }
            frames.push(make_frame(i as f64 * 2.0, 0.0, fired, hit, bot));
        }

        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            scenario_name: "Whisphere Viscose Easier".to_string(),
            scenario_hash: "684cf97b1840961fa62be90b299754fd".to_string(),
            timestamp_utc: "2026-11-22T20:10:16Z".to_string(),
            duration_sec: 0.6,
            official_shots_fired: 300,
            official_shots_hit: 120,
            official_kills: 0,
            official_score: 120.0,
            ..Default::default()
        };

        let report = analyze_session(&frames, Some(&perf));
        assert!(
            report.is_beam_tracking_session,
            "~50Hz 批量写入光束武器必须判定为连续光束跟靶会话"
        );
        assert!(
            report.shot_events.is_empty(),
            "光束会话不得再将批采样点作为离散甩枪写入 shot_events"
        );
        assert_eq!(report.flick_kinetics.total_flicks_analyzed, 0);
        assert_eq!(report.reaction_time_funnel_ms.total_ttfs_avg, 0.0);
        assert_eq!(
            report
                .smoothness_and_mechanics
                .click_disturbance
                .dominant_pull_direction,
            ""
        );
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_fired, 300,
            "光束场景 telemetry_shots_fired 应采用帧计数器 span (300)"
        );
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_hit, 120,
            "光束场景 telemetry_shots_hit 应采用帧计数器 span (120)"
        );
    }

    /// 验证连续光束跟靶会话（移动 Bot + 正弦跟靶 + 每 10 帧 +10/+6 批量写入 + 持续按住 LMB）：
    /// 标志为 true、不产生伪甩枪/反应漏斗/点击牵拉/伪转火，同时完整保留跟靶主指标、整局切窗 LDLJ 与 span 对账。
    #[test]
    fn test_beam_tracking_session_suppresses_fake_flicks_and_preserves_tracking() {
        let dist_cm = 1000.0_f64;
        let freq_hz = 0.25_f64;
        let omega = 2.0 * std::f64::consts::PI * freq_hz;
        let amp_deg = 15.0_f64;
        let lag_sec = 0.160_f64;

        let total_frames = 2001_usize; // 4000ms @ 500Hz
        let mut frames = Vec::with_capacity(total_frames);
        let mut fired = 0u32;
        let mut hit = 0u32;

        for i in 0..total_frames {
            let t_ms = i as f64 * 2.0;
            let t_s = t_ms * 1e-3;

            let yaw_t_deg = amp_deg * (omega * t_s).sin();
            let yaw_t_rad = yaw_t_deg.to_radians();
            let yaw_t_dot_rad_s = (amp_deg * omega * (omega * t_s).cos()).to_radians();

            let pos = [
                (dist_cm * yaw_t_rad.cos()) as f32,
                (dist_cm * yaw_t_rad.sin()) as f32,
                0.0,
            ];
            let vel = [
                (-dist_cm * yaw_t_rad.sin() * yaw_t_dot_rad_s) as f32,
                (dist_cm * yaw_t_rad.cos() * yaw_t_dot_rad_s) as f32,
                0.0,
            ];
            let yaw_p_deg = amp_deg * (omega * (t_s - lag_sec)).sin();

            if i > 0 && i % 10 == 0 {
                fired += 10;
                hit += 6;
            }

            let mut f = make_frame(t_ms, yaw_p_deg as f32, fired, hit, BotSnapshot::default());
            f.bots[0] = BotSnapshot {
                actor_id: 7001,
                pos,
                vel,
                radius: 35.0,
                half_height: 35.0,
                collider_kind: 0,
                health: 100.0,
                max_health: 100.0,
            };
            frames.push(f);
        }

        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            scenario_name: "SmoothBot Synthetic".to_string(),
            scenario_hash: "beam_hash".to_string(),
            timestamp_utc: "2026-11-23T12:00:00Z".to_string(),
            duration_sec: 4.0,
            official_shots_fired: 2000,
            official_shots_hit: 1200,
            official_kills: 0,
            official_score: 1200.0,
            ..Default::default()
        };

        let report = analyze_session(&frames, Some(&perf));

        assert!(report.is_beam_tracking_session);
        assert!(report.shot_events.is_empty());

        // 甩枪与反应漏斗归零
        assert_eq!(report.flick_kinetics.total_flicks_analyzed, 0);
        assert_eq!(report.flick_kinetics.avg_flick_angle_deg, 0.0);
        assert_eq!(
            report.reaction_time_funnel_ms.ttfm_visual_confirmation_avg,
            0.0
        );
        assert_eq!(report.reaction_time_funnel_ms.primary_flick_transit_avg, 0.0);
        assert_eq!(report.reaction_time_funnel_ms.micro_correction_avg, 0.0);
        assert_eq!(
            report.reaction_time_funnel_ms.trigger_confirmation_delay_avg,
            0.0
        );
        assert_eq!(report.reaction_time_funnel_ms.total_ttfs_avg, 0.0);

        // 点击牵拉归零/空串，同时整局切窗 LDLJ 保持有效非零
        let cd = &report.smoothness_and_mechanics.click_disturbance;
        assert_eq!(cd.avg_pre_click_12ms_drift_norm, 0.0);
        assert_eq!(cd.click_tension_induced_misses_count, 0);
        assert!(cd.dominant_pull_direction.is_empty());
        assert!(
            report.smoothness_and_mechanics.log_dimensionless_jerk_avg != 0.0,
            "光束会话应通过整局切窗计算有效 LDLJ"
        );

        // 转火置零
        assert_eq!(report.target_switching.avg_path_efficiency_ratio, 0.0);
        assert_eq!(report.target_switching.avg_overkill_stop_delay_ms, 0.0);
        assert_eq!(
            report
                .target_switching
                .nearest_neighbor_selection_optimality_pct,
            0.0
        );

        // 跟靶主指标与热力图口径保持有效
        assert!(report.tracking_analysis.applicable);
        assert!(report.tracking_analysis.velocity_gain_mean > 0.5);
        assert!(report.tracking_analysis.time_on_target_pct > 0.0);
        assert_eq!(
            report.accuracy_heatmap.coordinate_system,
            "view_aligned_target_plane_normalized_uv"
        );

        // 疲劳分段采用全帧/计数器窗口口径
        assert_eq!(report.intra_run_fatigue_segments.len(), 3);
        for seg in &report.intra_run_fatigue_segments {
            assert_eq!(seg.ttfm_ms, 0.0);
            assert_eq!(seg.avg_ttk_ms, 0.0);
            assert!((seg.acc_pct - 60.0).abs() < 1e-2);
        }

        // 对账仍走计数器 span 口径，且首帧基线为 0 时不产生补偿
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_fired,
            2000
        );
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_hit,
            1200
        );
        assert_eq!(
            report
                .session_meta
                .integrity_check
                .opening_baseline_compensated_fired,
            0
        );
    }

    /// 验证实机 `SmoothBot` / `VT Controlsphere` 型光束（每个 ~12ms tick 仅 +1 发、`span == 事件数`）：
    /// 这类会话无法用「跨度 > 事件数 × 2」识别，必须由高频连发签名捕获；
    /// 同时验证首帧基线补偿把实机级别的 ~500 发开局缺口补齐。
    #[test]
    fn test_tick_beam_session_detected_and_baseline_compensated() {
        let bot = BotSnapshot {
            actor_id: 5002,
            pos: [1000.0, 0.0, 0.0],
            vel: [0.0, 200.0, 0.0],
            radius: 40.0,
            half_height: 40.0,
            collider_kind: 0,
            health: 100.0,
            max_health: 100.0,
        };

        // 600 帧 @500Hz = 1.2s：每 6 帧（12ms）计数器 +1（与 SmoothBot 实测 12.1ms 一致），
        // 每 3 次开火命中 1 次；首帧基线 523 发（实机开局盲窗丢量）
        let mut frames = Vec::with_capacity(600);
        let mut fired = 523u32;
        let mut hit = 200u32;
        let mut tick = 0u32;
        for i in 0..600 {
            if i > 0 && i % 6 == 0 {
                fired += 1;
                tick += 1;
                if tick.is_multiple_of(3) {
                    hit += 1;
                }
            }
            frames.push(make_frame(i as f64 * 2.0, 0.0, fired, hit, bot));
        }

        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            scenario_name: "SmoothBot Perfected Easier".to_string(),
            scenario_hash: "smoothbot".to_string(),
            timestamp_utc: "2026-11-22T20:13:13Z".to_string(),
            duration_sec: 1.2,
            // 第 6,12,…,594 帧共 99 次 tick => 窗口内 span 99 发、命中 33 发，
            // 叠加首帧基线 523 发 / 200 命中即为官方总计数
            official_shots_fired: 622,
            official_shots_hit: 233,
            official_kills: 0,
            official_score: 0.0,
            ..Default::default()
        };

        let report = analyze_session(&frames, Some(&perf));
        assert!(
            report.is_beam_tracking_session,
            "每个 12ms tick 仅 +1 的光束会话必须由高频连发签名捕获"
        );
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_fired,
            perf.official_shots_fired,
            "首帧基线补偿后遥测开火数应与官方一致"
        );
        assert_eq!(
            report
                .session_meta
                .integrity_check
                .opening_baseline_compensated_fired,
            523,
            "实机级别的 523 发开局缺口应被完整补偿"
        );
        // 523 发已超过 `official/7` 与 350 发的双重阈值，属于「采集器中途才启动」的整片缺失，
        // 仍必须保留不完整标记（不能被 P0-1 的例外放行）。
        assert!(
            report.session_meta.integrity_check.incomplete_frame_data,
            "超大幅开局盲窗（> 350 发）必须继续判为逐帧数据不完整"
        );
        assert!(report.shot_events.is_empty());
    }

    /// 验证「对局中途才完成挂载」的残局判定：官方 60.0s 对局只采到后 35.0s，
    /// 错过的 25s 仅开了 340 枪（低于 `(official / 7).max(350)` 的 350 发阈值），
    /// 补偿后开火/命中与官方完全对账——此时必须仅凭时长下界（缺 25s > 2s）判为残缺。
    #[test]
    fn test_mid_run_attach_with_low_missed_shots_still_marks_incomplete_duration() {
        let bot = BotSnapshot {
            actor_id: 5003,
            pos: [1000.0, 0.0, 0.0],
            vel: [0.0, 0.0, 0.0],
            radius: 40.0,
            half_height: 40.0,
            collider_kind: 0,
            health: 100.0,
            max_health: 100.0,
        };

        // 1751 帧 @20ms = 35.0s 帧窗；首帧计数器已含错过的 340 发，末帧到达官方 2400 发
        let mut frames = Vec::with_capacity(1751);
        for i in 0..=1750u32 {
            let fired = 340 + ((i as u64 * 2060) / 1750) as u32;
            let hit = fired / 2;
            frames.push(make_frame(i as f64 * 20.0, 0.0, fired, hit, bot));
        }

        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            scenario_name: "SmoothBot Perfected Easier".to_string(),
            scenario_hash: "smoothbot".to_string(),
            timestamp_utc: "2026-11-30T21:00:00Z".to_string(),
            duration_sec: 60.0,
            official_shots_fired: 2400,
            official_shots_hit: 1200,
            official_kills: 0,
            official_score: 0.0,
            ..Default::default()
        };

        let report = analyze_session(&frames, Some(&perf));
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_fired, perf.official_shots_fired,
            "340 发开局补偿后开火数应与官方完全对账，不该被 `(official / 7).max(350)` 拦下"
        );
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_hit, perf.official_shots_hit,
            "命中数同样补偿到官方一致"
        );
        assert!(
            report.session_meta.integrity_check.incomplete_frame_data,
            "只采到 35.0s / 官方 60.0s 的中途挂载残局必须标记 incomplete_frame_data"
        );
    }

    /// 验证光束 + 转火场景（如 `StaticSwitchingVox`）的口径定案：
    /// 光束会话在有击杀时保留与武器模式无关的「过杀停火延迟」，
    /// 而依赖离散甩枪子运动的路径效率与最近邻最优率保持 0.0（不产出伪值）。
    #[test]
    fn test_beam_switching_session_keeps_overkill_stop_delay() {
        let bot_live = BotSnapshot {
            actor_id: 9101,
            pos: [1000.0, 0.0, 0.0],
            vel: [0.0, 0.0, 0.0],
            radius: 165.0,
            half_height: 165.0,
            collider_kind: 0,
            health: 100.0,
            max_health: 100.0,
        };
        let bot_dead = BotSnapshot {
            collider_kind: 0,
            health: 0.0,
            ..bot_live
        };

        // 600 帧 @500Hz = 1.2s：每 10 帧批量 +10 发；第 300 帧目标死亡（血量归零），
        // 玩家持续按住开火键并停留在已死目标上，直到第 400 帧松开（过杀停火延迟应为 200ms）
        let mut frames = Vec::with_capacity(600);
        let mut fired = 0u32;
        let mut hit = 0u32;
        for i in 0..600 {
            if i > 0 && i % 10 == 0 {
                fired += 10;
                hit += 6;
            }
            let bot = if i >= 300 { bot_dead } else { bot_live };
            let mut f = make_frame(i as f64 * 2.0, 0.0, fired, hit, bot);
            f.lmb_pressed = i < 400;
            frames.push(f);
        }

        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            scenario_name: "StaticSwitchingVox".to_string(),
            scenario_hash: "vox".to_string(),
            timestamp_utc: "2026-11-24T14:07:00Z".to_string(),
            duration_sec: 1.2,
            official_shots_fired: 590,
            official_shots_hit: 354,
            official_kills: 1,
            official_score: 0.0,
            ..Default::default()
        };

        let report = analyze_session(&frames, Some(&perf));
        assert!(report.is_beam_tracking_session);
        assert_eq!(report.overall_summary.kills_total, 1);
        assert_eq!(report.shot_events.len(), 0);
        assert_eq!(report.flick_kinetics.total_flicks_analyzed, 0);

        // 过杀停火延迟保留（约 200ms），其余两项依赖离散子运动，必须保持 0.0
        let sw = &report.target_switching;
        assert!(
            (sw.avg_overkill_stop_delay_ms - 200.0).abs() < 5.0,
            "过杀停火延迟应约为 200ms，实际 {}",
            sw.avg_overkill_stop_delay_ms
        );
        assert_eq!(sw.avg_path_efficiency_ratio, 0.0);
        assert_eq!(sw.nearest_neighbor_selection_optimality_pct, 0.0);
    }

    /// 验证离散点击会话（单帧 +1 计数器、离散开火）不受光束识别影响，保留完整甩枪与反应漏斗统计。
    #[test]
    fn test_discrete_clicking_session_not_misclassified_as_beam() {
        let dist_cm = 1000.0_f64;
        let target_yaw_deg = 10.0_f64;
        let rad = target_yaw_deg.to_radians();
        let bot = BotSnapshot {
            actor_id: 8001,
            pos: [
                (dist_cm * rad.cos()) as f32,
                (dist_cm * rad.sin()) as f32,
                0.0,
            ],
            vel: [0.0, 0.0, 0.0],
            radius: 25.0,
            half_height: 25.0,
            collider_kind: 0,
            health: 100.0,
            max_health: 100.0,
        };

        let mut frames = Vec::with_capacity(1100);
        let mut fired = 0u32;
        let mut hit = 0u32;

        // 10 次离散点击，每 100 帧（200ms）拉枪 0° -> 10° 并单帧 +1 开火
        for i in 0..1100 {
            let phase = i % 100;
            let yaw = if phase < 30 {
                0.0
            } else if phase <= 80 {
                let s = (phase - 30) as f64 / 50.0;
                target_yaw_deg * (10.0 * s.powi(3) - 15.0 * s.powi(4) + 6.0 * s.powi(5))
            } else {
                target_yaw_deg
            };

            let is_shot_frame = i > 0 && phase == 90 && fired < 10;
            if is_shot_frame {
                fired += 1;
                hit += 1;
            }

            let mut f = make_frame(i as f64 * 2.0, yaw as f32, fired, hit, bot);
            f.lmb_pressed = is_shot_frame;
            frames.push(f);
        }

        let report = analyze_session(&frames, None);
        assert!(
            !report.is_beam_tracking_session,
            "离散点击会话不得误判为光束会话"
        );
        assert_eq!(report.shot_events.len(), 10);
        assert!(report.flick_kinetics.total_flicks_analyzed > 0);
        assert!(report.reaction_time_funnel_ms.total_ttfs_avg > 0.0);
        assert_eq!(report.session_meta.integrity_check.telemetry_shots_fired, 10);
        assert_eq!(report.session_meta.integrity_check.telemetry_shots_hit, 10);
    }

    /// 验证 Pasu 型动态点射（移动目标使 tracking_analysis.applicable == true，但武器单帧 +1 离散点射）：
    /// 绝不误判为光束会话，保持离散点击解算。
    #[test]
    fn test_pasu_dynamic_clicking_not_misclassified_as_beam() {
        let dist_cm = 1000.0_f64;
        let freq_hz = 0.25_f64;
        let omega = 2.0 * std::f64::consts::PI * freq_hz;
        let amp_deg = 12.0_f64;

        let total_frames = 2000_usize; // 4000ms @ 500Hz
        let mut frames = Vec::with_capacity(total_frames);
        let mut fired = 0u32;
        let mut hit = 0u32;

        for i in 0..total_frames {
            let t_ms = i as f64 * 2.0;
            let t_s = t_ms * 1e-3;

            let yaw_t_deg = amp_deg * (omega * t_s).sin();
            let yaw_t_rad = yaw_t_deg.to_radians();
            let yaw_t_dot_rad_s = (amp_deg * omega * (omega * t_s).cos()).to_radians();

            let pos = [
                (dist_cm * yaw_t_rad.cos()) as f32,
                (dist_cm * yaw_t_rad.sin()) as f32,
                0.0,
            ];
            let vel = [
                (-dist_cm * yaw_t_rad.sin() * yaw_t_dot_rad_s) as f32,
                (dist_cm * yaw_t_rad.cos() * yaw_t_dot_rad_s) as f32,
                0.0,
            ];

            // 玩家持续微追并在每 150 帧（300ms）单帧 +1 点射一次，共 13 发
            let yaw_p_deg = yaw_t_deg - 0.5;
            let is_shot_frame = i > 0 && i % 150 == 0 && fired < 12;
            if is_shot_frame {
                fired += 1;
                hit += 1;
            }

            let mut f = make_frame(t_ms, yaw_p_deg as f32, fired, hit, BotSnapshot::default());
            f.lmb_pressed = is_shot_frame;
            f.bots[0] = BotSnapshot {
                actor_id: 9001,
                pos,
                vel,
                radius: 30.0,
                half_height: 30.0,
                collider_kind: 0,
                health: 100.0,
                max_health: 100.0,
            };
            frames.push(f);
        }

        let report = analyze_session(&frames, None);
        assert!(
            report.tracking_analysis.applicable,
            "Pasu 移动目标应满足 tracking_analysis.applicable == true"
        );
        assert!(
            !report.is_beam_tracking_session,
            "Pasu 动态点射虽移动目标 applicable=true，但计数器单帧 +1，严禁误判为光束会话"
        );
        assert_eq!(report.shot_events.len(), 12);
        assert!(report.flick_kinetics.total_flicks_analyzed > 0);
    }

    /// 验证旧版 JSON 报告（不含新增 `is_beam_tracking_session` 与开局补偿字段）仍能向后兼容反序列化，
    /// 缺省值为 false / 0。
    #[test]
    fn test_legacy_report_json_deserializes_without_new_fields() {
        let report = AiCoachSessionReport::default();
        let mut val = serde_json::to_value(&report).expect("默认报告应可序列化为 JSON Value");
        let obj = val.as_object_mut().expect("顶层 JSON 必须为 Object");
        assert!(
            obj.remove("is_beam_tracking_session").is_some(),
            "新报告应包含 is_beam_tracking_session 字段"
        );
        let tracking = obj.get_mut("tracking_analysis").unwrap().as_object_mut().unwrap();
        for key in ["exits_by_position", "cross_track_observed_sec", "directional_reacquisition_count"] {
            tracking.remove(key);
        }
        let ic = obj
            .get_mut("session_meta")
            .and_then(|m| m.get_mut("integrity_check"))
            .and_then(|c| c.as_object_mut())
            .expect("integrity_check 必须为 Object");
        assert!(
            ic.remove("opening_baseline_compensated_fired").is_some(),
            "新报告应包含 opening_baseline_compensated_fired 字段"
        );
        assert!(
            ic.remove("opening_baseline_compensated_hit").is_some(),
            "新报告应包含 opening_baseline_compensated_hit 字段"
        );

        let legacy_json = serde_json::to_string(&val).expect("移除新字段后应可序列化");
        let decoded: AiCoachSessionReport =
            serde_json::from_str(&legacy_json).expect("缺少新字段的旧 JSON 必须能成功反序列化");
        assert!(!decoded.tracking_analysis.exits_by_position);
        assert_eq!(decoded.tracking_analysis.cross_track_observed_sec, 0.0);
        assert_eq!(decoded.tracking_analysis.directional_reacquisition_count, 0);
        assert!(
            !decoded.is_beam_tracking_session,
            "旧 JSON 缺省反序列化 is_beam_tracking_session 应为 false"
        );
        assert_eq!(
            decoded
                .session_meta
                .integrity_check
                .opening_baseline_compensated_fired,
            0
        );
        assert_eq!(
            decoded
                .session_meta
                .integrity_check
                .opening_baseline_compensated_hit,
            0
        );
    }

    /// 验证开局挂载盲窗基线补偿：首帧计数器即为 250 发（盲窗内已开火）、官方 550 发，
    /// 遥测 span 仅 300 发时，补偿后 `telemetry_shots_fired` 与官方完全一致，且补偿量可从
    /// `integrity_check.opening_baseline_compensated_fired/hit` 取证。
    #[test]
    fn test_opening_baseline_compensation_recovers_blind_window_shots() {
        // 301 帧 @500Hz：每 10 帧 +10 发 / +6 命中，共 30 批 => span 300 发 / 180 命中
        let frames = make_beam_frames(301, 10, 250, 100, 10, 6);
        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            scenario_name: "SmoothBot Viscose".to_string(),
            scenario_hash: "smoothbot".to_string(),
            timestamp_utc: "2026-11-23T12:00:00Z".to_string(),
            duration_sec: 0.6,
            official_shots_fired: 550,
            official_shots_hit: 280,
            official_kills: 0,
            official_score: 2800.0,
            ..Default::default()
        };

        let report = analyze_session(&frames, Some(&perf));
        assert!(report.is_beam_tracking_session);
        assert_eq!(
            report
                .session_meta
                .integrity_check
                .opening_baseline_compensated_fired,
            250,
            "首帧基线 250 发应作为开局盲窗补偿量暴露"
        );
        assert_eq!(
            report
                .session_meta
                .integrity_check
                .opening_baseline_compensated_hit,
            100
        );
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_fired, 550,
            "补偿后遥测开火数应等于官方 550 发"
        );
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_hit, 280,
            "补偿后遥测命中数应等于官方 280 发"
        );
        // P0-1：250 发开局补偿（<= 350 发且 <= official/7 的兜底上界）属于正常的武器挂载盲窗，
        // 补偿后与官方 100% 对账即视为完整有效局，不得再被 Rating / 聚合 / SensLab 拉黑。
        assert!(
            !report.session_meta.integrity_check.incomplete_frame_data,
            "正常开局盲窗补偿后的光束局应判定为逐帧数据完整"
        );
    }

    /// 验证快速重开残留不误补：帧窗内计数器出现大幅回落（上一回合残留 900 发 -> 本回合 0 发），
    /// 首帧基线属于上一回合，严禁计入本局 span。
    #[test]
    fn test_opening_baseline_rejected_on_counter_reset() {
        let bot = BotSnapshot {
            actor_id: 5001,
            pos: [1000.0, 0.0, 0.0],
            vel: [0.0, 300.0, 0.0],
            radius: 40.0,
            half_height: 40.0,
            collider_kind: 0,
            health: 100.0,
            max_health: 100.0,
        };

        // 前 100 帧为上一回合残留（计数器 900/300），第 100 帧起本回合重新从 0 计数，
        // 之后每 10 帧批量 +10 发 / +6 命中（第 110–590 帧共 49 批 => span 490 发 / 294 命中）
        let mut frames = Vec::with_capacity(600);
        let mut fired = 900u32;
        let mut hit = 300u32;
        for i in 0..600 {
            if i >= 100 {
                if i == 100 {
                    fired = 0;
                    hit = 0;
                } else if (i - 100) % 10 == 0 {
                    fired += 10;
                    hit += 6;
                }
            }
            frames.push(make_frame(i as f64 * 2.0, 0.0, fired, hit, bot));
        }

        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            scenario_name: "SmoothBot Fast Restart".to_string(),
            scenario_hash: "restart".to_string(),
            timestamp_utc: "2026-11-23T12:00:00Z".to_string(),
            duration_sec: 1.2,
            official_shots_fired: 490,
            official_shots_hit: 294,
            official_kills: 0,
            official_score: 2940.0,
            ..Default::default()
        };

        let report = analyze_session(&frames, Some(&perf));
        assert!(
            report.is_beam_tracking_session,
            "本回合批量写入特征仍应识别为光束会话"
        );
        assert_eq!(
            report
                .session_meta
                .integrity_check
                .opening_baseline_compensated_fired,
            0,
            "计数器回落说明帧窗跨越回合边界，不得补偿上一回合残留基线"
        );
        assert_eq!(
            report
                .session_meta
                .integrity_check
                .opening_baseline_compensated_hit,
            0
        );
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_fired, 490,
            "未被污染的增量 span 仍应与官方一致"
        );
    }

    /// 验证开局补偿以官方计数为硬上界：当官方开火计数小于「span + 首帧基线」时，
    /// 补偿量收缩为 `官方 − span`，保证补偿后遥测恰好等于官方、绝不超出。
    #[test]
    fn test_opening_baseline_capped_by_official_count() {
        let frames = make_beam_frames(301, 10, 250, 100, 10, 6);
        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            scenario_name: "SmoothBot Truncated".to_string(),
            scenario_hash: "truncated".to_string(),
            timestamp_utc: "2026-11-23T12:00:00Z".to_string(),
            duration_sec: 0.6,
            official_shots_fired: 400,
            official_shots_hit: 200,
            official_kills: 0,
            official_score: 2000.0,
            ..Default::default()
        };

        let report = analyze_session(&frames, Some(&perf));
        assert_eq!(
            report
                .session_meta
                .integrity_check
                .opening_baseline_compensated_fired,
            100,
            "官方 400 发、span 300 发 => 头部可补上限为 100 发，应小于首帧基线 250"
        );
        assert_eq!(
            report
                .session_meta
                .integrity_check
                .opening_baseline_compensated_hit,
            20,
            "命中同理：官方 200 发、命中 span 180 发 => 上限 20 发"
        );
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_fired, 400,
            "补偿后遥测应恰好等于官方 400 发，绝不超出"
        );
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_hit, 200
        );
    }

    /// 验证遥测 span 已达到官方计数（无头部缺口或已超计）时不补偿，避免把遥测推高到超过官方。
    #[test]
    fn test_opening_baseline_skipped_without_headroom() {
        let frames = make_beam_frames(301, 10, 250, 100, 10, 6);
        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            scenario_name: "SmoothBot Complete".to_string(),
            scenario_hash: "complete".to_string(),
            timestamp_utc: "2026-11-23T12:00:00Z".to_string(),
            duration_sec: 0.6,
            official_shots_fired: 300,
            official_shots_hit: 180,
            official_kills: 0,
            official_score: 1800.0,
            ..Default::default()
        };

        let report = analyze_session(&frames, Some(&perf));
        assert_eq!(
            report
                .session_meta
                .integrity_check
                .opening_baseline_compensated_fired,
            0,
            "官方计数与遥测 span 相等，无可补头部缺口"
        );
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_fired, 300
        );
    }

    /// 验证离散点击会话（非光束）即使首帧计数器非零也不做基线补偿，保持点击口径不变。
    #[test]
    fn test_opening_baseline_not_applied_to_clicking_session() {
        let bot = BotSnapshot {
            actor_id: 8101,
            pos: [1000.0, 0.0, 0.0],
            vel: [0.0, 0.0, 0.0],
            radius: 25.0,
            half_height: 25.0,
            collider_kind: 0,
            health: 100.0,
            max_health: 100.0,
        };

        // 首帧已累计 5 发（盲窗内点射），随后 10 次离散点击各 +1
        let mut frames = Vec::with_capacity(1100);
        let mut fired = 5u32;
        let mut hit = 5u32;
        for i in 0..1100 {
            let is_shot_frame = i > 0 && i % 100 == 90 && fired < 15;
            if is_shot_frame {
                fired += 1;
                hit += 1;
            }
            let mut f = make_frame(i as f64 * 2.0, 0.0, fired, hit, bot);
            f.lmb_pressed = is_shot_frame;
            frames.push(f);
        }

        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            scenario_name: "1wall6Targets TE".to_string(),
            scenario_hash: "click".to_string(),
            timestamp_utc: "2026-11-23T12:00:00Z".to_string(),
            duration_sec: 2.2,
            official_shots_fired: 15,
            official_shots_hit: 15,
            official_kills: 0,
            official_score: 0.0,
            ..Default::default()
        };

        let report = analyze_session(&frames, Some(&perf));
        assert!(!report.is_beam_tracking_session);
        assert_eq!(
            report
                .session_meta
                .integrity_check
                .opening_baseline_compensated_fired,
            0,
            "点击会话不做开局基线补偿，避免误补"
        );
        assert_eq!(
            report.session_meta.integrity_check.telemetry_shots_fired, 10,
            "点击会话 telemetry 仍按逐发事件计数（首帧基线不计入）"
        );
    }

    /// 验证当官方成绩已匹配且 `official_kills == 0`（如 0 击杀连续跟靶场景 `VT Controlsphere`）时：
    /// 即使帧序列中 Bot 坐标发生 >50cm 跳变触发启发式伪击杀，导出报告的
    /// `overall_summary.kills_total` 仍严格为 `0`，且 `avg_ttk_ms / median_ttk_ms / p90_ttk_ms` 强制归零。
    #[test]
    fn test_zero_official_kills_suppresses_heuristic_false_kills() {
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
            // 在第 20 帧与第 80 帧连续命中同一目标，并在第 80 帧及第 150 帧制造 >50cm 单帧坐标跳变，
            // 使启发式 detect_kills 产生伪击杀与非零 TTK 样本
            if i == 20 || i == 80 || i == 110 || i == 150 {
                fired += 1;
                hit += 1;
            }
            if (80..150).contains(&i) {
                bot.pos = [1000.0, 400.0, 0.0]; // 单帧位移 400cm (> 50cm)
            } else if i >= 150 {
                bot.pos = [1000.0, -400.0, 0.0]; // 再次单帧位移 800cm (> 50cm)
            }
            frames.push(make_frame(i as f64 * 2.0, 0.0, fired, hit, bot));
        }

        // 对照组：无官方 perf 时，启发式 detect_kills 会因 >50cm 跳变误检出伪击杀
        let unverified_report = analyze_session(&frames, None);
        assert!(
            unverified_report.overall_summary.kills_total > 0,
            "对照组在无官方 perf 时应触发启发式击杀"
        );

        // 实验组：官方 perf 已匹配且 official_kills == 0，必须压制启发式伪击杀并将 TTK 归零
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

        let report = analyze_session(&frames, Some(&perf));
        assert_eq!(
            report.overall_summary.kills_total, 0,
            "已匹配官方 0 击杀的跟靶局不得回退到启发式伪击杀数"
        );
        assert_eq!(
            report.overall_summary.avg_ttk_ms, 0.0,
            "0 击杀跟靶局 avg_ttk_ms 必须强制为 0.0"
        );
        assert_eq!(report.overall_summary.median_ttk_ms, 0.0);
        assert_eq!(report.overall_summary.p90_ttk_ms, 0.0);
    }

    /// 验证光束转火会话（`is_beam_tracking_session == true && !tracking_analysis.applicable`）
    /// 即使 `shot_events` 被整体抑制，仍会产出 2D 靶面停留密度网格供 Tab 1 展示。
    #[test]
    fn test_beam_switching_generates_density_grid_even_without_tracking_applicable() {
        let mut frames = Vec::with_capacity(80);
        let mut fired = 0u32;
        let mut hit = 0u32;
        for i in 0..80 {
            if i >= 10 && i % 5 == 0 {
                fired += 1;
                hit += 1;
            }
            // 静止目标，因此 tracking_analysis.applicable == false
            let bot = BotSnapshot {
                actor_id: 7777,
                pos: [1000.0, 0.0, 0.0],
                vel: [0.0, 0.0, 0.0],
                radius: 40.0,
                half_height: 40.0,
                collider_kind: 0,
                health: 100.0,
                max_health: 100.0,
            };
            let mut f = make_frame(i as f64 * 2.0, 0.0, fired, hit, bot);
            f.lmb_pressed = i >= 10;
            // 触发高频连续光束签名（>= 30 次增量，中位间隔 10ms <= 25ms）
            if i >= 10 {
                fired += 1;
                hit += 1;
                f.shots_fired_total = fired;
                f.shots_hit_total = hit;
            }
            frames.push(f);
        }

        let report = analyze_session(&frames, None);
        assert!(report.is_beam_tracking_session);
        assert!(!report.tracking_analysis.applicable);
        assert!(report.shot_events.is_empty());
        let grid = report
            .accuracy_heatmap
            .tracking_density_grid
            .as_ref()
            .expect("光束转火会话也应产出 tracking_density_grid");
        assert_eq!(grid.grid_size, 24);
        assert!(grid.in_bounds_samples > 0);
        assert_eq!(grid.cells.iter().sum::<u32>(), grid.in_bounds_samples);
    }

    /// 验证旧存档已标注胶囊体（`kind == 1`）但纵横比 `< 1.0`、且帧切片无法回溯主目标时，
    /// 兜底逻辑将其原地自愈为 `1.0 + aspect`（还原 `CylBody` 总半高比例）。
    #[test]
    fn test_capsule_geometry_fallback_heals_in_place_without_frames() {
        let mut heatmap = AccuracyHeatmap {
            primary_collider_kind: 1,
            primary_target_aspect: 0.62,
            ..Default::default()
        };

        // 空帧切片：`infer_primary_geometry_from_frames` 返回 None
        apply_geometry_fallback(&mut heatmap, &[]);

        assert_eq!(heatmap.primary_collider_kind, 1);
        assert!(
            (heatmap.primary_target_aspect - 1.62).abs() < 1e-6,
            "胶囊体纵横比应自愈为 1.0 + 0.62，实际 {}",
            heatmap.primary_target_aspect
        );
    }

    /// 球体（`kind == 0`）与盒体（`kind == 2`）不得被原地自愈改写。
    #[test]
    fn test_geometry_fallback_keeps_sphere_and_box_unmodified() {
        let mut sphere = AccuracyHeatmap {
            primary_collider_kind: 0,
            primary_target_aspect: 0.0,
            ..Default::default()
        };
        apply_geometry_fallback(&mut sphere, &[]);
        assert_eq!(sphere.primary_collider_kind, 0);
        assert_eq!(sphere.primary_target_aspect, 0.0);

        let mut box_hm = AccuracyHeatmap {
            primary_collider_kind: 2,
            primary_target_aspect: 1.0,
            ..Default::default()
        };
        apply_geometry_fallback(&mut box_hm, &[]);
        assert_eq!(box_hm.primary_collider_kind, 2);
        assert_eq!(box_hm.primary_target_aspect, 1.0);
    }

    #[test]
    fn test_long_budget_without_csv_uses_telemetry_duration_when_counts_match() {
        let bot = BotSnapshot {
            actor_id: 1,
            pos: [1000.0, 0.0, 0.0],
            radius: 30.0,
            half_height: 30.0,
            health: 100.0,
            max_health: 100.0,
            ..Default::default()
        };
        // 构造 67 秒光束对局（每 20ms 一帧，每帧 +1 发，共 3350 发）
        let mut frames = Vec::with_capacity(3351);
        for i in 0..=3350u32 {
            frames.push(make_frame(i as f64 * 20.0, 0.0, i, i / 2, bot));
        }
        let perf = OfficialPerfSummary {
            perf_file_matched: true,
            scenario_name: "Air Pure Easier No UFO".to_string(),
            scenario_hash: "air_pure".to_string(),
            timestamp_utc: "2026-12-06T12:00:00Z".to_string(),
            duration_sec: 1000.0,
            csv_wall_duration_sec: 0.0,
            csv_fight_time_sec: 0.0,
            official_shots_fired: 3350,
            official_shots_hit: 1675,
            official_kills: 4,
            official_score: 900.0,
            ..Default::default()
        };
        let report = analyze_session(&frames, Some(&perf));
        assert!(
            !report.session_meta.integrity_check.incomplete_frame_data,
            "计数对账的 1000s 长预算局不应误判 incomplete_frame_data"
        );
        assert!((report.session_meta.duration_sec - 67.0).abs() < 0.2);
        assert!((report.session_meta.scenario_budget_sec - 1000.0).abs() < 1e-3);
    }

    #[test]
    fn test_sanitize_report_non_finite_clears_nan_and_inf() {
        let mut report = AiCoachSessionReport::default();
        report.overall_summary.accuracy_pct = f32::NAN;
        report.tracking_analysis.steady_state_rmse_deg = f32::INFINITY;
        report.session_meta.duration_sec = f64::NEG_INFINITY;
        report.session_meta.sensitivity = Some(crate::types::SensitivityMeta {
            empirical_cm_per_360: f32::NAN,
            empirical_yaw_r2: f32::INFINITY,
            horizontal_sens: f32::NEG_INFINITY,
            ..Default::default()
        });
        sanitize_report_non_finite(&mut report);
        assert_eq!(report.overall_summary.accuracy_pct, 0.0);
        assert_eq!(report.tracking_analysis.steady_state_rmse_deg, 0.0);
        assert_eq!(report.session_meta.duration_sec, 0.0);
        let sens = report.session_meta.sensitivity.unwrap();
        assert_eq!(sens.empirical_cm_per_360, 0.0);
        assert_eq!(sens.empirical_yaw_r2, 0.0);
        assert_eq!(sens.horizontal_sens, 0.0);
    }

    #[test]
    fn test_compute_counter_spans_ignores_invalid_and_recovered_jitter_and_detects_exact_2x_beam() {
        let bot = BotSnapshot {
            actor_id: 1,
            pos: [1000.0, 0.0, 0.0],
            radius: 30.0,
            half_height: 30.0,
            health: 100.0,
            max_health: 100.0,
            ..Default::default()
        };
        // 构造连续 +2 批写（每 32ms 一次，共 32 次增量，span == 64 == 2 * events）
        // 并在中间插入一帧已恢复的 0 值抖动，验证 span 不被双倍叠加且仍判为光束
        let mut frames = Vec::new();
        for i in 0..33u32 {
            frames.push(make_frame(i as f64 * 32.0, 0.0, i * 2, i, bot));
        }
        let mut glitch = make_frame(176.0, 0.0, 0, 0, bot);
        glitch.weapon_counter_valid = false;
        frames.insert(6, glitch);
        let (f_span, h_span) = compute_counter_spans(&frames);
        assert_eq!(f_span, 64);
        assert_eq!(h_span, 32);
        assert!(detect_fire_mode(&frames, f_span, 32) == FireMode::Beam);
    }

    #[test]
    fn test_slow_timescale_regular_beam_detected_and_irregular_fast_click_rejected() {
        let bot = BotSnapshot {
            actor_id: 1,
            pos: [1000.0, 0.0, 0.0],
            radius: 30.0,
            half_height: 30.0,
            health: 100.0,
            max_health: 100.0,
            ..Default::default()
        };

        // 1) 模拟 75% 慢放 LG：每 62ms 稳定 +1，共 60 发
        let mut beam_frames = Vec::new();
        let mut fired = 0u32;
        let mut hit = 0u32;
        for step in 0..=1860u32 {
            let t_ms = step as f64 * 2.0;
            if step > 0 && step % 31 == 0 && fired < 60 {
                fired += 1;
                if fired.is_multiple_of(2) {
                    hit += 1;
                }
            }
            beam_frames.push(make_frame(t_ms, 0.0, fired, hit, bot));
        }
        let report = analyze_session(&beam_frames, None);
        assert!(report.is_beam_tracking_session, "62ms 定频自动 LG 应判为光束会话");
        assert!(report.shot_events.is_empty(), "光束会话不应产出伪离散甩枪事件");

        // 2) 模拟高速不规则离散点击：40 发，中位 ~85ms，但间隔在 40ms–146ms 波动
        let mut click_frames = Vec::new();
        let mut t = 0.0;
        let mut f_cnt = 0u32;
        click_frames.push(make_frame(0.0, 0.0, 0, 0, bot));
        let pattern_ms = [40.0, 146.0, 52.0, 128.0, 86.0];
        for i in 0..40 {
            t += pattern_ms[i % pattern_ms.len()];
            f_cnt += 1;
            click_frames.push(make_frame(t, 0.0, f_cnt, f_cnt, bot));
        }
        assert!(
            detect_fire_mode(&click_frames, f_cnt, f_cnt) != FireMode::Beam,
            "不规则高速离散点击不得误判为光束会话"
        );

        // 3) 模拟 100ms（10 cps）定频高速离散点击：中位 100ms > 75ms 上限，不得误判为光束
        let mut fixed_100ms_clicks = Vec::new();
        for i in 0..=40u32 {
            fixed_100ms_clicks.push(make_frame(i as f64 * 100.0, 0.0, i, i, bot));
        }
        assert!(
            detect_fire_mode(&fixed_100ms_clicks, 40, 40) != FireMode::Beam,
            "100ms 定频高速离散点击不得误判为光束会话"
        );
    }
}
