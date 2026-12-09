//! Tab 7 3D 回放「全对局射击热点叠加」与「暂停自由环顾观察相机」独立模块（`src/gui/replay_spatial_overlay.rs`）。
//!
//! # 设计约束
//! - **零契约债**：完全复用 `.replay.json` 解码后的 [`ResolvedFrame`]、[`ReplayTargetMeta`] 与 [`ReplayCombatEvent`]，不改 `src/types.rs`；
//! - **零渲染债**：纯 CPU `project_world_to_screen` + `egui::Painter`，不引入 OpenGL Shader 或第三方 3D 引擎；
//! - **深度诚实**：绝不用固定 500 cm 或房间壁面伪造未知深度；`Kill` 恰逢消失/瞬移帧时显式回退到前一帧旧靶配对；
//! - **有界预算**：每局总点数严格上限 [`MAX_SPATIAL_OVERLAY_POINTS`]（600），超额时按类别配额全时间窗确定性均匀抽样。

#![allow(float_literal_f32_fallback)]

use std::collections::HashSet;

use eframe::egui::{self, Color32, Rect, Stroke};

use crate::gui::i18n::{tr, UiLang};
use crate::gui::replay_math::{
    direction_from_pitch_yaw, is_target_respawn_teleport, lerp_angle_deg,
    project_world_to_screen, wrap_angle_180, InterpolatedFrame, ResolvedFrame,
};
use crate::gui::theme::palette;
use crate::types::{ReplayCombatEvent, ReplayTargetMeta};

/// 单局 3D 射击热点总预算上限（防止光束/长局卡顿与视觉糊成一团）
pub(crate) const MAX_SPATIAL_OVERLAY_POINTS: usize = 600;

const KIND_MISS: u8 = 0;
const KIND_HIT: u8 = 1;
const KIND_KILL: u8 = 2;

/// 3D 射击热点叠加模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SpatialOverlayMode {
    #[default]
    Off,
    MissesOnly,
    AllShots,
}

impl SpatialOverlayMode {
    #[inline]
    pub(crate) fn next(self) -> Self {
        match self {
            Self::Off => Self::MissesOnly,
            Self::MissesOnly => Self::AllShots,
            Self::AllShots => Self::Off,
        }
    }

    #[inline]
    pub(crate) fn button_label(self, lang: UiLang) -> &'static str {
        match self {
            Self::Off => tr(lang, "🔥 热点:关", "🔥 Spots:OFF"),
            Self::MissesOnly => tr(lang, "🔥 热点:空枪", "🔥 Spots:Miss"),
            Self::AllShots => tr(lang, "🔥 热点:全射", "🔥 Spots:All"),
        }
    }
}

/// 3D 视口观察相机（与玩家真实帧 `InterpolatedFrame` 严格分离）
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FpvViewCamera {
    pub pos: [f32; 3],
    pub pitch_deg: f32,
    pub yaw_deg: f32,
    pub is_free_look: bool,
}

impl FpvViewCamera {
    #[inline]
    pub(crate) fn from_frame(frame: &InterpolatedFrame) -> Self {
        Self {
            pos: frame.cam_pos,
            pitch_deg: frame.pitch_deg,
            yaw_deg: frame.yaw_deg,
            is_free_look: false,
        }
    }

    #[inline]
    pub(crate) fn from_frame_with_offset(
        frame: &InterpolatedFrame,
        yaw_off_deg: f32,
        pitch_off_deg: f32,
    ) -> Self {
        let is_free_look = yaw_off_deg.abs() > 1e-3 || pitch_off_deg.abs() > 1e-3;
        Self {
            pos: frame.cam_pos,
            pitch_deg: (frame.pitch_deg + pitch_off_deg).clamp(-88.0, 88.0),
            yaw_deg: wrap_angle_180(frame.yaw_deg + yaw_off_deg),
            is_free_look,
        }
    }
}

/// 单个已完成 3D 世界坐标估算的射击事件点
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SpatialShotPoint3D {
    pub world_pos: [f32; 3],
    pub event_kind: u8,
    pub t_ms: f32,
}

/// 挂在 `ReplaySequence` 上的有界只读 3D 射击热点数据集
#[derive(Debug, Clone, Default)]
pub(crate) struct SpatialShotOverlayData {
    pub points: Vec<SpatialShotPoint3D>,
    pub located_count: usize,
    pub total_events: usize,
    pub truncated_source: bool,
}

#[inline]
fn dist3(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

#[inline]
fn finite3(p: [f32; 3]) -> bool {
    p[0].is_finite() && p[1].is_finite() && p[2].is_finite()
}

#[inline]
fn lerp3(a: [f32; 3], b: [f32; 3], alpha: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * alpha,
        a[1] + (b[1] - a[1]) * alpha,
        a[2] + (b[2] - a[2]) * alpha,
    ]
}

#[inline]
fn find_target(frame: &ResolvedFrame, uid: u16) -> Option<[f32; 3]> {
    frame.targets.iter().find(|(u, _)| *u == uid).map(|(_, p)| *p)
}

/// 结合事件时刻、相机轨迹与靶标存活/瞬移状态，估算配对 `(cam_pos, target_pos, fallback_pitch, fallback_yaw)`。
fn pair_event_cam_and_target(
    frames: &[ResolvedFrame],
    e: &ReplayCombatEvent,
) -> Option<([f32; 3], [f32; 3], f32, f32)> {
    let t = e.t_offset_ms as f32;
    let first_t = frames.first()?.t_ms;
    let last_t = frames.last()?.t_ms;
    if !t.is_finite() || t < first_t - 1.0 || t > last_t + 1.0 {
        return None;
    }

    let idx = frames
        .partition_point(|f| f.t_ms <= t)
        .saturating_sub(1);

    // 边界检查：align_events_to_frames 会把 Kill 对齐到消失/瞬移发生的 curr.t_ms
    if idx > 0 && (t - frames[idx].t_ms).abs() <= 1.5 {
        let prev = &frames[idx - 1];
        let curr = &frames[idx];
        let dt = curr.t_ms - prev.t_ms;
        if let Some(prev_pos) = find_target(prev, e.target_uid) {
            let curr_pos_opt = find_target(curr, e.target_uid);
            let is_discontinuity = match curr_pos_opt {
                None => true,
                Some(curr_pos) => is_target_respawn_teleport(prev_pos, curr_pos, dt),
            };
            if is_discontinuity {
                if dt > 0.0
                    && dt <= 120.0
                    && finite3(prev.cam_pos)
                    && finite3(curr.cam_pos)
                    && dist3(prev.cam_pos, curr.cam_pos) <= 200.0
                    && finite3(prev_pos)
                {
                    return Some((prev.cam_pos, prev_pos, prev.pitch_deg, prev.yaw_deg));
                }
                return None;
            }
        }
    }

    let f0 = &frames[idx];
    let f1 = frames.get(idx + 1).unwrap_or(f0);
    let p0 = find_target(f0, e.target_uid)?;
    if !finite3(f0.cam_pos) || !finite3(p0) {
        return None;
    }

    let span = f1.t_ms - f0.t_ms;
    if let Some(p1) = find_target(f1, e.target_uid) {
        if span > 0.001
            && span <= 120.0
            && finite3(f1.cam_pos)
            && finite3(p1)
            && !is_target_respawn_teleport(p0, p1, span)
        {
            let alpha = ((t - f0.t_ms) / span).clamp(0.0, 1.0);
            let cam = lerp3(f0.cam_pos, f1.cam_pos, alpha);
            let tgt = lerp3(p0, p1, alpha);
            let pitch = f0.pitch_deg + (f1.pitch_deg - f0.pitch_deg) * alpha;
            let yaw = lerp_angle_deg(f0.yaw_deg, f1.yaw_deg, alpha);
            return Some((cam, tgt, pitch, yaw));
        }
    }

    if (t - f0.t_ms).abs() <= 60.0 {
        Some((f0.cam_pos, p0, f0.pitch_deg, f0.yaw_deg))
    } else {
        None
    }
}

/// 在全时间窗内按配额确定性均匀取样（保留首尾全时段分布）
fn uniform_sample_bucket(src: &[SpatialShotPoint3D], quota: usize, out: &mut Vec<SpatialShotPoint3D>) {
    if quota == 0 || src.is_empty() {
        return;
    }
    if src.len() <= quota {
        out.extend_from_slice(src);
        return;
    }
    for i in 0..quota {
        let idx = (i * src.len()) / quota;
        out.push(src[idx]);
    }
}

/// 从解码后的回放帧与事件构建有界 3D 射击热点数据集。
pub(crate) fn build_spatial_shot_overlay(
    frames: &[ResolvedFrame],
    catalog: &[ReplayTargetMeta],
    events: &[ReplayCombatEvent],
    is_truncated_window: bool,
) -> SpatialShotOverlayData {
    let total_events = events.len();
    if frames.is_empty() || catalog.is_empty() || events.is_empty() {
        return SpatialShotOverlayData {
            points: Vec::new(),
            located_count: 0,
            total_events,
            truncated_source: is_truncated_window,
        };
    }

    let valid_uids: HashSet<u16> = catalog
        .iter()
        .map(|m| m.target_uid)
        .filter(|&uid| uid != 0)
        .collect();

    let mut misses = Vec::new();
    let mut kills = Vec::new();
    let mut hits = Vec::new();

    for e in events {
        if e.target_uid == 0 || !valid_uids.contains(&e.target_uid) {
            continue;
        }
        let Some((cam_pos, target_pos, fb_pitch, fb_yaw)) = pair_event_cam_and_target(frames, e)
        else {
            continue;
        };
        let dist_cm = dist3(target_pos, cam_pos);
        if !dist_cm.is_finite() || !(15.0..=20000.0).contains(&dist_cm) {
            continue;
        }
        let (pitch_deg, yaw_deg) = if e.pitch_centi_deg != 0 || e.yaw_centi_deg != 0 {
            (
                e.pitch_centi_deg as f32 * 0.01,
                e.yaw_centi_deg as f32 * 0.01,
            )
        } else if fb_pitch.is_finite() && fb_yaw.is_finite() {
            (fb_pitch, fb_yaw)
        } else {
            continue;
        };
        let dir = direction_from_pitch_yaw(pitch_deg, yaw_deg);
        let world_pos = [
            cam_pos[0] + dir[0] * dist_cm,
            cam_pos[1] + dir[1] * dist_cm,
            cam_pos[2] + dir[2] * dist_cm,
        ];
        if !finite3(world_pos) {
            continue;
        }
        let pt = SpatialShotPoint3D {
            world_pos,
            event_kind: e.event_kind,
            t_ms: e.t_offset_ms as f32,
        };
        match e.event_kind {
            KIND_MISS => misses.push(pt),
            KIND_KILL => kills.push(pt),
            _ => hits.push(pt),
        }
    }

    let located_count = misses.len() + kills.len() + hits.len();
    let mut points = Vec::with_capacity(located_count.min(MAX_SPATIAL_OVERLAY_POINTS));

    if located_count <= MAX_SPATIAL_OVERLAY_POINTS {
        points.extend(hits);
        points.extend(kills);
        points.extend(misses);
    } else {
        // 按 360 Miss / 140 Kill / 100 Hit 基础配额分配，富余配额顺序再分配给有剩余的桶
        let base_caps = [360usize, 140usize, 100usize];
        let lens = [misses.len(), kills.len(), hits.len()];
        let mut quotas = [0usize; 3];
        let mut remaining = MAX_SPATIAL_OVERLAY_POINTS;
        for i in 0..3 {
            quotas[i] = lens[i].min(base_caps[i]);
            remaining -= quotas[i];
        }
        for i in 0..3 {
            if remaining == 0 {
                break;
            }
            let extra = (lens[i] - quotas[i]).min(remaining);
            quotas[i] += extra;
            remaining -= extra;
        }
        uniform_sample_bucket(&hits, quotas[2], &mut points);
        uniform_sample_bucket(&kills, quotas[1], &mut points);
        uniform_sample_bucket(&misses, quotas[0], &mut points);
    }

    SpatialShotOverlayData {
        points,
        located_count,
        total_events,
        truncated_source: is_truncated_window,
    }
}

/// 在 3D 视口内绘制全对局射击热点叠加层（位于 3D 房间之后、当前靶标之前）。
pub(crate) fn paint_spatial_heatmap_3d(
    painter: &egui::Painter,
    rect: Rect,
    data: &SpatialShotOverlayData,
    cam: FpvViewCamera,
    hfov_deg: f32,
    mode: SpatialOverlayMode,
) {
    if mode == SpatialOverlayMode::Off || data.points.is_empty() {
        return;
    }

    let draw_one = |pt: &SpatialShotPoint3D| {
        let Some((p, depth, focal)) =
            project_world_to_screen(pt.world_pos, cam.pos, cam.pitch_deg, cam.yaw_deg, hfov_deg, rect)
        else {
            return;
        };
        let r_halo = ((14.0_f32 / depth) * focal).clamp(7.0, 26.0);
        if !rect.expand(r_halo).contains(p) {
            return;
        }
        let r_core = (r_halo * 0.28).clamp(2.2, 5.0);
        match pt.event_kind {
            KIND_MISS => {
                painter.circle_filled(p, r_halo, palette::tint(Color32::from_rgb(244, 63, 94), 28));
                painter.circle_filled(
                    p,
                    r_core,
                    palette::tint(Color32::from_rgb(251, 113, 36), 150),
                );
                painter.circle_stroke(
                    p,
                    r_core,
                    Stroke::new(0.9, palette::tint(Color32::from_rgb(20, 12, 16), 165)),
                );
            }
            KIND_KILL => {
                painter.circle_filled(p, r_halo * 0.72, palette::tint(Color32::from_rgb(245, 158, 11), 20));
                painter.circle_filled(
                    p,
                    r_core * 0.95,
                    palette::tint(Color32::from_rgb(251, 191, 36), 140),
                );
            }
            _ => {
                painter.circle_filled(
                    p,
                    r_core * 0.85,
                    palette::tint(Color32::from_rgb(34, 197, 94), 100),
                );
            }
        }
    };

    if mode == SpatialOverlayMode::AllShots {
        for pt in data.points.iter().filter(|p| p.event_kind == KIND_HIT) {
            draw_one(pt);
        }
        for pt in data.points.iter().filter(|p| p.event_kind == KIND_KILL) {
            draw_one(pt);
        }
    }
    for pt in data.points.iter().filter(|p| p.event_kind == KIND_MISS) {
        draw_one(pt);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_catalog(uids: &[u16]) -> Vec<ReplayTargetMeta> {
        uids.iter()
            .map(|&uid| ReplayTargetMeta {
                target_uid: uid,
                collider_kind: 0,
                radius_cm: 25.0,
                half_height_cm: 25.0,
                anchor_pos_cm: [500, 0, 0],
            })
            .collect()
    }

    fn mk_frame(t_ms: f32, cam_pos: [f32; 3], targets: Vec<(u16, [f32; 3])>) -> ResolvedFrame {
        ResolvedFrame {
            t_ms,
            cam_pos,
            pitch_deg: 0.0,
            yaw_deg: 0.0,
            primary_uid: targets.first().map(|t| t.0).unwrap_or(0),
            targets,
        }
    }

    #[test]
    fn kill_on_respawn_teleport_frame_uses_prev_target_and_prev_cam() {
        let frames = vec![
            mk_frame(0.0, [0.0, 0.0, 0.0], vec![(1, [400.0, 0.0, 0.0])]),
            // 第 1 帧同 UID 瞬移 1000 cm 到重生点，且相机向前移动
            mk_frame(8.0, [10.0, 0.0, 0.0], vec![(1, [1400.0, 0.0, 0.0])]),
        ];
        let events = vec![ReplayCombatEvent {
            t_offset_ms: 8,
            event_kind: KIND_KILL,
            target_uid: 1,
            plane_du_mm: 0,
            plane_dv_mm: 0,
            pitch_centi_deg: 0,
            yaw_centi_deg: 0,
        }];
        let data = build_spatial_shot_overlay(&frames, &dummy_catalog(&[1]), &events, false);
        assert_eq!(data.located_count, 1);
        assert!((data.points[0].world_pos[0] - 400.0).abs() < 1.0);
    }

    #[test]
    fn kill_on_disappear_frame_uses_prev_target_and_prev_cam() {
        let frames = vec![
            mk_frame(0.0, [0.0, 0.0, 0.0], vec![(2, [550.0, 0.0, 0.0])]),
            mk_frame(8.0, [20.0, 0.0, 0.0], vec![]),
        ];
        let events = vec![ReplayCombatEvent {
            t_offset_ms: 8,
            event_kind: KIND_KILL,
            target_uid: 2,
            plane_du_mm: 0,
            plane_dv_mm: 0,
            pitch_centi_deg: 0,
            yaw_centi_deg: 0,
        }];
        let data = build_spatial_shot_overlay(&frames, &dummy_catalog(&[2]), &events, false);
        assert_eq!(data.located_count, 1);
        assert!((data.points[0].world_pos[0] - 550.0).abs() < 1.0);
    }

    #[test]
    fn moving_player_keeps_historical_event_anchored_to_event_cam() {
        let frames = vec![
            mk_frame(0.0, [0.0, 0.0, 0.0], vec![(1, [500.0, 0.0, 0.0])]),
            mk_frame(100.0, [300.0, 200.0, 0.0], vec![(1, [800.0, 200.0, 0.0])]),
        ];
        let events = vec![ReplayCombatEvent {
            t_offset_ms: 0,
            event_kind: KIND_MISS,
            target_uid: 1,
            plane_du_mm: 0,
            plane_dv_mm: 0,
            pitch_centi_deg: 0,
            yaw_centi_deg: 9000, // +90 deg (+Y)
        }];
        let data = build_spatial_shot_overlay(&frames, &dummy_catalog(&[1]), &events, false);
        assert_eq!(data.located_count, 1);
        // 0 ms 时相机在原点，靶距 500 cm，沿 +Y 方向投射到 (0, 500, 0)
        assert!(data.points[0].world_pos[0].abs() < 1.0);
        assert!((data.points[0].world_pos[1] - 500.0).abs() < 1.0);
    }

    #[test]
    fn invalid_catalog_uid_and_out_of_range_time_are_skipped_honestly() {
        let frames = vec![
            mk_frame(10.0, [0.0, 0.0, 0.0], vec![(1, [500.0, 0.0, 0.0])]),
            mk_frame(20.0, [0.0, 0.0, 0.0], vec![(1, [500.0, 0.0, 0.0])]),
        ];
        let events = vec![
            ReplayCombatEvent {
                t_offset_ms: 15,
                event_kind: KIND_MISS,
                target_uid: 99, // 不在 catalog
                plane_du_mm: 0,
                plane_dv_mm: 0,
                pitch_centi_deg: 0,
                yaw_centi_deg: 0,
            },
            ReplayCombatEvent {
                t_offset_ms: 500, // 远超末帧时间
                event_kind: KIND_MISS,
                target_uid: 1,
                plane_du_mm: 0,
                plane_dv_mm: 0,
                pitch_centi_deg: 0,
                yaw_centi_deg: 0,
            },
            ReplayCombatEvent {
                t_offset_ms: 15,
                event_kind: KIND_MISS,
                target_uid: 1,
                plane_du_mm: 0,
                plane_dv_mm: 0,
                pitch_centi_deg: 0,
                yaw_centi_deg: 0,
            },
        ];
        let data = build_spatial_shot_overlay(&frames, &dummy_catalog(&[1]), &events, true);
        assert_eq!(data.total_events, 3);
        assert_eq!(data.located_count, 1);
        assert!(data.truncated_source);
    }

    #[test]
    fn large_beam_session_is_capped_and_uniformly_sampled_across_timeline() {
        let frames: Vec<ResolvedFrame> = (0..=200)
            .map(|i| mk_frame(i as f32 * 50.0, [0.0, 0.0, 0.0], vec![(1, [500.0, 0.0, 0.0])]))
            .collect();
        let events: Vec<ReplayCombatEvent> = (0..2000)
            .map(|i| ReplayCombatEvent {
                t_offset_ms: i * 5,
                event_kind: if i % 4 == 0 { KIND_MISS } else { KIND_HIT },
                target_uid: 1,
                plane_du_mm: 0,
                plane_dv_mm: 0,
                pitch_centi_deg: 0,
                yaw_centi_deg: 100,
            })
            .collect();
        let data = build_spatial_shot_overlay(&frames, &dummy_catalog(&[1]), &events, false);
        assert_eq!(data.located_count, 2000);
        assert!(data.points.len() <= MAX_SPATIAL_OVERLAY_POINTS);
        assert_eq!(data.points.len(), MAX_SPATIAL_OVERLAY_POINTS);
        let min_t = data.points.iter().map(|p| p.t_ms).fold(f32::INFINITY, f32::min);
        let max_t = data.points.iter().map(|p| p.t_ms).fold(0.0_f32, f32::max);
        assert!(min_t < 100.0, "应包含开局早期样本");
        assert!(max_t > 9000.0, "应包含局末样本");
    }

    #[test]
    fn fpv_view_camera_wraps_yaw_clamps_pitch_without_mutating_frame() {
        let frame = InterpolatedFrame {
            t_ms: 100.0,
            cam_pos: [10.0, 20.0, 30.0],
            pitch_deg: 40.0,
            yaw_deg: 170.0,
            primary_uid: 1,
            targets: vec![(1, [500.0, 0.0, 0.0])],
        };
        let cam = FpvViewCamera::from_frame_with_offset(&frame, 30.0, 80.0);
        assert!(cam.is_free_look);
        assert!((cam.pitch_deg - 88.0).abs() < 1e-4);
        assert!((cam.yaw_deg - (-160.0)).abs() < 1e-4);
        assert_eq!(frame.pitch_deg, 40.0);
        assert_eq!(frame.yaw_deg, 170.0);
    }
}
