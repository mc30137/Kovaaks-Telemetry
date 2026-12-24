//! 手工验收：只读打开两个显式指定的数据目录；输出仅包含汇总数字。
use super::{
    local_counts::{CountSeriesSource, LocalCountContext},
    metric_model::Model,
};
use crate::gui::{
    app::load_replay_sidecar,
    data::scan_sessions_recursive_one_level,
    i18n::UiLang,
    official_history::{merge_history_rows, OfficialHistoryManager, RunId},
};
use crate::types::AiCoachSessionReport;
use std::{
    env, fs,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

#[test]
#[ignore = "显式指定已获授权的会话目录和官方游戏目录；不写原文件"]
fn replay_real_count_curves_offline() {
    let sessions =
        PathBuf::from(env::var_os("KVK_COUNT_QA_SESSIONS").expect("KVK_COUNT_QA_SESSIONS"));
    let game = PathBuf::from(env::var_os("KVK_COUNT_QA_GAME").expect("KVK_COUNT_QA_GAME"));
    assert!(sessions.is_dir() && game.is_dir());
    let mut entries = Vec::new();
    scan_sessions_recursive_one_level(&sessions, &mut entries);
    assert!(!entries.is_empty());
    let mut mgr = OfficialHistoryManager::default();
    let start = Instant::now();
    mgr.start_scan(Some(&game));
    while mgr.is_scanning() {
        mgr.poll_updates();
        assert!(start.elapsed() < Duration::from_secs(240));
        thread::sleep(Duration::from_millis(10));
    }
    let rows = merge_history_rows(&entries, &mgr.records);
    let (mut reports, mut sidecars, mut frames, mut paired, mut p2, mut p0, mut fallbacks) =
        (0, 0, 0, 0, 0, 0, 0);
    let (
        mut hit_runs,
        mut rate_runs,
        mut merged_runs,
        mut merged_cells,
        mut suffixes,
        mut endpoints,
    ) = (0, 0, 0, 0, 0, 0);
    let mut anchors = 0;
    let mut listed_pairs = 0;
    let mut time_us = vec![];
    for row in &rows {
        let RunId::Telemetry(path) = &row.id else {
            continue;
        };
        let report: AiCoachSessionReport =
            serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        reports += 1;
        let (replay, error) = load_replay_sidecar(path, &report, UiLang::Zh);
        if report
            .replay_file
            .as_ref()
            .is_some_and(|name| path.parent().unwrap().join(name).is_file())
        {
            assert!(error.is_none() && replay.is_some(), "已存在的侧车无法读取");
        }
        if let Some(r) = &replay {
            sidecars += 1;
            frames += r.frames.len();
        }
        listed_pairs += usize::from(row.evidence.perf_path.is_some());
        let Some(perf) = row.chart_perf_path() else {
            continue;
        };
        let decoded = mgr.load_perf_timeline(perf).expect("关联的 perf 解码");
        let record = mgr.chart_record(perf).expect("官方曲线记录");
        paired += 1;
        let local = replay.as_ref().map(|r| LocalCountContext {
            loaded_path: path,
            report: &report,
            replay: r,
            record,
        });
        let tic = Instant::now();
        let m = Model::build(&decoded, row, local);
        time_us.push(tic.elapsed().as_micros());
        match &m.count_source {
            CountSeriesSource::LocalHighRes { .. } => p2 += 1,
            CountSeriesSource::OfficialPerf {
                merged_span_count,
                suffix_recovered,
                fallback,
            } => {
                p0 += 1;
                fallbacks += usize::from(fallback.is_some());
                merged_runs += usize::from(*merged_span_count > 0);
                merged_cells += merged_span_count;
                suffixes += usize::from(*suffix_recovered);
            }
        }
        if replay.as_ref().is_none_or(|r| r.count_timeline.is_none()) {
            assert!(matches!(
                &m.count_source,
                CountSeriesSource::OfficialPerf { fallback: None, .. }
            ));
        }
        hit_runs += usize::from(m.counts.iter().any(|v| v.accuracy.is_some()));
        rate_runs += usize::from(m.counts.iter().any(|v| v.rate.is_some()));
        anchors += m.counts.len();
        for pt in &m.counts {
            if let Some(a) = pt.accuracy {
                assert!(a.is_finite() && (0.0..=100.0).contains(&a) && pt.shots > 0);
                assert!((a - 100.0 * pt.hits as f64 / pt.shots as f64).abs() < 1e-6);
            }
            if let Some(v) = pt.rate {
                assert!(v.is_finite() && v >= 0.0);
            }
        }
        // 独立参照：只在完整终点、已知时间和确有射击的场合，对照原生结算计数。
        if let (Some(t), Some((x, Some(a)))) = (m.duration, m.cumulative.last()) {
            let s = &record.summary;
            if (*x - t).abs() < 1e-6 && s.official_shots_fired > 0 {
                assert!(
                    (a - 100.0 * f64::from(s.official_shots_hit)
                        / f64::from(s.official_shots_fired))
                    .abs()
                        < 1e-6
                );
                endpoints += 1;
            }
        }
    }
    assert!(reports > 0 && paired > 0 && sidecars > 0 && hit_runs > 0 && endpoints > 0);
    time_us.sort_unstable();
    println!("COUNT_CORPUS reports={reports} sidecars={sidecars} frames={frames} listed_pairs={listed_pairs} chart_eligible={paired} p0={p0} p2={p2} fallback={fallbacks} hit_runs={hit_runs} rate_runs={rate_runs} anchors={anchors} merged_runs={merged_runs} merged_cells={merged_cells} recovered_suffixes={suffixes} verified_endpoints={endpoints} build_p50_us={} p95_us={} max_us={}",time_us[time_us.len()/2],time_us[(time_us.len()-1)*95/100],time_us.last().unwrap());
}
