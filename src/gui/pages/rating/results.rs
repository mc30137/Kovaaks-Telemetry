//! 评分结果的只读视图：结论、综合评分、六维分项与动作自查。
use super::*;

pub(super) struct RatingResults<'a> {
    pub(super) view: &'a RatingViewModel,
    pub(super) single: bool,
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
    let RatingResults {
        ins,
        hero,
        review,
        view,
        single,
    } = results;
    let covered = view.axes.iter().filter(|a| a.qualifies()).count();
    let badge = match view.overall_score {
        Some(score) => format!("{score:.0}/100"),
        None => format!(
            "{} {covered}/6 · {}",
            tr(lang, "已覆盖", "Covered"),
            tr(lang, "总分暂不评估", "Overall withheld")
        ),
    };
    render_section_card_with_badge(
        ui,
        if single {
            tr(
                lang,
                "本局核心结论与下局唯一重点",
                "Core Verdict & Next Run Focus",
            )
        } else {
            tr(lang, "个人历史对比", "Personal baseline comparison")
        },
        &badge,
        ability_color(view.overall_score),
        |ui| {
            if single {
                render_takeaways_body(ui, ins, lang, actions, review);
            } else {
                ui.label(tr(lang, "50 分代表个人历史基准。六类均达到初步专项后才显示总分。",
                "50 is your personal baseline. All six abilities need preliminary estimates for an overall score."));
                if view.axes.iter().any(|a| a.speed_guard) {
                    ui.colored_label(palette::AMBER, tr(lang,
                    "部分对局准确率提高，但输出速度显著下降，暂不认定综合进步。",
                    "Some runs improved accuracy at much lower throughput. No overall gain credited for those runs."));
                }
            }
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
            Some((ins.mode_label.as_str(), rating_text_color(palette::accent()))),
            RATING_PAIR_BODY_HEIGHT,
            |ui| {
                ui.horizontal_wrapped(|ui| {
                    draw_score_ring(ui, view.overall_score, &format!("V{}", view.model_version));
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(tr(lang, "个人专项能力评分", "Personal ability rating"))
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
                                crate::gui::widgets::render_wrapped_mini_pill(ui, text, rating_text_color(*col));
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
                view.axes.iter().filter(|a| a.score.is_some()).count()
            ),
            None,
            None,
            RATING_PAIR_BODY_HEIGHT,
            |ui| {
                draw_radar_canvas(ui, view, lang);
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

    if !single {
        render_section_card(
            ui,
            tr(lang, "专项证据与置信区间", "Ability evidence and intervals"),
            |ui| {
                let cols = if ui.available_width() >= 820. { 3 } else { 2 };
                for chunk in view.axes.chunks(cols) {
                    ui.columns(cols, |columns| {
                    for (ui, a) in columns.iter_mut().zip(chunk) {
                        let status = match a.status {
                            EstimateStatus::NoData => tr(lang, "缺少有效证据", "No valid evidence"),
                            EstimateStatus::Observation => tr(lang, "历史基准或样本不足", "Need baseline or more runs"),
                            EstimateStatus::Scene => tr(lang, "仅限本场景", "Single scenario"),
                            EstimateStatus::Preliminary => tr(lang, "初步专项 · 低置信", "Preliminary · low confidence"),
                            EstimateStatus::Stable => tr(lang, "稳定专项", "Stable"),
                            EstimateStatus::Unstable => tr(lang, "波动较大，暂不评分", "Too variable to rate"),
                        };
                        let score = a.score.map_or_else(|| "—".to_owned(), |s|format!("{s:.0}"));
                        ui.colored_label(ability_color(a.score), format!("{}  {score}", axis_name(a.axis, lang)));
                        ui.label(status);
                        if a.calibration.is_some() {
                            ui.small(match lang {
                                UiLang::Zh => format!("{} 局 · {} 场景 · {:.1} 有效天 · 覆盖 {:.0}%", a.distinct_runs, a.distinct_scenarios, a.effective_days, 100.*a.coverage),
                                UiLang::En => format!("{} runs · {} maps · {:.1} effective days · {:.0}% coverage", a.distinct_runs, a.distinct_scenarios, a.effective_days, 100.*a.coverage),
                            });
                        }
                        if let Some((lo,hi)) = a.ci95 {
                            ui.small(format!("95% CI  {lo:.1} – {hi:.1}"));
                        }
                        if let Some((lo,hi)) = a.calibration {
                            ui.small(format!("{} {} – {}", tr(lang, "各场景基准日期", "Baseline dates"), format_day_key(lo), format_day_key(hi)));
                        }
                    }
                });
                    ui.add_space(8.);
                }
            },
        );
    } else {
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
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                render_mini_pill(
                                                    ui,
                                                    &format!("{} {}", dim.score, dim.grade),
                                                    col,
                                                );
                                            },
                                        );
                                    });
                                    ui.add_space(4.0);
                                    let pw = ui.available_width().max(80.0);
                                    let (pr, pp) =
                                        ui.allocate_painter(Vec2::new(pw, 6.0), Sense::hover());
                                    pp.rect_filled(
                                        pr.rect,
                                        Rounding::same(3.0),
                                        palette::BG_CANVAS,
                                    );
                                    let fw =
                                        (pr.rect.width() * (dim.score as f32 / 100.0)).max(4.0);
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
    }
    // 区块 3：手部紧张度 0–100 + 可折叠全程 10 段走势热力条
    draw_hand_tension_card(ui, &ins.tension, lang, show_tension_segments);
    ui.add_space(12.0);

    if single {
        render_sensitivity_comfort_card(ui, ins, lang, actions);
    }
    ui.add_space(12.0);

    draw_aim_basics_card(ui, lang, show_aim_guide);
}
