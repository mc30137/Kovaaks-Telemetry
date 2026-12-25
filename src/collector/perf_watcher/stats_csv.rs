//! 官方 Stats.csv 只读解析、时钟与严格纪录证据。

use super::{format_epoch_ms_iso8601, open_finished_score, parse_iso8601_epoch_ms, pb_rules, MinuteClock};
use crate::types::OfficialPerfSummary;
use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

/// 只读解析独立 `Stats.csv`（用于官方历史补全，不触发实时配对）。
pub fn parse_stats_csv_standalone(path: &Path) -> Result<OfficialPerfSummary, String> {
    let mut summary = OfficialPerfSummary {
        perf_file_matched: false,
        duration_sec: 60.0,
        ..Default::default()
    };
    enrich_from_stats_csv(path, &mut summary)?;
    summary.wall_end_epoch_ms = fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok());
    if summary.timestamp_utc.is_empty() {
        if let Some(end) = summary
            .wall_end_epoch_ms
            .and_then(|ms| u64::try_from(ms).ok())
        {
            let pause_sec = summary.pauses.map_or(0.0, |(_, d)| d);
            let raw_span_sec = summary.duration_sec + pause_sec;
            let span_sec = if raw_span_sec.is_finite() {
                raw_span_sec.max(0.0)
            } else {
                0.0
            };
            summary.timestamp_utc =
                format_epoch_ms_iso8601(end.saturating_sub((span_sec * 1000.0).round() as u64));
        }
    }
    Ok(summary)
}

/// 把 `Stats.csv` 的 `HH:MM:SS.mmm` 时间转成当日秒数。
///
/// Stats.csv 的时间没有日期，只用于同一行表内的首杀/末杀差值，因此使用「当日秒数」
/// 即可；跨午夜时由调用方补 86400 秒。
pub(super) fn parse_hms_to_sec_of_day(raw: &str) -> Option<f64> {
    let mut parts = raw.trim().split(':');
    let h: f64 = parts.next()?.trim().parse().ok()?;
    let m: f64 = parts.next()?.trim().parse().ok()?;
    let s: f64 = parts.next()?.trim().parse().ok()?;
    if parts.next().is_some() || !h.is_finite() || !m.is_finite() || !s.is_finite() {
        return None;
    }
    (h.fract() == 0.0
        && m.fract() == 0.0
        && (0.0..24.0).contains(&h)
        && (0.0..60.0).contains(&m)
        && (0.0..60.0).contains(&s))
    .then_some(h * 3600.0 + m * 60.0 + s)
}

/// Fight Time 在不同游戏版本里可能是 `HH:MM:SS.mmm`，也可能直接是秒数
/// （实机 Air Pure Stats.csv 为 `69.773003`）。
pub(super) fn parse_duration_seconds(raw: &str) -> Option<f64> {
    parse_hms_to_sec_of_day(raw).or_else(|| {
        let v: f64 = raw.trim().parse().ok()?;
        (v.is_finite() && (0.0..86_400.0).contains(&v)).then_some(v)
    })
}

pub fn is_usable_csv_duration(sec: f64) -> bool {
    sec.is_finite() && sec > 0.5
}

fn csv_count(raw: &str) -> Option<u32> {
    let v: f64 = raw.trim().parse().ok()?;
    (v.is_finite() && (0.0..=f64::from(u32::MAX)).contains(&v) && v.fract() == 0.0)
        .then_some(v as u32)
}

/// 保留带引号的武器名或场景名中的逗号与双引号。
fn csv_columns(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                field.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => cells.push(std::mem::take(&mut field)),
            _ => field.push(ch),
        }
    }
    cells.push(field);
    cells
}

#[derive(Clone, Copy)]
struct WeaponColumns {
    name: usize,
    shots: Option<usize>,
    hits: Option<usize>,
    misses: Option<usize>,
}

impl WeaponColumns {
    fn counts(self, row: &[String]) -> Option<(u32, u32)> {
        if row.get(self.name)?.trim().is_empty() {
            return None;
        }
        let read = |i: usize| csv_count(row.get(i)?.trim());
        // 任意两列可推出第三列；存在的列须全部有效且能对账。
        let shots = self.shots.map(read);
        let hits = self.hits.map(read);
        let misses = self.misses.map(read);
        match (shots, hits, misses) {
            (Some(Some(s)), Some(Some(h)), None) if h <= s => Some((s, h)),
            (Some(Some(s)), None, Some(Some(m))) => Some((s, s.checked_sub(m)?)),
            (None, Some(Some(h)), Some(Some(m))) => Some((h.checked_add(m)?, h)),
            (Some(Some(s)), Some(Some(h)), Some(Some(m))) if h.checked_add(m) == Some(s) => {
                Some((s, h))
            }
            _ => None,
        }
    }
}

/// 解析 `Stats.csv` 并回填官方计数、暂停记录与实测时长。
pub fn enrich_from_stats_csv(path: &Path, summary: &mut OfficialPerfSummary) -> Result<(), String> {
    enrich_for_history(path, summary, MinuteClock::Unknown).map(|_| ())
}

/// Normal scoring remains tolerant of partial rows. A sector record may only use the
/// stricter, independently reconciled clock returned here; nothing new is serialized.
pub(crate) fn enrich_for_history(
    path: &Path,
    summary: &mut OfficialPerfSummary,
    minute: MinuteClock,
) -> Result<u8, String> {
    read_history_csv(path, summary, minute).map(|proof| proof.kill_sectors)
}

#[derive(Default)]
pub(crate) struct HistoryCsvProof {
    pub(crate) pb_rules: Option<[u8;32]>,
    pub(crate) chart_hash_matches: bool,
    pub(crate) chart_no_pause: bool,
    pub(crate) chart_score_matches: bool,
    pub(crate) chart_fired_conflict: bool,
    pub(crate) chart_hits_conflict: bool,
    pub(crate) kill_sectors: u8,
    pub(crate) has_score_clock: bool,
    pub(crate) end_seconds: Option<f64>,
    pub(crate) time_remaining: Option<f64>,
    pub(crate) file_elapsed: Option<f64>,
    /// Independent CSV shot/hit totals agree with the original .perf and explicitly report no pauses.
    pub(crate) reconciled_counts_no_pause: bool,
}

pub(crate) fn read_history_csv(
    path: &Path, summary: &mut OfficialPerfSummary, minute: MinuteClock,
) -> Result<HistoryCsvProof, String> {
    use std::io::Read;
    // 保留 open_finished_score 的 FILE_SHARE_READ 共享锁语义，避免读取游戏尚未写完的半成品 CSV；
    // 先读原始字节再做容错解码，防止本地化场景名中的非 UTF-8 字节触发 InvalidData 导致整局统计被拒收。
    let mut raw_bytes = Vec::new();
    open_finished_score(path)
        .and_then(|mut f| f.read_to_end(&mut raw_bytes))
        .map_err(|e| e.to_string())?;
    let decoded = String::from_utf8_lossy(&raw_bytes);
    let text = decoded.strip_prefix('\u{FEFF}').unwrap_or(&decoded);
    let original_perf_score=summary.official_score;
    let mut pause_count = None;
    let mut pause_duration = None;
    let mut pb_settings = pb_rules::Builder::default();
    let mut score_seen = false;
    let mut time_remaining=None;
    let mut unique_clock_fields = std::collections::HashSet::new();
    let mut score_clock_valid = true;
    let mut count_rows_unique = true;
    let mut hit_count = None;
    let mut miss_count = None;
    let mut weapon_columns: Option<WeaponColumns> = None;
    let mut weapon_totals = Some((0u32, 0u32));
    let mut weapon_rows = 0usize;
    let mut kill_columns: Option<(usize, usize)> = None;
    let perf_kills = summary
        .official_kills_verified
        .then_some(summary.official_kills);
    let mut sector_input_valid = true;
    let mut kill_times = std::collections::BTreeMap::new();
    let mut csv_kills = None;
    let mut challenge_start_sec: Option<f64> = None;
    let mut challenge_end_sec: Option<f64> = None;
    let mut fight_time_sec: Option<f64> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            weapon_columns = None;
            kill_columns = None;
            continue;
        }
        let cells = csv_columns(line);
        let col = |name: &str| {
            cells
                .iter()
                .position(|c| c.trim().eq_ignore_ascii_case(name))
        };
        if let (Some(id), Some(time)) = (col("Kill #"), col("Timestamp")) {
            kill_columns = Some((id, time));
            weapon_columns = None;
            continue;
        }
        if let Some(name) =
            col("Weapon").filter(|_| col("Shots").or(col("Hits")).or(col("Hit Count")).is_some())
        {
            weapon_columns = Some(WeaponColumns {
                name,
                shots: col("Shots"),
                hits: col("Hits").or(col("Hit Count")),
                misses: col("Misses").or(col("Miss Count")),
            });
            kill_columns = None;
            continue;
        }
        let key = cells[0].trim().trim_end_matches(':');
        if cells[0].trim().ends_with(':') {
            pb_settings.observe(key, cells.get(1).map(String::as_str).unwrap_or(""));
        }
        let summary_row = matches!(
            key,
            "Scenario"
                | "Time Remaining" | "Hash"
                | "Pause Count"
                | "Pause Duration"
                | "Score"
                | "Kills"
                | "Hit Count"
                | "Miss Count"
                | "Challenge Start"
                | "Challenge End"
                | "Fight Time"
        );
        if matches!(key, "Score" | "Scenario" | "Time Remaining" | "Hash" | "Pause Count" | "Pause Duration" | "Challenge Start" | "Challenge End" | "Fight Time") {
            score_clock_valid &= unique_clock_fields.insert(key.to_owned());
            if key == "Hash" && summary.perf_file_matched {
                score_clock_valid &= cells.get(1).is_some_and(|v|v.trim()==summary.scenario_hash);
            }
            if key == "Scenario" && !summary.scenario_name.is_empty() {
                score_clock_valid &= cells.get(1).is_some_and(|v| v.trim().eq_ignore_ascii_case(&summary.scenario_name));
            }
        }
        if summary_row {
            sector_input_valid &= cells.get(1).is_some_and(|value| !value.trim().is_empty());
            kill_columns = None;
            weapon_columns = None;
        } else if let Some((id, time)) = kill_columns {
            if let (Some(n), Some(t)) = (
                cells.get(id).and_then(|s| csv_count(s)).filter(|&n| n > 0),
                cells.get(time).and_then(|s| parse_hms_to_sec_of_day(s)),
            ) {
                sector_input_valid &= !kill_times.contains_key(&n);
                kill_times.entry(n).or_insert(t);
            } else {
                sector_input_valid = false;
            }
            continue;
        } else if let Some(header) = weapon_columns {
            weapon_rows += 1;
            weapon_totals = weapon_totals.and_then(|(f, h)| {
                let (fired, hit) = header.counts(&cells)?;
                Some((f.checked_add(fired)?, h.checked_add(hit)?))
            });
            continue;
        }
        if let Some(value) = cells.get(1) {
            let val = value.trim();
            match key {
                "Scenario" if summary.scenario_name.is_empty() => {
                    summary.scenario_name = val.to_string();
                }
                "Time Remaining" => {
                    time_remaining=val.parse::<f64>().ok().filter(|v|v.is_finite() && *v>=0.);
                    score_clock_valid &= time_remaining.is_some();
                }
                "Pause Count" => {
                    pause_count = val.parse::<usize>().ok();
                    summary.pause_detected |= pause_count.is_some_and(|n| n > 0);
                    sector_input_valid &= pause_count == Some(0);
                }
                "Pause Duration" => {
                    pause_duration = val
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite() && *v >= 0.0);
                    summary.pause_detected |= pause_duration.is_some_and(|t| t > 0.0);
                    sector_input_valid &= pause_duration == Some(0.0);
                }
                "Score" => {
                    if let Some(sc) = val.parse::<f32>().ok().filter(|v| v.is_finite()) {
                        score_seen = true;
                        summary.official_score = sc;
                    }
                }
                "Kills" => {
                    csv_kills = csv_count(val);
                    sector_input_valid &= csv_kills.is_some();
                }
                "Hit Count" => {
                    count_rows_unique &= hit_count.replace(csv_count(val)).is_none();
                }
                "Miss Count" => {
                    count_rows_unique &= miss_count.replace(csv_count(val)).is_none();
                }
                "Challenge End" => {
                    challenge_end_sec = parse_hms_to_sec_of_day(val);
                    sector_input_valid &= challenge_end_sec.is_some();
                }
                "Challenge Start" => {
                    challenge_start_sec = parse_hms_to_sec_of_day(val);
                }
                "Fight Time" => {
                    fight_time_sec = parse_duration_seconds(val);
                }
                _ => {}
            }
        }
    }

    summary.pauses = pause_count.zip(pause_duration);
    summary.pause_detected |= pause_count.is_some_and(|n| n > 0)
        || pause_duration.is_some_and(|t| t > 0.0);
    if !score_seen || summary.scenario_name.is_empty() {
        return Err("Incomplete stats summary".into());
    }
    let totals = hit_count
        .flatten()
        .zip(miss_count.flatten())
        .and_then(|(h, m)| Some((h.checked_add(m)?, h)));
    let table = weapon_totals.filter(|_| weapon_rows > 0);
    // Snapshot before the display summary is enriched/overwritten with CSV counts.
    let expected = (summary.official_shots_fired, summary.official_shots_hit);
    let has_summary_counts = hit_count.is_some() || miss_count.is_some();
    let counts_agree = summary.perf_file_matched && expected.0 > 0 && count_rows_unique
        && (has_summary_counts || weapon_rows > 0)
        && (!has_summary_counts || totals == Some(expected))
        && (weapon_rows == 0 || table == Some(expected));
    if let Some((fired, hits)) = totals.or_else(|| {
        table.filter(|_| !summary.perf_file_matched || summary.official_shots_fired == 0)
    }) {
        if fired == 0
            && summary.perf_file_matched
            && (summary.official_shots_fired > 0 || summary.official_shots_hit > 0)
        {
            eprintln!(
                "成绩表零计数与官方成绩冲突，保留官方开火和命中数：{}",
                path.display()
            );
        } else {
            summary.official_shots_fired = fired;
            summary.official_shots_hit = hits;
        }
    } else if !summary.perf_file_matched {
        return Err("成绩表缺少完整有效的开火和命中数".into());
    } else if hit_count.is_some() || miss_count.is_some() {
        eprintln!(
            "成绩表的命中或未命中计数缺失、非法或越界，保留官方计数：{}",
            path.display()
        );
    }

    let rows = u32::try_from(kill_times.len()).map_err(|_| "击杀行数越界")?;
    if rows > 0 && csv_kills.is_some_and(|k| k != rows) {
        eprintln!(
            "击杀汇总与有效行数不一致：汇总 {:?}，有效行 {}，文件 {}",
            csv_kills,
            rows,
            path.display()
        );
    }
    if let Some(total) = csv_kills.or((rows > 0).then_some(summary.official_kills)) {
        summary.official_kills = total.max(rows);
        summary.official_kills_verified = true;
    }

    let since_start =
        |time: f64| challenge_start_sec.map(|start| (time - start).rem_euclid(86_400.0));
    summary.csv_kill_timestamps_ms = kill_times
        .values()
        .filter_map(|&t| since_start(t))
        .map(|sec| (sec * 1000.0).round())
        .collect();
    let paused = pause_duration.unwrap_or(0.0);
    let fight = fight_time_sec.filter(|s| is_usable_csv_duration(*s));
    let end = challenge_end_sec.and_then(since_start);
    let last_kill = summary.csv_kill_timestamps_ms.last().map(|ms| ms / 1000.0);
    let active = end
        .or(last_kill)
        .map(|s| s - paused)
        .filter(|s| is_usable_csv_duration(*s));
    summary.csv_wall_duration_sec = active.unwrap_or(0.0);
    summary.csv_fight_time_sec = fight.unwrap_or(0.0);

    // 有明确结束时间就按墙钟扣暂停；否则末杀只提供下界，不能截掉后续开火。
    // 没有 Fight Time 时保留普通计时局的 .perf，长预算局仍允许按末杀估算。
    // A matched normal minute with a witnessed near-final perf tick,
    // independently reconciled totals, explicit completion and zero pauses
    // is not shortened by Fight Time (which can stop at the last combat
    // action). Do not treat a default or unobserved budget as evidence.
    let score_matches = score_seen && original_perf_score.is_finite() && summary.official_score.is_finite()
        && (f64::from(original_perf_score) - f64::from(summary.official_score)).abs()
            <= 0.0001_f64.max(f64::from(original_perf_score.abs().max(summary.official_score.abs())) * 1e-5);
    let completed_timer = minute == MinuteClock::ReachedLastTick
        && counts_agree
        && score_clock_valid
        && time_remaining == Some(0.0)
        && pause_count == Some(0)
        && pause_duration == Some(0.0)
        && !summary.has_pause()
        && !unique_clock_fields.contains("Challenge End")
        && challenge_start_sec.is_some()
        && summary.duration_sec == 60.0
        && score_matches;
    let actual = match (end, active, fight) {
        (None, active, fight) if completed_timer => Some(
            active.unwrap_or(0.0).max(fight.unwrap_or(0.0)).max(summary.duration_sec),
        ),
        (None, Some(kill), Some(fight)) => Some(kill.max(fight)),
        (None, Some(kill), None) if summary.perf_file_matched && summary.duration_sec <= 300.0 => {
            Some(kill.max(summary.duration_sec))
        }
        _ => active.or(fight),
    };
    if let Some(actual) = actual {
        if summary.wall_end_epoch_ms.is_none() {
            if let Some(start) = parse_iso8601_epoch_ms(&summary.timestamp_utc) {
                let wall_ms = ((actual + paused) * 1000.0).round() as u64;
                summary.wall_end_epoch_ms = i64::try_from(start.saturating_add(wall_ms)).ok();
            }
        }
        let old = summary.duration_sec;
        // CSV 兜底的默认 60s 并非实测，不参与 .perf 的 5s 容差判断。
        if !summary.perf_file_matched || (old - actual).abs() > 5.0 {
            summary.scenario_budget_sec = if old > actual + 5.0 { old } else { 0.0 };
            summary.duration_sec = actual;
        }
    }

    // Normal exports often omit Challenge End. A genuine late .perf sample and
    // explicit zero pauses prove the first 50 s, not silence after the last tick.
    let no_pauses = pause_count == Some(0) && pause_duration == Some(0.0);
    let aligned_end = end.zip(fight).is_some_and(|(end, active)| (end-active).abs() < 0.002)
        && pause_count.is_none_or(|n| n == 0) && pause_duration.is_none_or(|t| t == 0.0)
        && (!unique_clock_fields.contains("Pause Count") || pause_count.is_some())
        && (!unique_clock_fields.contains("Pause Duration") || pause_duration.is_some());
    // Stats names carry the local completion/write time truncated to whole seconds.
    // Compare its time of day to the CSV's own local start (UTC header/mtime are not substitutes).
    let file_elapsed = path.file_name().and_then(|n|n.to_str())
        .and_then(|s|s.strip_suffix(" Stats.csv")).and_then(|s|s.rsplit_once(" - Challenge - "))
        .and_then(|(_,s)|s.rsplit_once('-')).filter(|(date,t)|date.len()==10 && t.len()==8)
        .and_then(|(_,t)|parse_hms_to_sec_of_day(&t.replace('.',":"))).and_then(since_start);
    let score_proof = HistoryCsvProof {
        pb_rules: pb_settings.finish(),
        chart_hash_matches: summary.perf_file_matched && !summary.scenario_hash.is_empty()
            && score_clock_valid && unique_clock_fields.contains("Hash"),
        chart_no_pause: no_pauses,
        chart_fired_conflict: (has_summary_counts && totals.is_none_or(|p|p.0!=expected.0))
            || (weapon_rows>0 && table.is_none_or(|p|p.0!=expected.0)) || !count_rows_unique,
        chart_hits_conflict: (has_summary_counts && totals.is_none_or(|p|p.1!=expected.1))
            || (weapon_rows>0 && table.is_none_or(|p|p.1!=expected.1)) || !count_rows_unique,
        chart_score_matches: score_matches,
        kill_sectors: 0,
        has_score_clock: score_clock_valid && unique_clock_fields.contains("Scenario")
            && challenge_start_sec.is_some() && (no_pauses || aligned_end)
            && (!unique_clock_fields.contains("Challenge End") || end.is_some()),
        end_seconds: end, time_remaining, file_elapsed,
        reconciled_counts_no_pause: counts_agree && no_pauses,
    };
    if minute == MinuteClock::Unknown || !sector_input_valid || rows == 0
        || perf_kills != Some(rows) || csv_kills.is_some_and(|n| n != rows)
        || !kill_times.keys().copied().eq(1..=rows) { return Ok(score_proof); }
    let kill_sectors = match end {
        Some(elapsed) if (59.999..=60.1).contains(&elapsed)
            && (no_pauses || fight.is_some_and(|active| (elapsed - active).abs() < 0.002)) => 6,
        None if minute == MinuteClock::ReachedLastTick && no_pauses => 5,
        _ => 0,
    };
    Ok(HistoryCsvProof {kill_sectors, ..score_proof})
}
