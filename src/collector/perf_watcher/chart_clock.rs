//! Evidence for the settlement-only observation grid. Never changes official scoring
//! or the older history/replay decoder. A seen packet is not automatically a 1 s bin.
use super::HistoryCsvProof;
use std::sync::Arc;

pub(super) type TimedEvent = (f32, u32, u32, u32, u32, f32);
const GRID_TOL: f64 = 0.12;
const MERGE_TOL: f64 = 0.03;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PerfChartBin {
    pub start_s: f64,
    pub end_s: f64,
    pub fired: u32,
    pub hits: u32,
    pub score_delta: f64,
    /// Last partial interval needs independent corroboration of its physical end.
    pub needs_verified_end: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct PerfMergedCountCandidate {
    pub start_s: f64,
    pub end_s: f64,
    pub fired: u32,
    pub hits: u32,
    // 独立计分对账后才用于累计分端点；不构造 1s 分数或 SPM。
    pub score_delta: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PerfChartEvidence {
    pub bins: Arc<[PerfChartBin]>,
    /// Isolated 2-second merged count candidates `[i-2, i]` where tick `i-1`
    /// is missing and both neighbors are observed. Never included in `bins`;
    /// the optional score proves only the merged interval total after reconciliation.
    pub merged_count_candidates: Arc<[PerfMergedCountCandidate]>,
    /// True if any consecutive multi-tick gap or missing terminal boundary exists.
    pub has_multi_tick_gap: bool,
    /// True only when paired CSV confirms counts reconcile with no pauses and matching hash.
    pub counts_reconciled_no_pause: bool,
    /// Duration filled by the history index only after an independent CSV check.
    pub verified_end_s: Option<f64>,
    pub native_start_ms: Option<u64>,
    pub score_clock_ok: bool,
    pub paused: bool,
    /// A paired official CSV positively contradicted these counter totals.
    pub fired_conflict: bool,
    pub hits_conflict: bool,
    /// Candidate end is never itself proof: user may have stopped early.
    declared_reached_end_s: Option<f64>,
}

#[derive(Clone, Copy, Debug, Default)]
struct Group {
    first: Option<f64>,
    fired: u32,
    hits: u32,
    score: f64,
}

impl PerfChartEvidence {
    pub(super) fn native_only(native_start_ms: Option<u64>) -> Self {
        Self {
            native_start_ms,
            ..Self::default()
        }
    }

    pub(crate) fn verified_end(&self, proof: &HistoryCsvProof) -> Option<f64> {
        let end = self.declared_reached_end_s?;
        (!self.paused && proof.has_score_clock
            && proof.chart_hash_matches
            && proof.chart_no_pause
            && proof.time_remaining == Some(0.0)
            && (proof.chart_score_matches || proof.reconciled_counts_no_pause)
            && proof
                .end_seconds
                .is_none_or(|x| (x - end).abs() <= GRID_TOL))
        .then_some(end)
    }

    pub(super) fn decode(
        raw_ticks: &[f32],
        activity: &[TimedEvent],
        fixed_end: Option<f64>,
        score_ok: bool,
        native_start_ms: Option<u64>,
        pause_event: bool,
    ) -> Self {
        let mut out = Self {
            score_clock_ok: score_ok,
            native_start_ms,
            paused: pause_event,
            ..Self::default()
        };
        if pause_event || raw_ticks.is_empty() || raw_ticks.windows(2).any(|p| p[0] > p[1]) {
            return out;
        }
        let last = f64::from(*raw_ticks.last().unwrap());
        if !(0.0..=3600.0 + GRID_TOL).contains(&last) {
            return out;
        }
        let end = fixed_end
            .filter(|e| e.is_finite() && *e > 0.0 && *e <= 3600.0 && (*e - last).abs() <= GRID_TOL)
            .map(|e| {
                if (e - e.round()).abs() <= 1e-5 {
                    e.round()
                } else {
                    e
                }
            });
        let fractional = end.is_some_and(|e| e != e.round());
        let tail = fractional || (last - last.round()).abs() > GRID_TOL;
        let final_slot = last.ceil() as usize + 1;
        let mut gs = vec![Group::default(); final_slot + 1];
        let slot = |t: f64| {
            if t == last && tail {
                Some(final_slot)
            } else if t >= 0.75 && (t - t.round()).abs() <= GRID_TOL && t.round() >= 1.0 {
                Some(t.round() as usize)
            } else {
                None
            }
        };
        for &t in raw_ticks {
            let t = f64::from(t);
            let Some(i) = slot(t) else { return out };
            let g = &mut gs[i];
            let first = *g.first.get_or_insert(t);
            if t - first > MERGE_TOL {
                return out;
            }
        }
        for &(t, f, h, _, _, s) in activity {
            let Some(i) = slot(f64::from(t)) else {
                return out;
            };
            let g = &mut gs[i];
            let (Some(f), Some(h)) = (g.fired.checked_add(f), g.hits.checked_add(h)) else {
                return out;
            };
            g.fired = f;
            g.hits = h;
            g.score += f64::from(s);
            if !g.score.is_finite() {
                return out;
            }
        }
        let mut bins = Vec::new();
        let observed = |i: usize| i == 0 || gs[i].first.is_some();
        for (i, g) in gs.iter().enumerate().take(final_slot).skip(1) {
            if g.first.is_none() || !observed(i - 1) {
                continue;
            }
            // No data after a fractional terminal bucket should overlap its end.
            if end.is_some_and(|e| i as f64 > e + 1e-8) {
                return out;
            }
            bins.push(PerfChartBin {
                start_s: (i - 1) as f64,
                end_s: i as f64,
                fired: g.fired,
                hits: g.hits,
                score_delta: g.score,
                needs_verified_end: false,
            });
        }
        if let Some(e) = end.filter(|_| tail) {
            let lo = e.floor() as usize;
            let g = gs[final_slot];
            if e > lo as f64 && observed(lo) && g.first.is_some() {
                bins.push(PerfChartBin {
                    start_s: lo as f64,
                    end_s: e,
                    fired: g.fired,
                    hits: g.hits,
                    score_delta: g.score,
                    needs_verified_end: true,
                });
            }
        }
        let max_int_slot = end
            .map(|e| e.floor() as usize)
            .unwrap_or_else(|| {
                (1..final_slot)
                    .rev()
                    .find(|&i| gs[i].first.is_some())
                    .unwrap_or(0)
            })
            .min(final_slot.saturating_sub(1));
        let mut has_multi_tick_gap = max_int_slot > 0 && !observed(max_int_slot);
        if !has_multi_tick_gap {
            has_multi_tick_gap = (2..=max_int_slot).any(|i| !observed(i - 1) && !observed(i));
        }
        if !has_multi_tick_gap && tail {
            has_multi_tick_gap =
                end.is_some_and(|e| e > e.floor() && !observed(e.floor() as usize));
        }
        let mut merged_count_candidates = Vec::new();
        for i in 2..=max_int_slot {
            if observed(i - 2)
                && !observed(i - 1)
                && observed(i)
                && gs[i - 1].fired == 0
                && gs[i - 1].hits == 0
                && !end.is_some_and(|e| i as f64 > e + 1e-8)
            {
                let g = gs[i];
                merged_count_candidates.push(PerfMergedCountCandidate {
                    start_s: (i - 2) as f64,
                    end_s: i as f64,
                    fired: g.fired,
                    hits: g.hits,
                    score_delta: (gs[i - 1].score == 0.).then_some(g.score),
                });
            }
        }
        out.bins = bins.into();
        out.merged_count_candidates = merged_count_candidates.into();
        out.has_multi_tick_gap = has_multi_tick_gap;
        out.declared_reached_end_s = end;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn events(ts: &[f32]) -> Vec<TimedEvent> {
        ts.iter().map(|&t| (t, 2, 1, 0, 0, 5.)).collect()
    }
    #[test]
    fn native_pause_remains_ineligible_even_with_unpaused_csv_proof() {
        let times = [1.0, 2.0, 3.0];
        let chart = PerfChartEvidence::decode(&times, &events(&times), Some(3.0), true, None, true);
        assert!(chart.paused && chart.bins.is_empty());
        let proof = HistoryCsvProof {
            has_score_clock: true, chart_no_pause: true, chart_hash_matches: true,
            chart_score_matches: true, time_remaining: Some(0.0), ..Default::default()
        };
        assert!(chart.verified_end(&proof).is_none());
    }
    #[test]
    fn missing_tick_poison_only_itself_and_next() {
        let t = [0.99, 2.99, 3.99, 4.99];
        let s = PerfChartEvidence::decode(&t, &events(&t), Some(5.), true, Some(1), false);
        assert_eq!(
            s.bins.iter().map(|b| b.end_s).collect::<Vec<_>>(),
            [1., 4., 5.]
        );
        assert!(s.verified_end_s.is_none());
        assert!(s.verified_end(&HistoryCsvProof::default()).is_none());
    }
    #[test]
    fn partial_and_ambiguous_events_are_not_full_seconds() {
        let t = [1., 2., 2.71];
        let s = PerfChartEvidence::decode(&t, &events(&t), Some(2.714), true, None, false);
        assert_eq!(s.bins.last().unwrap().end_s, 2.714);
        assert!(s.bins.last().unwrap().needs_verified_end);
        let p = HistoryCsvProof {
            has_score_clock: true,
            chart_no_pause: true,
            chart_hash_matches: true,
            chart_score_matches: true,
            time_remaining: Some(0.),
            ..Default::default()
        };
        assert_eq!(s.verified_end(&p), Some(2.714));
        let t = [0.7, 1.4, 2.1];
        assert!(
            PerfChartEvidence::decode(&t, &events(&t), Some(3.), true, None, false)
                .bins
                .is_empty()
        );
    }
    #[test]
    fn isolated_missing_tick_captures_2s_count_candidate_without_touching_bins() {
        let t = [0.99, 2.99, 3.99, 4.99];
        let s = PerfChartEvidence::decode(&t, &events(&t), Some(5.), true, Some(1), false);
        assert_eq!(
            s.bins.iter().map(|b| b.end_s).collect::<Vec<_>>(),
            [1., 4., 5.]
        );
        assert!(!s.has_multi_tick_gap);
        assert_eq!(
            s.merged_count_candidates.as_ref(),
            &[PerfMergedCountCandidate {
                start_s: 1.,
                end_s: 3.,
                fired: 2,
                hits: 1,
                score_delta: Some(5.),
            }]
        );
    }
    #[test]
    fn merged_count_candidate_refuses_score_from_an_unobserved_tick() {
        let t = [0.99, 2.99, 3.99, 4.99];
        let mut activity = events(&t);
        // 没有实测快照却带非零计分；计数候选仍独立存在，分数不得补证。
        activity.push((1.99, 0, 0, 0, 0, -3.));
        let s = PerfChartEvidence::decode(&t, &activity, Some(5.), true, Some(1), false);
        assert_eq!(s.merged_count_candidates.len(), 1);
        assert_eq!(s.merged_count_candidates[0].score_delta, None);
        assert_eq!((s.merged_count_candidates[0].fired, s.merged_count_candidates[0].hits), (2, 1));
    }

    #[test]
    fn consecutive_missing_ticks_flag_multi_tick_gap_and_emit_no_candidate() {
        let t = [0.99, 3.99, 4.99];
        let s = PerfChartEvidence::decode(&t, &events(&t), Some(5.), true, Some(1), false);
        assert!(s.has_multi_tick_gap);
        assert!(s.merged_count_candidates.is_empty());
    }
    #[test]
    fn fractional_tail_keeps_needs_verified_end_and_captures_interior_candidate() {
        let t = [0.99, 2.99, 3.99, 4.71];
        let s = PerfChartEvidence::decode(&t, &events(&t), Some(4.714), true, Some(1), false);
        assert!(!s.has_multi_tick_gap);
        assert_eq!(s.bins.last().unwrap().end_s, 4.714);
        assert!(s.bins.last().unwrap().needs_verified_end);
        assert_eq!(
            s.merged_count_candidates.as_ref(),
            &[PerfMergedCountCandidate {
                start_s: 1.,
                end_s: 3.,
                fired: 2,
                hits: 1,
                score_delta: Some(5.),
            }]
        );
    }
}
