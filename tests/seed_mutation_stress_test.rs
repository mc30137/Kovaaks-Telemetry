//! 真实种子 + 规则变异 离线对局压测机（QA 基建 · `qa/QA_PLAN.md` §4.2 C 套件）。
//!
//! 语料来源：
//! - **真实种子**：`tests/fixtures/scenarios/` 中的真实 `.sce`（由 `scripts/sync_playlist_scenarios.py` 归档），
//!   从中提取武器射击间隔、靶标生命 / 回血 / 包围盒尺寸 / 时限等**规则参数**；
//! - **规则变异**：按上述参数 + **固定随机种子**（LCG，确定性可复现）合成 `WorldFrameSnapshot` 序列，
//!   再注入高危工况送入完整链路：`analyze_session` → JSON 往返（展示数据层入口）→ `build_session_replay`。
//!
//! 覆盖工况：
//! | 编号 | 工况 |
//! | :--- | :--- |
//! | a | 0 击杀无敌纯跟枪局（已匹配 / 未匹配官方成绩两条路径） |
//! | b | 0 命中 / 0 开枪交白卷局（含「只开枪不命中」变体） |
//! | c | 极短局（< 3 秒）与超长高频射击局（含 > 160 秒触发回放窗口截断） |
//! | d | 负回血目标切换、中途暂停长停顿、时间戳重复 / 轻度乱序、> 16 靶槽位搅动 |
//! | e | 项目名含特殊字符（括号 / 斜杠 / 空格 / 中文 / emoji / 超长）与末尾截断的残缺 `.sce` |
//!
//! 统一核心不变量（`assert_report_invariants` / `assert_replay_invariants`）：
//! 全链路无 Panic / 未捕获异常；输出无 `NaN` / `Inf`；无负时长；命中数不超过射击数；
//! 比例严格落在合法区间；**0 击杀局不出现伪 TTK**；**零开火局不得产生任何击杀**。
//!
//! 红线：全程不写磁盘（合成数据仅在内存中），不触碰 `output/sessions/` 真实对局数据。

use std::collections::BTreeSet;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use kovaaks_telemetry::analyze_session;
use kovaaks_telemetry::gui::data::classify_scenario_category;
use kovaaks_telemetry::replay_recorder::build_session_replay;
use kovaaks_telemetry::types::{
    AiCoachSessionReport, BotSnapshot, OfficialPerfSummary, SessionReplayData, WorldFrameSnapshot,
    REPLAY_SCHEMA_VERSION,
};

// ---------------------------------------------------------------------------
// 确定性随机源（固定种子，保证可复现）
// ---------------------------------------------------------------------------

/// 固定种子基线：所有工况的随机序列都由它派生，重跑结果逐位一致。
const SEED_BASE: u64 = 0x5EED_2026_1209;

struct Lcg(u64);

impl Lcg {
    fn new(case_id: u64) -> Self {
        Lcg(SEED_BASE.wrapping_add(case_id.wrapping_mul(0x9E37_79B9_7F4A_7C15)))
    }

    fn next_u32(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as u32
    }

    fn next_f64(&mut self) -> f64 {
        f64::from(self.next_u32()) / f64::from(u32::MAX)
    }

    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }
}

// ---------------------------------------------------------------------------
// 真实 `.sce` 规则种子
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct SceSeed {
    /// 武器射击间隔（ms）
    tbs_ms: f64,
    max_health: f32,
    health_regen_per_s: f32,
    radius_cm: f32,
    half_height_cm: f32,
    timelimit_s: f64,
}

impl Default for SceSeed {
    fn default() -> Self {
        Self {
            tbs_ms: 20.0,
            max_health: 100.0,
            health_regen_per_s: 0.0,
            radius_cm: 30.0,
            half_height_cm: 30.0,
            timelimit_s: 60.0,
        }
    }
}

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("scenarios")
}

/// 从真实 `.sce` 提取规则参数（只读；文件缺失时回退默认值，保证换机器可跑）。
fn load_sce_seed(file_name: &str) -> SceSeed {
    let mut seed = SceSeed::default();
    let path = fixtures_dir().join(file_name);
    let Ok(text) = std::fs::read_to_string(&path) else {
        return seed;
    };

    let mut section = String::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.eq_ignore_ascii_case("[Map Data]") {
            break;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        let key = format!("{section}/{k}");
        if !seen.insert(key) {
            continue; // 只取首次出现，避免后续 profile 覆盖主武器 / 主靶参数
        }
        match (section.as_str(), k) {
            ("", "Timelimit") => {
                if let Ok(x) = v.parse::<f64>() {
                    seed.timelimit_s = x;
                }
            }
            ("Weapon Profile", "TimeBetweenShots") => {
                if let Ok(x) = v.parse::<f64>() {
                    seed.tbs_ms = (x * 1000.0).max(1.0);
                }
            }
            ("Character Profile", "MaxHealth") => {
                if let Ok(x) = v.parse::<f32>() {
                    seed.max_health = x;
                }
            }
            ("Character Profile", "HealthRegenPerSec") => {
                if let Ok(x) = v.parse::<f32>() {
                    seed.health_regen_per_s = x;
                }
            }
            ("Character Profile", "MainBBRadius") => {
                if let Ok(x) = v.parse::<f32>() {
                    seed.radius_cm = x;
                }
            }
            ("Character Profile", "MainBBHeight") => {
                if let Ok(x) = v.parse::<f32>() {
                    seed.half_height_cm = x * 0.5;
                }
            }
            _ => {}
        }
    }
    seed
}

// ---------------------------------------------------------------------------
// 帧构造器
// ---------------------------------------------------------------------------

fn bot(actor_id: u64, pos: [f32; 3], health: f32, max_health: f32, seed: &SceSeed) -> BotSnapshot {
    BotSnapshot {
        actor_id,
        pos,
        vel: [0.0, 0.0, 0.0],
        radius: seed.radius_cm.max(1.0),
        half_height: seed.half_height_cm.max(1.0),
        health,
        max_health,
        collider_kind: 0,
    }
}

fn frame(t_ms: f64, fired: u32, hit: u32, lmb: bool, bots: &[BotSnapshot]) -> WorldFrameSnapshot {
    let mut f = WorldFrameSnapshot {
        timestamp_ms: t_ms,
        cam_pos: [0.0, 0.0, 170.0],
        cam_rot: [0.0, 0.0, 0.0],
        cam_fov: 103.0,
        mouse_dx: 0,
        mouse_dy: 0,
        raw_input_events: 0,
        capture_gap: false,
        lmb_pressed: lmb,
        shots_fired_total: fired,
        shots_hit_total: hit,
        damage_total: hit as f32,
        active_bots_count: bots.len().min(16) as u8,
        bots: [BotSnapshot::default(); 16],
        weapon_counter_valid: true,
        weapon_actor_id: 0,
    };
    for (i, b) in bots.iter().take(16).enumerate() {
        f.bots[i] = *b;
    }
    f
}

/// 完整链路执行：解算 → 报告不变量 → JSON 往返（展示数据层入口）→ 回放侧车不变量。
fn run_case(
    label: &str,
    frames: &[WorldFrameSnapshot],
    perf: Option<&OfficialPerfSummary>,
) -> AiCoachSessionReport {
    let report = match catch_unwind(AssertUnwindSafe(|| analyze_session(frames, perf))) {
        Ok(r) => r,
        Err(_) => panic!("[{label}] analyze_session 发生 panic"),
    };
    assert_report_invariants(label, &report);
    assert_json_roundtrip(label, &report);
    assert_replay_built(label, frames, &report);
    report
}

// ---------------------------------------------------------------------------
// 不变量断言
// ---------------------------------------------------------------------------

fn assert_finite(label: &str, field: &str, v: f64) {
    assert!(v.is_finite(), "[{label}] {field} = {v} 非有限值（NaN/Inf）");
}

fn assert_non_negative(label: &str, field: &str, v: f64) {
    assert_finite(label, field, v);
    assert!(v >= -1e-6, "[{label}] {field} = {v} 为负");
}

fn assert_pct(label: &str, field: &str, v: f32) {
    assert_finite(label, field, f64::from(v));
    assert!(
        (-1e-3..=100.0 + 1e-3).contains(&f64::from(v)),
        "[{label}] {field} = {v} 超出百分比合法区间 [0, 100]"
    );
}

fn assert_ratio(label: &str, field: &str, v: f32) {
    assert_finite(label, field, f64::from(v));
    assert!(
        (-1e-3..=1.0 + 1e-3).contains(&f64::from(v)),
        "[{label}] {field} = {v} 超出比例合法区间 [0, 1]"
    );
}

fn assert_report_invariants(label: &str, r: &AiCoachSessionReport) {
    // --- 会话元数据 ---
    assert_non_negative(
        label,
        "session_meta.duration_sec",
        r.session_meta.duration_sec,
    );
    assert_non_negative(
        label,
        "session_meta.scenario_budget_sec",
        r.session_meta.scenario_budget_sec,
    );
    assert_finite(
        label,
        "session_meta.sampling_rate_hz",
        f64::from(r.session_meta.sampling_rate_hz),
    );
    assert_finite(
        label,
        "session_meta.raw_input_rate_hz",
        f64::from(r.session_meta.raw_input_rate_hz),
    );
    assert_finite(
        label,
        "session_meta.fov_horizontal",
        f64::from(r.session_meta.fov_horizontal),
    );

    // --- 对账：命中数不得超过射击数 ---
    let ic = &r.session_meta.integrity_check;
    assert!(
        ic.telemetry_shots_hit <= ic.telemetry_shots_fired,
        "[{label}] 遥测命中 {} > 射击 {}",
        ic.telemetry_shots_hit,
        ic.telemetry_shots_fired
    );
    assert!(
        ic.official_shots_hit <= ic.official_shots_fired,
        "[{label}] 官方命中 {} > 官方射击 {}",
        ic.official_shots_hit,
        ic.official_shots_fired
    );
    assert!(
        ic.opening_baseline_compensated_hit <= ic.opening_baseline_compensated_fired,
        "[{label}] 开局补偿命中 {} > 补偿射击 {}",
        ic.opening_baseline_compensated_hit,
        ic.opening_baseline_compensated_fired
    );
    assert_finite(
        label,
        "integrity_check.official_score",
        f64::from(ic.official_score),
    );

    // --- 总体指标 ---
    assert_pct(
        label,
        "overall_summary.accuracy_pct",
        r.overall_summary.accuracy_pct,
    );
    assert_non_negative(
        label,
        "overall_summary.avg_ttk_ms",
        f64::from(r.overall_summary.avg_ttk_ms),
    );
    assert_non_negative(
        label,
        "overall_summary.median_ttk_ms",
        f64::from(r.overall_summary.median_ttk_ms),
    );
    assert_non_negative(
        label,
        "overall_summary.p90_ttk_ms",
        f64::from(r.overall_summary.p90_ttk_ms),
    );
    if r.overall_summary.kills_total == 0 {
        assert_eq!(
            (
                r.overall_summary.avg_ttk_ms,
                r.overall_summary.median_ttk_ms,
                r.overall_summary.p90_ttk_ms
            ),
            (0.0, 0.0, 0.0),
            "[{label}] 0 击杀局出现伪 TTK：avg={} median={} p90={}",
            r.overall_summary.avg_ttk_ms,
            r.overall_summary.median_ttk_ms,
            r.overall_summary.p90_ttk_ms
        );
    }

    // --- 热力图 ---
    let hm = &r.accuracy_heatmap;
    for (name, v) in [
        ("hit_centroid.u", hm.hit_centroid.u),
        ("hit_centroid.v", hm.hit_centroid.v),
        ("miss_centroid.u", hm.miss_centroid.u),
        ("miss_centroid.v", hm.miss_centroid.v),
        ("spread_std.u_std", hm.spread_std.u_std),
        ("spread_std.v_std", hm.spread_std.v_std),
    ] {
        assert_finite(label, name, f64::from(v));
    }
    assert_non_negative(label, "spread_std.u_std", f64::from(hm.spread_std.u_std));
    assert_non_negative(label, "spread_std.v_std", f64::from(hm.spread_std.v_std));
    let quad = [
        hm.quadrant_distribution_pct.top_right,
        hm.quadrant_distribution_pct.top_left,
        hm.quadrant_distribution_pct.bottom_left,
        hm.quadrant_distribution_pct.bottom_right,
    ];
    for (i, v) in quad.iter().enumerate() {
        assert_pct(label, &format!("quadrant_distribution_pct[{i}]"), *v);
    }
    let quad_sum: f32 = quad.iter().sum();
    if quad_sum > 0.0 {
        assert!(
            (quad_sum - 100.0).abs() <= 0.5,
            "[{label}] 象限占比合计 {quad_sum} 应为 100"
        );
    }
    let radial = [
        hm.radial_zone_pct.bullseye_0_to_0_33,
        hm.radial_zone_pct.inner_ring_0_33_to_0_66,
        hm.radial_zone_pct.outer_edge_0_66_to_1_0,
        hm.radial_zone_pct.near_miss_1_0_to_1_5,
        hm.radial_zone_pct.far_miss_gt_1_5,
    ];
    for (i, v) in radial.iter().enumerate() {
        assert_pct(label, &format!("radial_zone_pct[{i}]"), *v);
    }
    let radial_sum: f32 = radial.iter().sum();
    if radial_sum > 0.0 {
        assert!(
            (radial_sum - 100.0).abs() <= 0.5,
            "[{label}] 径向分区占比合计 {radial_sum} 应为 100"
        );
    }
    for (name, v) in [
        ("miss_direction_rose.E", hm.miss_direction_rose_deg.e_0),
        ("miss_direction_rose.NE", hm.miss_direction_rose_deg.ne_45),
        ("miss_direction_rose.N", hm.miss_direction_rose_deg.n_90),
        ("miss_direction_rose.NW", hm.miss_direction_rose_deg.nw_135),
        ("miss_direction_rose.W", hm.miss_direction_rose_deg.w_180),
        ("miss_direction_rose.SW", hm.miss_direction_rose_deg.sw_225),
        ("miss_direction_rose.S", hm.miss_direction_rose_deg.s_270),
        ("miss_direction_rose.SE", hm.miss_direction_rose_deg.se_315),
    ] {
        assert_non_negative(label, name, f64::from(v));
    }
    assert!(
        hm.primary_collider_kind <= 2,
        "[{label}] primary_collider_kind = {} 非法（0=Sphere/1=Capsule/2=Box）",
        hm.primary_collider_kind
    );
    assert_non_negative(
        label,
        "primary_target_aspect",
        f64::from(hm.primary_target_aspect),
    );
    if let Some(grid) = &hm.tracking_density_grid {
        assert!(
            grid.grid_size > 0,
            "[{label}] tracking_density_grid.grid_size = 0"
        );
        assert!(
            grid.cells.len() == usize::from(grid.grid_size) * usize::from(grid.grid_size),
            "[{label}] tracking_density_grid.cells 长度 {} != grid_size^2",
            grid.cells.len()
        );
        assert!(
            grid.in_bounds_samples <= grid.total_samples,
            "[{label}] in_bounds_samples {} > total_samples {}",
            grid.in_bounds_samples,
            grid.total_samples
        );
        assert_non_negative(
            label,
            "tracking_density_grid.extent_r",
            f64::from(grid.extent_r),
        );
    }
    if let Some(fov) = &hm.fov_zone_grid {
        assert_eq!(
            fov.cells.len(),
            15,
            "[{label}] fov_zone_grid 应为 15 格（5×3），实际 {}",
            fov.cells.len()
        );
        for (i, c) in fov.cells.iter().enumerate() {
            assert!(
                c.hits <= c.shots,
                "[{label}] fov_zone_grid[{i}] 命中 {} > 射击 {}",
                c.hits,
                c.shots
            );
            assert_pct(label, &format!("fov_zone_grid[{i}].acc_pct"), c.acc_pct);
            assert_non_negative(
                label,
                &format!("fov_zone_grid[{i}].avg_ttfm_ms"),
                f64::from(c.avg_ttfm_ms),
            );
            assert_non_negative(
                label,
                &format!("fov_zone_grid[{i}].avg_ttfs_ms"),
                f64::from(c.avg_ttfs_ms),
            );
        }
        assert_non_negative(
            label,
            "fov_zone_grid.center_ttfm_ms",
            f64::from(fov.center_ttfm_ms),
        );
        assert_non_negative(
            label,
            "fov_zone_grid.peripheral_ttfm_ms",
            f64::from(fov.peripheral_ttfm_ms),
        );
    }

    // --- 甩枪 / 反应 / 平滑 / 转火 ---
    let fk = &r.flick_kinetics;
    assert_non_negative(
        label,
        "flick_kinetics.avg_flick_angle_deg",
        f64::from(fk.avg_flick_angle_deg),
    );
    assert_non_negative(
        label,
        "flick_kinetics.avg_peak_angular_velocity_deg_s",
        f64::from(fk.avg_peak_angular_velocity_deg_s),
    );
    assert_non_negative(
        label,
        "flick_kinetics.avg_overshoot_magnitude_deg",
        f64::from(fk.avg_overshoot_magnitude_deg),
    );
    assert_non_negative(
        label,
        "flick_kinetics.avg_undershoot_magnitude_deg",
        f64::from(fk.avg_undershoot_magnitude_deg),
    );
    assert_non_negative(
        label,
        "flick_kinetics.avg_micro_correction_duration_ms",
        f64::from(fk.avg_micro_correction_duration_ms),
    );
    for (name, v) in [
        (
            "on_target_initial",
            fk.initial_landing_classification_pct.on_target_initial,
        ),
        ("overshoot", fk.initial_landing_classification_pct.overshoot),
        (
            "undershoot",
            fk.initial_landing_classification_pct.undershoot,
        ),
    ] {
        assert_pct(
            label,
            &format!("initial_landing_classification_pct.{name}"),
            v,
        );
    }
    let mt = &fk.miss_timing_breakdown;
    for (name, v) in [
        ("early_click_pct", mt.early_click_pct),
        ("late_click_pct", mt.late_click_pct),
        ("trajectory_miss_pct", mt.trajectory_miss_pct),
    ] {
        assert_pct(label, &format!("miss_timing_breakdown.{name}"), v);
    }
    assert_non_negative(
        label,
        "miss_timing_breakdown.avg_early_lead_ms",
        f64::from(mt.avg_early_lead_ms),
    );
    assert_non_negative(
        label,
        "miss_timing_breakdown.avg_late_lag_ms",
        f64::from(mt.avg_late_lag_ms),
    );

    let rf = &r.reaction_time_funnel_ms;
    for (name, v) in [
        (
            "ttfm_visual_confirmation_avg",
            rf.ttfm_visual_confirmation_avg,
        ),
        ("primary_flick_transit_avg", rf.primary_flick_transit_avg),
        ("micro_correction_avg", rf.micro_correction_avg),
        (
            "trigger_confirmation_delay_avg",
            rf.trigger_confirmation_delay_avg,
        ),
        ("total_ttfs_avg", rf.total_ttfs_avg),
    ] {
        assert_non_negative(
            label,
            &format!("reaction_time_funnel_ms.{name}"),
            f64::from(v),
        );
    }

    let sm = &r.smoothness_and_mechanics;
    // LDLJ 可为负（越接近 0 越平滑），只要求有限
    assert_finite(
        label,
        "smoothness.log_dimensionless_jerk_avg",
        f64::from(sm.log_dimensionless_jerk_avg),
    );
    assert_non_negative(
        label,
        "smoothness.velocity_cv_steady",
        f64::from(sm.velocity_cv_steady),
    );
    assert_non_negative(
        label,
        "smoothness.high_freq_tremor_8_25hz_power_ratio",
        f64::from(sm.high_freq_tremor_8_25hz_power_ratio),
    );
    assert_non_negative(
        label,
        "smoothness.avg_angular_velocity_deg_s",
        f64::from(sm.avg_angular_velocity_deg_s),
    );
    assert_non_negative(
        label,
        "smoothness.max_angular_velocity_deg_s",
        f64::from(sm.max_angular_velocity_deg_s),
    );
    assert_non_negative(
        label,
        "smoothness.click_disturbance.avg_pre_click_12ms_drift_norm",
        f64::from(sm.click_disturbance.avg_pre_click_12ms_drift_norm),
    );

    let ts = &r.target_switching;
    assert_ratio(
        label,
        "target_switching.avg_path_efficiency_ratio",
        ts.avg_path_efficiency_ratio,
    );
    assert_non_negative(
        label,
        "target_switching.avg_overkill_stop_delay_ms",
        f64::from(ts.avg_overkill_stop_delay_ms),
    );
    assert_pct(
        label,
        "target_switching.nearest_neighbor_selection_optimality_pct",
        ts.nearest_neighbor_selection_optimality_pct,
    );

    // --- 跟枪分析 ---
    let tr = &r.tracking_analysis;
    assert_pct(label, "tracking.core_tracking_pct", tr.core_tracking_pct);
    assert_pct(label, "tracking.edge_tracking_pct", tr.edge_tracking_pct);
    assert_pct(label, "tracking.leading_exit_pct", tr.leading_exit_pct);
    assert_pct(label, "tracking.lagging_exit_pct", tr.lagging_exit_pct);
    assert_pct(
        label,
        "tracking.anticipation_reversal_pct",
        tr.anticipation_reversal_pct,
    );
    assert_pct(label, "tracking.time_on_target_pct", tr.time_on_target_pct);
    assert_non_negative(
        label,
        "tracking.avg_reacquisition_ms",
        f64::from(tr.avg_reacquisition_ms),
    );
    assert_non_negative(label, "tracking.observed_ms", f64::from(tr.observed_ms));
    assert_non_negative(
        label,
        "tracking.steady_state_rmse_deg",
        f64::from(tr.steady_state_rmse_deg),
    );
    assert_non_negative(
        label,
        "tracking.reversal_reaction_latency_ms_avg",
        f64::from(tr.reversal_reaction_latency_ms_avg),
    );
    assert_non_negative(
        label,
        "tracking.max_on_target_streak_ms",
        f64::from(tr.max_on_target_streak_ms),
    );
    assert_finite(
        label,
        "tracking.velocity_gain_mean",
        f64::from(tr.velocity_gain_mean),
    );
    if let Some([p25, p75]) = tr.velocity_gain_p25_p75 {
        assert_finite(label, "tracking.velocity_gain_p25", f64::from(p25));
        assert_finite(label, "tracking.velocity_gain_p75", f64::from(p75));
        assert!(
            p25 <= p75 + 1e-3,
            "[{label}] velocity_gain P25 {p25} > P75 {p75}"
        );
    }
    if let Some(d8) = &tr.directional_8way {
        for (name, s) in [
            ("E", &d8.e),
            ("NE", &d8.ne),
            ("N", &d8.n),
            ("NW", &d8.nw),
            ("W", &d8.w),
            ("SW", &d8.sw),
            ("S", &d8.s),
            ("SE", &d8.se),
        ] {
            assert_non_negative(
                label,
                &format!("tracking.directional_8way.{name}.duration_sec"),
                f64::from(s.duration_sec),
            );
            assert_pct(
                label,
                &format!("tracking.directional_8way.{name}.time_on_target_pct"),
                s.time_on_target_pct,
            );
            assert_pct(
                label,
                &format!("tracking.directional_8way.{name}.lag_pct"),
                s.lag_pct,
            );
            assert_pct(
                label,
                &format!("tracking.directional_8way.{name}.lead_pct"),
                s.lead_pct,
            );
            assert_non_negative(
                label,
                &format!("tracking.directional_8way.{name}.rmse_deg"),
                f64::from(s.rmse_deg),
            );
            assert_finite(
                label,
                &format!("tracking.directional_8way.{name}.velocity_gain_mean"),
                f64::from(s.velocity_gain_mean),
            );
        }
    }

    // --- 八方向各向异性 ---
    let a8 = &r.directional_anisotropy_8way;
    for (name, s) in [
        ("E", &a8.e),
        ("NE", &a8.ne),
        ("N", &a8.n),
        ("NW", &a8.nw),
        ("W", &a8.w),
        ("SW", &a8.sw),
        ("S", &a8.s),
        ("SE", &a8.se),
    ] {
        assert_pct(label, &format!("anisotropy.{name}.acc_pct"), s.acc_pct);
        assert_pct(
            label,
            &format!("anisotropy.{name}.overshoot_pct"),
            s.overshoot_pct,
        );
        assert_pct(
            label,
            &format!("anisotropy.{name}.undershoot_pct"),
            s.undershoot_pct,
        );
        assert_non_negative(
            label,
            &format!("anisotropy.{name}.avg_peak_vel"),
            f64::from(s.avg_peak_vel),
        );
        assert_ratio(label, &format!("anisotropy.{name}.path_eff"), s.path_eff);
    }

    // --- 疲劳分段 ---
    for (i, seg) in r.intra_run_fatigue_segments.iter().enumerate() {
        assert!(
            seg.window_sec[0] <= seg.window_sec[1] + 1e-6,
            "[{label}] fatigue[{i}] 窗口倒置：{:?}",
            seg.window_sec
        );
        assert_non_negative(
            label,
            &format!("fatigue[{i}].window_sec[0]"),
            seg.window_sec[0],
        );
        assert_pct(label, &format!("fatigue[{i}].acc_pct"), seg.acc_pct);
        assert_non_negative(
            label,
            &format!("fatigue[{i}].avg_ttk_ms"),
            f64::from(seg.avg_ttk_ms),
        );
        assert_finite(label, &format!("fatigue[{i}].ldlj"), f64::from(seg.ldlj));
        assert_non_negative(
            label,
            &format!("fatigue[{i}].ttfm_ms"),
            f64::from(seg.ttfm_ms),
        );
    }

    // --- 逐发事件 ---
    if r.is_beam_tracking_session {
        assert!(
            r.shot_events.is_empty(),
            "[{label}] 光束会话必须清空 shot_events（实际 {} 条）",
            r.shot_events.len()
        );
    }
    for (i, ev) in r.shot_events.iter().enumerate() {
        assert_non_negative(label, &format!("shot_events[{i}].t_ms"), ev.t_ms);
        assert_non_negative(
            label,
            &format!("shot_events[{i}].r_norm"),
            f64::from(ev.r_norm),
        );
        assert_non_negative(
            label,
            &format!("shot_events[{i}].target_dist_cm"),
            f64::from(ev.target_dist_cm),
        );
        assert_non_negative(
            label,
            &format!("shot_events[{i}].target_radius_cm"),
            f64::from(ev.target_radius_cm),
        );
        assert_non_negative(
            label,
            &format!("shot_events[{i}].flick_angle_deg"),
            f64::from(ev.flick_angle_deg),
        );
        assert_non_negative(
            label,
            &format!("shot_events[{i}].ttfm_ms"),
            f64::from(ev.ttfm_ms),
        );
        assert_non_negative(
            label,
            &format!("shot_events[{i}].primary_flick_ms"),
            f64::from(ev.primary_flick_ms),
        );
        assert_non_negative(
            label,
            &format!("shot_events[{i}].micro_corr_ms"),
            f64::from(ev.micro_corr_ms),
        );
        assert_non_negative(
            label,
            &format!("shot_events[{i}].trigger_delay_ms"),
            f64::from(ev.trigger_delay_ms),
        );
        assert_non_negative(
            label,
            &format!("shot_events[{i}].pre_click_drift_norm"),
            f64::from(ev.pre_click_drift_norm),
        );
        assert_non_negative(
            label,
            &format!("shot_events[{i}].shot_angular_speed_deg_s"),
            f64::from(ev.shot_angular_speed_deg_s),
        );
        assert_ratio(label, &format!("shot_events[{i}].path_eff"), ev.path_eff);
        assert_finite(
            label,
            &format!("shot_events[{i}].u_norm"),
            f64::from(ev.u_norm),
        );
        assert_finite(
            label,
            &format!("shot_events[{i}].v_norm"),
            f64::from(ev.v_norm),
        );
        if r.accuracy_heatmap.coordinate_system == "backfilled_rawinput_only_no_3d_target_pos" {
            assert_eq!(
                (ev.u_norm, ev.v_norm, ev.r_norm),
                (0.0, 0.0, 0.0),
                "[{label}] 纯 RawInput 回填会话的 3D 落点必须全为 0"
            );
        }
    }
}

/// 展示数据层入口：报告必须可序列化、无 NaN/Inf，且能反序列化回同构对象。
fn assert_json_roundtrip(label: &str, report: &AiCoachSessionReport) {
    let json = match catch_unwind(AssertUnwindSafe(|| serde_json::to_string(report))) {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => panic!("[{label}] 报告序列化失败：{e}"),
        Err(_) => panic!("[{label}] 报告序列化发生 panic"),
    };
    assert!(!json.contains("NaN"), "[{label}] 报告 JSON 含 NaN");
    assert!(
        !json.contains("Infinity"),
        "[{label}] 报告 JSON 含 Infinity"
    );
    let back: AiCoachSessionReport = serde_json::from_str(&json)
        .unwrap_or_else(|e| panic!("[{label}] 展示数据层反序列化失败：{e}"));
    assert_eq!(
        back.overall_summary.kills_total, report.overall_summary.kills_total,
        "[{label}] JSON 往返后 kills_total 漂移"
    );
    assert_eq!(
        back.is_beam_tracking_session, report.is_beam_tracking_session,
        "[{label}] JSON 往返后 is_beam_tracking_session 漂移"
    );
    // 注意：`serde_json` 未启用 `float_roundtrip` 特性时，反序列化 f64 允许出现 1 ULP 偏差
    // （`Cargo.toml: serde_json = "1.0"` 无 `features`），因此**禁止对 f64 做位级相等断言**，
    // 改用相对容差；整数 / 布尔 / 长度字段仍做严格相等。详见 `qa/BUG_PATTERNS.md` BUG-PATTERN-13。
    let back_dur = back.session_meta.duration_sec;
    let orig_dur = report.session_meta.duration_sec;
    let tol = 1e-9 * orig_dur.abs().max(1.0);
    assert!(
        (back_dur - orig_dur).abs() <= tol,
        "[{label}] JSON 往返后 duration_sec 漂移超过容差：{orig_dur} → {back_dur}"
    );
    assert_eq!(
        back.shot_events.len(),
        report.shot_events.len(),
        "[{label}] JSON 往返后 shot_events 数量漂移"
    );
}

fn assert_replay_invariants(label: &str, replay: &SessionReplayData) {
    assert_eq!(
        replay.replay_version, REPLAY_SCHEMA_VERSION,
        "[{label}] 回放侧车版本号漂移"
    );
    let sum_dt: u64 = replay.frames.iter().map(|f| u64::from(f.dt_ms())).sum();
    assert_eq!(
        sum_dt,
        u64::from(replay.duration_ms),
        "[{label}] 回放 duration_ms = {} 与 dt_ms 累加 {} 不一致",
        replay.duration_ms,
        sum_dt
    );
    assert!(
        replay.target_catalog.len() <= usize::from(u16::MAX),
        "[{label}] target_catalog 长度 {} 超过 u16 上限",
        replay.target_catalog.len()
    );
    let mut uids: BTreeSet<u16> = BTreeSet::new();
    for (idx, meta) in replay.target_catalog.iter().enumerate() {
        assert!(
            uids.insert(meta.target_uid),
            "[{label}] target_catalog 出现重复 UID {}",
            meta.target_uid
        );
        assert_eq!(
            usize::from(meta.target_uid),
            idx + 1,
            "[{label}] UID 必须稠密且从 1 起（meta() 依赖 catalog[uid-1]）"
        );
        assert!(
            meta.collider_kind <= 2,
            "[{label}] 碰撞体形态 {} 非法",
            meta.collider_kind
        );
        assert_non_negative(label, "catalog.radius_cm", f64::from(meta.radius_cm));
        assert_non_negative(
            label,
            "catalog.half_height_cm",
            f64::from(meta.half_height_cm),
        );
    }
    for (i, f) in replay.frames.iter().enumerate() {
        if f.primary_uid() != 0 {
            assert!(
                uids.contains(&f.primary_uid()),
                "[{label}] 帧 {i} 的 primary_uid {} 不在 catalog 中",
                f.primary_uid()
            );
        }
        for uid in f.alive_uids() {
            assert!(
                uids.contains(uid),
                "[{label}] 帧 {i} 的 alive uid {uid} 不在 catalog 中"
            );
        }
        for (uid, _dx, _dy, _dz) in f.moved_deltas() {
            assert!(
                uids.contains(uid),
                "[{label}] 帧 {i} 的 moved uid {uid} 不在 catalog 中"
            );
        }
        assert!(
            (-9000..=9000).contains(&f.1) && (-18000..=18000).contains(&f.2),
            "[{label}] 帧 {i} 朝向量化越界：pitch_cd={} yaw_cd={}",
            f.1,
            f.2
        );
    }
    for (i, ev) in replay.events.iter().enumerate() {
        assert!(
            ev.event_kind <= 2,
            "[{label}] 事件 {i} 的 event_kind = {} 非法",
            ev.event_kind
        );
        assert!(
            ev.target_uid == 0 || uids.contains(&ev.target_uid),
            "[{label}] 事件 {i} 的 target_uid {} 不在 catalog 中",
            ev.target_uid
        );
    }
}

/// 构造回放侧车并断言不变量（帧数不足 / 末帧时间戳非正时允许 `None`）。
fn assert_replay_built(label: &str, frames: &[WorldFrameSnapshot], report: &AiCoachSessionReport) {
    if frames.len() < 2 || frames.last().map(|f| f.timestamp_ms).unwrap_or(0.0) <= 0.0 {
        return; // `build_session_replay` 契约：此类回合不产出侧车
    }
    let scenario = report.session_meta.scenario_name.clone();
    let built = match catch_unwind(AssertUnwindSafe(|| {
        build_session_replay(frames, &scenario, 0, report.is_beam_tracking_session)
    })) {
        Ok(v) => v,
        Err(_) => panic!("[{label}] build_session_replay 发生 panic"),
    };
    let Some(replay) = built else {
        // 仅当全部帧都没有存活靶标时允许为空
        let any_bots = frames.iter().any(|f| f.active_bots_count > 0);
        assert!(!any_bots, "[{label}] 有存活靶标却未生成回放侧车");
        return;
    };
    assert_replay_invariants(label, &replay);
}

/// **核心不变量**：零开火局（计数器全程无增量且从未按下开火键）不得产生任何击杀。
fn assert_no_kills_without_fire(
    label: &str,
    frames: &[WorldFrameSnapshot],
    report: &AiCoachSessionReport,
) {
    let fired_delta = frames
        .last()
        .map(|f| f.shots_fired_total)
        .unwrap_or(0)
        .saturating_sub(frames.first().map(|f| f.shots_fired_total).unwrap_or(0));
    let any_lmb = frames.iter().any(|f| f.lmb_pressed);
    assert_eq!(fired_delta, 0, "[{label}] 用例构造错误：并非零开火局");
    assert!(!any_lmb, "[{label}] 用例构造错误：存在开火键按下帧");
    assert_eq!(
        report.overall_summary.kills_total, 0,
        "[{label}] 零开火局产生 {} 个击杀（伪击杀）：目标消失 / 血量归零被当成了玩家击杀",
        report.overall_summary.kills_total
    );
}

fn matched_perf(
    name: &str,
    kills: u32,
    fired: u32,
    hit: u32,
    duration_sec: f64,
) -> OfficialPerfSummary {
    OfficialPerfSummary {
        perf_file_matched: true,
        scenario_name: name.to_string(),
        scenario_hash: format!("qa-seed-{name}"),
        timestamp_utc: "2026-12-09T12:00:00Z".to_string(),
        duration_sec,
        official_shots_fired: fired,
        official_shots_hit: hit,
        official_kills: kills,
        official_score: 0.0,
        official_kills_verified: true,
        ..Default::default()
    }
}

// ===========================================================================
// 工况 a —— 0 击杀无敌纯跟枪局
// ===========================================================================

/// 无敌纯跟枪（`Ascended Tracking 90 invincible fixed` 规则）：靶标血量恒定、计数器持续递增。
///
/// 不变量：已匹配官方成绩（kills=0）时 `kills_total == 0` 且三项 TTK 归零；
/// 未匹配官方成绩时启发式也**不得**产生伪击杀；光束会话必须清空 `shot_events`。
#[test]
fn stress_a_zero_kill_invincible_tracking() {
    let seed = load_sce_seed("Ascended Tracking 90 invincible fixed.sce");
    let mut rng = Lcg::new(1);

    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t = 0.0_f64;
    let mut fired = 0u32;
    let mut hit = 0u32;
    let dt = seed.tbs_ms.clamp(10.0, 25.0);
    while t < 30_000.0 {
        let y = (t / 1000.0).sin() as f32 * 400.0;
        let b = bot(1, [1000.0, y, 0.0], seed.max_health, seed.max_health, &seed);
        let mut f = frame(t, fired, hit, true, &[b]);
        f.cam_rot = [0.0, (y / 1000.0).atan() * 57.295_78, 0.0];
        frames.push(f);
        t += dt + rng.range(-0.4, 0.4);
        fired += 1;
        if fired.is_multiple_of(2) {
            hit += 1;
        }
    }

    let perf = matched_perf("Ascended Tracking 90 invincible fixed", 0, fired, hit, 30.0);
    let report = run_case("a/已匹配", &frames, Some(&perf));
    assert_eq!(
        report.overall_summary.kills_total, 0,
        "官方 kills=0 时必须严格采信官方"
    );
    assert!(
        report.is_beam_tracking_session,
        "20ms 连续跟靶必须判为连续光束"
    );
    assert!(report.shot_events.is_empty(), "光束会话必须清空逐发事件");

    // 未匹配官方成绩：启发式不得因为「血量恒定 / 目标未消失」而编造击杀
    let unmatched = run_case("a/未匹配", &frames, None);
    assert_eq!(
        unmatched.overall_summary.kills_total, 0,
        "无敌纯跟枪局在未匹配官方成绩时产生伪击杀 {}",
        unmatched.overall_summary.kills_total
    );
    assert_eq!(
        (
            unmatched.overall_summary.avg_ttk_ms,
            unmatched.overall_summary.median_ttk_ms,
            unmatched.overall_summary.p90_ttk_ms
        ),
        (0.0, 0.0, 0.0),
        "0 击杀局不得出现伪 TTK"
    );
}

// ===========================================================================
// 工况 b —— 交白卷局
// ===========================================================================

/// 0 开枪 / 0 命中：只有靶标与镜头，没有开火。
#[test]
fn stress_b_blank_session_zero_shots() {
    let seed = load_sce_seed("Click and Move CS2.sce");
    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t = 0.0_f64;
    while t < 5_000.0 {
        let b = bot(
            1,
            [1000.0, 0.0, 0.0],
            seed.max_health,
            seed.max_health,
            &seed,
        );
        frames.push(frame(t, 0, 0, false, &[b]));
        t += 8.0;
    }

    let perf = matched_perf("Click and Move CS2", 0, 0, 0, 5.0);
    let report = run_case("b/零开枪", &frames, Some(&perf));
    assert_eq!(report.overall_summary.kills_total, 0);
    assert_eq!(
        report.overall_summary.accuracy_pct, 0.0,
        "0 开枪局命中率必须为 0"
    );
    assert_no_kills_without_fire("b/零开枪", &frames, &report);
}

/// 只开枪不命中：计数器 fired 递增、hit 恒为 0。
#[test]
fn stress_b_all_misses_session() {
    let seed = load_sce_seed("Click and Move CS2.sce");
    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t = 0.0_f64;
    let mut fired = 0u32;
    while t < 6_000.0 {
        let b = bot(
            1,
            [1000.0, 0.0, 0.0],
            seed.max_health,
            seed.max_health,
            &seed,
        );
        frames.push(frame(t, fired, 0, fired.is_multiple_of(20), &[b]));
        t += 180.0;
        fired += 1;
    }

    let perf = matched_perf("Click and Move CS2", 0, fired, 0, 6.0);
    let report = run_case("b/全空枪", &frames, Some(&perf));
    assert_eq!(
        report.overall_summary.kills_total, 0,
        "全空枪局不得产生击杀"
    );
    assert_eq!(report.overall_summary.accuracy_pct, 0.0);
    assert!(
        report.session_meta.integrity_check.telemetry_shots_hit
            <= report.session_meta.integrity_check.telemetry_shots_fired,
        "命中数不得超过射击数"
    );
}

// ===========================================================================
// 工况 c —— 极短局与超长高频局
// ===========================================================================

/// 极短局（< 3 秒）：包括只有 12 帧（96ms）的极端窗口。
#[test]
fn stress_c_ultra_short_sessions() {
    let seed = load_sce_seed("1wall 6targets small.sce");
    for (label, frame_count, dt) in [("c/12帧", 12usize, 8.0_f64), ("c/2.5秒", 313usize, 8.0_f64)]
    {
        let mut frames = Vec::with_capacity(frame_count);
        let mut fired = 0u32;
        for i in 0..frame_count {
            let t = i as f64 * dt;
            let b = bot(
                1,
                [1000.0, 0.0, 0.0],
                seed.max_health,
                seed.max_health,
                &seed,
            );
            frames.push(frame(t, fired, 0, false, &[b]));
            if i % 3 == 0 {
                fired += 1;
            }
        }
        let perf = matched_perf(
            "1wall 6targets small",
            0,
            fired,
            0,
            frame_count as f64 * dt / 1000.0,
        );
        let report = run_case(label, &frames, Some(&perf));
        assert_eq!(report.overall_summary.kills_total, 0);
        assert!(report.session_meta.duration_sec >= 0.0);
    }
}

/// 超长高频射击局（120 秒 @ 10ms）+ 超过回放窗口上限（> 160 秒）触发 `is_truncated_window`。
#[test]
fn stress_c_ultra_long_high_frequency_sessions() {
    let seed = load_sce_seed("Air CELESTIAL No UFO Medium.sce");

    // 1) 120 秒 @ 10ms
    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t = 0.0_f64;
    let mut fired = 0u32;
    let mut hit = 0u32;
    while t < 120_000.0 {
        let y = (t / 700.0).sin() as f32 * 300.0;
        let b = bot(1, [1000.0, y, 0.0], seed.max_health, seed.max_health, &seed);
        let mut f = frame(t, fired, hit, true, &[b]);
        f.cam_rot = [0.0, (y / 1000.0).atan() * 57.295_78, 0.0];
        frames.push(f);
        t += 10.0;
        fired += 1;
        if !fired.is_multiple_of(3) {
            hit += 1;
        }
    }
    let perf = matched_perf("Air CELESTIAL No UFO Medium", 0, fired, hit, 120.0);
    let report = run_case("c/120秒", &frames, Some(&perf));
    assert!(
        report.is_beam_tracking_session,
        "10ms 连续高频必须判为连续光束"
    );
    assert_eq!(report.overall_summary.kills_total, 0);

    // 2) 200 秒 @ 8ms（25000 帧）→ 必须触发回放窗口截断标记
    let mut long_frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t2 = 0.0_f64;
    let mut fired2 = 0u32;
    while t2 < 200_000.0 {
        let b = bot(
            1,
            [1000.0, 0.0, 0.0],
            seed.max_health,
            seed.max_health,
            &seed,
        );
        long_frames.push(frame(t2, fired2, fired2 / 2, true, &[b]));
        t2 += 8.0;
        fired2 += 1;
    }
    let perf2 = matched_perf("Air CELESTIAL No UFO Medium", 0, fired2, fired2 / 2, 200.0);
    let report2 = run_case("c/200秒", &long_frames, Some(&perf2));
    assert_eq!(report2.overall_summary.kills_total, 0);

    let replay = build_session_replay(
        &long_frames,
        "Air CELESTIAL No UFO Medium",
        0,
        report2.is_beam_tracking_session,
    )
    .expect("200 秒局应生成回放侧车");
    assert_replay_invariants("c/200秒", &replay);
    assert!(
        replay.is_truncated_window,
        "200 秒局（25000 源帧 > MAX_REPLAY_FRAMES=20000）必须置 is_truncated_window = true，\
         否则 GUI 不会提示「仅展示最近一段」"
    );
}

// ===========================================================================
// 工况 d —— 负回血 / 暂停 / 时间戳异常 / >16 靶
// ===========================================================================

/// 负回血自动死亡（`AntiCentering Valorant` 规则：HealthRegenPerSec < 0）**已匹配**官方 kills=0。
///
/// 不变量：官方成绩为权威，伪击杀不得进入报告，TTK 必须归零。
#[test]
fn stress_d_negative_regen_matched_official_zero_kills() {
    let seed = SceSeed {
        max_health: 100.0,
        health_regen_per_s: -2.0,
        ..load_sce_seed("AntiCentering Valorant.sce")
    };
    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t = 0.0_f64;
    let mut actor = 1u64;
    let mut health = seed.max_health;
    while t < 20_000.0 {
        let b = bot(actor, [1000.0, 0.0, 0.0], health, seed.max_health, &seed);
        frames.push(frame(t, 0, 0, false, &[b]));
        t += 20.0;
        health += seed.health_regen_per_s * 0.02;
        if health <= 0.0 {
            health = seed.max_health;
            actor += 1; // 自动死亡后以新 Actor 重新生成
        }
    }

    let perf = matched_perf("AntiCentering Valorant", 0, 0, 0, 20.0);
    let report = run_case("d/负回血已匹配", &frames, Some(&perf));
    assert_eq!(
        report.overall_summary.kills_total, 0,
        "官方 kills=0 必须严格采信"
    );
    assert_no_kills_without_fire("d/负回血已匹配", &frames, &report);
}

/// **回归守卫**（曾被预设为高危盲区，实测**未复现**）：负回血自动死亡 + **未匹配**官方成绩。
///
/// 靶标血量线性归零后换 Actor 重新生成，`switching_analyzer::detect_kills` 并未把「血量归零 / 目标更替」
/// 当作击杀（实测 `kills_total == 0`）。保留此用例作为守卫：一旦将来 `detect_kills` 放宽判据，
/// 这里会立刻变红。
#[test]
fn stress_d_negative_regen_unmatched_must_not_fake_kills() {
    let seed = SceSeed {
        max_health: 100.0,
        health_regen_per_s: -2.0,
        ..load_sce_seed("AntiCentering Valorant.sce")
    };
    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t = 0.0_f64;
    let mut actor = 1u64;
    let mut health = seed.max_health;
    while t < 20_000.0 {
        let b = bot(actor, [1000.0, 0.0, 0.0], health, seed.max_health, &seed);
        frames.push(frame(t, 0, 0, false, &[b]));
        t += 20.0;
        health += seed.health_regen_per_s * 0.02;
        if health <= 0.0 {
            health = seed.max_health;
            actor += 1;
        }
    }

    let report = run_case("d/负回血未匹配", &frames, None);
    assert_no_kills_without_fire("d/负回血未匹配", &frames, &report);
}

/// **已知缺陷探针（QA-BUG-004）**：> 16 靶槽位搅动（`MAX_TRACKED_BOTS = 16` 截断）。
///
/// 密集场景每帧只有前 16 个槽位被采样，Actor 在槽位间更替；`detect_kills` 找不到 `prev_bot`
/// 时走「消失 = 击杀」分支，零开火局产生伪击杀。
#[test]
#[ignore = "QA-BUG-004：>16 靶槽位搅动在未匹配官方成绩时产生伪击杀（等待修复 Agent）"]
fn stress_d_slot_churn_beyond_16_targets_must_not_fake_kills() {
    let seed = load_sce_seed("1wall 6targets small.sce");
    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t = 0.0_f64;
    let mut generation = 0u64;
    while t < 10_000.0 {
        // 每 500ms 整体换一批 Actor（模拟密集场景槽位更替）
        if (t as u64).is_multiple_of(500) {
            generation += 1;
        }
        let mut bots = Vec::with_capacity(16);
        for slot in 0..16u64 {
            let actor = generation * 100 + slot;
            bots.push(bot(
                actor,
                [1000.0, slot as f32 * 40.0 - 300.0, 0.0],
                seed.max_health,
                seed.max_health,
                &seed,
            ));
        }
        frames.push(frame(t, 0, 0, false, &bots));
        t += 20.0;
    }

    let report = run_case("d/槽位搅动", &frames, None);
    eprintln!(
        "[QA-BUG-004 证据] 零开火 10s、16 槽位每 500ms 换一批 Actor → kills_total={} avg_ttk_ms={} accuracy_pct={} shot_events={} perf_matched={}",
        report.overall_summary.kills_total,
        report.overall_summary.avg_ttk_ms,
        report.overall_summary.accuracy_pct,
        report.shot_events.len(),
        report.session_meta.integrity_check.perf_file_matched
    );
    assert_no_kills_without_fire("d/槽位搅动", &frames, &report);
}

/// 中途暂停长停顿 + 时间戳重复 / 轻度乱序。
///
/// 不变量：不得 panic；时长非负且有限；回放时间轴自洽（`duration_ms == Σ dt_ms`）。
#[test]
fn stress_d_pause_and_timestamp_anomalies() {
    let seed = load_sce_seed("Smoothbot Click CRIT.sce");
    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t = 0.0_f64;
    let mut fired = 0u32;
    let mut hit = 0u32;
    let mut rng = Lcg::new(4);

    // 段 A：正常 8ms 帧
    for _ in 0..200 {
        let b = bot(
            1,
            [1000.0, 0.0, 0.0],
            seed.max_health,
            seed.max_health,
            &seed,
        );
        frames.push(frame(t, fired, hit, false, &[b]));
        t += 8.0;
        fired += 1;
        if fired.is_multiple_of(2) {
            hit += 1;
        }
    }
    // 中途暂停：20 秒断档
    t += 20_000.0;
    // 段 B：时间戳重复 + 轻度乱序（回退 2ms）+ 正常推进
    for i in 0..200 {
        let b = bot(
            1,
            [1000.0, 0.0, 0.0],
            seed.max_health,
            seed.max_health,
            &seed,
        );
        let jitter = match i % 5 {
            0 => 0.0,  // 重复时间戳
            1 => -2.0, // 轻度乱序
            _ => rng.range(0.0, 8.0),
        };
        frames.push(frame((t + jitter).max(0.0), fired, hit, false, &[b]));
        t += 8.0;
        fired += 1;
    }

    let report = run_case("d/暂停+乱序", &frames, None);
    assert_non_negative(
        "d/暂停+乱序",
        "duration_sec",
        report.session_meta.duration_sec,
    );
    assert_eq!(
        report.overall_summary.kills_total, 0,
        "未开火命中的暂停局不得产生击杀"
    );
}

// ===========================================================================
// 工况 e —— 特殊字符项目名与残缺 .sce
// ===========================================================================

/// 项目名含括号 / 斜杠 / 反斜杠 / 空格 / 中文 / emoji / 超长 / 控制字符：
/// 解算、JSON 往返、回放侧车、场景分类四条路径都不得 panic。
#[test]
fn stress_e_special_character_scenario_names() {
    let seed = load_sce_seed("Narrow Strafe.sce");
    let names = [
        "Smoothbot (Click) CRIT",
        "A/B Testing \\ Scenario",
        "中文 场景 名称 测试",
        "  前后空格  ",
        "emoji 🎯 scenario",
        "tab\tand\nnewline",
        "null\u{0}char",
        &"超长名称".repeat(80),
        "",
    ];

    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t = 0.0_f64;
    let mut fired = 0u32;
    while t < 4_000.0 {
        let b = bot(
            1,
            [1000.0, 0.0, 0.0],
            seed.max_health,
            seed.max_health,
            &seed,
        );
        frames.push(frame(t, fired, fired / 2, true, &[b]));
        t += 8.0;
        fired += 1;
    }

    for name in names {
        let perf = matched_perf(name, 0, fired, fired / 2, 4.0);
        let report = run_case(&format!("e/{name:?}"), &frames, Some(&perf));
        assert_eq!(report.session_meta.scenario_name, name);

        // 场景分类（GUI 展示层）不得 panic
        let _ = catch_unwind(AssertUnwindSafe(|| {
            classify_scenario_category(name, false, false, 0, fired, 0.0)
        }))
        .unwrap_or_else(|_| panic!("[e/{name:?}] classify_scenario_category 发生 panic"));

        // 回放侧车不得 panic
        let built = catch_unwind(AssertUnwindSafe(|| {
            build_session_replay(&frames, name, 0, report.is_beam_tracking_session)
        }));
        assert!(
            built.is_ok(),
            "[e/{name:?}] build_session_replay 发生 panic"
        );
    }
}

/// 末尾截断的残缺 `.sce`：解析器不得 panic，且不得产出非法包围盒。
#[test]
fn stress_e_truncated_sce_files_never_panic() {
    use kovaaks_telemetry::collector::sce_map_loader::parse_sce_map_boxes;

    let dir = fixtures_dir();
    let mut files: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.eq_ignore_ascii_case("sce"))
            {
                files.push(p);
            }
        }
    }
    files.sort();
    assert!(
        !files.is_empty(),
        "缺少归档语料 {}；请先运行 `py scripts/sync_playlist_scenarios.py`",
        dir.display()
    );

    for path in files {
        let bytes = std::fs::read(&path).expect("应能读取归档 .sce");
        let text = String::from_utf8_lossy(&bytes).to_string();
        for cut in [
            0usize,
            1,
            text.len() / 2,
            text.len().saturating_sub(1),
            text.len(),
        ] {
            let mut idx = cut.min(text.len());
            while idx > 0 && !text.is_char_boundary(idx) {
                idx -= 1;
            }
            let prefix = &text[..idx];
            let result = catch_unwind(AssertUnwindSafe(|| parse_sce_map_boxes(prefix)));
            assert!(
                result.is_ok(),
                "[e/截断] {} 截断到 {cut} 字节时解析 panic",
                path.display()
            );
            let boxes = result.unwrap();
            assert!(
                boxes.len() <= 1024,
                "[e/截断] 包围盒数量越界 {}",
                boxes.len()
            );
            for b in &boxes {
                for axis in 0..3 {
                    assert!(
                        b.min_cm[axis] <= b.max_cm[axis],
                        "[e/截断] {} 出现 min > max",
                        path.display()
                    );
                }
                assert!(
                    b.surface_kind <= 3,
                    "[e/截断] surface_kind 非法 {}",
                    b.surface_kind
                );
            }
        }
    }
}

// ===========================================================================
// 盲区 1 互为约束对（`QA_PLAN.md` §3 盲区 1）
// ===========================================================================

/// **已知缺陷探针（QA-BUG-005）**：高频 burst + 秒级停火不得被判为连续光束。
///
/// 20ms 节拍 × 20 发 burst + 3 秒停火，重复 6 轮。间隔中位数 = 20ms ≤ 25ms，
/// 现行 `detect_beam_tracking_session` 签名一**立即返回 true**（无任何连续性守卫），
/// 于是 `shot_events` 被清空、甩枪 / 反应漏斗 / 点击牵拉被归零 —— 逐发分析不可恢复地销毁。
#[test]
#[ignore = "QA-BUG-005：≥40 发/秒 burst + 秒级停火被误判为连续光束（等待修复 Agent）"]
fn probe_high_freq_burst_with_pauses_must_not_be_beam() {
    let seed = load_sce_seed("Smoothbot Click CRIT.sce");
    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t = 0.0_f64;
    let mut fired = 0u32;
    let mut hit = 0u32;
    let b = bot(
        1,
        [1000.0, 0.0, 0.0],
        seed.max_health,
        seed.max_health,
        &seed,
    );
    frames.push(frame(t, fired, hit, false, &[b]));

    for round in 0..6u32 {
        let target = bot(
            u64::from(round) + 1,
            [1000.0, 0.0, 0.0],
            seed.max_health,
            seed.max_health,
            &seed,
        );
        for _ in 0..20u32 {
            t += 20.0;
            fired += 1;
            hit += 1;
            frames.push(frame(t, fired, hit, true, &[target]));
        }
        if round < 5 {
            t += 3_000.0;
            frames.push(frame(t, fired, hit, false, &[target]));
        }
    }

    let report = run_case("probe/burst+停火", &frames, None);
    eprintln!(
        "[QA-BUG-005 证据] 6 段×20 发 20ms burst + 段间 3s 停火 → is_beam_tracking_session={} shot_events={} kills_total={} accuracy_pct={} avg_ttk_ms={}",
        report.is_beam_tracking_session,
        report.shot_events.len(),
        report.overall_summary.kills_total,
        report.overall_summary.accuracy_pct,
        report.overall_summary.avg_ttk_ms
    );
    assert!(
        !report.is_beam_tracking_session,
        "6 段 20 发 20ms burst + 段间 3s 停火的离散点射被误判为连续光束：\
         签名一（中位间隔 ≤ 25ms）缺少连续性守卫"
    );
    assert!(
        !report.shot_events.is_empty(),
        "离散点射会话必须保留逐发事件（当前 0 条），否则 Shot Timeline 与反应漏斗整页失效"
    );
}

/// **回归守卫**（与上面的探针互为约束）：真正连续的 20ms 光束必须仍被判为连续光束，
/// 防止修复时把真实光束一起否掉。
#[test]
fn guard_continuous_high_freq_beam_must_still_be_beam() {
    let seed = load_sce_seed("Air CELESTIAL No UFO Medium.sce");
    let mut rng = Lcg::new(9);
    let mut frames: Vec<WorldFrameSnapshot> = Vec::new();
    let mut t = 0.0_f64;
    let mut fired = 0u32;
    let mut hit = 0u32;
    let b = bot(
        1,
        [1000.0, 0.0, 0.0],
        seed.max_health,
        seed.max_health,
        &seed,
    );
    frames.push(frame(t, fired, hit, false, &[b]));
    while t < 30_000.0 {
        t += 20.0 + rng.range(-0.6, 0.6);
        fired += 1;
        if fired.is_multiple_of(2) {
            hit += 1;
        }
        frames.push(frame(t, fired, hit, true, &[b]));
    }

    let report = run_case("guard/连续光束", &frames, None);
    assert!(
        report.is_beam_tracking_session,
        "连续 30s、20ms 节拍的跟靶必须仍被判为连续光束（修复不得误伤真实光束）"
    );
    assert!(report.shot_events.is_empty(), "光束会话必须清空逐发事件");
}
