//! 仅由 --ignored 单线程调用。路径、局名、分数、用户设置和截图均不进入结果。
//! 每个实例独立 egui 上下文，走生产 update_ui 与三角化，不含窗口、交换链、GPU。
use super::*;
use crate::gui::data::scan_sessions_recursive_one_level;
use crate::temp_util::StagingTempDir;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::hint::black_box;

mod charts;

const SIZE: Vec2 = Vec2::new(1440., 900.);
type Metrics = BTreeMap<&'static str, Vec<f64>>;

fn timed<T>(m: &mut Metrics, name: &'static str, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let value = black_box(f());
    let elapsed = start.elapsed().as_secs_f64() * 1000.;
    m.entry(name).or_default().push(elapsed);
    value
}

fn save(dir: &Path, case: &str, metrics: Metrics, meta: Value) {
    let file = fs::File::create_new(dir.join(format!("{case}.json"))).unwrap();
    serde_json::to_writer(
        file,
        &json!({"case": case, "metrics": metrics, "meta": meta}),
    )
    .unwrap();
    println!("已完成 {case}");
}

struct Bench {
    ctx: egui::Context,
    app: KovaaksCoachApp,
}

impl Bench {
    fn new(root: &Path, sessions: &Path, m: &mut Metrics) -> Self {
        // 注入隔离的设置根目录，不读取副本旁的用户设置，不启动真实官方记录扫描。
        let settings = AppSettings {
            include_official_history: false,
            onboarding_completed: true,
            enable_animations: false,
            kovaaks_game_dir: root.to_string_lossy().into_owned(),
            ..Default::default()
        };
        save_app_settings(root, &settings).unwrap();
        let shared = Arc::new(Mutex::new(AppSharedState {
            data_root: root.to_owned(),
            ..Default::default()
        }));
        let ctx = egui::Context::default();
        let mut app = timed(m, "init_ms", || {
            KovaaksCoachApp::new_with_ctx(&ctx, shared, sessions.to_owned())
        });
        assert!(app.data_root == root && app.sessions_dir == sessions);
        assert!(!app.onboarding.open && !app.settings.include_official_history);
        // 副本只用于读对局，后续训练目标轮询等工作区操作一律留在临时目录。
        app.data_save_dir = root.to_owned();
        app.coach_export_page.reload_state(root);
        Self { ctx, app }
    }

    fn update(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
            time: Some(self.ctx.frame_nr() as f64 / 60.),
            events,
            ..Default::default()
        };
        self.ctx.run(input, |ctx| self.app.update_ui(ctx))
    }

    fn frame(&mut self) {
        let out = self.update(vec![]);
        let primitives = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        assert!(!black_box(primitives).is_empty(), "未渲染可见内容");
    }

    fn frames(&mut self, m: &mut Metrics, name: &'static str, n: usize) {
        for _ in 0..8 {
            self.frame();
        }
        for _ in 0..n {
            timed(m, name, || self.frame());
        }
    }
}

/// 轻量完整报告。故意保持固定比例同项目、可核对、逐局独立路径和时间戳。
fn generate(sessions: &Path, n: usize) -> u64 {
    let mut report = AiCoachSessionReport::default();
    let meta = &mut report.session_meta;
    meta.duration_sec = 60.;
    meta.fov_horizontal = 103.;
    meta.sensitivity = Some(SensitivityMeta {
        dpi: 800,
        cm_per_360: 35.,
        ..Default::default()
    });
    let ic = &mut meta.integrity_check;
    ic.perf_file_matched = true;
    ic.official_shots_fired = 100;
    ic.telemetry_shots_fired = 100;
    ic.official_shots_hit = 80;
    ic.telemetry_shots_hit = 80;
    report.overall_summary.accuracy_pct = 80.;
    report.overall_summary.kills_total = 30;
    report.overall_summary.avg_ttk_ms = 400.;
    report.accuracy_heatmap.coordinate_system = "view_aligned_target_plane_normalized_uv".into();
    let mut bytes = 0;
    for i in 0..n {
        let group = sessions.join(format!("{:03}", i / 100));
        if i % 100 == 0 {
            fs::create_dir_all(&group).unwrap();
        }
        let epoch = 1_765_400_000_000u64 + i as u64 * 60_000;
        let meta = &mut report.session_meta;
        meta.timestamp_utc = epoch.to_string();
        meta.scenario_name = format!("Pasu {:02}", i % 20);
        meta.scenario_hash = format!("bench-{:02}", i % 20);
        meta.integrity_check.official_score = 100. + (i % 71) as f32;
        let json = serde_json::to_vec(&report).unwrap();
        bytes += json.len() as u64;
        fs::write(group.join(format!("run_{i:020}_{epoch}.json")), json).unwrap();
    }
    bytes
}

/// init_ms 包含首次建缓存，refresh_ms 为完整热刷新（含近期文件复核），scan_ms 保持无缓存。
/// signature_ms 保留旧版逐路径 stat 对照，cached_signature_ms 复测生产内存签名。
/// 各项独立复测，不能相加替代总耗时。
fn index(app: &mut KovaaksCoachApp, m: &mut Metrics) {
    let n = app.sessions.len();
    for _ in 0..2 {
        timed(m, "refresh_ms", || app.refresh_sessions());
        assert_eq!(app.sessions.len(), n);
        m.entry("refresh_cache_hits").or_default().push(app.session_scan_cache.hits as f64);
        timed(m, "scan_ms", || scan(&app.sessions_dir, n));
        timed(m, "signature_ms", || {
            crate::gui::diagnosis_card::compute_sessions_index_signature(&app.sessions)
        });
        let sig = timed(m, "cached_signature_ms", || {
            app.session_scan_cache.signature(&app.sessions)
        });
        assert_eq!(sig, app.sessions_index_signature);
        timed(m, "rebuild_ms", || app.rebuild_history_rows());
        assert_eq!(app.history_rows.len(), n);
    }
}

fn scan(dir: &Path, expected: usize) {
    let mut sessions = vec![];
    scan_sessions_recursive_one_level(dir, &mut sessions);
    assert_eq!(black_box(sessions).len(), expected);
}

fn select_and_aggregate(app: &mut KovaaksCoachApp, m: &mut Metrics) -> (usize, usize) {
    let mut replays = 0;
    let n = app.sessions.len();
    // 均匀跨越目录，最后回到最新局。计时包含完整报告及其真实侧车加载。
    for k in (0..n.min(24)).rev() {
        let id = RunId::Telemetry(app.sessions[k * n / n.min(24)].path.clone());
        timed(m, "select_ms", || app.select_history_run(id));
        assert!(app.current_report.is_some(), "选局失败");
        replays += usize::from(app.current_replay.is_some());
    }
    app.time_scope = ScenarioTimeScope::AllTime;
    for _ in 0..3 {
        app.aggregated_cache_key = None;
        timed(m, "aggregate_ms", || app.ensure_aggregated_view());
    }
    let runs = app
        .aggregated_view
        .as_ref()
        .expect("同项目聚合失败")
        .run_count;
    for _ in 0..32 {
        timed(m, "aggregate_cached_ms", || app.ensure_aggregated_view());
    }
    app.time_scope = ScenarioTimeScope::CurrentRun;
    (replays, runs)
}

/// 连续调用直到完成核对，测实际分页数与累计调用耗时。未插入真实刷新间隔。
fn diagnosis(app: &mut KovaaksCoachApp, m: &mut Metrics) {
    let report = app.current_report.as_ref().unwrap();
    app.session_diagnosis.invalidate();
    for _ in 0..=app.sessions.len() {
        let ready = timed(m, "diagnosis_step_ms", || {
            app.session_diagnosis
                .get_or_compute(
                    report,
                    app.selected_session_path.as_deref(),
                    &app.sessions,
                    None,
                    app.sessions_index_gen,
                )
                .is_some()
        });
        if ready {
            let cost = m["diagnosis_step_ms"].iter().sum();
            m.insert("diagnosis_total_ms", vec![cost]);
            return;
        }
    }
    panic!("诊断分页无法完成");
}

fn history(out: &Path, snapshot: Option<&Path>, n: usize, replay: &str) {
    let temp = StagingTempDir::with_prefix("kt-history-").unwrap();
    let root = temp.path();
    let data = root.join("sessions");
    let (case, sessions, bytes) = match snapshot {
        Some(dir) => ("history_snapshot".to_owned(), dir, validate_snapshot(dir)),
        None => (format!("history_{n}"), data.as_path(), generate(&data, n)),
    };
    let mut m = Metrics::new();
    let mut b = Bench::new(root, sessions, &mut m);
    assert!(!b.app.sessions.is_empty() && b.app.current_report.is_some());
    if snapshot.is_none() {
        assert_eq!(b.app.sessions.len(), n);
    }
    timed(&mut m, "first_frame_ms", || b.frame());
    index(&mut b.app, &mut m);
    let (replays, runs) = select_and_aggregate(&mut b.app, &mut m);
    diagnosis(&mut b.app, &mut m);
    b.frames(&mut m, "history_ms", 48);
    b.app.active_page = PrimaryNavPage::Overview;
    b.frames(&mut m, "overview_ms", 48);
    b.app.settings.enable_animations = true;
    for _ in 0..12 {
        for page in [PrimaryNavPage::History, PrimaryNavPage::Overview] {
            b.app.active_page = page;
            timed(&mut m, "switch_ms", || b.frame());
        }
    }
    let mut meta = json!({"sessions": b.app.sessions.len(), "json_bytes": bytes,
        "selected_replays": replays, "aggregate_runs": runs,
        "diagnosis_updates": m["diagnosis_step_ms"].len(), "snapshot": snapshot.is_some()});
    if n == 1000 && snapshot.is_none() {
        // 不改主报告。补充同一份合成侧车的独立副本，单独复现实测扫描的额外成本。
        let extra = data.join("extra");
        fs::create_dir(&extra).unwrap();
        for i in 0..256 {
            fs::write(extra.join(format!("{i}.replay.json")), replay).unwrap();
        }
        scan(&data, n);
        for _ in 0..2 {
            timed(&mut m, "scan_with_sidecars_ms", || scan(&data, n));
        }
        meta["extra_sidecar_bytes"] = json!(256 * replay.len());
    }
    save(out, &case, m, meta);
}

/// 对显式提供的隔离副本先检查引用边界。真实目录只读，结果不保存任何文件名。
fn validate_snapshot(dir: &Path) -> u64 {
    #[derive(serde::Deserialize)]
    struct Reference {
        replay_file: Option<String>,
    }
    let mut dirs = vec![dir.to_owned()];
    let mut bytes = 0;
    while let Some(d) = dirs.pop() {
        for entry in fs::read_dir(&d).unwrap().flatten() {
            let path = entry.path();
            let t = entry.file_type().unwrap();
            assert!(!t.is_symlink(), "副本不能包含符号链接");
            if t.is_dir() && d == dir {
                dirs.push(path);
            } else if t.is_file()
                && path
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("json"))
            {
                let data = fs::read(path).unwrap();
                bytes += data.len() as u64;
                let r: Reference = serde_json::from_slice(&data).expect("需要有效 JSON 副本");
                if let Some(name) = r.replay_file {
                    assert!(
                        !name.contains([':', '/', '\\']) && Path::new(&name).file_name().is_some(),
                        "副本回放必须是同目录文件名"
                    );
                }
            }
        }
    }
    bytes
}

#[test]
#[ignore = "Windows 历史与无头 UI 基准，需 KT_PERF_DIR 和单线程 Release"]
fn measure_windows_history() {
    let out = PathBuf::from(std::env::var_os("KT_PERF_DIR").expect("请设置 KT_PERF_DIR"));
    assert!(out.is_dir());
    let replay = charts::measure(&out);
    if let Some(dir) = std::env::var_os("KT_PERF_SESSIONS") {
        history(&out, Some(Path::new(&dir)), 0, &replay);
    }
    for n in [1000, 10000] {
        history(&out, None, n, &replay);
    }
}
