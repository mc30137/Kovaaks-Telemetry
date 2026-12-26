//! 回放使用的 KovaaK's 场景配色：读取游戏配置，将颜色转换为显示用 sRGB。

use super::push_candidate_dir;
use crate::collector::perf_watcher::detect_kovaaks_game_dir;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// 从 KovaaK's 本地 `PrimaryUserSettings.json` 或 `Palette.ini` 只读解析出的用户场景视觉配色。
///
/// 当用户未在 KovaaK's 中自定义某项颜色或配置文件缺失时，对应字段自动采用 KovaaK's 经典灰蓝瓷砖房默认色。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedKovaaksPalette {
    /// 墙体主色 `[R, G, B]`（默认 KovaaK's 经典灰石墙 `[58, 66, 82]`）
    pub wall_rgb: [u8; 3],
    /// 地板主色 `[R, G, B]`（默认 KovaaK's 暗灰地面 `[38, 43, 54]`）
    pub floor_rgb: [u8; 3],
    /// 天花板/天空背景色 `[R, G, B]`（默认 `[18, 22, 30]`）
    pub sky_rgb: [u8; 3],
    /// 网格线/砖缝色 `[R, G, B]`（默认 `[88, 100, 122]`）
    pub grid_rgb: [u8; 3],
    /// 靶体颜色（若检测到 `EnemyBodyColor` 则记录，供可选联动）
    pub target_rgb: Option<[u8; 3]>,
    /// 是否真的从本机 KovaaK's 配置文件中读到了用户颜色（`false` 表示使用 KovaaK's 官方默认色）
    pub from_game_config: bool,
    /// 命中的配置文件路径描述
    pub source_label: String,
}

impl Default for DetectedKovaaksPalette {
    fn default() -> Self {
        Self {
            wall_rgb: [58, 66, 82],
            floor_rgb: [38, 43, 54],
            sky_rgb: [18, 22, 30],
            grid_rgb: [88, 100, 122],
            target_rgb: None,
            from_game_config: false,
            source_label: "KovaaK's Default Theme".to_string(),
        }
    }
}

/// 将任意 JSON 值或 INI 字符串解析为 sRGB `[u8; 3]`。
///
/// 兼容格式：
/// 1. UE4 `FLinearColor` / `FVector` JSON 对象：`{"R": 0.25, "G": 0.30, "B": 0.35}` 或 `{"X": ..., "Y": ..., "Z": ...}`；
/// 2. 浮点或整数数组：`[0.25, 0.3, 0.35]` 或 `[64, 76, 89]`；
/// 3. UE4 INI 括号文本：`"(R=0.250000,G=0.300000,B=0.350000,A=1.000000)"`；
/// 4. 十六进制颜色串：`"#3A4252"` 或 `"3A4252"`。
pub fn parse_flexible_rgb(val: &serde_json::Value) -> Option<[u8; 3]> {
    let to_byte = |f: f64| -> u8 {
        if !f.is_finite() {
            return 0;
        }
        // 若三个分量都在 0.0..=1.0 之间，按比例映射到 0..=255
        f.round().clamp(0.0, 255.0) as u8
    };
    let norms_to_rgb = |r: f64, g: f64, b: f64| -> Option<[u8; 3]> {
        if !r.is_finite() || !g.is_finite() || !b.is_finite() {
            return None;
        }
        if r <= 1.001 && g <= 1.001 && b <= 1.001 && (r > 0.0 || g > 0.0 || b > 0.0) {
            // 仅当最大值 <= 1.0 时视为归一化浮点颜色
            Some([
                (r.clamp(0.0, 1.0) * 255.0).round() as u8,
                (g.clamp(0.0, 1.0) * 255.0).round() as u8,
                (b.clamp(0.0, 1.0) * 255.0).round() as u8,
            ])
        } else {
            Some([to_byte(r), to_byte(g), to_byte(b)])
        }
    };

    match val {
        serde_json::Value::Object(map) => {
            let get_num = |keys: &[&str]| -> Option<f64> {
                for k in keys {
                    if let Some(v) = map.get(*k).and_then(|v| v.as_f64()) {
                        return Some(v);
                    }
                }
                None
            };
            let r = get_num(&["R", "r", "X", "x"])?;
            let g = get_num(&["G", "g", "Y", "y"])?;
            let b = get_num(&["B", "b", "Z", "z"])?;
            norms_to_rgb(r, g, b)
        }
        serde_json::Value::Array(arr) if arr.len() >= 3 => {
            let r = arr[0].as_f64()?;
            let g = arr[1].as_f64()?;
            let b = arr[2].as_f64()?;
            norms_to_rgb(r, g, b)
        }
        serde_json::Value::String(s) => parse_color_text_str(s),
        _ => None,
    }
}

/// 解析数值型 RGB 文本（`(R=...,G=...,B=...)` 或 `"r,g,b"`），返回原始数值。
fn parse_numeric_rgb_text(raw: &str) -> Option<(f64, f64, f64)> {
    let s = raw.trim().trim_matches('"');
    if s.is_empty() {
        return None;
    }
    let inner = s.trim_start_matches('(').trim_end_matches(')');
    let mut r_opt: Option<f64> = None;
    let mut g_opt: Option<f64> = None;
    let mut b_opt: Option<f64> = None;
    let mut plain_nums: Vec<f64> = Vec::new();

    for part in inner.split([',', ';']) {
        let p = part.trim();
        if let Some((k, v)) = p.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            if let Ok(num) = v.trim().parse::<f64>() {
                match key.as_str() {
                    "r" | "x" => r_opt = Some(num),
                    "g" | "y" => g_opt = Some(num),
                    "b" | "z" => b_opt = Some(num),
                    _ => {}
                }
            }
        } else if let Ok(num) = p.parse::<f64>() {
            plain_nums.push(num);
        }
    }

    match (r_opt, g_opt, b_opt) {
        (Some(r), Some(g), Some(b)) => Some((r, g, b)),
        _ if plain_nums.len() >= 3 => Some((plain_nums[0], plain_nums[1], plain_nums[2])),
        _ => None,
    }
}

/// 从 INI / 文本字符串解析 RGB 颜色（支持 `(R=...,G=...,B=...)`、`"r,g,b"` 与 `"#RRGGBB"`）
pub fn parse_color_text_str(raw: &str) -> Option<[u8; 3]> {
    let s = raw.trim().trim_matches('"');
    if s.is_empty() {
        return None;
    }
    let hex = s.strip_prefix('#').unwrap_or(s);
    if (hex.len() == 6 || hex.len() == 8) && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        return Some([r, g, b]);
    }

    let (r, g, b) = parse_numeric_rgb_text(s)?;

    if r <= 1.001 && g <= 1.001 && b <= 1.001 && (r > 0.0 || g > 0.0 || b > 0.0) {
        Some([
            (r.clamp(0.0, 1.0) * 255.0).round() as u8,
            (g.clamp(0.0, 1.0) * 255.0).round() as u8,
            (b.clamp(0.0, 1.0) * 255.0).round() as u8,
        ])
    } else {
        Some([
            r.round().clamp(0.0, 255.0) as u8,
            g.round().clamp(0.0, 255.0) as u8,
            b.round().clamp(0.0, 255.0) as u8,
        ])
    }
}

#[inline]
fn linear_to_srgb_u8(c: f64) -> u8 {
    let lin = c.clamp(0.0, 1.0);
    let srgb = if lin <= 0.0031308 {
        12.92 * lin
    } else {
        1.055 * lin.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0).round().clamp(0.0, 255.0) as u8
}

/// 解析 UE4 `vectorSettings`（`FLinearColor` 0.0..=1.0 线性空间）并转为 sRGB `[u8; 3]`。
fn parse_linear_vector_rgb(val: &serde_json::Value) -> Option<[u8; 3]> {
    let convert_lin = |r: f64, g: f64, b: f64| -> Option<[u8; 3]> {
        if !r.is_finite() || !g.is_finite() || !b.is_finite() {
            return None;
        }
        if r <= 1.001 && g <= 1.001 && b <= 1.001 {
            Some([linear_to_srgb_u8(r), linear_to_srgb_u8(g), linear_to_srgb_u8(b)])
        } else {
            Some([
                r.round().clamp(0.0, 255.0) as u8,
                g.round().clamp(0.0, 255.0) as u8,
                b.round().clamp(0.0, 255.0) as u8,
            ])
        }
    };
    match val {
        serde_json::Value::Object(map) => {
            let get_num = |keys: &[&str]| -> Option<f64> {
                for k in keys {
                    if let Some(v) = map.get(*k).and_then(|v| v.as_f64()) {
                        return Some(v);
                    }
                }
                None
            };
            let r = get_num(&["R", "r", "X", "x"])?;
            let g = get_num(&["G", "g", "Y", "y"])?;
            let b = get_num(&["B", "b", "Z", "z"])?;
            convert_lin(r, g, b)
        }
        serde_json::Value::Array(arr) if arr.len() >= 3 => {
            convert_lin(arr[0].as_f64()?, arr[1].as_f64()?, arr[2].as_f64()?)
        }
        serde_json::Value::String(s) => {
            let trimmed = s.trim().trim_matches('"');
            let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
            let is_hex =
                (hex.len() == 6 || hex.len() == 8) && hex.chars().all(|c| c.is_ascii_hexdigit());
            if is_hex {
                // 显式 `#RRGGBB` 已是 sRGB，不再做线性→sRGB 转换
                parse_color_text_str(trimmed)
            } else {
                // 浮点向量字符串（如 "0.5,0.5,0.5"）与对象/数组格式同为 FLinearColor，统一走线性转换
                let (r, g, b) = parse_numeric_rgb_text(trimmed)?;
                convert_lin(r, g, b)
            }
        }
        _ => None,
    }
}

/// 取 UE4 设置键的最终字段名（剥离 `EVectorSettingId::` / `EColorSettingId::` 等前缀）。
fn setting_key_leaf(key: &str) -> &str {
    let last = key.rsplit("::").next().unwrap_or(key);
    last.rsplit('.').next().unwrap_or(last).trim()
}

/// 布尔开关键精确匹配（兼容 UE 习惯的 `b` 前缀），防止 `...OnLookAt` 等派生键误命中。
fn matches_bool_setting_key(key: &str, name: &str) -> bool {
    let leaf = setting_key_leaf(key).to_ascii_lowercase();
    let target = name.to_ascii_lowercase();
    leaf == target
        || leaf
            .strip_prefix('b')
            .map(|rest| rest == target)
            .unwrap_or(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaletteField {
    Wall,
    Floor,
    SkyExplicit,
    SkyFallback,
    Target,
}

/// 判断配色键语义；`SkyColor` 是显式天空色，`Ceiling/Horizon/Zenith` 只作回退，防止覆盖显式值。
fn classify_palette_key(key: &str) -> Option<PaletteField> {
    let leaf = setting_key_leaf(key).to_ascii_lowercase();
    if leaf.contains("wall")
        && !leaf.contains("rough")
        && !leaf.contains("metal")
        && !leaf.contains("scale")
    {
        Some(PaletteField::Wall)
    } else if leaf.contains("floor") && !leaf.contains("rough") && !leaf.contains("metal") {
        Some(PaletteField::Floor)
    } else if leaf == "skycolor" {
        Some(PaletteField::SkyExplicit)
    } else if (leaf.contains("ceiling") || leaf.contains("horizon") || leaf.contains("zenith"))
        && !leaf.contains("curve")
    {
        Some(PaletteField::SkyFallback)
    } else if leaf == "enemybodycolor" {
        Some(PaletteField::Target)
    } else {
        None
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct PaletteHits {
    wall: bool,
    floor: bool,
    sky: bool,
    target: bool,
}

impl PaletteHits {
    fn has_non_target(self) -> bool {
        self.wall || self.floor || self.sky
    }
}

/// 应用一条已识别语义的配色，返回是否命中有效字段。
fn apply_palette_field(
    field: PaletteField,
    rgb: [u8; 3],
    palette: &mut DetectedKovaaksPalette,
    sky_explicit: &mut Option<[u8; 3]>,
    sky_fallback: &mut Option<[u8; 3]>,
) -> PaletteHits {
    let mut hits = PaletteHits::default();
    match field {
        PaletteField::Wall => {
            palette.wall_rgb = rgb;
            // 自动由墙体颜色派生协调的砖缝网格色
            palette.grid_rgb = [
                rgb[0].saturating_add(26),
                rgb[1].saturating_add(28),
                rgb[2].saturating_add(34),
            ];
            hits.wall = true;
        }
        PaletteField::Floor => {
            palette.floor_rgb = rgb;
            hits.floor = true;
        }
        PaletteField::SkyExplicit => {
            *sky_explicit = Some(rgb);
            hits.sky = true;
        }
        PaletteField::SkyFallback => {
            if sky_fallback.is_none() {
                *sky_fallback = Some(rgb);
            }
            hits.sky = true;
        }
        PaletteField::Target => {
            palette.target_rgb = Some(rgb);
            hits.target = true;
        }
    }
    hits
}

/// 从 `PrimaryUserSettings.json` 文本解析用户 KovaaK's 场景配色
pub fn parse_primary_user_settings_palette(content: &str) -> Option<DetectedKovaaksPalette> {
    let val: serde_json::Value = serde_json::from_str(content).ok()?;
    let obj = val.as_object()?;
    let mut pal = DetectedKovaaksPalette::default();
    let mut hits = PaletteHits::default();
    let mut sky_explicit: Option<[u8; 3]> = None;
    let mut sky_fallback: Option<[u8; 3]> = None;

    let mut allow_enemy_body_override = true;
    for bool_sec in ["booleanSettings", "mBooleanSettings", "BooleanSettings"] {
        if let Some(sec) = obj.get(bool_sec).and_then(|v| v.as_object()) {
            for (k, v) in sec {
                // 精确匹配开关名：`OverrideEnemyBodyColorOnLookAt` 等派生键不得关闭靶色
                if matches_bool_setting_key(k, "overrideenemybodycolor") {
                    if let Some(b) = v.as_bool() {
                        allow_enemy_body_override = b;
                    }
                }
            }
        }
    }

    // 先读 vectorSettings（FLinearColor → sRGB），再读 colorSettings（显式 sRGB SkyColor 优先于 CeilingColor）
    for section_key in ["vectorSettings", "mVectorSettings", "VectorSettings"] {
        if let Some(sec) = obj.get(section_key).and_then(|v| v.as_object()) {
            for (k, v) in sec {
                if let Some(rgb) = parse_linear_vector_rgb(v) {
                    if let Some(field) = classify_palette_key(k) {
                        let one = apply_palette_field(
                            field,
                            rgb,
                            &mut pal,
                            &mut sky_explicit,
                            &mut sky_fallback,
                        );
                        hits.wall |= one.wall;
                        hits.floor |= one.floor;
                        hits.sky |= one.sky;
                        hits.target |= one.target;
                    }
                }
            }
        }
    }

    for section_key in [
        "colorSettings",
        "mColorSettings",
        "ColorSettings",
        "stringSettings",
    ] {
        if let Some(sec) = obj.get(section_key).and_then(|v| v.as_object()) {
            for (k, v) in sec {
                if let Some(rgb) = parse_flexible_rgb(v) {
                    if let Some(field) = classify_palette_key(k) {
                        let one = apply_palette_field(
                            field,
                            rgb,
                            &mut pal,
                            &mut sky_explicit,
                            &mut sky_fallback,
                        );
                        hits.wall |= one.wall;
                        hits.floor |= one.floor;
                        hits.sky |= one.sky;
                        hits.target |= one.target;
                    }
                }
            }
        }
    }

    // 天空色统一收口：显式 SkyColor 永远优先，Ceiling/Horizon/Zenith 仅作回退
    if let Some(sky) = sky_explicit.or(sky_fallback) {
        pal.sky_rgb = sky;
    }

    if !allow_enemy_body_override {
        pal.target_rgb = None;
        hits.target = false;
    }

    // 只命中「已禁用靶色」时视为空配置，返回 None 让探测继续回退 Palette.ini
    if hits.has_non_target() || hits.target {
        pal.from_game_config = true;
        pal.source_label = "PrimaryUserSettings.json".to_string();
        Some(pal)
    } else {
        None
    }
}

/// 从 `Palette.ini` / `GameUserSettings.ini` 文本解析用户 KovaaK's 场景配色
pub fn parse_palette_ini(content: &str) -> Option<DetectedKovaaksPalette> {
    let mut pal = DetectedKovaaksPalette::default();
    let mut hits = PaletteHits::default();
    let mut sky_explicit: Option<[u8; 3]> = None;
    let mut sky_fallback: Option<[u8; 3]> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with(';')
            || line.starts_with('#')
            || line.starts_with('[')
        {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if let Some(rgb) = parse_color_text_str(v) {
                if let Some(field) = classify_palette_key(k.trim()) {
                    let one = apply_palette_field(
                        field,
                        rgb,
                        &mut pal,
                        &mut sky_explicit,
                        &mut sky_fallback,
                    );
                    hits.wall |= one.wall;
                    hits.floor |= one.floor;
                    hits.sky |= one.sky;
                    hits.target |= one.target;
                }
            }
        }
    }

    if let Some(sky) = sky_explicit.or(sky_fallback) {
        pal.sky_rgb = sky;
    }

    if hits.has_non_target() || hits.target {
        pal.from_game_config = true;
        pal.source_label = "Palette.ini".to_string();
        Some(pal)
    } else {
        None
    }
}

/// 自动探测本机 KovaaK's 场景视觉颜色配置（只读）：
/// 依次检查 `Saved/SaveGames/PrimaryUserSettings.json`、`Palette.ini` 与 `Saved/Config/WindowsNoEditor/GameUserSettings.ini`；
/// 若未找到或用户未配置自定义颜色，则返回 KovaaK's 标准灰蓝瓷砖房默认配色。
pub fn detect_kovaaks_palette(game_dir: Option<&Path>) -> DetectedKovaaksPalette {
    let mut savegames_dirs = Vec::new();
    if let Some(local_app) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(local_app).join("FPSAimTrainer").join("Saved");
        push_candidate_dir(&mut savegames_dirs, base.join("SaveGames"));
        push_candidate_dir(&mut savegames_dirs, base.join("Config").join("WindowsNoEditor"));
    }
    let resolved_game_dir = game_dir
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::from)
        .or_else(detect_kovaaks_game_dir);
    if let Some(gd) = resolved_game_dir {
        push_candidate_dir(&mut savegames_dirs, gd.join("Saved").join("SaveGames"));
        push_candidate_dir(
            &mut savegames_dirs,
            gd.join("FPSAimTrainer").join("Saved").join("SaveGames"),
        );
        push_candidate_dir(
            &mut savegames_dirs,
            gd.join("Saved").join("Config").join("WindowsNoEditor"),
        );
    }

    for dir in &savegames_dirs {
        let json_path = dir.join("PrimaryUserSettings.json");
        if let Ok(raw) = fs::read_to_string(&json_path) {
            if let Some(mut pal) = parse_primary_user_settings_palette(&raw) {
                pal.source_label = json_path.display().to_string();
                return pal;
            }
        }
        for ini_name in ["Palette.ini", "visualsettings.ini", "GameUserSettings.ini"] {
            let ini_path = dir.join(ini_name);
            if let Ok(raw) = fs::read_to_string(&ini_path) {
                if let Some(mut pal) = parse_palette_ini(&raw) {
                    pal.source_label = ini_path.display().to_string();
                    return pal;
                }
            }
        }
    }

    DetectedKovaaksPalette::default()
}

#[cfg(test)]
mod palette_tests {
    use super::*;

    #[test]
    fn parse_palette_respects_enemy_body_over_lookat_and_converts_linear_srgb() {
        let json = r#"{
            "booleanSettings": {
                "EBooleanSettingId::OverrideEnemyBodyColor": true
            },
            "vectorSettings": {
                "EVectorSettingId::CeilingColor": { "x": 0.212231, "y": 0.212231, "z": 0.212231 },
                "EVectorSettingId::EnemyBodyColor": { "x": 0.029557, "y": 0.029557, "z": 0.029557 },
                "EVectorSettingId::EnemyBodyColorOnHit": { "x": 1, "y": 1, "z": 1 },
                "EVectorSettingId::EnemyBodyColorOnLookAt": { "x": 1, "y": 1, "z": 0 },
                "EVectorSettingId::FloorColor": { "x": 0.5, "y": 0.5, "z": 0.5 },
                "EVectorSettingId::WallColor": { "x": 0.5, "y": 0.5, "z": 0.5 }
            },
            "colorSettings": {
                "EColorSettingId::SkyColor": { "r": 112, "g": 146, "b": 190, "a": 255 }
            }
        }"#;
        let pal = parse_primary_user_settings_palette(json).expect("应成功解析 KovaaK's 配色");
        assert_eq!(pal.target_rgb, Some([48, 48, 48]));
        assert_eq!(pal.sky_rgb, [112, 146, 190]);
        assert_eq!(pal.wall_rgb, [188, 188, 188]);
        assert_eq!(pal.floor_rgb, [188, 188, 188]);
    }

    #[test]
    fn parse_palette_clears_target_rgb_when_override_disabled() {
        let json = r#"{
            "booleanSettings": {
                "EBooleanSettingId::OverrideEnemyBodyColor": false
            },
            "vectorSettings": {
                "EVectorSettingId::EnemyBodyColor": { "x": 0.8, "y": 0.1, "z": 0.1 },
                "EVectorSettingId::WallColor": { "x": 0.2, "y": 0.2, "z": 0.2 }
            }
        }"#;
        let pal = parse_primary_user_settings_palette(json).expect("应成功解析墙色并忽略靶体覆盖");
        assert_eq!(pal.target_rgb, None);
    }

    #[test]
    fn override_key_must_match_exactly_and_not_lookat_variant() {
        let json = r#"{
            "booleanSettings": {
                "EBooleanSettingId::OverrideEnemyBodyColor": true,
                "EBooleanSettingId::OverrideEnemyBodyColorOnLookAt": false
            },
            "vectorSettings": {
                "EVectorSettingId::EnemyBodyColor": { "x": 0.8, "y": 0.1, "z": 0.1 }
            }
        }"#;
        let pal = parse_primary_user_settings_palette(json).expect("命中靶体覆盖开关时应返回配色");
        assert_eq!(
            pal.target_rgb,
            Some([231, 89, 89]),
            "`OverrideEnemyBodyColorOnLookAt` 不得关闭 `OverrideEnemyBodyColor`"
        );
    }

    #[test]
    fn explicit_skycolor_beats_ceiling_color_across_sections() {
        let json = r#"{
            "vectorSettings": {
                "EVectorSettingId::SkyColor": { "x": 0.5, "y": 0.5, "z": 0.5 }
            },
            "colorSettings": {
                "EColorSettingId::CeilingColor": { "r": 10, "g": 20, "b": 30, "a": 255 }
            }
        }"#;
        let pal = parse_primary_user_settings_palette(json).expect("应解析显式天空色");
        assert_eq!(
            pal.sky_rgb,
            [188, 188, 188],
            "显式 SkyColor 必须优先于后读到的 CeilingColor"
        );
    }

    #[test]
    fn only_disabled_target_color_returns_none_for_palette_ini_fallback() {
        let json = r#"{
            "booleanSettings": {
                "EBooleanSettingId::OverrideEnemyBodyColor": false
            },
            "vectorSettings": {
                "EVectorSettingId::EnemyBodyColor": { "x": 0.8, "y": 0.1, "z": 0.1 }
            }
        }"#;
        assert!(
            parse_primary_user_settings_palette(json).is_none(),
            "禁用靶色后没有剩余有效字段时必须返回 None，不能返回空配置阻断 Palette.ini 回退"
        );
    }

    #[test]
    fn vector_float_string_is_linear_converted_while_hex_stays_srgb() {
        let json = r##"{
            "vectorSettings": {
                "EVectorSettingId::EnemyBodyColor": "0.029557,0.029557,0.029557",
                "EVectorSettingId::WallColor": "0.5; 0.5; 0.5",
                "EVectorSettingId::FloorColor": "#3A4252"
            }
        }"##;
        let pal = parse_primary_user_settings_palette(json).expect("应解析向量字符串配色");
        assert_eq!(
            pal.target_rgb,
            Some([48, 48, 48]),
            "浮点向量字符串必须与对象/数组格式一样走线性→sRGB"
        );
        assert_eq!(pal.wall_rgb, [188, 188, 188]);
        assert_eq!(
            pal.floor_rgb,
            [58, 66, 82],
            "显式 #RRGGBB 已是 sRGB，不得重复做线性转换"
        );
    }

    #[test]
    fn palette_ini_keeps_explicit_skycolor_when_ceiling_follows() {
        let ini = "[Colors]\nSkyColor=(R=0.2,G=0.4,B=0.6)\nCeilingColor=(R=1.0,G=0.0,B=0.0)\n";
        let pal = parse_palette_ini(ini).expect("应解析 Palette.ini");
        assert_eq!(
            pal.sky_rgb,
            [51, 102, 153],
            "Palette.ini 中显式 SkyColor 也必须优先于后续 CeilingColor"
        );
    }
}
