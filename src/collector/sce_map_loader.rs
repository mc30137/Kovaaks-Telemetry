//! KovaaK's `.sce` 场景 `[Map Data]` 轻量只读解析（`src/collector/sce_map_loader.rs`）。
//!
//! 新版地图由 `json_map` 解析对象变换。旧版 `.sce` 的 `[Map Data]` 段是 Reflex 引擎（version 8）的 brush 列表：
//! 每个 `brush` 先给 8 个 `vertices` 坐标（**地图单位**，非最终 cm），随后是 `faces` 索引。
//! 回放只需要静态轴对齐包围盒来做 3D 靶室背景，因此这里只取每个 brush 的顶点 AABB，
//! 忽略 faces / 材质 / 旋转体，解析成本与文件大小线性相关。
//!
//! **单位换算**：`.sce` 头部的 `MapScale=` 是地图单位 → UE4 世界厘米的放大系数
//! （本机语料实测 `0.99–10.0`，如 `1wall 6targets small` 为 `4.0`）。
//! 实测校验：未缩放时真实相机 / 靶标坐标全部落在房间包围盒之外（`1wall 6targets small` 98/98 点在外），
//! 乘以 `MapScale` 后 98/98 点落在房间内，因此所有顶点必须乘以 `MapScale` 才能与遥测世界坐标对齐。
//!
//! 找不到场景文件、格式不认识或解析出空几何时，调用方必须通过 [`load_scenario_map`]
//! 取得**显式诊断状态**（[`ScenarioMapStatus`]），不得把降级静默当成「没有几何」。
//! 空 `boxes` 的调用方回退到
//! [`crate::gui::replay_math::ReplaySequence::estimate_room_bounds`] 的自适应靶室。

mod json_map;

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use crate::collector::perf_watcher::detect_kovaaks_game_dir;
use crate::types::ReplayMapBox;

/// 单个场景最多保留的 brush 数（防止极端地图把回放侧车/渲染拖垮）
const MAX_MAP_BOXES: usize = 1024;
// 限制单次读取（包括并发增长的文件）、内存解析及跨场景缓存。
const MAX_SCE_BYTES: usize = 16 * 1024 * 1024;
const MAX_CACHE_ENTRIES: usize = 256;

/// 认为“薄板”的厚度上限（cm）：<= 32cm 的 Z 厚度按地板/天花板处理
const SLAB_THICKNESS_CM: f32 = 32.0;
/// 认为“薄墙”的厚度上限（cm）：水平任一轴 <= 64cm 且足够高按墙体处理
const WALL_THICKNESS_CM: f64 = 64.0;
/// 坐标绝对值上限（cm）：过滤天空盒/外部巨型 brush
const MAX_COORD_CM: f64 = 20_000.0;
/// `MapScale` 合法区间：本机语料实测 `0.99–10.0`，越界或非有限值一律回退 `1.0`
const MIN_MAP_SCALE: f64 = 0.05;
const MAX_MAP_SCALE: f64 = 100.0;
/// KovaaK's 创意工坊 AppID
const WORKSHOP_APP_ID: &str = "824270";
/// 向上查找创意工坊根目录时最多回溯的祖先层数（防止异常路径遍历整盘）
const MAX_WORKSHOP_ANCESTOR_DEPTH: usize = 8;

/// `[Map Data]` 段的格式分类
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MapDataFormat<'a> {
    /// 旧版 `brush` / `vertices` / `faces` 文本结构（当前解析器支持）
    LegacyBrush,
    /// 新版 JSON 结构（`materialSets` / `objects[]`）
    JsonObjects(&'a str),
    /// 文件中没有 `[Map Data]` 段
    Missing,
}

/// 场景几何解析状态：用于把「解析成功」与各类降级原因显式区分，避免静默降级。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScenarioMapStatus {
    /// 成功解析出至少一个包围盒
    Parsed,
    /// JSON 版本、结构或对象不受支持，无法获得可用的背景几何
    UnsupportedFormat,
    /// 找到场景文件且格式受支持，但解析出 0 个包围盒
    Empty,
    /// 未找到场景文件或文件不可读
    NotFound,
}

/// 单次扫盘 + 统一缓存的场景几何加载结果（几何 + 显式诊断状态）。
///
/// 生产链路（`src/gui/app.rs` → [`crate::gui::replay_math::ReplaySequence`]）必须同时消费
/// `boxes` 与 `status`：几何为空时 `status` 给出降级原因，**禁止**把空 `Vec` 静默当成「没有几何」。
#[derive(Debug, Clone, PartialEq)]
pub struct ScenarioMapLoad {
    /// 解析出的静态几何块（世界 cm）；为空时回放侧回退自适应靶室
    pub boxes: Vec<ReplayMapBox>,
    /// 显式诊断状态
    pub status: ScenarioMapStatus,
}

impl ScenarioMapLoad {
    fn not_found() -> Self {
        Self {
            boxes: Vec::new(),
            status: ScenarioMapStatus::NotFound,
        }
    }
}

fn cache() -> &'static Mutex<HashMap<String, ScenarioMapLoad>> {
    static CACHE: OnceLock<Mutex<HashMap<String, ScenarioMapLoad>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 生产入口：从本机 KovaaK's 安装目录按场景名查找 `.sce`，**一次扫盘**同时产出几何与诊断状态。
///
/// - `game_dir` 为 `None` 时自动调用 [`detect_kovaaks_game_dir`]；
/// - 结果按 `(game_dir, scenario_name)` 缓存，历史列表反复切换对局不会重复扫盘 / 读盘 / 解析；
/// - `boxes` 为空时 `status` 必须被调用方消费（`UnsupportedFormat` / `Empty` / `NotFound`），
///   不得静默当成「没有几何」。
pub fn load_scenario_map(game_dir: Option<&Path>, scenario_name: &str) -> ScenarioMapLoad {
    if !is_valid_scenario_name(scenario_name) {
        return ScenarioMapLoad::not_found();
    }
    let scenario = scenario_name.trim_start();
    let game_dir = match game_dir
        .map(Path::to_path_buf)
        .or_else(detect_kovaaks_game_dir)
    {
        Some(p) => p,
        None => return ScenarioMapLoad::not_found(),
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

    let load = match find_sce_file(&game_dir, scenario).and_then(|path| read_sce_text(&path)) {
        None => ScenarioMapLoad::not_found(),
        Some(text) => parse_scenario_map(&text),
    };

    if let Ok(mut guard) = cache().lock() {
        if guard.len() >= MAX_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(key, load.clone());
    }
    load
}

/// 从本机 KovaaK's 安装目录按场景名查找 `.sce` 并解析 `[Map Data]` 静态几何块。
///
/// [`load_scenario_map`] 的薄包装，仅保留几何；需要区分降级原因时必须改用 [`load_scenario_map`]
/// 或 [`probe_scenario_map_status`]。
pub fn load_scenario_map_boxes(game_dir: Option<&Path>, scenario_name: &str) -> Vec<ReplayMapBox> {
    load_scenario_map(game_dir, scenario_name).boxes
}

/// 探测场景几何的解析状态，用于把降级原因显式暴露给调用方。
///
/// 与 [`load_scenario_map`] 走**完全相同**的查找 / 读取 / 解析 / 缓存路径，
/// 因此两者结论必然一致，且不会重复扫盘。
pub fn probe_scenario_map_status(
    game_dir: Option<&Path>,
    scenario_name: &str,
) -> ScenarioMapStatus {
    load_scenario_map(game_dir, scenario_name).status
}

/// 读取 `.sce` 全文：按字节读入后做 lossy UTF-8 解码。
///
/// 创意工坊存在带 8 字节二进制头的 `.sce`（如 `uv VBR Micro 2ts.sce`），
/// `std::fs::read_to_string` 会直接失败并被上层吞成空几何，因此这里必须容忍非 UTF-8 字节。
fn read_sce_text(path: &Path) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_SCE_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_SCE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_SCE_BYTES {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// 解析 `.sce` 文本中的 `[Map Data]` 段，返回 brush 的轴对齐包围盒（单位：UE4 世界 cm）。
///
/// 纯函数，便于无文件单测。无法识别 `[Map Data]` 时返回空。
/// 顶点坐标会乘以头部 `MapScale=`（缺失 / 非法时按 `1.0`），使包围盒与遥测世界坐标一致。
pub fn parse_sce_map_boxes(text: &str) -> Vec<ReplayMapBox> {
    parse_scenario_map(text).boxes
}

fn parse_scenario_map(text: &str) -> ScenarioMapLoad {
    if text.len() > MAX_SCE_BYTES {
        return ScenarioMapLoad {
            boxes: Vec::new(),
            status: ScenarioMapStatus::UnsupportedFormat,
        };
    }
    let text = text.trim_start_matches('\u{feff}');
    let scale = parse_map_scale(text);
    let format = classify_map_data(text);
    let boxes = match format {
        MapDataFormat::JsonObjects(data) => json_map::parse(data, scale),
        MapDataFormat::LegacyBrush => parse_legacy_boxes(text, scale),
        MapDataFormat::Missing => Vec::new(),
    };
    let status = if !boxes.is_empty() {
        ScenarioMapStatus::Parsed
    } else if matches!(format, MapDataFormat::JsonObjects(_)) {
        ScenarioMapStatus::UnsupportedFormat
    } else {
        ScenarioMapStatus::Empty
    };
    ScenarioMapLoad { boxes, status }
}

fn parse_legacy_boxes(text: &str, scale: f64) -> Vec<ReplayMapBox> {
    let mut in_map_data = false;
    let mut in_brush = false;
    let mut in_vertices = false;
    let mut min = [f64::MAX; 3];
    let mut max = [f64::MIN; 3];
    let mut boxes: Vec<ReplayMapBox> = Vec::new();
    let mut seen: HashSet<([i32; 3], [i32; 3])> = HashSet::new();

    // EOF 可省略最后的 faces。只累积两个极值点，超长顶点列表不再占用额外内存。
    for raw in text.lines().chain(std::iter::once("faces")) {
        let line = raw.trim().trim_start_matches('\u{feff}').trim_start();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            if in_map_data {
                break;
            }
            in_map_data = line.eq_ignore_ascii_case("[Map Data]");
            continue;
        }
        if !in_map_data {
            continue;
        }

        if line.eq_ignore_ascii_case("brush") {
            in_brush = true;
            in_vertices = false;
            min = [f64::MAX; 3];
            max = [f64::MIN; 3];
            continue;
        }
        if !in_brush {
            continue;
        }
        if line.eq_ignore_ascii_case("vertices") {
            if in_vertices {
                in_brush = false;
            }
            in_vertices = true;
            continue;
        }
        if line.eq_ignore_ascii_case("faces") {
            if let Some(b) = finalize_brush(min, max) {
                let key = (b.min_cm, b.max_cm);
                if seen.insert(key) {
                    boxes.push(b);
                    if boxes.len() == MAX_MAP_BOXES {
                        break;
                    }
                }
            }
            in_brush = false;
            continue;
        }
        if in_vertices {
            // 必须先拒绝坏顶点，否则 min/max 会吞掉 NaN，产生残缺盒子。
            let Some(v) = parse_vec3(line, scale).filter(valid_point) else {
                in_brush = false;
                continue;
            };
            for axis in 0..3 {
                min[axis] = min[axis].min(v[axis]);
                max[axis] = max[axis].max(v[axis]);
            }
        }
    }
    boxes
}

/// 读取头部 `MapScale=`（地图单位 → 世界 cm 放大系数）。
///
/// 只扫描 `[Map Data]` 之前的头部，避免误取段内同名字段；缺失 / 非有限值 / 越界一律回退 `1.0`。
fn parse_map_scale(text: &str) -> f64 {
    for raw in text.lines() {
        let line = raw.trim();
        if line.eq_ignore_ascii_case("[Map Data]") {
            break;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("MapScale") {
            continue;
        }
        let Ok(v) = value.trim().parse::<f64>() else {
            return 1.0;
        };
        if v.is_finite() && (MIN_MAP_SCALE..=MAX_MAP_SCALE).contains(&v) {
            return v;
        }
        return 1.0;
    }
    1.0
}

/// 判定 `[Map Data]` 段的格式（只看段内第一个非空行）。
fn classify_map_data(mut text: &str) -> MapDataFormat<'_> {
    while let Some((header, rest)) = text.split_once('\n') {
        text = rest;
        if header.trim().eq_ignore_ascii_case("[Map Data]") {
            let body = rest
                .trim_start()
                .trim_start_matches('\u{feff}')
                .trim_start();
            return match body.as_bytes().first() {
                Some(b'{') => MapDataFormat::JsonObjects(body),
                Some(b'[') | None => MapDataFormat::Missing,
                _ => MapDataFormat::LegacyBrush,
            };
        }
    }
    MapDataFormat::Missing
}

/// 解析一行顶点并换算到世界厘米；`scale` 为 `MapScale`。
///
/// 任一语法错误或缩放越界都由调用方整块丢弃（QA-BUG-006）。
fn parse_vec3(line: &str, scale: f64) -> Option<[f64; 3]> {
    let mut parts = line.split_whitespace();
    let x = parts.next()?.parse::<f64>().ok()?;
    let y = parts.next()?.parse::<f64>().ok()?;
    let z = parts.next()?.parse::<f64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some([x * scale, y * scale, z * scale])
}

fn valid_point(v: &[f64; 3]) -> bool {
    v.iter().all(|c| c.is_finite() && c.abs() <= MAX_COORD_CM)
}

fn finalize_brush(min: [f64; 3], max: [f64; 3]) -> Option<ReplayMapBox> {
    // **整块 brush 丢弃**：任一缩放后顶点非有限（乘法溢出到 ±Inf / NaN）或超出 ±MAX_COORD_CM
    // 即放弃整块，严禁用残缺顶点拼 AABB —— 实测 `Pokeball Frenzy Auto Small`（MapScale=4.0）的天空盒柱体
    // 与 `Cata Reflex Easy`（MapScale=10.0）的 12 块 brush 会因此被压成 0 厚度薄片并误判为天花板。
    if !valid_point(&min) || !valid_point(&max) {
        return None;
    }
    let span = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
    // 退化面片（纯装饰线/单面）对房间包围盒没有贡献
    if span[0] < 1.0 && span[1] < 1.0 && span[2] < 1.0 {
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

/// 场景名只能是单个文件名主干。先校验原文，再做宽松匹配，避免路径或设备名命中普通场景。
pub fn is_valid_scenario_name(name: &str) -> bool {
    if name.encode_utf16().take(256).count() > 255
        || name.ends_with('.')
        || name.ends_with(char::is_whitespace)
        || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || name.chars().any(char::is_control)
        || !name.chars().any(char::is_alphanumeric)
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

fn find_sce_file(game_dir: &Path, scenario_name: &str) -> Option<PathBuf> {
    let target = normalize_name(scenario_name);
    let mut roots: Vec<PathBuf> = vec![
        game_dir.join("Saved").join("SaveGames").join("Scenarios"),
        game_dir.join("Scenarios"),
    ];
    // Steam 创意工坊：<steamapps>/workshop/content/824270/<item_id>/*.sce
    if let Some(workshop) = find_workshop_root(game_dir) {
        roots.push(workshop);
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

/// 逐级向上查找真实存在的创意工坊根目录。
///
/// [`detect_kovaaks_game_dir`] 返回的是**内层数据根**（`.../steamapps/common/FPSAimTrainer/FPSAimTrainer`），
/// 固定用 `parent().parent()` 推导 `steamapps` 会错位到 `.../steamapps/common`，
/// 导致创意工坊根被错算成不存在的 `.../steamapps/common/workshop/content/824270`。
/// 改为按「目录真实存在」判定，兼容内层根 / 外层根 / `KOVAAKS_GAME_DIR` 自定义路径。
fn find_workshop_root(game_dir: &Path) -> Option<PathBuf> {
    for ancestor in game_dir.ancestors().take(MAX_WORKSHOP_ANCESTOR_DEPTH) {
        let candidate = ancestor
            .join("workshop")
            .join("content")
            .join(WORKSHOP_APP_ID);
        if candidate.is_dir() {
            return Some(candidate);
        }
    }
    None
}

fn scan_dir_for_sce(dir: &Path, target: &str, depth: usize, max_depth: usize) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_file() {
            if path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("sce"))
            {
                let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                if normalize_name(stem) == target && is_valid_scenario_name(stem) {
                    return Some(path);
                }
            }
        } else if depth < max_depth && kind.is_dir() {
            if let Some(hit) = scan_dir_for_sce(&path, target, depth + 1, max_depth) {
                return Some(hit);
            }
        }
    }
    None
}

fn normalize_name(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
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

    /// QA-BUG-006 回归：顶点必须乘以头部 `MapScale`，否则回放靶室与遥测世界坐标错位。
    #[test]
    fn test_parse_applies_map_scale_to_vertices() {
        let scaled = SAMPLE.replace("version 8", "version 8\nMapScale=4.0");
        let boxes = parse_sce_map_boxes(&scaled);
        assert_eq!(boxes.len(), 2);
        assert_eq!(
            boxes[0].min_cm,
            [-4096, -4352, -4096],
            "MapScale=4.0 时顶点必须放大 4 倍"
        );
        assert_eq!(boxes[0].max_cm, [4096, -4096, 4096]);
        assert_eq!(boxes[1].min_cm, [-800, -800, 0]);
        assert_eq!(boxes[1].max_cm, [800, 800, 128]);
    }

    /// 非法 / 越界 `MapScale` 必须回退 `1.0`，不得放大或压缩权威几何。
    #[test]
    fn test_parse_ignores_invalid_map_scale() {
        for bad in [
            "MapScale=0.0",
            "MapScale=-4.0",
            "MapScale=1e9",
            "MapScale=NaN",
            "MapScale=abc",
        ] {
            let text = SAMPLE.replace("version 8", &format!("version 8\n{bad}"));
            let boxes = parse_sce_map_boxes(&text);
            assert_eq!(boxes.len(), 2, "`{bad}` 不应改变 brush 数量");
            assert_eq!(
                boxes[0].min_cm,
                [-1024, -1088, -1024],
                "`{bad}` 必须回退 MapScale=1.0"
            );
        }
    }

    /// QA-BUG-003 回归：缺少版本的 JSON 必须被显式识别为「格式不支持」，
    /// 不得与「解析出空几何」或「解析成功」混淆。
    #[test]
    fn test_classify_map_data_detects_json_and_legacy() {
        assert_eq!(classify_map_data(SAMPLE), MapDataFormat::LegacyBrush);
        assert_eq!(classify_map_data("no map data at all"), MapDataFormat::Missing);
        let json = "[Map Data]\n{\n    \"objects\": []\n}\n";
        assert!(matches!(
            classify_map_data(json),
            MapDataFormat::JsonObjects(_)
        ));
        // 缺少版本且对象为空的 JSON 不能产出几何
        assert!(parse_sce_map_boxes(json).is_empty());
    }

    /// QA-BUG-002 回归：带二进制头的非 UTF-8 `.sce` 必须按 lossy 解码读出几何，不得静默丢弃。
    ///
    /// 头部结构取自真实工坊文件 `uv VBR Micro 2ts.sce`（12 字节二进制头后接正常 `Name=` 文本行）。
    #[test]
    fn test_read_sce_text_tolerates_binary_header() {
        let mut bytes: Vec<u8> = vec![
            0xe6, 0xac, 0x5b, 0xf5, 0x01, 0x00, 0x00, 0x00, 0x7e, 0xe9, 0x01, 0x00,
        ];
        bytes.extend_from_slice(
            b"Name=uv VBR Micro 2ts\r\n[Map Data]\r\nbrush\r\nvertices\r\n0 0 0\r\n100 0 0\r\n100 100 0\r\n0 100 0\r\nfaces\r\n",
        );
        let path = std::env::temp_dir().join(format!("kovaaks_sce_lossy_{}.sce", std::process::id()));
        std::fs::write(&path, &bytes).expect("写入临时 .sce");
        let text = read_sce_text(&path).expect("lossy 读取必须成功");
        let boxes = parse_sce_map_boxes(&text);
        let _ = std::fs::remove_file(&path);
        assert_eq!(boxes.len(), 1, "二进制头 + 正常文本必须解析出几何");
        assert_eq!(boxes[0].max_cm, [100, 100, 0]);
    }

    /// QA-BUG-001 回归：创意工坊根必须按「目录真实存在」逐级向上查找，
    /// 不得用固定的 `parent().parent()` 推导（内层数据根会错位到 `steamapps/common`）。
    #[test]
    fn test_find_workshop_root_walks_up_to_steamapps() {
        let base = std::env::temp_dir().join(format!("kovaaks_ws_root_{}", std::process::id()));
        let steamapps = base.join("steamapps");
        let game_dir = steamapps
            .join("common")
            .join("FPSAimTrainer")
            .join("FPSAimTrainer");
        let workshop = steamapps
            .join("workshop")
            .join("content")
            .join(WORKSHOP_APP_ID);
        std::fs::create_dir_all(&game_dir).expect("创建内层数据根");
        std::fs::create_dir_all(&workshop).expect("创建创意工坊根");
        let found = find_workshop_root(&game_dir);
        let _ = std::fs::remove_dir_all(&base);
        assert_eq!(
            found.as_deref(),
            Some(workshop.as_path()),
            "内层数据根必须回溯到真实存在的 steamapps/workshop/content/824270"
        );
    }

    /// QA-BUG-006 返工回归：`MapScale` 放大后任一顶点越界必须**整块 brush 丢弃**。
    ///
    /// 旧实现逐顶点丢弃超界坐标，会把「一半超界」的 brush 拼成 0 厚度残缺薄片
    /// （实测 `Pokeball Frenzy Auto Small` / `Cata Reflex Easy` 共 17 块 brush 畸变）。
    const HALF_OUT_OF_BOUNDS: &str = r#"
[Header]
version 8
MapScale=10.0
[Map Data]
	brush
		vertices
			-100.000000 -100.000000 0.000000
			100.000000 -100.000000 0.000000
			100.000000 100.000000 0.000000
			-100.000000 100.000000 0.000000
			-100.000000 -100.000000 3000.000000
			100.000000 -100.000000 3000.000000
			100.000000 100.000000 3000.000000
			-100.000000 100.000000 3000.000000
		faces
			0.000000 0.000000 1.000000 1.000000 0.000000 0 1 2 3 0x00000000
	brush
		vertices
			-50.000000 -50.000000 0.000000
			50.000000 -50.000000 0.000000
			50.000000 50.000000 0.000000
			-50.000000 50.000000 0.000000
		faces
			0.000000 0.000000 1.000000 1.000000 0.000000 0 1 2 3 0x00000000
"#;

    #[test]
    fn test_parse_drops_whole_brush_when_any_scaled_vertex_out_of_bounds() {
        let boxes = parse_sce_map_boxes(HALF_OUT_OF_BOUNDS);
        assert_eq!(
            boxes.len(),
            1,
            "越界 brush 必须整块丢弃，只保留界内的第二块（不得拼出残缺薄片）"
        );
        assert_eq!(
            boxes[0].min_cm, [-500, -500, 0],
            "保留的必须是第二块界内 brush"
        );
        assert_eq!(boxes[0].max_cm, [500, 500, 0]);
        assert!(
            !boxes
                .iter()
                .any(|b| b.min_cm == [-1000, -1000, 0] && b.max_cm == [1000, 1000, 0]),
            "严禁出现由「被截掉上半部分」的顶点拼出的 0 厚度薄片"
        );
    }

    /// 未缩放（`MapScale` 缺失）时越界 brush 同样整块丢弃。
    #[test]
    fn test_parse_drops_whole_brush_without_map_scale() {
        let text = "[Map Data]\nbrush\nvertices\n0 0 0\n99999 0 0\n99999 99999 0\n0 99999 0\nfaces\n\
                    brush\nvertices\n0 0 0\n10 0 0\n10 10 0\nfaces\n";
        let boxes = parse_sce_map_boxes(text);
        assert_eq!(boxes.len(), 1, "越界 brush 整块丢弃后只剩第二块");
        assert_eq!(boxes[0].max_cm, [10, 10, 0]);
    }

    /// 全部顶点都在界内时不得误丢（防止把「整块丢弃」写成「一律丢弃」）。
    #[test]
    fn test_parse_keeps_brush_fully_inside_bounds() {
        let text = "[Map Data]\nbrush\nvertices\n-19000 -19000 0\n19000 -19000 0\n\
                    19000 19000 0\n-19000 19000 0\nfaces\n";
        let boxes = parse_sce_map_boxes(text);
        assert_eq!(boxes.len(), 1);
        assert_eq!(boxes[0].min_cm, [-19000, -19000, 0]);
        assert_eq!(boxes[0].max_cm, [19000, 19000, 0]);
    }

    /// `MapScale` 乘法溢出到 `±Inf` 的顶点必须触发**整块 brush 丢弃**（QA-BUG-006 边界补充）。
    ///
    /// 旧实现逐顶点丢弃非有限坐标，会把「一半溢出」的 brush 用残缺顶点拼出错误 AABB；
    /// 修复后 `parse_vec3` 放行 `±Inf`，由 [`finalize_brush`] 统一整块拒绝，
    /// `faces` 分支与 EOF 收尾两条路径都必须生效。
    #[test]
    fn test_parse_drops_whole_brush_when_scaled_vertex_overflows_to_infinity() {
        // `faces` 收尾：首块 brush 仅一个顶点溢出（旧实现会丢掉该顶点后拼出残缺 AABB）
        let with_faces = r#"
[Header]
version 8
MapScale=10.0
[Map Data]
	brush
		vertices
			-100 -100 0
			100 -100 0
			100 100 0
			-100 100 0
			1e308 -100 0
			100 -100 300
			100 100 300
			-100 100 300
		faces
	brush
		vertices
			-50 -50 0
			50 -50 0
			50 50 0
			-50 50 0
		faces
"#;
        let boxes = parse_sce_map_boxes(with_faces);
        assert_eq!(
            boxes.len(),
            1,
            "溢出顶点所在 brush 必须整块丢弃，相邻合法 brush 正常保留"
        );
        assert_eq!(boxes[0].min_cm, [-500, -500, 0]);
        assert_eq!(boxes[0].max_cm, [500, 500, 0]);

        // EOF 收尾：先验证无溢出顶点时 EOF brush 可正常产盒，再追加溢出顶点验证整块丢弃
        let eof_valid = "[Header]\nversion 8\nMapScale=10.0\n[Map Data]\nbrush\n\tvertices\n\
                         -50 -50 0\n50 -50 0\n50 50 0\n-50 50 0\n";
        assert_eq!(
            parse_sce_map_boxes(eof_valid).len(),
            1,
            "无溢出顶点时 EOF brush 应正常产出 1 个包围盒"
        );
        let eof_overflow = format!("{eof_valid}1e308 0 0\n");
        assert!(
            parse_sce_map_boxes(&eof_overflow).is_empty(),
            "EOF 收尾的溢出 brush 必须整块丢弃，不得产出任何几何"
        );
    }

    /// QA-BUG-003 返工回归：`load_scenario_map` 必须一次扫盘同时产出几何与显式诊断状态，
    /// 且 `load_scenario_map_boxes` / `probe_scenario_map_status` 与其结论完全一致。
    #[test]
    fn test_load_scenario_map_reports_status_through_shared_cache() {
        let base = std::env::temp_dir().join(format!("kovaaks_map_status_{}", std::process::id()));
        let game_dir = base.join("FPSAimTrainer");
        let scenarios = game_dir.join("Saved").join("SaveGames").join("Scenarios");
        std::fs::create_dir_all(&scenarios).expect("创建场景目录");

        let legacy = scenarios.join("StatusLegacy.sce");
        std::fs::write(
            &legacy,
            "[Header]\nversion 8\n[Map Data]\nbrush\nvertices\n0 0 0\n100 0 0\n100 100 0\n0 100 0\nfaces\n",
        )
        .expect("写入旧版 .sce");
        let json = scenarios.join("StatusJson.sce");
        std::fs::write(&json, "[Header]\nversion 8\n[Map Data]\n{\n  \"objects\": []\n}\n")
            .expect("写入新版 JSON .sce");

        let parsed = load_scenario_map(Some(&game_dir), "StatusLegacy");
        let unsupported = load_scenario_map(Some(&game_dir), "StatusJson");
        let missing = load_scenario_map(Some(&game_dir), "StatusMissing");
        // 二次调用必须命中同一缓存（不重复扫盘 / 读盘 / 解析）
        let parsed_again = load_scenario_map(Some(&game_dir), "StatusLegacy");
        let _ = std::fs::remove_dir_all(&base);

        assert_eq!(parsed.status, ScenarioMapStatus::Parsed);
        assert_eq!(parsed.boxes.len(), 1);
        assert_eq!(parsed_again, parsed, "缓存命中必须返回完全一致的结果");
        assert_eq!(unsupported.status, ScenarioMapStatus::UnsupportedFormat);
        assert!(unsupported.boxes.is_empty());
        assert_eq!(missing.status, ScenarioMapStatus::NotFound);
        assert!(missing.boxes.is_empty());

        // 薄包装必须与生产入口结论一致
        assert_eq!(
            probe_scenario_map_status(Some(&game_dir), "StatusJson"),
            ScenarioMapStatus::UnsupportedFormat
        );
    }
}
