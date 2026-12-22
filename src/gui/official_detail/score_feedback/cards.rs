//! Presentation of qualified highlights: reserve at most three cards and keep both
//! sources visible when the winning sector explains a record on the same stint.
use super::{
    egui, event_text, palette, record_note, semibold_font, tr, type_scale, Highlight,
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

pub(super) fn render(
    ui: &mut egui::Ui,
    lang: UiLang,
    r: &Review,
    at: u64,
    key: egui::Id,
) -> Option<Range> {
    let cards = visible_cards(r, at);
    let primary = |card: &Card<'_>| match card {
        Card::Highlight(h, _) => drawable_range(h, at),
        Card::Winning(w) => Some((w.start, w.end)),
    };
    let win = r.winning_sector.map(|w| (w.start, w.end));
    let mut selected = ui
        .ctx()
        .data(|d| d.get_temp::<Range>(key))
        .filter(|range| {
            Some(*range) == win
                || cards.iter().any(|c| primary(c) == Some(*range))
                || r.highlights.iter().any(|h| {
                    h.kind == HighlightKind::Overall && drawable_range(h, at) == Some(*range)
                })
        })
        .or_else(|| {
            r.record_stint
                .as_ref()
                .filter(|h| h.kind == HighlightKind::AllTime)
                .and_then(|h| drawable_range(h, at))
        })
        .or(win)
        .or_else(|| cards.iter().find_map(primary));
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 4.;
        let mut locate = |ui: &mut egui::Ui, range: Range, label: &str| {
            if locate_button(ui, label, selected == Some(range)) {
                selected = Some(range);
                ui.ctx().data_mut(|d| d.insert_temp(key, range));
            }
        };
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
                        h.kind == HighlightKind::AllTime,
                        *extra,
                    )
                }
                Card::Winning(w) => (winning_text(lang, *w), palette::ACC_CYAN, None, false, None),
            };
            let range = primary(card);
            event_card(ui, &text, color, record, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if let Some(range) = range {
                        locate(ui, range, tr(lang, "在曲线上定位", "Locate on curve"));
                    }
                    if let Some(note) = note {
                        ui.weak(note);
                    }
                });
                if let Some(w) = extra {
                    ui.weak(winning_text(lang, w));
                    // Exact duplicates share one control; a nearby but different span keeps its own focus.
                    if range != Some((w.start, w.end)) {
                        locate(
                            ui,
                            (w.start, w.end),
                            tr(lang, "定位制胜赛段", "Locate winning sector"),
                        );
                    }
                }
            });
        }
    });
    selected
}

fn locate_button(ui: &mut egui::Ui, label: &str, selected: bool) -> bool {
    let (fill, border, text) = if selected {
        (
            palette::accent_soft(46),
            palette::accent_soft(130),
            palette::TEXT_PRIMARY,
        )
    } else {
        (palette::BG_PANEL, palette::BORDER, palette::TEXT_SECONDARY)
    };
    let font = semibold_font(ui.ctx(), type_scale::FOOTNOTE);
    let galley = ui.painter().layout_no_wrap(label.into(), font, text);
    let size = egui::vec2(galley.size().x + 16., 22.);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    ui.painter()
        .rect(rect.shrink(0.5), 6., fill, egui::Stroke::new(1., border));
    ui.painter()
        .galley(rect.center() - galley.size() * 0.5, galley, text);
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn event_card(
    ui: &mut egui::Ui,
    text: &str,
    color: egui::Color32,
    record: bool,
    footer: impl FnOnce(&mut egui::Ui),
) {
    let frame = if record {
        egui::Frame::none()
            .fill(palette::tint(palette::RECORD_PURPLE, 22))
            .stroke(egui::Stroke::new(
                1.,
                palette::tint(palette::RECORD_PURPLE, 110),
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
        .rounding(7.)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 1.;
            let (title, body) = text.split_once('\n').unwrap_or((text, ""));
            let size = if record {
                type_scale::SECTION_TITLE
            } else {
                type_scale::BODY
            };
            ui.label(egui::RichText::new(title).size(size).bold().color(color));
            if !body.is_empty() {
                let body = egui::RichText::new(body);
                ui.label(if record { body.size(16.).bold() } else { body });
            }
            footer(ui);
        })
        .response
        .rect;
    if record {
        let start = rect.left_top() + egui::vec2(2., 6.);
        let end = rect.left_bottom() + egui::vec2(2., -6.);
        ui.painter().line_segment(
            [start, end],
            egui::Stroke::new(3.5, super::super::BRIGHT_PURPLE),
        );
    } else {
        paint_left_accent_bar(ui, rect, color);
    }
}
