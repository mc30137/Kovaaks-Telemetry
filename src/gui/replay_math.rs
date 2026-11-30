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

use eframe::egui::{Pos2, Rect, Vec2};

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

/// 重建后的整局回放序列（GUI 只持有这一份派生数据，不再反复解码紧凑帧）。
#[derive(Debug, Clone, Default)]
pub struct ReplaySequence {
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
    #[allow(dead_code)]
    pub map_boxes: Vec<ReplayMapBox>,
    /// 预计算的 3D 靶室空间包围盒（贴合本局相机与所有靶标活动范围）
    pub room_bounds: Option<RoomBoundsCm>,
}

/// 判断 `.sce` 几何块是否属于本局可玩空间。
///
/// KovaaK's 很多场景的 `[Map Data]` 带 10m 级天空盒/背景巨板；若把它们并入靶室包围盒，
/// 地板会瞬间掉到 -10m，3D 背景比例完全失真。这里按相机首帧做一次局部过滤。
fn is_local_map_box(b: &ReplayMapBox, cam0: [f32; 3]) -> bool {
    let cx = (b.min_cm[0] + b.max_cm[0]) as f32 * 0.5;
    let cy = (b.min_cm[1] + b.max_cm[1]) as f32 * 0.5;
    let cz = (b.min_cm[2] + b.max_cm[2]) as f32 * 0.5;
    (cx - cam0[0]).abs() <= 2_500.0
        && (cy - cam0[1]).abs() <= 2_500.0
        && cz >= cam0[2] - 600.0
        && cz <= cam0[2] + 900.0
}

impl ReplaySequence {
    /// 从侧车文件结构重建序列（O(帧数 × 目标数)）。
    pub fn build(replay: &SessionReplayData) -> Self {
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

            let mut targets = Vec::with_capacity(alive.len());
            for &uid in &alive {
                let mut pos = replay
                    .target_catalog
                    .iter()
                    .find(|meta| meta.target_uid == uid)
                    .map(|meta| meta.anchor_pos_cm)
                    .unwrap_or([0; 3]);
                if let Some(&[dx, dy, dz]) = last_target_deltas.get(&uid) {
                    pos[0] += dx;
                    pos[1] += dy;
                    pos[2] += dz;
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

        let room_bounds = Self::compute_room_bounds(&frames, &cam_keys, &replay.target_catalog, &replay.map_boxes);

        Self {
            scenario_name: replay.scenario_name.clone(),
            duration_ms: replay.duration_ms,
            base_interval_ms: replay.base_interval_ms,
            frames,
            cam_keys,
            catalog: replay.target_catalog.clone(),
            events: replay.events.clone(),
            is_truncated_window: replay.is_truncated_window,
            map_boxes: replay.map_boxes.clone(),
            room_bounds,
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

    /// 是否可用于绘制（至少有 2 帧）
    #[inline]
    pub fn is_playable(&self) -> bool {
        self.frames.len() >= 2 && self.duration_ms > 0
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
            .find(|e| e.event_kind == 2 && (e.t_offset_ms as f32) >= t_now - 4.0)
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
    let mut diff = (b - a) % 360.0;
    if diff > 180.0 {
        diff -= 360.0;
    } else if diff < -180.0 {
        diff += 360.0;
    }
    a + diff * t
}

/// 根据任意浮点播放时间插值出瞬时 3D 状态。
pub fn sample_replay_at(seq: &ReplaySequence, playhead_ms: f32) -> Option<InterpolatedFrame> {
    if seq.frames.is_empty() {
        return None;
    }
    let clamped_t = playhead_ms.clamp(0.0, seq.duration_ms as f32);
    let idx = seq
        .frames
        .partition_point(|f| f.t_ms <= clamped_t)
        .saturating_sub(1);
    let f0 = &seq.frames[idx];
    let f1 = seq.frames.get(idx + 1).unwrap_or(f0);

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
    let pitch_deg = lerp_angle_deg(f0.pitch_deg, f1.pitch_deg, alpha);
    let yaw_deg = lerp_angle_deg(f0.yaw_deg, f1.yaw_deg, alpha);

    let mut targets = Vec::with_capacity(f0.targets.len());
    for &(uid, p0) in &f0.targets {
        let p1 = f1
            .targets
            .iter()
            .find(|(u, _)| *u == uid)
            .map(|(_, p)| *p)
            .unwrap_or(p0);
        targets.push((uid, lerp3(p0, p1)));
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
    let (sp, cp) = pitch_deg.to_radians().sin_cos();
    let (sy, cy) = yaw_deg.to_radians().sin_cos();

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

#[inline]
#[cfg(test)]
fn norm3(v: [f32; 3]) -> f32 {
    dot3(v, v).sqrt()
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

    let half_w = viewport.width() * 0.5;
    let hfov = hfov_deg.clamp(20.0, 150.0);
    let focal_px = half_w / (hfov.to_radians() * 0.5).tan();

    let screen_x = viewport.center().x + (cam_x / depth) * focal_px;
    let screen_y = viewport.center().y - (cam_y / depth) * focal_px;

    Some((Pos2::new(screen_x, screen_y), depth, focal_px))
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
    if !a[2].is_finite() || !b[2].is_finite() {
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

    let half_w = viewport.width() * 0.5;
    let hfov = hfov_deg.clamp(20.0, 150.0);
    let focal_px = half_w / (hfov.to_radians() * 0.5).tan();
    let cx = viewport.center().x;
    let cy = viewport.center().y;

    let pa = Pos2::new(cx + (a[0] / a[2]) * focal_px, cy - (a[1] / a[2]) * focal_px);
    let pb = Pos2::new(cx + (b[0] / b[2]) * focal_px, cy - (b[1] / b[2]) * focal_px);
    Some([pa, pb])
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
    if poly.len() < 3 {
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

    let mut clipped: Vec<[f32; 3]> = Vec::with_capacity(cam_pts.len() + 2);
    for i in 0..cam_pts.len() {
        let curr = cam_pts[i];
        let prev = cam_pts[(i + cam_pts.len() - 1) % cam_pts.len()];
        let curr_in = curr[2] >= NEAR_PLANE_CM;
        let prev_in = prev[2] >= NEAR_PLANE_CM;

        if curr_in != prev_in {
            let t = (NEAR_PLANE_CM - prev[2]) / (curr[2] - prev[2]);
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

    let half_w = viewport.width() * 0.5;
    let hfov = hfov_deg.clamp(20.0, 150.0);
    let focal_px = half_w / (hfov.to_radians() * 0.5).tan();
    let cx = viewport.center().x;
    let cy = viewport.center().y;

    clipped
        .into_iter()
        .map(|p| Pos2::new(cx + (p[0] / p[2]) * focal_px, cy - (p[1] / p[2]) * focal_px))
        .collect()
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
    let half_w = viewport.width() * 0.5;
    let hfov = hfov_deg.clamp(20.0, 150.0);
    let focal_px = half_w / (hfov.to_radians() * 0.5).tan();
    let screen_x = viewport.center().x + (cam_x / depth) * focal_px;
    let screen_y = viewport.center().y - (cam_y / depth) * focal_px;
    Some((Pos2::new(screen_x, screen_y), depth))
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
    if len <= 1e-3 {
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
    if dist_sq < 1.0 {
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
    if cos_theta <= 0.1 {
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
    if dt_ms <= 0.5 {
        return 0.0;
    }
    let d_pitch = curr.pitch_deg - prev.pitch_deg;
    let mut d_yaw = (curr.yaw_deg - prev.yaw_deg) % 360.0;
    if d_yaw > 180.0 {
        d_yaw -= 360.0;
    } else if d_yaw < -180.0 {
        d_yaw += 360.0;
    }
    let d_yaw_eff = d_yaw * prev.pitch_deg.to_radians().cos();
    let ang = (d_pitch * d_pitch + d_yaw_eff * d_yaw_eff).sqrt();
    ang / (dt_ms * 0.001)
}

/// 目标碰撞体的世界包围尺寸（半宽 / 半高），用于 3D/2D 轮廓绘制。
#[inline]
pub fn collider_half_extent_cm(meta: &ReplayTargetMeta) -> (f32, f32) {
    let r = meta.radius_cm.max(0.5);
    let h = if meta.half_height_cm > 0.5 {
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

/// 由紧凑元组累加出绝对时间戳（测试与外部工具复用）。
#[cfg(test)]
pub fn accumulate_timestamps(frames: &[crate::types::ReplayFrameTuple]) -> Vec<u32> {
    let mut out = Vec::with_capacity(frames.len());
    let mut t: u32 = 0;
    for f in frames {
        t = t.saturating_add(f.dt_ms() as u32);
        out.push(t);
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
            assert!((norm3(v) - 1.0).abs() < 1e-5);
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
        assert_eq!(accumulate_timestamps(&frames), vec![0, 8, 17]);
    }
}
