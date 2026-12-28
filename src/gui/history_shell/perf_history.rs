//! In-memory only. Run with cargo test --offline --locked perf_history_large -- --ignored --nocapture
use super::tests::mk_row;
use super::*;
use crate::gui::official_history::compute_dual_pb;
use std::{hint::black_box, time::Instant};

fn measure<T>(name: &str, count: usize, mut run: impl FnMut(usize) -> T) {
    let mut times = Vec::new();
    for i in 0..count + 3 {
        let start = Instant::now();
        black_box(run(i));
        if i >= 3 {
            times.push(start.elapsed().as_nanos());
        }
    }
    times.sort_unstable();
    println!(
        "{name} median_us={:.3} p95_us={:.3}",
        times[count / 2] as f64 / 1000.,
        times[count * 95 / 100] as f64 / 1000.
    );
}

fn filter(rows: &[HistoryRunRow], state: &mut HistoryShellState) -> DrawerKpiSnapshot {
    state.drawer_view(rows).kpi
}

#[test]
fn same_size_rebuild_invalidates_search_kpi_selection_and_rank_together() {
    let mut rows: Vec<_> = (0..300)
        .map(|i| {
            mk_row(
                RunId::Official(format!("id-{i}")),
                "Pasu",
                300 - i,
                i as f32,
                DisplaySourceBadge::OfficialCsv,
            )
        })
        .collect();
    let mut state = HistoryShellState {
        drawer_search: "  PaSU ".into(),
        ..Default::default()
    };
    state.rebuild_index(&rows);
    let first = rows[0].id.clone();
    let view = state.drawer_view(&rows);
    assert_eq!(view.kpi.total, 300);
    assert_eq!(view.visible.len(), DRAWER_MAX_VISIBLE_ROWS);
    assert_eq!(view.max_score, 249.);
    assert_eq!(view.kpi.avg_score, Some(149.5));
    let rank = |s: &mut HistoryShellState, rows: &[HistoryRunRow]| {
        let row = s.index.find(rows, &first).unwrap();
        s.f1_reveal
            .scenario_rank(row, 0., s.index.scenario_rows(rows, &row.scenario_key))
    };
    assert_eq!(rank(&mut state, &rows), Some((300, 300)));
    rows.swap(0, 299);
    rows[0].scenario_name = "Other".into();
    rows[0].scenario_key = "other".into();
    rows[0].date_label = "12-20 09:30".into();
    rows[1].evidence.had_pause = true;
    rows[2].score = 0.;
    state.rebuild_index(&rows);
    assert_eq!(rank(&mut state, &rows), Some((297, 298)));
    let view = state.drawer_view(&rows);
    assert_eq!(view.kpi.total, 299);
    assert_eq!(view.visible[0], 1);
    assert_eq!(view.max_score, 250.);
    state.drawer_search = "09:30".into();
    assert_eq!(state.drawer_view(&rows).visible, [0]);
    state.drawer_mode = HistoryDrawerMode::ScenarioOnly;
    state.active_scenario_key = Some("pasu".into());
    assert!(state.drawer_view(&rows).visible.is_empty());
    state.drawer_search.clear();
    let indexed = state.index.scenario_rows(&rows, "pasu");
    let series = history_trend::trend_series(indexed, "pasu", true, HistoryTrendDateRange::All, 0);
    let reference = history_trend::trend_series(&rows, "pasu", true, HistoryTrendDateRange::All, 0);
    assert!(series
        .iter()
        .map(|r| &r.id)
        .eq(reference.iter().map(|r| &r.id)));
}

#[test]
#[ignore = "synthetic timings depend on host load"]
fn perf_history_large() {
    for n in [2000_usize, 5000] {
        println!("rows={n}");
        let rows: Vec<_> = (0..n)
            .map(|i| {
                let mut row = mk_row(
                    RunId::Telemetry(format!("synthetic-{i}.json").into()),
                    &format!("Synthetic Aim Lab {:02}", i % 20),
                    (n - i) as u64,
                    (i * 31 % 791) as f32,
                    if i.is_multiple_of(7) {
                        DisplaySourceBadge::OfficialCsv
                    } else {
                        DisplaySourceBadge::Complete
                    },
                );
                row.date_label = format!("12-{:02} 18:00", i % 28 + 1);
                row
            })
            .collect();
        let mut state = HistoryShellState::default();
        let start = Instant::now();
        state.rebuild_index(&rows);
        println!("index_us={:.3}", start.elapsed().as_secs_f64() * 1e6);
        measure("search_change", 41, |i| {
            state.drawer_search = format!("LaB {:02}", i % 20);
            let kpi = filter(&rows, &mut state);
            assert_eq!(kpi.total, n / 20);
            kpi
        });
        measure("search_repeat", 41, |_| filter(&rows, &mut state));
        state.drawer_search.clear();
        state.drawer_mode = HistoryDrawerMode::ScenarioOnly;
        measure("scenario_change", 41, |i| {
            state.active_scenario_key = Some(rows[i % 20].scenario_key.clone());
            let kpi = filter(&rows, &mut state);
            assert_eq!(kpi.total, n / 20);
            kpi
        });
        measure("scenario_repeat", 41, |_| filter(&rows, &mut state));
        state.drawer_mode = HistoryDrawerMode::AllRecent;
        let rank = &mut state.f1_reveal;
        let scenario = || state.index.scenario_rows(&rows, &rows[0].scenario_key);
        measure("rank_invalidated", 41, |_| {
            rank.invalidate_rank();
            rank.scenario_rank(&rows[0], 0., scenario()).unwrap()
        });
        measure("rank_hit", 101, |_| {
            rank.scenario_rank(&rows[0], 0., scenario()).unwrap()
        });
        // History-side work on selection, excluding report I/O, replay and chart decoding.
        measure("switch", 81, |i| {
            let id = &rows[n - 1 - i * 17 % n].id;
            state.selected_run_id = Some(id.clone());
            let row = state.index.find(&rows, id).unwrap();
            let same = || state.index.scenario_rows(&rows, &row.scenario_key);
            let pb = compute_dual_pb(same(), &row.scenario_key);
            let place = rank
                .scenario_rank(row, f64::from(row.score), same())
                .unwrap();
            assert_eq!(place.1, n / 20);
            (place, pb)
        });
        let ctx = egui::Context::default();
        crate::gui::motion::sync_context_config(&ctx, false);
        let mut frame = 0;
        let mut draw = |i: usize| {
            frame += 1;
            state.selected_run_id = Some(rows[i % 8].id.clone());
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320., 840.))),
                    time: Some(frame as f64 / 60.),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        render_history_right_drawer(
                            ui,
                            UiLang::En,
                            &rows,
                            &DualPbSummary::default(),
                            &mut state,
                            &mut None,
                        );
                    });
                },
            );
            assert!(!out.shapes.is_empty());
            black_box(ctx.tessellate(out.shapes, out.pixels_per_point));
        };
        let cold = Instant::now();
        draw(0);
        println!("first_frame_us={:.3}", cold.elapsed().as_secs_f64() * 1e6);
        measure("viewport", 41, draw);
    }
}
