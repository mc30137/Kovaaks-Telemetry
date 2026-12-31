//! KovaaK's Map Creator 场景的静态背景。仅处理已核对轴心和尺寸的对象，
//! 不将出生点、不可见碰撞体或中空管道的整个内部画成实心障碍。
use super::{finalize_brush, ReplayMapBox, MAX_MAP_BOXES};
use serde::{de::IgnoredAny, Deserialize};
use std::collections::HashSet;

#[derive(Deserialize)]
struct Map {
    version: String,
    objects: Vec<MapObject>,
}

// 按字段反序列化，重复或错类型的几何字段只使当前对象失效。
// 未知元数据（含空键）不参与变换，也不保留整棵 Value 树。
#[derive(Deserialize)]
#[serde(untagged)]
enum MapObject {
    Transform {
        #[serde(rename = "type")]
        kind: String,
        #[serde(default = "default_name")]
        name: String,
        mesh: Option<String>,
        location: String,
        scale: String,
        rotation: String,
    },
    Other(IgnoredAny),
}

fn default_name() -> String {
    "Default".into()
}

// 在分配对象数组前限制嵌套和总结构量，包括 serde 会忽略的元数据。
// 只扫描首个 JSON 值；字符串内的括号和转义引号不计入。语法仍由 serde_json 校验。
fn within_json_budget(data: &str) -> bool {
    const MAX_DEPTH: usize = 64;
    const MAX_ITEMS: usize = 262_144;
    let (mut depth, mut items) = (0usize, 0usize);
    let mut quoted = false;
    let mut bytes = data.bytes();
    while let Some(b) = bytes.next() {
        match b {
            b'\\' if quoted => {
                bytes.next();
            }
            b'"' => quoted = !quoted,
            _ if quoted => continue,
            b'{' | b'[' => {
                depth += 1;
                items += 1;
            }
            b',' => items += 1,
            b'}' | b']' => {
                if depth <= 1 {
                    return depth == 1;
                }
                depth -= 1;
            }
            _ => continue,
        }
        if depth > MAX_DEPTH || items > MAX_ITEMS {
            return false;
        }
    }
    false
}

pub(super) fn parse(text: &str, map_scale: f64) -> Vec<ReplayMapBox> {
    let data = text.trim_start();
    if !within_json_budget(data) {
        return Vec::new();
    }
    // 只读取一个完整 JSON 对象，允许其后存在其他场景段。
    let mut stream = serde_json::Deserializer::from_str(data).into_iter::<Map>();
    let Some(Ok(map)) = stream.next() else {
        return Vec::new();
    };
    let tail = data[stream.byte_offset()..].trim_start();
    // 部分工坊文件在 JSON 结束后用 NUL 分隔二进制尾段，不能截断尚未闭合的对象。
    let next_section = tail
        .lines()
        .next()
        .and_then(|s| s.trim_end().strip_prefix('['))
        .and_then(|s| s.strip_suffix(']'))
        .is_some_and(|s| !s.trim().is_empty() && !s.contains(['[', ']']));
    if (!tail.is_empty() && !tail.starts_with('\0') && !next_section)
        || !matches!(map.version.as_str(), "0.0.7" | "1.0.0")
    {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    map.objects
        .iter()
        .filter_map(|obj| object_bounds(obj, map_scale))
        .filter(|b| seen.insert((b.min_cm, b.max_cm)))
        .take(MAX_MAP_BOXES)
        .collect()
}

fn vector(field: &str) -> Option<[f64; 3]> {
    let mut parts = field.split(',');
    let mut result = [0.0; 3];
    for component in &mut result {
        *component = parts
            .next()?
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite())?;
    }
    parts.next().is_none().then_some(result)
}

/// 序列为 Roll / Pitch / Yaw（度），矩阵每行是一个世界轴在三个局部轴上的投影。
fn rotation_rows([roll, pitch, yaw]: [f64; 3]) -> [[f64; 3]; 3] {
    let (sr, cr) = roll.to_radians().sin_cos();
    let (sp, cp) = pitch.to_radians().sin_cos();
    let (sy, cy) = yaw.to_radians().sin_cos();
    [
        [cp * cy, sr * sp * cy - cr * sy, -cr * sp * cy - sr * sy],
        [cp * sy, sr * sp * sy + cr * cy, -cr * sp * sy + sr * cy],
        [sp, -sr * cp, cr * cp],
    ]
}

fn object_bounds(obj: &MapObject, map_scale: f64) -> Option<ReplayMapBox> {
    let MapObject::Transform {
        kind,
        name,
        mesh,
        location,
        scale,
        rotation,
    } = obj
    else {
        return None;
    };
    let mesh = match (kind.as_str(), name.as_str()) {
        ("brush", "Default" | "DefaultNoCollision") => mesh.as_deref()?,
        ("prop", "TimmyCrate") => "TimmyCrate",
        _ => return None,
    };
    // 拼接墙板与地板给出局部基准。Cube 从角点起算，圆柱和箱体以底面中心为轴心。
    // TimmyCrate 的两排间距 1760 / 8.8、1728 / 8.64 均给出 200 单位边长。
    let (pivot, base) = match mesh {
        "Cube" => ([1.0; 3], 100.0),
        "Cylinder" | "TruncatedPyramid" => ([0.0, 0.0, 1.0], 100.0),
        "Sphere" => ([0.0; 3], 100.0),
        "TimmyCrate" if kind == "prop" => ([0.0, 0.0, 1.0], 200.0),
        _ => return None,
    };
    let pos = vector(location)?;
    let angles = vector(rotation)?;
    // 超过 2^53 时连相邻整数度都无法区分。零旋转仍是合法的单位变换。
    if angles.iter().any(|v| v.abs() >= (1u64 << 53) as f64) {
        return None;
    }
    // 负缩放表示镜像，保留轴心的符号；支撑半径取绝对值。零或下溢轴不能构成实体。
    let scale = vector(scale)?;
    if scale.iter().any(|v| !v.is_normal()) {
        return None;
    }
    let half = scale.map(|v| v * base * 0.5);
    if half.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let mut min = [0.0; 3];
    let mut max = [0.0; 3];
    for (axis, row) in rotation_rows(angles).into_iter().enumerate() {
        let [x, y, z] = std::array::from_fn(|i| row[i] * half[i]);
        let center = pos[axis] + x * pivot[0] + y * pivot[1] + z * pivot[2];
        // 将局部半轴投影到世界轴。圆面取椭圆支撑半径，斜面按外接盒近似。
        let radius = match mesh {
            "Cylinder" => x.hypot(y) + z.abs(),
            "Sphere" => x.hypot(y).hypot(z),
            _ => x.abs() + y.abs() + z.abs(),
        };
        min[axis] = (center - radius) * map_scale;
        max[axis] = (center + radius) * map_scale;
    }
    let b = finalize_brush(min, max)?;
    (0..3).all(|i| b.min_cm[i] < b.max_cm[i]).then_some(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn object_bounds(obj: &Value, map_scale: f64) -> Option<ReplayMapBox> {
        super::object_bounds(&serde_json::from_value(obj.clone()).ok()?, map_scale)
    }

    fn cube(rotation: &str) -> Value {
        json!({"type":"brush","mesh":"Cube","location":"10,20,30","rotation":rotation,"scale":"1, 2, 3"})
    }

    #[test]
    fn corner_pivot_and_rotations_apply_before_world_scale() {
        for (angles, min, max) in [
            ("0,0,0", [20, 40, 60], [220, 440, 660]),
            ("0,0,90", [-380, 40, 60], [20, 240, 660]),
            ("90,0,0", [20, 40, -340], [220, 640, 60]),
            ("0,90,0", [-580, 40, 60], [20, 440, 260]),
            ("0,0,45", [-263, 40, 60], [161, 464, 660]),
        ] {
            let b = object_bounds(&cube(angles), 2.0).unwrap();
            assert_eq!((b.min_cm, b.max_cm), (min, max), "{angles}");
        }
    }

    #[test]
    fn curved_mesh_and_tiled_prop_use_distinct_pivots() {
        let mut obj = cube("0,0,0");
        obj["mesh"] = json!("Cylinder");
        let b = object_bounds(&obj, 1.0).unwrap();
        assert_eq!((b.min_cm, b.max_cm), ([-40, -80, 30], [60, 120, 330]));
        obj["mesh"] = json!("Sphere");
        let b = object_bounds(&obj, 1.0).unwrap();
        assert_eq!((b.min_cm, b.max_cm), ([-40, -80, -120], [60, 120, 180]));
        let panel = json!({"type":"prop","name":"TimmyCrate","location":"3616,708,1216","scale":"8.8,0.64,8.8","rotation":"0,0,90"});
        let b = object_bounds(&panel, 1.0).unwrap();
        assert_eq!(
            (b.min_cm, b.max_cm),
            ([3552, -172, 1216], [3680, 1588, 2976])
        );
    }

    #[test]
    fn invalid_objects_do_not_poison_valid_neighbors() {
        let valid = cube("0,0,0");
        let mut objects = vec![valid.clone(), valid.clone(), Value::Null];
        for (k, v) in [
            ("type", "gameObject"),
            ("name", "Clip"),
            ("mesh", "Tube"),
            ("location", "19999,0,0"),
            ("rotation", "NaN,0,0"),
            ("scale", "1,2"),
            ("scale", "0,1,1"),
            ("scale", "1,2,3,4"),
            ("scale", "1e308,1,1"),
        ] {
            let mut bad = valid.clone();
            bad[k] = json!(v);
            assert!(object_bounds(&bad, 1.0).is_none());
            objects.push(bad);
        }
        for version in ["0.0.7", "1.0.0"] {
            let doc = json!({"version":version,"objects":objects}).to_string();
            let text = format!("MapScale=2\n[map data]\r\n{doc}\n[Other]\nX=1");
            let boxes = super::super::parse_sce_map_boxes(&text);
            assert_eq!(boxes.len(), 1);
            assert_eq!(boxes[0].min_cm, [20, 40, 60]);
            assert_eq!(parse(&format!("{doc}\0\u{e}\u{16}"), 2.0), boxes);
            assert!(parse(&format!("{doc}garbage"), 2.0).is_empty());
            assert!(parse(&doc[..doc.len() - 1], 1.0).is_empty());
            assert!(parse(&doc.replace(version, "9.0.0"), 1.0).is_empty());
        }
    }

    #[test]
    fn adjacent_walls_join_the_scaled_floor_at_their_inside_faces() {
        // 对照编辑器导出的角点布局：南北墙沿相反方向铺设，右墙绕 Z 轴转约 -90°。
        let data = json!({"version":"0.0.7","objects":[
            {"type":"brush","mesh":"Cube","location":"0,128,-8","rotation":"0,0,0","scale":"19.2,20.48,0.08"},
            {"type":"brush","mesh":"Cube","location":"1920,128,0","rotation":"0,0,180","scale":"19.2,0.08,10.8"},
            {"type":"brush","mesh":"Cube","location":"1920,2176,0","rotation":"0,0,-89.999939","scale":"20.48,0.08,10.8"},
            {"type":"brush","mesh":"Cube","location":"0,2176,0","rotation":"0,0,0","scale":"19.2,0.08,10.8"}
        ]});
        let boxes = parse(&data.to_string(), 4.0);
        assert_eq!(boxes.len(), 4);
        assert_eq!(boxes[0].min_cm, [0, 512, -32]);
        assert_eq!(boxes[0].max_cm, [7680, 8704, 0]);
        assert_eq!(boxes[1].max_cm[1], boxes[0].min_cm[1]);
        assert_eq!(boxes[2].min_cm[0], boxes[0].max_cm[0]);
        assert_eq!(boxes[3].min_cm[1], boxes[0].max_cm[1]);
        assert!(boxes[1..]
            .iter()
            .all(|b| b.min_cm[2] == 0 && b.max_cm[2] == 4320));
    }

    #[test]
    fn limits_unique_boxes_after_deduplication() {
        let objects: Vec<_> = (0..MAX_MAP_BOXES + 10)
            .map(|i| {
                let mut o = cube("0,0,0");
                o["location"] = json!(format!("{i},0,0"));
                o
            })
            .collect();
        let doc = json!({"version":"1.0.0","objects":objects});
        assert_eq!(parse(&doc.to_string(), 1.0).len(), MAX_MAP_BOXES);
    }
}
