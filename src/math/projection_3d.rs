use crate::types::{replay_collider_kind, BotSnapshot, WorldFrameSnapshot};

/// 3D 向量基础运算（UE4 左手系：+X前, +Y右, +Z上）
#[inline]
pub fn vec3_sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
pub fn vec3_add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
pub fn vec3_scale(v: [f64; 3], s: f64) -> [f64; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

#[inline]
pub fn vec3_dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// 标准代数叉乘：在 UE4 左手系 (+X前, +Y右, +Z上) 中，
/// W_up(0,0,1) x forward(1,0,0) = (0,1,0) = +Y (屏幕右侧)，
/// forward(1,0,0) x right(0,1,0) = (0,0,1) = +Z (屏幕上方)。
#[inline]
pub fn vec3_cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
pub fn vec3_norm(v: [f64; 3]) -> f64 {
    vec3_dot(v, v).sqrt()
}

/// 零向量或非法输入回退到 +X。仅在平方和上溢或接近下溢时先按最大分量缩放。
#[inline]
pub fn vec3_normalize(v: [f64; 3]) -> [f64; 3] {
    let n = vec3_norm(v);
    if n.is_finite() && n > 1e-12 {
        return [v[0] / n, v[1] / n, v[2] / n];
    }
    let scale = v[0].abs().max(v[1].abs()).max(v[2].abs());
    if scale == 0.0 || !v.iter().all(|x| x.is_finite()) {
        return [1., 0., 0.];
    }
    let scaled = v.map(|x| x / scale);
    let norm = vec3_norm(scaled);
    scaled.map(|x| x / norm)
}

#[inline]
pub fn to_f64_3(v: [f32; 3]) -> [f64; 3] {
    [v[0] as f64, v[1] as f64, v[2] as f64]
}

/// 有限角度用一次取余归一化至 (-180.0, 180.0]。非有限值返回 NaN，
/// 让运动学解缠绕在缺测后重新起算，不能把缺测当作零位移。
#[inline]
pub fn wrap_angle_deg(mut deg: f64) -> f64 {
    deg %= 360.0;
    if deg > 180.0 {
        deg -= 360.0;
    } else if deg <= -180.0 {
        deg += 360.0;
    }
    deg
}

/// UE4 左手系视线单位向量：
/// cam_rot = [Pitch, Yaw, Roll]（度），Pitch向上为正，Yaw顺时针向右为正。
/// u_aim = [cos(pitch)*cos(yaw), cos(pitch)*sin(yaw), sin(pitch)]。
/// 非法朝向回退到 +X；测量入口会先排除这类样本。
#[inline]
pub fn aim_unit_vector(cam_rot: [f32; 3]) -> [f64; 3] {
    if !cam_rot[0].is_finite() || !cam_rot[1].is_finite() {
        return [1., 0., 0.];
    }
    let pitch = (cam_rot[0] as f64).to_radians();
    let yaw = (cam_rot[1] as f64).to_radians();
    let cp = pitch.cos();
    [cp * yaw.cos(), cp * yaw.sin(), pitch.sin()]
}

/// 计算相机到目标的世界角 (pitch_deg, yaw_deg)，方向未定义时返回零角。
#[inline]
pub fn target_pitch_yaw_deg(cam_pos: [f32; 3], target_pos: [f32; 3]) -> (f64, f64) {
    let diff = vec3_sub(to_f64_3(target_pos), to_f64_3(cam_pos));
    let dist = vec3_norm(diff);
    if !dist.is_finite() || dist <= 1e-9 {
        return (0.0, 0.0);
    }
    let pitch = (diff[2] / dist).clamp(-1.0, 1.0).asin().to_degrees();
    let yaw = diff[1].atan2(diff[0]).to_degrees();
    (pitch, yaw)
}

/// 局部视图正交切平面（View-Aligned Target Plane）基向量
#[derive(Debug, Clone, Copy)]
pub struct ViewAlignedPlane {
    pub origin: [f64; 3],
    pub normal: [f64; 3],
    pub right: [f64; 3],
    pub up: [f64; 3],
    pub distance: f64,
}

impl ViewAlignedPlane {
    pub fn build(cam_pos: [f32; 3], target_pos: [f32; 3]) -> Option<Self> {
        let p_cam = to_f64_3(cam_pos);
        let t_pos = to_f64_3(target_pos);
        let to_target = vec3_sub(t_pos, p_cam);
        let d = vec3_norm(to_target);
        if !d.is_finite() || d <= 1e-6 {
            return None;
        }
        let n = vec3_scale(to_target, 1.0 / d);
        let w_up = [0.0, 0.0, 1.0];

        // 退化保护：当视线几乎垂直向上/向下 (|n · W_up| > 0.999) 时，使用备用参考轴
        let ref_up = if vec3_dot(n, w_up).abs() > 0.999 {
            [1.0, 0.0, 0.0]
        } else {
            w_up
        };

        let e_x = vec3_normalize(vec3_cross(ref_up, n));
        let e_y = vec3_normalize(vec3_cross(n, e_x));

        Some(Self {
            origin: t_pos,
            normal: n,
            right: e_x,
            up: e_y,
            distance: d,
        })
    }
}

/// 单次射线-靶面投影结果
#[derive(Debug, Clone, Copy)]
pub struct TargetProjection {
    pub actor_id: u64,
    pub target_pos: [f32; 3],
    pub target_vel: [f32; 3],
    pub target_dist_cm: f32,
    pub target_radius_cm: f32,
    pub target_half_height_cm: f32,
    /// 实际参与归一化计算的碰撞体形态（0 = Sphere, 1 = Capsule, 2 = Box）
    pub collider_kind: u8,
    pub u_norm: f32,
    pub v_norm: f32,
    pub r_norm: f32,
    pub delta_yaw_deg: f32,
    pub delta_pitch_deg: f32,
    pub angle_to_center_deg: f32,
}

impl TargetProjection {
    pub(crate) fn is_finite(&self) -> bool {
        self.target_pos
            .iter()
            .chain(&self.target_vel)
            .all(|v| v.is_finite())
            && self.target_dist_cm.is_finite()
            && self.target_radius_cm.is_finite()
            && self.target_half_height_cm.is_finite()
            && self.u_norm.is_finite()
            && self.v_norm.is_finite()
            && self.r_norm.is_finite()
            && self.delta_yaw_deg.is_finite()
            && self.delta_pitch_deg.is_finite()
            && self.angle_to_center_deg.is_finite()
    }

    /// 恢复投影时的几何形态，包括同帧击杀时已回溯的形态；不含血量等游戏状态。
    pub(crate) fn geometry(&self) -> BotSnapshot {
        BotSnapshot {
            actor_id: self.actor_id,
            pos: self.target_pos,
            vel: self.target_vel,
            radius: self.target_radius_cm,
            half_height: self.target_half_height_cm,
            collider_kind: self.collider_kind,
            ..Default::default()
        }
    }
}

/// 依据碰撞体几何类型计算靶面边界归一化半径 `r_norm`：
/// 靶面真实物理外边界恒对应 `r_norm == 1.0`，因此下游所有 `r_norm <= 1.0` 判定自动获得形状语义。
///
/// - `SPHERE`：欧氏范数 `sqrt(u² + v²)`（兼容椭球截面）；
/// - `BOX`：`L∞` 切比雪夫范数 `max(|u|, |v|)`，方块四角命中不再误判为脱靶；
/// - `CAPSULE`：中间圆柱段 + 上下半球帽的分段包络范数。
///
/// 非法尺寸、缺测偏移或无法表示的半径一律返回 f64::MAX，不能当成命中。
#[inline]
pub fn compute_shape_normalized_radius(
    u_norm: f64,
    v_norm: f64,
    radius_cm: f64,
    half_height_cm: f64,
    collider_kind: u8,
) -> f64 {
    if !u_norm.is_finite()
        || !v_norm.is_finite()
        || !radius_cm.is_finite()
        || radius_cm <= 0.
        || !half_height_cm.is_finite()
        || half_height_cm <= 0.
    {
        return f64::MAX;
    }
    let length = |x: f64, y: f64| {
        let squared = x * x + y * y;
        if squared.is_finite() {
            squared.sqrt()
        } else {
            x.hypot(y).min(f64::MAX)
        }
    };
    let au = u_norm.abs();
    let av = v_norm.abs();
    match collider_kind {
        replay_collider_kind::BOX => au.max(av),
        replay_collider_kind::CAPSULE => {
            let r = radius_cm.max(1e-3);
            let h = half_height_cm.max(r);
            if (h - r).abs() <= 1e-3 {
                return length(au, av);
            }
            // beta = 半球帽占总半高的比例；alpha = 圆柱直立段占总半高的比例。
            let beta = (r / h).clamp(0.05, 1.0);
            let alpha = 1.0 - beta;
            if au <= 1.0 {
                let cap_limit = alpha + beta * (1.0 - au * au).max(0.0).sqrt();
                au.max(av / cap_limit.max(1e-6)).min(f64::MAX)
            } else {
                let dv_cap = (av - alpha).max(0.0) / beta;
                length(au, dv_cap)
            }
        }
        _ => length(au, av),
    }
}

/// 将相机视线投影到指定 Bot 的局部视图正交切平面上
pub fn project_aim_onto_bot(
    cam_pos: [f32; 3],
    cam_rot: [f32; 3],
    bot: &BotSnapshot,
) -> Option<TargetProjection> {
    project_with_angle(cam_pos, cam_rot, bot).map(|(p, _)| p)
}

// 锁靶也必须能完成投影。保留 f64 夹角，避免排序时因 f32 舍入改变近邻选择。
fn project_with_angle(
    cam_pos: [f32; 3],
    cam_rot: [f32; 3],
    bot: &BotSnapshot,
) -> Option<(TargetProjection, f64)> {
    // 旧快照中 half_height=0 表示未提供半高，仍按半径回退。
    if !bot.radius.is_finite()
        || bot.radius <= 0.
        || !bot.half_height.is_finite()
        || bot.half_height < 0.
        || !cam_rot[0].is_finite()
        || !cam_rot[1].is_finite()
    {
        return None;
    }
    let plane = ViewAlignedPlane::build(cam_pos, bot.pos)?;
    let u_aim = aim_unit_vector(cam_rot);
    let cos_theta = vec3_dot(u_aim, plane.normal);
    let angle_deg = cos_theta.clamp(-1.0, 1.0).acos().to_degrees();

    let r_eff = (bot.radius as f64).max(1e-3);
    let h_eff = if bot.half_height > 1e-3 {
        bot.half_height as f64
    } else {
        r_eff
    };

    let (u_norm, v_norm) = if cos_theta > 1e-5 {
        let t = plane.distance / cos_theta;
        let p_cam = to_f64_3(cam_pos);
        let p_hit = vec3_add(p_cam, vec3_scale(u_aim, t));
        let delta = vec3_sub(p_hit, plane.origin);
        let u = vec3_dot(delta, plane.right) / r_eff;
        let v = vec3_dot(delta, plane.up) / h_eff;
        (u, v)
    } else {
        // 视线背离目标平面（θ >= 90°）时，sin(180°) -> 0 会使正交投影退化到 (0, 0)。
        // 改用实际张角弧长 angle_rad * distance 沿切面方向展开（正背向 180° 时取水平方向兜底），
        // 并保证背向脱靶半径严格 > 1.5，绝不误判为靶心。
        let du = vec3_dot(u_aim, plane.right);
        let dv = vec3_dot(u_aim, plane.up);
        let planar_len = (du * du + dv * dv).sqrt();
        let (dir_u, dir_v) = if planar_len > 1e-6 {
            (du / planar_len, dv / planar_len)
        } else {
            (-1.0, 0.0)
        };
        let angle_rad = cos_theta.clamp(-1.0, 1.0).acos();
        let arc_dist = angle_rad * plane.distance;
        let max_dir = dir_u.abs().max(dir_v.abs()).max(1e-6);
        let min_back_norm = (2.0 - cos_theta).max(2.0) / max_dir;
        let u_mag = (arc_dist / r_eff).max(min_back_norm);
        let v_mag = (arc_dist / h_eff).max(min_back_norm);
        (dir_u * u_mag, dir_v * v_mag)
    };

    // 旧版 JSON / 合成数据缺省 kind=0：若半径与半高明显不等，仍按胶囊解算，保持历史口径。
    let eff_kind = if bot.collider_kind == replay_collider_kind::SPHERE
        && (h_eff - r_eff).abs() > (r_eff * 0.06).max(1.5)
    {
        replay_collider_kind::CAPSULE
    } else {
        bot.collider_kind
    };
    let r_norm = compute_shape_normalized_radius(u_norm, v_norm, r_eff, h_eff, eff_kind);
    let (target_pitch, target_yaw) = target_pitch_yaw_deg(cam_pos, bot.pos);
    let delta_yaw = wrap_angle_deg(cam_rot[1] as f64 - target_yaw);
    let delta_pitch = cam_rot[0] as f64 - target_pitch;

    let projection = TargetProjection {
        actor_id: bot.actor_id,
        target_pos: bot.pos,
        target_vel: bot.vel,
        target_dist_cm: plane.distance as f32,
        target_radius_cm: bot.radius,
        target_half_height_cm: h_eff as f32,
        collider_kind: eff_kind,
        u_norm: u_norm as f32,
        v_norm: v_norm as f32,
        r_norm: r_norm as f32,
        delta_yaw_deg: delta_yaw as f32,
        delta_pitch_deg: delta_pitch as f32,
        angle_to_center_deg: angle_deg as f32,
    };
    // f64 几何量缩窄到 f32 后也可能溢出，缺测不能当作有效靶面。
    projection.is_finite().then_some((projection, angle_deg))
}

/// 提取帧中有效的活动 Bot 切片
#[inline]
pub fn active_bots(frame: &WorldFrameSnapshot) -> &[BotSnapshot] {
    let count = (frame.active_bots_count as usize).min(frame.bots.len());
    &frame.bots[..count]
}

/// 相邻采样间复用同一 actor_id 的重生跳变，投影与亚运动回溯共用。
pub(crate) fn respawn_jump(prev: &BotSnapshot, curr: &BotSnapshot) -> bool {
    let distance = vec3_norm(vec3_sub(to_f64_3(curr.pos), to_f64_3(prev.pos)));
    distance.is_finite() && distance > 50.0
}

// 跨帧证据必须来自同一段严格递增的时间轴。仅比较窗口两端会漏掉段内回拨。
fn follows(previous: &WorldFrameSnapshot, current: &WorldFrameSnapshot) -> bool {
    let dt = current.timestamp_ms - previous.timestamp_ms;
    !current.capture_gap && dt.is_finite() && dt > 0.
}

/// 防击杀消失与同帧瞬移回溯：
/// 若帧 k 中目标列表相比 k-1 帧有目标消失，或某相同 actor_id 目标位置跳变 > 50.0 cm，
/// 统一使用 k-1 帧的 bots 列表进行投影。
pub fn select_bots_with_backtrack(frames: &[WorldFrameSnapshot], k: usize) -> &[BotSnapshot] {
    let Some(frame) = frames.get(k) else {
        return &[];
    };
    let curr = active_bots(frame);
    if k == 0 || !follows(&frames[k - 1], frame) {
        return curr;
    }
    let prev = active_bots(&frames[k - 1]);
    if prev.is_empty() {
        return curr;
    }

    let mut need_backtrack = false;
    for prev_bot in prev {
        match curr.iter().find(|b| b.actor_id == prev_bot.actor_id) {
            None => {
                // 目标消失（击杀销毁等）
                need_backtrack = true;
                break;
            }
            Some(curr_bot) => {
                if respawn_jump(prev_bot, curr_bot) {
                    // 同帧瞬移（重生复用 actor_id）
                    need_backtrack = true;
                    break;
                }
            }
        }
    }

    if need_backtrack {
        prev
    } else {
        curr
    }
}

/// 计算单帧中视线与目标中心的夹角（度）。无效方向按最大夹角处理，避免误判为靶心。
#[inline]
pub fn sightline_angle_deg(cam_pos: [f32; 3], cam_rot: [f32; 3], target_pos: [f32; 3]) -> f64 {
    checked_sightline_angle(cam_pos, cam_rot, target_pos).unwrap_or(180.)
}

fn checked_sightline_angle(
    cam_pos: [f32; 3],
    cam_rot: [f32; 3],
    target_pos: [f32; 3],
) -> Option<f64> {
    let to_target = vec3_sub(to_f64_3(target_pos), to_f64_3(cam_pos));
    let d = vec3_norm(to_target);
    if !d.is_finite() || d <= 1e-6 || !cam_rot[0].is_finite() || !cam_rot[1].is_finite() {
        return None;
    }
    let n = vec3_scale(to_target, 1.0 / d);
    Some(
        vec3_dot(aim_unit_vector(cam_rot), n)
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees(),
    )
}

/// 意图目标 B* 锁定：
/// 选取视线夹角 θ_i 最小的目标；若存在多个候选目标与最小夹角相差 <= 3.0°，
/// 则优先选择过去 50ms 内视线正在逼近（夹角减小量最大）的目标。
pub fn lock_intended_target(
    frames: &[WorldFrameSnapshot],
    k: usize,
    candidates: &[BotSnapshot],
) -> Option<BotSnapshot> {
    lock_shot_target(frames, k, candidates, false).map(|target| candidates[target.index])
}

#[derive(Clone, Copy)]
struct ProjectedTarget {
    index: usize,
    projection: TargetProjection,
    angle: f64,
}

/// 每个候选只投影一次。官方命中优先选射线覆盖的目标，重叠时优先唯一受伤或消失者。
/// 未命中或异步采样未见相交时，仍按夹角和逼近量锁靶。
fn lock_shot_target(
    frames: &[WorldFrameSnapshot],
    k: usize,
    candidates: &[BotSnapshot],
    hit: bool,
) -> Option<ProjectedTarget> {
    let frame = frames.get(k)?;
    if !frame.timestamp_ms.is_finite() {
        return None;
    }

    let mut targets: Vec<_> = candidates
        .iter()
        .enumerate()
        .filter_map(|(index, b)| {
            let (projection, angle) = project_with_angle(frame.cam_pos, frame.cam_rot, b)?;
            Some(ProjectedTarget {
                index,
                projection,
                angle,
            })
        })
        .collect();
    if hit && targets.iter().any(|t| t.projection.r_norm <= 1.) {
        targets.retain(|t| t.projection.r_norm <= 1.);
        if targets.len() > 1 && k > 0 && follows(&frames[k - 1], frame) {
            let previous = active_bots(&frames[k - 1]);
            let current = active_bots(frame);
            let mut damaged = targets.iter().filter(|target| {
                let id = target.projection.actor_id;
                let before = previous.iter().find(|b| b.actor_id == id);
                let after = current.iter().find(|b| b.actor_id == id);
                before.is_some_and(|old| {
                    after.is_none_or(|new| {
                        old.health.is_finite() && new.health.is_finite() && new.health < old.health
                    })
                })
            });
            if let Some(only) = damaged.next() {
                if damaged.next().is_none() {
                    return Some(*only);
                }
            }
        }
    }
    let nearest = *targets.iter().min_by(|a, b| a.angle.total_cmp(&b.angle))?;
    let min_angle = nearest.angle;
    const CLOSE_ANGLE_TIE_DEG: f64 = 3.0;
    targets.retain(|t| t.angle - min_angle <= CLOSE_ANGLE_TIE_DEG);
    if targets.len() == 1 || k == 0 {
        return Some(nearest);
    }

    // 寻找约 50ms 前的历史帧索引
    let t_curr = frame.timestamp_ms;
    let mut past_idx = k;
    // 500 Hz 下通常只需 25 帧；异常微小时间步不能令每一枪都回扫整局。
    for j in (0..k).rev().take(1024) {
        if !follows(&frames[j], &frames[j + 1]) {
            break;
        }
        past_idx = j;
        if t_curr - frames[j].timestamp_ms >= 50.0 {
            break;
        }
    }
    if past_idx == k {
        return Some(nearest);
    }
    let past_frame = &frames[past_idx];
    let past_bots = active_bots(past_frame);

    let mut best = nearest;
    let mut best_score = f64::NEG_INFINITY;

    for target in targets {
        let curr_ang = target.angle;
        let bot = &candidates[target.index];
        let past_pos = past_bots
            .iter()
            .find(|b| b.actor_id == bot.actor_id)
            .map(|b| b.pos)
            .unwrap_or(bot.pos);
        // 逼近量 = past_ang - curr_ang（正值表示视线正在向该目标靠拢）
        let approach_gain =
            checked_sightline_angle(past_frame.cam_pos, past_frame.cam_rot, past_pos)
                .map_or(0., |past_ang| past_ang - curr_ang);
        // 综合评分：在角度相近的候选中优先逼近速度更快、当前更近的目标
        let score = approach_gain - 0.25 * (curr_ang - min_angle);
        // 同分时沿用原先按夹角稳定排序的优先级。
        if score > best_score || (score == best_score && curr_ang < best.angle) {
            best_score = score;
            best = target;
        }
    }

    Some(best)
}

/// 开火事件检测结果
#[derive(Debug, Clone)]
pub struct DetectedShot {
    pub shot_id: u32,
    pub frame_idx: usize,
    pub timestamp_ms: f64,
    pub is_hit: bool,
    pub projection: TargetProjection,
    pub candidate_count: usize,
    pub used_backtrack: bool,
}

/// 扫描全部帧，识别开火帧、命中状态（当帧或向后 50ms 窗口）及 3D 靶面投影
pub fn detect_and_project_shots(frames: &[WorldFrameSnapshot]) -> Vec<DetectedShot> {
    if frames.len() < 2 {
        return Vec::new();
    }

    // 预收集所有开火帧索引
    let mut shot_indices: Vec<usize> = Vec::new();
    let mut hit_deltas = vec![0u32; frames.len()];
    let mut previous: Option<&WorldFrameSnapshot> = None;
    for (k, f) in frames.iter().enumerate() {
        // 即使断点帧没有计数器，也必须切断旧基线；新段的第一次有效读取只建基线。
        if k > 0 && !follows(&frames[k - 1], f) {
            previous = None;
        }
        if !f.weapon_counter_valid || !f.timestamp_ms.is_finite() {
            continue;
        }
        if let Some(prev) = previous {
            if prev.weapon_actor_id == 0
                || f.weapon_actor_id == 0
                || prev.weapon_actor_id == f.weapon_actor_id
            {
                if f.shots_fired_total > prev.shots_fired_total {
                    shot_indices.push(k);
                }
                hit_deltas[k] = f.shots_hit_total.saturating_sub(prev.shots_hit_total);
            }
        }
        previous = Some(f);
    }

    let mut shots = Vec::with_capacity(shot_indices.len());

    for (shot_pos, &k) in shot_indices.iter().enumerate() {
        let next_shot_idx = shot_indices
            .get(shot_pos + 1)
            .copied()
            .unwrap_or(frames.len());
        let t_shot = frames[k].timestamp_ms;
        let shot_weapon = frames[k].weapon_actor_id;
        let same_weapon = |a: u64, b: u64| a == 0 || b == 0 || a == b;

        // 命中判定：
        // 1) 优先向前最多 10ms 扫描未消费的 `shots_hit_total` 正增量，容忍 UE4 异步写内存导致的
        //    `ShotsHitThisSession` 比 `ShotsFiredThisSession` 早 1–2 帧更新的跨帧撕裂；
        // 2) 未命中再向后 50ms 窗口内（且在下一发开火前）扫描。
        // 两次扫描均止于已知武器切换边界，防止把新武器的命中算到旧武器空枪上。
        let mut is_hit = false;
        let back_start = if shot_pos == 0 {
            0
        } else {
            (shot_indices[shot_pos - 1] + 1).min(k)
        };
        for j in (back_start..k).rev() {
            if !follows(&frames[j], &frames[j + 1])
                || !(0.0..=10.0).contains(&(t_shot - frames[j].timestamp_ms))
            {
                break;
            }
            if frames[j].weapon_counter_valid
                && !same_weapon(frames[j].weapon_actor_id, shot_weapon)
            {
                break;
            }
            if hit_deltas[j] > 0 {
                hit_deltas[j] -= 1;
                is_hit = true;
                break;
            }
        }
        if !is_hit {
            for j in k..=next_shot_idx.min(frames.len() - 1) {
                if (j > k && !follows(&frames[j - 1], &frames[j]))
                    || !(0.0..=50.0).contains(&(frames[j].timestamp_ms - t_shot))
                {
                    break;
                }
                if j > k
                    && frames[j].weapon_counter_valid
                    && !same_weapon(frames[j].weapon_actor_id, shot_weapon)
                {
                    break;
                }
                // 与下一枪同帧时，至少为下一枪保留一次命中。
                if hit_deltas[j] > u32::from(j == next_shot_idx) {
                    hit_deltas[j] -= 1;
                    is_hit = true;
                    break;
                }
            }
        }

        let bots = select_bots_with_backtrack(frames, k);
        let curr_bots = active_bots(&frames[k]);
        let used_backtrack = !std::ptr::eq(bots.as_ptr(), curr_bots.as_ptr());

        if let Some(target) = lock_shot_target(frames, k, bots, is_hit) {
            let Ok(shot_id) = u32::try_from(shots.len() + 1) else {
                break;
            };
            shots.push(DetectedShot {
                shot_id,
                frame_idx: k,
                timestamp_ms: t_shot,
                is_hit,
                projection: target.projection,
                candidate_count: bots.len(),
                used_backtrack,
            });
        }
    }

    shots
}

/// 将 2D 方向角（度，E=0°, N=90°, W=180°, S=270°）映射为 8 方向扇区标签
pub fn angle_deg_to_sector_8way(angle_deg: f64) -> &'static str {
    if !angle_deg.is_finite() {
        return "E";
    }
    let mut a = angle_deg % 360.0;
    if a < 0.0 {
        a += 360.0;
    }
    let idx = (((a + 22.5) / 45.0).floor() as usize) % 8;
    match idx {
        0 => "E",
        1 => "NE",
        2 => "N",
        3 => "NW",
        4 => "W",
        5 => "SW",
        6 => "S",
        _ => "SE",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counter_frame(t: f64, fired: u32, hit: u32) -> WorldFrameSnapshot {
        let mut f = WorldFrameSnapshot {
            timestamp_ms: t,
            weapon_counter_valid: true,
            weapon_actor_id: 1,
            shots_fired_total: fired,
            shots_hit_total: hit,
            cam_fov: 103.0,
            active_bots_count: 1,
            ..Default::default()
        };
        f.bots[0] = BotSnapshot {
            actor_id: 2,
            pos: [1000.0, 0.0, 0.0],
            radius: 30.0,
            half_height: 30.0,
            health: 100.0,
            max_health: 100.0,
            ..Default::default()
        };
        f
    }

    #[test]
    fn hit_on_disappearing_bot_wins_over_nearby_approaching_survivor() {
        let mut frames = vec![counter_frame(0., 0, 0), counter_frame(2., 1, 1)];
        let victim = BotSnapshot {
            actor_id: 1,
            pos: [1000., -10., 0.],
            radius: 17.,
            half_height: 17.,
            health: 100.,
            ..Default::default()
        };
        let survivor = BotSnapshot { actor_id: 2, pos: [1000., 25., 0.], ..victim };
        frames[0].cam_rot[1] = -10.;
        frames[0].active_bots_count = 2;
        frames[0].bots[..2].copy_from_slice(&[victim, survivor]);
        frames[1].bots[0] = survivor;
        let shots = detect_and_project_shots(&frames);
        assert_eq!(shots[0].projection.actor_id, victim.actor_id);
        assert!(shots[0].projection.r_norm <= 1.);

        // 即使存活靶也和射线相交，唯一的受击证据仍优先。
        frames[0].bots[1].pos[1] = 15.;
        frames[1].bots[0] = frames[0].bots[1];
        assert_eq!(detect_and_project_shots(&frames)[0].projection.actor_id, victim.actor_id);
        frames[1].shots_hit_total = 0;
        assert_eq!(detect_and_project_shots(&frames)[0].projection.actor_id, survivor.actor_id);
    }

    #[test]
    fn invalid_counter_recovery_does_not_add_shot() {
        let mut invalid = counter_frame(4.0, 0, 0);
        invalid.weapon_counter_valid = false;
        let frames = [counter_frame(0.0, 0, 0), counter_frame(2.0, 1, 1),
                      invalid, counter_frame(6.0, 1, 1)];
        let shots = detect_and_project_shots(&frames);
        assert_eq!(shots.len(), 1);
        assert_eq!(shots[0].frame_idx, 1);
    }

    #[test]
    fn two_hits_on_second_shot_frame_are_both_consumed() {
        let frames = [counter_frame(0.0, 0, 0), counter_frame(2.0, 1, 0),
                      counter_frame(40.0, 2, 2)];
        let shots = detect_and_project_shots(&frames);
        assert_eq!(shots.len(), 2);
        assert!(shots.iter().all(|shot| shot.is_hit));
    }

    #[test]
    fn uniquely_damaged_target_wins_when_two_colliders_overlap() {
        let mut frames = vec![counter_frame(0., 0, 0), counter_frame(2., 1, 1)];
        for f in &mut frames {
            f.active_bots_count = 2;
            f.bots[0].actor_id = 1;
            f.bots[1] = BotSnapshot { actor_id: 2, ..f.bots[0] };
            f.bots[1].pos[1] += 1.;
        }
        assert_eq!(detect_and_project_shots(&frames)[0].projection.actor_id, 1);
        frames[1].bots[1].health -= 1.;
        assert_eq!(detect_and_project_shots(&frames)[0].projection.actor_id, 2);
    }

    #[test]
    fn weapon_switch_blocks_cross_weapon_hit_consumption() {
        let a0 = counter_frame(0.0, 0, 0);
        let a1 = counter_frame(2.0, 1, 0); // 武器 A 开火未中
        let mut b0 = counter_frame(6.0, 0, 0);
        b0.weapon_actor_id = 2;
        let mut b1 = counter_frame(8.0, 0, 1); // 武器 B 命中提前写内存
        b1.weapon_actor_id = 2;
        let mut b2 = counter_frame(10.0, 1, 1); // 武器 B 开火
        b2.weapon_actor_id = 2;

        let shots = detect_and_project_shots(&[a0, a1, b0, b1, b2]);
        assert_eq!(shots.len(), 2);
        assert!(!shots[0].is_hit, "武器 A 的空枪不得抢走武器 B 的命中");
        assert!(shots[1].is_hit, "武器 B 的命中应归属武器 B");
    }

    #[test]
    fn test_box_corner_norm_uses_chebyshev_boundary() {
        // 方块靶四角 (0.95, 0.92) 属于靶内；欧氏半径 1.322 会误判脱靶。
        assert_eq!(
            compute_shape_normalized_radius(0.95, 0.92, 100.0, 100.0, replay_collider_kind::BOX),
            0.95
        );
        // 边界点 |u| = 1 或 |v| = 1 恒为 1.0
        assert_eq!(
            compute_shape_normalized_radius(1.0, 0.0, 100.0, 100.0, replay_collider_kind::BOX),
            1.0
        );
        assert_eq!(
            compute_shape_normalized_radius(0.0, 1.0, 100.0, 100.0, replay_collider_kind::BOX),
            1.0
        );
    }

    #[test]
    fn test_capsule_side_and_cap_norm_equal_one() {
        let r_norm = compute_shape_normalized_radius(
            1.0,
            0.0,
            50.0,
            150.0,
            replay_collider_kind::CAPSULE,
        );
        let cap_norm = compute_shape_normalized_radius(
            0.0,
            1.0,
            50.0,
            150.0,
            replay_collider_kind::CAPSULE,
        );
        assert!((r_norm - 1.0).abs() < 1e-9, "侧壁边界应为 1.0，实际 {r_norm}");
        assert!((cap_norm - 1.0).abs() < 1e-9, "顶点边界应为 1.0，实际 {cap_norm}");
        // 胶囊中段外侧明显超出边界
        assert!(
            compute_shape_normalized_radius(
                1.2,
                0.0,
                50.0,
                150.0,
                replay_collider_kind::CAPSULE
            ) > 1.0
        );
    }

    #[test]
    fn test_detect_shots_tolerates_hit_counter_leading_by_one_frame() {
        let bot = BotSnapshot {
            actor_id: 1,
            pos: [1000.0, 0.0, 0.0],
            radius: 30.0,
            half_height: 30.0,
            health: 100.0,
            max_health: 100.0,
            ..Default::default()
        };
        let mk = |t: f64, fired: u32, hit: u32| {
            let mut f = WorldFrameSnapshot {
                timestamp_ms: t,
                cam_pos: [0.0, 0.0, 0.0],
                cam_rot: [0.0, 0.0, 0.0],
                cam_fov: 103.0,
                shots_fired_total: fired,
                shots_hit_total: hit,
                active_bots_count: 1,
                ..Default::default()
            };
            f.bots[0] = bot;
            f
        };
        // 第 2 帧 hit 先加到 1，第 3 帧（+2ms）fired 才加到 1；第 6 帧 fired=2 但未命中
        let frames = vec![
            mk(0.0, 0, 0),
            mk(2.0, 0, 0),
            mk(4.0, 0, 1),
            mk(6.0, 1, 1),
            mk(100.0, 1, 1),
            mk(102.0, 2, 1),
        ];
        let shots = detect_and_project_shots(&frames);
        assert_eq!(shots.len(), 2);
        assert!(shots[0].is_hit, "早 1 帧更新的 hit 必须归属第 1 发");
        assert!(!shots[1].is_hit, "第 2 发未命中且不能重复消费第 1 发的 hit");
    }
}
