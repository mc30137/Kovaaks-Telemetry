//! 评分结果的只读视图：结论、综合评分、六维分项与动作自查。
use super::*;

pub(super) struct RatingResults<'a> {
    pub(super) ins: &'a LocalSessionInsights,
    pub(super) hero: &'a RatingHeroSummary,
    pub(super) review: Option<(
        &'a crate::gui::replay_math::ReplaySequence,
        &'a AiCoachSessionReport,
    )>,
}

pub(super) fn render_results(
    ui: &mut egui::Ui,
    lang: UiLang,
    results: RatingResults<'_>,
    actions: &mut PageNavActions,
    show_tension_segments: &mut bool,
    show_aim_guide: &mut bool,
) {
    let RatingResults { ins, hero, review } = results;
    // 区块 1（首屏第一顺位置顶）：教练核心结论、头号短板与下局目标（含一键 0.25× 慢放）
    render_section_card_with_badge(
        ui,
        tr(
            lang,
            "本局核心结论与下局唯一重点",
            "Core Verdict & Next Run Focus",
        ),
        &format!(
            "{} {} · {}/100",
            tr(lang, "总评", "Grade"),
            ins.overall_grade,
            ins.overall_score
        ),
        score_accent(ins.overall_score),
        |ui| {
            render_takeaways_body(ui, ins, lang, actions, review);
        },
    );
    ui.add_space(12.0);

    // 区块 2：综合评分圆环 + 六维雷达图（双栏共用同一最小正文高度，底边严格齐平）
    const RATING_PAIR_BODY_HEIGHT: f32 = 246.0;
    let hero_title = truncate_str(&hero.title, 20);
    let draw_hero = |ui: &mut egui::Ui| {
        render_rating_pair_card(
            ui,
            &hero_title,
            Some(hero.title.as_str()),
            Some((ins.mode_label.as_str(), palette::accent())),
            RATING_PAIR_BODY_HEIGHT,
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    draw_score_ring(ui, ins.overall_score, ins.overall_grade);
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "应用内综合能力评分",
                                "Overall In-App Ability Score",
                            ))
                            .size(16.0)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                        );
                        ui.label(
                            RichText::new(&hero.desc)
                                .size(11.5)
                                .color(palette::TEXT_SECONDARY),
                        );
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            for (text, col) in &hero.pills {
                                render_mini_pill(ui, text, *col);
                            }
                        });
                    });
                });
            },
        );
    };

    let draw_radar = |ui: &mut egui::Ui| {
        render_rating_pair_card(
            ui,
            &format!(
                "{} · {}/6",
                tr(lang, "能力雷达图 · 有效分项", "Radar · Measured Axes"),
                ins.dimensions.len()
            ),
            None,
            None,
            RATING_PAIR_BODY_HEIGHT,
            |ui| {
                draw_radar_canvas(ui, ins, lang);
            },
        );
    };

    if ui.available_width() >= 840.0 {
        ui.columns(2, |cols| {
            draw_hero(&mut cols[0]);
            draw_radar(&mut cols[1]);
        });
    } else {
        draw_hero(ui);
        ui.add_space(10.0);
        draw_radar(ui);
    }
    ui.add_space(12.0);

    // 区块 3：六维分项能力得分卡（宽屏 3×2，窄屏 2×3）
    render_section_card(
        ui,
        tr(lang, "分项指标详评", "Measured Dimensions"),
        |ui| {
            let n_cols = if ui.available_width() >= 820.0 { 3 } else { 2 };
            for chunk in ins.dimensions.chunks(n_cols) {
                ui.columns(chunk.len(), |cols| {
                    for (idx, dim) in chunk.iter().enumerate() {
                        let col = score_accent(dim.score);
                        egui::Frame::none()
                            .fill(palette::BG_CARD_ALT)
                            .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
                            .rounding(crate::gui::widgets::INSET_ROUNDING)
                            .inner_margin(Margin::symmetric(12.0, 10.0))
                            .show(&mut cols[idx], |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(dim.name)
                                            .size(13.0)
                                            .bold()
                                            .color(palette::TEXT_PRIMARY),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        render_mini_pill(
                                            ui,
                                            &format!("{} {}", dim.score, dim.grade),
                                            col,
                                        );
                                    });
                                });
                                ui.add_space(4.0);
                                let pw = ui.available_width().max(80.0);
                                let (pr, pp) =
                                    ui.allocate_painter(Vec2::new(pw, 6.0), Sense::hover());
                                pp.rect_filled(pr.rect, Rounding::same(3.0), palette::BG_CANVAS);
                                let fw = (pr.rect.width() * (dim.score as f32 / 100.0)).max(4.0);
                                pp.rect_filled(
                                    Rect::from_min_size(pr.rect.min, Vec2::new(fw, 6.0)),
                                    Rounding::same(3.0),
                                    col,
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(&dim.metric_value)
                                        .size(12.0)
                                        .bold()
                                        .color(palette::accent()),
                                );
                                ui.label(
                                    RichText::new(&dim.summary)
                                        .size(11.0)
                                        .color(palette::TEXT_SECONDARY),
                                );
                            });
                    }
                });
                ui.add_space(8.0);
            }
        },
    );
    ui.add_space(12.0);

    // 区块 3：手部紧张度 0–100 + 可折叠全程 10 段走势热力条
    draw_hand_tension_card(ui, &ins.tension, lang, show_tension_segments);
    ui.add_space(12.0);

    render_sensitivity_comfort_card(ui, ins, lang, actions);
    ui.add_space(12.0);

    draw_aim_basics_card(ui, lang, show_aim_guide);
}
