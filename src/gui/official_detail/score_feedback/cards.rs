//! Presentation of qualified highlights: reserve at most three cards and keep both
//! sources visible when the winning sector explains a record on the same stint.
use super::{
    egui, event_text, palette, record_note, type_scale, Highlight,
    HighlightKind, Review, RichTextExt, UiLang,
};
use crate::gui::{
    score_sectors::{same_stint, WinningSector},
    widgets::paint_left_accent_bar,
};

type Range = (usize, usize);

pub(super) fn drawable_range(h: &Highlight, at: u64) -> Option<Range> {
    (h.at == at && h.start < h.end && !matches!(h.kind, HighlightKind::Progress(_)))
        .then_some((h.start, h.end))
}

enum Card<'a> {
    Highlight(&'a Highlight, Option<WinningSector>),
    Winning(WinningSector),
}

fn visible_cards(r: &Review, at: u64) -> Vec<Card<'_>> {
    let record = r
        .record_stint
        .as_ref()
        .filter(|h| h.kind == HighlightKind::AllTime && drawable_range(h, at).is_some());
    let candidates = record.into_iter().chain(r.highlights.iter().filter(|h| {
        h.kind != HighlightKind::AllTime
            && (h.kind != HighlightKind::Overall || r.overall_pb.is_none())
    }));
    let mut cards = Vec::with_capacity(3);
    for h in candidates {
        // The record is restored from outside the already deduplicated rankings.
        if drawable_range(h, at).is_some_and(|range| cards.iter().any(|c| {
            matches!(c, Card::Highlight(old, _) if drawable_range(old, at).is_some_and(|other| same_stint(other, range)))
        })) {
            continue;
        }
        cards.push(Card::Highlight(h, None));
        if cards.len() == 3 {
            break;
        }
    }
    if let Some(w) = r.winning_sector {
        if let Some(Card::Highlight(_, extra)) = cards.iter_mut().find(|c| {
            matches!(c, Card::Highlight(h, _) if drawable_range(h, at).is_some_and(|range| same_stint(range, (w.start, w.end))))
        }) {
            *extra = Some(w);
        } else {
            // Retain a distinct winning sector, without reserving a second slot for a merged one.
            cards.truncate(2);
            cards.push(Card::Winning(w));
        }
    }
    cards
}

fn winning_text(lang: UiLang, w: WinningSector) -> String {
    match lang {
        UiLang::Zh => format!("制胜赛段 · 相对原 PB  {}–{} 秒\n本局 {:.2} · 原 PB {:.2} · 净胜 {:+.2} 分，占总优势 {:+.2} 分的 {:.1}%",
            w.start,w.end,w.current_pts,w.prior_pb_pts,w.advantage,w.total_pb_margin,w.share*100.),
        UiLang::En => format!("Winning sector · vs previous PB  {}–{}s\nNow {:.2} · previous PB {:.2} · {:+.2} pts, {:.1}% of the total gain ({:+.2} pts)",
            w.start,w.end,w.current_pts,w.prior_pb_pts,w.advantage,w.share*100.,w.total_pb_margin),
    }
}

pub(super) fn render(ui: &mut egui::Ui, lang: UiLang, r: &Review, at: u64) {
    let cards = visible_cards(r, at);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 4.;
        for card in &cards {
            let (text, color, note, record, extra) = match card {
                Card::Highlight(h, extra) => {
                    let Some(text) = event_text(lang, r, h) else {
                        continue;
                    };
                    let color = match h.kind {
                        HighlightKind::AllTime | HighlightKind::Fixed(_) => palette::RECORD_PURPLE,
                        HighlightKind::Exceptional | HighlightKind::Bottleneck => {
                            palette::PACE_YELLOW
                        }
                        _ => palette::PACE_GREEN,
                    };
                    (
                        text,
                        color,
                        h.source
                            .as_ref()
                            .and_then(|s| record_note(lang, s, h.at, h.score)),
                        h.kind == HighlightKind::AllTime || extra.is_some(),
                        *extra,
                    )
                }
                Card::Winning(w) => (
                    winning_text(lang, *w),
                    palette::RECORD_PURPLE,
                    None,
                    true,
                    None,
                ),
            };
            event_card(ui, &text, color, record, |ui| {
                if let Some(note) = note.as_deref() {
                    ui.weak(note);
                }
                if let Some(w) = extra {
                    ui.weak(winning_text(lang, w));
                }
            });
        }
    });
}

fn event_card(
    ui: &mut egui::Ui,
    text: &str,
    color: egui::Color32,
    record: bool,
    slot: impl FnOnce(&mut egui::Ui),
) {
    let frame = if record {
        egui::Frame::none()
            .fill(palette::tint(palette::RECORD_PURPLE, 22))
            .stroke(egui::Stroke::new(
                1.,
                palette::tint(palette::RECORD_PURPLE, 92),
            ))
            .inner_margin(egui::Margin::symmetric(12., 8.))
    } else {
        egui::Frame::none()
            .fill(palette::BG_CARD_ALT)
            .inner_margin(egui::Margin {
                left: 16.,
                right: 10.,
                top: 3.,
                bottom: 3.,
            })
    };
    let rect = frame
        .rounding(6.)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let (title, body) = text.split_once('\n').unwrap_or((text, ""));
            let size = if record {
                type_scale::SECTION_TITLE
            } else {
                type_scale::BODY
            };
            ui.spacing_mut().item_spacing.y = 2.;
            ui.label(egui::RichText::new(title).size(size).bold().color(color));
            if !body.is_empty() {
                let body = egui::RichText::new(body);
                ui.label(if record { body.size(14.5).bold() } else { body });
            }
            slot(ui);
        })
        .response
        .rect;
    if record {
        let start = rect.left_top() + egui::vec2(2., 5.);
        let end = rect.left_bottom() + egui::vec2(2., -5.);
        ui.painter()
            .line_segment([start, end], egui::Stroke::new(3., palette::RECORD_PURPLE));
    } else {
        paint_left_accent_bar(ui, rect, color);
    }
}
