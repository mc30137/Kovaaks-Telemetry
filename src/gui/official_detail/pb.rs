//! Historical accuracy is the selected official PB's native evidence, never the
//! best *drawable* run. A higher or tied unproven settlement disables the reference.
//! All scan/selection/IO is off the render and capture paths; only four derived
//! curves (including negative results) and at most one in-flight job are retained.
use super::counts::{self, CountPoint};
use crate::collector::perf_watcher::{
    parse_perf_protobuf_with_timeline, read_history_csv, HistoryCsvProof, PerfDecodedRun,
};
use crate::gui::data::{format_epoch_ms_short_local, parse_timestamp_utc_to_epoch_ms};
use crate::gui::official_history::{official_file_key, OfficialFileKey};
use std::{
    cmp::Ordering,
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::{
        mpsc::{self, Receiver, TryRecvError},
        Arc,
    },
};

#[derive(Clone, Debug)]
pub(crate) struct PriorAccuracy {
    pub(crate) points: Arc<Vec<CountPoint>>,
    pub(crate) source: String,
    pub(crate) score: f32,
}

#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct Evidence {
    start: Option<u64>,
    end: Option<f64>,
    scale: Option<u32>,
    rules: Option<[u8; 32]>,
    perf_score: Option<f32>,
    score_agrees: bool,
    counts_proven: bool,
    stopped_early: bool,
    paused: bool,
}
impl Evidence {
    pub(crate) fn with_pause(mut self, paused: bool) -> Self {
        self.paused |= paused;
        self
    }

    pub(crate) fn from_decoded(d: &PerfDecodedRun) -> Self {
        Self {
            start: d.chart_clock.native_start_ms.and_then(|t| {
                if t < 100_000_000_000 {
                    t.checked_mul(1000)
                } else {
                    Some(t)
                }
            }),
            paused: d.summary.has_pause() || d.chart_clock.paused,
            perf_score: d
                .summary
                .official_score
                .is_finite()
                .then_some(d.summary.official_score),
            ..Default::default()
        }
    }
    pub(crate) fn witness(&mut self, d: &PerfDecodedRun, p: &HistoryCsvProof) {
        self.paused |= d.summary.has_pause() || d.chart_clock.paused;
        self.end = d.chart_clock.verified_end(p);
        self.scale = self.end.map(|_| d.time_scale.to_bits());
        self.rules = if p.chart_hash_matches {
            p.pb_rules
        } else {
            None
        };
        self.score_agrees = p.chart_score_matches && p.chart_hash_matches;
        self.stopped_early = p.has_score_clock && p.time_remaining.is_some_and(|r| r > 0.);
        self.counts_proven =
            p.reconciled_counts_no_pause && p.chart_hash_matches && p.chart_score_matches;
    }
}

pub(crate) struct Row {
    pub(crate) scenario: String,
    pub(crate) hash: String,
    pub(crate) score: f32,
    pub(crate) ev: Evidence,
    pub(crate) perf: Option<OfficialFileKey>,
    pub(crate) csv: Option<OfficialFileKey>,
    pub(crate) stem: String,
}
impl Row {
    fn full_key(&self) -> bool {
        !self.hash.is_empty()
            && self.ev.rules.is_some()
            && self.ev.end.is_some()
            && self.ev.scale.is_some()
            && self.ev.start.is_some()
    }
    fn may_match(&self, current: &Self) -> bool {
        !self.ev.stopped_early && !self.ev.paused
            && (self.hash.is_empty() || self.hash == current.hash)
            && self.ev.rules.is_none_or(|r| Some(r) == current.ev.rules)
            && self.ev.scale.is_none_or(|v| Some(v) == current.ev.scale)
            && self.ev.end.is_none_or(|v| Some(v) == current.ev.end)
    }
    fn rank(&self) -> Option<f32> {
        // CSV settlement is the ranked value; close native f32 rounding must not rerank plays.
        if self.ev.score_agrees && self.score.is_finite() {
            return Some(self.score);
        }
        match (self.score.is_finite(), self.ev.perf_score) {
            (true, Some(v)) => Some(self.score.max(v)),
            (true, None) => Some(self.score),
            (false, v) => v,
        }
    }
}

// Filename wall-clock completion, used only to rule out a clearly future orphan;
// not used to promote a candidate or establish its effective training duration.
fn local_end(stem: &str) -> Option<u64> {
    let s = stem.rsplit_once(" - Challenge - ")?.1;
    if s.len() != 19 || !s.is_ascii() {
        return None;
    }
    let (d, t) = s.split_at(10);
    if t.as_bytes().first() != Some(&b'-') {
        return None;
    }
    parse_timestamp_utc_to_epoch_ms(&format!(
        "{}T{}Z",
        d.replace('.', "-"),
        t[1..].replace('.', ":")
    ))
}

#[derive(Default)]
pub(crate) struct Index {
    rows: Vec<Row>,
    by_path: HashMap<PathBuf, usize>,
    groups: HashMap<String, Vec<usize>>,
}
impl Index {
    pub(crate) fn new(rows: Vec<Row>) -> Self {
        let mut out = Self {
            rows,
            ..Default::default()
        };
        for (i, r) in out.rows.iter().enumerate() {
            if let Some(k) = &r.perf {
                out.by_path.insert(k.0.clone(), i);
            }
            out.groups.entry(r.scenario.clone()).or_default().push(i);
        }
        out
    }
    // One O(n_scenario) selection per cache miss, O(1) extra space. No windows compared here.
    fn select(&self, cur: usize) -> Option<usize> {
        let current = self.rows.get(cur)?;
        if !current.full_key() || current.ev.stopped_early || current.ev.paused {
            return None;
        }
        let cutoff = current.ev.start?;
        let mut high = f32::NEG_INFINITY;
        let mut best = None;
        for &i in self.groups.get(&current.scenario)? {
            let r = &self.rows[i];
            if i == cur || !r.may_match(current) {
                continue;
            }
            if r.ev.start == Some(cutoff) {
                // Two imports claim to be the selected compatible run: do not bind either.
                return None;
            }
            if r.ev.start.is_some_and(|ts| ts > cutoff) {
                continue;
            }
            // A verified overlapping run had not finished when this run began.
            if r.ev
                .start
                .zip(r.ev.end)
                .is_some_and(|(ts, sec)| ts.saturating_add((sec * 1000.).round() as u64) > cutoff)
            {
                continue;
            }

            if r.ev.start.is_none()
                // Even treating its printed wall clock as UTC+24 (broader than any
                // civilian zone), this settlement could not have existed at our native UTC start.
                && local_end(&r.stem).is_some_and(|end| end.saturating_sub(86_400_000)>cutoff)
            {
                continue;
            }
            // An unknown time or missing rule may block a higher-scored orphan, but never qualify it.
            let score = r.rank()?;
            match score.partial_cmp(&high)? {
                Ordering::Greater => {
                    high = score;
                    best = Some(i)
                }
                Ordering::Equal => best = None,
                Ordering::Less => {}
            }
        }
        let i = best?;
        let r = &self.rows[i];
        // Conflicting copies of the winning play do not become an authoritative single source.
        if self
            .groups
            .get(&current.scenario)?
            .iter()
            .copied()
            .any(|j| {
                j != i && self.rows[j].ev.start == r.ev.start && self.rows[j].may_match(current)
            })
        {
            return None;
        }
        (r.full_key() && r.ev.counts_proven && r.perf.is_some() && r.csv.is_some()).then_some(i)
    }
    fn resolve(&self, current: usize) -> Option<Arc<PriorAccuracy>> {
        let i = self.select(current)?;
        let r = &self.rows[i];
        let cur = &self.rows[current];
        let perf = r.perf.as_ref()?;
        let csv = r.csv.as_ref()?;
        let stable = |k: &OfficialFileKey| official_file_key(&k.0).as_ref() == Some(k);
        let unchanged = || {
            stable(perf)
                && stable(csv)
                && cur.perf.as_ref().is_some_and(stable)
                && cur.csv.as_ref().is_some_and(stable)
        };
        if !unchanged() {
            return None;
        }
        let mut d = parse_perf_protobuf_with_timeline(&perf.0).ok()?;
        let mut official = d.summary.clone();
        let proof = read_history_csv(&csv.0, &mut official, d.minute_clock).ok()?;
        let mut fresh = Evidence::from_decoded(&d);
        fresh.witness(&d, &proof);
        if fresh.start != r.ev.start
            || fresh.end != r.ev.end
            || fresh.rules != r.ev.rules
            || fresh.scale != r.ev.scale
            || !fresh.counts_proven
            || official.official_score != r.score
            || d.summary.scenario_hash != r.hash
            || !unchanged()
        {
            return None;
        }
        let t = fresh.end?;
        d.chart_clock.verified_end_s = Some(t);
        d.chart_clock.counts_reconciled_no_pause =
            proof.reconciled_counts_no_pause && proof.chart_hash_matches && proof.chart_no_pause;
        if d.tick_coverage == crate::collector::perf_watcher::TickCoverage::Unverified
            && d.chart_clock.counts_reconciled_no_pause
            && proof.chart_score_matches
            && !d.chart_clock.has_multi_tick_gap
        {
            d.tick_coverage = crate::collector::perf_watcher::TickCoverage::Reconciled;
        }
        let points = counts::series(&d, Some(t));
        if !points.iter().any(|p| p.accuracy.is_some()) {
            return None;
        }
        Some(Arc::new(PriorAccuracy {
            points: Arc::new(points),
            source: format_epoch_ms_short_local(fresh.start?),
            score: r.score,
        }))
    }
}

type Answer = Option<Arc<PriorAccuracy>>;
struct Pending {
    generation: u64,
    id: usize,
    rx: Receiver<Answer>,
}
#[derive(Default)]
pub(crate) struct Cache {
    index: Arc<Index>,
    generation: u64,
    ready: VecDeque<(usize, Answer)>,
    pending: Option<Pending>,
}
const LIMIT: usize = 4;
impl Cache {
    pub(crate) fn install(&mut self, index: Arc<Index>) {
        self.index = index;
        self.generation = self.generation.wrapping_add(1);
        self.ready.clear();
        // Keep the single worker until it terminates; its result is generation fenced.
    }
    pub(crate) fn get(&mut self, path: &Path) -> Answer {
        if let Some(p) = &self.pending {
            match p.rx.try_recv() {
                Err(TryRecvError::Empty) => {}
                result => {
                    if p.generation == self.generation {
                        self.ready.push_front((p.id, result.ok().flatten()));
                        self.ready.truncate(LIMIT)
                    }
                    self.pending = None;
                }
            }
        }
        let id = *self.index.by_path.get(path)?;
        if let Some(pos) = self.ready.iter().position(|(k, _)| *k == id) {
            let item = self.ready.remove(pos)?;
            let answer = item.1.clone();
            self.ready.push_front(item);
            return answer;
        }
        if self.pending.is_none() {
            let index = Arc::clone(&self.index);
            let (tx, rx) = mpsc::channel();
            self.pending = Some(Pending {
                generation: self.generation,
                id,
                rx,
            });
            let _ = std::thread::Builder::new()
                .name("history-pb-accuracy".into())
                .spawn(move || {
                    let _ = tx.send(index.resolve(id));
                });
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    fn row(time: u64, score: f32) -> Row {
        let file: OfficialFileKey = (PathBuf::from(format!("{time}-{score}")), 3, Duration::ZERO);
        Row {
            scenario: "x".into(),
            hash: "h".into(),
            score,
            stem: format!("x-{time}"),
            ev: Evidence {
                start: Some(time * 60_000),
                end: Some(60.),
                scale: Some(1f32.to_bits()),
                rules: Some([7; 32]),
                perf_score: Some(score),
                score_agrees: true,
                counts_proven: true,
                stopped_early: false,
                paused: false,
            },
            perf: Some(file.clone()),
            csv: Some(file),
        }
    }
    #[test]
    fn paused_native_record_cannot_block_or_become_prior_pb() {
        let current = row(100, 10.0);
        let normal = row(90, 20.0);
        let mut paused = row(95, 999.0);
        paused.ev.paused = true;
        let index = Index::new(vec![current, normal, paused]);
        assert_eq!(index.select(0), Some(1));
        assert_eq!(index.select(2), None);
    }
    #[test]
    fn strict_prior_and_rule_keys() {
        let current = row(100, 10.);
        let mut changed = row(80, 500.);
        changed.ev.rules = Some([8; 32]);
        let mut scaled = row(83, 600.);
        scaled.ev.scale = Some(0.75f32.to_bits());
        let mut other = row(84, 800.);
        other.hash = "other".into();
        let mut short = row(85, 100.);
        short.ev.end = Some(30.);
        let mut early = row(86, 900.);
        early.ev.stopped_early = true;
        let mut typo = row(87, 999.);
        typo.scenario = "other scenario".into();
        let i = Index::new(vec![
            current,
            row(110, 2000.),
            row(60, 91.),
            changed,
            scaled,
            other,
            short,
            early,
            typo,
        ]);
        assert_eq!(i.select(0), Some(2));
        assert_eq!(i.select(2), None);
    }
    #[test]
    fn overlapping_record_is_not_a_preexisting_settlement() {
        let mut overlap = row(99, 500.);
        overlap.ev.start = Some(100 * 60_000 - 1);
        let i = Index::new(vec![row(100, 10.), row(98, 20.), overlap]);
        assert_eq!(i.select(0), Some(1));
    }
    #[test]
    fn highest_first_never_take_second() {
        for failure in 0..7 {
            let mut pb = row(70, 100.);
            match failure {
                0 => pb.ev.counts_proven = false,
                1 => pb.perf = None,
                2 => pb.ev.end = None,
                3 => pb.csv = None,
                4 => {
                    pb.ev.rules = None;
                    pb.hash.clear();
                    pb.ev.start = None
                }
                5 => {
                    pb.score = 10.;
                    pb.ev.score_agrees = false;
                    pb.ev.counts_proven = false
                }
                _ => pb.ev.start = None,
            }
            let i = Index::new(vec![row(100, 40.), row(30, 90.), pb]);
            assert_eq!(i.select(0), None, "case {failure}");
        }
    }
    #[test]
    fn tied_scores_and_duplicate_imports_are_not_unique() {
        for (t, s) in [(43, 100.), (42, 100.), (42, 50.), (100, 1.)] {
            let i = Index::new(vec![row(100, 10.), row(42, 100.), row(t, s)]);
            assert_eq!(i.select(0), None);
        }
        let i = Index::new(vec![row(100, 10.), row(42, 1.), row(43, 1.), row(70, 12.)]);
        assert_eq!(i.select(0), Some(3));
    }
    #[test]
    fn native_rounding_never_reranks_verified_settlements() {
        let mut a = row(42, 400.);
        a.ev.perf_score = Some(400.002);
        let b = row(50, 400.001);
        let index = Index::new(vec![row(100, 10.), a, b]);
        assert_eq!(index.select(0), Some(2));
    }
    #[test]
    fn negative_scores_and_strict_clock() {
        let mut rows = vec![row(12, -5.), row(2, -10.), row(3, -20.)];
        assert_eq!(Index::new(rows).select(0), Some(1));
        rows = vec![row(12, 55.), row(2, 20.)];
        rows[0].ev.start = None;
        assert_eq!(Index::new(rows).select(0), None);
    }
    #[test]
    fn large_history_is_linear_and_no_curves_in_index() {
        let mut rows: Vec<_> = (1..=20_000).map(|i| row(i, i as f32)).collect();
        rows.reverse();
        let index = Index::new(rows);
        assert_eq!(index.select(0), Some(1));
        let (tx, rx) = mpsc::channel();
        let mut cache = Cache {
            index: Arc::new(index),
            ..Cache::default()
        };
        let path = cache.index.rows[0].perf.as_ref().unwrap().0.clone();
        cache.pending = Some(Pending {
            generation: 0,
            id: 0,
            rx,
        });
        cache.install(Default::default());
        tx.send(None).unwrap();
        assert!(cache.get(&path).is_none());
        assert!(cache.ready.is_empty());
        for i in 0..20 {
            let (tx, rx) = mpsc::channel();
            tx.send(None).unwrap();
            cache.pending = Some(Pending {
                generation: 1,
                id: i,
                rx,
            });
            cache.get(&path);
        }
        assert_eq!(cache.ready.len(), LIMIT);
    }
}
