//! 双模回放的纯数学内核（`src/gui/replay_math.rs`）。
//!
//! # 本模块只做三件事
//! 1. 把 [`SessionReplayData`] 的紧凑编码（锚点增量 / 惰性存活集合 / 相机稀疏关键帧）
//!    重建为逐帧可查询的 [`ReplaySequence`]；
//! 2. 在任意浮点播放时间 `playhead_ms` 上做帧间线性插值（含 Yaw `±180°` 跨越解卷绕）；
//! 3. 提供 UE4 左手系针孔相机投影（3D 视口用）与靶面切平面 `(du, dv)` 投影（2D 微距用）。
//!
//! 全部为纯 `std` 数学，不依赖任何 3D 渲染库，也不触碰 `egui` 的绘制状态，
//! 便于在无头测试里直接断言数值。

use std::collections::HashMap;

use eframe::egui::{Pos2, Rect, Vec2};

use crate::types::{
    replay_collider_kind, ReplayCombatEvent, ReplayTargetMeta, SessionReplayData,
};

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
}

impl ReplaySequence {
    /// 从侧车文件结构重建序列（O(帧数 × 目标数)）。
    ///
    /// 重建规则：
    /// - `dt_ms` 逐帧累加得到绝对时间戳（整数累加，无浮点漂移）；
    /// - `alive_uids` 为空数组时沿用上一帧存活集合；
    /// - 目标位置 = `catalog.anchor_pos_cm` + **零阶保持**的目标偏移：
    ///   某帧 `moved_deltas` 只在该目标相对上一次上报位置位移超过阈值时出现，
    ///   未出现的目标沿用上一帧的偏移（初始为 0，即锚点位置）；
    /// - 相机位置取「不晚于当前帧的最后一个 `cam_keys` 关键帧」（分段常量）。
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

        Self {
            scenario_name: replay.scenario_name.clone(),
            duration_ms: replay.duration_ms,
            base_interval_ms: replay.base_interval_ms,
            frames,
            cam_keys,
            catalog: replay.target_catalog.clone(),
            events: replay.events.clone(),
            is_truncated_window: replay.is_truncated_window,
        }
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
    ///
    /// 返回 `None` 仅当序列为空；播放时间会被钳制到 `[0, duration_ms]`。
    pub fn sample_at(&self, playhead_ms: f32) -> Option<InterpolatedFrame> {
        sample_replay_at(self, playhead_ms)
    }

    /// 采样帧率（Hz），用于 HUD 显示
    #[inline]
    pub fn sample_rate_hz(&self) -> f32 {
        1000.0 / self.base_interval_ms.max(1) as f32
    }
}

/// 角度最短路径线性插值（处理 `-180°/ +180°` 边界跨越）。
///
/// 例：`lerp_angle_deg(179.0, -179.0, 0.5) == 180.0`，不会出现 0° 的抽搐翻转。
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
///
/// 目标位置按 UID 配对插值；只在 `f1` 中出现的「刚刷新目标」直接取 `f0` 位置
/// （下一帧会被新位置接管，避免刷新瞬间的伪位移）。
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
///
/// `cam_rot = [Pitch, Yaw, Roll]`：Pitch 向上为正，Yaw 顺时针向右为正。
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
///
/// 返回 `Some((screen_pos, depth_cm, focal_px))`；
/// 点在相机背面（`depth <= 10 cm`）或深度非法时返回 `None`，杜绝反向镜像伪影。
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

/// 世界方向（单位向量）在指定视口下的投影，用于天球网格 / 无限远锚点。
///
/// 与 [`project_world_to_screen`] 等价，但直接接受方向向量，避免构造超远世界点。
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

/// 2D 靶面微距投影：计算给定相机朝向 `(ray_pitch, ray_yaw)` 在主目标切平面上的二维偏移 `(du_cm, dv_cm)`。
///
/// - 以目标中心为原点，`+u` 为靶面右方向、`+v` 为靶面上方向（与
///   `src/math/projection_3d.rs::ViewAlignedPlane` 完全同源）；
/// - 视线偏离目标超过约 ±84°（`cos_theta <= 0.1`）时返回 `None`，避免求交数值爆炸。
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

    // 目标切平面正交基（Plane Right u, Plane Up v）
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
        return None; // 视线偏离目标超过 ~84°
    }

    // 射线与「过目标中心、垂直于 target_dir」的切平面求交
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
///
/// 水平分量按 `cos(pitch)` 折算（高俯仰角时同样的 Yaw 变化对应更小的屏幕位移）。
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
///
/// 球体返回 `(radius, radius)`；胶囊与盒体返回 `(radius, half_height)`。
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
        // 3 帧：t=0/8/16，目标 7 静止于 (1200, 100, 90)，第 8ms 起相机 Yaw 从 90° 转到 92°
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
                event_kind: 1,
                target_uid: 7,
                plane_du_mm: 10,
                plane_dv_mm: -5,
                pitch_centi_deg: 0,
                yaw_centi_deg: 9000,
            }],
            is_truncated_window: false,
        };
        ReplaySequence::build(&replay)
    }

    #[test]
    fn test_lerp_angle_across_dateline() {
        // 180° 边界跨越不得出现 360° 抽搐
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
        // 后两帧 alive_uids 为空 → 沿用首帧 [7]
        assert_eq!(seq.frames[2].targets.len(), 1);
        assert_eq!(seq.frames[2].targets[0].0, 7);
        assert_eq!(seq.frames[2].targets[0].1, [1200.0, 100.0, 90.0]);
        assert_eq!(seq.catalog.len(), 1);
        assert!(seq.is_playable());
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
        // 相机朝向 +X，目标在身后 (-500,0,0) → depth = -500
        let behind = project_world_to_screen(
            [-500.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            0.0,
            0.0,
            103.0,
            viewport,
        );
        assert!(behind.is_none(), "相机背后的目标不得投影");
        // 正前方 1000cm 处 → 屏幕中心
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
        assert!((front.1 - 1000.0).abs() < 1e-3);
        assert!(front.2 > 0.0);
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
        // +Yaw 向右：Yaw=90° 时 forward 应为 +Y
        let (f, _, _) = camera_basis_ue4(0.0, 90.0);
        assert!((f[1] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn test_target_plane_offset_matches_geometry() {
        // 目标正前方 1000cm，视线水平偏右 1°（Yaw = 1°）
        let cam = [0.0, 0.0, 0.0];
        let target = [1000.0, 0.0, 0.0];
        let off = project_ray_to_target_plane(cam, target, 0.0, 1.0).unwrap();
        // du ≈ tan(1°) × 1000 ≈ 17.46 cm；dv ≈ 0
        assert!((off.x - 17.46).abs() < 0.1, "du={}", off.x);
        assert!(off.y.abs() < 0.05, "dv={}", off.y);
        // 视线反向（Yaw = 180°）→ 拒绝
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
        // 8° / 8ms = 1000°/s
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
