use super::{
    ai_coach_dir_for_save_dir, build_objective_row, build_tiered_objective_json_value,
    canonical_session_key, coach_state_for_write, format_compact_shot_events_block,
    format_replay_digest_for_ai, format_web_ai_csv, format_web_ai_markdown_or_txt, fs,
    is_backfill_coordinate_system, load_replay_sequence_for_session, lock_coach_ledger,
    normalize_key, now_iso8601_utc, scaffold_ai_coach_workspace, tr, web_ai_coach_prompt_text,
    web_ai_exports_dir_for_save_dir, AiCoachSessionReport, AiReplayDetailTier, CoachStateFile,
    ExportBatchResult, ExportedRecord, KpiMetricMode, ManifestEntry, ManifestFile, Path,
    SessionReplayData, SessionSummaryEntry, UiLang, Value, WebAiExportFormat, WebAiExportResult,
};

/// 旧报告可按同名查找，但路径匹配不代表文件属于本局。摘要、预估、L3 共用同一校验。
pub(super) fn load_companion_replay(
    session_path: &Path,
    report: &AiCoachSessionReport,
) -> Option<(SessionReplayData, usize)> {
    let path = match report.replay_file.as_deref().map(str::trim) {
        Some(name) if name.ends_with(".replay.json") && !name.contains(['/', '\\', ':']) => {
            session_path.parent()?.join(name)
        }
        Some(_) => return None,
        None => session_path.with_extension("replay.json"),
    };
    if !fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let raw = fs::read(path).ok()?;
    let data: SessionReplayData = serde_json::from_slice(&raw).ok()?;
    let meta = &report.session_meta;
    // 录制器用主报告同一时间戳生成起点，即使 ISO 文本只有秒精度，也不加容差。
    let start = crate::gui::data::parse_timestamp_utc_to_epoch_ms(&meta.timestamp_utc)?;
    if data.replay_version != crate::types::REPLAY_SCHEMA_VERSION
        || meta.scenario_name.is_empty()
        || data.scenario_name != meta.scenario_name
        || u64::try_from(data.session_start_utc_ms).ok()? != start
        || data.frames.len() < 2
        || data.duration_ms == 0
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
) {
    if dst_path.is_file() {
        let _ = fs::remove_file(dst_path);
    }
    remove_exported_replay(dst_path);
    state.exported.remove(key);
}

/// 只能清理与导出主报告同名的侧车，旧账本可能引用其他对局。
fn remove_exported_replay(dst_path: &Path) {
    let _ = fs::remove_file(dst_path.with_extension("replay.json"));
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
    let ai_coach_dir = ai_coach_dir_for_save_dir(save_dir);
    let _ledger_lock = lock_coach_ledger(&ai_coach_dir)?;
    scaffold_ai_coach_workspace(save_dir)?;
    let exported_root = ai_coach_dir.join("exported_sessions");

    let mut state = coach_state_for_write(&ai_coach_dir)?;
    let now_iso = now_iso8601_utc();
    let tier_tag = tier.short_tag();

    let mut exported_count = 0usize;
    let mut skipped_count = 0usize;
    let mut incomplete_or_corrupt_skipped = 0usize;
    let mut state_dirty = false;
    let mut replay_errors = Vec::new();

    for entry in entries {
        if !entry.path.is_file() {
            skipped_count += 1;
            continue;
        }
        let sub_folder = if entry.date_day.is_empty() {
            "misc"
        } else {
            entry.date_day.as_str()
        };
        let dst_dir = exported_root.join(sub_folder);
        fs::create_dir_all(&dst_dir)
            .map_err(|e| format!("创建导出日期目录失败 ({}): {}", dst_dir.display(), e))?;
        let dst_path = dst_dir.join(&entry.file_name);

        let key = canonical_session_key(entry);
        let raw_str = match fs::read_to_string(&entry.path) {
            Ok(s) => s,
            Err(_) => {
                invalidate_rejected_exported_session(&dst_path, &key, &mut state);
                state_dirty = true;
                skipped_count += 1;
                continue;
            }
        };
        let Some(parsed_report) = serde_json::from_str::<AiCoachSessionReport>(&raw_str).ok() else {
            invalidate_rejected_exported_session(&dst_path, &key, &mut state);
            state_dirty = true;
            skipped_count += 1;
            incomplete_or_corrupt_skipped += 1;
            continue;
        };
        if parsed_report.session_meta.integrity_check.incomplete_frames()
            && !is_backfill_coordinate_system(&parsed_report.accuracy_heatmap.coordinate_system)
        {
            invalidate_rejected_exported_session(&dst_path, &key, &mut state);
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
            entry,
            &raw_str,
            Some(&parsed_report),
            replay_loaded.as_ref(),
            tier,
            lang,
        );
        // 先交付 L3 侧车，失败时跳过本局，继续提交本批其他局及其账本。
        let mut replay_rel_path = None;
        if let (AiReplayDetailTier::Tier3FullTrajectory, Some((data, _))) = (tier, &replay_loaded) {
            let dest = dst_path.with_extension("replay.json");
            if let Err(err) = write_replay_atomic(data, &dest) {
                replay_errors.push(format!("{} ({err})", entry.file_name));
                continue;
            }
            let name = dest.file_name().ok_or("无效的回放文件名")?.to_string_lossy();
            tiered_val["replay_file"] = Value::String(name.to_string());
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
            remove_exported_replay(&dst_path);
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

    if exported_count == 0 && !entries.is_empty() && replay_errors.is_empty() {
        if state_dirty {
            state.schema_version = 1;
            state.updated_at = now_iso.clone();
            let state_path = ai_coach_dir.join("state").join("coach_state.json");
            if let Ok(state_json) = serde_json::to_string_pretty(&state) {
                let _ = crate::temp_util::write_bytes_atomic(&state_path, state_json.as_bytes());
            }
            let mut manifest_items: Vec<ManifestEntry<'_>> = state
                .exported
                .iter()
                .map(|(key, exp)| {
                    let analyzed_rec = state.analyzed.get(key).or_else(|| {
                        let fname = key.rsplit('/').next().unwrap_or(key);
                        state.analyzed.iter().find_map(|(ak, av)| {
                            let ank = normalize_key(ak);
                            if ank == *key || ank == fname || ank.ends_with(&format!("/{}", fname)) {
                                Some(av)
                            } else {
                                None
                            }
                        })
                    });
                    ManifestEntry {
                        session_key: key.as_str(),
                        scenario_name: exp.scenario_name.as_str(),
                        date_day: exp.date_day.as_str(),
                        exported_rel_path: exp.exported_rel_path.as_str(),
                        replay_rel_path: exp.replay_rel_path.as_deref(),
                        replay_tier: exp.replay_tier.as_deref(),
                        exported_at: exp.exported_at.as_str(),
                        analyzed: analyzed_rec.is_some(),
                        analyzed_at: analyzed_rec.map(|r| r.analyzed_at.as_str()).unwrap_or(""),
                        summary: analyzed_rec.map(|r| r.summary.as_str()).unwrap_or(""),
                    }
                })
                .collect();
            manifest_items.sort_by(|a, b| b.session_key.cmp(a.session_key));
            let manifest = ManifestFile {
                schema_version: 1,
                updated_at: &now_iso,
                default_replay_tier: Some(tier_tag),
                sessions: manifest_items,
            };
            let manifest_path = exported_root.join("manifest.json");
            if let Ok(manifest_json) = serde_json::to_string_pretty(&manifest) {
                let _ = crate::temp_util::write_bytes_atomic(&manifest_path, manifest_json.as_bytes());
            }
        }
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

    state.schema_version = 1;
    state.updated_at = now_iso.clone();

    let state_path = ai_coach_dir.join("state").join("coach_state.json");
    let state_json = serde_json::to_string_pretty(&state)
        .map_err(|e| format!("序列化 coach_state.json 失败: {}", e))?;
    crate::temp_util::write_bytes_atomic(&state_path, state_json.as_bytes())
        .map_err(|e| format!("写入 {} 失败: {}", state_path.display(), e))?;

    // 重建 exported_sessions/manifest.json（按导出键降序排列，便于本地 Agent 优先处理最新局）
    let mut manifest_items: Vec<ManifestEntry<'_>> = state
        .exported
        .iter()
        .map(|(key, exp)| {
            let analyzed_rec = state.analyzed.get(key).or_else(|| {
                let fname = key.rsplit('/').next().unwrap_or(key);
                state.analyzed.iter().find_map(|(ak, av)| {
                    let ank = normalize_key(ak);
                    if ank == *key || ank == fname || ank.ends_with(&format!("/{}", fname)) {
                        Some(av)
                    } else {
                        None
                    }
                })
            });
            ManifestEntry {
                session_key: key.as_str(),
                scenario_name: exp.scenario_name.as_str(),
                date_day: exp.date_day.as_str(),
                exported_rel_path: exp.exported_rel_path.as_str(),
                replay_rel_path: exp.replay_rel_path.as_deref(),
                replay_tier: exp.replay_tier.as_deref(),
                exported_at: exp.exported_at.as_str(),
                analyzed: analyzed_rec.is_some(),
                analyzed_at: analyzed_rec.map(|r| r.analyzed_at.as_str()).unwrap_or(""),
                summary: analyzed_rec.map(|r| r.summary.as_str()).unwrap_or(""),
            }
        })
        .collect();
    manifest_items.sort_by(|a, b| b.session_key.cmp(a.session_key));

    let manifest = ManifestFile {
        schema_version: 1,
        updated_at: &now_iso,
        default_replay_tier: Some(tier_tag),
        sessions: manifest_items,
    };
    let manifest_path = exported_root.join("manifest.json");
    let manifest_json = serde_json::to_string_pretty(&manifest)
        .map_err(|e| format!("序列化 manifest.json 失败: {}", e))?;
    crate::temp_util::write_bytes_atomic(&manifest_path, manifest_json.as_bytes())
        .map_err(|e| format!("写入 {} 失败: {}", manifest_path.display(), e))?;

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
#[allow(dead_code)]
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
#[allow(dead_code)]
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

    let output_dir = web_ai_exports_dir_for_save_dir(save_dir);
    fs::create_dir_all(&output_dir)
        .map_err(|e| format!("创建网页端 AI 导出目录失败 ({}): {}", output_dir.display(), e))?;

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

    for entry in entries {
        if !entry.path.is_file() {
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
        if parsed_report.session_meta.integrity_check.incomplete_frames()
            && !is_backfill_coordinate_system(&parsed_report.accuracy_heatmap.coordinate_system)
        {
            skipped_count += 1;
            incomplete_or_corrupt_skipped += 1;
            continue;
        }
        let row = build_objective_row(rows.len(), entry, Some(&parsed_report), lang);
        let mode = row.mode;
        rows.push(row);

        let replay_loaded = if tier != AiReplayDetailTier::Tier1Summary {
            load_replay_sequence_for_session(&entry.path, &parsed_report)
        } else {
            None
        };

        // 构建二档/三档的高信息密度紧凑逐发表 + 预投影回放切片
        let mut extra_text = String::new();
        if tier != AiReplayDetailTier::Tier1Summary {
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
                entry,
                &raw_str,
                Some(&parsed_report),
                replay_loaded.as_ref(),
                tier,
                lang,
            );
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
    let mut output_file = output_dir.join(format!(
        "kovaaks_web_ai_{}_{}_{}runs.{}",
        tier_tag, stamp_tag, exported_count, ext
    ));
    let mut suffix = 1u32;
    while output_file.exists() && suffix <= 99 {
        output_file = output_dir.join(format!(
            "kovaaks_web_ai_{}_{}_{}runs_{}.{}",
            tier_tag, stamp_tag, exported_count, suffix, ext
        ));
        suffix += 1;
    }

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

    crate::temp_util::write_bytes_atomic(&output_file, payload.as_bytes())
        .map_err(|e| format!("写入网页端 AI 导出文件失败 ({}): {}", output_file.display(), e))?;

    Ok(WebAiExportResult {
        exported_count,
        skipped_count,
        output_file,
        output_dir,
    })
}
