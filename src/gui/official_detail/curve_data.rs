//! Read-only projections of an official .perf timeline for the history chart.
//! No rendering state, file access or historical score comparison belongs here.

use crate::collector::perf_watcher::{PerfDecodedRun, PerfSecondBucket, TickCoverage};

/// 逐秒时间轴的真实跨度：使用实际分桶的最后一秒，绝不套用场景预算时长。
pub(super) fn perf_axis_span(decoded: &PerfDecodedRun) -> u32 {
    decoded
        .timeline
        .iter()
        .map(|b| b.sec.saturating_add(1))
        .max()
        .unwrap_or(0)
        .max(1)
}

/// 整局汇总口径（优先官方汇总，缺失时才由逐秒桶求和，两者皆空则保持 0）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct PerfTotals {
    pub(super) fired: u32,
    pub(super) hit: u32,
    pub(super) kills: u32,
    pub(super) score: f32,
    pub(super) accuracy_pct: Option<f32>,
}

pub(super) fn perf_totals(decoded: &PerfDecodedRun) -> PerfTotals {
    let s = &decoded.summary;
    let sum_fired: u32 = decoded.timeline.iter().map(|b| b.shots_fired).sum();
    let sum_hit: u32 = decoded.timeline.iter().map(|b| b.shots_hit).sum();
    let sum_kills: u32 = decoded.timeline.iter().map(|b| b.kills).sum();
    let sum_score: f32 = decoded.timeline.iter().map(|b| b.score_delta).sum();

    let fired = if s.official_shots_fired > 0 {
        s.official_shots_fired
    } else {
        sum_fired
    };
    let hit = if s.official_shots_hit > 0 {
        s.official_shots_hit
    } else {
        sum_hit
    };
    let kills = if s.official_kills > 0 {
        s.official_kills
    } else {
        sum_kills
    };
    let score = if s.official_score.abs() > 1e-6 {
        s.official_score
    } else {
        sum_score
    };
    PerfTotals {
        fired,
        hit,
        kills,
        score,
        accuracy_pct: if fired > 0 {
            Some(hit as f32 / fired as f32 * 100.0)
        } else {
            None
        },
    }
}

/// Only apply snapshot semantics when the parser actually identified a sparse
/// end-tick stream; ordinary irregular event timestamps retain their bucket meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SampleKind {
    Second,
    Missing,
    AfterGap,
}

fn covers_raw_window(decoded: &PerfDecodedRun, a: usize, b: usize) -> bool {
    decoded.tick_coverage.covers(&decoded.score_coverage, a, b, || {
        decoded.tick_coverage == TickCoverage::Independent
            || decoded.score_coverage[a..b].iter().all(|v| *v)
    })
}

/// Width of the causal, shot-weighted accuracy trend in both chart and tooltip.
pub(super) const ACCURACY_WINDOW_SECS: usize = 3;

#[derive(Default)]
struct ShotCounts {
    hits: u64,
    fired: u64,
}

impl ShotCounts {
    fn add(&mut self, b: &PerfSecondBucket) {
        self.hits += u64::from(b.shots_hit);
        self.fired += u64::from(b.shots_fired);
    }

    fn accuracy_pct(&self) -> Option<f32> {
        // Hits can land in a later tick than shots. Neither invent shots nor clamp a rate >100%.
        (self.fired != 0 && self.hits <= self.fired)
            .then(|| (100. * self.hits as f64 / self.fired as f64) as f32)
    }
}

fn trailing_accuracy(decoded: &PerfDecodedRun, ordered: &[&PerfSecondBucket]) -> Option<f32> {
    let point = ordered.last()?;
    let end = point.sec as usize + 1;
    let start = end.saturating_sub(ACCURACY_WINDOW_SECS);
    let n = end - start;
    if point.shots_fired == 0 || !covers_raw_window(decoded, start, end) {
        return None;
    }
    // Native decoding emits one row per second (including genuinely quiet rows).
    // A missing row is not a quiet row. Never pull an older row across a hole.
    let window = ordered.get(ordered.len().checked_sub(n)?..)?;
    if !window.iter().enumerate().all(|(i, p)| p.sec as usize == start + i) {
        return None;
    }
    let mut counts = ShotCounts::default();
    for b in window {
        counts.add(b);
    }
    counts.accuracy_pct()
}

/// 单秒派生点（严格忠实于 `.perf` 桶，无开火秒不补 0% 命中率）。
#[derive(Debug, Clone, Copy)]
pub(super) struct DerivedPerfPoint<'a> {
    pub(super) bucket: &'a PerfSecondBucket,
    pub(super) sample: SampleKind,
    pub(super) cum_score: f32,
    pub(super) active: bool,
    pub(super) recent_accuracy_pct: Option<f32>,
    /// Recorded hit/fire totals from the start through this sample endpoint.
    pub(super) cumulative_accuracy_pct: Option<f32>,
}

/// 按秒升序构建累计得分序列（过滤非有限值）。
pub(super) fn build_cumulative_series(decoded: &PerfDecodedRun) -> (Vec<DerivedPerfPoint<'_>>, bool, f32, f32) {
    let mut ordered: Vec<&PerfSecondBucket> = decoded.timeline.iter().collect();
    ordered.sort_by_key(|b| b.sec);

    let mut running = 0.0_f32;
    let mut has_score = false;
    let mut min_score = 0.0_f32;
    let mut max_score = 0.0_f32;
    let mut points = Vec::with_capacity(ordered.len());

    let mut shots = ShotCounts::default();
    let mut dense_rows_from_zero = true;
    let mut every_tick_observed = true;
    for (i, &b) in ordered.iter().enumerate() {
        let sec = b.sec as usize;
        let sample = if decoded.tick_coverage == TickCoverage::Independent {
            SampleKind::Second
        } else if decoded.score_coverage.get(sec) != Some(&true) {
            SampleKind::Missing
        } else if sec > 0 && !decoded.score_coverage[sec - 1] {
            SampleKind::AfterGap
        } else {
            SampleKind::Second
        };
        shots.add(b);
        // Native timelines contain a row for every second (including synthesized empty rows).
        // A missing *row* is different: we cannot re-anchor a running total after one.
        dense_rows_from_zero &= sec == i;
        every_tick_observed &= sample != SampleKind::Missing;
        let cumulative_accuracy_pct = if b.shots_fired > 0 && dense_rows_from_zero
            && decoded.tick_coverage.covers(&decoded.score_coverage, 0, sec + 1, || every_tick_observed)
        {
            shots.accuracy_pct()
        } else {
            None
        };
        let recent_accuracy_pct = trailing_accuracy(decoded, &ordered[..=i]);
        let delta = if b.score_delta.is_finite() {
            b.score_delta
        } else {
            0.0
        };
        if delta.abs() > 1e-6 {
            has_score = true;
        }
        running += delta;
        min_score = min_score.min(running);
        max_score = max_score.max(running);
        let active = b.shots_fired > 0 || delta.abs() > 1e-6;
        points.push(DerivedPerfPoint {
            bucket: b,
            sample,
            cum_score: running,
            active,
            recent_accuracy_pct,
            cumulative_accuracy_pct,
        });
    }

    // An unplaced shot/hit may belong anywhere in the run. A timed subset is not
    // a certified from-start count. Never substitute the final rate for earlier knots.
    // The trailing curve stays a local estimate from observed shot samples only.
    let s = &decoded.summary;
    if (s.official_shots_fired != 0 || s.official_shots_hit != 0)
        && (shots.fired != u64::from(s.official_shots_fired) || shots.hits != u64::from(s.official_shots_hit))
    {
        for point in &mut points {
            point.cumulative_accuracy_pct = None;
        }
    }
    let (nice_min, nice_max) = nice_score_bounds(min_score, max_score);
    (points, has_score, nice_min, nice_max)
}

/// 计算清爽的整数左轴上限（保证 0 / 25% / 50% / 75% / 100% 刻度整洁）。
fn nice_score_bounds(min_v: f32, max_v: f32) -> (f32, f32) {
    if max_v <= 0.0 && min_v < 0.0 {
        let (_, extent) = nice_score_bounds(0.0, -min_v);
        return (-extent, 0.0);
    }
    let lo = if min_v < -1e-3 {
        let step = ((min_v.abs() / 4.0) / 10.0).ceil().max(1.0) * 10.0;
        -(step * 4.0)
    } else {
        min_v.min(0.0).floor()
    };
    let span = (max_v - lo).max(1.0);
    let raw_hi = if max_v <= 0.0 {
        10.0
    } else {
        span * 1.07
    };
    let mag = 10.0_f32.powf((raw_hi.max(1.0).log10().floor() - 1.0).max(0.0));
    let candidates = [1.0_f32, 2.0, 2.5, 4.0, 5.0, 8.0, 10.0];
    let step = candidates
        .iter()
        .map(|c| c * mag)
        .find(|&s| s >= raw_hi / 4.0)
        .unwrap_or((raw_hi / 4.0).ceil().max(1.0));
    let nice_span = (step * 4.0).max(4.0);
    (lo, lo + nice_span)
}

/// 计算某时间段 `[start_sec, end_sec)` 内真实 `.perf` 桶的得分增益（缺失或全零则返回 `None`）。
pub(super) fn window_score_gain(decoded: &PerfDecodedRun, start_sec: usize, end_sec: usize) -> Option<f32> {
    if !covers_raw_window(decoded, start_sec, end_sec) { return None; }
    let sum: f32 = decoded
        .timeline
        .iter()
        .filter(|b| (start_sec..end_sec).contains(&(b.sec as usize)) && b.score_delta.is_finite())
        .map(|b| b.score_delta)
        .sum();
    (sum > 0.05).then_some(sum)
}

#[cfg(test)]
pub(super) mod fixtures {
    use super::{PerfDecodedRun, PerfSecondBucket};
    use crate::types::OfficialPerfSummary;

    pub(crate) fn bucket(sec: u32, fired: u32, hit: u32, kills: u32, delta: f32) -> PerfSecondBucket {
        PerfSecondBucket {
            sec,
            shots_fired: fired,
            shots_hit: hit,
            shots_missed: fired.saturating_sub(hit),
            kills,
            score_delta: delta,
            accuracy_pct: (fired > 0).then(|| hit as f32 / fired as f32 * 100.0),
        }
    }

    pub(crate) fn decoded_with(timeline: Vec<PerfSecondBucket>, duration: f64, scale: f32) -> PerfDecodedRun {
        PerfDecodedRun {
            summary: OfficialPerfSummary {
                duration_sec: duration,
                ..Default::default()
            },
            has_timed_events: !timeline.is_empty(),
            timeline,
            recorded_score: true,
            time_scale: scale,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::{bucket, decoded_with};
    use super::*;

    #[test]
    fn axis_span_follows_recorded_seconds_not_declared_duration() {
        // 0.75x SlowMo 局：官方 declaration 是 100s，但实际只记录到 59 秒桶
        let timeline: Vec<_> = (0..60).map(|s| bucket(s, 2, 1, 0, 1.0)).collect();
        let mut decoded = decoded_with(timeline, 100.0, 0.75);
        decoded.observed_last_wall_sec = 60.006; // end-of-second export jitter
        assert_eq!(perf_axis_span(&decoded), 60);

        // 中间存在空洞（第 10~19 秒无记录）时，跨度仍按最后记录到的秒数
        let gapped: Vec<_> = (0..10)
            .chain(20..30)
            .map(|s| bucket(s, 1, 1, 0, 0.5))
            .collect();
        let decoded = decoded_with(gapped, 30.0, 1.0);
        assert_eq!(perf_axis_span(&decoded), 30);

        // 空时间轴必须退化为 1，绝不出现 0 或除零
        let decoded = decoded_with(Vec::new(), 60.0, 1.0);
        assert_eq!(perf_axis_span(&decoded), 1);
    }

    #[test]
    fn totals_prefer_official_summary_then_fall_back_to_timeline() {
        let timeline = vec![bucket(0, 3, 2, 1, 10.0), bucket(1, 5, 1, 0, 4.0)];
        let mut decoded = decoded_with(timeline, 60.0, 1.0);
        // 官方汇总缺失时由逐秒桶求和
        let t = perf_totals(&decoded);
        assert_eq!((t.fired, t.hit, t.kills), (8, 3, 1));
        assert!((t.score - 14.0).abs() < 1e-4);
        assert!((t.accuracy_pct.unwrap() - 37.5).abs() < 1e-4);

        // 官方汇总存在时以官方为准，不被逐秒桶覆盖
        decoded.summary.official_shots_fired = 10;
        decoded.summary.official_shots_hit = 5;
        decoded.summary.official_kills = 2;
        decoded.summary.official_score = 66.5;
        let t = perf_totals(&decoded);
        assert_eq!((t.fired, t.hit, t.kills), (10, 5, 2));
        assert!((t.score - 66.5).abs() < 1e-4);
        assert!((t.accuracy_pct.unwrap() - 50.0).abs() < 1e-4);

        // 零开火局绝不编造 0% 命中率
        let empty = decoded_with(vec![bucket(0, 0, 0, 0, 0.0)], 60.0, 1.0);
        assert!(perf_totals(&empty).accuracy_pct.is_none());
    }

    #[test]
    fn build_cumulative_series_accumulates_score_and_preserves_silent_gaps() {
        let timeline = vec![
            bucket(2, 2, 2, 1, 10.0),
            bucket(0, 3, 2, 1, 12.5),
            bucket(1, 0, 0, 0, 0.0),
        ];
        let decoded = decoded_with(timeline, 3.0, 1.0);
        let (series, has_score, min_s, max_s) = build_cumulative_series(&decoded);
        assert!(has_score);
        assert_eq!(series.len(), 3);
        assert_eq!(series[0].bucket.sec, 0);
        assert!(series[0].active);
        assert!((series[0].cum_score - 12.5).abs() < 1e-4);
        assert_eq!(series[1].bucket.sec, 1);
        assert!(!series[1].active, "零开火且零增分秒必须标记为非活跃");
        assert!(
            (series[1].cum_score - 12.5).abs() < 1e-4,
            "静默秒累计得分保持延续，绝不归零"
        );
        assert_eq!(series[2].bucket.sec, 2);
        assert!(series[2].active);
        assert!((series[2].cum_score - 22.5).abs() < 1e-4);
        assert!(min_s <= 0.0 && max_s >= 22.5);
    }

    #[test]
    fn trailing_accuracy_weights_shots_not_percentages_and_keeps_gaps_empty() {
        let decoded = decoded_with(vec![
            bucket(0, 1, 0, 0, 0.), bucket(1, 9, 9, 0, 0.),
            bucket(2, 0, 0, 0, 0.), bucket(3, 1, 0, 0, 0.),
            bucket(7, 2, 1, 0, 0.)], 8., 1.);
        let (points, _, _, _) = build_cumulative_series(&decoded);
        assert_eq!(points.iter().map(|p| p.recent_accuracy_pct).collect::<Vec<_>>(),
            [Some(0.), Some(90.), None, Some(90.), None]);
        assert_eq!(points[1].bucket.accuracy_pct, Some(100.)); // hover keeps raw data
    }

    #[test]
    fn delayed_hits_are_counted_only_in_reconcilable_accuracy_windows() {
        let d = decoded_with(vec![
            bucket(0, 1, 0, 0, 0.), bucket(1, 0, 2, 0, 0.),
            bucket(2, 1, 1, 0, 0.), bucket(3, 1, 0, 0, 0.),
        ], 4., 1.);
        let (p, _, _, _) = build_cumulative_series(&d);
        assert_eq!(p[1].recent_accuracy_pct, None); // no shots at the plotted second
        assert_eq!(p[2].recent_accuracy_pct, None); // 3 hits for 2 shots: unknown, not 150%
        assert_eq!(p[3].recent_accuracy_pct, None); // 3 hits for 2 shots in the trailing window
        assert_eq!(p[2].cumulative_accuracy_pct, None); // no fictitious 150%
        assert_eq!(p[3].cumulative_accuracy_pct, Some(100.)); // 3 hits, 3 shots from start
    }

    #[test]
    fn a_late_hit_after_the_last_shot_does_not_rewrite_the_last_visible_knot() {
        let d = decoded_with(vec![
            bucket(0, 1, 0, 0, 0.), bucket(1, 0, 1, 0, 0.), bucket(2, 0, 0, 0, 0.),
        ], 3., 1.);
        let (pts, _, _, _) = build_cumulative_series(&d);
        assert_eq!(pts.iter().map(|p| p.cumulative_accuracy_pct).collect::<Vec<_>>(),
            [Some(0.), None, None]);
        assert_eq!(perf_totals(&d).accuracy_pct, Some(100.));
    }

    #[test]
    fn recent_and_cumulative_curves_use_distinct_causal_windows() {
        let mut d = decoded_with((0..10).map(|sec| {
            bucket(sec, 1, u32::from(sec >= 5), 0, 2.)
        }).collect(), 10., 1.);
        let lines = |d: &PerfDecodedRun| build_cumulative_series(d).0.into_iter()
            .map(|p| (p.recent_accuracy_pct, p.cumulative_accuracy_pct)).collect::<Vec<_>>();
        let full = lines(&d);
        assert_eq!(full.iter().map(|p| p.0).collect::<Vec<_>>(),
            [0.,0.,0.,0.,0.,100./3.,200./3.,100.,100.,100.].map(Some));
        assert_eq!(full[5].1, Some(100./6.));
        assert_eq!(full[9].1, Some(50.));
        d.timeline.truncate(7);
        assert_eq!(lines(&d), full[..7]); // later shots cannot move earlier knots
    }

    #[test]
    fn cumulative_counts_need_a_proven_start_and_end_not_interpolated_gaps() {
        // The zero row is an absent sample. Its counts (if any) were bundled at t=3.
        let mut d = decoded_with(vec![
            bucket(0, 2, 0, 0, 0.), bucket(1, 0, 0, 0, 0.), bucket(2, 8, 8, 0, 0.),
            bucket(3, 1, 0, 0, 0.), bucket(4, 0, 0, 0, 0.), bucket(5, 1, 1, 0, 0.),
        ], 6., 1.);
        d.score_coverage = vec![true, false, true, true, true, true];
        let curves = |d: &PerfDecodedRun| build_cumulative_series(d).0.into_iter()
            .map(|p| (p.recent_accuracy_pct, p.cumulative_accuracy_pct)).collect::<Vec<_>>();
        d.tick_coverage = TickCoverage::Unverified;
        let p = curves(&d);
        assert_eq!(p[0], (Some(0.), Some(0.)));
        assert!(p[1..].iter().all(|k| k.1.is_none()));
        assert_eq!(p[5].0, Some(50.)); // locally complete even though the whole prefix isn't

        d.tick_coverage = TickCoverage::Reconciled;
        let p = curves(&d);
        assert_eq!(p[1], (None, None)); // inside a merged span
        assert_eq!(p[2], (Some(80.), Some(80.))); // its end is independently verified
        assert_eq!(p[4], (None, None)); // observed silence is not an accuracy sample
        assert_eq!(p[5], (Some(50.), Some(75.))); // held counts include silent time
        d.timeline.remove(1); // physically absent row, not a corroborated merged bucket
        let p = curves(&d);
        assert!(p[1..].iter().all(|k| k.1.is_none()));
        assert_eq!(p.last().unwrap().0, Some(50.));
        d.timeline.remove(0); // file starts mid-run: no from-start claim
        assert!(curves(&d).iter().all(|k| k.1.is_none()));
    }

    #[test]
    fn unplaced_native_shot_invalidates_from_start_curve_not_the_local_sample() {
        use crate::collector::perf_watcher::{parse_perf_protobuf_with_timeline, tests::build_sector_perf};
        use crate::temp_util::StagingTempDir;
        let tmp = StagingTempDir::with_prefix("kw-chart-untimed-").unwrap();
        let path = tmp.path().join("counts.perf");
        let mut bytes = build_sector_perf(1000, 5, 20., 2); // 5 hits / 10 shots at 3s
        std::fs::write(&path, &bytes).unwrap();
        let d = parse_perf_protobuf_with_timeline(&path).unwrap();
        let p = build_cumulative_series(&d).0;
        assert_eq!(p[2].cumulative_accuracy_pct, Some(50.));
        // performance.proto: an additional shots_fired(count=1) with no timestamp.
        bytes.extend([0x12, 4, 0x12, 2, 0x08, 1]);
        std::fs::write(&path, &bytes).unwrap();
        let d = parse_perf_protobuf_with_timeline(&path).unwrap();
        assert_eq!(d.summary.official_shots_fired, 11);
        let p = build_cumulative_series(&d).0;
        assert!(p.iter().all(|k| k.cumulative_accuracy_pct.is_none()));
        assert_eq!(p[2].recent_accuracy_pct, Some(50.)); // local timed samples unchanged
        assert_eq!(p[2].cum_score, 20.);
    }

    #[test]
    fn window_score_gain_returns_none_when_zero_and_sums_range_honestly() {
        let timeline = vec![
            bucket(0, 2, 2, 1, 5.0),
            bucket(1, 0, 0, 0, 0.0),
            bucket(2, 3, 2, 2, 12.25),
            bucket(3, 1, 1, 1, 4.0),
        ];
        let decoded = decoded_with(timeline, 4.0, 1.0);
        assert_eq!(window_score_gain(&decoded, 1, 2), None);
        assert_eq!(window_score_gain(&decoded, 10, 13), None);
        let sum = window_score_gain(&decoded, 0, 3).expect("range gain");
        assert!((sum - 17.25).abs() < 1e-4);
    }

    #[test]
    fn penalty_only_score_trace_keeps_zero_and_each_loss_on_screen() {
        let trace = decoded_with(
            vec![bucket(0, 1, 0, 0, -25.), bucket(1, 1, 0, 0, -75.)],
            2.,
            1.,
        );
        let (points, visible, lo, hi) = build_cumulative_series(&trace);
        assert!(visible);
        assert_eq!(hi, 0.);
        assert!(lo <= -100.);
        assert!(points.iter().all(|p| (lo..=hi).contains(&p.cum_score)));
    }

    #[test]
    fn score_axis_encloses_signed_extrema_on_both_sides_of_zero() {
        for min in [-15_000., -125., -1., -0.0004, 0.] {
            for max in [0., 0.001, 1., 75., 27_567.] {
                let (lo, hi) = nice_score_bounds(min, max);
                assert!(lo <= min && max <= hi && hi > lo, "{min}..{max} -> {lo}..{hi}");
            }
        }
    }
}
