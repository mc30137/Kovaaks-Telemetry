//! 双模回放的纯数学内核（`src/gui/replay_math.rs`）。
//!
//! # 本模块职责
//! 1. 把 [`SessionReplayData`] 的紧凑编码（锚点增量 / 惰性存活集合 / 相机稀疏关键帧）
//!    重建为逐帧可查询的 [`ReplaySequence`]；
//! 2. 在任意浮点播放时间 `playhead_ms` 上做帧间线性插值（含 Yaw `±180°` 跨越解卷绕）；
//! 3. 提供 UE4 左手系针孔相机投影、**3D 近裁剪面（Near-Plane）线段裁剪投影**（用于 3D 靶室墙壁/地板瓷砖网格与近距盒体）、
//!    靶面切平面 `(du, dv)` 投影，以及「准心 → 下一个击杀目标」的目标锁定查询。
//!
//! 全部为纯 `std` 数学，不依赖任何 3D 渲染库，便于在无头测试里直接断言数值。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use eframe::egui::{Pos2, Rect, Vec2};

use crate::collector::sce_map_loader::{ScenarioMapLoad, ScenarioMapStatus};
use crate::types::{
    replay_collider_kind, ReplayCombatEvent, ReplayMapBox, ReplayTargetMeta, SessionReplayData,
};

/// 针孔相机近裁剪面距离（cm）：防止穿越相机平面的墙面网格线或近距盒体产生透视奇点翻转。
pub const NEAR_PLANE_CM: f32 = 12.0;

/// 单帧重建后的可查询状态（世界坐标单位统一为 cm，角度为度）。
#[derive(Debug, Clone)]
pub struct ResolvedFrame {
    pub t_ms: f32,
    pub cam_pos: [f32; 3],
    pub pitch_deg: f32,
    pub yaw_deg: f32,
    /// 当前距准星夹角最小的主目标 UID（0 = 无目标）
    pub primary_uid: u16,
    /// 当前帧存活目标 `(uid, world_pos_cm)`
    pub targets: Vec<(u16, [f32; 3])>,
}

/// 插值后的瞬时回放状态。
#[derive(Debug, Clone)]
pub struct InterpolatedFrame {
    pub t_ms: f32,
    pub cam_pos: [f32; 3],
    pub pitch_deg: f32,
    pub yaw_deg: f32,
    pub primary_uid: u16,
    pub targets: Vec<(u16, [f32; 3])>,
}

impl InterpolatedFrame {
    /// 取指定目标的当前位置
    #[inline]
    pub fn target_pos(&self, uid: u16) -> Option<[f32; 3]> {
        self.targets
            .iter()
            .find(|(u, _)| *u == uid)
            .map(|(_, p)| *p)
    }
}

/// 自适应外推或从 `.sce` 提取的 3D 靶室包围盒（单位：cm，UE4 左手系 `+X` 前、`+Y` 右、`+Z` 上）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoomBoundsCm {
    pub min_x: f32,
    pub max_x: f32,
    pub min_y: f32,
    pub max_y: f32,
    pub min_z: f32,
    pub max_z: f32,
    /// 墙壁与地面瓷砖网格步长（cm，KovaaK's 标准为 100–200 cm）
    pub tile_step_cm: f32,
}

/// 将任意角度折算到 `[-180, 180)` 区间，用于处理偏航角跨越 `±180°` 边界。
#[inline]
pub fn wrap_angle_180(deg: f32) -> f32 {
    if !deg.is_finite() {
        return 0.0;
    }
    // Large f32 values can absorb the 180° bias. Preserve the original
    // arithmetic (and its rounding) throughout the normal replay range.
    let deg = reduce_large_angle(deg);
    let wrapped = (deg + 180.0).rem_euclid(360.0) - 180.0;
    if wrapped >= 180.0 { -180.0 } else { wrapped }
}

#[inline]
fn reduce_large_angle(deg: f32) -> f32 {
    if deg.abs() >= 1_048_576.0 { deg % 360.0 } else { deg }
}

#[inline]
pub(crate) fn drawable_point(p: Pos2) -> bool {
    // Leave headroom for differences, squared lengths and tessellation.
    p.x.abs() <= 1.0e9 && p.y.abs() <= 1.0e9
}

#[inline]
pub(crate) fn valid_viewport(rect: Rect) -> bool {
    drawable_point(rect.min) && drawable_point(rect.max)
        && rect.width() >= 1.0 && rect.height() >= 1.0
        && rect.width() <= 65_536.0 && rect.height() <= 65_536.0
}

#[inline]
fn focal_length(viewport: Rect, hfov_deg: f32) -> Option<f32> {
    if !valid_viewport(viewport) || !hfov_deg.is_finite() {
        return None;
    }
    Some(viewport.width() * 0.5 / (hfov_deg.clamp(20.0, 150.0).to_radians() * 0.5).tan())
}

/// 判断同一 `target_uid` 在相邻两帧之间是否发生击杀后的池化瞬移重生。
///
/// KovaaK's 在 `1wall 6targets` 等静态多靶场景会复用同一个 Actor UID，
/// 击杀瞬间将靶标单帧瞬移 100–4000 cm 到新生成点；若直接对相邻帧做线性插值，
/// 3D 回放会出现靶球高速滑过整面墙的伪影。
#[inline]
pub fn is_target_respawn_teleport(p0: [f32; 3], p1: [f32; 3], dt_ms: f32) -> bool {
    let d = sub3(p1, p0);
    let dist_cm = dot3(d, d).sqrt();
    if dist_cm <= 50.0 {
        return false;
    }
    let dt_s = (dt_ms * 0.001).max(0.001);
    (dist_cm / dt_s) > 4_000.0
}

/// RefleK's 风格 2D 轨迹采样点（连续解卷绕偏航角与俯仰角空间）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TracePoint2D {
    /// 相对本局起点的时间戳（ms）
    pub t_ms: f32,
    /// 相对首帧偏航角连续解卷绕后的水平角度（度，`+x` 向右）
    pub x: f32,
    /// 俯仰角取反（`-pitch_deg`，抬头为负、低头为正，与屏幕纵轴方向一致）
    pub y: f32,
    /// 该点处的瞬时角速度（`°/s`，用于速度热力着色与 HUD 读数）
    pub speed_deg_s: f32,
}

/// 2D 轨迹包围盒（用于 RefleK's 暗色边界盒绘制与自适应缩放）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TraceBounds2D {
    pub min_x: f32,
    pub min_y: f32,
    pub w: f32,
    pub h: f32,
    pub cx: f32,
    pub cy: f32,
}

impl Default for TraceBounds2D {
    fn default() -> Self {
        Self {
            min_x: -5.0,
            min_y: -5.0,
            w: 10.0,
            h: 10.0,
            cx: 0.0,
            cy: 0.0,
        }
    }
}

impl TraceBounds2D {
    /// 从 2D 轨迹点集计算包围盒，四周保留适度留白并保证最小跨度。
    pub fn from_points(points: &[TracePoint2D]) -> Self {
        let mut valid = points.iter().filter(|p| p.x.is_finite() && p.y.is_finite());
        let Some(first) = valid.next() else { return Self::default() };
        let (mut min_x, mut max_x) = (first.x, first.x);
        let (mut min_y, mut max_y) = (first.y, first.y);
        for p in valid {
            min_x = min_x.min(p.x);
            max_x = max_x.max(p.x);
            min_y = min_y.min(p.y);
            max_y = max_y.max(p.y);
        }
        let pad_x = ((max_x - min_x) * 0.05).max(0.5);
        let pad_y = ((max_y - min_y) * 0.05).max(0.5);
        min_x -= pad_x;
        max_x += pad_x;
        min_y -= pad_y;
        max_y += pad_y;

        let mut w = max_x - min_x;
        let mut h = max_y - min_y;
        let cx = (min_x + max_x) * 0.5;
        let cy = (min_y + max_y) * 0.5;
        if ![w, h, cx, cy].into_iter().all(f32::is_finite) {
            return Self::default();
        }
        if w < 2.0 {
            w = 2.0;
            min_x = cx - 1.0;
        }
        if h < 2.0 {
            h = 2.0;
            min_y = cy - 1.0;
        }
        Self {
            min_x,
            min_y,
            w,
            h,
            cx,
            cy,
        }
    }

    pub(crate) fn valid(self) -> bool {
        self.w > 0.0 && self.h > 0.0
            && [self.min_x, self.min_y, self.min_x + self.w, self.min_y + self.h, self.cx, self.cy]
                .into_iter().all(f32::is_finite)
    }

    /// 合并两个 2D 包围盒（用于双局并排对比时保持相同空间比例）。
    pub fn merge(a: Self, b: Self) -> Self {
        if !a.valid() { return if b.valid() { b } else { Self::default() }; }
        if !b.valid() { return a; }
        let min_x = a.min_x.min(b.min_x);
        let min_y = a.min_y.min(b.min_y);
        let max_x = (a.min_x + a.w).max(b.min_x + b.w);
        let max_y = (a.min_y + a.h).max(b.min_y + b.h);
        let w = (max_x - min_x).max(2.0);
        let h = (max_y - min_y).max(2.0);
        if !w.is_finite() || !h.is_finite() {
            return Self::default();
        }
        Self {
            min_x,
            min_y,
            w,
            h,
            cx: min_x + w * 0.5,
            cy: min_y + h * 0.5,
        }
    }
}

/// 将 2D 角度坐标映射到画布像素的自适应缩放比例（对齐 RefleK's `fitScale`）。
#[inline]
pub fn trace_fit_scale(canvas_w: f32, canvas_h: f32, bounds: TraceBounds2D, zoom: f32) -> f32 {
    if !bounds.valid() || !canvas_w.is_finite() || !canvas_h.is_finite()
        || canvas_w <= 0.0 || canvas_h <= 0.0 || !zoom.is_finite()
    {
        return 1.0;
    }
    let pad = 16.0;
    let sx = (canvas_w - pad * 2.0).max(16.0) / bounds.w.max(0.1);
    let sy = (canvas_h - pad * 2.0).max(16.0) / bounds.h.max(0.1);
    let scale = sx.min(sy) * 0.90 * zoom.clamp(0.2, 40.0);
    if scale.is_finite() && scale > 0.0 { scale } else { 1.0 }
}

/// 2D 轨迹上的离散战斗事件点（命中 / 空枪 / 击杀）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TraceEventPoint2D {
    pub t_ms: f32,
    pub x: f32,
    pub y: f32,
    pub event_kind: u8,
    pub target_uid: u16,
}

/// 单次击杀的甩枪路径形态分类（对齐 RefleK's 鼠标轨迹分析）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KillTraceClassification {
    /// 最佳瞄准：直接接近且无明显过冲或多次欠冲补拉
    Optimal,
    /// 过度瞄准：越过击杀终点后出现回拉修正
    Overshoot,
    /// 瞄准不足：提前减速并出现多次纵向微调补拉
    Undershoot,
    /// 证据不足（窗口过短或采样点太少）
    Unknown,
}

/// 单次击杀对应的 2D 轨迹分析段。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KillTraceSegment2D {
    pub kill_idx: usize,
    pub start_ms: f32,
    pub end_ms: f32,
    pub start_idx: usize,
    pub end_idx: usize,
    /// 路径效率（直线角位移 / 实际路径总角长，`0.0..=1.0`）
    pub efficiency: f32,
    /// 过冲角幅度（度）
    pub overshoot_deg: f32,
    /// 欠冲补拉角幅度（度）
    pub undershoot_deg: f32,
    pub classification: KillTraceClassification,
}

/// 全局递增的回放序列身份，避免用内存地址判断会话切换（原地覆写时地址不变）。
static NEXT_REPLAY_SEQUENCE_ID: AtomicU64 = AtomicU64::new(1);

/// 重建后的整局回放序列（GUI 只持有这一份派生数据，不再反复解码紧凑帧）。
#[derive(Debug, Clone, Default)]
pub struct ReplaySequence {
    /// 运行时单调递增身份（不序列化），用于检测同一内存槽位内的对比局切换。
    pub(crate) sequence_id: u64,
    pub scenario_name: String,
    pub duration_ms: u32,
    pub base_interval_ms: u16,
    pub frames: Vec<ResolvedFrame>,
    /// 相机稀疏关键帧 `(t_offset_ms, world_pos_cm)`，首项恒为 `(0, origin)`
    pub cam_keys: Vec<(u32, [f32; 3])>,
    pub catalog: Vec<ReplayTargetMeta>,
    pub events: Vec<ReplayCombatEvent>,
    /// 侧车是否因 160s 上限丢弃了更早帧（GUI 需提示仅展示最近一段）。
    pub is_truncated_window: bool,
    /// 可选的 `.sce` 场景几何块列表
    pub map_boxes: Vec<ReplayMapBox>,
    /// `.sce` 场景几何的**显式诊断状态**（`None` = 未探测 / 侧车自带几何）。
    ///
    /// 生产链路（`src/gui/app.rs`）加载侧车后必须写入本字段，回放页据此提示
    /// 「新版 JSON `[Map Data]` 不支持 → 3D 背景降级为自适应靶室」，
    /// **禁止**把空 `map_boxes` 静默当成「没有几何」。
    pub map_status: Option<ScenarioMapStatus>,
    /// 预计算的 3D 靶室空间包围盒（贴合本局相机与所有靶标活动范围）
    pub room_bounds: Option<RoomBoundsCm>,
    /// RefleK's 风格 2D 连续解卷绕轨迹序列（与 `frames` 等长）
    pub trace_2d: Vec<TracePoint2D>,
    /// 2D 轨迹空间包围盒
    pub trace_2d_bounds: TraceBounds2D,
    /// 对齐后的 2D 事件标记点
    pub trace_2d_events: Vec<TraceEventPoint2D>,
    /// 按击杀事件分段计算的 2D 轨迹形态分析结果
    pub trace_2d_kills: Vec<KillTraceSegment2D>,
    pub(crate) view_speed: super::official_detail::view_speed::ViewSpeed,
    pub(crate) performance: ReplayPerformance,
    pub(crate) source_start_ms: Option<u32>,
    pub(crate) spatial_overlay: crate::gui::replay_spatial_overlay::SpatialShotOverlayData,
    pub(crate) count_timeline: Option<std::sync::Arc<crate::types::LocalCountTimeline>>,
}

/// 居中平滑表现曲线的单个采样点。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PerfSample {
    pub t_ms: f32,
    pub norm_y: f32,
    pub raw_value: f32,
}

/// 进度条蓝色表现曲线与「最佳 5s / 最差 5s」跳转锚点。
#[derive(Debug, Clone, Default)]
pub(crate) struct ReplayPerformance {
    /// 按连续采集段切分的平滑曲线（段间不连线）
    pub segments: Vec<Vec<PerfSample>>,
    /// 扁平化 `(t_ms, norm_y)` 视图，便于快速检查首尾与单测
    pub samples: Vec<(f32, f32)>,
    /// true = 跟枪加权在靶率（0..1）；false = 点击加权净得分速率（分/秒）
    pub is_beam: bool,
    pub peak: Option<f32>,
    pub low: Option<f32>,
}

/// 精确计算中心在 `t`、半宽 `h` 的三角核 `max(0, 1 - |u|/h)` 在 `[seg_start, seg_end]` 内的积分面积（秒）。
fn triangular_kernel_area_sec(t: f32, h: f32, seg_start: f32, seg_end: f32) -> f32 {
    if h <= 0.0 || seg_end <= seg_start {
        return 0.0;
    }
    let a = seg_start.max(t - h);
    let b = seg_end.min(t + h);
    if b <= a {
        return 0.0;
    }
    let mut area_ms = 0.0_f32;
    // 左半侧 [a, min(b, t)]
    let left_end = b.min(t);
    if left_end > a {
        let u0 = a - t;
        let u1 = left_end - t;
        area_ms += (u1 - u0) + (u1 * u1 - u0 * u0) / (2.0 * h);
    }
    // 右半侧 [max(a, t), b]
    let right_start = a.max(t);
    if b > right_start {
        let u0 = right_start - t;
        let u1 = b - t;
        area_ms += (u1 - u0) - (u1 * u1 - u0 * u0) / (2.0 * h);
    }
    (area_ms / 1000.0).max(0.0)
}

impl ReplayPerformance {
    /// 按时刻查询平滑曲线的原始读数（跟枪为 0..1 在靶率，点击为分/秒），支持段内线性插值。
    pub(crate) fn value_at_ms(&self, t_ms: f32) -> Option<f32> {
        for seg in &self.segments {
            let (Some(first), Some(last)) = (seg.first(), seg.last()) else {
                continue;
            };
            if t_ms < first.t_ms - 250.0 || t_ms > last.t_ms + 250.0 {
                continue;
            }
            if t_ms <= first.t_ms {
                return Some(first.raw_value);
            }
            if t_ms >= last.t_ms {
                return Some(last.raw_value);
            }
            for pair in seg.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                if t_ms >= a.t_ms && t_ms <= b.t_ms {
                    let span = (b.t_ms - a.t_ms).max(1e-3);
                    let alpha = ((t_ms - a.t_ms) / span).clamp(0.0, 1.0);
                    return Some(a.raw_value + (b.raw_value - a.raw_value) * alpha);
                }
            }
        }
        None
    }

    pub fn build(seq: &ReplaySequence, beam: bool) -> Self {
        let mut out = Self {
            is_beam: beam,
            ..Default::default()
        };
        // Never materialize a dense plot across a corrupt multi-day clock.
        // The recorder normally retains 160 s. Allow up to an hour of coverage.
        const MAX_PLOT_SPAN_MS: u32 = 3_600_000;
        if seq.duration_ms == 0
            || seq.frames.iter().any(|f| !f.t_ms.is_finite() || f.t_ms < 0.0)
            || seq.frames.windows(2).any(|w| w[1].t_ms < w[0].t_ms)
        {
            return out;
        }

        let mut evidence = Vec::new();
        if beam {
            for f in &seq.frames {
                let Some((uid, pos)) = f.targets.iter().find(|(u, _)| *u == f.primary_uid) else {
                    continue;
                };
                let Some(meta) = seq.target_meta(*uid) else {
                    continue;
                };
                let (r, h) = collider_half_extent_cm(meta);
                let on = project_ray_to_target_plane(f.cam_pos, *pos, f.pitch_deg, f.yaw_deg)
                    .is_some_and(|off| {
                        crate::math::projection_3d::compute_shape_normalized_radius(
                            (off.x / r) as f64,
                            (off.y / h) as f64,
                            r as f64,
                            h as f64,
                            meta.collider_kind,
                        ) <= 1.0
                    });
                evidence.push((f.t_ms, if on { 1.0 } else { 0.0 }));
            }
        } else {
            // 命中和紧随其后的击杀属于同一发。只有纯击杀旧侧车才按击杀计分。
            let has_shots = seq.events.iter().any(|e| matches!(e.event_kind, 0 | 1));
            for e in &seq.events {
                let value = match e.event_kind {
                    0 => -0.5,
                    1 => 1.0,
                    2 if !has_shots => 1.0,
                    _ => continue,
                };
                evidence.push((e.t_offset_ms as f32, value));
            }
        }
        evidence.sort_by(|a, b| a.0.total_cmp(&b.0));

        // 1. 先按连续采集段切分（相邻帧间隔 > 1000ms 视作中断），曲线与最佳/最差 5s 选窗共用同一语义
        let dur_f = seq.duration_ms as f32;
        let mut frame_runs: Vec<(f32, f32)> = Vec::new();
        if let Some(first_f) = seq.frames.first() {
            let mut run_start = first_f.t_ms.clamp(0.0, dur_f);
            let mut prev_t = run_start;
            for f in seq.frames.iter().skip(1) {
                let t = f.t_ms.clamp(0.0, dur_f);
                if t - prev_t > 1000.0 {
                    if prev_t > run_start + 1.0 {
                        frame_runs.push((run_start, prev_t));
                    }
                    run_start = t;
                }
                prev_t = t;
            }
            if prev_t > run_start + 1.0 {
                frame_runs.push((run_start, prev_t));
            }
        } else if !beam && !evidence.is_empty() {
            frame_runs.push((0.0, dur_f));
        }
        let total_covered_ms: f32 = frame_runs.iter().map(|(a, b)| b - a).sum();
        if frame_runs.is_empty() || total_covered_ms > MAX_PLOT_SPAN_MS as f32 {
            return out;
        }

        // 2. 工具栏「最佳 5s / 最差 5s」仅在连续采集段内滑动 5000ms 前向窗口，
        //    不将断采区间当作零分，同时保留有连续有效帧但未开火的点击零分窗口。
        if !evidence.is_empty() && (10_000.0..=MAX_PLOT_SPAN_MS as f32).contains(&total_covered_ms) {
            let mut win_samples: Vec<(f32, f32)> = Vec::new();
            for &(run_start_f, run_end_f) in &frame_runs {
                let run_start = run_start_f.max(0.0) as u32;
                let run_end = (run_end_f.ceil() as u32).min(seq.duration_ms);
                if run_end.saturating_sub(run_start) < 5000 {
                    continue;
                }
                let start_idx = evidence.partition_point(|e| e.0 < run_start as f32);
                let (mut lo, mut hi, mut sum) = (start_idx, start_idx, 0.0);
                for a in (run_start..=run_end - 5000).step_by(500) {
                    let b = a + 5000;
                    while hi < evidence.len()
                        && (evidence[hi].0 < b as f32
                            || (b == run_end && evidence[hi].0 == b as f32))
                    {
                        sum += evidence[hi].1;
                        hi += 1;
                    }
                    while lo < hi && evidence[lo].0 < a as f32 {
                        sum -= evidence[lo].1;
                        lo += 1;
                    }
                    if !beam || hi > lo {
                        win_samples
                            .push((a as f32, if beam { sum / (hi - lo) as f32 } else { sum }));
                    }
                }
            }
            let min = win_samples
                .iter()
                .copied()
                .min_by(|a, b| a.1.total_cmp(&b.1));
            let max = win_samples
                .iter()
                .copied()
                .max_by(|a, b| a.1.total_cmp(&b.1));
            if let (Some((low_t, _)), Some((peak_t, _))) = (min, max) {
                out.low = Some(low_t);
                out.peak = Some(peak_t);
            }
        }

        const STEP_MS: f32 = 250.0;
        let half_w = if beam { 1000.0_f32 } else { 1500.0_f32 };

        // Sorted slices keep the original summation order without cloning or
        // rescanning a full 500 Hz run at every plot sample.
        let segment_evidence = |start: f32, end: f32| {
            let lo = evidence.partition_point(|e| e.0 < start - 1e-3);
            let hi = evidence.partition_point(|e| e.0 <= end + 1e-3);
            &evidence[lo..hi]
        };
        fn kernel_evidence(ev: &[(f32, f32)], t: f32, half: f32) -> &[(f32, f32)] {
            let lo = ev.partition_point(|e| t - e.0 >= half);
            let hi = ev.partition_point(|e| e.0 - t < half);
            &ev[lo..hi]
        }
        let build_grid = |seg_start: f32, seg_end: f32| -> Vec<f32> {
            let mut grid = Vec::new();
            let mut t = seg_start;
            while t < seg_end - 1.0 {
                grid.push(t);
                t += STEP_MS;
            }
            grid.push(seg_end);
            grid
        };

        if beam {
            for (seg_start, seg_end) in frame_runs {
                let seg_ev = segment_evidence(seg_start, seg_end);
                let mut cur_seg = Vec::new();
                for t in build_grid(seg_start, seg_end) {
                    let mut num = 0.0_f32;
                    let mut den = 0.0_f32;
                    for &(et, val) in kernel_evidence(seg_ev, t, half_w) {
                        let d = (et - t).abs();
                        if d < half_w {
                            let w = 1.0 - d / half_w;
                            num += w * val;
                            den += w;
                        }
                    }
                    if den > 1e-6 {
                        let ratio = (num / den).clamp(0.0, 1.0);
                        cur_seg.push(PerfSample {
                            t_ms: t,
                            norm_y: ratio,
                            raw_value: ratio,
                        });
                    } else if !cur_seg.is_empty() {
                        out.segments.push(std::mem::take(&mut cur_seg));
                    }
                }
                if !cur_seg.is_empty() {
                    out.segments.push(cur_seg);
                }
            }
        } else {
            let mut raw_runs: Vec<Vec<(f32, f32)>> = Vec::with_capacity(frame_runs.len());
            let mut max_abs = 0.0_f32;
            for (seg_start, seg_end) in frame_runs {
                let seg_ev = segment_evidence(seg_start, seg_end);
                let mut cur_raw = Vec::new();
                for t in build_grid(seg_start, seg_end) {
                    let area_sec = triangular_kernel_area_sec(t, half_w, seg_start, seg_end);
                    if area_sec <= 1e-6 {
                        continue;
                    }
                    let mut num = 0.0_f32;
                    for &(et, val) in kernel_evidence(seg_ev, t, half_w) {
                        let d = (et - t).abs();
                        if d < half_w {
                            num += (1.0 - d / half_w) * val;
                        }
                    }
                    let rate = num / area_sec;
                    max_abs = max_abs.max(rate.abs());
                    cur_raw.push((t, rate));
                }
                if !cur_raw.is_empty() {
                    raw_runs.push(cur_raw);
                }
            }
            for run in raw_runs {
                let seg = run
                    .into_iter()
                    .map(|(t, rate)| PerfSample {
                        t_ms: t,
                        norm_y: if max_abs > 1e-6 {
                            (0.5 + 0.5 * (rate / max_abs)).clamp(0.0, 1.0)
                        } else {
                            0.5
                        },
                        raw_value: rate,
                    })
                    .collect();
                out.segments.push(seg);
            }
        }

        out.samples = out
            .segments
            .iter()
            .flat_map(|seg| seg.iter().map(|s| (s.t_ms, s.norm_y)))
            .collect();
        out
    }
}

/// 判断 `.sce` 几何块是否属于本局可玩空间。
///
/// KovaaK's 很多场景的 `[Map Data]` 带 10m 级天空盒/背景巨板；若把它们并入靶室包围盒，
/// 地板会瞬间掉到 -10m，3D 背景比例完全失真。这里按相机首帧做一次局部过滤。
fn is_local_map_box(b: &ReplayMapBox, cam0: [f32; 3]) -> bool {
    let midpoint = |i: usize| (i64::from(b.min_cm[i]) + i64::from(b.max_cm[i])) as f32 * 0.5;
    let (cx, cy, cz) = (midpoint(0), midpoint(1), midpoint(2));
    (cx - cam0[0]).abs() <= 2_500.0
        && (cy - cam0[1]).abs() <= 2_500.0
        && cz >= cam0[2] - 600.0
        && cz <= cam0[2] + 900.0
}

impl ReplaySequence {
    /// 从侧车文件结构重建序列（O(帧数 × 目标数)）。
    pub fn build(replay: &SessionReplayData) -> Self {
        // Bound expansion of a single inherited alive list across a long replay.
        // Retain up to ten minutes at 500 Hz, well above the recorder's 160 s.
        const MAX_ROWS: usize = 300_001;
        let sequence_id = NEXT_REPLAY_SEQUENCE_ID.fetch_add(1, Ordering::Relaxed);
        let unsupported = || Self { sequence_id, ..Self::default() };
        if replay.frames.len() > MAX_ROWS || replay.events.len() > MAX_ROWS
            || replay.cam_keys.len() > MAX_ROWS || replay.target_catalog.len() > 65_536
        {
            return unsupported();
        }
        let mut remaining_targets = MAX_ROWS * crate::types::MAX_TRACKED_BOTS;
        let mut anchors = HashMap::new();
        for meta in &replay.target_catalog {
            anchors.entry(meta.target_uid).or_insert(meta.anchor_pos_cm);
        }
        let mut frames = Vec::with_capacity(replay.frames.len());
        let mut alive: Vec<u16> = Vec::new();
        let mut last_t: u32 = 0;
        let mut cam_idx = 0usize;
        let mut last_target_deltas: HashMap<u16, [i32; 3]> = HashMap::new();

        let mut cam_keys: Vec<(u32, [f32; 3])> = replay
            .cam_keys
            .iter()
            .map(|(t, p)| (*t, [p[0] as f32, p[1] as f32, p[2] as f32]))
            .collect();
        if cam_keys.is_empty() {
            let origin = [
                replay.cam_origin_cm[0] as f32,
                replay.cam_origin_cm[1] as f32,
                replay.cam_origin_cm[2] as f32,
            ];
            cam_keys.push((0, origin));
        }
        cam_keys.sort_by_key(|(t, _)| *t);

        for frame in &replay.frames {
            last_t = last_t.saturating_add(frame.dt_ms() as u32);
            if !frame.alive_uids().is_empty() {
                if frame.alive_uids().len() > 65_536 {
                    return unsupported();
                }
                alive.clear();
                alive.extend_from_slice(frame.alive_uids());
                alive.sort_unstable();
                alive.dedup();
            }

            // 零阶保持：只有本帧出现的目标才更新偏移；其余目标沿用上一帧的位置。
            for &(u, dx, dy, dz) in frame.moved_deltas() {
                last_target_deltas.insert(u, [dx as i32, dy as i32, dz as i32]);
            }

            // 相机关键帧：时间不晚于当前帧的最后一个
            while let Some(next) = cam_keys.get(cam_idx + 1) {
                if next.0 <= last_t {
                    cam_idx += 1;
                } else {
                    break;
                }
            }
            let cam_pos = cam_keys
                .get(cam_idx)
                .map(|(_, p)| *p)
                .unwrap_or([0.0; 3]);

            if alive.len() > remaining_targets || alive.len() > 1024 {
                return unsupported();
            }
            remaining_targets -= alive.len();
            let mut targets = Vec::with_capacity(alive.len());
            for &uid in &alive {
                let mut pos = anchors.get(&uid).copied().unwrap_or([0; 3]);
                if let Some(&[dx, dy, dz]) = last_target_deltas.get(&uid) {
                    pos[0] = pos[0].saturating_add(dx);
                    pos[1] = pos[1].saturating_add(dy);
                    pos[2] = pos[2].saturating_add(dz);
                }
                targets.push((
                    uid,
                    [pos[0] as f32, pos[1] as f32, pos[2] as f32],
                ));
            }

            frames.push(ResolvedFrame {
                t_ms: last_t as f32,
                cam_pos,
                pitch_deg: frame.pitch_deg(),
                yaw_deg: frame.yaw_deg(),
                primary_uid: frame.primary_uid(),
                targets,
            });
        }

        let mut events = replay.events.clone();
        let out_of_range = align_events_to_frames(&frames, &mut events);
        let spatial_overlay =
            crate::gui::replay_spatial_overlay::build_spatial_shot_overlay_with_exclusions(
                &frames,
                &replay.target_catalog,
                &events,
                &out_of_range,
                replay.is_truncated_window,
            );

        let room_bounds = Self::compute_room_bounds(
            &frames,
            &cam_keys,
            &replay.target_catalog,
            &replay.map_boxes,
        );
        let trace_2d = build_trace_2d_points(&frames);
        let trace_2d_bounds = TraceBounds2D::from_points(&trace_2d);
        let trace_2d_events = build_trace_2d_events(&frames, &trace_2d, &events);
        let trace_2d_kills = analyze_trace_2d_kills(&trace_2d, &events);

        Self {
            sequence_id,
            scenario_name: replay.scenario_name.clone(),
            duration_ms: replay.duration_ms,
            base_interval_ms: replay.base_interval_ms,
            frames,
            cam_keys,
            catalog: replay.target_catalog.clone(),
            events,
            is_truncated_window: replay.is_truncated_window,
            map_boxes: replay.map_boxes.clone(),
            map_status: (!replay.map_boxes.is_empty()).then_some(ScenarioMapStatus::Parsed),
            room_bounds,
            trace_2d,
            trace_2d_bounds,
            trace_2d_events,
            trace_2d_kills,
            view_speed: super::official_detail::view_speed::from_replay(replay),
            performance: ReplayPerformance::default(),
            source_start_ms: replay.source_start_ms,
            spatial_overlay,
            count_timeline: replay.count_timeline.clone().map(std::sync::Arc::new),
        }
    }

    /// 根据本局相机轨迹与所有靶标的真实三维包络，构建贴合 KovaaK's 靶场的 3D 房间包围盒。
    ///
    /// - 对 `1wall 6targets` / `Tile Frenzy` 等前向静态靶墙：靶标集中在前方平面，后墙即贴在最远靶标后方 `+120 cm` 处，
    ///   让靶球/方块视觉上正好贴在 KovaaK's 靶墙网格前；
    /// - 对 `SmoothBot` / `Air` / `Controlsphere` 等环绕跟枪靶场：四壁与地板自动包裹全部靶标运动轨迹与玩家站位。
    fn compute_room_bounds(
        frames: &[ResolvedFrame],
        cam_keys: &[(u32, [f32; 3])],
        catalog: &[ReplayTargetMeta],
        map_boxes: &[ReplayMapBox],
    ) -> Option<RoomBoundsCm> {
        let cam0 = cam_keys.first().map(|(_, p)| *p).unwrap_or([0.0, 0.0, 100.0]);
        let mut min_x = cam0[0] - 250.0;
        let mut max_x = cam0[0] + 800.0;
        let mut min_y = cam0[1] - 600.0;
        let mut max_y = cam0[1] + 600.0;
        // 玩家视线高度通常在地板上方 100~170cm
        let mut min_z = cam0[2] - 160.0;
        let mut max_z = cam0[2] + 450.0;

        for (_, p) in cam_keys {
            min_x = min_x.min(p[0] - 220.0);
            max_x = max_x.max(p[0] + 220.0);
            min_y = min_y.min(p[1] - 220.0);
            max_y = max_y.max(p[1] + 220.0);
            min_z = min_z.min(p[2] - 160.0);
            max_z = max_z.max(p[2] + 260.0);
        }

        for b in map_boxes.iter().filter(|b| is_local_map_box(b, cam0)) {
            min_x = min_x.min(b.min_cm[0] as f32);
            max_x = max_x.max(b.max_cm[0] as f32);
            min_y = min_y.min(b.min_cm[1] as f32);
            max_y = max_y.max(b.max_cm[1] as f32);
            min_z = min_z.min(b.min_cm[2] as f32);
            max_z = max_z.max(b.max_cm[2] as f32);
        }

        // 抽样遍历帧序列中的真实目标位置（步长 4 帧，兼顾精度与 O(1) 级构建速度）
        let stride = (frames.len() / 400).max(1);
        for f in frames.iter().step_by(stride) {
            for &(uid, pos) in &f.targets {
                let (r, h) = catalog
                    .iter()
                    .find(|m| m.target_uid == uid)
                    .map(collider_half_extent_cm)
                    .unwrap_or((45.0, 45.0));
                // 墙面贴在目标后缘外侧约 1.2R 处，使 1wall 靶体具有清晰的墙面参照
                let pad_xy = (r * 1.35).max(80.0);
                let pad_z = (h * 1.35).max(80.0);
                min_x = min_x.min(pos[0] - pad_xy);
                max_x = max_x.max(pos[0] + pad_xy);
                min_y = min_y.min(pos[1] - pad_xy);
                max_y = max_y.max(pos[1] + pad_xy);
                min_z = min_z.min(pos[2] - pad_z);
                max_z = max_z.max(pos[2] + pad_z * 1.4);
            }
        }

        // 将边界对齐到 100cm 整数网格，使瓷砖接缝像 KovaaK's 一样严丝合缝
        let snap_floor = |v: f32, step: f32| (v / step).floor() * step;
        let snap_ceil = |v: f32, step: f32| (v / step).ceil() * step;
        let span_max = (max_x - min_x).max(max_y - min_y).max(max_z - min_z);
        let tile_step_cm = if span_max > 3600.0 {
            300.0
        } else if span_max > 1800.0 {
            200.0
        } else {
            150.0
        };

        Some(RoomBoundsCm {
            min_x: snap_floor(min_x, tile_step_cm),
            max_x: snap_ceil(max_x, tile_step_cm),
            min_y: snap_floor(min_y, tile_step_cm),
            max_y: snap_ceil(max_y, tile_step_cm),
            min_z: snap_floor(min_z, tile_step_cm),
            max_z: snap_ceil(max_z, tile_step_cm),
            tile_step_cm,
        })
    }

    /// 注入 `.sce` 场景静态几何块并立即重算靶室包围盒。
    ///
    /// 旧 `.replay.json` 里 `map_boxes` 为空时，GUI 在加载侧车后调用本方法动态补齐，
    /// 无需重写历史侧车文件。
    pub fn set_map_boxes(&mut self, map_boxes: Vec<ReplayMapBox>) {
        self.room_bounds = Self::compute_room_bounds(
            &self.frames,
            &self.cam_keys,
            &self.catalog,
            &map_boxes,
        );
        self.map_boxes = map_boxes;
    }

    /// 注入 `.sce` 场景加载结果（几何 + 显式诊断状态）。
    ///
    /// 几何非空时立即重算靶室包围盒；几何为空时**保留**原有自适应靶室，
    /// 但必须把 `status` 落到 [`Self::map_status`]，由回放页显式提示降级原因
    /// （`UnsupportedFormat` / `Empty` / `NotFound`），禁止静默降级。
    pub fn set_map_load(&mut self, load: ScenarioMapLoad) {
        if !load.boxes.is_empty() {
            self.set_map_boxes(load.boxes);
        }
        self.map_status = Some(load.status);
    }

    /// 3D 背景几何是否处于「显式降级」状态（用于回放页提示）。
    pub fn map_is_degraded(&self) -> bool {
        matches!(
            self.map_status,
            Some(ScenarioMapStatus::UnsupportedFormat | ScenarioMapStatus::Empty)
        )
    }

    /// 是否可用于绘制（至少有 2 帧）
    #[inline]
    pub(crate) fn shot_time_ms(
        &self,
        id: u32,
        report: &crate::types::AiCoachSessionReport,
    ) -> Option<f32> {
        let shot = report.shot_events.get(id.checked_sub(1)? as usize)
            .filter(|s| s.shot_id == id)
            .or_else(|| report.shot_events.iter().find(|s| s.shot_id == id));
        if let Some(s) = shot {
            // 若旧版截短侧车没有精确前缀，用报告时长与侧车时长还原保留窗口。
            let offset = self.source_start_ms.map(|ms| ms as f64).unwrap_or_else(|| {
                if self.is_truncated_window {
                    (report.session_meta.duration_sec * 1000.0 - self.duration_ms as f64).max(0.0)
                } else {
                    0.0
                }
            });
            let t = (s.t_ms - offset) as f32;
            return (0.0..=self.duration_ms as f32).contains(&t).then_some(t);
        }
        if self.is_truncated_window
            || self.source_start_ms.unwrap_or(0) > 0
            || !report.shot_events.is_empty()
            || report.is_beam_tracking_session
        {
            return None;
        }
        let ic = &report.session_meta.integrity_check;
        if ic.frame_analysis_unavailable() || ic.opening_baseline_compensated_fired > 0 {
            return None;
        }
        if !self.scenario_name.is_empty()
            && !report.session_meta.scenario_name.is_empty()
            && crate::gui::data::normalize_scenario_key(&self.scenario_name)
                != crate::gui::data::normalize_scenario_key(&report.session_meta.scenario_name)
        {
            return None;
        }
        let expected_shots = if ic.official_shots_fired > 0 && ic.telemetry_shots_fired > 0 {
            if ic.official_shots_fired != ic.telemetry_shots_fired {
                return None;
            }
            ic.official_shots_fired
        } else {
            ic.official_shots_fired.max(ic.telemetry_shots_fired)
        };
        if expected_shots == 0 {
            return None;
        }
        let mut prev_t: Option<u32> = None;
        let mut shot_count: u32 = 0;
        let mut target_t: Option<f32> = None;
        for ev in self.events.iter().filter(|e| matches!(e.event_kind, 0 | 1)) {
            if prev_t.is_some_and(|p| ev.t_offset_ms < p) || ev.t_offset_ms > self.duration_ms {
                return None;
            }
            prev_t = Some(ev.t_offset_ms);
            shot_count = shot_count.saturating_add(1);
            if shot_count == id {
                target_t = Some(ev.t_offset_ms as f32);
            }
        }
        (shot_count == expected_shots)
            .then_some(target_t)
            .flatten()
    }

/// 将整局秒级窗口 `[start_sec, end_sec]` 映射到当前回放侧车的局部毫秒区间。
    ///
    /// 与 [`Self::shot_time_ms`] 共用 `source_start_ms` / 旧版截短侧车偏移规则。
    /// 若窗口完全落在侧车保留范围之外（或有效长度不足 50ms），返回 `None`。
    pub(crate) fn window_time_ms(
        &self,
        start_sec: u32,
        end_sec: u32,
        report: &crate::types::AiCoachSessionReport,
    ) -> Option<(f32, f32)> {
        if end_sec <= start_sec {
            return None;
        }
        let offset = self.source_start_ms.map(|ms| ms as f64).unwrap_or_else(|| {
            if self.is_truncated_window {
                (report.session_meta.duration_sec * 1000.0 - self.duration_ms as f64).max(0.0)
            } else {
                0.0
            }
        });
        let raw_start = start_sec as f64 * 1000.0 - offset;
        let raw_end = end_sec as f64 * 1000.0 - offset;
        let dur = self.duration_ms as f64;
        if raw_end <= 0.0 || raw_start >= dur {
            return None;
        }
        // Rounding a large start to f32 first can put the lower clamp bound
        // above the exact u32 duration, even when raw_start < dur.
        let start = raw_start.clamp(0.0, dur);
        let s = start as f32;
        let e = raw_end.clamp(start, dur) as f32;
        (e > s + 50.0).then_some((s, e))
    }

    pub fn is_playable(&self) -> bool {
        self.frames.len() >= 2 && self.duration_ms > 0
            && self.frames[0].t_ms < self.frames[self.frames.len() - 1].t_ms
    }

    /// 按 UID 查询目标几何元数据
    #[inline]
    pub fn target_meta(&self, uid: u16) -> Option<&ReplayTargetMeta> {
        if uid == 0 {
            return None;
        }
        self.catalog.iter().find(|m| m.target_uid == uid)
    }

    /// 在任意浮点播放时间上插值出瞬时状态（`sample_replay_at` 的便捷入口）。
    pub fn sample_at(&self, playhead_ms: f32) -> Option<InterpolatedFrame> {
        sample_replay_at(self, playhead_ms)
    }

    /// 采样帧率（Hz），用于 HUD 显示
    #[inline]
    pub fn sample_rate_hz(&self) -> f32 {
        1000.0 / self.base_interval_ms.max(1) as f32
    }

    /// 将毫秒时间戳换算为 CS2 Demo 风格的 Tick 序号（基于 `base_interval_ms`，默认 125 Hz = 8 ms/tick）。
    #[inline]
    pub fn tick_at_ms(&self, t_ms: f32) -> u32 {
        let step = self.base_interval_ms.max(1) as f32;
        (t_ms.max(0.0) / step).round() as u32
    }

    /// 总 Tick 数
    #[inline]
    pub fn total_ticks(&self) -> u32 {
        self.tick_at_ms(self.duration_ms as f32)
    }

    /// 查询从当前播放时间 `playhead_ms` 往后**即将发生的下一次击杀事件** `(t_offset_ms, target_uid)`。
    ///
    /// 用于绘制「准心 → 下一个被击杀目标」的引导线。
    pub fn next_kill_event(&self, playhead_ms: f32) -> Option<&ReplayCombatEvent> {
        let t_now = playhead_ms.max(0.0);
        self.events
            .iter()
            .find(|e| e.event_kind == 2 && (e.t_offset_ms as f32) > t_now)
    }

    /// 在任意浮点播放时间上线性插值出 2D 轨迹点。
    pub fn sample_trace_2d_at(&self, playhead_ms: f32) -> Option<TracePoint2D> {
        sample_trace_2d_slice(&self.trace_2d, playhead_ms)
    }

    /// 二分查找首个 `t_ms >= target_ms` 的 2D 轨迹点索引。
    #[inline]
    pub fn trace_2d_index_at(&self, target_ms: f32) -> usize {
        self.trace_2d.partition_point(|p| p.t_ms < target_ms)
    }

    /// 将 3D 世界目标体投影到 RefleK's 2D 连续偏航/俯仰角度平面上。
    ///
    /// 返回 `(center_x, center_y, ang_rx_deg, ang_ry_deg)`。
    pub fn project_target_to_trace_2d(
        frame: &InterpolatedFrame,
        cur_x: f32,
        target_pos: [f32; 3],
        half_w_cm: f32,
        half_h_cm: f32,
    ) -> Option<(f32, f32, f32, f32)> {
        if ![cur_x, frame.yaw_deg, half_w_cm, half_h_cm].into_iter().all(f32::is_finite)
            || half_w_cm <= 0.0 || half_h_cm <= 0.0
        {
            return None;
        }
        let rel = sub3(target_pos, frame.cam_pos);
        let dist = dot3(rel, rel).sqrt();
        if !dist.is_finite() || dist <= 1.0 {
            return None;
        }
        let target_yaw = rel[1].atan2(rel[0]).to_degrees();
        let target_pitch = (rel[2] / dist).clamp(-1.0, 1.0).asin().to_degrees();
        let tx = cur_x + wrap_angle_180(target_yaw - frame.yaw_deg);
        let ty = -target_pitch;
        let cos_p = target_pitch.to_radians().cos().abs().max(0.35);
        let ang_rx = (half_w_cm.atan2(dist).to_degrees() / cos_p).max(0.15);
        let ang_ry = half_h_cm.atan2(dist).to_degrees().max(0.15);
        Some((tx, ty, ang_rx, ang_ry))
    }

    /// 解析当前帧应当被「准心引导线」连接的目标 `(target_uid, world_pos_cm, is_next_kill)`：
    /// 1. 优先查找 `next_kill_event(frame.t_ms)` 对应的 `target_uid`，若该目标在当前帧已存活，直接锁定它（`is_next_kill = true`）；
    /// 2. 若下一击杀目标尚未在当前帧刷新（或本局为 0 杀纯跟枪局），平滑回退到当前帧距准星最近的主目标 `frame.primary_uid`（`is_next_kill = false`）。
    pub fn resolve_guide_target(&self, frame: &InterpolatedFrame) -> Option<(u16, [f32; 3], bool)> {
        if let Some(kill_ev) = self.next_kill_event(frame.t_ms) {
            if let Some(pos) = frame.target_pos(kill_ev.target_uid) {
                return Some((kill_ev.target_uid, pos, true));
            }
        }
        if frame.primary_uid != 0 {
            if let Some(pos) = frame.target_pos(frame.primary_uid) {
                return Some((frame.primary_uid, pos, false));
            }
        }
        None
    }
}

/// 角度最短路径线性插值（处理 `-180°/ +180°` 边界跨越）。
#[inline]
pub fn lerp_angle_deg(a: f32, b: f32, t: f32) -> f32 {
    if !a.is_finite() || !b.is_finite() || !t.is_finite() {
        return 0.0;
    }
    let (a, b) = (reduce_large_angle(a), reduce_large_angle(b));
    let mut diff = (b - a) % 360.0;
    if diff > 180.0 {
        diff -= 360.0;
    } else if diff < -180.0 {
        diff += 360.0;
    }
    let angle = a + diff * t;
    if angle.is_finite() { angle } else { a }
}

/// 根据任意浮点播放时间插值出瞬时 3D 状态。
pub fn sample_replay_at(seq: &ReplaySequence, playhead_ms: f32) -> Option<InterpolatedFrame> {
    if seq.frames.is_empty() || !playhead_ms.is_finite() {
        return None;
    }
    let clamped_t = playhead_ms.clamp(0.0, seq.duration_ms as f32);
    let idx = seq
        .frames
        .partition_point(|f| f.t_ms <= clamped_t)
        .saturating_sub(1);
    let f0 = &seq.frames[idx];
    let f1 = seq.frames.get(idx + 1).unwrap_or(f0);

    if ![f0.t_ms, f1.t_ms, f0.pitch_deg, f1.pitch_deg, f0.yaw_deg, f1.yaw_deg]
        .into_iter().all(f32::is_finite) || f1.t_ms < f0.t_ms
    {
        return None;
    }
    let span = f1.t_ms - f0.t_ms;
    let alpha = if span > 0.001 {
        ((clamped_t - f0.t_ms) / span).clamp(0.0, 1.0)
    } else {
        0.0
    };

    let lerp3 = |a: [f32; 3], b: [f32; 3]| -> [f32; 3] {
        [
            a[0] + (b[0] - a[0]) * alpha,
            a[1] + (b[1] - a[1]) * alpha,
            a[2] + (b[2] - a[2]) * alpha,
        ]
    };

    let cam_pos = lerp3(f0.cam_pos, f1.cam_pos);
    if !cam_pos.into_iter().all(f32::is_finite) {
        return None;
    }
    let pitch_deg = lerp_angle_deg(f0.pitch_deg, f1.pitch_deg, alpha);
    let yaw_deg = lerp_angle_deg(f0.yaw_deg, f1.yaw_deg, alpha);

    let mut targets = Vec::with_capacity(f0.targets.len());
    for &(uid, p0) in &f0.targets {
        let pos = match f1.targets.iter().find(|(u, _)| *u == uid) {
            Some(&(_, p1)) if !is_target_respawn_teleport(p0, p1, span) => lerp3(p0, p1),
            // 击杀瞬移重生或目标消失时禁止帧间插值：保持在原位直到下一帧瞬间切换/消失
            _ => p0,
        };
        if pos.into_iter().all(f32::is_finite) {
            targets.push((uid, pos));
        }
    }

    Some(InterpolatedFrame {
        t_ms: clamped_t,
        cam_pos,
        pitch_deg,
        yaw_deg,
        primary_uid: f0.primary_uid,
        targets,
    })
}

/// UE4 左手坐标系（+X 前, +Y 右, +Z 上）下的相机方向基向量 `(Forward, Right, Up)`。
#[inline]
pub fn camera_basis_ue4(pitch_deg: f32, yaw_deg: f32) -> ([f32; 3], [f32; 3], [f32; 3]) {
    if !pitch_deg.is_finite() || !yaw_deg.is_finite() {
        // Zero depth rejects the entire projection without fabricating a view.
        return ([0.0; 3], [0.0; 3], [0.0; 3]);
    }
    let (sp, cp) = reduce_large_angle(pitch_deg).to_radians().sin_cos();
    let (sy, cy) = reduce_large_angle(yaw_deg).to_radians().sin_cos();

    let forward = [cp * cy, cp * sy, sp];
    let right = [-sy, cy, 0.0];
    let up = [-sp * cy, -sp * sy, cp];
    (forward, right, up)
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// 3D 世界坐标 → egui 画布屏幕坐标（针孔相机，水平 FOV 决定焦距）。
pub fn project_world_to_screen(
    world_pt: [f32; 3],
    cam_pos: [f32; 3],
    pitch_deg: f32,
    yaw_deg: f32,
    hfov_deg: f32,
    viewport: Rect,
) -> Option<(Pos2, f32, f32)> {
    let rel = sub3(world_pt, cam_pos);
    let (fwd, right, up) = camera_basis_ue4(pitch_deg, yaw_deg);

    let depth = dot3(rel, fwd);
    if !depth.is_finite() || depth <= 10.0 {
        return None;
    }
    let cam_x = dot3(rel, right);
    let cam_y = dot3(rel, up);

    let focal_px = focal_length(viewport, hfov_deg)?;

    let screen_x = viewport.center().x + (cam_x / depth) * focal_px;
    let screen_y = viewport.center().y - (cam_y / depth) * focal_px;

    let p = Pos2::new(screen_x, screen_y);
    drawable_point(p).then_some((p, depth, focal_px))
}

/// 将 3D 世界空间线段 `[world_a, world_b]` 在相机近裁剪面 `depth = NEAR_PLANE_CM` 处做精确裁剪后再投影到屏幕。
///
/// 解决大尺寸墙壁、地面网格线或近距盒体一端在相机前方、一端延伸到相机背面时整条线无法绘制的问题。
pub fn project_world_segment_clipped(
    world_a: [f32; 3],
    world_b: [f32; 3],
    cam_pos: [f32; 3],
    pitch_deg: f32,
    yaw_deg: f32,
    hfov_deg: f32,
    viewport: Rect,
) -> Option<[Pos2; 2]> {
    let (fwd, right, up) = camera_basis_ue4(pitch_deg, yaw_deg);
    let to_cam = |pt: [f32; 3]| -> [f32; 3] {
        let rel = sub3(pt, cam_pos);
        [dot3(rel, right), dot3(rel, up), dot3(rel, fwd)]
    };

    let mut a = to_cam(world_a);
    let mut b = to_cam(world_b);
    if !a.into_iter().chain(b).all(f32::is_finite) || !(a[2] - b[2]).is_finite() {
        return None;
    }
    if a[2] < NEAR_PLANE_CM && b[2] < NEAR_PLANE_CM {
        return None;
    }
    if a[2] < NEAR_PLANE_CM {
        let t = (NEAR_PLANE_CM - a[2]) / (b[2] - a[2]);
        a = [
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            NEAR_PLANE_CM,
        ];
    } else if b[2] < NEAR_PLANE_CM {
        let t = (NEAR_PLANE_CM - b[2]) / (a[2] - b[2]);
        b = [
            b[0] + (a[0] - b[0]) * t,
            b[1] + (a[1] - b[1]) * t,
            NEAR_PLANE_CM,
        ];
    }

    let focal_px = focal_length(viewport, hfov_deg)?;
    let cx = viewport.center().x;
    let cy = viewport.center().y;

    let pa = Pos2::new(cx + (a[0] / a[2]) * focal_px, cy - (a[1] / a[2]) * focal_px);
    let pb = Pos2::new(cx + (b[0] / b[2]) * focal_px, cy - (b[1] / b[2]) * focal_px);
    (pa != pb && drawable_point(pa) && drawable_point(pb)).then_some([pa, pb])
}

/// 将 3D 世界空间凸多边形（如一面墙或地板四边形）在相机近裁剪面 `depth = NEAR_PLANE_CM` 处用
/// Sutherland-Hodgman 算法裁剪后投影为屏幕多边形顶点序列（顶点数 < 3 时返回空 `Vec`）。
pub fn project_world_polygon_clipped(
    poly: &[[f32; 3]],
    cam_pos: [f32; 3],
    pitch_deg: f32,
    yaw_deg: f32,
    hfov_deg: f32,
    viewport: Rect,
) -> Vec<Pos2> {
    let Some(focal_px) = focal_length(viewport, hfov_deg) else {
        return Vec::new();
    };
    if !(3..=4096).contains(&poly.len()) {
        return Vec::new();
    }
    let (fwd, right, up) = camera_basis_ue4(pitch_deg, yaw_deg);
    let cam_pts: Vec<[f32; 3]> = poly
        .iter()
        .map(|&pt| {
            let rel = sub3(pt, cam_pos);
            [dot3(rel, right), dot3(rel, up), dot3(rel, fwd)]
        })
        .collect();

    if !cam_pts.iter().flatten().all(|v| v.is_finite()) {
        return Vec::new();
    }
    let mut clipped: Vec<[f32; 3]> = Vec::with_capacity(cam_pts.len() + 2);
    for i in 0..cam_pts.len() {
        let curr = cam_pts[i];
        let prev = cam_pts[(i + cam_pts.len() - 1) % cam_pts.len()];
        let curr_in = curr[2] >= NEAR_PLANE_CM;
        let prev_in = prev[2] >= NEAR_PLANE_CM;

        if curr_in != prev_in {
            let span = curr[2] - prev[2];
            if !span.is_finite() {
                return Vec::new();
            }
            let t = (NEAR_PLANE_CM - prev[2]) / span;
            clipped.push([
                prev[0] + (curr[0] - prev[0]) * t,
                prev[1] + (curr[1] - prev[1]) * t,
                NEAR_PLANE_CM,
            ]);
        }
        if curr_in {
            clipped.push(curr);
        }
    }

    if clipped.len() < 3 {
        return Vec::new();
    }

    let center = viewport.center();
    let mut points = Vec::with_capacity(clipped.len());
    for p in clipped {
        let pos = Pos2::new(center.x + (p[0] / p[2]) * focal_px, center.y - (p[1] / p[2]) * focal_px);
        if !drawable_point(pos) {
            return Vec::new();
        }
        if points.last() != Some(&pos) {
            points.push(pos);
        }
    }
    if points.first() == points.last() {
        points.pop();
    }
    let area2: f64 = points.iter().zip(points.iter().cycle().skip(1))
        .map(|(a, b)| a.x as f64 * b.y as f64 - a.y as f64 * b.x as f64)
        .sum();
    if area2 == 0.0 { Vec::new() } else { points }
}

/// 世界方向（单位向量）在指定视口下的投影，用于天球网格 / 无限远锚点。
pub fn project_direction_to_screen(
    dir: [f32; 3],
    pitch_deg: f32,
    yaw_deg: f32,
    hfov_deg: f32,
    viewport: Rect,
) -> Option<(Pos2, f32)> {
    let (fwd, right, up) = camera_basis_ue4(pitch_deg, yaw_deg);
    let depth = dot3(dir, fwd);
    if !depth.is_finite() || depth <= 1e-4 {
        return None;
    }
    let cam_x = dot3(dir, right);
    let cam_y = dot3(dir, up);
    let focal_px = focal_length(viewport, hfov_deg)?;
    let screen_x = viewport.center().x + (cam_x / depth) * focal_px;
    let screen_y = viewport.center().y - (cam_y / depth) * focal_px;
    let p = Pos2::new(screen_x, screen_y);
    drawable_point(p).then_some((p, depth))
}

/// 由俯仰/偏航角构造 UE4 单位视线向量。
#[inline]
pub fn direction_from_pitch_yaw(pitch_deg: f32, yaw_deg: f32) -> [f32; 3] {
    camera_basis_ue4(pitch_deg, yaw_deg).0
}

/// 计算当前相机视线与世界目标点之间的三维夹角（单位：度）。
#[inline]
pub fn sightline_angle_to_target_deg(
    cam_pos: [f32; 3],
    pitch_deg: f32,
    yaw_deg: f32,
    target_pos: [f32; 3],
) -> f32 {
    let rel = sub3(target_pos, cam_pos);
    let len = dot3(rel, rel).sqrt();
    if !len.is_finite() || !pitch_deg.is_finite() || !yaw_deg.is_finite() || len <= 1e-3 {
        return 0.0;
    }
    let dir = direction_from_pitch_yaw(pitch_deg, yaw_deg);
    let cos_t = (dot3(rel, dir) / len).clamp(-1.0, 1.0);
    cos_t.acos().to_degrees()
}

/// 2D 靶面微距投影：计算给定相机朝向 `(ray_pitch, ray_yaw)` 在主目标切平面上的二维偏移 `(du_cm, dv_cm)`。
pub fn project_ray_to_target_plane(
    cam_pos: [f32; 3],
    target_pos: [f32; 3],
    ray_pitch_deg: f32,
    ray_yaw_deg: f32,
) -> Option<Vec2> {
    let to_target = sub3(target_pos, cam_pos);
    let dist_sq = dot3(to_target, to_target);
    if !dist_sq.is_finite() || dist_sq < 1.0 {
        return None;
    }
    let dist = dist_sq.sqrt();
    let target_dir = [
        to_target[0] / dist,
        to_target[1] / dist,
        to_target[2] / dist,
    ];

    let horiz_len = (target_dir[0] * target_dir[0] + target_dir[1] * target_dir[1]).sqrt();
    let plane_u = if horiz_len > 1e-4 {
        [-target_dir[1] / horiz_len, target_dir[0] / horiz_len, 0.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let plane_v = [
        -target_dir[2] * plane_u[1],
        target_dir[2] * plane_u[0],
        target_dir[0] * plane_u[1] - target_dir[1] * plane_u[0],
    ];

    let ray_dir = direction_from_pitch_yaw(ray_pitch_deg, ray_yaw_deg);
    let cos_theta = dot3(ray_dir, target_dir);
    if !cos_theta.is_finite() || cos_theta <= 0.1 {
        return None;
    }

    let scale = dist / cos_theta;
    let hit_vec = [
        ray_dir[0] * scale - to_target[0],
        ray_dir[1] * scale - to_target[1],
        ray_dir[2] * scale - to_target[2],
    ];

    let du_cm = dot3(hit_vec, plane_u);
    let dv_cm = dot3(hit_vec, plane_v);
    Some(Vec2::new(du_cm, dv_cm))
}

/// 两帧之间的瞬时角速度（`°/s`），用于彗星尾迹的速度着色。
#[inline]
pub fn angular_speed_deg_s(prev: &InterpolatedFrame, curr: &InterpolatedFrame) -> f32 {
    let dt_ms = curr.t_ms - prev.t_ms;
    if !dt_ms.is_finite() || dt_ms <= 0.5
        || ![prev.pitch_deg, curr.pitch_deg, prev.yaw_deg, curr.yaw_deg].into_iter().all(f32::is_finite)
    {
        return 0.0;
    }
    let pitch = reduce_large_angle(prev.pitch_deg);
    let d_pitch = reduce_large_angle(curr.pitch_deg) - pitch;
    let mut d_yaw = (reduce_large_angle(curr.yaw_deg) - reduce_large_angle(prev.yaw_deg)) % 360.0;
    if d_yaw > 180.0 {
        d_yaw -= 360.0;
    } else if d_yaw < -180.0 {
        d_yaw += 360.0;
    }
    let d_yaw_eff = d_yaw * pitch.to_radians().cos();
    let ang = (d_pitch * d_pitch + d_yaw_eff * d_yaw_eff).sqrt();
    ang / (dt_ms * 0.001)
}

/// 目标碰撞体的世界包围尺寸（半宽 / 半高），用于 3D/2D 轮廓绘制。
#[inline]
pub fn collider_half_extent_cm(meta: &ReplayTargetMeta) -> (f32, f32) {
    // Beyond the entire map extent a collider cannot be rendered meaningfully.
    let r = if meta.radius_cm.is_finite() { meta.radius_cm.clamp(0.5, 100_000.0) } else { 0.5 };
    let h = if meta.half_height_cm > 0.5 && meta.half_height_cm <= 100_000.0 {
        meta.half_height_cm
    } else {
        r
    };
    if meta.collider_kind == replay_collider_kind::SPHERE {
        (r, r)
    } else {
        (r, h)
    }
}

/// 两帧相机的欧氏角距离（度，考虑 `cos(pitch)` 缩放与 `±180°` 跨越）。
#[inline]
fn angle_dist_deg(p0: f32, y0: f32, p1: f32, y1: f32) -> f32 {
    let dp = p0 - p1;
    let dy = wrap_angle_180(y0 - y1) * p0.to_radians().cos();
    (dp * dp + dy * dy).sqrt()
}

/// 历史 `.replay.json` 事件时间轴自愈对齐：
///
/// 旧版录制器逐帧独立四舍五入 `dt_ms` 会在长局中间累积 100–450ms 时间漂移，
/// 导致击杀提示相对目标消失/重生帧提前（或滞后）。本函数在加载时自动：
/// 1. 扫描相邻帧中的「目标消失」与「池化瞬移重生」时刻，将击杀事件精准吸附到真实死亡帧；
/// 2. 由已匹配击杀估算全局线性漂移倍率，对命中/空枪事件做比例校正与视角角微调。
fn align_events_to_frames(
    frames: &[ResolvedFrame],
    events: &mut Vec<ReplayCombatEvent>,
) -> Vec<bool> {
    // Sorting a reversed shot clock would make shot_time_ms wrongly trust
    // the event ordinal. Keep malformed source order visible to that check.
    if frames.len() < 4 || events.is_empty()
        || events.windows(2).any(|w| w[0].t_offset_ms > w[1].t_offset_ms)
    {
        return vec![false; events.len()];
    }

    struct RespawnCandidate {
        frame_t_ms: f32,
        uid: u16,
        pitch_curr: f32,
        yaw_curr: f32,
        pitch_prev: f32,
        yaw_prev: f32,
    }

    if !events.iter().any(|e| e.event_kind == 2) {
        return vec![false; events.len()];
    }
    let mut candidates: Vec<RespawnCandidate> = Vec::new();
    for i in 1..frames.len() {
        let prev = &frames[i - 1];
        let curr = &frames[i];
        let dt = (curr.t_ms - prev.t_ms).max(1.0);
        for &(uid, p0) in &prev.targets {
            let disappeared_or_teleported = match curr.targets.iter().find(|(u, _)| *u == uid) {
                None => true,
                Some(&(_, p1)) => is_target_respawn_teleport(p0, p1, dt),
            };
            if disappeared_or_teleported {
                candidates.push(RespawnCandidate {
                    frame_t_ms: curr.t_ms,
                    uid,
                    pitch_curr: curr.pitch_deg,
                    yaw_curr: curr.yaw_deg,
                    pitch_prev: prev.pitch_deg,
                    yaw_prev: prev.yaw_deg,
                });
            }
        }
    }

    let mut matched_kill_times: Vec<Option<f32>> = vec![None; events.len()];
    let mut matched_ratios: Vec<f32> = Vec::new();

    for (idx, ev) in events.iter().enumerate() {
        if ev.event_kind != 2 {
            continue;
        }
        let orig_t = ev.t_offset_ms as f32;
        let has_angle = ev.pitch_centi_deg != 0 || ev.yaw_centi_deg != 0;
        let ev_p = ev.pitch_centi_deg as f32 * 0.01;
        let ev_y = ev.yaw_centi_deg as f32 * 0.01;

        let mut best: Option<(f32, f32)> = None; // (cost, frame_t_ms)
        let lo = candidates.partition_point(|c| orig_t - c.frame_t_ms > 900.0);
        for c in &candidates[lo..] {
            if c.frame_t_ms - orig_t > 900.0 {
                break;
            }
            if c.uid != ev.target_uid {
                continue;
            }
            let dt_abs = (c.frame_t_ms - orig_t).abs();
            if dt_abs > 900.0 {
                continue;
            }
            let ang_diff = if has_angle {
                angle_dist_deg(ev_p, ev_y, c.pitch_curr, c.yaw_curr)
                    .min(angle_dist_deg(ev_p, ev_y, c.pitch_prev, c.yaw_prev))
            } else {
                0.0
            };
            let max_ang = if dt_abs > 30.0 { 4.0 } else { 8.0 };
            if has_angle && ang_diff > max_ang {
                continue;
            }
            let cost = ang_diff * 40.0 + dt_abs;
            if best.map(|(b_cost, _)| cost < b_cost).unwrap_or(true) {
                best = Some((cost, c.frame_t_ms));
            }
        }

        if let Some((_, ft)) = best {
            matched_kill_times[idx] = Some(ft);
            if orig_t >= 2000.0 {
                matched_ratios.push(ft / orig_t);
            }
        }
    }

    let drift_scale = if matched_ratios.len() >= 3 {
        matched_ratios.sort_by(|a, b| a.total_cmp(b));
        let m = matched_ratios[matched_ratios.len() / 2];
        if (m - 1.0).abs() > 0.0015 && (0.97..=1.03).contains(&m) {
            m
        } else {
            1.0
        }
    } else {
        1.0
    };

    let first_t = frames.first().map(|f| f.t_ms).unwrap_or(0.0);
    let last_t = frames.last().map(|f| f.t_ms).unwrap_or(0.0);
    let max_t = last_t.max(0.0).round() as u32;
    let mut out_of_range = vec![false; events.len()];

    for (idx, ev) in events.iter_mut().enumerate() {
        if let Some(ft) = matched_kill_times[idx] {
            ev.t_offset_ms = (ft.round() as u32).min(max_t);
        } else if (drift_scale - 1.0).abs() > 1e-6 {
            let scaled = ev.t_offset_ms as f32 * drift_scale;
            if scaled < first_t - 1.0 || scaled > last_t + 1.0 {
                out_of_range[idx] = true;
            }
            let approx = scaled.clamp(0.0, max_t as f32);
            let mut refined = approx;
            let has_angle = ev.pitch_centi_deg != 0 || ev.yaw_centi_deg != 0;
            if has_angle {
                let ev_p = ev.pitch_centi_deg as f32 * 0.01;
                let ev_y = ev.yaw_centi_deg as f32 * 0.01;
                let lo = frames.partition_point(|f| f.t_ms < approx - 25.0);
                let hi = frames.partition_point(|f| f.t_ms <= approx + 25.0);
                let mut best_ang = 1.5_f32;
                for f in &frames[lo..hi] {
                    let ang = angle_dist_deg(ev_p, ev_y, f.pitch_deg, f.yaw_deg);
                    if ang < best_ang {
                        best_ang = ang;
                        refined = f.t_ms;
                    }
                }
            }
            ev.t_offset_ms = (refined.round() as u32).min(max_t);
        }
    }

    let mut paired: Vec<(ReplayCombatEvent, bool)> =
        events.drain(..).zip(out_of_range).collect();
    paired.sort_by_key(|(e, _)| e.t_offset_ms);
    let mut sorted_oor = Vec::with_capacity(paired.len());
    for (e, oor) in paired {
        events.push(e);
        sorted_oor.push(oor);
    }
    sorted_oor
}

/// 从已解析帧序列构建连续解卷绕的 2D 轨迹点序列。
fn build_trace_2d_points(frames: &[ResolvedFrame]) -> Vec<TracePoint2D> {
    if frames.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(frames.len());
    let mut accum_x = 0.0_f32;
    let mut prev_yaw = frames[0].yaw_deg;

    for (i, f) in frames.iter().enumerate() {
        let speed = if i == 0 {
            0.0
        } else {
            let prev = &frames[i - 1];
            let dt_ms = f.t_ms - prev.t_ms;
            let dyaw = wrap_angle_180(f.yaw_deg - prev_yaw);
            accum_x += dyaw;
            prev_yaw = f.yaw_deg;
            if dt_ms > 0.5 {
                let dpitch = f.pitch_deg - prev.pitch_deg;
                let dyaw_eff = dyaw * prev.pitch_deg.to_radians().cos();
                (dpitch * dpitch + dyaw_eff * dyaw_eff).sqrt() / (dt_ms * 0.001)
            } else {
                0.0
            }
        };
        out.push(TracePoint2D {
            t_ms: f.t_ms,
            x: accum_x,
            y: -f.pitch_deg,
            speed_deg_s: speed,
        });
    }
    out
}

/// 在 2D 轨迹切片上按时间戳线性插值。
fn sample_trace_2d_slice(pts: &[TracePoint2D], playhead_ms: f32) -> Option<TracePoint2D> {
    let max_t = pts.last()?.t_ms;
    if !playhead_ms.is_finite() || !max_t.is_finite() || max_t < 0.0 {
        return None;
    }
    let clamped_t = playhead_ms.clamp(0.0, max_t);
    let idx = pts
        .partition_point(|p| p.t_ms <= clamped_t)
        .saturating_sub(1);
    let p0 = pts[idx];
    let p1 = pts.get(idx + 1).copied().unwrap_or(p0);
    let span = p1.t_ms - p0.t_ms;
    if !span.is_finite() || span < 0.0 {
        return None;
    }
    let alpha = if span > 0.001 {
        ((clamped_t - p0.t_ms) / span).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let x = p0.x + (p1.x - p0.x) * alpha;
    let y = p0.y + (p1.y - p0.y) * alpha;
    let speed_deg_s = p0.speed_deg_s + (p1.speed_deg_s - p0.speed_deg_s) * alpha;
    (x.is_finite() && y.is_finite() && speed_deg_s.is_finite())
        .then_some(TracePoint2D { t_ms: clamped_t, x, y, speed_deg_s })
}

/// 将对齐后的离散战斗事件映射到 2D 连续偏航/俯仰坐标空间。
fn build_trace_2d_events(
    frames: &[ResolvedFrame],
    trace_2d: &[TracePoint2D],
    events: &[ReplayCombatEvent],
) -> Vec<TraceEventPoint2D> {
    if frames.is_empty() || trace_2d.is_empty() {
        return Vec::new();
    }
    let yaw0 = frames[0].yaw_deg;
    let mut out = Vec::with_capacity(events.len());
    for e in events {
        let t_ms = e.t_offset_ms as f32;
        let Some(base) = sample_trace_2d_slice(trace_2d, t_ms) else {
            continue;
        };
        let has_angle = e.pitch_centi_deg != 0 || e.yaw_centi_deg != 0;
        let (x, y) = if has_angle {
            let ev_yaw = e.yaw_centi_deg as f32 * 0.01;
            let ev_pitch = e.pitch_centi_deg as f32 * 0.01;
            let cur_abs_yaw = yaw0 + base.x;
            let ev_x = base.x + wrap_angle_180(ev_yaw - cur_abs_yaw);
            let ev_y = -ev_pitch;
            if (ev_x - base.x).hypot(ev_y - base.y) <= 8.0 {
                (ev_x, ev_y)
            } else {
                (base.x, base.y)
            }
        } else {
            (base.x, base.y)
        };
        out.push(TraceEventPoint2D {
            t_ms,
            x,
            y,
            event_kind: e.event_kind,
            target_uid: e.target_uid,
        });
    }
    out
}

/// 对齐 RefleK's `mouseAnalysis.ts` 的 2D 击杀路径形态分析（过冲 / 欠冲 / 最佳）。
fn analyze_trace_2d_kills(
    trace_2d: &[TracePoint2D],
    events: &[ReplayCombatEvent],
) -> Vec<KillTraceSegment2D> {
    if trace_2d.len() < 4 || events.is_empty() {
        return Vec::new();
    }
    let mut kill_times: Vec<f32> = events
        .iter()
        .filter(|e| e.event_kind == 2)
        .map(|e| e.t_offset_ms as f32)
        .collect();
    kill_times.sort_by(|a, b| a.total_cmp(b));

    let mut out = Vec::with_capacity(kill_times.len());
    let mut prev_kill_ms = 0.0_f32;

    for (idx, &end_ms) in kill_times.iter().enumerate() {
        let win_start_ms = prev_kill_ms.max(end_ms - 2_500.0);
        prev_kill_ms = end_ms;

        let end_idx = trace_2d
            .partition_point(|p| p.t_ms <= end_ms)
            .saturating_sub(1);
        let raw_start_idx = trace_2d.partition_point(|p| p.t_ms < win_start_ms)
            .min(trace_2d.len() - 1);

        if end_idx <= raw_start_idx
            || (end_idx - raw_start_idx + 1) < 4
            || (trace_2d[end_idx].t_ms - trace_2d[raw_start_idx].t_ms) < 35.0
        {
            out.push(KillTraceSegment2D {
                kill_idx: idx + 1,
                start_ms: trace_2d.get(raw_start_idx).map(|p| p.t_ms).unwrap_or(end_ms),
                end_ms: trace_2d.get(end_idx).map(|p| p.t_ms).unwrap_or(end_ms),
                start_idx: raw_start_idx,
                end_idx: end_idx.max(raw_start_idx),
                efficiency: 0.0,
                overshoot_deg: 0.0,
                undershoot_deg: 0.0,
                classification: KillTraceClassification::Unknown,
            });
            continue;
        }

        let start_pt = trace_2d[raw_start_idx];
        let finish_pt = trace_2d[end_idx];
        let raw_straight = (finish_pt.x - start_pt.x).hypot(finish_pt.y - start_pt.y);
        let onset_thresh = (raw_straight * 0.05).max(0.25);
        let mut onset_idx = raw_start_idx;
        for (i, p) in trace_2d
            .iter()
            .enumerate()
            .take(end_idx + 1)
            .skip(raw_start_idx)
        {
            if (p.x - start_pt.x).hypot(p.y - start_pt.y) >= onset_thresh {
                onset_idx = i;
                break;
            }
        }
        // 对齐 RefleK's `getFlickStartTs`：在运动起点前保留 40ms 缓冲
        let onset_buf_ms = (trace_2d[onset_idx].t_ms - 40.0).max(trace_2d[raw_start_idx].t_ms);
        let start_idx = trace_2d
            .partition_point(|p| p.t_ms < onset_buf_ms)
            .min(end_idx.saturating_sub(1));

        let p_start = trace_2d[start_idx];
        let dx_total = finish_pt.x - p_start.x;
        let dy_total = finish_pt.y - p_start.y;
        let straight = dx_total.hypot(dy_total);

        let mut path_len = 0.0_f32;
        let mut speeds: Vec<f32> = Vec::with_capacity(end_idx - start_idx);
        for i in (start_idx + 1)..=end_idx {
            let step = (trace_2d[i].x - trace_2d[i - 1].x).hypot(trace_2d[i].y - trace_2d[i - 1].y);
            path_len += step;
            speeds.push(trace_2d[i].speed_deg_s);
        }
        let efficiency = if path_len > 1e-4 {
            (straight / path_len).clamp(0.0, 1.0)
        } else {
            1.0
        };

        if straight < 0.4 {
            out.push(KillTraceSegment2D {
                kill_idx: idx + 1,
                start_ms: p_start.t_ms,
                end_ms: finish_pt.t_ms,
                start_idx,
                end_idx,
                efficiency,
                overshoot_deg: 0.0,
                undershoot_deg: 0.0,
                classification: KillTraceClassification::Optimal,
            });
            continue;
        }

        let dir_x = dx_total / straight;
        let dir_y = dy_total / straight;
        let radius = (straight * 0.045).max(0.30);
        let overshoot_thresh = (straight * 0.035).max(0.25);

        let mut projections = Vec::with_capacity(end_idx - start_idx + 1);
        let mut dists_to_end = Vec::with_capacity(end_idx - start_idx + 1);
        let mut max_proj = 0.0_f32;
        let mut overshoot_rel_idx: Option<usize> = None;

        for (rel_i, p) in trace_2d[start_idx..=end_idx].iter().enumerate() {
            let rx = p.x - finish_pt.x;
            let ry = p.y - finish_pt.y;
            let proj = rx * dir_x + ry * dir_y;
            projections.push(proj);
            dists_to_end.push(rx.hypot(ry));
            if proj > max_proj {
                max_proj = proj;
                overshoot_rel_idx = Some(rel_i);
            }
        }

        let last_proj = projections.last().copied().unwrap_or(0.0);
        let is_overshoot = overshoot_rel_idx
            .map(|oi| oi + 1 < projections.len())
            .unwrap_or(false)
            && max_proj > overshoot_thresh
            && last_proj < max_proj * 0.35;

        // 欠冲检测：统计在终点半径外的纵向折返次数与末段低速停顿时长
        let hysteresis = (straight * 0.008).max(0.05);
        let mut prev_dir = 0_i8;
        let mut correction_count = 0_usize;
        let mut correction_dist = 0.0_f32;
        for i in 1..projections.len() {
            let delta = projections[i] - projections[i - 1];
            if delta.abs() < hysteresis {
                continue;
            }
            let cur_dir = if delta > 0.0 { 1 } else { -1 };
            if prev_dir != 0 && cur_dir != prev_dir && dists_to_end[i] > radius * 0.75 {
                correction_count += 1;
            }
            if cur_dir < 0 && dists_to_end[i] > radius {
                correction_dist += delta.abs();
            }
            prev_dir = cur_dir;
        }

        let mut low_speed_thresh = 0.0_f32;
        if !speeds.is_empty() {
            speeds.sort_by(|a, b| a.total_cmp(b));
            low_speed_thresh = speeds[speeds.len() / 2] * 0.7;
        }
        let final_win_start = finish_pt.t_ms - 250.0;
        let mut stalled_ms = 0.0_f32;
        for i in (start_idx + 1)..=end_idx {
            let rel_i = i - start_idx;
            if trace_2d[i].t_ms >= final_win_start
                && dists_to_end[rel_i] > radius
                && trace_2d[i].speed_deg_s <= low_speed_thresh
            {
                stalled_ms += (trace_2d[i].t_ms - trace_2d[i - 1].t_ms).max(0.0);
            }
        }

        let is_undershoot = !is_overshoot
            && (correction_count >= 2 || (correction_count >= 1 && stalled_ms >= 45.0));

        let classification = if is_overshoot {
            KillTraceClassification::Overshoot
        } else if is_undershoot {
            KillTraceClassification::Undershoot
        } else {
            KillTraceClassification::Optimal
        };

        out.push(KillTraceSegment2D {
            kill_idx: idx + 1,
            start_ms: p_start.t_ms,
            end_ms: finish_pt.t_ms,
            start_idx,
            end_idx,
            efficiency,
            overshoot_deg: if is_overshoot { max_proj } else { 0.0 },
            undershoot_deg: if is_undershoot {
                (correction_dist / correction_count.max(1) as f32).max(0.1)
            } else {
                0.0
            },
            classification,
        });
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ReplayFrameTuple, ReplayTargetMeta, REPLAY_SCHEMA_VERSION};

    fn catalog_entry(uid: u16, pos: [i32; 3]) -> ReplayTargetMeta {
        ReplayTargetMeta {
            target_uid: uid,
            collider_kind: replay_collider_kind::SPHERE,
            radius_cm: 40.0,
            half_height_cm: 40.0,
            anchor_pos_cm: pos,
        }
    }

    fn synthetic_sequence() -> ReplaySequence {
        let replay = SessionReplayData {
            source_start_ms: None,
            replay_version: REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: "Synthetic".to_string(),
            session_start_utc_ms: 0,
            duration_ms: 16,
            base_interval_ms: 8,
            cam_origin_cm: [0, 0, 100],
            cam_keys: vec![(0, [0, 0, 100])],
            target_catalog: vec![catalog_entry(7, [1200, 100, 90])],
            frames: vec![
                ReplayFrameTuple(0, 0, 9000, 7, vec![7], vec![]),
                ReplayFrameTuple(8, 0, 9100, 7, vec![], vec![]),
                ReplayFrameTuple(8, 0, 9200, 7, vec![], vec![]),
            ],
            events: vec![ReplayCombatEvent {
                t_offset_ms: 8,
                event_kind: 2,
                target_uid: 7,
                plane_du_mm: 10,
                plane_dv_mm: -5,
                pitch_centi_deg: 0,
                yaw_centi_deg: 9000,
            }],
            is_truncated_window: false,
            map_boxes: vec![],
            count_timeline: None,
        };
        ReplaySequence::build(&replay)
    }

    #[test]
    fn test_lerp_angle_across_dateline() {
        let mid = lerp_angle_deg(179.0, -179.0, 0.5);
        assert!(
            (mid - 180.0).abs() < 1e-3 || (mid + 180.0).abs() < 1e-3,
            "跨 ±180° 插值异常: {mid}"
        );
        assert!((lerp_angle_deg(10.0, 20.0, 0.5) - 15.0).abs() < 1e-3);
        assert!((lerp_angle_deg(-170.0, 170.0, 0.5) + 180.0).abs() < 1e-3);
    }

    #[test]
    fn test_sequence_rebuild_accumulates_dt_and_inherits_alive() {
        let seq = synthetic_sequence();
        assert_eq!(seq.frames.len(), 3);
        assert_eq!(seq.frames[0].t_ms, 0.0);
        assert_eq!(seq.frames[1].t_ms, 8.0);
        assert_eq!(seq.frames[2].t_ms, 16.0);
        assert_eq!(seq.frames[2].targets.len(), 1);
        assert_eq!(seq.frames[2].targets[0].0, 7);
        assert_eq!(seq.frames[2].targets[0].1, [1200.0, 100.0, 90.0]);
        assert_eq!(seq.catalog.len(), 1);
        assert!(seq.is_playable());
        assert!(seq.room_bounds.is_some());
    }

    #[test]
    fn test_resolve_guide_target_picks_next_kill_then_primary() {
        let seq = synthetic_sequence();
        let f_before = seq.sample_at(2.0).unwrap();
        let (uid, pos, is_kill) = seq.resolve_guide_target(&f_before).unwrap();
        assert_eq!(uid, 7);
        assert_eq!(pos, [1200.0, 100.0, 90.0]);
        assert!(is_kill, "8ms 处有击杀事件，t=2ms 应锁定下一击杀目标");

        let f_after = seq.sample_at(15.0).unwrap();
        let (uid2, _, is_kill2) = seq.resolve_guide_target(&f_after).unwrap();
        assert_eq!(uid2, 7);
        assert!(!is_kill2, "越过最后一次击杀后应平滑回退到主目标");
    }

    #[test]
    fn test_near_plane_segment_clipping_handles_endpoint_behind_camera() {
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        // 线段从相机身后 (-500, 100, 0) 延伸到相机前方 (+1000, 100, 0)
        let seg = project_world_segment_clipped(
            [-500.0, 100.0, 0.0],
            [1000.0, 100.0, 0.0],
            [0.0, 0.0, 0.0],
            0.0,
            0.0,
            103.0,
            viewport,
        );
        assert!(seg.is_some(), "跨近裁剪面的线段应被裁剪保留，不能整条丢弃");
    }

    #[test]
    fn test_sample_at_interpolates_angle_and_position() {
        let seq = synthetic_sequence();
        let mid = seq.sample_at(4.0).unwrap();
        assert!((mid.yaw_deg - 90.5).abs() < 1e-3, "yaw={}", mid.yaw_deg);
        assert_eq!(mid.primary_uid, 7);
        let end = seq.sample_at(999.0).unwrap();
        assert_eq!(end.t_ms, 16.0);
        assert!((end.yaw_deg - 92.0).abs() < 1e-3);
    }

    #[test]
    fn test_projection_rejects_target_behind_camera() {
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        let behind = project_world_to_screen(
            [-500.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            0.0,
            0.0,
            103.0,
            viewport,
        );
        assert!(behind.is_none());
        let front = project_world_to_screen(
            [1000.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            0.0,
            0.0,
            103.0,
            viewport,
        )
        .unwrap();
        assert!((front.0.x - 400.0).abs() < 1e-2);
        assert!((front.0.y - 300.0).abs() < 1e-2);
    }

    #[test]
    fn test_camera_basis_is_orthonormal() {
        let (f, r, u) = camera_basis_ue4(12.0, -37.0);
        for v in [f, r, u] {
            assert!((dot3(v, v).sqrt() - 1.0).abs() < 1e-5);
        }
        assert!(dot3(f, r).abs() < 1e-5);
        assert!(dot3(f, u).abs() < 1e-5);
        assert!(dot3(r, u).abs() < 1e-5);
    }

    #[test]
    fn test_target_plane_offset_matches_geometry() {
        let cam = [0.0, 0.0, 0.0];
        let target = [1000.0, 0.0, 0.0];
        let off = project_ray_to_target_plane(cam, target, 0.0, 1.0).unwrap();
        assert!((off.x - 17.46).abs() < 0.1, "du={}", off.x);
        assert!(off.y.abs() < 0.05, "dv={}", off.y);
        assert!(project_ray_to_target_plane(cam, target, 0.0, 180.0).is_none());
    }

    #[test]
    fn test_angular_speed_uses_cos_pitch_scaling() {
        let a = InterpolatedFrame {
            t_ms: 0.0,
            cam_pos: [0.0; 3],
            pitch_deg: 0.0,
            yaw_deg: 0.0,
            primary_uid: 1,
            targets: vec![],
        };
        let b = InterpolatedFrame {
            t_ms: 8.0,
            cam_pos: [0.0; 3],
            pitch_deg: 0.0,
            yaw_deg: 8.0,
            primary_uid: 1,
            targets: vec![],
        };
        assert!((angular_speed_deg_s(&a, &b) - 1000.0).abs() < 0.5);
    }

    #[test]
    fn test_accumulate_timestamps() {
        let frames = vec![
            ReplayFrameTuple(0, 0, 0, 0, vec![], vec![]),
            ReplayFrameTuple(8, 0, 0, 0, vec![], vec![]),
            ReplayFrameTuple(9, 0, 0, 0, vec![], vec![]),
        ];
        let seq = ReplaySequence::build(&SessionReplayData {
            duration_ms: 17,
            frames,
            ..Default::default()
        });
        let timestamps: Vec<_> = seq.frames.iter().map(|f| f.t_ms).collect();
        assert_eq!(timestamps, vec![0.0, 8.0, 17.0]);
    }

    #[test]
    fn test_sample_at_does_not_interpolate_respawn_teleport() {
        // 目标 1 在 t=8ms 发生单帧 2000cm 池化瞬移重生；目标 2 在 8ms 内正常平滑移动 10cm
        let replay = SessionReplayData {
            source_start_ms: None,
            replay_version: REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: "TeleportTest".to_string(),
            session_start_utc_ms: 0,
            duration_ms: 8,
            base_interval_ms: 8,
            cam_origin_cm: [0, 0, 100],
            cam_keys: vec![(0, [0, 0, 100])],
            target_catalog: vec![
                catalog_entry(1, [1000, -500, 100]),
                catalog_entry(2, [1000, 100, 100]),
            ],
            frames: vec![
                ReplayFrameTuple(0, 0, 0, 1, vec![1, 2], vec![]),
                ReplayFrameTuple(8, 0, 0, 1, vec![], vec![(1, 0, 2000, 0), (2, 0, 10, 0)]),
            ],
            events: vec![],
            is_truncated_window: false,
            map_boxes: vec![],
            count_timeline: None,
        };
        let seq = ReplaySequence::build(&replay);
        let mid = seq.sample_at(4.0).unwrap();
        let p1_mid = mid.target_pos(1).unwrap();
        let p2_mid = mid.target_pos(2).unwrap();
        assert_eq!(
            p1_mid,
            [1000.0, -500.0, 100.0],
            "瞬移重生目标在到达重生帧前必须停留在原位，不得插值滑过屏幕"
        );
        assert!(
            (p2_mid[1] - 105.0).abs() < 1e-3,
            "正常移动靶仍应平滑插值: {:?}",
            p2_mid
        );
        let end = seq.sample_at(8.0).unwrap();
        assert_eq!(end.target_pos(1).unwrap(), [1000.0, 1500.0, 100.0]);
    }

    #[test]
    fn test_build_spatial_overlay_skips_out_of_range_events_at_build_entry() {
        // 帧窗口 80..88ms：0ms（首帧前）与 500ms（末帧后）事件必须在 build 入口被丢弃
        let replay = SessionReplayData {
            source_start_ms: None,
            replay_version: REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: "OverlayBounds".to_string(),
            session_start_utc_ms: 0,
            duration_ms: 88,
            base_interval_ms: 8,
            cam_origin_cm: [0, 0, 0],
            cam_keys: vec![(0, [0, 0, 0])],
            target_catalog: vec![catalog_entry(1, [500, 0, 0])],
            frames: vec![
                ReplayFrameTuple(80, 0, 0, 1, vec![1], vec![]),
                ReplayFrameTuple(8, 0, 0, 1, vec![], vec![]),
            ],
            events: vec![
                ReplayCombatEvent {
                    t_offset_ms: 0,
                    event_kind: 0,
                    target_uid: 1,
                    plane_du_mm: 0,
                    plane_dv_mm: 0,
                    pitch_centi_deg: 0,
                    yaw_centi_deg: 0,
                },
                ReplayCombatEvent {
                    t_offset_ms: 88,
                    event_kind: 0,
                    target_uid: 1,
                    plane_du_mm: 0,
                    plane_dv_mm: 0,
                    pitch_centi_deg: 0,
                    yaw_centi_deg: 0,
                },
                ReplayCombatEvent {
                    t_offset_ms: 500,
                    event_kind: 0,
                    target_uid: 1,
                    plane_du_mm: 0,
                    plane_dv_mm: 0,
                    pitch_centi_deg: 0,
                    yaw_centi_deg: 0,
                },
            ],
            is_truncated_window: false,
            map_boxes: vec![],
            count_timeline: None,
        };
        let seq = ReplaySequence::build(&replay);
        assert_eq!(seq.spatial_overlay.total_events, 3);
        assert_eq!(
            seq.spatial_overlay.located_count, 1,
            "越界事件不得进入空间热点数据集"
        );
        assert_eq!(seq.spatial_overlay.points.len(), 1);
        assert_eq!(seq.spatial_overlay.points[0].t_ms, 88.0);
    }

    #[test]
    fn test_build_spatial_overlay_skips_out_of_range_event_even_when_drift_correction_clamps() {
        // >= 4 帧且启用漂移校正（drift_scale ≈ 1.01）：9000ms 越界事件会被 clamp 到 6100ms，但热点仍须丢弃
        let replay = SessionReplayData {
            source_start_ms: None,
            replay_version: REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: "DriftClampBounds".to_string(),
            session_start_utc_ms: 0,
            duration_ms: 6100,
            base_interval_ms: 20,
            cam_origin_cm: [0, 0, 0],
            cam_keys: vec![(0, [0, 0, 0])],
            target_catalog: vec![catalog_entry(1, [500, 0, 0])],
            frames: vec![
                ReplayFrameTuple(0, 0, 0, 1, vec![1], vec![]),
                ReplayFrameTuple(2000, 0, 0, 1, vec![], vec![]),
                ReplayFrameTuple(20, 0, 0, 1, vec![], vec![(1, 1000, 0, 0)]),
                ReplayFrameTuple(2000, 0, 0, 1, vec![], vec![(1, 1000, 0, 0)]),
                ReplayFrameTuple(20, 0, 0, 1, vec![], vec![(1, 0, 1000, 0)]),
                ReplayFrameTuple(2000, 0, 0, 1, vec![], vec![(1, 0, 1000, 0)]),
                ReplayFrameTuple(20, 0, 0, 1, vec![], vec![(1, 0, 0, 1000)]),
                ReplayFrameTuple(40, 0, 0, 1, vec![], vec![(1, 0, 0, 1000)]),
            ],
            events: vec![
                ReplayCombatEvent {
                    t_offset_ms: 2000,
                    event_kind: 2,
                    target_uid: 1,
                    plane_du_mm: 0,
                    plane_dv_mm: 0,
                    pitch_centi_deg: 0,
                    yaw_centi_deg: 0,
                },
                ReplayCombatEvent {
                    t_offset_ms: 4000,
                    event_kind: 2,
                    target_uid: 1,
                    plane_du_mm: 0,
                    plane_dv_mm: 0,
                    pitch_centi_deg: 0,
                    yaw_centi_deg: 0,
                },
                ReplayCombatEvent {
                    t_offset_ms: 6000,
                    event_kind: 2,
                    target_uid: 1,
                    plane_du_mm: 0,
                    plane_dv_mm: 0,
                    pitch_centi_deg: 0,
                    yaw_centi_deg: 0,
                },
                ReplayCombatEvent {
                    t_offset_ms: 9000, // 远超末帧 6100ms
                    event_kind: 0,
                    target_uid: 1,
                    plane_du_mm: 0,
                    plane_dv_mm: 0,
                    pitch_centi_deg: 0,
                    yaw_centi_deg: 0,
                },
            ],
            is_truncated_window: false,
            map_boxes: vec![],
            count_timeline: None,
        };
        let seq = ReplaySequence::build(&replay);
        assert_eq!(seq.events.len(), 4);
        assert_eq!(seq.events[3].t_offset_ms, 6100, "漂移校正应已触发并钳位到末帧");
        assert_eq!(
            seq.spatial_overlay.located_count, 3,
            "漂移校正前已越界的事件在钳位后仍不得进入空间热点"
        );
    }

    #[test]
    fn test_align_events_to_frames_heals_early_kill_drift() {
        // 构造 6 帧静态多靶序列，目标在 t=240ms（第 4 帧）瞬移重生，但事件被旧版漂移记成了 t=200ms
        let replay = SessionReplayData {
            source_start_ms: None,
            replay_version: REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: "DriftHeal".to_string(),
            session_start_utc_ms: 0,
            duration_ms: 320,
            base_interval_ms: 80,
            cam_origin_cm: [0, 0, 100],
            cam_keys: vec![(0, [0, 0, 100])],
            target_catalog: vec![catalog_entry(1, [1000, 0, 100])],
            frames: vec![
                ReplayFrameTuple(0, 0, 0, 1, vec![1], vec![]),
                ReplayFrameTuple(80, 0, 100, 1, vec![], vec![]),
                ReplayFrameTuple(80, 0, 200, 1, vec![], vec![]),
                ReplayFrameTuple(80, 0, 500, 1, vec![], vec![(1, 0, 800, 0)]),
                ReplayFrameTuple(80, 0, 500, 1, vec![], vec![]),
            ],
            events: vec![ReplayCombatEvent {
                t_offset_ms: 200,
                event_kind: 2,
                target_uid: 1,
                plane_du_mm: 0,
                plane_dv_mm: 0,
                pitch_centi_deg: 0,
                yaw_centi_deg: 500,
            }],
            is_truncated_window: false,
            map_boxes: vec![],
            count_timeline: None,
        };
        let seq = ReplaySequence::build(&replay);
        assert_eq!(
            seq.events[0].t_offset_ms, 240,
            "历史漂移的击杀事件应被自愈吸附到目标实际重生帧 240ms"
        );
    }

    #[test]
    fn test_trace_2d_unwraps_yaw_across_dateline() {
        let replay = SessionReplayData {
            source_start_ms: None,
            replay_version: REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: "Dateline".to_string(),
            session_start_utc_ms: 0,
            duration_ms: 16,
            base_interval_ms: 8,
            cam_origin_cm: [0, 0, 100],
            cam_keys: vec![(0, [0, 0, 100])],
            target_catalog: vec![],
            frames: vec![
                ReplayFrameTuple(0, 0, 17500, 0, vec![], vec![]),
                ReplayFrameTuple(8, 500, -17500, 0, vec![], vec![]),
                ReplayFrameTuple(8, 1000, -17000, 0, vec![], vec![]),
            ],
            events: vec![],
            is_truncated_window: false,
            map_boxes: vec![],
            count_timeline: None,
        };
        let seq = ReplaySequence::build(&replay);
        assert_eq!(seq.trace_2d.len(), 3);
        assert!((seq.trace_2d[0].x - 0.0).abs() < 1e-3);
        assert!((seq.trace_2d[1].x - 10.0).abs() < 1e-3);
        assert!((seq.trace_2d[2].x - 15.0).abs() < 1e-3);
        assert!((seq.trace_2d[2].y + 10.0).abs() < 1e-3);
    }

    #[test]
    fn test_trace_2d_kill_classification_overshoot_undershoot_optimal() {
        // 1) Optimal：0..10° 直线平滑到达
        // 2) Overshoot：10..24° 越过终点后再回拉到 20°
        // 3) Undershoot：20..30° 多次折返微调且末段在半径外停顿
        let mut frames = Vec::new();
        let mut t = 0u32;
        let mut push_pt = |yaw_deg: f32, dt: u16| -> u32 {
            t += dt as u32;
            frames.push(ReplayFrameTuple(
                dt,
                0,
                (yaw_deg * 100.0).round() as i16,
                1,
                if frames.is_empty() { vec![1] } else { vec![] },
                vec![],
            ));
            t
        };
        // Kill 1 (Optimal): t = 0..80ms, yaw 0 -> 10
        let mut k1_t = 0u32;
        for i in 0..=10 {
            k1_t = push_pt(i as f32, if i == 0 { 0 } else { 8 });
        }
        // Kill 2 (Overshoot): yaw 10 -> 24 -> 20
        let ov_seq = [12.0, 15.0, 18.0, 21.0, 24.0, 23.0, 21.5, 20.0];
        let mut k2_t = k1_t;
        for &y in &ov_seq {
            k2_t = push_pt(y, 8);
        }
        // Kill 3 (Undershoot): yaw 20 -> 25 -> 24 -> 26 -> 25 -> 25.1 (停顿) -> 30
        let un_seq = [
            22.0, 24.0, 25.5, 24.2, 26.2, 24.8, 25.0, 25.0, 25.0, 25.0, 25.0, 25.0, 25.0, 28.0,
            30.0,
        ];
        let mut k3_t = k2_t;
        for &y in &un_seq {
            k3_t = push_pt(y, 12);
        }

        let replay = SessionReplayData {
            source_start_ms: None,
            replay_version: REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: "Classify".to_string(),
            session_start_utc_ms: 0,
            duration_ms: t,
            base_interval_ms: 8,
            cam_origin_cm: [0, 0, 100],
            cam_keys: vec![(0, [0, 0, 100])],
            target_catalog: vec![catalog_entry(1, [1000, 0, 100])],
            frames,
            events: vec![
                ReplayCombatEvent {
                    t_offset_ms: k1_t,
                    event_kind: 2,
                    target_uid: 1,
                    plane_du_mm: 0,
                    plane_dv_mm: 0,
                    pitch_centi_deg: 0,
                    yaw_centi_deg: 1000,
                },
                ReplayCombatEvent {
                    t_offset_ms: k2_t,
                    event_kind: 2,
                    target_uid: 1,
                    plane_du_mm: 0,
                    plane_dv_mm: 0,
                    pitch_centi_deg: 0,
                    yaw_centi_deg: 2000,
                },
                ReplayCombatEvent {
                    t_offset_ms: k3_t,
                    event_kind: 2,
                    target_uid: 1,
                    plane_du_mm: 0,
                    plane_dv_mm: 0,
                    pitch_centi_deg: 0,
                    yaw_centi_deg: 3000,
                },
            ],
            is_truncated_window: false,
            map_boxes: vec![],
            count_timeline: None,
        };
        let seq = ReplaySequence::build(&replay);
        assert_eq!(seq.trace_2d_kills.len(), 3);
        assert_eq!(
            seq.trace_2d_kills[0].classification,
            KillTraceClassification::Optimal
        );
        assert_eq!(
            seq.trace_2d_kills[1].classification,
            KillTraceClassification::Overshoot
        );
        assert_eq!(
            seq.trace_2d_kills[2].classification,
            KillTraceClassification::Undershoot
        );
    }

    #[test]
    fn test_project_target_to_trace_2d_center_and_offset() {
        let frame = InterpolatedFrame {
            t_ms: 0.0,
            cam_pos: [0.0, 0.0, 100.0],
            pitch_deg: 0.0,
            yaw_deg: 0.0,
            primary_uid: 1,
            targets: vec![],
        };
        let (tx, ty, rx, ry) =
            ReplaySequence::project_target_to_trace_2d(&frame, 5.0, [1000.0, 0.0, 100.0], 50.0, 50.0)
                .unwrap();
        assert!((tx - 5.0).abs() < 1e-3);
        assert!(ty.abs() < 1e-3);
        assert!(rx > 2.0 && ry > 2.0);

        // 目标位于右侧 (+Y)：tx 应大于 cur_x
        let (tx2, _, _, _) = ReplaySequence::project_target_to_trace_2d(
            &frame,
            5.0,
            [1000.0, 100.0, 100.0],
            50.0,
            50.0,
        )
        .unwrap();
        assert!(tx2 > 5.0);
    }

    fn make_fallback_test_replay(
        events: Vec<ReplayCombatEvent>,
        is_truncated_window: bool,
        source_start_ms: Option<u32>,
    ) -> ReplaySequence {
        ReplaySequence::build(&SessionReplayData {
            source_start_ms,
            replay_version: REPLAY_SCHEMA_VERSION.to_string(),
            scenario_name: "1wall 6targets small".to_string(),
            session_start_utc_ms: 0,
            duration_ms: 3000,
            base_interval_ms: 8,
            cam_origin_cm: [0, 0, 100],
            cam_keys: vec![(0, [0, 0, 100])],
            target_catalog: vec![catalog_entry(1, [1000, 0, 100])],
            frames: vec![
                ReplayFrameTuple(0, 0, 0, 1, vec![1], vec![]),
                ReplayFrameTuple(1500, 0, 0, 1, vec![], vec![]),
                ReplayFrameTuple(1500, 0, 0, 1, vec![], vec![]),
            ],
            events,
            is_truncated_window,
            map_boxes: vec![],
            count_timeline: None,
        })
    }

    fn make_ev(t_offset_ms: u32, event_kind: u8) -> ReplayCombatEvent {
        ReplayCombatEvent {
            t_offset_ms,
            event_kind,
            target_uid: 1,
            plane_du_mm: 0,
            plane_dv_mm: 0,
            pitch_centi_deg: 0,
            yaw_centi_deg: 0,
        }
    }

    fn make_fallback_test_report(official_fired: u32, telemetry_fired: u32) -> crate::types::AiCoachSessionReport {
        let mut r = crate::types::AiCoachSessionReport::default();
        r.session_meta.scenario_name = "1wall 6targets small".to_string();
        r.session_meta.duration_sec = 3.0;
        r.session_meta.integrity_check.official_shots_fired = official_fired;
        r.session_meta.integrity_check.telemetry_shots_fired = telemetry_fired;
        r
    }

    #[test]
    fn test_shot_time_ms_fallback_allows_complete_continuous_non_truncated_sidecar() {
        let seq = make_fallback_test_replay(
            vec![
                make_ev(400, 1),
                make_ev(420, 2), // kill event interleaved; ignored for shot indexing
                make_ev(1100, 0),
                make_ev(2200, 1),
            ],
            false,
            None,
        );
        let rep = make_fallback_test_report(3, 3);
        assert_eq!(seq.shot_time_ms(1, &rep), Some(400.0));
        assert_eq!(seq.shot_time_ms(2, &rep), Some(1100.0));
        assert_eq!(seq.shot_time_ms(3, &rep), Some(2200.0));
        assert_eq!(seq.shot_time_ms(4, &rep), None);
        assert_eq!(seq.shot_time_ms(0, &rep), None);
    }

    #[test]
    fn test_shot_time_ms_fallback_rejects_truncated_trimmed_or_non_continuous_sidecar() {
        let full_events = vec![make_ev(400, 1), make_ev(1100, 0), make_ev(2200, 1)];
        let rep = make_fallback_test_report(3, 3);

        // Truncated window
        let truncated = make_fallback_test_replay(full_events.clone(), true, None);
        assert_eq!(truncated.shot_time_ms(2, &rep), None);

        // Trimmed prefix with non-zero source_start_ms even if is_truncated_window == false
        let trimmed = make_fallback_test_replay(full_events.clone(), false, Some(500));
        assert_eq!(trimmed.shot_time_ms(2, &rep), None);

        // Missing event (only 2 shot events while report says 3)
        let missing_ev = make_fallback_test_replay(vec![make_ev(400, 1), make_ev(1100, 0)], false, None);
        assert_eq!(missing_ev.shot_time_ms(2, &rep), None);

        // Non-monotonic timestamps
        let out_of_order = make_fallback_test_replay(
            vec![make_ev(400, 1), make_ev(1500, 0), make_ev(1200, 1)],
            false,
            None,
        );
        assert_eq!(out_of_order.shot_time_ms(2, &rep), None);

        // Report already carries shot_events without requested shot_id (gap [1, 2, 4], query 3)
        let valid_seq = make_fallback_test_replay(full_events.clone(), false, None);
        let mut rep_with_gap = make_fallback_test_report(3, 3);
        for (id, t_ms) in [(1, 400.0), (2, 1100.0), (4, 2200.0)] {
            rep_with_gap.shot_events.push(crate::types::ShotEventRecord {
                shot_id: id,
                t_ms,
                ..Default::default()
            });
        }
        assert_eq!(valid_seq.shot_time_ms(3, &rep_with_gap), None);
        assert_eq!(valid_seq.shot_time_ms(4, &rep_with_gap), Some(2200.0));

        // Opening baseline compensated shots shift indices
        let mut rep_comp = make_fallback_test_report(3, 3);
        rep_comp.session_meta.integrity_check.opening_baseline_compensated_fired = 1;
        assert_eq!(valid_seq.shot_time_ms(2, &rep_comp), None);

        // Incomplete frame data or pause detected
        let mut rep_inc = make_fallback_test_report(3, 3);
        rep_inc.session_meta.integrity_check.incomplete_frame_data = true;
        assert_eq!(valid_seq.shot_time_ms(2, &rep_inc), None);

        let mut rep_pause = make_fallback_test_report(3, 3);
        rep_pause.session_meta.integrity_check.pause_detected = true;
        assert_eq!(valid_seq.shot_time_ms(2, &rep_pause), None);

        // Zero expected shots (cannot verify completeness)
        let rep_zero = make_fallback_test_report(0, 0);
        assert_eq!(valid_seq.shot_time_ms(2, &rep_zero), None);
    }
}
