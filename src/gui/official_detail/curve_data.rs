//! Read-only projections of an official .perf timeline for the history chart.
//! No rendering state, file access or historical score comparison belongs here.

use crate::collector::perf_watcher::{PerfDecodedRun, TickCoverage};

/// Within each continuous run keep the first, last and both extrema per pixel.
/// Sort indices rather than scores so a deduction cannot turn into a gain.
pub(super) fn preview_columns(run: &[(f64, f64)], duration: f64, width: f32) -> Vec<(f64, f64)> {
    let columns = width.ceil().max(1.) as usize;
    let column = |t: f64| ((t / duration * columns as f64) as usize).min(columns - 1);
    let mut out = Vec::new();
    let mut i = 0;
    while i < run.len() {
        let (mut low, mut high) = (i, i);
        let mut j = i + 1;
        while j < run.len() && column(run[j].0) == column(run[i].0) {
            if run[j].1 < run[low].1 { low = j; }
            if run[j].1 > run[high].1 { high = j; }
            j += 1;
        }
        let mut keep = [i, low, high, j - 1];
        keep.sort_unstable();
        for (k, &index) in keep.iter().enumerate() {
            if k == 0 || keep[k - 1] != index {
                out.push(run[index]);
            }
        }
        i = j;
    }
    out
}

/// 逐秒时间轴的真实跨度：使用实际分桶的最后一秒，绝不套用场景预算时长。
pub(super) fn perf_axis_span(decoded: &PerfDecodedRun) -> u32 {
    // Decoder emits ordered, non-overlapping bins. The last shot and last
    // measured tick need not coincide (e.g. the player stops firing early).
    let clock = &decoded.chart_clock;
    let witnessed_end = if clock.paused {
        0
    } else {
        clock
            .bins
            .iter()
            .rev()
            .find(|b| {
                b.end_s.is_finite()
                    && b.end_s > 0.0
                    && b.end_s <= 3600.0
                    && (!b.needs_verified_end
                        || clock
                            .verified_end_s
                            .is_some_and(|t| (t - b.end_s).abs() <= 0.12))
            })
            .map_or(0, |b| b.end_s.ceil() as u32)
    };
    decoded
        .timeline
        .last()
        .map_or(0, |b| b.sec.saturating_add(1))
        .max(witnessed_end)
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

fn covers_raw_window(decoded: &PerfDecodedRun, a: usize, b: usize) -> bool {
    decoded
        .tick_coverage
        .covers(&decoded.score_coverage, a, b, || {
            decoded.tick_coverage == TickCoverage::Independent
                || decoded.score_coverage[a..b].iter().all(|v| *v)
        })
}

/// 计算清爽的整数左轴上限（保证 0 / 25% / 50% / 75% / 100% 刻度整洁）。
pub(super) fn nice_score_bounds(min_v: f32, max_v: f32) -> (f32, f32) {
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
    let raw_hi = if max_v <= 0.0 { 10.0 } else { span * 1.07 };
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
pub(super) fn window_score_gain(
    decoded: &PerfDecodedRun,
    start_sec: usize,
    end_sec: usize,
) -> Option<f32> {
    if !covers_raw_window(decoded, start_sec, end_sec) {
        return None;
    }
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
    use super::PerfDecodedRun;
    use crate::collector::perf_watcher::PerfSecondBucket;
    use crate::types::OfficialPerfSummary;

    pub(crate) fn bucket(
        sec: u32,
        fired: u32,
        hit: u32,
        kills: u32,
        delta: f32,
    ) -> PerfSecondBucket {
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

    pub(crate) fn decoded_with(
        timeline: Vec<PerfSecondBucket>,
        duration: f64,
        scale: f32,
    ) -> PerfDecodedRun {
        use crate::collector::perf_watcher::{chart_clock::PerfChartEvidence, PerfChartBin};
        let mut clock = PerfChartEvidence::default();
        clock.score_clock_ok = true;
        clock.bins = timeline
            .iter()
            .map(|b| PerfChartBin {
                start_s: f64::from(b.sec),
                end_s: f64::from(b.sec) + 1.,
                score_delta: f64::from(b.score_delta),
                fired: b.shots_fired,
                hits: b.shots_hit,
                needs_verified_end: false,
            })
            .collect::<Vec<_>>()
            .into();
        if timeline
            .last()
            .is_some_and(|b| (f64::from(b.sec) + 1. - duration).abs() < 1e-8)
        {
            clock.verified_end_s = Some(duration);
        }
        PerfDecodedRun {
            chart_clock: clock,
            summary: OfficialPerfSummary {
                duration_sec: duration,
                perf_file_matched: true,
                official_score: timeline.iter().map(|b| b.score_delta).sum(),
                official_shots_fired: timeline.iter().map(|b| b.shots_fired).sum(),
                official_shots_hit: timeline.iter().map(|b| b.shots_hit).sum(),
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
    fn observed_silent_tail_extends_axis_but_unwitnessed_budget_does_not() {
        use crate::collector::perf_watcher::{
            parse_perf_protobuf_with_timeline, tests::build_sector_perf,
        };
        let dir = crate::temp_util::StagingTempDir::with_prefix("kvk-tail-").unwrap();
        let path = dir.path().join("silent.perf");
        std::fs::write(&path, build_sector_perf(1234, 5, 42., 25)).unwrap();
        let mut d = parse_perf_protobuf_with_timeline(&path).unwrap();
        assert_eq!(d.timeline.last().unwrap().sec, 25);
        assert_eq!(perf_axis_span(&d), 60);
        assert_eq!(d.chart_clock.verified_end_s, None);
        assert_eq!(
            super::super::counts::series(&d, None).last().unwrap().rate,
            Some(0.)
        );
        d.chart_clock.bins = Default::default();
        assert_eq!(perf_axis_span(&d), 26);
    }

    #[test]
    fn totals_prefer_official_summary_then_fall_back_to_timeline() {
        let timeline = vec![bucket(0, 3, 2, 1, 10.0), bucket(1, 5, 1, 0, 4.0)];
        let mut decoded = decoded_with(timeline, 60.0, 1.0);
        // 官方汇总缺失时由逐秒桶求和
        decoded.summary.official_shots_fired = 0;
        decoded.summary.official_shots_hit = 0;
        decoded.summary.official_kills = 0;
        decoded.summary.official_score = 0.;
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
    fn score_axis_encloses_signed_extrema_on_both_sides_of_zero() {
        for min in [-15_000., -125., -1., -0.0004, 0.] {
            for max in [0., 0.001, 1., 75., 27_567.] {
                let (lo, hi) = nice_score_bounds(min, max);
                assert!(
                    lo <= min && max <= hi && hi > lo,
                    "{min}..{max} -> {lo}..{hi}"
                );
            }
        }
    }
}
