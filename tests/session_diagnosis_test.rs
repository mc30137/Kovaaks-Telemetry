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
    reports.sort_by_key(|r| kovaaks_telemetry::gui::data::parse_timestamp_utc_to_epoch_ms(&r.session_meta.timestamp_utc));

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

/// 导出真实 150 局脱敏/本地中文诊断案例集（仅在同时设置 KOVAAKS_REAL_SESSIONS_DIR 与 KOVAAKS_CASEBOOK_OUT 时运行）。
/// 输出目标必须位于公开仓外部，严禁提交真实个人数据。
#[test]
#[ignore]
fn export_real_corpus_chinese_casebook_from_env() {
    let dir = std::env::var("KOVAAKS_REAL_SESSIONS_DIR")
        .expect("请设置 KOVAAKS_REAL_SESSIONS_DIR");
    let out_path = std::env::var("KOVAAKS_CASEBOOK_OUT")
        .expect("请设置 KOVAAKS_CASEBOOK_OUT（须位于公开仓外）");

    let mut files = Vec::new();
    collect_report_files(Path::new(&dir), &mut files);
    let mut reports: Vec<AiCoachSessionReport> = files
        .iter()
        .filter_map(|p| fs::read_to_string(p).ok())
        .filter_map(|raw| serde_json::from_str::<AiCoachSessionReport>(&raw).ok())
        .collect();
    reports.sort_by_key(|r| kovaaks_telemetry::gui::data::parse_timestamp_utc_to_epoch_ms(&r.session_meta.timestamp_utc));

    let mut success_cases = Vec::new();
    let mut borderline_cases = Vec::new();
    let mut abstained_cases = Vec::new();
    let mut peak_cases = Vec::new();

    for i in 0..reports.len() {
        let prior: Vec<&AiCoachSessionReport> = reports[..i].iter().collect();
        let r = &reports[i];
        let d = diagnose_session(&DiagnosisInput {
            report: r,
            history_reports: &prior,
            perf_run: None,
            prior_perf_runs: &[],
        });

        let entry = (i, r.clone(), d);
        if entry.2.gate.status == GateStatus::Abstained {
            if abstained_cases.len() < 4 {
                abstained_cases.push(entry);
            }
        } else if entry.2.gate.status == GateStatus::Trusted && !entry.2.primary_findings.is_empty()
        {
            if success_cases.len() < 5 {
                success_cases.push(entry);
            }
        } else if entry
            .2
            .strengths
            .iter()
            .any(|s| format!("{:?}", s.code) == "PeakPerformanceStretch")
            && peak_cases.len() < 4
        {
            peak_cases.push(entry);
        } else if entry.2.gate.status == GateStatus::LimitedEvidence
            && !entry.2.abstentions.is_empty()
            && borderline_cases.len() < 4
        {
            borderline_cases.push(entry);
        }
    }

    let mut md = String::new();
    md.push_str("# 真实 150 局本局自动诊断中文案例审阅集（本地私有，禁入公开仓）\n\n");
    md.push_str(&format!("- 样本总数：{}\n\n", reports.len()));

    let write_group = |md: &mut String, title: &str, items: &[(usize, AiCoachSessionReport, kovaaks_telemetry::diagnosis::DiagnosisReport)]| {
        md.push_str(&format!("## {title}\n\n"));
        for (idx, r, d) in items {
            let ic = &r.session_meta.integrity_check;
            md.push_str(&format!(
                "### 案例 #{idx}：`{}`（{}，{:.1}s，分 {:.1}，命中率 {:.1}%，门禁 `{:?}`，机制 `{:?}`）\n",
                r.session_meta.scenario_name,
                r.session_meta.timestamp_utc,
                r.session_meta.duration_sec,
                ic.official_score,
                r.overall_summary.accuracy_pct,
                d.gate.status,
                d.mechanism
            ));
            md.push_str(&format!("- **一句话总结**：{}\n", d.summary_line.zh));
            if let Some(hc) = &d.history_comparison {
                md.push_str(&format!(
                    "- **历史基线**：可比局 {}（就绪={}，中位分 {:?}）\n",
                    hc.comparable_runs, hc.baseline_ready, hc.score_median
                ));
            }
            if !d.gate.reasons.is_empty() {
                md.push_str("- **门禁说明**：\n");
                for rs in &d.gate.reasons {
                    md.push_str(&format!("  - {}\n", rs.zh));
                }
            }
            for f in &d.primary_findings {
                md.push_str(&format!(
                    "- **[核心结论 `{:?}` / `{:?}`]** {}\n  - 观测文案：{}\n",
                    f.code, f.epistemic, f.headline.zh, f.observation.zh
                ));
                if let Some(s) = &f.suggestion {
                    md.push_str(&format!(
                        "  - 训练建议：{}（验证：{}）\n",
                        s.drill_action.zh, s.verification_method.zh
                    ));
                }
                for ev in &f.evidence {
                    md.push_str(&format!(
                        "  - 原始证据：`{}` 实测={:.2}{} / 基线={:?} / n={} / 区间={:?} / 枪号={:?}\n",
                        ev.metric_key, ev.observed_value, ev.unit, ev.baseline_value, ev.sample_size, ev.time_range, ev.example_shot_ids
                    ));
                }
            }
            for s in &d.strengths {
                md.push_str(&format!(
                    "- **[真实亮点 `{:?}` / `{:?}`]** {}\n  - 观测文案：{}\n",
                    s.code, s.epistemic, s.headline.zh, s.observation.zh
                ));
                for ev in &s.evidence {
                    md.push_str(&format!(
                        "  - 原始证据：`{}` 实测={:.2}{} / 基线={:?} / n={} / 区间={:?}\n",
                        ev.metric_key, ev.observed_value, ev.unit, ev.baseline_value, ev.sample_size, ev.time_range
                    ));
                }
            }
            if !d.abstentions.is_empty() {
                let topics: Vec<String> = d
                    .abstentions
                    .iter()
                    .map(|a| format!("{}（{}）", a.topic, a.reason.zh))
                    .collect();
                md.push_str(&format!("- **弃权维度**：{}\n", topics.join("；")));
            }
            md.push('\n');
        }
    };

    write_group(&mut md, "一、典型成功案例（Trusted + 有核心结论）", &success_cases);
    write_group(&mut md, "二、高光区间案例（PeakPerformanceStretch 专项审查）", &peak_cases);
    write_group(&mut md, "三、边界案例（LimitedEvidence 旧版缺字段/部分弃权）", &borderline_cases);
    write_group(&mut md, "四、弃权案例（Abstained 完整性/时长/暂停拦截）", &abstained_cases);

    let out = Path::new(&out_path);
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).expect("创建私有案例输出目录失败");
    }
    fs::write(out, md).expect("写入中文案例集失败");
    println!("casebook_written={out_path}");
}
