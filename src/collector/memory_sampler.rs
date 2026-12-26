use crate::collector::raw_input::RawInputAccumulator;
use crate::collector::ring_buffer::{FrameRingBuffer, DEFAULT_RING_CAPACITY};
use crate::process::attach::ProcessHandle;
use crate::process::scanner::GlobalAddresses;
use crate::process::ue4_reflection::{OffsetRegistry, Ue4Reflector};
use crate::types::{BotSnapshot, CounterReadQuality, WorldFrameSnapshot, MAX_TRACKED_BOTS};
use std::collections::{HashMap, HashSet};
use std::ptr::null;
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Performance::{
    QueryPerformanceCounter, QueryPerformanceFrequency,
};
use windows_sys::Win32::System::Threading::{
    SetWaitableTimer, WaitForSingleObject, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
};

#[link(name = "kernel32")]
extern "system" {
    fn CreateWaitableTimerExW(
        lpTimerAttributes: *const std::ffi::c_void,
        lpTimerName: *const u16,
        dwFlags: u32,
        dwDesiredAccess: u32,
    ) -> isize;
}

const TIMER_ALL_ACCESS: u32 = 0x1F0003;

// The deadline controls sleep only. Frame timestamps always come from the actual QPC read.
fn next_sample_wait(deadline: &mut Instant, now: Instant) -> Duration {
    let target = *deadline + SamplingTimer::PERIOD;
    let wait = if now.saturating_duration_since(target) >= SamplingTimer::PERIOD {
        // Discard missed ticks instead of emitting a burst after a stall.
        SamplingTimer::PERIOD
    } else {
        target
            .saturating_duration_since(now)
            .clamp(SamplingTimer::MIN_WAIT, SamplingTimer::PERIOD)
    };
    // Rebase a clamped tick too, so one near-period miss cannot force two short waits.
    *deadline = now + wait;
    wait
}

/// Performance measurements must count timeouts and reject low-resolution fallback.
#[derive(Debug, PartialEq, Eq)]
pub enum SamplingWait {
    Signaled,
    TimedOut,
    SleepFallback,
}

/// One high-resolution, non-spinning timer per 500 Hz sampling loop.
pub struct SamplingTimer {
    handle: HANDLE,
    deadline: Instant,
}

impl SamplingTimer {
    pub const PERIOD: Duration = Duration::from_millis(2);
    pub const MIN_WAIT: Duration = Duration::from_micros(100);
    pub const TIMEOUT_MS: u32 = 3;

    pub fn start() -> Self {
        // SAFETY: No name or custom security attributes. A null handle selects sleep.
        let handle = unsafe {
            CreateWaitableTimerExW(
                null(),
                null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        };
        Self {
            handle,
            deadline: Instant::now(),
        }
    }

    /// Begin a new measurement window without carrying over an earlier deadline.
    pub fn reset_deadline(&mut self) {
        self.deadline = Instant::now();
    }

    pub fn wait_next(&mut self) -> SamplingWait {
        let wait = next_sample_wait(&mut self.deadline, Instant::now());
        let due = -((wait.as_nanos() / 100) as i64);
        // SAFETY: We own the non-null handle throughout arming and waiting. The relative
        // due time is copied synchronously and no completion callback is registered.
        unsafe {
            if self.handle != 0 && SetWaitableTimer(self.handle, &due, 0, None, null(), 0) != 0 {
                match WaitForSingleObject(self.handle, Self::TIMEOUT_MS) {
                    WAIT_OBJECT_0 => return SamplingWait::Signaled,
                    WAIT_TIMEOUT => return SamplingWait::TimedOut,
                    _ => {}
                }
            }
        }
        std::thread::sleep(wait);
        SamplingWait::SleepFallback
    }
}

impl Drop for SamplingTimer {
    fn drop(&mut self) {
        if self.handle != 0 {
            // SAFETY: Sole owner, all synchronous waits have returned.
            unsafe { CloseHandle(self.handle) };
        }
    }
}

/// `CharacterProfileNative::CharBoundingBox` 在 Profile 结构体内的固定偏移（实机反射确认 +0x00E0）
const PROFILE_CHAR_BOUNDING_BOX_OFFSET: u64 = 0x00E0;

/// UE4 标准基础几何静态网格（Sphere / Cylinder / Cube）的默认单位半径/半边长（50.0 cm，直径 100.0 cm）
const UE4_UNIT_PRIM_HALF_EXTENT_CM: f32 = 50.0;

/// 常规句柄重扫周期（ms）：正常对局与纯菜单稳态均按此周期刷新玩家 / Bot / 武器句柄
const REGULAR_ACTOR_SCAN_INTERVAL_MS: f64 = 500.0;

/// 开局快扫周期（ms）：已有存活靶标但武器句柄未就绪，或处于开局快扫窗口时启用
const STARTUP_FAST_SCAN_INTERVAL_MS: f64 = 50.0;

/// 开局轻量探测周期（ms）：无已注册 Bot 时仅探测 UWorld/Pawn/武器句柄链路
const STARTUP_PROBE_INTERVAL_MS: f64 = 50.0;

/// 单次开局快扫窗口的最长持续时间（ms），到期自动回落 500ms 常规周期，
/// 防止纯菜单（玩家手持武器但不进入挑战）长期高频扫描。
const STARTUP_FAST_SCAN_MAX_WINDOW_MS: f64 = 3000.0;

/// 局中武器句柄或计数器瞬时读取失败时的最大保持窗口（ms）：
/// 在 `< 250ms` 内沿用上一有效计数，防止单帧/短窗读取失败产生伪 `0` 并触发 30ms `CounterDropGuard` 假切分。
const WEAPON_COUNTER_HOLD_MAX_MS: f64 = 250.0;

/// 根据武器计数器读取结果与局内状态解析本帧最终计数器，并同步更新保持状态：
/// - 读取成功：刷新 `last_valid_counters` 并清空缺失计时；
/// - 局中（`any_alive_bot == true`）瞬时读取失败且持续 `< WEAPON_COUNTER_HOLD_MAX_MS`：沿用上一次有效计数；
/// - 其余情形（无存活靶标或持续失败 `>= 250ms`）：清空保持态并回落 `(0, 0, 0.0)`。
fn resolve_fallback_weapon_counters(
    clock: &QpcClock,
    now_ticks: i64,
    any_alive_bot: bool,
    read_result: Option<(u32, u32, f32)>,
    last_valid_counters: &mut Option<(u32, u32, f32)>,
    miss_since_ticks: &mut Option<i64>,
) -> (u32, u32, f32, CounterReadQuality) {
    if let Some(counters) = read_result {
        *last_valid_counters = Some(counters);
        *miss_since_ticks = None;
        return (counters.0, counters.1, counters.2, CounterReadQuality::LiveRead);
    }

    if any_alive_bot {
        if let Some(prev) = *last_valid_counters {
            let start_ticks = *miss_since_ticks.get_or_insert(now_ticks);
            if clock.ticks_to_ms(now_ticks - start_ticks) < WEAPON_COUNTER_HOLD_MAX_MS {
                return (prev.0, prev.1, prev.2, CounterReadQuality::HeldFallback);
            }
        }
    }

    *last_valid_counters = None;
    *miss_since_ticks = None;
    (0, 0, 0.0, CounterReadQuality::Invalid)
}

fn bind_weapon_counter_cache(
    weapon: u64,
    last_valid_weapon_actor: &mut u64,
    counters: &mut Option<(u32, u32, f32)>,
    miss_since: &mut Option<i64>,
) {
    if weapon != *last_valid_weapon_actor {
        *counters = None;
        *miss_since = None;
        *last_valid_weapon_actor = weapon;
    }
}

/// 胶囊体垂直半高的权威口径：`CharBoundingBox` 的**总半高**（含上下球帽）优先。
///
/// `CylBody` 的静态网格半高只是圆柱躯干高度，不能直接当胶囊半高：
/// - SmoothBot：CharBB 总半高 291.5cm，网格躯干半高 186.5cm；
/// - Air Pure：R=85cm、CharBB 总半高 100cm（H/R=1.176）。
///
/// 若 CharBB 的 H 小于半径（旧版采样/异常反射），才回退 `网格半高 + 半径`；
/// 两者都不可信时退回 `2*radius`，保证 `half_height >= radius`，不会再被 UI 当成球。
fn resolve_capsule_half_height(
    bb_radius: f32,
    bb_half_height: f32,
    mesh_half_height: Option<f32>,
) -> f32 {
    let r = bb_radius.max(0.5);
    if bb_half_height >= r - 0.5 {
        return bb_half_height;
    }
    let from_mesh = mesh_half_height.map(|m| m + r).unwrap_or(2.0 * r);
    from_mesh.max(r)
}

/// 识别 KovaaK's 场景中的「隐形物理推力 / 边界约束辅助 Bot」（如 `cloverRawControl`、`Flower`、
/// `VT Raw Control`、`VT Controlsphere` 中的 `Launcher*` / `Repel *`）。
///
/// 判定依据（经 93 个实机 `.sce` 场景核验）：
/// 1. `CharacterProfileNative::InvinciblePlayer == true`：玩家子弹完全无法对其造成伤害
///    （常规无敌跟枪靶标使用高血量 + 高速回血，不会置此位）；
/// 2. `0.0 < CharBoundingBox.Radius < 0.5 cm`：2mm / 0.2mm 级不可见辅助碰撞体
///    （`0.0` 表示未初始化或读取失败，不做误杀）。
fn is_non_target_helper_bot(invincible_to_player: bool, bb_radius: f32) -> bool {
    invincible_to_player || (bb_radius.is_finite() && bb_radius > 0.0 && bb_radius < 0.5)
}

/// 纯逻辑：判定本次采样是否需要执行开局轻量探测（仅在没有任何存活靶标时才探测）。
///
/// 没有存活靶标 = 菜单 / 切图 / 回合间 / 上一回合残留句柄全部处于待重生状态，
/// 正是「新回合即将开始、Bot 与武器句柄尚未挂载」的盲窗场景；此时无需担心对局中额外读取。
fn startup_probe_due(no_alive_bot: bool, since_last_probe_ms: Option<f64>) -> bool {
    if !no_alive_bot {
        return false;
    }
    match since_last_probe_ms {
        None => true,
        Some(dt) => dt >= STARTUP_PROBE_INTERVAL_MS,
    }
}

/// 纯逻辑：本次完整句柄重扫的间隔（ms）。
///
/// - 已有存活靶标但武器句柄为 0：挑战开局瞬间武器尚未挂载，维持 50ms 快扫直至挂载完成；
/// - 处于开局快扫窗口：UWorld 已切换 / Pawn 已重生 / 武器已挂载但 Bot 尚未注册，按 50ms 快扫；
/// - 其余（纯菜单、正常对局）：500ms 常规周期，保证读取负载与功耗不升高。
fn resolve_rescan_interval_ms(
    any_alive_bot: bool,
    weapon_actor: u64,
    startup_fast_scan: bool,
) -> f64 {
    if startup_fast_scan || (any_alive_bot && weapon_actor == 0) {
        STARTUP_FAST_SCAN_INTERVAL_MS
    } else {
        REGULAR_ACTOR_SCAN_INTERVAL_MS
    }
}

/// 纯逻辑：武器句柄是否发生「挂载 / 换实例」跃变。
///
/// - `0 -> 非 0`：武器刚挂载（挑战开局）；
/// - `旧指针 -> 新指针`：新回合重建了武器实例（快速重开时旧实例已被销毁）；
/// - `-> 0`：武器已卸载（回合结束回到菜单），不构成开局信号。
fn is_weapon_mount_transition(prev: u64, current: u64) -> bool {
    current != 0 && current != prev
}

/// 开局快扫状态机：把「UWorld 切换 / Pawn 重生 / 武器挂载」的发现延迟从最长 500ms 压缩到 ≤ 50ms。
#[derive(Debug, Clone, Copy, Default)]
struct StartupScanState {
    /// 开局快扫窗口起始 QPC ticks（`None` 表示当前不处于快扫窗口）
    window_start_ticks: Option<i64>,
    /// 上一次开局轻量探测的 QPC ticks
    last_probe_ticks: Option<i64>,
    /// 上一次观测到的武器句柄（用于识别挂载 / 换实例跃变）
    last_weapon_actor: u64,
    had_alive_bot: bool,
}

impl StartupScanState {
    fn observe_targets(&mut self, now_ticks: i64, alive: bool) {
        if alive {
            self.window_start_ticks = None;
        } else if self.had_alive_bot {
            self.window_start_ticks = Some(now_ticks);
        }
        self.had_alive_bot = alive;
    }
}

/// 供 `dump-inspector` 取证开局挂载缺口的武器句柄与计数器首读值
#[derive(Debug, Clone, Copy, Default)]
pub struct WeaponMountDiagnostic {
    pub weapon_actor: u64,
    pub shots_fired_total: u32,
    pub shots_hit_total: u32,
    pub damage_total: f32,
}

/// 500Hz 采样窗口性能与抖动基准汇总
#[derive(Debug, Clone, Copy, Default)]
pub struct SamplerTelemetryStats {
    pub frames_captured: usize,
    pub duration_ms: f64,
    pub avg_tick_read_us: f64,
    pub max_tick_read_us: f64,
    pub avg_interval_jitter_ms: f64,
    pub max_interval_jitter_ms: f64,
}

/// 碰撞体几何类型（用于将非胶囊碰撞体归一化映射至 `BotSnapshot.radius` 与 `half_height`）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColliderShapeKind {
    #[default]
    Capsule,
    Sphere,
    Box,
    MeshOrUnknown,
}

impl ColliderShapeKind {
    /// 转换为跨模块契约常量 `replay_collider_kind::{SPHERE=0, CAPSULE=1, BOX=2}`。
    /// `MeshOrUnknown` 按球体/胶囊的尺寸关系兜底推断，绝不返回 Box（避免把未知网格误标成方块靶）。
    #[inline]
    pub fn to_contract_u8(self, radius: f32, half_height: f32) -> u8 {
        match self {
            ColliderShapeKind::Sphere => crate::types::replay_collider_kind::SPHERE,
            ColliderShapeKind::Box => crate::types::replay_collider_kind::BOX,
            ColliderShapeKind::Capsule => crate::types::replay_collider_kind::CAPSULE,
            ColliderShapeKind::MeshOrUnknown => {
                let r = radius.abs().max(0.5);
                let h = half_height.abs().max(0.5);
                if (h - r).abs() <= (r * 0.06).max(1.5) {
                    crate::types::replay_collider_kind::SPHERE
                } else {
                    crate::types::replay_collider_kind::CAPSULE
                }
            }
        }
    }
}

/// 供 `dump-inspector` 诊断输出的单个 Bot 碰撞体拓扑详情
#[derive(Debug, Clone)]
pub struct BotColliderDiagnostic {
    pub actor_addr: u64,
    pub actor_class: String,
    pub root_comp_addr: u64,
    pub root_comp_class: String,
    pub active_collider_addr: u64,
    pub active_collider_source: String,
    pub active_collider_class: String,
    pub shape_kind: ColliderShapeKind,
    pub raw_dims: [f32; 3],
    pub relative_scale_3d: [f32; 3],
    pub root_scale_3d: [f32; 3],
    pub effective_radius: f32,
    pub effective_half_height: f32,
    pub pos: [f32; 3],
    pub vel: [f32; 3],
    pub health: f32,
    pub max_health: f32,
}

pub struct QpcClock {
    freq: i64,
}

impl QpcClock {
    pub fn new() -> Self {
        let mut freq: i64 = 1;
        // SAFETY: 出参为有效的栈上 `&mut i64`，API 仅写入该变量。
        unsafe { QueryPerformanceFrequency(&mut freq) };
        Self {
            freq: freq.max(1),
        }
    }

    #[inline]
    pub fn now_ticks(&self) -> i64 {
        let mut ticks: i64 = 0;
        // SAFETY: 出参为有效的栈上 `&mut i64`，API 仅写入该变量。
        unsafe { QueryPerformanceCounter(&mut ticks) };
        ticks
    }

    #[inline]
    pub fn ticks_to_ms(&self, delta_ticks: i64) -> f64 {
        (delta_ticks as f64) * 1000.0 / (self.freq as f64)
    }

    #[inline]
    pub fn ticks_to_us(&self, delta_ticks: i64) -> f64 {
        (delta_ticks as f64) * 1_000_000.0 / (self.freq as f64)
    }
}

impl Default for QpcClock {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct CachedBotHandle {
    actor_addr: u64,
    root_comp_addr: u64,
    radius: f32,
    half_height: f32,
    collider_kind: u8,
    health: f32,
    max_health: f32,
}

#[derive(Debug, Clone, Copy, Default)]
struct CachedPlayerHandles {
    uworld: u64,
    pcm: u64,
    player_pawn: u64,
    weapon_actor: u64,
}

/// 碰撞几何缓存复合键：包含 `(bot_addr, root_comp_addr, char_bb_height_bits, char_bb_radius_bits)`。
/// 当场景切换或 Bot Profile 尺寸发生任何变更时，复合键自动失配并触发重新解算。
type BotGeometryCacheKey = (u64, u64, u32, u32);

pub struct MemorySampler {
    pub globals: GlobalAddresses,
    pub registry: OffsetRegistry,
    pub ring_buffer: FrameRingBuffer,
    pub clock: QpcClock,
    cached_player: CachedPlayerHandles,
    cached_bots: Vec<CachedBotHandle>,
    /// 按 `(bot_addr, root_comp_addr, bb_height_bits, bb_radius_bits)` 缓存已解算的等效 `(radius, half_height, collider_kind)`
    bot_geometry_cache: HashMap<BotGeometryCacheKey, (f32, f32, u8)>,
    non_bot_actors_cache: HashSet<u64>,
    last_actor_scan_ticks: Option<i64>,
    tick_counter: usize,
    /// 开局快扫状态机（无已注册 Bot 时按 50ms 探测 UWorld / Pawn / 武器跃变）
    startup_scan: StartupScanState,
    /// 最近一次成功读到的武器累计计数（用于局中瞬时读失败兜底，防触发 30ms 假重置）
    last_valid_counters: Option<(u32, u32, f32)>,
    last_valid_weapon_actor: u64,
    /// 武器计数器连续读取失败的起始 QPC tick（超时后清空兜底）
    weapon_read_miss_since_ticks: Option<i64>,
    // 反射解析出的 KovaaK's 专用偏移
    pub gamestate_characters_off: u32,
    pub pawn_weapon_handler_off: u32,
    pub pawn_cached_weapons_off: u32,
    pub pawn_damage_done_off: u32,
    pub pawn_health_off: u32,
    pub pawn_max_health_off: u32,
    pub pawn_profile_native_off: u32,
    pub pawn_invincible_player_off: u32,
    pub pawn_last_vel_off: u32,
    // MetaCharacter 碰撞体子组件指针偏移（用于 Pasu / Smoothsphere / B180T / SmoothBot 等场景）
    pub pawn_body_bb_off: u32,
    pub pawn_proj_bb_off: u32,
    pub pawn_current_head_off: u32,
    pub pawn_current_body_off: u32,
    pub pawn_cyl_body_off: u32,
    pub pawn_pcyl_body_off: u32,
    pub pawn_sphere_body_off: u32,
    pub pawn_psphere_body_off: u32,
    pub pawn_cube_body_off: u32,
    pub pawn_pcube_body_off: u32,
    // WeaponHandler & WeaponParentActor 偏移
    pub wh_native_weapons_off: u32,
    pub wh_current_weapon_num_off: u32,
    pub weap_shots_fired_session_off: u32,
    pub weap_shots_hit_session_off: u32,
    pub weap_damage_session_off: u32,
}

impl MemorySampler {
    pub fn new(globals: GlobalAddresses, registry: OffsetRegistry) -> Self {
        let mut sampler = Self {
            globals,
            registry,
            ring_buffer: FrameRingBuffer::with_capacity(DEFAULT_RING_CAPACITY),
            clock: QpcClock::new(),
            cached_player: CachedPlayerHandles::default(),
            cached_bots: Vec::with_capacity(MAX_TRACKED_BOTS),
            bot_geometry_cache: HashMap::with_capacity(64),
            non_bot_actors_cache: HashSet::with_capacity(4096),
            last_actor_scan_ticks: None,
            tick_counter: 0,
            startup_scan: StartupScanState::default(),
            last_valid_counters: None,
            last_valid_weapon_actor: 0,
            weapon_read_miss_since_ticks: None,
            gamestate_characters_off: 0x02F0,
            pawn_weapon_handler_off: 0x05B8,
            pawn_cached_weapons_off: 0x0940,
            pawn_damage_done_off: 0x0A20,
            pawn_health_off: 0x0E58,
            // CharacterProfileNative::maxHealth 位于 +0x10（16）
            pawn_max_health_off: 0x0610 + 0x10,
            pawn_profile_native_off: 0x0610,
            // CharacterProfileNative::InvinciblePlayer 位于 +0x119
            pawn_invincible_player_off: 0x0610 + 0x0119,
            pawn_last_vel_off: 0x0C10,
            pawn_body_bb_off: 0x0AC0,
            pawn_proj_bb_off: 0x0AC8,
            pawn_current_head_off: 0x0AD0,
            pawn_current_body_off: 0x0AD8,
            pawn_cyl_body_off: 0x0AF8,
            pawn_pcyl_body_off: 0x0B28,
            pawn_sphere_body_off: 0x0B58,
            pawn_psphere_body_off: 0x0B78,
            pawn_cube_body_off: 0x0B98,
            pawn_pcube_body_off: 0x0BB8,
            wh_native_weapons_off: 0x0288,
            wh_current_weapon_num_off: 0x0298,
            weap_shots_fired_session_off: 0x0290,
            weap_shots_hit_session_off: 0x0288,
            weap_damage_session_off: 0x02A8,
        };
        sampler.resolve_dynamic_kovaak_offsets();
        sampler
    }

    fn resolve_dynamic_kovaak_offsets(&mut self) {
        let profile_max_hp_sub_off = self
            .registry
            .class_properties
            .get("CharacterProfileNative")
            .and_then(|m| m.get("maxHealth").copied())
            .unwrap_or(0x10);
        let profile_invincible_player_sub_off = self
            .registry
            .class_properties
            .get("CharacterProfileNative")
            .and_then(|m| m.get("InvinciblePlayer").copied())
            .unwrap_or(0x0119);

        for (cls_name, props) in &self.registry.class_properties {
            match cls_name.as_str() {
                "MetaGameState" | "KovGameState_C" => {
                    if let Some(&o) = props.get("Characters") {
                        self.gamestate_characters_off = o;
                    }
                }
                "MetaCharacter" | "FPSCharacter_C" => {
                    if let Some(&o) = props.get("WeaponHandler") {
                        self.pawn_weapon_handler_off = o;
                    }
                    if let Some(&o) = props.get("CachedWeapons") {
                        self.pawn_cached_weapons_off = o;
                    }
                    if let Some(&o) = props.get("DamageDone") {
                        self.pawn_damage_done_off = o;
                    }
                    if let Some(&o) = props.get("Health") {
                        self.pawn_health_off = o;
                    }
                    if let Some(&o) = props.get("LastVelocity") {
                        self.pawn_last_vel_off = o;
                    }
                    if let Some(&o) = props.get("mCharacterProfileNative") {
                        self.pawn_profile_native_off = o;
                        self.pawn_max_health_off = o + profile_max_hp_sub_off;
                        self.pawn_invincible_player_off = o + profile_invincible_player_sub_off;
                    }
                    if let Some(&o) = props.get("BodyBB") {
                        self.pawn_body_bb_off = o;
                    }
                    if let Some(&o) = props.get("ProjBB") {
                        self.pawn_proj_bb_off = o;
                    }
                    if let Some(&o) = props.get("CurrentHead") {
                        self.pawn_current_head_off = o;
                    }
                    if let Some(&o) = props.get("CurrentBody") {
                        self.pawn_current_body_off = o;
                    }
                    if let Some(&o) = props.get("CylBody") {
                        self.pawn_cyl_body_off = o;
                    }
                    if let Some(&o) = props.get("PCylBody") {
                        self.pawn_pcyl_body_off = o;
                    }
                    if let Some(&o) = props.get("SphereBody") {
                        self.pawn_sphere_body_off = o;
                    }
                    if let Some(&o) = props.get("PSphereBody") {
                        self.pawn_psphere_body_off = o;
                    }
                    if let Some(&o) = props.get("CubeBody") {
                        self.pawn_cube_body_off = o;
                    }
                    if let Some(&o) = props.get("PCubeBody") {
                        self.pawn_pcube_body_off = o;
                    }
                }
                "WeaponHandler" | "BP_WeaponHandler_C" => {
                    if let Some(&o) = props.get("NativeWeapons") {
                        self.wh_native_weapons_off = o;
                    }
                    if let Some(&o) = props.get("CurrentWeaponNum_") {
                        self.wh_current_weapon_num_off = o;
                    }
                }
                "WeaponParentActor" => {
                    if let Some(&o) = props.get("ShotsFiredThisSession") {
                        self.weap_shots_fired_session_off = o;
                    }
                    if let Some(&o) = props.get("ShotsHitThisSession") {
                        self.weap_shots_hit_session_off = o;
                    }
                    if let Some(&o) = props.get("DamageDoneThisSession") {
                        self.weap_damage_session_off = o;
                    }
                }
                _ => {}
            }
        }
    }

    fn resolve_weapon_actor(&self, proc: &ProcessHandle, player_pawn: u64) -> u64 {
        if player_pawn == 0 {
            return 0;
        }
        let wh: u64 = proc
            .read_val(player_pawn + self.pawn_weapon_handler_off as u64)
            .unwrap_or(0);
        if wh != 0 {
            let nw_data: u64 = proc
                .read_val(wh + self.wh_native_weapons_off as u64)
                .unwrap_or(0);
            let nw_count: i32 = proc
                .read_val(wh + self.wh_native_weapons_off as u64 + 8)
                .unwrap_or(0);
            let current = proc.read_val::<i32>(wh + self.wh_current_weapon_num_off as u64);
            if current.is_none()
                && player_pawn == self.cached_player.player_pawn
                && self.read_weapon_counters(proc).is_some()
            {
                return self.cached_player.weapon_actor;
            }
            if let Some(idx) = current.filter(|i| nw_data != 0 && (0..nw_count).contains(i)) {
                let idx = idx as u64;
                let w = proc.read_val(nw_data + idx * 8).unwrap_or(0);
                if w != 0 {
                    return w;
                }
            }
        }
        let cw_data: u64 = proc
            .read_val(player_pawn + self.pawn_cached_weapons_off as u64)
            .unwrap_or(0);
        let cw_count: i32 = proc
            .read_val(player_pawn + self.pawn_cached_weapons_off as u64 + 8)
            .unwrap_or(0);
        if cw_data != 0 && cw_count > 0 {
            return proc.read_val(cw_data).unwrap_or(0);
        }
        0
    }

    /// 读取 `USceneComponent::RelativeScale3D`（若读取失败或数值非法则回退 `[1.0, 1.0, 1.0]`）
    #[inline]
    fn read_component_scale(&self, proc: &ProcessHandle, comp_addr: u64) -> [f32; 3] {
        if comp_addr == 0 {
            return [1.0, 1.0, 1.0];
        }
        let scale_off = if self.registry.scene_relative_scale_3d > 0 {
            self.registry.scene_relative_scale_3d
        } else {
            0x134
        };
        let raw: [f32; 3] = proc
            .read_val(comp_addr + scale_off as u64)
            .unwrap_or([1.0, 1.0, 1.0]);
        let sanitize = |v: f32| -> f32 {
            let a = v.abs();
            if a.is_finite() && (0.005..=100.0).contains(&a) {
                a
            } else {
                1.0
            }
        };
        [sanitize(raw[0]), sanitize(raw[1]), sanitize(raw[2])]
    }

    /// 根据组件类名及继承链判定碰撞体几何形态
    fn classify_collider_component(
        &self,
        proc: &ProcessHandle,
        reflector: &mut Ue4Reflector,
        comp_addr: u64,
    ) -> (String, ColliderShapeKind) {
        let cls_name = reflector.get_class_name(proc, comp_addr);
        if cls_name.contains("Sphere") {
            return (cls_name, ColliderShapeKind::Sphere);
        }
        if cls_name.contains("Box") || cls_name.contains("Cube") {
            return (cls_name, ColliderShapeKind::Box);
        }
        if cls_name.contains("Capsule") || cls_name.contains("Cyl") {
            return (cls_name, ColliderShapeKind::Capsule);
        }
        // 裸 SceneComponent 锚点或 StaticMeshComponent 直接返回，无需走昂贵的继承链遍历
        if cls_name == "SceneComponent" || cls_name == "StaticMeshComponent" {
            return (cls_name, ColliderShapeKind::MeshOrUnknown);
        }
        let hierarchy = reflector.get_object_class_hierarchy(proc, comp_addr);
        for h in &hierarchy {
            if h == "SphereComponent" {
                return (cls_name, ColliderShapeKind::Sphere);
            }
            if h == "BoxComponent" {
                return (cls_name, ColliderShapeKind::Box);
            }
            if h == "CapsuleComponent" {
                return (cls_name, ColliderShapeKind::Capsule);
            }
        }
        (cls_name, ColliderShapeKind::MeshOrUnknown)
    }

    /// 探测并解算单个 Bot 的有效碰撞体几何尺寸：
    /// 1. 优先读取 `CharacterProfileNative::CharBoundingBox (@Profile+0xE0)` 的权威判定半径 `floats[2]` 与高度 `floats[1]`（不受 RootComponent 缩放污染）；
    /// 2. 结合 `CurrentBody` 与 `SphereBody / CubeBody / CylBody` 的指针匹配关系识别激活几何形态与 `RelativeScale3D × 50.0cm` 单位网格尺寸；
    /// 3. 回退至显式 `SphereComponent / BoxComponent / CapsuleComponent` 属性与 `RootComponent` 胶囊尺寸。
    pub fn resolve_bot_collider_geometry(
        &mut self,
        proc: &ProcessHandle,
        reflector: &mut Ue4Reflector,
        bot_addr: u64,
        root_comp_addr: u64,
    ) -> BotColliderDiagnostic {
        let actor_class = reflector.get_class_name(proc, bot_addr);
        let (root_comp_class, root_kind) =
            self.classify_collider_component(proc, reflector, root_comp_addr);
        let root_scale = self.read_component_scale(proc, root_comp_addr);

        // 读取 MetaCharacter 上的碰撞/网格子组件指针
        let cur_body_ptr: u64 = proc
            .read_val(bot_addr + self.pawn_current_body_off as u64)
            .unwrap_or(0);
        let sphere_body_ptr: u64 = proc
            .read_val(bot_addr + self.pawn_sphere_body_off as u64)
            .unwrap_or(0);
        let psphere_body_ptr: u64 = proc
            .read_val(bot_addr + self.pawn_psphere_body_off as u64)
            .unwrap_or(0);
        let cube_body_ptr: u64 = proc
            .read_val(bot_addr + self.pawn_cube_body_off as u64)
            .unwrap_or(0);
        let pcube_body_ptr: u64 = proc
            .read_val(bot_addr + self.pawn_pcube_body_off as u64)
            .unwrap_or(0);
        let cyl_body_ptr: u64 = proc
            .read_val(bot_addr + self.pawn_cyl_body_off as u64)
            .unwrap_or(0);
        let pcyl_body_ptr: u64 = proc
            .read_val(bot_addr + self.pawn_pcyl_body_off as u64)
            .unwrap_or(0);
        let body_bb_ptr: u64 = proc
            .read_val(bot_addr + self.pawn_body_bb_off as u64)
            .unwrap_or(0);
        let proj_bb_ptr: u64 = proc
            .read_val(bot_addr + self.pawn_proj_bb_off as u64)
            .unwrap_or(0);

        let mut chosen_addr = root_comp_addr;
        let mut chosen_source = "RootComponent".to_string();
        let mut chosen_class = root_comp_class.clone();
        let mut chosen_kind = root_kind;

        // 1. 先检查 BodyBB / ProjBB 是否为真实的 ShapeComponent（实机中它们通常是裸 SceneComponent 锚点，若是裸锚点则跳过）
        for (slot_name, ptr) in [("BodyBB", body_bb_ptr), ("ProjBB", proj_bb_ptr)] {
            if ptr != 0 && ptr != root_comp_addr && ptr >= 0x10000 {
                let (c_name, c_kind) = self.classify_collider_component(proc, reflector, ptr);
                if c_kind != ColliderShapeKind::MeshOrUnknown {
                    chosen_addr = ptr;
                    chosen_source = slot_name.to_string();
                    chosen_class = c_name;
                    chosen_kind = c_kind;
                    break;
                }
            }
        }

        // 2. 若 BodyBB/ProjBB 是裸 SceneComponent 锚点，则定位 CurrentBody（或非隐藏的 SphereBody / CubeBody / CylBody）
        if chosen_addr == root_comp_addr && cur_body_ptr != 0 && cur_body_ptr >= 0x10000 {
            let (c_name, c_kind) = self.classify_collider_component(proc, reflector, cur_body_ptr);
            if !c_name.is_empty() && !c_name.starts_with("FName_") {
                chosen_addr = cur_body_ptr;
                chosen_class = c_name;
                // 通过 CurrentBody 与 SphereBody / CubeBody / CylBody（含带物理材质的 P*Body）指针比对识别真实几何形态
                if cur_body_ptr == sphere_body_ptr || cur_body_ptr == psphere_body_ptr {
                    chosen_source = "CurrentBody(SphereBody)".to_string();
                    chosen_kind = ColliderShapeKind::Sphere;
                } else if cur_body_ptr == cube_body_ptr || cur_body_ptr == pcube_body_ptr {
                    chosen_source = "CurrentBody(CubeBody)".to_string();
                    chosen_kind = ColliderShapeKind::Box;
                } else if cur_body_ptr == cyl_body_ptr || cur_body_ptr == pcyl_body_ptr {
                    chosen_source = "CurrentBody(CylBody)".to_string();
                    chosen_kind = ColliderShapeKind::Capsule;
                } else {
                    chosen_source = "CurrentBody".to_string();
                    chosen_kind = c_kind;
                }
            }
        }

        let comp_scale = self.read_component_scale(proc, chosen_addr);

        // 3. 读取权威来源：CharacterProfileNative::CharBoundingBox (@Profile+0xE0)
        // 实机布局验证（见 b_round1_inspect.log & b_round2_inspect.log）：
        //   floats[0] = BoundingBoxType 枚举 + 3 字节对齐 padding
        //   floats[1] = Height（总高度，如 SmoothBot 胶囊总高 583.0 = 2*186.5 柱高 + 2*105.0 半球帽，Smoothsphere 46.0）
        //   floats[2] = Radius / HalfWidth（水平半径，如 SmoothBot 105.0，Smoothsphere 23.0，移动球 88.0，静态微球 4.0）
        //   floats[3] = Headshottable / HeadshotOnly 布尔标志位
        //   floats[4] = HeadRadius（头部判定球半径，默认 45.0 cm）
        //   floats[5] = HeadOffset（头部垂直偏移，默认 0.0 cm）
        let prof_base = bot_addr + self.pawn_profile_native_off as u64;
        let char_bb: [f32; 7] = proc
            .read_val(prof_base + PROFILE_CHAR_BOUNDING_BOX_OFFSET)
            .unwrap_or([0.0; 7]);
        let bb_height_total = char_bb[1];
        let bb_radius = char_bb[2];
        let has_valid_char_bb = bb_radius.is_finite() && (0.5..=500.0).contains(&bb_radius);

        // 3b. 当仍回退在 RootComponent（未匹配到 CurrentBody 子网格）时，用 CharBoundingBox
        // 首字节的 BoundingBoxType 枚举做形状双重校验：0 = Capsule, 1 = Sphere, 2 = Box。
        // 该字段在 UE4 内存中为 `TEnumAsByte`（1 字节 + 3 字节 padding），读取为 f32 后低 8 位即枚举值。
        if has_valid_char_bb && chosen_addr == root_comp_addr {
            let bb_type_byte = (char_bb[0].to_bits() & 0xFF) as u8;
            match bb_type_byte {
                1 => chosen_kind = ColliderShapeKind::Sphere,
                2 => chosen_kind = ColliderShapeKind::Box,
                0 => chosen_kind = ColliderShapeKind::Capsule,
                _ => {}
            }
        }

        let raw_dims: [f32; 3];
        let (mut eff_radius, mut eff_half_height) = if has_valid_char_bb {
            let r = bb_radius;
            let bb_hh =
                if bb_height_total.is_finite() && (1.0..=1000.0).contains(&bb_height_total) {
                    0.5 * bb_height_total
                } else {
                    r
                };
            // 计算激活子网格的 Z 向半高（50.0cm * scale_z），用于柱体/盒体垂直半高交叉校验
            let mesh_hh = if chosen_addr != root_comp_addr
                && chosen_class == "StaticMeshComponent"
                && comp_scale[2] > 0.05
            {
                Some(UE4_UNIT_PRIM_HALF_EXTENT_CM * comp_scale[2])
            } else {
                None
            };

            let hh = if chosen_kind == ColliderShapeKind::Sphere {
                r
            } else if chosen_kind == ColliderShapeKind::Capsule {
                // 胶囊必须使用 CharBB 的总半高（含球帽），不能把 CylBody 躯干网格半高
                // 直接当成胶囊半高；否则 SmoothBot 的 291.5cm 会被误改成 186.5cm。
                resolve_capsule_half_height(r, bb_hh, mesh_hh)
            } else if let Some(m_hh) = mesh_hh {
                // 盒体交叉校验：当 CharBB 半高与 CubeBody 躯干网格半高偏差 >20% 时，
                // 采用网格躯干半高，保证盒体垂直比例与渲染一致。
                if (bb_hh - m_hh).abs() > 0.20 * m_hh {
                    m_hh
                } else {
                    bb_hh
                }
            } else {
                bb_hh
            };
            raw_dims = [r, r, bb_hh];
            if chosen_source == "RootComponent" {
                chosen_source = "CharBoundingBox".to_string();
            } else {
                chosen_source = format!("{}+CharBB", chosen_source);
            }
            (r, hh)
        } else if chosen_addr != root_comp_addr && chosen_class == "StaticMeshComponent" {
            // StaticMeshComponent 子网格：UE4 单位基本体半径/半高为 50.0cm，乘以组件 RelativeScale3D 即真实世界尺寸
            let scale_xy = 0.5 * (comp_scale[0] + comp_scale[1]);
            let r = UE4_UNIT_PRIM_HALF_EXTENT_CM * scale_xy;
            let hh = UE4_UNIT_PRIM_HALF_EXTENT_CM * comp_scale[2];
            raw_dims = [
                UE4_UNIT_PRIM_HALF_EXTENT_CM,
                UE4_UNIT_PRIM_HALF_EXTENT_CM,
                UE4_UNIT_PRIM_HALF_EXTENT_CM,
            ];
            (r, hh)
        } else {
            let eff_scale = if chosen_addr != root_comp_addr
                && (comp_scale[0] - 1.0).abs() < 1e-3
                && (comp_scale[1] - 1.0).abs() < 1e-3
                && (comp_scale[2] - 1.0).abs() < 1e-3
            {
                root_scale
            } else {
                comp_scale
            };

            match chosen_kind {
                ColliderShapeKind::Sphere => {
                    let r: f32 = proc
                        .read_val(chosen_addr + self.registry.sphere_radius as u64)
                        .unwrap_or(35.0);
                    let base_r = if r.is_finite() && (0.5..=500.0).contains(&r) {
                        r
                    } else {
                        35.0
                    };
                    raw_dims = [base_r, base_r, base_r];
                    let scale_xy = 0.5 * (eff_scale[0] + eff_scale[1]);
                    (base_r * scale_xy, base_r * eff_scale[2])
                }
                ColliderShapeKind::Box => {
                    let box_off = if self.registry.box_extent > 0 {
                        self.registry.box_extent
                    } else {
                        0x460
                    };
                    let ext: [f32; 3] = proc
                        .read_val(chosen_addr + box_off as u64)
                        .unwrap_or([35.0, 35.0, 35.0]);
                    let ex = if ext[0].is_finite() && (0.5..=500.0).contains(&ext[0].abs()) {
                        ext[0].abs()
                    } else {
                        35.0
                    };
                    let ey = if ext[1].is_finite() && (0.5..=500.0).contains(&ext[1].abs()) {
                        ext[1].abs()
                    } else {
                        ex
                    };
                    let ez = if ext[2].is_finite() && (0.5..=500.0).contains(&ext[2].abs()) {
                        ext[2].abs()
                    } else {
                        ex
                    };
                    raw_dims = [ex, ey, ez];
                    let wx = ex * eff_scale[0];
                    let wy = ey * eff_scale[1];
                    let wz = ez * eff_scale[2];
                    (0.5 * (wx + wy), wz)
                }
                ColliderShapeKind::Capsule | ColliderShapeKind::MeshOrUnknown => {
                    let hh: f32 = proc
                        .read_val(root_comp_addr + self.registry.capsule_half_height as u64)
                        .unwrap_or(35.0);
                    let r: f32 = proc
                        .read_val(root_comp_addr + self.registry.capsule_radius as u64)
                        .unwrap_or(35.0);
                    let base_r = if r.is_finite() && (0.5..=500.0).contains(&r) {
                        r
                    } else {
                        35.0
                    };
                    let base_hh = if hh.is_finite() && (0.5..=500.0).contains(&hh) {
                        hh
                    } else {
                        base_r
                    };
                    raw_dims = [base_r, base_r, base_hh];
                    let scale_xy = 0.5 * (root_scale[0] + root_scale[1]);
                    (base_r * scale_xy, base_hh * root_scale[2])
                }
            }
        };

        if !(0.5..=500.0).contains(&eff_radius) {
            eff_radius = 35.0;
        }
        if !(0.5..=500.0).contains(&eff_half_height) {
            eff_half_height = eff_radius;
        }

        let pos: [f32; 3] = proc
            .read_val(root_comp_addr + self.registry.scene_relative_location as u64)
            .unwrap_or([0.0; 3]);
        let vel: [f32; 3] = proc
            .read_val(root_comp_addr + self.registry.scene_component_velocity as u64)
            .unwrap_or([0.0; 3]);
        let health: f32 = proc
            .read_val::<f32>(bot_addr + self.pawn_health_off as u64)
            .unwrap_or(1.0);
        let raw_max_hp: f32 = proc
            .read_val::<f32>(bot_addr + self.pawn_max_health_off as u64)
            .unwrap_or(health);
        let max_health = if raw_max_hp.is_finite() && (0.1..=1_000_000.0).contains(&raw_max_hp) {
            raw_max_hp.max(health)
        } else {
            health.max(1.0)
        };

        BotColliderDiagnostic {
            actor_addr: bot_addr,
            actor_class,
            root_comp_addr,
            root_comp_class,
            active_collider_addr: chosen_addr,
            active_collider_source: chosen_source,
            active_collider_class: chosen_class,
            shape_kind: chosen_kind,
            raw_dims,
            relative_scale_3d: comp_scale,
            root_scale_3d: root_scale,
            effective_radius: eff_radius,
            effective_half_height: eff_half_height,
            pos,
            vel,
            health,
            max_health,
        }
    }

    /// 供 `dump-inspector` 调用的当前场景全部 Bot 碰撞体拓扑诊断接口
    pub fn inspect_active_bots_diagnostics(
        &mut self,
        proc: &ProcessHandle,
        reflector: &mut Ue4Reflector,
    ) -> Vec<BotColliderDiagnostic> {
        self.bot_geometry_cache.clear();
        let _ = self.refresh_actor_handles(proc, reflector);
        let mut out = Vec::with_capacity(self.cached_bots.len());
        let bots_copy = self.cached_bots.clone();
        for bh in bots_copy {
            out.push(self.resolve_bot_collider_geometry(
                proc,
                reflector,
                bh.actor_addr,
                bh.root_comp_addr,
            ));
        }
        out
    }

    /// 轻量读取 `(UWorld, 玩家 Pawn)`，不触发完整 Actor / 碰撞体扫描。
    ///
    /// 仅 6 次 `ReadProcessMemory`（UWorld → GameInstance → LocalPlayers[0] → PlayerController → Pawn），
    /// 任一环节失败即返回 `None`（比赛 / 切图瞬间）。
    fn probe_world_and_pawn(&self, proc: &ProcessHandle) -> Option<(u64, u64)> {
        let uworld: u64 = proc.read_val(self.globals.gworld_addr)?;
        if uworld == 0 {
            return None;
        }
        let gi: u64 = proc.read_val(uworld + self.registry.uworld_owning_game_instance as u64)?;
        if gi == 0 {
            return None;
        }
        let lp_arr: u64 = proc.read_val(gi + self.registry.game_instance_local_players as u64)?;
        if lp_arr == 0 {
            return None;
        }
        let lp0: u64 = proc.read_val(lp_arr)?;
        if lp0 == 0 {
            return None;
        }
        let pc: u64 = proc.read_val(lp0 + self.registry.local_player_player_controller as u64)?;
        if pc == 0 {
            return None;
        }
        let pawn: u64 = proc.read_val(pc + self.registry.pc_acknowledged_pawn as u64)?;
        Some((uworld, pawn))
    }

    /// 开局轻量探测：仅在「当前没有任何存活靶标」（菜单 / 切图 / 回合间 / 上一回合残留句柄待重生）时
    /// 按 50ms 周期执行。
    ///
    /// 目的：挑战开局瞬间 Bot 与武器句柄同时晚于回合开始挂载，而完整重扫周期为 500ms，
    /// 导致最长 500ms 内既无 Bot 帧（`src/main.rs` 只把 `active_bots_count > 0` 的帧写入环形缓冲）
    /// 又丢失武器计数器基线。本探测把「UWorld 切换 / Pawn 重生 / 武器挂载或换实例」的发现延迟
    /// 压缩到 ≤ 50ms，并立即强制一次完整重扫。
    ///
    /// 功耗上界：每次探测 ≤ 6（Pawn 链路）+ ≤ 6（武器 NativeWeapons 优先路径）≈ 12 次读取，
    /// 20 Hz 即 ≤ 240 次/秒；正常对局 500Hz × (2 + N) 次/秒（≥ 1000 次/秒）远高于此，
    /// 且探测仅在无存活靶标时启用，快扫窗口最长 3s 后自动回落 500ms 常规周期。
    fn probe_startup_transition(&mut self, proc: &ProcessHandle, now_ticks: i64, no_alive_bot: bool) {
        let since_last_probe_ms = self
            .startup_scan
            .last_probe_ticks
            .map(|prev| self.clock.ticks_to_ms(now_ticks - prev));
        if !startup_probe_due(no_alive_bot, since_last_probe_ms) {
            return;
        }
        self.startup_scan.last_probe_ticks = Some(now_ticks);

        let Some((uworld, pawn)) = self.probe_world_and_pawn(proc) else {
            return;
        };

        // 首帧基准为 0 时不视为「变化」，避免首次采样就误开快扫窗口
        let world_changed = self.cached_player.uworld != 0 && uworld != self.cached_player.uworld;
        let pawn_changed =
            self.cached_player.player_pawn != 0 && pawn != self.cached_player.player_pawn;
        let weapon_actor = self.resolve_weapon_actor(proc, pawn);
        let weapon_mounted =
            is_weapon_mount_transition(self.startup_scan.last_weapon_actor, weapon_actor);
        self.startup_scan.last_weapon_actor = weapon_actor;

        if world_changed || pawn_changed || weapon_mounted {
            // 开启开局快扫窗口，并强制本次采样立即执行完整重扫（不等下一个 500ms 周期）
            self.startup_scan.window_start_ticks = Some(now_ticks);
            self.last_actor_scan_ticks = None;
        }
    }

    /// 当前是否处于开局快扫窗口（供 `dump-inspector` 实机取证）
    pub fn startup_fast_scan_active(&self) -> bool {
        self.startup_scan.window_start_ticks.is_some()
    }

    /// 读取当前武器实例的本局累计计数器 `(开火, 命中, 伤害)`。
    ///
    /// 武器句柄未挂载或读取失败时返回 `None`，由调用方回退为零值。
    fn read_weapon_counters(&self, proc: &ProcessHandle) -> Option<(u32, u32, f32)> {
        let weap = self.cached_player.weapon_actor;
        if weap == 0 {
            return None;
        }
        let hit_off = self.weap_shots_hit_session_off;
        let fired_off = self.weap_shots_fired_session_off;
        let dmg_off = self.weap_damage_session_off;
        let base_off = hit_off.min(fired_off).min(dmg_off);
        let max_off = hit_off.max(fired_off).max(dmg_off).saturating_add(4);
        let span = (max_off - base_off) as usize;

        let mut wbuf = [0u8; 64];
        if span <= wbuf.len() && proc.read_bytes(weap + base_off as u64, &mut wbuf[..span]) {
            let hit_idx = (hit_off - base_off) as usize;
            let fired_idx = (fired_off - base_off) as usize;
            let dmg_idx = (dmg_off - base_off) as usize;
            let shots_hit_total = u32::try_from(i32::from_le_bytes(
                wbuf[hit_idx..hit_idx + 4].try_into().ok()?,
            ))
            .ok()?;
            let shots_fired_total = u32::try_from(i32::from_le_bytes(
                wbuf[fired_idx..fired_idx + 4].try_into().ok()?,
            ))
            .ok()?;
            let damage_total = f32::from_le_bytes(wbuf[dmg_idx..dmg_idx + 4].try_into().ok()?);
            return Some((shots_fired_total, shots_hit_total, damage_total));
        }

        // 若三字段跨度超过 64 字节，安全回退为三次独立读取，绝不越界 Panic
        let shots_hit_total = u32::try_from(proc.read_val::<i32>(weap + hit_off as u64)?).ok()?;
        let shots_fired_total =
            u32::try_from(proc.read_val::<i32>(weap + fired_off as u64)?).ok()?;
        let damage_total = proc.read_val::<f32>(weap + dmg_off as u64).unwrap_or(0.0);
        Some((shots_fired_total, shots_hit_total, damage_total))
    }

    /// 供 `dump-inspector --once` 调用的开局挂载缺口取证接口：
    /// 返回当前武器句柄与「首次读到的绝对累计计数」，用于核对官方 `.perf` 与遥测 span 的开局偏差。
    pub fn inspect_weapon_mount_diagnostic(&self, proc: &ProcessHandle) -> WeaponMountDiagnostic {
        let (shots_fired_total, shots_hit_total, damage_total) =
            self.read_weapon_counters(proc).unwrap_or((0, 0, 0.0));
        WeaponMountDiagnostic {
            weapon_actor: self.cached_player.weapon_actor,
            shots_fired_total,
            shots_hit_total,
            damage_total,
        }
    }

    /// 周期性刷新玩家与 Bot 句柄（对静态场景 Actor 使用负缓存，并对已识别 Bot 按 `actor_addr` 缓存碰撞几何，常规重扫耗时 `< 20 μs`）
    pub fn refresh_actor_handles(
        &mut self,
        proc: &ProcessHandle,
        reflector: &mut Ue4Reflector,
    ) -> bool {
        let uworld: u64 = proc.read_val(self.globals.gworld_addr).unwrap_or(0);
        if uworld == 0 {
            return false;
        }
        if uworld != self.cached_player.uworld {
            self.non_bot_actors_cache.clear();
            self.bot_geometry_cache.clear();
            self.cached_bots.clear();
            self.last_valid_counters = None;
            self.weapon_read_miss_since_ticks = None;
        }

        let gi: u64 = proc
            .read_val(uworld + self.registry.uworld_owning_game_instance as u64)
            .unwrap_or(0);
        let lp_arr: u64 = proc
            .read_val(gi + self.registry.game_instance_local_players as u64)
            .unwrap_or(0);
        let lp0: u64 = proc.read_val(lp_arr).unwrap_or(0);
        let pc: u64 = proc
            .read_val(lp0 + self.registry.local_player_player_controller as u64)
            .unwrap_or(0);
        if pc == 0 {
            return false;
        }
        let pcm: u64 = proc
            .read_val(pc + self.registry.pc_player_camera_manager as u64)
            .unwrap_or(0);
        let player_pawn: u64 = proc
            .read_val(pc + self.registry.pc_acknowledged_pawn as u64)
            .unwrap_or(0);
        if player_pawn != self.cached_player.player_pawn {
            self.non_bot_actors_cache.clear();
            self.bot_geometry_cache.clear();
            self.last_valid_counters = None;
            self.weapon_read_miss_since_ticks = None;
        }
        let weapon_actor = self.resolve_weapon_actor(proc, player_pawn);
        bind_weapon_counter_cache(
            weapon_actor,
            &mut self.last_valid_weapon_actor,
            &mut self.last_valid_counters,
            &mut self.weapon_read_miss_since_ticks,
        );

        self.cached_player = CachedPlayerHandles {
            uworld,
            pcm,
            player_pawn,
            weapon_actor,
        };
        // 同步开局探测的武器基线，避免完整重扫后把同一句柄重复判定为「新挂载」
        self.startup_scan.last_weapon_actor = weapon_actor;

        let mut candidate_actors = Vec::with_capacity(MAX_TRACKED_BOTS);

        // 1. 优先读取 MetaGameState::Characters 数组
        let game_state: u64 = proc
            .read_val(uworld + self.registry.uworld_game_state as u64)
            .unwrap_or(0);
        if game_state != 0 {
            let chars_data: u64 = proc
                .read_val(game_state + self.gamestate_characters_off as u64)
                .unwrap_or(0);
            let chars_count: i32 = proc
                .read_val(game_state + self.gamestate_characters_off as u64 + 8)
                .unwrap_or(0);
            if chars_data != 0 && (1..=64).contains(&chars_count) {
                let count = chars_count as usize;
                let mut ptrs = vec![0u64; count];
                // SAFETY: `ptrs` 拥有 `count` 个已初始化的 `u64`（共 `count * 8` 字节），`u8` 对齐为 1；该切片不逃逸出本作用域且期间无其他别名访问 `ptrs`。
                let byte_slice = unsafe {
                    std::slice::from_raw_parts_mut(ptrs.as_mut_ptr() as *mut u8, count * 8)
                };
                if proc.read_bytes(chars_data, byte_slice) {
                    for &act in &ptrs {
                        if act != 0 && act != player_pawn {
                            candidate_actors.push(act);
                        }
                    }
                }
            }
        }

        // 2. 若 Characters 为空，回退扫描 ULevel::Actors（配合静态 Actor 负缓存）
        if candidate_actors.is_empty() {
            let level: u64 = proc
                .read_val(uworld + self.registry.uworld_persistent_level as u64)
                .unwrap_or(0);
            if level != 0 {
                let actors_off = if self.registry.ulevel_actors_offset > 0 {
                    self.registry.ulevel_actors_offset as u64
                } else {
                    0x98
                };
                let actors_data: u64 = proc.read_val(level + actors_off).unwrap_or(0);
                let actors_count: i32 = proc.read_val(level + actors_off + 8).unwrap_or(0);
                if actors_data != 0 && (1..=10000).contains(&actors_count) {
                    let count = (actors_count as usize).min(4096);
                    let mut ptrs = vec![0u64; count];
                    // SAFETY: `ptrs` 拥有 `count` 个已初始化的 `u64`（共 `count * 8` 字节），`u8` 对齐为 1；该切片不逃逸出本作用域且期间无其他别名访问 `ptrs`。
                    let byte_slice = unsafe {
                        std::slice::from_raw_parts_mut(ptrs.as_mut_ptr() as *mut u8, count * 8)
                    };
                    if proc.read_bytes(actors_data, byte_slice) {
                        for &act in &ptrs {
                            if act == 0
                                || act == player_pawn
                                || self.non_bot_actors_cache.contains(&act)
                            {
                                continue;
                            }
                            let cls = reflector.get_class_name(proc, act);
                            if cls.contains("FPSCharacter")
                                || cls.contains("MetaCharacter")
                                || cls.contains("Bot")
                                || cls.contains("Target")
                            {
                                candidate_actors.push(act);
                                if candidate_actors.len() >= MAX_TRACKED_BOTS {
                                    break;
                                }
                            } else if !cls.is_empty() && !cls.starts_with("FName_") {
                                // R10：仅当 FName 确切解析成功且非靶标类时才写入负缓存，防止瞬时未就绪把真 Bot 永久拉黑
                                self.non_bot_actors_cache.insert(act);
                            }
                        }
                    }
                }
            }
        }

        if candidate_actors.is_empty() {
            self.non_bot_actors_cache.clear();
            self.bot_geometry_cache.clear();
        }

        self.cached_bots.clear();
        for bot_addr in candidate_actors {
            let root_comp_addr: u64 = proc
                .read_val(bot_addr + self.registry.actor_root_component as u64)
                .unwrap_or(0);
            if root_comp_addr == 0 {
                continue;
            }

            // 读取 CharBoundingBox 的 Height (floats[1]) 与 Radius (floats[2]) 8 字节作为缓存校验签名：
            // 即使同一 UWorld 下切换场景复用了 Actor 指针，一旦 Profile 包围盒尺寸变化，缓存立即自动更新。
            let prof_bb_hw_addr = bot_addr
                + self.pawn_profile_native_off as u64
                + PROFILE_CHAR_BOUNDING_BOX_OFFSET
                + 4;
            let bb_hw: [u32; 2] = proc.read_val(prof_bb_hw_addr).unwrap_or([0, 0]);
            let bb_radius = f32::from_bits(bb_hw[1]);
            let invincible_to_player = proc
                .read_val::<u8>(bot_addr + self.pawn_invincible_player_off as u64)
                .unwrap_or(0)
                != 0;
            if is_non_target_helper_bot(invincible_to_player, bb_radius) {
                continue;
            }
            let cache_key: BotGeometryCacheKey = (bot_addr, root_comp_addr, bb_hw[0], bb_hw[1]);

            let (radius, half_height, collider_kind) =
                if let Some(&cached_geom) = self.bot_geometry_cache.get(&cache_key) {
                    cached_geom
                } else {
                    let diag = self.resolve_bot_collider_geometry(
                        proc,
                        reflector,
                        bot_addr,
                        root_comp_addr,
                    );
                    let kind_u8 = diag
                        .shape_kind
                        .to_contract_u8(diag.effective_radius, diag.effective_half_height);
                    let geom = (
                        diag.effective_radius,
                        diag.effective_half_height,
                        kind_u8,
                    );
                    self.bot_geometry_cache.insert(cache_key, geom);
                    geom
                };

            let health: f32 = proc
                .read_val::<f32>(bot_addr + self.pawn_health_off as u64)
                .unwrap_or(1.0);
            let raw_max_hp: f32 = proc
                .read_val::<f32>(bot_addr + self.pawn_max_health_off as u64)
                .unwrap_or(health);
            let max_health =
                if raw_max_hp.is_finite() && (0.1..=1_000_000.0).contains(&raw_max_hp) {
                    raw_max_hp.max(health)
                } else {
                    health.max(1.0)
                };

            // 即使在扫描瞬间某个已注册 Bot 刚被击杀处于 health <= 0.0 的重生冷却帧，
            // 也将其保留在 cached_bots 中，由 500Hz 热路径在其重生回血的第一帧立即恢复入帧。
            self.cached_bots.push(CachedBotHandle {
                actor_addr: bot_addr,
                root_comp_addr,
                radius,
                half_height,
                collider_kind,
                health,
                max_health,
            });
            if self.cached_bots.len() >= MAX_TRACKED_BOTS {
                break;
            }
        }

        true
    }

    /// 执行单次 500Hz 内存快照采样（典型耗时 `< 45 μs`：仅 2 + N 次批量 `ReadProcessMemory` 系统调用）
    #[inline]
    pub fn sample_single_frame(
        &mut self,
        proc: &ProcessHandle,
        reflector: &mut Ue4Reflector,
        raw_input: &RawInputAccumulator,
        timestamp_ms: f64,
    ) -> Option<WorldFrameSnapshot> {
        let now_ticks = self.clock.now_ticks();
        let previously_alive = self.startup_scan.had_alive_bot;

        // 0. 开局轻量探测：无存活靶标时按 50ms 探测 UWorld / Pawn / 武器跃变，
        //    发现开局信号即开启快扫窗口并强制本次完整重扫（详见 probe_startup_transition）。
        self.probe_startup_transition(proc, now_ticks, !previously_alive);

        // 快扫窗口到期自动回落（防纯菜单长期高频扫描）
        let startup_fast_scan = match self.startup_scan.window_start_ticks {
            Some(t0) => {
                if self.clock.ticks_to_ms(now_ticks - t0) <= STARTUP_FAST_SCAN_MAX_WINDOW_MS {
                    true
                } else {
                    self.startup_scan.window_start_ticks = None;
                    false
                }
            }
            None => false,
        };
        let rescan_interval_ms = resolve_rescan_interval_ms(
            previously_alive,
            self.cached_player.weapon_actor,
            startup_fast_scan,
        );
        let should_rescan = match self.last_actor_scan_ticks {
            None => true,
            Some(prev) => self.clock.ticks_to_ms(now_ticks - prev) >= rescan_interval_ms,
        };
        if should_rescan || self.cached_player.pcm == 0 {
            if !self.refresh_actor_handles(proc, reflector) {
                return None;
            }
            self.last_actor_scan_ticks = Some(now_ticks);
        }

        // 1. 单次 28 字节 ReadProcessMemory 读取玩家摄像机 POV（Location + Rotation + FOV）
        let pov_base = self.cached_player.pcm + self.registry.pcm_pov_location as u64;
        let mut pov_buf = [0u8; 28];
        if !proc.read_bytes(pov_base, &mut pov_buf) {
            self.cached_player.pcm = 0;
            return None;
        }
        let cam_pos = [
            f32::from_le_bytes(pov_buf[0..4].try_into().unwrap()),
            f32::from_le_bytes(pov_buf[4..8].try_into().unwrap()),
            f32::from_le_bytes(pov_buf[8..12].try_into().unwrap()),
        ];
        let cam_rot = [
            f32::from_le_bytes(pov_buf[12..16].try_into().unwrap()),
            f32::from_le_bytes(pov_buf[16..20].try_into().unwrap()),
            f32::from_le_bytes(pov_buf[20..24].try_into().unwrap()),
        ];
        let cam_fov = f32::from_le_bytes(pov_buf[24..28].try_into().unwrap());
        if !cam_pos.iter().all(|v| v.is_finite())
            || !cam_rot.iter().all(|v| v.is_finite())
            || !cam_fov.is_finite()
        {
            return None;
        }

        // 2. 原子消费 RawInput 鼠标增量（< 10 ns）
        let (mouse_dx, mouse_dy, lmb_pressed) = raw_input.consume_frame_delta();

        // 3. 单次 36 字节 ReadProcessMemory 读取 WeaponParentActor 本局统计计数器；
        //    读取失败且曾挂载过武器时立即尝试重解析武器句柄，仍失败则由 250ms 保持窗口兜底防假重置。
        let mut read_counters = self.read_weapon_counters(proc);
        if read_counters.is_none()
            && self.cached_player.weapon_actor != 0
            && self.cached_player.player_pawn != 0
        {
            let refreshed = self.resolve_weapon_actor(proc, self.cached_player.player_pawn);
            self.cached_player.weapon_actor = refreshed;
            self.startup_scan.last_weapon_actor = refreshed;
            if refreshed != 0 {
                read_counters = self.read_weapon_counters(proc);
            }
        }
        // 4. Bot 快照读取：每个 Bot 单次批量读取 RootComponent（含 RelativeLocation、RelativeScale3D、ComponentVelocity）
        let mut bots = [BotSnapshot::default(); MAX_TRACKED_BOTS];
        let mut active_bots_count = 0usize;

        let rel_off = self.registry.scene_relative_location as usize;
        let vel_off = self.registry.scene_component_velocity as usize;
        let min_off = rel_off.min(vel_off);
        let max_off = rel_off.max(vel_off) + 12;
        let span = max_off - min_off;
        let r_idx = rel_off - min_off;
        let v_idx = vel_off - min_off;

        self.tick_counter = self.tick_counter.wrapping_add(1);
        let n_bots = self.cached_bots.len();
        if n_bots > 0 {
            // 常规轮询更新 1 个存活 Bot 的血量；若某 Bot 当前处于 health <= 0.0 待重生状态，
            // 则在热路径中顺带探测其血量，确保靶标复活的当帧立即恢复跟踪。
            let check_idx = self.tick_counter % n_bots;
            for idx in 0..n_bots {
                if idx == check_idx || self.cached_bots[idx].health <= 0.0 {
                    let b_addr = self.cached_bots[idx].actor_addr;
                    if let Some(hp) = proc.read_val::<f32>(b_addr + self.pawn_health_off as u64) {
                        if hp.is_finite() {
                            self.cached_bots[idx].health = hp;
                        }
                    }
                }
            }
        }

        for bh in &self.cached_bots {
            if bh.health <= 0.0 {
                continue;
            }
            let mut comp_buf = [0u8; 64];
            if span <= comp_buf.len()
                && proc.read_bytes(bh.root_comp_addr + min_off as u64, &mut comp_buf[..span])
            {
                let pos = [
                    f32::from_le_bytes(comp_buf[r_idx..r_idx + 4].try_into().unwrap()),
                    f32::from_le_bytes(comp_buf[r_idx + 4..r_idx + 8].try_into().unwrap()),
                    f32::from_le_bytes(comp_buf[r_idx + 8..r_idx + 12].try_into().unwrap()),
                ];
                let vel = [
                    f32::from_le_bytes(comp_buf[v_idx..v_idx + 4].try_into().unwrap()),
                    f32::from_le_bytes(comp_buf[v_idx + 4..v_idx + 8].try_into().unwrap()),
                    f32::from_le_bytes(comp_buf[v_idx + 8..v_idx + 12].try_into().unwrap()),
                ];
                if !pos.iter().all(|v| v.is_finite()) || !vel.iter().all(|v| v.is_finite()) {
                    continue;
                }
                bots[active_bots_count] = BotSnapshot {
                    actor_id: bh.actor_addr,
                    pos,
                    vel,
                    radius: bh.radius,
                    half_height: bh.half_height,
                    collider_kind: bh.collider_kind,
                    health: bh.health,
                    max_health: bh.max_health.max(bh.health),
                };
                active_bots_count += 1;
            }
        }

        let alive = active_bots_count > 0;
        self.startup_scan.observe_targets(now_ticks, alive);
        bind_weapon_counter_cache(
            self.cached_player.weapon_actor,
            &mut self.last_valid_weapon_actor,
            &mut self.last_valid_counters,
            &mut self.weapon_read_miss_since_ticks,
        );
        let (shots_fired_total, shots_hit_total, damage_total, weapon_counter_quality) =
            resolve_fallback_weapon_counters(
                &self.clock,
                now_ticks,
                alive,
                read_counters,
                &mut self.last_valid_counters,
                &mut self.weapon_read_miss_since_ticks,
            );
        let weapon_counter_valid = weapon_counter_quality != CounterReadQuality::Invalid;

        Some(WorldFrameSnapshot {
            weapon_counter_valid,
            weapon_counter_quality,
            weapon_actor_id: self.cached_player.weapon_actor,
            timestamp_ms,
            cam_pos,
            cam_rot,
            cam_fov,
            mouse_dx,
            mouse_dy,
            raw_input_events: raw_input
                .total_events
                .load(std::sync::atomic::Ordering::Relaxed),
            capture_gap: false,
            lmb_pressed,
            shots_fired_total,
            shots_hit_total,
            damage_total,
            active_bots_count: active_bots_count as u8,
            bots,
        })
    }

    /// 使用高精度可等待定时器按单调时钟截止时间执行 500Hz 采样基准测试
    pub fn record_500hz_window(
        &mut self,
        proc: &ProcessHandle,
        reflector: &mut Ue4Reflector,
        raw_input: &Arc<RawInputAccumulator>,
        duration_sec: f64,
    ) -> SamplerTelemetryStats {
        self.ring_buffer.clear();
        let _ = self.refresh_actor_handles(proc, reflector);
        self.last_actor_scan_ticks = Some(self.clock.now_ticks());

        let mut timer = SamplingTimer::start();
        let start_ticks = self.clock.now_ticks();
        let target_frames = (duration_sec * 500.0).round() as usize;
        let mut prev_frame_ms = 0.0f64;

        let mut sum_read_us = 0.0f64;
        let mut max_read_us = 0.0f64;
        let mut sum_jitter_ms = 0.0f64;
        let mut max_jitter_ms = 0.0f64;
        let mut jitter_samples = 0usize;

        for frame_idx in 0..target_frames {
            let t_read_start = self.clock.now_ticks();
            let now_ms = self.clock.ticks_to_ms(t_read_start - start_ticks);

            if frame_idx > 0 {
                let dt_ms = now_ms - prev_frame_ms;
                let jitter = (dt_ms - 2.0).abs();
                sum_jitter_ms += jitter;
                if jitter > max_jitter_ms {
                    max_jitter_ms = jitter;
                }
                jitter_samples += 1;
            }
            prev_frame_ms = now_ms;

            if let Some(frame) = self.sample_single_frame(proc, reflector, raw_input, now_ms) {
                self.ring_buffer.push(frame);
            }

            let t_read_end = self.clock.now_ticks();
            let read_us = self.clock.ticks_to_us(t_read_end - t_read_start);
            sum_read_us += read_us;
            if read_us > max_read_us {
                max_read_us = read_us;
            }

            timer.wait_next();
        }

        let total_ms = self.clock.ticks_to_ms(self.clock.now_ticks() - start_ticks);
        let n = self.ring_buffer.len().max(1);
        SamplerTelemetryStats {
            frames_captured: self.ring_buffer.len(),
            duration_ms: total_ms,
            avg_tick_read_us: sum_read_us / (n as f64),
            max_tick_read_us: max_read_us,
            avg_interval_jitter_ms: if jitter_samples > 0 {
                sum_jitter_ms / (jitter_samples as f64)
            } else {
                0.0
            },
            max_interval_jitter_ms: max_jitter_ms,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampling_deadline_compensates_work_and_wake_latency() {
        let start = Instant::now();
        let mut deadline = start;
        let us = Duration::from_micros;
        assert_eq!(next_sample_wait(&mut deadline, start + us(48)), us(1952));
        assert_eq!(next_sample_wait(&mut deadline, start + us(2148)), us(1852));
        assert_eq!(deadline, start + us(4000));
    }

    #[test]
    fn sampling_deadline_resets_after_stalls_without_catch_up() {
        for elapsed in [4000, 4001, 50_000] {
            let mut deadline = Instant::now();
            let now = deadline + Duration::from_micros(elapsed);
            assert_eq!(next_sample_wait(&mut deadline, now), Duration::from_millis(2));
            assert_eq!(deadline, now + Duration::from_millis(2));
            let next = deadline + Duration::from_micros(150);
            assert_eq!(next_sample_wait(&mut deadline, next), Duration::from_micros(1850));
        }
    }

    #[test]
    fn sampling_deadline_always_sleeps_even_when_work_overruns() {
        for elapsed in [1950, 2000, 2100, 3999] {
            let mut deadline = Instant::now();
            let now = deadline + Duration::from_micros(elapsed);
            assert_eq!(next_sample_wait(&mut deadline, now), Duration::from_micros(100));
            assert_eq!(
                next_sample_wait(&mut deadline, now + Duration::from_micros(100)),
                Duration::from_millis(2)
            );
        }
    }

    #[test]
    fn sampling_timer_reports_fallback_separately_from_timeout() {
        let mut timer = SamplingTimer {
            handle: 0,
            deadline: Instant::now(),
        };
        assert_eq!(timer.wait_next(), SamplingWait::SleepFallback);
    }

    /// 验证开局轻量探测仅在「没有任何存活靶标」时启用：
    /// - 有存活靶标（正常对局）一律不探测，避免对局中额外读取；
    /// - 无存活靶标时首次采样立即探测，之后受 50ms 周期约束。
    #[test]
    fn test_startup_probe_only_without_registered_bots() {
        assert!(
            !startup_probe_due(false, None),
            "存在存活靶标时不得执行开局探测"
        );
        assert!(
            !startup_probe_due(false, Some(10_000.0)),
            "存在存活靶标时即使久未探测也不得执行"
        );
        assert!(
            startup_probe_due(true, None),
            "无存活靶标时首次采样应立即探测"
        );
        assert!(
            !startup_probe_due(true, Some(STARTUP_PROBE_INTERVAL_MS * 0.5)),
            "距上次探测不足 50ms 时应跳过，避免每帧都探测"
        );
        assert!(
            startup_probe_due(true, Some(STARTUP_PROBE_INTERVAL_MS)),
            "距上次探测达到 50ms 周期应再次探测"
        );
    }

    /// 验证重扫周期契约：开局（快扫窗口内 / 武器未挂载但已有存活靶标）为 50ms，
    /// 正常对局与纯菜单稳态维持 500ms，确保读取负载与功耗不整体升高。
    #[test]
    fn test_rescan_interval_prefers_fast_scan_on_startup() {
        // 纯菜单：无 Bot、无武器、无快扫窗口 => 500ms
        assert_eq!(
            resolve_rescan_interval_ms(false, 0, false),
            REGULAR_ACTOR_SCAN_INTERVAL_MS
        );
        // 正常对局：有 Bot、武器已挂载、无快扫窗口 => 500ms
        assert_eq!(
            resolve_rescan_interval_ms(true, 0x1234, false),
            REGULAR_ACTOR_SCAN_INTERVAL_MS
        );
        // 开局：Bot 已挂载但武器未就绪 => 50ms 快扫
        assert_eq!(
            resolve_rescan_interval_ms(true, 0, false),
            STARTUP_FAST_SCAN_INTERVAL_MS
        );
        // 开局：处于快扫窗口（武器或 Pawn 刚跃变） => 50ms 快扫
        assert_eq!(
            resolve_rescan_interval_ms(false, 0x1234, true),
            STARTUP_FAST_SCAN_INTERVAL_MS
        );
        // 快扫窗口内即使已有存活 Bot 与武器，仍维持 50ms（直至窗口关闭）
        assert_eq!(
            resolve_rescan_interval_ms(true, 0x1234, true),
            STARTUP_FAST_SCAN_INTERVAL_MS
        );
    }

    /// 验证武器跃变判定：0 -> 非0（挂载）与非0 -> 非0（新回合重建实例）视为开局信号，
    /// 保持同一句柄与卸载（-> 0）均不视为开局信号。
    #[test]
    fn test_weapon_mount_transition_detection() {
        assert!(is_weapon_mount_transition(0, 0xAABB), "武器刚挂载应视为跃变");
        assert!(
            is_weapon_mount_transition(0xAABB, 0xCCDD),
            "快速重开时武器实例重建（指针变化）应视为跃变"
        );
        assert!(
            !is_weapon_mount_transition(0xAABB, 0xAABB),
            "同一武器句柄不应视为跃变"
        );
        assert!(
            !is_weapon_mount_transition(0xAABB, 0),
            "武器卸载（-> 0）不应视为开局跃变"
        );
        assert!(
            !is_weapon_mount_transition(0, 0),
            "持续无武器不应视为跃变"
        );
    }

    /// 验证碰撞体形态到冻结契约的映射：真实 `CubeBody` 必须转为 BOX，未知网格只按尺寸兜底为
    /// Sphere / Capsule，绝不冒充 Box。
    #[test]
    fn test_collider_shape_to_contract_kind() {
        assert_eq!(
            ColliderShapeKind::Sphere.to_contract_u8(100.0, 100.0),
            crate::types::replay_collider_kind::SPHERE
        );
        assert_eq!(
            ColliderShapeKind::Box.to_contract_u8(100.0, 100.0),
            crate::types::replay_collider_kind::BOX
        );
        assert_eq!(
            ColliderShapeKind::Capsule.to_contract_u8(50.0, 180.0),
            crate::types::replay_collider_kind::CAPSULE
        );
        assert_eq!(
            ColliderShapeKind::MeshOrUnknown.to_contract_u8(50.0, 50.0),
            crate::types::replay_collider_kind::SPHERE
        );
        assert_eq!(
            ColliderShapeKind::MeshOrUnknown.to_contract_u8(50.0, 150.0),
            crate::types::replay_collider_kind::CAPSULE
        );
    }

    /// 胶囊体必须以 CharBB 总半高为准；只有 H<R 的异常数据才回退到「躯干网格 + 半径」。
    #[test]
    fn test_capsule_char_bb_height_not_overwritten_by_trunk_mesh() {
        // SmoothBot：总半高 291.5、半径 105、躯干网格 186.5 → 必须保留 291.5
        assert!((resolve_capsule_half_height(105.0, 291.5, Some(186.5)) - 291.5).abs() < 1e-4);
        // Air Pure：半径 85、总半高 100、躯干网格仅 15 → 必须保留 100
        assert!((resolve_capsule_half_height(85.0, 100.0, Some(15.0)) - 100.0).abs() < 1e-4);
        // 异常旧数据 H<R 且无网格：回退 2R，至少不再被当成球
        assert!((resolve_capsule_half_height(85.0, 15.0, None) - 170.0).abs() < 1e-4);
        // 异常旧数据 H<R 有躯干网格：使用 R + 网格躯干半高
        assert!((resolve_capsule_half_height(85.0, 15.0, Some(15.0)) - 100.0).abs() < 1e-4);
    }

    #[test]
    fn test_startup_window_bounds_are_sane() {
        assert_eq!(STARTUP_FAST_SCAN_MAX_WINDOW_MS, 3000.0);
        const {
            assert!(
                STARTUP_FAST_SCAN_MAX_WINDOW_MS >= REGULAR_ACTOR_SCAN_INTERVAL_MS,
                "快扫窗口必须覆盖至少一个常规重扫周期"
            );
            assert!(
                STARTUP_FAST_SCAN_INTERVAL_MS < REGULAR_ACTOR_SCAN_INTERVAL_MS,
                "快扫周期必须严格短于常规周期"
            );
        }
    }

    #[test]
    fn test_non_target_helper_bot_filter_excludes_launchers_and_keeps_real_targets() {
        // Launcher* (0.1cm, InvinciblePlayer=true) 与 Repel* (0.01cm, InvinciblePlayer=true) 必须过滤
        assert!(is_non_target_helper_bot(true, 0.1));
        assert!(is_non_target_helper_bot(true, 0.01));
        // 即使半径正常但对玩家完全无敌的辅助体也必须过滤
        assert!(is_non_target_helper_bot(true, 26.0));
        // < 0.5cm 的极小辅助碰撞体即使未设无敌标志也应过滤
        assert!(is_non_target_helper_bot(false, 0.1));

        // 真实靶标（从 0.5cm 微球到 50cm 大球）必须保留
        assert!(!is_non_target_helper_bot(false, 0.5));
        assert!(!is_non_target_helper_bot(false, 4.0));
        assert!(!is_non_target_helper_bot(false, 26.0));
        assert!(!is_non_target_helper_bot(false, 50.0));

        // 未初始化 (0.0) 或非有限数值不得误杀
        assert!(!is_non_target_helper_bot(false, 0.0));
        assert!(!is_non_target_helper_bot(false, f32::NAN));
    }

    #[test]
    fn legacy_frame_defaults_keep_valid_counters_and_unknown_weapon() {
        let frame = WorldFrameSnapshot::default();
        assert!(frame.weapon_counter_valid);
        assert_eq!(frame.weapon_counter_quality, CounterReadQuality::LiveRead);
        assert_eq!(frame.weapon_actor_id, 0);
        let mut json = serde_json::to_value(frame).unwrap();
        let fields = json.as_object_mut().unwrap();
        fields.remove("weapon_counter_valid");
        fields.remove("weapon_counter_quality");
        fields.remove("weapon_actor_id");
        let legacy: WorldFrameSnapshot = serde_json::from_value(json).unwrap();
        assert!(legacy.weapon_counter_valid);
        assert_eq!(legacy.effective_counter_quality(), CounterReadQuality::LiveRead);
        assert_eq!(legacy.weapon_actor_id, 0);
    }

    #[test]
    fn last_target_loss_starts_one_bounded_window() {
        let mut scan = StartupScanState::default();
        scan.observe_targets(10, true);
        scan.observe_targets(20, false);
        scan.observe_targets(30, false);
        assert_eq!(scan.window_start_ticks, Some(20));
        scan.observe_targets(40, true);
        assert_eq!(scan.window_start_ticks, None);
    }

    #[test]
    fn new_weapon_discards_held_counters_and_timer() {
        let mut actor = 42;
        let mut held = Some((100, 80, 5.0));
        let mut since = Some(10);
        bind_weapon_counter_cache(42, &mut actor, &mut held, &mut since);
        assert!(held.is_some());
        bind_weapon_counter_cache(43, &mut actor, &mut held, &mut since);
        assert_eq!((actor, held, since), (43, None, None));
    }

    #[test]
    fn test_weapon_counter_fallback_holds_brief_glitches_and_expires_after_250ms() {
        let clock = QpcClock::new();
        let mut last_valid = None;
        let mut miss_since = None;

        // 先建立有效基线
        let t0 = clock.now_ticks();
        let c0 = resolve_fallback_weapon_counters(
            &clock,
            t0,
            true,
            Some((42, 35, 3500.0)),
            &mut last_valid,
            &mut miss_since,
        );
        assert_eq!(c0, (42, 35, 3500.0, CounterReadQuality::LiveRead));

        // 局中瞬时读取失败（0ms / 50ms < 250ms）：应保持 42 不归零并标记 HeldFallback
        let t1 = t0 + ((clock.freq as f64 * 0.05) as i64);
        let c1 = resolve_fallback_weapon_counters(
            &clock,
            t1,
            true,
            None,
            &mut last_valid,
            &mut miss_since,
        );
        assert_eq!(c1, (42, 35, 3500.0, CounterReadQuality::HeldFallback));
        assert!(miss_since.is_some());

        // 超过 250ms（300ms）：应清空兜底并返回 (0, 0, 0.0, Invalid)
        let t2 = t1 + ((clock.freq as f64 * 0.30) as i64);
        let c2 = resolve_fallback_weapon_counters(
            &clock,
            t2,
            true,
            None,
            &mut last_valid,
            &mut miss_since,
        );
        assert_eq!(c2, (0, 0, 0.0, CounterReadQuality::Invalid));
        assert!(last_valid.is_none());

        // 无存活靶标时即使刚失读也立即归零，不拖尾到下一局
        let _ = resolve_fallback_weapon_counters(
            &clock,
            t2,
            true,
            Some((10, 8, 800.0)),
            &mut last_valid,
            &mut miss_since,
        );
        let c3 = resolve_fallback_weapon_counters(
            &clock,
            t2 + 10,
            false,
            None,
            &mut last_valid,
            &mut miss_since,
        );
        assert_eq!(c3, (0, 0, 0.0, CounterReadQuality::Invalid));
        assert!(last_valid.is_none());
    }
}
