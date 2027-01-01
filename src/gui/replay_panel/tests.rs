use super::*;
use crate::gui::replay_math::ReplaySequence;
use crate::types::{ReplayCombatEvent, ReplayFrameTuple, SessionReplayData};

#[test]
fn test_replay_timeline_controls_never_overlap_at_max_font_narrow_width() {
    let mut seq = ReplaySequence::build(&sample_replay(triple_frames()));
    seq.performance = crate::gui::replay_math::ReplayPerformance::build(&seq, false);
    assert!(!seq.performance.segments.is_empty());
    let report = AiCoachSessionReport::default();

    for (width, scale) in [(397.0, 1.50), (320.0, 1.50), (320.0, 1.0), (800.0, 1.0)] {
        for lang in [UiLang::Zh, UiLang::En] {
            let texts = crate::gui::history_shell::tests::visible_texts(width, scale, |ui| {
                let mut tab = ReplayTab::new();
                // 按窗口高度布局画布，保留足够的裁剪高度以检查滚动区底部。
                tab.set_viewport_height_hint(Some(560.0));
                let mut state = TabSharedContext {
                    selected_shot_id: &mut None,
                    requested_replay_shot: &mut None,
                    requested_replay_window: &mut None,
                    requested_tab: &mut None,
                    requested_session_path: &mut None,
                    current_session_path: None,
                    all_sessions: &[],
                    lang,
                    is_simple_mode: false,
                    insights: None,
                    requested_rating_page: &mut false,
                    requested_shot_jump: &mut None,
                    is_aggregated_view: false,
                    aggregated_run_count: 1,
                    replay: Some(&seq),
                    replay_error: None,
                    compare_report: None,
                    compare_replay: None,
                };
                tab.ui(ui, &report, &mut state);
            });
            for (text, rect, _) in &texts {
                assert!(
                    rect.right() <= width + 2.0,
                    "{width} / {lang:?}：{text} {rect:?}"
                );
            }
            let legend = tr(lang, "表现曲线", "Perf curve");
            let legends: Vec<_> = texts.iter().filter(|(s, _, _)| s == legend).collect();
            assert_eq!(legends.len(), 1, "{texts:?}");
            assert_eq!(legends[0].2, 1, "图例被拆行：{texts:?}");
            let hint = tr(lang, "Space 播放/暂停", "Space Play/Pause");
            let hint_rect = texts
                .iter()
                .find(|(s, _, _)| s.starts_with(hint))
                .unwrap_or_else(|| panic!("缺少快捷键提示：{texts:?}"))
                .1;
            // 顶部也有播放按钮，只检查时间轴时钟之后的控件。
            let clock = texts
                .iter()
                .rposition(|(s, _, _)| s.starts_with("Tick "))
                .unwrap_or_else(|| panic!("缺少时间轴时钟：{texts:?}"));
            for label in [
                tr(lang, "◀ 上一空枪", "◀ Prev Miss"),
                tr(lang, "▶ 播放", "▶ Play"),
                tr(lang, "下一空枪 ▶", "Next Miss ▶"),
                tr(lang, "◀ 上次击杀", "◀ Prev Kill"),
                tr(lang, "下次击杀 ▶", "Next Kill ▶"),
                tr(lang, "命中 ", "Hit "),
                legend,
            ] {
                let rect = texts[clock + 1..]
                    .iter()
                    .find(|(s, _, _)| s.starts_with(label))
                    .unwrap_or_else(|| panic!("时间轴缺少 {label}：{texts:?}"))
                    .1;
                assert!(
                    !hint_rect.intersects(rect),
                    "{width} / {lang:?}：{label} {rect:?} 与 {hint_rect:?} 重叠"
                );
            }
        }
    }
}

fn sample_replay(frames: Vec<ReplayFrameTuple>) -> SessionReplayData {
    SessionReplayData {
        source_start_ms: None,
        replay_version: crate::types::REPLAY_SCHEMA_VERSION.to_string(),
        scenario_name: "UnitTest".to_string(),
        session_start_utc_ms: 0,
        duration_ms: 16,
        base_interval_ms: 8,
        cam_origin_cm: [0, 0, 0],
        cam_keys: vec![(0, [0, 0, 0])],
        target_catalog: vec![ReplayTargetMeta {
            target_uid: 1,
            collider_kind: replay_collider_kind::SPHERE,
            radius_cm: 50.0,
            half_height_cm: 50.0,
            anchor_pos_cm: [1000, 0, 0],
        }],
        frames,
        events: vec![ReplayCombatEvent {
            t_offset_ms: 8,
            event_kind: KIND_MISS,
            target_uid: 1,
            plane_du_mm: 8,
            plane_dv_mm: -4,
            pitch_centi_deg: 0,
            yaw_centi_deg: 0,
        }],
        is_truncated_window: false,
        map_boxes: vec![],
        count_timeline: None,
    }
}

fn triple_frames() -> Vec<ReplayFrameTuple> {
    vec![
        ReplayFrameTuple(0, 0, 100, 1, vec![1], vec![]),
        ReplayFrameTuple(8, 0, 300, 1, vec![], vec![]),
        ReplayFrameTuple(8, 0, 500, 1, vec![], vec![]),
    ]
}

#[test]
fn test_format_cs2_time_ms() {
    assert_eq!(format_cs2_time_ms(0.0), "00:00.00");
    assert_eq!(format_cs2_time_ms(12_345.0), "00:12.34");
    assert_eq!(format_cs2_time_ms(65_890.0), "01:05.89");
}

#[test]
fn test_aimlabs_continuous_gradient_varies_smoothly() {
    let c_slow = aimlabs_speed_gradient_color(0.0);
    let c_mid = aimlabs_speed_gradient_color(80.0);
    let c_fast = aimlabs_speed_gradient_color(500.0);
    assert_eq!(c_slow, AIMLABS_SPEED_SLOW);
    assert_eq!(c_fast, AIMLABS_SPEED_BURST);
    assert_ne!(c_mid, c_slow);
    assert_ne!(c_mid, c_fast);
}

#[test]
fn test_replay_tab_jump_to_miss_rewinds_and_slows() {
    let replay = sample_replay(triple_frames());
    let seq = ReplaySequence::build(&replay);
    let mut tab = ReplayTab::new();
    tab.playhead_ms = 0.0;
    tab.speed_idx = 2;
    tab.jump_to_event(&seq, KIND_MISS, true, MISS_LEAD_MS, true);
    assert_eq!(tab.playhead_ms, 0.0);
    assert_eq!(tab.speed(), 0.25);
    assert!(tab.playing);
}

#[test]
fn test_replay_tab_next_miss_wraps_none_at_end() {
    let seq = ReplaySequence::build(&sample_replay(triple_frames()));
    let mut tab = ReplayTab::new();
    tab.playhead_ms = 12.0;
    tab.jump_to_event(&seq, KIND_MISS, true, MISS_LEAD_MS, true);
    assert_eq!(tab.playhead_ms, 12.0);
}

#[test]
fn retained_window_slow_motion_uses_the_report_shot_id() {
    let mut seq = ReplaySequence::build(&sample_replay(triple_frames()));
    seq.duration_ms = 10000;
    seq.is_truncated_window = true;
    seq.source_start_ms = Some(20000);
    let mut report = AiCoachSessionReport::default();
    for (id, t) in [(3, 12000.0), (14, 22000.0)] {
        report.shot_events.push(crate::types::ShotEventRecord {
            shot_id: id,
            t_ms: t,
            ..Default::default()
        });
    }
    assert_eq!(seq.shot_time_ms(3, &report), None);
    let mut tab = ReplayTab::new();
    tab.jump_to_shot_slowmo(14, &report, &seq);
    assert_eq!(tab.playhead_ms, 1400.0);
    assert_eq!(tab.speed_idx, 0);
    assert!(tab.playing);
}

#[test]
fn sector_loop_respects_partial_sidecars_and_clears_on_manual_or_session_navigation() {
    let mut seq = ReplaySequence::build(&sample_replay(triple_frames()));
    seq.duration_ms = 10_000;
    seq.is_truncated_window = true;
    seq.source_start_ms = Some(20_000);
    let mut report = AiCoachSessionReport::default();
    report.session_meta.duration_sec = 30.;
    for prefix in [Some(20_000), None] {
        seq.source_start_ms = prefix;
        assert_eq!(seq.window_time_ms(19, 22, &report), Some((0., 2000.)));
        assert_eq!(seq.window_time_ms(29, 33, &report), Some((9000., 10_000.)));
        assert_eq!(seq.window_time_ms(17, 20, &report), None);
        assert_eq!(seq.window_time_ms(30, 33, &report), None);
    }
    let dur = seq.duration_ms as f32;
    let mut tab = ReplayTab::new();
    let run_a = Some(std::path::Path::new("A.json"));
    let run_b = Some(std::path::Path::new("B.json"));
    tab.sync_session(dur, run_a);
    let arm = |tab: &mut ReplayTab| {
        tab.jump_to_window_slowmo(22, 25, &report, &seq);
        assert_eq!(tab.window_loop_range, Some((2000., 5000.)));
        assert_eq!(tab.playhead_ms, 2000.);
        assert!(tab.playing);
    };
    arm(&mut tab);
    tab.sync_session(dur, run_a);
    assert!(tab.window_loop_range.is_some(), "redraw must not cancel playback");
    tab.seek_timeline(3050., dur);
    assert_eq!(tab.window_loop_range, None);
    arm(&mut tab);
    tab.step_playhead(8., dur);
    assert_eq!(tab.window_loop_range, None);
    for speed in [1, 2] {
        arm(&mut tab);
        tab.jump_to_performance_window(6000., speed);
        assert_eq!(tab.window_loop_range, None);
        assert_eq!(tab.playhead_ms, 6000.);
        assert_eq!(tab.speed_idx, speed);
    }
    arm(&mut tab);
    tab.sync_session(dur, run_b);
    assert_eq!(tab.window_loop_range, None);
    arm(&mut tab);
    tab.reset_session(); // official rows have no local replay
    tab.sync_session(dur, run_b);
    assert_eq!(tab.window_loop_range, None);
    assert_eq!(tab.playhead_ms, 0.);
    assert!(!tab.playing);
}

#[test]
fn rolling_windows_separate_click_performance_and_target_dwell() {
    use crate::gui::replay_math::ReplayPerformance;
    let mut seq = ReplaySequence::build(&sample_replay(triple_frames()));
    seq.duration_ms = 10000;
    let mut f = seq.frames[0].clone();
    f.yaw_deg = 0.0;
    f.pitch_deg = 0.0;
    seq.frames = (0..=20)
        .map(|i| {
            let mut f = f.clone();
            f.t_ms = i as f32 * 500.0;
            if i >= 10 {
                f.yaw_deg = 90.0;
            }
            f
        })
        .collect();
    seq.events = (0..20)
        .map(|i| {
            let mut e = seq.events[0];
            e.t_offset_ms = i * 500;
            e.event_kind = if i < 10 { KIND_HIT } else { KIND_MISS };
            e
        })
        .collect();
    for beam in [false, true] {
        let curve = ReplayPerformance::build(&seq, beam);
        assert_eq!(curve.is_beam, beam);
        assert_eq!(curve.peak, Some(0.0));
        assert_eq!(curve.low, Some(5000.0));
        assert_eq!(curve.segments.len(), 1);
        assert_eq!(curve.samples.first().unwrap().0, 0.0);
        assert_eq!(curve.samples.last().unwrap().0, 10000.0);
        if beam {
            assert_eq!(curve.samples.first().unwrap().1, 1.0);
            assert_eq!(curve.samples.last().unwrap().1, 0.0);
            assert!((curve.value_at_ms(500.0).unwrap() - 1.0).abs() < 1e-3);
        } else {
            assert!(curve.samples.first().unwrap().1 > 0.5);
            assert!(curve.samples.last().unwrap().1 < 0.5);
            assert!(curve.value_at_ms(500.0).unwrap() > 0.0);
            assert!(curve.value_at_ms(9500.0).unwrap() < 0.0);
        }
    }
}

#[test]
fn perf_curve_handles_edge_cases_short_runs_and_gaps() {
    use crate::gui::replay_math::ReplayPerformance;
    let mut base = ReplaySequence::build(&sample_replay(triple_frames()));
    let f0 = base.frames[0].clone();
    let ev0 = base.events[0];

    // 1. 全零事件点击局：恒居中线 0.5，且覆盖到非 250ms 整倍数的末尾端点
    base.duration_ms = 6100;
    base.frames = (0..=12)
        .map(|i| {
            let mut f = f0.clone();
            f.t_ms = (i as f32 * 500.0).min(6100.0);
            f
        })
        .collect();
    base.frames.last_mut().unwrap().t_ms = 6100.0;
    base.events.clear();
    let zero_click = ReplayPerformance::build(&base, false);
    assert_eq!(zero_click.peak, None);
    assert_eq!(zero_click.low, None);
    assert_eq!(zero_click.samples.last().unwrap().0, 6100.0);
    assert!(zero_click.samples.iter().all(|&(_, y)| (y - 0.5).abs() < 1e-5));

    // 2. 全程正收益点击局：最低点也应 >= 0.5（零速率固定中线）
    base.events = (0..=12)
        .map(|i| {
            let mut e = ev0;
            e.t_offset_ms = (i * 500).min(6100);
            e.event_kind = KIND_HIT;
            e
        })
        .collect();
    base.events.truncate(13);
    let pos_click = ReplayPerformance::build(&base, false);
    assert!(pos_click.samples.iter().all(|&(_, y)| y >= 0.5 - 1e-5));

    // 3. 帧间隔 > 1000ms 时应切分为两段，不跨空档连线
    base.duration_ms = 8000;
    base.frames = vec![
        {
            let mut f = f0.clone();
            f.t_ms = 0.0;
            f
        },
        {
            let mut f = f0.clone();
            f.t_ms = 500.0;
            f
        },
        {
            let mut f = f0.clone();
            f.t_ms = 1000.0;
            f
        },
        {
            let mut f = f0.clone();
            f.t_ms = 5000.0;
            f
        },
        {
            let mut f = f0.clone();
            f.t_ms = 5500.0;
            f
        },
        {
            let mut f = f0.clone();
            f.t_ms = 6000.0;
            f
        },
    ];
    let gapped = ReplayPerformance::build(&base, true);
    assert_eq!(gapped.segments.len(), 2);
    assert!(gapped.value_at_ms(3000.0).is_none());
}

#[test]
fn rolling_windows_respect_capture_gaps_and_real_idle_frames() {
    use crate::gui::replay_math::ReplayPerformance;
    let base = ReplaySequence::build(&sample_replay(triple_frames()));
    let mut f0 = base.frames[0].clone();
    f0.yaw_deg = 0.0;
    f0.pitch_deg = 0.0;
    let ev0 = base.events[0];
    let make_frame = |t_ms: f32| {
        let mut f = f0.clone();
        f.t_ms = t_ms;
        f
    };
    let make_hit = |t_ms: u32| {
        let mut e = ev0;
        e.t_offset_ms = t_ms;
        e.event_kind = KIND_HIT;
        e
    };

    // 1. 断采反例：0–6s 与 14–20s 持续命中，6–14s 无帧；最差 5s 不得落入 6.5s 断采区间
    let mut gapped = base.clone();
    gapped.duration_ms = 20_000;
    gapped.frames = (0..=12)
        .map(|i| make_frame(i as f32 * 500.0))
        .chain((28..=40).map(|i| make_frame(i as f32 * 500.0)))
        .collect();
    gapped.events = (0..=12)
        .map(|i| make_hit(i * 500))
        .chain((28..=40).map(|i| make_hit(i * 500)))
        .collect();
    for beam in [false, true] {
        let perf = ReplayPerformance::build(&gapped, beam);
        let low = perf.low.expect("expected valid low window");
        let peak = perf.peak.expect("expected valid peak window");
        assert!(
            low <= 1000.0 || (14_000.0..=15_000.0).contains(&low),
            "beam={beam} low={low} must stay inside continuous capture runs"
        );
        assert!(
            peak <= 1000.0 || (14_000.0..=15_000.0).contains(&peak),
            "beam={beam} peak={peak} must stay inside continuous capture runs"
        );
        assert_ne!(low, 6500.0);
    }

    // 2. 真实连续帧但中间未开火：必须保留中间 0 分最差窗口
    //    末窗口 [15000, 20000] 含右端点 20000 共 11 击，高于 [0, 5000) 的 10 击
    let mut idle = gapped.clone();
    idle.frames = (0..=40).map(|i| make_frame(i as f32 * 500.0)).collect();
    let idle_perf = ReplayPerformance::build(&idle, false);
    assert_eq!(idle_perf.peak, Some(15_000.0));
    assert!(
        (6500.0..=9000.0).contains(&idle_perf.low.unwrap()),
        "expected true zero-shot idle window, got {:?}",
        idle_perf.low
    );

    // 3. 全部为不足 5s 碎片段（总覆盖 12s 但无单段 >=5s）：不产生窗口
    let mut short_runs = base.clone();
    short_runs.duration_ms = 18_000;
    short_runs.frames = (0..=8)
        .map(|i| make_frame(i as f32 * 500.0))
        .chain((14..=22).map(|i| make_frame(i as f32 * 500.0)))
        .chain((28..=36).map(|i| make_frame(i as f32 * 500.0)))
        .collect();
    short_runs.events = vec![make_hit(1000), make_hit(8000), make_hit(15000)];
    let short_perf = ReplayPerformance::build(&short_runs, false);
    assert_eq!(short_perf.peak, None);
    assert_eq!(short_perf.low, None);

    // 4. 单段不足 10s：不产生窗口
    let mut under_10s = base.clone();
    under_10s.duration_ms = 8_000;
    under_10s.frames = (0..=16).map(|i| make_frame(i as f32 * 500.0)).collect();
    under_10s.events = (0..=16).map(|i| make_hit(i * 500)).collect();
    let under_perf = ReplayPerformance::build(&under_10s, false);
    assert_eq!(under_perf.peak, None);
    assert_eq!(under_perf.low, None);

    // 5. 精确边界双 5s 段（0..=5s 全命中，8..=13s 全未命中，总覆盖 10s）
    let mut exact = base.clone();
    exact.duration_ms = 13_000;
    exact.frames = (0..=10)
        .map(|i| make_frame(i as f32 * 500.0))
        .chain((16..=26).map(|i| make_frame(i as f32 * 500.0)))
        .collect();
    exact.events = (0..=10)
        .map(|i| make_hit(i * 500))
        .chain((16..=26).map(|i| {
            let mut e = ev0;
            e.t_offset_ms = i * 500;
            e.event_kind = KIND_MISS;
            e
        }))
        .collect();
    let exact_perf = ReplayPerformance::build(&exact, false);
    assert_eq!(exact_perf.peak, Some(0.0));
    assert_eq!(exact_perf.low, Some(8000.0));
}

#[test]
fn test_convex_hull_of_square_with_inner_points() {
    let pts = vec![
        Pos2::new(0.0, 0.0),
        Pos2::new(10.0, 0.0),
        Pos2::new(10.0, 10.0),
        Pos2::new(0.0, 10.0),
        Pos2::new(5.0, 5.0),
    ];
    let hull = convex_hull(pts);
    assert_eq!(hull.len(), 4);
}

#[test]
fn test_view_mode_switch_keeps_playhead() {
    let seq = ReplaySequence::build(&sample_replay(triple_frames()));
    let path = std::path::Path::new("unit_replay.json");
    let mut tab = ReplayTab::new();
    tab.sync_session(seq.duration_ms as f32, Some(path));
    assert_eq!(tab.playhead_ms, 0.0);

    tab.playhead_ms = 4.0;
    tab.mode = ReplayViewMode::Trace2D;
    tab.sync_session(seq.duration_ms as f32, Some(path));
    assert_eq!(tab.playhead_ms, 4.0);

    tab.sync_session(
        seq.duration_ms as f32,
        Some(std::path::Path::new("other.json")),
    );
    assert_eq!(tab.playhead_ms, 0.0);
}

#[test]
fn test_pip_rect_defaults_to_bottom_right_and_clamps_drag() {
    let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 600.0));
    let header_h = 24.0;
    let side = 216.0;

    // 默认停靠右下角内缩 12px
    let (r0, off0) = compute_pip_rect(canvas, side, header_h, Vec2::ZERO);
    assert_eq!(off0, Vec2::ZERO);
    assert!((r0.right() - (1000.0 - 12.0)).abs() < 1e-3);
    assert!((r0.bottom() - (600.0 - 12.0)).abs() < 1e-3);
    assert!((r0.width() - side).abs() < 1e-3);
    assert!((r0.height() - (side + header_h)).abs() < 1e-3);

    // 拖出左上角外侧时必须夹紧在 canvas.shrink(6.0) 内，且返回夹紧后的等效偏移
    let (r_tl, off_tl) = compute_pip_rect(canvas, side, header_h, Vec2::new(-5000.0, -5000.0));
    assert!((r_tl.left() - 6.0).abs() < 1e-3);
    assert!((r_tl.top() - 6.0).abs() < 1e-3);
    let (r_tl2, _) = compute_pip_rect(canvas, side, header_h, off_tl);
    assert_eq!(r_tl, r_tl2);

    // 拖出右下角外侧时同样夹紧在 canvas.shrink(6.0) 内
    let (r_br, _) = compute_pip_rect(canvas, side, header_h, Vec2::new(5000.0, 5000.0));
    assert!((r_br.right() - (1000.0 - 6.0)).abs() < 1e-3);
    assert!((r_br.bottom() - (600.0 - 6.0)).abs() < 1e-3);
}

#[test]
fn test_replay_panel_headless_render_both_modes() {
    use crate::gui::data::SessionSummaryEntry;

    let frames = vec![
        ReplayFrameTuple(0, 0, 0, 1, vec![1], vec![]),
        ReplayFrameTuple(8, 300, 0, 1, vec![], vec![(1, 20, 0, 0)]),
        ReplayFrameTuple(8, 0, 0, 1, vec![], vec![]),
    ];
    let replay = sample_replay(frames);
    let seq = ReplaySequence::build(&replay);
    let report = AiCoachSessionReport::default();

    let ctx = egui::Context::default();
    let raw_input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        ..Default::default()
    };

    let mut tab = ReplayTab::new();
    let mut shot = None;
    let mut req_tab = None;
    let mut req_session = None;
    let sessions: Vec<SessionSummaryEntry> = Vec::new();

    for (mode, pip_vis) in [
        (ReplayViewMode::Fpv, true),
        (ReplayViewMode::Trace2D, true),
        (ReplayViewMode::Trace2D, false),
    ] {
        tab.mode = mode;
        tab.pip_visible = pip_vis;
        tab.playhead_ms = 6.0;
        let mut ctx_state = TabSharedContext {
            requested_replay_shot: &mut None,
            requested_replay_window: &mut None,
            selected_shot_id: &mut shot,
            requested_tab: &mut req_tab,
            requested_session_path: &mut req_session,
            current_session_path: None,
            all_sessions: &sessions,
            lang: UiLang::Zh,
            is_simple_mode: false,
            insights: None,
            requested_rating_page: &mut false,
            requested_shot_jump: &mut None,
            is_aggregated_view: false,
            aggregated_run_count: 1,
            replay: Some(&seq),
            replay_error: None,
            compare_report: None,
            compare_replay: None,
        };
        let out = ctx.run(raw_input.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                tab.ui(ui, &report, &mut ctx_state);
            });
        });
        assert!(
            !out.shapes.is_empty(),
            "{mode:?} (pip={pip_vis}) 模式无绘制图元，回放面板可能未渲染"
        );
    }
}

#[test]
fn test_replay_panel_dual_compare_sync_render() {
    use crate::gui::data::SessionSummaryEntry;

    let frames_cur = vec![
        ReplayFrameTuple(0, 0, 0, 1, vec![1], vec![]),
        ReplayFrameTuple(8, 200, 0, 1, vec![], vec![(1, 10, 0, 0)]),
        ReplayFrameTuple(8, 0, 0, 1, vec![], vec![]),
    ];
    let frames_cmp = vec![
        ReplayFrameTuple(0, 0, 0, 1, vec![1], vec![]),
        ReplayFrameTuple(8, 100, 0, 1, vec![], vec![]),
        ReplayFrameTuple(8, 200, 0, 1, vec![], vec![]),
        ReplayFrameTuple(8, 300, 0, 1, vec![], vec![]),
        ReplayFrameTuple(8, 400, 0, 1, vec![], vec![]),
    ];
    let seq_cur = ReplaySequence::build(&sample_replay(frames_cur));
    let mut cmp_raw = sample_replay(frames_cmp);
    cmp_raw.duration_ms = 32;
    let seq_cmp = ReplaySequence::build(&cmp_raw);
    let report_cur = AiCoachSessionReport::default();
    let report_cmp = AiCoachSessionReport::default();

    let ctx = egui::Context::default();
    let raw_input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
        ..Default::default()
    };

    let mut tab = ReplayTab::new();
    tab.compare_sync_enabled = true;
    let mut shot = None;
    let mut req_tab = None;
    let mut req_session = None;
    let sessions: Vec<SessionSummaryEntry> = Vec::new();
    let cur_path = std::path::Path::new("dual_cur.json");

    for mode in [ReplayViewMode::Fpv, ReplayViewMode::Trace2D] {
        tab.mode = mode;
        tab.sync_session(seq_cur.duration_ms.max(seq_cmp.duration_ms) as f32, Some(cur_path));
        // 超过当前局 (16ms) 但仍在对比局 (32ms) 内：不得被截断到 16ms
        tab.playhead_ms = 24.0;
        let mut ctx_state = TabSharedContext {
            requested_replay_shot: &mut None,
            requested_replay_window: &mut None,
            selected_shot_id: &mut shot,
            requested_tab: &mut req_tab,
            requested_session_path: &mut req_session,
            current_session_path: Some(cur_path),
            all_sessions: &sessions,
            lang: UiLang::Zh,
            is_simple_mode: false,
            insights: None,
            requested_rating_page: &mut false,
            requested_shot_jump: &mut None,
            is_aggregated_view: false,
            aggregated_run_count: 1,
            replay: Some(&seq_cur),
            replay_error: None,
            compare_report: Some(&report_cmp),
            compare_replay: Some(&seq_cmp),
        };
        let out = ctx.run(raw_input.clone(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                tab.ui(ui, &report_cur, &mut ctx_state);
            });
        });
        assert!(
            !out.shapes.is_empty(),
            "双局同步回放 {mode:?} 模式无绘制图元"
        );
        assert!(
            (tab.playhead_ms - 24.0).abs() < 1e-3,
            "双局同播播放头应保留在较长局范围内 (24.0ms)，实际 {}",
            tab.playhead_ms
        );
    }
}

#[test]
fn test_replay_panel_shows_problem_shot_slowmo_strip() {
    let mut raw = sample_replay(triple_frames());
    raw.duration_ms = 24000;
    let seq = ReplaySequence::build(&raw);
    let mut report = AiCoachSessionReport::default();
    report.shot_events.push(crate::types::ShotEventRecord {
        shot_id: 7,
        t_ms: 8500.0,
        is_hit: false,
        ..Default::default()
    });
    let mut ins = crate::gui::local_insights::compute_local_session_insights(
        &report,
        None,
        "relaxed_claw",
        UiLang::Zh,
    );
    ins.issues = vec![crate::gui::local_insights::CoachIssue {
        title: "早按抢射偏高".into(),
        severity: "high",
        metric: "60%".into(),
        detail: "测试问题枪提示".into(),
        example_shots: vec![7],
        focus_axis: crate::gui::local_insights::FocusYAxisHint::RadialError,
    }];

    for (lang, width) in [(UiLang::Zh, 1280.0), (UiLang::En, 980.0)] {
        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);
        let mut tab = ReplayTab::new();
        let mut shot = None;
        let mut req_tab = None;
        let mut req_session = None;
        let cur_path = std::path::Path::new("problem_shot.json");
        let mut ctx_state = TabSharedContext {
            requested_replay_shot: &mut None,
            requested_replay_window: &mut None,
            selected_shot_id: &mut shot,
            requested_tab: &mut req_tab,
            requested_session_path: &mut req_session,
            current_session_path: Some(cur_path),
            all_sessions: &[],
            lang,
            is_simple_mode: false,
            insights: Some(&ins),
            requested_rating_page: &mut false,
            requested_shot_jump: &mut None,
            is_aggregated_view: false,
            aggregated_run_count: 1,
            replay: Some(&seq),
            replay_error: None,
            compare_report: None,
            compare_replay: None,
        };
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 800.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let viewport = ui.max_rect();
                    tab.ui(ui, &report, &mut ctx_state);
                    assert!(
                        ui.min_rect().right() <= viewport.right() + 4.0,
                        "replay problem shots strip overflowed at width={width}"
                    );
                });
            },
        );
        assert!(!out.shapes.is_empty());
    }
}

#[test]
fn test_fit_fpv_viewport_aspect_centers_16_9_on_ultrawide_and_preserves_normal_canvas() {
    let normal = Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 540.0));
    assert_eq!(fit_fpv_viewport_aspect(normal), normal);

    let flattened = Rect::from_min_size(Pos2::new(100.0, 200.0), Vec2::new(900.0, 180.0));
    let fitted = fit_fpv_viewport_aspect(flattened);
    assert!((fitted.width() - 320.0).abs() < 0.01);
    assert!((fitted.height() - 180.0).abs() < 0.01);
    assert!((fitted.center().x - flattened.center().x).abs() < 0.01);
}

#[test]
fn test_fpv_drag_hit_test_rejects_letterbox_header_and_divider() {
    // 单栏超宽：左右留边不属于有效 3D 视口
    let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 400.0));
    let fitted = fit_fpv_viewport_aspect(canvas);
    assert!(fitted.width() < canvas.width());
    assert!(!fpv_view_contains(
        Pos2::new(20.0, 200.0),
        false,
        fitted,
        Rect::NOTHING,
        Rect::NOTHING
    ));
    assert!(fpv_view_contains(
        Pos2::new(450.0, 200.0),
        false,
        fitted,
        Rect::NOTHING,
        Rect::NOTHING
    ));

    // 双栏：标题行与中间分隔线都不允许作为拖拽起点
    let left = Rect::from_min_max(Pos2::new(0.0, 26.0), Pos2::new(446.0, 400.0));
    let right = Rect::from_min_max(Pos2::new(452.0, 26.0), Pos2::new(898.0, 400.0));
    assert!(!fpv_view_contains(
        Pos2::new(449.0, 200.0),
        true,
        canvas,
        left,
        right
    ));
    assert!(!fpv_view_contains(
        Pos2::new(200.0, 10.0),
        true,
        canvas,
        left,
        right
    ));
    assert!(fpv_view_contains(
        Pos2::new(200.0, 200.0),
        true,
        canvas,
        left,
        right
    ));
    assert!(fpv_view_contains(
        Pos2::new(700.0, 200.0),
        true,
        canvas,
        left,
        right
    ));
}

#[test]
fn test_replay_tab_inside_scrolled_area_does_not_panic_or_leak_panels() {
    let ctx = egui::Context::default();
    let raw = sample_replay(triple_frames());
    let seq = ReplaySequence::build(&raw);
    let report = AiCoachSessionReport::default();
    let mut tab = ReplayTab::new();
    let mut selected_shot_id = None;
    let mut requested_replay_shot = None;
    let mut requested_tab = None;
    let mut requested_session_path = None;
    let mut ctx_state = TabSharedContext {
        selected_shot_id: &mut selected_shot_id,
        requested_replay_shot: &mut requested_replay_shot,
        requested_replay_window: &mut None,
        requested_tab: &mut requested_tab,
        requested_session_path: &mut requested_session_path,
        current_session_path: None,
        all_sessions: &[],
        lang: UiLang::Zh,
        is_simple_mode: false,
        insights: None,
        requested_rating_page: &mut false,
        requested_shot_jump: &mut None,
        is_aggregated_view: false,
        aggregated_run_count: 1,
        replay: Some(&seq),
        replay_error: None,
        compare_report: None,
        compare_replay: None,
    };
    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(640.0, 420.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::hover());
                tab.set_viewport_height_hint(Some(ui.available_height()));
                egui::ScrollArea::vertical()
                    .id_source("test_replay_scroll_clip")
                    .vertical_scroll_offset(120.0)
                    .show(ui, |ui| {
                        tab.ui(ui, &report, &mut ctx_state);
                    });
            });
        },
    );
    assert!(!out.shapes.is_empty());
}

#[test]
fn test_target_color_sync_custom_and_legacy_settings_compat() {
    let legacy: crate::gui::settings::AppSettings =
        serde_json::from_str("{}").expect("空 JSON 应兼容反序列化");
    assert!(legacy.replay_custom_target_rgb.is_none());

    let mut tab = ReplayTab::new();
    tab.kovaaks_palette.target_rgb = Some([48, 48, 48]);
    tab.bg_source = BgColorSource::KovaaksSync;
    assert_eq!(tab.visual_config().target_override_rgb, Some([48, 48, 48]));

    tab.bg_source = BgColorSource::CustomColor;
    tab.custom_target_rgb = [12, 200, 140];
    assert_eq!(tab.visual_config().target_override_rgb, Some([12, 200, 140]));

    let mut settings = crate::gui::settings::AppSettings::default();
    assert!(tab.sync_to_settings(&mut settings));
    assert_eq!(settings.replay_custom_target_rgb, Some([12, 200, 140]));

    let mut tab2 = ReplayTab::new();
    tab2.apply_settings(&settings, None);
    assert_eq!(tab2.custom_target_rgb, [12, 200, 140]);
}

#[test]
fn test_free_look_resets_across_all_play_and_session_switches() {
    let seq = ReplaySequence::build(&sample_replay(triple_frames()));
    let mut report = AiCoachSessionReport::default();
    report.shot_events.push(crate::types::ShotEventRecord {
        shot_id: 1,
        t_ms: 8.0,
        ..Default::default()
    });
    let mut tab = ReplayTab::new();

    tab.fpv_look_yaw_off = 25.0;
    tab.fpv_look_pitch_off = -12.0;
    tab.toggle_play(seq.duration_ms as f32);
    assert!(tab.playing);
    assert_eq!(tab.fpv_look_yaw_off, 0.0);
    assert_eq!(tab.fpv_look_pitch_off, 0.0);

    tab.playing = false;
    tab.fpv_look_yaw_off = 18.0;
    tab.fpv_look_pitch_off = 9.0;
    tab.jump_to_event(&seq, KIND_MISS, true, 350.0, true);
    assert_eq!(tab.fpv_look_yaw_off, 0.0);
    assert_eq!(tab.fpv_look_pitch_off, 0.0);

    tab.playing = false;
    tab.fpv_look_yaw_off = -33.0;
    tab.jump_to_shot_slowmo(1, &report, &seq);
    assert!(tab.playing);
    assert_eq!(tab.fpv_look_yaw_off, 0.0);

    tab.playing = false;
    tab.fpv_look_yaw_off = 44.0;
    tab.sync_session(
        seq.duration_ms as f32,
        Some(std::path::Path::new("run_a.json")),
    );
    assert_eq!(tab.fpv_look_yaw_off, 0.0);

    // 方向键逐帧：暂停并复位
    tab.playing = true;
    tab.fpv_look_yaw_off = 12.0;
    tab.fpv_look_pitch_off = -6.0;
    tab.step_playhead(seq.base_interval_ms.max(1) as f32, seq.duration_ms as f32);
    assert!(!tab.playing);
    assert_eq!(tab.fpv_look_yaw_off, 0.0);
    assert_eq!(tab.fpv_look_pitch_off, 0.0);

    // 双局同播开关切换：复位
    tab.fpv_look_yaw_off = 25.0;
    tab.fpv_look_pitch_off = 10.0;
    tab.toggle_compare_sync();
    assert!(tab.compare_sync_enabled);
    assert_eq!(tab.fpv_look_yaw_off, 0.0);
    assert_eq!(tab.fpv_look_pitch_off, 0.0);

    // 对比局变更：复位；同一对比局重复渲染不得反复清零
    let cmp_a = ReplaySequence::build(&sample_replay(triple_frames()));
    let cmp_b = ReplaySequence::build(&sample_replay(triple_frames()));
    tab.sync_compare_session(Some(&cmp_a));
    tab.fpv_look_yaw_off = 18.0;
    tab.sync_compare_session(Some(&cmp_a));
    assert_eq!(tab.fpv_look_yaw_off, 18.0);
    tab.sync_compare_session(Some(&cmp_b));
    assert_eq!(tab.fpv_look_yaw_off, 0.0);

    // 生产路径：`compare_replay` 是结构体内联字段，切换对比基准时同一内存槽位被原地覆写；
    // 必须依赖 `sequence_id` 而不是指针地址，否则地址不变会漏复位。
    let mut compare_slot = Some(ReplaySequence::build(&sample_replay(triple_frames())));
    tab.sync_compare_session(compare_slot.as_ref());
    tab.fpv_look_yaw_off = 21.0;
    tab.fpv_look_pitch_off = -7.0;
    let old_id = compare_slot.as_ref().unwrap().sequence_id;
    let old_addr = compare_slot.as_ref().unwrap() as *const ReplaySequence as usize;
    compare_slot = Some(ReplaySequence::build(&sample_replay(triple_frames())));
    let new_seq = compare_slot.as_ref().unwrap();
    assert_eq!(
        new_seq as *const ReplaySequence as usize, old_addr,
        "测试必须模拟同一 Option 槽位原地覆写"
    );
    assert_ne!(new_seq.sequence_id, old_id, "新回放序列必须分配新身份");
    tab.sync_compare_session(compare_slot.as_ref());
    assert_eq!(tab.fpv_look_yaw_off, 0.0);
    assert_eq!(tab.fpv_look_pitch_off, 0.0);

    // 时间轴点击/拖动：暂停并复位
    tab.playing = true;
    tab.fpv_look_pitch_off = 14.0;
    tab.seek_timeline(12.0, seq.duration_ms as f32);
    assert!(!tab.playing);
    assert!((tab.playhead_ms - 12.0).abs() < 1e-3);
    assert_eq!(tab.fpv_look_pitch_off, 0.0);
}

#[test]
fn test_paused_free_look_canvas_click_never_toggles_play() {
    let mut tab = ReplayTab::new();
    tab.playing = false;
    tab.playhead_ms = 4321.0;
    tab.fpv_look_yaw_off = 20.0;
    assert!(
        !tab.canvas_click_toggles_play(),
        "暂停 + 自由环顾状态下单击不得触发播放开关（双击回正的第一击必须无副作用）"
    );
    tab.reset_fpv_free_look();
    assert!(
        tab.canvas_click_toggles_play(),
        "回正后单击恢复播放切换能力"
    );
    assert!(!tab.playing);
    assert!((tab.playhead_ms - 4321.0).abs() < 1e-3);
}

#[test]
fn test_paused_free_look_double_click_resets_without_toggling_play() {
    let seq = ReplaySequence::build(&sample_replay(triple_frames()));
    let report = AiCoachSessionReport::default();
    let path = std::path::Path::new("run_a.json");
    let ctx = egui::Context::default();
    crate::gui::theme::configure_visuals_and_fonts(&ctx);
    let mut tab = ReplayTab::new();
    tab.sync_session(seq.duration_ms as f32, Some(path));
    tab.playing = false;
    tab.playhead_ms = 12.0;
    tab.fpv_look_yaw_off = 20.0;
    tab.fpv_look_pitch_off = -6.0;

    let click_pos = Pos2::new(550.0, 350.0);
    let render = |tab: &mut ReplayTab, events: Vec<egui::Event>, time: f64| {
        let mut shot = None;
        let mut replay_shot = None;
        let mut req_tab = None;
        let mut req_session = None;
        let mut req_rating = false;
        let mut req_jump = None;
        let mut ctx_state = TabSharedContext {
            selected_shot_id: &mut shot,
            requested_replay_shot: &mut replay_shot,
            requested_replay_window: &mut None,
            requested_tab: &mut req_tab,
            requested_session_path: &mut req_session,
            current_session_path: Some(path),
            all_sessions: &[],
            lang: UiLang::Zh,
            is_simple_mode: false,
            insights: None,
            requested_rating_page: &mut req_rating,
            requested_shot_jump: &mut req_jump,
            is_aggregated_view: false,
            aggregated_run_count: 1,
            replay: Some(&seq),
            replay_error: None,
            compare_report: None,
            compare_replay: None,
        };
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 820.0))),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    tab.ui(ui, &report, &mut ctx_state);
                });
            },
        );
    };
    let click_events = || {
        vec![
            egui::Event::PointerMoved(click_pos),
            egui::Event::PointerButton {
                pos: click_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: click_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    };

    render(&mut tab, vec![], 1.00);
    render(&mut tab, click_events(), 1.10);
    assert!(!tab.playing, "双击回正的第一击不得触发 toggle_play");
    assert!((tab.playhead_ms - 12.0).abs() < 1e-3, "播放头不得移动");
    assert!(tab.fpv_free_look_active(), "第一击后仍应保持自由环顾状态");

    render(&mut tab, click_events(), 1.20);
    assert!(!tab.playing, "双击回正后必须保持暂停状态");
    assert!((tab.playhead_ms - 12.0).abs() < 1e-3);
    assert!(
        !tab.fpv_free_look_active(),
        "双击必须把自由环顾偏移复位为零"
    );
}

#[test]
fn test_dual_compare_spatial_overlay_and_narrow_large_font_render_cleanly() {
    let seq = ReplaySequence::build(&sample_replay(triple_frames()));
    let cmp_seq = ReplaySequence::build(&sample_replay(triple_frames()));
    let report = AiCoachSessionReport::default();
    let path = std::path::Path::new("run_a.json");

    for (lang, font_scale, size, expect_compact) in [
        (UiLang::Zh, 1.0_f32, Vec2::new(1100.0, 820.0), false),
        (UiLang::Zh, 1.35_f32, Vec2::new(900.0, 760.0), true),
        (UiLang::En, 1.35_f32, Vec2::new(900.0, 760.0), true),
    ] {
        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);
        // 先以 1.0 建立上一帧视口，再切真实 zoom_factor；否则 egui 会按默认 10000pt 视口缩放首帧
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            },
            |_ctx| {},
        );
        // 走真实字体放大逻辑（zoom_factor 同步缩放字体与逻辑视口），而不是只改像素密度
        let applied = crate::gui::settings::apply_ui_font_scale_for_test(&ctx, font_scale);
        assert!(
            (applied - font_scale).abs() < 1e-3,
            "字体缩放应被规范化为 {font_scale}，实际 {applied}"
        );

        let mut tab = ReplayTab::new();
        tab.compare_sync_enabled = true;
        tab.spatial_overlay_mode = SpatialOverlayMode::AllShots;
        tab.bg_source = BgColorSource::CustomColor;
        tab.custom_target_rgb = [255, 190, 40];
        // 必须先同步会话/对比局身份，再设置环顾偏移；
        // 否则 ui() 首次 sync_session/sync_compare_session 会清零偏移，旧测试因此假绿。
        tab.sync_session(seq.duration_ms.max(cmp_seq.duration_ms) as f32, Some(path));
        tab.sync_compare_session(Some(&cmp_seq));
        tab.fpv_look_yaw_off = 15.0;
        tab.fpv_look_pitch_off = -8.0;

        let mut ctx_state = TabSharedContext {
            selected_shot_id: &mut None,
            requested_replay_shot: &mut None,
            requested_replay_window: &mut None,
            requested_tab: &mut None,
            requested_session_path: &mut None,
            current_session_path: Some(path),
            all_sessions: &[],
            lang,
            is_simple_mode: false,
            insights: None,
            requested_rating_page: &mut false,
            requested_shot_jump: &mut None,
            is_aggregated_view: false,
            aggregated_run_count: 1,
            replay: Some(&seq),
            replay_error: None,
            compare_report: Some(&report),
            compare_replay: Some(&cmp_seq),
        };
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    tab.ui(ui, &report, &mut ctx_state);
                });
            },
        );
        assert!(!out.shapes.is_empty());

        let screen = Rect::from_min_size(Pos2::ZERO, size / applied);
        let badges: Vec<(String, Rect)> = out
            .shapes
            .iter()
            .filter_map(|clipped| {
                let egui::epaint::Shape::Text(t) = &clipped.shape else {
                    return None;
                };
                let text = t.galley.text();
                if !(text.contains("自由环顾") || text.contains("Free Look")) {
                    return None;
                }
                Some((
                    text.to_string(),
                    Rect::from_min_size(t.pos, t.galley.size()),
                ))
            })
            .collect();
        assert_eq!(
            badges.len(),
            2,
            "双栏都应真实绘出自由环顾角标，实际 {:?}",
            badges
        );
        for (text, rect) in &badges {
            assert!(
                screen.expand(1.0).contains_rect(*rect),
                "环顾角标越出有效视口: text={text:?}, rect={rect:?}, screen={screen:?}"
            );
            assert!(
                rect.top() > screen.center().y,
                "环顾角标应位于底部独立行，避免与顶行 HUD/场景名重叠: {rect:?}"
            );
            let is_full = text.contains("拖拽") || text.contains("Drag");
            assert_eq!(
                is_full, !expect_compact,
                "窄栏必须使用短文案，宽栏使用完整文案: {text:?}"
            );
        }
        let left_count = badges
            .iter()
            .filter(|(_, rect)| rect.center().x < screen.center().x)
            .count();
        assert_eq!(left_count, 1, "左右两栏应各绘出一个环顾角标: {badges:?}");
        for (text, rect) in &badges {
            if rect.center().x < screen.center().x {
                assert!(
                    rect.right() <= screen.center().x,
                    "左栏角标不得跨越分隔线: {text:?}, rect={rect:?}"
                );
            } else {
                assert!(
                    rect.left() >= screen.center().x,
                    "右栏角标不得跨越分隔线: {text:?}, rect={rect:?}"
                );
            }
        }
    }
}

#[test]
fn test_dual_pane_ultrawide_letterbox_excluded_from_fpv_hit_test() {
    let single = Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 400.0));
    // 单栏宽 1200、高 400（宽高比 3.0 > 2.10），居中裁剪 16:9 有效视口约 [244..955]
    let left_view = Rect::from_min_size(Pos2::new(0.0, 26.0), Vec2::new(1200.0, 400.0));
    let right_view = Rect::from_min_size(Pos2::new(1206.0, 26.0), Vec2::new(1200.0, 400.0));
    assert!(
        !fpv_view_contains(Pos2::new(40.0, 200.0), true, single, left_view, right_view),
        "左栏超宽留边区域不得触发 3D 拖拽"
    );
    assert!(
        fpv_view_contains(Pos2::new(600.0, 200.0), true, single, left_view, right_view),
        "左栏有效 16:9 视口内应允许 3D 拖拽"
    );
    assert!(
        !fpv_view_contains(Pos2::new(1240.0, 200.0), true, single, left_view, right_view),
        "右栏超宽留边区域不得触发 3D 拖拽"
    );
}

#[test]
fn test_recent_markers_only_suppress_events_actually_drawn_in_viewport() {
    let frames: Vec<ReplayFrameTuple> = (0..=700)
        .map(|i| {
            ReplayFrameTuple(
                if i == 0 { 0 } else { 10 },
                0,
                0,
                1,
                if i == 0 { vec![1] } else { vec![] },
                vec![],
            )
        })
        .collect();
    let events: Vec<ReplayCombatEvent> = (0..700)
        .map(|i| ReplayCombatEvent {
            t_offset_ms: i * 10,
            event_kind: KIND_MISS,
            target_uid: 1,
            plane_du_mm: 0,
            plane_dv_mm: 0,
            pitch_centi_deg: 0,
            yaw_centi_deg: 0,
        })
        .collect();
    let raw = SessionReplayData {
        source_start_ms: None,
        replay_version: crate::types::REPLAY_SCHEMA_VERSION.to_string(),
        scenario_name: "MarkerDedup".to_string(),
        session_start_utc_ms: 0,
        duration_ms: 7000,
        base_interval_ms: 10,
        cam_origin_cm: [0, 0, 0],
        cam_keys: vec![(0, [0, 0, 0])],
        target_catalog: vec![ReplayTargetMeta {
            target_uid: 1,
            collider_kind: replay_collider_kind::SPHERE,
            radius_cm: 50.0,
            half_height_cm: 50.0,
            anchor_pos_cm: [500, 0, 0],
        }],
        frames,
        events,
        is_truncated_window: false,
        map_boxes: vec![],
        count_timeline: None,
    };
    let seq = ReplaySequence::build(&raw);
    assert_eq!(seq.events.len(), 700);
    assert_eq!(seq.spatial_overlay.points.len(), 600);

    // 1) 正向视口绘制后，仅抑制本帧实际绘出的 600 条，预算外 100 条保留
    let ctx = egui::Context::default();
    let mut drawn = std::collections::HashSet::new();
    let cam_forward = FpvViewCamera {
        pos: [0.0, 0.0, 0.0],
        pitch_deg: 0.0,
        yaw_deg: 0.0,
        is_free_look: false,
    };
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                drawn = paint_spatial_heatmap_3d(
                    ui.painter(),
                    ui.max_rect(),
                    &seq.spatial_overlay,
                    cam_forward,
                    103.0,
                    SpatialOverlayMode::MissesOnly,
                );
            });
        },
    );
    assert_eq!(drawn.len(), 600);
    let visible = recent_event_marker_indices(&seq, &drawn, 7000.0, 10_000.0);
    assert_eq!(visible.len(), 100);
    assert!(visible.iter().all(|i| !drawn.contains(i)));

    // 2) 玩家前移到 x=600cm 后，x=500cm 的旧热点落到相机背后（paint_spatial_heatmap_3d 返回空集），
    //    第 7 步近期标记必须全部保留，不得误吞。
    let cam_past = FpvViewCamera {
        pos: [600.0, 0.0, 0.0],
        pitch_deg: 0.0,
        yaw_deg: 0.0,
        is_free_look: false,
    };
    let mut drawn_past = std::collections::HashSet::new();
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                drawn_past = paint_spatial_heatmap_3d(
                    ui.painter(),
                    ui.max_rect(),
                    &seq.spatial_overlay,
                    cam_past,
                    103.0,
                    SpatialOverlayMode::MissesOnly,
                );
            });
        },
    );
    assert!(drawn_past.is_empty());
    let visible_past = recent_event_marker_indices(&seq, &drawn_past, 7000.0, 10_000.0);
    assert_eq!(visible_past.len(), 700);
}

/// QA-BUG-020：底部「上一/下一空枪、上/下次击杀」走 `jump_to_event`，未清空
/// `trace2d_selected_kill`；2D 轨迹模式下残留的选中击杀区间循环会把播放头拉回击杀起点，
/// 使跳转按钮失效（其它导航入口均已显式清空）。
#[test]
fn qa_bug_020_jump_to_event_must_clear_trace2d_selected_kill() {
    let mut replay = sample_replay(triple_frames());
    replay.events.push(ReplayCombatEvent {
        t_offset_ms: 5000,
        event_kind: KIND_KILL,
        target_uid: 1,
        plane_du_mm: 0,
        plane_dv_mm: 0,
        pitch_centi_deg: 0,
        yaw_centi_deg: 0,
    });
    let seq = ReplaySequence::build(&replay);
    let mut tab = ReplayTab::new();
    tab.trace2d_selected_kill = Some(7);
    tab.playhead_ms = 1000.0;
    tab.jump_to_event(&seq, KIND_KILL, true, MISS_LEAD_MS, true);
    println!(
        "[QA-BUG-020] playhead={} selected_kill={:?}",
        tab.playhead_ms, tab.trace2d_selected_kill
    );
    assert!(
        tab.trace2d_selected_kill.is_none(),
        "jump_to_event 后 trace2d_selected_kill 仍为 {:?}，2D 模式会继续按选中击杀区间循环并覆盖跳转结果",
        tab.trace2d_selected_kill
    );
}

/// QA-BUG-021：双局并排回放 900×760@1.35x 下，两栏各自约 330pt 宽，
/// 页眉左文本（角色 + Score + Acc + 时间戳）无像素省略，右时钟右对齐压住左文本。
#[test]
fn qa_bug_021_dual_replay_header_texts_must_not_overlap_narrow_large_font() {
    let seq = ReplaySequence::build(&sample_replay(triple_frames()));
    let cmp_seq = ReplaySequence::build(&sample_replay(triple_frames()));
    let mut report = AiCoachSessionReport::default();
    report.session_meta.timestamp_utc = "2026-12-15T12:00:00Z".to_string();
    report.session_meta.integrity_check.official_score = 1234.5;
    report.overall_summary.accuracy_pct = 85.2;
    let path = std::path::Path::new("run_a.json");
    let size = Vec2::new(900.0, 760.0);

    let ctx = egui::Context::default();
    crate::gui::theme::configure_visuals_and_fonts(&ctx);
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            ..Default::default()
        },
        |_ctx| {},
    );
    let applied = crate::gui::settings::apply_ui_font_scale_for_test(&ctx, 1.35);
    assert!((applied - 1.35).abs() < 1e-3);
    let mut tab = ReplayTab::new();
    tab.compare_sync_enabled = true;
    tab.sync_session(seq.duration_ms.max(cmp_seq.duration_ms) as f32, Some(path));
    tab.sync_compare_session(Some(&cmp_seq));
    let mut ctx_state = TabSharedContext {
        selected_shot_id: &mut None,
        requested_replay_shot: &mut None,
        requested_replay_window: &mut None,
        requested_tab: &mut None,
        requested_session_path: &mut None,
        current_session_path: Some(path),
        all_sessions: &[],
        lang: UiLang::Zh,
        is_simple_mode: false,
        insights: None,
        requested_rating_page: &mut false,
        requested_shot_jump: &mut None,
        is_aggregated_view: false,
        aggregated_run_count: 1,
        replay: Some(&seq),
        replay_error: None,
        compare_report: Some(&report),
        compare_replay: Some(&cmp_seq),
    };
    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                tab.ui(ui, &report, &mut ctx_state);
            });
        },
    );
    let mut header_rects: Vec<(String, Rect)> = Vec::new();
    let mut clock_rects: Vec<(String, Rect)> = Vec::new();
    fn walk(
        shape: &egui::Shape,
        headers: &mut Vec<(String, Rect)>,
        clocks: &mut Vec<(String, Rect)>,
    ) {
        match shape {
            egui::Shape::Vec(items) => {
                for item in items {
                    walk(item, headers, clocks);
                }
            }
            egui::Shape::Text(t) => {
                let text = t.galley.text().to_string();
                let rect = Rect::from_min_size(
                    t.pos,
                    t.galley.size(),
                );
                if text.contains("当前对局") || text.contains("对比基准") {
                    headers.push((text, rect));
                } else if text.starts_with("00:") && text.contains('/') {
                    clocks.push((text, rect));
                }
            }
            _ => {}
        }
    }
    for clipped in &out.shapes {
        walk(&clipped.shape, &mut header_rects, &mut clock_rects);
    }
    println!(
        "[QA-BUG-021] headers={:?} clocks={:?}",
        header_rects, clock_rects
    );
    assert!(!header_rects.is_empty() && !clock_rects.is_empty());
    for (h_text, h_rect) in &header_rects {
        for (c_text, c_rect) in &clock_rects {
            if (h_rect.center().y - c_rect.center().y).abs() < 8.0 {
                assert!(
                    !h_rect.intersects(*c_rect),
                    "双栏回放页眉在 900×760@1.35x 重叠：header={h_text:?} {h_rect:?} vs clock={c_text:?} {c_rect:?}"
                );
            }
        }
    }
}

#[test]
fn qa_bug_021_fpv_hud_and_legend_must_fit_narrow_large_font() {
    let mut replay = sample_replay(triple_frames());
    replay.scenario_name = "Very Long Scenario Name With Many Characters For Narrow Dual Replay Pane".to_string();
    let seq = ReplaySequence::build(&replay);
    let frame = seq.sample_at(0.0).expect("应能采样首帧");

    let ctx = egui::Context::default();
    crate::gui::theme::configure_visuals_and_fonts(&ctx);
    let size = Vec2::new(320.0, 260.0);
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            ..Default::default()
        },
        |_| {},
    );
    let applied = crate::gui::settings::apply_ui_font_scale_for_test(&ctx, 1.35);
    assert!((applied - 1.35).abs() < 1e-3);

    let hud_rect = Rect::from_min_size(Pos2::ZERO, size);
    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(hud_rect),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                paint_fpv_hud_and_legend(
                    ui.painter(),
                    hud_rect,
                    FpvFramePaint {
                        content: ReplayFramePaint {
                            seq: &seq,
                            frame: &frame,
                            trail_ms: 250.0,
                            vis_cfg: FpvVisualConfig {
                                show_room_scene: true,
                                wall_rgb: [40, 44, 52],
                                floor_rgb: [30, 34, 40],
                                sky_rgb: [18, 20, 26],
                                target_override_rgb: None,
                                trail_mode: TrailGradientMode::VelocityGradient,
                                show_next_kill_line: true,
                                spatial_overlay_mode: SpatialOverlayMode::Off,
                                fpv_look_yaw_off: 0.0,
                                fpv_look_pitch_off: 0.0,
                            },
                            lang: UiLang::Zh,
                        },
                        hfov: 103.0,
                        now_secs: 0.0,
                    },
                );
            });
        },
    );
    let mut texts: Vec<(String, Rect)> = Vec::new();
    fn collect(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
        match shape {
            egui::Shape::Vec(v) => {
                for s in v {
                    collect(s, out);
                }
            }
            egui::Shape::Text(t) => {
                out.push((t.galley.text().to_string(), Rect::from_min_size(t.pos, t.galley.size())));
            }
            _ => {}
        }
    }
    for clipped in &out.shapes {
        collect(&clipped.shape, &mut texts);
    }
    assert!(texts.len() >= 4, "应绘制 HUD 与图例文本: {texts:?}");
    for (txt, r) in &texts {
        assert!(
            r.right() <= hud_rect.right() + 0.5 && r.left() >= hud_rect.left() - 0.5,
            "FPV HUD/图例越界: {txt:?} {r:?} vs {hud_rect:?}"
        );
    }
    for i in 0..texts.len() {
        for j in (i + 1)..texts.len() {
            if (texts[i].1.center().y - texts[j].1.center().y).abs() < 8.0 {
                assert!(
                    !texts[i].1.intersects(texts[j].1),
                    "FPV HUD 同行文本重叠: {:?} vs {:?}",
                    texts[i],
                    texts[j]
                );
            }
        }
    }
}


#[test]
fn background_replay_pauses_at_existing_playhead() {
    let ctx = egui::Context::default();
    let mut tab = ReplayTab::new();
    tab.playhead_ms = 50.;
    tab.start_playing();
    for i in 0..4 {
        let mut input = egui::RawInput {
            time: Some(f64::from(i)),
            ..Default::default()
        };
        let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
        viewport.focused = Some(false);
        viewport.minimized = Some(i == 2);
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| tab.advance(ui, 1000., None));
        });
        assert_eq!(tab.playhead_ms, 50.);
        assert!(!tab.playing);
        if i >= 2 {
            assert!(output.viewport_output[&egui::ViewportId::ROOT].repaint_delay >= std::time::Duration::from_millis(100));
        }
    }
    // Refocusing is deliberately not an automatic resume.
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| tab.advance(ui, 1000., None));
    });
    assert_eq!(tab.playhead_ms, 50.);
}
