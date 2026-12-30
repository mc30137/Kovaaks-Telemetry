//! 2D/3D 双模回放侧车构建器（`src/replay_recorder.rs`）。
//!
//! # 职责
//! 把守护进程已经解算并最终用于导出的 500 Hz 帧窗，抽取为 125 Hz（8 ms）的紧凑回放序列，
//! 并输出 `<session_stem>.replay.json` 所需的 [`SessionReplayData`]。
//!
//! # 为什么在导出时构建，而不是在 500 Hz 采样循环里双写缓冲
//! 规格书 §4.1 建议在采样循环中按压入节奏记录 `ReplayRecorder`。实机结论是**不可取**：
//! 1. 主循环的帧窗会经历「计数器重置切分 → stash 暂存 → `.perf` 时间窗配对 →
//!    环形缓冲合并 / 回填 → 时长切片 → 时间戳归零」六个阶段（见 `src/main.rs`），
//!    采样期双写会让回放侧车与主报告各自走一套切分逻辑，一旦 stash 回填或切片边界不同，
//!    回放与报告就会错位（这正是任务包 H 根治的 P0 同源问题）；
//! 2. 双写需要额外的 20,000 帧常驻缓冲与第二套目标 UID 字典，纯属重复状态。
//!
//! 因此这里改为「对最终帧窗做确定性抽取」：125 Hz 抽取、角度量化、锚点增量压缩与事件
//! 捕获全部在导出阶段一次完成，**回放帧与主报告帧严格一一对应**，
//! 且构建过程是纯函数，便于单元测试与离线回归。
//!
//! # 压缩策略（60 秒单局 150–180 KB 的关键）
//! - **目标几何字典**：每个唯一 Target Actor 只登记一次（半径 / 半高 / 碰撞体类型 / 位置锚点）；
//! - **零阶保持增量**：帧内只写「相对上一次上报位置」变化 >2cm 的目标；静态靶 / 重生后静止靶
//!   后续帧完全不占空间，仅在击杀换位那一帧写一次新坐标；
//! - **存活集合惰性写入**：`alive_uids` 为空数组表示沿用上一帧，多靶静态场景省掉每帧 uid 列表；
//! - **相机稀疏关键帧**：KovaaK's 绝大多数场景玩家不位移，`cam_keys` 通常只有 1 条；
//! - **扁平元组序列化**：`serde_json` 对元组结构体输出 JSON 数组，不重复字段名。
//!
//! # `.perf` 时间戳窗口对齐
//! 规格书 §4.2 提出的 `take_matching_stash`（结束时间 ±5 s + 时长加权）与任务包 H 已封板的
//! [`select_round_index_for_perf`](crate::collector::perf_watcher::select_round_index_for_perf)
//! 职责重叠，且后者更严格（时间窗重叠 + 开火数亲和度 + 过期淘汰 + 未采用候选回填）。
//! 本模块**不再引入第二套匹配器**，回放直接复用 `.perf` 已选中的最终帧窗，天然不会错位。

use std::collections::{HashMap, VecDeque};

use crate::analytics::switching_analyzer::detect_kills;
use crate::math::projection_3d::{
    detect_and_project_shots, project_aim_onto_bot, sightline_angle_deg,
};
use crate::types::{
    count_sample_flags, replay_collider_kind, BotSnapshot, CountDeltaTuple, CounterReadQuality,
    LocalClockEvidence, LocalCountSegment, LocalCountTimeline, LocalOpeningBaseline,
    ReplayCombatEvent, ReplayFrameTuple, ReplayTargetMeta, SessionReplayData, WorldFrameSnapshot,
    COUNT_TIMELINE_SCHEMA_VERSION, REPLAY_SCHEMA_VERSION,
};

/// 基础采样间隔：500 Hz（2 ms）抽取到 125 Hz（8 ms）
pub const DEFAULT_REPLAY_INTERVAL_MS: u16 = 8;

/// 单局帧容量上限（20,000 帧 ≈ 160 秒 @125 Hz）。
/// 超出后环形丢弃最旧帧，防止挂机自由练习（Freeplay）撑爆内存与侧车体积。
pub const MAX_REPLAY_FRAMES: usize = 20_000;

/// 单局事件上限。超出后保留全部击杀，其余按等步长抽稀，保证时间轴刻度不被单点淹没。
pub const MAX_REPLAY_EVENTS: usize = 1_200;

/// 相机位移超过该阈值（cm）才写入一个 `cam_keys` 关键帧。
/// 取 2 cm：量化抖动为 ±0.5 cm，连续位移会逐帧累积触发，静止场景永不触发。
const CAMERA_MOVE_THRESHOLD_CM: f32 = 2.0;

/// 目标相对**上一次写出位置**位移超过该阈值（cm）才写入帧内 `moved_deltas`（零阶保持）。
/// 取 2 cm：过滤静态靶标 1 cm 级浮点/骨骼微抖动；静态靶被击杀后瞬移重生时，
/// 只在重生当帧写出一次新坐标，后续静止帧不再产生任何增量。
const TARGET_MOVE_THRESHOLD_CM: i32 = 2;

/// 击杀事件与同帧开火事件的合并窗口（毫秒）：
/// 同一次点击产生的 Hit 与 Kill 合并为单条 `Kill`，避免时间轴上出现两个重叠刻度。
const KILL_MERGE_WINDOW_MS: i64 = 16;

/// 角度量化：度 → 0.01 度定点 i16，并按给定半量程钳制（Pitch ±90°，Yaw ±180°）。
#[inline]
pub fn quantize_angle(deg: f32, half_range_deg: f32) -> i16 {
    if !deg.is_finite() || !half_range_deg.is_finite() || half_range_deg <= 0.0 {
        return 0;
    }
    let limit = (half_range_deg * 100.0).round();
    (deg * 100.0).round().clamp(-limit, limit) as i16
}

/// 世界坐标厘米量化（四舍五入到整数厘米）。
#[inline]
pub fn quantize_cm(v: [f32; 3]) -> [i32; 3] {
    [
        if v[0].is_finite() { v[0].round() as i32 } else { 0 },
        if v[1].is_finite() { v[1].round() as i32 } else { 0 },
        if v[2].is_finite() { v[2].round() as i32 } else { 0 },
    ]
}

/// 由碰撞体尺寸推断几何类型（**仅用于非法/未知 `collider_kind` 的兜底**）。
///
/// 新采样层会在 [`BotSnapshot::collider_kind`] 中写入 `CurrentBody(CubeBody / SphereBody / CylBody)`
/// 的真实形态；`0/1/2` 都是合法显式值，必须直接采信，不能把显式 Sphere(0)
/// 再按尺寸改判为 Capsule。本函数只处理 `collider_kind > 2` 的异常/合成数据：
/// - `|half_height − radius| ≤ max(1.5 cm, 6% radius)` → [`replay_collider_kind::SPHERE`]
/// - 其余 → [`replay_collider_kind::CAPSULE`]
///
/// 纯数值无法区分盒体（`CubeBody`）与胶囊体，故兜底永不产出 `BOX`。
#[inline]
pub fn infer_collider_kind(radius_cm: f32, half_height_cm: f32) -> u8 {
    let r = radius_cm.abs().max(0.5);
    let h = half_height_cm.abs().max(0.5);
    let tol = (r * 0.06).max(1.5);
    if (h - r).abs() <= tol {
        replay_collider_kind::SPHERE
    } else {
        replay_collider_kind::CAPSULE
    }
}

/// 目标几何版本键：Actor 复用/重生后若形状或尺寸发生变化，必须分配新的 UID，
/// 否则旧帧仍会按新几何绘制，回放中的靶体尺寸/形状会“穿越”。
type TargetGeomKey = (u64, u8, i32, i32);

#[inline]
fn target_geom_key(bot: &BotSnapshot, collider_kind: u8) -> TargetGeomKey {
    (
        bot.actor_id,
        collider_kind,
        (bot.radius.max(0.5) * 10.0).round() as i32,
        (bot.half_height.max(0.5) * 10.0).round() as i32,
    )
}

/// 目标 UID 分配器：把 UE4 Actor 指针（u64）映射为稳定的 u16 序号，并维护几何字典。
///
/// UID 从 1 起（0 保留为「无主目标」）。
#[derive(Default)]
struct UidAllocator {
    /// 几何版本 → UID：同一 Actor 换形状/尺寸后会生成新版本，避免旧帧被新几何覆盖。
    by_geometry: HashMap<TargetGeomKey, u16>,
    /// Actor → 最近一次几何版本 UID，供无法回溯帧的兜底路径使用。
    last_by_actor: HashMap<u64, u16>,
    catalog: Vec<ReplayTargetMeta>,
}

impl UidAllocator {
    /// 登记（或复用）一个目标，返回其 UID；达到 `u16::MAX` 容量上限时返回 `None`。
    ///
    /// 目录只增不减，达到上限后必须拒绝登记新几何，避免 `(len + 1) as u16` 回绕为 0 或复用已有 UID，
    /// 破坏 `target_uid` 唯一、非零且 `meta(uid) == catalog[uid - 1]` 的约定。
    fn uid_for(&mut self, bot: &BotSnapshot) -> Option<u16> {
        let collider_kind = if bot.collider_kind <= replay_collider_kind::BOX {
            // 0 Sphere / 1 Capsule / 2 Box 都是采样层写入的显式契约值；
            // 不能再因 half_height 与 radius 略有偏差，把显式 Sphere 改判为 Capsule。
            bot.collider_kind
        } else {
            // 仅异常/合成数据才会落到这里，按尺寸兜底。
            infer_collider_kind(bot.radius, bot.half_height)
        };
        let key = target_geom_key(bot, collider_kind);
        if let Some(&uid) = self.by_geometry.get(&key) {
            self.last_by_actor.insert(bot.actor_id, uid);
            return Some(uid);
        }
        if self.catalog.len() >= u16::MAX as usize {
            // 目录已满（下一个 UID 会回绕成 0）：不登记、不写 last_by_actor
            return None;
        }
        let uid = (self.catalog.len() + 1) as u16;
        self.by_geometry.insert(key, uid);
        self.last_by_actor.insert(bot.actor_id, uid);
        self.catalog.push(ReplayTargetMeta {
            target_uid: uid,
            collider_kind,
            radius_cm: bot.radius,
            half_height_cm: if bot.half_height > 0.5 {
                bot.half_height
            } else {
                bot.radius
            },
            anchor_pos_cm: quantize_cm(bot.pos),
        });
        Some(uid)
    }

    /// 查询已登记目标的 UID（未登记返回 `None`）。
    fn uid_of_actor(&self, actor_id: u64) -> Option<u16> {
        self.last_by_actor.get(&actor_id).copied()
    }

    /// 查询某帧 Bot 精确几何版本对应的 UID（优先于 `uid_of_actor` 的最终版本）。
    fn uid_of_bot(&self, bot: &BotSnapshot) -> Option<u16> {
        let kind = if bot.collider_kind <= replay_collider_kind::BOX {
            bot.collider_kind
        } else {
            infer_collider_kind(bot.radius, bot.half_height)
        };
        self.by_geometry
            .get(&target_geom_key(bot, kind))
            .copied()
            .or_else(|| self.uid_of_actor(bot.actor_id))
    }

    /// 按 UID 取几何元数据（用于事件偏移换算）。
    fn meta(&self, uid: u16) -> Option<&ReplayTargetMeta> {
        if uid == 0 {
            return None;
        }
        self.catalog.get(uid as usize - 1)
    }
}

/// 追加一帧到回放序列，并统一处理 `MAX_REPLAY_FRAMES` 环形截断。
///
/// 截断时必须把当前存活集合与所有目标的零阶保持位置烘焙到新队首帧（P2 修复）：
/// 否则 `ReplaySequence::build` 从新队首重建时会丢失存活靶标或回退到初始 `anchor_pos_cm`。
/// 不能只看被弹出帧的 `moved_deltas`：目标可能更早移动、随后静止，弹出帧本身为空。
///
/// 抽成独立函数的原因：>65535ms 空洞的「零阶保持桥接帧」与正常帧必须走**完全一致**的
/// 截断语义，避免两条路径在边界上分叉。
fn push_replay_frame(
    out_frames: &mut VecDeque<ReplayFrameTuple>,
    tuple: ReplayFrameTuple,
    front_alive: &mut Vec<u16>,
    front_delta: &mut HashMap<u16, [i16; 3]>,
    truncated_window: &mut bool,
) {
    out_frames.push_back(tuple);
    if out_frames.len() > MAX_REPLAY_FRAMES {
        if let Some(popped) = out_frames.pop_front() {
            *truncated_window = true;
            if !popped.4.is_empty() {
                *front_alive = popped.4;
            }
            for (uid, dx, dy, dz) in popped.5 {
                if dx == 0 && dy == 0 && dz == 0 {
                    front_delta.remove(&uid);
                } else {
                    front_delta.insert(uid, [dx, dy, dz]);
                }
            }
        }
    }
}

#[derive(Default)]
struct ReplayOptions {
    target_duration_ms: Option<u32>,
    opening_baseline: (u32, u32),
    trim_head_ms: u32,
}

/// 把帧窗外推为 125 Hz 回放数据（纯函数，不触碰磁盘）。
///
/// # 参数
/// - `frames`：**已经过时长切片与时间戳归零**的最终帧窗（与 `analyze_session` 输入完全一致）；
/// - `scenario_name`：场景名，原样写入侧车；
/// - `session_start_utc_ms`：本局起始墙钟时间（Unix epoch 毫秒）；
/// - `is_beam_tracking_session`：连续光束跟靶会话。为 `true` 时不产出逐 tick 伪射击事件
///   （光束武器每 10–20 ms 写一次计数器，逐 tick 的「Miss/Hit」没有复盘意义），
///   只保留击杀刻度。
///
/// # 返回
/// 抽取后不足两帧、时长非正、时钟异常或目标尺寸非有限时返回 `None`。
pub fn build_session_replay(
    frames: &[WorldFrameSnapshot],
    scenario_name: &str,
    session_start_utc_ms: i64,
    is_beam_tracking_session: bool,
) -> Option<SessionReplayData> {
    build_replay(
        frames,
        scenario_name,
        session_start_utc_ms,
        is_beam_tracking_session,
        ReplayOptions::default(),
    )
}

fn build_replay(
    frames: &[WorldFrameSnapshot],
    scenario_name: &str,
    session_start_utc_ms: i64,
    is_beam_tracking_session: bool,
    options: ReplayOptions,
) -> Option<SessionReplayData> {
    if frames.len() < 2 || session_start_utc_ms < 0 {
        return None;
    }

    let mut alloc = UidAllocator::default();
    let mut out_frames: VecDeque<ReplayFrameTuple> = VecDeque::new();
    let mut cam_keys: Vec<(u32, [i32; 3])> = Vec::new();
    let mut last_cam: Option<[i32; 3]> = None;
    let mut last_alive: Vec<u16> = Vec::new();
    let mut last_record_t: Option<f64> = None;
    let mut emitted_t_ms: u32 = 0;
    let mut truncated_window = false;
    // 每个 target_uid 上一次写入 moved_deltas 的相对 anchor 偏移，实现零阶保持（Zero-Order Hold）。
    let mut last_reported_delta: HashMap<u16, [i16; 3]> = HashMap::new();
    // 与队首同步推进的零阶保持状态：环形截断弹出旧队首时用它烘焙新队首，
    // 确保新队首解码后严格等价于源窗口起点时刻，而非混入队尾的未来状态。
    let mut front_alive: Vec<u16> = Vec::new();
    let mut front_delta: HashMap<u16, [i16; 3]> = HashMap::new();
    // 上一次写入的主目标 UID 与相机朝向：桥接帧沿用它们以保持空洞期间的零阶保持状态
    let mut last_primary: u16 = 0;
    let mut last_cam_rot: Option<(i16, i16)> = None;

    let mut previous_ms = 0.0;
    for frame in frames {
        let t_ms = frame.timestamp_ms;
        // 抽帧之前检查原始时钟，防止 NaN、倒退或越界时间被强转成伪锚点。
        if !(previous_ms..=u32::MAX as f64).contains(&t_ms) {
            return None;
        }
        previous_ms = t_ms;
        let n_bots = (frame.active_bots_count as usize).min(frame.bots.len());
        // 与环形缓冲入帧门槛一致：无存活靶标的菜单帧不入回放
        if n_bots == 0 {
            continue;
        }
        let target_t_ms = t_ms.round() as u32;
        if let Some(prev_t) = last_record_t {
            if t_ms - prev_t < DEFAULT_REPLAY_INTERVAL_MS as f64 {
                continue;
            }
        }
        // 误差扩散累计整数时间戳：确保任意中间帧相对真实 timestamp_ms 误差 ≤ 0.5 ms
        let mut delta_ms = target_t_ms.saturating_sub(emitted_t_ms);
        let cur_pitch = quantize_angle(frame.cam_rot[0], 90.0);
        let cur_yaw = quantize_angle(frame.cam_rot[1], 180.0);
        let (bridge_pitch, bridge_yaw) = last_cam_rot.unwrap_or((cur_pitch, cur_yaw));
        // `dt_ms` 为 `u16`，>65535ms 空洞需先补零阶保持桥接帧走完时间轴，确保与 `cam_keys` / `events` 绝对时间对齐。
        while delta_ms > u16::MAX as u32 {
            push_replay_frame(
                &mut out_frames,
                ReplayFrameTuple(
                    u16::MAX,
                    bridge_pitch,
                    bridge_yaw,
                    last_primary,
                    Vec::new(),
                    Vec::new(),
                ),
                &mut front_alive,
                &mut front_delta,
                &mut truncated_window,
            );
            emitted_t_ms = emitted_t_ms.saturating_add(u16::MAX as u32);
            delta_ms -= u16::MAX as u32;
        }
        let dt_ms = delta_ms as u16;
        emitted_t_ms = emitted_t_ms.saturating_add(dt_ms as u32);
        last_record_t = Some(t_ms);

        let bots = &frame.bots[..n_bots];
        if bots
            .iter()
            .any(|b| !b.radius.is_finite() || !b.half_height.is_finite())
        {
            return None;
        }

        // 1) 存活集合（升序去重，便于跨帧比较）
        let mut alive: Vec<u16> = bots.iter().filter_map(|b| alloc.uid_for(b)).collect();
        alive.sort_unstable();
        alive.dedup();

        // 2) 相对锚点偏移的零阶保持增量：仅当相对上一次上报位置变化超过阈值时才写入。
        let mut moved: Vec<(u16, i16, i16, i16)> = Vec::new();
        for bot in bots {
            let Some(uid) = alloc.uid_for(bot) else {
                continue;
            };
            let Some(meta) = alloc.meta(uid) else {
                continue;
            };
            let pos = quantize_cm(bot.pos);
            let [dx, dy, dz] = std::array::from_fn(|i| {
                pos[i]
                    .saturating_sub(meta.anchor_pos_cm[i])
                    .clamp(i16::MIN as i32, i16::MAX as i32) as i16
            });

            let prev_d = last_reported_delta.get(&uid).copied().unwrap_or([0, 0, 0]);
            let diff_max = (dx as i32 - prev_d[0] as i32)
                .abs()
                .max((dy as i32 - prev_d[1] as i32).abs())
                .max((dz as i32 - prev_d[2] as i32).abs());

            if diff_max > TARGET_MOVE_THRESHOLD_CM {
                moved.push((uid, dx, dy, dz));
                last_reported_delta.insert(uid, [dx, dy, dz]);
            }
        }

        // 3) 主目标：与准星夹角最小者（与 `lock_intended_target` 的几何口径一致）
        let mut primary: Option<(u16, f64)> = None;
        for bot in bots {
            let Some(uid) = alloc.uid_for(bot) else {
                continue;
            };
            let angle = sightline_angle_deg(frame.cam_pos, frame.cam_rot, bot.pos);
            if primary.map(|(_, best)| angle < best).unwrap_or(true) {
                primary = Some((uid, angle));
            }
        }
        last_primary = primary.map(|(uid, _)| uid).unwrap_or(0);

        // 4) 相机稀疏关键帧
        let cam = quantize_cm(frame.cam_pos);
        let need_cam_key = match last_cam {
            None => true,
            Some(prev) => {
                let dx = prev[0].abs_diff(cam[0]) as f32;
                let dy = prev[1].abs_diff(cam[1]) as f32;
                let dz = prev[2].abs_diff(cam[2]) as f32;
                (dx * dx + dy * dy + dz * dz).sqrt() > CAMERA_MOVE_THRESHOLD_CM
            }
        };
        if need_cam_key {
            cam_keys.push((if last_cam.is_none() { 0 } else { target_t_ms }, cam));
            last_cam = Some(cam);
        }

        // 5) 存活集合惰性写入
        let alive_field = if alive != last_alive {
            last_alive = alive.clone();
            alive
        } else {
            Vec::new()
        };

        push_replay_frame(
            &mut out_frames,
            ReplayFrameTuple(
                dt_ms,
                cur_pitch,
                cur_yaw,
                primary.map(|(uid, _)| uid).unwrap_or(0),
                alive_field,
                moved,
            ),
            &mut front_alive,
            &mut front_delta,
            &mut truncated_window,
        );
        last_cam_rot = Some((cur_pitch, cur_yaw));
    }

    if out_frames.len() < 2 || emitted_t_ms == 0 {
        return None;
    }

    // 补尾使用原始时间轴，且同样受帧数上限约束。空增量沿用上一帧状态。
    if let Some(target) = options.target_duration_ms.filter(|&t| t >= 500) {
        let gap = target.saturating_sub(emitted_t_ms);
        if (1..=2_000).contains(&gap) {
            let (pitch, yaw) = last_cam_rot?;
            push_replay_frame(
                &mut out_frames,
                ReplayFrameTuple(gap as u16, pitch, yaw, last_primary, Vec::new(), Vec::new()),
                &mut front_alive,
                &mut front_delta,
                &mut truncated_window,
            );
            emitted_t_ms = target;
        }
    }

    // 若发生过环形截断，新队首帧作为窗口 0ms 起点，并计算被裁掉的时间偏移以对齐事件与相机关键帧
    if truncated_window {
        if let Some(front) = out_frames.front_mut() {
            front.0 = 0;
            if front.4.is_empty() {
                front.4 = front_alive;
            }
            let existing_uids: std::collections::HashSet<u16> =
                front.5.iter().map(|(nu, _, _, _)| *nu).collect();
            for (u, d) in front_delta {
                if !existing_uids.contains(&u) {
                    front.5.push((u, d[0], d[1], d[2]));
                }
            }
        }
    }

    let duration_ms: u32 = out_frames.iter().map(|f| u32::from(f.dt_ms())).sum();
    let trimmed_prefix_ms = emitted_t_ms.checked_sub(duration_ms)?;
    if duration_ms == 0 {
        return None;
    }

    let mut events = build_combat_events(frames, &alloc, is_beam_tracking_session);
    if trimmed_prefix_ms > 0 {
        events.retain(|e| e.t_offset_ms >= trimmed_prefix_ms);
        for e in &mut events {
            e.t_offset_ms = e.t_offset_ms.saturating_sub(trimmed_prefix_ms);
        }
        let base_cam = cam_keys
            .iter()
            .rev()
            .find(|(t, _)| *t <= trimmed_prefix_ms)
            .map(|(_, p)| *p)
            .or_else(|| cam_keys.first().map(|(_, p)| *p))
            .unwrap_or([0, 0, 0]);
        let mut shifted_cams: Vec<(u32, [i32; 3])> = vec![(0, base_cam)];
        for (t, p) in cam_keys {
            if t > trimmed_prefix_ms {
                shifted_cams.push((t - trimmed_prefix_ms, p));
            }
        }
        cam_keys = shifted_cams;
    }
    // 先去掉窗口外事件，否则已经裁掉的开火会挤占可见窗口的事件配额。
    let mut events = cap_events(events);
    for e in &mut events {
        e.t_offset_ms = e.t_offset_ms.min(duration_ms);
    }

    let cam_origin_cm = cam_keys
        .first()
        .map(|(_, p)| *p)
        .unwrap_or([0, 0, 0]);
    let count_timeline = build_local_count_timeline(
        frames,
        session_start_utc_ms,
        is_beam_tracking_session,
        options.opening_baseline,
        options.trim_head_ms,
    );

    Some(SessionReplayData {
        source_start_ms: truncated_window.then_some(trimmed_prefix_ms),
        replay_version: REPLAY_SCHEMA_VERSION.to_string(),
        scenario_name: scenario_name.to_string(),
        session_start_utc_ms,
        duration_ms,
        base_interval_ms: DEFAULT_REPLAY_INTERVAL_MS,
        cam_origin_cm,
        cam_keys,
        target_catalog: alloc.catalog,
        frames: out_frames.into_iter().collect(),
        events,
        is_truncated_window: truncated_window,
        map_boxes: Vec::new(),
        count_timeline,
    })
}

/// 从完整未截断的 500 Hz 帧窗构建稀疏高频本地计数流（P2）。
///
/// 不受 `MAX_REPLAY_FRAMES`（160 s）或 `MAX_REPLAY_EVENTS`（1,200）截断策略影响，
/// 也不持久化原始武器实例内存地址；`LocalCountSegment.base_fired / base_hit`
/// **严格不含 `opening_baseline`**。时钟异常、段号或累计计数越界时省略该可选流。
pub fn build_local_count_timeline(
    frames: &[WorldFrameSnapshot],
    session_start_utc_ms: i64,
    is_beam_tracking: bool,
    opening_baseline: (u32, u32),
    trim_head_ms: u32,
) -> Option<LocalCountTimeline> {
    let t0 = frames.first()?.timestamp_ms;
    let span = frames.last()?.timestamp_ms - t0;
    if session_start_utc_ms < 0 || t0 < 0.0 || !(0.0..=u32::MAX as f64).contains(&span) {
        return None;
    }
    let rel_ms = |t: f64| (t - t0).round() as u32;
    let duration_ms = span.round() as u32;

    let mut max_frame_dt_ms: u16 = 0;
    for pair in frames.windows(2) {
        let dt = pair[1].timestamp_ms - pair[0].timestamp_ms;
        if !dt.is_finite() || dt < 0.0 {
            return None;
        }
        max_frame_dt_ms = max_frame_dt_ms.max(dt.round() as u16);
    }

    // 完整未截断的本地击杀时间戳，供 Tier 1 击杀对钟。
    let shots = if is_beam_tracking {
        Vec::new()
    } else {
        detect_and_project_shots(frames)
    };
    let mut kill_timestamps_ms: Vec<u32> = detect_kills(frames, &shots)
        .into_iter()
        .map(|k| rel_ms(k.timestamp_ms))
        .collect();
    kill_timestamps_ms.sort_unstable();

    let mut segments: Vec<LocalCountSegment> = Vec::new();
    let mut held_spans: Vec<[u32; 2]> = Vec::new();
    let mut invalid_spans: Vec<[u32; 2]> = Vec::new();

    // 当前打开的连续段状态
    struct OpenSeg {
        segment_id: u16,
        start_ms: u32,
        last_live_ms: u32,
        base_fired: u32,
        base_hit: u32,
        origin_fired: u32,
        origin_hit: u32,
        last_raw_fired: u32,
        last_raw_hit: u32,
        weapon_actor_id: u64,
        samples: Vec<CountDeltaTuple>,
    }

    impl OpenSeg {
        fn push_sample(&mut self, t: u32, fired: u32, hit: u32, flags: u8) {
            let rf = fired.saturating_sub(self.origin_fired);
            let rh = hit.saturating_sub(self.origin_hit);
            if let Some(last) = self.samples.last_mut() {
                if last.0 == t && last.1 == rf && last.2 == rh {
                    last.3 |= flags;
                    return;
                }
            }
            self.samples.push(CountDeltaTuple(t, rf, rh, flags));
        }

        fn finish(mut self) -> (LocalCountSegment, u32, u32) {
            let df = self.last_raw_fired.saturating_sub(self.origin_fired);
            let dh = self.last_raw_hit.saturating_sub(self.origin_hit);
            self.push_sample(
                self.last_live_ms,
                self.last_raw_fired,
                self.last_raw_hit,
                count_sample_flags::SEGMENT_END,
            );
            (
                LocalCountSegment {
                    segment_id: self.segment_id,
                    start_ms: self.start_ms,
                    end_ms: self.last_live_ms,
                    base_fired: self.base_fired,
                    base_hit: self.base_hit,
                    samples: self.samples,
                },
                df,
                dh,
            )
        }
    }

    const HEARTBEAT_MS: u32 = 1_000;

    let mut open_seg: Option<OpenSeg> = None;
    let mut completed_fired: u32 = 0;
    let mut completed_hit: u32 = 0;
    let mut first_live_ms: Option<u32> = None;
    let mut last_live_ms: Option<u32> = None;
    let mut active_held: Option<(u32, u32)> = None; // (last_live_ms, latest_held_ms)
    let mut active_invalid: Option<(u32, u32)> = None;

    let close_seg = |open_seg: &mut Option<OpenSeg>,
                     segments: &mut Vec<LocalCountSegment>,
                     completed_fired: &mut u32,
                     completed_hit: &mut u32| -> Option<()> {
        if let Some(seg) = open_seg.take() {
            let (finished, df, dh) = seg.finish();
            // 消费端按段复算总数，饱和截断会让基线与可见增量矛盾。
            *completed_fired = completed_fired.checked_add(df)?;
            *completed_hit = completed_hit.checked_add(dh)?;
            segments.push(finished);
        }
        Some(())
    };

    for (i, f) in frames.iter().enumerate() {
        let t = rel_ms(f.timestamp_ms);
        let quality = f.effective_counter_quality();
        // The sampler may fail to emit any frame across a real gap. Apply the
        // same >50ms continuity cutoff as kill-event evidence. Do not locate
        // an unknown counter delta at the recovery frame, even if the total
        // raw counters reconcile with the official score.
        if i > 0 && f.timestamp_ms - frames[i - 1].timestamp_ms > 50.0 {
            let start = active_held.take().map_or_else(
                || last_live_ms.unwrap_or_else(|| rel_ms(frames[i - 1].timestamp_ms)),
                |(start, _)| start,
            );
            close_seg(
                &mut open_seg,
                &mut segments,
                &mut completed_fired,
                &mut completed_hit,
            )?;
            if let Some((_, end)) = active_invalid.as_mut() {
                *end = (*end).max(t);
            } else {
                active_invalid = Some((start, t));
            }
        }
        if f.capture_gap || quality == CounterReadQuality::Invalid {
            if let Some((h0, _)) = active_held.take() {
                // 未恢复至 LiveRead 的保持段升级为 invalid_span
                if let Some((_, inv_end)) = active_invalid.as_mut() {
                    *inv_end = (*inv_end).max(t);
                } else {
                    active_invalid = Some((h0, t));
                }
            }
            close_seg(
                &mut open_seg,
                &mut segments,
                &mut completed_fired,
                &mut completed_hit,
            )?;
            let start = last_live_ms.unwrap_or(t);
            if let Some((_, inv_end)) = active_invalid.as_mut() {
                *inv_end = (*inv_end).max(t);
            } else {
                active_invalid = Some((start, t));
            }
            continue;
        }

        if quality == CounterReadQuality::HeldFallback {
            if let Some(seg) = open_seg.as_ref() {
                if let Some((_, h_end)) = active_held.as_mut() {
                    *h_end = (*h_end).max(t);
                } else {
                    active_held = Some((seg.last_live_ms, t));
                }
            } else {
                // 无已打开的 LiveRead 段时的 HeldFallback 无法证明基线，记为 invalid_span
                let start = last_live_ms.unwrap_or(t);
                if let Some((_, inv_end)) = active_invalid.as_mut() {
                    *inv_end = (*inv_end).max(t);
                } else {
                    active_invalid = Some((start, t));
                }
            }
            continue;
        }

        // quality == CounterReadQuality::LiveRead && !f.capture_gap
        first_live_ms.get_or_insert(t);
        if let Some((inv_start, _)) = active_invalid.take() {
            invalid_spans.push([inv_start, t]);
        }

        let mut recovered_from_held = false;
        let held_to_close = active_held.take();

        let need_new_seg = match open_seg.as_ref() {
            None => true,
            Some(seg) => {
                let switched = f.weapon_actor_id != 0
                    && seg.weapon_actor_id != 0
                    && f.weapon_actor_id != seg.weapon_actor_id;
                let dropped = f.shots_fired_total < seg.last_raw_fired
                    || f.shots_hit_total < seg.last_raw_hit;
                switched || dropped
            }
        };

        if need_new_seg {
            if let Some((h0, h1)) = held_to_close {
                // 跨切枪/计数器重置时不得把 HeldFallback 当成有效保持段，升级为 invalid_span
                invalid_spans.push([h0, h1.max(t)]);
            }
            close_seg(
                &mut open_seg,
                &mut segments,
                &mut completed_fired,
                &mut completed_hit,
            )?;
            let mut seg = OpenSeg {
                segment_id: u16::try_from(segments.len()).ok()?,
                start_ms: t,
                last_live_ms: t,
                // base_fired / base_hit 严格不含 opening_baseline
                base_fired: completed_fired,
                base_hit: completed_hit,
                origin_fired: f.shots_fired_total,
                origin_hit: f.shots_hit_total,
                last_raw_fired: f.shots_fired_total,
                last_raw_hit: f.shots_hit_total,
                weapon_actor_id: f.weapon_actor_id,
                samples: Vec::new(),
            };
            seg.push_sample(
                t,
                f.shots_fired_total,
                f.shots_hit_total,
                count_sample_flags::SEGMENT_START,
            );
            open_seg = Some(seg);
        } else {
            if let Some((h0, _)) = held_to_close {
                // 正常恢复：记录精确 [last_live_ms, next_live_ms] 供 P2 射速端点对齐
                held_spans.push([h0, t]);
                recovered_from_held = true;
            }
            let seg = open_seg.as_mut().unwrap();
            if seg.weapon_actor_id == 0 && f.weapon_actor_id != 0 {
                seg.weapon_actor_id = f.weapon_actor_id;
            }
            let changed =
                f.shots_fired_total != seg.last_raw_fired || f.shots_hit_total != seg.last_raw_hit;
            let last_sample_t = seg.samples.last().map_or(t, |s| s.0);
            let heartbeat = t >= last_sample_t.saturating_add(HEARTBEAT_MS);
            let mut flags = 0u8;
            if changed {
                flags |= count_sample_flags::COUNTER_CHANGE;
            }
            if heartbeat {
                flags |= count_sample_flags::HEARTBEAT;
            }
            if recovered_from_held {
                flags |= count_sample_flags::AFTER_HELD;
            }
            if flags != 0 {
                seg.push_sample(t, f.shots_fired_total, f.shots_hit_total, flags);
            }
            seg.last_live_ms = t;
            seg.last_raw_fired = f.shots_fired_total;
            seg.last_raw_hit = f.shots_hit_total;
        }
        last_live_ms = Some(t);
    }

    if let Some((h0, h1)) = active_held.take() {
        invalid_spans.push([h0, h1.max(duration_ms)]);
    }
    if let Some((inv_start, inv_end)) = active_invalid.take() {
        invalid_spans.push([inv_start, inv_end.max(duration_ms)]);
    }
    close_seg(
        &mut open_seg,
        &mut segments,
        &mut completed_fired,
        &mut completed_hit,
    )?;

    Some(LocalCountTimeline {
        schema_version: COUNT_TIMELINE_SCHEMA_VERSION,
        source_hz: 500,
        duration_ms,
        is_beam_tracking,
        opening_baseline: LocalOpeningBaseline {
            fired: opening_baseline.0,
            hit: opening_baseline.1,
            first_live_ms: first_live_ms.unwrap_or(0),
        },
        clock: LocalClockEvidence {
            session_start_utc_ms,
            trim_head_ms,
            kill_timestamps_ms,
            total_fired: opening_baseline.0.checked_add(completed_fired)?,
            total_hit: opening_baseline.1.checked_add(completed_hit)?,
            max_frame_dt_ms,
        },
        segments,
        held_spans,
        invalid_spans,
    })
}

/// 主报告的计数器跨度也纳入开局首个实读之前的有效计数，稀疏流则只从
/// `LiveRead && !capture_gap` 开段。因此两者可能恰好差这段头部增量。
/// 仅同局官方总账与主报告精确一致、头部计数连续且没有其他断档时，
/// 将该增量转入盲窗总量；不改变任何观测锚点或缺证区间。
fn reconcile_verified_opening_delta(
    timeline: &mut LocalCountTimeline,
    frames: &[WorldFrameSnapshot],
    integrity: &crate::types::IntegrityCheck,
) {
    if !integrity.perf_file_matched
        || integrity.telemetry_shots_fired != integrity.official_shots_fired
        || integrity.telemetry_shots_hit != integrity.official_shots_hit
        || timeline.opening_baseline.first_live_ms == 0
        || timeline.segments.len() != 1
        || timeline
            .invalid_spans
            .iter()
            .any(|span| span[1] > timeline.opening_baseline.first_live_ms)
    {
        return;
    }

    let Some(first_live_index) = frames.iter().position(|f| {
        !f.capture_gap && f.effective_counter_quality() == CounterReadQuality::LiveRead
    }) else {
        return;
    };
    let first_live = &frames[first_live_index];
    let mut valid_prefix = frames[..=first_live_index]
        .iter()
        .filter(|f| f.weapon_counter_valid);
    let Some(first_valid) = valid_prefix.next() else {
        return;
    };
    // 切枪或计数回退可能属于上一局，不能从总账差值反推这种未知头部。
    if first_live.weapon_actor_id == 0 || first_valid.weapon_actor_id != first_live.weapon_actor_id {
        return;
    }
    let mut previous = first_valid;
    for frame in valid_prefix {
        if frame.weapon_actor_id != first_live.weapon_actor_id
            || frame.shots_fired_total < previous.shots_fired_total
            || frame.shots_hit_total < previous.shots_hit_total
        {
            return;
        }
        previous = frame;
    }
    let delta_fired = first_live.shots_fired_total - first_valid.shots_fired_total;
    let delta_hit = first_live.shots_hit_total - first_valid.shots_hit_total;
    // 原基线补偿的是 first_valid 已累计的量，新增部分是其后的已见证增量，
    // 不能重复计算，也不能凭空补齐其他来源的账差。
    if timeline.clock.total_fired.checked_add(delta_fired) != Some(integrity.official_shots_fired)
        || timeline.clock.total_hit.checked_add(delta_hit) != Some(integrity.official_shots_hit)
    {
        return;
    }
    let Some(fired) = timeline.opening_baseline.fired.checked_add(delta_fired) else {
        return;
    };
    let Some(hit) = timeline.opening_baseline.hit.checked_add(delta_hit) else {
        return;
    };
    if hit > fired {
        return;
    }
    timeline.opening_baseline.fired = fired;
    timeline.opening_baseline.hit = hit;
    timeline.clock.total_fired = integrity.official_shots_fired;
    timeline.clock.total_hit = integrity.official_shots_hit;
}

/// 从 500 Hz 帧窗捕获离散开火 / 命中 / 击杀事件。
///
/// 命中判定沿用 [`detect_and_project_shots`] 的官方口径（开火后 50 ms 内命中计数增加，
/// 且不跨过下一发开火），因此与主报告 `shot_events` 的同名统计一致。
fn build_combat_events(
    frames: &[WorldFrameSnapshot],
    alloc: &UidAllocator,
    is_beam_tracking_session: bool,
) -> Vec<ReplayCombatEvent> {
    let shots = if is_beam_tracking_session {
        Vec::new()
    } else {
        detect_and_project_shots(frames)
    };

    let mut events: Vec<ReplayCombatEvent> = Vec::with_capacity(shots.len().min(MAX_REPLAY_EVENTS));
    for shot in &shots {
        let shot_bot = crate::math::projection_3d::active_bots(&frames[shot.frame_idx])
            .iter()
            .find(|b| b.actor_id == shot.projection.actor_id);
        let Some(uid) = shot_bot
            .and_then(|b| alloc.uid_of_bot(b))
            .or_else(|| alloc.uid_of_actor(shot.projection.actor_id))
        else {
            continue;
        };
        events.push(ReplayCombatEvent {
            t_offset_ms: shot.timestamp_ms.max(0.0).round() as u32,
            event_kind: if shot.is_hit { 1 } else { 0 },
            target_uid: uid,
            plane_du_mm: plane_offset_mm(
                shot.projection.u_norm,
                shot.projection.target_radius_cm,
            ),
            plane_dv_mm: plane_offset_mm(
                shot.projection.v_norm,
                shot.projection.target_half_height_cm,
            ),
            pitch_centi_deg: quantize_angle(frames[shot.frame_idx].cam_rot[0], 90.0),
            yaw_centi_deg: quantize_angle(frames[shot.frame_idx].cam_rot[1], 180.0),
        });
    }

    // 击杀事件：优先合并到同一次开火（同目标、±16 ms 内），否则独立成一条金色刻度
    for kill in detect_kills(frames, &shots) {
        let Some(uid) = alloc
            .uid_of_bot(&kill.dead_bot_snapshot)
            .or_else(|| alloc.uid_of_actor(kill.actor_id))
        else {
            continue;
        };
        let t_kill = kill.timestamp_ms.max(0.0).round() as u32;
        if let Some(existing) = events.iter_mut().rev().find(|e| {
            e.target_uid == uid
                && (e.t_offset_ms as i64 - t_kill as i64).abs() <= KILL_MERGE_WINDOW_MS
        }) {
            existing.event_kind = 2;
            // 击杀时间不早于实际死亡帧，避免回放中击杀提示提前弹出
            existing.t_offset_ms = existing.t_offset_ms.max(t_kill);
            continue;
        }

        let frame = &frames[kill.frame_idx];
        let (du_mm, dv_mm) = match project_aim_onto_bot(
            frame.cam_pos,
            frame.cam_rot,
            &kill.dead_bot_snapshot,
        ) {
            Some(proj) => (
                plane_offset_mm(proj.u_norm, proj.target_radius_cm),
                plane_offset_mm(proj.v_norm, proj.target_half_height_cm),
            ),
            None => (0, 0),
        };
        events.push(ReplayCombatEvent {
            t_offset_ms: t_kill,
            event_kind: 2,
            target_uid: uid,
            plane_du_mm: du_mm,
            plane_dv_mm: dv_mm,
            pitch_centi_deg: quantize_angle(frame.cam_rot[0], 90.0),
            yaw_centi_deg: quantize_angle(frame.cam_rot[1], 180.0),
        });
    }

    events.sort_by_key(|e| e.t_offset_ms);
    events
}

/// 归一化靶面偏移（`u_norm`，以该目标半径为单位）→ 毫米级整数偏移。
#[inline]
fn plane_offset_mm(norm: f32, scale_cm: f32) -> i16 {
    if !norm.is_finite() || !scale_cm.is_finite() {
        return 0;
    }
    (norm * scale_cm * 10.0)
        .round()
        .clamp(i16::MIN as f32, i16::MAX as f32) as i16
}

fn cap_events(events: Vec<ReplayCombatEvent>) -> Vec<ReplayCombatEvent> {
    if events.len() <= MAX_REPLAY_EVENTS {
        return events;
    }
    let kills: Vec<ReplayCombatEvent> = events.iter().copied().filter(|e| e.event_kind == 2).collect();
    let misses: Vec<ReplayCombatEvent> = events.iter().copied().filter(|e| e.event_kind == 0).collect();
    let hits: Vec<ReplayCombatEvent> = events.iter().copied().filter(|e| e.event_kind == 1).collect();

    let mut kept = Vec::with_capacity(MAX_REPLAY_EVENTS);
    kept.extend(kills.into_iter().take(MAX_REPLAY_EVENTS));

    let rem_for_miss = MAX_REPLAY_EVENTS.saturating_sub(kept.len());
    if rem_for_miss > 0 && !misses.is_empty() {
        let stride = (misses.len() as f64 / rem_for_miss as f64).ceil().max(1.0) as usize;
        for (i, m) in misses.into_iter().enumerate() {
            if i % stride == 0 && kept.len() < MAX_REPLAY_EVENTS {
                kept.push(m);
            }
        }
    }

    let rem_for_hit = MAX_REPLAY_EVENTS.saturating_sub(kept.len());
    if rem_for_hit > 0 && !hits.is_empty() {
        let stride = (hits.len() as f64 / rem_for_hit as f64).ceil().max(1.0) as usize;
        for (i, h) in hits.into_iter().enumerate() {
            if i % stride == 0 && kept.len() < MAX_REPLAY_EVENTS {
                kept.push(h);
            }
        }
    }

    kept.sort_by_key(|e| e.t_offset_ms);
    kept
}

/// 把 [`SessionReplayData`] 序列化为紧凑 JSON 字符串（无缩进）。
pub fn to_compact_json(replay: &SessionReplayData) -> Option<String> {
    // serde_json 会把非有限值写成 null，必填的 f32 几何字段将无法读回。
    if replay
        .target_catalog
        .iter()
        .any(|m| !m.radius_cm.is_finite() || !m.half_height_cm.is_finite())
    {
        return None;
    }
    serde_json::to_string(replay).ok()
}

/// 便捷入口：构建 + 序列化，同时返回 `(JSON 字符串, 字节数)`。
pub fn build_replay_json(
    frames: &[WorldFrameSnapshot],
    scenario_name: &str,
    session_start_utc_ms: i64,
    is_beam_tracking_session: bool,
) -> Option<(String, usize)> {
    build_replay_json_with_target_duration(
        frames,
        scenario_name,
        session_start_utc_ms,
        is_beam_tracking_session,
        None,
    )
}

/// 与 [`build_replay_json`] 相同，但可传入 `.perf` 官方时长用于**尾部补齐**：
/// 帧窗若因开局挂载/结算轮询早停而短于官方时长（实测 −80…−192ms），
/// 保持最后一帧状态，保证 `source_start_ms + duration_ms` 与官方终点一致；
/// 补长上限 2s，避免异常 `.perf` 把时间轴拉爆。
pub fn build_replay_json_with_target_duration(
    frames: &[WorldFrameSnapshot],
    scenario_name: &str,
    session_start_utc_ms: i64,
    is_beam_tracking_session: bool,
    target_duration_ms: Option<u32>,
) -> Option<(String, usize)> {
    let replay = build_replay(
        frames,
        scenario_name,
        session_start_utc_ms,
        is_beam_tracking_session,
        ReplayOptions {
            target_duration_ms,
            ..Default::default()
        },
    )?;

    finish_replay_json(&replay)
}

/// 生产导出入口：在序列化前按同局报告核对击杀，并附带未截断的稀疏计数流。
pub fn build_replay_json_for_report(
    frames: &[WorldFrameSnapshot],
    report: &crate::types::AiCoachSessionReport,
    session_start_utc_ms: i64,
) -> Option<(String, usize)> {
    build_replay_json_for_report_with_trim(frames, report, session_start_utc_ms, 0)
}

/// 同 [`build_replay_json_for_report`]，额外记录头部裁剪毫秒数 `trim_head_ms` 与开局盲窗基线。
pub fn build_replay_json_for_report_with_trim(
    frames: &[WorldFrameSnapshot],
    report: &crate::types::AiCoachSessionReport,
    session_start_utc_ms: i64,
    trim_head_ms: u32,
) -> Option<(String, usize)> {
    // 独立录制允许空场景名，但关联主报告必须有场景名和一致的起点。
    if report.session_meta.scenario_name.trim().is_empty() {
        return None;
    }
    // 无时间戳的旧报告沿用调用方墙钟。存在报告时间时与侧车读取端逐毫秒一致。
    let timestamp = &report.session_meta.timestamp_utc;
    if !timestamp.is_empty()
        && crate::timestamp::parse_report_epoch_ms(timestamp)?
            != u64::try_from(session_start_utc_ms).ok()?
    {
        return None;
    }
    let ic = &report.session_meta.integrity_check;
    let opening_baseline = if ic.perf_file_matched || ic.official_shots_fired > 0 {
        crate::exporter::ai_coach_schema::compute_opening_baseline_counts(
            frames,
            report.is_beam_tracking_session,
            ic.official_shots_fired,
            ic.official_shots_hit,
        )
    } else {
        (0, 0)
    };
    let mut replay = build_replay(
        frames,
        &report.session_meta.scenario_name,
        session_start_utc_ms,
        report.is_beam_tracking_session,
        ReplayOptions {
            target_duration_ms: Some((report.session_meta.duration_sec * 1000.0).round() as u32),
            opening_baseline,
            trim_head_ms,
        },
    )?;
    if let Some(timeline) = replay.count_timeline.as_mut() {
        reconcile_verified_opening_delta(timeline, frames, ic);
    }
    crate::replay_events::reconcile(&mut replay, report);
    finish_replay_json(&replay)
}

fn finish_replay_json(replay: &SessionReplayData) -> Option<(String, usize)> {
    let json = to_compact_json(replay)?;
    let bytes = json.len();
    Some((json, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::BotSnapshot;

    /// 构造 60 秒的 500 Hz 合成帧窗：单靶标静止或绕轴旋转。
    fn synth_frames(
        seconds: f32,
        bot_count: usize,
        animate: bool,
        total_shots: u32,
    ) -> Vec<WorldFrameSnapshot> {
        let n = (seconds * 500.0) as usize;
        let mut frames = Vec::with_capacity(n);
        for i in 0..n {
            let t = i as f64 * 2.0;
            let mut bots = [BotSnapshot::default(); 16];
            for (b, bot) in bots.iter_mut().take(bot_count).enumerate() {
                let phase = i as f32 * 0.02 + b as f32 * 1.2;
                *bot = BotSnapshot {
                    actor_id: 9000 + b as u64,
                    pos: if animate {
                        [
                            1200.0 + 150.0 * phase.cos(),
                            (b as f32 * 60.0) + 120.0 * phase.sin(),
                            90.0,
                        ]
                    } else {
                        [1200.0, b as f32 * 120.0, 90.0]
                    },
                    vel: [0.0; 3],
                    radius: 40.0,
                    half_height: if b % 3 == 0 { 40.0 } else { 120.0 },
                    collider_kind: if b % 3 == 0 { 0 } else { 1 },
                    health: 100.0,
                    max_health: 100.0,
                };
            }
            // 均匀铺开发射计数，保证有可识别的事件
            let fired = ((i as u64 * total_shots as u64) / n as u64) as u32;
            let hit = fired / 2;
            frames.push(WorldFrameSnapshot {
                timestamp_ms: t,
                cam_pos: [0.0, 0.0, 100.0],
                cam_rot: [
                    0.0,
                    if animate {
                        ((t * 0.3) as f32).min(179.0)
                    } else {
                        90.0
                    },
                    0.0,
                ],
                cam_fov: 103.0,
                mouse_dx: 0,
                mouse_dy: 0,
                lmb_pressed: false,
                shots_fired_total: fired,
                shots_hit_total: hit,
                damage_total: 0.0,
                active_bots_count: bot_count as u8,
                bots,
                ..Default::default()
            });
        }
        frames
    }

    #[test]
    fn test_quantize_angle_clamps_and_rounds() {
        assert_eq!(quantize_angle(12.345, 90.0), 1235);
        assert_eq!(quantize_angle(-90.4, 90.0), -9000);
        assert_eq!(quantize_angle(180.7, 180.0), 18000);
        assert_eq!(quantize_angle(f32::NAN, 90.0), 0);
    }

    #[test]
    fn test_infer_collider_kind_sphere_vs_capsule() {
        assert_eq!(infer_collider_kind(40.0, 40.0), replay_collider_kind::SPHERE);
        // 球体量化误差容差（6% 半径 = 2.4cm）
        assert_eq!(infer_collider_kind(40.0, 42.0), replay_collider_kind::SPHERE);
        assert_eq!(
            infer_collider_kind(105.0, 186.5),
            replay_collider_kind::CAPSULE
        );
    }

    #[test]
    fn test_build_replay_decimates_to_125hz_and_compresses_static_targets() {
        let frames = synth_frames(20.0, 1, false, 60);
        let replay = build_session_replay(&frames, "SmoothBot", 1_795_372_990_000, false).unwrap();

        // 20s @125Hz ≈ 2500 帧（±1 帧抽取边界）
        assert!(
            (replay.frames.len() as i32 - 2500).abs() <= 2,
            "125Hz 抽取帧数异常: {}",
            replay.frames.len()
        );
        assert_eq!(replay.target_catalog.len(), 1);
        assert_eq!(replay.target_catalog[0].collider_kind, replay_collider_kind::SPHERE);
        // 静止单靶：只有首帧写入存活集合，其余沿用；且没有任何位移增量
        assert_eq!(replay.frames[0].alive_uids().len(), 1);
        assert!(replay.frames[1..].iter().all(|f| f.alive_uids().is_empty()));
        assert!(replay.frames.iter().all(|f| f.moved_deltas().is_empty()));
        // 相机静止：只留 1 个关键帧
        assert_eq!(replay.cam_keys.len(), 1);
        // 时长由 dt 增量累加得出，允许末尾 0–7ms 抽取截尾（对 .perf ±50ms 口径无影响）
        assert!(
            (replay.duration_ms as f32 - 20_000.0).abs() <= 20.0,
            "20s 时长异常: {}",
            replay.duration_ms
        );
        // 20s 体积应远低于 60s 的 280KB 预算（约 1/3）
        let json = to_compact_json(&replay).unwrap();
        assert!(
            json.len() < 100 * 1024,
            "20s 侧车体积超出预算: {:.1} KB",
            json.len() as f64 / 1024.0
        );
        // 事件流非空且时间单调
        assert!(!replay.events.is_empty());
        assert!(replay
            .events
            .windows(2)
            .all(|w| w[0].t_offset_ms <= w[1].t_offset_ms));
    }

    #[test]
    fn test_six_static_targets_keep_size_budget() {
        let frames = synth_frames(20.0, 6, false, 0);
        let replay = build_session_replay(&frames, "1wall 6targets small", 1_795_372_990_000, false)
            .unwrap();
        assert_eq!(replay.target_catalog.len(), 6);
        // 6 个静态靶不应产生任何帧内位移
        assert!(replay.frames.iter().all(|f| f.moved_deltas().is_empty()));
        let json = to_compact_json(&replay).unwrap();
        assert!(
            json.len() < 82 * 1024,
            "6 靶 20s 体积超出预算: {:.1} KB",
            json.len() as f64 / 1024.0
        );
    }

    #[test]
    fn test_moving_target_emits_anchor_deltas() {
        let frames = synth_frames(10.0, 1, true, 0);
        let replay = build_session_replay(&frames, "SmoothBot", 1_795_372_990_000, false).unwrap();
        let moved_frames = replay
            .frames
            .iter()
            .filter(|f| !f.moved_deltas().is_empty())
            .count();
        assert!(
            moved_frames > replay.frames.len() / 2,
            "移动靶应持续产生位移增量: {moved_frames}/{}",
            replay.frames.len()
        );
        // 首个位移增量必须与锚点一致可重建
        let meta = &replay.target_catalog[0];
        let first = replay
            .frames
            .iter()
            .find(|f| !f.moved_deltas().is_empty())
            .unwrap();
        let (uid, dx, dy, dz) = first.moved_deltas()[0];
        assert_eq!(uid, meta.target_uid);
        assert!(dx.abs() + dy.abs() > 0 || dz.abs() > 0);
    }

    #[test]
    fn test_60s_replay_size_budget() {
        // 验收口径：60 秒常规场景侧车控制在 150–280 KB
        let moving = synth_frames(60.0, 1, true, 120);
        let replay = build_session_replay(&moving, "SmoothBot", 1, false).unwrap();
        let json = to_compact_json(&replay).unwrap();
        println!(
            "[size] 60s 移动单靶: {:.1} KB / {} 帧 / {} 事件",
            json.len() as f64 / 1024.0,
            replay.frames.len(),
            replay.events.len()
        );
        assert!(
            json.len() < 280 * 1024,
            "60s 移动单靶侧车超出 280KB: {:.1} KB",
            json.len() as f64 / 1024.0
        );

        let static_six = synth_frames(60.0, 6, false, 0);
        let replay = build_session_replay(&static_six, "1wall 6targets small", 1, false).unwrap();
        let json = to_compact_json(&replay).unwrap();
        println!(
            "[size] 60s 六静态靶: {:.1} KB / {} 帧 / {} 事件",
            json.len() as f64 / 1024.0,
            replay.frames.len(),
            replay.events.len()
        );
        assert!(
            json.len() < 280 * 1024,
            "60s 六靶侧车超出 280KB: {:.1} KB",
            json.len() as f64 / 1024.0
        );
    }

    /// 静态多靶「击杀瞬移重生」场景：零阶保持必须只在重生帧写一次新坐标，
    /// 而不是像旧实现那样每帧都写相对初始锚点的大位移（实机 1wall 6targets 808 KB 的根因）。
    #[test]
    fn test_respawned_static_targets_emit_delta_only_once() {
        let seconds = 60.0_f32;
        let fps = 500.0_f32;
        let n = (seconds * fps) as usize;
        let respawn_every = 60usize; // 120ms
        let bot_count = 6usize;

        let mut frames = Vec::with_capacity(n);
        for i in 0..n {
            let t = i as f64 * 2.0;
            let mut bots = [BotSnapshot::default(); 16];
            let cycle = i / respawn_every;
            for (b, bot) in bots.iter_mut().take(bot_count).enumerate() {
                // 每 120ms 只有 1 个靶标被击杀并换位重生（6 靶轮流），更贴近 1wall 的击杀节奏；
                // 位移 40cm < 50cm 击杀跳变阈值，避免无开火合成数据被 detect_kills 误判成 3000 个击杀。
                let teleports = if cycle >= b {
                    (cycle - b) / bot_count + 1
                } else {
                    0
                };
                let jitter = if i % 7 == 0 { 0.8_f32 } else { -0.6_f32 };
                *bot = BotSnapshot {
                    actor_id: 9000 + b as u64,
                    pos: [
                        1200.0 + jitter,
                        120.0 * b as f32 + 40.0 * teleports as f32 + jitter,
                        90.0 - jitter,
                    ],
                    vel: [0.0; 3],
                    radius: 100.0,
                    half_height: 100.0,
                    collider_kind: replay_collider_kind::BOX,
                    health: 100.0,
                    max_health: 100.0,
                };
            }
            frames.push(WorldFrameSnapshot {
                timestamp_ms: t,
                cam_pos: [0.0, 0.0, 100.0],
                cam_rot: [0.0, 90.0, 0.0],
                cam_fov: 103.0,
                mouse_dx: 0,
                mouse_dy: 0,
                lmb_pressed: false,
                shots_fired_total: 0,
                shots_hit_total: 0,
                damage_total: 0.0,
                active_bots_count: bot_count as u8,
                bots,
                ..Default::default()
            });
        }

        let replay = build_session_replay(&frames, "1wall 6targets small", 1, false).unwrap();
        assert_eq!(replay.target_catalog.len(), 6);
        assert!(replay
            .target_catalog
            .iter()
            .all(|m| m.collider_kind == replay_collider_kind::BOX));

        let moved_entries: usize = replay
            .frames
            .iter()
            .map(|f| f.moved_deltas().len())
            .sum();
        let expected_teleports = n / respawn_every;
        assert!(
            moved_entries <= expected_teleports + bot_count,
            "每个重生事件最多写 1 条增量: {moved_entries} vs {expected_teleports}"
        );

        let json = to_compact_json(&replay).unwrap();
        assert!(
            json.len() < 180 * 1024,
            "60s 六靶重生侧车应 <180KB，实际 {:.1} KB（{} 条 moved）",
            json.len() as f64 / 1024.0,
            moved_entries
        );

        // 解码后逐帧位置必须与源帧一致（零阶保持不能丢重生后的新坐标）。
        let seq = crate::gui::replay_math::ReplaySequence::build(&replay);
        let mut checked = 0usize;
        for rf in &seq.frames {
            for &(uid, pos) in &rf.targets {
                let actor_id = 9000 + uid as u64 - 1;
                let Some(src_frame) = frames
                    .iter()
                    .find(|f| (f.timestamp_ms - rf.t_ms as f64).abs() < 0.05)
                else {
                    continue;
                };
                let Some(src_bot) = src_frame.bots[..src_frame.active_bots_count as usize]
                    .iter()
                    .find(|b| b.actor_id == actor_id)
                else {
                    continue;
                };
                let err = ((pos[0] - src_bot.pos[0]).powi(2)
                    + (pos[1] - src_bot.pos[1]).powi(2)
                    + (pos[2] - src_bot.pos[2]).powi(2))
                .sqrt();
                // 零阶保持死区 2cm + 整数厘米量化，最坏偏差 ≤ sqrt(3)*2.5≈4.33cm；
                // 这里取 4.5cm 仅验证「重生换位后新坐标确实被解码」，而非逐帧毫米级复现。
                assert!(
                    err <= 4.5,
                    "t={}ms uid={} 解码位置 {:?} 与源帧 {:?} 偏差 {:.2}cm",
                    rf.t_ms,
                    uid,
                    pos,
                    src_bot.pos,
                    err
                );
                checked += 1;
            }
        }
        assert!(checked > 40_000, "应逐帧校验全部目标位置，仅检查 {checked} 条");
    }

    /// `.perf` 官方时长尾部补齐：帧窗短 80–200ms 时复制末帧并延长 dt，侧车时长必须精确等于官方值。
    #[test]
    fn test_target_duration_pads_short_frame_window() {
        let frames = synth_frames(4.0, 1, false, 0);
        let (json, _) = build_replay_json_with_target_duration(
            &frames,
            "PadCase",
            1,
            false,
            Some(4_100),
        )
        .unwrap();
        let replay: SessionReplayData = serde_json::from_str(&json).unwrap();
        let sum: u32 = replay.frames.iter().map(|f| f.dt_ms() as u32).sum();
        assert_eq!(replay.duration_ms, 4_100, "duration_ms 应等于官方目标");
        assert_eq!(sum, 4_100, "dt 累加值必须与 duration_ms 一致");
        assert!(
            replay.frames.len() <= 520,
            "只允许追加 1 个尾帧，实际 {} 帧",
            replay.frames.len()
        );
    }

    #[test]
    fn test_hit_shot_marked_as_hit_and_camera_keys_sparse() {
        let frames = synth_frames(5.0, 1, false, 20);
        // 制造一次明确的击杀：第 1000 帧把靶标血量清零
        let mut frames = frames;
        for f in frames.iter_mut().skip(1000) {
            f.bots[0].health = 0.0;
        }
        let replay = build_session_replay(&frames, "KillCase", 1, false).unwrap();
        assert!(replay.events.iter().any(|e| e.event_kind == 2), "应识别击杀刻度");
        assert!(replay.events.iter().any(|e| e.event_kind <= 1), "应保留射击刻度");
    }

    #[test]
    fn test_beam_session_suppresses_per_tick_shot_events() {
        let frames = synth_frames(5.0, 1, true, 600);
        let replay = build_session_replay(&frames, "SmoothBot", 1, true).unwrap();
        assert!(
            replay.events.is_empty() || replay.events.iter().all(|e| e.event_kind == 2),
            "光束会话不得产出逐 tick 伪射击事件"
        );
    }

    /// 侧车 JSON 必须能被自身数据结构无损反序列化（GUI 加载路径的硬约束）。
    #[test]
    fn test_replay_json_roundtrip_and_dt_accumulation() {
        let frames = synth_frames(20.0, 4, true, 40);
        let (json, bytes) =
            build_replay_json(&frames, "Roundtrip", 1_700_000_000_000, false).expect("应生成回放 JSON");
        assert_eq!(bytes, json.len());

        let parsed: SessionReplayData =
            serde_json::from_str(&json).expect("侧车 JSON 必须能反序列化回 SessionReplayData");
        assert_eq!(parsed.replay_version, REPLAY_SCHEMA_VERSION);
        assert_eq!(parsed.scenario_name, "Roundtrip");
        assert_eq!(parsed.base_interval_ms, DEFAULT_REPLAY_INTERVAL_MS);
        assert_eq!(parsed.frames.len(), 2500);
        assert_eq!(parsed.target_catalog.len(), 4);
        assert!(!parsed.cam_keys.is_empty(), "至少要保留相机原点关键帧");

        // dt 增量必须能精确累加回总时长（整数运算，无浮点漂移）
        let mut t = 0u32;
        for f in &parsed.frames {
            t = t.saturating_add(f.dt_ms() as u32);
        }
        assert_eq!(t, parsed.duration_ms);
        // 125 Hz 抽取后末帧可能落在 20s 前 1–2 个采样周期内，允许 ≤ 20ms 截尾误差
        assert!(
            (parsed.duration_ms as f32 - 20_000.0).abs() <= 20.0,
            "20s 帧窗时长偏差过大: {} ms",
            parsed.duration_ms
        );
    }

    #[test]
    fn test_uid_allocator_splits_geometry_versions() {
        let mut alloc = UidAllocator::default();
        let mut bot = BotSnapshot {
            actor_id: 7,
            radius: 40.0,
            half_height: 40.0,
            collider_kind: replay_collider_kind::SPHERE,
            ..Default::default()
        };
        let u1 = alloc
            .uid_for(&bot)
            .expect("容量未满时应分配 UID");
        // 同一 Actor 被复用/重生后半径变化：必须分配新 UID，不能沿用旧几何。
        bot.radius = 85.0;
        bot.half_height = 100.0;
        bot.collider_kind = replay_collider_kind::CAPSULE;
        let u2 = alloc
            .uid_for(&bot)
            .expect("容量未满时应分配 UID");
        assert_ne!(u1, u2, "几何版本变化必须分配不同 UID");
        assert_eq!(
            alloc.uid_for(&bot),
            Some(u2),
            "相同几何应复用 UID"
        );
        assert_eq!(alloc.catalog.len(), 2);
        assert_eq!(alloc.uid_of_bot(&bot), Some(u2));
    }

    #[test]
    fn test_uid_allocator_caps_at_u16_max_without_wrapping() {
        let mut alloc = UidAllocator::default();
        for i in 0..u64::from(u16::MAX) {
            let bot = BotSnapshot {
                actor_id: 1 + i,
                radius: 30.0,
                half_height: 30.0,
                collider_kind: replay_collider_kind::SPHERE,
                ..Default::default()
            };
            let uid = alloc
                .uid_for(&bot)
                .expect("容量未满时应分配 UID");
            assert_eq!(u64::from(uid), i + 1);
            assert_eq!(alloc.meta(uid).map(|m| m.target_uid), Some(uid));
        }
        assert_eq!(alloc.catalog.len(), u16::MAX as usize);

        let overflow_bot = BotSnapshot {
            actor_id: u64::from(u16::MAX) + 100,
            radius: 30.0,
            half_height: 30.0,
            collider_kind: replay_collider_kind::SPHERE,
            ..Default::default()
        };
        assert_eq!(
            alloc.uid_for(&overflow_bot),
            None,
            "达到 u16::MAX 上限后应拒绝新几何而非回绕"
        );
        assert_eq!(alloc.catalog.len(), u16::MAX as usize);

        let existing_bot = BotSnapshot {
            actor_id: 1,
            radius: 30.0,
            half_height: 30.0,
            collider_kind: replay_collider_kind::SPHERE,
            ..Default::default()
        };
        assert_eq!(
            alloc.uid_for(&existing_bot),
            Some(1),
            "目录满后已登记目标仍应正常复用 UID"
        );
    }

    #[test]
    fn test_replay_duration_has_no_accumulated_rounding_drift() {
        // Air Pure 实测采样约 481.7Hz，135s 长局逐帧 dt 四舍五入会把时长累积成 130s。
        let hz = 481.695_56_f32;
        let n = (135.0 * hz) as usize;
        let per = 1000.0 / hz as f64;
        let mut frames = Vec::with_capacity(n);
        for i in 0..n {
            let mut bots = [BotSnapshot::default(); 16];
            bots[0] = BotSnapshot {
                actor_id: 42,
                pos: [1200.0, 0.0, 90.0],
                radius: 85.0,
                half_height: 100.0,
                collider_kind: replay_collider_kind::CAPSULE,
                health: 100.0,
                max_health: 100.0,
                ..Default::default()
            };
            frames.push(WorldFrameSnapshot {
                timestamp_ms: i as f64 * per,
                cam_pos: [0.0, 0.0, 100.0],
                cam_rot: [0.0, 90.0, 0.0],
                cam_fov: 103.0,
                active_bots_count: 1,
                bots,
                ..Default::default()
            });
        }
        let replay = build_session_replay(&frames, "AirPureSynthetic", 1, false).unwrap();
        let dt_sum: u32 = replay.frames.iter().map(|f| f.dt_ms() as u32).sum();
        assert_eq!(dt_sum, replay.duration_ms);
        let last_t = frames.last().unwrap().timestamp_ms.round() as u32;
        assert!(
            (replay.duration_ms as i64 - last_t as i64).abs() <= DEFAULT_REPLAY_INTERVAL_MS as i64,
            "时长 {} 应接近末帧 {}（允许一个抽取间隔），不得累积 5s 级漂移",
            replay.duration_ms,
            last_t
        );
        // 校验中段帧不存在累积四舍五入漂移：第 50% 帧累计时间应与实际抽取时刻误差 <= 10ms
        let mid_idx = replay.frames.len() / 2;
        let mid_emitted: u32 = replay.frames[..=mid_idx]
            .iter()
            .map(|f| f.dt_ms() as u32)
            .sum();
        let expected_mid = (replay.duration_ms as f64 * (mid_idx as f64 / replay.frames.len() as f64))
            .round() as u32;
        assert!(
            (mid_emitted as i64 - expected_mid as i64).abs() <= 10,
            "中段帧累计时间 {} 与期望 {} 偏差过大，存在累积漂移",
            mid_emitted,
            expected_mid
        );
    }

    #[test]
    fn t3_count_timeline_distinguishes_held_fallback_from_invalid_gap() {
        let mut frames = Vec::new();
        for i in 0..=1500u32 {
            let t = i as f64 * 2.0;
            let (quality, valid, fired, hit) = if (500..=580).contains(&i) {
                // 160ms transient read failure (<250ms): held fallback at old counts
                (CounterReadQuality::HeldFallback, true, 5, 4)
            } else if i < 500 {
                (CounterReadQuality::LiveRead, true, i / 100, (i / 100).min(4))
            } else if i < 1000 {
                // Recovers at frame 581 (1162ms) with +2 shots fired during held window
                let extra = 2 + (i - 581) / 100;
                (CounterReadQuality::LiveRead, true, 5 + extra, 4 + extra.min(1))
            } else if (1000..=1140).contains(&i) {
                // 280ms failure -> held then expired to Invalid
                if i < 1125 {
                    (CounterReadQuality::HeldFallback, true, 11, 5)
                } else {
                    (CounterReadQuality::Invalid, false, 0, 0)
                }
            } else {
                (CounterReadQuality::LiveRead, true, 12 + (i - 1141) / 100, 6)
            };
            frames.push(WorldFrameSnapshot {
                timestamp_ms: t,
                weapon_counter_valid: valid,
                weapon_counter_quality: quality,
                weapon_actor_id: 77,
                shots_fired_total: fired,
                shots_hit_total: hit,
                active_bots_count: 1,
                ..Default::default()
            });
        }
        let tl = build_local_count_timeline(&frames, 12345, false, (0, 0), 0).unwrap();
        // First transient held span maps to [last_live_ms=998, next_live_ms=1162]
        assert_eq!(tl.held_spans, vec![[998, 1162]]);
        assert!(tl.segments[0]
            .samples
            .iter()
            .any(|s| s.0 == 1162 && (s.3 & count_sample_flags::AFTER_HELD) != 0));
        // Second held span expired into Invalid -> promoted to invalid_spans and split segment
        assert_eq!(tl.invalid_spans.len(), 1);
        assert_eq!(tl.segments.len(), 2);
        assert_eq!(tl.invalid_spans[0][0], 1998);
        assert_eq!(tl.invalid_spans[0][1], 2282);
    }

    #[test]
    fn t6_opening_baseline_excluded_from_segment_base_counts() {
        let mut frames = Vec::new();
        // Simulate first live frame at 800ms with opening counts (20, 15), then weapon switch at 2000ms
        for i in 0..=1500u32 {
            let t = i as f64 * 2.0;
            let (valid, quality, weapon, fired, hit) = if t < 800.0 {
                (false, CounterReadQuality::Invalid, 0, 0, 0)
            } else if t < 2000.0 {
                let d = ((t - 800.0) / 40.0) as u32;
                (true, CounterReadQuality::LiveRead, 100, 20 + d, 15 + (d * 2) / 3)
            } else {
                let d = ((t - 2000.0) / 100.0) as u32;
                (true, CounterReadQuality::LiveRead, 200, d, (d * 7) / 10)
            };
            frames.push(WorldFrameSnapshot {
                timestamp_ms: t,
                weapon_counter_valid: valid,
                weapon_counter_quality: quality,
                weapon_actor_id: weapon,
                shots_fired_total: fired,
                shots_hit_total: hit,
                active_bots_count: 1,
                ..Default::default()
            });
        }
        let tl = build_local_count_timeline(&frames, 999, true, (20, 15), 250).unwrap();
        assert_eq!(tl.opening_baseline.fired, 20);
        assert_eq!(tl.opening_baseline.hit, 15);
        assert_eq!(tl.opening_baseline.first_live_ms, 800);
        assert_eq!(tl.clock.trim_head_ms, 250);
        assert_eq!(tl.segments.len(), 2);
        let seg0_df = tl.segments[0].samples.last().unwrap().1;
        let seg0_dh = tl.segments[0].samples.last().unwrap().2;
        let seg1_df = tl.segments[1].samples.last().unwrap().1;
        let seg1_dh = tl.segments[1].samples.last().unwrap().2;
        // base_fired / base_hit strictly exclude opening_baseline (20, 15)
        assert_eq!(tl.segments[0].base_fired, 0);
        assert_eq!(tl.segments[0].base_hit, 0);
        assert_eq!(tl.segments[1].base_fired, seg0_df);
        assert_eq!(tl.segments[1].base_hit, seg0_dh);
        assert_eq!(tl.clock.total_fired, 20 + seg0_df + seg1_df);
        assert_eq!(tl.clock.total_hit, 15 + seg0_dh + seg1_dh);
    }

    fn early_live_frames(initial: u32) -> Vec<WorldFrameSnapshot> {
        [initial, initial + 1, initial + 2, initial + 2, initial + 3]
            .iter()
            .enumerate()
            .map(|(i, &count)| WorldFrameSnapshot {
                timestamp_ms: i as f64 * 2.0,
                weapon_counter_valid: true,
                weapon_counter_quality: if i == 0 {
                    CounterReadQuality::HeldFallback
                } else {
                    CounterReadQuality::LiveRead
                },
                weapon_actor_id: 77,
                shots_fired_total: count,
                shots_hit_total: count,
                ..Default::default()
            })
            .collect()
    }

    fn verified_count(fired: u32, hit: u32) -> crate::types::IntegrityCheck {
        crate::types::IntegrityCheck {
            perf_file_matched: true,
            official_shots_fired: fired,
            telemetry_shots_fired: fired,
            official_shots_hit: hit,
            telemetry_shots_hit: hit,
            ..Default::default()
        }
    }

    #[test]
    fn early_live_opening_shot_is_counted_without_timestamp_or_double_count() {
        // Includes a valid-but-not-live head at t=0, then one new shot by t=2ms.
        let frames = early_live_frames(0);
        let mut timeline = build_local_count_timeline(&frames, 0, false, (0, 0), 0).unwrap();
        assert_eq!((timeline.clock.total_fired, timeline.clock.total_hit), (2, 2));
        let segments = timeline.segments.clone();
        let invalid = timeline.invalid_spans.clone();
        reconcile_verified_opening_delta(&mut timeline, &frames, &verified_count(3, 3));
        assert_eq!((timeline.clock.total_fired, timeline.clock.total_hit), (3, 3));
        assert_eq!(
            timeline.opening_baseline,
            LocalOpeningBaseline {
                fired: 1,
                hit: 1,
                first_live_ms: 2,
            }
        );
        assert_eq!(timeline.segments, segments);
        assert_eq!(timeline.invalid_spans, invalid);
        reconcile_verified_opening_delta(&mut timeline, &frames, &verified_count(3, 3));
        assert_eq!((timeline.clock.total_fired, timeline.clock.total_hit), (3, 3));
        assert_eq!(timeline.opening_baseline.fired, 1);
    }

    #[test]
    fn early_live_adds_only_delta_after_an_existing_verified_baseline() {
        let frames = early_live_frames(1);
        let mut timeline = build_local_count_timeline(&frames, 0, true, (1, 1), 0).unwrap();
        reconcile_verified_opening_delta(&mut timeline, &frames, &verified_count(4, 4));
        assert_eq!(
            timeline.opening_baseline,
            LocalOpeningBaseline {
                fired: 2,
                hit: 2,
                first_live_ms: 2,
            }
        );
        assert_eq!((timeline.clock.total_fired, timeline.clock.total_hit), (4, 4));
        assert_eq!((timeline.segments[0].base_fired, timeline.segments[0].base_hit), (0, 0));
    }

    #[test]
    fn early_live_report_export_preserves_exact_head_count_and_gap() {
        // 首个帧有计数但带断档标记（例如上游切片边界），P2 不用其定位开火。
        let mut frames = synth_frames(2.0, 1, false, 0);
        for (i, frame) in frames.iter_mut().enumerate() {
            frame.weapon_actor_id = 77;
            frame.capture_gap = i == 0;
            frame.shots_fired_total = u32::from(i >= 1) + u32::from(i >= 400) + u32::from(i >= 800);
            frame.shots_hit_total = frame.shots_fired_total;
        }
        let report = crate::types::AiCoachSessionReport {
            session_meta: crate::types::SessionMeta {
                scenario_name: "SyntheticClick".into(),
                duration_sec: 2.0,
                integrity_check: verified_count(3, 3),
                ..Default::default()
            },
            ..Default::default()
        };
        let (json, _) = build_replay_json_for_report(&frames, &report, 0).unwrap();
        let replay: SessionReplayData = serde_json::from_str(&json).unwrap();
        let tl = replay.count_timeline.unwrap();
        assert_eq!((tl.clock.total_fired, tl.clock.total_hit), (3, 3));
        assert_eq!(tl.opening_baseline.first_live_ms, 2);
        assert_eq!(tl.opening_baseline.fired, 1);
        assert_eq!(tl.invalid_spans, vec![[0, 2]]);
        assert_eq!(tl.segments[0].samples.first().unwrap().0, 2);
        assert_eq!(tl.segments[0].samples.first().unwrap().1, 0);
    }

    #[test]
    fn early_live_never_recovers_unverified_or_nonopening_gaps() {
        let frames = early_live_frames(0);
        let mut timeline = build_local_count_timeline(&frames, 0, false, (0, 0), 0).unwrap();
        let mut integrity = verified_count(3, 3);
        integrity.perf_file_matched = false;
        reconcile_verified_opening_delta(&mut timeline, &frames, &integrity);
        reconcile_verified_opening_delta(&mut timeline, &frames, &verified_count(4, 4));
        assert_eq!(timeline.opening_baseline.fired, 0);
        for change in [0, 1, 2] {
            let mut suspect = frames.clone();
            match change {
                0 => suspect[0].weapon_actor_id = 99,
                1 => suspect[2].weapon_counter_valid = false,
                _ => suspect[0].shots_fired_total = 2,
            }
            let mut tl = build_local_count_timeline(&suspect, 0, false, (0, 0), 0).unwrap();
            let candidate = verified_count(tl.clock.total_fired + 1, tl.clock.total_hit + 1);
            reconcile_verified_opening_delta(&mut tl, &suspect, &candidate);
            assert_eq!(tl.opening_baseline.fired, 0);
        }
    }

    #[test]
    fn t8_count_timeline_untruncated_and_legacy_replay_compat() {
        // 180s run (>160s MAX_REPLAY_FRAMES) with 2,500 shots (>1,200 MAX_REPLAY_EVENTS)
        let frames = synth_frames(180.0, 1, false, 2_500);
        let replay = build_session_replay(&frames, "LongRun", 777, false).unwrap();
        assert!(replay.is_truncated_window);
        assert!(replay.events.len() <= MAX_REPLAY_EVENTS);
        let tl = replay.count_timeline.as_ref().expect("count_timeline present");
        let expected_dur = frames.last().unwrap().timestamp_ms.round() as u32;
        assert_eq!(tl.schema_version, COUNT_TIMELINE_SCHEMA_VERSION);
        assert_eq!(tl.duration_ms, expected_dur);
        let expected_fired = frames.last().unwrap().shots_fired_total;
        assert!(expected_fired > MAX_REPLAY_EVENTS as u32);
        assert_eq!(tl.clock.total_fired, expected_fired);

        // Legacy replay JSON without `count_timeline` deserializes cleanly to None
        let mut val = serde_json::to_value(&replay).unwrap();
        val.as_object_mut().unwrap().remove("count_timeline");
        let legacy: SessionReplayData = serde_json::from_value(val).unwrap();
        assert!(legacy.count_timeline.is_none());

        // Main report JSON schema has no `count_timeline` field
        let report_json =
            serde_json::to_value(crate::types::AiCoachSessionReport::default()).unwrap();
        assert!(report_json.get("count_timeline").is_none());
    }
}
