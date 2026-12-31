use super::progress::{ledger_key_parts, LedgerLookup};
use crate::gui::storage_panel::{check_storage_dir, check_storage_file, is_storage_link};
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

// 同一账本写锁下，一个批次只需一次小文件写入；正常结束即删除，不改变公开账本格式。
const PENDING_EXPORTS: &str = "state/.export-pending-v1.json";

pub(super) fn pending_export_keys(root: &Path) -> Result<BTreeSet<String>, String> {
    check_storage_file(&root.join(PENDING_EXPORTS))?;
    match fs::read(root.join(PENDING_EXPORTS)) {
        Ok(bytes) => {
            let keys: Vec<String> =
                serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
                    .map_err(|e| format!("未完成导出记录损坏，已保留原件: {e}"))?;
            keys.into_iter()
                .map(|key| {
                    let key = normalize_key(&key);
                    let (day, name) = ledger_key_parts(&key);
                    if (day.is_empty() && key != name)
                        || key.matches('/').count() > 1
                        || !super::export_io::valid_session_name(name)
                    {
                        return Err("未完成导出记录含非法对局键，已保留原件".into());
                    }
                    Ok(key)
                })
                .collect()
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(e) => Err(format!("读取未完成导出记录失败: {e}")),
    }
}

pub(super) fn store_pending_export_keys(root: &Path, keys: &BTreeSet<String>) -> Result<(), String> {
    let path = root.join(PENDING_EXPORTS);
    let result = if keys.is_empty() {
        match fs::remove_file(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    } else {
        let bytes = serde_json::to_vec(keys).map_err(|e| e.to_string())?;
        crate::temp_util::write_bytes_atomic(&path, &bytes)
    };
    result.map_err(|e| format!("保存未完成导出记录失败: {e}"))
}

/// 从 `coach_state.json` 及 `exported_sessions/` 目录容错加载导出与分析状态。
///
/// 兼容本地 Agent 可能采用的多样写入格式：
/// - `analyzed` 为对象 `{ "<key>": { "analyzed_at": "...", "summary": "..." } }`（标准格式）；
/// - `analyzed` 为字符串值对象 `{ "<key>": "summary" }` 或布尔标记 `{ "<key>": true }`；
/// - `analyzed` 或 `analyzed_files` 为字符串数组 `["2026-11-28/foo.json", "foo.json"]`。
pub fn load_coach_state(ai_coach_dir: &Path) -> CoachStateFile {
    if check_ledger_dirs(ai_coach_dir).is_err() {
        return CoachStateFile::default();
    }
    let Ok(value) = read_coach_ledger(ai_coach_dir) else {
        return CoachStateFile::default();
    };
    if value
        .as_ref()
        .and_then(|v| v.get("schema_version"))
        .is_some_and(|v| v.as_u64() != Some(1))
    {
        return CoachStateFile::default();
    }
    let manifest = read_manifest_for_write(&ai_coach_dir.join("exported_sessions/manifest.json"));
    // 副本、账本、清单依次发布。有清单的工作区必须三者齐全，才从待选队列移除。
    // 没有清单的旧工作区仍按磁盘恢复；显式写入时也保留可恢复的手工副本。
    let recover_unindexed = manifest.as_ref().is_ok_and(|m| m.get("sessions").is_none());
    let mut state = coach_state_from_ledger(ai_coach_dir, value, recover_unindexed);
    // 重导时可能留有一对相互吻合的旧收据。只有本批真正在两处落账后才清掉待办键。
    let Ok(pending) = pending_export_keys(ai_coach_dir) else {
        state.exported.clear();
        return state;
    };
    if !pending.is_empty() {
        state
            .exported
            .retain(|key, rec| !exported_record_on_disk(&pending, key, rec));
    }
    let Ok(manifest) = manifest else {
        state.exported.clear(); // 清单不可读不冒充提交成功，也不动既有分析历史与磁盘文件。
        return state;
    };
    if let Some(rows) = manifest.get("sessions").and_then(Value::as_array) {
        let mut committed = BTreeMap::<String, Vec<&Value>>::new();
        for row in rows {
            let key = ["exported_rel_path", "session_key", "file"]
                .iter()
                .filter_map(|field| row.get(*field).and_then(Value::as_str))
                .chain(row.as_str())
                .find(|key| !key.trim().is_empty());
            if let Some(key) = key {
                committed.entry(normalize_key(key)).or_default().push(row);
            }
        }
        let committed = LedgerLookup::new(&committed);
        state.exported.retain(|key, rec| {
            let row = committed
                .get(key)
                .or_else(|| committed.get(&rec.exported_rel_path));
            row.is_some_and(|rows| {
                rows.iter().any(|row| {
                    // 重导同一局升级档位时，旧清单行也不能充当新提交的收据。
                    row.get("replay_tier")
                        .and_then(Value::as_str)
                        .zip(rec.replay_tier.as_deref())
                        .is_none_or(|(a, b)| a == b)
                        && row
                            .get("exported_at")
                            .and_then(Value::as_str)
                            .is_none_or(|at| rec.exported_at.is_empty() || rec.exported_at == at)
                })
            })
        });
    }
    state
}

pub(super) fn read_coach_ledger(ai_coach_dir: &Path) -> Result<Option<Value>, String> {
    let path = ai_coach_dir.join("state").join("coach_state.json");
    check_storage_file(&path)?;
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
    check_ledger_dirs(ai_coach_dir)?;
    check_storage_dir(&ai_coach_dir.join("state/legacy_backups"))?;
    crate::gui::coach_workspace::lock_document(&ai_coach_dir.join("state/coach_state.json"))
}

fn check_ledger_dirs(root: &Path) -> Result<(), String> {
    check_storage_dir(root)?;
    check_storage_dir(&root.join("state"))?;
    check_storage_dir(&root.join("exported_sessions"))
}

pub(super) fn coach_state_for_write(ai_coach_dir: &Path) -> Result<CoachStateFile, String> {
    let value = read_coach_ledger(ai_coach_dir)?;
    if let Some(ledger) = &value {
        if ledger
            .get("schema_version")
            .is_some_and(|v| v.as_u64() != Some(1))
        {
            return Err("未知教练账本版本，保留原文件，停止写入".into());
        }
        for key in ["analyzed", "analyzed_files", "exported"] {
            if ledger
                .get(key)
                .is_some_and(|v| !v.is_object() && !v.is_array())
            {
                return Err(format!("教练账本 {key} 字段不是对象或数组，已停止写入。"));
            }
        }
        for field in ["analyzed", "analyzed_files", "exported"] {
            let Some(records) = ledger.get(field) else {
                continue;
            };
            let valid = if let Some(map) = records.as_object() {
                map.iter().all(|(key, value)| {
                    !key.trim().is_empty()
                        && if field == "exported" {
                            value.is_string()
                                || (value.is_object()
                                    && serde_json::from_value::<ExportedRecord>(value.clone())
                                        .is_ok())
                        } else {
                            value.is_string()
                                || value.is_boolean()
                                || (value.is_object()
                                    && serde_json::from_value::<AnalyzedRecord>(value.clone())
                                        .is_ok())
                        }
                })
            } else if let Some(array) = records.as_array() {
                array.iter().all(|value| {
                    value.as_str().is_some_and(|k| !k.trim().is_empty())
                        || (field != "exported"
                            && value.is_object()
                            && value
                                .get("session_key")
                                .or_else(|| value.get("key"))
                                .or_else(|| value.get("file_name"))
                                .and_then(Value::as_str)
                                .is_some_and(|k| !k.trim().is_empty())
                            && serde_json::from_value::<AnalyzedRecord>(value.clone()).is_ok())
                })
            } else {
                false
            };
            if !valid {
                return Err(format!("教练账本 {field} 含无法识别的记录，保留原文件"));
            }
        }
        if let Some(rx) = ledger.get("active_prescription").filter(|v| !v.is_null()) {
            serde_json::from_value::<AiTrainingPrescription>(rx.clone())
                .map_err(|e| format!("教练处方解析失败，已停止写入: {e}"))?;
        }
    }
    // Manifest is derived, but damaged/future-format user files must not be silently replaced.
    let manifest_path = ai_coach_dir.join("exported_sessions/manifest.json");
    let manifest = read_manifest_for_write(&manifest_path)?;
    protect_custom_manifest(&manifest_path, &manifest)?;
    Ok(coach_state_from_ledger(ai_coach_dir, value, true))
}

fn read_manifest_for_write(path: &Path) -> Result<Value, String> {
    check_storage_file(path)?;
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(serde_json::json!({})),
        Err(e) => return Err(format!("读取导出清单失败: {e}")),
    };
    let value: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("导出清单损坏，保留原文件: {e}"))?;
    if !value.is_object()
        || value
            .get("schema_version")
            .is_some_and(|x| x.as_u64() != Some(1))
        || value.get("sessions").is_some_and(|x| !x.is_array())
    {
        return Err("导出清单格式或版本不明，保留原文件".into());
    }
    let text_fields = [
        "session_key",
        "scenario_name",
        "date_day",
        "exported_rel_path",
        "replay_rel_path",
        "replay_tier",
        "exported_at",
        "analyzed_at",
        "summary",
        "file",
    ];
    if let Some(rows) = value.get("sessions").and_then(Value::as_array) {
        // Old string-only manifests are recognized, preserved in a backup before regeneration.
        if rows.iter().any(|row| {
            row.as_str().is_none_or(|s| s.trim().is_empty())
                && (!row.is_object()
                    || !["session_key", "exported_rel_path", "file"]
                        .iter()
                        .any(|f| {
                            row.get(*f)
                                .and_then(Value::as_str)
                                .is_some_and(|v| !v.trim().is_empty())
                        }))
        }) {
            return Err("导出清单存在无法识别的历史记录，保留原文件".into());
        }
    }
    if value
        .get("sessions")
        .and_then(Value::as_array)
        .is_some_and(|rows| {
            rows.iter().any(|row| {
                text_fields
                    .iter()
                    .any(|f| row.get(*f).is_some_and(|v| !v.is_null() && !v.is_string()))
                    || row
                        .get("analyzed")
                        .is_some_and(|v| !v.is_null() && !v.is_boolean())
            })
        })
    {
        return Err("导出清单有异常的已有字段，保留原文件".into());
    }
    Ok(value)
}

/// Derived manifest remains a clean generated index. Preserve exact old bytes when upgrading
/// legacy rows or manually added fields, without taking quadratic-size backups for ordinary exports.
fn protect_custom_manifest(path: &Path, value: &Value) -> Result<(), String> {
    let root_keys = [
        "schema_version",
        "updated_at",
        "default_replay_tier",
        "sessions",
    ];
    let row_keys = [
        "session_key",
        "scenario_name",
        "date_day",
        "exported_rel_path",
        "replay_rel_path",
        "replay_tier",
        "exported_at",
        "analyzed",
        "analyzed_at",
        "summary",
    ];
    let custom = value
        .as_object()
        .is_some_and(|obj| obj.keys().any(|k| !root_keys.contains(&k.as_str())))
        || value
            .get("sessions")
            .and_then(Value::as_array)
            .is_some_and(|rows| {
                rows.iter().any(|row| {
                    row.as_object().is_none_or(|obj| {
                        obj.iter().any(|(k, v)| {
                            !row_keys.contains(&k.as_str())
                                || (v.is_null() && k != "replay_tier" && k != "replay_rel_path")
                        })
                    })
                })
            });
    if !custom {
        return Ok(());
    }
    use sha2::{Digest, Sha256};
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let digest = format!("{:x}", Sha256::digest(&bytes));
    let parent = path
        .parent()
        .and_then(Path::parent)
        .ok_or("导出清单工作区路径无效")?;
    let backup = parent
        .join("state/legacy_backups")
        .join(format!("manifest.{digest}.json.bak"));
    if !crate::gui::coach_workspace::create_missing(&backup, &bytes).map_err(|e| e.to_string())?
        && fs::read(backup).map_err(|e| e.to_string())? != bytes
    {
        return Err("导出清单备份冲突，停止写入".into());
    }
    Ok(())
}

/// 用既有原始 JSON 为底，Rust 只维护导出/分析索引和时间戳；
/// 处方、历史、自定义根字段及单条记录中的未知字段均不被类型化序列化抹去。
pub(super) fn write_preserved_coach_state(
    ai_coach_dir: &Path,
    state: &CoachStateFile,
) -> Result<(), String> {
    let path = ai_coach_dir.join("state/coach_state.json");
    let mut raw = read_coach_ledger(ai_coach_dir)?.unwrap_or_else(|| serde_json::json!({}));
    if raw
        .get("schema_version")
        .is_some_and(|v| v.as_u64() != Some(1))
    {
        return Err("账本版本在升级期间变化，停止写入".into());
    }
    let original = raw.clone();
    let known = serde_json::to_value(state).map_err(|e| e.to_string())?;
    for field in ["exported", "analyzed"] {
        let mut old = BTreeMap::<String, serde_json::Map<String, Value>>::new();
        let sources = if field == "analyzed" {
            vec![raw.get("analyzed_files"), raw.get(field)]
        } else {
            vec![raw.get(field)]
        };
        for source in sources.into_iter().flatten() {
            let mut insert = |key: &str, rec: &Value| {
                if let Some(obj) = rec.as_object() {
                    let mut key = normalize_key(key);
                    if field == "exported" {
                        let (day, name) = ledger_key_parts(
                            obj.get("exported_rel_path")
                                .and_then(Value::as_str)
                                .unwrap_or(""),
                        );
                        if !day.is_empty() && key == name {
                            key = format!("{day}/{name}");
                        }
                    }
                    old.entry(key).or_default().extend(obj.clone());
                }
            };
            if let Some(map) = source.as_object() {
                for (k, v) in map {
                    insert(k, v);
                }
            }
            if let Some(arr) = source.as_array() {
                for v in arr {
                    if let Some(k) = v
                        .get("session_key")
                        .or_else(|| v.get("key"))
                        .or_else(|| v.get("file_name"))
                        .and_then(Value::as_str)
                    {
                        insert(k, v);
                    }
                }
            }
        }
        let mut merged = serde_json::Map::new();
        let fields: &[&str] = if field == "exported" {
            &[
                "scenario_name",
                "date_day",
                "exported_at",
                "exported_rel_path",
                "replay_rel_path",
                "replay_tier",
                "source_path",
            ]
        } else {
            &["analyzed_at", "summary"]
        };
        if let Some(map) = known[field].as_object() {
            for (key, rec) in map {
                let mut obj = old.remove(key).unwrap_or_default();
                for f in fields {
                    obj.remove(*f);
                }
                if let Some(new) = rec.as_object() {
                    obj.extend(new.clone());
                }
                merged.insert(key.clone(), Value::Object(obj));
            }
        }
        raw[field] = Value::Object(merged);
    }
    // Legacy migration may normalize two keys into one. Keep the exact old bytes once
    // before any migration rather than silently losing even malformed historical metadata.
    let migrating = original.get("analyzed_files").is_some()
        || ["analyzed", "exported"].iter().any(|f| {
            original.get(*f).is_some_and(|v| {
                v.is_array()
                    || v.as_object().is_some_and(|m| {
                        m.iter().any(|(k, v)| {
                            !v.is_object() || normalize_key(k) != *k || raw[*f].get(k).is_none()
                        })
                    })
            })
        });
    if migrating {
        use sha2::{Digest, Sha256};
        let bytes = fs::read(&path).map_err(|e| e.to_string())?;
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let backup = ai_coach_dir
            .join("state/legacy_backups")
            .join(format!("coach_state.{digest}.json.bak"));
        if !crate::gui::coach_workspace::create_missing(&backup, &bytes)
            .map_err(|e| e.to_string())?
            && fs::read(backup).map_err(|e| e.to_string())? != bytes
        {
            return Err("旧账本备份冲突，停止迁移".into());
        }
    }
    raw.as_object_mut()
        .ok_or("教练账本不是对象")?
        .remove("analyzed_files");
    raw["schema_version"] = Value::from(1);
    raw["updated_at"] = Value::from(state.updated_at.clone());
    crate::temp_util::write_bytes_atomic(
        &path,
        &serde_json::to_vec_pretty(&raw).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("写入教练账本失败: {e}"))
}

fn coach_state_from_ledger(
    ai_coach_dir: &Path,
    value: Option<Value>,
    recover_unindexed: bool,
) -> CoachStateFile {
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
                        let rec = if let Some(path) = v.as_str() {
                            ExportedRecord {
                                exported_rel_path: path.to_owned(),
                                ..Default::default()
                            }
                        } else if let Ok(rec) = serde_json::from_value::<ExportedRecord>(v.clone())
                        {
                            rec
                        } else {
                            continue;
                        };
                        // 旧账本可能用纯文件名做键，但副本路径仍然记录了实际日期。
                        let (day, name) = ledger_key_parts(&rec.exported_rel_path);
                        if !day.is_empty() && norm_k == name {
                            state.exported.entry(format!("{day}/{name}")).or_insert(rec);
                        } else {
                            state.exported.insert(norm_k, rec);
                        }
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

        parse_analyzed_value(val.get("analyzed_files"), &mut state.analyzed);
        parse_analyzed_value(val.get("analyzed"), &mut state.analyzed);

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
    let on_disk = scan_exported_files_into_state(
        &exported_root,
        &exported_root,
        0,
        &mut state,
        recover_unindexed,
    );

    // 账本与磁盘对账：导出副本已被清理（例如存储页「清空导出与简报」只删文件、保留 state/）的
    // 条目必须剔除，否则界面会把「文件已不存在」的对局继续显示为「已导出」，本地 Agent 也读不到文件。
    // `analyzed` 属于分析历史记录，不参与对账——副本被清理不撤销既有的分析结论。
    state.exported.retain(|key, rec| {
        exported_record_on_disk(&on_disk, key, rec)
            && rec.replay_rel_path.as_deref().is_none_or(|replay| {
                let main = normalize_key(&rec.exported_rel_path);
                let main = main.strip_prefix("exported_sessions/").unwrap_or(&main);
                let expected = Path::new(main).with_extension("replay.json");
                let expected = normalize_key(&expected.to_string_lossy());
                let replay = normalize_key(replay);
                replay.strip_prefix("exported_sessions/").unwrap_or(&replay) == expected
                    && on_disk.contains(&expected)
            })
    });

    state
}

fn parse_analyzed_value(val: Option<&Value>, out: &mut BTreeMap<String, AnalyzedRecord>) {
    use crate::gui::data::parse_timestamp_utc_to_epoch_ms as timestamp;
    let Some(val) = val else {
        return;
    };
    // Repeated legacy rows may arrive newest-first. A marker must not erase a dated note.
    let mut remember = |key: &str, record: AnalyzedRecord| {
        let key = normalize_key(key);
        if key.is_empty() {
            return;
        }
        let rank = |r: &AnalyzedRecord| (timestamp(&r.analyzed_at), !r.summary.is_empty());
        if out.get(&key).is_none_or(|old| rank(&record) >= rank(old)) {
            out.insert(key, record);
        }
    };
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                match v {
                    Value::Object(_) => {
                        if let Ok(rec) = serde_json::from_value::<AnalyzedRecord>(v.clone()) {
                            remember(k, rec);
                        }
                    }
                    Value::String(s) => {
                        remember(
                            k,
                            AnalyzedRecord {
                                analyzed_at: String::new(),
                                summary: s.clone(),
                            },
                        );
                    }
                    Value::Bool(true) => {
                        remember(k, AnalyzedRecord::default());
                    }
                    _ => {}
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                match item {
                    Value::String(k) => {
                        remember(k, AnalyzedRecord::default());
                    }
                    Value::Object(obj) => {
                        let key_opt = obj
                            .get("session_key")
                            .or_else(|| obj.get("key"))
                            .or_else(|| obj.get("file_name"))
                            .and_then(|x| x.as_str());
                        if let Some(k) = key_opt {
                            if let Ok(rec) = serde_json::from_value::<AnalyzedRecord>(item.clone())
                            {
                                remember(k, rec);
                            }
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
    recover_unindexed: bool,
) -> BTreeSet<String> {
    let mut on_disk: BTreeSet<String> = BTreeSet::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return on_disk;
    };
    for ent in rd.flatten() {
        let Ok(meta) = ent.metadata() else { continue };
        if is_storage_link(&meta) {
            continue;
        }
        let p = ent.path();
        if meta.is_dir() && depth < 2 {
            on_disk.extend(scan_exported_files_into_state(root, &p, depth + 1, state, recover_unindexed));
        } else if meta.is_file() && meta.len() > 0 {
            let file_name = p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let lower_name = file_name.to_ascii_lowercase();
            if file_name.eq_ignore_ascii_case("manifest.json") || !lower_name.ends_with(".json") {
                continue;
            }
            if let Ok(rel) = p.strip_prefix(root) {
                let rel_key = normalize_key(&rel.to_string_lossy());
                on_disk.insert(rel_key.clone());
                if lower_name.ends_with(".replay.json") {
                    continue;
                }
                on_disk.insert(file_name.clone());
                let bare_exists = state.exported.contains_key(&file_name);
                if recover_unindexed && !state.exported.contains_key(&rel_key) && !bare_exists {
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

/// 有日期的键以该日的实际副本为准，不能用另一天的同名文件补位。
fn exported_record_on_disk(on_disk: &BTreeSet<String>, key: &str, rec: &ExportedRecord) -> bool {
    for candidate in [key, &rec.exported_rel_path] {
        let (day, name) = ledger_key_parts(candidate);
        if !day.is_empty() {
            return on_disk.contains(&format!("{day}/{name}"));
        }
    }
    on_disk.contains(ledger_key_parts(key).1)
        || on_disk.contains(ledger_key_parts(&rec.exported_rel_path).1)
}

/// 导出、拒绝旧副本和删除对局后，均使用与侧栏相同的分析记录匹配规则。
pub(super) fn write_manifest(
    root: &Path,
    state: &CoachStateFile,
    default_replay_tier: Option<&str>,
) -> Result<(), String> {
    let analyzed = LedgerLookup::new(&state.analyzed);
    let sessions = state
        .exported
        .iter()
        .rev()
        .map(|(key, exp)| {
            let record = analyzed.get(key);
            ManifestEntry {
                session_key: key,
                scenario_name: &exp.scenario_name,
                date_day: &exp.date_day,
                exported_rel_path: &exp.exported_rel_path,
                replay_rel_path: exp.replay_rel_path.as_deref(),
                replay_tier: exp.replay_tier.as_deref(),
                exported_at: &exp.exported_at,
                analyzed: record.is_some(),
                analyzed_at: record.map_or("", |r| r.analyzed_at.as_str()),
                summary: record.map_or("", |r| r.summary.as_str()),
            }
        })
        .collect();
    let manifest = ManifestFile {
        schema_version: 1,
        updated_at: &state.updated_at,
        default_replay_tier,
        sessions,
    };
    let path = root.join("manifest.json");
    let old = read_manifest_for_write(&path)?;
    protect_custom_manifest(&path, &old)?;
    let json = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| format!("序列化 manifest.json 失败: {e}"))?;
    crate::temp_util::write_bytes_atomic(&path, &json)
        .map_err(|e| format!("写入 {} 失败: {e}", path.display()))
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
    super::export_io::validate_batch(save_dir, entries, true)?;

    let ai_coach_dir = ai_coach_dir_for_save_dir(save_dir);
    let exported_root = ai_coach_dir.join("exported_sessions");
    let _ledger_lock = lock_coach_ledger(&ai_coach_dir)?;
    let mut state = coach_state_for_write(&ai_coach_dir)?;
    let mut pending = pending_export_keys(&ai_coach_dir)?;
    let old_pending_count = pending.len();
    let mut state_dirty = false;

    // 先确认主报告实际删除成功。文件被替换、改名或占用时，不动它的侧车、导出和账本。
    let sources: Vec<_> = entries.iter().map(|e| e.path.clone()).collect();
    let (deleted_sessions, source_bytes, deleted) =
        crate::gui::storage_panel::delete_storage_paths_safely(save_dir, &sources);
    if deleted_sessions == 0 {
        return Err(
            "未删除任何文件（目标文件可能已被移除、占用或不属于当前数据目录）。".to_string(),
        );
    }
    // 仅删除采集器为本局生成的同名侧车，不信任报告或账本中的外部引用。
    let replays: Vec<_> = deleted
        .iter()
        .map(|p| p.with_extension("replay.json"))
        .collect();
    let (deleted_replays, replay_bytes, _) =
        crate::gui::storage_panel::delete_storage_paths_safely(save_dir, &replays);
    let deleted: BTreeSet<_> = deleted.into_iter().collect();
    let mut cleanup_errors = Vec::new();
    for entry in entries.iter().filter(|e| deleted.contains(&e.path)) {
        let sub_folder = super::export_io::export_day(entry);
        let dst_dir = exported_root.join(sub_folder);
        let dst_path = dst_dir.join(&entry.file_name);
        let key = canonical_session_key(entry);
        let had_exported = state.exported.contains_key(&key) || dst_path.is_file();
        if let Err(error) = invalidate_rejected_exported_session(&dst_path, &key, &mut state) {
            // Source deletion has already succeeded. Commit the other deletions too.
            cleanup_errors.push(error);
            continue;
        }
        pending.remove(&key);
        let had_analyzed = state.analyzed.remove(&key).is_some();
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
        write_preserved_coach_state(&ai_coach_dir, &state)?;

        if exported_root.is_dir() {
            write_manifest(&exported_root, &state, None)?;
        }
    }

    if pending.len() != old_pending_count {
        store_pending_export_keys(&ai_coach_dir, &pending)?;
    }
    if !cleanup_errors.is_empty() {
        return Err(format!(
            "已删除 {deleted_sessions} 局原始文件，部分导出副本清理失败：{}",
            cleanup_errors.join(", ")
        ));
    }

    Ok(DeleteSessionsResult {
        deleted_sessions,
        deleted_files: deleted_sessions + deleted_replays,
        freed_bytes: source_bytes.saturating_add(replay_bytes),
    })
}

#[cfg(test)]
#[test]
fn manifest_upgrade_preserves_custom_and_refuses_bad_rows() {
    let dir = crate::temp_util::StagingTempDir::with_prefix("coach-manifest-").unwrap();
    let root = dir.path().join("exported_sessions");
    fs::create_dir_all(&root).unwrap();
    let path = root.join("manifest.json");
    let custom = b"{\"schema_version\":1,\"sessions\":[\"legacy.json\"],\"manual\":\"retain\"}";
    fs::write(&path, custom).unwrap();
    let state = coach_state_for_write(dir.path()).unwrap();
    write_manifest(&root, &state, None).unwrap();
    assert!(fs::read_dir(dir.path().join("state/legacy_backups"))
        .unwrap()
        .any(|d| fs::read(d.unwrap().path()).unwrap() == custom));
    let bad = b"{\"schema_version\":1,\"sessions\":[42]}";
    fs::write(&path, bad).unwrap();
    assert!(coach_state_for_write(dir.path()).is_err());
    assert_eq!(fs::read(&path).unwrap(), bad);
    let bad=b"{\"schema_version\":1,\"sessions\":[{\"session_key\":\"old.json\",\"summary\":{\"personal\":1}}]}";
    fs::write(&path, bad).unwrap();
    assert!(coach_state_for_write(dir.path()).is_err());
    assert_eq!(fs::read(&path).unwrap(), bad);
}
