use super::super::tests::guided_evidence;
use super::*;
use std::sync::atomic::AtomicBool;
use TargetGameProfile::TacticalFlick;

fn fixture(
    runs: &[CachedSensRun],
    plan: &[f64],
    active: bool,
    lang: UiLang,
) -> (Guide, Progress, SensRecommendation) {
    let exp = Experiment::new(&runs.iter().collect::<Vec<_>>(), active.then_some(plan));
    let model = confidence::estimate(
        &exp,
        TacticalFlick,
        40.,
        SensRecommendation::pending(&exp, plan, TacticalFlick),
        &AtomicBool::new(false),
    );
    let p = Progress::new(&exp, TacticalFlick);
    let ladder = generate_guided_ladder_with_fov(40., SensScale::Valorant, 800., 103.);
    let g = build(lang, &model, &p, active, &ladder, SensScale::Valorant);
    (g, p, model)
}

#[test]
fn history_never_credits_a_round_or_issues_a_run() {
    let (runs, plan) = guided_evidence(1, true, true, 0.);
    let (g, p, _) = fixture(&runs, &plan, false, UiLang::Zh);
    assert_eq!(p.complete, 0);
    assert_eq!(g.counts, [0; 5]);
    assert!(g.next.is_none() && g.instruction.contains("开始本轮实验"));
}

#[test]
fn all_ninety_prefixes_follow_the_rotations_and_visit_warmups() {
    let (runs, plan) = guided_evidence(6, true, true, 0.001);
    for i in 0..90 {
        let (g, p, m) = fixture(&runs[..i], &plan, true, UiLang::Zh);
        let step = (i / 15 + i % 15 / 3) % 5;
        assert_eq!(p.next, Some((step, i % 3)), "prefix {i}");
        assert_eq!(p.complete, i / 15);
        assert_eq!(p.balanced, i / 15);
        assert!(!p.held_out);
        let NextRun { phase, setting, .. } = g.next.unwrap_or_else(|| panic!("prefix {i}: {m:?}"));
        assert!(phase.contains(["热身局不计分", "正式计分第 1 局", "正式计分第 2 局"][i % 3]));
        assert!(setting.contains(&format!("{:.2} cm/360°", plan[step])));
        assert_eq!(
            g.counts.iter().sum::<usize>(),
            i / 3 * 2 + usize::from(i % 3 == 2)
        );
        if i == 3 {
            assert!(g.instruction.contains("配对"));
        }
        if i == 9 {
            assert_eq!(m.evidence.status, Status::Candidate);
            assert!(g.title.contains("候选") && g.progress[0].contains("3/3"));
        }
        if i == 75 {
            assert!(g.instruction.contains("独立换序确认组"));
        }
    }
    let (g, p, m) = fixture(&runs, &plan, true, UiLang::En);
    assert_eq!(m.evidence.status, Status::Confirmed);
    assert!(p.held_out && g.next.is_none());
    assert_eq!(g.counts, [12; 5]);
    assert_eq!(g.instruction, m.reason.1);
}

#[test]
fn hybrid_click_only_pass_does_not_offer_more_of_the_same() {
    let (runs, plan) = guided_evidence(1, true, true, 0.);
    let exp = Experiment::new(&runs.iter().collect::<Vec<_>>(), Some(&plan));
    let profile = TargetGameProfile::HybridArena;
    let model = confidence::estimate(
        &exp,
        profile,
        40.,
        SensRecommendation::pending(&exp, &plan, profile),
        &AtomicBool::new(false),
    );
    let p = Progress::new(&exp, profile);
    let ladder = generate_guided_ladder(40., SensScale::Valorant, 800.);
    let g = build(UiLang::Zh, &model, &p, true, &ladder, SensScale::Valorant);
    assert_eq!(g.counts, [0; 5]);
    assert!(g.next.is_none() && g.instruction.contains("配对证据"));
}

#[test]
fn fixed_order_and_off_plan_interruptions_do_not_fabricate_balance() {
    let (mut runs, plan) = guided_evidence(6, false, true, 0.);
    let (g, p, m) = fixture(&runs, &plan, true, UiLang::En);
    assert_eq!(m.evidence.status, Status::Candidate);
    assert_eq!((p.complete, p.balanced, p.held_out), (6, 1, false));
    assert!(g.instruction.contains("missing"));
    for r in &mut runs[3..6] {
        r.cm_per_360 = Some(70.);
        r.calibration.as_mut().unwrap().cm_per_360 = 70.;
    }
    let (g, p, _) = fixture(&runs[..15], &plan, true, UiLang::En);
    assert_eq!(g.counts, [2, 0, 2, 2, 2]);
    assert_eq!(p.complete, 0);
    assert!(!p.held_out);
}

#[test]
fn abstentions_and_pending_checks_never_override_the_verdict() {
    let (mut runs, plan) = guided_evidence(6, true, true, 0.);
    for r in &mut runs[75..] {
        r.overshoot_pct = 20.;
        r.undershoot_pct = 20.;
        r.click_drift_norm = 0.1;
        r.micro_corr_ms = 80.;
        r.tremor_8_25hz_ratio = 0.1;
    }
    let (g, p, m) = fixture(&runs, &plan, true, UiLang::En);
    assert_eq!(m.evidence.status, Status::Candidate);
    assert!(p.held_out && g.next.is_none());
    assert_eq!(g.instruction, m.reason.1);
    runs[0].accel_suspected = true;
    let (g, _, m) = fixture(&runs[..3], &plan, true, UiLang::Zh);
    assert!(g.next.is_none() && g.instruction.contains("校准"));
    assert_eq!(g.instruction, m.reason.0);
    let exp = Experiment::new(&[], Some(&plan));
    let pending = SensRecommendation::pending(&exp, &plan, TacticalFlick);
    let ladder = generate_guided_ladder(40., SensScale::Valorant, 800.);
    let g = build(UiLang::Zh, &pending, &p, true, &ladder, SensScale::Valorant);
    assert!(g.next.is_none() && g.instruction.contains("核验"));
}

#[test]
fn guide_conversion_uses_the_current_dpi_and_fov_on_the_frozen_plan() {
    let (runs, plan) = guided_evidence(1, true, true, 0.);
    let (_, p, m) = fixture(&runs[..3], &plan, true, UiLang::Zh);
    for (dpi, fov) in [(800., 90.), (1600., 103.)] {
        let scale = SensScale::Pubg;
        let ladder = generate_guided_ladder_with_fov(40., scale, dpi, fov);
        let g = build(UiLang::En, &m, &p, true, &ladder, scale);
        let expected = from_cm_per_360_with_fov(scale, plan[1], dpi, fov).unwrap();
        assert!(g
            .next
            .unwrap()
            .setting
            .ends_with(&format_sens_for_scale(scale, expected)));
    }
}

#[test]
#[ignore = "explicit local PNG review"]
fn w3_senslab_guide_screenshots() {
    let dir = Path::new("target/qa_w3_senslab");
    fs::create_dir_all(dir).unwrap();
    let (runs, plan) = guided_evidence(6, true, true, 0.001);
    for (name, lang, n, zoom, width) in [
        ("zh_start", UiLang::Zh, 0, 1., 830.),
        ("zh_score_135", UiLang::Zh, 5, 1.35, 470.),
        ("en_candidate_135", UiLang::En, 9, 1.35, 470.),
        ("zh_holdout", UiLang::Zh, 75, 1., 830.),
        ("en_confirmed", UiLang::En, 90, 1., 830.),
    ] {
        let (g, _, m) = fixture(&runs[..n], &plan, true, lang);
        let ctx = egui::Context::default();

        crate::gui::theme::configure_visuals_and_fonts(&ctx);
        let size = vec2(width / zoom, 900.);
        let _ = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size * zoom)),
                ..Default::default()
            },
            |_| {},
        );
        assert_eq!(
            crate::gui::settings::apply_ui_font_scale_for_test(&ctx, zoom),
            zoom
        );
        let mut height = 0.;
        let mut frame = || {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ctx| {
                    CentralPanel::default().show(ctx, |ui| {
                        if zoom == 1. {
                            cards::render_verdict_banner(
                                ui,
                                lang,
                                &m,
                                SensScale::Valorant,
                                800.,
                                103.,
                                40.,
                            );
                            ui.add_space(12.);
                        }
                        render(ui, lang, &g);
                        assert!(
                            ui.min_rect().right() <= size.x + 1.,
                            "{name}: {:?} {:?}",
                            ui.min_rect(),
                            size
                        );
                        height = ui.cursor().top() + 12.;
                    });
                },
            )
        };
        let _ = frame();
        let out = frame();
        assert!(height < size.y);
        crate::gui::screenshot::render_to_png(
            &ctx,
            out,
            vec2(size.x, height),
            zoom,
            palette::BG_ROOT,
            &dir.join(format!("{name}.png")),
        )
        .unwrap();
    }
}
