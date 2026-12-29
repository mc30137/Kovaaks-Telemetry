use super::*;
mod perf_history;
mod w6_history;
use crate::gui::data::{
    aggregate_same_scenario_reports, classify_scenario_category, collect_available_dates,
    collect_available_scenarios_by_recency, extract_date_day, filter_same_scenario_entries,
    has_shot_events, has_smoothness_metrics, history_ttk_values, is_beam_tick_session,
    is_continuous_beam_tracking, kpi_metric_mode, matches_session_filters,
    matches_session_filters_with_scenario, opening_baseline_compensation,
    ttk_sample_valid_with_shots, KpiMetricMode, ScenarioCategory, ScenarioTimeScope,
};
use crate::gui::tabs::ShotFilter;
use crate::types::{
    OverallSummary, ShotEventRecord, TrackingAnalysis, TrackingDirectional8Way,
    TrackingDirectionalSectorStats, TrackingHeatmapGrid,
};

#[test]
fn test_parse_mixed_timestamps_and_chronological_sort() {
    // 1. 旧数字毫秒字符串（A 修复前导出，如 1wall_6targets_small_EXAMPLE_EPOCH.json）
    let ts_legacy_ms = "1795372990000";
    let ms1 = parse_timestamp_utc_to_epoch_ms(ts_legacy_ms).expect("应解析旧毫秒数字串");
    assert_eq!(ms1, 1_795_372_990_000);
    assert_eq!(format_epoch_ms_short_utc(ms1), "2026-11-22 18:43");

    // 2. 新 ISO-8601 UTC 字符串（A 修复后导出）
    let ts_iso = "2026-11-22T18:43:10Z";
    let ms2 = parse_timestamp_utc_to_epoch_ms(ts_iso).expect("应解析 ISO-8601 UTC");
    assert_eq!(ms2, 1_795_372_990_000);

    // 3. 回填会话 ISO-8601（2026-11-22T18:23:34Z，早于 18:43:10Z）
    let ts_backfill = "2026-11-22T18:23:34Z";
    let ms_bf = parse_timestamp_utc_to_epoch_ms(ts_backfill).expect("应解析回填 ISO");
    assert!(
        ms_bf < ms1,
        "18:23:34Z ({}) 必须在 1795372990000 / 18:43:10Z ({}) 之前",
        ms_bf,
        ms1
    );

    // 4. 秒级数字兜底（< 1e11）
    let ms_sec = parse_timestamp_utc_to_epoch_ms("1795372990").expect("应解析秒级数字串");
    assert_eq!(ms_sec, 1_795_372_990_000);
}

#[test]
fn test_coordinate_system_and_synthetic_detection() {
    assert!(is_valid_3d_coordinate_system(
        "view_aligned_target_plane_normalized_uv"
    ));
    assert!(is_valid_3d_coordinate_system(
        "target_centric_normalized_radius_1"
    ));
    assert!(!is_valid_3d_coordinate_system(
        "backfilled_rawinput_only_no_3d_target_pos"
    ));
    assert!(is_backfill_coordinate_system(
        "backfilled_rawinput_only_no_3d_target_pos"
    ));
    assert!(is_synthetic_scenario_hash("live_telemetry_verify"));
    assert!(is_synthetic_scenario_hash("a8f9d2c1e4b5"));
    assert!(!is_synthetic_scenario_hash(
        "7378a811f430b6072d052a75896afb98"
    ));
}

#[test]
fn test_ttk_sample_valid_rejects_zero_kill_runs() {
    // 连续跟靶 / 无击杀场景整局 0 击杀：即使历史值 250ms 也不得视为有效 TTK 样本
    assert!(!ttk_sample_valid(0.0, 0));
    assert!(!ttk_sample_valid(250.19, 0));
    assert!(!ttk_sample_valid(0.0, 5));
    // 正常击杀局
    assert!(ttk_sample_valid(250.19, 5));
    assert!(ttk_sample_valid(80.0, 3));
    // 历史高射速光束跟靶伪击杀局（shots_fired >= 2000 && kills_total <= 2 && avg_ttk_ms < 500.0）
    assert!(is_legacy_beam_false_kill_sample(5400, 1, 249.7));
    assert!(is_legacy_beam_false_kill_sample(5200, 2, 250.19));
    assert!(!ttk_sample_valid_with_shots(249.7, 1, 5400));
    assert!(!ttk_sample_valid_with_shots(250.19, 2, 5200));
    // 常规点射或真击杀跟靶局（如 SmoothBot 12 杀 TTK ~2600ms，或点射 105 发 97 杀）不受影响
    assert!(ttk_sample_valid_with_shots(2600.0, 12, 4788));
    assert!(ttk_sample_valid_with_shots(249.7, 2, 120));
}

#[test]
fn test_history_ttk_values_skips_zero_samples() {
    let mk = |ttk: f32, kills: u32| SessionSummaryEntry {
        goal_evidence: None,
        path: PathBuf::new(),
        file_name: String::new(),
        scenario_name: "VT Controlsphere Viscose Easier".to_string(),
        scenario_hash: String::new(),
        timestamp_utc: String::new(),
        epoch_ms: 0,
        date_label: String::new(),
        date_day: String::new(),
        category: ScenarioCategory::Tracking,
        coordinate_system: String::new(),
        is_backfill: false,
        is_synthetic: false,
        is_empty_run: false,
        is_incomplete: false,
        had_pause: false,
        score_known: true,
        official_score: 0.0,
        accuracy_pct: 0.0,
        kills_total: kills,
        avg_ttk_ms: ttk,
        on_target_initial_pct: 0.0,
        overshoot_pct: 0.0,
        ldlj: 0.0,
        path_eff_pct: 0.0,
        max_on_target_streak_ms: 0.0,
        sector_settings: None,
        modified_epoch_secs: 0,
        duration_sec: 60.0,
        cm_per_360: None,
    };
    let a = mk(250.19, 2);
    let b = mk(0.0, 0);
    let c = mk(80.0, 3);
    let hist: Vec<&SessionSummaryEntry> = vec![&a, &b, &c];
    // 0 击杀局（b）被剔除，仅保留 250.19 与 80.0
    assert_eq!(history_ttk_values(&hist), vec![250.19, 80.0]);
    let vals = history_ttk_values(&hist);
    let avg = vals.iter().sum::<f32>() / vals.len() as f32;
    assert!(
        (avg - 165.095).abs() < 1e-3,
        "均值应为 165.095，实际 {}",
        avg
    );
    let pb = vals.iter().copied().fold(f32::INFINITY, f32::min);
    assert!((pb - 80.0).abs() < 1e-6, "PB 应为 80.0，实际 {}", pb);
}

/// 构造用于「连续光束跟靶视图自适应」判定测试的合成报告。
fn make_tracking_report(
    applicable: bool,
    official_shots: u32,
    event_count: usize,
    per_event_total_ms: f32,
) -> AiCoachSessionReport {
    let mut report = AiCoachSessionReport::default();
    report.tracking_analysis.applicable = applicable;
    report.session_meta.integrity_check.official_shots_fired = official_shots;
    report.shot_events = (0..event_count)
        .map(|i| ShotEventRecord {
            shot_id: i as u32,
            ttfm_ms: per_event_total_ms * 0.4,
            primary_flick_ms: per_event_total_ms * 0.3,
            micro_corr_ms: per_event_total_ms * 0.2,
            trigger_delay_ms: per_event_total_ms * 0.1,
            ..Default::default()
        })
        .collect();
    report
}

#[test]
fn test_beam_tick_and_continuous_tracking_view_switch() {
    // 非光束的普通点击 / 甩枪场景：事件量大也不得判为光束 tick，更不得切换视图
    let click_run = make_tracking_report(false, 5000, 1200, 20.0);
    assert!(is_beam_tick_session(&click_run));
    assert!(!is_continuous_beam_tracking(&click_run));

    // 光束转火 / 点射（如 StaticSwitchingVox）：逐 tick 伪造事件但无持续跟靶段，
    // 应隐藏点击口径，但不得声称可展示跟靶同步动力学
    let beam_switching = make_tracking_report(false, 3533, 3531, 10.2);
    assert!(is_beam_tick_session(&beam_switching));
    assert!(!is_continuous_beam_tracking(&beam_switching));

    // 权威信号：跟靶可分析 + 光束批采样（事件数远小于官方 tick 数）
    let beam_batched = make_tracking_report(true, 5400, 120, 20.0);
    assert!(is_beam_tick_session(&beam_batched));
    assert!(is_continuous_beam_tracking(&beam_batched));

    // 无官方 .perf 匹配时退化启发式：样本充足且逐 tick 间隔中位数 < 35ms
    let no_perf_beam = make_tracking_report(true, 0, 400, 20.0);
    assert!(is_continuous_beam_tracking(&no_perf_beam));

    // 真实点击式跟靶（如 SmoothBot 真实点击局 / Pasu 点射）：单发耗时远大于 35ms
    let real_click_tracking = make_tracking_report(true, 0, 400, 260.0);
    assert!(!is_beam_tick_session(&real_click_tracking));
    assert!(!is_continuous_beam_tracking(&real_click_tracking));

    // 样本不足时不做判定，避免误判
    let sparse = make_tracking_report(true, 0, 50, 20.0);
    assert!(!is_beam_tick_session(&sparse));
    assert!(!is_continuous_beam_tracking(&sparse));
}

/// 任务包 E 起，光束会话在解算层就不产出逐发事件，`shot_events` 为空数组。
/// 此时逐 tick 判据必然失效，必须由 `has_shot_events` 兜底，否则 Tab 3 会退回点击口径
/// 渲染一张全零反应漏斗（2026-11-24 实机截图即为此现象）。
#[test]
fn test_suppressed_shot_events_fall_back_to_non_click_view() {
    // 光束跟靶局：事件被解算层抑制，但 tracking.applicable 仍为真 -> 仍展示跟靶同步动力学
    let suppressed_tracking = make_tracking_report(true, 3597, 0, 0.0);
    assert!(!is_beam_tick_session(&suppressed_tracking));
    assert!(is_continuous_beam_tracking(&suppressed_tracking));
    assert!(!has_shot_events(&suppressed_tracking));
    // 解算层抑制逐发事件时仍可能保留平滑度；默认报告全 0 视为不可用
    assert!(!has_smoothness_metrics(&suppressed_tracking));

    let mut with_smoothness = make_tracking_report(true, 3597, 0, 0.0);
    with_smoothness
        .smoothness_and_mechanics
        .log_dimensionless_jerk_avg = -14.686;
    assert!(has_smoothness_metrics(&with_smoothness));

    // 零事件且无跟靶段（武器句柄未挂载 / 光束转火）：不得声称可展示跟靶动力学
    let suppressed_switching = make_tracking_report(false, 121, 0, 0.0);
    assert!(!is_continuous_beam_tracking(&suppressed_switching));
    assert!(!has_shot_events(&suppressed_switching));

    // 有逐发事件的常规会话不受影响
    let normal = make_tracking_report(false, 102, 102, 560.0);
    assert!(has_shot_events(&normal));
    assert!(!is_continuous_beam_tracking(&normal));
}

/// 任务包 F2：权威字段 `is_beam_tracking_session`（`#[serde(default)]`）的接入与旧 JSON 兼容。
///
/// 用「序列化 -> 删除字段 -> 反序列化」模拟两代格式，避免测试依赖具体的 `output/sessions` 文件。
#[test]
fn test_beam_flag_serde_compat_and_kpi_mode() {
    let mut report = AiCoachSessionReport::default();
    report.tracking_analysis.applicable = true;
    report.tracking_analysis.velocity_gain_mean = 0.971;
    report.tracking_analysis.time_on_target_pct = 23.7;
    report.is_beam_tracking_session = true;
    report
        .session_meta
        .integrity_check
        .opening_baseline_compensated_fired = 314;
    report
        .session_meta
        .integrity_check
        .opening_baseline_compensated_hit = 60;

    // —— 新格式（任务包 E）：显式携带权威字段 ——
    let json = serde_json::to_string(&report).expect("报告应可序列化");
    let parsed: AiCoachSessionReport = serde_json::from_str(&json).expect("新格式应可反序列化");
    assert!(parsed.is_beam_tracking_session);
    // 0 条逐发事件时逐 tick 启发式必然失效，必须靠权威字段判为光束口径
    assert!(!has_shot_events(&parsed));
    assert!(is_beam_tick_session(&parsed));
    assert!(is_continuous_beam_tracking(&parsed));
    assert_eq!(kpi_metric_mode(&parsed), KpiMetricMode::BeamTracking);
    assert_eq!(opening_baseline_compensation(&parsed), Some((314, 60)));

    // —— 旧格式（2026-11-22 / 2026-11-24 之前导出）：字段缺失，反序列化为 false ——
    let legacy_json = json.replace(",\"is_beam_tracking_session\":true", "");
    assert!(!legacy_json.contains("is_beam_tracking_session"));
    let legacy: AiCoachSessionReport =
        serde_json::from_str(&legacy_json).expect("旧格式应可反序列化");
    assert!(!legacy.is_beam_tracking_session);
    // 无逐发事件 + applicable，仍按既有兜底落到跟靶口径（历史样本行为不退化）
    assert!(is_continuous_beam_tracking(&legacy));
    assert_eq!(kpi_metric_mode(&legacy), KpiMetricMode::BeamTracking);
    // 补偿字段同样兼容旧格式
    assert_eq!(opening_baseline_compensation(&legacy), Some((314, 60)));
}

/// 任务包 F2：三种 KPI 横幅口径的解析。
#[test]
fn test_kpi_metric_mode_resolution() {
    // 真实点击 / 甩枪局：保持原始 6 卡点击口径
    let click = make_tracking_report(false, 102, 102, 560.0);
    assert!(!click.is_beam_tracking_session);
    assert_eq!(kpi_metric_mode(&click), KpiMetricMode::Click);
    // 无开局补偿时不显示补偿徽章
    assert_eq!(opening_baseline_compensation(&click), None);

    // 旧格式光束转火（无权威字段）：靠逐 tick 启发式判为光束转火口径
    let switching = make_tracking_report(false, 3533, 3531, 10.2);
    assert!(!switching.is_beam_tracking_session);
    assert_eq!(kpi_metric_mode(&switching), KpiMetricMode::BeamSwitching);

    // 新格式光束转火（权威字段 true，但无持续跟靶段）：同为光束转火口径
    let mut declared_switching = make_tracking_report(false, 3597, 0, 0.0);
    declared_switching.is_beam_tracking_session = true;
    assert_eq!(
        kpi_metric_mode(&declared_switching),
        KpiMetricMode::BeamSwitching
    );

    // 新格式连续跟靶（权威字段 true + applicable）：跟靶口径
    let mut declared_tracking = make_tracking_report(true, 5601, 0, 0.0);
    declared_tracking.is_beam_tracking_session = true;
    assert_eq!(
        kpi_metric_mode(&declared_tracking),
        KpiMetricMode::BeamTracking
    );
}

#[test]
fn test_classify_scenario_category_all_four_buckets() {
    // 1. 跟枪（Tracking）
    assert_eq!(
        classify_scenario_category("SmoothBot Perfected Easier", true, true, 12, 5300, 2600.0),
        ScenarioCategory::Tracking
    );
    assert_eq!(
        classify_scenario_category("VT Controlsphere Viscose Easier", true, true, 0, 5949, 0.0),
        ScenarioCategory::Tracking
    );
    assert_eq!(
        classify_scenario_category("Whisphere Viscose Easier", true, true, 0, 29730, 0.0),
        ScenarioCategory::Tracking
    );
    assert_eq!(
        classify_scenario_category("Air Angelic 4 Voltaic", true, true, 0, 4000, 0.0),
        ScenarioCategory::Tracking
    );

    // 2. 静态（Static）
    assert_eq!(
        classify_scenario_category("1wall 6targets small", false, false, 95, 102, 580.0),
        ScenarioCategory::Static
    );
    assert_eq!(
        classify_scenario_category(
            "ww5t Voltaic Slightly Larger",
            false,
            false,
            127,
            142,
            420.0
        ),
        ScenarioCategory::Static
    );
    assert_eq!(
        classify_scenario_category("Tile Frenzy", false, false, 93, 95, 310.0),
        ScenarioCategory::Static
    );
    assert_eq!(
        classify_scenario_category("Tile Frenzy Mini", false, false, 110, 115, 290.0),
        ScenarioCategory::Static
    );
    // 6sphere 固定球不得被误判为跟枪
    assert_eq!(
        classify_scenario_category("1w6sphere Extra Small", false, false, 80, 95, 650.0),
        ScenarioCategory::Static
    );

    // 3. 目标选择（Target Switching）—— 优先于 Static（StaticSwitchingVox 同时含 static 与 switch）
    assert_eq!(
        classify_scenario_category("StaticSwitchingVox", false, true, 108, 3533, 280.0),
        ScenarioCategory::TargetSwitching
    );
    assert_eq!(
        classify_scenario_category("voxTargetSwitch 30%", false, true, 90, 3200, 320.0),
        ScenarioCategory::TargetSwitching
    );
    assert_eq!(
        classify_scenario_category("kinTS Voltaic", false, true, 85, 2900, 340.0),
        ScenarioCategory::TargetSwitching
    );
    assert_eq!(
        classify_scenario_category("Pokeball Frenzy Auto 1w4ts", false, true, 95, 2800, 350.0),
        ScenarioCategory::TargetSwitching
    );

    // 4. 其他（动态点射如 Pasu、Bounce、Popcorn 及未知自定义场景）
    assert_eq!(
        classify_scenario_category("Pasu Voltaic Reload Easier", true, false, 70, 100, 520.0),
        ScenarioCategory::Other
    );
    assert_eq!(
        classify_scenario_category("VT Pasu Novice S5", true, false, 90, 120, 480.0),
        ScenarioCategory::Other
    );
    assert_eq!(
        classify_scenario_category("eth Pasu Micro Easier", false, false, 107, 121, 450.0),
        ScenarioCategory::Other
    );
    assert_eq!(
        classify_scenario_category("My Custom Warmup", false, false, 10, 12, 900.0),
        ScenarioCategory::Other
    );

    // 5. 未知场景名按遥测特征兜底
    assert_eq!(
        classify_scenario_category("Unknown Scenario X", true, true, 0, 5000, 0.0),
        ScenarioCategory::Tracking
    );
    assert_eq!(
        classify_scenario_category("Unknown Scenario Y", false, true, 80, 3000, 310.0),
        ScenarioCategory::TargetSwitching
    );
}

#[test]
fn test_session_date_and_category_filtering() {
    let mk = |name: &str, date_label: &str, cat: ScenarioCategory| SessionSummaryEntry {
        goal_evidence: None,
        path: PathBuf::from(format!("{}.json", name)),
        file_name: format!("{}.json", name),
        scenario_name: name.to_string(),
        scenario_hash: String::new(),
        timestamp_utc: String::new(),
        epoch_ms: 0,
        date_label: date_label.to_string(),
        date_day: extract_date_day(date_label),
        category: cat,
        coordinate_system: String::new(),
        is_backfill: false,
        is_synthetic: false,
        is_empty_run: false,
        is_incomplete: false,
        had_pause: false,
        score_known: true,
        official_score: 0.0,
        accuracy_pct: 0.0,
        kills_total: 0,
        avg_ttk_ms: 0.0,
        on_target_initial_pct: 0.0,
        overshoot_pct: 0.0,
        ldlj: 0.0,
        path_eff_pct: 0.0,
        max_on_target_streak_ms: 0.0,
        sector_settings: None,
        modified_epoch_secs: 0,
        duration_sec: 60.0,
        cm_per_360: None,
    };

    let sessions = vec![
        mk("Tile Frenzy", "2026-11-28 07:30", ScenarioCategory::Static),
        mk(
            "Whisphere Viscose Easier",
            "2026-11-28 07:45",
            ScenarioCategory::Tracking,
        ),
        mk(
            "StaticSwitchingVox",
            "2026-11-24 14:20",
            ScenarioCategory::TargetSwitching,
        ),
        mk(
            "VT Pasu Novice S5",
            "2026-11-24 15:00",
            ScenarioCategory::Other,
        ),
        mk(
            "1wall 6targets small",
            "2026-11-22 18:43",
            ScenarioCategory::Static,
        ),
    ];

    // 日期列表按降序聚合
    let dates = collect_available_dates(&sessions);
    assert_eq!(
        dates,
        vec![
            ("2026-11-28".to_string(), 2),
            ("2026-11-24".to_string(), 2),
            ("2026-11-22".to_string(), 1),
        ]
    );

    // 仅按日期筛选
    let day28: Vec<&str> = sessions
        .iter()
        .filter(|s| matches_session_filters(s, "", Some("2026-11-28"), None))
        .map(|s| s.scenario_name.as_str())
        .collect();
    assert_eq!(day28, vec!["Tile Frenzy", "Whisphere Viscose Easier"]);

    // 仅按项目类型筛选
    let static_runs: Vec<&str> = sessions
        .iter()
        .filter(|s| matches_session_filters(s, "", None, Some(ScenarioCategory::Static)))
        .map(|s| s.scenario_name.as_str())
        .collect();
    assert_eq!(static_runs, vec!["Tile Frenzy", "1wall 6targets small"]);

    // 日期 + 项目类型 + 关键词组合筛选
    let combo: Vec<&str> = sessions
        .iter()
        .filter(|s| {
            matches_session_filters(
                s,
                "vox",
                Some("2026-11-24"),
                Some(ScenarioCategory::TargetSwitching),
            )
        })
        .map(|s| s.scenario_name.as_str())
        .collect();
    assert_eq!(combo, vec!["StaticSwitchingVox"]);

    // 不匹配组合返回空
    assert!(
        sessions
            .iter()
            .filter(|s| {
                matches_session_filters(
                    s,
                    "",
                    Some("2026-11-22"),
                    Some(ScenarioCategory::Tracking),
                )
            })
            .count()
            == 0
    );
}

#[test]
fn test_scenario_filter_orders_by_most_recent_and_matches_exact() {
    let mk_timed = |name: &str, epoch_ms: u64, date_label: &str, cat: ScenarioCategory| {
        SessionSummaryEntry {
            goal_evidence: None,
            path: PathBuf::from(format!("{}_{}.json", name, epoch_ms)),
            file_name: format!("{}_{}.json", name, epoch_ms),
            scenario_name: name.to_string(),
            scenario_hash: String::new(),
            timestamp_utc: String::new(),
            epoch_ms,
            date_label: date_label.to_string(),
            date_day: extract_date_day(date_label),
            category: cat,
            coordinate_system: String::new(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: false,
            had_pause: false,
            score_known: true,
            official_score: 0.0,
            accuracy_pct: 0.0,
            kills_total: 0,
            avg_ttk_ms: 0.0,
            on_target_initial_pct: 0.0,
            overshoot_pct: 0.0,
            ldlj: 0.0,
            path_eff_pct: 0.0,
            max_on_target_streak_ms: 0.0,
            sector_settings: None,
            modified_epoch_secs: 0,
            duration_sec: 60.0,
            cm_per_360: None,
        }
    };

    let sessions = vec![
        // 最新打过（只有 1 局，但时间最新 -> 必须排在最上方 index 0）
        mk_timed(
            "Tile Frenzy Mini",
            1_795_900_900_000,
            "2026-11-29 00:40",
            ScenarioCategory::Static,
        ),
        // 其次最近（2 局）
        mk_timed(
            "Whisphere Viscose Easier",
            1_795_900_500_000,
            "2026-11-28 23:10",
            ScenarioCategory::Tracking,
        ),
        mk_timed(
            "Whisphere Viscose Easier",
            1_795_800_100_000,
            "2026-11-27 18:00",
            ScenarioCategory::Tracking,
        ),
        // 较早项目，即使名字更通用也必须精确区分 Tile Frenzy vs Tile Frenzy Mini
        mk_timed(
            "Tile Frenzy",
            1_795_850_000_000,
            "2026-11-28 10:00",
            ScenarioCategory::Static,
        ),
        mk_timed(
            "Tile Frenzy",
            1_795_700_000_000,
            "2026-11-26 12:00",
            ScenarioCategory::Static,
        ),
    ];

    // 1. 下拉列表必须按“最近一局时间”降序排列：Tile Frenzy Mini -> Whisphere -> Tile Frenzy
    let ordered = collect_available_scenarios_by_recency(&sessions);
    assert_eq!(
        ordered,
        vec![
            ("Tile Frenzy Mini".to_string(), 1),
            ("Whisphere Viscose Easier".to_string(), 2),
            ("Tile Frenzy".to_string(), 2),
        ]
    );

    // 2. 项目筛选必须精确匹配，不把 "Tile Frenzy Mini" 混入 "Tile Frenzy"
    let exact_tf: Vec<u64> = sessions
        .iter()
        .filter(|s| {
            matches_session_filters_with_scenario(s, "", None, Some("Tile Frenzy"), None)
        })
        .map(|s| s.epoch_ms)
        .collect();
    assert_eq!(exact_tf, vec![1_795_850_000_000, 1_795_700_000_000]);

    // 3. 项目 + 日期 + 类型 + 关键词组合筛选
    let combo: Vec<&str> = sessions
        .iter()
        .filter(|s| {
            matches_session_filters_with_scenario(
                s,
                "whisphere",
                Some("2026-11-28"),
                Some("Whisphere Viscose Easier"),
                Some(ScenarioCategory::Tracking),
            )
        })
        .map(|s| s.date_label.as_str())
        .collect();
    assert_eq!(combo, vec!["2026-11-28 23:10"]);
}

#[test]
fn test_filter_same_scenario_time_scopes_and_custom_range() {
    const DAY_MS: u64 = 86_400_000;
    let anchor_ms = 1_795_891_200_000_u64; // 锚点参考时间
    let mk_entry =
        |name: &str, day: &str, offset_days: u64, is_synthetic: bool, is_empty_run: bool| {
            SessionSummaryEntry {
                goal_evidence: None,
                path: PathBuf::from(format!("{}_{}_{}.json", name, day, offset_days)),
                file_name: format!("{}_{}.json", day, offset_days),
                scenario_name: name.to_string(),
                scenario_hash: "abc123".to_string(),
                timestamp_utc: format!("{}T12:00:00Z", day),
                epoch_ms: anchor_ms.saturating_sub(offset_days * DAY_MS),
                date_label: format!("{} 12:00", day),
                date_day: day.to_string(),
                category: ScenarioCategory::Static,
                coordinate_system: "view_aligned_target_plane_normalized_uv".to_string(),
                is_backfill: false,
                is_synthetic,
                is_empty_run,
                is_incomplete: false,
                had_pause: false,
                score_known: true,
                official_score: 100.0,
                accuracy_pct: 90.0,
                kills_total: 80,
                avg_ttk_ms: 400.0,
                on_target_initial_pct: 70.0,
                overshoot_pct: 15.0,
                ldlj: -4.0,
                path_eff_pct: 92.0,
                max_on_target_streak_ms: 0.0,
                sector_settings: None,
                modified_epoch_secs: 0,
                duration_sec: 60.0,
                cm_per_360: None,
            }
        };

    let entries = vec![
        mk_entry("1wall 6targets small", "2026-11-28", 0, false, false),
        mk_entry(
            "1wall 6targets small (Live Capture)",
            "2026-11-24",
            4,
            false,
            false,
        ),
        mk_entry("1wall 6targets small", "2026-11-10", 18, false, false),
        mk_entry("1wall 6targets small", "2026-08-01", 119, false, false),
        mk_entry("1wall 6targets small", "2025-05-01", 576, false, false),
        // 合成局 / 0发空局 / 其他项目必须被剔除
        mk_entry("1wall 6targets small", "2026-11-28", 0, true, false),
        mk_entry("1wall 6targets small", "2026-11-28", 0, false, true),
        mk_entry("Smoothbot Voltaic Easy", "2026-11-28", 0, false, false),
    ];

    assert_eq!(
        filter_same_scenario_entries(
            &entries,
            "1wall 6targets small",
            ScenarioTimeScope::Last1Day,
            anchor_ms,
            "",
            "",
        )
        .len(),
        1
    );
    assert_eq!(
        filter_same_scenario_entries(
            &entries,
            "1wall 6targets small",
            ScenarioTimeScope::Last1Week,
            anchor_ms,
            "",
            "",
        )
        .len(),
        2
    );
    assert_eq!(
        filter_same_scenario_entries(
            &entries,
            "1wall 6targets small",
            ScenarioTimeScope::Last1Month,
            anchor_ms,
            "",
            "",
        )
        .len(),
        3
    );
    assert_eq!(
        filter_same_scenario_entries(
            &entries,
            "1wall 6targets small",
            ScenarioTimeScope::Last1Year,
            anchor_ms,
            "",
            "",
        )
        .len(),
        4
    );
    assert_eq!(
        filter_same_scenario_entries(
            &entries,
            "1wall 6targets small",
            ScenarioTimeScope::AllTime,
            anchor_ms,
            "",
            "",
        )
        .len(),
        5
    );

    // 自定义区间支持起止日期反写自动交换，以及单边开区间
    let swapped = filter_same_scenario_entries(
        &entries,
        "1wall 6targets small",
        ScenarioTimeScope::CustomDateRange,
        anchor_ms,
        "2026-11-28",
        "2026-11-10",
    );
    assert_eq!(swapped.len(), 3);
    assert_eq!(swapped[0].date_day, "2026-11-10");
    assert_eq!(swapped[2].date_day, "2026-11-28");

    let open_start = filter_same_scenario_entries(
        &entries,
        "1wall 6targets small",
        ScenarioTimeScope::CustomDateRange,
        anchor_ms,
        "",
        "2026-11-10",
    );
    assert_eq!(open_start.len(), 3);
}

#[test]
fn test_aggregate_same_scenario_click_and_tracking_reports() {
    // 1) 点击类报告 + 离线回填报告：回填报告不得污染 3D 靶面落点与射弹事件
    let mut r_click_1 = AiCoachSessionReport::default();
    r_click_1.session_meta.scenario_name = "1wall 6targets small".to_string();
    r_click_1.session_meta.timestamp_utc = "2026-11-22T18:00:00Z".to_string();
    r_click_1.session_meta.duration_sec = 60.0;
    r_click_1.session_meta.integrity_check.perf_file_matched = true;
    r_click_1.session_meta.integrity_check.official_score = 100.0;
    r_click_1.session_meta.integrity_check.official_shots_fired = 10;
    r_click_1.session_meta.integrity_check.telemetry_shots_fired = 10;
    r_click_1.session_meta.integrity_check.official_shots_hit = 9;
    r_click_1.session_meta.integrity_check.telemetry_shots_hit = 9;
    r_click_1.overall_summary = OverallSummary {
        accuracy_pct: 90.0,
        kills_total: 9,
        avg_ttk_ms: 420.0,
        median_ttk_ms: 410.0,
        p90_ttk_ms: 480.0,
    };
    r_click_1.accuracy_heatmap.coordinate_system =
        "view_aligned_target_plane_normalized_uv".to_string();
    r_click_1
        .accuracy_heatmap
        .radial_zone_pct
        .bullseye_0_to_0_33 = 60.0;
    r_click_1.flick_kinetics.total_flicks_analyzed = 1;
    r_click_1.shot_events.push(ShotEventRecord {
        shot_id: 1,
        t_ms: 1200.0,
        is_hit: true,
        u_norm: 0.2,
        v_norm: -0.1,
        r_norm: 0.2236,
        landing_type: "ON_TARGET_INITIAL".to_string(),
        ..Default::default()
    });

    let mut r_backfill = AiCoachSessionReport::default();
    r_backfill.session_meta.scenario_name = "1wall 6targets small".to_string();
    r_backfill.session_meta.timestamp_utc = "2026-11-23T12:00:00Z".to_string();
    r_backfill.session_meta.duration_sec = 60.0;
    r_backfill.session_meta.integrity_check.perf_file_matched = true;
    r_backfill.session_meta.integrity_check.official_score = 120.0;
    r_backfill.session_meta.integrity_check.official_shots_fired = 10;
    r_backfill.session_meta.integrity_check.official_shots_hit = 8;
    r_backfill.overall_summary.accuracy_pct = 80.0;
    r_backfill.overall_summary.kills_total = 8;
    r_backfill.accuracy_heatmap.coordinate_system =
        "backfilled_rawinput_only_no_3d_target_pos".to_string();
    r_backfill
        .accuracy_heatmap
        .radial_zone_pct
        .bullseye_0_to_0_33 = 100.0;
    r_backfill.shot_events.push(ShotEventRecord {
        shot_id: 1,
        t_ms: 800.0,
        is_hit: true,
        u_norm: 0.0,
        v_norm: 0.0,
        r_norm: 0.0,
        ..Default::default()
    });

    let mut r_incomplete = r_click_1.clone();
    r_incomplete.session_meta.integrity_check.incomplete_frame_data = true;
    let click_agg = aggregate_same_scenario_reports(
        &[r_click_1, r_backfill, r_incomplete],
        "1wall 6targets small",
    )
    .expect("点击类聚合应成功");
    assert_eq!(click_agg.run_count, 2);
    assert_eq!(click_agg.valid_3d_runs, 1);
    assert!((click_agg.best_score - 120.0).abs() < 1e-4);
    assert!((click_agg.min_score - 100.0).abs() < 1e-4);
    assert!(
        (click_agg
            .report
            .accuracy_heatmap
            .radial_zone_pct
            .bullseye_0_to_0_33
            - 60.0)
            .abs()
            < 1e-3,
        "回填局不应污染 3D 五环靶心率"
    );
    assert_eq!(click_agg.report.shot_events.len(), 1);

    // 2) 跟枪类报告：新版 24x24 密度网格 + 旧版带 shot_events 跟枪合并 + 八方向加权
    let mut t1 = AiCoachSessionReport::default();
    t1.session_meta.scenario_name = "Smoothbot Voltaic Easy".to_string();
    t1.session_meta.timestamp_utc = "2026-11-28T10:00:00Z".to_string();
    t1.session_meta.duration_sec = 60.0;
    t1.is_beam_tracking_session = true;
    t1.accuracy_heatmap.coordinate_system =
        "view_aligned_target_plane_normalized_uv".to_string();
    t1.accuracy_heatmap.tracking_density_grid = Some(TrackingHeatmapGrid {
        grid_size: 24,
        extent_r: 2.5,
        total_samples: 100,
        in_bounds_samples: 100,
        cells: vec![1; 24 * 24],
    });
    t1.tracking_analysis = TrackingAnalysis {
        applicable: true,
        exits_by_position: true, exit_count: 4,
        directional_reacquisition_count: 4, recovery_overshoot_count: 1,
        leading_exit_pct: 75.0, lagging_exit_pct: 25.0,
        steady_tracking_sec: 10.0, cross_track_observed_sec: 2.0, cross_track_rmse_r: 1.5,
        velocity_gain_mean: 1.0,
        velocity_gain_p25_p75: Some([0.9, 1.1]),
        reversal_reaction_latency_ms_avg: 180.0,
        steady_state_rmse_deg: 1.2,
        time_on_target_pct: 60.0,
        max_on_target_streak_ms: 0.0,
        directional_8way: Some(TrackingDirectional8Way {
            e: TrackingDirectionalSectorStats {
                sample_frames: 50,
                duration_sec: 5.0,
                time_on_target_pct: 80.0,
                velocity_gain_mean: 1.0,
                rmse_deg: 1.0,
                avg_target_speed_deg_s: 20.0,
                lag_pct: 10.0,
                lead_pct: 10.0,
            },
            ..Default::default()
        }),
        ..Default::default()
    };

    let mut t2_legacy = AiCoachSessionReport::default();
    t2_legacy.session_meta.scenario_name = "Smoothbot Voltaic Easy".to_string();
    t2_legacy.session_meta.timestamp_utc = "2026-11-24T10:00:00Z".to_string();
    t2_legacy.session_meta.duration_sec = 60.0;
    t2_legacy.accuracy_heatmap.coordinate_system =
        "view_aligned_target_plane_normalized_uv".to_string();
    t2_legacy.tracking_analysis = TrackingAnalysis {
        applicable: true,
        // Velocity-based exit values from an untagged, older report.
        exit_count: 12, leading_exit_pct: 0.0, lagging_exit_pct: 100.0,
        recovery_overshoot_count: 9, // Some intermediate builds have no matching denominator.
        velocity_gain_mean: 0.9,
        velocity_gain_p25_p75: None,
        reversal_reaction_latency_ms_avg: 200.0,
        steady_state_rmse_deg: 1.6,
        time_on_target_pct: 40.0,
        max_on_target_streak_ms: 0.0,
        directional_8way: Some(TrackingDirectional8Way {
            e: TrackingDirectionalSectorStats {
                sample_frames: 50,
                duration_sec: 5.0,
                time_on_target_pct: 40.0,
                velocity_gain_mean: 0.8,
                rmse_deg: 2.0,
                avg_target_speed_deg_s: 20.0,
                lag_pct: 40.0,
                lead_pct: 5.0,
            },
            ..Default::default()
        }),
        ..Default::default()
    };
    t2_legacy.shot_events.push(ShotEventRecord {
        shot_id: 1,
        t_ms: 500.0,
        is_hit: true,
        u_norm: 0.0,
        v_norm: 0.0,
        r_norm: 0.0,
        ..Default::default()
    });

    // A third, current report: 40s steady, but only 2s inside the 3R gate.
    let mut t3 = t1.clone();
    t3.tracking_analysis = TrackingAnalysis {
        applicable: true, exits_by_position: true,
        steady_tracking_sec: 40.0, cross_track_observed_sec: 2.0, cross_track_rmse_r: 0.5,
        ..Default::default()
    };
    t3.session_meta.timestamp_utc = "2026-11-29T10:00:00Z".into();
    // Use a separate aggregate so the existing legacy heatmap + direction test remains exact.
    let mixed = aggregate_same_scenario_reports(&[t1.clone(), t2_legacy.clone(), t3], "Smoothbot Voltaic Easy").unwrap();
    let tr = &mixed.report.tracking_analysis;
    assert_eq!(tr.exit_count, 4);
    assert_eq!((tr.recovery_overshoot_count, tr.directional_reacquisition_count), (1, 4));
    assert!(tr.exits_by_position && (tr.leading_exit_pct - 75.0).abs() < 1e-4);
    assert!((tr.cross_track_observed_sec - 4.0).abs() < 1e-4);
    assert!((tr.cross_track_rmse_r - 1.25_f32.sqrt()).abs() < 1e-4);

    let track_agg = aggregate_same_scenario_reports(&[t2_legacy, t1], "Smoothbot Voltaic Easy")
        .expect("跟枪类聚合应成功");
    assert!(track_agg.report.is_beam_tracking_session);
    assert!(
        track_agg.report.shot_events.is_empty(),
        "跟枪聚合不保留 tick shot_events"
    );
    let grid = track_agg
        .report
        .accuracy_heatmap
        .tracking_density_grid
        .as_ref()
        .expect("应合并并栅格化 24x24 密度网格");
    assert_eq!(grid.total_samples, 101);
    let dir8 = track_agg
        .report
        .tracking_analysis
        .directional_8way
        .as_ref()
        .expect("应聚合跟枪八方向数据");
    assert!((dir8.e.time_on_target_pct - 60.0).abs() < 1e-3);
    assert!((dir8.e.velocity_gain_mean - 0.9).abs() < 1e-3);
}

#[test]
fn test_i18n_tr_switches_cleanly() {
    assert_eq!(tr(UiLang::Zh, "中文标题", "English Title"), "中文标题");
    assert_eq!(tr(UiLang::En, "中文标题", "English Title"), "English Title");
    assert_eq!(ScenarioCategory::Tracking.label_i18n(UiLang::Zh), "跟枪");
    assert_eq!(
        ScenarioCategory::Tracking.label_i18n(UiLang::En),
        "Tracking"
    );
    assert_eq!(
        ScenarioTimeScope::CurrentRun.label_i18n(UiLang::Zh),
        "当前对局"
    );
    assert_eq!(
        ScenarioTimeScope::CurrentRun.label_i18n(UiLang::En),
        "Current Run"
    );
    assert_eq!(
        ScenarioTimeScope::CustomDateRange.label_i18n(UiLang::En),
        "Custom"
    );
    assert_eq!(ShotFilter::HitsOnly.label_i18n(UiLang::En), "Hits");
}

/// 侧车相对路径解析、缺失报错与「无侧车」三态必须稳定（GUI 回放加载链路的硬约束）。
#[test]
fn test_load_replay_sidecar_resolves_relative_file() {
    use crate::types::{BotSnapshot, WorldFrameSnapshot};

    let dir = std::env::temp_dir().join(format!(
        "kovaaks_replay_link_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_micros())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("创建临时目录");

    let mut frames = Vec::new();
    for i in 0..12u32 {
        let mut bots = [BotSnapshot::default(); 16];
        bots[0] = BotSnapshot {
            actor_id: 1,
            pos: [1200.0, 0.0, 90.0],
            vel: [0.0; 3],
            radius: 40.0,
            half_height: 40.0,
            collider_kind: 0,
            health: 100.0,
            max_health: 100.0,
        };
        frames.push(WorldFrameSnapshot {
            timestamp_ms: i as f64 * 2.0,
            cam_pos: [0.0, 0.0, 100.0],
            cam_rot: [0.0, 90.0, 0.0],
            cam_fov: 103.0,
            mouse_dx: 0,
            mouse_dy: 0,
            lmb_pressed: false,
            shots_fired_total: 0,
            shots_hit_total: 0,
            damage_total: 0.0,
            active_bots_count: 1,
            bots,
            ..Default::default()
        });
    }

    let (sidecar_json, _) =
        crate::replay_recorder::build_replay_json(&frames, "ReplayLink", 0, false)
            .expect("应生成侧车 JSON");

    let mut report = AiCoachSessionReport::default();
    report.session_meta.scenario_name = "ReplayLink".to_string();
    report.replay_file = Some("ReplayLink_1.replay.json".to_string());

    let main_path = dir.join("ReplayLink_1.json");
    std::fs::write(&main_path, serde_json::to_string(&report).unwrap()).expect("写主报告");
    std::fs::write(dir.join("ReplayLink_1.replay.json"), &sidecar_json).expect("写侧车");

    let (seq, err) = load_replay_sidecar(&main_path, &report, UiLang::Zh);
    let seq = seq.expect("应加载回放序列");
    assert!(err.is_none(), "{err:?}");
    assert!(seq.is_playable());
    assert_eq!(seq.scenario_name, "ReplayLink");
    assert!(seq.frames.len() >= 2);

    // 侧车被删除 → 明确报错、不 panic
    std::fs::remove_file(dir.join("ReplayLink_1.replay.json")).unwrap();
    let (seq2, err2) = load_replay_sidecar(&main_path, &report, UiLang::Zh);
    assert!(seq2.is_none());
    assert!(err2.is_some(), "侧车缺失应给出可读错误");

    // 主报告没有 replay_file → 正常「无回放」，不报错
    report.replay_file = None;
    let (seq3, err3) = load_replay_sidecar(&main_path, &report, UiLang::Zh);
    assert!(seq3.is_none());
    assert!(err3.is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

/// 端到端回归（QA-BUG-003 返工）：生产链路 `app.rs` → `ReplaySequence` 必须把
/// `.sce` 解析状态显式落到 `map_status`，新版 JSON `[Map Data]` **不得静默降级**。
#[test]
fn test_apply_scenario_map_exposes_status_end_to_end() {
    use crate::collector::sce_map_loader::ScenarioMapStatus;
    use crate::types::ReplayMapBox;

    let base = std::env::temp_dir().join(format!(
        "kovaaks_map_status_e2e_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_micros())
            .unwrap_or(0)
    ));
    let game_dir = base.join("FPSAimTrainer");
    let scenarios = game_dir.join("Saved").join("SaveGames").join("Scenarios");
    std::fs::create_dir_all(&scenarios).expect("创建场景目录");
    std::fs::write(
        scenarios.join("E2eJsonMap.sce"),
        "[Header]\nversion 8\n[Map Data]\n{\n  \"materialSets\": [],\n  \"objects\": []\n}\n",
    )
    .expect("写入新版 JSON .sce");
    std::fs::write(
        scenarios.join("E2eLegacyMap.sce"),
        "[Header]\nversion 8\n[Map Data]\nbrush\nvertices\n-200 -200 0\n200 -200 0\n\
         200 200 0\n-200 200 0\nfaces\n",
    )
    .expect("写入旧版 .sce");

    // 新版 JSON：几何为空但必须显式标记 UnsupportedFormat（不得静默降级）
    let mut json_seq = ReplaySequence {
        scenario_name: "E2eJsonMap".to_string(),
        ..Default::default()
    };
    apply_scenario_map_to_sequence(&mut json_seq, Some(&game_dir));
    assert_eq!(
        json_seq.map_status,
        Some(ScenarioMapStatus::UnsupportedFormat),
        "生产链路必须把新版 JSON [Map Data] 显式暴露为 UnsupportedFormat"
    );
    assert!(json_seq.map_boxes.is_empty());
    assert!(
        json_seq.map_is_degraded(),
        "新版 JSON 场景必须被回放页判定为显式降级"
    );

    // 旧版 brush：几何与 Parsed 状态同时落地
    let mut legacy_seq = ReplaySequence {
        scenario_name: "E2eLegacyMap".to_string(),
        ..Default::default()
    };
    apply_scenario_map_to_sequence(&mut legacy_seq, Some(&game_dir));
    assert_eq!(legacy_seq.map_status, Some(ScenarioMapStatus::Parsed));
    assert_eq!(legacy_seq.map_boxes.len(), 1);
    assert!(!legacy_seq.map_is_degraded());

    // 场景文件缺失：必须显式 NotFound，而不是被当成「没有几何」
    let mut missing_seq = ReplaySequence {
        scenario_name: "E2eNoSuchMap".to_string(),
        ..Default::default()
    };
    apply_scenario_map_to_sequence(&mut missing_seq, Some(&game_dir));
    assert_eq!(missing_seq.map_status, Some(ScenarioMapStatus::NotFound));

    // 侧车自带几何时不得被场景探测覆盖
    let mut preset = ReplaySequence {
        scenario_name: "E2eJsonMap".to_string(),
        map_boxes: vec![ReplayMapBox {
            min_cm: [0, 0, 0],
            max_cm: [10, 10, 10],
            surface_kind: 3,
        }],
        ..Default::default()
    };
    apply_scenario_map_to_sequence(&mut preset, Some(&game_dir));
    assert_eq!(
        preset.map_boxes.len(),
        1,
        "侧车自带几何时不得重复探测 / 覆盖"
    );

    let _ = std::fs::remove_dir_all(&base);
}

/// 新版报告带 `primary_target_aspect` 时，即使场景名命中 `tile`，侧车全 Sphere
/// 也必须保持实测 Sphere，不能被旧档场景名启发式误升级为 BOX。
#[test]
fn test_new_sphere_report_is_not_upgraded_to_box() {
    use crate::types::{replay_collider_kind, BotSnapshot, WorldFrameSnapshot};

    let dir = std::env::temp_dir().join(format!(
        "kovaaks_new_sphere_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_micros())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("创建临时目录");

    let mut frames = Vec::new();
    for i in 0..24u32 {
        let mut bots = [BotSnapshot::default(); 16];
        bots[0] = BotSnapshot {
            actor_id: 7002,
            pos: [1200.0, 0.0, 90.0],
            vel: [0.0; 3],
            radius: 60.0,
            half_height: 64.0,
            collider_kind: replay_collider_kind::SPHERE,
            health: 1.0,
            max_health: 1.0,
        };
        frames.push(WorldFrameSnapshot {
            timestamp_ms: i as f64 * 2.0,
            cam_pos: [0.0, 0.0, 100.0],
            cam_rot: [0.0, 90.0, 0.0],
            cam_fov: 103.0,
            mouse_dx: 0,
            mouse_dy: 0,
            lmb_pressed: false,
            shots_fired_total: 0,
            shots_hit_total: 0,
            damage_total: 0.0,
            active_bots_count: 1,
            bots,
            ..Default::default()
        });
    }
    let (sidecar_json, _) =
        crate::replay_recorder::build_replay_json(&frames, "Tile Frenzy", 0, false)
            .expect("应生成侧车");
    let main_path = dir.join("Tile_Frenzy_new.json");
    let sidecar_path = dir.join("Tile_Frenzy_new.replay.json");

    let mut report = AiCoachSessionReport::default();
    report.session_meta.scenario_name = "Tile Frenzy".to_string();
    report.accuracy_heatmap.primary_collider_kind = replay_collider_kind::SPHERE;
    report.accuracy_heatmap.primary_target_aspect = 1.0;
    report.replay_file = Some("Tile_Frenzy_new.replay.json".to_string());
    std::fs::write(&main_path, serde_json::to_string(&report).unwrap()).unwrap();
    std::fs::write(&sidecar_path, sidecar_json).unwrap();

    let (seq, err) = load_replay_sidecar(&main_path, &report, UiLang::Zh);
    let seq = seq.expect("新版球体侧车应可加载");
    assert!(err.is_none(), "{err:?}");
    assert_eq!(
        seq.catalog[0].collider_kind,
        replay_collider_kind::SPHERE,
        "新版实测 Sphere 不得被场景名误升级为 BOX"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// 旧 `Tile Frenzy` 存档的侧车 catalog 全是 SPHERE(0)，加载时必须按场景名自动升级为 BOX(2)。
#[test]
fn test_legacy_tile_frenzy_sidecar_auto_upgrades_to_box() {
    use crate::types::{replay_collider_kind, BotSnapshot, WorldFrameSnapshot};

    let dir = std::env::temp_dir().join(format!(
        "kovaaks_tile_upgrade_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_micros())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("创建临时目录");

    let mut frames = Vec::new();
    for i in 0..24u32 {
        let mut bots = [BotSnapshot::default(); 16];
        // 旧采集器缺省 collider_kind=0：模拟 2026-11-29 实机 Tile Frenzy 侧车。
        bots[0] = BotSnapshot {
            actor_id: 7001,
            pos: [1200.0, 0.0, 90.0],
            vel: [0.0; 3],
            radius: 100.0,
            half_height: 100.0,
            collider_kind: replay_collider_kind::SPHERE,
            health: 100.0,
            max_health: 100.0,
        };
        frames.push(WorldFrameSnapshot {
            timestamp_ms: i as f64 * 2.0,
            cam_pos: [0.0, 0.0, 100.0],
            cam_rot: [0.0, 90.0, 0.0],
            cam_fov: 103.0,
            mouse_dx: 0,
            mouse_dy: 0,
            lmb_pressed: false,
            shots_fired_total: 0,
            shots_hit_total: 0,
            damage_total: 0.0,
            active_bots_count: 1,
            bots,
            ..Default::default()
        });
    }
    let (sidecar_json, _) =
        crate::replay_recorder::build_replay_json(&frames, "Tile Frenzy", 0, false)
            .expect("应生成侧车");
    let main_path = dir.join("Tile_Frenzy_legacy.json");
    let sidecar_path = dir.join("Tile_Frenzy_legacy.replay.json");

    let mut report = AiCoachSessionReport::default();
    report.session_meta.scenario_name = "Tile Frenzy".to_string();
    report.replay_file = Some("Tile_Frenzy_legacy.replay.json".to_string());
    std::fs::write(&main_path, serde_json::to_string(&report).unwrap()).unwrap();
    std::fs::write(&sidecar_path, sidecar_json).unwrap();

    let (seq, err) = load_replay_sidecar(&main_path, &report, UiLang::Zh);
    let seq = seq.expect("旧侧车应可加载");
    assert!(err.is_none(), "{err:?}");
    assert!(seq.is_playable());
    assert_eq!(seq.catalog.len(), 1);
    assert_eq!(
        seq.catalog[0].collider_kind,
        replay_collider_kind::BOX,
        "Tile Frenzy 旧侧车必须自动升级为 BOX"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_kpi_ribbon_row_splits_responsive() {
    // 使用实际广播右栏阈值，而不是旧版只在测试里存在的 6/7 张卡片布局。
    assert_eq!(kpi_ribbon_columns(true, 1470.0, false), 6);
    assert_eq!(kpi_ribbon_columns(true, 660.0, false), 6);
    assert_eq!(kpi_ribbon_columns(true, 659.9, false), 3);
    assert_eq!(kpi_ribbon_columns(true, 510.0, true), 3);
    // 普通英雄卡的宽窗与窄窗使用相同生产函数，由整体视口窄窗判定控制。
    assert_eq!(kpi_ribbon_columns(false, 1470.0, false), 4);
    assert_eq!(kpi_ribbon_columns(false, 659.9, false), 4);
    assert_eq!(kpi_ribbon_columns(false, 510.0, true), 2);
}

#[test]
fn test_ui_font_scale_apply_updates_zoom_and_persists_settings() {
    let dir = std::env::temp_dir().join("kovaaks_app_font_scale_ui_test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let ctx = egui::Context::default();
    configure_visuals_and_fonts(&ctx);
    let mut applied = DEFAULT_UI_FONT_SCALE;
    let mut slider_val = DEFAULT_UI_FONT_SCALE;
    let mut settings = AppSettings::default();

    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
            ..Default::default()
        },
        |ctx| {
            let norm = normalize_ui_font_scale(1.25);
            ctx.set_zoom_factor(norm);
            applied = norm;
            slider_val = norm;
            settings.ui_font_scale = norm;
            let _ = save_app_settings(&dir, &settings);

            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    render_mini_pill(ui, &format!("{}%", (applied * 100.0).round() as i32), palette::accent());
                    ui.add(
                        egui::Slider::new(&mut slider_val, MIN_UI_FONT_SCALE..=MAX_UI_FONT_SCALE)
                            .step_by(UI_FONT_SCALE_STEP as f64),
                    );
                });
            });
        },
    );
    assert!(!out.shapes.is_empty());
    // egui::Context::set_zoom_factor 在下一帧 begin_frame 时生效到 ctx.zoom_factor()
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
            ..Default::default()
        },
        |_| {},
    );
    assert!((ctx.zoom_factor() - 1.25).abs() < 1e-4);
    let reloaded = load_app_settings(&dir);
    assert!((effective_ui_font_scale(&reloaded) - 1.25).abs() < 1e-4);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_aggregated_view_exempts_mixed_backfill_from_incomplete_grading_block() {
    let mut r_full = AiCoachSessionReport::default();
    r_full.session_meta.scenario_name = "1wall 6targets small".to_string();
    r_full.session_meta.timestamp_utc = "2026-12-01T10:00:00Z".to_string();
    r_full.session_meta.duration_sec = 60.0;
    r_full.session_meta.integrity_check.perf_file_matched = true;
    r_full.session_meta.integrity_check.official_shots_fired = 100;
    r_full.session_meta.integrity_check.telemetry_shots_fired = 100;
    r_full.session_meta.integrity_check.official_shots_hit = 95;
    r_full.session_meta.integrity_check.telemetry_shots_hit = 95;
    r_full.accuracy_heatmap.coordinate_system =
        "view_aligned_target_plane_normalized_uv".to_string();

    let mut r_backfill = AiCoachSessionReport::default();
    r_backfill.session_meta.scenario_name = "1wall 6targets small".to_string();
    r_backfill.session_meta.timestamp_utc = "2026-12-02T10:00:00Z".to_string();
    r_backfill.session_meta.duration_sec = 60.0;
    r_backfill.session_meta.integrity_check.perf_file_matched = true;
    r_backfill.session_meta.integrity_check.official_shots_fired = 105;
    r_backfill.session_meta.integrity_check.telemetry_shots_fired = 0;
    r_backfill.session_meta.integrity_check.official_shots_hit = 98;
    r_backfill.session_meta.integrity_check.telemetry_shots_hit = 0;
    r_backfill.accuracy_heatmap.coordinate_system =
        "backfilled_rawinput_only_no_3d_target_pos".to_string();

    assert!(!is_single_run_incomplete(false, &r_full));
    assert!(is_single_run_incomplete(false, &r_backfill));

    let agg = aggregate_same_scenario_reports(&[r_full, r_backfill], "1wall 6targets small")
        .expect("含回填局的同场景聚合应成功");
    assert!(agg.report.session_meta.integrity_check.incomplete_frames());
    assert!(
        !is_single_run_incomplete(true, &agg.report),
        "聚合视图混入回填局/无perf局导致计数不等时，不得误判单局不完整而屏蔽综合评级"
    );
}

#[test]
fn test_select_history_run_clears_telemetry_and_replay_on_official_switch() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-app-sel-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let report_path = sessions_dir.join("demo_session.json");
    let mut rep = AiCoachSessionReport::default();
    rep.session_meta.scenario_name = "1wall 6targets small".to_string();
    rep.session_meta.timestamp_utc = "2026-12-10T10:00:00Z".to_string();
    std::fs::write(&report_path, serde_json::to_string(&rep).unwrap()).unwrap();

    let shared = Arc::new(Mutex::new(AppSharedState::default()));
    let mut app = KovaaksCoachApp::new_with_ctx(
        &egui::Context::default(),
        shared,
        sessions_dir,
    );
    app.select_history_run(RunId::Telemetry(report_path.clone()));
    assert!(app.current_report.is_some());

    // 切换到官方 .perf 局时必须原子清空上一局报告与回放残留
    app.select_history_run(RunId::Official("off_perf_stem".to_string()));
    assert!(app.current_report.is_none());
    assert!(app.current_replay.is_none());
    assert!(app.selected_session_path.is_none());
    assert!(app.compare_report.is_none());
    assert_eq!(
        app.history_shell.selected_run_id,
        Some(RunId::Official("off_perf_stem".to_string()))
    );

    // 再切换到官方 CSV 局后切回本地遥测局
    app.select_history_run(RunId::Official("off_csv_stem".to_string()));
    assert!(app.current_report.is_none());
    app.select_history_run(RunId::Telemetry(report_path));
    assert!(app.current_report.is_some());
}

#[test]
fn test_settings_page_cards_stay_centered_within_760px_column() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-app-settings-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let shared = Arc::new(Mutex::new(AppSharedState::default()));
    let ctx = egui::Context::default();
    let mut app = KovaaksCoachApp::new_with_ctx(&ctx, shared, sessions_dir);
    app.settings_section = SettingsSection::All;

    for screen_w in [1360.0_f32, 900.0] {
        let screen = Vec2::new(screen_w, 1800.0);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen)),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            app.render_settings_page(ctx);
        });

        let mut card_widths: Vec<f32> = Vec::new();
        for sh in &out.shapes {
            if let egui::epaint::Shape::Rect(r) = &sh.shape {
                // `BG_CARD` 且有一定高度才是真正的设置卡片（排除高光/胶囊等装饰矩形）
                if r.fill == palette::BG_CARD && r.rect.height() > 40.0 {
                    card_widths.push(r.rect.width());
                    let expect_w = (screen_w - 48.0).min(760.0);
                    assert!(
                        (r.rect.width() - expect_w).abs() <= 1.5,
                        "设置卡片宽度应贴合 760 限宽列: got {} expect {} (screen {screen_w})",
                        r.rect.width(),
                        expect_w
                    );
                    let offset = (r.rect.center().x - screen_w * 0.5).abs();
                    assert!(
                        offset <= 2.0,
                        "设置卡片未居中: 偏移 {offset}px (screen {screen_w})"
                    );
                }
            }
        }
        assert!(
            card_widths.len() >= 6,
            "全部模式下应渲染出全部设置卡片，实际 {} 张 (screen {screen_w})",
            card_widths.len()
        );
    }
}

// ========================================================================
// 包 B7：生产入口无头回归（`render_primary_nav_rail` + `render_history_page`）
//
// 与 `screenshot_gallery` 的拼装假壳不同，这里直接驱动 `update()` 实际调用的
// 两个方法：左侧一级导航栏与历史记录一级页面，并在每帧结束后按 `update()` 末尾
// 的同一语义提交页面请求，从而覆盖「真实布局 + 真实交互 + 真实状态迁移」。
// ========================================================================

/// 画布中一处命中的文本：`(中心点, 文本包围盒, 该文本所属裁剪矩形)`。
type TextHit = (Pos2, Rect, Rect);

fn b7_walk_text(
    shape: &egui::Shape,
    needle: &str,
    exact: bool,
    clip: Rect,
    out: &mut Vec<TextHit>,
) {
    match shape {
        egui::Shape::Vec(items) => {
            for item in items {
                b7_walk_text(item, needle, exact, clip, out);
            }
        }
        egui::Shape::Text(text) => {
            let hay = text.galley.text();
            let hit = if exact {
                hay == needle
            } else {
                hay.contains(needle)
            };
            if hit {
                let rect = text.galley.rect.translate(text.pos.to_vec2());
                out.push((rect.center(), rect, clip));
            }
        }
        _ => {}
    }
}

/// 递归收集 `FullOutput` 中命中 `needle` 的所有文本位置（`exact` 控制全等/包含匹配）。
fn b7_collect_text(
    shapes: &[egui::epaint::ClippedShape],
    needle: &str,
    exact: bool,
    out: &mut Vec<TextHit>,
) {
    for clipped in shapes {
        b7_walk_text(&clipped.shape, needle, exact, clipped.clip_rect, out);
    }
}

/// 递归收集所有非透明填充矩形：`(矩形, 填充色)`。
fn b7_collect_filled_rects(shape: &egui::Shape, out: &mut Vec<(Rect, Color32)>) {
    match shape {
        egui::Shape::Vec(items) => {
            for item in items {
                b7_collect_filled_rects(item, out);
            }
        }
        egui::Shape::Rect(r)
            if r.fill.a() > 0 && r.rect.width() > 0.0 && r.rect.height() > 0.0 =>
        {
            out.push((r.rect, r.fill));
        }
        _ => {}
    }
}

/// 零内容形状判定：egui 对空文本、空网格、空路径会产出 `[[inf, inf] - [NaN, NaN]]`
/// 的包围盒，它们不参与任何布局，不能当成真实绘制内容。
fn b7_is_empty_shape(shape: &egui::Shape) -> bool {
    match shape {
        egui::Shape::Vec(items) => items.iter().all(b7_is_empty_shape),
        egui::Shape::Mesh(mesh) => mesh.vertices.is_empty(),
        egui::Shape::Text(text) => {
            // 空字符串文本的 `galley.mesh_bounds` 为 `Rect::NOTHING`，属正常占位。
            text.galley.text().is_empty()
                || text.galley.mesh_bounds == Rect::NOTHING
                || text.galley.mesh_bounds.width() <= 0.0
        }
        egui::Shape::Path(path) => path.points.len() < 2,
        egui::Shape::Noop => true,
        _ => false,
    }
}

/// 写一局最小可渲染的合成遥测报告；`with_replay` 为真时同时落盘可播放的回放侧车。
fn b7_write_session(dir: &Path, scenario: &str, accuracy: f32, with_replay: bool) -> PathBuf {
    let mut report = AiCoachSessionReport::default();
    report.session_meta.scenario_name = scenario.to_string();
    report.session_meta.timestamp_utc = "2026-12-10T10:00:00Z".to_string();
    report.session_meta.duration_sec = 60.0;
    report.session_meta.integrity_check.perf_file_matched = true;
    report.session_meta.integrity_check.official_shots_fired = 100;
    report.session_meta.integrity_check.telemetry_shots_fired = 100;
    report.session_meta.integrity_check.official_shots_hit = 82;
    report.session_meta.integrity_check.telemetry_shots_hit = 82;
    report.overall_summary.accuracy_pct = accuracy;
    report.overall_summary.kills_total = 30;
    report.overall_summary.avg_ttk_ms = 400.0;
    report.accuracy_heatmap.coordinate_system =
        "view_aligned_target_plane_normalized_uv".to_string();

    let file_name = format!("{}_b7.json", scenario.replace(' ', "_"));
    let main_path = dir.join(&file_name);
    if with_replay {
        use crate::types::{BotSnapshot, WorldFrameSnapshot};
        let mut frames = Vec::new();
        for i in 0..24u32 {
            let mut bots = [BotSnapshot::default(); 16];
            bots[0] = BotSnapshot {
                actor_id: 1,
                pos: [1200.0, 0.0, 90.0],
                vel: [0.0; 3],
                radius: 40.0,
                half_height: 40.0,
                collider_kind: 0,
                health: 100.0,
                max_health: 100.0,
            };
            frames.push(WorldFrameSnapshot {
                timestamp_ms: i as f64 * 16.0,
                cam_pos: [0.0, 0.0, 100.0],
                cam_rot: [0.0, 90.0, 0.0],
                cam_fov: 103.0,
                lmb_pressed: i % 4 == 0,
                shots_fired_total: i / 4,
                active_bots_count: 1,
                bots,
                ..Default::default()
            });
        }
        let (sidecar_json, _) =
            crate::replay_recorder::build_replay_json(&frames, scenario, 0, false)
                .expect("应生成回放侧车 JSON");
        let sidecar_name = format!("{file_name}.replay.json");
        std::fs::write(dir.join(&sidecar_name), sidecar_json).expect("写回放侧车");
        report.replay_file = Some(format!(
            "{}.replay.json",
            main_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
        ));
    }
    std::fs::write(&main_path, serde_json::to_string(&report).unwrap()).expect("写主报告");
    main_path
}

/// 构造一行历史列表数据（与 `history_shell` 单测同一口径，能力矩阵走生产 `compute_capabilities`）。
fn b7_mk_row(id: RunId, scenario_name: &str, epoch_ms: u64, score: f32) -> HistoryRunRow {
    use crate::gui::official_history::{compute_capabilities, DisplaySourceBadge, RunEvidence};
    let badge = match &id {
        RunId::Telemetry(_) => DisplaySourceBadge::Complete,
        RunId::Official(stem) => {
            if stem.ends_with("csv") {
                DisplaySourceBadge::OfficialCsv
            } else {
                DisplaySourceBadge::OfficialPerf
            }
        }
    };
    let evidence = RunEvidence {
        telemetry_path: match &id {
            RunId::Telemetry(path) => Some(path.clone()),
            _ => None,
        },
        perf_path: match &id {
            RunId::Official(_) if badge == DisplaySourceBadge::OfficialPerf => {
                Some(PathBuf::from("off.perf"))
            }
            _ => None,
        },
        csv_path: match &id {
            RunId::Official(_) if badge == DisplaySourceBadge::OfficialCsv => {
                Some(PathBuf::from("off.csv"))
            }
            _ => None,
        },
        has_replay_sidecar: matches!(&id, RunId::Telemetry(_)),
        had_pause: false,
    };
    HistoryRunRow {
        id,
        scenario_name: scenario_name.to_string(),
        scenario_key: normalize_scenario_key(scenario_name),
        epoch_ms,
        date_label: "12-10 18:00".to_string(),
        date_day: "2026-12-10".to_string(),
        score,
        accuracy_pct: Some(82.0),
        kills_total: Some(30),
        avg_ttk_ms: badge.is_complete().then_some(400.0),
        duration_sec: Some(60.0),
        cm_per_360: badge.is_complete().then_some(34.6),
        is_empty_run: false,
        is_synthetic: false,
        badge,
        capabilities: compute_capabilities(badge, &evidence),
        evidence,
        telemetry_index: None,
    }
}

/// 生产入口无头壳：真实的 `egui::Context` + 真实的 `KovaaksCoachApp`。
struct B7Harness {
    ctx: egui::Context,
    app: Box<KovaaksCoachApp>,
    /// 逻辑屏幕尺寸（物理像素 ÷ 字体缩放），与生产 `RawInput::screen_rect` 口径一致。
    screen: Vec2,
}

impl B7Harness {
    fn new(
        sessions_dir: PathBuf,
        screen_px: Vec2,
        zoom: f32,
        lang: UiLang,
        nav_collapsed: bool,
    ) -> Self {
        let ctx = egui::Context::default();
        let shared = Arc::new(Mutex::new(AppSharedState::default()));
        let mut app = KovaaksCoachApp::new_with_ctx(&ctx, shared, sessions_dir);
        // 官方历史扫描线程一律不消费，避免测试期间读到本机真实官方记录。
        app.official_history.clear();
        app.settings.include_official_history = false;
        app.lang = lang;
        app.nav_collapsed = nav_collapsed;
        app.settings.enable_animations = false;
        // `new_with_ctx` 会按设置把 zoom 重置回 1.0，缩放必须在建壳之后再设置。
        ctx.set_zoom_factor(zoom);
        let mut harness = Self {
            ctx,
            app: Box::new(app),
            screen: Vec2::new(screen_px.x / zoom, screen_px.y / zoom),
        };
        // egui 的缩放切换帧会用「上一帧 screen_rect × 比例」覆盖首帧输入，
        // 先空跑一帧把该帧消耗掉，后续帧才是真实窗口尺寸。
        harness.frame(Vec::new());
        harness
    }

    /// 切换字体缩放后必须先过一帧，避免 egui 缩放切换帧把 screen_rect 放大。
    fn set_zoom(&mut self, zoom: f32, screen_px: Vec2) {
        self.ctx.set_zoom_factor(zoom);
        self.screen = Vec2::new(screen_px.x / zoom, screen_px.y / zoom);
        self.frame(Vec::new());
    }

    /// 渲染一帧生产链路：左侧一级导航栏 → 历史记录一级页面 → 提交页面请求。
    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        let ctx = self.ctx.clone();
        let app = &mut self.app;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            crate::gui::motion::sync_context_config(ctx, app.settings.enable_animations);
            let pending_count = app.coach_export_page.count_pending_unexported(&app.sessions);
            app.render_primary_nav_rail(ctx, &CollectorStatus::WaitingForGame, 0, 0, pending_count);
            let mut requested_tab: Option<ActiveTabId> = None;
            let mut requested_session: Option<PathBuf> = None;
            let mut requested_rating_page = false;
            app.render_history_page(
                ctx,
                &mut requested_tab,
                &mut requested_session,
                &mut requested_rating_page,
            );
            // 与 `update()` 末尾完全一致：页面请求在绘制结束后统一原子提交。
            if let Some(tab) = requested_tab {
                app.active_tab = tab;
            }
            if let Some(path) = requested_session {
                app.select_history_run(RunId::Telemetry(path));
            }
            if requested_rating_page {
                app.active_page = PrimaryNavPage::Rating;
            }
        })
    }

    fn texts(&mut self, needle: &str) -> Vec<TextHit> {
        self.find_texts(needle, false)
    }

    fn find_texts(&mut self, needle: &str, exact: bool) -> Vec<TextHit> {
        let out = self.frame(Vec::new());
        let mut hits = Vec::new();
        b7_collect_text(&out.shapes, needle, exact, &mut hits);
        hits
    }

    fn text_present(&mut self, needle: &str) -> bool {
        !self.texts(needle).is_empty()
    }

    /// 生产点击：先聚焦定位唯一文本，再发指针按下与释放两帧，走 egui 真实命中测试。
    fn click_text(&mut self, needle: &str) -> Pos2 {
        self.click_text_where(needle, false, |_| true, "")
    }

    /// 全等文本点击：避免「回放」被抽屉能力说明里的「3D 回放」等长文本抢先命中。
    fn click_text_exact(&mut self, needle: &str) -> Pos2 {
        self.click_text_where(needle, true, |_| true, "")
    }

    /// 按「全等文本 + 区域约束」定位并点击：用于抽屉列表里的行分数
    /// （同一分数也会出现在抽屉顶部 KPI 的 PB 大数字里，必须按位置区分）。
    fn click_row_score(&mut self, needle: &str) -> Pos2 {
        let min_x = self.screen.x - 380.0;
        let min_y = 160.0;
        self.click_text_where(
            needle,
            true,
            |r| r.center().x >= min_x && r.center().y >= min_y,
            &format!("(x >= {min_x}, y >= {min_y})"),
        )
    }

    fn click_text_where(
        &mut self,
        needle: &str,
        exact: bool,
        keep: impl Fn(&Rect) -> bool,
        region_tag: &str,
    ) -> Pos2 {
        let mut hits = self.find_texts(needle, exact);
        hits.retain(|(_, rect, _)| keep(rect));
        assert_eq!(
            hits.len(),
            1,
            "文本「{needle}」{region_tag} 应唯一命中 1 处，实际 {} 处：{:?}",
            hits.len(),
            hits.iter().map(|(c, r, _)| (*c, *r)).collect::<Vec<_>>()
        );
        let (center, _, clip) = hits[0];
        assert!(
            clip.contains(center),
            "文本「{needle}」被裁剪到可视区外，无法点击：center={center:?} clip={clip:?}"
        );
        self.frame(vec![egui::Event::PointerMoved(center)]);
        self.frame(vec![egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::default(),
        }]);
        self.frame(vec![egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::default(),
        }]);
        center
    }
}

/// 组装一份同时含「完整遥测 / 官方 .perf / 官方 CSV / 另一局完整遥测」的历史列表。
fn b7_seed_history(app: &mut KovaaksCoachApp, first: &Path, second: &Path) {
    app.history_rows = vec![
        b7_mk_row(RunId::Telemetry(first.to_path_buf()), "Pasu", 4_000, 524.0),
        b7_mk_row(
            RunId::Official("pasu_off_perf".to_string()),
            "Pasu",
            3_000,
            262.0,
        ),
        b7_mk_row(
            RunId::Official("pasu_off_csv".to_string()),
            "Pasu",
            2_000,
            393.0,
        ),
        b7_mk_row(RunId::Telemetry(second.to_path_buf()), "Pasu", 1_000, 131.0),
    ];
    app.history_shell.active_scenario_key = Some(normalize_scenario_key("Pasu"));
    app.history_shell.selected_run_id = Some(RunId::Telemetry(first.to_path_buf()));
    app.active_page = PrimaryNavPage::History;
    app.active_tab = ActiveTabId::Heatmap;
    app.time_scope = ScenarioTimeScope::CurrentRun;
    app.select_history_run(RunId::Telemetry(first.to_path_buf()));
}

#[test]
fn test_history_page_headless_window_zoom_nav_lang_matrix() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-b7-matrix-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let first = b7_write_session(&sessions_dir, "Pasu", 82.0, true);
    let second = b7_write_session(&sessions_dir, "Pasu 2", 80.0, false);

    let mut harness = B7Harness::new(
        sessions_dir.clone(),
        Vec2::new(1360.0, 840.0),
        1.0,
        UiLang::Zh,
        false,
    );
    b7_seed_history(&mut harness.app, &first, &second);

    // 生产 `should_dock_right_drawer` 阈值：中央可用逻辑宽度 >= 680pt 才常驻右栏。
    let combos = [
        (Vec2::new(1360.0, 840.0), 1.0),
        (Vec2::new(900.0, 760.0), 1.0),
        (Vec2::new(1360.0, 840.0), 1.35),
        (Vec2::new(900.0, 760.0), 1.35),
    ];

    for &(screen_px, zoom) in &combos {
        for &nav_collapsed in &[false, true] {
            for &lang in &[UiLang::Zh, UiLang::En] {
                harness.app.lang = lang;
                harness.app.nav_collapsed = nav_collapsed;
                harness.set_zoom(zoom, screen_px);

                let out = harness.frame(Vec::new());
                let tag = format!(
                    "{}×{} zoom={zoom} nav_collapsed={nav_collapsed} lang={lang:?}",
                    screen_px.x, screen_px.y
                );
                // 0) 无头壳的屏幕尺寸必须与真实窗口一致，否则后面的几何断言都会失真。
                let runtime_screen = harness.ctx.input(|i| i.screen_rect());
                assert!(
                    (runtime_screen.width() - harness.screen.x).abs() <= 1.0
                        && (runtime_screen.height() - harness.screen.y).abs() <= 1.0,
                    "[{tag}] egui 实际 screen_rect 与注入窗口不符: {runtime_screen:?} vs {:?}",
                    harness.screen
                );

                // 1) 几何健全性：不允许出现 NaN 矩形，也不允许**可见内容**横向溢出窗口。
                // 以「形状包围盒 ∩ 所属裁剪矩形」作为可见范围：滚动区/截断标签被裁掉的部分不算溢出。
                for clipped in &out.shapes {
                    let rect = clipped.shape.visual_bounding_rect();
                    // 空 `Shape::Vec` / 空网格 / 空文本会返回 `Rect::NOTHING`，属正常占位，跳过。
                    if rect == Rect::NOTHING {
                        continue;
                    }
                    if !rect.min.x.is_finite() || !rect.max.x.is_finite() {
                        assert!(
                            b7_is_empty_shape(&clipped.shape),
                            "[{tag}] 非空形状出现 NaN/inf 包围盒: {rect:?}"
                        );
                        continue;
                    }
                    let visible = rect.intersect(clipped.clip_rect);
                    if !visible.is_positive() {
                        continue;
                    }
                    assert!(
                        visible.max.x <= harness.screen.x + 2.0,
                        "[{tag}] 可见内容横向溢出窗口右边界: max_x={} screen={}",
                        visible.max.x,
                        harness.screen.x
                    );
                    assert!(
                        visible.min.x >= -2.0,
                        "[{tag}] 可见内容横向溢出窗口左边界: min_x={}",
                        visible.min.x
                    );
                }

                // 2) 右侧抽屉常驻/折叠必须与生产阈值一致。
                // 用抽屉内独有的「全部最近（时间流）」分段芯片判定，避免与窄窗顶部「记录列表/Runs」按钮撞名。
                let nav_width = if nav_collapsed {
                    crate::gui::nav_icons::NAV_WIDTH_COLLAPSED
                } else {
                    crate::gui::nav_icons::NAV_WIDTH_EXPANDED
                };
                let central = harness.screen.x - nav_width;
                let docked = should_dock_right_drawer(central);
                let drawer_marker = if lang == UiLang::Zh {
                    "全部最近（时间流）"
                } else {
                    "All Recent"
                };
                assert_eq!(
                    harness.text_present(drawer_marker),
                    docked,
                    "[{tag}] 右侧抽屉常驻状态与阈值不符（central={central}）"
                );

                // 3) 折叠态隐藏文字标签、展开态显示，且图标位始终存在。
                let nav_label = if lang == UiLang::Zh {
                    "灵敏度教练"
                } else {
                    "Sens Coach"
                };
                assert_eq!(
                    harness.text_present(nav_label),
                    !nav_collapsed,
                    "[{tag}] 折叠/展开左侧导航的文字标签状态错误"
                );

                // 4) 中英文实时切换：顶部图表舞台分段控件按语言渲染（始终位于首屏上半区）。
                let stage_toggle = if lang == UiLang::Zh {
                    "本局走势"
                } else {
                    "In-run"
                };
                assert!(
                    harness.text_present(stage_toggle),
                    "[{tag}] 未渲染出对应语言的活动文案「{stage_toggle}」"
                );
                let other_lang_toggle = if lang == UiLang::Zh {
                    "In-run"
                } else {
                    "本局走势"
                };
                assert!(
                    !harness.text_present(other_lang_toggle),
                    "[{tag}] 界面上残留了另一语言的文案「{other_lang_toggle}」"
                );

                // 5) 项目名唯一入口：中央栏（左侧导航以右、右侧抽屉以左）内，
                // 活动项目名只允许由顶部触发器渲染一次，局头与官方摘要卡不得再画。
                let central_right = if docked {
                    harness.screen.x - 360.0
                } else {
                    harness.screen.x
                };
                let name_hits = harness
                    .find_texts("Pasu", true)
                    .into_iter()
                    .filter(|(_, rect, clip)| {
                        rect.intersect(*clip).is_positive()
                            && rect.center().x > nav_width
                            && rect.center().x < central_right
                    })
                    .count();
                assert_eq!(
                    name_hits, 1,
                    "[{tag}] 中央栏项目名应只出现 1 次（顶部触发器），实际 {name_hits} 次"
                );
            }
        }
    }
}

#[test]
fn failed_save_does_not_switch_the_gui_away_from_the_collector() {
    let root = crate::temp_util::StagingTempDir::with_prefix("kw-dir-fail-").unwrap();
    let dir = root.path().join("sessions");
    fs::create_dir_all(&dir).unwrap();
    let mut harness = B7Harness::new(dir.clone(), Vec2::new(1360.0, 840.0), 1.0, UiLang::Zh, false);
    let app = &mut harness.app;
    let before = app.settings.data_save_dir.clone();
    let old_save_dir = app.data_save_dir.clone();
    // 非目录不能存放设置文件，跨平台稳定模拟持久化失败。
    app.data_root = root.path().join("blocked");
    fs::write(&app.data_root, b"not a directory").unwrap();
    app.apply_new_data_save_dir(root.path().join("other"), false);
    assert!(matches!(app.settings_feedback, Some((true, _))));
    assert_eq!(app.settings.data_save_dir, before);
    assert_eq!(app.data_save_dir, old_save_dir);
    assert_eq!(app.sessions_dir, dir);
    assert_eq!(app.shared_state.lock().unwrap().active_sessions_dir, dir);
}

#[test]
fn test_dir_switch_and_delete_all_reconcile_history_scenario_title() {
    let root_a = crate::temp_util::StagingTempDir::with_prefix("kw-recon-a-").unwrap();
    let root_b = crate::temp_util::StagingTempDir::with_prefix("kw-recon-b-").unwrap();
    let root_c = crate::temp_util::StagingTempDir::with_prefix("kw-recon-c-").unwrap();
    let sessions_a = root_a.path().join("sessions");
    let sessions_b = root_b.path().join("sessions");
    std::fs::create_dir_all(&sessions_a).unwrap();
    std::fs::create_dir_all(&sessions_b).unwrap();
    b7_write_session(&sessions_a, "AlphaScenario", 80.0, false);
    let beta = b7_write_session(&sessions_b, "BetaScenario", 85.0, false);

    let mut harness = B7Harness::new(
        sessions_a,
        Vec2::new(1360.0, 840.0),
        1.0,
        UiLang::Zh,
        false,
    );
    assert_eq!(
        harness.app.history_shell.active_scenario_key,
        Some(normalize_scenario_key("AlphaScenario"))
    );
    assert!(harness.text_present("AlphaScenario"));

    // 切到只含另一项目的目录：标题键、报告、选中局必须同属新项目。
    harness
        .app
        .apply_new_data_save_dir(root_b.path().to_path_buf(), false);
    assert_eq!(
        harness.app.history_shell.active_scenario_key,
        Some(normalize_scenario_key("BetaScenario")),
        "切目录后项目键不得滞留旧项目"
    );
    assert_eq!(
        harness
            .app
            .current_report
            .as_ref()
            .map(|r| r.session_meta.scenario_name.as_str()),
        Some("BetaScenario")
    );
    assert_eq!(
        harness.app.history_shell.selected_run_id,
        Some(RunId::Telemetry(beta))
    );
    assert!(harness.text_present("BetaScenario"));
    assert!(!harness.text_present("AlphaScenario"));

    // 切到空目录：选中/项目键/报告全部清零，标题回落占位。
    harness
        .app
        .apply_new_data_save_dir(root_c.path().to_path_buf(), false);
    assert!(harness.app.history_rows.is_empty());
    assert!(harness.app.history_shell.active_scenario_key.is_none());
    assert!(harness.app.history_shell.selected_run_id.is_none());
    assert!(harness.app.current_report.is_none());
    assert!(harness.text_present("选择练习项目"));
    assert!(!harness.text_present("BetaScenario"));
}

#[test]
fn test_history_page_click_path_clears_telemetry_on_official_switch() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-b7-click-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let first = b7_write_session(&sessions_dir, "Pasu", 82.0, true);
    let second = b7_write_session(&sessions_dir, "Pasu 2", 80.0, false);

    let mut harness = B7Harness::new(
        sessions_dir,
        Vec2::new(1440.0, 1200.0),
        1.0,
        UiLang::Zh,
        false,
    );
    b7_seed_history(&mut harness.app, &first, &second);
    assert!(harness.app.current_report.is_some());
    assert!(
        harness.app.current_replay.is_some(),
        "带侧车的完整局应加载出回放序列"
    );

    // ① 真实点击官方 .perf 局：遥测报告与回放必须当场清零。
    harness.click_row_score("262.0");
    assert_eq!(
        harness.app.history_shell.selected_run_id,
        Some(RunId::Official("pasu_off_perf".to_string())),
        "点击官方 .perf 行后未原子切到该局"
    );
    assert!(
        harness.app.current_report.is_none(),
        "切到官方 .perf 局后 current_report 必须立即清零"
    );
    assert!(
        harness.app.current_replay.is_none(),
        "切到官方 .perf 局后 current_replay 必须立即清零"
    );
    assert!(harness.app.selected_session_path.is_none());

    // ② 再点官方 CSV 局：仍不得残留任何遥测状态。
    harness.click_row_score("393.0");
    assert_eq!(
        harness.app.history_shell.selected_run_id,
        Some(RunId::Official("pasu_off_csv".to_string()))
    );
    assert!(harness.app.current_report.is_none());
    assert!(harness.app.current_replay.is_none());

    // ③ 点回完整遥测局：报告与回放必须恢复。
    harness.click_row_score("524.0");
    assert_eq!(
        harness.app.history_shell.selected_run_id,
        Some(RunId::Telemetry(first.clone()))
    );
    assert!(harness.app.current_report.is_some());
    assert!(harness.app.current_replay.is_some());
    assert_eq!(
        harness.app.selected_session_path.as_deref(),
        Some(first.as_path())
    );
}

#[test]
fn test_official_run_muted_tab_click_opens_degradation_card() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-b7-degrade-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let first = b7_write_session(&sessions_dir, "Pasu", 82.0, true);
    let second = b7_write_session(&sessions_dir, "Pasu 2", 80.0, false);

    let mut harness = B7Harness::new(
        sessions_dir,
        Vec2::new(1440.0, 1200.0),
        1.0,
        UiLang::Zh,
        false,
    );
    b7_seed_history(&mut harness.app, &first, &second);

    // 先进入官方 .perf 局。
    harness.click_row_score("262.0");
    assert!(matches!(
        harness.app.history_shell.selected_run_id,
        Some(RunId::Official(_))
    ));
    assert!(harness.app.history_shell.official_degraded_tab.is_none());

    // 置灰页签严禁 `add_enabled(false)`：必须保持可点击并打开诚实降级说明。
    harness.click_text_exact("回放");
    assert_eq!(
        harness.app.history_shell.official_degraded_tab,
        Some(ActiveTabId::Replay),
        "点击置灰「回放」页签必须落到降级说明卡，而不是切换真实 Tab"
    );
    assert_eq!(harness.app.active_tab, ActiveTabId::Heatmap);
    assert!(
        harness.text_present("该页签在官方记录下不可用"),
        "降级说明卡未渲染"
    );
    assert!(
        harness.text_present("返回局内曲线"),
        "降级说明卡应提供「返回局内曲线」（该官方局具备逐秒曲线能力位）"
    );
    assert!(
        harness.text_present("跳到本项目最近完整局"),
        "同项目存在完整采集局时应提供跳入口"
    );

    // 再点「返回局内曲线」：回到局内曲线/摘要视图。
    harness.click_text("返回局内曲线");
    assert!(harness.app.history_shell.official_degraded_tab.is_none());
    assert!(
        !harness.text_present("该页签在官方记录下不可用"),
        "返回曲线后不应残留降级说明卡"
    );
}

/// 保留每个填充矩形所属的裁剪区，避免把屏外画布算作可见内容。
fn b7_filled_rects(out: &egui::FullOutput) -> impl Iterator<Item = (Rect, Color32, Rect)> + '_ {
    out.shapes.iter().flat_map(|clipped| {
        let mut rects = Vec::new();
        b7_collect_filled_rects(&clipped.shape, &mut rects);
        rects
            .into_iter()
            .map(move |(rect, color)| (rect, color, clipped.clip_rect))
    })
}

fn b7_visible_text(out: &egui::FullOutput, label: &str) -> Option<Rect> {
    let mut hits = Vec::new();
    b7_collect_text(&out.shapes, label, true, &mut hits);
    hits.into_iter()
        .map(|(_, rect, clip)| rect.intersect(clip))
        .filter(|r| r.is_positive() && r.left() > crate::gui::nav_icons::NAV_WIDTH_EXPANDED)
        .min_by(|a, b| a.left().total_cmp(&b.left()))
}

fn b7_scroll_upper_half(harness: &mut B7Harness) -> egui::FullOutput {
    let screen = harness.screen;
    harness.frame(vec![
        egui::Event::PointerMoved(Pos2::new(screen.x * 0.45, screen.y * 0.35)),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -160.0),
            modifiers: egui::Modifiers::default(),
        },
    ])
}

#[test]
fn test_history_page_upper_half_scrolls_under_large_font() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-b7-scroll-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let first = b7_write_session(&sessions_dir, "Pasu", 82.0, true);
    let second = b7_write_session(&sessions_dir, "Pasu 2", 80.0, false);

    // 以顶部图表舞台分段控件「本局走势」的下沿测量上半区真实滚动位移。
    let stage_bottom = |out: &egui::FullOutput| b7_visible_text(out, "本局走势").map(|r| r.bottom());
    // 热力球画布为正方形，趋势图与抽屉中的条带不会命中。
    let heatmap_height = |out: &egui::FullOutput| {
        b7_filled_rects(out)
            .filter(|(r, color, _)| {
                *color == palette::BG_CANVAS
                    && r.width() >= 240.0
                    && (r.width() - r.height()).abs() < 1.0
            })
            .map(|(r, _, clip)| r.intersect(clip))
            .filter(|r| r.is_positive())
            .map(|r| r.height())
            .fold(0.0, f32::max)
    };
    for (size, zoom) in [
        (Vec2::new(1360.0, 840.0), 1.25),
        (Vec2::new(1360.0, 840.0), 1.35),
        (Vec2::new(900.0, 760.0), 1.35),
    ] {
        let mut harness = B7Harness::new(sessions_dir.clone(), size, zoom, UiLang::Zh, false);
        b7_seed_history(&mut harness.app, &first, &second);
        let before = harness.frame(Vec::new());
        let trigger = b7_visible_text(&before, "Pasu").expect("顶部应显示项目触发器");
        let stage = b7_visible_text(&before, "本局走势").expect("首屏应显示图表舞台切换栏");
        let initial_bottom = stage_bottom(&before).expect("首屏应显示图表舞台");
        assert!(trigger.top() < 60.0 && trigger.bottom() < stage.top());
        assert!(heatmap_height(&before) < 100.0);

        let mut moved_up = false;
        let mut best = 0.0_f32;
        for _ in 0..24 {
            let out = b7_scroll_upper_half(&mut harness);
            let cur_bottom = stage_bottom(&out);
            moved_up |= cur_bottom.is_none() || cur_bottom.is_some_and(|y| initial_bottom - y > 60.0);
            best = best.max(heatmap_height(&out));
            if best >= 250.0 {
                let pinned = b7_visible_text(&out, "Pasu").expect("滚动后项目触发器应吸顶");
                assert!((pinned.top() - trigger.top()).abs() < 1.0);
                assert!(b7_visible_text(&out, "本局走势").is_none());
                break;
            }
        }
        assert!(moved_up, "{size:?} × {zoom} 上半区图表舞台未明显上移");
        assert!(
            best >= 250.0,
            "{size:?} × {zoom} 上半区滚动后热力图仅露出 {best} 点"
        );
    }
}

#[test]
fn test_history_official_run_scrolls_from_upper_half_under_large_font() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-b7-off-scroll-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let first = b7_write_session(&sessions_dir, "Pasu", 82.0, true);
    let second = b7_write_session(&sessions_dir, "Pasu 2", 80.0, false);
    let mut harness = B7Harness::new(
        sessions_dir,
        Vec2::new(1360.0, 840.0),
        1.35,
        UiLang::Zh,
        false,
    );
    b7_seed_history(&mut harness.app, &first, &second);

    // 合成项目头与带时间戳的开火、命中事件，确保走真实曲线分支而非缺文件提示。
    let path = dir.path().join("pasu_off_perf.perf");
    let mut blob = b"\x0a\x0d\x0a\x04Pasu\x2a\x05\x0d".to_vec();
    blob.extend_from_slice(&60.0_f32.to_le_bytes());
    for t in [0.5_f32, 10.5] {
        blob.extend_from_slice(b"\x12\x0d\x0d");
        blob.extend_from_slice(&t.to_le_bytes());
        blob.extend_from_slice(b"\x12\x02\x08\x02\x1a\x02\x08\x01");
    }
    std::fs::write(&path, blob).unwrap();
    harness.app.history_rows[1].evidence.perf_path = Some(path);
    harness.click_row_score("262.0");
    assert_eq!(
        harness.app.history_shell.selected_run_id,
        Some(RunId::Official("pasu_off_perf".into()))
    );

    // 以生产画布高度识别多指标图，排除上方趋势图。
    let curve_height = |out: &egui::FullOutput| {
        b7_filled_rects(out)
            .find(|(r, color, _)| {
                *color == palette::BG_CANVAS && (r.height() - crate::gui::official_detail::CURVE_HEIGHT).abs() < 1.0
            })
            .map_or(0.0, |(r, _, clip)| r.intersect(clip).height().max(0.0))
    };
    let before = harness.frame(Vec::new());
    let badge = b7_visible_text(&before, "官方 .perf 记录").expect("首屏应显示官方摘要头");
    let stage = b7_visible_text(&before, "本局走势").expect("官方局应显示图表舞台切换栏");
    assert!(badge.bottom() < stage.top());
    let mut out = before;
    for _ in 0..12 {
        out = b7_scroll_upper_half(&mut harness);
    }
    assert!(
        b7_visible_text(&out, "官方 .perf 记录").is_none(),
        "官方摘要头应滚出视口"
    );
    assert!(curve_height(&out) >= 180.0, "局内曲线应进入可见区");
}

#[test]
fn test_replay_viewport_usable_in_narrow_window_with_large_font() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-b7-replay-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let first = b7_write_session(&sessions_dir, "Pasu", 82.0, true);
    let second = b7_write_session(&sessions_dir, "Pasu 2", 80.0, false);

    // 窄窗 + 1.35x 字体缩放：900×760 物理像素 → 666×563 逻辑点。
    let mut harness = B7Harness::new(
        sessions_dir,
        Vec2::new(900.0, 760.0),
        1.35,
        UiLang::Zh,
        false,
    );
    b7_seed_history(&mut harness.app, &first, &second);

    // 真实切到回放页（Tab 点击链已由历史页壳层单测与 B3 覆盖，这里聚焦回放视口几何）。
    harness.app.active_tab = ActiveTabId::Replay;
    assert_eq!(
        harness.app.active_tab,
        ActiveTabId::Replay,
        "点击 Tab 栏「回放」应切到回放页"
    );

    // 页签随正文滚动，窄窗首屏可能还看不到它；且下划线 Tab 横向滚动需多跑帧收敛。
    let _ = harness.frame(Vec::new());
    let _ = harness.frame(Vec::new());
    let mut out = harness.frame(Vec::new());
    let screen = harness.screen;
    for _ in 0..16 {
        if b7_visible_text(&out, "回放").is_some() {
            break;
        }
        let _ = b7_scroll_upper_half(&mut harness);
        let _ = harness.frame(Vec::new());
        out = harness.frame(Vec::new());
    }
    let tab_bottom = b7_visible_text(&out, "回放")
        .expect("窄窗大字体下应能滚动到回放页签")
        .bottom();

    let canvas_of = |out: &egui::FullOutput| {
        b7_filled_rects(out)
            .filter(|(r, color, _)| {
                // 排除趋势卡片背景、整页背景与页签窄条。
                *color != palette::BG_CARD
                    && r.width() >= screen.x * 0.5
                    && r.width() <= screen.x + 1.0
                    && r.height() >= 200.0
                    && r.height() <= screen.y * 0.85
            })
            .max_by(|a, b| {
                (a.0.width() * a.0.height()).total_cmp(&(b.0.width() * b.0.height()))
            })
            .map(|(r, _, clip)| (r, clip))
    };

    let (canvas, _) = canvas_of(&out).expect("窄窗大字体下应渲染出回放画布");
    assert!(
        canvas.top() >= tab_bottom - 0.5,
        "回放画布与 Tab 栏重叠: canvas_top={} tab_bottom={tab_bottom}",
        canvas.top()
    );
    assert!(
        canvas.width() >= screen.x - crate::gui::nav_icons::NAV_WIDTH_EXPANDED - 60.0,
        "回放画布宽度未铺满中央区域: {} (screen {})",
        canvas.width(),
        screen.x
    );
    assert!(
        canvas.height() >= 250.0,
        "回放画布高度过小: {}",
        canvas.height()
    );

    // 页面是纵向滚动容器：把画布滚动到首屏内，验证「高度/宽度可用且完整可见」。
    let mut visible_canvas = None;
    for _ in 0..120 {
        let out = harness.frame(vec![
            egui::Event::PointerMoved(Pos2::new(screen.x * 0.5, screen.y - 12.0)),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -160.0),
                modifiers: egui::Modifiers::default(),
            },
        ]);
        if let Some((rect, clip_rect)) = canvas_of(&out) {
            let visible = rect.intersect(clip_rect);
            if rect.top() >= 0.0 && rect.bottom() <= screen.y + 1.0 && visible.height() >= 250.0
            {
                visible_canvas = Some(visible);
                break;
            }
        }
    }
    let visible = visible_canvas.expect("滚动后回放画布应完整进入窗口可视区");
    assert!(
        visible.width() >= screen.x - crate::gui::nav_icons::NAV_WIDTH_EXPANDED - 60.0
            && visible.height() >= 250.0,
        "滚动到位后的回放视口尺寸不可用: {visible:?} (screen {screen:?})"
    );
}

#[test]
fn test_auto_export_while_viewing_official_switches_atomically_to_telemetry() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-p01-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let exported = b7_write_session(&sessions_dir, "1wall 6targets small", 91.5, false);

    let mut harness = B7Harness::new(
        sessions_dir,
        Vec2::new(1440.0, 1200.0),
        1.0,
        UiLang::Zh,
        false,
    );
    harness
        .app
        .select_history_run(RunId::Official("off_perf_1".into()));
    assert!(harness.app.current_report.is_none());

    harness.app.check_auto_exported_session(Some(exported.clone()));
    assert_eq!(
        harness.app.history_shell.selected_run_id,
        Some(RunId::Telemetry(exported.clone()))
    );
    assert!(harness.app.current_report.is_some());
    assert_eq!(
        harness.app.selected_session_path.as_deref(),
        Some(exported.as_path())
    );
}

#[test]
fn test_merged_telemetry_with_perf_exposes_and_renders_in_run_curve() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-p02-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let p = b7_write_session(&sessions_dir, "Pasu", 84.0, true);

    let perf_path = dir.path().join("demo.perf");
    let blob = crate::collector::perf_watcher::tests::build_sector_perf(
        1_765_400_000_000, 5, 105., 25,
    );
    std::fs::write(&perf_path, &blob).unwrap();

    let mut harness = B7Harness::new(
        sessions_dir,
        Vec2::new(1440.0, 1200.0),
        1.0,
        UiLang::Zh,
        false,
    );
    let mut row = b7_mk_row(RunId::Telemetry(p.clone()), "Pasu", 1_765_400_000_000, 105.0);
    row.evidence.perf_path = Some(perf_path);
    row.capabilities =
        crate::gui::official_history::compute_capabilities(row.badge, &row.evidence);
    harness.app.history_rows = vec![row];
    harness.app.select_history_run(RunId::Telemetry(p));

    let _ = harness.frame(vec![]);
    assert!(!harness.text_present("查看局内 .perf 曲线"));
    assert!(harness.text_present("官方 .perf"), "must render production decoder output rather than just the stage toolbar");
    assert!(harness.text_present("官方 .perf 逐秒 · 有效 1s / 60s"), "must include witnessed stop-firing ticks after the final shot");
    assert!(!harness.text_present("未记录逐秒事件时间戳"));
    assert!(harness.text_present("纪录模式"));
    assert!(harness.text_present("预设与选项"));
    assert!(harness.text_present("热力图 & 结论"));
    assert!(!harness.app.history_shell.perf_curve.collapsed);
    harness.click_text("收起");
    let _ = harness.frame(vec![]);
    assert!(harness.app.history_shell.perf_curve.collapsed);
    assert!(harness.text_present("展开"));
    harness.click_text("展开");
    let _ = harness.frame(vec![]);
    assert!(!harness.app.history_shell.perf_curve.collapsed);
}

#[test]
fn test_narrow_drawer_overlay_opens_and_closes_without_crushing_canvas() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-p15-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let p = b7_write_session(&sessions_dir, "1wall 6targets small", 88.0, false);

    let mut harness = B7Harness::new(
        sessions_dir,
        Vec2::new(900.0, 760.0),
        1.35,
        UiLang::Zh,
        false,
    );
    harness.app.history_rows = vec![b7_mk_row(
        RunId::Telemetry(p.clone()),
        "1wall 6targets small",
        1_765_400_000_000,
        100.0,
    )];
    harness.app.select_history_run(RunId::Telemetry(p));

    let _ = harness.frame(vec![]);
    assert!(!harness.app.history_shell.narrow_drawer_open);
    let toggle_rect: Rect = harness
        .ctx
        .data(|d| d.get_temp(egui::Id::new("right_panel_toggle_rect")))
        .expect("右侧对局列表开关按钮位置应已记录");
    let c = toggle_rect.center();
    harness.frame(vec![egui::Event::PointerMoved(c)]);
    harness.frame(vec![egui::Event::PointerButton {
        pos: c,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    }]);
    harness.frame(vec![egui::Event::PointerButton {
        pos: c,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    }]);
    let _ = harness.frame(vec![]);
    assert!(harness.app.history_shell.narrow_drawer_open);
    assert!(harness.text_present("对局记录列表"));
    harness.click_text_exact("×");
    let _ = harness.frame(vec![]);
    assert!(!harness.app.history_shell.narrow_drawer_open);
}

#[test]
fn settings_rejects_impossible_scale_before_it_can_be_saved() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("settings-scale-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    save_app_settings(dir.path(), &AppSettings {
        mouse_dpi: 800,
        horizontal_sens: 35.0,
        sens_scale: SensScale::CmPer360.as_key().to_string(),
        ..Default::default()
    }).unwrap();
    let mut app = KovaaksCoachApp::new_with_ctx(
        &egui::Context::default(),
        Arc::new(Mutex::new(AppSharedState::default())),
        sessions_dir,
    );
    let old_sens = app.sens_input.clone();
    let old_fov = app.fov_input.clone();
    assert!(!app.try_settings_scale_change(SensScale::Gta5, 800, Some(35.0)));
    assert!(app.settings_sens_warning.is_some());
    assert_eq!(app.sens_scale_input, SensScale::CmPer360.as_key());
    assert_eq!(app.sens_input, old_sens);
    assert_eq!(app.fov_input, old_fov);
    app.auto_save_hardware_settings(false);
    let reloaded = load_app_settings(dir.path());
    assert_eq!(reloaded.sens_scale, SensScale::CmPer360.as_key());
    assert_eq!(reloaded.horizontal_sens, 35.0);
    assert!(app.try_settings_scale_change(SensScale::Pubg, 800, Some(35.0)));
    assert_eq!(app.fov_input, "90");
    assert!(app.settings_sens_warning.is_none());
}

/// QA-BUG-012：SensLab 换算失败（新比例最慢上限低于当前物理基准）时回传 `horizontal_sens=None`，
/// 但 `apply_sens_profile_from_lab` 仍落盘新 `sens_scale` 且保留旧 `settings.horizontal_sens`，
/// 产生「旧灵敏度套新比例」的错误 manual meta 推送给 shared_state / AI Coach 同步。
#[test]
fn qa_bug_012_sens_lab_failed_conversion_must_not_persist_stale_sens() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-qa-sens-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let settings = AppSettings {
        mouse_dpi: 800,
        horizontal_sens: 0.35,
        sens_scale: "valorant".to_string(),
        ..Default::default()
    };
    save_app_settings(dir.path(), &settings).unwrap();
    let shared = Arc::new(Mutex::new(AppSharedState::default()));
    let mut app = KovaaksCoachApp::new_with_ctx(
        &egui::Context::default(),
        shared,
        sessions_dir,
    );
    app.detected_sens = None;
    assert_eq!(app.settings.horizontal_sens, 0.35);

    let mut lab = SensLabState::default();
    lab.dpi_text = "800".to_string();
    lab.scale = SensScale::Valorant;
    lab.base_cm = 35.0;
    let sync = lab
        .on_scale_changed(SensScale::Gta5, 800)
        .expect("应返回同步包");
    println!(
        "[QA-BUG-012] lab warning={:?} sync={:?}",
        lab.conversion_warning, sync
    );
    assert!(sync.horizontal_sens.is_none(), "35cm 超出 GTA5@800DPI 最慢 34.84cm");
    app.sens_lab_state = lab;
    app.apply_sens_profile_from_lab(sync);
    // 换算失败后修改无关外设字段并自动保存，不得把失败目标比例写回磁盘
    app.grip_style_input = "palm".to_string();
    app.auto_save_hardware_settings(false);

    let reloaded = load_app_settings(dir.path());
    println!(
        "[QA-BUG-012] persisted scale={} sens={} sens_input={:?} meta={:?}",
        reloaded.sens_scale,
        reloaded.horizontal_sens,
        app.sens_input,
        app.cached_sensitivity_meta
            .as_ref()
            .map(|m| (m.source.clone(), m.sens_scale.clone(), m.horizontal_sens, m.cm_per_360))
    );
    assert_eq!(reloaded.sens_scale, "valorant");
    assert!((reloaded.horizontal_sens - 0.35).abs() < 1e-6);
    assert!(
        app.cached_sensitivity_meta
            .as_ref()
            .is_none_or(|m| m.sens_scale == "valorant"),
        "换算失败却产出旧灵敏度套新比例的错误 manual meta: {:?}",
        app.cached_sensitivity_meta
            .as_ref()
            .map(|m| (m.source.as_str(), m.sens_scale.as_str(), m.horizontal_sens, m.cm_per_360))
    );
}

/// QA-BUG-014：自动读取 KovaaK's（或更换游戏目录）把比例切为 FOV 联动游戏后，
/// `fov_input` 仍显示旧比例的默认值（如 103），与实际生效 meta 使用的默认 FOV（PUBG=90）不一致；
/// 后续任意硬件字段改动会把错误 FOV 静默落盘并改变换算结果。
#[test]
fn qa_bug_014_auto_detect_fov_input_must_match_effective_fov() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-qa-fov-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let fake_game = dir.path().join("FPSAimTrainer");
    let sg = fake_game.join("Saved").join("SaveGames");
    std::fs::create_dir_all(&sg).unwrap();
    std::fs::write(
        sg.join("PrimaryUserSettings.json"),
        r#"{"floatSettings":{"EFloatSettingId::XSens":40.0},"stringSettings":{"EStringSettingId::SensScaleString":"PUBG"},"integerSettings":{"EIntegerSettingId::DPI":800}}"#,
    )
    .unwrap();

    let shared = Arc::new(Mutex::new(AppSharedState::default()));
    let mut app = KovaaksCoachApp::new_with_ctx(
        &egui::Context::default(),
        shared,
        sessions_dir,
    );
    app.detected_sens = None;
    // 初始为 Valorant（非 FOV 联动），fov_input 初始化为默认 103
    println!("[QA-BUG-014] before: scale_input={} fov_input={}", app.sens_scale_input, app.fov_input);
    app.settings.kovaaks_game_dir = fake_game.to_string_lossy().into_owned();
    app.refresh_detected_sensitivity();
    println!(
        "[QA-BUG-014] after: scale_input={} fov_input={} meta={:?}",
        app.sens_scale_input,
        app.fov_input,
        app.cached_sensitivity_meta
            .as_ref()
            .map(|m| (m.sens_scale.clone(), m.cm_per_360))
    );
    assert_eq!(app.sens_scale_input, "pubg", "应读取到 PUBG 比例");
    assert_eq!(
        app.fov_input, "90",
        "自动读取切到 PUBG 后 FOV 输入框仍为过期的 103，而生效 meta 用 PUBG 默认 90 计算"
    );

    // 同步档案不能把自动读取展示的 40.0 固化成手动采集值，否则跨档训练仍会落进同一档。
    app.apply_hardware_profile_and_sync();
    let reloaded = load_app_settings(dir.path());
    assert_eq!(reloaded.horizontal_sens, 0.0);
    assert!(!reloaded.manual_sens_is_zero);
    assert_eq!(app.cached_sensitivity_meta.as_ref().unwrap().source, "auto_weaponsettings_ini");
}

#[test]
fn test_ai_coach_nav_badge_clears_on_open_and_recounts_new_runs() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-badge-nav-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let mk = |name: &str, epoch_ms: u64| SessionSummaryEntry {
        goal_evidence: None,
        path: sessions_dir.join(name),
        file_name: name.to_string(),
        scenario_name: "Tile Frenzy".to_string(),
        scenario_hash: "h1".to_string(),
        timestamp_utc: "2026-12-06T12:00:00Z".to_string(),
        epoch_ms,
        date_label: "2026-12-06 12:00".to_string(),
        date_day: "2026-12-06".to_string(),
        category: ScenarioCategory::Static,
        coordinate_system: "view_aligned_target_plane_normalized_uv".to_string(),
        is_backfill: false,
        is_synthetic: false,
        is_empty_run: false,
        is_incomplete: false,
        had_pause: false,
        score_known: true,
        official_score: 100.0,
        accuracy_pct: 90.0,
        kills_total: 80,
        avg_ttk_ms: 400.0,
        on_target_initial_pct: 70.0,
        overshoot_pct: 10.0,
        ldlj: -4.0,
        path_eff_pct: 94.0,
        max_on_target_streak_ms: 0.0,
        sector_settings: None,
        modified_epoch_secs: 0,
        duration_sec: 60.0,
        cm_per_360: None,
    };

    let mut h = B7Harness::new(
        sessions_dir.clone(),
        Vec2::new(1360.0, 840.0),
        1.0,
        UiLang::Zh,
        false,
    );
    h.app.sessions = vec![mk("r1.json", 10_000), mk("r2.json", 20_000)];

    // 展开态与折叠态初始均显示待导出数量 "2"
    h.app.nav_collapsed = false;
    assert!(!h.find_texts("2", true).is_empty(), "展开态应显示角标 2");
    h.app.nav_collapsed = true;
    assert!(!h.find_texts("2", true).is_empty(), "折叠态应显示角标 2");

    // 点进 AI 教练页后蓝点数字立即清零并落盘水位，且不删除任何对局
    h.app.open_ai_coach_page();
    assert_eq!(h.app.active_page, PrimaryNavPage::AiCoach);
    assert_eq!(h.app.sessions.len(), 2);
    assert!(h.find_texts("2", true).is_empty(), "点进后折叠态不应再显示角标 2");
    h.app.nav_collapsed = false;
    assert!(h.find_texts("2", true).is_empty(), "点进后展开态不应再显示角标 2");
    let reloaded = load_app_settings(&h.app.data_root);
    assert!(reloaded.ai_coach_badge_seen_ms >= 20_000);

    // 切回历史页后角标仍保持清零
    h.app.active_page = PrimaryNavPage::History;
    assert_eq!(h.app.nav_ai_coach_badge_count(2), 0);

    // 新增更晚时间戳的对局后角标重新计数为 "1"，再次点进后又清零
    let newer = mk("r3.json", h.app.settings.ai_coach_badge_seen_ms + 1_000);
    h.app.sessions.push(newer);
    assert_eq!(h.app.nav_ai_coach_badge_count(3), 1);
    assert!(!h.find_texts("1", true).is_empty(), "新对局后应重新显示角标 1");

    h.app.open_ai_coach_page();
    assert_eq!(h.app.nav_ai_coach_badge_count(3), 0);
}

/// Synthetic exports through both real file readers, history merge and real egui
/// page. Different FOV, a short official finish, a future run and a tie cannot
/// steal or manufacture a record for the selected round.
#[test]
fn sector_best_from_paired_files_reaches_selected_history_page() {
    verify_paired_history(false);
}
#[test]
fn tracking_scores_reach_history_without_inheriting_click_eligibility() {
    verify_paired_history(true);
}
fn paired_history_fixtures(root: &Path, beam: bool) -> Vec<PathBuf> {
    use crate::collector::perf_watcher::{format_epoch_ms_iso8601, tests::build_sector_perf};
    use crate::gui::official_history::official_stem_tag20;
    let sessions = root.join("sessions");
    let stats = root.join("stats");
    let perf = root.join("performances");
    for p in [&stats, &perf, &sessions] {
        std::fs::create_dir_all(p).unwrap();
    }
    let mut paths = Vec::new();
    // Earlier qualifying counts 1,1,1. Indices 3 and 4 contain invalid competitors.
    for (i, kills) in [1u32, 1, 1, 9, 9, 3, 3, 10].into_iter().enumerate() {
        let stem = format!("Pasu - Challenge - 2026.12.10-18.{i:02}.00");
        let ts = 1_765_400_000_000 + i as u64 * 60_000;
        let tag = official_stem_tag20(&stem);
        let path = sessions.join(format!("Pasu_{tag}_{ts}.json"));
        let score = if i == 5 { 10.0 } else { 100.0 };
        let mut report = AiCoachSessionReport::default();
        let m = &mut report.session_meta;
        m.scenario_name = "Pasu".into();
        m.scenario_hash = "v1".into();
        m.timestamp_utc = format_epoch_ms_iso8601(ts);
        m.duration_sec = 60.0;
        m.fov_horizontal = if i == 3 { 95.0 } else { 90.0 };
        m.sensitivity = Some(SensitivityMeta {
            dpi: 800,
            cm_per_360: 35.0,
            ..Default::default()
        });
        let ic = &mut m.integrity_check;
        ic.perf_file_matched = true;
        ic.official_score = score;
        ic.official_shots_fired = kills + 5;
        ic.telemetry_shots_fired = kills + 5;
        ic.official_shots_hit = kills;
        ic.telemetry_shots_hit = kills;
        report.is_beam_tracking_session=beam;
        report.tracking_analysis.applicable = true; // Pasu targets move; the weapon still clicks.
        report.overall_summary.kills_total = kills;
        report.overall_summary.avg_ttk_ms = 400.;
        std::fs::write(&path, serde_json::to_vec(&report).unwrap()).unwrap();
        let blob=build_sector_perf(ts,kills,score,if i==5 {25} else {4});
        std::fs::write(perf.join(format!("{stem} Performance.perf")), blob).unwrap();
        let clocks = match i {
            4 => "Challenge End,12:00:58.000\nFight Time,60",
            // Typical modern file: no Challenge End. Fight Time is not round time.
            0 | 2 | 5 => "Pause Count,0\nPause Duration,0\nFight Time,18.732",
            _ => "Challenge End,12:01:00.000\nFight Time,60",
        };
        let mut csv = format!("Scenario,Pasu\nScore,{score}\nKills,{kills}\nHit Count,{kills}\nMiss Count,5\nChallenge Start,12:00:00.000\n{clocks}\n\nKill #,Timestamp,Target\n");
        for k in 1..=kills {
            csv.push_str(&format!("{k},12:00:{:02}.000,Bot\n", 19 + k));
        }
        std::fs::write(stats.join(format!("{stem} Stats.csv")), csv).unwrap();
        paths.push(path);
    }
    paths
}

fn verify_paired_history(beam:bool) {
    use std::time::{Duration, Instant};
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-sector-").unwrap();
    let root = dir.path();
    let sessions = root.join("sessions");
    let paths = paired_history_fixtures(root, beam);
    let mut h = B7Harness::new(
        sessions.clone(),
        Vec2::new(1440., 1080.),
        1.,
        UiLang::Zh,
        false,
    );
    h.app.settings.include_official_history = true;
    h.app.official_history.start_scan(Some(root));
    let start = Instant::now();
    while !h.app.official_history.poll_updates() {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
    h.app.sessions.clear();
    crate::gui::data::scan_sessions_recursive_one_level(&sessions, &mut h.app.sessions);
    h.app.rebuild_history_rows();
    let id = |i: usize| RunId::Telemetry(paths[i].clone());
    if beam {
        assert!(!h.app.sector_bests.contains_key(&id(5)), "beam must not report click highlights");
    } else {
    assert!(h.app.sector_bests.contains_key(&id(5)));
    assert!(!h.app.sector_bests.contains_key(&id(6)));
    let hl10 = h.app.sector_bests[&id(5)].get(10).expect("10s highlight");
    assert_eq!((hl10.start_sec, hl10.end_sec, hl10.kills, hl10.previous), (20, 30, 3, 1));
    }
    h.app.active_page = PrimaryNavPage::History;
    h.app.select_history_run(id(5));
    assert!(h.text_present("纪录模式"));
    assert!(h.text_present("预设与选项"));
    // 「赛前理论最佳」是固定 KPI 标题；异步 Review 尚未完成时也会显示
    // 「赛前理论最佳 —」。因此不能拿标题是否出现作为计算已完成的屏障。
    // 让真实历史页逐帧消费 Cache::selected 的后台结果，再独立核验同一帧内的数值。
    assert!(h.app.score_sectors.contains_key(&id(5)), "selected fixture must retain verified score evidence");
    let deadline = Instant::now() + Duration::from_secs(5);
    let settled_output = loop {
        let output = h.frame(Vec::new());
        if !h.app.history_shell.perf_curve.score_review_pending {
            break output;
        }
        assert!(
            Instant::now() < deadline,
            "verified input never reached the selected history chart: selected={:?}, pending={}",
            h.app.history_shell.selected_run_id,
            h.app.score_review.pending(),
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(h.app.history_shell.selected_run_id, Some(id(5)));
    assert!(!h.app.score_sectors.contains_key(&id(4)));
    let review = h.app.score_review.selected(Some((&id(5), &h.app.score_sectors[&id(5)])))
        .expect("completed production review must have a value for the selected fixture");
    // 真实夹具：三个可比较旧局都只有第 4 秒的 100 分（S1），
    // 当前局只有第 25 秒的 10 分（S2）。因此赛前 (100,0,0)=100，
    // 截至本局的组合 (100,10,0)=110；两者不应在 UI 中互相冒充。
    assert_eq!(review.prior, 3);
    assert_eq!(review.actual, 10.0);
    assert_eq!(
        review.sectors.iter().map(|s| (s.start, s.end, s.current, s.best, s.prior_n)).collect::<Vec<_>>(),
        vec![(0, 20, 0., 100., 3), (20, 40, 10., 10., 3), (40, 60, 0., 0., 3)],
        "verified same-position sector increments and historical cohort",
    );
    assert_eq!(review.theory_before, Some(100.0), "prior-only theoretical best");
    assert_eq!(review.composite_after(), Some(110.0), "through-current sector combination");

    // 此 B7 夹具关闭动效，专门覆盖真实数据→历史页的静态结算口径；
    // 首次动效的延迟揭晓由独立 F1 回归验证，生产默认配置不变。
    assert!(!h.app.settings.enable_animations);
    let texts = |needle: &str, exact: bool| {
        let mut hits = Vec::new();
        b7_collect_text(&settled_output.shapes, needle, exact, &mut hits);
        hits
    };
    let prior_title = texts("赛前理论最佳 100.0", true);
    assert!(
        prior_title.iter().any(|(pos, _, clip)| clip.contains(*pos)),
        "hero must show the prior-only label and value together",
    );
    let composite_titles = texts("三段组合成绩 (?)", true);
    let composite_values = texts("110.00", true);
    let composite_notes = texts("含本局 · 各段最佳", true);
    // 同一张KPI卡：标题在数值上方，脚注在数值下方，三者左缘对齐。
    // 不允许从抽屉、曲线或其它数值中凑出 110.00。
    let same_card = composite_titles.iter().any(|(tp, title, tc)| {
        tc.contains(*tp) && composite_values.iter().any(|(vp, value, vc)| {
            vc.contains(*vp)
                && (title.left() - value.left()).abs() <= 12.
                && vp.y > tp.y
                && vp.y - tp.y < 50.
                && composite_notes.iter().any(|(np, note, nc)| {
                    nc.contains(*np)
                        && (note.left() - value.left()).abs() <= 12.
                        && np.y > vp.y
                        && np.y - vp.y < 50.
                })
        })
    });
    assert!(
        same_card,
        "settled history hero must paint 110.00 as the through-current combination: titles={composite_titles:?}, values={composite_values:?}, notes={composite_notes:?}",
    );
    // Before the correction a short burst was called the only "sustained" improvement.
    // In these complete traces 10 points at second 25 beat 0 on [5,60); adding
    // second 4 includes the opponents' 100 points. The current total is not a PB.
    assert!(review.highlights.iter().any(|v|matches!(v.kind,crate::gui::score_sectors::HighlightKind::AllTime)
        && (v.start,v.end,v.score,v.reference)==(5,60,10.,0.)), "{:?}",review.highlights);

    if beam { return; }
    for _ in 0..12 {
        if h.text_present("预设与选项") { break; }
        b7_scroll_upper_half(&mut h);
    }
    h.click_text("预设与选项");
    let _ = h.frame(vec![]);
    h.click_text("击杀赛段详情");
    let _ = h.frame(vec![]);
    h.click_text_exact("10s");
    let _ = h.frame(vec![]);
    h.click_text("预设与选项");
    let _ = h.frame(vec![]);
    assert_eq!(h.app.history_shell.perf_curve.window_sec, 10);
    for _ in 0..12 {
        if h.text_present("个人最佳 10 秒") { break; }
        b7_scroll_upper_half(&mut h);
    }
    assert!(h.text_present("个人最佳 10 秒"));
    assert!(h.text_present("20–30") || h.text_present("0:20–0:30"));
    h.app.time_scope = ScenarioTimeScope::AllTime;
    assert!(!h.text_present("个人最佳 10 秒"));
}

#[test]
fn legacy_settings_json_deserializes_score_curve_defaults() {
    let raw = r#"{"mouse_dpi":800,"horizontal_sens":0.35,"sens_scale":"valorant"}"#;
    let parsed: AppSettings = serde_json::from_str(raw).expect("legacy json should parse");
    assert!(!parsed.score_curve_collapsed);
    assert!(!parsed.score_curve_hide_score);
    assert!(!parsed.score_curve_hide_acc);
    assert!(!parsed.score_curve_hide_best);
    assert_eq!(parsed.sector_best_window_sec, 0);
    let ui = crate::gui::official_detail::PerfCurveUiState::from_settings(&parsed);
    assert!(ui.show_score && ui.show_acc && ui.show_best && !ui.collapsed);
    assert_eq!(ui.window_sec, 3);
}

#[test]
#[ignore = "生成 UI v2 全页面真实无头验收截图到 KVK_V2_VERIFY_DIR"]
fn generate_ui_v2_full_app_screenshots() {
    use crate::gui::history_shell::HistoryStageMode;
    use crate::gui::screenshot::render_to_png;
    use crate::gui::settings::ScoreCurveMode;

    let out_dir = std::env::var("KVK_V2_VERIFY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("kovaaks_v2_full"));
    std::fs::create_dir_all(&out_dir).expect("创建截图输出目录");

    // An explicitly requested isolated corpus is never modified. Otherwise
    // generate a self-contained synthetic telemetry + replay + official curve.
    let tmp = crate::temp_util::StagingTempDir::with_prefix("kvk-screen-").unwrap();
    let external = std::env::var_os("KVK_V2_SESSIONS_DIR").map(PathBuf::from);
    let sessions_dir = external.clone().unwrap_or_else(|| tmp.path().join("sessions"));
    let synthetic = if external.is_none() {
        // Reuse the exact chronological score/PB oracle corpus so the depicted
        // score, official curve, three sectors and history agree with each other.
        let paths = paired_history_fixtures(tmp.path(), false);
        let selected = paths[5].clone();
        let temp = tmp.path().join("sidecar-source");
        std::fs::create_dir(&temp).unwrap();
        let source = b7_write_session(&temp, "Pasu", 37.5, true);
        let mut report: AiCoachSessionReport = serde_json::from_slice(&std::fs::read(&selected).unwrap()).unwrap();
        let side = selected.with_extension("replay.json");
        std::fs::copy(temp.join(format!("{}.replay.json", source.file_name().unwrap().to_string_lossy())), &side).unwrap();
        report.replay_file = Some(side.file_name().unwrap().to_string_lossy().into_owned());
        report.accuracy_heatmap.coordinate_system = "view_aligned_target_plane_normalized_uv".into();
        let ic = &report.session_meta.integrity_check;
        report.shot_events = (0..ic.official_shots_fired).map(|i| {
            let hit = i < ic.official_shots_hit;
            let radius = if hit { 0.3 } else { 1.2 };
            let angle = i as f32 * 1.3;
            crate::types::ShotEventRecord {
                shot_id: i + 1,
                t_ms: 25_000. + i as f64 * 80.,
                is_hit: hit,
                u_norm: angle.cos() * radius,
                v_norm: angle.sin() * radius,
                r_norm: radius,
                ..Default::default()
            }
        }).collect();
        report.overall_summary.accuracy_pct = 100. * ic.official_shots_hit as f32 / ic.official_shots_fired as f32;
        std::fs::write(&selected, serde_json::to_vec(&report).unwrap()).unwrap();
        Some(selected)
    } else { None };

    let ctx = egui::Context::default();
    let shared = Arc::new(Mutex::new(AppSharedState::default()));
    let mut app = KovaaksCoachApp::new_with_ctx(&ctx, shared, sessions_dir);
    app.official_history.clear();
    app.settings.include_official_history = false;
    app.settings.enable_animations = false;
    app.lang = UiLang::Zh;
    app.nav_collapsed = false;
    app.history_shell.right_drawer_collapsed = false;
    app.refresh_sessions();

    if let Some(path) = synthetic {
        use std::time::{Duration, Instant};
        app.settings.include_official_history = true;
        app.official_history.start_scan(Some(tmp.path()));
        let start = Instant::now();
        while !app.official_history.poll_updates() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        app.rebuild_history_rows();
        let id = RunId::Telemetry(path);
        assert!(app.score_sectors.contains_key(&id), "screenshot must exercise a verified score track");
        app.select_history_run(id);
    } else if let Some(id) = app.history_rows.iter().find(|r| r.capabilities.replay_3d.is_ok()).map(|r| r.id.clone()) {
        app.select_history_run(id);
    }
    assert!(!app.history_rows.is_empty(), "screenshots require a loaded training fixture");

    fn run_full_frame(
        ctx: &egui::Context,
        app: &mut KovaaksCoachApp,
        size_px: Vec2,
        zoom: f32,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, Vec2) {
        let logical = size_px / zoom;
        ctx.set_zoom_factor(zoom);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, logical)),
            events,
            time: Some(ctx.frame_nr() as f64 / 60.),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            crate::gui::motion::sync_context_config(ctx, false);
            if app.sleep_preview_open {
                let _ = render_sleep_mask(
                    app.lang,
                    app.sleep_preview_trigger,
                    ctx,
                    500,
                    1000,
                    None,
                );
                return;
            }
            let pending_count = app.coach_export_page.count_pending_unexported(&app.sessions);
            app.render_primary_nav_rail(
                ctx,
                &CollectorStatus::WaitingForGame,
                0,
                0,
                pending_count,
            );
            let mut requested_tab: Option<ActiveTabId> = None;
            let mut requested_session: Option<PathBuf> = None;
            let mut requested_rating_page = false;
            match app.active_page {
                PrimaryNavPage::History => {
                    app.render_history_page(
                        ctx,
                        &mut requested_tab,
                        &mut requested_session,
                        &mut requested_rating_page,
                    );
                }
                PrimaryNavPage::Overview => {
                    let active_rx = app.coach_export_page.active_prescription().cloned();
                    let actions = render_overview_page(
                        ctx,
                        app.lang,
                        &app.sessions,
                        app.selected_session_path.as_deref(),
                        app.current_report.as_ref(),
                        app.cached_sensitivity_meta.as_ref(),
                        &app.grip_style_input,
                        &app.data_save_dir,
                        pending_count,
                        &mut app.overview_state,
                        &mut app.html_export_feedback,
                        AppUiMode::Professional,
                        active_rx.as_ref(),
                    );
                    app.apply_page_nav_actions(actions, &mut requested_session);
                }
                PrimaryNavPage::Rating => {
                    let actions = render_rating_page(
                        ctx,
                        app.lang,
                        &app.sessions,
                        app.selected_session_path.as_deref(),
                        app.current_report.as_ref(),
                        app.cached_sensitivity_meta.as_ref(),
                        &app.grip_style_input,
                        &app.data_save_dir,
                        app.current_replay.as_ref(),
                        &mut app.rating_state,
                        &mut app.html_export_feedback,
                    );
                    app.apply_page_nav_actions(actions, &mut requested_session);
                }
                PrimaryNavPage::SensLab => {
                    let cur_dpi = if app.settings.mouse_dpi > 0 {
                        app.settings.mouse_dpi
                    } else {
                        1600
                    };
                    let mouse_sum = format_mouse_summary(&app.mouse_model_input, app.settings.mouse_weight_g);
                    let pad_sum = format_mousepad_summary(&app.mousepad_surface_input, &app.mousepad_glide_input);
                    let _ = render_sens_lab_page(
                        ctx,
                        app.lang,
                        &app.data_save_dir,
                        &app.sessions,
                        app.cached_sensitivity_meta.as_ref(),
                        cur_dpi,
                        &app.sens_scale_input,
                        app.settings.fov_deg,
                        &app.grip_style_input,
                        &mouse_sum,
                        &pad_sum,
                        &app.mousepad_surface_input,
                        &app.mousepad_glide_input,
                        &mut app.sens_lab_state,
                    );
                }
                PrimaryNavPage::AiCoach => {
                    let _ = app.coach_export_page.render_page(
                        ctx,
                        app.lang,
                        &app.data_save_dir,
                        &app.sessions,
                    );
                }
                PrimaryNavPage::Settings => {
                    app.render_settings_page(ctx);
                }
            }
            if let Some(tab) = requested_tab {
                app.active_tab = tab;
            }
            if let Some(path) = requested_session {
                app.select_history_run(RunId::Telemetry(path));
            }
            if requested_rating_page {
                app.active_page = PrimaryNavPage::Rating;
            }
        });
        crate::gui::screenshot::observe_color_textures(ctx, &out.textures_delta);
        (out, logical)
    }

    let capture_view = |ctx: &egui::Context,
                        app: &mut KovaaksCoachApp,
                        out_dir: &Path,
                        name: &str,
                        size_px: Vec2,
                        zoom: f32,
                        scroll_delta_y: f32| {
        for _ in 0..15 { let _ = run_full_frame(ctx, app, size_px, zoom, Vec::new()); }
        let (out, logical) = if scroll_delta_y.abs() > 0.1 {
            let events = vec![
                egui::Event::PointerMoved(Pos2::new((size_px.x / zoom) * 0.45, size_px.y / zoom * 0.5)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(0.0, scroll_delta_y),
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            let _ = run_full_frame(ctx, app, size_px, zoom, events);
            for _ in 0..24 { let _ = run_full_frame(ctx, app, size_px, zoom, Vec::new()); }
            run_full_frame(ctx, app, size_px, zoom, Vec::new())
        } else {
            run_full_frame(ctx, app, size_px, zoom, Vec::new())
        };
        let path = out_dir.join(name);
        render_to_png(ctx, out, logical, zoom, palette::BG_ROOT, &path)
            .unwrap_or_else(|e| panic!("写出 {name} 失败: {e}"));
        let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        println!("SAVED {name} ({len} bytes)");
    };

    let std_size = Vec2::new(1440.0, 900.0);

    // 01: History default Record top
    app.active_page = PrimaryNavPage::History;
    app.active_tab = ActiveTabId::Heatmap;
    app.history_shell.stage_mode = HistoryStageMode::Intra;
    app.history_shell.perf_curve.mode = ScoreCurveMode::Record;
    app.nav_collapsed = false;
    app.history_shell.right_drawer_collapsed = false;
    app.sleep_preview_open = false;
    capture_view(&ctx, &mut app, &out_dir, "01_history_record_top.png", std_size, 1.0, 0.0);

    // 02: History scrolled down to underline 7-Tab bar + Heatmap & conclusions
    capture_view(&ctx, &mut app, &out_dir, "02_history_heatmap_scroll.png", std_size, 1.0, -520.0);

    // 03: History Performance mode (scroll back up first)
    let _ = run_full_frame(&ctx, &mut app, std_size, 1.0, vec![
        egui::Event::PointerMoved(Pos2::new(600.0, 450.0)),
        egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: Vec2::new(0.0, 800.0), modifiers: egui::Modifiers::NONE },
    ]);
    app.history_shell.perf_curve.mode = ScoreCurveMode::Performance;
    capture_view(&ctx, &mut app, &out_dir, "03_history_performance.png", std_size, 1.0, 0.0);

    // 04: History Dual chart mode
    app.history_shell.stage_mode = HistoryStageMode::Dual;
    app.history_shell.perf_curve.mode = ScoreCurveMode::Record;
    capture_view(&ctx, &mut app, &out_dir, "04_history_dual_chart.png", std_size, 1.0, 0.0);

    // 05: History Trend solo mode
    app.history_shell.stage_mode = HistoryStageMode::Trend;
    capture_view(&ctx, &mut app, &out_dir, "05_history_trend_solo.png", std_size, 1.0, 0.0);

    // 06: History Replay tab
    app.history_shell.stage_mode = HistoryStageMode::Intra;
    app.active_tab = ActiveTabId::Replay;
    capture_view(&ctx, &mut app, &out_dir, "06_history_replay.png", std_size, 1.0, -600.0);

    // 07: Collapsed left rail + right drawer
    app.active_tab = ActiveTabId::Heatmap;
    app.nav_collapsed = true;
    app.history_shell.right_drawer_collapsed = true;
    let _ = run_full_frame(&ctx, &mut app, std_size, 1.0, vec![
        egui::Event::PointerMoved(Pos2::new(600.0, 450.0)),
        egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: Vec2::new(0.0, 900.0), modifiers: egui::Modifiers::NONE },
    ]);
    capture_view(&ctx, &mut app, &out_dir, "07_history_collapsed_rails.png", std_size, 1.0, 0.0);

    // 08: Narrow 960x680 @ 1.35x
    app.nav_collapsed = false;
    app.history_shell.right_drawer_collapsed = false;
    capture_view(&ctx, &mut app, &out_dir, "08_history_narrow_960x680_135x.png", Vec2::new(960.0, 680.0), 1.35, 0.0);

    // 09: Overview
    app.active_page = PrimaryNavPage::Overview;
    capture_view(&ctx, &mut app, &out_dir, "09_overview.png", std_size, 1.0, 0.0);

    // 10: Rating
    app.active_page = PrimaryNavPage::Rating;
    capture_view(&ctx, &mut app, &out_dir, "10_rating.png", std_size, 1.0, 0.0);

    // 11: SensLab
    app.active_page = PrimaryNavPage::SensLab;
    capture_view(&ctx, &mut app, &out_dir, "11_sens_lab.png", std_size, 1.0, 0.0);

    // 12: AI Coach. Only the isolated synthetic fixture may be seeded.
    if external.is_none() {
        let coach_dir = ai_coach_dir_for_save_dir(&app.data_save_dir);
        scaffold_ai_coach_workspace(&app.data_save_dir).unwrap();
        let mut fixture: serde_json::Value = serde_json::from_slice(
            include_bytes!("../../../qa/fixtures/coach_goals_contract.json")
        ).unwrap();
        let rows=fixture["goals"].as_array_mut().unwrap();
        rows.truncate(2);
        rows[0]["definition"]["name"]=serde_json::json!("Pasu 稳定分数 / Stable score");
        rows[0]["definition"]["reason"]=serde_json::json!("先稳定成绩，再提高难度 / Build consistency");
        rows[0]["definition"]["action_cue"]=serde_json::json!("确认后点击 / Confirm then click");
        rows[0]["definition"]["rule"]=serde_json::json!({"kind":"consecutive","required":8,
            "any_of":[[{"metric":"score","op":"ge","threshold":100.0}]]});
        rows[1]["definition"]["name"]=serde_json::json!("Pasu 练习局数 / Practice runs");
        std::fs::write(coach_dir.join("state/training_goals.json"),serde_json::to_vec(&fixture).unwrap()).unwrap();
        app.coach_export_page.poll_training_goals(&app.data_save_dir,&app.sessions,app.sessions_refresh_seq);
        let stored:serde_json::Value=serde_json::from_slice(&std::fs::read(coach_dir.join("state/training_goals.json")).unwrap()).unwrap();
        assert_eq!(stored["goals"][0]["status"],"active");
        assert_eq!(stored["goals"][1]["status"],"completed");
    }
    app.active_page = PrimaryNavPage::AiCoach;
    capture_view(&ctx, &mut app, &out_dir, "12_ai_coach.png", std_size, 1.0, 0.0);

    // 13: Settings
    app.active_page = PrimaryNavPage::Settings;
    capture_view(&ctx, &mut app, &out_dir, "13_settings.png", std_size, 1.0, 0.0);

    // 14: Sleep Preview Overlay
    app.sleep_preview_open = true;
    capture_view(&ctx, &mut app, &out_dir, "14_sleep_preview.png", std_size, 1.0, 0.0);

    if let Some(coach_out) = std::env::var_os("KVK_COACH_VERIFY_DIR").filter(|_| external.is_none()) {
        use crate::gui::settings::AccentPreset;
        let coach_out=PathBuf::from(coach_out);
        std::fs::create_dir_all(&coach_out).unwrap();
        app.sleep_preview_open=false;
        app.active_page=PrimaryNavPage::AiCoach;
        app.settings.accent_preset=AccentPreset::EmberOrange;
        apply_accent_preset(&app.settings); apply_visuals(&ctx);
        app.lang=UiLang::Zh;
        capture_view(&ctx,&mut app,&coach_out,"coach_zh_ember_1440.png",std_size,1.0,0.0);
        app.settings.accent_preset=AccentPreset::FitnessIce;
        apply_accent_preset(&app.settings); apply_visuals(&ctx);
        app.lang=UiLang::En;
        app.coach_export_page.show_compact_queue_for_test(false);
        let narrow=Vec2::new(960.0,680.0);
        // Scroll the actual workspace, not the old side queue. Require both the real
        // goal name and its progress text to be on-screen, not merely painted out of bounds.
        for _ in 0..15 { let _=run_full_frame(&ctx,&mut app,narrow,1.35,Vec::new()); }
        let mut goal_visible=false;
        for _ in 0..10 {
            let (out,logical)=run_full_frame(&ctx,&mut app,narrow,1.35,Vec::new());
            let visible=|needle:&str| {
                let mut hits=Vec::new();
                b7_collect_text(&out.shapes,needle,false,&mut hits);
                hits.iter().any(|(pos,rect,clip)| clip.contains(*pos) &&
                    rect.right()<=logical.x+1.0 && rect.bottom()<=logical.y+1.0 && pos.y>=0.0)
            };
            if visible("Stable score") && visible("Current 2/8") { goal_visible=true;break; }
            let _=run_full_frame(&ctx,&mut app,narrow,1.35,vec![
                egui::Event::PointerMoved(Pos2::new(logical.x*0.70,logical.y*0.50)),
                egui::Event::MouseWheel{unit:egui::MouseWheelUnit::Point,delta:Vec2::new(0.0,-120.0),modifiers:egui::Modifiers::NONE}
            ]);
            for _ in 0..24 { let _=run_full_frame(&ctx,&mut app,narrow,1.35,Vec::new()); }
        }
        assert!(goal_visible,"active goal and progress must be visible in the narrow English workspace");
        capture_view(&ctx,&mut app,&coach_out,"coach_en_ice_960_135.png",narrow,1.35,0.0);
        app.coach_export_page.show_compact_queue_for_test(true);
        capture_view(&ctx,&mut app,&coach_out,"coach_en_ice_queue_960_135.png",narrow,1.35,0.0);
        app.coach_export_page.show_compact_queue_for_test(false);
        app.active_page=PrimaryNavPage::Settings;
        app.settings_section=SettingsSection::AiAndUpdate;
        capture_view(&ctx,&mut app,&coach_out,"settings_en_ice_960_135.png",Vec2::new(960.0,680.0),1.35,0.0);
        app.settings.accent_preset=AccentPreset::EmberOrange;
        apply_accent_preset(&app.settings); apply_visuals(&ctx);
        app.lang=UiLang::Zh;
        capture_view(&ctx,&mut app,&coach_out,"settings_zh_ember_1440.png",std_size,1.0,1000.0);
    }
    println!("UI v2 full-app screenshots written to {}", out_dir.display());
}


#[test]
fn minimized_update_keeps_new_export_sync_without_drawing_or_consuming_reveal() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-minimized-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let shared = Arc::new(Mutex::new(AppSharedState::default()));
    let ctx = egui::Context::default();
    let mut app = KovaaksCoachApp::new_with_ctx(&ctx, shared.clone(), sessions_dir.clone());
    app.active_page = PrimaryNavPage::History;
    app.active_tab = ActiveTabId::Heatmap;
    app.settings.enable_animations = true;
    app.settings.f1_reveal_trigger = crate::gui::settings::F1RevealTrigger::FirstTime;
    app.onboarding.open = false;
    let exported = b7_write_session(&sessions_dir, "1wall 6targets small", 91.5, false);
    shared.lock().unwrap().latest_exported_session = Some(exported.clone());
    for i in 0..5 {
        let mut input = egui::RawInput {
            time: Some(f64::from(i)),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440., 1200.))),
            ..Default::default()
        };
        let vp = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
        vp.minimized = Some(true);
        vp.focused = Some(false);
        let output = ctx.run(input, |ctx| app.update_ui(ctx));
        assert_eq!(app.selected_session_path.as_deref(), Some(exported.as_path()));
        assert_eq!(app.last_seen_exported_path.as_deref(), Some(exported.as_path()));
        assert!(app.history_shell.f1_reveal.clock.settled);
        assert!(output.shapes.is_empty(), "minimized update emitted draw shapes");
        if i >= 3 {
            assert!(output.viewport_output[&egui::ViewportId::ROOT].repaint_delay >= Duration::from_millis(900));
        }
    }
    // Lost-focus visible selection still must not trigger the first reveal.
    let mut input = egui::RawInput {
        time: Some(5.),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440., 1200.))),
        ..Default::default()
    };
    let vp = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
    vp.minimized = Some(false);
    vp.focused = Some(false);
    let _ = ctx.run(input.clone(), |ctx| app.update_ui(ctx));
    assert!(app.history_shell.f1_reveal.clock.settled);
    input.time = Some(6.);
    input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().focused = Some(true);
    let _ = ctx.run(input, |ctx| app.update_ui(ctx));
    assert!(!app.history_shell.f1_reveal.clock.settled);
    assert_eq!(app.history_shell.f1_reveal.clock.elapsed, 0.);
}


#[test]
fn paired_paused_legacy_run_never_enters_first_time_reveal_or_comparison() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("kw-paused-ui-").unwrap();
    let sessions_dir = dir.path().join("sessions");
    std::fs::create_dir_all(&sessions_dir).unwrap();
    let first = b7_write_session(&sessions_dir, "Pasu", 82., true);
    let second = b7_write_session(&sessions_dir, "Pasu 2", 80., false);
    let mut harness = B7Harness::new(
        sessions_dir,
        Vec2::new(1440., 1200.),
        1.,
        UiLang::Zh,
        false,
    );
    b7_seed_history(&mut harness.app, &first, &second);
    harness.app.settings.enable_animations = true;
    harness.app.settings.f1_reveal_trigger = crate::gui::settings::F1RevealTrigger::FirstTime;
    harness.app.history_shell.f1_reveal = Default::default();
    harness.app.load_compare_session(&second);
    assert!(harness.app.compare_report.is_some());

    harness.app.history_rows.iter_mut()
        .find(|row| row.id == RunId::Telemetry(first.clone()))
        .unwrap()
        .evidence.had_pause = true;
    // The legacy report itself does not carry the new pause annotation.
    assert!(!harness.app.current_report.as_ref().unwrap().session_meta.integrity_check.pause_detected);
    harness.frame(Vec::new());
    assert!(harness.app.history_shell.f1_reveal.clock.settled);
    assert!(harness.app.compare_report.is_none());
    harness.app.load_compare_session(&first);
    assert!(harness.app.compare_report.is_none());
}

#[test]
fn motion_sleep_preview_is_the_only_mask_with_an_exit_button() {
    let ctx = egui::Context::default();
    configure_visuals_and_fonts(&ctx);
    for i in 0..6 {
        let preview = i == 5;
        let input = egui::RawInput {
            time: Some(i as f64),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            crate::gui::motion::sync_context_config(ctx, !preview);
            let live = (!preview).then_some((9.5, 10, 8));
            assert!(!render_sleep_mask(
                UiLang::Zh,
                egui::Id::NULL,
                ctx,
                500,
                1000,
                live
            ));
        });
        let has_text = |needle: &str| {
            out.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text().contains(needle))
        })
        };
        assert_eq!(has_text("退出模拟并返回分析界面"), preview);
        assert_eq!(has_text("8/10 (80.0%)"), !preview);
        if i >= 2 {
            let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            assert!(
                delay >= Duration::from_millis(450) && delay <= Duration::from_millis(500),
                "{delay:?}"
            );
        }
    }
}

/// 本机真实圣诞节对局（4 局无暂停 + 1 局中途暂停）端到端回归测试。
/// 仅在同时设置 `KOVAAKS_REAL_REGRESSION_SESSIONS_DIR` 与 `KOVAAKS_REAL_GAME_DIR` 时启用；
/// 公开仓与 CI 未设置时直接跳过，且不包含任何本机路径、文件名或个人成绩。
#[test]
fn real_christmas_sessions_regression() {
    let (Some(sessions_env), Some(game_env)) = (
        std::env::var_os("KOVAAKS_REAL_REGRESSION_SESSIONS_DIR"),
        std::env::var_os("KOVAAKS_REAL_GAME_DIR"),
    ) else {
        return;
    };
    let sessions_dir = PathBuf::from(sessions_env);
    let game_dir = PathBuf::from(game_env);
    assert!(sessions_dir.is_dir(), "sessions dir missing");
    assert!(game_dir.is_dir(), "game dir missing");

    let mut sessions = Vec::new();
    crate::gui::data::scan_sessions_recursive_one_level(&sessions_dir, &mut sessions);
    assert!(sessions.len() >= 5, "expected >= 5 real sessions, got {}", sessions.len());

    let mut official_history = crate::gui::official_history::OfficialHistoryManager::default();
    official_history.start_scan(Some(&game_dir));
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !official_history.poll_updates() {
        assert!(std::time::Instant::now() < deadline, "official scan timed out");
        std::thread::sleep(Duration::from_millis(10));
    }

    let merged_rows = crate::gui::official_history::merge_history_rows(
        &sessions,
        &official_history.records,
    );
    let (highlights, score_groups) = crate::gui::sector_best::for_history(
        &merged_rows,
        &sessions,
        &official_history.records,
    );

    let mut unpaused_local_ok = 0usize;
    let mut unpaused_late_attach = 0usize;
    let mut paused_ok = 0usize;
    let mut early_live_checked = 0usize;

    let ctx = egui::Context::default();
    configure_visuals_and_fonts(&ctx);

    for session in &sessions {
        let row = merged_rows
            .iter()
            .find(|r| matches!(&r.id, RunId::Telemetry(p) if p == &session.path))
            .expect("telemetry row must exist in merged history");
        let raw_report = fs::read_to_string(&session.path).expect("read report json");
        let report: AiCoachSessionReport = serde_json::from_str(&raw_report).expect("parse report");
        let (replay_opt, replay_err) = load_replay_sidecar(&session.path, &report, UiLang::Zh);
        let replay_seq = replay_opt.unwrap_or_else(|| panic!("replay sidecar must load: {replay_err:?}"));
        assert!(replay_seq.count_timeline.is_some(), "expected count_timeline on real run");
        assert!(replay_seq.is_playable());
        let sample = replay_seq.sample_at(replay_seq.duration_ms as f32 * 0.5).expect("mid pose");
        assert!(sample.cam_pos.iter().all(|v| v.is_finite()));
        assert!(sample.pitch_deg.is_finite() && sample.yaw_deg.is_finite());

        let perf_path = row.chart_perf_path().expect("matched .perf path").to_path_buf();
        let record = official_history.chart_record(&perf_path).expect("matched official record").clone();
        let decoded = official_history.load_perf_timeline(&perf_path).expect("decode .perf");
        let timeline = replay_seq.count_timeline.as_ref().unwrap();
        let lctx = crate::gui::official_detail::local_counts::LocalCountContext {
            loaded_path: &session.path,
            report: &report,
            replay: &replay_seq,
            record: &record,
        };
        let proj = crate::gui::official_detail::local_counts::verify_and_project(
            row, &decoded, lctx, timeline,
        );

        let is_paused = record.summary.has_pause() || decoded.chart_clock.paused || row.evidence.had_pause;
        println!(
            "real_run scenario={} paused={} row_paused={} chart_paused={} pauses={:?} legacy_incomplete={} local_fired={} local_hit={} off_fired={} off_hit={} first_live_ms={} opening_fired={} proj_ok={}",
            session.scenario_name,
            is_paused,
            row.evidence.had_pause,
            decoded.chart_clock.paused,
            record.summary.pauses,
            report.session_meta.integrity_check.incomplete_frames(),
            timeline.clock.total_fired,
            timeline.clock.total_hit,
            decoded.summary.official_shots_fired,
            decoded.summary.official_shots_hit,
            timeline.opening_baseline.first_live_ms,
            timeline.opening_baseline.fired,
            proj.is_ok(),
        );

        if is_paused {
            assert!(record.summary.has_pause(), "paused run must have official pause flag");
            assert!(record.summary.pauses.is_some_and(|(n, t)| n > 0 && t > 0.0), "positive pause duration");
            assert!(decoded.chart_clock.paused, "decoded chart_clock must mark paused");
            assert!(row.evidence.had_pause, "merged row must mark had_pause");
            assert!(
                matches!(
                    proj,
                    Err(
                        crate::gui::official_detail::local_counts::LocalFallbackReason::PausedOrNonUnitTimeScale
                        | crate::gui::official_detail::local_counts::LocalFallbackReason::IdentityOrContextMismatch
                    )
                ),
                "paused run must not enter local high-res competitive curve: {:?}",
                proj.err()
            );
            assert!(!highlights.contains_key(&row.id), "paused run excluded from sector_best");
            assert!(!score_groups.contains_key(&row.id), "paused run excluded from score_groups");

            // Headless render official_detail::render_metrics & header bar for paused run
            let perf_ok = Ok(decoded.clone());
            let mut curve_state = crate::gui::official_detail::PerfCurveUiState::default();
            let mut focused = None;
            let mut header_open = false;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 800.))),
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::history_panels::render_session_header_bar(
                        ui,
                        UiLang::Zh,
                        &mut header_open,
                        super::history_panels::SessionHeaderView {
                            report: &report,
                            agg_opt: None,
                            run_highlights: highlights.get(&row.id),
                            selected_window_sec: 0,
                            paired_paused: row.evidence.had_pause,
                        },
                    );
                    crate::gui::official_detail::render_metrics(
                        ui,
                        UiLang::Zh,
                        row,
                        &mut curve_state,
                        crate::gui::official_detail::MetricsContext {
                            perf_result: Some(&perf_ok),
                            highlights: highlights.get(&row.id),
                            review: None,
                            can_replay: true,
                            is_official_only: false,
                            celebration: None,
                            f1_reveal: None,
                            refs: crate::gui::official_detail::References::default(),
                        },
                        &mut focused,
                    );
                });
            });
            let text: String = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(text.contains("本局中途存在暂停"), "expected pause notice, got: {text}");
            assert!(!text.contains("有效 60s / 60s"), "must not emit contradictory valid 60s badge");
            assert!(!text.contains("没有可核验的命中率窗口"), "must not emit misleading missing-window text");
            assert!(!text.contains("有效局长未核实"), "must not emit unverified-duration text");

            // Verify opening delta invariants when first_live_ms > 0
            // (reconcile_verified_opening_delta itself is private and directly unit-tested in replay_recorder.rs)
            if timeline.opening_baseline.first_live_ms > 0
                && timeline.clock.total_fired < decoded.summary.official_shots_fired
            {
                let gap = decoded.summary.official_shots_fired - timeline.clock.total_fired;
                let hit_gap = decoded.summary.official_shots_hit - timeline.clock.total_hit;
                assert_eq!((gap, hit_gap), (1, 1), "expected single early opening shot gap on first_live_ms > 0");
                assert_eq!(timeline.opening_baseline.fired, 0);
                assert_eq!(timeline.opening_baseline.hit, 0);
                assert!(timeline.invalid_spans.contains(&[0, timeline.opening_baseline.first_live_ms]));
                early_live_checked += 1;
            }
            paused_ok += 1;
        } else {
            assert!(!record.summary.has_pause());
            assert!(!decoded.chart_clock.paused);
            assert!(!row.evidence.had_pause);
            assert!(!report.session_meta.integrity_check.incomplete_frames());
            assert_eq!(timeline.clock.total_fired, decoded.summary.official_shots_fired);
            assert_eq!(timeline.clock.total_hit, decoded.summary.official_shots_hit);
            let verified_end_s = decoded.chart_clock.verified_end_s.expect("verified_end_s");
            let dur_diff_ms = (timeline.duration_ms as f64 - verified_end_s * 1000.0).abs();
            if dur_diff_ms <= 120.0 {
                let projection = proj.unwrap_or_else(|e| panic!("full unpaused run must verify P2 local counts: {e:?}"));
                assert!(
                    matches!(
                        projection.source,
                        crate::gui::official_detail::local_counts::CountSeriesSource::LocalHighRes {
                            tier: crate::gui::official_detail::local_counts::CountClockTier::KillAnchored,
                            ..
                        }
                    ),
                    "expected LocalHighRes KillAnchored source"
                );
                unpaused_local_ok += 1;
            } else {
                assert!(
                    matches!(
                        proj,
                        Err(crate::gui::official_detail::local_counts::LocalFallbackReason::DurationUnverifiedOrMismatch { .. })
                    ),
                    "late-attach unpaused run (dur_diff_ms={dur_diff_ms:.1}) must conservatively fall back: {:?}",
                    proj.err()
                );
                unpaused_late_attach += 1;
            }
        }
    }

    assert!(unpaused_local_ok >= 3, "expected >= 3 full unpaused LocalHighRes runs, got {unpaused_local_ok}");
    assert!(unpaused_late_attach >= 1, "expected >= 1 late-attach unpaused run, got {unpaused_late_attach}");
    assert!(paused_ok >= 1, "expected >= 1 paused run, got {paused_ok}");
    println!(
        "real_christmas_sessions_regression_ok unpaused_local_ok={unpaused_local_ok} unpaused_late_attach={unpaused_late_attach} paused={paused_ok} early_live_checked={early_live_checked}"
    );
}

#[test]
fn tray_no_activate_wake_keeps_wave4f_first_time_reveal_suspended() {
    let sessions_dir = std::env::temp_dir().join(format!(
        "kovaaks_wake_reveal_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&sessions_dir);
    fs::create_dir_all(&sessions_dir).unwrap();
    let run_path = b7_write_session(&sessions_dir, "Wake Reveal Test", 90., false);
    let mut harness = B7Harness::new(
        sessions_dir.clone(),
        Vec2::new(1440., 960.),
        1.,
        UiLang::Zh,
        false,
    );
    b7_seed_history(&mut harness.app, &run_path, &run_path);
    harness.app.settings.enable_animations = true;
    harness.app.settings.f1_reveal_trigger = crate::gui::settings::F1RevealTrigger::FirstTime;
    harness.app.history_shell.f1_reveal = Default::default();
    // 先暖机一帧（跳过 egui 首帧布局自动重绘），再模拟托盘无焦点唤醒：minimized=false 但 focused=false
    harness.app.onboarding.open = false;
    harness.app.active_page = PrimaryNavPage::History;
    harness.app.hidden_in_tray = true;
    let mut warmup = egui::RawInput {
        time: Some(0.5),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440., 960.))),
        ..Default::default()
    };
    warmup.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().minimized = Some(true);
    warmup.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().focused = Some(false);
    let _ = harness.ctx.run(warmup, |ctx| {
        harness.app.update_ui(ctx);
    });

    harness
        .app
        .monitor
        .show_window_request
        .store(SHOW_REQ_NO_ACTIVATE, Ordering::Release);
    let mut input = egui::RawInput {
        time: Some(1.0),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440., 960.))),
        ..Default::default()
    };
    let vp = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
    vp.minimized = Some(false);
    vp.focused = Some(false);
    let out = harness.ctx.run(input, |ctx| {
        harness.app.update_ui(ctx);
    });
    let cmds = &out.viewport_output[&egui::ViewportId::ROOT].commands;
    assert!(!harness.app.hidden_in_tray, "唤醒请求应解除 hidden_in_tray");
    assert!(cmds.contains(&egui::ViewportCommand::Visible(true)));
    assert!(cmds.contains(&egui::ViewportCommand::Minimized(false)));
    assert!(!cmds.contains(&egui::ViewportCommand::Focus), "NO_ACTIVATE 唤醒严禁抢占焦点");
    assert!(
        harness.app.history_shell.f1_reveal.clock.settled,
        "失焦无焦点唤醒不得提前启动 FirstTime 首次揭晓动效"
    );
    // 连续运行数个失焦帧待 egui 首次面板布局稳定，稳态必须保持低频重绘（>=500ms）
    let mut last_delay = Duration::ZERO;
    for step in 0..4 {
        let mut bg_steady = egui::RawInput {
            time: Some(1.2 + f64::from(step) * 0.2),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440., 960.))),
            ..Default::default()
        };
        bg_steady.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().minimized = Some(false);
        bg_steady.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().focused = Some(false);
        let out_steady = harness.ctx.run(bg_steady, |ctx| {
            harness.app.update_ui(ctx);
        });
        last_delay = out_steady.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    }
    assert!(
        last_delay >= Duration::from_millis(500),
        "失焦后台唤醒后稳态不得请求 16ms 高频重绘，实际 {last_delay:?}"
    );
    assert!(
        harness.app.history_shell.f1_reveal.clock.settled,
        "失焦稳态仍不得提前启动 FirstTime 首次揭晓动效"
    );

    // 切回前台（focused=true, minimized=false）后才开始从 t=0 完整播放（证明此前未消费 FirstTime）
    harness.app.active_page = PrimaryNavPage::History;
    let mut fg_input = egui::RawInput {
        time: Some(2.0),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1440., 960.))),
        ..Default::default()
    };
    let vp = fg_input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
    vp.minimized = Some(false);
    vp.focused = Some(true);
    let _ = harness.ctx.run(fg_input, |ctx| {
        harness.app.update_ui(ctx);
    });
    assert!(
        !harness.app.history_shell.f1_reveal.clock.settled,
        "切回前台后应从 t=0 正式启动 FirstTime 首次揭晓（证明失焦期间未消费）"
    );
    assert_eq!(harness.app.history_shell.f1_reveal.clock.elapsed, 0.0);
    let _ = fs::remove_dir_all(&sessions_dir);
}

#[test]
fn w5_refresh_reconciles_selection_and_invalidates_history() {
    let tmp = crate::temp_util::StagingTempDir::with_prefix("kt-history-w5-").unwrap();
    let root = tmp.path();
    let sessions = root.join("sessions");
    let nested = sessions.join("day");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir(root.join("stats")).unwrap();
    let settings = AppSettings {
        include_official_history: false,
        onboarding_completed: true,
        kovaaks_game_dir: root.to_string_lossy().into_owned(),
        ..Default::default()
    };
    save_app_settings(root, &settings).unwrap();
    let shared = Arc::new(Mutex::new(AppSharedState {
        data_root: root.to_owned(),
        ..Default::default()
    }));
    let path = b7_write_session(&nested, "Pasu", 81., false);
    let mut app = KovaaksCoachApp::new_with_ctx(&egui::Context::default(), shared, sessions.clone());
    let id = RunId::Telemetry(path.clone());
    let sidecar = path.with_extension("replay.json");
    let check = |app: &KovaaksCoachApp, replay: bool| {
        let row = app.history_shell.index.find(&app.history_rows, &id).unwrap();
        assert_eq!(row.evidence.has_replay_sidecar, replay);
        assert_eq!(row.capabilities.replay_3d.is_ok(), replay);
        assert_eq!(app.history_shell.selected_run_id.as_ref(), Some(&id));
        assert_eq!(app.history_shell.active_scenario_key.as_deref(), Some("pasu"));
        assert!(app.sector_bests.is_empty() && app.score_sectors.is_empty());
    };
    check(&app, false);
    let initial = app.history_rows.as_ptr();
    app.history_shell.selected_run_id = Some(RunId::Official("gone".into()));
    app.history_shell.active_scenario_key = None;
    app.refresh_sessions();
    assert_eq!(app.history_rows.as_ptr(), initial, "热刷新应复用行，仍需修复选中状态");
    check(&app, false);
    let sig = app.sessions_index_signature;
    fs::write(&sidecar, b"{").unwrap();
    app.refresh_sessions();
    assert_eq!(app.sessions_index_signature, sig);
    check(&app, true);
    fs::remove_file(&sidecar).unwrap();
    app.refresh_sessions();
    check(&app, false);
    fs::write(&sidecar, b"{}").unwrap();
    app.rebuild_history_rows();
    check(&app, true);
    fs::remove_file(&sidecar).unwrap();
    app.rebuild_history_rows();
    check(&app, false);

    app.telemetry_only_snapshot = Some((false, today_days_local() - 1));
    let before_midnight = app.history_rows.as_ptr();
    app.refresh_sessions();
    assert_ne!(app.history_rows.as_ptr(), before_midnight);
    assert_eq!(app.telemetry_only_snapshot, Some((false, today_days_local())));
    b7_write_session(&nested, "Pasu", 82., false);
    app.refresh_sessions();
    check(&app, false);
    assert_eq!(app.history_rows[0].accuracy_pct, Some(82.));
    assert_eq!(app.current_report.as_ref().unwrap().overall_summary.accuracy_pct, 82.);
    let second = b7_write_session(&sessions, "Another", 72., false);
    app.refresh_sessions();
    assert_eq!(app.history_rows.len(), 2);
    check(&app, false);
    app.sessions.reverse();
    app.rebuild_history_rows();
    for row in &app.history_rows {
        assert_eq!(row.id, RunId::Telemetry(app.sessions[row.telemetry_index.unwrap()].path.clone()));
    }

    app.settings.include_official_history = true;
    app.official_history.records.push(crate::gui::official_history::OfficialRunRecord {
        verified_sectors: 0, score_trace: None,
        stem: "off".into(), stem_tag20: "tag".into(),
        scenario_name: "Unique".into(), scenario_key: "unique".into(),
        epoch_ms: 1_765_400_000_000,
        summary: crate::types::OfficialPerfSummary { official_score: 19., ..Default::default() },
        perf_path: None, csv_path: Some(root.join("test.csv")),
    });
    app.rebuild_history_rows();
    assert!(app.telemetry_only_snapshot.is_none());
    assert_eq!(app.overview_state.official_activity.as_ref().unwrap().best_score, 19.);
    app.official_history.records[0].summary.official_score = 23.;
    app.refresh_sessions();
    assert_eq!(app.overview_state.official_activity.as_ref().unwrap().best_score, 23.);
    app.settings.include_official_history = false;
    app.refresh_sessions();
    assert!(app.overview_state.official_activity.is_none());
    assert_eq!(app.history_rows.len(), 2);
    fs::remove_file(&path).unwrap();
    app.refresh_sessions();
    assert_eq!(app.selected_session_path.as_ref(), Some(&second));
    fs::write(&second, b"{").unwrap();
    app.refresh_sessions();
    assert!(app.history_rows.is_empty());
    assert!(app.history_shell.selected_run_id.is_none());
    assert!(app.current_report.is_none());
}

#[test]
fn refresh_cache_filters_only_reserved_names_and_keeps_legacy_fallback() {
    let temp = crate::temp_util::StagingTempDir::with_prefix("kt-scan-").unwrap();
    let root = temp.path();
    let sessions = root.join("sessions");
    let day = sessions.join("2026-12-26");
    let deeper = day.join("nested");
    let fallback = root.join("legacy");
    let coach = root.join("AI Coach");
    for dir in [&deeper, &fallback, &coach] {
        fs::create_dir_all(dir).unwrap();
    }
    let legacy = br#"{"session_meta":{"scenario_name":"Old","timestamp_utc":"1795372990000",
        "integrity_check":{"official_score":5}},
        "overall_summary":{"accuracy_pct":42,"kills_total":2,"avg_ttk_ms":500}}"#;
    // 即使内容能被解析成报告，也只有两类保留名及超深目录应被排除。
    for path in [
        sessions.join("MaNiFeSt.JsOn"), sessions.join("foo.REPLAY.JSON"),
        day.join("manifest.json"), day.join("abc.replay.json"),
        deeper.join("hidden.json"), coach.join("export.json"), fallback.join("old.json"),
    ] {
        fs::write(path, legacy).unwrap();
    }
    let mut cache = SessionScanCache::default();
    let mut rows = Vec::new();
    fs::write(fallback.join("old.replay.json"), b"{}").unwrap();
    let mut replays = cache.refresh(&sessions, root, &mut rows);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].path, fallback.join("old.json"));
    assert!(replays.has_companion(&rows[0].path));
    for path in [sessions.join("replay.JSON"), day.join("old.replay.copy.json")] {
        fs::write(path, legacy).unwrap();
    }
    let mut cold = Vec::new();
    crate::gui::data::scan_sessions_recursive_one_level(&sessions, &mut cold);
    cache.refresh(&sessions, root, &mut rows);
    assert_eq!(cold.len(), 2);
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert!(cold.iter().any(|c| c.path == row.path));
        assert_eq!(row.epoch_ms, 1_795_372_990_000);
        assert_eq!(row.official_score, 5.);
    }
}

#[test]
fn refresh_cache_reuses_stable_reports_and_invalidates_replacements() {
    let temp = crate::temp_util::StagingTempDir::with_prefix("kt-cache-").unwrap();
    let dir = temp.path();
    let path = b7_write_session(dir, "场景", 81., false);
    let mut cache = SessionScanCache::default();
    let mut rows = Vec::new();
    let set_time = |p: &Path, t| {
        fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
    };
    let old = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    set_time(&path, old);
    std::thread::sleep(Duration::from_millis(40)); // 让 ChangeTime 越过 32ms 写入保护窗
    cache.refresh(dir, dir, &mut rows);
    let signature = cache.signature(&rows);
    rows[0].max_on_target_streak_ms = 99.; // 回放懒回填不能污染原始摘要
    let replay = path.with_extension("replay.json");
    fs::write(&replay, b"{}").unwrap();
    let mut present = cache.refresh(dir, dir, &mut rows);
    assert_eq!(cache.hits, 1);
    assert!(present.has_companion(&rows[0].path));
    assert_eq!(cache.signature(&rows), signature);
    assert_eq!(rows[0].max_on_target_streak_ms, 0.);
    fs::remove_file(replay).unwrap();
    let mut absent = cache.refresh(dir, dir, &mut rows);
    assert_eq!(cache.hits, 1);
    assert!(!absent.has_companion(&rows[0].path));
    assert_eq!(cache.signature(&rows), signature);

    let size = fs::metadata(&path).unwrap().len();
    std::thread::sleep(Duration::from_millis(40)); // 跨过系统时钟 tick 后强制恢复旧 mtime
    b7_write_session(dir, "场景", 82., false);
    set_time(&path, old);
    assert_eq!(fs::metadata(&path).unwrap().len(), size);
    cache.refresh(dir, dir, &mut rows);
    assert_eq!(rows[0].accuracy_pct, 82.);
    assert_ne!(cache.signature(&rows), signature);

    fs::remove_file(&path).unwrap();
    b7_write_session(dir, "场景", 83., false);
    set_time(&path, old);
    cache.refresh(dir, dir, &mut rows);
    assert_eq!(rows[0].accuracy_pct, 83.);
    let renamed = dir.join("moved.json");
    fs::rename(&path, &renamed).unwrap();
    cache.refresh(dir, dir, &mut rows);
    assert_eq!(rows[0].path, renamed);
    assert_eq!(rows[0].file_name, "moved.json");
    let valid = fs::read(&renamed).unwrap();
    fs::write(&renamed, b"{").unwrap();
    cache.refresh(dir, dir, &mut rows);
    assert!(rows.is_empty());
    fs::write(&renamed, valid).unwrap();
    set_time(&renamed, old);
    cache.refresh(dir, dir, &mut rows);
    assert_eq!(rows[0].accuracy_pct, 83.);
    assert_eq!(cache.hits, 0);
    fs::remove_file(&renamed).unwrap();
    cache.refresh(dir, dir, &mut rows);
    assert!(rows.is_empty());
}

#[test]
fn refresh_cache_recent_same_size_overwrite_and_directory_switch() {
    let a = crate::temp_util::StagingTempDir::with_prefix("kt-first-").unwrap();
    let b = crate::temp_util::StagingTempDir::with_prefix("kt-other-").unwrap();
    let mut cache = SessionScanCache::default();
    let mut rows = Vec::new();
    let stamp = UNIX_EPOCH + Duration::from_secs(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs());
    for (dir, accuracy) in [(a.path(), 80.), (a.path(), 81.), (b.path(), 82.), (a.path(), 81.)] {
        let path = b7_write_session(dir, "same", accuracy, false);
        fs::File::options().write(true).open(&path).unwrap().set_modified(stamp).unwrap();
        cache.refresh(dir, dir, &mut rows);
        assert_eq!(cache.hits, 0);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].path, path);
        assert_eq!(rows[0].accuracy_pct, accuracy);
    }
}

#[test]
fn same_path_overwrite_invalidates_session_diagnosis_cache_and_reloads_report() {
    let sessions_dir = std::env::temp_dir().join(format!(
        "kovaaks_diag_overwrite_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&sessions_dir);
    fs::create_dir_all(&sessions_dir).unwrap();

    let make_report = |early_pct: f32| {
        let mut r = AiCoachSessionReport {
            schema_version: "1.0.0".to_string(),
            ..Default::default()
        };
        r.session_meta.scenario_name = "1wall 6targets small".to_string();
        r.session_meta.scenario_hash = "same_hash_08".to_string();
        r.session_meta.timestamp_utc = "2026-12-25T12:00:00Z".to_string();
        r.session_meta.duration_sec = 60.0;
        r.session_meta.fov_horizontal = 103.0;
        r.session_meta.sensitivity = Some(crate::types::SensitivityMeta {
            dpi: 800,
            cm_per_360: 35.0,
            ..Default::default()
        });
        r.session_meta.integrity_check.perf_file_matched = true;
        r.session_meta.integrity_check.official_shots_fired = 40;
        r.session_meta.integrity_check.telemetry_shots_fired = 40;
        r.session_meta.integrity_check.official_shots_hit = 20;
        r.session_meta.integrity_check.telemetry_shots_hit = 20;
        r.session_meta.integrity_check.official_score = 800.0;
        r.accuracy_heatmap.coordinate_system =
            "view_aligned_target_plane_normalized_uv".to_string();
        r.shot_events = (0..40u32)
            .map(|i| {
                let is_hit = i % 2 == 0;
                ShotEventRecord {
                    shot_id: i + 1,
                    t_ms: 1000.0 + i as f64 * 1400.0,
                    is_hit,
                    flick_angle_deg: 10.0,
                    direction_sector: "E".to_string(),
                    path_eff: 0.9,
                    miss_timing_kind: if !is_hit && early_pct >= 50.0 {
                        if i < 24 {
                            "EARLY_CLICK"
                        } else {
                            "TRAJECTORY_MISS"
                        }
                    } else if !is_hit {
                        "TRAJECTORY_MISS"
                    } else {
                        ""
                    }
                    .to_string(),
                    ..Default::default()
                }
            })
            .collect();
        if early_pct >= 50.0 {
            r.flick_kinetics.miss_timing_breakdown = crate::types::MissTimingBreakdown {
                total_misses_analyzed: 20,
                early_click_pct: early_pct,
                trajectory_miss_pct: 100.0 - early_pct,
                avg_early_lead_ms: 25.0,
                ..Default::default()
            };
        }
        r
    };

    let cur_path = sessions_dir.join("current.json");
    fs::write(&cur_path, serde_json::to_vec(&make_report(0.0)).unwrap()).unwrap();

    let ctx = egui::Context::default();
    let shared = Arc::new(Mutex::new(AppSharedState::default()));
    let mut app = KovaaksCoachApp::new_with_ctx(&ctx, shared, sessions_dir.clone());
    app.official_history.clear();
    app.settings.include_official_history = false;
    assert_eq!(app.selected_session_path.as_deref(), Some(cur_path.as_path()));
    assert!(app.sessions_index_gen > 0);

    let gen1 = app.sessions_index_gen;
    let rep1 = app.current_report.as_ref().unwrap().clone();
    let d1 = app
        .session_diagnosis
        .get_or_compute(&rep1, Some(&cur_path), &app.sessions, None, gen1)
        .expect("no prior runs -> completes immediately");
    assert!(
        !d1.primary_findings
            .iter()
            .any(|f| f.code == crate::diagnosis::DiagnosisCode::EarlyClickDominance)
    );

    // Refresh with NO file change -> generation unchanged and cache still warm.
    app.refresh_sessions();
    assert_eq!(app.sessions_index_gen, gen1);
    let rep1_again = app.current_report.as_ref().unwrap().clone();
    assert!(app
        .session_diagnosis
        .get_or_compute(&rep1_again, Some(&cur_path), &app.sessions, None, app.sessions_index_gen)
        .is_some());

    // Overwrite the SAME path in-place (same timestamp_utc & scenario_hash, new shot evidence).
    fs::write(&cur_path, serde_json::to_vec(&make_report(60.0)).unwrap()).unwrap();
    app.refresh_sessions();
    assert_eq!(app.selected_session_path.as_deref(), Some(cur_path.as_path()));
    assert_ne!(app.sessions_index_gen, gen1);

    let rep2 = app.current_report.as_ref().unwrap().clone();
    assert_eq!(rep2.flick_kinetics.miss_timing_breakdown.early_click_pct, 60.0);
    let d2 = app
        .session_diagnosis
        .get_or_compute(&rep2, Some(&cur_path), &app.sessions, None, app.sessions_index_gen)
        .expect("no prior runs -> completes immediately");
    assert!(
        d2.primary_findings
            .iter()
            .any(|f| f.code == crate::diagnosis::DiagnosisCode::EarlyClickDominance),
        "after same-path overwrite + refresh, diagnosis must reflect new evidence"
    );

    let _ = fs::remove_dir_all(&sessions_dir);
}
