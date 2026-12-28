//! F1 2022–2025 广播风计分卡与全局同步揭晓状态机（`src/gui/f1_reveal.rs`）。
//!
//! 职责边界：
//! - 纯数学时间轴、安全钳制、宽度插值、颜色混合与触发条件控制器（`Off / FirstTime / PbOnly / Always`）；
//! - 左上角 F1 广播计分卡绘制函数 [`paint_f1_broadcast_card`]；
//! - 严格只服务于本地 GUI 渲染，绝不写入任何导出 JSON 或 AI 数据包。

#![allow(float_literal_f32_fallback)]

use std::collections::HashSet;

use eframe::egui::{
    self, Align2, Color32, FontId, Mesh, Pos2, Rect, Rounding, Sense, Stroke, Vec2,
};

use crate::gui::i18n::{tr, UiLang};
use crate::gui::official_history::RunId;
use crate::gui::score_sectors::Pace;
use crate::gui::settings::{F1RevealTrigger, F1SectorBarMode};
use crate::gui::theme::{palette, semibold_font};

// ============================================================================
// 精确色板（对齐 f1_kovaak_s.html 与交接文档 §3.1）
// ============================================================================

pub(crate) const F1_PURPLE: Color32 = Color32::from_rgb(192, 77, 255); // #C04DFF
pub(crate) const F1_GREEN: Color32 = Color32::from_rgb(30, 229, 100); // #1EE564
pub(crate) const F1_YELLOW: Color32 = Color32::from_rgb(255, 208, 38); // #FFD026
pub(crate) const F1_WHITE: Color32 = Color32::from_rgb(245, 247, 250); // #F5F7FA
pub(crate) const F1_MUTED: Color32 = Color32::from_rgb(124, 132, 148); // #7C8494
pub(crate) const F1_IDLE: Color32 = Color32::from_rgb(90, 98, 114); // #5A6272

pub(crate) const F1_PANEL_BG: Color32 = Color32::from_rgb(17, 20, 26); // #11141A
pub(crate) const F1_HEADER_BG: Color32 = Color32::from_rgb(245, 247, 250); // #F5F7FA
pub(crate) const F1_HEADER_FG: Color32 = Color32::from_rgb(16, 19, 25); // #101319
pub(crate) const F1_PILL_BG: Color32 = Color32::from_rgb(24, 27, 34); // #181B22
pub(crate) const F1_SECTOR_BG: Color32 = Color32::from_rgb(13, 16, 22); // #0D1016

const EXPAND_DUR: f32 = 0.18;
const SNAP_DUR: f32 = 0.14;
const FADE_BACK_DUR: f32 = 0.12;
const F1_MUTED_ROLL_DELTA: Color32 = Color32::from_rgb(175, 184, 200);
const F1_PB_LABEL_COLOR: Color32 = Color32::from_rgb(140, 149, 166);
const F1_PB_VAL_COLOR: Color32 = Color32::from_rgb(214, 220, 232);

/// 滚表进行中赛段进度条与状态徽章的主色（对齐 F1 电视转播计时塔的利落白光）。
#[inline]
pub(crate) fn rolling_bar_color() -> Color32 {
    F1_WHITE
}

// ============================================================================
// 缓动与颜色混合
// ============================================================================

#[inline]
fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

#[inline]
fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn lerp_f64(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

#[inline]
pub(crate) fn mix_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let k = clamp01(t);
    Color32::from_rgb(
        lerp_f32(a.r() as f32, b.r() as f32, k).round() as u8,
        lerp_f32(a.g() as f32, b.g() as f32, k).round() as u8,
        lerp_f32(a.b() as f32, b.b() as f32, k).round() as u8,
    )
}

/// 无回弹单调平滑缓动（柔和起步 + 顺滑停靠到赛段节点）。
#[inline]
pub(crate) fn roll_ease(p: f32) -> f32 {
    if p <= 0.0 {
        0.0
    } else if p >= 1.0 {
        1.0
    } else {
        let smooth = p * p * (3.0 - 2.0 * p);
        let out = 1.0 - (1.0 - p).powf(1.25);
        0.35 * smooth + 0.65 * out
    }
}

/// `cubic-bezier(0.22, 1.0, 0.36, 1.0)`（6 步牛顿迭代，对齐原型展开/收回手感）。
pub(crate) fn cubic_bezier_ease_out(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let p1x = 0.22_f32;
    let p1y = 1.0_f32;
    let p2x = 0.36_f32;
    let p2y = 1.0_f32;
    let mut t = x;
    for _ in 0..6 {
        let inv = 1.0 - t;
        let bx = 3.0 * inv * inv * t * p1x + 3.0 * inv * t * t * p2x + t * t * t;
        let dbx = 3.0 * inv * inv * p1x + 6.0 * inv * t * (p2x - p1x) + 3.0 * t * t * (1.0 - p2x);
        if dbx.abs() < 1e-6 {
            break;
        }
        t = (t - (bx - x) / dbx).clamp(0.0, 1.0);
    }
    let inv = 1.0 - t;
    3.0 * inv * inv * t * p1y + 3.0 * inv * t * t * p2y + t * t * t
}

// ============================================================================
// 数据模型与时间轴
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum F1Verdict {
    Purple,
    Green,
    Yellow,
    #[default]
    Muted,
}

impl F1Verdict {
    pub(crate) fn color(self) -> Color32 {
        match self {
            Self::Purple => F1_PURPLE,
            Self::Green => F1_GREEN,
            Self::Yellow => F1_YELLOW,
            Self::Muted => F1_MUTED,
        }
    }

    pub(crate) fn from_sector(observed: bool, is_pb: bool, pace: Option<Pace>) -> Self {
        if !observed {
            return Self::Muted;
        }
        if is_pb {
            return Self::Purple;
        }
        match pace {
            Some(Pace::Above) => Self::Purple,
            Some(Pace::Near) => Self::Green,
            Some(Pace::Below) => Self::Yellow,
            None => Self::Muted,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum F1RevealPhase {
    RollS1,
    HoldS1,
    RollS2,
    HoldS2,
    RollS3,
    HoldS3,
    SettledS3Shrink,
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct F1Timeline {
    pub safe_roll: f32,
    pub safe_hold: f32,
    pub effective_shrink: f32,
    pub fade_back: f32,
    pub expand_dur: f32,
    pub s3_shrink_dur: f32,
    pub s1_roll_start: f32,
    pub s1_hold_start: f32,
    pub s2_roll_start: f32,
    pub s2_hold_start: f32,
    pub s3_roll_start: f32,
    pub s3_hold_start: f32,
    pub settle_start: f32,
    pub total_done: f32,
}

impl F1Timeline {
    pub(crate) fn new(roll_secs: f32, hold_secs: f32, mode: F1SectorBarMode) -> Self {
        let safe_roll = if roll_secs.is_finite() {
            roll_secs.max(0.05)
        } else {
            0.20
        };
        let safe_hold = if hold_secs.is_finite() {
            hold_secs.max(0.25)
        } else {
            0.55
        };
        let effective_shrink = EXPAND_DUR.min(safe_roll);
        let fade_back = FADE_BACK_DUR.min(safe_roll * 0.85);
        let expand_dur = EXPAND_DUR.min(safe_hold);
        let s3_shrink_dur = match mode {
            F1SectorBarMode::Expand => EXPAND_DUR,
            F1SectorBarMode::FixedEqual => 0.0,
        };
        let s1_roll_start = 0.0;
        let s1_hold_start = safe_roll;
        let s2_roll_start = s1_hold_start + safe_hold;
        let s2_hold_start = s2_roll_start + safe_roll;
        let s3_roll_start = s2_hold_start + safe_hold;
        let s3_hold_start = s3_roll_start + safe_roll;
        let settle_start = s3_hold_start + safe_hold;
        let total_done = settle_start + s3_shrink_dur;
        Self {
            safe_roll,
            safe_hold,
            effective_shrink,
            fade_back,
            expand_dur,
            s3_shrink_dur,
            s1_roll_start,
            s1_hold_start,
            s2_roll_start,
            s2_hold_start,
            s3_roll_start,
            s3_hold_start,
            settle_start,
            total_done,
        }
    }

    #[inline]
    fn shrink_dur(&self, idx: usize) -> f32 {
        if idx < 2 {
            self.effective_shrink
        } else {
            self.s3_shrink_dur
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct F1RevealInputs {
    pub duration_sec: f64,
    pub sector_ends_sec: [f64; 3],
    pub sector_cum_scores: [Option<f64>; 3],
    pub pb_cum_scores: [Option<f64>; 3],
    pub verdicts: [F1Verdict; 3],
}

impl F1RevealInputs {
    pub(crate) fn fallback(final_score: Option<f64>, duration_sec: Option<f64>, pb_score: Option<f64>, verdicts: [F1Verdict; 3]) -> Self {
        let d = duration_sec.filter(|v| v.is_finite() && *v > 0.0).unwrap_or(60.0);
        let score = final_score.filter(|v| v.is_finite());
        Self {
            duration_sec: d,
            sector_ends_sec: [d / 3.0, d * 2.0 / 3.0, d],
            sector_cum_scores: [None, None, score],
            pb_cum_scores: [None, None, pb_score.filter(|v| v.is_finite())],
            verdicts,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum F1SectorStage {
    Unstarted,
    Rolling { progress: f32 },
    Settled { snap: f32 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct F1SectorCellState {
    pub width_frac: f32,
    pub expand_factor: f32,
    pub fill_frac: f32,
    pub color: Color32,
    pub stage: F1SectorStage,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct F1RevealFrame {
    pub phase: F1RevealPhase,
    pub finished: bool,
    pub final_locked: bool,
    pub elapsed: f32,
    pub total_done: f32,
    pub t: f64,
    pub current_score: Option<f64>,
    pub current_delta: Option<f64>,
    pub score_color: Color32,
    pub delta_color: Color32,
    pub theory_bar_color: Color32,
    pub sweep_opacity: f32,
    pub sweep_color: Color32,
    pub sweep_x_frac: f32,
    pub sectors: [F1SectorCellState; 3],
}

// ============================================================================
// 状态机时钟与触发条件控制器
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct F1RevealClock {
    pub elapsed: f32,
    pub settled: bool,
}

impl Default for F1RevealClock {
    fn default() -> Self {
        Self {
            elapsed: 0.0,
            settled: true,
        }
    }
}

impl F1RevealClock {
    pub(crate) fn reset(&mut self) {
        self.elapsed = 0.0;
        self.settled = false;
    }

    pub(crate) fn snap_finished(&mut self) {
        self.settled = true;
    }

    /// 推进时钟（钳制 `dt ∈ [0.0, 0.05]`），仍在播放时返回 `true`。
    pub(crate) fn advance(&mut self, dt: f32, tl: &F1Timeline) -> bool {
        if self.settled {
            return false;
        }
        let step = if dt.is_finite() {
            dt.clamp(0.0, 0.05)
        } else {
            0.0
        };
        self.elapsed = (self.elapsed + step).min(tl.total_done);
        if self.elapsed >= tl.total_done {
            self.settled = true;
        }
        !self.settled
    }

    pub(crate) fn sample(
        &self,
        inputs: &F1RevealInputs,
        tl: &F1Timeline,
        mode: F1SectorBarMode,
    ) -> F1RevealFrame {
        let e = if self.settled {
            tl.total_done
        } else {
            self.elapsed.clamp(0.0, tl.total_done)
        };
        let d = if inputs.duration_sec.is_finite() && inputs.duration_sec > 0.0 {
            inputs.duration_sec
        } else {
            60.0
        };
        let s_ends = inputs.sector_ends_sec;
        let s_scores = inputs.sector_cum_scores;
        // Both endpoints must be observed. Never distribute a settlement total over time.
        let deltas: [Option<f64>; 3] = std::array::from_fn(|i|
            s_scores[i].zip(inputs.pb_cum_scores[i]).map(|(s, pb)| s - pb));
        let roll = |a: Option<f64>, b: Option<f64>, p: f32|
            a.zip(b).map(|(x, y)| lerp_f64(x, y, f64::from(p)));
        let verdicts = inputs.verdicts;

        let hold_starts = [tl.s1_hold_start, tl.s2_hold_start, tl.s3_hold_start];
        let roll_starts = [tl.s1_roll_start, tl.s2_roll_start, tl.s3_roll_start];
        let shrink_starts = [tl.s2_roll_start, tl.s3_roll_start, tl.settle_start];

        let widths = compute_card_widths(e, tl, mode);

        let mut sweep_opacity = 0.0_f32;
        let mut sweep_color = F1_GREEN;
        let mut sweep_x_frac = -0.35_f32;
        let mut apply_sweep = |lt: f32, col: Color32| {
            let dur = (tl.safe_hold * 0.85).clamp(0.24, 0.46);
            if lt < 0.0 || lt > dur {
                sweep_opacity = 0.0;
                return;
            }
            let p = lt / dur;
            sweep_color = col;
            sweep_opacity = 0.115 * clamp01(p / 0.18) * clamp01((1.0 - p) / 0.55);
            sweep_x_frac = lerp_f32(-0.35, 0.35, cubic_bezier_ease_out(p));
        };

        let (phase, t, score, delta, score_color, delta_color, theory_bar_color, final_locked) =
            if e < tl.s1_hold_start {
                let p = clamp01(e / tl.safe_roll);
                let eased = roll_ease(p);
                let cur_t = lerp_f64(0.0, s_ends[0], eased as f64);
                let cur_s = roll(Some(0.0), s_scores[0], eased);
                let cur_d = roll(Some(0.0), deltas[0], eased).filter(|_| p > 0.08);
                (
                    F1RevealPhase::RollS1,
                    cur_t,
                    cur_s,
                    cur_d,
                    F1_WHITE,
                    palette::tint(Color32::from_rgb(214, 220, 232), 140),
                    F1_WHITE,
                    false,
                )
            } else if e < tl.s2_roll_start {
                let lt = e - tl.s1_hold_start;
                let vc = verdicts[0].color();
                let snap = cubic_bezier_ease_out(clamp01(lt / SNAP_DUR));
                let sc = mix_color(F1_WHITE, vc, snap);
                let dc = mix_color(F1_MUTED, vc, snap);
                apply_sweep(lt, vc);
                (
                    F1RevealPhase::HoldS1,
                    s_ends[0],
                    s_scores[0],
                    deltas[0],
                    sc,
                    dc,
                    sc,
                    false,
                )
            } else if e < tl.s2_hold_start {
                let lt = e - tl.s2_roll_start;
                let p = clamp01(lt / tl.safe_roll);
                let eased = roll_ease(p);
                let prev_c = verdicts[0].color();
                let fb = clamp01(lt / tl.fade_back);
                let cur_t = lerp_f64(s_ends[0], s_ends[1], eased as f64);
                let cur_s = roll(s_scores[0], s_scores[1], eased);
                let cur_d = roll(deltas[0], deltas[1], eased);
                (
                    F1RevealPhase::RollS2,
                    cur_t,
                    cur_s,
                    cur_d,
                    mix_color(prev_c, F1_WHITE, fb),
                    mix_color(prev_c, F1_MUTED_ROLL_DELTA, fb),
                    F1_WHITE,
                    false,
                )
            } else if e < tl.s3_roll_start {
                let lt = e - tl.s2_hold_start;
                let vc = verdicts[1].color();
                let snap = cubic_bezier_ease_out(clamp01(lt / SNAP_DUR));
                let sc = mix_color(F1_WHITE, vc, snap);
                let dc = mix_color(F1_MUTED, vc, snap);
                apply_sweep(lt, vc);
                (
                    F1RevealPhase::HoldS2,
                    s_ends[1],
                    s_scores[1],
                    deltas[1],
                    sc,
                    dc,
                    sc,
                    false,
                )
            } else if e < tl.s3_hold_start {
                let lt = e - tl.s3_roll_start;
                let p = clamp01(lt / tl.safe_roll);
                let eased = roll_ease(p);
                let prev_c = verdicts[1].color();
                let fb = clamp01(lt / tl.fade_back);
                let cur_t = lerp_f64(s_ends[1], s_ends[2], eased as f64);
                let cur_s = roll(s_scores[1], s_scores[2], eased);
                let cur_d = roll(deltas[1], deltas[2], eased);
                (
                    F1RevealPhase::RollS3,
                    cur_t,
                    cur_s,
                    cur_d,
                    mix_color(prev_c, F1_WHITE, fb),
                    mix_color(prev_c, F1_MUTED_ROLL_DELTA, fb),
                    F1_WHITE,
                    false,
                )
            } else if e < tl.settle_start {
                let lt = e - tl.s3_hold_start;
                let vc = verdicts[2].color();
                let snap = cubic_bezier_ease_out(clamp01(lt / SNAP_DUR));
                let sc = mix_color(F1_WHITE, vc, snap);
                let dc = mix_color(F1_MUTED, vc, snap);
                apply_sweep(lt, vc);
                (
                    F1RevealPhase::HoldS3,
                    d,
                    s_scores[2],
                    deltas[2],
                    sc,
                    dc,
                    sc,
                    false,
                )
            } else {
                let vc = verdicts[2].color();
                let ph = if !self.settled && e < tl.total_done {
                    F1RevealPhase::SettledS3Shrink
                } else {
                    F1RevealPhase::Finished
                };
                (
                    ph,
                    d,
                    s_scores[2],
                    deltas[2],
                    if verdicts[2] == F1Verdict::Muted {
                        F1_WHITE
                    } else {
                        vc
                    },
                    vc,
                    if verdicts[2] == F1Verdict::Muted {
                        palette::accent()
                    } else {
                        vc
                    },
                    true,
                )
            };

        let sectors = std::array::from_fn(|i| {
            let hs = hold_starts[i];
            let ss = shrink_starts[i];
            let rs = roll_starts[i];
            let shrink_dur = tl.shrink_dur(i);
            let expand_factor = if self.settled {
                0.0
            } else if e >= hs && e < ss {
                cubic_bezier_ease_out(clamp01((e - hs) / tl.expand_dur))
            } else if shrink_dur > 0.0 && e >= ss && e < ss + shrink_dur {
                1.0 - cubic_bezier_ease_out(clamp01((e - ss) / shrink_dur))
            } else {
                0.0
            };

            let (stage, fill_frac, color) = if self.settled || e >= hs {
                let snap = if self.settled {
                    1.0
                } else {
                    clamp01((e - hs) / SNAP_DUR)
                };
                (
                    F1SectorStage::Settled { snap },
                    1.0,
                    mix_color(rolling_bar_color(), verdicts[i].color(), cubic_bezier_ease_out(snap)),
                )
            } else if e >= rs {
                let p = roll_ease(clamp01((e - rs) / tl.safe_roll));
                (F1SectorStage::Rolling { progress: p }, p, rolling_bar_color())
            } else {
                (F1SectorStage::Unstarted, 0.0, F1_IDLE)
            };

            F1SectorCellState {
                width_frac: widths[i],
                expand_factor,
                fill_frac,
                color,
                stage,
            }
        });

        let finished = self.settled || phase == F1RevealPhase::Finished;
        F1RevealFrame {
            phase,
            finished,
            final_locked,
            elapsed: e,
            total_done: tl.total_done,
            t,
            current_score: score,
            current_delta: delta,
            score_color,
            delta_color,
            theory_bar_color,
            sweep_opacity,
            sweep_color,
            sweep_x_frac,
            sectors,
        }
    }
}

fn compute_card_widths(e: f32, tl: &F1Timeline, mode: F1SectorBarMode) -> [f32; 3] {
    let rest = [1.0 / 3.0, 1.0 / 3.0, 1.0 / 3.0];
    if mode == F1SectorBarMode::FixedEqual || e >= tl.total_done {
        return rest;
    }
    let expanded = [
        [0.50_f32, 0.25, 0.25],
        [0.25, 0.50, 0.25],
        [0.25, 0.25, 0.50],
    ];
    let hold_starts = [tl.s1_hold_start, tl.s2_hold_start, tl.s3_hold_start];
    let shrink_starts = [tl.s2_roll_start, tl.s3_roll_start, tl.settle_start];

    for i in 0..3 {
        let hs = hold_starts[i];
        let ss = shrink_starts[i];
        let shrink_dur = tl.shrink_dur(i);
        if e >= hs && e < ss {
            let p = cubic_bezier_ease_out(clamp01((e - hs) / tl.expand_dur));
            let w0 = lerp_f32(rest[0], expanded[i][0], p);
            let w1 = lerp_f32(rest[1], expanded[i][1], p);
            return [w0, w1, (1.0 - w0 - w1).max(0.0)];
        }
        if shrink_dur > 0.0 && e >= ss && e < ss + shrink_dur {
            let p = cubic_bezier_ease_out(clamp01((e - ss) / shrink_dur));
            let w0 = lerp_f32(expanded[i][0], rest[0], p);
            let w1 = lerp_f32(expanded[i][1], rest[1], p);
            return [w0, w1, (1.0 - w0 - w1).max(0.0)];
        }
    }
    rest
}

/// 负责根据设置中的触发条件（`Off / FirstTime / PbOnly / Always`）管理揭晓时机。
#[derive(Debug, Clone, Default)]
pub(crate) struct F1RevealController {
    pub clock: F1RevealClock,
    active_run: Option<RunId>,
    revealed_runs: HashSet<RunId>,
    pending_pb_check: Option<RunId>,
    pending_review: Option<RunId>,
    rank_cache: Option<(RunId, u64, (usize, usize))>,
    manual_replay: bool,
}

impl F1RevealController {
    pub(crate) fn invalidate_rank(&mut self) {
        self.rank_cache = None;
    }

    /// The numeric rank is an all-date, same-scenario display (not a prior PB).
    /// Re-scan only for a new selection, changed score, or rebuilt history.
    pub(crate) fn scenario_rank<'a>(
        &mut self,
        row: &crate::gui::official_history::HistoryRunRow,
        score: f64,
        rows: impl IntoIterator<Item = &'a crate::gui::official_history::HistoryRunRow>,
    ) -> Option<(usize, usize)> {
        if row.evidence.had_pause || row.is_empty_run || row.is_synthetic || !score.is_finite() || !row.score.is_finite() {
            return None;
        }
        if let Some((id, key, rank)) = &self.rank_cache {
            if id == &row.id && *key == score.to_bits() { return Some(*rank); }
        }
        let mut total = 0;
        let mut higher = 0;
        for other in rows.into_iter().filter(|r| r.scenario_key == row.scenario_key
            && !r.evidence.had_pause && !r.is_empty_run && !r.is_synthetic && r.score.is_finite())
        {
            total += 1;
            higher += usize::from(f64::from(other.score) > score + 1e-4);
        }
        if total == 0 { return None; }
        let rank = (higher + 1, total);
        self.rank_cache = Some((row.id.clone(), score.to_bits(), rank));
        Some(rank)
    }

    pub(crate) fn snap_finished(&mut self) {
        self.manual_replay = false;
        self.pending_pb_check = None;
        self.pending_review = None;
        self.clock.snap_finished();
    }

    pub(crate) fn replay(&mut self) {
        self.manual_replay = true;
        self.pending_pb_check = None;
        self.pending_review = None;
        self.clock.reset();
    }

    pub(crate) fn sync_run(
        &mut self,
        run_id: Option<&RunId>,
        trigger: F1RevealTrigger,
        animations_enabled: bool,
        is_pb: Option<bool>,
        review_pending: bool,
        foreground: bool,
    ) -> bool {
        if !foreground {
            return false;
        }
        let was_settled = self.clock.settled;
        if !animations_enabled {
            self.snap_finished();
            return false;
        }
        let Some(id) = run_id else {
            self.active_run = None;
            self.snap_finished();
            return false;
        };

        let switched = self.active_run.as_ref() != Some(id);
        let mut deferred_started = false;
        if switched {
            self.active_run = Some(id.clone());
            self.manual_replay = false;
            self.pending_pb_check = None;
            self.pending_review = None;
            match trigger {
                F1RevealTrigger::Off => self.clock.snap_finished(),
                F1RevealTrigger::Always => {
                    if review_pending {
                        self.pending_review = Some(id.clone());
                        self.clock.snap_finished();
                    } else {
                        self.clock.reset();
                    }
                }
                F1RevealTrigger::FirstTime => {
                    if self.revealed_runs.contains(id) {
                        self.clock.snap_finished();
                    } else if review_pending {
                        self.pending_review = Some(id.clone());
                        self.clock.snap_finished();
                    } else {
                        self.revealed_runs.insert(id.clone());
                        self.clock.reset();
                    }
                }
                F1RevealTrigger::PbOnly => match is_pb {
                    Some(true) => self.clock.reset(),
                    Some(false) => self.clock.snap_finished(),
                    None => {
                        self.pending_pb_check = Some(id.clone());
                        self.clock.snap_finished();
                    }
                },
            }
        } else {
            if trigger == F1RevealTrigger::Off && !self.manual_replay {
                self.pending_review = None;
                self.clock.snap_finished();
            }
            if self.pending_review.as_ref() == Some(id) && !review_pending {
                self.pending_review = None;
                match trigger {
                    F1RevealTrigger::Always => {
                        self.clock.reset();
                        deferred_started = true;
                    }
                    F1RevealTrigger::FirstTime => {
                        if self.revealed_runs.insert(id.clone()) {
                            self.clock.reset();
                            deferred_started = true;
                        }
                    }
                    F1RevealTrigger::Off | F1RevealTrigger::PbOnly => {}
                }
            }
            if self.pending_pb_check.as_ref() == Some(id) {
                if let Some(pb) = is_pb {
                    self.pending_pb_check = None;
                    if pb && trigger == F1RevealTrigger::PbOnly {
                        self.clock.reset();
                        deferred_started = true;
                    }
                }
            }
        }
        !self.clock.settled && (switched || was_settled || deferred_started)
    }

    pub(crate) fn advance_and_sample(
        &mut self,
        dt: f32,
        inputs: &F1RevealInputs,
        roll_secs: f32,
        hold_secs: f32,
        mode: F1SectorBarMode,
        foreground: bool,
    ) -> F1RevealFrame {
        let tl = F1Timeline::new(roll_secs, hold_secs, mode);
        // Show static data without changing FirstTime, deferred PB or manual playback state.
        if !foreground {
            return F1RevealClock::default().sample(inputs, &tl, mode);
        }
        let running = self.clock.advance(dt, &tl);
        if !running {
            self.manual_replay = false;
        }
        self.clock.sample(inputs, &tl, mode)
    }
}

// ============================================================================
// 左上角 F1 2022–2025 广播计分卡绘制
// ============================================================================

#[derive(Debug, Clone)]
pub(crate) struct F1CardMeta<'a> {
    pub rank: Option<usize>,
    pub rank_total: Option<usize>,
    pub scenario_name: &'a str,
    pub duration_sec: Option<f64>,
    pub pb_score: Option<f64>,
    pub score_known: bool,
    pub can_replay: bool,
}

fn format_delta(d: f64) -> String {
    if d > 0.05 {
        format!("+{d:.1}")
    } else if d < -0.05 {
        format!("-{:.1}", d.abs())
    } else {
        "±0.0".to_string()
    }
}

fn fit_uppercase_label(
    painter: &egui::Painter,
    text: &str,
    font: &FontId,
    max_w: f32,
) -> String {
    let up = text.trim().to_ascii_uppercase();
    if max_w <= 12.0 || up.is_empty() {
        return String::new();
    }
    let full_w = painter
        .layout_no_wrap(up.clone(), font.clone(), F1_HEADER_FG)
        .size()
        .x;
    if full_w <= max_w {
        return up;
    }
    let mut trimmed = up;
    while trimmed.chars().count() > 1 {
        trimmed.pop();
        let cand = format!("{trimmed}…");
        let w = painter
            .layout_no_wrap(cand.clone(), font.clone(), F1_HEADER_FG)
            .size()
            .x;
        if w <= max_w {
            return cand;
        }
    }
    "…".to_string()
}

/// 在 Hero 左上角绘制 F1 2022–2025 广播计分卡。返回 `true` 表示用户点击了重播按钮。
pub(crate) fn paint_f1_broadcast_card(
    ui: &mut egui::Ui,
    lang: UiLang,
    meta: &F1CardMeta<'_>,
    frame: &F1RevealFrame,
    compact: bool,
) -> bool {
    let width = ui.available_width().max(200.0);
    let compact = compact || width < 320.0;
    let header_h = if compact { 20.0 } else { 26.0 };
    let score_h = if compact { 38.0 } else { 68.0 };
    let sector_h = if compact { 20.0 } else { 34.0 };
    let total_h = header_h + score_h + sector_h;

    let (outer, _) = ui.allocate_exact_size(Vec2::new(width, total_h), Sense::hover());
    let p = ui.painter_at(outer);

    let header_rect = Rect::from_min_size(outer.min, Vec2::new(width, header_h));
    let score_rect =
        Rect::from_min_size(Pos2::new(outer.left(), header_rect.bottom()), Vec2::new(width, score_h));
    let sector_rect =
        Rect::from_min_size(Pos2::new(outer.left(), score_rect.bottom()), Vec2::new(width, sector_h));

    // 卡片底色与外框
    let card_round = Rounding::same(6.0);
    p.rect_filled(outer, card_round, F1_PANEL_BG);

    // ---------------- Row 1: 浅色顶栏 ----------------
    p.rect_filled(
        header_rect,
        Rounding {
            nw: 6.0,
            ne: 6.0,
            sw: 0.0,
            se: 0.0,
        },
        F1_HEADER_BG,
    );

    let rank_txt = if !frame.final_locked {
        "—".to_string()
    } else {
        meta.rank
            .map_or_else(|| "—".to_string(), |r| format!("#{r}"))
    };
    let rank_font = semibold_font(ui.ctx(), if compact { 11.5 } else { 13.0 });
    let rank_galley = p.layout_no_wrap(rank_txt, rank_font, F1_HEADER_FG);
    let rank_w = (rank_galley.size().x + 14.0).max(32.0);
    let rank_rect = Rect::from_min_size(header_rect.min, Vec2::new(rank_w, header_h));
    p.galley(
        rank_rect.center() - rank_galley.size() * 0.5,
        rank_galley,
        F1_HEADER_FG,
    );
    let rank_tip = if !frame.final_locked {
        tr(lang, "结算完成后揭晓该项目排名", "Scenario rank revealed on finish").to_string()
    } else if let (Some(r), Some(total)) = (meta.rank, meta.rank_total) {
        match lang {
            UiLang::Zh => format!("该项目历史分数排名：第 {r} / {total} 名"),
            UiLang::En => format!("Scenario score rank: #{r} of {total}"),
        }
    } else {
        tr(lang, "暂无可比较的同项目分数排名", "No comparable scenario rank").to_string()
    };
    ui.interact(
        rank_rect,
        ui.make_persistent_id("f1-card-rank-badge"),
        Sense::hover(),
    )
    .on_hover_text(rank_tip);
    p.vline(
        rank_rect.right(),
        header_rect.y_range(),
        Stroke::new(1.0, palette::tint(Color32::from_rgb(16, 19, 25), 36)),
    );

    // 右侧时长胶囊 + 可选重播按钮
    let dur_txt = meta
        .duration_sec
        .filter(|d| d.is_finite() && *d > 0.0)
        .map_or_else(|| "—".to_string(), |d| format!("{:.0}S", d.round()));
    let pill_font = semibold_font(ui.ctx(), 10.0);
    let dur_galley = p.layout_no_wrap(dur_txt, pill_font.clone(), F1_WHITE);
    let pill_w = dur_galley.size().x + 14.0;
    let pill_h = (header_h - if compact { 6.0 } else { 10.0 }).max(14.0);
    let pill_rect = Rect::from_min_size(
        Pos2::new(
            header_rect.right() - 8.0 - pill_w,
            header_rect.center().y - pill_h * 0.5,
        ),
        Vec2::new(pill_w, pill_h),
    );
    p.rect_filled(pill_rect, Rounding::same(3.0), F1_PILL_BG);
    p.galley(
        pill_rect.center() - dur_galley.size() * 0.5,
        dur_galley,
        F1_WHITE,
    );

    let mut replayed = false;
    let mut right_edge = pill_rect.left() - 6.0;
    if meta.can_replay {
        let btn_size = Vec2::splat(pill_h);
        let btn_rect = Rect::from_min_size(
            Pos2::new(right_edge - btn_size.x, header_rect.center().y - btn_size.y * 0.5),
            btn_size,
        );
        let btn_id = ui.make_persistent_id("f1-card-replay-btn");
        let resp = ui
            .interact(btn_rect, btn_id, Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tr(
                lang,
                "重播分段同步揭晓动效",
                "Replay split-sector reveal animation",
            ));
        let bg = if resp.hovered() {
            Color32::from_rgb(40, 46, 58)
        } else {
            palette::tint(Color32::from_rgb(16, 19, 25), 28)
        };
        let fg = if resp.hovered() {
            F1_WHITE
        } else {
            F1_HEADER_FG
        };
        p.rect_filled(btn_rect, Rounding::same(3.0), bg);
        // 矢量绘制环形重播箭头，避免字体缺失显示豆腐块
        let center = btn_rect.center();
        let radius = (btn_size.x * 0.28).max(3.5);
        let stroke = Stroke::new(1.5, fg);
        let start_ang = -std::f32::consts::FRAC_PI_4;
        let end_ang = start_ang + std::f32::consts::TAU * 0.78;
        let segs = 12usize;
        let arc: Vec<Pos2> = (0..=segs)
            .map(|k| {
                let a = lerp_f32(start_ang, end_ang, k as f32 / segs as f32);
                Pos2::new(center.x + radius * a.cos(), center.y + radius * a.sin())
            })
            .collect();
        p.add(egui::Shape::line(arc, stroke));
        // 起点处绘制顺时针小三角箭头
        let tip = Pos2::new(
            center.x + radius * start_ang.cos(),
            center.y + radius * start_ang.sin(),
        );
        let head = (radius * 0.85).max(2.6);
        let tangent = Vec2::new(-start_ang.sin(), start_ang.cos());
        let radial = Vec2::new(start_ang.cos(), start_ang.sin());
        let p1 = tip + tangent * head;
        let p2 = tip - tangent * (head * 0.35) + radial * (head * 0.55);
        let p3 = tip - tangent * (head * 0.35) - radial * (head * 0.55);
        p.add(egui::Shape::convex_polygon(vec![p1, p2, p3], fg, Stroke::NONE));
        if resp.clicked() {
            replayed = true;
        }
        right_edge = btn_rect.left() - 6.0;
    }

    let scen_font = semibold_font(ui.ctx(), if compact { 10.0 } else { 11.0 });
    let scen_left = rank_rect.right() + 10.0;
    let scen_max_w = (right_edge - scen_left).max(0.0);
    let scen_txt = fit_uppercase_label(&p, meta.scenario_name, &scen_font, scen_max_w);
    if !scen_txt.is_empty() {
        p.text(
            Pos2::new(scen_left, header_rect.center().y),
            Align2::LEFT_CENTER,
            scen_txt,
            scen_font,
            F1_HEADER_FG,
        );
    }

    // ---------------- Row 2: 主数字区（含扫光层 tint-sweep） ----------------
    p.rect_filled(score_rect, Rounding::ZERO, F1_PANEL_BG);
    if frame.sweep_opacity > 0.001 {
        let mut mesh = Mesh::default();
        let sc = frame.sweep_color;
        let alpha_at = |k: f32| -> Color32 {
            let a = (frame.sweep_opacity * k * 255.0).round().clamp(0.0, 255.0) as u8;
            palette::tint(sc, a)
        };
        let shift = score_rect.width() * frame.sweep_x_frac;
        let xs = [
            (score_rect.left() + shift * 0.4).max(score_rect.left()),
            (score_rect.left() + score_rect.width() * 0.48 + shift).clamp(score_rect.left(), score_rect.right()),
            (score_rect.left() + score_rect.width() * 0.78 + shift).clamp(score_rect.left(), score_rect.right()),
            score_rect.right(),
        ];
        let cols = [alpha_at(0.0), alpha_at(0.95), alpha_at(0.35), alpha_at(0.0)];
        for i in 0..3 {
            let base = mesh.vertices.len() as u32;
            mesh.colored_vertex(Pos2::new(xs[i], score_rect.top()), cols[i]);
            mesh.colored_vertex(Pos2::new(xs[i + 1], score_rect.top()), cols[i + 1]);
            mesh.colored_vertex(Pos2::new(xs[i + 1], score_rect.bottom()), cols[i + 1]);
            mesh.colored_vertex(Pos2::new(xs[i], score_rect.bottom()), cols[i]);
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base, base + 2, base + 3);
        }
        p.add(egui::Shape::mesh(mesh));
    }

    let score_str = frame.current_score.filter(|_| meta.score_known)
        .map_or_else(|| "—".to_owned(), |v| format!("{v:.1}"));
    let right_reserve = if compact { 88.0 } else { 108.0 };
    let score_max_w = (score_rect.width() - right_reserve - 28.0).max(80.0);
    let base_score_sz = if compact { 24.0 } else { 40.0 };
    let measured_score = p
        .layout_no_wrap(
            score_str.clone(),
            FontId::monospace(base_score_sz),
            frame.score_color,
        )
        .size()
        .x;
    let score_sz = base_score_sz * (score_max_w / measured_score.max(1.0)).clamp(0.45, 1.0);
    p.text(
        Pos2::new(score_rect.left() + 14.0, score_rect.center().y),
        Align2::LEFT_CENTER,
        score_str,
        FontId::monospace(score_sz),
        frame.score_color,
    );

    let pb_txt = meta
        .pb_score
        .filter(|v| v.is_finite())
        .map_or_else(|| "—".to_string(), |v| format!("{v:.1}"));
    let right_x = score_rect.right() - 14.0;
    let pb_y = score_rect.center().y - if compact { 7.0 } else { 11.0 };
    let pb_val_g = p.layout_no_wrap(pb_txt, FontId::monospace(11.0), F1_PB_VAL_COLOR);
    let pb_lbl_g = p.layout_no_wrap("PB ".to_string(), semibold_font(ui.ctx(), 10.5), F1_PB_LABEL_COLOR);
    let pb_val_pos = Pos2::new(right_x - pb_val_g.size().x, pb_y - pb_val_g.size().y * 0.5);
    p.galley(
        Pos2::new(pb_val_pos.x - pb_lbl_g.size().x, pb_y - pb_lbl_g.size().y * 0.5),
        pb_lbl_g,
        F1_PB_LABEL_COLOR,
    );
    p.galley(pb_val_pos, pb_val_g, F1_PB_VAL_COLOR);

    let delta_str = frame
        .current_delta
        .filter(|_| meta.score_known)
        .map_or_else(|| "—".to_string(), format_delta);
    p.text(
        Pos2::new(right_x, score_rect.center().y + if compact { 7.0 } else { 11.0 }),
        Align2::RIGHT_CENTER,
        delta_str,
        FontId::monospace(if compact { 12.5 } else { 18.0 }),
        frame.delta_color,
    );

    p.hline(
        score_rect.x_range(),
        score_rect.bottom(),
        Stroke::new(1.0, palette::tint(Color32::WHITE, 22)),
    );

    // ---------------- Row 3: 底部 3 格赛段条 ----------------
    p.rect_filled(
        sector_rect,
        Rounding {
            nw: 0.0,
            ne: 0.0,
            sw: 6.0,
            se: 6.0,
        },
        F1_SECTOR_BG,
    );

    let mut cur_x = sector_rect.left();
    for (i, cell) in frame.sectors.iter().enumerate() {
        let cw = if i == 2 {
            (sector_rect.right() - cur_x).max(0.0)
        } else {
            sector_rect.width() * cell.width_frac
        };
        let cell_rect = Rect::from_min_size(Pos2::new(cur_x, sector_rect.top()), Vec2::new(cw, sector_h));
        cur_x = cell_rect.right();

        if i > 0 {
            p.vline(
                cell_rect.left(),
                cell_rect.y_range(),
                Stroke::new(1.0, palette::tint(Color32::WHITE, 22)),
            );
        }

        let short_alpha = clamp01(1.0 - cell.expand_factor * 1.45);
        let full_alpha = clamp01((cell.expand_factor - 0.25) / 0.65);
        let label_center = Pos2::new(cell_rect.center().x, cell_rect.center().y - 1.5);
        let label_font = semibold_font(ui.ctx(), if compact { 9.0 } else { 10.5 });
        let label_base = match cell.stage {
            F1SectorStage::Rolling { .. } => F1_WHITE,
            F1SectorStage::Unstarted => palette::TEXT_SECONDARY,
            F1SectorStage::Settled { .. } => cell.color,
        };

        if short_alpha > 0.01 {
            let c = palette::tint(label_base, (short_alpha * 255.0).round() as u8);
            p.text(
                label_center,
                Align2::CENTER_CENTER,
                format!("S{}", i + 1),
                label_font.clone(),
                c,
            );
        }
        if full_alpha > 0.01 {
            let c = palette::tint(label_base, (full_alpha * 255.0).round() as u8);
            let cp = p.with_clip_rect(cell_rect);
            cp.text(
                label_center,
                Align2::CENTER_CENTER,
                format!("SECTOR {}", i + 1),
                label_font,
                c,
            );
        }

        // 底部 3px 进度细线（进行中用广播白扫光，定格后用赛段判定色）
        let track = Rect::from_min_size(
            Pos2::new(cell_rect.left(), cell_rect.bottom() - 3.0),
            Vec2::new(cell_rect.width(), 3.0),
        );
        p.rect_filled(
            track,
            Rounding::ZERO,
            palette::tint(Color32::WHITE, 26),
        );
        if cell.fill_frac > 0.001 {
            let fill_w = (track.width() * cell.fill_frac.clamp(0.0, 1.0)).max(0.0);
            let fill = Rect::from_min_size(track.min, Vec2::new(fill_w, 3.0));
            if matches!(cell.stage, F1SectorStage::Rolling { .. }) {
                paint_rolling_bar_gradient(&p, fill, cell.color, 10.0, 0.85);
            } else {
                p.rect_filled(fill, Rounding::ZERO, cell.color);
            }
        }
    }

    p.rect_stroke(
        outer,
        card_round,
        Stroke::new(1.0, palette::tint(Color32::WHITE, 23)),
    );

    replayed
}

/// 绘制滚表进行中的 F1 广播白渐变进度条（银白拖尾 + 亮白主体 + 纯白前沿）。
pub(crate) fn paint_rolling_bar_gradient(
    painter: &egui::Painter,
    fill: Rect,
    base: Color32,
    tip_px: f32,
    tip_white_mix: f32,
) {
    if fill.width() <= 0.5 || fill.height() <= 0.0 {
        return;
    }
    let tail_col = palette::tint(base, 140);
    let tip_col = mix_color(base, Color32::WHITE, tip_white_mix);
    let tip_w = tip_px.clamp(0.0, fill.width());
    let mid_x = (fill.right() - tip_w).clamp(fill.left(), fill.right());

    let mut mesh = Mesh::default();
    let add_quad = |mesh: &mut Mesh, x0: f32, x1: f32, c0: Color32, c1: Color32| {
        if x1 - x0 <= 0.01 {
            return;
        }
        let base_idx = mesh.vertices.len() as u32;
        mesh.colored_vertex(Pos2::new(x0, fill.top()), c0);
        mesh.colored_vertex(Pos2::new(x1, fill.top()), c1);
        mesh.colored_vertex(Pos2::new(x1, fill.bottom()), c1);
        mesh.colored_vertex(Pos2::new(x0, fill.bottom()), c0);
        mesh.add_triangle(base_idx, base_idx + 1, base_idx + 2);
        mesh.add_triangle(base_idx, base_idx + 2, base_idx + 3);
    };
    add_quad(&mut mesh, fill.left(), mid_x, tail_col, base);
    let tip_start_col = if mid_x <= fill.left() + 0.01 {
        mix_color(tail_col, base, 0.5)
    } else {
        base
    };
    add_quad(&mut mesh, mid_x, fill.right(), tip_start_col, tip_col);
    if !mesh.vertices.is_empty() {
        painter.add(egui::Shape::mesh(mesh));
    }
}

// ============================================================================
// 单元测试
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_inputs() -> F1RevealInputs {
        F1RevealInputs {
            duration_sec: 60.0,
            sector_ends_sec: [20.0, 40.0, 60.0],
            sector_cum_scores: [Some(220.91), Some(494.71), Some(747.26)],
            pb_cum_scores: [Some(400.0), Some(810.0), Some(955.80)],
            verdicts: [F1Verdict::Yellow, F1Verdict::Green, F1Verdict::Purple],
        }
    }

    #[test]
    fn summary_only_never_invents_intermediate_scores_or_pb_splits() {
        let inputs = F1RevealInputs::fallback(Some(90.0), Some(60.0), Some(0.0), [F1Verdict::Muted; 3]);
        let mode = F1SectorBarMode::Expand;
        let tl = F1Timeline::new(0.2, 0.5, mode);
        for elapsed in [0.1, tl.s1_hold_start, tl.s2_hold_start, tl.s3_roll_start + 0.1] {
            let f = F1RevealClock { elapsed, settled: false }.sample(&inputs, &tl, mode);
            assert_eq!((f.current_score, f.current_delta), (None, None));
        }
        let f = F1RevealClock::default().sample(&inputs, &tl, mode);
        assert_eq!((f.current_score, f.current_delta), (Some(90.0), Some(90.0)));
        let measured = F1RevealClock { elapsed: tl.s1_hold_start, settled: false }
            .sample(&sample_inputs(), &tl, mode);
        assert!((measured.current_delta.unwrap() - (220.91 - 400.0)).abs() < 1e-8);
    }

    #[test]
    fn ultra_short_roll_clamping_has_no_nan_or_overlap() {
        let tl = F1Timeline::new(0.10, 0.35, F1SectorBarMode::Expand);
        assert!((tl.safe_roll - 0.10).abs() < 1e-6);
        assert!((tl.effective_shrink - 0.10).abs() < 1e-6);
        assert!((tl.fade_back - 0.085).abs() < 1e-6);
        assert!(tl.s1_roll_start < tl.s1_hold_start);
        assert!(tl.s1_hold_start < tl.s2_roll_start);
        assert!(tl.s2_roll_start < tl.s2_hold_start);
        assert!(tl.s2_hold_start < tl.s3_roll_start);
        assert!(tl.s3_roll_start < tl.s3_hold_start);
        assert!(tl.s3_hold_start < tl.settle_start);
        assert!(tl.settle_start < tl.total_done);

        let inputs = sample_inputs();
        let mut prev_t = -1.0_f64;
        for step in 0..=200 {
            let e = tl.total_done * (step as f32 / 200.0);
            let clock = F1RevealClock {
                elapsed: e,
                settled: false,
            };
            let f = clock.sample(&inputs, &tl, F1SectorBarMode::Expand);
            assert!(f.t.is_finite() && f.current_score.is_some_and(f64::is_finite));
            assert!(f.t >= prev_t - 1e-6, "t must be monotonic: {} < {}", f.t, prev_t);
            prev_t = f.t;
            let sum_w: f32 = f.sectors.iter().map(|s| s.width_frac).sum();
            assert!((sum_w - 1.0).abs() < 1e-4, "width sum={sum_w}");
            for s in &f.sectors {
                assert!(s.width_frac.is_finite() && s.fill_frac.is_finite());
            }
        }
    }

    #[test]
    fn expand_and_fixed_equal_widths_behave_per_spec() {
        let inputs = sample_inputs();
        let tl_exp = F1Timeline::new(0.20, 0.55, F1SectorBarMode::Expand);

        // S1 hold peak
        let c1 = F1RevealClock {
            elapsed: tl_exp.s1_hold_start + tl_exp.expand_dur + 0.05,
            settled: false,
        };
        let f1 = c1.sample(&inputs, &tl_exp, F1SectorBarMode::Expand);
        assert!((f1.sectors[0].width_frac - 0.50).abs() < 1e-3);
        assert!((f1.sectors[1].width_frac - 0.25).abs() < 1e-3);
        assert!((f1.sectors[2].width_frac - 0.25).abs() < 1e-3);

        // S2 hold peak
        let c2 = F1RevealClock {
            elapsed: tl_exp.s2_hold_start + tl_exp.expand_dur + 0.05,
            settled: false,
        };
        let f2 = c2.sample(&inputs, &tl_exp, F1SectorBarMode::Expand);
        assert!((f2.sectors[1].width_frac - 0.50).abs() < 1e-3);

        // S3 hold peak
        let c3 = F1RevealClock {
            elapsed: tl_exp.s3_hold_start + tl_exp.expand_dur + 0.05,
            settled: false,
        };
        let f3 = c3.sample(&inputs, &tl_exp, F1SectorBarMode::Expand);
        assert!((f3.sectors[2].width_frac - 0.50).abs() < 1e-3);

        // Finished returns to exact 1/3 each
        let cf = F1RevealClock {
            elapsed: tl_exp.total_done,
            settled: true,
        };
        let ff = cf.sample(&inputs, &tl_exp, F1SectorBarMode::Expand);
        assert!(ff.finished && ff.final_locked);
        for s in &ff.sectors {
            assert!((s.width_frac - 1.0 / 3.0).abs() < 1e-4);
        }

        // FixedEqual stays strictly 1/3 at every instant, while still crossfading labels in place
        let tl_fix = F1Timeline::new(0.20, 0.55, F1SectorBarMode::FixedEqual);
        assert_eq!(tl_fix.s3_shrink_dur, 0.0);
        for step in 0..=50 {
            let e = tl_fix.total_done * (step as f32 / 50.0);
            let c = F1RevealClock {
                elapsed: e,
                settled: false,
            };
            let f = c.sample(&inputs, &tl_fix, F1SectorBarMode::FixedEqual);
            for s in &f.sectors {
                assert!((s.width_frac - 1.0 / 3.0).abs() < 1e-4);
            }
        }
        let fix_hold = F1RevealClock {
            elapsed: tl_fix.s1_hold_start + tl_fix.expand_dur + 0.05,
            settled: false,
        }
        .sample(&inputs, &tl_fix, F1SectorBarMode::FixedEqual);
        assert!((fix_hold.sectors[0].width_frac - 1.0 / 3.0).abs() < 1e-4);
        assert!(
            fix_hold.sectors[0].expand_factor > 0.9,
            "FixedEqual should crossfade S1 <-> SECTOR 1 in place"
        );
    }

    #[test]
    fn scenario_rank_keeps_ties_and_invalidates_on_rescan() {
        use crate::gui::{history_shell::tests::mk_row, official_history::DisplaySourceBadge};
        let row = |name: &str, scenario: &str, pts: f32|
            mk_row(RunId::Official(name.into()), scenario, 1, pts, DisplaySourceBadge::OfficialCsv);
        let selected = row("me", "click", 50.);
        let mut rows = vec![selected.clone(), row("tie", "click", 50.),
            row("fast", "click", 60.), row("other", "track", 200.)];
        let mut ctrl = F1RevealController::default();
        assert_eq!(ctrl.scenario_rank(&selected, 50., &rows), Some((2, 3)));
        let mut paused = row("paused", "click", 999.);
        paused.evidence.had_pause = true;
        rows.push(paused.clone());
        assert_eq!(ctrl.scenario_rank(&paused, 999., &rows), None);
        rows.push(row("new", "click", 80.));
        ctrl.invalidate_rank();
        assert_eq!(ctrl.scenario_rank(&selected, 50., &rows), Some((3, 4)));
        assert_eq!(ctrl.scenario_rank(&selected, f64::NAN, &rows), None);
    }

    #[test]
    fn background_first_time_does_not_consume_and_resume_starts_at_zero() {
        let id = RunId::Official("background-new-run".into());
        let trigger = F1RevealTrigger::FirstTime;
        let mode = F1SectorBarMode::Expand;
        let inputs = sample_inputs();
        let mut ctrl = F1RevealController::default();
        let initial = ctrl.clock;
        for _ in 0..100 {
            assert!(!ctrl.sync_run(Some(&id), trigger, true, Some(true), false, false));
            let f = ctrl.advance_and_sample(0.05, &inputs, 0.8, 0.35, mode, false);
            assert!(f.finished);
            assert_eq!(ctrl.clock, initial);
        }
        assert!(!ctrl.revealed_runs.contains(&id));
        assert!(ctrl.sync_run(Some(&id), trigger, true, Some(true), false, true));
        let f = ctrl.advance_and_sample(0., &inputs, 0.8, 0.35, mode, true);
        assert!(!f.finished);
        assert_eq!(f.elapsed, 0.);
        let f = ctrl.advance_and_sample(0.05, &inputs, 0.8, 0.35, mode, true);
        let progress = f.elapsed;
        for _ in 0..100 {
            ctrl.sync_run(Some(&id), trigger, true, Some(true), false, false);
            ctrl.advance_and_sample(0.05, &inputs, 0.8, 0.35, mode, false);
            assert_eq!(ctrl.clock.elapsed, progress);
            assert!(!ctrl.clock.settled);
        }
        assert!(!ctrl.sync_run(Some(&id), trigger, true, Some(true), false, true));
        let resumed = ctrl.advance_and_sample(0.05, &inputs, 0.8, 0.35, mode, true);
        assert!((resumed.elapsed - (progress + 0.05)).abs() < 1e-6);
        assert!(ctrl.revealed_runs.contains(&id));
    }

    #[test]
    fn deferred_pb_cannot_start_while_unfocused() {
        let id = RunId::Official("pb-pending".into());
        let mut ctrl = F1RevealController::default();
        assert!(!ctrl.sync_run(Some(&id), F1RevealTrigger::PbOnly, true, None, false, true));
        assert!(!ctrl.sync_run(Some(&id), F1RevealTrigger::PbOnly, true, Some(true), false, false));
        assert!(ctrl.clock.settled);
        assert!(ctrl.sync_run(Some(&id), F1RevealTrigger::PbOnly, true, Some(true), false, true));
        assert!(!ctrl.clock.settled);
        assert_eq!(ctrl.clock.elapsed, 0.);
    }

    #[test]
    fn trigger_controller_modes_off_first_pb_always() {
        let a = RunId::Official("a".into());
        let b = RunId::Official("b".into());

        // Off
        let mut ctrl = F1RevealController::default();
        ctrl.sync_run(Some(&a), F1RevealTrigger::Off, true, Some(true), false, true);
        assert!(ctrl.clock.settled);

        // FirstTime: A plays once, B plays once, returning to A stays settled
        let mut ctrl = F1RevealController::default();
        ctrl.sync_run(Some(&a), F1RevealTrigger::FirstTime, true, Some(false), false, true);
        assert!(!ctrl.clock.settled);
        ctrl.clock.snap_finished();
        ctrl.sync_run(Some(&b), F1RevealTrigger::FirstTime, true, Some(false), false, true);
        assert!(!ctrl.clock.settled);
        ctrl.clock.snap_finished();
        ctrl.sync_run(Some(&a), F1RevealTrigger::FirstTime, true, Some(false), false, true);
        assert!(ctrl.clock.settled);

        // PbOnly: non-PB skips, PB plays (including delayed None -> Some(true))
        let mut ctrl = F1RevealController::default();
        ctrl.sync_run(Some(&a), F1RevealTrigger::PbOnly, true, Some(false), false, true);
        assert!(ctrl.clock.settled);
        ctrl.sync_run(Some(&b), F1RevealTrigger::PbOnly, true, None, false, true);
        assert!(ctrl.clock.settled);
        ctrl.sync_run(Some(&b), F1RevealTrigger::PbOnly, true, Some(true), false, true);
        assert!(!ctrl.clock.settled);

        // Always: plays every switch, disabled animations override
        let mut ctrl = F1RevealController::default();
        ctrl.sync_run(Some(&a), F1RevealTrigger::Always, true, Some(false), false, true);
        assert!(!ctrl.clock.settled);
        ctrl.clock.snap_finished();
        ctrl.sync_run(Some(&b), F1RevealTrigger::Always, true, Some(false), false, true);
        assert!(!ctrl.clock.settled);
        ctrl.sync_run(Some(&a), F1RevealTrigger::Always, false, Some(true), false, true);
        assert!(ctrl.clock.settled);

        // Manual replay works even in Off mode
        ctrl.sync_run(Some(&a), F1RevealTrigger::Off, true, Some(false), false, true);
        ctrl.replay();
        assert!(!ctrl.clock.settled);
        ctrl.sync_run(Some(&a), F1RevealTrigger::Off, true, Some(false), false, true);
        assert!(!ctrl.clock.settled);
    }

    #[test]
    fn rolling_sector_uses_f1_white_and_smoothly_settles() {
        let inputs = sample_inputs();
        let mode = F1SectorBarMode::Expand;
        let tl = F1Timeline::new(0.32, 0.42, mode);
        assert_eq!(rolling_bar_color(), F1_WHITE);

        let roll_times = [
            (0usize, tl.s1_roll_start + tl.safe_roll * 0.5),
            (1usize, tl.s2_roll_start + tl.safe_roll * 0.55),
            (2usize, tl.s3_roll_start + tl.safe_roll * 0.5),
        ];
        for (idx, elapsed) in roll_times {
            let f = F1RevealClock { elapsed, settled: false }.sample(&inputs, &tl, mode);
            assert!(matches!(f.sectors[idx].stage, F1SectorStage::Rolling { .. }));
            assert_eq!(f.sectors[idx].color, F1_WHITE);
            assert_eq!(f.theory_bar_color, F1_WHITE);
        }

        // Mid-snap on S1 hold smoothly interpolates between F1_WHITE and verdict color (Yellow)
        let mid_hold = F1RevealClock {
            elapsed: tl.s1_hold_start + SNAP_DUR * 0.4,
            settled: false,
        }
        .sample(&inputs, &tl, mode);
        let s0 = mid_hold.sectors[0];
        assert!(matches!(s0.stage, F1SectorStage::Settled { snap } if snap > 0.0 && snap < 1.0));
        assert_ne!(s0.color, F1_WHITE);
        assert_ne!(s0.color, inputs.verdicts[0].color());
    }

    #[test]
    fn first_time_and_always_defer_until_async_review_finishes() {
        let a = RunId::Official("async-first".into());
        let b = RunId::Official("async-always".into());

        // FirstTime waits for review_pending to clear without consuming revealed_runs
        let mut ctrl = F1RevealController::default();
        assert!(!ctrl.sync_run(Some(&a), F1RevealTrigger::FirstTime, true, None, true, true));
        assert!(ctrl.clock.settled);
        assert!(!ctrl.revealed_runs.contains(&a));
        assert!(ctrl.sync_run(Some(&a), F1RevealTrigger::FirstTime, true, Some(false), false, true));
        assert!(!ctrl.clock.settled);
        assert_eq!(ctrl.clock.elapsed, 0.0);
        assert!(ctrl.revealed_runs.contains(&a));

        // Always also defers while review_pending is true, then starts at t=0
        let mut ctrl_always = F1RevealController::default();
        assert!(!ctrl_always.sync_run(Some(&b), F1RevealTrigger::Always, true, None, true, true));
        assert!(ctrl_always.clock.settled);
        assert!(ctrl_always.sync_run(Some(&b), F1RevealTrigger::Always, true, Some(false), false, true));
        assert!(!ctrl_always.clock.settled);
        assert_eq!(ctrl_always.clock.elapsed, 0.0);
    }
}
