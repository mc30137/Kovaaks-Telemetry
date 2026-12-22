//! Real, fixed 10 s click sectors. Only compare strictly earlier, matched runs;
//! do not combine sectors into an imaginary round. Rebuilt with the history index.
use super::data::{parse_timestamp_utc_to_epoch_ms, SessionSummaryEntry};
use super::i18n::UiLang;
use super::official_history::{HistoryRunRow, OfficialRunRecord, RunId};
use eframe::egui;
use std::collections::HashMap;

const SECTOR: usize = 10;
const N: usize = 6;
const MIN_PRIOR: usize = 3;
type Seconds = [u32; SECTOR * N];
/// Exact recorded values (float bits avoid grouping subtly different trials).
#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
pub(super) struct Settings {
    cm_per_360: u32,
    dpi: u32,
    fov: u32,
}

impl Settings {
    pub(super) fn measured(cm: f32, dpi: u32, fov: f32, changed: Option<bool>) -> Option<Self> {
        (changed == Some(false)
            && dpi > 0
            && cm.is_finite()
            && cm > 0.0
            && fov.is_finite()
            && fov > 0.0
            && fov < 180.0)
            .then_some(Self {
                cm_per_360: cm.to_bits(),
                dpi,
                fov: fov.to_bits(),
            })
    }
}

fn count_seconds(stamps: &[f64]) -> Option<Seconds> {
    let mut counts = [0u32; SECTOR * N];
    let mut last = 0.0;
    for &ms in stamps {
        if !(0.0..60_000.0).contains(&ms) || ms < last || ms.fract() != 0.0 {
            return None;
        }
        let bin = &mut counts[(ms / 1000.0) as usize];
        *bin = bin.checked_add(1)?;
        last = ms;
    }
    (!stamps.is_empty()).then_some(counts)
}

#[derive(Debug, PartialEq)]
pub(super) struct Highlight {
    sector: usize,
    kills: u32,
    previous: u32,
    compared: usize,
    seconds: [u32; SECTOR],
}

impl Highlight {
    pub(super) fn show(&self, ui: &mut egui::Ui, lang: UiLang) {
        let start = self.sector * SECTOR;
        let end = start + SECTOR;
        let (now, old, count) = (self.kills, self.previous, self.compared);
        let title = match lang {
            UiLang::Zh => format!("个人最佳赛段 · {start}–{end} 秒：{now} 杀（此前 {old} 杀）"),
            UiLang::En => {
                format!("Personal best sector · {start}–{end}s: {now} kills (previously {old})")
            }
        };
        egui::CollapsingHeader::new(title).show(ui, |ui| {
            ui.label(match lang {
                UiLang::Zh => format!("对比此前 {count} 局可核实的同一赛段：场景版本、记录的 DPI、水平灵敏度和视野均相同。"),
                UiLang::En => format!("Compared with {count} earlier verified same-index sectors at the same scenario revision, recorded DPI, horizontal sensitivity and FOV."),
            });
            let series = self.seconds.map(|n| n.to_string()).join(" · ");
            ui.label(match lang {
                UiLang::Zh => format!("从第 {start} 秒起，每秒击杀：{series}"),
                UiLang::En => format!("Kills per second from {start}s: {series}"),
            });
        });
    }
}

#[derive(Default)]
struct Baseline {
    n: [usize; N],
    best: [u32; N],
}

impl Baseline {
    fn observe(&mut self, seconds: &Seconds, covered: u8) -> Option<Highlight> {
        let mut winner = None;
        let mut best_gain = 0;
        for (i, slice) in seconds
            .chunks_exact(SECTOR)
            .take(usize::from(covered))
            .enumerate()
        {
            // Total across all bins cannot exceed the independently verified u32 kill count.
            let kills: u32 = slice.iter().sum();
            let gain = kills.saturating_sub(self.best[i]);
            if self.n[i] >= MIN_PRIOR && gain > best_gain {
                best_gain = gain;
                winner = Some(Highlight {
                    sector: i,
                    kills,
                    previous: self.best[i],
                    compared: self.n[i],
                    seconds: slice.try_into().unwrap(),
                });
            }
            self.best[i] = self.best[i].max(kills);
            self.n[i] += 1;
        }
        winner
    }
}

pub(super) fn for_history(
    rows: &[HistoryRunRow],
    sessions: &[SessionSummaryEntry],
    official: &[OfficialRunRecord],
) -> HashMap<RunId, Highlight> {
    let by_csv: HashMap<_, _> = official
        .iter()
        .filter(|o| o.verified_sectors > 0)
        .filter_map(|o| Some((o.csv_path.as_ref()?, o)))
        .collect();
    let mut cohorts: HashMap<(&str, &str, Settings), Vec<(u64, &RunId, Seconds, u8)>> =
        HashMap::new();
    for row in rows {
        let Some(session) = row.telemetry_index.and_then(|i| sessions.get(i)) else {
            continue;
        };
        let Some(settings) = session.sector_settings else {
            continue;
        };
        let Some(official) = row.evidence.csv_path.as_ref().and_then(|p| by_csv.get(p)) else {
            continue;
        };
        if !row.badge.is_complete()
            || session.is_synthetic
            || session.is_empty_run
            || session.scenario_hash.trim().is_empty()
            || session.scenario_hash != official.summary.scenario_hash
            || session.kills_total != official.summary.official_kills
            || !session
                .file_name
                .contains(&format!("_{}_", official.stem_tag20))
            || parse_timestamp_utc_to_epoch_ms(&session.timestamp_utc) != Some(row.epoch_ms)
        {
            continue;
        }
        let Some(seconds) = count_seconds(&official.summary.csv_kill_timestamps_ms) else {
            continue;
        };
        cohorts
            .entry((&row.scenario_key, &session.scenario_hash, settings))
            .or_default()
            .push((row.epoch_ms, &row.id, seconds, official.verified_sectors));
    }
    let mut highlights = HashMap::new();
    for (_, mut group) in cohorts {
        group.sort_unstable_by_key(|r| r.0);
        let mut prior = Baseline::default();
        for batch in group.chunk_by(|a, b| a.0 == b.0) {
            // Ambiguous ordering, potentially duplicate imports. Neither count nor promote.
            if let [(_, id, seconds, covered)] = batch {
                if let Some(record) = prior.observe(seconds, *covered) {
                    highlights.insert((*id).clone(), record);
                }
            }
        }
    }
    highlights
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_or_changed_settings_are_not_a_cohort() {
        let valid = Settings::measured(30., 800, 90., Some(false)).unwrap();
        assert_ne!(Some(valid), Settings::measured(30., 1600, 90., Some(false)));
        assert_ne!(Some(valid), Settings::measured(31., 800, 90., Some(false)));
        for (cm, dpi, fov, changed) in [
            (0., 800, 90., Some(false)),
            (30., 0, 90., Some(false)),
            (30., 800, 90., None),
            (30., 800, 90., Some(true)),
            (30., 800, f32::NAN, Some(false)),
        ] {
            assert_eq!(Settings::measured(cm, dpi, fov, changed), None);
        }
    }

    #[test]
    fn exact_boundaries_and_a_dry_finish() {
        let s = count_seconds(&[0., 9999., 10000., 10000., 49999.]).unwrap();
        assert_eq!((s[0], s[9], s[10], s[49], s[59]), (1, 1, 2, 1, 0));
        for bad in [
            vec![],
            vec![60000.],
            vec![-1.],
            vec![f64::NAN],
            vec![1., 0.],
            vec![1.5],
        ] {
            assert!(count_seconds(&bad).is_none());
        }
    }
    #[test]
    fn uncertain_final_seconds_neither_set_nor_lower_the_last_sector_record() {
        let mut prior = Baseline::default();
        let mut old = [0; 60];
        old[59] = 50;
        for _ in 0..4 {
            assert!(prior.observe(&old, 5).is_none());
        }
        let mut full = [0; 60];
        full[55] = 2;
        for _ in 0..3 {
            assert!(prior.observe(&full, 6).is_none());
        }
        full[55] = 3;
        assert!(prior.observe(&full, 5).is_none());
        let win = prior.observe(&full, 6).unwrap();
        assert_eq!(
            (win.sector, win.previous, win.kills, win.compared),
            (5, 2, 3, 3)
        );
    }

    #[test]
    fn only_show_a_real_positive_record_against_the_same_sector() {
        let mut baseline = Baseline::default();
        let mut old = [0; 60];
        old[0] = 15;
        old[20] = 10;
        old[30] = 12;
        old[45] = 40;
        for _ in 0..3 {
            assert!(baseline.observe(&old, 6).is_none());
        }
        assert!(baseline.observe(&old, 6).is_none());
        let mut new = [0; 60];
        new[0] = 16;
        new[20] = 8;
        new[29] = 5;
        new[30] = 15;
        let r = baseline.observe(&new, 6).unwrap();
        assert_eq!((r.sector, r.kills, r.previous, r.compared), (2, 13, 10, 4));
        // Same gain in segment 3: deterministic first tie. Lower whole-round score still celebrates.
        assert_eq!(r.seconds.iter().sum::<u32>(), 13);
        assert!(baseline.observe(&new, 6).is_none());
    }
}
