use crate::types::{OfficialPerfSummary, WorldFrameSnapshot};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_KOVAAK_PERF_DIR: &str =
    r"D:\STEAM\steamapps\common\FPSAimTrainer\FPSAimTrainer\performances";
pub const DEFAULT_KOVAAK_STATS_DIR: &str =
    r"D:\STEAM\steamapps\common\FPSAimTrainer\FPSAimTrainer\stats";

/// Stats.csv 可能比同局 `.perf` 早约 1ms 落盘（见 AGENTS.md 瓶颈 1）。
/// 发现新 CSV 后先等待该宽限期，让 `.perf` 有机会先被解析，避免提前排空环形缓冲。
const CSV_PERF_GRACE: Duration = Duration::from_secs(3);

/// stash 直接匹配官方开火数时允许的最大暂存年龄（毫秒）。
/// 覆盖 `.perf` 延迟落盘与快速重开场景；超过该年龄仍走完整选择流程。
const STASH_DIRECT_MAX_AGE_MS: f64 = 15_000.0;

/// stash 超过环形缓冲覆盖时长（120s）后视为孤儿，直接丢弃，防止污染后续回合。
const STASH_EXPIRE_MS: f64 = 120_000.0;

/// stash 与 ring 合并时允许的最大时间空洞（毫秒）。
/// 用于修复采样中途断流（如 Bot 句柄短暂丢失）导致同一回合被拆成两段的情形。
const MERGE_MAX_GAP_MS: f64 = 30_000.0;

/// 遥测开火数与官方汇总的可接受边界误差（±1 发，见任务包 A 验收口径）。
const SHOT_TOLERANCE: u32 = 1;

pub struct PerfWatcher {
    pub perf_dir: PathBuf,
    pub stats_dir: PathBuf,
    known_perfs: HashSet<PathBuf>,
    known_csvs: HashSet<PathBuf>,
    /// 已发现但尚未等到配对 `.perf` 的 Stats.csv 及其首次发现时刻（用于宽限期判定）。
    pending_csvs: HashMap<PathBuf, Instant>,
    /// 已经走 CSV 兜底导出过的 Stats.csv。若其 `.perf` 迟到，不再二次导出，
    /// 防止迟到 perf 错误消费下一回合的 stash。
    fallback_done_csvs: HashSet<PathBuf>,
    csv_grace: Duration,
}

impl PerfWatcher {
    pub fn new() -> Self {
        Self::with_dirs(
            PathBuf::from(DEFAULT_KOVAAK_PERF_DIR),
            PathBuf::from(DEFAULT_KOVAAK_STATS_DIR),
            CSV_PERF_GRACE,
        )
    }

    /// 可注入目录与 CSV 宽限期的构造器（便于单元/集成测试使用临时目录）。
    pub fn with_dirs(perf_dir: PathBuf, stats_dir: PathBuf, csv_grace: Duration) -> Self {
        let known_perfs = Self::list_files(&perf_dir, ".perf");
        let known_csvs = Self::list_files(&stats_dir, "Stats.csv");
        Self {
            perf_dir,
            stats_dir,
            known_perfs,
            known_csvs,
            pending_csvs: HashMap::new(),
            fallback_done_csvs: HashSet::new(),
            csv_grace,
        }
    }

    fn list_files(dir: &Path, suffix: &str) -> HashSet<PathBuf> {
        let mut set = HashSet::new();
        if let Ok(rd) = fs::read_dir(dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                    if name.ends_with(suffix) {
                        set.insert(p);
                    }
                }
            }
        }
        set
    }

    /// 从文件名提取回合标识（stem）。使用精确后缀剥离，避免 `trim_end_matches`
    /// 按字符集裁剪导致场景名尾部字符（如 'e'/'c'）被误删、CSV 配对失败。
    fn stem_of(file_name: &str, suffix: &str) -> String {
        file_name
            .strip_suffix(suffix)
            .unwrap_or(file_name)
            .to_string()
    }

    /// 轮询自上次调用以来新落盘的 `.perf` / `Stats.csv`，按时间顺序返回全部新回合汇总。
    ///
    /// 修复要点（任务包 A / 瓶颈 1）：
    /// 1. 旧实现只处理最新一个 `.perf` 却把其余新文件全部标记为已知，快速重开时
    ///    前一回合的汇总被静默丢弃。现在逐个解析并按文件名（含时间戳）升序返回。
    /// 2. Stats.csv 先于 `.perf` 落盘时不再立即兜底导出，而是等待 `csv_grace`；
    ///    宽限期内 `.perf` 到达则走正常 perf 路径，兜底仅在 perf 确实缺席时触发。
    /// 3. 已兜底导出过的 CSV，其迟到的 `.perf` 不再重复导出。
    pub fn poll_new_summary(&mut self) -> Vec<OfficialPerfSummary> {
        let mut out = Vec::new();

        // ---- 1) 处理全部新 `.perf`（按文件名升序 = 时间升序）----
        let cur_perfs = Self::list_files(&self.perf_dir, ".perf");
        let mut new_perfs: Vec<PathBuf> = cur_perfs.difference(&self.known_perfs).cloned().collect();
        new_perfs.sort();

        for perf_path in &new_perfs {
            self.known_perfs.insert(perf_path.clone());
            let file_name = perf_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            let stem = Self::stem_of(file_name, " Performance.perf");
            let csv_path = self.stats_dir.join(format!("{} Stats.csv", stem));

            // 该回合已经通过 CSV 兜底导出过：迟到的 perf 仅标记已知，不再二次导出
            if self.fallback_done_csvs.contains(&csv_path) {
                self.pending_csvs.remove(&csv_path);
                self.known_csvs.insert(csv_path);
                continue;
            }

            if let Ok(mut summary) = parse_perf_protobuf(perf_path) {
                // Also try matching Stats.csv for exact score/hits if present
                if csv_path.exists() {
                    self.known_csvs.insert(csv_path.clone());
                    self.pending_csvs.remove(&csv_path);
                    let _ = enrich_from_stats_csv(&csv_path, &mut summary);
                }
                out.push(summary);
            }
        }

        // ---- 2) CSV 兜底（带宽限期，避免早于 `.perf` 1ms 落盘时提前排空）----
        let cur_csvs = Self::list_files(&self.stats_dir, "Stats.csv");
        for csv_path in cur_csvs.difference(&self.known_csvs) {
            self.pending_csvs
                .entry(csv_path.clone())
                .or_insert_with(Instant::now);
        }

        let mut ready_csvs: Vec<PathBuf> = self
            .pending_csvs
            .iter()
            .filter(|(_, first_seen)| first_seen.elapsed() >= self.csv_grace)
            .map(|(p, _)| p.clone())
            .collect();
        ready_csvs.sort();

        for csv_path in ready_csvs {
            self.pending_csvs.remove(&csv_path);
            let file_name = csv_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("");
            let stem = Self::stem_of(file_name, " Stats.csv");
            let perf_path = self.perf_dir.join(format!("{} Performance.perf", stem));

            // 配对 perf 已被处理（本轮回或此前轮次）：无需兜底
            if self.known_perfs.contains(&perf_path) {
                self.known_csvs.insert(csv_path);
                continue;
            }

            self.known_csvs.insert(csv_path.clone());
            let mut summary = OfficialPerfSummary {
                // 仅有 CSV、无 perf 文件时如实标记为未匹配 perf
                perf_file_matched: false,
                duration_sec: 60.0,
                ..Default::default()
            };
            if enrich_from_stats_csv(&csv_path, &mut summary).is_ok() {
                // CSV 本身不含 UTC 时间戳：用文件落盘时刻（≈回合结束）减去局时
                // 近似回合开始时间，保证 timestamp_utc 仍为 ISO-8601 UTC 契约格式。
                let end_ms = fs::metadata(&csv_path)
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or_else(|| {
                        SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .map(|d| d.as_millis() as u64)
                            .unwrap_or(0)
                    });
                let start_ms = end_ms.saturating_sub((summary.duration_sec * 1000.0) as u64);
                summary.timestamp_utc = format_epoch_ms_iso8601(start_ms);
                self.fallback_done_csvs.insert(csv_path);
                out.push(summary);
            }
        }

        out
    }
}

/// 将 Unix 毫秒时间戳格式化为标准 ISO-8601 UTC 字符串（`YYYY-MM-DDTHH:MM:SSZ`）。
///
/// 防御性约定：若传入数值小于 `1e11`（秒级时间戳到公元 5138 年仍小于该值，
/// 而本项目 2026 年的毫秒值约 `1.79e12`），按“秒”解释并乘以 1000，
/// 兼容误传秒级时间戳的上游；1973 年以前的毫秒值不在本项目数据范围内。
/// 日期换算采用 Howard Hinnant civil_from_days 算法（与 main.rs 的日期文件夹
/// 算法同源），不引入 chrono 等外部依赖，遵守 Cargo.lock 锁版本约束。
pub fn format_epoch_ms_iso8601(epoch_ms: u64) -> String {
    let ms = if epoch_ms < 100_000_000_000 {
        epoch_ms.saturating_mul(1000)
    } else {
        epoch_ms
    };
    let secs = ms / 1000;
    let days = secs / 86400;
    let rem = secs % 86400;
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);

    let z = days as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, m, d, hour, minute, second
    )
}

/// 帧窗内的遥测开火增量：末帧累计开火数减首帧累计开火数（饱和减法）。
/// 对从 0 开始的完整回合即为总开火数；对中途截断的帧窗则为窗内增量。
pub fn span_shots(frames: &[WorldFrameSnapshot]) -> u32 {
    if frames.len() < 2 {
        return 0;
    }
    frames[frames.len() - 1]
        .shots_fired_total
        .saturating_sub(frames[0].shots_fired_total)
}

/// stash 是否可直接用于本局对账：非空、年龄未超限、开火增量与官方偏差 ≤ ±1。
/// 满足时主循环无需排空环形缓冲，直接消费 stash（保留 ring 给下一回合）。
pub fn stash_matches_perf(stash: &[WorldFrameSnapshot], age_ms: f64, official_fired: u32) -> bool {
    !stash.is_empty()
        && age_ms <= STASH_DIRECT_MAX_AGE_MS
        && span_shots(stash).abs_diff(official_fired) <= SHOT_TOLERANCE
}

/// 对账帧窗选择结果（纯函数输出，便于单元/集成回放测试）。
pub struct ReconcilePick {
    /// 最终用于导出的帧序列（可能来自 stash、ring 或二者合并）。
    pub frames: Vec<WorldFrameSnapshot>,
    /// 未被选用、需要按原顺序推回环形缓冲的帧（仅 stash 胜出时非空）。
    pub ring_leftover: Vec<WorldFrameSnapshot>,
    /// 决策原因（中文），供守护进程写入对账诊断日志。
    pub reason: &'static str,
}

/// 在 stash 未直接匹配时，综合 stash 与已排空的 ring 选择最优帧窗。
///
/// 决策顺序：
/// 1. 若 stash 与 ring 时间连续（ring 首帧晚于 stash 末帧、空洞 ≤ 30s）且
///    计数器单调衔接（ring 首帧开火数 ≥ stash 末帧），合并后增量与官方偏差 ≤ ±1
///    → 合并导出。修复“同一回合被假重置/断流拆成两段”导致的截断（瓶颈 1）。
/// 2. ring 增量与官方偏差 ≤ ±1 → 用 ring（stash 视为孤儿丢弃）。
/// 3. stash 增量更接近官方（或 ring 为空）→ 用 stash，ring 推回缓冲。
/// 4. 否则用更接近官方的 ring（stash 丢弃）。
///
/// 传入的 stash 已被主循环从队列弹出：无论是否选用都不再回填队列，
/// 超过 120s 的过期 stash 直接按 None 处理，避免污染后续回合。
pub fn pick_frames_for_perf(
    stash: Option<(f64, Vec<WorldFrameSnapshot>)>,
    ring: Vec<WorldFrameSnapshot>,
    official_fired: u32,
) -> ReconcilePick {
    let stash = stash.filter(|(age_ms, _)| *age_ms <= STASH_EXPIRE_MS);
    let ring_span = span_shots(&ring);

    if let Some((_age_ms, st)) = stash {
        let st_span = span_shots(&st);

        // 1) 尝试连续合并
        if !st.is_empty() && !ring.is_empty() {
            let a = &st[st.len() - 1];
            let b = &ring[0];
            let gap_ms = b.timestamp_ms - a.timestamp_ms;
            if gap_ms > 0.0
                && gap_ms <= MERGE_MAX_GAP_MS
                && b.shots_fired_total >= a.shots_fired_total
            {
                let merged_span = ring[ring.len() - 1]
                    .shots_fired_total
                    .saturating_sub(st[0].shots_fired_total);
                if merged_span.abs_diff(official_fired) <= SHOT_TOLERANCE {
                    let mut frames = st;
                    frames.extend(ring);
                    return ReconcilePick {
                        frames,
                        ring_leftover: Vec::new(),
                        reason: "stash+ring 连续合并后与官方开火数匹配",
                    };
                }
            }
        }

        // 2) ring 精确匹配官方
        if !ring.is_empty() && ring_span.abs_diff(official_fired) <= SHOT_TOLERANCE {
            return ReconcilePick {
                frames: ring,
                ring_leftover: Vec::new(),
                reason: "ring 与官方开火数匹配（孤儿 stash 丢弃）",
            };
        }

        // 3) stash 更接近官方（或 ring 为空）
        let st_diff = st_span.abs_diff(official_fired);
        let rg_diff = ring_span.abs_diff(official_fired);
        if ring.is_empty() || st_diff <= rg_diff {
            return ReconcilePick {
                frames: st,
                ring_leftover: ring,
                reason: "stash 更接近官方开火数（ring 推回缓冲）",
            };
        }

        // 4) ring 更接近官方
        return ReconcilePick {
            frames: ring,
            ring_leftover: Vec::new(),
            reason: "ring 更接近官方开火数（stash 丢弃）",
        };
    }

    ReconcilePick {
        frames: ring,
        ring_leftover: Vec::new(),
        reason: "无 stash，直接使用 ring",
    }
}

/// Native wire-format Protobuf parser for KovaaK's `*.perf` (`performance.proto` v1).
pub fn parse_perf_protobuf(path: &Path) -> Result<OfficialPerfSummary, String> {
    let blob = fs::read(path).map_err(|e| e.to_string())?;
    let top_fields = parse_pb_fields(&blob)?;

    let mut summary = OfficialPerfSummary {
        perf_file_matched: true,
        duration_sec: 60.0,
        ..Default::default()
    };

    for (fn_num, wire_type, val) in top_fields {
        if fn_num == 1 && wire_type == 2 {
            // Header message
            if let PbValue::Bytes(hbytes) = val {
                if let Ok(hfields) = parse_pb_fields(hbytes) {
                    for (hfn, hwt, hval) in hfields {
                        match (hfn, hwt, hval) {
                            (1, 2, PbValue::Bytes(b)) => {
                                summary.scenario_name = String::from_utf8_lossy(b).into_owned();
                            }
                            (2, 2, PbValue::Bytes(b)) => {
                                summary.scenario_hash = String::from_utf8_lossy(b).into_owned();
                            }
                            (3, 0, PbValue::Varint(ts)) => {
                                // 契约修复（瓶颈 3）：毫秒时间戳统一转为 ISO-8601 UTC 字符串
                                summary.timestamp_utc = format_epoch_ms_iso8601(ts);
                            }
                            (5, 2, PbValue::Bytes(pbytes)) => {
                                if let Ok(pfields) = parse_pb_fields(pbytes) {
                                    for (pfn, pwt, pval) in pfields {
                                        if pfn == 1 && pwt == 5 {
                                            if let PbValue::Fixed32(f) = pval {
                                                summary.duration_sec = f as f64;
                                            }
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        } else if fn_num == 2 && wire_type == 2 {
            // Event message
            if let PbValue::Bytes(ebytes) = val {
                if let Ok(efields) = parse_pb_fields(ebytes) {
                    for (efn, ewt, eval) in efields {
                        if ewt == 2 {
                            if let PbValue::Bytes(sub) = eval {
                                if let Ok(sfields) = parse_pb_fields(sub) {
                                    if let Some((_, _, sval)) = sfields.first() {
                                        match efn {
                                            2 => {
                                                if let PbValue::Varint(v) = sval {
                                                    summary.official_shots_fired += *v as u32;
                                                }
                                            }
                                            3 => {
                                                if let PbValue::Varint(v) = sval {
                                                    summary.official_shots_hit += *v as u32;
                                                }
                                            }
                                            7 => match sval {
                                                PbValue::Fixed32(f) => summary.official_score += *f,
                                                PbValue::Varint(v) => {
                                                    summary.official_score += *v as f32
                                                }
                                                _ => {}
                                            },
                                            8 => {
                                                if let PbValue::Varint(v) = sval {
                                                    summary.official_kills += *v as u32;
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if summary.timestamp_utc.is_empty() {
        let now_ms = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        summary.timestamp_utc = format_epoch_ms_iso8601(now_ms);
    }

    Ok(summary)
}

fn enrich_from_stats_csv(path: &Path, summary: &mut OfficialPerfSummary) -> Result<(), String> {
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut weapon_shots = 0u32;
    let mut weapon_hits = 0u32;
    let mut in_weapon_table = false;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            in_weapon_table = false;
            continue;
        }
        if line.starts_with("Weapon,") {
            in_weapon_table = true;
            continue;
        }
        if in_weapon_table {
            let parts: Vec<&str> = line.split(',').collect();
            if parts.len() >= 3 && !parts[0].is_empty() {
                weapon_shots += parts[1].trim().parse::<f32>().unwrap_or(0.0) as u32;
                weapon_hits += parts[2].trim().parse::<f32>().unwrap_or(0.0) as u32;
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(',') {
            let key = k.trim().trim_end_matches(':');
            let val = v.trim();
            match key {
                "Scenario" if summary.scenario_name.is_empty() => {
                    summary.scenario_name = val.to_string();
                }
                "Score" => {
                    if let Ok(sc) = val.parse::<f32>() {
                        summary.official_score = sc;
                    }
                }
                "Kills" => {
                    if let Ok(kl) = val.parse::<f32>() {
                        summary.official_kills = kl as u32;
                    }
                }
                "Hit Count" => {
                    if let Ok(hc) = val.parse::<f32>() {
                        summary.official_shots_hit = hc as u32;
                    }
                }
                "Miss Count" => {
                    if let Ok(mc) = val.parse::<f32>() {
                        let misses = mc as u32;
                        if summary.official_shots_hit > 0 {
                            summary.official_shots_fired = summary.official_shots_hit + misses;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if summary.official_shots_fired == 0 && weapon_shots > 0 {
        summary.official_shots_fired = weapon_shots;
        summary.official_shots_hit = weapon_hits;
    }

    Ok(())
}

#[allow(dead_code)]
enum PbValue<'a> {
    Varint(u64),
    Fixed64(f64),
    Bytes(&'a [u8]),
    Fixed32(f32),
}

fn read_varint(buf: &[u8], mut i: usize) -> Result<(u64, usize), String> {
    let mut val = 0u64;
    let mut shift = 0u32;
    while i < buf.len() {
        let b = buf[i];
        i += 1;
        val |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            return Ok((val, i));
        }
        shift += 7;
        if shift >= 64 {
            return Err("Protobuf varint overflow".to_string());
        }
    }
    Err("Unexpected EOF in protobuf varint".to_string())
}

fn parse_pb_fields(buf: &[u8]) -> Result<Vec<(u32, u8, PbValue<'_>)>, String> {
    let mut i = 0usize;
    let mut out = Vec::new();
    while i < buf.len() {
        let (tag, next_i) = read_varint(buf, i)?;
        i = next_i;
        let field_num = (tag >> 3) as u32;
        let wire_type = (tag & 7) as u8;
        match wire_type {
            0 => {
                let (v, ni) = read_varint(buf, i)?;
                i = ni;
                out.push((field_num, wire_type, PbValue::Varint(v)));
            }
            1 => {
                if i + 8 > buf.len() {
                    return Err("EOF in fixed64".to_string());
                }
                let v = f64::from_le_bytes(buf[i..i + 8].try_into().unwrap());
                i += 8;
                out.push((field_num, wire_type, PbValue::Fixed64(v)));
            }
            2 => {
                let (len, ni) = read_varint(buf, i)?;
                i = ni;
                let end = i + (len as usize);
                if end > buf.len() {
                    return Err("EOF in length-delimited field".to_string());
                }
                out.push((field_num, wire_type, PbValue::Bytes(&buf[i..end])));
                i = end;
            }
            5 => {
                if i + 4 > buf.len() {
                    return Err("EOF in fixed32".to_string());
                }
                let v = f32::from_le_bytes(buf[i..i + 4].try_into().unwrap());
                i += 4;
                out.push((field_num, wire_type, PbValue::Fixed32(v)));
            }
            _ => return Err(format!("Unsupported protobuf wire type {}", wire_type)),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- 测试辅助：临时目录与 protobuf 编码 ----

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!(
            "kw_perf_test_{}_{}_{}",
            tag,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn put_varint(buf: &mut Vec<u8>, mut v: u64) {
        loop {
            let b = (v & 0x7F) as u8;
            v >>= 7;
            if v == 0 {
                buf.push(b);
                break;
            }
            buf.push(b | 0x80);
        }
    }

    fn put_bytes_field(buf: &mut Vec<u8>, field: u32, data: &[u8]) {
        put_varint(buf, ((field as u64) << 3) | 2);
        put_varint(buf, data.len() as u64);
        buf.extend_from_slice(data);
    }

    fn put_varint_field(buf: &mut Vec<u8>, field: u32, v: u64) {
        put_varint(buf, (field as u64) << 3);
        put_varint(buf, v);
    }

    /// 构造与 KovaaK's performance.proto v1 线格式一致的合成 `.perf` 字节流。
    fn build_perf_bytes(scenario: &str, hash: &str, ts_ms: u64, duration: f32, fired: u64, hit: u64, score: f32, kills: u64) -> Vec<u8> {
        let mut header = Vec::new();
        put_bytes_field(&mut header, 1, scenario.as_bytes());
        put_bytes_field(&mut header, 2, hash.as_bytes());
        put_varint_field(&mut header, 3, ts_ms);
        let mut params = Vec::new();
        params.push(0x0D); // field 1, wire type 5 (fixed32)
        params.extend_from_slice(&duration.to_le_bytes());
        put_bytes_field(&mut header, 5, &params);

        let event = |field: u32, inner: &[u8]| -> Vec<u8> {
            let mut e = Vec::new();
            put_bytes_field(&mut e, field, inner);
            e
        };
        let mut fired_inner = Vec::new();
        put_varint_field(&mut fired_inner, 1, fired);
        let mut hit_inner = Vec::new();
        put_varint_field(&mut hit_inner, 1, hit);
        let mut score_inner = Vec::new();
        score_inner.push(0x0D);
        score_inner.extend_from_slice(&score.to_le_bytes());
        let mut kills_inner = Vec::new();
        put_varint_field(&mut kills_inner, 1, kills);

        let mut blob = Vec::new();
        put_bytes_field(&mut blob, 1, &header);
        put_bytes_field(&mut blob, 2, &event(2, &fired_inner));
        put_bytes_field(&mut blob, 2, &event(3, &hit_inner));
        put_bytes_field(&mut blob, 2, &event(7, &score_inner));
        put_bytes_field(&mut blob, 2, &event(8, &kills_inner));
        blob
    }

    fn write_perf(dir: &Path, stem: &str, ts_ms: u64, fired: u64, hit: u64) -> PathBuf {
        let p = dir.join(format!("{} Performance.perf", stem));
        let bytes = build_perf_bytes("1wall 6targets small", "7378a811", ts_ms, 60.0, fired, hit, 896.0952, hit);
        fs::write(&p, bytes).unwrap();
        p
    }

    fn write_csv(dir: &Path, stem: &str) -> PathBuf {
        let p = dir.join(format!("{} Stats.csv", stem));
        fs::write(
            &p,
            "Scenario,1wall 6targets small\nScore,896.0952\nKills,97\nHit Count,97\nMiss Count,8\n",
        )
        .unwrap();
        p
    }

    // ---- ISO-8601 时间戳换算 ----

    #[test]
    fn test_iso8601_known_anchors() {
        assert_eq!(format_epoch_ms_iso8601(0), "1970-01-01T00:00:00Z");
        // 实机问题会话 1795373050.json 的 perf 头时间戳
        assert_eq!(
            format_epoch_ms_iso8601(1795372990000),
            "2026-11-22T18:43:10Z"
        );
        assert_eq!(
            format_epoch_ms_iso8601(1795372683000),
            "2026-11-22T18:38:03Z"
        );
        // 闰年锚点：2000-02-29
        assert_eq!(
            format_epoch_ms_iso8601(951782400000),
            "2000-02-29T00:00:00Z"
        );
    }

    #[test]
    fn test_iso8601_seconds_defensive() {
        // 小于 1e11 的数值按秒解释（防御误传秒级时间戳）
        assert_eq!(
            format_epoch_ms_iso8601(951782400),
            "2000-02-29T00:00:00Z"
        );
        assert_eq!(
            format_epoch_ms_iso8601(1795372990),
            "2026-11-22T18:43:10Z"
        );
    }

    // ---- `.perf` 解析 ----

    #[test]
    fn test_parse_perf_protobuf_iso_and_counts() {
        let dir = temp_dir("parse");
        let p = write_perf(&dir, "ParseCase", 1795372990000, 105, 97);
        let s = parse_perf_protobuf(&p).unwrap();
        assert!(s.perf_file_matched);
        assert_eq!(s.timestamp_utc, "2026-11-22T18:43:10Z");
        assert_eq!(s.scenario_name, "1wall 6targets small");
        assert_eq!(s.scenario_hash, "7378a811");
        assert_eq!(s.official_shots_fired, 105);
        assert_eq!(s.official_shots_hit, 97);
        assert_eq!(s.official_kills, 97);
        assert!((s.official_score - 896.0952).abs() < 1e-3);
        assert!((s.duration_sec - 60.0).abs() < 1e-6);
        let _ = fs::remove_dir_all(&dir);
    }

    // ---- PerfWatcher 多 perf / CSV 宽限期 ----

    #[test]
    fn test_watcher_returns_all_new_perfs_in_order() {
        let root = temp_dir("multi");
        let perf_dir = root.join("perf");
        let stats_dir = root.join("stats");
        fs::create_dir_all(&perf_dir).unwrap();
        fs::create_dir_all(&stats_dir).unwrap();
        let mut w = PerfWatcher::with_dirs(perf_dir.clone(), stats_dir.clone(), Duration::from_secs(3));

        // 同一轮询间隔内落盘两个 perf（快速重开），旧实现会丢弃较早的一个
        write_perf(&perf_dir, "RunA - Challenge - 2026.11.22-01.00.00", 1795372683000, 102, 96);
        write_perf(&perf_dir, "RunB - Challenge - 2026.11.22-01.02.00", 1795372990000, 105, 97);

        let summaries = w.poll_new_summary();
        assert_eq!(summaries.len(), 2, "两个新 perf 都应返回，不得丢弃");
        assert_eq!(summaries[0].timestamp_utc, "2026-11-22T18:38:03Z");
        assert_eq!(summaries[1].timestamp_utc, "2026-11-22T18:43:10Z");
        assert_eq!(summaries[0].official_shots_fired, 102);
        assert_eq!(summaries[1].official_shots_fired, 105);
        assert!(w.poll_new_summary().is_empty(), "重复轮询不应重复产出");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_csv_fallback_waits_for_grace() {
        let root = temp_dir("grace");
        let perf_dir = root.join("perf");
        let stats_dir = root.join("stats");
        fs::create_dir_all(&perf_dir).unwrap();
        fs::create_dir_all(&stats_dir).unwrap();

        // 宽限期 60s：CSV 单独落盘时不应立即兜底导出
        let mut w = PerfWatcher::with_dirs(perf_dir.clone(), stats_dir.clone(), Duration::from_secs(60));
        write_csv(&stats_dir, "GraceCase");
        assert!(w.poll_new_summary().is_empty(), "宽限期内不得提前兜底排空");

        // 宽限期内 perf 到达：只走 perf 路径，且用 CSV 富化分数
        write_perf(&perf_dir, "GraceCase", 1795372990000, 105, 97);
        let s = w.poll_new_summary();
        assert_eq!(s.len(), 1);
        assert!(s[0].perf_file_matched);
        assert_eq!(s[0].official_shots_fired, 105);
        assert!((s[0].official_score - 896.0952).abs() < 1e-3);
        assert!(w.poll_new_summary().is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_csv_fallback_after_grace_and_late_perf_suppressed() {
        let root = temp_dir("fallback");
        let perf_dir = root.join("perf");
        let stats_dir = root.join("stats");
        fs::create_dir_all(&perf_dir).unwrap();
        fs::create_dir_all(&stats_dir).unwrap();

        // 宽限期 0：模拟 perf 确实缺席，CSV 兜底导出
        let mut w = PerfWatcher::with_dirs(perf_dir.clone(), stats_dir.clone(), Duration::ZERO);
        write_csv(&stats_dir, "LateCase");
        let s = w.poll_new_summary();
        assert_eq!(s.len(), 1);
        assert!(!s[0].perf_file_matched, "仅 CSV 兜底时应如实标记未匹配 perf");
        assert_eq!(s[0].official_shots_hit, 97);
        assert_eq!(s[0].official_shots_fired, 105); // 97 命中 + 8 脱靶
        assert!(s[0].timestamp_utc.ends_with('Z') && s[0].timestamp_utc.contains('T'));

        // 迟到的 perf 不再二次导出（防止错误消费下一回合 stash）
        write_perf(&perf_dir, "LateCase", 1795372990000, 105, 97);
        assert!(w.poll_new_summary().is_empty(), "已兜底回合的迟到 perf 应被抑制");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_stem_suffix_strip_exact() {
        // 场景名以 'e'/'c' 等字符结尾时，旧 trim_end_matches 会误删尾部字符
        assert_eq!(
            PerfWatcher::stem_of("Smoothsphere Performance.perf", " Performance.perf"),
            "Smoothsphere"
        );
        assert_eq!(
            PerfWatcher::stem_of("B180T Voltaic Easy Slower Stats.csv", " Stats.csv"),
            "B180T Voltaic Easy Slower"
        );
    }

    // ---- 对账帧窗选择 ----

    fn frame(t_ms: f64, shots: u32) -> WorldFrameSnapshot {
        WorldFrameSnapshot {
            timestamp_ms: t_ms,
            shots_fired_total: shots,
            ..Default::default()
        }
    }

    #[test]
    fn test_stash_direct_match() {
        let stash: Vec<_> = (0..100).map(|i| frame(i as f64 * 2.0, (i / 2) as u32)).collect();
        // 100 帧、末帧 shots=49 → span=49
        assert!(stash_matches_perf(&stash, 1000.0, 49));
        assert!(stash_matches_perf(&stash, 1000.0, 50), "±1 边界容差");
        assert!(!stash_matches_perf(&stash, 1000.0, 80));
        assert!(!stash_matches_perf(&stash, 20_000.0, 49), "超龄 stash 不得直接匹配");
        assert!(!stash_matches_perf(&[], 100.0, 0));
    }

    #[test]
    fn test_pick_merges_split_run() {
        // 回放瓶颈 1：同一回合被拆成 stash（前 36s，0→64 发）与 ring（后 24s，64→105 发）
        let stash: Vec<_> = (0..100).map(|i| frame(i as f64 * 360.0, (i * 64 / 99) as u32)).collect();
        let ring: Vec<_> = (0..100).map(|i| frame(36_000.0 + i as f64 * 240.0, 64 + (i * 41 / 99) as u32)).collect();
        let pick = pick_frames_for_perf(Some((4000.0, stash)), ring, 105);
        assert_eq!(span_shots(&pick.frames), 105, "合并后应恢复完整 105 发");
        assert!(pick.ring_leftover.is_empty());
        assert!(pick.reason.contains("合并"));
        // 时间戳必须保持单调递增
        assert!(pick.frames.windows(2).all(|w| w[1].timestamp_ms >= w[0].timestamp_ms));
    }

    #[test]
    fn test_pick_ring_when_stash_orphan() {
        // stash 是上一回合孤儿（span=102），ring 才是本局（span=105）
        let stash: Vec<_> = (0..50).map(|i| frame(i as f64 * 2.0, (i * 102 / 49) as u32)).collect();
        let ring: Vec<_> = (0..50).map(|i| frame(100_000.0 + i as f64 * 2.0, (i * 105 / 49) as u32)).collect();
        let pick = pick_frames_for_perf(Some((1000.0, stash)), ring, 105);
        assert_eq!(span_shots(&pick.frames), 105);
        assert!(pick.reason.contains("ring 与官方"));
    }

    #[test]
    fn test_pick_stash_pushback_ring() {
        // ring 是下一回合的前几帧（span 很小），stash 才是本局完整帧窗
        let stash: Vec<_> = (0..50).map(|i| frame(i as f64 * 2.0, (i * 105 / 49) as u32)).collect();
        let ring: Vec<_> = (0..10).map(|i| frame(200_000.0 + i as f64 * 2.0, i as u32)).collect();
        let pick = pick_frames_for_perf(Some((1000.0, stash)), ring, 105);
        assert_eq!(span_shots(&pick.frames), 105);
        assert_eq!(pick.ring_leftover.len(), 10, "未选用的 ring 帧必须推回缓冲");
    }

    #[test]
    fn test_pick_expired_stash_dropped() {
        let stash: Vec<_> = (0..50).map(|i| frame(i as f64 * 2.0, (i * 105 / 49) as u32)).collect();
        let ring: Vec<_> = (0..50).map(|i| frame(300_000.0 + i as f64 * 2.0, (i * 98 / 49) as u32)).collect();
        let pick = pick_frames_for_perf(Some((200_000.0, stash)), ring, 98);
        assert_eq!(span_shots(&pick.frames), 98, "过期 stash 应被丢弃，使用 ring");
        assert!(pick.reason.contains("无 stash"));
    }
}