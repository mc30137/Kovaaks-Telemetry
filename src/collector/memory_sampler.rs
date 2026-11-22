use crate::collector::raw_input::RawInputAccumulator;
use crate::collector::ring_buffer::{FrameRingBuffer, DEFAULT_RING_CAPACITY};
use crate::process::attach::ProcessHandle;
use crate::process::scanner::GlobalAddresses;
use crate::process::ue4_reflection::{OffsetRegistry, Ue4Reflector};
use crate::types::{BotSnapshot, WorldFrameSnapshot, MAX_TRACKED_BOTS};
use std::collections::HashSet;
use std::ptr::null;
use std::sync::Arc;
use windows_sys::Win32::Foundation::CloseHandle;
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

#[derive(Debug, Clone, Copy, Default)]
pub struct SamplerTelemetryStats {
    pub frames_captured: usize,
    pub duration_ms: f64,
    pub avg_tick_read_us: f64,
    pub max_tick_read_us: f64,
    pub avg_interval_jitter_ms: f64,
    pub max_interval_jitter_ms: f64,
}

pub struct QpcClock {
    freq: i64,
}

impl QpcClock {
    pub fn new() -> Self {
        let mut freq: i64 = 1;
        unsafe { QueryPerformanceFrequency(&mut freq) };
        Self {
            freq: freq.max(1),
        }
    }

    #[inline]
    pub fn now_ticks(&self) -> i64 {
        let mut ticks: i64 = 0;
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

#[derive(Debug, Clone, Copy, Default)]
struct CachedBotHandle {
    actor_addr: u64,
    root_comp_addr: u64,
    radius: f32,
    half_height: f32,
    health: f32,
    max_health: f32,
}

#[derive(Debug, Clone, Copy, Default)]
struct CachedPlayerHandles {
    uworld: u64,
    pcm: u64,
    weapon_actor: u64,
}

pub struct MemorySampler {
    pub globals: GlobalAddresses,
    pub registry: OffsetRegistry,
    pub ring_buffer: FrameRingBuffer,
    pub clock: QpcClock,
    cached_player: CachedPlayerHandles,
    cached_bots: Vec<CachedBotHandle>,
    non_bot_actors_cache: HashSet<u64>,
    last_actor_scan_ticks: Option<i64>,
    tick_counter: usize,
    // Reflected KovaaK's specific offsets
    pub gamestate_characters_off: u32,
    pub pawn_weapon_handler_off: u32,
    pub pawn_cached_weapons_off: u32,
    pub pawn_damage_done_off: u32,
    pub pawn_health_off: u32,
    pub pawn_max_health_off: u32,
    pub pawn_last_vel_off: u32,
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
            non_bot_actors_cache: HashSet::with_capacity(4096),
            last_actor_scan_ticks: None,
            tick_counter: 0,
            gamestate_characters_off: 0x02F0,
            pawn_weapon_handler_off: 0x05B8,
            pawn_cached_weapons_off: 0x0940,
            pawn_damage_done_off: 0x0A20,
            pawn_health_off: 0x0E58,
            pawn_max_health_off: 0x0610 + 0x18,
            pawn_last_vel_off: 0x0C10,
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
                        self.pawn_max_health_off = o + 0x18;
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
            let cur_idx: i32 = proc
                .read_val(wh + self.wh_current_weapon_num_off as u64)
                .unwrap_or(0);
            if nw_data != 0 && nw_count > 0 {
                let idx = if (0..nw_count).contains(&cur_idx) {
                    cur_idx as u64
                } else {
                    0
                };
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

    /// Refresh player & bot handles every 500ms (with negative-caching for static level actors so re-scans take `< 20 μs`).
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
            self.cached_bots.clear();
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
        let weapon_actor = self.resolve_weapon_actor(proc, player_pawn);

        self.cached_player = CachedPlayerHandles {
            uworld,
            pcm,
            weapon_actor,
        };

        let mut candidate_actors = Vec::with_capacity(MAX_TRACKED_BOTS);

        // 1. Check MetaGameState::Characters first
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

        // 2. Fallback to ULevel::Actors with negative cache for static actors
        if candidate_actors.is_empty() {
            let level: u64 = proc
                .read_val(uworld + self.registry.uworld_persistent_level as u64)
                .unwrap_or(0);
            if level != 0 {
                let actors_data: u64 = proc.read_val(level + 0x98).unwrap_or(0);
                let actors_count: i32 = proc.read_val(level + 0xA0).unwrap_or(0);
                if actors_data != 0 && (1..=10000).contains(&actors_count) {
                    let count = (actors_count as usize).min(4096);
                    let mut ptrs = vec![0u64; count];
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
                            {
                                candidate_actors.push(act);
                                if candidate_actors.len() >= MAX_TRACKED_BOTS {
                                    break;
                                }
                            } else {
                                self.non_bot_actors_cache.insert(act);
                            }
                        }
                    }
                }
            }
        }

        if candidate_actors.is_empty() {
            self.non_bot_actors_cache.clear();
        }

        self.cached_bots.clear();
        for bot_addr in candidate_actors {
            let root_comp_addr: u64 = proc
                .read_val(bot_addr + self.registry.actor_root_component as u64)
                .unwrap_or(0);
            if root_comp_addr == 0 {
                continue;
            }
            let mut half_height: f32 = proc
                .read_val(root_comp_addr + self.registry.capsule_half_height as u64)
                .unwrap_or(35.0);
            let mut radius: f32 = proc
                .read_val(root_comp_addr + self.registry.capsule_radius as u64)
                .unwrap_or(35.0);
            if !(0.5..=500.0).contains(&radius) {
                radius = 35.0;
            }
            if !(0.5..=500.0).contains(&half_height) {
                half_height = radius;
            }
            let health: f32 = proc
                .read_val::<f32>(bot_addr + self.pawn_health_off as u64)
                .unwrap_or(1.0);
            if health <= 0.0 {
                continue;
            }
            let max_health: f32 = proc
                .read_val::<f32>(bot_addr + self.pawn_max_health_off as u64)
                .unwrap_or(1.0)
                .max(health);

            self.cached_bots.push(CachedBotHandle {
                actor_addr: bot_addr,
                root_comp_addr,
                radius,
                half_height,
                health,
                max_health,
            });
            if self.cached_bots.len() >= MAX_TRACKED_BOTS {
                break;
            }
        }

        true
    }

    /// Execute a single 500Hz snapshot tick (`< 20 μs` typical: only 2 + 2*N bulk `ReadProcessMemory` syscalls).
    #[inline]
    pub fn sample_single_frame(
        &mut self,
        proc: &ProcessHandle,
        reflector: &mut Ue4Reflector,
        raw_input: &RawInputAccumulator,
        timestamp_ms: f64,
    ) -> Option<WorldFrameSnapshot> {
        let now_ticks = self.clock.now_ticks();
        let should_rescan = match self.last_actor_scan_ticks {
            None => true,
            Some(prev) => self.clock.ticks_to_ms(now_ticks - prev) >= 500.0,
        };
        if should_rescan || self.cached_player.pcm == 0 {
            if !self.refresh_actor_handles(proc, reflector) {
                return None;
            }
            self.last_actor_scan_ticks = Some(now_ticks);
        }

        // 1. Single 28-byte ReadProcessMemory for Camera POV (Location + Rotation + FOV)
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

        // 2. Atomic RawInput consumption (< 10 ns)
        let (mouse_dx, mouse_dy, lmb_pressed) = raw_input.consume_frame_delta();

        // 3. Single 36-byte ReadProcessMemory for WeaponParentActor session stats
        let mut shots_fired_total = 0u32;
        let mut shots_hit_total = 0u32;
        let mut damage_total = 0.0f32;
        if self.cached_player.weapon_actor != 0 {
            let base_off = self
                .weap_shots_hit_session_off
                .min(self.weap_shots_fired_session_off);
            let mut wbuf = [0u8; 36];
            if proc.read_bytes(
                self.cached_player.weapon_actor + base_off as u64,
                &mut wbuf,
            ) {
                let hit_idx = (self.weap_shots_hit_session_off - base_off) as usize;
                let fired_idx = (self.weap_shots_fired_session_off - base_off) as usize;
                let dmg_idx = (self.weap_damage_session_off - base_off) as usize;
                shots_hit_total =
                    i32::from_le_bytes(wbuf[hit_idx..hit_idx + 4].try_into().unwrap()).max(0)
                        as u32;
                shots_fired_total =
                    i32::from_le_bytes(wbuf[fired_idx..fired_idx + 4].try_into().unwrap()).max(0)
                        as u32;
                if dmg_idx + 4 <= wbuf.len() {
                    damage_total =
                        f32::from_le_bytes(wbuf[dmg_idx..dmg_idx + 4].try_into().unwrap());
                }
            }
        }

        // 4. Bot snapshots: 1 bulk 48-byte read on RootComponent per Bot (plus 1 round-robin health read per tick)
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
            let check_idx = self.tick_counter % n_bots;
            let b_addr = self.cached_bots[check_idx].actor_addr;
            if let Some(hp) = proc.read_val::<f32>(b_addr + self.pawn_health_off as u64) {
                self.cached_bots[check_idx].health = hp;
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
                bots[active_bots_count] = BotSnapshot {
                    actor_id: bh.actor_addr,
                    pos,
                    vel,
                    radius: bh.radius,
                    half_height: bh.half_height,
                    health: bh.health,
                    max_health: bh.max_health.max(bh.health),
                };
                active_bots_count += 1;
            }
        }

        Some(WorldFrameSnapshot {
            timestamp_ms,
            cam_pos,
            cam_rot,
            cam_fov,
            mouse_dx,
            mouse_dy,
            lmb_pressed,
            shots_fired_total,
            shots_hit_total,
            damage_total,
            active_bots_count: active_bots_count as u8,
            bots,
        })
    }

    /// Run a timed 500Hz capture benchmark or active session for `duration_sec` using high-resolution waitable timer + QPC phase lock.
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

        let timer = unsafe {
            CreateWaitableTimerExW(
                null(),
                null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        };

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

            let next_target_ms = ((frame_idx + 1) as f64) * 2.0;
            loop {
                let cur_ms = self.clock.ticks_to_ms(self.clock.now_ticks() - start_ticks);
                let rem_ms = next_target_ms - cur_ms;
                if rem_ms <= 0.0 {
                    break;
                }
                if rem_ms > 0.45 && timer != 0 {
                    let wait_100ns = -(((rem_ms - 0.30) * 10_000.0) as i64);
                    if wait_100ns < 0 {
                        unsafe {
                            SetWaitableTimer(timer, &wait_100ns, 0, None, null(), 0);
                            WaitForSingleObject(timer, 2);
                        }
                    }
                } else {
                    std::hint::spin_loop();
                }
            }
        }

        if timer != 0 {
            unsafe { CloseHandle(timer) };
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
