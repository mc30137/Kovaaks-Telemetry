//! KovaaK's 本地灵敏度自动读取与 `cm/360°` 物理换算（`src/collector/sensitivity.rs`）。
//!
//! 仅记录与计算纯客观物理参数（`dpi`、`horizontal_sens`、`sens_scale`、`cm_per_360`），
//! 不产生任何主观评分或调参建议；供遥测会话元数据注入及桌面端设置联动使用。

use crate::collector::perf_watcher::detect_kovaaks_game_dir;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// 从 KovaaK's 本地 `weaponsettings.ini` 解析得到的灵敏度配置
#[derive(Debug, Clone, PartialEq)]
pub struct DetectedKovaaksSens {
    pub horizontal_sens: f32,
    pub sens_scale: String,
    pub source_path: PathBuf,
}

/// 将任意游戏/引擎灵敏度比例名称归一化为标准 key：
/// `"valorant"` / `"cs2"` / `"ow2"` / `"r6"` / `"cm360"`
pub fn normalize_sens_scale(raw: &str) -> &'static str {
    let s = raw.trim().to_ascii_lowercase();
    if s.contains("val") {
        "valorant"
    } else if s.contains("overwatch") || s == "ow" || s == "ow2" || s.contains("cod") {
        "ow2"
    } else if s.contains("rainbow") || s == "r6" || s.contains("siege") {
        "r6"
    } else if s.contains("cm") && s.contains("360") || s == "cm360" {
        "cm360"
    } else {
        "cs2"
    }
}

/// 灵敏度比例模板的界面可读名称
pub fn scale_display_name(scale: &str) -> &'static str {
    match normalize_sens_scale(scale) {
        "valorant" => "Valorant",
        "ow2" => "OW2 / COD",
        "r6" => "R6 Siege",
        "cm360" => "cm/360°",
        _ => "CS2 / Apex / Quake",
    }
}

/// 不同灵敏度比例在 `sens = 1.0` 时每个鼠标 count 对应的偏航角（度/count）。
/// `"cm360"` 直接代表物理 `cm/360°`，返回 `0.0`。
pub fn yaw_deg_per_count(scale: &str) -> f64 {
    match normalize_sens_scale(scale) {
        "valorant" => 0.07,
        "ow2" => 0.0066,
        "r6" => 0.00572957795,
        "cm360" => 0.0,
        _ => 0.022,
    }
}

/// 根据 DPI、灵敏度数值与比例模板换算 `cm/360°`（无效输入返回 `None`）。
pub fn compute_cm_per_360(dpi: u32, sens: f32, scale: &str) -> Option<f32> {
    if !sens.is_finite() || sens <= 0.0 {
        return None;
    }
    let norm = normalize_sens_scale(scale);
    if norm == "cm360" {
        return Some((sens * 100.0).round() / 100.0);
    }
    if dpi == 0 {
        return None;
    }
    let yaw = yaw_deg_per_count(norm);
    if yaw <= 0.0 {
        return None;
    }
    let cm = (360.0 * 2.54) / ((dpi as f64) * (sens as f64) * yaw);
    if cm.is_finite() && cm > 0.0 {
        Some(((cm * 100.0).round() / 100.0) as f32)
    } else {
        None
    }
}

/// 由目标 `cm/360°` 与 DPI 反算对应游戏内灵敏度（无效输入返回 `None`）。
pub fn sens_from_cm_per_360(dpi: u32, cm360: f32, scale: &str) -> Option<f32> {
    if !cm360.is_finite() || cm360 <= 0.0 {
        return None;
    }
    let norm = normalize_sens_scale(scale);
    if norm == "cm360" {
        return Some((cm360 * 100.0).round() / 100.0);
    }
    if dpi == 0 {
        return None;
    }
    let yaw = yaw_deg_per_count(norm);
    if yaw <= 0.0 {
        return None;
    }
    let sens = (360.0 * 2.54) / ((dpi as f64) * (cm360 as f64) * yaw);
    if sens.is_finite() && sens > 0.0 {
        Some(((sens * 10000.0).round() / 10000.0) as f32)
    } else {
        None
    }
}

/// 从 KovaaK's `weaponsettings.ini` 文本中解析 `(HorizontalSens, normalized_SensScale)`。
pub fn parse_weaponsettings_ini(content: &str) -> Option<(f32, String)> {
    let mut horizontal_sens: Option<f32> = None;
    let mut sens_scale: Option<String> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') || line.starts_with('[')
        {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim().trim_matches('"');
            if key.eq_ignore_ascii_case("HorizontalSens") {
                if let Ok(parsed) = val.parse::<f32>() {
                    if parsed.is_finite() && parsed > 0.0 && horizontal_sens.is_none() {
                        horizontal_sens = Some(parsed);
                    }
                }
            } else if key.eq_ignore_ascii_case("SensScale") && !val.is_empty() && sens_scale.is_none()
            {
                sens_scale = Some(normalize_sens_scale(val).to_string());
            }
        }
    }

    horizontal_sens.map(|s| {
        let scale = sens_scale.unwrap_or_else(|| "valorant".to_string());
        (s, scale)
    })
}

fn push_candidate_ini(candidates: &mut Vec<PathBuf>, p: PathBuf) {
    if !candidates.contains(&p) {
        candidates.push(p);
    }
}

/// 自动探测本机 KovaaK's `weaponsettings.ini`，按修改时间优先选取最新有效配置文件。
pub fn detect_kovaaks_sensitivity(game_dir: Option<&Path>) -> Option<DetectedKovaaksSens> {
    let mut candidates = Vec::new();

    if let Some(local_app) = std::env::var_os("LOCALAPPDATA") {
        push_candidate_ini(
            &mut candidates,
            PathBuf::from(local_app)
                .join("FPSAimTrainer")
                .join("Saved")
                .join("SaveGames")
                .join("weaponsettings.ini"),
        );
    }

    let resolved_game_dir = game_dir
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::from)
        .or_else(detect_kovaaks_game_dir);

    if let Some(gd) = resolved_game_dir {
        push_candidate_ini(
            &mut candidates,
            gd.join("Saved")
                .join("SaveGames")
                .join("weaponsettings.ini"),
        );
        push_candidate_ini(
            &mut candidates,
            gd.join("FPSAimTrainer")
                .join("Saved")
                .join("SaveGames")
                .join("weaponsettings.ini"),
        );
    }

    let mut ranked: Vec<(SystemTime, PathBuf)> = Vec::new();
    for path in candidates {
        if let Ok(meta) = fs::metadata(&path) {
            if meta.is_file() {
                let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                ranked.push((mtime, path));
            }
        }
    }
    ranked.sort_by(|a, b| b.0.cmp(&a.0));

    for (_, path) in ranked {
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Some((horizontal_sens, sens_scale)) = parse_weaponsettings_ini(&raw) {
                return Some(DetectedKovaaksSens {
                    horizontal_sens,
                    sens_scale,
                    source_path: path,
                });
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_weaponsettings_ini_and_cm360() {
        let sample_ini = r#"
[Default]
MouseSensitivity=0.35
HorizontalSens=0.35
VerticalSens=0.35
SensScale=Valorant
"#;
        let parsed = parse_weaponsettings_ini(sample_ini).expect("应能解析 weaponsettings.ini");
        assert!((parsed.0 - 0.35).abs() < 1e-5);
        assert_eq!(parsed.1, "valorant");

        // Valorant 800 DPI * 0.35 * 0.07: 360*2.54 / (800*0.35*0.07) = 46.65 cm/360°
        let cm_val = compute_cm_per_360(800, 0.35, "valorant").expect("Valorant 换算应成功");
        assert!((cm_val - 46.65).abs() < 0.05, "实际值: {}", cm_val);
        let back_val = sens_from_cm_per_360(800, cm_val, "valorant").unwrap();
        assert!((back_val - 0.35).abs() < 0.002, "反算值: {}", back_val);

        // CS2 800 DPI * 1.1 * 0.022: 360*2.54 / (800*1.1*0.022) = 47.23 cm/360°
        let cm_cs2 = compute_cm_per_360(800, 1.1, "CS2 / Apex").expect("CS2 换算应成功");
        assert!((cm_cs2 - 47.23).abs() < 0.05, "实际值: {}", cm_cs2);
        let back_cs2 = sens_from_cm_per_360(800, cm_cs2, "cs2").unwrap();
        assert!((back_cs2 - 1.1).abs() < 0.005);

        // Overwatch 2 1600 DPI * 3.0 * 0.0066: 360*2.54 / (1600*3.0*0.0066) = 28.86 cm/360°
        let cm_ow = compute_cm_per_360(1600, 3.0, "Overwatch 2").expect("OW2 换算应成功");
        assert!((cm_ow - 28.86).abs() < 0.05, "实际值: {}", cm_ow);

        // 直接 cm/360° 模式保持原值往返
        assert_eq!(compute_cm_per_360(800, 38.5, "cm360"), Some(38.5));
        assert_eq!(sens_from_cm_per_360(800, 38.5, "cm360"), Some(38.5));
    }
}
