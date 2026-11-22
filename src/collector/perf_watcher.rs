use crate::types::OfficialPerfSummary;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const DEFAULT_KOVAAK_PERF_DIR: &str =
    r"D:\STEAM\steamapps\common\FPSAimTrainer\FPSAimTrainer\performances";
pub const DEFAULT_KOVAAK_STATS_DIR: &str =
    r"D:\STEAM\steamapps\common\FPSAimTrainer\FPSAimTrainer\stats";

pub struct PerfWatcher {
    pub perf_dir: PathBuf,
    pub stats_dir: PathBuf,
    known_perfs: HashSet<PathBuf>,
    known_csvs: HashSet<PathBuf>,
}

impl PerfWatcher {
    pub fn new() -> Self {
        let perf_dir = PathBuf::from(DEFAULT_KOVAAK_PERF_DIR);
        let stats_dir = PathBuf::from(DEFAULT_KOVAAK_STATS_DIR);
        let known_perfs = Self::list_files(&perf_dir, ".perf");
        let known_csvs = Self::list_files(&stats_dir, "Stats.csv");
        Self {
            perf_dir,
            stats_dir,
            known_perfs,
            known_csvs,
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

    /// Check if a new `.perf` or `Stats.csv` file has landed on disk since challenge start.
    pub fn poll_new_summary(&mut self) -> Option<OfficialPerfSummary> {
        let cur_perfs = Self::list_files(&self.perf_dir, ".perf");
        let mut new_perfs: Vec<PathBuf> = cur_perfs.difference(&self.known_perfs).cloned().collect();
        new_perfs.sort();

        if let Some(newest_perf) = new_perfs.last() {
            for p in &new_perfs {
                self.known_perfs.insert(p.clone());
            }
            if let Ok(mut summary) = parse_perf_protobuf(newest_perf) {
                // Also try matching Stats.csv for exact score/hits if present
                let stem = newest_perf
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .trim_end_matches(" Performance.perf");
                let csv_path = self.stats_dir.join(format!("{} Stats.csv", stem));
                if csv_path.exists() {
                    self.known_csvs.insert(csv_path.clone());
                    let _ = enrich_from_stats_csv(&csv_path, &mut summary);
                }
                return Some(summary);
            }
        }

        // Fallback: check if a new Stats.csv appeared without a .perf
        let cur_csvs = Self::list_files(&self.stats_dir, "Stats.csv");
        let mut new_csvs: Vec<PathBuf> = cur_csvs.difference(&self.known_csvs).cloned().collect();
        new_csvs.sort();
        if let Some(newest_csv) = new_csvs.last() {
            for p in &new_csvs {
                self.known_csvs.insert(p.clone());
            }
            let mut summary = OfficialPerfSummary {
                perf_file_matched: true,
                duration_sec: 60.0,
                ..Default::default()
            };
            if enrich_from_stats_csv(newest_csv, &mut summary).is_ok() {
                return Some(summary);
            }
        }

        None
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
                                summary.timestamp_utc = format!("{}", ts);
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
        let now_sec = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        summary.timestamp_utc = format!("{}Z", now_sec);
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
