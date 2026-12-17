use super::{
    ai_coach_dir_for_save_dir, canonical_session_key, format_epoch_ms_iso8601, fs,
    invalidate_rejected_exported_session, normalize_key, AiTrainingPrescription, AnalyzedRecord,
    BTreeMap, BTreeSet, CoachStateFile, DeleteSessionsResult, ExportedRecord, ManifestEntry,
    ManifestFile, Path, SessionSummaryEntry, SystemTime, Value, UNIX_EPOCH,
};

pub(super) fn now_iso8601_utc() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    format_epoch_ms_iso8601(ms)
}

/// 从 `coach_state.json` 及 `exported_sessions/` 目录容错加载导出与分析状态。
///
/// 兼容本地 Agent 可能采用的多样写入格式：
/// - `analyzed` 为对象 `{ "<key>": { "analyzed_at": "...", "summary": "..." } }`（标准格式）；
/// - `analyzed` 为字符串值对象 `{ "<key>": "summary" }` 或布尔标记 `{ "<key>": true }`；
/// - `analyzed` 或 `analyzed_files` 为字符串数组 `["2026-11-28/foo.json", "foo.json"]`。
pub fn load_coach_state(ai_coach_dir: &Path) -> CoachStateFile {
    // 浏览时保留磁盘扫描兜底，但写入必须经过严格读取，不能把损坏的账本当作空账本。
    coach_state_from_ledger(ai_coach_dir, read_coach_ledger(ai_coach_dir).ok().flatten())
}

pub(super) fn read_coach_ledger(ai_coach_dir: &Path) -> Result<Option<Value>, String> {
    let path = ai_coach_dir.join("state").join("coach_state.json");
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("读取教练账本失败，已停止写入: {e}")),
    };
    let value = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("教练账本解析失败，已停止写入: {e}"))?;
    if !value.is_object() {
        return Err("教练账本顶层必须是 JSON 对象，已停止写入。".into());
    }
    Ok(Some(value))
}

/// 与 ac_brief.py 的 _coach_state_write_lock 使用同一协议。持有句柄覆盖整个读改写，
/// 包括清单更新；失败时不等待 GUI 线程，也不继续覆盖账本。
pub(super) fn lock_coach_ledger(ai_coach_dir: &Path) -> Result<fs::File, String> {
    let dir = ai_coach_dir.join("state");
    fs::create_dir_all(&dir).map_err(|e| format!("创建教练账本目录失败: {e}"))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .custom_flags(0x0400_0000) // FILE_FLAG_DELETE_ON_CLOSE
            .open(dir.join("coach_state.json.lock.tmp"))
            .map_err(|e| format!("无法独占教练账本，请稍后重试: {e}"))
    }
    #[cfg(not(windows))]
    {
        let file = fs::File::open(dir).map_err(|e| format!("打开教练账本目录失败: {e}"))?;
        file.try_lock().map_err(|e| format!("无法独占教练账本，请稍后重试: {e}"))?;
        Ok(file)
    }
}

pub(super) fn coach_state_for_write(ai_coach_dir: &Path) -> Result<CoachStateFile, String> {
    let value = read_coach_ledger(ai_coach_dir)?;
    if let Some(ledger) = &value {
        for key in ["analyzed", "analyzed_files", "exported"] {
            if ledger.get(key).is_some_and(|v| !v.is_object() && !v.is_array()) {
                return Err(format!("教练账本 {key} 字段不是对象或数组，已停止写入。"));
            }
        }
        if let Some(rx) = ledger.get("active_prescription").filter(|v| !v.is_null()) {
            serde_json::from_value::<AiTrainingPrescription>(rx.clone())
                .map_err(|e| format!("教练处方解析失败，已停止写入: {e}"))?;
        }
    }
    Ok(coach_state_from_ledger(ai_coach_dir, value))
}

pub(super) fn coach_state_from_ledger(ai_coach_dir: &Path, value: Option<Value>) -> CoachStateFile {
    let mut state = CoachStateFile {
        schema_version: 1,
        ..Default::default()
    };

    if let Some(val) = value {
        if let Some(v) = val.get("schema_version").and_then(|x| x.as_u64()) {
            state.schema_version = v as u32;
        }
        if let Some(u) = val.get("updated_at").and_then(|x| x.as_str()) {
            state.updated_at = u.to_string();
        }

        if let Some(exp) = val.get("exported") {
            match exp {
                Value::Object(map) => {
                    for (k, v) in map {
                        let norm_k = normalize_key(k);
                        let rec = serde_json::from_value::<ExportedRecord>(v.clone())
                            .unwrap_or_else(|_| ExportedRecord {
                                exported_rel_path: v.as_str().unwrap_or(k).to_string(),
                                ..Default::default()
                            });
                        state.exported.insert(norm_k, rec);
                    }
                }
                Value::Array(arr) => {
                    for item in arr {
                        if let Some(k) = item.as_str() {
                            let norm_k = normalize_key(k);
                            state.exported.insert(
                                norm_k.clone(),
                                ExportedRecord {
                                    exported_rel_path: norm_k,
                                    ..Default::default()
                                },
                            );
                        }
                    }
                }
                _ => {}
            }
        }

        parse_analyzed_value(val.get("analyzed"), &mut state.analyzed);
        parse_analyzed_value(val.get("analyzed_files"), &mut state.analyzed);

        if let Some(rx_val) = val.get("active_prescription") {
            if let Ok(rx) = serde_json::from_value::<AiTrainingPrescription>(rx_val.clone()) {
                if !rx.items.is_empty() {
                    state.active_prescription = Some(rx);
                }
            }
        }
    }

    // 额外扫描 `exported_sessions/` 磁盘文件，确保手动拷贝或旧版本导出也能被识别为「已导出」
    let exported_root = ai_coach_dir.join("exported_sessions");
    let on_disk = scan_exported_files_into_state(&exported_root, &exported_root, 0, &mut state);

    // 账本与磁盘对账：导出副本已被清理（例如存储页「清空导出与简报」只删文件、保留 state/）的
    // 条目必须剔除，否则界面会把「文件已不存在」的对局继续显示为「已导出」，本地 Agent 也读不到文件。
    // `analyzed` 属于分析历史记录，不参与对账——副本被清理不撤销既有的分析结论。
    state
        .exported
        .retain(|key, rec| exported_record_on_disk(&on_disk, key, rec));

    state
}

fn parse_analyzed_value(val: Option<&Value>, out: &mut BTreeMap<String, AnalyzedRecord>) {
    let Some(val) = val else {
        return;
    };
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                let norm_k = normalize_key(k);
                match v {
                    Value::Object(_) => {
                        let rec =
                            serde_json::from_value::<AnalyzedRecord>(v.clone()).unwrap_or_default();
                        out.insert(norm_k, rec);
                    }
                    Value::String(s) => {
                        out.insert(
                            norm_k,
                            AnalyzedRecord {
                                analyzed_at: String::new(),
                                summary: s.clone(),
                            },
                        );
                    }
                    Value::Bool(true) => {
                        out.insert(norm_k, AnalyzedRecord::default());
                    }
                    _ => {}
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                match item {
                    Value::String(k) => {
                        out.entry(normalize_key(k)).or_default();
                    }
                    Value::Object(obj) => {
                        let key_opt = obj
                            .get("session_key")
                            .or_else(|| obj.get("key"))
                            .or_else(|| obj.get("file_name"))
                            .and_then(|x| x.as_str());
                        if let Some(k) = key_opt {
                            let rec = AnalyzedRecord {
                                analyzed_at: obj
                                    .get("analyzed_at")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or_default()
                                    .to_string(),
                                summary: obj
                                    .get("summary")
                                    .and_then(|x| x.as_str())
                                    .unwrap_or_default()
                                    .to_string(),
                            };
                            out.insert(normalize_key(k), rec);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

/// 扫描 `exported_sessions/` 磁盘文件，把「账本里没有但磁盘上有」的导出补记为「已导出」。
///
/// 返回磁盘上真实存在的导出副本索引（同时包含 `YYYY-MM-DD/file.json` 相对键与纯文件名），
/// 供 `load_coach_state` 反向剔除账本中副本已消失的陈旧条目。
pub(super) fn scan_exported_files_into_state(
    root: &Path,
    dir: &Path,
    depth: u8,
    state: &mut CoachStateFile,
) -> BTreeSet<String> {
    let mut on_disk: BTreeSet<String> = BTreeSet::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return on_disk;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.is_dir() && depth < 2 {
            on_disk.extend(scan_exported_files_into_state(root, &p, depth + 1, state));
        } else if p.is_file() {
            let file_name = p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let lower_name = file_name.to_ascii_lowercase();
            if file_name.eq_ignore_ascii_case("manifest.json")
                || lower_name.ends_with(".replay.json")
                || !lower_name.ends_with(".json")
            {
                continue;
            }
            if let Ok(rel) = p.strip_prefix(root) {
                let rel_key = normalize_key(&rel.to_string_lossy());
                on_disk.insert(rel_key.clone());
                on_disk.insert(file_name.clone());
                let bare_exists = state.exported.contains_key(&file_name);
                if !state.exported.contains_key(&rel_key) && !bare_exists {
                    state.exported.insert(
                        rel_key.clone(),
                        ExportedRecord {
                            exported_rel_path: format!("exported_sessions/{}", rel_key),
                            ..Default::default()
                        },
                    );
                }
            }
        }
    }
    on_disk
}

/// 判定账本中的一条导出记录在磁盘上是否仍有对应副本。
///
/// 依次接受三种写法（与 `map_lookup` 的容错口径保持一致）：
/// 规范键 `YYYY-MM-DD/file.json`、`exported_rel_path`（可带 `exported_sessions/` 前缀）、纯文件名。
fn exported_record_on_disk(on_disk: &BTreeSet<String>, key: &str, rec: &ExportedRecord) -> bool {
    let mut candidates: Vec<String> = Vec::with_capacity(3);
    candidates.push(normalize_key(key));
    let rel = normalize_key(&rec.exported_rel_path);
    if !rel.is_empty() {
        let stripped = rel.strip_prefix("exported_sessions/").unwrap_or(&rel);
        candidates.push(stripped.to_string());
    }
    if let Some(name) = Path::new(key).file_name().and_then(|s| s.to_str()) {
        candidates.push(name.to_string());
    }
    candidates.iter().any(|c| on_disk.contains(c))
}

/// 从 `save_dir` 中永久删除指定的对局原始 JSON、配套 `.replay.json` 侧车，
/// 以及 `ai coach/exported_sessions/` 下的导出副本，并同步更新 `coach_state.json` 与 `manifest.json`。
pub fn delete_sessions_from_ai_coach(
    save_dir: &Path,
    entries: &[&SessionSummaryEntry],
) -> Result<DeleteSessionsResult, String> {
    if entries.is_empty() {
        return Ok(DeleteSessionsResult::default());
    }

    let ai_coach_dir = ai_coach_dir_for_save_dir(save_dir);
    let exported_root = ai_coach_dir.join("exported_sessions");
    let _ledger_lock = lock_coach_ledger(&ai_coach_dir)?;
    let mut state = coach_state_for_write(&ai_coach_dir)?;
    let mut state_dirty = false;

    // 先确认主报告实际删除成功。文件被替换、改名或占用时，不动它的侧车、导出和账本。
    let sources: Vec<_> = entries.iter().map(|e| e.path.clone()).collect();
    let (deleted_sessions, source_bytes, deleted) =
        crate::gui::storage_panel::delete_storage_paths_safely(save_dir, &sources);
    if deleted_sessions == 0 {
        return Err("未删除任何文件（目标文件可能已被移除、占用或不属于当前数据目录）。".to_string());
    }
    // 仅删除采集器为本局生成的同名侧车，不信任报告或账本中的外部引用。
    let replays: Vec<_> = deleted.iter().map(|p| p.with_extension("replay.json")).collect();
    let (deleted_replays, replay_bytes, _) =
        crate::gui::storage_panel::delete_storage_paths_safely(save_dir, &replays);
    let deleted: BTreeSet<_> = deleted.into_iter().collect();
    for entry in entries.iter().filter(|e| deleted.contains(&e.path)) {
        let sub_folder = if entry.date_day.is_empty() {
            "misc"
        } else {
            entry.date_day.as_str()
        };
        let dst_dir = exported_root.join(sub_folder);
        let dst_path = dst_dir.join(&entry.file_name);
        let key = canonical_session_key(entry);
        let had_exported = state.exported.contains_key(&key) || dst_path.is_file();
        let had_analyzed = state.analyzed.remove(&key).is_some();
        invalidate_rejected_exported_session(&dst_path, &key, &mut state);
        if had_exported || had_analyzed {
            state_dirty = true;
        }
        if dst_dir.is_dir() {
            if let Ok(mut rd) = fs::read_dir(&dst_dir) {
                if rd.next().is_none() {
                    let _ = fs::remove_dir(&dst_dir);
                }
            }
        }
    }

    if state_dirty && ai_coach_dir.is_dir() {
        let now_iso = now_iso8601_utc();
        state.schema_version = 1;
        state.updated_at = now_iso.clone();
        let state_path = ai_coach_dir.join("state").join("coach_state.json");
        if let Some(parent) = state_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let state_json = serde_json::to_string_pretty(&state)
            .map_err(|e| format!("序列化 coach_state.json 失败: {}", e))?;
        crate::temp_util::write_bytes_atomic(&state_path, state_json.as_bytes())
            .map_err(|e| format!("写入 {} 失败: {}", state_path.display(), e))?;

        if exported_root.is_dir() {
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
                default_replay_tier: None,
                sessions: manifest_items,
            };
            let manifest_path = exported_root.join("manifest.json");
            let manifest_json = serde_json::to_string_pretty(&manifest)
                .map_err(|e| format!("序列化 manifest.json 失败: {}", e))?;
            crate::temp_util::write_bytes_atomic(&manifest_path, manifest_json.as_bytes())
                .map_err(|e| format!("写入 {} 失败: {}", manifest_path.display(), e))?;
        }
    }

    Ok(DeleteSessionsResult {
        deleted_sessions,
        deleted_files: deleted_sessions + deleted_replays,
        freed_bytes: source_bytes.saturating_add(replay_bytes),
    })
}
