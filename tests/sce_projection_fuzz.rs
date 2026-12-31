//! 固定种子、只读公开场景，其他输入全部在内存生成。不依赖 Steam 或游戏进程。
use kovaaks_telemetry::{
    collector::sce_map_loader::{
        is_valid_scenario_name, load_scenario_map, parse_sce_map_boxes, ScenarioMapStatus,
    },
    math::{
        kinematics::compute_kinematics,
        projection_3d::{
            active_bots, aim_unit_vector, angle_deg_to_sector_8way,
            compute_shape_normalized_radius, detect_and_project_shots, lock_intended_target,
            project_aim_onto_bot, select_bots_with_backtrack, sightline_angle_deg,
            target_pitch_yaw_deg, vec3_dot, vec3_norm, vec3_normalize, wrap_angle_deg,
            TargetProjection, ViewAlignedPlane,
        },
        submovement::{analyze_submovement, LandingType, SubmovementResult},
    },
    types::{replay_collider_kind as kind, ReplayMapBox},
    BotSnapshot, WorldFrameSnapshot as Frame,
};
use std::{collections::HashSet, path::Path};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn index(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn scalar(&mut self) -> f64 {
        match self.index(16) {
            0 => f64::NAN,
            1 => f64::INFINITY,
            2 => f64::NEG_INFINITY,
            3 => f64::MAX,
            4 => f64::MIN,
            5 => -0.,
            6 => f64::from_bits(1),
            7 => f64::from_bits(self.next()),
            8 => f32::from_bits(self.next() as u32) as f64,
            9 => f32::MAX as f64,
            10 => f32::MIN as f64,
            11 => 1e30,
            _ => (self.index(7201) as f64 - 3600.) / 10.,
        }
    }
}

const CUBE: &str =
    r#"{"type":"brush","mesh":"Cube","location":"10,20,30","rotation":"0,0,0","scale":"1,2,3"}"#;
const LEGACY: &str = "brush\nvertices\n-1 0 0\n2 5 0\nfaces\n";

fn json_map(objects: &str) -> String {
    format!("[Map Data]\n{{\"version\":\"1.0.0\",\"objects\":[{objects}]}}")
}

fn check_boxes(boxes: &[ReplayMapBox], solid: bool) {
    assert!(boxes.len() <= 1024);
    let mut seen = HashSet::new();
    for b in boxes {
        assert!(seen.insert((b.min_cm, b.max_cm)));
        assert!(b.surface_kind <= 3);
        for (lo, hi) in b.min_cm.into_iter().zip(b.max_cm) {
            assert!(-20_000 <= lo && lo <= hi && hi <= 20_000);
            assert!(!solid || lo < hi);
        }
    }
}

#[test]
fn public_fixtures_keep_order_coordinates_and_surface_kinds() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/scenarios");
    // 按原始顶点独立计算，逐盒依次折入 min、max 和 surface_kind。
    for (name, count, checksum) in [
        ("Air CELESTIAL No UFO Medium", 108, 14678926800336793264u64),
        (
            "Ascended Tracking 90 invincible fixed",
            36,
            14195601884407640064,
        ),
        ("Ascended Tracking 90 Small", 74, 10782805054168737814),
        ("Click and Move CS2", 19, 11305964239777213251),
        ("Close LS Easy Dodge", 10, 6965904559658947264),
        ("Narrow Strafe", 21, 15844041661031353373),
        ("Smoothbot Click CRIT", 28, 13487507287791290592),
    ] {
        let data = std::fs::read(root.join(format!("{name}.sce"))).unwrap();
        let boxes = parse_sce_map_boxes(&String::from_utf8_lossy(&data));
        check_boxes(&boxes, false);
        assert_eq!(boxes.len(), count, "{name}");
        let actual = boxes
            .iter()
            .flat_map(|b| {
                b.min_cm
                    .into_iter()
                    .chain(b.max_cm)
                    .chain([b.surface_kind as i32])
            })
            .fold(0u64, |hash, v| hash.wrapping_mul(31).wrapping_add(v as u64));
        assert_eq!(actual, checksum, "{name}");
    }
}

#[test]
fn invalid_names_cannot_alias_real_scenarios_or_cached_hits() {
    let game = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    // Windows 的 Scenarios 对应现有小写目录，先填充缓存再用尾空格尝试命中。
    #[cfg(windows)]
    assert_eq!(
        load_scenario_map(Some(&game), "Narrow Strafe").status,
        ScenarioMapStatus::Parsed
    );
    for bad in [
        "",
        " ",
        ".",
        "..",
        "---",
        "../Narrow Strafe",
        r"..\Narrow Strafe",
        r"\Narrow Strafe",
        r"C:\Narrow Strafe",
        "D:Narrow Strafe",
        "/Narrow Strafe",
        r"\\host\share\file",
        r"\\?\C:\map",
        r"\\.\NUL",
        "Narrow\0 Strafe",
        "Narrow Strafe.",
        "Narrow Strafe ",
        "Narrow Strafe\u{3000}",
        "Narrow Strafe:stream",
        "Narrow\" Strafe",
        "CON",
        "prn.SCE",
        "Nul .txt",
        "aux",
        "CONOUT$",
        "conin$.sce",
        "com1",
        "LPT9.a",
        "COM¹",
        "Lpt²",
        "COM³.foo",
        "  CON",
        "a\tb",
    ] {
        assert!(!is_valid_scenario_name(bad), "{bad:?}");
        let result = load_scenario_map(Some(&game), bad);
        assert_eq!(result.status, ScenarioMapStatus::NotFound);
        assert!(result.boxes.is_empty());
    }
    for good in [
        "1wall 6targets small",
        "COM10",
        "中文靶场",
        "AUXiliary",
        "v1.2 (A-B)",
    ] {
        assert!(is_valid_scenario_name(good));
    }
    assert!(!is_valid_scenario_name(&"a".repeat(256)));
}

#[test]
fn damaged_vertices_discard_the_entire_brush_even_at_eof() {
    let expected = parse_sce_map_boxes(&format!("[Map Data]\n{LEGACY}"));
    assert_eq!(expected.len(), 1);
    assert_eq!(expected[0].max_cm, [2, 5, 0]);
    for bad in [
        "1 2",
        "1 2 3 4",
        "\"2 1 1",
        "0 1,2 3",
        "NaN 0 0",
        "-inf 0 0",
        "1e30 0 0",
        "1e400 0 0",
        "vertices",
        "0 0 \0",
    ] {
        let brush = format!("[Map Data]\nbrush\nvertices\n0 0 0\n8 8 8\n{bad}");
        assert!(parse_sce_map_boxes(&brush).is_empty(), "{bad}");
        assert_eq!(
            parse_sce_map_boxes(&format!("{brush}\nfaces\n{LEGACY}")),
            expected
        );
    }
    let mut bytes = vec![0xff, 0xfe, 0, 0];
    bytes.extend_from_slice(b"\nMapScale=2\r\n[Map Data]\r\nbrush\nvertices\n-0 0 0\n3 4 5");
    assert_eq!(
        parse_sce_map_boxes(&String::from_utf8_lossy(&bytes))[0].max_cm,
        [6, 8, 10]
    );
    assert_eq!(
        parse_sce_map_boxes(&format!("\u{feff}MapScale=3\n[Map Data]\n{LEGACY}"))[0].min_cm,
        [-3, 0, 0]
    );
}

#[test]
fn ambiguous_json_geometry_is_local_and_valid_transforms_keep_their_pivots() {
    let expected = parse_sce_map_boxes(&json_map(CUBE));
    assert_eq!(expected.len(), 1);
    assert_eq!(
        (expected[0].min_cm, expected[0].max_cm),
        ([10, 20, 30], [110, 220, 330])
    );
    for bad in [
        CUBE.replace("\"type\"", "\"name\":false,\"type\""),
        CUBE.replace("\"type\"", "\"name\":null,\"type\""),
        CUBE.replace("\"type\"", "\"scale\":\"0,0,0\",\"type\""),
        CUBE.replace("\"type\"", r#""\u0074ype":"prop","type""#),
        CUBE.replace("1,2,3", "-0.0,1,2"),
        CUBE.replace("0,0,0", "1e30,0,0"),
        CUBE.replace("0,0,0", "45,45,45")
            .replace("1,2,3", "5e-324,1,2"),
        CUBE.replace("10,20,30", "NaN,1,1"),
        CUBE.replace("10,20,30", "-3.4028235e38,1,1"),
        r#"["brush","Default","Cube","10,20,30","1,2,3","0,0,0"]"#.into(),
    ] {
        assert!(parse_sce_map_boxes(&json_map(&bad)).is_empty(), "{bad}");
        assert_eq!(
            parse_sce_map_boxes(&json_map(&format!("{bad},{CUBE}"))),
            expected
        );
    }
    let rotated = CUBE.replace("0,0,0", "0,0,90");
    let doc = json_map(&rotated)
        .replace("\n{", "\n\u{feff}{")
        .replace("1.0.0", "0.0.7");
    let b = parse_sce_map_boxes(&format!("MapScale=2\n{doc}\0binary"))[0];
    assert_eq!((b.min_cm, b.max_cm), ([-380, 40, 60], [20, 240, 660]));
    let mirrored = parse_sce_map_boxes(&json_map(&CUBE.replace("1,2,3", "-1,2,3")))[0];
    assert_eq!(
        (mirrored.min_cm, mirrored.max_cm),
        ([-90, 20, 30], [10, 220, 330])
    );
    let valid = json_map(CUBE);
    for malformed in ["null", "false", "\"[]\"", "{}", "42"] {
        let invalid = valid.replace(&format!("[{CUBE}]"), malformed);
        assert!(parse_sce_map_boxes(&invalid).is_empty());
    }
    for suffix in ["[", "[]", "[Next", "[Next]junk", "\"", "false"] {
        assert!(parse_sce_map_boxes(&format!("{valid}{suffix}")).is_empty());
    }
    for i in 0..valid.len() {
        assert!(parse_sce_map_boxes(&valid[..i]).is_empty());
    }
    assert!(
        parse_sce_map_boxes(&valid.replace("\"objects\"", "\"objects\":[],\"objects\"")).is_empty()
    );
    let extra = valid.replace("\"objects\"", r#""":"\"[{}]\\","objects""#);
    assert_eq!(
        parse_sce_map_boxes(&format!("{extra}\n[Other]\nx=y")),
        expected
    );
}

#[test]
fn bounds_apply_before_geometry_allocation_and_after_deduplication() {
    let vertices = "0 0 0\n1 1 1\n".repeat(50_000);
    let many = format!("[Map Data]\nbrush\nvertices\n{vertices}20 30 40\n");
    assert_eq!(parse_sce_map_boxes(&many)[0].max_cm, [20, 30, 40]);
    assert!(parse_sce_map_boxes(&format!("{many}0 NaN 0")).is_empty());
    let doc = json_map(CUBE);
    for meta in [
        format!("{}0{}", "[".repeat(4096), "]".repeat(4096)),
        format!("[{}1]", "0,".repeat(262_144)),
        format!("{{{}\"last\":0}}", "\"key\":1,".repeat(262_144)),
    ] {
        let text = doc.replace("\"objects\"", &format!("\"ignored\":{meta},\"objects\""));
        assert!(parse_sce_map_boxes(&text).is_empty());
    }
    assert!(parse_sce_map_boxes(&format!("{doc}{}", " ".repeat(16 * 1024 * 1024))).is_empty());
    let mut legacy = String::from("[Map Data]\n");
    let mut objects = Vec::new();
    for x in 0..1100 {
        let object = CUBE.replace("10,20,30", &format!("{x},20,30"));
        objects.extend([object.clone(), object]);
        legacy.push_str(
            &format!("brush\nvertices\n{x} 20 30\n{} 220 330\nfaces\n", x + 100).repeat(2),
        );
    }
    let json = parse_sce_map_boxes(&json_map(&objects.join(",")));
    assert_eq!(json.len(), 1024);
    assert_eq!(json, parse_sce_map_boxes(&legacy));
    check_boxes(&json, true);
}

#[test]
fn seeded_map_and_path_mutations() {
    let mut rng = Rng(0x5ce7_2026_dead_beef);
    let forbidden = [
        "../", "\\", ":", "\0", "/", "|", "?", "*", "\"", "<", "\r", ">",
    ];
    for i in 0..2048 {
        let x = rng.scalar();
        let name = format!(
            "Room{i}{}{}",
            forbidden[rng.index(forbidden.len())],
            rng.next()
        );
        assert!(!is_valid_scenario_name(&name));
        let mut text = format!(
            "MapScale={}\n[Map Data]\nbrush\nvertices\n0 0 0\n{x} -1 25\nfaces\n{LEGACY}",
            rng.scalar()
        );
        if i % 3 == 0 {
            text.truncate(rng.index(text.len()));
        }
        let boxes = parse_sce_map_boxes(&text);
        check_boxes(&boxes, false);
        assert_eq!(boxes, parse_sce_map_boxes(&text));
        let field = ["10,20,30", "1,2,3", "0,0,0"][rng.index(3)];
        let mutated = CUBE.replace(field, &format!("{x},{},{}", rng.scalar(), rng.scalar()));
        let mut doc = json_map(&format!("{mutated},null,{CUBE}"));
        if i % 2 == 0 {
            let j = rng.index(doc.len());
            doc.insert(
                j,
                ['"', '[', '\\', '\0', '}', ',', '\u{fffd}'][rng.index(7)],
            );
        }
        let boxes = parse_sce_map_boxes(&doc);
        check_boxes(&boxes, true);
        assert_eq!(boxes, parse_sce_map_boxes(&doc));
        if i % 2 != 0 {
            assert!(boxes
                .iter()
                .any(|b| b.min_cm == [10, 20, 30] && b.max_cm == [110, 220, 330]));
        }
    }
}

const SECTORS: [&str; 8] = ["E", "NE", "N", "NW", "W", "SW", "S", "SE"];
const ORIGIN: [f32; 3] = [0.; 3];

fn bot() -> BotSnapshot {
    BotSnapshot {
        actor_id: 1,
        pos: [1000., 0., 0.],
        radius: 10.,
        health: 100.,
        max_health: 100.,
        ..Default::default()
    }
}

fn frame(t: f64, fired: u32, hit: u32) -> Frame {
    let mut f = Frame {
        timestamp_ms: t,
        shots_fired_total: fired,
        shots_hit_total: hit,
        active_bots_count: 1,
        ..Default::default()
    };
    f.bots[0] = bot();
    f
}

fn check_projection(p: TargetProjection) {
    assert!(p
        .target_pos
        .iter()
        .chain(&p.target_vel)
        .all(|x| x.is_finite()));
    assert!([
        p.target_dist_cm,
        p.target_radius_cm,
        p.target_half_height_cm
    ]
    .into_iter()
    .all(|x| x > 0. && x.is_finite()));
    assert!([
        p.u_norm,
        p.v_norm,
        p.r_norm,
        p.delta_yaw_deg,
        p.delta_pitch_deg
    ]
    .into_iter()
    .all(f32::is_finite));
    assert!((0.0..=180.).contains(&p.angle_to_center_deg));
    assert!(p.r_norm >= 0.);
    if p.angle_to_center_deg >= 90. {
        assert!(p.r_norm > 1.5);
    }
}

fn check_basis(plane: ViewAlignedPlane) {
    assert!(plane.distance > 0. && plane.distance.is_finite());
    let basis = [plane.normal, plane.right, plane.up];
    for (i, v) in basis.into_iter().enumerate() {
        assert!((vec3_norm(v) - 1.).abs() < 1e-12);
        assert!(vec3_dot(v, basis[(i + 1) % 3]).abs() < 1e-12);
    }
}

#[test]
fn angular_boundaries_and_degenerate_directions() {
    for angle in [-540., -180., 180., 540.] {
        assert_eq!(wrap_angle_deg(angle), 180.);
        assert_eq!(angle_deg_to_sector_8way(angle), "W");
    }
    assert_eq!(wrap_angle_deg(1e12), -80.);
    assert_eq!(wrap_angle_deg(-0.), 0.);
    assert_eq!(angle_deg_to_sector_8way(-0.), "E");
    assert_eq!(angle_deg_to_sector_8way(22.5), "NE");
    assert_eq!(angle_deg_to_sector_8way(-22.5), "E");
    for angle in [1e308, -1e308, f64::MAX, f64::MIN] {
        let wrapped = wrap_angle_deg(angle);
        assert!(wrapped > -180. && wrapped <= 180.);
        assert_eq!(
            angle_deg_to_sector_8way(angle),
            angle_deg_to_sector_8way(wrapped)
        );
    }
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(angle_deg_to_sector_8way(bad), "E");
        assert!(wrap_angle_deg(bad).is_nan());
        assert_eq!(vec3_normalize([0., bad, 0.]), [1., 0., 0.]);
        let rot = [0., bad as f32, 0.];
        assert_eq!(aim_unit_vector(rot), [1., 0., 0.]);
        assert!(project_aim_onto_bot(ORIGIN, rot, &bot()).is_none());
        assert_eq!(target_pitch_yaw_deg(rot, ORIGIN), (0., 0.));
        assert_eq!(sightline_angle_deg(ORIGIN, rot, bot().pos), 180.);
        assert!(ViewAlignedPlane::build(rot, bot().pos).is_none());
    }
    let frames = [
        frame(0., 0, 0),
        Frame {
            cam_rot: [0., f32::NAN, 0.],
            ..frame(2., 0, 0)
        },
        Frame {
            cam_rot: [0., 42., 0.],
            ..frame(4., 0, 0)
        },
    ];
    assert_eq!(compute_kinematics(&frames).unwrapped_yaw_deg[2], 42.);
    assert_eq!(vec3_normalize([0.; 3]), [1., 0., 0.]);
    assert_eq!(vec3_normalize([0., f64::from_bits(1), 0.]), [0., 1., 0.]);
    let huge = vec3_normalize([f64::MAX, f64::MIN, 0.]);
    assert!((vec3_norm(huge) - 1.).abs() < 1e-12 && huge[0] == -huge[1]);
    assert_eq!(target_pitch_yaw_deg(ORIGIN, ORIGIN), (0., 0.));
    assert!(ViewAlignedPlane::build(ORIGIN, ORIGIN).is_none());
    for sign in [-1., 1.] {
        let vertical = BotSnapshot {
            pos: [0., 0., sign * 1000.],
            ..bot()
        };
        check_basis(ViewAlignedPlane::build(ORIGIN, vertical.pos).unwrap());
        assert_eq!(
            target_pitch_yaw_deg(ORIGIN, vertical.pos).0,
            sign as f64 * 90.
        );
        let p = project_aim_onto_bot(ORIGIN, [sign * 90., 123., 0.], &vertical).unwrap();
        assert!(p.r_norm < 1e-6);
    }
}

#[test]
fn invalid_colliders_cannot_look_like_center_hits() {
    for k in [kind::BOX, kind::SPHERE, kind::CAPSULE, u8::MAX] {
        for bad in [0., -0., -1., f64::INFINITY, f64::NAN] {
            for (r, h) in [(bad, 1.), (1., bad)] {
                let n = compute_shape_normalized_radius(0., 0., r, h, k);
                assert!(n.is_finite() && n > 1.);
            }
            let invalid = BotSnapshot {
                radius: bad as f32,
                ..bot()
            };
            assert!(project_aim_onto_bot(ORIGIN, ORIGIN, &invalid).is_none());
        }
        for x in [f64::NAN, f64::INFINITY, f64::MAX] {
            let n = compute_shape_normalized_radius(x, 0., 1., 2., k);
            assert!(n.is_finite() && n > 1.);
        }
    }
    assert_eq!(
        compute_shape_normalized_radius(3., 4., 1., 1., kind::SPHERE),
        5.
    );
    assert_eq!(
        compute_shape_normalized_radius(1e200, 0., 1., 1., kind::SPHERE),
        1e200
    );
    assert_eq!(
        compute_shape_normalized_radius(0.9, 0.9, 1., 1., kind::BOX),
        0.9
    );
    assert_eq!(
        compute_shape_normalized_radius(0., 1., 1., 3., kind::CAPSULE),
        1.
    );
    let flat = BotSnapshot {
        half_height: -1.,
        ..bot()
    };
    assert!(project_aim_onto_bot(ORIGIN, ORIGIN, &flat).is_none());
    let center = project_aim_onto_bot(ORIGIN, ORIGIN, &bot()).unwrap();
    assert_eq!(center.target_half_height_cm, 10.);
    assert_eq!(center.r_norm, 0.);
    let right = project_aim_onto_bot(ORIGIN, [0., 45., 0.], &bot()).unwrap();
    assert_eq!((right.u_norm, right.v_norm, right.r_norm), (100., 0., 100.));
    check_projection(project_aim_onto_bot(ORIGIN, [0., 180., 0.], &bot()).unwrap());
}

#[test]
fn seeded_vectors_planes_and_projection() {
    let mut rng = Rng(0x703d_1190_deca_fbad);
    for i in 0..4096 {
        let angle = rng.scalar();
        assert!(SECTORS.contains(&angle_deg_to_sector_8way(angle)));
        if angle.is_finite() {
            let w = wrap_angle_deg(angle);
            assert!(w > -180. && w <= 180.);
            assert_eq!(wrap_angle_deg(w), w);
        }
        let v = [angle, rng.scalar(), rng.scalar()];
        assert!((vec3_norm(vec3_normalize(v)) - 1.).abs() < 1e-12);
        let rot = v.map(|x| x as f32);
        assert!((vec3_norm(aim_unit_vector(rot)) - 1.).abs() < 1e-12);
        let k = rng.index(4) as u8;
        let n = compute_shape_normalized_radius(v[0], v[1], v[2], rng.scalar(), k);
        assert!(n.is_finite() && n >= 0.);
        let mut b = BotSnapshot {
            collider_kind: k,
            ..bot()
        };
        if i % 4 != 0 {
            b.pos[rng.index(3)] = rng.scalar() as f32;
            b.radius = rng.scalar() as f32;
            b.half_height = rng.scalar() as f32;
        }
        let (pitch, yaw) = target_pitch_yaw_deg(ORIGIN, b.pos);
        assert!((-90.0..=90.).contains(&pitch) && (-180.0..=180.).contains(&yaw));
        let angle = sightline_angle_deg(ORIGIN, rot, b.pos);
        assert!((0.0..=180.).contains(&angle));
        if let Some(plane) = ViewAlignedPlane::build(ORIGIN, b.pos) {
            check_basis(plane);
        }
        if let Some(p) = project_aim_onto_bot(ORIGIN, rot, &b) {
            assert_eq!(p.angle_to_center_deg, angle as f32);
            check_projection(p);
        }
    }
}

#[test]
fn lock_skips_unprojectable_candidates_and_stale_indices() {
    assert!(select_bots_with_backtrack(&[], usize::MAX).is_empty());
    assert!(lock_intended_target(&[], 0, &[bot()]).is_none());
    assert!(detect_and_project_shots(&[]).is_empty());
    let mut frames = [frame(0., 0, 0), frame(2., 1, 0)];
    let other = BotSnapshot {
        actor_id: 2,
        pos: [1000., 30., 0.],
        ..bot()
    };
    assert!(detect_and_project_shots(&frames[..1]).is_empty());
    assert!(lock_intended_target(&frames, usize::MAX, &[other]).is_none());
    for bad in [
        BotSnapshot {
            pos: ORIGIN,
            ..bot()
        },
        BotSnapshot {
            pos: [f32::MAX; 3],
            ..bot()
        },
        BotSnapshot {
            radius: 0.,
            ..bot()
        },
        BotSnapshot {
            vel: [f32::NAN; 3],
            ..bot()
        },
    ] {
        for f in &mut frames {
            f.active_bots_count = u8::MAX;
            f.bots[0] = bad;
            f.bots[1] = other;
        }
        assert_eq!(active_bots(&frames[0]).len(), 16);
        assert!(lock_intended_target(&frames, 1, &[bad]).is_none());
        let shots = detect_and_project_shots(&frames);
        assert_eq!(shots.len(), 1);
        assert_eq!(shots[0].projection.actor_id, 2);
    }
    let mut broken = frame(f64::NAN, 0, 0);
    broken.cam_rot = [f32::NAN; 3];
    broken.cam_pos = broken.cam_rot;
    broken.bots[0].pos = broken.cam_pos;
    assert!(detect_and_project_shots(&[
        broken,
        Frame {
            shots_fired_total: 1,
            ..broken
        }
    ])
    .is_empty());
}

#[test]
fn counters_restart_after_a_broken_time_axis_even_without_a_counter_sample() {
    for (time, gap) in [(0., false), (-1., false), (f64::NAN, false), (1., true)] {
        for readable in [true, false] {
            let broken = Frame {
                capture_gap: gap,
                weapon_counter_valid: readable,
                ..frame(time, 1, 1)
            };
            let frames = [frame(0., 0, 0), broken, frame(2., 1, 1), frame(4., 2, 1)];
            let shots = detect_and_project_shots(&frames);
            assert_eq!(shots.len(), 1);
            assert_eq!(shots[0].frame_idx, 3);
            assert!(!shots[0].is_hit);
        }
    }
}

#[test]
fn discontinuities_block_approach_backtracking_and_hit_transfer() {
    let mut a = frame(0., 0, 0);
    let mut b = frame(2., 1, 0);
    a.cam_rot[1] = -10.;
    let other = BotSnapshot {
        actor_id: 2,
        pos: [1000., 25., 0.],
        ..bot()
    };
    a.bots[0].pos[1] = -10.;
    a.bots[1] = other;
    a.active_bots_count = 2;
    b.bots[0] = other;
    let candidates = active_bots(&a);
    assert_eq!(
        lock_intended_target(&[a, b], 1, candidates)
            .unwrap()
            .actor_id,
        2
    );
    for t in [-1., 0., 2.] {
        let interrupted = Frame {
            timestamp_ms: t,
            capture_gap: t == 2.,
            ..b
        };
        assert_eq!(
            lock_intended_target(&[a, interrupted], 1, candidates)
                .unwrap()
                .actor_id,
            1
        );
        assert_eq!(select_bots_with_backtrack(&[a, interrupted], 1).len(), 1);
    }
    for (t, gap) in [(3., false), (4., false), (5., true)] {
        let frames = [
            frame(0., 0, 0),
            frame(2., 1, 0),
            frame(4., 1, 0),
            Frame {
                capture_gap: gap,
                ..frame(t, 1, 1)
            },
        ];
        assert!(!detect_and_project_shots(&frames)[0].is_hit);
        let frames = [
            frame(0., 0, 0),
            frame(4., 0, 1),
            Frame {
                capture_gap: gap,
                ..frame(t, 0, 1)
            },
            frame(8., 1, 1),
        ];
        assert!(!detect_and_project_shots(&frames)[0].is_hit);
    }
    let normal = [
        frame(0., 0, 0),
        frame(2., 0, 1),
        frame(4., 1, 1),
        frame(6., 2, 1),
    ];
    let shots = detect_and_project_shots(&normal);
    assert_eq!(shots.len(), 2);
    assert!(shots[0].is_hit && !shots[1].is_hit);
    let mut overlap = [frame(0., 0, 0), frame(2., 1, 1)];
    for f in &mut overlap {
        f.bots[1] = BotSnapshot {
            actor_id: 2,
            ..bot()
        };
        f.active_bots_count = 2;
    }
    overlap[1].bots[1].health = f32::NEG_INFINITY;
    assert_eq!(detect_and_project_shots(&overlap)[0].projection.actor_id, 1);
}

fn check_sub(s: &SubmovementResult, len: usize) {
    let indices = [
        s.segment_start_idx,
        s.move_onset_idx,
        s.peak_vel_idx,
        s.primary_end_idx,
        s.settle_idx,
        s.shot_idx,
    ];
    assert!(indices.is_sorted() && s.shot_idx < len.max(1));
    let times = [
        s.ttfm_ms,
        s.primary_flick_ms,
        s.micro_corr_ms,
        s.trigger_delay_ms,
    ];
    assert!(times.iter().all(|v| v.is_finite() && *v >= 0.));
    assert!(times.iter().sum::<f32>() <= 2000.001);
    assert!([
        s.flick_angle_deg,
        s.peak_angular_velocity_deg_s,
        s.landing_ratio,
        s.overshoot_magnitude_deg,
        s.undershoot_magnitude_deg
    ]
    .into_iter()
    .all(f32::is_finite));
    assert!((0.0..=1.).contains(&s.path_eff));
    assert!(s
        .onset_offset_deg
        .is_none_or(|v| v.into_iter().all(f32::is_finite)));
    assert!(s.ballistic_angle_bias_deg.is_none_or(f32::is_finite));
    if s.valid {
        assert!(len > 0 && SECTORS.contains(&s.direction_sector.as_str()));
    } else {
        assert!(s.direction_sector.is_empty() && !s.has_path);
        assert_eq!(indices, [s.shot_idx; 6]);
        assert_eq!(times, [0.; 4]);
    }
}

#[test]
fn unavailable_samples_are_distinct_from_stationary_or_short_paths() {
    let frames = [frame(0., 0, 0), frame(2., 1, 1)];
    let kin = compute_kinematics(&frames);
    for (input, start, shot) in [
        (&frames[..0], 0, 0),
        (&frames[..], 0, usize::MAX),
        (&frames[..], usize::MAX, 1),
        (&frames[..1], 0, 1),
    ] {
        let s = analyze_submovement(input, &kin, start, shot, bot().pos, 10., 1000.);
        check_sub(&s, input.len());
        assert!(!s.valid);
    }
    for n in 1..=2 {
        let s = analyze_submovement(&frames[..n], &kin, 0, n - 1, bot().pos, 10., 1000.);
        check_sub(&s, n);
        assert!(s.valid && !s.has_path);
        assert_eq!(s.peak_angular_velocity_deg_s, 0.);
        assert_eq!(s.landing_type, LandingType::OnTarget);
    }
    for i in 0..6 {
        let mut short = kin.clone();
        let cols = [
            &mut short.timestamps_ms,
            &mut short.pitch_deg,
            &mut short.unwrapped_yaw_deg,
            &mut short.pitch_vel_deg_s,
            &mut short.yaw_eff_vel_deg_s,
            &mut short.angular_speed_deg_s,
        ];
        cols[i].truncate(1);
        let s = analyze_submovement(&frames, &short, 0, 1, bot().pos, 10., 1000.);
        assert!(!s.valid);
        check_sub(&s, 1);
    }
    for bad in [
        f64::MAX,
        f64::MIN,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        let mut broken = kin.clone();
        broken.angular_speed_deg_s[1] = bad;
        let s = analyze_submovement(&frames, &broken, 0, 1, bot().pos, 10., 1000.);
        assert!(!s.valid);
        check_sub(&s, 2);
    }
    let mut overflow = kin.clone();
    // 落点偏移可表示，但除以 0.5° 后的落点比例无法缩窄为 f32。
    overflow.unwrapped_yaw_deg = vec![0.5, f32::MAX as f64];
    let s = analyze_submovement(&frames, &overflow, 0, 1, bot().pos, 10., 1000.);
    check_sub(&s, 2);
    assert!(!s.valid);
    let shots = detect_and_project_shots(&frames);
    assert_eq!(shots.len(), 1);
    let (flicks, ..) =
        kovaaks_telemetry::analytics::flick_analyzer::analyze_flicks(&frames, &overflow, &shots);
    assert!(flicks.is_empty(), "不可用的占位值不得进入拉枪汇总");
}

#[test]
fn time_reversal_stops_history_and_clean_linear_motion_is_preserved() {
    for t in [0., -1., f64::from_bits(1), 2.] {
        let frames = [frame(0., 0, 0), frame(t, 1, 1)];
        let kin = compute_kinematics(&frames);
        let s = analyze_submovement(&frames, &kin, 0, 1, bot().pos, 10., 1000.);
        assert!(s.valid);
        assert_eq!(s.segment_start_idx, usize::from(t <= 0.));
        check_sub(&s, 2);
    }
    let mut frames = [frame(0., 0, 0), frame(2., 0, 0), frame(4., 1, 1)];
    frames[0].cam_rot[1] = -10.;
    frames[1].cam_rot[1] = -5.;
    let mut kin = compute_kinematics(&frames);
    let s = analyze_submovement(&frames, &kin, 0, 2, bot().pos, 10., 1000.);
    assert!(s.valid && s.has_path);
    assert_eq!(
        (s.path_eff, s.flick_angle_deg, s.landing_ratio),
        (1., 10., 1.)
    );
    assert_eq!(
        (s.peak_angular_velocity_deg_s, s.primary_flick_ms),
        (2500., 4.)
    );
    assert_eq!(s.direction_sector, "E");
    assert_eq!(s.landing_type, LandingType::OnTarget);
    for time in [4., 5., -1e300, f64::NAN] {
        kin.timestamps_ms[1] = time;
        let s = analyze_submovement(&frames, &kin, 0, 2, bot().pos, 10., 1000.);
        check_sub(&s, 3);
        assert!(s.valid);
        assert_eq!(s.segment_start_idx, 2);
    }
}

#[test]
fn seeded_shot_sequences_and_submovements() {
    let mut rng = Rng(0xbad5_eed7_0707_1c00);
    let (mut measured, mut projected) = (0, 0);
    for case in 0..2048 {
        let len = rng.index(17);
        let mut frames = Vec::with_capacity(len);
        for i in 0..len {
            let mut f = frame(2. * i as f64, (i / 3) as u32, (i / 6) as u32);
            f.cam_rot[1] = (i as f32 - len as f32) * 0.25;
            if case % 4 != 0 {
                match rng.index(12) {
                    0 => f.timestamp_ms = rng.scalar(),
                    1 => f.cam_pos[rng.index(3)] = rng.scalar() as f32,
                    2 => f.cam_rot[rng.index(2)] = rng.scalar() as f32,
                    3 => f.bots[0].pos = [rng.scalar() as f32; 3],
                    4 => f.bots[0].vel[1] = rng.scalar() as f32,
                    5 => f.bots[0].radius = rng.scalar() as f32,
                    6 => f.active_bots_count = rng.next() as u8,
                    7 => f.shots_fired_total = u32::MAX,
                    8 => f.shots_hit_total = u32::MAX,
                    9 => f.weapon_counter_valid = false,
                    10 => f.capture_gap = true,
                    _ => f.bots[0].half_height = rng.scalar() as f32,
                }
            }
            frames.push(f);
        }
        let shots = detect_and_project_shots(&frames);
        projected += shots.len();
        assert!(shots
            .windows(2)
            .all(|pair| pair[0].frame_idx < pair[1].frame_idx));
        for (i, shot) in shots.iter().enumerate() {
            assert_eq!(shot.shot_id as usize, i + 1);
            assert!((1..=16).contains(&shot.candidate_count));
            assert!(shot.timestamp_ms.is_finite());
            assert_eq!(frames[shot.frame_idx].timestamp_ms, shot.timestamp_ms);
            check_projection(shot.projection);
        }
        let mut kin = compute_kinematics(&frames);
        if len > 0 && case % 4 != 0 {
            let j = rng.index(len);
            match rng.index(8) {
                0 => kin.dt_sec = rng.scalar(),
                1 => kin.timestamps_ms[j] = rng.scalar(),
                2 => kin.pitch_deg[j] = rng.scalar(),
                3 => kin.unwrapped_yaw_deg[j] = rng.scalar(),
                4 => kin.angular_speed_deg_s[j] = rng.scalar(),
                5 => kin.yaw_eff_vel_deg_s[j] = rng.scalar(),
                6 => kin.pitch_vel_deg_s[j] = rng.scalar(),
                _ => kin.pitch_deg.truncate(j),
            }
        }
        let shot = if case % 7 == 1 {
            usize::MAX
        } else {
            len.saturating_sub(1)
        };
        let start = if case % 7 == 2 { rng.index(len + 2) } else { 0 };
        let s = analyze_submovement(&frames, &kin, start, shot, bot().pos, 10., 1000.);
        check_sub(&s, len.min(kin.pitch_deg.len()));
        measured += usize::from(s.valid);
    }
    assert!(measured > 500 && projected > 1000);
}
