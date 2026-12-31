use super::ledger::{pending_export_keys, store_pending_export_keys, write_manifest, write_preserved_coach_state};
use std::collections::{BTreeMap, BTreeSet};
use crate::collector::sce_map_loader::is_valid_scenario_name;
use crate::gui::storage_panel::{check_storage_dir, is_storage_link, publish_new_export};
use super::{
    ai_coach_dir_for_save_dir, build_objective_row, build_tiered_objective_json_value,
    canonical_session_key, coach_state_for_write, format_compact_shot_events_block,
    format_replay_digest_for_ai, format_web_ai_csv, format_web_ai_markdown_or_txt, fs,
    is_backfill_coordinate_system, load_replay_sequence_for_session, lock_coach_ledger,
    now_iso8601_utc, scaffold_ai_coach_workspace, tr, web_ai_coach_prompt_text,
    web_ai_exports_dir_for_save_dir, AiCoachSessionReport, AiReplayDetailTier, CoachStateFile,
    ExportBatchResult, ExportedRecord, KpiMetricMode, Path,
    SessionReplayData, SessionSummaryEntry, UiLang, Value, WebAiExportFormat, WebAiExportResult,
};

pub(super) fn export_day(entry: &SessionSummaryEntry) -> &str {
    if entry.date_day.is_empty() {
        "misc"
    } else {
        &entry.date_day
    }
}

pub(super) fn valid_session_name(name: &str) -> bool {
    if !is_valid_scenario_name(name) {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    !name.starts_with(char::is_whitespace)
        && lower.ends_with(".json")
        && lower != ".json"
        && lower != "manifest.json"
        && !lower.ends_with(".replay.json")
        && name.encode_utf16().count() <= 255 - ".replay".len()
}

// Session names are identities. Replacing unsafe characters could overwrite an unrelated run.
// Validate the complete batch before journaling, invalidating copies or deleting any source.
pub(super) fn validate_batch(
    save_dir: &Path,
    entries: &[&SessionSummaryEntry],
    local: bool,
) -> Result<(), String> {
    check_storage_dir(save_dir)?;
    let coach = ai_coach_dir_for_save_dir(save_dir);
    check_storage_dir(&coach)?;
    let root = save_dir.join("sessions");
    check_storage_dir(&root)?;
    let exports = coach.join("exported_sessions");
    if local {
        check_storage_dir(&exports)?;
    }
    let mut paths = BTreeMap::new();
    for entry in entries {
        let name = &entry.file_name;
        let day = export_day(entry);
        let parent = entry.path.parent().ok_or("对局文件路径无效")?;
        // Legacy reports may sit directly in the save directory. Storage deletion
        // independently requires a recognized file under sessions/.
        let valid_parent = parent == save_dir
            || parent == root
            || (parent.parent() == Some(root.as_path()) && parent.file_name().is_some());
        if !valid_parent
            || !valid_session_name(name)
            || entry.path.file_name().and_then(|s| s.to_str()) != Some(name)
            || (!entry.date_day.is_empty() && !super::progress::is_day_key(day))
        {
            return Err("对局文件名、日期或源目录无效，已停止操作".into());
        }
        check_storage_dir(parent)?;
        if local {
            check_storage_dir(&exports.join(day))?;
        }
        if let Some(previous) = paths.insert((day, name.to_lowercase()), &entry.path) {
            if previous != &entry.path {
                return Err("同一导出路径对应多份对局，已停止操作".into());
            }
        }
    }
    Ok(())
}

fn regular_source(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !is_storage_link(&m))
}

/// 旧报告可按同名查找，但路径匹配不代表文件属于本局。摘要、预估、L3 共用同一校验。
pub(super) fn load_companion_replay(
    session_path: &Path,
    report: &AiCoachSessionReport,
) -> Option<(SessionReplayData, usize)> {
    let path = match report.replay_file.as_deref() {
        Some(name)
            if name.ends_with(".replay.json")
                && !name.contains("..")
                && is_valid_scenario_name(name) =>
        {
            session_path.parent()?.join(name)
        }
        Some(_) => return None,
        None => session_path.with_extension("replay.json"),
    };
    if !regular_source(&path) {
        return None;
    }
    let raw = fs::read(path).ok()?;
    let data: SessionReplayData = serde_json::from_slice(&raw).ok()?;
    let meta = &report.session_meta;
    // 录制器用主报告同一时间戳生成起点，即使 ISO 文本只有秒精度，也不加容差。
    let start = crate::gui::data::parse_timestamp_utc_to_epoch_ms(&meta.timestamp_utc)?;
    if data.replay_version != crate::types::REPLAY_SCHEMA_VERSION
        || meta.scenario_name.trim().is_empty()
        || data.scenario_name != meta.scenario_name
        || u64::try_from(data.session_start_utc_ms).ok()? != start
        || data.frames.len() < 2
        || data.duration_ms == 0
        // 与 MCP 的摘要预算对齐，允许旧侧车尾部有一个 2 秒窗口的偏差。
        || data.duration_ms > 3_600_000
        || u64::from(data.duration_ms)
            > data.frames.iter().map(|f| u64::from(f.dt_ms())).sum::<u64>() + 2_000
    {
        return None;
    }
    Some((data, raw.len()))
}

/// 清理被当前导出规则拒绝的旧导出文件与侧车，并从 manifest/导出账本中移除失效条目
pub(super) fn invalidate_rejected_exported_session(
    dst_path: &Path,
    key: &str,
    state: &mut CoachStateFile,
) -> Result<(), String> {
    remove_copy(dst_path)?;
    remove_copy(&dst_path.with_extension("replay.json"))?;
    state.exported.remove(key);
    Ok(())
}

/// A locked stale copy must not be acknowledged as removed in both indexes.
fn remove_copy(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("清理导出副本失败 ({}): {e}", path.display())),
    }
}

/// 只写入刚用于摘要的已知回放字段，不再二次打开源路径或转发额外字段。
fn write_replay_atomic(data: &SessionReplayData, dest: &Path) -> std::io::Result<()> {
    crate::temp_util::write_bytes_atomic(dest, &serde_json::to_vec(data)?)
}

/// 将指定对局 JSON 按选定档位（`AiReplayDetailTier`）瘦身导出至 `<save_dir>/ai coach/exported_sessions/`，
/// 并更新 `state/coach_state.json` 与 `exported_sessions/manifest.json`（完整保留既有的 `analyzed` 标记）。
///
/// - **源目录隔离**：只读 `output/sessions/` 原文件，绝不改动原始存档或原始 `.replay.json`；
/// - **Token 省流与侧车策略**：
///   - `Tier1Summary` (`L1`)：剥离 `shot_events` 与 `tracking_density_grid`，不复制 `.replay.json`（并清理旧残余）；
///   - `Tier2KeyReplay` (`L2`)：将 `shot_events` 转为紧凑 CSV 并预嵌入 `replay_ai_digest`（2s 节奏 + 空枪前 350ms 微回放），不复制数百 KB 原始 `.replay.json`；
///   - `Tier3FullTrajectory` (`L3`)：嵌入含全程 10Hz 连续轨迹的 `replay_ai_digest`，并同步复制 125Hz `.replay.json` 侧车供精细切片。
pub fn export_sessions_to_ai_coach_with_tier(
    save_dir: &Path,
    entries: &[&SessionSummaryEntry],
    tier: AiReplayDetailTier,
    lang: UiLang,
) -> Result<ExportBatchResult, String> {
    validate_batch(save_dir, entries, true)?;
    let ai_coach_dir = ai_coach_dir_for_save_dir(save_dir);
    let _ledger_lock = lock_coach_ledger(&ai_coach_dir)?;
    for dir in [
        "memory",
        "template_backups",
        "data",
        "data/runs",
        "research",
        "research/findings",
        "research/hypotheses",
        "research/scripts",
        "research/archive",
    ] {
        check_storage_dir(&ai_coach_dir.join(dir))?;
    }
    scaffold_ai_coach_workspace(save_dir)?;
    let exported_root = ai_coach_dir.join("exported_sessions");

    let mut state = coach_state_for_write(&ai_coach_dir)?;
    // 先保存本批意图再发布副本：即便进程在两份索引之间退出，也能从队列重选。
    let mut pending = pending_export_keys(&ai_coach_dir)?;
    let mut completed: BTreeSet<_> = entries
        .iter()
        .filter(|e| regular_source(&e.path))
        .map(|e| canonical_session_key(e))
        .collect();
    if !completed.is_subset(&pending) {
        pending.extend(completed.iter().cloned());
        store_pending_export_keys(&ai_coach_dir, &pending)?;
    }
    let now_iso = now_iso8601_utc();
    let tier_tag = tier.short_tag();

    let mut exported_count = 0usize;
    let mut skipped_count = 0usize;
    let mut incomplete_or_corrupt_skipped = 0usize;
    let mut state_dirty = false;
    let mut replay_errors = Vec::new();

    let mut seen = BTreeSet::new();
    for entry in entries {
        let key = canonical_session_key(entry);
        if !seen.insert(key.clone()) {
            skipped_count += 1;
            continue;
        }
        if !completed.contains(&key) || !regular_source(&entry.path) {
            completed.remove(&key);
            skipped_count += 1;
            continue;
        }
        let sub_folder = export_day(entry);
        let dst_dir = exported_root.join(sub_folder);
        fs::create_dir_all(&dst_dir)
            .map_err(|e| format!("创建导出日期目录失败 ({}): {}", dst_dir.display(), e))?;
        let dst_path = dst_dir.join(&entry.file_name);

        let raw_str = match fs::read_to_string(&entry.path) {
            Ok(s) => s,
            Err(e) if e.kind() != std::io::ErrorKind::InvalidData => {
                // Transient sharing or permission errors do not prove corruption.
                completed.remove(&key);
                skipped_count += 1;
                continue;
            }
            Err(_) => {
                invalidate_rejected_exported_session(&dst_path, &key, &mut state)?;
                state_dirty = true;
                incomplete_or_corrupt_skipped += 1;
                skipped_count += 1;
                continue;
            }
        };
        let Some(parsed_report) = serde_json::from_str::<AiCoachSessionReport>(&raw_str).ok() else {
            invalidate_rejected_exported_session(&dst_path, &key, &mut state)?;
            state_dirty = true;
            skipped_count += 1;
            incomplete_or_corrupt_skipped += 1;
            continue;
        };
        if parsed_report.session_meta.integrity_check.analysis_unavailable_with_backfill(
            is_backfill_coordinate_system(&parsed_report.accuracy_heatmap.coordinate_system),
        ) {
            invalidate_rejected_exported_session(&dst_path, &key, &mut state)?;
            state_dirty = true;
            skipped_count += 1;
            incomplete_or_corrupt_skipped += 1;
            continue;
        }
        let replay_loaded = if tier != AiReplayDetailTier::Tier1Summary {
            load_replay_sequence_for_session(&entry.path, &parsed_report)
        } else {
            None
        };
        let mut tiered_val = build_tiered_objective_json_value(
            &raw_str,
            parsed_report,
            replay_loaded.as_ref(),
            tier,
            lang,
        )?;
        // 先交付 L3 侧车，失败时跳过本局，继续提交本批其他局及其账本。
        let mut replay_rel_path = None;
        if let (AiReplayDetailTier::Tier3FullTrajectory, Some((data, _))) = (tier, &replay_loaded) {
            let dest = dst_path.with_extension("replay.json");
            if let Err(err) = write_replay_atomic(data, &dest) {
                completed.remove(&key);
                replay_errors.push(format!("{} ({err})", entry.file_name));
                continue;
            }
            let name = dest.file_name().ok_or("无效的回放文件名")?.to_string_lossy();
            tiered_val["replay_file"] = Value::String(name.to_string());
            tiered_val["replay_digest_status"] = Value::from("embedded_with_sidecar");
            replay_rel_path = Some(format!("exported_sessions/{sub_folder}/{name}"));
        }
        let tiered_json = serde_json::to_string_pretty(&tiered_val)
            .map_err(|e| format!("序列化按档位瘦身 JSON 失败 ({}): {}", entry.file_name, e))?;
        crate::temp_util::write_bytes_atomic(&dst_path, tiered_json.as_bytes()).map_err(|e| {
            format!(
                "写入对局文件失败 ({} -> {}): {}",
                entry.path.display(),
                dst_path.display(),
                e
            )
        })?;

        if replay_rel_path.is_none() {
            remove_copy(&dst_path.with_extension("replay.json"))?;
        }

        let rel_path = format!("exported_sessions/{}/{}", sub_folder, entry.file_name);
        state.exported.insert(
            key,
            ExportedRecord {
                scenario_name: entry.scenario_name.clone(),
                date_day: entry.date_day.clone(),
                exported_at: now_iso.clone(),
                exported_rel_path: rel_path,
                replay_rel_path,
                replay_tier: Some(tier_tag.to_string()),
                source_path: entry.path.to_string_lossy().into_owned(),
            },
        );
        exported_count += 1;
    }

    let none_exported = exported_count == 0 && !entries.is_empty() && replay_errors.is_empty();
    if !none_exported || state_dirty {
        state.schema_version = 1;
        state.updated_at = now_iso;
        write_preserved_coach_state(&ai_coach_dir, &state)?;
        write_manifest(&exported_root, &state, Some(tier_tag))?;
        if !completed.is_empty() {
            // 仅提交本次成功处理的键；其他批次曾中断的同名/同日记录不被顺带确认。
            pending.retain(|key| !completed.contains(key));
            store_pending_export_keys(&ai_coach_dir, &pending)?;
        }
    }
    if none_exported {
        return Err(if incomplete_or_corrupt_skipped > 0 {
            tr(
                lang,
                "所选对局均存在逐帧数据不完整或文件损坏，已自动拦截以避免 AI 误判。请勾选完整的对局再导出。",
                "All selected sessions have incomplete frame data or corrupted JSON and were skipped to prevent AI misdiagnosis.",
            )
            .to_string()
        } else {
            tr(
                lang,
                "未能读取到有效的对局 JSON 文件（文件可能已被移动或删除）。",
                "No valid session JSON files could be read from disk.",
            )
            .to_string()
        });
    }

    if !replay_errors.is_empty() {
        let msg = tr(lang, "L3 回放复制失败，请重试。已成功导出的局数", "L3 replay copy failed. Retry the affected sessions. Successful exports");
        return Err(format!("{msg}: {exported_count}. {}", replay_errors.join(", ")));
    }
    Ok(ExportBatchResult {
        exported_count,
        skipped_count,
        target_dir: exported_root,
    })
}

/// 默认二档（`Tier2KeyReplay`）兼容入口：供旧测试与便捷调用方复用。
#[allow(dead_code, reason = "旧默认二档导出的兼容入口；回归直接验证真实导出文件")]
pub fn export_sessions_to_ai_coach(
    save_dir: &Path,
    entries: &[&SessionSummaryEntry],
) -> Result<ExportBatchResult, String> {
    export_sessions_to_ai_coach_with_tier(
        save_dir,
        entries,
        AiReplayDetailTier::Tier2KeyReplay,
        UiLang::Zh,
    )
}

/// 将所选对局按自选格式导出至 `<save_dir>/AI Coach/web_exports/`，供用户直接上传给网页端 AI 对话。
///
/// 严格保证仅导出客观遥测数据与系统提示词，绝不包含应用内主观评分、等级或手部紧张度评分，
/// 且不修改本地 Agent 使用的 `state/coach_state.json`。
///
/// 说明：这是「默认二档（关键回放）」的便捷入口；当前 GUI 统一走
/// [`export_sessions_for_web_ai_with_tier`] 传入用户选择的档位，本函数保留给测试与后续调用方复用。
#[allow(dead_code, reason = "旧默认二档网页导出入口；回归覆盖所有导出格式")]
pub fn export_sessions_for_web_ai(
    save_dir: &Path,
    entries: &[&SessionSummaryEntry],
    format: WebAiExportFormat,
    lang: UiLang,
) -> Result<WebAiExportResult, String> {
    export_sessions_for_web_ai_with_tier(
        save_dir,
        entries,
        format,
        AiReplayDetailTier::Tier2KeyReplay,
        lang,
    )
}

/// 按指定的回放信息档位（`AiReplayDetailTier`）与文件格式导出对局至 `<save_dir>/AI Coach/web_exports/`
pub fn export_sessions_for_web_ai_with_tier(
    save_dir: &Path,
    entries: &[&SessionSummaryEntry],
    format: WebAiExportFormat,
    tier: AiReplayDetailTier,
    lang: UiLang,
) -> Result<WebAiExportResult, String> {
    if entries.is_empty() {
        return Err(tr(
            lang,
            "请先勾选至少 1 局对局，或确保存在可打包的未导出对局。",
            "Select at least 1 session before exporting for Web AI.",
        )
        .to_string());
    }

    validate_batch(save_dir, entries, false)?;
    let output_dir = web_ai_exports_dir_for_save_dir(save_dir);

    let now_iso = now_iso8601_utc();
    let stamp: String = now_iso
        .chars()
        .filter(|c| c.is_ascii_digit())
        .take(14)
        .collect();
    let stamp_tag = if stamp.len() >= 14 {
        format!("{}_{}", &stamp[0..8], &stamp[8..14])
    } else {
        "session".to_string()
    };

    let mut rows = Vec::with_capacity(entries.len());
    let mut extra_sections = Vec::with_capacity(entries.len());
    let mut json_bundles: Vec<Value> = Vec::with_capacity(entries.len());
    let mut skipped_count = 0usize;
    let mut incomplete_or_corrupt_skipped = 0usize;

    let mut seen = BTreeSet::new();
    for entry in entries {
        if !seen.insert(canonical_session_key(entry)) || !regular_source(&entry.path) {
            skipped_count += 1;
            continue;
        }
        let raw_str = match fs::read_to_string(&entry.path) {
            Ok(s) => s,
            Err(_) => {
                skipped_count += 1;
                continue;
            }
        };
        let Some(parsed_report) = serde_json::from_str::<AiCoachSessionReport>(&raw_str).ok() else {
            skipped_count += 1;
            incomplete_or_corrupt_skipped += 1;
            continue;
        };
        if parsed_report.session_meta.integrity_check.analysis_unavailable_with_backfill(
            is_backfill_coordinate_system(&parsed_report.accuracy_heatmap.coordinate_system),
        ) {
            skipped_count += 1;
            incomplete_or_corrupt_skipped += 1;
            continue;
        }
        let row = build_objective_row(rows.len(), entry, Some(&parsed_report), lang);
        let mode = row.mode;
        rows.push(row);

        // CSV 只导出统计，JSON 在下方单独构建摘要，避免重复解码和投影。
        if format == WebAiExportFormat::CsvSummary {
            continue;
        }
        let replay_loaded = if tier != AiReplayDetailTier::Tier1Summary {
            load_replay_sequence_for_session(&entry.path, &parsed_report)
        } else {
            None
        };

        // 构建二档/三档的高信息密度紧凑逐发表 + 预投影回放切片
        let mut extra_text = String::new();
        if tier != AiReplayDetailTier::Tier1Summary && format != WebAiExportFormat::CombinedJson {
            if mode == KpiMetricMode::Click {
                extra_text.push_str(&format_compact_shot_events_block(&parsed_report, lang));
            }
            if let Some((_, ref seq)) = replay_loaded {
                extra_text.push_str(&format_replay_digest_for_ai(
                    seq,
                    Some(&parsed_report),
                    tier,
                    lang,
                ));
            }
        }
        extra_sections.push(extra_text);

        if format == WebAiExportFormat::CombinedJson {
            let val = build_tiered_objective_json_value(
                &raw_str,
                parsed_report,
                replay_loaded.as_ref(),
                tier,
                lang,
            )?;
            json_bundles.push(val);
        }
    }

    if rows.is_empty() {
        return Err(if incomplete_or_corrupt_skipped > 0 {
            tr(
                lang,
                "所选对局均存在逐帧数据不完整或文件损坏，已自动拦截以避免 AI 误判。请勾选完整的 3D 对局再导出。",
                "All selected sessions have incomplete frame data or corrupted JSON and were skipped to prevent AI misdiagnosis.",
            )
            .to_string()
        } else {
            tr(
                lang,
                "未能读取到有效的对局 JSON 文件（文件可能已被移动或删除）。",
                "No valid session JSON files could be read from disk.",
            )
            .to_string()
        });
    }

    let exported_count = rows.len();
    let ext = format.extension();
    let tier_tag = tier.short_tag();
    let stem = format!("kovaaks_web_ai_{tier_tag}_{stamp_tag}_{exported_count}runs");

    let payload = match format {
        WebAiExportFormat::MarkdownPrompt => {
            format_web_ai_markdown_or_txt(&rows, &extra_sections, tier, &now_iso, true, lang)
        }
        WebAiExportFormat::TxtSummary => {
            format_web_ai_markdown_or_txt(&rows, &extra_sections, tier, &now_iso, false, lang)
        }
        WebAiExportFormat::CombinedJson => {
            let bundle = serde_json::json!({
                "schema": "kovaaks_web_ai_bundle_v2",
                "objective_only": true,
                "replay_detail_tier": tier_tag,
                "exported_at_utc": now_iso,
                "coach_prompt": web_ai_coach_prompt_text(lang),
                "session_count": exported_count,
                "sessions": json_bundles,
            });
            serde_json::to_string_pretty(&bundle)
                .map_err(|e| format!("序列化网页端 AI JSON 包失败: {}", e))?
        }
        WebAiExportFormat::CsvSummary => format_web_ai_csv(&rows),
    };

    let output_file = publish_new_export(
        &output_dir,
        |i| {
            if i == 0 {
                format!("{stem}.{ext}")
            } else {
                format!("{stem}_{i}.{ext}")
            }
        },
        payload.as_bytes(),
    )?;

    Ok(WebAiExportResult {
        exported_count,
        skipped_count,
        output_file,
    })
}

#[cfg(test)]
#[test]
fn unverified_windows_preserve_history_totals_but_skip_both_coach_exports() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("coach-windows-").unwrap();
    let root = dir.path().join("sessions");
    fs::create_dir_all(&root).unwrap();
    for (name, pauses, unverified) in [
        ("paused.json", Some((1, 0.2)), false),
        ("duration.json", None, true),
        ("normal.json", Some((0, 0.0)), false),
    ] {
        let mut report = AiCoachSessionReport::default();
        report.session_meta.scenario_name = "Pasu".into();
        report.session_meta.timestamp_utc = "2026-01-02T00:00:00Z".into();
        report.session_meta.duration_sec = 60.0;
        report.session_meta.integrity_check = crate::types::IntegrityCheck {
            perf_file_matched: true,
            official_score: 900.0,
            official_shots_fired: 100,
            telemetry_shots_fired: 100,
            official_shots_hit: 90,
            telemetry_shots_hit: 90,
            official_pauses: pauses,
            duration_unverified: unverified,
            ..Default::default()
        };
        report.overall_summary.accuracy_pct = 90.0;
        let mut json = serde_json::to_value(report).unwrap();
        json["session_meta"]["integrity_check"].as_object_mut().unwrap().remove("pause_detected");
        fs::write(root.join(name), json.to_string()).unwrap();
    }
    let mut sessions = Vec::new();
    crate::gui::data::scan_sessions_recursive_one_level(&root, &mut sessions);
    assert_eq!(sessions.len(), 3);
    for entry in &sessions {
        let report: AiCoachSessionReport = serde_json::from_slice(&fs::read(&entry.path).unwrap()).unwrap();
        let ic = &report.session_meta.integrity_check;
        assert!(!ic.incomplete_frames());
        assert_eq!(crate::gui::data::measured_score(ic), Some(900.0));
        assert_eq!(crate::gui::data::evidenced_accuracy(&report), Some(90.0));
        assert!(entry.score_known);
        assert_eq!(entry.had_pause, entry.file_name == "paused.json");
        assert_eq!(entry.is_incomplete, entry.file_name == "duration.json");
        assert_eq!(ic.frame_analysis_unavailable(), entry.file_name != "normal.json");
        assert_eq!(entry.goal_evidence.unwrap().eligible, entry.file_name == "normal.json");
    }
    let entries: Vec<_> = sessions.iter().collect();
    let local = export_sessions_to_ai_coach(dir.path(), &entries).unwrap();
    let web = export_sessions_for_web_ai(dir.path(), &entries, WebAiExportFormat::CombinedJson, UiLang::Zh).unwrap();
    assert_eq!((local.exported_count, local.skipped_count), (1, 2));
    assert_eq!((web.exported_count, web.skipped_count), (1, 2));
    assert!(local.target_dir.join(&entries[0].date_day).join("normal.json").is_file());
}
