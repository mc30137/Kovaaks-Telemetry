//! Local practice instructions. Only confidence::estimate can award a result.
#[cfg(test)]
mod tests;
use super::{
    confidence::{self, Pass, SensEstimateStatus as Status, SensRecommendation},
    experiment::Experiment,
    loss::eligible,
    *,
};

#[derive(Debug, Default)]
pub(super) struct Progress {
    complete: usize,
    balanced: usize,
    held_out: bool,
    next: Option<(usize, usize)>, // zero-based plan step, then 0 for warm-up or 1/2 for scoring
}

// Honor a partial pass and prefer cyclic rotations. For a different order, try at
// most 5! permutations to keep each column distinct. Never repeat across a boundary.
fn extend_order(
    order: &mut Vec<usize>,
    prior: &[Pass],
    last: Option<usize>,
    avoid: Option<&[usize]>,
) -> bool {
    if order.len() == 5 {
        return Some(order.as_slice()) != avoid;
    }
    let pos = order.len();
    for offset in 0..5 {
        let step = (prior.len() + pos + offset) % 5;
        if (pos == 0 && last == Some(step))
            || order.contains(&step)
            || prior.iter().any(|(p, _)| p[pos] == step)
        {
            continue;
        }
        order.push(step);
        if extend_order(order, prior, last, avoid) {
            return true;
        }
        order.pop();
    }
    false
}

impl Progress {
    // Compute once per experiment, never walk the history on a repaint.
    pub(super) fn new(exp: &Experiment, profile: TargetGameProfile) -> Self {
        if !exp.timed || exp.planned.len() != 5 {
            return Self::default();
        }
        let ids: Vec<Vec<_>> = exp
            .scored
            .iter()
            .map(|s| {
                s.iter()
                    .copied()
                    .filter(|&i| eligible(&exp.runs[i], profile))
                    .collect()
            })
            .collect();
        // A missing plan slot cannot match any real bucket. Keep the ladder's
        // display order here; balance and equality are invariant under relabeling.
        let steps: Vec<_> = exp
            .planned
            .iter()
            .map(|s| s.unwrap_or(usize::MAX))
            .collect();
        let (passes, mut prefix) = confidence::passes(exp, &ids, &steps);
        let last = exp.visits.last().and_then(|(bucket, visit)| {
            let step = steps.iter().position(|s| s == bucket)?;
            let scored = visit
                .iter()
                .filter(|i| ids[*bucket].binary_search(i).is_ok())
                .count();
            Some((step, scored))
        });
        let mut progress = Self {
            complete: passes.len(),
            ..Default::default()
        };
        let cycle = passes.windows(5).rposition(confidence::balanced_cycle);
        if cycle.is_some() {
            progress.balanced = 5;
            progress.held_out = confidence::balanced_training(&passes).is_some();
        }
        if let Some((step, n)) = last.filter(|(_, n)| *n < 2) {
            progress.next = Some((step, n + 1));
            // This incomplete visit will become part of the prefix once scored.
            prefix.push(step);
        }
        let position = prefix.len();
        let avoid = cycle.map(|i| passes[i + 4].0.as_slice());
        let limit = if cycle.is_some() {
            0
        } else {
            passes.len().min(4)
        };
        for n in (0..=limit).rev() {
            let prior = &passes[passes.len() - n..];
            if prior.iter().enumerate().any(|(i, (p, _))| {
                p.iter().enumerate().any(|(j, s)| {
                    prefix.get(j) == Some(s) || prior[..i].iter().any(|(q, _)| q[j] == *s)
                })
            }) {
                continue;
            }
            if extend_order(&mut prefix, prior, last.map(|l| l.0), avoid) {
                progress.balanced = progress.balanced.max(n);
                if progress.next.is_none() {
                    progress.next = Some((prefix[position], 0));
                }
                break;
            }
        }
        progress
    }
}

#[derive(Debug)]
pub(super) struct Guide {
    title: &'static str,
    instruction: &'static str,
    counts: [usize; 5],
    progress: [String; 4],
    next: Option<NextRun>,
}

#[derive(Debug)]
struct NextRun {
    step: String,
    phase: String,
    setting: String,
}

pub(super) fn build(
    lang: UiLang,
    model: &SensRecommendation,
    p: &Progress,
    active: bool,
    ladder: &[GuidedSensStep],
    scale: SensScale,
) -> Guide {
    let status = model.evidence.status;
    let counts = std::array::from_fn(|i| {
        if active {
            model.progress.get(i).map_or(0, |v| v.1)
        } else {
            0
        }
    });
    // A hybrid visit can contain eligible click-only runs and still lack
    // tracking (or vice versa). Keep physical order separate from paired evidence.
    let missing_pair = p.complete > 0 && counts.iter().any(|&n| n < 2);
    let ready = counts.iter().filter(|&&n| n >= 2).count().min(3);
    let title = match status {
        Status::Confirmed => tr(lang, "本轮已确认", "Round confirmed"),
        Status::Candidate => tr(lang, "候选档仅供复测", "Candidate for retest only"),
        Status::Explore => tr(lang, "练枪引导", "Practice guide"),
    };
    let next = if active
        && model.allow_practice
        && status != Status::Confirmed
        && !missing_pair
        && !p.held_out
    {
        p.next
    } else {
        None
    };
    let instruction = if status == Status::Confirmed || !model.allow_practice {
        tr(lang, model.reason.0, model.reason.1)
    } else if !active {
        tr(lang,"历史仅供探索。选定同一场景，点击「开始本轮实验」后再热身。","History is exploratory. Choose one scenario and select Start New Round before warming up.")
    } else if missing_pair {
        tr(lang,"顺序已记录，但缺少配对证据。均衡目标需要每档都有定位和跟枪数据。","Order recorded, but paired evidence is missing. Balanced needs clicking and tracking at every step.")
    } else if p.held_out {
        tr(lang, model.reason.0, model.reason.1)
    } else if next.is_none() {
        tr(
            lang,
            "本轮缺少可核验的顺序或设置。检查开局时间、DPI、比例与 FOV。",
            "Check start times, DPI, scale and FOV. This round cannot establish the visit order.",
        )
    } else if p.balanced == 5 {
        tr(
            lang,
            "五组已平衡，还缺独立换序确认组。",
            "Five balanced passes. A separate, reordered confirmation pass is missing.",
        )
    } else if p.complete == 0 {
        tr(
            lang,
            "还缺同组配对。每档先热身 1 局，再连续计分 2 局。",
            "No paired pass yet. At each step, warm up once and score twice in a row.",
        )
    } else {
        tr(lang,"配对还未覆盖全部顺位。下一组轮换起点，换档先热身。","Some order positions are missing. Rotate the starting step and warm up after each change.")
    };
    let next = next.and_then(|(step, n)| {
        let target = ladder.get(step)?;
        let game = target.target_game_sens.map_or_else(
            || {
                tr(
                    lang,
                    "换算超出范围，请检查设置",
                    "Out of range. Check settings.",
                )
                .to_owned()
            },
            |v| {
                format!(
                    "{} {}",
                    scale.display_name(),
                    format_sens_for_scale(scale, v)
                )
            },
        );
        let phase = if n == 0 {
            tr(lang, "热身局不计分", "Warm-up · unscored").to_owned()
        } else if lang == UiLang::Zh {
            format!("正式计分第 {n} 局")
        } else {
            format!("Scored run {n} of 2")
        };
        Some(NextRun {
            step: format!(
                "{}  ·  {}",
                tr(lang, "下一把建议测试", "Next practice run"),
                tr(lang, target.label_zh, target.label_en)
            ),
            phase,
            setting: format!("{:.2} cm/360°  ·  {game}", target.target_cm_per_360),
        })
    });
    let progress = [
        format!("{} {ready}/3", tr(lang, "探索档位", "Exploration")),
        format!("{} {}/6", tr(lang, "完整组", "Full passes"), p.complete),
        format!("{} {}/5", tr(lang, "平衡顺位", "Balanced"), p.balanced),
        format!(
            "{} {}/1",
            tr(lang, "换序确认组", "Holdout"),
            usize::from(p.held_out)
        ),
    ];
    Guide {
        title,
        instruction,
        counts,
        progress,
        next,
    }
}

pub(super) fn render(ui: &mut Ui, lang: UiLang, guide: &Guide) {
    crate::gui::widgets::show_card_compact(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new(guide.title)
                .size(14.)
                .bold()
                .color(palette::TEXT_PRIMARY),
        );
        ui.horizontal_wrapped(|ui| {
            for text in &guide.progress {
                ui.add(
                    Label::new(RichText::new(text).size(12.).color(palette::TEXT_SECONDARY))
                        .extend(),
                );
            }
        });
        if let Some(next) = &guide.next {
            ui.add_space(4.);
            crate::gui::widgets::show_inset(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(&next.step)
                            .bold()
                            .size(13.)
                            .color(palette::ACC_CYAN),
                    );
                    ui.add(
                        Label::new(
                            RichText::new(&next.phase)
                                .bold()
                                .size(13.)
                                .color(palette::ACC_CYAN),
                        )
                        .extend(),
                    );
                });
                ui.label(
                    RichText::new(&next.setting)
                        .size(15.)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
            });
        }
        ui.add_space(4.);
        ui.label(guide.instruction);
        ui.horizontal_wrapped(|ui| {
            ui.label(tr(lang, "本轮有效计分", "Scored this round"));
            for (i, n) in guide.counts.iter().enumerate() {
                ui.label(
                    RichText::new(format!("{}  {n}", ["①", "②", "③", "④", "⑤"][i]))
                        .color(palette::TEXT_PRIMARY),
                );
            }
        });
        ui.label(RichText::new(tr(lang,
            "候选探索只需测 3 档。强确认可选，共 5 组平衡顺位加 1 组换序。每组 5 档 × 3 局，共 90 局（含热身）。",
            "Explore with 3 steps. Optional confirmation takes 5 balanced passes plus 1 reordered pass. At 5 steps × 3 runs per pass, that’s 90 runs including warm-ups."
        )).size(11.5).color(palette::TEXT_SECONDARY));
    });
}
