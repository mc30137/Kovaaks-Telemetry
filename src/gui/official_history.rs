//! 官方历史记录只读索引、强弱证据去重与能力矩阵（`src/gui/official_history.rs`）。
//!
//! 设计铁律：
//! 1. **类型级隔离**：绝不向 `Vec<SessionSummaryEntry>` 塞入官方记录，官方成绩在编译期
//!    无法进入 Rating、SensLab、AI Coach 导出/账本或 `delete_sessions_from_ai_coach` 删除链。
//! 2. **只读且可丢弃**：后台增量扫描仅读取 `performances/` 与 `stats/`，按 `(path, len, mtime)` 缓存，
//!    单文件损坏或被游戏锁定时跳过且不阻塞全列表；切换根目录或关闭混排开关时通过 `generation` 丢弃过期结果。
//! 3. **时区统一口径**：底层排序与跨源去重统一走 UTC `epoch_ms`；UI 展示与自然日筛选统一走本地日。

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use super::official_detail::pb;
use std::sync::Arc;

use crate::collector::perf_watcher::{
    read_history_csv, parse_perf_protobuf_inner, parse_perf_protobuf_with_timeline,
    parse_stats_csv_standalone, resolve_kovaaks_score_dirs, PerfDecodedRun,
};
use crate::gui::data::{
    format_epoch_ms_short_local, normalize_scenario_key,
    parse_timestamp_utc_to_epoch_ms, ReplaySnapshot, SessionSummaryEntry,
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
    pub(crate) had_pause: bool,
}

/// 功能不可用的诚实原因（严禁伪造数据）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FeatureUnavailableReason {
    OfficialPerfOnly,
    OfficialCsvOnly,
    RawInputBackfillOnly,
    #[allow(dead_code, reason = "保留旧完整性降级文案分支及覆盖该分支的回归")]
    IncompleteTelemetry,
    MissingReplaySidecar,
    NoPerfTimeline,
    UnverifiedOfficialLink,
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
    #[allow(dead_code, reason = "保留历史行与源遥测切片的关联索引，不作为官方文件身份")]
    pub(crate) telemetry_index: Option<usize>,
}

impl HistoryRunRow {
    /// A weak 1:1 match is sufficient to group a list entry, not to attribute a
    /// score/accuracy timeline (or its historical PB) to a telemetry session.
    pub(crate) fn chart_perf_path(&self) -> Option<&Path> {
        self.capabilities.perf_curve.ok()?;
        self.evidence.perf_path.as_deref()
    }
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
    pub(crate) verified_sectors: u8,
    pub(crate) score_trace: Option<super::score_sectors::ScoreTrace>,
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

fn telemetry_badge(entry: &SessionSummaryEntry) -> DisplaySourceBadge {
    if entry.is_backfill {
        DisplaySourceBadge::RawInputBackfill
    } else if entry.is_incomplete {
        DisplaySourceBadge::IncompleteTelemetry
    } else {
        DisplaySourceBadge::Complete
    }
}

/// 仅适用于前后都没有官方记录的快照。按上次排序后保留的源索引核对，
/// 不依赖哈希无碰撞；场景名相同则归一化键也必相同。
pub(super) fn telemetry_rows_unchanged(
    rows: &[HistoryRunRow],
    sessions: &[SessionSummaryEntry],
    replays: &mut ReplaySnapshot,
) -> bool {
    rows.len() == sessions.len() && rows.iter().all(|row| {
        let Some(entry) = row.telemetry_index.and_then(|i| sessions.get(i)) else {
            return false;
        };
        let score = if entry.score_known { entry.official_score } else { f32::NAN };
        let accuracy = (!entry.is_empty_run && (0.0..=100.0).contains(&entry.accuracy_pct))
            .then_some(entry.accuracy_pct);
        matches!(&row.id, RunId::Telemetry(p) if p.as_os_str() == entry.path.as_os_str())
            && row.epoch_ms == entry.epoch_ms
            && row.scenario_name == entry.scenario_name
            && row.date_label == entry.date_label
            && row.date_day == entry.date_day
            && row.score.to_bits() == score.to_bits()
            && row.accuracy_pct.map(f32::to_bits) == accuracy.map(f32::to_bits)
            && row.kills_total == Some(entry.kills_total)
            && row.avg_ttk_ms.map(f32::to_bits) == (entry.avg_ttk_ms > 0.).then(|| entry.avg_ttk_ms.to_bits())
            && row.duration_sec.map(f64::to_bits) == (entry.duration_sec > 0.).then(|| entry.duration_sec.to_bits())
            && row.cm_per_360.map(f32::to_bits) == entry.cm_per_360.map(f32::to_bits)
            && row.is_empty_run == entry.is_empty_run
            && row.is_synthetic == entry.is_synthetic
            && row.badge == telemetry_badge(entry)
            && row.evidence.had_pause == entry.had_pause
            && row.evidence.has_replay_sidecar == replays.has_companion(&entry.path)
    })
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

/// 扫描与曲线缓存共用同一份文件指纹；写入同一秒内完成也要使旧的解析失败失效。
pub(crate) type OfficialFileKey = (PathBuf, u64, Duration);

pub(crate) fn official_file_key(path: &Path) -> Option<OfficialFileKey> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).unwrap_or_default();
    Some((path.to_path_buf(), meta.len(), mtime))
}

/// 将本地遥测列表与官方记录按「强关联优先、弱容差唯一 1:1 兜底」合并为统一只读列表。
pub(crate) fn merge_history_rows(
    telemetry: &[SessionSummaryEntry],
    official: &[OfficialRunRecord],
) -> Vec<HistoryRunRow> {
    merge_with_replays(telemetry, official, ReplaySnapshot::default())
}

// 只区分无候选、唯一候选与歧义。即使某一端已歧义，另一端仍要计入该候选。
fn claim<K: Eq + std::hash::Hash>(map: &mut HashMap<K, Option<usize>>, key: K, index: usize) {
    map.entry(key).and_modify(|v| *v = None).or_insert(Some(index));
}

fn match_official(
    telemetry: &[SessionSummaryEntry],
    keys: &[String],
    official: &[OfficialRunRecord],
    used_official: &mut [bool],
) -> Vec<Option<(usize, bool)>> {
    if official.is_empty() || telemetry.is_empty() {
        return Vec::new();
    }
    let mut attached = vec![None; telemetry.len()];

    // The archived report name is {scenario}_{official stem tag}_{epoch}.json.
    // Check the exact field (not an arbitrary substring of the scenario name)
    // and uniqueness in BOTH directions. Duplicate imports must not inherit a
    // curve based on filesystem enumeration order.
    let mut official_tags = HashMap::new();
    for (oi, rec) in official.iter().enumerate() {
        claim(&mut official_tags, (rec.scenario_key.as_str(), rec.stem_tag20.as_str()), oi);
    }
    let mut claims = HashMap::new();
    for (ti, entry) in telemetry.iter().enumerate().filter(|(_, v)| !v.is_synthetic) {
        let Some((prefix, epoch)) = Path::new(&entry.file_name)
            .file_stem()
            .and_then(|v| v.to_str())
            .and_then(|v| v.rsplit_once('_')) else { continue };
        if epoch.is_empty() || !epoch.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Some((_, tag)) = prefix.rsplit_once('_') else { continue };
        if let Some(&Some(oi)) = official_tags.get(&(keys[ti].as_str(), tag)) {
            claim(&mut claims, oi, ti);
        }
    }
    for (oi, claimant) in claims {
        if let Some(ti) = claimant {
            attached[ti] = Some((oi, true));
            used_official[oi] = true;
        }
    }

    // 2) 弱匹配：仅对未强匹配记录按 (场景名, ±15s, ±0.5 分) 做唯一 1:1 兜底；歧义保留独立
    let mut t_candidates_for_o = HashMap::new();
    let mut o_candidates_for_t = HashMap::new();
    // Look up only the matching scenario and time band. Still collect every
    // candidate in both directions: two plausible matches remain ambiguous.
    let mut by_scenario: HashMap<&str, Vec<(u64, usize)>> = HashMap::new();
    for (idx, rec) in official.iter().enumerate().filter(|(idx, _)| !used_official[*idx]) {
        by_scenario.entry(&rec.scenario_key).or_default().push((rec.epoch_ms, idx));
    }
    for entries in by_scenario.values_mut() { entries.sort_unstable(); }
    for (t_idx, entry) in telemetry.iter().enumerate() {
        if attached[t_idx].is_some() || entry.is_synthetic || !entry.score_known {
            continue;
        }
        let Some(candidates) = by_scenario.get(keys[t_idx].as_str()) else { continue };
        let start = entry.epoch_ms.saturating_sub(WEAK_MATCH_TIME_TOLERANCE_MS);
        let end = entry.epoch_ms.saturating_add(WEAK_MATCH_TIME_TOLERANCE_MS);
        let lo = candidates.partition_point(|&(at, _)| at < start);
        let hi = candidates.partition_point(|&(at, _)| at <= end);
        for &(_, o_idx) in &candidates[lo..hi] {
            let rec = &official[o_idx];
            if (entry.official_score - rec.summary.official_score).abs() <= WEAK_MATCH_SCORE_TOLERANCE {
                claim(&mut t_candidates_for_o, o_idx, t_idx);
                claim(&mut o_candidates_for_t, t_idx, o_idx);
            }
        }
    }
    for (t_idx, candidate) in o_candidates_for_t {
        if let Some(o_idx) = candidate {
            if !used_official[o_idx] && t_candidates_for_o.get(&o_idx) == Some(&Some(t_idx)) {
                attached[t_idx] = Some((o_idx, false));
                used_official[o_idx] = true;
            }
        }
    }

    attached
}

pub(super) fn merge_with_replays(
    telemetry: &[SessionSummaryEntry],
    official: &[OfficialRunRecord],
    mut replays: ReplaySnapshot,
) -> Vec<HistoryRunRow> {
    let keys: Vec<_> = telemetry.iter().map(|e| normalize_scenario_key(&e.scenario_name)).collect();
    let mut used_official = vec![false; official.len()];
    let links = match_official(telemetry, &keys, official, &mut used_official);
    let mut rows = Vec::with_capacity(telemetry.len() + official.len());
    for (t_idx, (entry, scenario_key)) in telemetry.iter().zip(keys).enumerate() {
        let badge = telemetry_badge(entry);
        let link = links.get(t_idx).copied().flatten();
        let attached = link.map(|(idx, _)| &official[idx]);
        let strong = matches!(link, Some((_, true)));
        let evidence = RunEvidence {
            telemetry_path: Some(entry.path.clone()),
            perf_path: attached.and_then(|o| o.perf_path.clone()),
            csv_path: attached.and_then(|o| o.csv_path.clone()),
            has_replay_sidecar: replays.has_companion(&entry.path),
            had_pause: entry.had_pause || (strong && attached.is_some_and(|r| r.summary.has_pause())),
        };
        let mut capabilities = compute_capabilities(badge, &evidence);
        if evidence.perf_path.is_some() && !strong {
            capabilities.perf_curve = Err(FeatureUnavailableReason::UnverifiedOfficialLink);
        }
        rows.push(HistoryRunRow {
            id: RunId::Telemetry(entry.path.clone()),
            scenario_name: entry.scenario_name.clone(),
            scenario_key,
            epoch_ms: entry.epoch_ms,
            date_label: entry.date_label.clone(),
            date_day: entry.date_day.clone(),
            score: if entry.score_known { entry.official_score } else { f32::NAN },
            accuracy_pct: (!entry.is_empty_run && (0.0..=100.0).contains(&entry.accuracy_pct)).then_some(entry.accuracy_pct),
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
            had_pause: rec.summary.has_pause(),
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
        // 短标签由同一次本地时间转换生成，年份可能超过四位。
        let date_day = date_label.split_once(' ').map_or_else(String::new, |(d, _)| d.to_owned());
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
            .then_with(|| match (a.score.is_finite(), b.score.is_finite()) {
                // Unknown scores form one class after finite scores. Keep ±0 tied.
                (true, true) if a.score != b.score => b.score.total_cmp(&a.score),
                (finite_a, finite_b) => finite_b.cmp(&finite_a),
            })
            .then_with(|| a.id.cmp(&b.id))
    });
    rows
}

/// 计算指定项目的双轨 PB（全历史 PB vs 仅完整采集 PB）。
pub(crate) fn compute_dual_pb<'a>(rows: impl IntoIterator<Item = &'a HistoryRunRow>, scenario_key: &str) -> DualPbSummary {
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
        if row.scenario_key != scenario_key || row.is_empty_run || row.is_synthetic || row.evidence.had_pause {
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
    pb_evidence: pb::Evidence,
    chart_pair: ChartPair,
    perf_meta: Option<OfficialFileKey>,
    csv_meta: Option<OfficialFileKey>,
    summary: Option<OfficialPerfSummary>,
    verified_sectors: u8,
    score_trace: Option<super::score_sectors::ScoreTrace>,
    fallback_mtime: u64,
}

#[derive(Debug,Default,Clone,Copy)]
struct ChartPair {
    end: Option<f64>,
    paused: bool,
    score_conflict:bool,
    fired_conflict:bool,
    hits_conflict:bool,
    reconciled_counts_no_pause:bool,
}

struct OfficialScanFinished {
    pb_index: Arc<pb::Index>,
    generation: u64,
    records: Vec<OfficialRunRecord>,
    new_cache: HashMap<String, CachedOfficialPair>,
    #[cfg(test)]
    decoded_files: usize,
}

fn official_perf_stem(name: &str) -> Option<&str> {
    name.strip_suffix(" Performance.perf").or_else(|| name.strip_suffix(".perf"))
}

fn stem_from_official_file(path: &Path) -> Option<(String, bool)> {
    let name = path.file_name()?.to_str()?;
    if let Some(stem) = official_perf_stem(name) {
        Some((stem.to_string(), true))
    } else {
        name.strip_suffix(" Stats.csv")
            .or_else(|| name.strip_suffix(" - Stats.csv"))
            .or_else(|| name.strip_suffix(".csv"))
            .map(|stem| (stem.to_string(), false))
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
        let mut pb_evidence = pb::Evidence::default();
        let perf_meta = perf_opt.as_deref().and_then(official_file_key);
        let csv_meta = csv_opt.as_deref().and_then(official_file_key);

        let (combined_summary, fallback_mtime, verified_sectors, score_trace, chart_pair) = if let Some(hit) = prev_cache
            .get(&stem)
            .filter(|c| c.perf_meta == perf_meta && c.csv_meta == csv_meta)
        {
            pb_evidence = hit.pb_evidence;
            (hit.summary.clone(), hit.fallback_mtime, hit.verified_sectors, hit.score_trace.clone(),hit.chart_pair)
        } else {
            let mut summary_opt: Option<OfficialPerfSummary> = None;
            let mut verified_sectors = 0;
            let mut score_trace = None;
            let mut chart_pair=ChartPair::default();
            let mut mtime_anchor = 0u64;
            if let Some((_, _, mtime)) = perf_meta {
                if let Some(ref perf_path) = perf_opt {
                    decoded_files += 1;
                    if let Ok(decoded) = parse_perf_protobuf_inner(perf_path, csv_meta.is_some()) {
                        pb_evidence = pb::Evidence::from_decoded(&decoded);
                        let mut summary = decoded.summary.clone();
                        mtime_anchor = mtime.as_secs();
                        if let Some(ref csv_path) = csv_opt {
                            decoded_files += 1;
                            if let Ok(proof) = read_history_csv(csv_path, &mut summary, decoded.minute_clock) {
                                pb_evidence.witness(&decoded, &proof);
                                chart_pair=ChartPair {
                                    end: decoded.chart_clock.verified_end(&proof),
                                    paused: summary.has_pause(),
                                    score_conflict: !proof.chart_score_matches,
                                    fired_conflict: proof.chart_fired_conflict,
                                    hits_conflict: proof.chart_hits_conflict,
                                    reconciled_counts_no_pause: proof.reconciled_counts_no_pause
                                        && proof.chart_hash_matches
                                        && proof.chart_no_pause,
                                };
                                verified_sectors = proof.kill_sectors;
                                score_trace = super::score_sectors::ScoreTrace::verified(&decoded, &proof, summary.official_score);
                            }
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
                            mtime_anchor = mtime.as_secs();
                            summary_opt = Some(summary);
                        }
                    }
                }
            }
            (summary_opt, mtime_anchor, verified_sectors, score_trace,chart_pair)
        };

        next_cache.insert(
            stem.clone(),
            CachedOfficialPair {
                pb_evidence,
                chart_pair, perf_meta,
                csv_meta,
                summary: combined_summary.clone(),
                verified_sectors,
                score_trace: score_trace.clone(),
                fallback_mtime,
            },
        );

        if let Some(summary) = combined_summary {
            let scenario_name = summary.scenario_name.clone();
            let scenario_key = normalize_scenario_key(&scenario_name);
            let epoch_ms = official_epoch_ms(&summary, fallback_mtime);
            let stem_tag20 = official_stem_tag20(&stem);
            records.push(OfficialRunRecord {
                verified_sectors,
                score_trace,
                stem,
                stem_tag20,
                scenario_name,
                scenario_key,
                epoch_ms,
                // 仅 CSV 解析成功时，不能因同名 .perf 恰好存在就宣称有曲线。
                perf_path: perf_opt.filter(|_| summary.perf_file_matched),
                summary,
                csv_path: csv_opt,
            });
        }
    }

    (records, next_cache, decoded_files)
}

/// 官方历史只读管理器：负责后台增量索引与 `.perf` 逐秒曲线按需 LRU 缓存。
#[derive(Default)]
pub(crate) struct OfficialHistoryManager {
    pb_cache: pb::Cache,
    generation: u64,
    scanning: bool,
    pending_rx: Option<Receiver<OfficialScanFinished>>,
    file_cache: HashMap<String, CachedOfficialPair>,
    pub(crate) records: Vec<OfficialRunRecord>,
    timeline_lru: VecDeque<(OfficialFileKey, Result<PerfDecodedRun, String>)>,
    last_dirs: Option<(PathBuf, PathBuf)>,
    #[cfg(test)]
    last_decoded_files: usize,
}

impl OfficialHistoryManager {
    pub(crate) fn prior_accuracy(&mut self, path:&Path) -> Option<Arc<pb::PriorAccuracy>> {
        if self.scanning { return None }
        self.pb_cache.get(path)
    }

    pub(crate) fn is_scanning(&self) -> bool {
        self.scanning
    }

    /// 清空当前官方记录与代次（如用户关闭“混排官方历史”或切换目录时调用）。
    pub(crate) fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.scanning = false;
        self.pending_rx = None;
        self.pb_cache.install(Default::default());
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
            self.pb_cache.install(Default::default());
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
            let pb_index=Arc::new(pb::Index::new(records.iter().filter_map(|r| {
                let pair=new_cache.get(&r.stem)?;
                Some(pb::Row { scenario:r.scenario_key.clone(), hash:r.summary.scenario_hash.clone(),
                    score:r.summary.official_score, ev:pair.pb_evidence.with_pause(r.summary.has_pause()), stem:r.stem.clone(),
                    perf:pair.perf_meta.clone(), csv:pair.csv_meta.clone() })
            }).collect()));
            let _ = tx.send(OfficialScanFinished {
                pb_index,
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
                self.pb_cache.install(msg.pb_index);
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

    /// Scan order is unique and sorted by official stem (BTreeMap). Verify the
    /// complete path as well: identical basenames in different roots are not proof.
    pub(crate) fn chart_record(&self, path: &Path) -> Option<&OfficialRunRecord> {
        let stem = official_perf_stem(path.file_name()?.to_str()?)?;
        let i = self.records.partition_point(|r| r.stem.as_str() < stem);
        let r = self.records.get(i)?;
        (r.stem == stem && r.perf_path.as_deref() == Some(path)
            && !self.records.get(i + 1).is_some_and(|next| next.stem == stem)).then_some(r)
    }

    /// 按需读取并缓存单局 `.perf` 的逐秒曲线（最多缓存 24 局）。
    pub(crate) fn load_perf_timeline(&mut self, path: &Path) -> Result<PerfDecodedRun, String> {
        let Some(key) = official_file_key(path) else {
            return parse_perf_protobuf_with_timeline(path);
        };
        let mut decoded = if let Some(pos) = self.timeline_lru.iter().position(|(k, _)| k == &key) {
            let entry = self.timeline_lru.remove(pos).expect("valid index");
            let res = entry.1.clone();
            self.timeline_lru.push_front(entry);
            res
        } else {
            let res = parse_perf_protobuf_with_timeline(path);
            self.timeline_lru.push_front((key.clone(), res.clone()));
            self.timeline_lru.truncate(PERF_TIMELINE_LRU_CAP);
            res
        }?;
        // Bind the chart to this decoded file and the latest indexed CSV pair.
        // Never cache the pairing certificate with the .perf alone.
        if let Some(pair) = stem_from_official_file(path).and_then(|(stem,_)| self.file_cache.get(&stem))
            .filter(|p|p.perf_meta.as_ref()==Some(&key) && p.csv_meta.as_ref().is_some_and(|k|
                official_file_key(&k.0).as_ref()==Some(k))) {
            decoded.chart_clock.verified_end_s=pair.chart_pair.end;
            decoded.chart_clock.paused |= pair.chart_pair.paused;
            if let Some(summary) = &pair.summary {
                decoded.summary.pauses = summary.pauses;
                decoded.summary.pause_detected |= summary.has_pause();
            }
            decoded.chart_clock.score_clock_ok &= !pair.chart_pair.score_conflict;
            decoded.chart_clock.fired_conflict=pair.chart_pair.fired_conflict;
            decoded.chart_clock.hits_conflict=pair.chart_pair.hits_conflict;
            decoded.chart_clock.counts_reconciled_no_pause =
                pair.chart_pair.reconciled_counts_no_pause;
        }
        use crate::collector::perf_watcher::TickCoverage;
        if decoded.tick_coverage == TickCoverage::Unverified {
            let pair = stem_from_official_file(path).and_then(|(stem, _)| self.file_cache.get(&stem));
            if pair.is_some_and(|p| p.perf_meta.as_ref() == Some(&key)
                && p.score_trace.as_ref().is_some_and(|t| t.reconciled_ticks()))
            {
                decoded.tick_coverage = TickCoverage::Reconciled;
            }
        }
        Ok(decoded)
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
            goal_evidence: None,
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
            had_pause: false,
            score_known: true,
            official_score: score,
            accuracy_pct: 82.0,
            kills_total: 40,
            avg_ttk_ms: 420.0,
            on_target_initial_pct: 60.0,
            overshoot_pct: 12.0,
            ldlj: -6.5,
            path_eff_pct: 90.0,
            max_on_target_streak_ms: 0.0,
            sector_settings: None,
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
            verified_sectors: 0,
            score_trace: None,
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
    fn w5_replay_snapshot_matches_path_is_file_and_source_order() {
        let tmp = StagingTempDir::with_prefix("kw-sidecars-").unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        fs::create_dir_all(a.join("folder.replay.json")).unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(a.join("mix.REPLAY.JSON"), b"{").unwrap();
        fs::write(a.join("Foo.json.replay.json"), b"{}").unwrap();
        fs::write(b.join("Foo.replay.json"), b"{}").unwrap();
        fs::write(b.join("中文.v1.replay.json"), b"{}").unwrap();
        let mut sessions: Vec<_> = [
            a.join("Foo.json"), a.join("folder.json"), a.join("Mix.JSON"),
            b.join("Foo.json"), b.join("中文.v1.json"),
        ].iter().map(|path| {
            mk_telemetry(path.to_str().unwrap(), "Ä (Live Capture)", 1000, 0., false, false)
        }).collect();
        sessions[0].score_known = false;
        let rows = merge_history_rows(&sessions, &[]);
        for row in &rows {
            let entry = &sessions[row.telemetry_index.unwrap()];
            let actual = entry.path.with_extension("replay.json").is_file();
            assert_eq!(row.scenario_key, "ä");
            assert_eq!(row.evidence.has_replay_sidecar, actual);
            assert_eq!(row.capabilities.replay_3d.is_ok(), actual);
        }
        let unchanged = |s: &[SessionSummaryEntry]| {
            telemetry_rows_unchanged(&rows, s, &mut ReplaySnapshot::default())
        };
        assert!(unchanged(&sessions));
        sessions.swap(1, 2);
        assert!(!unchanged(&sessions));
        sessions.swap(1, 2);
        sessions[1].official_score = -0.;
        assert!(!unchanged(&sessions));
        sessions[1].official_score = 0.;
        sessions[1].cm_per_360 = Some(34.6_f32.next_up());
        assert!(!unchanged(&sessions));
        sessions[1].cm_per_360 = Some(34.6);
        assert!(unchanged(&sessions));
        fs::remove_file(b.join("Foo.replay.json")).unwrap();
        assert!(!unchanged(&sessions));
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
    fn weak_zero_score_needs_provenance_but_verified_zero_can_pair() {
        let mut t = mk_telemetry("legacy.json", "Pasu", 100_000, 0., false, false);
        let o = mk_official("official", "Pasu", 101_000, 0., true, false);
        t.score_known = false;
        let missing = merge_history_rows(std::slice::from_ref(&t), std::slice::from_ref(&o));
        assert_eq!(missing.len(), 2);
        assert!(missing.iter().find(|r| matches!(r.id, RunId::Telemetry(_))).unwrap().score.is_nan());
        t.score_known = true;
        let verified = merge_history_rows(&[t], &[o]);
        assert_eq!(verified.len(), 1);
        assert_eq!(verified[0].score, 0.);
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
                had_pause: false,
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
    fn paused_runs_never_set_history_pb() {
        let normal = mk_telemetry("normal.json", "Test", 1000, 111.0, false, false);
        let mut paused = mk_telemetry("paused.json", "Test", 2000, 200.0, false, false);
        paused.had_pause = true;
        let mut official = mk_official("paused_official", "Test", 3000, 300.0, true, false);
        official.summary.pauses = Some((1, 2.6));
        let rows = merge_history_rows(&[normal, paused], &[official]);
        assert_eq!(rows.iter().filter(|r| r.evidence.had_pause).count(), 2);
        let pb = compute_dual_pb(&rows, "test");
        assert_eq!(pb.all_history_pb.unwrap().score, 111.0);
        assert_eq!(pb.complete_pb.unwrap().score, 111.0);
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

    // ---- 包 B2：官方历史去重、排序稳定性与解析全边界夹具 ----

    /// protobuf varint 编码（仅测试夹具使用，与 `perf_watcher` 的编码口径一致）。
    fn pb_varint(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let mut byte = (v & 0x7F) as u8;
            v >>= 7;
            if v != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if v == 0 {
                break;
            }
        }
    }

    fn pb_varint_field(out: &mut Vec<u8>, field: u32, v: u64) {
        pb_varint(out, u64::from(field) << 3);
        pb_varint(out, v);
    }

    fn pb_bytes_field(out: &mut Vec<u8>, field: u32, data: &[u8]) {
        pb_varint(out, (u64::from(field) << 3) | 2);
        pb_varint(out, data.len() as u64);
        out.extend_from_slice(data);
    }

    fn pb_fixed32_field(out: &mut Vec<u8>, field: u32, value: f32) {
        pb_varint(out, (u64::from(field) << 3) | 5);
        out.extend_from_slice(&value.to_le_bytes());
    }

    /// 构造 KovaaK's `.perf` 夹具：`(场景名, 游戏内预算时长, 时间缩放, 逐事件元组)`。
    ///
    /// 事件元组语义为 `(游戏内相对秒, 开火, 命中, 未命中, 击杀, 得分增量)`，零值子消息按
    /// protobuf 默认值省略规则跳过，与真实文件编码保持一致。
    fn perf_blob(
        scenario: &str,
        duration_in_game_sec: f32,
        time_scale: f32,
        events: &[(f32, u32, u32, u32, u32, f32)],
    ) -> Vec<u8> {
        let mut header = Vec::new();
        pb_bytes_field(&mut header, 1, scenario.as_bytes());
        pb_varint_field(&mut header, 3, 1_765_360_800_000);
        let mut params = Vec::new();
        pb_fixed32_field(&mut params, 1, duration_in_game_sec);
        pb_fixed32_field(&mut params, 10, time_scale);
        pb_bytes_field(&mut header, 5, &params);

        let mut blob = Vec::new();
        pb_bytes_field(&mut blob, 1, &header);
        for &(rel_sec, fired, hit, missed, kills, score) in events {
            let mut ev = Vec::new();
            pb_fixed32_field(&mut ev, 1, rel_sec);
            if fired > 0 {
                let mut payload = Vec::new();
                pb_varint_field(&mut payload, 1, u64::from(fired));
                pb_bytes_field(&mut ev, 2, &payload);
            }
            if hit > 0 {
                let mut payload = Vec::new();
                pb_varint_field(&mut payload, 1, u64::from(hit));
                pb_bytes_field(&mut ev, 3, &payload);
            }
            if missed > 0 {
                let mut payload = Vec::new();
                pb_varint_field(&mut payload, 1, u64::from(missed));
                pb_bytes_field(&mut ev, 4, &payload);
            }
            if kills > 0 {
                let mut payload = Vec::new();
                pb_varint_field(&mut payload, 1, u64::from(kills));
                pb_bytes_field(&mut ev, 8, &payload);
            }
            if score != 0.0 {
                let mut payload = Vec::new();
                pb_fixed32_field(&mut payload, 1, score);
                pb_bytes_field(&mut ev, 7, &payload);
            }
            pb_bytes_field(&mut blob, 2, &ev);
        }
        blob
    }

    #[test]
    fn strong_match_attaches_perf_and_csv_and_preempts_weak_reuse() {
        let stem = "Pasu - Challenge - 2026.12.10-18.00.00";
        let tag = official_stem_tag20(stem);
        let strong_name = format!("Pasu_{tag}_1765360800.json");
        let strong_path = format!("D:/sessions/{strong_name}");
        let telemetry = vec![
            mk_telemetry(&strong_path, "Pasu", 1_765_360_800_000, 115.0, false, false),
            // 同一项目、时间与分数都落在弱匹配容差内，但官方局已被强匹配占用
            mk_telemetry(
                "D:/sessions/legacy_pasu.json",
                "Pasu",
                1_765_360_801_000,
                115.2,
                false,
                false,
            ),
        ];
        let official = vec![mk_official(stem, "Pasu", 1_765_360_805_000, 115.0, true, true)];

        let rows = merge_history_rows(&telemetry, &official);
        assert_eq!(rows.len(), 2, "强匹配挂载后不得再生成重复官方行");

        let strong = rows
            .iter()
            .find(|r| r.id == RunId::Telemetry(PathBuf::from(&strong_path)))
            .expect("强匹配遥测行必须存在");
        assert!(strong.evidence.perf_path.is_some());
        assert!(strong.evidence.csv_path.is_some());
        assert!(strong.capabilities.perf_curve.is_ok());

        let legacy = rows
            .iter()
            .find(|r| r.id == RunId::Telemetry(PathBuf::from("D:/sessions/legacy_pasu.json")))
            .expect("未能匹配的旧遥测行必须保留");
        assert!(
            legacy.evidence.perf_path.is_none(),
            "已被强匹配占用的官方局不得再被弱匹配复用"
        );
        assert_eq!(legacy.badge, DisplaySourceBadge::Complete);
    }

    #[test]
    fn strong_match_requires_scenario_key_and_filename_tag() {
        let stem = "Pasu Pro - Challenge - 2026.12.10-18.00.00";
        let tag = official_stem_tag20(stem);
        let official = vec![mk_official(stem, "Pasu Pro", 1_765_360_805_000, 115.0, true, true)];

        // 文件名含 tag，但归一化场景名不同 -> 不得强匹配；时间超界亦不得弱匹配
        let wrong_scenario = vec![mk_telemetry(
            &format!("D:/sessions/other_{tag}_1765360800.json"),
            "Other Scen",
            1_765_300_000_000,
            10.0,
            false,
            false,
        )];
        let rows = merge_history_rows(&wrong_scenario, &official);
        assert_eq!(rows.len(), 2);
        assert!(rows
            .iter()
            .filter(|r| r.id != RunId::Official(stem.to_string()))
            .all(|r| r.evidence.perf_path.is_none()));

        // 场景名一致但文件名不含 `_tag_`，且时间超界 -> 保持两条独立记录
        let no_tag = vec![mk_telemetry(
            "D:/sessions/legacy_pasu_pro.json",
            "Pasu Pro",
            1_765_300_000_000,
            10.0,
            false,
            false,
        )];
        assert_eq!(merge_history_rows(&no_tag, &official).len(), 2);

        // 归一化口径：`(Live Capture)` 后缀不影响强匹配
        let live_capture = vec![mk_telemetry(
            &format!("D:/sessions/Pasu_Pro_{tag}_1765360800.json"),
            "Pasu Pro (Live Capture)",
            1_765_360_805_000,
            115.0,
            false,
            false,
        )];
        let merged = merge_history_rows(&live_capture, &official);
        assert_eq!(merged.len(), 1);
        assert!(merged[0].evidence.perf_path.is_some());
    }

    #[test]
    fn weak_match_boundaries_are_inclusive_at_exactly_15s_and_half_point() {
        let base_epoch = 1_700_000_000_000u64;
        let official = vec![mk_official("Pasu - bound", "Pasu", base_epoch, 90.0, true, false)];

        let case = |path: &str, epoch_ms: u64, score: f32| {
            merge_history_rows(
                &[mk_telemetry(path, "Pasu", epoch_ms, score, false, false)],
                &official,
            )
            .len()
        };

        assert_eq!(case("D:/sessions/at_15s.json", base_epoch - 15_000, 90.0), 1, "±15s 边界必须合并");
        assert_eq!(case("D:/sessions/at_15s_plus.json", base_epoch + 15_000, 90.0), 1, "反向 ±15s 边界必须合并");
        assert_eq!(
            case("D:/sessions/over_15s.json", base_epoch + 15_001, 90.0),
            2,
            "超界 1ms 不得合并"
        );
        assert_eq!(case("D:/sessions/at_half.json", base_epoch, 90.5), 1, "±0.5 分边界必须合并");
        assert_eq!(case("D:/sessions/at_half_low.json", base_epoch, 89.5), 1, "反向 ±0.5 分边界必须合并");
        assert_eq!(case("D:/sessions/over_half.json", base_epoch, 90.6), 2, "超界 0.1 分不得合并");

        // List-level grouping still records the candidate, not a verified chart identity.
        let merged = merge_history_rows(
            &[mk_telemetry("D:/sessions/edge.json", "Pasu", base_epoch - 15_000, 90.5, false, false)],
            &official,
        );
        assert_eq!(merged[0].badge, DisplaySourceBadge::Complete);
        assert!(merged[0].evidence.perf_path.is_some());
        assert_eq!(merged[0].capabilities.perf_curve, Err(FeatureUnavailableReason::UnverifiedOfficialLink));
        assert!(merged[0].chart_perf_path().is_none());
    }

    #[test]
    fn indexed_chart_record_requires_unique_stem_and_full_path() {
        let mut manager = OfficialHistoryManager {
            records: ["Alpha", "Bravo", "Charlie"].into_iter()
                .map(|stem| mk_official(stem, "demo", 1234, 1., true, true)).collect(),
            ..Default::default()
        };
        let p=Path::new("C:/perfs/Bravo Performance.perf");
        manager.records[1].perf_path=Some(p.to_owned());
        assert_eq!(manager.chart_record(p).map(|r|r.stem.as_str()),Some("Bravo"));
        assert!(manager.chart_record(Path::new("elsewhere/Bravo Performance.perf")).is_none());
        assert!(manager.chart_record(Path::new("C:/perfs/Bravo Stats.csv")).is_none());
        assert!(manager.chart_record(Path::new("C:/perfs/X.perf")).is_none());
        manager.records.insert(1,manager.records[1].clone());
        assert!(manager.chart_record(p).is_none());
    }

    #[test]
    fn metric_source_needs_unique_archived_tag_not_coincidental_same_score_or_embedded_tag() {
        let stem="Pasu - Challenge - 2026.12.10-18.00.00";
        let tag=official_stem_tag20(stem);
        let t=1_765_360_800_000;
        let records=vec![mk_official(stem,"Pasu",t,90.,true,true)];
        let row=|path:&str,dt| mk_telemetry(path,"Pasu",t+dt,90.,false,false);
        let strong=row(&format!("s/Pasu_{tag}_1765360800.json"),0);
        for legacy in [row("s/no_tag.json",10_000),row(&format!("s/contains_{tag}_in_name_1765360800.json"),0)] {
            let rows=merge_history_rows(&[legacy],&records);
            assert_eq!(rows.len(),1);
            assert!(rows[0].evidence.perf_path.is_some());
            assert!(rows[0].chart_perf_path().is_none(),"PB and metrics cannot use a weak match");
        }
        let mut duplicate=strong.clone();
        duplicate.path=PathBuf::from("s/import").join(&duplicate.file_name);
        for input in [[strong.clone(),duplicate.clone()],[duplicate,strong.clone()]] {
            let rows=merge_history_rows(&input,&records);
            assert_eq!(rows.iter().filter(|r|r.chart_perf_path().is_some()).count(),1);
            assert!(rows.iter().any(|r|matches!(r.id,RunId::Official(_))&&r.chart_perf_path().is_some()));
        }
        assert!(merge_history_rows(&[strong],&records)[0].chart_perf_path().is_some());
    }

    #[test]
    fn weak_match_keeps_out_of_bounds_and_ambiguous_pairs_independent() {
        let base_epoch = 1_700_000_000_000u64;

        // 跨项目：时间与分数都在容差内，但场景键不同 -> 不得合并
        let cross_scenario = merge_history_rows(
            &[mk_telemetry("D:/sessions/x.json", "Pasu Two", base_epoch, 90.0, false, false)],
            &[mk_official("Pasu - two", "Pasu", base_epoch, 90.0, true, false)],
        );
        assert_eq!(cross_scenario.len(), 2);

        // 合成局：即使时间与分数吻合也不得挂载官方证据
        let mut synthetic = mk_telemetry("D:/sessions/syn.json", "Pasu", base_epoch, 90.0, false, false);
        synthetic.is_synthetic = true;
        let synthetic_rows = merge_history_rows(
            &[synthetic],
            &[mk_official("Pasu - syn", "Pasu", base_epoch, 90.0, true, false)],
        );
        assert_eq!(synthetic_rows.len(), 2);
        assert!(synthetic_rows
            .iter()
            .find(|r| matches!(r.id, RunId::Telemetry(_)))
            .is_some_and(|r| r.evidence.perf_path.is_none()));

        // 一局遥测对应两局官方（分数相同）-> 歧义，全部保留
        let official_pair = vec![
            mk_official("Pasu - amb-a", "Pasu", base_epoch, 90.0, true, false),
            mk_official("Pasu - amb-b", "Pasu", base_epoch, 90.0, true, false),
        ];
        let ambiguous = merge_history_rows(
            &[mk_telemetry("D:/sessions/amb.json", "Pasu", base_epoch, 90.0, false, false)],
            &official_pair,
        );
        assert_eq!(ambiguous.len(), 3, "一局遥测多局同分官方时必须保留全部记录");

        // 两局遥测对应一局官方 -> 歧义，全部保留
        let telemetry_pair = vec![
            mk_telemetry("D:/sessions/amb_1.json", "Pasu", base_epoch, 90.0, false, false),
            mk_telemetry("D:/sessions/amb_2.json", "Pasu", base_epoch + 1_000, 90.0, false, false),
        ];
        let ambiguous_rev = merge_history_rows(
            &telemetry_pair,
            &[mk_official("Pasu - amb-single", "Pasu", base_epoch, 90.0, true, false)],
        );
        assert_eq!(ambiguous_rev.len(), 3, "多局遥测争抢同一官方局时必须保留全部记录");
    }

    #[test]
    fn merge_sort_unknown_scores_have_total_order() {
        let scores = [0., -0., 3., -1., f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 99.];
        let mut seed = 42u32;
        for _ in 0..400 {
            let mut sessions = Vec::new();
            let mut expected = Vec::new();
            for i in 0..96 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let k = (seed >> 29) as usize;
                let epoch = 1_700_000_000_000 + u64::from((seed >> 16) % 3);
                let path = format!("s{i:02}.json");
                let mut entry = mk_telemetry(&path, "Sort", epoch, scores[k], false, false);
                entry.score_known = k != 7;
                sessions.push(entry);
                let rank = [1, 1, 0, 2, 3, 3, 3, 3][k];
                expected.push((std::cmp::Reverse(epoch), rank, RunId::Telemetry(path.into())));
            }
            expected.sort();
            sessions.reverse();
            let actual = merge_history_rows(&sessions, &[]);
            assert!(actual.iter().map(|r| &r.id).eq(expected.iter().map(|e| &e.2)));
        }
    }

    #[test]
    fn merge_sort_is_input_order_invariant_and_matches_documented_contract() {
        const E_TIE: u64 = 1_700_000_010_000;
        const E_NEW: u64 = 1_700_000_020_000;
        const E_OLD: u64 = 1_699_999_000_000;

        let telemetry = vec![
            mk_telemetry("D:/sessions/a.json", "Sort Alpha", E_TIE, 120.0, false, false),
            mk_telemetry("D:/sessions/b.json", "Sort Beta", E_TIE, 120.0, false, false),
            mk_telemetry("D:/sessions/newest.json", "Sort Alpha", E_NEW, 100.0, false, false),
        ];
        let official = vec![
            mk_official("sort-gamma", "Sort Gamma", E_TIE, 120.0, true, false),
            mk_official("sort-old", "Sort Delta", E_OLD, 999.0, true, false),
        ];

        let expected = vec![
            RunId::Telemetry(PathBuf::from("D:/sessions/newest.json")),
            RunId::Telemetry(PathBuf::from("D:/sessions/a.json")),
            RunId::Telemetry(PathBuf::from("D:/sessions/b.json")),
            RunId::Official("sort-gamma".to_string()),
            RunId::Official("sort-old".to_string()),
        ];
        let ids = |rows: &[HistoryRunRow]| rows.iter().map(|r| r.id.clone()).collect::<Vec<_>>();

        assert_eq!(ids(&merge_history_rows(&telemetry, &official)), expected);

        // 输入顺序差异（逆序 / 旋转）必须产出完全一致的排序结果
        let mut t_rev = telemetry.clone();
        t_rev.reverse();
        let mut t_rot = telemetry.clone();
        t_rot.rotate_left(1);
        let mut o_rev = official.clone();
        o_rev.reverse();
        for (t, o) in [
            (&t_rev, &official),
            (&t_rot, &official),
            (&telemetry, &o_rev),
            (&t_rev, &o_rev),
        ] {
            assert_eq!(ids(&merge_history_rows(t, o)), expected, "排序必须与扫描输入顺序无关");
        }
    }

    #[test]
    fn scan_parses_non_utf8_csv_and_hot_refresh_skips_decode() {
        let tmp = StagingTempDir::with_prefix("kw-off-b2-scan-").unwrap();
        let perf_dir = tmp.path().join("performances");
        let stats_dir = tmp.path().join("stats");
        fs::create_dir_all(&perf_dir).unwrap();
        fs::create_dir_all(&stats_dir).unwrap();

        // 配对组：`.perf` 提供场景名，伴随 `Stats.csv` 含非法 UTF-8 字节仍须回填官方计数
        let pair_stem = "Pasu - Challenge - 2026.12.10-18.00.00";
        let blob = perf_blob("Pasu", 60.0, 1.0, &[(1.0, 4, 3, 0, 0, 12.0), (59.0, 2, 2, 0, 1, 8.0)]);
        fs::write(perf_dir.join(format!("{pair_stem} Performance.perf")), &blob).unwrap();
        let mut pair_csv = Vec::new();
        pair_csv.extend_from_slice(b"Scenario,Pasu ");
        pair_csv.extend_from_slice(&[0xFF, 0xFE]);
        pair_csv.extend_from_slice(
            b"\nScore,123.0\nKills,7\nHit Count,9\nMiss Count,2\nFight Time,60.0\n",
        );
        fs::write(stats_dir.join(format!("{pair_stem} Stats.csv")), &pair_csv).unwrap();

        // 纯 CSV 记录（无 `.perf` 伴随）：带 BOM 与非法字节，场景名须能容错解码
        let csv_stem = "Zhen - Challenge - 2026.12.11-09.30.00";
        let mut csv_only = Vec::new();
        csv_only.extend_from_slice(b"\xEF\xBB\xBFScenario,Zhen ");
        csv_only.extend_from_slice(&[0x80, 0x81]);
        csv_only.extend_from_slice(
            b"\nScore,88.5\nKills,4\nHit Count,6\nMiss Count,2\nFight Time,30.0\n",
        );
        fs::write(stats_dir.join(format!("{csv_stem} Stats.csv")), &csv_only).unwrap();

        let (r1, cache1, dec1) = scan_official_dirs_incremental(&perf_dir, &stats_dir, &HashMap::new());
        assert_eq!(r1.len(), 2);
        // 配对组解码 `.perf` + `Stats.csv` 两次，纯 CSV 组解码一次
        assert_eq!(dec1, 3);

        let pair = r1.iter().find(|r| r.stem == pair_stem).expect("配对组必须存在");
        assert!(pair.perf_path.is_some() && pair.csv_path.is_some());
        assert!((pair.summary.official_score - 123.0).abs() < 1e-4);
        assert_eq!(pair.summary.official_shots_fired, 11);
        assert_eq!(pair.summary.official_shots_hit, 9);
        assert_eq!(pair.summary.official_kills, 7);

        let csv_record = r1.iter().find(|r| r.stem == csv_stem).expect("纯 CSV 组必须存在");
        assert!(csv_record.perf_path.is_none());
        assert!(csv_record.scenario_name.starts_with("Zhen "));
        assert!((csv_record.summary.official_score - 88.5).abs() < 1e-4);
        assert_eq!(csv_record.summary.official_shots_fired, 8);
        assert_eq!(csv_record.summary.official_shots_hit, 6);

        // 合并视图：纯 CSV 局必须诚实降级为 `OfficialCsv`，不得伪造逐秒曲线能力
        let rows = merge_history_rows(&[], &r1);
        assert_eq!(rows.len(), 2);
        let csv_row = rows
            .iter()
            .find(|r| r.id == RunId::Official(csv_stem.to_string()))
            .expect("纯 CSV 官方行必须存在");
        assert_eq!(csv_row.badge, DisplaySourceBadge::OfficialCsv);
        assert_eq!(
            csv_row.capabilities.perf_curve,
            Err(FeatureUnavailableReason::OfficialCsvOnly)
        );
        assert_eq!(csv_row.accuracy_pct, Some(75.0));
        assert!(csv_row.kills_total.is_some());

        // 热刷新：文件未变更时不得重复解码，记录内容保持一致
        let (r2, _cache2, dec2) = scan_official_dirs_incremental(&perf_dir, &stats_dir, &cache1);
        assert_eq!(r2.len(), 2);
        assert_eq!(dec2, 0, "未变更文件的热刷新必须零解码");
        let pair2 = r2.iter().find(|r| r.stem == pair_stem).expect("热刷新后配对组仍须存在");
        assert!((pair2.summary.official_score - 123.0).abs() < 1e-4);
    }

    /// Exercise the same paired-file scan/cached trace used by History → Current run.
    /// Each missing native tick is either quiet or included in the following total.
    #[test]
    fn sparse_end_ticks_recover_whole_sectors_without_inventing_interior_scores() {
        let tmp = StagingTempDir::with_prefix("kw-sparse-sectors-").unwrap();
        let perf = tmp.path().join("performance");
        let stats = tmp.path().join("stats");
        fs::create_dir_all(&perf).unwrap();
        fs::create_dir_all(&stats).unwrap();
        let scan = |missing: &[usize], jitter: f32, counts: &str, pauses: &str, score: u32| {
            let mut events = vec![];
            let mut pending = 0u32;
            for i in 0..60 {
                pending += 1;
                if !missing.contains(&i) {
                    // A single off-grid tick elsewhere disqualifies interval recovery,
                    // but must not make a possibly merged opening bucket independent.
                    let phase = if i == 10 { jitter } else { 0.972 };
                    events.push((i as f32 + phase, pending, pending, 0, pending, pending as f32 * 5.0));
                    pending = 0;
                }
            }
            fs::write(perf.join("Sparse Performance.perf"), perf_blob("Sparse", 60., 1., &events)).unwrap();
            fs::write(stats.join("Sparse Stats.csv"), format!(
                "Scenario,Sparse\nScore,{score}\nChallenge Start,12:00:00.000\nChallenge End,12:01:00.000\n{counts}{pauses}"
            )).unwrap();
            scan_official_dirs_incremental(&perf, &stats, &HashMap::new()).0.pop().unwrap().score_trace
        };
        let counts = "Hit Count,60\nMiss Count,0\n";
        let no_pause = "Pause Count,0\nPause Duration,0\n";
        let r = scan(&[0, 24], 0.972, counts, no_pause, 300).unwrap();
        for (a, b) in [(0, 20), (20, 40), (40, 60), (0, 2), (24, 26), (2, 24)] {
            assert!(r.covers(a, b), "both endpoints are certified: {a}..{b}");
            assert_eq!(r.delta(a, b), (b - a) as f64 * 5.0);
        }
        for (a, b) in [(0, 1), (1, 2), (24, 25), (25, 26), (1, 20)] {
            assert!(!r.covers(a, b), "never split a merged bucket: {a}..{b}");
        }
        assert!(!r.fully_sampled(), "a known total does not certify peak hold or all-second calibration");
        // 实际 .perf/CSV 配对结果经历史页 Selection/Cache 到达 S1 色块模型。
        let prior = crate::gui::score_sectors::test_trace(&[5.; 60]);
        let ids: Vec<_> = (0..4).map(|i| RunId::Official(format!("same-rule-{i}"))).collect();
        let group = ids.iter().enumerate()
            .map(|(i, id)| (i as u64, id, if i == 3 { &r } else { &prior }))
            .collect();
        let mut selections = HashMap::new();
        crate::gui::score_sectors::collect(group, &mut selections);
        let mut cache = crate::gui::score_sectors::Cache::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let review = loop {
            if let Some(review) = cache.selected(Some((&ids[3], &selections[&ids[3]]))) { break review; }
            assert!(std::time::Instant::now() < deadline, "sparse review timed out");
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(review.sectors[0].current, 100.);
        let point = review.local_pace[3];
        assert_eq!((point.win_start,point.win_end,point.current,point.mean,point.prior_n),
            (2,6,Some(20.),Some(20.),3));
        assert_eq!(point.pace,Some(crate::gui::score_sectors::Pace::Near));
        let centers = (1usize..20).step_by(2);
        assert_eq!(centers.clone().filter(|&i|r.covers(i.saturating_sub(2), (i+3).min(60))).count(), 9);
        assert_eq!(centers.filter(|&i|review.local_pace[i].pace.is_some()).count(), 10);
        // Missing sector boundary: neither adjacent third may borrow points from the other.
        let r = scan(&[19], 0.972, counts, no_pause, 300).unwrap();
        assert!(!r.covers(0, 20) && !r.covers(20, 40));
        assert!(r.covers(0, 40) && r.covers(40, 60));
        // Unknown or contradictory evidence: never upgrade the original partial record.
        for (missing, jitter, bad_counts) in [
            (vec![0], 0.972, "Hit Count,59\nMiss Count,0\n"),
            (vec![0], 0.972, "Hit Count,60\nHit Count,60\nMiss Count,0\n"),
            (vec![0], 0.972, ""),
            (vec![0, 1], 0.972, counts),
            (vec![0], 0.30, counts),
        ] {
            let r = scan(&missing, jitter, bad_counts, no_pause, 300).unwrap();
            assert!(!r.covers(0, 20));
            assert!(!r.covers(1, 2), "second alone may contain both opening seconds");
            assert!(r.covers(40, 60), "unrelated observed sector remains usable");
        }
        assert!(scan(&[0], 0.972, counts, "Pause Count,1\nPause Duration,2\n", 300).is_none());
        assert!(scan(&[0], 0.972, counts, no_pause, 299).is_none());
    }

    #[test]
    fn chart_refresh_reuses_raw_timeline_but_not_a_stale_pair_certificate() {
        use crate::collector::perf_watcher::TickCoverage;
        let tmp = StagingTempDir::with_prefix("kw-chart-proof-").unwrap();
        let perf_dir = tmp.path().join("perf");
        let stats_dir = tmp.path().join("stats");
        fs::create_dir_all(&perf_dir).unwrap();
        fs::create_dir_all(&stats_dir).unwrap();
        let perf = perf_dir.join("Sparse Performance.perf");
        let csv = stats_dir.join("Sparse Stats.csv");
        let events: Vec<_> = (1..60).map(|i| {
            let n = if i == 1 { 2 } else { 1 };
            (i as f32 + 0.972, n, n, 0, n, n as f32 * 5.)
        }).collect();
        fs::write(&perf, perf_blob("Sparse", 60., 1., &events)).unwrap();
        let mut m = OfficialHistoryManager::default();
        assert_eq!(m.load_perf_timeline(&perf).unwrap().tick_coverage, TickCoverage::Unverified);
        fs::write(&csv, "Scenario,Sparse\nScore,300\nChallenge Start,12:00:00.000\nChallenge End,12:01:00.000\nHit Count,60\nMiss Count,0\nPause Count,0\nPause Duration,0\n").unwrap();
        m.file_cache = scan_official_dirs_incremental(&perf_dir, &stats_dir, &m.file_cache).1;
        assert_eq!(m.load_perf_timeline(&perf).unwrap().tick_coverage, TickCoverage::Reconciled);
        fs::remove_file(csv).unwrap();
        m.file_cache = scan_official_dirs_incremental(&perf_dir, &stats_dir, &m.file_cache).1;
        assert_eq!(m.load_perf_timeline(&perf).unwrap().tick_coverage, TickCoverage::Unverified);
        assert_eq!(m.timeline_lru.len(), 1);
    }

    #[test]
    fn csv_fallback_gains_a_curve_only_when_perf_is_complete() {
        let tmp = StagingTempDir::with_prefix("kw-off-retry-").unwrap();
        let perf_dir = tmp.path().join("performances");
        let stats_dir = tmp.path().join("stats");
        fs::create_dir_all(&perf_dir).unwrap();
        fs::create_dir_all(&stats_dir).unwrap();
        let perf = perf_dir.join("Demo Performance.perf");
        fs::write(&perf, [0x0A, 0x7F, 0x01]).unwrap();
        let stamp = fs::metadata(&perf).unwrap().modified().unwrap();
        fs::write(
            stats_dir.join("Demo Stats.csv"),
            "Scenario,Demo\nScore,1\nHit Count,1\nMiss Count,0\n",
        )
        .unwrap();
        let (runs, cache, _) = scan_official_dirs_incremental(&perf_dir, &stats_dir, &HashMap::new());
        assert_eq!(runs.len(), 1);
        assert!(runs[0].perf_path.is_none());
        let mut manager = OfficialHistoryManager::default();
        assert!(manager.load_perf_timeline(&perf).is_err());
        fs::write(&perf, perf_blob("Demo", 60.0, 1.0, &[(1.0, 1, 1, 0, 1, 1.0)])).unwrap();
        fs::File::options().write(true).open(&perf).unwrap().set_modified(stamp).unwrap();
        let (runs, _, _) = scan_official_dirs_incremental(&perf_dir, &stats_dir, &cache);
        assert_eq!(runs[0].perf_path.as_deref(), Some(perf.as_path()));
        assert!(manager.load_perf_timeline(&perf).is_ok());
    }

    #[test]
    fn load_perf_timeline_caches_corrupt_result_without_panicking() {
        let tmp = StagingTempDir::with_prefix("kw-off-b2-lru-").unwrap();
        let path = tmp.path().join("corrupt.perf");
        // 声明 127 字节负载但实际只剩 1 字节 -> 必须返回 `Err` 而非越界
        fs::write(&path, [0x0A, 0x7F, 0x01]).unwrap();

        let mut manager = OfficialHistoryManager::default();
        let first = manager.load_perf_timeline(&path).expect_err("损坏文件必须返回 Err");
        let second = manager.load_perf_timeline(&path).expect_err("缓存命中后仍须返回 Err");
        assert_eq!(first, second, "缓存必须保存同一 Err 文本，不得因 LRU 命中而丢失错误语义");
    }
}
