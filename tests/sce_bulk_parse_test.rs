//! 全清单 `.sce` 零游玩批量扫雷（QA 基建 · 对应 `qa/QA_PLAN.md` §4.2 A 套件）。
//!
//! 覆盖目标：
//! 1. `tests/fixtures/scenarios/` 中由 `scripts/sync_playlist_scenarios.py` 归档的**真实** `.sce`
//!    必须全部可被项目的场景解析器（`sce_map_loader::parse_sce_map_boxes`）无崩溃解析；
//! 2. 解析出的静态几何必须满足结构不变量（数量上限、坐标在过滤区间内、`min <= max`、
//!    表面语义分类合法），且含 `[Map Data]` + `vertices` 的文件必须真的产出包围盒
//!    （防止解析器静默失效）；
//! 3. **残缺文件**（末尾截断 / 空文件 / 随机字节）在解析器上不得 panic（压测工况 4e）；
//! 4. 本机 KovaaK's 目录中的全量真实 `.sce`（只读，缺失时跳过）同样必须零崩溃；
//! 5. 生产查找入口 `load_scenario_map_boxes` 必须能命中本机真实场景文件
//!    （本地 `Scenarios` 为回归守卫；创意工坊 / 非 UTF-8 两条已确认缺陷见 `qa/bug_queue.md`）。
//!
//! 红线：全程**只读**，不写任何磁盘文件（截断变异在内存中完成），不触碰 `output/sessions/`。

use std::collections::BTreeSet;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use kovaaks_telemetry::collector::perf_watcher::detect_kovaaks_game_dir;
use kovaaks_telemetry::collector::sce_map_loader::{
    load_scenario_map, load_scenario_map_boxes, parse_sce_map_boxes, probe_scenario_map_status,
    ScenarioMapStatus,
};
use kovaaks_telemetry::types::ReplayMapBox;

/// 与 `src/collector/sce_map_loader.rs` 的 `MAX_MAP_BOXES` 一致（防止解析器上限被悄悄放宽）
const MAX_MAP_BOXES: usize = 1024;
/// 与 `MAX_COORD_CM` 一致：超出 ±20,000cm 的坐标应被解析器过滤
const MAX_COORD_CM: i32 = 20_000;

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("scenarios")
}

/// 递归收集 `.sce`（大小写不敏感），结果稳定排序以保证测试可复现。
fn collect_sce(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_sce(&path, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("sce"))
        {
            out.push(path);
        }
    }
}

fn fixture_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    collect_sce(&fixtures_dir(), &mut files);
    files.sort();
    files
}

/// 本机真实语料根目录：优先 `KOVAAKS_SCE_DIRS`（分号分隔），否则按 Steam 库约定探测。
/// 只读使用；全部不存在时返回空列表（对应用例自动跳过，不算失败）。
fn live_corpus_dirs() -> Vec<PathBuf> {
    if let Ok(raw) = std::env::var("KOVAAKS_SCE_DIRS") {
        return raw
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .collect();
    }

    let mut roots: Vec<PathBuf> = Vec::new();
    let mut libs: Vec<PathBuf> = Vec::new();
    for guess in [
        r"C:\Program Files (x86)\Steam",
        r"D:\STEAM",
        r"D:\Steam",
        r"C:\Steam",
    ] {
        let p = PathBuf::from(guess);
        if p.is_dir() {
            libs.push(p);
        }
    }
    for lib in libs {
        let game = lib.join("steamapps").join("common").join("FPSAimTrainer");
        if !game.is_dir() {
            continue;
        }
        roots.push(
            game.join("FPSAimTrainer")
                .join("Saved")
                .join("SaveGames")
                .join("Scenarios"),
        );
        roots.push(game.join("Scenarios"));
        roots.push(
            lib.join("steamapps")
                .join("workshop")
                .join("content")
                .join("824270"),
        );
    }
    roots.retain(|p| p.is_dir());
    roots
}

/// 语料分类：`(文件, 是否创意工坊条目)`。
/// 按**小写路径**去重：Windows 路径大小写不敏感，`D:\STEAM` 与 `D:\Steam` 会重复命中同一目录。
fn live_corpus_files() -> Vec<(PathBuf, bool)> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out: Vec<(PathBuf, bool)> = Vec::new();
    for dir in live_corpus_dirs() {
        let is_workshop = dir.to_string_lossy().to_lowercase().contains("workshop");
        let mut files = Vec::new();
        collect_sce(&dir, &mut files);
        for f in files {
            let key = f.to_string_lossy().to_lowercase();
            if seen.insert(key) {
                out.push((f, is_workshop));
            }
        }
    }
    out.sort();
    out
}

/// 在 UTF-8 字符边界上安全截断，避免测试自身因切片越界而 panic。
fn safe_prefix(text: &str, mut byte_idx: usize) -> &str {
    if byte_idx >= text.len() {
        return text;
    }
    while byte_idx > 0 && !text.is_char_boundary(byte_idx) {
        byte_idx -= 1;
    }
    &text[..byte_idx]
}

/// 解析并把 panic 转成可定位的断言失败（保留文件名与触发文本长度）。
fn parse_guarded(label: &str, text: &str) -> Vec<ReplayMapBox> {
    match catch_unwind(AssertUnwindSafe(|| parse_sce_map_boxes(text))) {
        Ok(boxes) => boxes,
        Err(_) => panic!("`{label}`（{} 字节）解析时发生 panic", text.len()),
    }
}

fn assert_boxes_sane(label: &str, boxes: &[ReplayMapBox]) {
    assert!(
        boxes.len() <= MAX_MAP_BOXES,
        "`{label}` 解析出 {} 个 brush，超过上限 {MAX_MAP_BOXES}",
        boxes.len()
    );
    for (idx, b) in boxes.iter().enumerate() {
        for axis in 0..3 {
            assert!(
                b.min_cm[axis] <= b.max_cm[axis],
                "`{label}` 第 {idx} 个盒子的轴 {axis} 出现 min > max：{:?} / {:?}",
                b.min_cm,
                b.max_cm
            );
            assert!(
                b.min_cm[axis].abs() <= MAX_COORD_CM && b.max_cm[axis].abs() <= MAX_COORD_CM,
                "`{label}` 第 {idx} 个盒子的轴 {axis} 坐标越界（应被 ±{MAX_COORD_CM}cm 过滤）：{:?}",
                b.min_cm
            );
        }
        assert!(
            b.surface_kind <= 3,
            "`{label}` 第 {idx} 个盒子的 surface_kind = {} 非法（仅 0=Wall/1=Floor/2=Ceiling/3=Obstacle）",
            b.surface_kind
        );
    }
}

fn has_map_data(text: &str) -> bool {
    text.lines()
        .any(|l| l.trim().eq_ignore_ascii_case("[Map Data]"))
}

fn has_vertices_keyword(text: &str) -> bool {
    text.lines()
        .any(|l| l.trim().eq_ignore_ascii_case("vertices"))
}

/// `[Map Data]` 段是否为新版 JSON 结构（段内第一个非空行以 `{` 开头）。
fn map_data_is_json(text: &str) -> bool {
    let mut in_map_data = false;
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
                break;
            }
            continue;
        }
        if in_map_data {
            return line.starts_with('{');
        }
    }
    false
}

/// 测试侧独立实现：按 `brush` / `vertices` / `faces` 结构抽取每个 brush 的原始顶点 AABB（地图单位）。
///
/// **不做任何过滤**（不判退化、不判超大、不做世界坐标越界裁剪、不去重），
/// 保证生产解析器丢弃的盒也能在此找到对应 brush，仅用于校验 `MapScale` 放大是否正确。
fn raw_brush_aabbs(text: &str) -> Vec<([f64; 3], [f64; 3])> {
    fn flush(verts: &mut Vec<[f64; 3]>, out: &mut Vec<([f64; 3], [f64; 3])>) {
        if verts.len() >= 2 {
            let mut min = [f64::MAX; 3];
            let mut max = [f64::MIN; 3];
            for v in verts.iter() {
                for axis in 0..3 {
                    min[axis] = min[axis].min(v[axis]);
                    max[axis] = max[axis].max(v[axis]);
                }
            }
            out.push((min, max));
        }
        verts.clear();
    }

    let mut out: Vec<([f64; 3], [f64; 3])> = Vec::new();
    let mut in_map = false;
    let mut in_brush = false;
    let mut in_verts = false;
    let mut verts: Vec<[f64; 3]> = Vec::new();

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            if line.eq_ignore_ascii_case("[Map Data]") {
                in_map = true;
                continue;
            }
            if in_map {
                break;
            }
            continue;
        }
        if !in_map {
            continue;
        }
        if line.eq_ignore_ascii_case("brush") {
            if in_brush {
                flush(&mut verts, &mut out);
            }
            in_brush = true;
            in_verts = false;
            continue;
        }
        if !in_brush {
            continue;
        }
        if line.eq_ignore_ascii_case("vertices") {
            in_verts = true;
            continue;
        }
        if line.eq_ignore_ascii_case("faces") {
            flush(&mut verts, &mut out);
            in_brush = false;
            in_verts = false;
            continue;
        }
        if in_verts {
            let mut it = line.split_whitespace();
            let (Some(x), Some(y), Some(z), None) = (it.next(), it.next(), it.next(), it.next())
            else {
                continue;
            };
            if let (Ok(x), Ok(y), Ok(z)) = (x.parse::<f64>(), y.parse::<f64>(), z.parse::<f64>()) {
                verts.push([x, y, z]);
            }
        }
    }
    if in_brush {
        flush(&mut verts, &mut out);
    }
    out
}

/// 读取头部 `MapScale=`（测试侧独立实现，避免与被测解析器共用逻辑）。
fn parse_map_scale_from_text(text: &str) -> Option<f64> {
    for raw in text.lines() {
        let line = raw.trim();
        if line.eq_ignore_ascii_case("[Map Data]") {
            break;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("MapScale") {
            return value.trim().parse::<f64>().ok();
        }
    }
    None
}

/// 读入真实语料文本。**必须用 lossy 解码**：本机存在带 8 字节二进制头的 `.sce`
/// （见 `qa/bug_queue.md` QA-BUG-002），`read_to_string` 会直接失败并掩盖解析器行为。
fn read_lossy(path: &Path) -> String {
    let bytes = std::fs::read(path)
        .unwrap_or_else(|e| panic!("无法读取真实 `.sce` 语料 {}：{e}", path.display()));
    String::from_utf8_lossy(&bytes).to_string()
}

fn is_utf8(path: &Path) -> bool {
    std::fs::read(path)
        .map(|b| String::from_utf8(b).is_ok())
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// 1. 归档语料必须存在
// ---------------------------------------------------------------------------

/// 归档目录是本套件的语料来源；为空时必须给出可执行的修复动作，而不是静默通过。
#[test]
fn sce_fixtures_must_exist_and_be_non_empty() {
    let dir = fixtures_dir();
    assert!(
        dir.is_dir(),
        "缺少归档目录 {}；请先运行：`py scripts/sync_playlist_scenarios.py`",
        dir.display()
    );
    let files = fixture_files();
    assert!(
        !files.is_empty(),
        "归档目录 {} 中没有任何 `.sce`；请先运行：`py scripts/sync_playlist_scenarios.py`",
        dir.display()
    );
    let names: BTreeSet<String> = files
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    println!("[SCE] fixtures={} names={names:?}", files.len());
}

// ---------------------------------------------------------------------------
// 2. 归档语料批量解析 + 结构不变量
// ---------------------------------------------------------------------------

/// 每个归档 `.sce` 都必须无崩溃解析，且几何结果满足结构不变量。
/// 含 `[Map Data]` 且存在 `vertices` 关键字的文件必须至少产出一个包围盒（防止解析器静默失效）。
#[test]
fn sce_fixtures_parse_without_panic_and_boxes_are_sane() {
    let files = fixture_files();
    assert!(
        !files.is_empty(),
        "归档语料为空，先运行 sync_playlist_scenarios.py"
    );

    let mut total_boxes = 0usize;
    for path in &files {
        let label = path.file_name().unwrap().to_string_lossy().to_string();
        let text = read_lossy(path);
        let boxes = parse_guarded(&label, &text);
        assert_boxes_sane(&label, &boxes);

        if has_map_data(&text) && has_vertices_keyword(&text) {
            assert!(
                !boxes.is_empty(),
                "`{label}` 含 `[Map Data]` 与 `vertices` 关键字却解析出 0 个包围盒：解析器可能静默失效"
            );
        }
        total_boxes += boxes.len();
        println!(
            "[SCE] file={label} bytes={} map_data={} boxes={}",
            text.len(),
            has_map_data(&text),
            boxes.len()
        );
    }
    println!("[SCE] fixtures_total_boxes={total_boxes}");
}

// ---------------------------------------------------------------------------
// 3. 残缺 / 畸形输入（压测工况 4e）
// ---------------------------------------------------------------------------

/// **攻击点**：`.sce` 是外部可控的纯文本文件，可能在传输 / 磁盘故障 / 创意工坊同步中断时被**末尾截断**。
///
/// 不变量：任意前缀（含 0 字节、半个 UTF-8 字符）都只能返回 `Ok(Vec)`，不得 panic；
/// 返回的包围盒同样必须满足结构不变量。
#[test]
fn sce_truncated_prefixes_never_panic() {
    let files = fixture_files();
    assert!(
        !files.is_empty(),
        "归档语料为空，先运行 sync_playlist_scenarios.py"
    );

    for path in &files {
        let label = path.file_name().unwrap().to_string_lossy().to_string();
        let text = read_lossy(path);
        let len = text.len();
        let cuts = [
            0usize,
            1,
            len / 4,
            len / 2,
            (len * 3) / 4,
            len.saturating_sub(1),
            len,
        ];
        for cut in cuts {
            let prefix = safe_prefix(&text, cut);
            let boxes = parse_guarded(&format!("{label}@{cut}"), prefix);
            assert_boxes_sane(&format!("{label}@{cut}"), &boxes);
        }
        // 逐行截断（更贴近“写入到一半断电”的真实残缺形态）
        let lines: Vec<&str> = text.lines().collect();
        for cut_line in [
            1usize,
            lines.len() / 3,
            lines.len() / 2,
            lines.len().saturating_sub(1),
        ] {
            if cut_line == 0 || cut_line >= lines.len() {
                continue;
            }
            let partial = lines[..cut_line].join("\n");
            let boxes = parse_guarded(&format!("{label}#L{cut_line}"), &partial);
            assert_boxes_sane(&format!("{label}#L{cut_line}"), &boxes);
        }
    }
}

/// **攻击点**：非 `.sce` 内容（二进制 / 随机字节 / 只有段落头）被当作场景文件喂入。
///
/// 不变量：不得 panic，且不得产出非法包围盒。
#[test]
fn sce_garbage_inputs_never_panic() {
    // 固定种子 LCG，保证可复现
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as u32
    };

    let mut cases: Vec<String> = vec![
        String::new(),
        "[Map Data]".to_string(),
        "[Map Data]\nbrush".to_string(),
        "[Map Data]\nbrush\nvertices\n".to_string(),
        "[Map Data]\nbrush\nvertices\n1 2\n".to_string(),
        "[Map Data]\nbrush\nvertices\nNaN NaN NaN\nInf 0 0\n1e400 0 0\n".to_string(),
        "[Map Data]\nbrush\nvertices\n999999999 0 0\n-999999999 0 0\nfaces\n".to_string(),
        "[map data]\nBRUSH\nVERTICES\n0 0 0\n1 1 1\nFACES\n".to_string(),
        "[Map Data]\nbrush\nvertices\n0 0 0\n0 0 0\nfaces\n".to_string(),
        "\u{0}\u{1}\u{2}[Map Data]\nbrush\nvertices\n0 0 0\n5 5 5\nfaces\n".to_string(),
    ];
    for _ in 0..32 {
        let len = (next() % 512) as usize;
        let mut bytes = Vec::with_capacity(len);
        for _ in 0..len {
            bytes.push((next() % 256) as u8);
        }
        cases.push(String::from_utf8_lossy(&bytes).to_string());
    }

    for (idx, text) in cases.iter().enumerate() {
        let label = format!("garbage#{idx}");
        let boxes = parse_guarded(&label, text);
        assert_boxes_sane(&label, &boxes);
    }
}

// ---------------------------------------------------------------------------
// 4. 本机全量真实语料（只读，存在才跑）
// ---------------------------------------------------------------------------

/// 本机 KovaaK's 官方 `Scenarios` + 创意工坊 `content/824270` 中的全部真实 `.sce`
/// 必须零崩溃解析（对应 `QA_PLAN.md` §2.3 的 215 文件 / 209 去重名语料）。
///
/// 语料缺失（换机器 / 无游戏安装）时**跳过**，不算失败；语料存在时任何 panic / 非法几何即失败。
#[test]
fn sce_live_corpus_parses_without_panic() {
    let corpus = live_corpus_files();
    if corpus.is_empty() {
        println!("[SCE] live corpus 目录不存在 → 跳过（可用 KOVAAKS_SCE_DIRS 注入）");
        return;
    }

    let mut names: BTreeSet<String> = BTreeSet::new();
    let mut total_boxes = 0usize;
    let mut map_data_files = 0usize;
    let mut workshop_files = 0usize;
    for (path, is_workshop) in &corpus {
        let label = path.file_name().unwrap().to_string_lossy().to_string();
        names.insert(label.to_lowercase());
        if *is_workshop {
            workshop_files += 1;
        }
        let text = read_lossy(path);
        let boxes = parse_guarded(&label, &text);
        assert_boxes_sane(&label, &boxes);
        if has_map_data(&text) {
            map_data_files += 1;
            if has_vertices_keyword(&text) {
                assert!(
                    !boxes.is_empty(),
                    "本机语料 `{label}` 含 `[Map Data]` 与 `vertices` 关键字却解析出 0 个包围盒"
                );
            }
        }
        total_boxes += boxes.len();
    }

    println!(
        "[SCE] live_files={} workshop_files={} live_unique_names={} map_data_files={} total_boxes={}",
        corpus.len(),
        workshop_files,
        names.len(),
        map_data_files,
        total_boxes
    );
}

// ---------------------------------------------------------------------------
// 5. 生产查找入口（`load_scenario_map_boxes`）
// ---------------------------------------------------------------------------

/// **回归守卫**：本地 `Saved\SaveGames\Scenarios` 中的场景必须能被生产查找入口命中并产出几何。
#[test]
fn sce_production_lookup_resolves_local_scenarios() {
    let corpus = live_corpus_files();
    if corpus.is_empty() {
        println!("[SCE] live corpus 不存在 → 跳过");
        return;
    }
    let Some(_game_dir) = detect_kovaaks_game_dir() else {
        println!("[SCE] detect_kovaaks_game_dir() 未命中 → 跳过");
        return;
    };

    let mut checked = 0usize;
    for (path, is_workshop) in &corpus {
        if *is_workshop {
            continue;
        }
        let stem = path.file_stem().unwrap().to_string_lossy().to_string();
        let text = read_lossy(path);
        if !(has_map_data(&text) && has_vertices_keyword(&text)) {
            continue;
        }
        let boxes = load_scenario_map_boxes(None, &stem);
        assert!(
            !boxes.is_empty(),
            "本地场景 `{stem}`（{}）在生产查找入口下返回 0 个包围盒",
            path.display()
        );
        checked += 1;
    }
    println!("[SCE] production_local_checked={checked}");
}

/// **回归守卫（QA-BUG-001 已修复）**：创意工坊场景必须能被生产查找入口命中。
///
/// `sce_map_loader::find_sce_file` 曾用 `game_dir.parent().parent()` 推导 `steamapps`，
/// 但 `detect_kovaaks_game_dir()` 返回的是**内层数据根**（`...\common\FPSAimTrainer\FPSAimTrainer`），
/// 于是创意工坊根被错算成 `...\steamapps\common\workshop\content\824270`（不存在），
/// 导致全部创意工坊场景的回放几何静默降级为自适应靶室。
#[test]
fn sce_workshop_scenarios_must_be_reachable_by_production_lookup() {
    let corpus = live_corpus_files();
    if corpus.is_empty() {
        println!("[SCE] live corpus 不存在 → 跳过（无游戏环境不得判定失败）");
        return;
    }
    if detect_kovaaks_game_dir().is_none() {
        println!("[SCE] detect_kovaaks_game_dir() 未命中 → 跳过（无游戏环境不得判定失败）");
        return;
    }

    let mut checked = 0usize;
    let mut missing: Vec<String> = Vec::new();
    for (path, is_workshop) in &corpus {
        if !*is_workshop {
            continue;
        }
        let text = read_lossy(path);
        if !(has_map_data(&text) && has_vertices_keyword(&text)) {
            continue;
        }
        let stem = path.file_stem().unwrap().to_string_lossy().to_string();
        if load_scenario_map_boxes(None, &stem).is_empty() {
            missing.push(format!("{stem}  ({})", path.display()));
        }
        checked += 1;
    }

    assert!(
        missing.is_empty(),
        "共 {checked} 个创意工坊场景在生产查找入口下返回 0 个包围盒（前 10 个）：\n{}",
        missing
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// **回归守卫（QA-BUG-003 显式诊断已闭环）**：含 `[Map Data]` 段的真实场景不得静默降级。
///
/// 生产入口 `load_scenario_map`（`app.rs` → `ReplaySequence::map_status` 消费）必须把
/// 新版 JSON `[Map Data]`（`materialSets` / `objects[].location|rotation|scale|mesh`）显式报为
/// `UnsupportedFormat`，不得与「解析出空几何（`Empty`）」「找不到文件（`NotFound`）」混淆。
#[test]
fn sce_all_map_data_files_must_not_silently_degrade() {
    let corpus = live_corpus_files();
    if corpus.is_empty() {
        println!("[SCE] live corpus 不存在 → 跳过（无游戏环境不得判定失败）");
        return;
    }
    if detect_kovaaks_game_dir().is_none() {
        println!("[SCE] detect_kovaaks_game_dir() 未命中 → 跳过（无游戏环境不得判定失败）");
        return;
    }

    let mut json_files = 0usize;
    let mut parsed = 0usize;
    let mut unsupported = 0usize;
    let mut degraded: Vec<String> = Vec::new();

    for (path, _is_workshop) in &corpus {
        let text = read_lossy(path);
        if !has_map_data(&text) {
            continue;
        }
        if map_data_is_json(&text) {
            json_files += 1;
        }
        let stem = path.file_stem().unwrap().to_string_lossy().to_string();
        // 走**生产入口**（与 `app.rs` 加载回放侧车时完全相同的调用），而非孤立诊断函数
        let load = load_scenario_map(None, &stem);
        match load.status {
            ScenarioMapStatus::Parsed => parsed += 1,
            ScenarioMapStatus::UnsupportedFormat => unsupported += 1,
            other => degraded.push(format!("{stem} ({}) -> {other:?}", path.display())),
        }
        // 几何与状态必须自洽：Parsed 必有几何，非 Parsed 必无几何
        assert_eq!(
            load.boxes.is_empty(),
            load.status != ScenarioMapStatus::Parsed,
            "`{stem}` 的几何与诊断状态不自洽：status={:?} boxes={}",
            load.status,
            load.boxes.len()
        );
        // 薄包装与生产入口必须结论一致
        assert_eq!(
            probe_scenario_map_status(None, &stem),
            load.status,
            "`{stem}` 的 probe 与生产入口状态不一致"
        );
        assert_eq!(
            load_scenario_map_boxes(None, &stem).len(),
            load.boxes.len(),
            "`{stem}` 的薄包装与生产入口几何不一致"
        );
    }

    assert!(
        degraded.is_empty(),
        "共 {} 个含 `[Map Data]` 的真实场景静默降级（前 10 个）：\n{}",
        degraded.len(),
        degraded
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(parsed > 0, "本机语料应至少有一个旧版场景解析成功");
    if json_files > 0 {
        assert!(
            unsupported > 0,
            "本机存在 {json_files} 个新版 JSON `[Map Data]` 场景，但生产探测未报告任何 \
             `UnsupportedFormat`：诊断信号失效，几何降级将重新变成静默"
        );
    }
    println!(
        "[SCE] no_silent_degrade: parsed={parsed} unsupported={unsupported} json_files={json_files}"
    );
}

/// **已知缺陷探针（QA-BUG-007）**：含 `[Map Data]` 段的真实场景必须全部产出几何。
///
/// 新版 JSON `[Map Data]` 的 `objects[].rotation` 三分量语义与各 `mesh` 基尺寸缺乏引擎侧规范，
/// 解析器当前**不产出几何**（显式诊断已闭环，见 `sce_all_map_data_files_must_not_silently_degrade`）。
/// 本用例**保留原始断言、不删除、不弱化**，按 `qa/bug_queue.md` §3 约定挂 `#[ignore]`，
/// 复现命令：`cargo test --test sce_bulk_parse_test sce_all_map_data_files_must_yield_geometry -- --ignored`。
#[test]
#[ignore = "QA-BUG-007：新版 JSON [Map Data] 几何解析待引擎侧语义确认（显式诊断已闭环）"]
fn sce_all_map_data_files_must_yield_geometry() {
    let corpus = live_corpus_files();
    assert!(!corpus.is_empty(), "本机语料不存在，无法评估解析覆盖率");

    let mut checked = 0usize;
    let mut empty: Vec<String> = Vec::new();
    for (path, _is_workshop) in &corpus {
        let text = read_lossy(path);
        if !has_map_data(&text) {
            continue;
        }
        checked += 1;
        if parse_sce_map_boxes(&text).is_empty() {
            empty.push(path.file_name().unwrap().to_string_lossy().to_string());
        }
    }

    assert!(
        empty.is_empty(),
        "共 {checked} 个含 `[Map Data]` 的真实场景中有 {} 个解析出 0 个包围盒（前 10 个）：\n{}",
        empty.len(),
        empty
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// **回归守卫（QA-BUG-006）**：真实 `.sce` 的几何必须按头部 `MapScale` 放大到世界厘米。
///
/// 未缩放时真实相机 / 靶标坐标全部落在房间包围盒之外（`1wall 6targets small` 实测 98/98 点在外），
/// 乘以 `MapScale` 后 98/98 点落在房间内。
#[test]
fn sce_fixtures_must_apply_map_scale() {
    let files = fixture_files();
    assert!(
        !files.is_empty(),
        "归档语料为空，先运行 sync_playlist_scenarios.py"
    );

    let mut checked = 0usize;
    for path in &files {
        let label = path.file_name().unwrap().to_string_lossy().to_string();
        let text = read_lossy(path);
        let Some(scale) = parse_map_scale_from_text(&text) else {
            continue;
        };
        if !scale.is_finite() || (scale - 1.0).abs() < 1e-9 {
            continue;
        }
        // 测试侧独立抽取「地图单位」brush AABB（不做任何过滤），
        // 保证生产解析器因退化 / 超大 / 世界坐标越界丢弃的盒也能在此找到对应 brush
        let raw = raw_brush_aabbs(&text);
        let scaled = parse_sce_map_boxes(&text);
        assert!(
            !scaled.is_empty(),
            "`{label}`（MapScale={scale}）缩放后不得为空"
        );
        // 生产路径是「先乘 scale 再取整」，原始浮点坐标本身带 ±0.5 取整误差，放大后误差随之放大
        let tol = scale * 0.5 + 1.0;
        for b in &scaled {
            let matched = raw.iter().any(|(raw_min, raw_max)| {
                (0..3).all(|axis| {
                    (raw_min[axis] * scale - f64::from(b.min_cm[axis])).abs() <= tol
                        && (raw_max[axis] * scale - f64::from(b.max_cm[axis])).abs() <= tol
                })
            });
            assert!(
                matched,
                "`{label}` 的包围盒 {:?} / {:?} 无法由原始 brush 顶点乘以 MapScale={scale} 得到",
                b.min_cm, b.max_cm
            );
        }
        checked += 1;
    }
    assert!(checked > 0, "归档语料应至少有一个 MapScale != 1.0 的场景");
    println!("[SCE] map_scale_checked={checked}");
}

/// **回归守卫（QA-BUG-002 已修复）**：非 UTF-8（带二进制头）的 `.sce` 不得静默丢失几何。
///
/// `load_scenario_map_boxes` 曾用 `std::fs::read_to_string` 读文件，遇到非 UTF-8 直接 `Err`，
/// 被 `.ok()` 吞掉后 `unwrap_or_default()` 返回空 `Vec`，回放背景静默降级为自适应靶室；
/// 而同一文件用 lossy 解码可正常解析出包围盒。
#[test]
fn sce_non_utf8_scenario_must_not_silently_lose_geometry() {
    let corpus = live_corpus_files();
    if corpus.is_empty() {
        println!("[SCE] live corpus 不存在 → 跳过（无游戏环境不得判定失败）");
        return;
    }
    if detect_kovaaks_game_dir().is_none() {
        println!("[SCE] detect_kovaaks_game_dir() 未命中 → 跳过（无游戏环境不得判定失败）");
        return;
    }

    let mut checked = 0usize;
    let mut lost: Vec<String> = Vec::new();
    for (path, _is_workshop) in &corpus {
        if is_utf8(path) {
            continue;
        }
        let text = read_lossy(path);
        let reference = parse_sce_map_boxes(&text);
        if reference.is_empty() {
            continue; // 该文件本身无可解析几何（如 vertices 段缺失），不计入
        }
        let stem = path.file_stem().unwrap().to_string_lossy().to_string();
        let production = load_scenario_map_boxes(None, &stem);
        if production.is_empty() {
            lost.push(format!(
                "{stem}  (lossy 可解析 {} 个包围盒，生产路径返回 0)",
                reference.len()
            ));
        }
        checked += 1;
    }

    assert!(
        lost.is_empty(),
        "共 {checked} 个非 UTF-8 场景在生产路径下丢失几何：\n{}",
        lost.join("\n")
    );
}
