//! KovaaK's `.sce` 场景 `[Map Data]` 轻量只读解析（`src/collector/sce_map_loader.rs`）。
//!
//! `.sce` 的 `[Map Data]` 段是 Reflex 引擎（version 8）的 brush 列表：
//! 每个 `brush` 先给 8 个 `vertices` 世界坐标（UE4 cm），随后是 `faces` 索引。
//! 回放只需要静态轴对齐包围盒来做 3D 靶室背景，因此这里只取每个 brush 的顶点 AABB，
//! 忽略 faces / 材质 / 旋转体，解析成本与文件大小线性相关。
//!
//! 找不到场景文件或格式不认识时返回空 `Vec`，调用方回退到
//! [`crate::gui::replay_math::ReplaySequence::estimate_room_bounds`] 的自适应靶室。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::collector::perf_watcher::detect_kovaaks_game_dir;
use crate::types::ReplayMapBox;

/// 单个场景最多保留的 brush 数（防止极端地图把回放侧车/渲染拖垮）
const MAX_MAP_BOXES: usize = 1024;

/// 认为“薄板”的厚度上限（cm）：<= 32cm 的 Z 厚度按地板/天花板处理
const SLAB_THICKNESS_CM: f32 = 32.0;
/// 认为“薄墙”的厚度上限（cm）：水平任一轴 <= 64cm 且足够高按墙体处理
const WALL_THICKNESS_CM: f64 = 64.0;
/// 坐标绝对值上限（cm）：过滤天空盒/外部巨型 brush
const MAX_COORD_CM: f64 = 20_000.0;

fn cache() -> &'static Mutex<HashMap<String, Vec<ReplayMapBox>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Vec<ReplayMapBox>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 从本机 KovaaK's 安装目录按场景名查找 `.sce` 并解析 `[Map Data]` 静态几何块。
///
/// - `game_dir` 为 `None` 时自动调用 [`detect_kovaaks_game_dir`]；
/// - 结果按 `(game_dir, scenario_name)` 缓存，历史列表反复切换对局不会重复扫盘。
pub fn load_scenario_map_boxes(
    game_dir: Option<&Path>,
    scenario_name: &str,
) -> Vec<ReplayMapBox> {
    let scenario = scenario_name.trim();
    if scenario.is_empty() {
        return Vec::new();
    }
    let game_dir = match game_dir.map(Path::to_path_buf).or_else(detect_kovaaks_game_dir) {
        Some(p) => p,
        None => return Vec::new(),
    };
    let key = format!(
        "{}|{}",
        game_dir.to_string_lossy().to_lowercase(),
        scenario.to_lowercase()
    );
    if let Ok(guard) = cache().lock() {
        if let Some(hit) = guard.get(&key) {
            return hit.clone();
        }
    }

    let boxes = find_sce_file(&game_dir, scenario)
        .and_then(|path| std::fs::read_to_string(path).ok())
        .map(|text| parse_sce_map_boxes(&text))
        .unwrap_or_default();

    if let Ok(mut guard) = cache().lock() {
        guard.insert(key, boxes.clone());
    }
    boxes
}

/// 解析 `.sce` 文本中的 `[Map Data]` 段，返回 brush 的轴对齐包围盒。
///
/// 纯函数，便于无文件单测。无法识别 `[Map Data]` 时返回空。
pub fn parse_sce_map_boxes(text: &str) -> Vec<ReplayMapBox> {
    let mut in_map_data = false;
    let mut in_brush = false;
    let mut in_vertices = false;
    let mut verts: Vec<[f64; 3]> = Vec::new();
    let mut boxes: Vec<ReplayMapBox> = Vec::new();
    let mut seen: HashSet<([i32; 3], [i32; 3])> = HashSet::new();

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            if line.eq_ignore_ascii_case("[Map Data]") {
                in_map_data = true;
                continue;
            }
            if in_map_data {
                break; // 离开 Map Data 段，后续段落与几何无关
            }
            continue;
        }
        if !in_map_data || boxes.len() >= MAX_MAP_BOXES {
            continue;
        }

        if line.eq_ignore_ascii_case("brush") {
            in_brush = true;
            in_vertices = false;
            verts.clear();
            continue;
        }
        if !in_brush {
            continue;
        }
        if line.eq_ignore_ascii_case("vertices") {
            in_vertices = true;
            continue;
        }
        if line.eq_ignore_ascii_case("faces") {
            in_vertices = false;
            if let Some(b) = finalize_brush(&verts) {
                let key = (b.min_cm, b.max_cm);
                if seen.insert(key) {
                    boxes.push(b);
                }
            }
            verts.clear();
            in_brush = false;
            continue;
        }
        if in_vertices {
            if let Some(v) = parse_vec3(line) {
                verts.push(v);
            }
        }
    }

    // 文件在最后一个 brush 的 vertices 后直接结束（少见但允许）
    if in_map_data && in_brush {
        if let Some(b) = finalize_brush(&verts) {
            let key = (b.min_cm, b.max_cm);
            if seen.insert(key) {
                boxes.push(b);
            }
        }
    }
    boxes
}

fn parse_vec3(line: &str) -> Option<[f64; 3]> {
    let mut parts = line.split_whitespace();
    let x = parts.next()?.parse::<f64>().ok()?;
    let y = parts.next()?.parse::<f64>().ok()?;
    let z = parts.next()?.parse::<f64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    if !x.is_finite() || !y.is_finite() || !z.is_finite() {
        return None;
    }
    if x.abs() > MAX_COORD_CM || y.abs() > MAX_COORD_CM || z.abs() > MAX_COORD_CM {
        return None;
    }
    Some([x, y, z])
}

fn finalize_brush(verts: &[[f64; 3]]) -> Option<ReplayMapBox> {
    if verts.len() < 2 {
        return None;
    }
    let mut min = [f64::MAX; 3];
    let mut max = [f64::MIN; 3];
    for v in verts {
        for axis in 0..3 {
            min[axis] = min[axis].min(v[axis]);
            max[axis] = max[axis].max(v[axis]);
        }
    }
    let span = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
    // 退化面片（纯装饰线/单面）对房间包围盒没有贡献
    if span[0] < 1.0 && span[1] < 1.0 && span[2] < 1.0 {
        return None;
    }
    if span[0] > MAX_COORD_CM * 2.0 || span[1] > MAX_COORD_CM * 2.0 || span[2] > MAX_COORD_CM * 2.0 {
        return None;
    }
    let surface_kind = classify_surface(span, min[2], max[2]);
    Some(ReplayMapBox {
        min_cm: [
            min[0].round() as i32,
            min[1].round() as i32,
            min[2].round() as i32,
        ],
        max_cm: [
            max[0].round() as i32,
            max[1].round() as i32,
            max[2].round() as i32,
        ],
        surface_kind,
    })
}

fn classify_surface(span: [f64; 3], min_z: f64, _max_z: f64) -> u8 {
    // 0 = Wall, 1 = Floor, 2 = Ceiling, 3 = Obstacle
    if span[2] <= SLAB_THICKNESS_CM as f64 {
        return if min_z > 300.0 { 2 } else { 1 };
    }
    if span[0] <= WALL_THICKNESS_CM || span[1] <= WALL_THICKNESS_CM {
        return 0;
    }
    3
}

fn find_sce_file(game_dir: &Path, scenario_name: &str) -> Option<PathBuf> {
    let target = normalize_name(scenario_name);
    let mut roots: Vec<PathBuf> = vec![
        game_dir.join("Saved").join("SaveGames").join("Scenarios"),
        game_dir.join("Scenarios"),
    ];
    // Steam 创意工坊：<steamapps>/workshop/content/824270/<item_id>/*.sce
    if let Some(steamapps) = game_dir.parent().and_then(|p| p.parent()) {
        roots.push(steamapps.join("workshop").join("content").join("824270"));
    }

    let mut best: Option<PathBuf> = None;
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        if let Some(hit) = scan_dir_for_sce(&root, &target, 0, 2) {
            // 官方 Scenarios 目录优先于创意工坊；找到即返回
            if root.starts_with(game_dir) {
                return Some(hit);
            }
            if best.is_none() {
                best = Some(hit);
            }
        }
    }
    best
}

fn scan_dir_for_sce(dir: &Path, target: &str, depth: usize, max_depth: usize) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("sce")) {
                let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                if normalize_name(stem) == target {
                    return Some(path);
                }
            }
        } else if depth < max_depth && path.is_dir() {
            if let Some(hit) = scan_dir_for_sce(&path, target, depth + 1, max_depth) {
                return Some(hit);
            }
        }
    }
    None
}

fn normalize_name(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
[Header]
version 8
[Map Data]
reflex map version 8
global
	entity
		type WorldSpawn
	brush
		vertices
			-1024.000000 -1024.000000 1024.000000
			1024.000000 -1024.000000 1024.000000
			1024.000000 -1024.000000 -1024.000000
			-1024.000000 -1024.000000 -1024.000000
			-1024.000000 -1088.000000 1024.000000
			1024.000000 -1088.000000 1024.000000
			1024.000000 -1088.000000 -1024.000000
			-1024.000000 -1088.000000 -1024.000000
		faces
			0.000000 0.000000 1.000000 1.000000 0.000000 0 1 2 3 0x00000000
	brush
		vertices
			-200.000000 -200.000000 0.000000
			200.000000 -200.000000 0.000000
			200.000000 200.000000 0.000000
			-200.000000 200.000000 0.000000
			0.000000 0.000000 32.000000
		faces
			0.000000 0.000000 1.000000 1.000000 0.000000 0 1 2 3 0x00000000
[Next Section]
	brush
		vertices
			0 0 0
			10 10 10
"#;

    #[test]
    fn test_parse_sce_brushes_into_boxes() {
        let boxes = parse_sce_map_boxes(SAMPLE);
        assert_eq!(boxes.len(), 2, "只应解析 [Map Data] 内的两个 brush");
        assert_eq!(boxes[0].min_cm, [-1024, -1088, -1024]);
        assert_eq!(boxes[0].max_cm, [1024, -1024, 1024]);
        assert_eq!(boxes[0].surface_kind, 0, "64cm 厚、2m 高的竖板应识别为墙");
        assert_eq!(boxes[1].surface_kind, 1, "贴地薄板应识别为地板");
    }

    #[test]
    fn test_parse_sce_ignores_garbage_and_duplicates() {
        let text = "[Map Data]\nbrush\nvertices\n0 0 0\n10 0 0\n10 10 0\n0 10 0\nfaces\nbrush\nvertices\n0 0 0\n10 0 0\n10 10 0\n0 10 0\nfaces\n";
        let boxes = parse_sce_map_boxes(text);
        assert_eq!(boxes.len(), 1, "完全相同的 AABB 只保留一次");
        assert_eq!(parse_sce_map_boxes("no map data").len(), 0);
    }

    #[test]
    fn test_normalize_name_matches_spacing_variants() {
        assert_eq!(normalize_name("1wall 6targets small"), normalize_name("1Wall6TargetsSmall"));
    }
}
