//! 官方历史记录只读索引、强弱证据去重与能力矩阵（`src/gui/official_history.rs`）。
//!
//! 设计铁律：
//! 1. **类型级隔离**：绝不向 `Vec<SessionSummaryEntry>` 塞入官方记录，官方成绩在编译期
//!    无法进入 Rating、SensLab、AI Coach 导出/账本或 `delete_sessions_from_ai_coach` 删除链。
//! 2. **只读且可丢弃**：后台增量扫描仅读取 `performances/` 与 `stats/`，按 `(path, len, mtime)` 缓存，
//!    单文件损坏或被游戏锁定时跳过且不阻塞全列表；切换根目录或关闭混排开关时通过 `generation` 丢弃过期结果。
//! 3. **时区统一口径**：底层排序与跨源去重统一走 UTC `epoch_ms`；UI 展示与自然日筛选统一走本地日。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use crate::collector::perf_watcher::{
    enrich_from_stats_csv, parse_perf_protobuf, parse_perf_protobuf_with_timeline,
    parse_stats_csv_standalone, resolve_kovaaks_score_dirs, PerfDecodedRun,
};
use crate::gui::data::{
    format_epoch_ms_date_local, format_epoch_ms_short_local, normalize_scenario_key,
    parse_timestamp_utc_to_epoch_ms, SessionSummaryEntry,
};
use crate::types::OfficialPerfSummary;

const WEAK_MATCH_TIME_TOLERANCE_MS: u64 = 15_000;
const WEAK_MATCH_SCORE_TOLERANCE: f32 = 0.5;
const PERF_TIMELINE_LRU_CAP: usize = 24;

/// 历史对局的稳定唯一标识（本地遥测以主报告路径为键，官方局以归一化 stem 为键）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum RunId {
    Telemetry(PathBuf),
    Official(String),
}

/// 面向 UI 的诚实来源与完整性标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DisplaySourceBadge {
    /// 完整本地 3D 遥测采集局
    Complete,
    /// 本地遥测局，但存在缺帧或官方计数对账不一致
    IncompleteTelemetry,
    /// 仅 RawInput 回填局（无 3D 靶面落点）
    RawInputBackfill,
    /// KovaaK's 官方 `.perf` 记录（含逐秒事件，无 3D/RawInput）
    OfficialPerf,
    /// KovaaK's 官方 `Stats.csv` 记录（仅汇总，无逐秒曲线）
    OfficialCsv,
}

impl DisplaySourceBadge {
    pub(crate) fn is_official(self) -> bool {
        matches!(self, Self::OfficialPerf | Self::OfficialCsv)
    }

    pub(crate) fn is_complete(self) -> bool {
        matches!(self, Self::Complete)
    }

    pub(crate) fn short_label(self, zh: bool) -> &'static str {
        match self {
            Self::Complete => {
                if zh {
                    "完整"
                } else {
                    "Full"
                }
            }
            Self::IncompleteTelemetry => {
                if zh {
                    "完整(缺帧)"
                } else {
                    "Partial"
                }
            }
            Self::RawInputBackfill => {
                if zh {
                    "仅回填"
                } else {
                    "Backfill"
                }
            }
            Self::OfficialPerf | Self::OfficialCsv => {
                if zh {
                    "官方"
                } else {
                    "Official"
                }
            }
        }
    }
}

/// 同一局关联到的原始文件证据。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RunEvidence {
    pub(crate) telemetry_path: Option<PathBuf>,
    pub(crate) perf_path: Option<PathBuf>,
    pub(crate) csv_path: Option<PathBuf>,
    pub(crate) has_replay_sidecar: bool,
}

/// 功能不可用的诚实原因（严禁伪造数据）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FeatureUnavailableReason {
    OfficialPerfOnly,
    OfficialCsvOnly,
    RawInputBackfillOnly,
    #[allow(dead_code)]
    IncompleteTelemetry,
    MissingReplaySidecar,
    NoPerfTimeline,
}

/// 单一真源能力矩阵：由 `compute_capabilities` 集中产出，UI 视图只消费不猜测。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RunCapabilities {
    pub(crate) summary: bool,
    pub(crate) perf_curve: Result<(), FeatureUnavailableReason>,
    pub(crate) diagnostics_3d: Result<(), FeatureUnavailableReason>,
    pub(crate) timeline_inspector: Result<(), FeatureUnavailableReason>,
    pub(crate) replay_3d: Result<(), FeatureUnavailableReason>,
    pub(crate) compare: Result<(), FeatureUnavailableReason>,
}

/// 根据来源标识与文件证据计算诚实能力矩阵。
pub(crate) fn compute_capabilities(
    badge: DisplaySourceBadge,
    evidence: &RunEvidence,
) -> RunCapabilities {
    let perf_curve = if evidence.perf_path.is_some() {
        Ok(())
    } else if matches!(badge, DisplaySourceBadge::OfficialCsv) {
        Err(FeatureUnavailableReason::OfficialCsvOnly)
    } else {
        Err(FeatureUnavailableReason::NoPerfTimeline)
    };

    match badge {
        DisplaySourceBadge::Complete => RunCapabilities {
            summary: true,
            perf_curve,
            diagnostics_3d: Ok(()),
            timeline_inspector: Ok(()),
            replay_3d: if evidence.has_replay_sidecar {
                Ok(())
            } else {
                Err(FeatureUnavailableReason::MissingReplaySidecar)
            },
            compare: Ok(()),
        },
        DisplaySourceBadge::IncompleteTelemetry => RunCapabilities {
            summary: true,
            perf_curve,
            diagnostics_3d: Ok(()),
            timeline_inspector: Ok(()),
            replay_3d: if evidence.has_replay_sidecar {
                Ok(())
            } else {
                Err(FeatureUnavailableReason::MissingReplaySidecar)
            },
            compare: Ok(()),
        },
        DisplaySourceBadge::RawInputBackfill => RunCapabilities {
            summary: true,
            perf_curve,
            diagnostics_3d: Err(FeatureUnavailableReason::RawInputBackfillOnly),
            timeline_inspector: Err(FeatureUnavailableReason::RawInputBackfillOnly),
            replay_3d: Err(FeatureUnavailableReason::RawInputBackfillOnly),
            compare: Err(FeatureUnavailableReason::RawInputBackfillOnly),
        },
        DisplaySourceBadge::OfficialPerf => RunCapabilities {
            summary: true,
            perf_curve,
            diagnostics_3d: Err(FeatureUnavailableReason::OfficialPerfOnly),
            timeline_inspector: Err(FeatureUnavailableReason::OfficialPerfOnly),
            replay_3d: Err(FeatureUnavailableReason::OfficialPerfOnly),
            compare: Err(FeatureUnavailableReason::OfficialPerfOnly),
        },
        DisplaySourceBadge::OfficialCsv => RunCapabilities {
            summary: true,
            perf_curve: Err(FeatureUnavailableReason::OfficialCsvOnly),
            diagnostics_3d: Err(FeatureUnavailableReason::OfficialCsvOnly),
            timeline_inspector: Err(FeatureUnavailableReason::OfficialCsvOnly),
            replay_3d: Err(FeatureUnavailableReason::OfficialCsvOnly),
            compare: Err(FeatureUnavailableReason::OfficialCsvOnly),
        },
    }
}

/// 统一只读历史列表行（供历史页趋势图、抽屉、场景弹窗与概览统计复用）。
#[derive(Debug, Clone)]
pub(crate) struct HistoryRunRow {
    pub(crate) id: RunId,
    pub(crate) scenario_name: String,
    pub(crate) scenario_key: String,
    pub(crate) epoch_ms: u64,
    pub(crate) date_label: String,
    #[allow(dead_code)]
    pub(crate) date_day: String,
    pub(crate) score: f32,
    pub(crate) accuracy_pct: Option<f32>,
    pub(crate) kills_total: Option<u32>,
    pub(crate) avg_ttk_ms: Option<f32>,
    pub(crate) duration_sec: Option<f64>,
    pub(crate) cm_per_360: Option<f32>,
    pub(crate) is_empty_run: bool,
    pub(crate) is_synthetic: bool,
    pub(crate) badge: DisplaySourceBadge,
    pub(crate) evidence: RunEvidence,
    pub(crate) capabilities: RunCapabilities,
    /// 若源自本地 `sessions` 切片，记录其索引，供需要加载完整遥测报告时定位。
    #[allow(dead_code)]
    pub(crate) telemetry_index: Option<usize>,
}

/// PB 记录。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PbRecord {
    pub(crate) run_id: RunId,
    pub(crate) score: f32,
    pub(crate) epoch_ms: u64,
    pub(crate) is_complete: bool,
}

/// 双轨 PB 摘要：区分全历史 PB（含官方）与仅完整采集 PB。
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DualPbSummary {
    pub(crate) all_history_pb: Option<PbRecord>,
    pub(crate) complete_pb: Option<PbRecord>,
}

/// 官方文件解析后的中间记录（按文件 stem 配对 `.perf` 与 `Stats.csv`）。
#[derive(Debug, Clone)]
pub(crate) struct OfficialRunRecord {
    pub(crate) stem: String,
    pub(crate) stem_tag20: String,
    pub(crate) scenario_name: String,
    pub(crate) scenario_key: String,
    pub(crate) epoch_ms: u64,
    pub(crate) summary: OfficialPerfSummary,
    pub(crate) perf_path: Option<PathBuf>,
    pub(crate) csv_path: Option<PathBuf>,
}

/// 计算官方文件 stem 的 SHA-256 前 20 个十六进制字符，与 `src/main.rs` 保存遥测文件名时一致。
pub(crate) fn official_stem_tag20(stem: &str) -> String {
    let hex = format!("{:x}", Sha256::digest(stem.as_bytes()));
    hex.chars().take(20).collect()
}

fn has_companion_replay_sidecar(telemetry_path: &Path) -> bool {
    let Some(parent) = telemetry_path.parent() else {
        return false;
    };
    let Some(stem) = telemetry_path.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    parent.join(format!("{}.replay.json", stem)).is_file()
}

fn telemetry_badge(entry: &SessionSummaryEntry) -> DisplaySourceBadge {
    if entry.is_backfill {
        DisplaySourceBadge::RawInputBackfill
    } else if entry.is_incomplete {
        DisplaySourceBadge::IncompleteTelemetry
    } else {
        DisplaySourceBadge::Complete
    }
}

fn official_epoch_ms(summary: &OfficialPerfSummary, fallback_mtime_secs: u64) -> u64 {
    parse_timestamp_utc_to_epoch_ms(&summary.timestamp_utc)
        .filter(|&ms| ms > 0)
        .or_else(|| {
            summary
                .wall_end_epoch_ms
                .and_then(|end| u64::try_from(end).ok())
                .map(|end| {
                    let dur_ms = (summary.duration_sec.max(0.0) * 1000.0).round() as u64;
                    end.saturating_sub(dur_ms)
                })
        })
        .unwrap_or_else(|| fallback_mtime_secs.saturating_mul(1000))
}

fn file_len_and_mtime(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Some((meta.len(), mtime))
}

/// 将本地遥测列表与官方记录按「强关联优先、弱容差唯一 1:1 兜底」合并为统一只读列表。
pub(crate) fn merge_history_rows(
    telemetry: &[SessionSummaryEntry],
    official: &[OfficialRunRecord],
) -> Vec<HistoryRunRow> {
    let mut attached_official: Vec<Option<usize>> = vec![None; telemetry.len()];
    let mut used_official: Vec<bool> = vec![false; official.len()];

    // 1) 强匹配：sha256(official_stem)[..20] 命中遥测文件名 `_{tag20}_` 且归一化场景名一致
    let mut tag_index: HashMap<(String, String), Vec<usize>> = HashMap::new();
    for (o_idx, rec) in official.iter().enumerate() {
        tag_index
            .entry((rec.scenario_key.clone(), rec.stem_tag20.clone()))
            .or_default()
            .push(o_idx);
    }
    for (t_idx, entry) in telemetry.iter().enumerate() {
        let scen_key = normalize_scenario_key(&entry.scenario_name);
        for (tag_key, o_indices) in tag_index
            .iter()
            .filter(|((sk, _), _)| sk == &scen_key)
            .map(|((_, tag), idxs)| (tag, idxs))
        {
            if entry.file_name.contains(&format!("_{}_", tag_key)) && o_indices.len() == 1 {
                let o_idx = o_indices[0];
                if !used_official[o_idx] {
                    attached_official[t_idx] = Some(o_idx);
                    used_official[o_idx] = true;
                    break;
                }
            }
        }
    }

    // 2) 弱匹配：仅对未强匹配记录按 (场景名, ±15s, ±0.5 分) 做唯一 1:1 兜底；歧义保留独立
    let mut t_candidates_for_o: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut o_candidates_for_t: HashMap<usize, Vec<usize>> = HashMap::new();
    for (t_idx, entry) in telemetry.iter().enumerate() {
        if attached_official[t_idx].is_some() || entry.is_synthetic {
            continue;
        }
        let t_key = normalize_scenario_key(&entry.scenario_name);
        for (o_idx, rec) in official.iter().enumerate() {
            if used_official[o_idx] || rec.scenario_key != t_key {
                continue;
            }
            if entry.epoch_ms.abs_diff(rec.epoch_ms) <= WEAK_MATCH_TIME_TOLERANCE_MS
                && (entry.official_score - rec.summary.official_score).abs()
                    <= WEAK_MATCH_SCORE_TOLERANCE
            {
                t_candidates_for_o.entry(o_idx).or_default().push(t_idx);
                o_candidates_for_t.entry(t_idx).or_default().push(o_idx);
            }
        }
    }
    for (t_idx, o_list) in o_candidates_for_t {
        if o_list.len() == 1 {
            let o_idx = o_list[0];
            if !used_official[o_idx]
                && t_candidates_for_o
                    .get(&o_idx)
                    .is_some_and(|tl| tl.len() == 1 && tl[0] == t_idx)
            {
                attached_official[t_idx] = Some(o_idx);
                used_official[o_idx] = true;
            }
        }
    }

    let mut rows = Vec::with_capacity(telemetry.len() + official.len());
    for (t_idx, entry) in telemetry.iter().enumerate() {
        let badge = telemetry_badge(entry);
        let attached = attached_official[t_idx].map(|idx| &official[idx]);
        let evidence = RunEvidence {
            telemetry_path: Some(entry.path.clone()),
            perf_path: attached.and_then(|o| o.perf_path.clone()),
            csv_path: attached.and_then(|o| o.csv_path.clone()),
            has_replay_sidecar: has_companion_replay_sidecar(&entry.path),
        };
        let capabilities = compute_capabilities(badge, &evidence);
        rows.push(HistoryRunRow {
            id: RunId::Telemetry(entry.path.clone()),
            scenario_name: entry.scenario_name.clone(),
            scenario_key: normalize_scenario_key(&entry.scenario_name),
            epoch_ms: entry.epoch_ms,
            date_label: entry.date_label.clone(),
            date_day: entry.date_day.clone(),
            score: entry.official_score,
            accuracy_pct: Some(entry.accuracy_pct),
            kills_total: Some(entry.kills_total),
            avg_ttk_ms: (entry.avg_ttk_ms > 0.0).then_some(entry.avg_ttk_ms),
            duration_sec: (entry.duration_sec > 0.0).then_some(entry.duration_sec),
            cm_per_360: entry.cm_per_360,
            is_empty_run: entry.is_empty_run,
            is_synthetic: entry.is_synthetic,
            badge,
            evidence,
            capabilities,
            telemetry_index: Some(t_idx),
        });
    }

    for (o_idx, rec) in official.iter().enumerate() {
        if used_official[o_idx] {
            continue;
        }
        let badge = if rec.perf_path.is_some() {
            DisplaySourceBadge::OfficialPerf
        } else {
            DisplaySourceBadge::OfficialCsv
        };
        let evidence = RunEvidence {
            telemetry_path: None,
            perf_path: rec.perf_path.clone(),
            csv_path: rec.csv_path.clone(),
            has_replay_sidecar: false,
        };
        let capabilities = compute_capabilities(badge, &evidence);
        let acc = (rec.summary.official_shots_fired > 0).then_some(
            (rec.summary.official_shots_hit as f32 / rec.summary.official_shots_fired as f32)
                * 100.0,
        );
        let kills = rec
            .summary
            .official_kills_verified
            .then_some(rec.summary.official_kills);
        let is_empty_run = rec.summary.official_score <= 0.0
            && rec.summary.official_shots_fired == 0
            && rec.summary.official_kills == 0;
        let date_label = if rec.epoch_ms > 0 {
            format_epoch_ms_short_local(rec.epoch_ms)
        } else {
            "—".to_string()
        };
        let date_day = if rec.epoch_ms > 0 {
            format_epoch_ms_date_local(rec.epoch_ms)
        } else {
            String::new()
        };
        rows.push(HistoryRunRow {
            id: RunId::Official(rec.stem.clone()),
            scenario_name: rec.scenario_name.clone(),
            scenario_key: rec.scenario_key.clone(),
            epoch_ms: rec.epoch_ms,
            date_label,
            date_day,
            score: rec.summary.official_score,
            accuracy_pct: acc,
            kills_total: kills,
            avg_ttk_ms: None,
            duration_sec: (rec.summary.duration_sec > 0.0).then_some(rec.summary.duration_sec),
            cm_per_360: None,
            is_empty_run,
            is_synthetic: false,
            badge,
            evidence,
            capabilities,
            telemetry_index: None,
        });
    }

    rows.sort_by(|a, b| {
        b.epoch_ms
            .cmp(&a.epoch_ms)
            .then_with(|| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.id.cmp(&b.id))
    });
    rows
}

/// 计算指定项目的双轨 PB（全历史 PB vs 仅完整采集 PB）。
pub(crate) fn compute_dual_pb(rows: &[HistoryRunRow], scenario_key: &str) -> DualPbSummary {
    let pick_better = |cur: &mut Option<PbRecord>, row: &HistoryRunRow| {
        let replace = match cur {
            None => true,
            Some(prev) => {
                row.score > prev.score
                    || ((row.score - prev.score).abs() <= 1e-4 && row.epoch_ms > prev.epoch_ms)
            }
        };
        if replace {
            *cur = Some(PbRecord {
                run_id: row.id.clone(),
                score: row.score,
                epoch_ms: row.epoch_ms,
                is_complete: row.badge.is_complete(),
            });
        }
    };

    let mut summary = DualPbSummary::default();
    for row in rows {
        if row.scenario_key != scenario_key || row.is_empty_run || row.is_synthetic {
            continue;
        }
        if !row.score.is_finite() {
            continue;
        }
        pick_better(&mut summary.all_history_pb, row);
        if row.badge.is_complete() {
            pick_better(&mut summary.complete_pb, row);
        }
    }
    summary
}

#[derive(Debug, Clone)]
struct CachedOfficialPair {
    perf_meta: Option<(PathBuf, u64, u64)>,
    csv_meta: Option<(PathBuf, u64, u64)>,
    summary: Option<OfficialPerfSummary>,
    fallback_mtime: u64,
}

struct OfficialScanFinished {
    generation: u64,
    records: Vec<OfficialRunRecord>,
    new_cache: HashMap<String, CachedOfficialPair>,
    #[cfg(test)]
    decoded_files: usize,
}

fn stem_from_official_file(path: &Path) -> Option<(String, bool)> {
    let name = path.file_name()?.to_str()?;
    if let Some(stem) = name
        .strip_suffix(" Performance.perf")
        .or_else(|| name.strip_suffix(".perf"))
    {
        Some((stem.to_string(), true))
    } else if let Some(stem) = name
        .strip_suffix(" Stats.csv")
        .or_else(|| name.strip_suffix(" - Stats.csv"))
        .or_else(|| name.strip_suffix(".csv"))
    {
        Some((stem.to_string(), false))
    } else {
        None
    }
}

fn scan_official_dirs_incremental(
    perf_dir: &Path,
    stats_dir: &Path,
    prev_cache: &HashMap<String, CachedOfficialPair>,
) -> (Vec<OfficialRunRecord>, HashMap<String, CachedOfficialPair>, usize) {
    let mut grouped: BTreeMap<String, (Option<PathBuf>, Option<PathBuf>)> = BTreeMap::new();
    for (dir, is_perf) in [(perf_dir, true), (stats_dir, false)] {
        if let Ok(rd) = fs::read_dir(dir) {
            for entry in rd.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                if let Some((stem, file_is_perf)) = stem_from_official_file(&path) {
                    if file_is_perf != is_perf {
                        continue;
                    }
                    let slot = grouped.entry(stem).or_insert((None, None));
                    if is_perf {
                        slot.0 = Some(path);
                    } else {
                        slot.1 = Some(path);
                    }
                }
            }
        }
    }

    let mut next_cache: HashMap<String, CachedOfficialPair> = HashMap::new();
    let mut records = Vec::new();
    let mut decoded_files = 0usize;

    for (stem, (perf_opt, csv_opt)) in grouped {
        let perf_meta = perf_opt
            .as_deref()
            .and_then(|p| file_len_and_mtime(p).map(|(l, m)| (p.to_path_buf(), l, m)));
        let csv_meta = csv_opt
            .as_deref()
            .and_then(|p| file_len_and_mtime(p).map(|(l, m)| (p.to_path_buf(), l, m)));

        let (combined_summary, fallback_mtime) = if let Some(hit) = prev_cache
            .get(&stem)
            .filter(|c| c.perf_meta == perf_meta && c.csv_meta == csv_meta)
        {
            (hit.summary.clone(), hit.fallback_mtime)
        } else {
            let mut summary_opt: Option<OfficialPerfSummary> = None;
            let mut mtime_anchor = 0u64;
            if let Some((_, _, mtime)) = perf_meta {
                if let Some(ref perf_path) = perf_opt {
                    decoded_files += 1;
                    if let Ok(mut summary) = parse_perf_protobuf(perf_path) {
                        mtime_anchor = mtime;
                        if let Some(ref csv_path) = csv_opt {
                            decoded_files += 1;
                            let _ = enrich_from_stats_csv(csv_path, &mut summary);
                        }
                        summary_opt = Some(summary);
                    }
                }
            }
            if summary_opt.is_none() {
                if let Some((_, _, mtime)) = csv_meta {
                    if let Some(ref csv_path) = csv_opt {
                        decoded_files += 1;
                        if let Ok(summary) = parse_stats_csv_standalone(csv_path) {
                            mtime_anchor = mtime;
                            summary_opt = Some(summary);
                        }
                    }
                }
            }
            (summary_opt, mtime_anchor)
        };

        next_cache.insert(
            stem.clone(),
            CachedOfficialPair {
                perf_meta,
                csv_meta,
                summary: combined_summary.clone(),
                fallback_mtime,
            },
        );

        if let Some(summary) = combined_summary {
            let scenario_name = summary.scenario_name.clone();
            let scenario_key = normalize_scenario_key(&scenario_name);
            let epoch_ms = official_epoch_ms(&summary, fallback_mtime);
            let stem_tag20 = official_stem_tag20(&stem);
            records.push(OfficialRunRecord {
                stem,
                stem_tag20,
                scenario_name,
                scenario_key,
                epoch_ms,
                summary,
                perf_path: perf_opt,
                csv_path: csv_opt,
            });
        }
    }

    (records, next_cache, decoded_files)
}

/// 官方历史只读管理器：负责后台增量索引与 `.perf` 逐秒曲线按需 LRU 缓存。
#[derive(Default)]
pub(crate) struct OfficialHistoryManager {
    generation: u64,
    scanning: bool,
    pending_rx: Option<Receiver<OfficialScanFinished>>,
    file_cache: HashMap<String, CachedOfficialPair>,
    pub(crate) records: Vec<OfficialRunRecord>,
    timeline_lru: VecDeque<((PathBuf, u64), Result<PerfDecodedRun, String>)>,
    last_dirs: Option<(PathBuf, PathBuf)>,
    #[cfg(test)]
    last_decoded_files: usize,
}

impl OfficialHistoryManager {
    pub(crate) fn is_scanning(&self) -> bool {
        self.scanning
    }

    /// 清空当前官方记录与代次（如用户关闭“混排官方历史”或切换目录时调用）。
    pub(crate) fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.scanning = false;
        self.pending_rx = None;
        self.records.clear();
        self.timeline_lru.clear();
        self.last_dirs = None;
    }

    /// 启动一次非阻塞后台增量扫描。若目录切换则清空旧文件缓存。
    pub(crate) fn start_scan(&mut self, custom_game_dir: Option<&Path>) {
        let Some((perf_dir, stats_dir)) = resolve_kovaaks_score_dirs(custom_game_dir) else {
            self.clear();
            return;
        };
        let dirs = (perf_dir.clone(), stats_dir.clone());
        if self.last_dirs.as_ref() != Some(&dirs) {
            self.file_cache.clear();
            self.timeline_lru.clear();
            self.records.clear();
            self.last_dirs = Some(dirs);
        }
        self.generation = self.generation.wrapping_add(1);
        let gen = self.generation;
        let cache_snapshot = self.file_cache.clone();
        let (tx, rx) = mpsc::channel();
        self.pending_rx = Some(rx);
        self.scanning = true;

        thread::spawn(move || {
            let (records, new_cache, decoded_files) =
                scan_official_dirs_incremental(&perf_dir, &stats_dir, &cache_snapshot);
            let _ = tx.send(OfficialScanFinished {
                generation: gen,
                records,
                new_cache,
                #[cfg(test)]
                decoded_files,
            });
            #[cfg(not(test))]
            let _ = decoded_files;
        });
    }

    /// 轮询后台扫描结果；返回 `true` 表示 `records` 有更新，需要重建合并行缓存。
    pub(crate) fn poll_updates(&mut self) -> bool {
        let Some(ref rx) = self.pending_rx else {
            return false;
        };
        match rx.try_recv() {
            Ok(msg) => {
                self.pending_rx = None;
                self.scanning = false;
                if msg.generation != self.generation {
                    return false;
                }
                self.file_cache = msg.new_cache;
                self.records = msg.records;
                #[cfg(test)]
                {
                    self.last_decoded_files = msg.decoded_files;
                }
                true
            }
            Err(mpsc::TryRecvError::Empty) => false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending_rx = None;
                self.scanning = false;
                false
            }
        }
    }

    /// 按需读取并缓存单局 `.perf` 的逐秒曲线（最多缓存 24 局）。
    pub(crate) fn load_perf_timeline(&mut self, path: &Path) -> Result<PerfDecodedRun, String> {
        let mtime = file_len_and_mtime(path).map(|(_, m)| m).unwrap_or(0);
        let key = (path.to_path_buf(), mtime);
        if let Some(pos) = self.timeline_lru.iter().position(|(k, _)| k == &key) {
            let entry = self.timeline_lru.remove(pos).expect("valid index");
            let res = entry.1.clone();
            self.timeline_lru.push_front(entry);
            return res;
        }
        let decoded = parse_perf_protobuf_with_timeline(path);
        self.timeline_lru.push_front((key, decoded.clone()));
        while self.timeline_lru.len() > PERF_TIMELINE_LRU_CAP {
            self.timeline_lru.pop_back();
        }
        decoded
    }

    /// 返回当前已缓存路径集合，供测试验证热刷新不重复解码。
    #[allow(dead_code)]
    pub(crate) fn known_cached_files(&self) -> HashSet<PathBuf> {
        self.file_cache
            .values()
            .flat_map(|c| {
                c.perf_meta
                    .as_ref()
                    .map(|(p, _, _)| p.clone())
                    .into_iter()
                    .chain(c.csv_meta.as_ref().map(|(p, _, _)| p.clone()))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::data::ScenarioCategory;
    use crate::temp_util::StagingTempDir;

    fn mk_telemetry(
        path: &str,
        scenario: &str,
        epoch_ms: u64,
        score: f32,
        is_backfill: bool,
        is_incomplete: bool,
    ) -> SessionSummaryEntry {
        let p = PathBuf::from(path);
        let file_name = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        SessionSummaryEntry {
            path: p,
            file_name,
            scenario_name: scenario.to_string(),
            scenario_hash: "hash".to_string(),
            timestamp_utc: "2026-12-10T10:00:00Z".to_string(),
            epoch_ms,
            date_label: "12-10 18:00".to_string(),
            date_day: "2026-12-10".to_string(),
            category: ScenarioCategory::Static,
            coordinate_system: if is_backfill {
                "backfilled_rawinput_only_no_3d_target_pos".to_string()
            } else {
                "view_aligned_target_plane_normalized_uv".to_string()
            },
            is_backfill,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete,
            official_score: score,
            accuracy_pct: 82.0,
            kills_total: 40,
            avg_ttk_ms: 420.0,
            on_target_initial_pct: 60.0,
            overshoot_pct: 12.0,
            ldlj: -6.5,
            path_eff_pct: 90.0,
            max_on_target_streak_ms: 0.0,
            modified_epoch_secs: epoch_ms / 1000,
            duration_sec: 60.0,
            cm_per_360: Some(34.6),
        }
    }

    fn mk_official(
        stem: &str,
        scenario: &str,
        epoch_ms: u64,
        score: f32,
        has_perf: bool,
        has_csv: bool,
    ) -> OfficialRunRecord {
        OfficialRunRecord {
            stem: stem.to_string(),
            stem_tag20: official_stem_tag20(stem),
            scenario_name: scenario.to_string(),
            scenario_key: normalize_scenario_key(scenario),
            epoch_ms,
            summary: OfficialPerfSummary {
                perf_file_matched: has_perf,
                scenario_name: scenario.to_string(),
                duration_sec: 60.0,
                official_shots_fired: 100,
                official_shots_hit: 80,
                official_kills: 35,
                official_kills_verified: true,
                official_score: score,
                ..Default::default()
            },
            perf_path: has_perf.then(|| PathBuf::from(format!("C:/perfs/{stem}.perf"))),
            csv_path: has_csv.then(|| PathBuf::from(format!("C:/stats/{stem} - Stats.csv"))),
        }
    }

    #[test]
    fn strong_tag20_merge_attaches_perf_without_duplication() {
        let stem = "1wall 6targets small - Challenge - 2026.12.10-18.00.00";
        let tag = official_stem_tag20(stem);
        let tel_path = format!("D:/sessions/1wall_6targets_small_{tag}_1765360800.json");
        let t = vec![mk_telemetry(
            &tel_path,
            "1wall 6targets small",
            1_765_360_800_000,
            115.0,
            false,
            false,
        )];
        let o = vec![mk_official(
            stem,
            "1wall 6targets small",
            1_765_360_805_000,
            115.0,
            true,
            true,
        )];
        let rows = merge_history_rows(&t, &o);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].badge, DisplaySourceBadge::Complete);
        assert!(rows[0].evidence.perf_path.is_some());
        assert!(rows[0].capabilities.perf_curve.is_ok());
        assert!(rows[0].capabilities.diagnostics_3d.is_ok());
    }

    #[test]
    fn weak_match_unique_vs_ambiguous_preservation() {
        // 唯一 1:1 容差内应合并
        let t_unique = vec![mk_telemetry(
            "D:/sessions/legacy_a.json",
            "Pasu",
            1_700_000_000_000,
            90.0,
            false,
            false,
        )];
        let o_unique = vec![mk_official(
            "Pasu - 1",
            "Pasu",
            1_700_000_010_000,
            90.4,
            true,
            false,
        )];
        assert_eq!(merge_history_rows(&t_unique, &o_unique).len(), 1);

        // 同分同项目多候选（歧义）不得强行吞并
        let t_amb = vec![
            mk_telemetry(
                "D:/sessions/legacy_1.json",
                "Pasu",
                1_700_000_000_000,
                90.0,
                false,
                false,
            ),
            mk_telemetry(
                "D:/sessions/legacy_2.json",
                "Pasu",
                1_700_000_002_000,
                90.0,
                false,
                false,
            ),
        ];
        let o_amb = vec![mk_official(
            "Pasu - amb",
            "Pasu",
            1_700_000_001_000,
            90.0,
            true,
            false,
        )];
        let merged = merge_history_rows(&t_amb, &o_amb);
        assert_eq!(merged.len(), 3, "存在歧义时必须保留独立记录避免误吞");
    }

    #[test]
    fn capabilities_matrix_enforces_honest_degradation_across_all_five_badges() {
        let c_complete = compute_capabilities(
            DisplaySourceBadge::Complete,
            &RunEvidence {
                telemetry_path: Some(PathBuf::from("a.json")),
                perf_path: Some(PathBuf::from("a.perf")),
                csv_path: None,
                has_replay_sidecar: false,
            },
        );
        assert!(c_complete.diagnostics_3d.is_ok());
        assert_eq!(
            c_complete.replay_3d,
            Err(FeatureUnavailableReason::MissingReplaySidecar)
        );

        let c_backfill = compute_capabilities(
            DisplaySourceBadge::RawInputBackfill,
            &RunEvidence::default(),
        );
        assert_eq!(
            c_backfill.diagnostics_3d,
            Err(FeatureUnavailableReason::RawInputBackfillOnly)
        );
        assert_eq!(
            c_backfill.replay_3d,
            Err(FeatureUnavailableReason::RawInputBackfillOnly)
        );

        let c_perf = compute_capabilities(
            DisplaySourceBadge::OfficialPerf,
            &RunEvidence {
                perf_path: Some(PathBuf::from("o.perf")),
                ..Default::default()
            },
        );
        assert!(c_perf.perf_curve.is_ok());
        assert_eq!(
            c_perf.diagnostics_3d,
            Err(FeatureUnavailableReason::OfficialPerfOnly)
        );

        let c_csv = compute_capabilities(
            DisplaySourceBadge::OfficialCsv,
            &RunEvidence {
                csv_path: Some(PathBuf::from("o.csv")),
                ..Default::default()
            },
        );
        assert_eq!(
            c_csv.perf_curve,
            Err(FeatureUnavailableReason::OfficialCsvOnly)
        );
        assert_eq!(
            c_csv.timeline_inspector,
            Err(FeatureUnavailableReason::OfficialCsvOnly)
        );

        let c_inc = compute_capabilities(
            DisplaySourceBadge::IncompleteTelemetry,
            &RunEvidence::default(),
        );
        assert!(c_inc.timeline_inspector.is_ok());
        assert_eq!(
            c_inc.replay_3d,
            Err(FeatureUnavailableReason::MissingReplaySidecar)
        );
    }

    #[test]
    fn dual_pb_separates_all_history_from_complete_telemetry() {
        let t = vec![mk_telemetry(
            "D:/sessions/complete.json",
            "1wall 6targets small",
            1_700_000_000_000,
            110.0,
            false,
            false,
        )];
        let o = vec![mk_official(
            "high_official",
            "1wall 6targets small",
            1_700_000_100_000,
            135.0,
            true,
            false,
        )];
        let rows = merge_history_rows(&t, &o);
        let pb = compute_dual_pb(&rows, "1wall 6targets small");
        assert!((pb.all_history_pb.as_ref().unwrap().score - 135.0).abs() < 1e-4);
        assert!((pb.complete_pb.as_ref().unwrap().score - 110.0).abs() < 1e-4);
    }

    #[test]
    fn incremental_scan_skips_unchanged_and_corrupt_files() {
        let tmp = StagingTempDir::with_prefix("kw-off-scan-").unwrap();
        let perf_dir = tmp.path().join("performances");
        let stats_dir = tmp.path().join("stats");
        fs::create_dir_all(&perf_dir).unwrap();
        fs::create_dir_all(&stats_dir).unwrap();

        // 构造真实 KovaaK's 配对文件：`... Performance.perf` + `... Stats.csv`
        let pair_stem = "1wall 6targets small - Challenge - 2026.12.10-18.00.00";
        let mut header = Vec::new();
        header.push((1 << 3) | 2);
        let scen = b"1wall 6targets small";
        header.push(scen.len() as u8);
        header.extend_from_slice(scen);
        let mut perf_blob = Vec::new();
        perf_blob.push((1 << 3) | 2);
        perf_blob.push(header.len() as u8);
        perf_blob.extend_from_slice(&header);
        fs::write(perf_dir.join(format!("{pair_stem} Performance.perf")), &perf_blob).unwrap();
        fs::write(
            stats_dir.join(format!("{pair_stem} Stats.csv")),
            "Scenario,1wall 6targets small\nScore,123.0\nKills,20\nHit Count,20\nMiss Count,5\nPause Count,1\nPause Duration,2.0\nFight Time,60.0\n",
        )
        .unwrap();

        fs::write(
            stats_dir.join("Run1 - Stats.csv"),
            "Scenario,Pasu\nScore,77.0\nKills,15\nHit Count,15\nMiss Count,5\nFight Time,60.0\n",
        )
        .unwrap();
        fs::write(perf_dir.join("Corrupt.perf"), [0xff, 0xff, 0x00]).unwrap();

        let (r1, cache1, dec1) = scan_official_dirs_incremental(&perf_dir, &stats_dir, &HashMap::new());
        assert_eq!(r1.len(), 2);
        let paired = r1.iter().find(|r| r.stem == pair_stem).expect("应配对同一 stem");
        assert!(paired.perf_path.is_some());
        assert!(paired.csv_path.is_some());
        assert!((paired.summary.official_score - 123.0).abs() < 1e-4);
        assert_eq!(paired.summary.pauses, Some((1, 2.0)));
        assert_eq!(dec1, 4);

        let (r2, _cache2, dec2) = scan_official_dirs_incremental(&perf_dir, &stats_dir, &cache1);
        assert_eq!(r2.len(), 2);
        assert_eq!(dec2, 0, "未变更文件的热刷新不得重复解码（含配对 Stats.csv）");
    }
}
