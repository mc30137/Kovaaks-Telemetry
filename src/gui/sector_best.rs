//! Compare sliding windows only against strictly earlier matched runs at the same offset.
use super::data::{parse_timestamp_utc_to_epoch_ms, SessionSummaryEntry};
use super::official_history::{HistoryRunRow, OfficialRunRecord, RunId};
use std::cmp::Reverse;
use std::collections::HashMap;

pub(crate) const WINDOW_SIZES: [usize; 4] = [2, 3, 5, 10];
pub(crate) const DEFAULT_WINDOW_SEC: usize = 3;

pub(super) const MIN_PRIOR: usize = 3;
const TOTAL_SECS: usize = 60;
type Seconds = [u32; TOTAL_SECS];

/// Exact recorded values (float bits avoid grouping subtly different trials).
#[derive(Debug, Clone, Copy, Eq, PartialEq, Hash)]
pub(crate) struct Settings {
    cm_per_360: u32,
    dpi: u32,
    fov: u32,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct SectorContext {
    pub settings: Settings,
    pub beam: bool,
    pub click_minute: bool,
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
    let mut counts = [0u32; TOTAL_SECS];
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowHighlight {
    pub(crate) window_sec: usize,
    pub(crate) start_sec: usize,
    pub(crate) end_sec: usize,
    pub(crate) kills: u32,
    pub(crate) previous: u32,
    pub(crate) compared: usize,
    /// Per-second kill counts for `start_sec..end_sec` (`seconds.len() == window_sec`).
    pub(crate) seconds: Vec<u32>,
}

impl WindowHighlight {
    pub(crate) fn gain(&self) -> u32 {
        self.kills.saturating_sub(self.previous)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RunHighlights {
    windows: [Option<WindowHighlight>; 4],
}

impl RunHighlights {
    pub(crate) fn get(&self, window_sec: usize) -> Option<&WindowHighlight> {
        let idx = WINDOW_SIZES.iter().position(|&w| w == window_sec)?;
        self.windows[idx].as_ref()
    }

    /// Tries `preferred_sec`, then falls back in order `[3, 5, 10, 2]`.
    pub(crate) fn best_or_preferred(&self, preferred_sec: usize) -> Option<&WindowHighlight> {
        self.get(preferred_sec)
            .or_else(|| [3usize, 5, 10, 2].into_iter().find_map(|w| self.get(w)))
    }

    pub(crate) fn available_windows(&self) -> Vec<usize> {
        WINDOW_SIZES
            .iter()
            .copied()
            .filter(|&w| self.get(w).is_some())
            .collect()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.windows.iter().all(Option::is_none)
    }

    #[cfg(test)]
    pub(crate) fn set_for_test(&mut self, hl: WindowHighlight) {
        if let Some(idx) = WINDOW_SIZES.iter().position(|&w| w == hl.window_sec) {
            self.windows[idx] = Some(hl);
        }
    }
}

struct Baseline {
    n: [[usize; TOTAL_SECS]; 4],
    best: [[u32; TOTAL_SECS]; 4],
}

impl Default for Baseline {
    fn default() -> Self {
        Self {
            n: [[0; TOTAL_SECS]; 4],
            best: [[0; TOTAL_SECS]; 4],
        }
    }
}

impl Baseline {
    fn observe(&mut self, seconds: &Seconds, covered: u8) -> RunHighlights {
        let covered_secs = (usize::from(covered) * 10).min(TOTAL_SECS);
        let mut record = RunHighlights::default();
        for (wi, &w) in WINDOW_SIZES.iter().enumerate() {
            if covered_secs < w {
                continue;
            }
            let mut winner = None;
            for start in 0..=covered_secs - w {
                let slice = &seconds[start..start + w];
                // The independently verified u32 kill total bounds every window.
                let kills: u32 = slice.iter().sum();
                let prev_best = self.best[wi][start];
                let prev_n = self.n[wi][start];
                let gain = kills.saturating_sub(prev_best);
                if prev_n >= MIN_PRIOR && gain > 0 {
                    let leading_zeros = slice.iter().take_while(|&&k| k == 0).count();
                    let key = (gain, kills, Reverse(leading_zeros), Reverse(start));
                    if winner.is_none_or(|(best_key, _, _)| key > best_key) {
                        winner = Some((key, prev_best, prev_n));
                    }
                }
                self.best[wi][start] = prev_best.max(kills);
                self.n[wi][start] = prev_n + 1;
            }
            if let Some(((_, kills, _, Reverse(start)), previous, compared)) = winner {
                record.windows[wi] = Some(WindowHighlight {
                    window_sec: w,
                    start_sec: start,
                    end_sec: start + w,
                    kills,
                    previous,
                    compared,
                    seconds: seconds[start..start + w].to_vec(),
                });
            }
        }
        record
    }
}

type CohortKey<'a> = (&'a str, &'a str, Settings);
type CohortEntry<'a> = (u64, &'a RunId, Seconds, u8);

pub(crate) fn for_history(
    rows: &[HistoryRunRow],
    sessions: &[SessionSummaryEntry],
    official: &[OfficialRunRecord],
) -> (HashMap<RunId, RunHighlights>, HashMap<RunId, super::score_sectors::Selection>) {
    if official.is_empty() || sessions.is_empty() || rows.is_empty() {
        return Default::default();
    }
    let by_csv: HashMap<_, _> = official
        .iter()
        .filter_map(|o| Some((o.csv_path.as_ref()?, o)))
        .collect();
    if by_csv.is_empty() {
        return Default::default();
    }
    let mut tag = String::new();
    let mut cohorts: HashMap<CohortKey<'_>, Vec<CohortEntry<'_>>> = HashMap::new();
    let mut score_groups = HashMap::new();
    for row in rows {
        let Some(session) = row.telemetry_index.and_then(|i| sessions.get(i)) else {
            continue;
        };
        let Some(context) = session.sector_settings else {
            continue;
        };
        let settings = context.settings;
        let Some(official) = row.evidence.csv_path.as_ref().and_then(|p| by_csv.get(p)) else {
            continue;
        };
        if official.score_trace.is_none() && (!context.click_minute || official.verified_sectors == 0) {
            continue;
        }
        tag.clear();
        tag.push('_');
        tag.push_str(&official.stem_tag20);
        tag.push('_');
        if row.evidence.had_pause || official.summary.has_pause() || !row.badge.is_complete()
            || session.is_synthetic
            || session.is_empty_run
            || session.scenario_hash.trim().is_empty()
            || session.scenario_hash != official.summary.scenario_hash
            || !session.file_name.contains(&tag)
            || parse_timestamp_utc_to_epoch_ms(&session.timestamp_utc) != Some(row.epoch_ms)
        {
            continue;
        }
        if let Some(trace) = official.score_trace.as_ref().filter(|trace| {
            super::score_sectors::scores_match(session.official_score as f64, official.summary.official_score as f64)
            && (session.duration_sec - trace.seconds() as f64).abs() <= 0.15
            && parse_timestamp_utc_to_epoch_ms(&official.summary.timestamp_utc) == Some(row.epoch_ms)
        }) {
            score_groups.entry((&row.scenario_key, &session.scenario_hash, settings, context.beam, trace.scale, trace.seconds()))
                .or_insert_with(Vec::new).push((row.epoch_ms, &row.id, trace));
        }
        if !context.click_minute || official.verified_sectors == 0 || session.kills_total != official.summary.official_kills { continue; }
        let Some(seconds) = count_seconds(&official.summary.csv_kill_timestamps_ms) else {
            continue;
        };
        cohorts
            .entry((&row.scenario_key, &session.scenario_hash, settings))
            .or_default()
            .push((row.epoch_ms, &row.id, seconds, official.verified_sectors));
    }
    let mut highlights = HashMap::new();
    for (_, group) in cohorts {
        collect_cohort(group, &mut highlights);
    }
    let mut scores = HashMap::new();
    for (_, group) in score_groups {
        super::score_sectors::collect(group, &mut scores);
    }
    (highlights, scores)
}

fn collect_cohort(
    mut group: Vec<(u64, &RunId, Seconds, u8)>,
    highlights: &mut HashMap<RunId, RunHighlights>,
) {
    group.sort_unstable_by_key(|r| r.0);
    let mut prior = Baseline::default();
    for batch in group.chunk_by(|a, b| a.0 == b.0) {
        // Ambiguous ordering, potentially duplicate imports. Neither count nor promote.
        if let [(_, id, seconds, covered)] = batch {
            let record = prior.observe(seconds, *covered);
            if !record.is_empty() {
                highlights.insert((*id).clone(), record);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_or_changed_settings_are_not_a_cohort() {
        let valid = Settings::measured(30., 800, 90., Some(false)).unwrap();
        assert_ne!(Some(valid), Settings::measured(30., 1600, 90., Some(false)));
        assert_ne!(Some(valid), Settings::measured(31., 800, 90., Some(false)));
        assert_ne!(
            Some(valid),
            Settings::measured(30.0_f32.next_up(), 800, 90., Some(false))
        );
        assert_ne!(
            Some(valid),
            Settings::measured(30., 800, 90.0_f32.next_up(), Some(false))
        );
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
        assert_eq!(count_seconds(&[59999.]).unwrap()[59], 1);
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
    fn uncertain_final_seconds_neither_set_nor_lower_windows_touching_last_10s() {
        let mut prior = Baseline::default();
        let mut uncertain = [0; TOTAL_SECS];
        uncertain[50] = 50;
        uncertain[59] = 50;
        for _ in 0..4 {
            assert!(prior.observe(&uncertain, 5).is_empty());
        }
        for (wi, w) in WINDOW_SIZES.into_iter().enumerate() {
            assert_eq!(prior.n[wi][50 - w], 4);
            for start in 51 - w..=60 - w {
                assert_eq!((prior.n[wi][start], prior.best[wi][start]), (0, 0));
            }
        }

        let mut full = [0; TOTAL_SECS];
        full[59] = 2;
        for _ in 0..3 {
            assert!(prior.observe(&full, 6).is_empty());
        }
        assert!(prior.observe(&[0; TOTAL_SECS], 5).is_empty());
        assert!(prior.observe(&uncertain, 5).is_empty());
        full[59] = 3;
        let record = prior.observe(&full, 6);
        for w in WINDOW_SIZES {
            let win = record.get(w).unwrap();
            assert_eq!((win.start_sec, win.end_sec), (60 - w, 60));
            assert_eq!((win.previous, win.kills, win.compared), (2, 3, 3));
        }
    }

    #[test]
    fn sliding_windows_detect_cross_boundary_burst_and_anchor_without_leading_zeros() {
        let mut prior = Baseline::default();
        let mut old = [0; TOTAL_SECS];
        old[45] = 40;
        for _ in 0..3 {
            assert!(prior.observe(&old, 6).is_empty());
        }
        let mut burst = [0; TOTAL_SECS];
        burst[20..23].copy_from_slice(&[2, 1, 2]);
        let record = prior.observe(&burst, 6);
        for w in WINDOW_SIZES {
            let win = record.get(w).unwrap();
            assert_eq!((win.start_sec, win.end_sec), (20, 20 + w));
            assert_eq!(win.seconds, burst[20..20 + w]);
            assert_eq!(win.gain(), if w == 2 { 3 } else { 5 });
        }

        let mut crossing = [0; TOTAL_SECS];
        crossing[9..12].copy_from_slice(&[3, 2, 1]);
        let record = prior.observe(&crossing, 6);
        for w in WINDOW_SIZES {
            let win = record.get(w).unwrap();
            assert_eq!((win.start_sec, win.end_sec), (9, 9 + w));
            assert_eq!(win.kills, if w == 2 { 5 } else { 6 });
        }
    }

    #[test]
    fn only_positive_gain_celebrates_and_same_timestamp_ties_skipped() {
        let ids = (0..9)
            .map(|i| RunId::Official(i.to_string()))
            .collect::<Vec<_>>();
        let run = |i: usize, time, kills| {
            let mut seconds = [0; TOTAL_SECS];
            seconds[0] = kills;
            (time, &ids[i], seconds, 6)
        };
        let mut highlights = HashMap::new();
        collect_cohort(
            vec![
                run(8, 8, 4),
                run(0, 1, 1),
                run(1, 2, 1),
                run(2, 3, 1),
                run(3, 4, 50),
                run(4, 4, 60),
                run(5, 5, 3),
                run(6, 6, 3),
                run(7, 7, 2),
            ],
            &mut highlights,
        );
        assert_eq!(highlights.len(), 2);
        for w in WINDOW_SIZES {
            let first = highlights[&ids[5]].get(w).unwrap();
            assert_eq!((first.previous, first.gain(), first.compared), (1, 2, 3));
            let last = highlights[&ids[8]].get(w).unwrap();
            assert_eq!((last.previous, last.gain(), last.compared), (3, 1, 6));
        }
    }

    #[test]
    fn best_or_preferred_and_available_windows_behave_deterministically() {
        let mut prior = Baseline::default();
        for _ in 0..3 {
            prior.observe(&[0; TOTAL_SECS], 6);
        }
        let mut record = prior.observe(&[1; TOTAL_SECS], 6);
        assert_eq!(record.available_windows(), vec![2, 3, 5, 10]);
        assert_eq!(record.best_or_preferred(10).unwrap().window_sec, 10);
        assert!(record.get(4).is_none());
        for w in [DEFAULT_WINDOW_SEC, 5, 10, 2] {
            assert_eq!(record.best_or_preferred(4).unwrap().window_sec, w);
            let idx = WINDOW_SIZES.iter().position(|&size| size == w).unwrap();
            record.windows[idx] = None;
        }
        assert!(record.is_empty());
        assert!(record.available_windows().is_empty());
        assert!(record.best_or_preferred(DEFAULT_WINDOW_SEC).is_none());
    }
}
