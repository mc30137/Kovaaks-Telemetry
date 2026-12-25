//! 本局自动诊断引擎集成测试与真实历史语料只读验证套件。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use kovaaks_telemetry::diagnosis::{
    contains_forbidden_causal_claim, diagnose_session, DiagnosisInput, GateStatus,
    MechanismProfile,
};
use kovaaks_telemetry::types::AiCoachSessionReport;

#[test]
fn diagnosis_output_is_deterministic_and_json_serializable() {
    let mut report = AiCoachSessionReport {
        schema_version: "1.0.0".to_string(),
        ..Default::default()
    };
    report.session_meta.scenario_name = "Tile Frenzy".to_string();
    report.session_meta.scenario_hash = "tile_hash".to_string();
    report.session_meta.timestamp_utc = "2026-12-24T12:00:00Z".to_string();
    report.session_meta.duration_sec = 30.0;
    report.session_meta.integrity_check.perf_file_matched = true;
    report.session_meta.integrity_check.official_shots_fired = 60;
    report.session_meta.integrity_check.telemetry_shots_fired = 60;
    report.session_meta.integrity_check.official_shots_hit = 54;
    report.session_meta.integrity_check.telemetry_shots_hit = 54;
    report.session_meta.integrity_check.official_score = 54.0;
    report.accuracy_heatmap.coordinate_system =
        "view_aligned_target_plane_normalized_uv".to_string();
    for i in 0..60u32 {
        report.shot_events.push(kovaaks_telemetry::types::ShotEventRecord {
            shot_id: i + 1,
            t_ms: 400.0 + i as f64 * 480.0,
            is_hit: (i + 1) % 10 != 0,
            flick_angle_deg: 10.0,
            direction_sector: "E".to_string(),
            path_eff: 0.9,
            ..Default::default()
        });
    }

    let input = DiagnosisInput {
        report: &report,
        history_reports: &[],
        perf_run: None,
        prior_perf_runs: &[],
    };
    let d1 = diagnose_session(&input);
    let d2 = diagnose_session(&input);
    assert_eq!(d1, d2);
    assert_eq!(d1.mechanism, MechanismProfile::StaticClick);
    assert!(d1.primary_findings.len() <= 3);

    let json = serde_json::to_string_pretty(&d1).expect("诊断报告必须可序列化为 JSON");
    assert!(json.contains("\"schema_version\": \"1.0.0\""));
    assert_eq!(contains_forbidden_causal_claim(&json), None);
}

fn collect_report_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_report_files(&path, out);
        } else if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name.ends_with(".json") && !name.ends_with(".replay.json") {
                out.push(path);
            }
        }
    }
}

/// 真实历史数据只读验证：设置 `KOVAAKS_REAL_SESSIONS_DIR` 后通过 `-- --ignored --nocapture` 运行。
/// 严禁写入任何源文件，仅输出脱敏聚合统计。
#[test]
#[ignore]
fn validate_real_sessions_corpus_from_env() {
    let dir = std::env::var("KOVAAKS_REAL_SESSIONS_DIR")
        .expect("请设置 KOVAAKS_REAL_SESSIONS_DIR 指向本地 sessions 目录");
    let mut files = Vec::new();
    collect_report_files(Path::new(&dir), &mut files);
    assert!(!files.is_empty(), "未在目录中找到真实会话 JSON");

    let mut reports: Vec<AiCoachSessionReport> = Vec::new();
    let mut parse_errors = 0usize;
    for path in &files {
        let Ok(raw) = fs::read_to_string(path) else {
            parse_errors += 1;
            continue;
        };
        match serde_json::from_str::<AiCoachSessionReport>(&raw) {
            Ok(r) => reports.push(r),
            Err(_) => parse_errors += 1,
        }
    }
    reports.sort_by(|a, b| a.session_meta.timestamp_utc.cmp(&b.session_meta.timestamp_utc));

    let mut gate_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut mech_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut code_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut strength_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut with_primary = 0usize;
    let mut with_strength = 0usize;
    let mut with_baseline = 0usize;
    let mut total_abstentions = 0usize;

    for i in 0..reports.len() {
        // 严格仅使用时间上更早的报告作为历史基线，避免未来信息泄露
        let prior: Vec<&AiCoachSessionReport> = reports[..i].iter().collect();
        let d = diagnose_session(&DiagnosisInput {
            report: &reports[i],
            history_reports: &prior,
            perf_run: None,
            prior_perf_runs: &[],
        });

        *gate_counts.entry(format!("{:?}", d.gate.status)).or_insert(0) += 1;
        *mech_counts.entry(format!("{:?}", d.mechanism)).or_insert(0) += 1;
        total_abstentions += d.abstentions.len();

        // 全局不变量校验
        assert!(d.primary_findings.len() <= 3, "核心结论超过 3 条");
        assert!(d.strengths.len() <= 2, "亮点超过 2 条");
        if reports[i].session_meta.integrity_check.incomplete_frames()
            || reports[i].session_meta.integrity_check.pause_detected
            || reports[i].session_meta.integrity_check.duration_unverified
        {
            assert_eq!(
                d.gate.status,
                GateStatus::Abstained,
                "不完整/暂停/未核验时长局必须严格弃权: {}",
                reports[i].session_meta.scenario_name
            );
        }

        if !d.primary_findings.is_empty() {
            with_primary += 1;
        }
        if !d.strengths.is_empty() {
            with_strength += 1;
        }
        if d.history_comparison
            .as_ref()
            .is_some_and(|h| h.baseline_ready)
        {
            with_baseline += 1;
        }

        assert_eq!(contains_forbidden_causal_claim(&d.summary_line.zh), None);
        assert_eq!(contains_forbidden_causal_claim(&d.summary_line.en), None);
        for f in d
            .primary_findings
            .iter()
            .chain(&d.strengths)
            .chain(&d.secondary_findings)
        {
            assert!(f.priority_score.is_finite(), "发现非有限 priority_score");
            for ev in &f.evidence {
                assert!(ev.observed_value.is_finite(), "发现非有限 observed_value");
                if let Some(bv) = ev.baseline_value {
                    assert!(bv.is_finite(), "发现非有限 baseline_value");
                }
            }
            for txt in [&f.headline.zh, &f.headline.en, &f.observation.zh, &f.observation.en] {
                assert_eq!(
                    contains_forbidden_causal_claim(txt),
                    None,
                    "禁用因果词出现在真实语料输出: {txt}"
                );
            }
        }
        for f in &d.primary_findings {
            *code_counts.entry(format!("{:?}", f.code)).or_insert(0) += 1;
        }
        for s in &d.strengths {
            *strength_counts.entry(format!("{:?}", s.code)).or_insert(0) += 1;
        }
    }

    println!("=== Real Sessions Diagnosis Census (sanitized) ===");
    println!("total_files={} parsed={} parse_errors={}", files.len(), reports.len(), parse_errors);
    println!("gate_counts={gate_counts:?}");
    println!("mech_counts={mech_counts:?}");
    println!("with_primary={with_primary} with_strength={with_strength} with_baseline={with_baseline} total_abstentions={total_abstentions}");
    println!("primary_code_counts={code_counts:?}");
    println!("strength_code_counts={strength_counts:?}");
}
