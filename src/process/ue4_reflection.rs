use crate::process::attach::ProcessHandle;
use crate::process::scanner::{read_pe_fingerprint, GlobalAddresses, PeBuildFingerprint};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

// 标准 UE4.26 64 位反射内部结构偏移（已通过二进制反汇编与实机验证）
pub const UOBJECT_CLASS_OFFSET: u64 = 0x10;
pub const UOBJECT_NAME_OFFSET: u64 = 0x18;
pub const UOBJECT_OUTER_OFFSET: u64 = 0x20;
pub const USTRUCT_SUPER_OFFSET: u64 = 0x40;
pub const USTRUCT_CHILD_PROPERTIES_OFFSET: u64 = 0x50;
pub const USTRUCT_PROPERTIES_SIZE_OFFSET: u64 = 0x58;

pub const FFIELD_CLASS_OFFSET: u64 = 0x08;
pub const FFIELD_NEXT_OFFSET: u64 = 0x20;
pub const FFIELD_NAME_OFFSET: u64 = 0x28;
pub const FPROPERTY_ELEMENT_SIZE_OFFSET: u64 = 0x3C;
pub const FPROPERTY_OFFSET_INTERNAL: u64 = 0x4C;

/// 反射出的单个 UE4 属性字段元数据
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PropertyInfo {
    pub name: String,
    pub field_class: String,
    pub offset: u32,
    pub element_size: u32,
}

/// 缓存至 `offsets_cache.json` 的核心偏移注册表
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OffsetRegistry {
    /// 远端可执行文件 PE `TimeDateStamp`（旧缓存反序列化默认为 0，触发一次重反射升级）
    #[serde(default)]
    pub pe_timestamp: u32,
    /// 远端可执行文件 PE `SizeOfImage`（旧缓存反序列化默认为 0）
    #[serde(default)]
    pub pe_image_size: u32,
    // UWorld
    pub uworld_persistent_level: u32,
    pub uworld_owning_game_instance: u32,
    pub uworld_game_state: u32,
    // ULevel（标准 UE4.26 中 Actors 为非 UPROPERTY 原生成员，若反射出 Level.Actors 则动态覆盖，否则回落默认 0x98）
    #[serde(default = "default_ulevel_actors_offset")]
    pub ulevel_actors_offset: u32,
    // UGameInstance
    pub game_instance_local_players: u32,
    // ULocalPlayer
    pub local_player_player_controller: u32,
    // APlayerController
    pub pc_player_camera_manager: u32,
    pub pc_acknowledged_pawn: u32,
    pub pc_control_rotation: u32,
    // APlayerCameraManager
    pub pcm_camera_cache_private: u32,
    pub pcm_pov_location: u32,
    pub pcm_pov_rotation: u32,
    pub pcm_pov_fov: u32,
    // AActor & USceneComponent
    pub actor_root_component: u32,
    pub actor_custom_time_dilation: u32,
    pub scene_relative_location: u32,
    #[serde(default = "default_scene_relative_scale_3d")]
    pub scene_relative_scale_3d: u32,
    pub scene_component_velocity: u32,
    // UShapeComponent 派生碰撞体几何参数
    pub capsule_half_height: u32,
    pub capsule_radius: u32,
    pub sphere_radius: u32,
    #[serde(default = "default_box_extent")]
    pub box_extent: u32,
    // 动态类属性映射表：ClassName -> (PropertyName -> Offset)
    pub class_properties: BTreeMap<String, BTreeMap<String, u32>>,
}

fn default_ulevel_actors_offset() -> u32 {
    0x98
}

fn default_scene_relative_scale_3d() -> u32 {
    0x134
}

fn default_box_extent() -> u32 {
    0x460
}

/// 当反射出的 `Level` 类暴露了 `Actors` 属性且偏移有效（`> 0`）时，动态覆盖 `reg.ulevel_actors_offset`；
/// 标准 UE4.26 中 `ULevel::Actors` 并非 `UPROPERTY`，未暴露时保留默认 `0x98` 安全兜底，不做猜测。
fn apply_level_class_offsets(reg: &mut OffsetRegistry, map: &BTreeMap<String, u32>) {
    if let Some(&o) = map.get("Actors") {
        if o > 0 {
            reg.ulevel_actors_offset = o;
        }
    }
}

impl OffsetRegistry {
    /// 校验缓存中的 PE 构建指纹是否与当前挂载的远端进程一致。
    pub fn matches_fingerprint(&self, fp: PeBuildFingerprint) -> bool {
        fp.is_valid() && self.pe_timestamp == fp.timestamp && self.pe_image_size == fp.image_size
    }

    /// 校验核心 UE4 偏移与 KovaaK's 关键业务类是否完整命中（防止游戏刚启动 Splash 阶段或大更新后把残缺偏移当作成功）。
    pub fn validate_critical_offsets(&self) -> Result<(), Vec<&'static str>> {
        let mut missing = Vec::new();

        if self.uworld_owning_game_instance == 0 || self.uworld_game_state == 0 {
            missing.push("World(OwningGameInstance/GameState)");
        }
        if self.pc_player_camera_manager == 0 || self.pc_acknowledged_pawn == 0 {
            missing.push("PlayerController(PlayerCameraManager/AcknowledgedPawn)");
        }
        if self.pcm_camera_cache_private == 0 || self.pcm_pov_location == 0 {
            missing.push("PlayerCameraManager(CameraCachePrivate/POV)");
        }
        if self.actor_root_component == 0 || self.scene_relative_location == 0 {
            missing.push("Actor/SceneComponent(RootComponent/RelativeLocation)");
        }

        let has_prop = |classes: &[&str], prop: &str| -> bool {
            classes.iter().any(|&cls| {
                self.class_properties
                    .get(cls)
                    .and_then(|m| m.get(prop))
                    .copied()
                    .unwrap_or(0)
                    > 0
            })
        };

        if !has_prop(&["MetaCharacter", "FPSCharacter_C"], "Health")
            || !has_prop(&["MetaCharacter", "FPSCharacter_C"], "mCharacterProfileNative")
        {
            missing.push("MetaCharacter/FPSCharacter_C(Health, mCharacterProfileNative)");
        }
        if !has_prop(&["MetaGameState", "KovGameState_C"], "Characters") {
            missing.push("MetaGameState/KovGameState_C(Characters)");
        }
        if !has_prop(&["WeaponHandler", "BP_WeaponHandler_C"], "NativeWeapons") {
            missing.push("WeaponHandler(NativeWeapons)");
        }
        if !has_prop(&["WeaponParentActor"], "ShotsFiredThisSession")
            || !has_prop(&["WeaponParentActor"], "ShotsHitThisSession")
        {
            missing.push("WeaponParentActor(ShotsFiredThisSession, ShotsHitThisSession)");
        }

        if missing.is_empty() {
            Ok(())
        } else {
            Err(missing)
        }
    }
}

/// 统一加载或实时重建 `OffsetRegistry`（主程序与 `dump-inspector` 共用，杜绝逻辑分叉）。
///
/// - 仅当磁盘缓存存在、PE 构建指纹匹配且关键类完整性校验通过时才复用缓存；
/// - 否则执行实时反射，校验通过后自动覆写缓存（写盘失败仅返回非致命 warning，不阻塞采集）。
pub fn load_or_rebuild_offset_registry(
    proc: &ProcessHandle,
    reflector: &mut Ue4Reflector,
    cache_path: &Path,
    force_rebuild: bool,
) -> Result<(OffsetRegistry, bool, Option<String>), String> {
    let live_fp = read_pe_fingerprint(proc).unwrap_or_default();

    if !force_rebuild && cache_path.exists() {
        if let Some(cached) = fs::read_to_string(cache_path)
            .ok()
            .and_then(|s| serde_json::from_str::<OffsetRegistry>(&s).ok())
        {
            if cached.matches_fingerprint(live_fp) && cached.validate_critical_offsets().is_ok() {
                return Ok((cached, false, None));
            }
        }
    }

    let mut fresh = reflector.build_offset_registry(proc)?;
    fresh.pe_timestamp = live_fp.timestamp;
    fresh.pe_image_size = live_fp.image_size;

    let write_warn = match serde_json::to_string_pretty(&fresh) {
        Ok(json) => fs::write(cache_path, json).err().map(|e| {
            format!(
                "offsets_cache.json 写盘失败（{}），本次会话使用内存偏移继续运行",
                e
            )
        }),
        Err(e) => Some(format!("offsets_cache.json 序列化失败：{}", e)),
    };

    Ok((fresh, true, write_warn))
}

pub struct Ue4Reflector {
    pub globals: GlobalAddresses,
    fname_cache: HashMap<u32, String>,
    block_ptrs: Vec<u64>,
}

impl Ue4Reflector {
    pub fn new(globals: GlobalAddresses) -> Self {
        Self {
            globals,
            fname_cache: HashMap::with_capacity(4096),
            block_ptrs: Vec::new(),
        }
    }

    fn refresh_fname_blocks(&mut self, proc: &ProcessHandle) {
        // FNamePool 布局：+0x00 Lock(8), +0x08 CurrentBlock(u32), +0x0C CurrentByteCursor(u32), +0x10 Blocks[8192]
        let current_block: u32 = proc.read_val(self.globals.gnames_addr + 0x08).unwrap_or(0);
        let num_blocks = ((current_block as usize) + 1).min(8192);
        if self.block_ptrs.len() < num_blocks {
            self.block_ptrs.resize(num_blocks, 0);
            let bytes_len = num_blocks * 8;
            // SAFETY: `block_ptrs` 拥有 `num_blocks` 个已初始化 `u64`，字节长度精确为 `num_blocks * 8`，`u8` 对齐为 1；切片仅在本次读取内使用。
            let buf_ptr = unsafe {
                std::slice::from_raw_parts_mut(
                    self.block_ptrs.as_mut_ptr() as *mut u8,
                    bytes_len,
                )
            };
            let _ = proc.read_bytes(self.globals.gnames_addr + 0x10, buf_ptr);
        }
    }

    pub fn resolve_fname(
        &mut self,
        proc: &ProcessHandle,
        comparison_index: u32,
        number: u32,
    ) -> String {
        let base_str = if let Some(cached) = self.fname_cache.get(&comparison_index) {
            cached.clone()
        } else {
            let block = (comparison_index >> 16) as usize;
            let offset = ((comparison_index & 0xFFFF) as u64) * 2;
            if block >= self.block_ptrs.len() || self.block_ptrs[block] == 0 {
                self.refresh_fname_blocks(proc);
            }
            let block_ptr = self.block_ptrs.get(block).copied().unwrap_or(0);
            if block_ptr == 0 {
                return format!("FName_{}", comparison_index);
            }
            let entry_addr = block_ptr + offset;
            let header: u16 = match proc.read_val(entry_addr) {
                Some(h) => h,
                None => return format!("FName_{}", comparison_index),
            };
            let len = (header >> 6) as usize;
            let is_wide = (header & 1) != 0;
            if len == 0 || len > 1024 {
                return String::new();
            }
            let s = if !is_wide {
                let mut buf = vec![0u8; len];
                if proc.read_bytes(entry_addr + 2, &mut buf) {
                    String::from_utf8_lossy(&buf).into_owned()
                } else {
                    String::new()
                }
            } else {
                let mut buf = vec![0u16; len];
                // SAFETY: `buf` 拥有 `len` 个已初始化 `u16`，字节长度精确为 `len * 2`，`u8` 对齐为 1；切片仅在本次读取内使用。
                let byte_slice = unsafe {
                    std::slice::from_raw_parts_mut(buf.as_mut_ptr() as *mut u8, len * 2)
                };
                if proc.read_bytes(entry_addr + 2, byte_slice) {
                    String::from_utf16_lossy(&buf)
                } else {
                    String::new()
                }
            };
            self.fname_cache.insert(comparison_index, s.clone());
            s
        };

        if number > 0 {
            format!("{}_{}", base_str, number - 1)
        } else {
            base_str
        }
    }

    pub fn get_object_name(&mut self, proc: &ProcessHandle, obj_addr: u64) -> String {
        if obj_addr == 0 {
            return String::new();
        }
        let comp_idx: u32 = proc.read_val(obj_addr + UOBJECT_NAME_OFFSET).unwrap_or(0);
        let num: u32 = proc
            .read_val(obj_addr + UOBJECT_NAME_OFFSET + 4)
            .unwrap_or(0);
        self.resolve_fname(proc, comp_idx, num)
    }

    pub fn get_class_name(&mut self, proc: &ProcessHandle, obj_addr: u64) -> String {
        if obj_addr == 0 {
            return String::new();
        }
        let class_ptr: u64 = proc.read_val(obj_addr + UOBJECT_CLASS_OFFSET).unwrap_or(0);
        self.get_object_name(proc, class_ptr)
    }

    /// 沿 `UStruct` 继承链（`SuperStruct` 位于 +0x40）遍历并收集全部 `FField` 属性（`ChildProperties` 位于 +0x50）
    pub fn collect_struct_properties(
        &mut self,
        proc: &ProcessHandle,
        mut ustruct_addr: u64,
    ) -> Vec<PropertyInfo> {
        let mut props = Vec::new();
        let mut depth = 0;

        while ustruct_addr != 0 && depth < 24 {
            let mut ffield_addr: u64 = proc
                .read_val(ustruct_addr + USTRUCT_CHILD_PROPERTIES_OFFSET)
                .unwrap_or(0);
            let mut field_count = 0;

            while ffield_addr != 0 && field_count < 512 {
                let name_idx: u32 = proc.read_val(ffield_addr + FFIELD_NAME_OFFSET).unwrap_or(0);
                let name_num: u32 = proc
                    .read_val(ffield_addr + FFIELD_NAME_OFFSET + 4)
                    .unwrap_or(0);
                let prop_name = self.resolve_fname(proc, name_idx, name_num);

                let ffield_class_ptr: u64 =
                    proc.read_val(ffield_addr + FFIELD_CLASS_OFFSET).unwrap_or(0);
                let field_class = if ffield_class_ptr != 0 {
                    let fc_idx: u32 = proc.read_val(ffield_class_ptr).unwrap_or(0);
                    self.resolve_fname(proc, fc_idx, 0)
                } else {
                    String::new()
                };

                let offset: i32 = proc
                    .read_val(ffield_addr + FPROPERTY_OFFSET_INTERNAL)
                    .unwrap_or(-1);
                let elem_size: i32 = proc
                    .read_val(ffield_addr + FPROPERTY_ELEMENT_SIZE_OFFSET)
                    .unwrap_or(0);

                if !prop_name.is_empty() && (0..0x20000).contains(&offset) {
                    props.push(PropertyInfo {
                        name: prop_name,
                        field_class,
                        offset: offset as u32,
                        element_size: elem_size.max(0) as u32,
                    });
                }

                ffield_addr = proc.read_val(ffield_addr + FFIELD_NEXT_OFFSET).unwrap_or(0);
                field_count += 1;
            }

            ustruct_addr = proc
                .read_val(ustruct_addr + USTRUCT_SUPER_OFFSET)
                .unwrap_or(0);
            depth += 1;
        }
        props
    }

    /// 返回给定 `UClass` / `UStruct` 的继承链名称列表（如 `["FPSCharacter_C", "MetaCharacter", "Character", "Pawn", "Actor", "Object"]`）
    pub fn get_struct_hierarchy(
        &mut self,
        proc: &ProcessHandle,
        mut ustruct_addr: u64,
    ) -> Vec<String> {
        let mut chain = Vec::new();
        let mut depth = 0;
        while ustruct_addr != 0 && depth < 24 {
            let name = self.get_object_name(proc, ustruct_addr);
            if name.is_empty() {
                break;
            }
            chain.push(name);
            ustruct_addr = proc
                .read_val(ustruct_addr + USTRUCT_SUPER_OFFSET)
                .unwrap_or(0);
            depth += 1;
        }
        chain
    }

    /// 返回给定 `UObject` 实例所属 `UClass` 的完整继承链名称列表
    pub fn get_object_class_hierarchy(
        &mut self,
        proc: &ProcessHandle,
        obj_addr: u64,
    ) -> Vec<String> {
        if obj_addr == 0 {
            return Vec::new();
        }
        let class_ptr: u64 = proc.read_val(obj_addr + UOBJECT_CLASS_OFFSET).unwrap_or(0);
        self.get_struct_hierarchy(proc, class_ptr)
    }

    /// 遍历 `GUObjectArray` 解析 UE4 核心类与 KovaaK's 业务类属性偏移，构建 `OffsetRegistry`
    pub fn build_offset_registry(&mut self, proc: &ProcessHandle) -> Result<OffsetRegistry, String> {
        let objects_ptr: u64 = proc
            .read_val(self.globals.guobject_objects_addr)
            .ok_or("Failed to read GUObjectArray.ObjObjects.Objects")?;
        let num_elements: i32 = proc
            .read_val(self.globals.guobject_objects_addr + 0x14)
            .unwrap_or(0);

        if objects_ptr == 0 || !(1..=16_777_216).contains(&num_elements) {
            return Err("GUObjectArray is empty or not yet initialized".to_string());
        }

        // 标准 UE4.26 默认偏移兜底（将在下方被动态反射出的真实值覆盖；CameraCachePrivate 置 0 以强制要求真实反射命中）
        let mut reg = OffsetRegistry {
            pe_timestamp: 0,
            pe_image_size: 0,
            uworld_persistent_level: 0x30,
            uworld_owning_game_instance: 0x180,
            uworld_game_state: 0x120,
            ulevel_actors_offset: default_ulevel_actors_offset(),
            game_instance_local_players: 0x38,
            local_player_player_controller: 0x30,
            pc_player_camera_manager: 0x2B8,
            pc_acknowledged_pawn: 0x2A0,
            pc_control_rotation: 0x288,
            pcm_camera_cache_private: 0,
            pcm_pov_location: 0,
            pcm_pov_rotation: 0,
            pcm_pov_fov: 0,
            actor_root_component: 0x130,
            actor_custom_time_dilation: 0x98,
            scene_relative_location: 0x11C,
            scene_relative_scale_3d: 0x134,
            scene_component_velocity: 0x140,
            capsule_half_height: 0x460,
            capsule_radius: 0x464,
            sphere_radius: 0x460,
            box_extent: 0x460,
            class_properties: BTreeMap::new(),
        };

        let num_chunks = (num_elements as usize).div_ceil(65536);
        let mut chunk_ptrs = vec![0u64; num_chunks.min(256)];
        // SAFETY: `chunk_ptrs` 拥有已初始化 `u64`，字节长度精确为 `chunk_ptrs.len() * 8`，`u8` 对齐为 1；切片仅在本次读取内使用。
        let chunk_bytes = unsafe {
            std::slice::from_raw_parts_mut(
                chunk_ptrs.as_mut_ptr() as *mut u8,
                chunk_ptrs.len() * 8,
            )
        };
        let _ = proc.read_bytes(objects_ptr, chunk_bytes);

        let target_classes = [
            "World",
            "Level",
            "GameInstance",
            "LocalPlayer",
            "PlayerController",
            "PlayerCameraManager",
            "Actor",
            "Pawn",
            "Character",
            "SceneComponent",
            "PrimitiveComponent",
            "ShapeComponent",
            "CapsuleComponent",
            "SphereComponent",
            "BoxComponent",
            "StaticMeshComponent",
            "SkeletalMeshComponent",
            "CameraCacheEntry",
            "MinimalViewInfo",
        ];

        let mut camera_cache_offset: Option<u32> = None;
        let mut pov_in_cache_offset: u32 = 0x10;
        let mut loc_in_pov: u32 = 0x00;
        let mut rot_in_pov: u32 = 0x0C;
        let mut fov_in_pov: u32 = 0x18;

        // 分块批量读取 FUObjectItem（每块 65536 * 24 字节 = 1.5MB）
        let mut chunk_buf = vec![0u8; 65536 * 24];
        for (chunk_idx, &chunk_ptr) in chunk_ptrs.iter().enumerate() {
            if chunk_ptr == 0 {
                continue;
            }
            let items_in_chunk = ((num_elements as usize) - chunk_idx * 65536).min(65536);
            let read_len = items_in_chunk * 24;
            if !proc.read_bytes(chunk_ptr, &mut chunk_buf[..read_len]) {
                continue;
            }

            for i in 0..items_in_chunk {
                let obj_addr =
                    u64::from_le_bytes(chunk_buf[i * 24..i * 24 + 8].try_into().unwrap());
                if obj_addr == 0 {
                    continue;
                }
                let class_name = self.get_class_name(proc, obj_addr);
                if class_name != "Class"
                    && class_name != "ScriptStruct"
                    && class_name != "BlueprintGeneratedClass"
                {
                    continue;
                }
                let obj_name = self.get_object_name(proc, obj_addr);
                let is_target = target_classes.contains(&obj_name.as_str())
                    || obj_name.contains("Meta")
                    || obj_name.contains("KovaaK")
                    || obj_name.contains("FPS")
                    || obj_name.contains("Bot")
                    || obj_name.contains("Target")
                    || obj_name.contains("Character")
                    || obj_name.contains("Player")
                    || obj_name.contains("Weapon")
                    || obj_name.contains("Challenge")
                    || obj_name.contains("GameState")
                    || obj_name.contains("BoundingBox")
                    || obj_name.contains("Hitbox")
                    || obj_name.contains("Sphere")
                    || obj_name.contains("Box")
                    || obj_name.contains("Capsule")
                    || obj_name.contains("Cylinder");

                if !is_target {
                    continue;
                }

                let props = self.collect_struct_properties(proc, obj_addr);
                let mut map = BTreeMap::new();
                for p in &props {
                    map.entry(p.name.clone()).or_insert(p.offset);
                }

                match obj_name.as_str() {
                    "World" => {
                        if let Some(&o) = map.get("PersistentLevel") {
                            reg.uworld_persistent_level = o;
                        }
                        if let Some(&o) = map.get("OwningGameInstance") {
                            reg.uworld_owning_game_instance = o;
                        }
                        if let Some(&o) = map.get("GameState") {
                            reg.uworld_game_state = o;
                        }
                    }
                    "Level" => {
                        apply_level_class_offsets(&mut reg, &map);
                    }
                    "GameInstance" => {
                        if let Some(&o) = map.get("LocalPlayers") {
                            reg.game_instance_local_players = o;
                        }
                    }
                    "LocalPlayer" => {
                        if let Some(&o) = map.get("PlayerController") {
                            reg.local_player_player_controller = o;
                        }
                    }
                    "PlayerController" => {
                        if let Some(&o) = map.get("PlayerCameraManager") {
                            reg.pc_player_camera_manager = o;
                        }
                        if let Some(&o) = map.get("AcknowledgedPawn") {
                            reg.pc_acknowledged_pawn = o;
                        }
                        if let Some(&o) = map.get("ControlRotation") {
                            reg.pc_control_rotation = o;
                        }
                    }
                    "PlayerCameraManager" => {
                        if let Some(&o) = map.get("CameraCachePrivate") {
                            camera_cache_offset = Some(o);
                        } else if let Some(&o) = map.get("CameraCache") {
                            camera_cache_offset = Some(o);
                        }
                    }
                    "CameraCacheEntry" => {
                        if let Some(&o) = map.get("POV") {
                            pov_in_cache_offset = o;
                        }
                    }
                    "MinimalViewInfo" => {
                        if let Some(&o) = map.get("Location") {
                            loc_in_pov = o;
                        }
                        if let Some(&o) = map.get("Rotation") {
                            rot_in_pov = o;
                        }
                        if let Some(&o) = map.get("FOV") {
                            fov_in_pov = o;
                        }
                    }
                    "Actor" => {
                        if let Some(&o) = map.get("RootComponent") {
                            reg.actor_root_component = o;
                        }
                        if let Some(&o) = map.get("CustomTimeDilation") {
                            reg.actor_custom_time_dilation = o;
                        }
                    }
                    "SceneComponent" => {
                        if let Some(&o) = map.get("RelativeLocation") {
                            reg.scene_relative_location = o;
                        }
                        if let Some(&o) = map.get("RelativeScale3D") {
                            reg.scene_relative_scale_3d = o;
                        }
                        if let Some(&o) = map.get("ComponentVelocity") {
                            reg.scene_component_velocity = o;
                        }
                    }
                    "CapsuleComponent" => {
                        if let Some(&o) = map.get("CapsuleHalfHeight") {
                            reg.capsule_half_height = o;
                        }
                        if let Some(&o) = map.get("CapsuleRadius") {
                            reg.capsule_radius = o;
                        }
                    }
                    "SphereComponent" => {
                        if let Some(&o) = map.get("SphereRadius") {
                            reg.sphere_radius = o;
                        }
                    }
                    "BoxComponent" => {
                        if let Some(&o) = map.get("BoxExtent") {
                            reg.box_extent = o;
                        }
                    }
                    _ => {}
                }

                reg.class_properties.insert(obj_name, map);
            }
        }

        if let Some(cc) = camera_cache_offset {
            reg.pcm_camera_cache_private = cc;
            let pov_base = cc + pov_in_cache_offset;
            reg.pcm_pov_location = pov_base + loc_in_pov;
            reg.pcm_pov_rotation = pov_base + rot_in_pov;
            reg.pcm_pov_fov = pov_base + fov_in_pov;
        }

        if let Err(missing) = reg.validate_critical_offsets() {
            return Err(format!(
                "Incomplete UE4 reflection (missing: {})",
                missing.join(", ")
            ));
        }

        let live_fp = read_pe_fingerprint(proc).unwrap_or_default();
        reg.pe_timestamp = live_fp.timestamp;
        reg.pe_image_size = live_fp.image_size;

        Ok(reg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_complete_registry() -> OffsetRegistry {
        let mut reg = OffsetRegistry {
            pe_timestamp: 0x6700_1234,
            pe_image_size: 0x0580_0000,
            uworld_persistent_level: 0x30,
            uworld_owning_game_instance: 0x180,
            uworld_game_state: 0x120,
            ulevel_actors_offset: 0x98,
            pc_player_camera_manager: 0x2B8,
            pc_acknowledged_pawn: 0x2A0,
            pcm_camera_cache_private: 0x1AE0,
            pcm_pov_location: 0x1AF0,
            actor_root_component: 0x130,
            scene_relative_location: 0x11C,
            ..Default::default()
        };
        reg.class_properties.insert(
            "FPSCharacter_C".to_string(),
            BTreeMap::from([
                ("Health".to_string(), 0xE58),
                ("mCharacterProfileNative".to_string(), 0x610),
            ]),
        );
        reg.class_properties.insert(
            "KovGameState_C".to_string(),
            BTreeMap::from([("Characters".to_string(), 0x2F0)]),
        );
        reg.class_properties.insert(
            "BP_WeaponHandler_C".to_string(),
            BTreeMap::from([("NativeWeapons".to_string(), 0x288)]),
        );
        reg.class_properties.insert(
            "WeaponParentActor".to_string(),
            BTreeMap::from([
                ("ShotsFiredThisSession".to_string(), 0x290),
                ("ShotsHitThisSession".to_string(), 0x288),
            ]),
        );
        reg
    }

    #[test]
    fn cache_json_sorts_both_class_and_property_names() {
        let mut reg = sample_complete_registry();
        reg.class_properties = BTreeMap::from([
            ("Zulu".into(), BTreeMap::from([("z".into(), 2), ("a".into(), 1)])),
            ("Alpha".into(), BTreeMap::new()),
        ]);
        let encoded = serde_json::to_string(&reg).unwrap();
        assert!(encoded.contains(r#""class_properties":{"Alpha":{},"Zulu":{"a":1,"z":2}}"#));
        let decoded: OffsetRegistry = serde_json::from_str(&encoded).unwrap();
        assert_eq!(serde_json::to_string(&decoded).unwrap(), encoded);
    }

    #[test]
    fn test_offset_registry_legacy_json_compat_and_validation() {
        // 旧版缓存无 pe_timestamp / pe_image_size / ulevel_actors_offset，必须能反序列化且默认 ulevel_actors_offset = 0x98
        let legacy_json = r#"{"uworld_persistent_level":48,"uworld_owning_game_instance":384,"uworld_game_state":288,"game_instance_local_players":56,"local_player_player_controller":48,"pc_player_camera_manager":696,"pc_acknowledged_pawn":672,"pc_control_rotation":648,"pcm_camera_cache_private":6880,"pcm_pov_location":6896,"pcm_pov_rotation":6908,"pcm_pov_fov":6920,"actor_root_component":304,"actor_custom_time_dilation":152,"scene_relative_location":284,"scene_component_velocity":320,"capsule_half_height":1120,"capsule_radius":1124,"sphere_radius":1120,"class_properties":{}}"#;
        let legacy: OffsetRegistry = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(legacy.pe_timestamp, 0);
        assert_eq!(legacy.pe_image_size, 0);
        assert_eq!(legacy.ulevel_actors_offset, 0x98);
        assert!(legacy.validate_critical_offsets().is_err());

        let reg = sample_complete_registry();
        assert!(reg.validate_critical_offsets().is_ok());
        assert!(reg.matches_fingerprint(PeBuildFingerprint {
            timestamp: 0x6700_1234,
            image_size: 0x0580_0000,
        }));
        assert!(!reg.matches_fingerprint(PeBuildFingerprint {
            timestamp: 0x6700_9999,
            image_size: 0x0580_0000,
        }));
    }

    #[test]
    fn test_apply_level_class_offsets() {
        let mut reg = OffsetRegistry {
            ulevel_actors_offset: default_ulevel_actors_offset(),
            ..Default::default()
        };
        assert_eq!(reg.ulevel_actors_offset, 0x98);

        // 缺少 Actors 或值为 0 时，必须保留默认 0x98
        apply_level_class_offsets(&mut reg, &BTreeMap::from([("OwningWorld".to_string(), 0xB8)]));
        assert_eq!(reg.ulevel_actors_offset, 0x98);
        apply_level_class_offsets(&mut reg, &BTreeMap::from([("Actors".to_string(), 0)]));
        assert_eq!(reg.ulevel_actors_offset, 0x98);

        // 反射到有效 Actors 偏移时，应动态覆盖
        apply_level_class_offsets(&mut reg, &BTreeMap::from([("Actors".to_string(), 0xA0)]));
        assert_eq!(reg.ulevel_actors_offset, 0xA0);
    }
}