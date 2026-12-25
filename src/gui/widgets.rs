//! 公共 UI 卡片、徽章与原生 2D 矢量绘图辅助函数（`src/gui/widgets.rs`）。
//!
//! 所有 Tab 共用的卡片骨架、KPI 卡、图例、Tooltip 与几何绘制原语集中在此，
//! 保证 7 个标签页视觉口径一致。
//!
//! Warm Matte Obsidian 表面层级：一级卡片、浅色内嵌块、深色画布。

#![allow(float_literal_f32_fallback)]

use std::path::Path;

use eframe::egui::{self, *};

use crate::gui::data::{has_tracking_gain, is_continuous_beam_tracking};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::theme::{palette, type_scale, RichTextExt};
use crate::types::*;

// ============================================================================
// 表面容器原语（Surface Primitives）
// ============================================================================

pub(crate) const CARD_ROUNDING: f32 = 8.0;
pub(crate) const INSET_ROUNDING: f32 = 6.0;

/// 一级卡片：石墨灰底 + 1px 发丝内描边 + 顶部 1px 反光高光。
pub(crate) fn show_card(
    ui: &mut egui::Ui,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    show_card_aligned(ui, None, add_contents).0
}

/// 一级卡片的等高对齐变体：测量正文自然高度，并在需要时仅用 `expand_to_include_y`
/// 将卡片外框底边对齐至 `min_outer_height`（返回 `(response, natural_outer_height)`）。
///
/// 严禁在正文末尾调用 `ui.set_min_height`（在 `egui 0.28` 中会从当前游标位置额外叠加高度），
/// 也严禁改用 `Layout::bottom_up`（会在 `ui.columns` 中撑满整列视口）。
pub(crate) fn show_card_aligned(
    ui: &mut egui::Ui,
    min_outer_height: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> (egui::Response, f32) {
    const VERT_MARGIN: f32 = 28.0; // Margin::symmetric(16.0, 14.0) -> 14.0 * 2
    let out = egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
        .rounding(Rounding::same(CARD_ROUNDING))
        .inner_margin(Margin::symmetric(16.0, 14.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let content_top = ui.cursor().top();
            add_contents(ui);
            let natural_inner_h = (ui.min_rect().bottom() - content_top).max(0.0);
            if let Some(target_outer_h) = min_outer_height {
                let target_inner_h = (target_outer_h - VERT_MARGIN).max(0.0);
                if target_inner_h > natural_inner_h {
                    ui.expand_to_include_y(content_top + target_inner_h);
                }
            }
            natural_inner_h + VERT_MARGIN
        });
    paint_specular_top(ui, out.response.rect);
    (out.response, out.inner)
}

/// 在卡片上边缘补一道 1px 反光高光（两端内缩，避开圆角）。
pub(crate) fn paint_specular_top(ui: &egui::Ui, rect: Rect) {
    if rect.width() < 32.0 {
        return;
    }
    let inset = 12.0;
    ui.painter().line_segment(
        [
            Pos2::new(rect.min.x + inset, rect.min.y + 0.5),
            Pos2::new(rect.max.x - inset, rect.min.y + 0.5),
        ],
        Stroke::new(1.0, palette::SPECULAR_TOP),
    );
}

/// 在卡片左缘绘制一道 3px 竖直强调指示条（用于结论横幅、处方卡等克制高亮）。
pub(crate) fn paint_left_accent_bar(ui: &egui::Ui, rect: Rect, color: Color32) {
    let h = (rect.height() - 20.0).max(14.0).min(rect.height());
    let top = rect.center().y - h * 0.5;
    ui.painter().rect_filled(
        Rect::from_min_size(Pos2::new(rect.min.x + 1.0, top), Vec2::new(3.0, h)),
        Rounding::same(1.5),
        color,
    );
}

/// 占用 1px 高度并绘制整行宽的 `BORDER` 横向发丝分隔线。
pub(crate) fn hairline_h(ui: &mut egui::Ui) {
    let sep = ui.allocate_space(Vec2::new(ui.available_width(), 1.0)).1;
    ui.painter().hline(
        sep.x_range(),
        sep.center().y,
        Stroke::new(1.0, palette::BORDER),
    );
}

/// 在 `center` 处绘制一枚朝下的实心小三角（宽 `width`，高约 `width * 0.62`）。
pub(crate) fn paint_caret_down(painter: &egui::Painter, center: Pos2, width: f32, color: Color32) {
    let half_w = width * 0.5;
    let half_h = width * 0.31;
    painter.add(egui::Shape::convex_polygon(
        vec![
            Pos2::new(center.x - half_w, center.y - half_h),
            Pos2::new(center.x + half_w, center.y - half_h),
            Pos2::new(center.x, center.y + half_h),
        ],
        color,
        Stroke::NONE,
    ));
}

/// 在 `center` 处绘制一枚朝右的实心小三角（高 `height`，宽约 `height * 0.62`）。
pub(crate) fn paint_caret_right(painter: &egui::Painter, center: Pos2, height: f32, color: Color32) {
    let half_h = height * 0.5;
    let half_w = height * 0.31;
    painter.add(egui::Shape::convex_polygon(
        vec![
            Pos2::new(center.x - half_w, center.y - half_h),
            Pos2::new(center.x + half_w, center.y),
            Pos2::new(center.x - half_w, center.y + half_h),
        ],
        color,
        Stroke::NONE,
    ));
}

/// 沿侧栏 / 抽屉面板缘绘制 1px 竖向发丝线；`margin` 为该面板 `Frame` 的 `inner_margin`
/// 对应的 (水平, 垂直) 内边距，用于把 `max_rect` 外扩回面板真实边缘。
pub(crate) fn paint_panel_edge_hairline(ui: &egui::Ui, on_left: bool, margin: Vec2) {
    let r = ui.max_rect().expand2(margin);
    let x = if on_left {
        r.left() + 0.5
    } else {
        r.right() - 0.5
    };
    ui.painter()
        .vline(x, r.y_range(), Stroke::new(1.0, palette::BORDER));
}

/// 一级卡片的紧凑变体（KPI 卡 / 列表行用，内边距更小）。
#[allow(dead_code)]
pub(crate) fn show_card_compact(
    ui: &mut egui::Ui,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let resp = egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
        .rounding(Rounding::same(CARD_ROUNDING))
        .inner_margin(Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        })
        .response;
    paint_specular_top(ui, resp.rect);
    resp
}

/// 次级内嵌块。
pub(crate) fn show_inset(
    ui: &mut egui::Ui,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    show_inset_aligned(ui, None, add_contents).0
}

/// 次级内嵌块的等高对齐变体：与 [`show_card_aligned`] 一致，使用 `expand_to_include_y` 补齐底边。
pub(crate) fn show_inset_aligned(
    ui: &mut egui::Ui,
    min_outer_height: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> (egui::Response, f32) {
    const VERT_MARGIN: f32 = 24.0; // Margin::symmetric(14.0, 12.0) -> 12.0 * 2
    let out = egui::Frame::none()
        .fill(palette::BG_CARD_ALT)
        .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
        .rounding(Rounding::same(INSET_ROUNDING))
        .inner_margin(Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let content_top = ui.cursor().top();
            add_contents(ui);
            let natural_inner_h = (ui.min_rect().bottom() - content_top).max(0.0);
            if let Some(target_outer_h) = min_outer_height {
                let target_inner_h = (target_outer_h - VERT_MARGIN).max(0.0);
                if target_inner_h > natural_inner_h {
                    ui.expand_to_include_y(content_top + target_inner_h);
                }
            }
            natural_inner_h + VERT_MARGIN
        });
    (out.response, out.inner)
}

/// 读取跨帧缓存的同行最小外框高度（未缓存或为 0 时返回 `None`）。
pub(crate) fn cached_row_min_height(ui: &egui::Ui, row_id: egui::Id) -> Option<f32> {
    let h = ui.ctx().data(|d| d.get_temp::<f32>(row_id).unwrap_or(0.0));
    (h > 0.0).then_some(h)
}

/// 写入同行测量得到的目标外框高度；变化超过 `0.5px` 时请求重绘以立即收敛对齐。
pub(crate) fn commit_row_natural_height(
    ui: &egui::Ui,
    row_id: egui::Id,
    prev_min_h: Option<f32>,
    target_h: f32,
) {
    let prev = prev_min_h.unwrap_or(0.0);
    ui.ctx().data_mut(|d| d.insert_temp(row_id, target_h));
    if (target_h - prev).abs() > 0.5 {
        ui.ctx().request_repaint();
    }
}

/// 图表画布：比卡片更暗的内凹纯色块，无描边。
pub(crate) fn show_canvas(
    ui: &mut egui::Ui,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    egui::Frame::none()
        .fill(palette::BG_CANVAS)
        .stroke(Stroke::NONE)
        .rounding(Rounding::same(INSET_ROUNDING))
        .inner_margin(Margin::symmetric(12.0, 10.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        })
        .response
}

/// 带语义色的提示块（警示 / 说明横幅）：低饱和语义色底 + 左侧竖条，无实线框。
pub(crate) fn show_tinted_notice(
    ui: &mut egui::Ui,
    tint: Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let fill = palette::tint(tint, 30);
    let resp = egui::Frame::none()
        .fill(fill)
        .stroke(Stroke::NONE)
        .rounding(Rounding::same(INSET_ROUNDING))
        .inner_margin(Margin::symmetric(14.0, 11.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        })
        .response;
    // 左侧 3px 语义色竖条（替代整圈高饱和描边）
    let bar = Rect::from_min_max(
        Pos2::new(resp.rect.min.x + 1.0, resp.rect.min.y + 8.0),
        Pos2::new(resp.rect.min.x + 4.0, resp.rect.max.y - 8.0),
    );
    ui.painter()
        .rect_filled(bar, Rounding::same(1.5), tint);
    resp
}

/// 分析页首行同时呈现结论与一个可执行动作（高对比大字号置顶横幅）。
pub(crate) fn render_tab_verdict_strip(
    ui: &mut egui::Ui,
    color: Color32,
    badge: &str,
    headline: &str,
    advice: Option<&str>,
) {
    show_tinted_notice(ui, color, |ui| {
        ui.spacing_mut().item_spacing.y = 5.0;
        ui.horizontal_wrapped(|ui| {
            render_mini_pill(ui, badge, color);
            ui.label(
                RichText::new(headline)
                    .size(15.0)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
        });
        if let Some(text) = advice {
            ui.label(
                RichText::new(format!("💡 {text}"))
                    .size(12.5)
                    .bold()
                    .color(color),
            );
        }
    });
    ui.add_space(8.0);
}

pub(crate) fn render_collapsible_table_toggle(
    ui: &mut egui::Ui,
    expanded: &mut bool,
    collapsed_label: &str,
    expanded_label: &str,
) -> bool {
    if ui
        .small_button(if *expanded {
            expanded_label
        } else {
            collapsed_label
        })
        .clicked()
    {
        *expanded = !*expanded;
    }
    *expanded
}

pub(crate) fn raw_table_toggle(
    ui: &mut egui::Ui,
    expanded: &mut bool,
    lang: crate::gui::i18n::UiLang,
) -> bool {
    use crate::gui::i18n::tr;
    render_collapsible_table_toggle(
        ui,
        expanded,
        tr(lang, "▶ 展开完整数据明细表", "▶ Show full data"),
        tr(lang, "▼ 收起明细表", "▼ Hide full data"),
    )
}

/// 标准 KPI 卡固定外高度（无对比行，确保同排卡片高度绝对齐平）。
pub(crate) const KPI_CARD_HEIGHT: f32 = 96.0;
/// 带对比差值行的 KPI 卡固定外高度（含对比行占位，确保同排卡片高度绝对齐平）。
pub(crate) const KPI_CARD_HEIGHT_COMPARE: f32 = 116.0;

pub(crate) fn render_kpi_card(
    ui: &mut egui::Ui,
    title: &str,
    big_value: &str,
    sub_text: &str,
    accent: Color32,
) {
    render_kpi_card_with_compare_row(ui, title, (big_value, sub_text), accent, None, None, false);
}

/// 带 `(?)` 白话注释的 KPI 卡（注释不会替代原有副标题，两者并存）。
pub(crate) fn render_kpi_card_help(
    ui: &mut egui::Ui,
    title: &str,
    big_value: &str,
    sub_text: &str,
    accent: Color32,
    help: &str,
) {
    render_kpi_card_with_compare_row(
        ui,
        title,
        (big_value, sub_text),
        accent,
        None,
        Some(help),
        false,
    );
}

#[allow(dead_code)]
pub(crate) fn render_kpi_card_with_compare(
    ui: &mut egui::Ui,
    title: &str,
    big_value: &str,
    sub_text: &str,
    accent: Color32,
    compare_delta: Option<(&str, Color32)>,
    help: Option<&str>,
) {
    render_kpi_card_with_compare_row(
        ui,
        title,
        (big_value, sub_text),
        accent,
        compare_delta,
        help,
        compare_delta.is_some(),
    );
}

/// 带整行对齐开关的 KPI 卡：当 `reserve_compare_row == true` 时，即使当前卡无差值也会保留对比行占位，
/// 保证同一横幅内所有卡片外高度完全一致。
pub(crate) fn render_kpi_card_with_compare_row(
    ui: &mut egui::Ui,
    title: &str,
    (big_value, sub_text): (&str, &str),
    accent: Color32,
    compare_delta: Option<(&str, Color32)>,
    help: Option<&str>,
    reserve_compare_row: bool,
) -> egui::Response {
    render_kpi_card_emphasized(
        ui, title, (big_value, sub_text), accent, compare_delta, help, reserve_compare_row, None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_kpi_card_emphasized(
    ui: &mut egui::Ui,
    title: &str,
    (big_value, sub_text): (&str, &str),
    accent: Color32,
    compare_delta: Option<(&str, Color32)>,
    help: Option<&str>,
    reserve_compare_row: bool,
    celebration: Option<(&super::celebration::CelebrationFrame, f64)>,
) -> egui::Response {
    let hero_color = celebration.map_or(palette::TEXT_PRIMARY, |(f, _)| {
        lerp_color(palette::TEXT_PRIMARY, palette::RECORD_PURPLE, f.score_purple)
    });
    let has_compare = reserve_compare_row || compare_delta.is_some();
    let outer_h = if has_compare {
        KPI_CARD_HEIGHT_COMPARE
    } else {
        KPI_CARD_HEIGHT
    };
    let w = ui.available_width().max(80.0);
    let inner_w = (w - 28.0).max(40.0);
    let inner_h = (outer_h - 24.0).max(0.0);

    // 显式分配固定外尺寸并切回普通 top_down(LEFT)，避免 ui.columns 的 top_down_justified
    // 在文本折行时把首行文字两端对齐拉散（如 "L  D  L  J"）或把同排卡片撑成高低不一。
    ui.allocate_ui_with_layout(Vec2::new(w, outer_h), Layout::top_down(Align::LEFT), |ui| {
        let resp = egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(CARD_ROUNDING))
            .inner_margin(Margin::symmetric(14.0, 12.0))
            .show(ui, |ui| {
                ui.set_width(inner_w);
                ui.set_min_height(inner_h);
                ui.spacing_mut().item_spacing.y = 3.0;

                // 1. 标题行（16px 固定高）：6px 语义色圆点 + 单行截断标题 + 可选 (?) 注释
                ui.allocate_ui_with_layout(
                    Vec2::new(inner_w, 16.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let (dot_rect, _) =
                            ui.allocate_exact_size(Vec2::new(6.0, 6.0), Sense::hover());
                        ui.painter().circle_filled(dot_rect.center(), 3.0, accent);

                        let help_reserve = if help.is_some() { 24.0 } else { 0.0 };
                        let badge = celebration.map(|(frame, delta)| {
                            let font = crate::gui::theme::semibold_font(ui.ctx(), type_scale::MICRO);
                            let alpha = frame.pb_badge_alpha * frame.score_purple;
                            let text = format!("PB +{delta:.2}");
                            let color = palette::tint(palette::RECORD_PURPLE, (alpha * 255.) as u8);
                            (ui.painter().layout_no_wrap(text, font, color), alpha)
                        });
                        let badge_w = badge.as_ref().map_or(0., |(g, _)| g.size().x + 14.);
                        let max_title_w = (inner_w - 12.0 - help_reserve - badge_w).max(12.0);
                        let title_font = FontId::proportional(type_scale::CAPTION);
                        let title_full_w = ui
                            .fonts(|f| {
                                f.layout_no_wrap(
                                    title.to_owned(),
                                    title_font,
                                    palette::TEXT_SECONDARY,
                                )
                                .rect
                                .width()
                            });
                        let title_resp = ui
                            .allocate_ui_with_layout(
                                Vec2::new(title_full_w.min(max_title_w), 16.0),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(title)
                                                .size(type_scale::CAPTION)
                                                .color(palette::TEXT_SECONDARY),
                                        )
                                        .truncate(),
                                    )
                                },
                            )
                            .inner;
                        if title_full_w > max_title_w + 0.5 {
                            title_resp.on_hover_text(title);
                        }
                        if let Some(text) = help {
                            crate::gui::glossary::help_marker(ui, text);
                        }
                        if let Some((g, alpha)) = badge {
                            let (rect, _) = ui.allocate_exact_size(Vec2::new(g.size().x + 8., 16.), Sense::hover());
                            ui.painter().rect_filled(rect, Rounding::same(4.),
                                palette::tint(palette::RECORD_PURPLE, (alpha * 38.) as u8));
                            ui.painter().galley(rect.center() - g.size() * 0.5, g, palette::RECORD_PURPLE);
                        }
                    },
                );

                // 2. Hero 主数字行（32px 固定高）：超宽时自动等比缩字号，确保单行不折行
                let hero_font = crate::gui::theme::semibold_font(ui.ctx(), type_scale::HERO);
                let full_w = ui.fonts(|f| {
                    f.layout_no_wrap(big_value.to_owned(), hero_font, palette::TEXT_PRIMARY)
                        .rect
                        .width()
                });
                let hero_size = if full_w > inner_w && full_w > 1.0 {
                    (type_scale::HERO * (inner_w / full_w)).clamp(14.0, type_scale::HERO)
                } else {
                    type_scale::HERO
                };
                let hero_resp = ui
                    .allocate_ui_with_layout(
                        Vec2::new(inner_w, 32.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(big_value)
                                        .size(hero_size)
                                        .bold()
                                        .color(hero_color),
                                )
                                .truncate(),
                            )
                        },
                    )
                    .inner;
                if full_w > inner_w && hero_size <= 14.01 {
                    hero_resp.on_hover_text(big_value);
                }

                // 3. 副标题行（16px 固定高）：单行截断，超长时悬停看全文
                let sub_font = FontId::proportional(type_scale::FOOTNOTE);
                let sub_full_w = ui.fonts(|f| {
                    f.layout_no_wrap(sub_text.to_owned(), sub_font, palette::TEXT_MUTED)
                        .rect
                        .width()
                });
                let sub_resp = ui
                    .allocate_ui_with_layout(
                        Vec2::new(inner_w, 16.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(sub_text)
                                        .size(type_scale::FOOTNOTE)
                                        .color(palette::TEXT_MUTED),
                                )
                                .truncate(),
                            )
                        },
                    )
                    .inner;
                if sub_full_w > inner_w + 0.5 {
                    sub_resp.on_hover_text(sub_text);
                }

                // 4. 可选对比差值行（16px 固定高）：同排开启对比时统一占位
                if has_compare {
                    ui.allocate_ui_with_layout(
                        Vec2::new(inner_w, 16.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            if let Some((delta_txt, delta_col)) = compare_delta {
                                let delta_font = crate::gui::theme::semibold_font(
                                    ui.ctx(),
                                    type_scale::FOOTNOTE,
                                );
                                let delta_full_w = ui.fonts(|f| {
                                    f.layout_no_wrap(
                                        delta_txt.to_owned(),
                                        delta_font,
                                        delta_col,
                                    )
                                    .rect
                                    .width()
                                });
                                let delta_resp = ui.add(
                                    egui::Label::new(
                                        RichText::new(delta_txt)
                                            .size(type_scale::FOOTNOTE)
                                            .bold()
                                            .color(delta_col),
                                    )
                                    .truncate(),
                                );
                                if delta_full_w > inner_w + 0.5 {
                                    delta_resp.on_hover_text(delta_txt);
                                }
                            } else {
                                ui.label(
                                    RichText::new("—")
                                        .size(type_scale::FOOTNOTE)
                                        .color(palette::TEXT_MUTED),
                                );
                            }
                        },
                    );
                }
            })
            .response;
        paint_specular_top(ui, resp.rect);
        resp
    })
    .inner
}

// ============================================================================
// 分段切换条（Segmented Control）
// ============================================================================

/// 计算分段条动画用的稳定 [`Id`]（同一 `Ui` 内的多条分段条靠标签哈希区分）。
fn segmented_anim_id<T: Copy>(ui: &egui::Ui, options: &[(T, &str)]) -> Id {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for (_, label) in options {
        for b in label.as_bytes() {
            hash ^= *b as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    Id::new(("graphite_segmented", ui.id(), hash, options.len()))
}

/// 分段条在窄窗允许折行。滑块只在同一行内插值。
pub(crate) fn render_segmented_pill_bar<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    render_segmented_pill_bar_with_disabled(ui, value, options, None)
}

pub(super) fn render_segmented_pill_bar_with_disabled<T: Copy + PartialEq>(
    ui: &mut Ui,
    value: &mut T,
    options: &[(T, &str)],
    disabled: Option<(T, &str)>,
) -> bool {
    render_segmented_control(
        ui,
        value,
        options,
        24.0,
        type_scale::CAPTION,
        Segments::Natural,
        disabled,
    )
}

/// 窄窗横向滚动，只有选中项或布局变化时才跟随选中项，保留手动滚动位置。
pub(crate) fn render_underline_tab_bar<T: Copy + PartialEq>(
    ui: &mut Ui,
    selected: &mut T,
    tabs: &[(T, &str, Option<String>)],
) -> bool {
    use super::motion::{animate_bool, sliding_indicator_x, MotionTokens};
    if tabs.is_empty() {
        return false;
    }
    let before = *selected;
    let id = ui.next_auto_id().with("underline_tabs");
    let width = ui.available_width();
    ScrollArea::horizontal()
        .min_scrolled_width(1.)
        .id_source(id)
        .auto_shrink([false, true])
        .animated(super::motion::animations_enabled(ui.ctx()) && super::motion::foreground(ui.ctx()))
        .show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.;
            let origin = ui.cursor().min;
            let bold = super::theme::semibold_font(ui.ctx(), 13.);
            let mut items = Vec::with_capacity(tabs.len());
            for (key, label, badge) in tabs {
                let title = ui.painter().layout_no_wrap((*label).into(), bold.clone(), palette::TEXT_PRIMARY);
                let badge = badge.as_ref().map(|s| {
                    ui.painter().layout_no_wrap(s.clone(), FontId::proportional(10.5), palette::TEXT_MUTED)
                });
                let w = title.size().x + 20. + badge.as_ref().map_or(0., |g| g.size().x + 16.);
                let (rect, resp) = ui.allocate_exact_size(vec2(w, 36.), Sense::click());
                if resp.clicked() {
                    *selected = *key;
                }
                resp.widget_info(|| WidgetInfo::selected(
                    WidgetType::SelectableLabel, ui.is_enabled(), *key == *selected, *label,
                ));
                let hover = animate_bool(ui.ctx(), resp.id.with("hover"), resp.hovered(), MotionTokens::HOVER_SEC);
                resp.on_hover_cursor(CursorIcon::PointingHand);
                items.push((*key, rect, title, badge, hover));
            }
            let bottom = origin.y + 36.;
            let right = ui.min_rect().right().max(origin.x + width);
            ui.painter().hline(origin.x..=right, bottom - 0.5, Stroke::new(1., palette::BORDER_SUBTLE));
            for (idx, (key, rect, title, badge, hover)) in items.into_iter().enumerate() {
                let center_y = rect.center().y - 1.;
                let pos = pos2(rect.left() + 10., center_y);
                if key == *selected {
                    let state = id.with("visible");
                    let target = (idx, width.round(), (rect.left() - origin.x).round(), rect.width().round());
                    if ui.data(|d| d.get_temp(state)) != Some(target) {
                        ui.scroll_to_rect(rect, Some(Align::Center));
                        ui.ctx().request_repaint();
                        ui.data_mut(|d| d.insert_temp(state, target));
                    }
                    let (x, w) = sliding_indicator_x(
                        ui.ctx(), id, rect.left() - origin.x + 6., rect.width() - 12., MotionTokens::TAB_SLIDE_SEC,
                    );
                    ui.painter().rect_filled(
                        Rect::from_min_size(pos2(origin.x + x, bottom - 2.), vec2(w, 2.)), 1., palette::accent(),
                    );
                    ui.painter().galley(pos - vec2(0., title.size().y * 0.5), title, palette::TEXT_PRIMARY);
                } else {
                    ui.painter().text(
                        pos, Align2::LEFT_CENTER, title.text(), FontId::proportional(13.),
                        lerp_color(palette::TEXT_SECONDARY, palette::TEXT_PRIMARY, hover),
                    );
                }
                if let Some(g) = badge {
                    let size = vec2(g.size().x + 10., 17.);
                    let center = pos2(rect.right() - 10. - size.x * 0.5, center_y);
                    ui.painter().rect_filled(Rect::from_center_size(center, size), 8.5, palette::BG_CARD_ALT);
                    ui.painter().galley(center - g.size() * 0.5, g, palette::TEXT_MUTED);
                }
            }
        });
    });
    before != *selected
}

/// 截图画廊仍使用原分段条作为对照。
#[cfg(test)]
pub(crate) fn render_segmented_tab_bar<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    render_segmented_control(
        ui,
        value,
        options,
        28.0,
        type_scale::BODY,
        Segments::Natural,
        None,
    )
}

enum Segments {
    Natural,
    Equal,
    Accent,
}

pub(super) fn render_filter_segments<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    value: &mut T,
    options: &[(T, &str)],
    accent: bool,
) -> bool {
    let style = if accent {
        Segments::Accent
    } else {
        Segments::Equal
    };
    render_segmented_control(ui, value, options, 23.0, type_scale::CAPTION, style, None)
}

fn render_segmented_control<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    value: &mut T,
    options: &[(T, &str)],
    item_h: f32,
    font_size: f32,
    style: Segments,
    disabled: Option<(T, &str)>,
) -> bool {
    use super::motion::{animate_bool, sliding_indicator_x, MotionTokens};
    if options.is_empty() {
        return false;
    }
    let before = *value;
    let anim_id = segmented_anim_id(ui, options).with(ui.next_auto_id());
    let accent = matches!(style, Segments::Accent);
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
        .rounding(INSET_ROUNDING)
        .inner_margin(Margin::same(2.0))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::splat(2.);
                let origin = ui.max_rect().min;
                let width = ui.available_width().max(1.);
                let equal = ((width + 2.) / options.len() as f32 - 2.).max(1.);
                let mut items = Vec::with_capacity(options.len());
                for (idx, &(opt, label)) in options.iter().enumerate() {
                    let limit = if matches!(style, Segments::Natural) {
                        width
                    } else {
                        equal
                    };
                    let galley = WidgetText::from(RichText::new(label).size(font_size).bold())
                        .into_galley(
                            ui,
                            Some(TextWrapMode::Truncate),
                            (limit - 6.).max(1.),
                            TextStyle::Button,
                        );
                    let w = if matches!(style, Segments::Natural) {
                        (galley.size().x + 20.).min(width)
                    } else {
                        equal.min(ui.available_size_before_wrap().x.max(1.))
                    };
                    let reason = disabled.filter(|(key, _)| *key == opt);
                    let sense = if reason.is_some() { Sense::hover() } else { Sense::click() };
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, item_h), sense);
                    if let Some((_, hint)) = reason {
                        resp.on_hover_text(hint);
                        ui.painter().galley_with_override_text_color(
                            rect.center() - galley.size() * 0.5, galley, palette::TEXT_MUTED,
                        );
                        continue;
                    }
                    let id = anim_id.with(idx);
                    let hover = animate_bool(
                        ui.ctx(),
                        id.with("hover"),
                        resp.hovered(),
                        MotionTokens::HOVER_SEC,
                    );
                    let press = animate_bool(
                        ui.ctx(),
                        id.with("press"),
                        resp.is_pointer_button_down_on(),
                        MotionTokens::PRESS_SEC,
                    );
                    if resp.clicked() {
                        *value = opt;
                    }
                    resp.widget_info(|| {
                        WidgetInfo::selected(
                            WidgetType::SelectableLabel,
                            ui.is_enabled(),
                            *value == opt,
                            label,
                        )
                    });
                    resp.on_hover_cursor(CursorIcon::PointingHand);
                    let rect = rect.shrink(press * 0.8);
                    if hover > 0. {
                        ui.painter().rect_filled(
                            rect,
                            4.,
                            palette::tint(palette::BG_HOVER, (255. * hover) as u8),
                        );
                    }
                    items.push((opt, rect, galley, hover));
                }

                if let Some((_, selected, _, _)) = items.iter().find(|item| item.0 == *value) {
                    // 实色筛选与前景色同步切换，避免滑动中途出现低对比度文字。
                    let (indicator, fill) = if accent {
                        (*selected, palette::accent())
                    } else {
                        let row = ((selected.top() - origin.y) / (item_h + 2.)).round() as i32;
                        let (x, w) = sliding_indicator_x(
                            ui.ctx(),
                            anim_id.with(("slider", row)),
                            selected.left() - origin.x,
                            selected.width(),
                            MotionTokens::TAB_SLIDE_SEC,
                        );
                        let w = w.min(width);
                        let pos = pos2(origin.x + x.clamp(0., width - w), selected.top());
                        (
                            Rect::from_min_size(pos, vec2(w, selected.height())),
                            palette::BG_RAISED,
                        )
                    };
                    ui.painter().rect_filled(indicator, 4., fill);
                }
                for (opt, rect, galley, hover) in items {
                    let fg = if *value == opt {
                        if accent {
                            palette::on_accent_text()
                        } else {
                            palette::TEXT_PRIMARY
                        }
                    } else {
                        lerp_color(palette::TEXT_SECONDARY, palette::TEXT_PRIMARY, hover)
                    };
                    ui.painter().galley_with_override_text_color(
                        rect.center() - galley.size() * 0.5,
                        galley,
                        fg,
                    );
                }
            });
        });
    *value != before
}

/// 右侧对局列表开关。窄竖栏的位置在展开与收起时保持不变。
pub(crate) fn paint_right_panel_toggle_btn(ui: &mut Ui, lang: UiLang, expanded: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(28.), Sense::click());
    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(Id::new("right_panel_toggle_rect"), rect);
    });
    let color = if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, 4., palette::BG_HOVER);
        palette::TEXT_PRIMARY
    } else {
        palette::TEXT_SECONDARY
    };
    let icon = Rect::from_center_size(rect.center(), vec2(15., 13.));
    let stroke = Stroke::new(1.3, color);
    ui.painter().rect_stroke(icon, 2., stroke);
    ui.painter()
        .vline(icon.right() - 5., icon.y_range(), stroke);
    let hint = if expanded {
        tr(lang, "收起对局列表", "Hide runs")
    } else {
        tr(lang, "展开对局列表", "Show runs")
    };
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(hint)
}

pub(crate) fn paint_crosshair_brand_mark(painter: &Painter, rect: Rect, bg_color: Color32) {
    let c = rect.center();
    let unit = rect.width().min(rect.height()) / 18.;
    let stroke = Stroke::new(1.2 * unit, palette::contrast_text_on(bg_color));
    painter.rect_filled(rect, 4. * unit, bg_color);
    painter.circle_stroke(c, 4.6 * unit, stroke);
    for dir in [Vec2::X, -Vec2::X, Vec2::Y, -Vec2::Y] {
        painter.line_segment([c + dir * (3. * unit), c + dir * (7. * unit)], stroke);
    }
}

pub(crate) fn draw_mini_line_chart(
    ui: &mut egui::Ui,
    title: &str,
    labels: &[String],
    values: &[f32],
    color: Color32,
    unit: &str,
    highlight_idx: Option<usize>,
) {
    show_canvas(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(title)
                        .size(type_scale::BODY)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                if let Some(&last_v) = values.last() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        render_mini_pill(ui, &format!("最新: {:.1}{}", last_v, unit), color);
                    });
                }
            });
            ui.add_space(6.0);

            let w = ui.available_width().max(120.0);
            let h = 122.0;
            let (resp, painter) = ui.allocate_painter(Vec2::new(w, h), Sense::hover());
            let rect = resp.rect;
            let plot = Rect::from_min_max(
                Pos2::new(rect.min.x + 14.0, rect.min.y + 18.0),
                Pos2::new(rect.max.x - 14.0, rect.max.y - 20.0),
            );

            if values.is_empty() {
                return;
            }

            let v_min = values.iter().copied().fold(f32::INFINITY, f32::min);
            let v_max = values.iter().copied().fold(f32::NEG_INFINITY, f32::max);
            let span = (v_max - v_min).max(1.0);
            let y_min = v_min - span * 0.2;
            let y_max = v_max + span * 0.25;

            let n = values.len();
            let map_p = |i: usize, v: f32| -> Pos2 {
                let tx = if n <= 1 {
                    0.5
                } else {
                    i as f32 / (n - 1) as f32
                };
                let ty = ((v - y_min) / (y_max - y_min).max(1e-4)).clamp(0.0, 1.0);
                Pos2::new(
                    plot.min.x + tx * plot.width(),
                    plot.max.y - ty * plot.height(),
                )
            };

            // 极淡水平参考网格与均值虚线（降噪：网格约 5% 透明度）
            let grid_stroke = Stroke::new(1.0, palette::GRID_LINE);
            painter.line_segment(
                [
                    Pos2::new(plot.min.x, plot.center().y),
                    Pos2::new(plot.max.x, plot.center().y),
                ],
                grid_stroke,
            );
            let mean_v = values.iter().sum::<f32>() / (n as f32).max(1.0);
            let mean_y = map_p(0, mean_v).y;
            draw_dashed_line(
                &painter,
                Pos2::new(plot.min.x, mean_y),
                Pos2::new(plot.max.x, mean_y),
                Stroke::new(1.0, palette::secondary_soft(120)),
                4.0,
                4.0,
            );

            // 柔和面积渐变：顶部略浓、贴近基线处趋近透明（分段多边形近似纵向渐变）
            let bands = 6usize;
            for i in 0..n.saturating_sub(1) {
                let p0 = map_p(i, values[i]);
                let p1 = map_p(i + 1, values[i + 1]);
                for b in 0..bands {
                    let t0 = b as f32 / bands as f32;
                    let t1 = (b + 1) as f32 / bands as f32;
                    let y_top0 = p0.y + (plot.max.y - p0.y) * t0;
                    let y_top1 = p1.y + (plot.max.y - p1.y) * t0;
                    let y_bot0 = p0.y + (plot.max.y - p0.y) * t1;
                    let y_bot1 = p1.y + (plot.max.y - p1.y) * t1;
                    // 注意：这里必须用 gamma 空间预乘（`from_rgba_premultiplied`），
                    // `from_rgba_unmultiplied` 走线性空间预乘，会把低透明度面积放大成实心色块。
                    let alpha = (46.0 * (1.0 - t0)).round().clamp(3.0, 255.0) as u8;
                    let k = alpha as f32 / 255.0;
                    let premul = Color32::from_rgba_premultiplied(
                        (color.r() as f32 * k).round() as u8,
                        (color.g() as f32 * k).round() as u8,
                        (color.b() as f32 * k).round() as u8,
                        alpha,
                    );
                    painter.add(Shape::convex_polygon(
                        vec![
                            Pos2::new(p0.x, y_top0),
                            Pos2::new(p1.x, y_top1),
                            Pos2::new(p1.x, y_bot1),
                            Pos2::new(p0.x, y_bot0),
                        ],
                        premul,
                        Stroke::NONE,
                    ));
                }
            }

            // 折线
            for i in 0..n.saturating_sub(1) {
                painter.line_segment(
                    [map_p(i, values[i]), map_p(i + 1, values[i + 1])],
                    Stroke::new(1.8, color),
                );
            }

            // 点、数值与 X 轴分段标签
            for (i, &value) in values.iter().take(n).enumerate() {
                let p = map_p(i, value);
                let is_hi = highlight_idx == Some(i);
                painter.circle_filled(
                    p,
                    if is_hi { 5.0 } else { 3.5 },
                    if is_hi {
                        palette::GOLD
                    } else {
                        palette::BG_CANVAS
                    },
                );
                painter.circle_stroke(
                    p,
                    if is_hi { 5.0 } else { 3.5 },
                    Stroke::new(1.6, if is_hi { palette::GOLD } else { color }),
                );
                painter.text(
                    Pos2::new(p.x, p.y - 7.0),
                    Align2::CENTER_BOTTOM,
                    format!("{:.1}{}", value, unit),
                    FontId::proportional(type_scale::FOOTNOTE),
                    palette::TEXT_PRIMARY,
                );
                if let Some(lbl) = labels.get(i) {
                    painter.text(
                        Pos2::new(p.x, plot.max.y + 4.0),
                        Align2::CENTER_TOP,
                        lbl,
                        FontId::proportional(type_scale::FOOTNOTE),
                        palette::TEXT_MUTED,
                    );
                }
            }
        });
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_cartesian_grid(
    painter: &egui::Painter,
    plot: Rect,
    x_min: f32,
    x_max: f32,
    y_min: f32,
    y_max: f32,
    x_label: &str,
    y_label: &str,
) {
    let grid_stroke = Stroke::new(1.0, palette::GRID_LINE);
    let axis_stroke = Stroke::new(1.0, palette::AXIS_LINE);

    for i in 0..=4 {
        let f = i as f32 / 4.0;
        let y = plot.max.y - f * plot.height();
        painter.line_segment(
            [Pos2::new(plot.min.x, y), Pos2::new(plot.max.x, y)],
            grid_stroke,
        );
        let yv = y_min + f * (y_max - y_min);
        painter.text(
            Pos2::new(plot.min.x - 5.0, y),
            Align2::RIGHT_CENTER,
            if (y_max - y_min) <= 4.0 {
                format!("{:.2}", yv)
            } else {
                format!("{:.0}", yv)
            },
            FontId::proportional(type_scale::FOOTNOTE),
            palette::TEXT_MUTED,
        );

        let x = plot.min.x + f * plot.width();
        painter.line_segment(
            [Pos2::new(x, plot.min.y), Pos2::new(x, plot.max.y)],
            grid_stroke,
        );
        let xv = x_min + f * (x_max - x_min);
        painter.text(
            Pos2::new(x, plot.max.y + 4.0),
            Align2::CENTER_TOP,
            format!("{:.0}", xv),
            FontId::proportional(type_scale::FOOTNOTE),
            palette::TEXT_MUTED,
        );
    }

    painter.line_segment(
        [
            Pos2::new(plot.min.x, plot.max.y),
            Pos2::new(plot.max.x, plot.max.y),
        ],
        axis_stroke,
    );
    painter.line_segment(
        [
            Pos2::new(plot.min.x, plot.min.y),
            Pos2::new(plot.min.x, plot.max.y),
        ],
        axis_stroke,
    );

    painter.text(
        Pos2::new(plot.center().x, plot.max.y + 18.0),
        Align2::CENTER_TOP,
        x_label,
        FontId::proportional(type_scale::CAPTION),
        palette::TEXT_SECONDARY,
    );
    painter.text(
        Pos2::new(plot.min.x + 4.0, plot.min.y - 12.0),
        Align2::LEFT_TOP,
        y_label,
        FontId::proportional(type_scale::CAPTION),
        palette::TEXT_SECONDARY,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_annular_sector(
    painter: &egui::Painter,
    center: Pos2,
    r_inner: f32,
    r_outer: f32,
    start_deg: f32,
    end_deg: f32,
    fill: Color32,
    stroke: Stroke,
) {
    let steps = 8usize;
    let mut inner_pts = Vec::with_capacity(steps + 1);
    let mut outer_pts = Vec::with_capacity(steps + 1);

    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let rad = (start_deg + (end_deg - start_deg) * t).to_radians();
        let (c, s) = (rad.cos(), rad.sin());
        inner_pts.push(Pos2::new(center.x + c * r_inner, center.y - s * r_inner));
        outer_pts.push(Pos2::new(center.x + c * r_outer, center.y - s * r_outer));
    }

    for i in 0..steps {
        painter.add(Shape::convex_polygon(
            vec![
                inner_pts[i],
                outer_pts[i],
                outer_pts[i + 1],
                inner_pts[i + 1],
            ],
            fill,
            Stroke::NONE,
        ));
    }

    for i in 0..steps {
        painter.line_segment([outer_pts[i], outer_pts[i + 1]], stroke);
        painter.line_segment([inner_pts[i], inner_pts[i + 1]], stroke);
    }
    painter.line_segment([inner_pts[0], outer_pts[0]], stroke);
    painter.line_segment([inner_pts[steps], outer_pts[steps]], stroke);
}

pub(crate) fn draw_dashed_line(
    painter: &egui::Painter,
    start: Pos2,
    end: Pos2,
    stroke: Stroke,
    dash_len: f32,
    gap_len: f32,
) {
    let delta = end - start;
    let total_len = delta.length();
    if total_len < 1e-3 {
        return;
    }
    let dir = delta / total_len;
    let mut d = 0.0;
    while d < total_len {
        let seg_end = (d + dash_len).min(total_len);
        painter.line_segment([start + dir * d, start + dir * seg_end], stroke);
        d += dash_len + gap_len;
    }
}

pub(crate) fn draw_dashed_circle(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    stroke: Stroke,
    segments: usize,
) {
    draw_dashed_ellipse(painter, center, radius, radius, stroke, segments);
}

pub(crate) fn draw_dashed_ellipse(
    painter: &egui::Painter,
    center: Pos2,
    rx: f32,
    ry: f32,
    stroke: Stroke,
    segments: usize,
) {
    let n = segments.max(12);
    for i in (0..n).step_by(2) {
        let a0 = (i as f32 / n as f32) * std::f32::consts::TAU;
        let a1 = ((i + 1) as f32 / n as f32) * std::f32::consts::TAU;
        let p0 = Pos2::new(center.x + a0.cos() * rx, center.y - a0.sin() * ry);
        let p1 = Pos2::new(center.x + a1.cos() * rx, center.y - a1.sin() * ry);
        painter.line_segment([p0, p1], stroke);
    }
}

pub(crate) fn draw_cross_marker(painter: &egui::Painter, center: Pos2, half: f32, stroke: Stroke) {
    painter.line_segment(
        [
            Pos2::new(center.x - half, center.y),
            Pos2::new(center.x + half, center.y),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(center.x, center.y - half),
            Pos2::new(center.x, center.y + half),
        ],
        stroke,
    );
}

pub(crate) fn draw_diamond_marker(painter: &egui::Painter, center: Pos2, r: f32, color: Color32) {
    let pts = vec![
        Pos2::new(center.x, center.y - r),
        Pos2::new(center.x + r, center.y),
        Pos2::new(center.x, center.y + r),
        Pos2::new(center.x - r, center.y),
    ];
    painter.add(Shape::convex_polygon(
        pts,
        color,
        Stroke::new(1.0, palette::BG_ROOT),
    ));
}

pub(crate) fn draw_arrow(
    painter: &egui::Painter,
    origin: Pos2,
    tip: Pos2,
    stroke: Stroke,
    head_len: f32,
) {
    painter.line_segment([origin, tip], stroke);
    let vec = tip - origin;
    let len = vec.length();
    if len < 2.0 {
        return;
    }
    let dir = vec / len;
    let perp = Vec2::new(-dir.y, dir.x);
    let left = tip - dir * head_len + perp * (head_len * 0.55);
    let right = tip - dir * head_len - perp * (head_len * 0.55);
    painter.line_segment([tip, left], stroke);
    painter.line_segment([tip, right], stroke);
}

pub(crate) fn render_section_card(
    ui: &mut egui::Ui,
    title: &str,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    render_section_card_impl(ui, title, None, None, add_contents);
}

/// 等高对齐版区块卡片：返回 `(response, natural_outer_height)` 供同行多卡齐底。
pub(crate) fn render_section_card_aligned(
    ui: &mut egui::Ui,
    title: &str,
    min_outer_height: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> (egui::Response, f32) {
    render_section_card_impl(ui, title, None, min_outer_height, add_contents)
}

/// 带 `(?)` 白话注释的区块卡片。
pub(crate) fn render_section_card_help(
    ui: &mut egui::Ui,
    title: &str,
    help: &str,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    render_section_card_impl(ui, title, Some(help), None, add_contents);
}

/// 等高对齐版（带 `(?)` 白话注释）区块卡片。
pub(crate) fn render_section_card_help_aligned(
    ui: &mut egui::Ui,
    title: &str,
    help: &str,
    min_outer_height: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> (egui::Response, f32) {
    render_section_card_impl(ui, title, Some(help), min_outer_height, add_contents)
}

fn render_section_card_impl(
    ui: &mut egui::Ui,
    title: &str,
    help: Option<&str>,
    min_outer_height: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> (egui::Response, f32) {
    show_card_aligned(ui, min_outer_height, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(title)
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            if let Some(text) = help {
                crate::gui::glossary::help_marker(ui, text);
            }
        });
        ui.add_space(8.0);
        add_contents(ui);
    })
}

/// Aimlabs 风格卡片骨架：左上角标题 + 右上角紧凑数值胶囊
pub(crate) fn render_section_card_with_badge(
    ui: &mut egui::Ui,
    title: &str,
    badge_text: &str,
    badge_color: Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    render_section_card_with_badge_impl(
        ui,
        title,
        None,
        badge_text,
        badge_color,
        None,
        add_contents,
    );
}

/// 带 `(?)` 白话注释 + 右上角数值胶囊的区块卡片。
pub(crate) fn render_section_card_with_badge_help(
    ui: &mut egui::Ui,
    title: &str,
    help: &str,
    badge_text: &str,
    badge_color: Color32,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    render_section_card_with_badge_impl(
        ui,
        title,
        Some(help),
        badge_text,
        badge_color,
        None,
        add_contents,
    );
}

/// 等高对齐版（带 `(?)` 注释 + 右上角数值胶囊）的区块卡片。
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_section_card_with_badge_help_aligned(
    ui: &mut egui::Ui,
    title: &str,
    help: &str,
    badge_text: &str,
    badge_color: Color32,
    min_outer_height: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> (egui::Response, f32) {
    render_section_card_with_badge_impl(
        ui,
        title,
        Some(help),
        badge_text,
        badge_color,
        min_outer_height,
        add_contents,
    )
}

fn render_section_card_with_badge_impl(
    ui: &mut egui::Ui,
    title: &str,
    help: Option<&str>,
    badge_text: &str,
    badge_color: Color32,
    min_outer_height: Option<f32>,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> (egui::Response, f32) {
    show_card_aligned(ui, min_outer_height, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(title)
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            if let Some(text) = help {
                crate::gui::glossary::help_marker(ui, text);
            }
            if !badge_text.is_empty() {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // 右上角数值胶囊：无框纯色内嵌块，文字沿用语义色
                    egui::Frame::none()
                        .fill(palette::BG_CARD_ALT)
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(INSET_ROUNDING))
                        .inner_margin(Margin::symmetric(9.0, 3.0))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(badge_text)
                                    .size(type_scale::CAPTION)
                                    .bold()
                                    .color(badge_color),
                            );
                        });
                });
            }
        });
        ui.add_space(8.0);
        add_contents(ui);
    })
}

/// 渲染一枚小徽章，返回其 [`egui::Response`] 以便调用方追加 `on_hover_text` 说明。
///
/// 文字使用语义色，背景使用同色薄底。
pub(crate) fn render_mini_pill(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    let bg = palette::tint(color, 44);
    egui::Frame::none()
        .fill(bg)
        .stroke(Stroke::NONE)
        .rounding(Rounding::same(9.0))
        .inner_margin(Margin::symmetric(7.0, 2.0))
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .size(type_scale::FOOTNOTE)
                        .bold()
                        .color(color),
                )
                .wrap_mode(egui::TextWrapMode::Extend),
            );
        })
        .response
}

pub(crate) fn render_legend_dot(ui: &mut egui::Ui, color: Color32, text: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let (r, _) = ui.allocate_exact_size(Vec2::splat(9.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 3.5, color);
        ui.label(
            RichText::new(text)
                .size(type_scale::CAPTION)
                .color(palette::TEXT_SECONDARY),
        );
    });
}

pub(crate) fn render_shot_tooltip(ui: &mut egui::Ui, shot: &ShotEventRecord, lang: UiLang) {
    let total_ms =
        shot.ttfm_ms + shot.primary_flick_ms + shot.micro_corr_ms + shot.trigger_delay_ms;
    ui.label(
        RichText::new(format!(
            "Shot #{}  •  {:.2}s  •  {}",
            shot.shot_id,
            shot.t_ms / 1000.0,
            if shot.is_hit { "HIT" } else { "MISS" }
        ))
        .bold()
        .color(if shot.is_hit {
            palette::GREEN
        } else {
            palette::RED
        }),
    );
    ui.label(format!(
        "{}: (u={:+.2}, v={:+.2}, r={:.2}R)  {}: {}",
        tr(lang, "落点", "Hit"),
        shot.u_norm,
        shot.v_norm,
        shot.r_norm,
        tr(lang, "方向", "Dir"),
        shot.direction_sector
    ));
    ui.label(format!(
        "{}: {:.1}°  •  {}: {} ({:.2})",
        tr(lang, "拉枪角", "Flick"),
        shot.flick_angle_deg,
        tr(lang, "着陆", "Landing"),
        short_landing_label(&shot.landing_type, lang),
        shot.landing_ratio
    ));
    ui.label(format!(
        "{}: {:.0}ms (TTFM {:.0} + {} {:.0} + {} {:.0} + {} {:.0})",
        tr(lang, "耗时", "Total"),
        total_ms,
        shot.ttfm_ms,
        tr(lang, "主拉", "Flick"),
        shot.primary_flick_ms,
        tr(lang, "微调", "Micro"),
        shot.micro_corr_ms,
        tr(lang, "扳机", "Trig"),
        shot.trigger_delay_ms
    ));
    ui.label(format!(
        "{}: {:.1}%  •  {}: {:.3}R",
        tr(lang, "路径效率", "Path Eff"),
        shot.path_eff * 100.0,
        tr(lang, "点击漂移", "Click Drift"),
        shot.pre_click_drift_norm
    ));
}

pub(crate) fn render_error_banner(ui: &mut egui::Ui, err: &str, lang: UiLang) {
    show_tinted_notice(ui, palette::RED, |ui| {
        ui.label(
            RichText::new(tr(lang, "报告加载失败", "Failed to load report"))
                .size(type_scale::SECTION_TITLE)
                .bold()
                .color(palette::RED),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(err)
                .size(type_scale::BODY)
                .color(palette::TEXT_PRIMARY),
        );
    });
}

/// 空状态页面渲染所需的只读实时状态快照（无持久化或反向耦合）。
pub(crate) struct EmptyStateContext<'a> {
    pub sessions_dir: &'a Path,
    pub game_connected: bool,
    pub game_dir_ok: bool,
    pub diagnostic_hint: Option<&'a str>,
}

/// 空状态页面快捷操作返回值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EmptyStateAction {
    OpenOnboarding,
    OpenSettings,
    RefreshList,
}

fn render_empty_state_guide_inset(ui: &mut egui::Ui, lang: UiLang) {
    show_inset(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new(tr(lang, "必要上手引导（3 步开始）", "Quick Start Guide (3 Steps)"))
                .size(type_scale::BODY)
                .bold()
                .color(palette::TEXT_PRIMARY),
        );
        ui.add_space(6.0);
        for step in [
            tr(
                lang,
                "1. 完整解压发行包 .zip 到有读写权限的普通文件夹（切勿在压缩包内直接双击运行）。",
                "1. Extract the full .zip to a writable folder (never run directly inside an archive viewer).",
            ),
            tr(
                lang,
                "2. 点击上方「打开新手引导设置」或「前往设置检查路径」，确认 KovaaK's 目录显示绿色「已命中 performances/stats」。",
                "2. Click 'Open Setup Guide' or 'Check Path in Settings' and verify KovaaK's Path shows green 'performances/stats OK'.",
            ),
            tr(
                lang,
                "3. 保持本软件开启，在 KovaaK's 任意场景的 Challenge（挑战）模式完整打完 1 局到结算画面，1–3 秒后自动生成报告。",
                "3. Keep this app open, complete 1 full Challenge round in KovaaK's to the scoreboard, and the report loads in 1–3s.",
            ),
        ] {
            ui.label(
                RichText::new(step)
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_SECONDARY),
            );
            ui.add_space(4.0);
        }
    });
}

fn render_empty_state_faq_inset(ui: &mut egui::Ui, lang: UiLang) {
    show_inset(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(
            RichText::new(tr(
                lang,
                "常见问题自查（读取不到任何信息？）",
                "Troubleshooting (No Data Showing?)",
            ))
            .size(type_scale::BODY)
            .bold()
            .color(palette::TEXT_PRIMARY),
        );
        ui.add_space(6.0);
        for (q, a) in [
            (
                tr(lang, "• 列表始终为空：", "• List stays empty: "),
                tr(
                    lang,
                    "不会自动导入安装前的旧记录；Freeplay（自由练习）或中途重开/退出不会生成结算报告。",
                    "Past runs are not imported; Freeplay or restarting mid-run will not generate a report.",
                ),
            ),
            (
                tr(
                    lang,
                    "• 游戏已开但左侧一直「等待启动 / 0 Hz」：",
                    "• Game open but sidebar stuck at 0 Hz: ",
                ),
                tr(
                    lang,
                    "检查 KovaaK's 或 Steam 是否以管理员身份运行（请保持两边权限一致），或被安全软件拦截读取内存；可运行同目录 dump-inspector.exe --once 查看精确报错。",
                    "Check if KovaaK's/Steam runs as Admin (match elevation) or is blocked by AV; run dump-inspector.exe --once for details.",
                ),
            ),
            (
                tr(
                    lang,
                    "• 左侧显示 500 Hz 但打完不保存：",
                    "• Shows 500 Hz but won't save after round: ",
                ),
                tr(
                    lang,
                    "说明游戏目录未命中 performances/stats，请点击「前往设置检查路径」手动指向 FPSAimTrainer 目录，并确认保存目录可写。",
                    "Game path missed performances/stats. Click 'Check Path in Settings' to point to FPSAimTrainer and verify write access.",
                ),
            ),
            (
                tr(lang, "• 游戏刚大更新后失效：", "• Broke after a game update: "),
                tr(
                    lang,
                    "若仅下载单文件 .exe 且缺少 offsets_cache.json，请更新最新版本或解压完整 .zip。",
                    "If using standalone .exe without offsets_cache.json, update to the latest release or extract the full .zip.",
                ),
            ),
        ] {
            ui.label(
                RichText::new(format!("{}{}", q, a))
                    .size(type_scale::CAPTION)
                    .color(palette::TEXT_SECONDARY),
            );
            ui.add_space(4.0);
        }
    });
}

pub(crate) fn render_empty_state(
    ui: &mut egui::Ui,
    ctx: &EmptyStateContext<'_>,
    lang: UiLang,
) -> Option<EmptyStateAction> {
    let mut action = None;
    let avail_w = ui.available_width();
    let max_w = (avail_w - 24.0).clamp(320.0, 780.0);

    egui::ScrollArea::vertical()
        .id_source("empty_state_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(18.0);
            ui.vertical_centered(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(max_w, 0.0),
                    Layout::top_down(Align::Center),
                    |ui| {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "暂无可展示的 KovaaK's 遥测报告",
                                "No KovaaK's Telemetry Reports Found",
                            ))
                            .size(18.0)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "本工具实时采集 500Hz 遥测（不会导入安装前的旧对局）：请保持软件开启，并在 KovaaK's 中完整打完 1 局 Challenge（挑战）模式，结算后自动加载报告。",
                                "Captures live 500Hz telemetry (past runs are not imported): keep this app open and finish 1 Challenge round in KovaaK's to auto-load your report.",
                            ))
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                        );
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(format!(
                                "{}: {}",
                                tr(lang, "当前扫描目录", "Sessions Directory"),
                                ctx.sessions_dir.display()
                            ))
                            .size(11.5)
                            .color(palette::TEXT_MUTED),
                        );
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if ctx.game_connected {
                                render_mini_pill(
                                    ui,
                                    tr(lang, "游戏已连接", "Game Connected"),
                                    palette::GREEN,
                                );
                            } else {
                                render_mini_pill(
                                    ui,
                                    tr(lang, "等待 KovaaK's 启动", "Waiting for KovaaK's"),
                                    palette::TEXT_MUTED,
                                );
                            }
                            if ctx.game_dir_ok {
                                render_mini_pill(
                                    ui,
                                    tr(lang, "已命中 performances/stats", "performances/stats OK"),
                                    palette::GREEN,
                                );
                            } else {
                                render_mini_pill(
                                    ui,
                                    tr(lang, "未定位到游戏目录", "Game Path Not Found"),
                                    palette::AMBER,
                                );
                            }
                        });

                        if let Some(hint) = ctx.diagnostic_hint {
                            ui.add_space(8.0);
                            egui::Frame::none()
                                .fill(palette::BG_CARD)
                                .stroke(Stroke::new(1.0, palette::AMBER))
                                .rounding(Rounding::same(INSET_ROUNDING))
                                .inner_margin(Margin::symmetric(10.0, 6.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        RichText::new(hint)
                                            .size(type_scale::CAPTION)
                                            .color(palette::AMBER),
                                    );
                                });
                        }

                        ui.add_space(12.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(
                                            lang,
                                            "打开新手引导设置",
                                            "Open Setup Guide",
                                        ))
                                        .size(type_scale::BODY)
                                        .bold()
                                        .color(palette::on_accent_text()),
                                    )
                                    .fill(palette::accent())
                                    .stroke(Stroke::NONE)
                                    .rounding(Rounding::same(8.0)),
                                )
                                .clicked()
                            {
                                action = Some(EmptyStateAction::OpenOnboarding);
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(
                                            lang,
                                            "前往设置检查路径",
                                            "Check Path in Settings",
                                        ))
                                        .size(type_scale::BODY)
                                        .color(palette::TEXT_PRIMARY),
                                    )
                                    .fill(palette::BG_CARD_ALT)
                                    .stroke(Stroke::new(1.0, palette::BORDER))
                                    .rounding(Rounding::same(8.0)),
                                )
                                .clicked()
                            {
                                action = Some(EmptyStateAction::OpenSettings);
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(lang, "刷新列表", "Refresh"))
                                            .size(type_scale::BODY)
                                            .color(palette::TEXT_SECONDARY),
                                    )
                                    .fill(palette::BG_CARD)
                                    .stroke(Stroke::new(1.0, palette::BORDER))
                                    .rounding(Rounding::same(8.0)),
                                )
                                .clicked()
                            {
                                action = Some(EmptyStateAction::RefreshList);
                            }
                        });

                        ui.add_space(14.0);
                        show_card(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if max_w >= 620.0 {
                                ui.columns(2, |cols| {
                                    render_empty_state_guide_inset(&mut cols[0], lang);
                                    render_empty_state_faq_inset(&mut cols[1], lang);
                                });
                            } else {
                                render_empty_state_guide_inset(ui, lang);
                                ui.add_space(8.0);
                                render_empty_state_faq_inset(ui, lang);
                            }
                        });
                    },
                );
            });
            ui.add_space(18.0);
        });

    action
}

pub(crate) fn truncate_str(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}...", collected)
    } else {
        collected
    }
}

pub(crate) fn landing_type_color(landing_type: &str) -> Color32 {
    if landing_type.eq_ignore_ascii_case("ON_TARGET_INITIAL")
        || landing_type.eq_ignore_ascii_case("ON_TARGET")
    {
        palette::GREEN
    } else if landing_type.eq_ignore_ascii_case("OVERSHOOT") {
        palette::RED
    } else if landing_type.eq_ignore_ascii_case("UNDERSHOOT") {
        palette::AMBER
    } else {
        palette::accent()
    }
}

pub(crate) fn short_landing_label(landing_type: &str, lang: UiLang) -> &'static str {
    if landing_type.eq_ignore_ascii_case("ON_TARGET_INITIAL")
        || landing_type.eq_ignore_ascii_case("ON_TARGET")
    {
        tr(lang, "一步到位", "On-Target")
    } else if landing_type.eq_ignore_ascii_case("OVERSHOOT") {
        tr(lang, "过冲", "Overshoot")
    } else if landing_type.eq_ignore_ascii_case("UNDERSHOOT") {
        tr(lang, "不足", "Undershoot")
    } else {
        tr(lang, "其他", "Other")
    }
}

pub(crate) fn render_backfill_warning_banner(ui: &mut egui::Ui, title: &str, desc: &str) {
    show_tinted_notice(ui, palette::AMBER, |ui| {
        ui.label(
            RichText::new(format!("⚠ {}", title))
                .size(type_scale::SECTION_TITLE)
                .bold()
                .color(palette::AMBER),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(desc)
                .size(type_scale::CAPTION)
                .color(palette::TEXT_PRIMARY),
        );
    });
}

pub(crate) fn direction_sector_unit_vec(sector: &str) -> Option<(f32, f32)> {
    let s = sector.trim().to_uppercase();
    let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
    match s.as_str() {
        "E" => Some((1.0, 0.0)),
        "NE" => Some((inv_sqrt2, inv_sqrt2)),
        "N" => Some((0.0, 1.0)),
        "NW" => Some((-inv_sqrt2, inv_sqrt2)),
        "W" => Some((-1.0, 0.0)),
        "SW" => Some((-inv_sqrt2, -inv_sqrt2)),
        "S" => Some((0.0, -1.0)),
        "SE" => Some((inv_sqrt2, -inv_sqrt2)),
        _ => None,
    }
}

pub(crate) fn parse_pull_direction_vec(dir: &str) -> Option<(f32, f32)> {
    let s = dir.trim().to_lowercase();
    let inv_sqrt2 = std::f32::consts::FRAC_1_SQRT_2;
    match s.as_str() {
        "e" | "right" => Some((1.0, 0.0)),
        "ne" | "top_right" | "up_right" => Some((inv_sqrt2, inv_sqrt2)),
        "n" | "up" | "top" => Some((0.0, 1.0)),
        "nw" | "top_left" | "up_left" => Some((-inv_sqrt2, inv_sqrt2)),
        "w" | "left" => Some((-1.0, 0.0)),
        "sw" | "bottom_left" | "down_left" => Some((-inv_sqrt2, -inv_sqrt2)),
        "s" | "down" | "bottom" => Some((0.0, -1.0)),
        "se" | "bottom_right" | "down_right" => Some((inv_sqrt2, -inv_sqrt2)),
        _ => None,
    }
}

pub(crate) fn describe_offset_quadrant(
    u: f32,
    v: f32,
    threshold: f32,
    lang: UiLang,
) -> &'static str {
    if u.abs() < threshold && v.abs() < threshold {
        return tr(lang, "居中稳定", "Centered");
    }
    match (u >= 0.0, v >= 0.0) {
        (true, true) => tr(lang, "偏向右上象限", "Top-Right bias"),
        (false, true) => tr(lang, "偏向左上象限", "Top-Left bias"),
        (false, false) => tr(lang, "偏向左下象限", "Bottom-Left bias"),
        (true, false) => tr(lang, "偏向右下象限", "Bottom-Right bias"),
    }
}

pub(crate) fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let lerp_u8 = |c0: u8, c1: u8| -> u8 {
        (c0 as f32 + (c1 as f32 - c0 as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    Color32::from_rgba_premultiplied(
        lerp_u8(a.r(), b.r()),
        lerp_u8(a.g(), b.g()),
        lerp_u8(a.b(), b.b()),
        lerp_u8(a.a(), b.a()),
    )
}

// ============================================================================
// 跟靶同步动力学共用视图（Tab 3 / Tab 4 在连续光束跟靶会话下复用）
// ============================================================================

pub(crate) fn tracking_gain_text(t: &TrackingAnalysis) -> String {
    if has_tracking_gain(t) {
        format!("{:.3}x", t.velocity_gain_mean)
    } else {
        "—".to_string()
    }
}

pub(crate) fn tracking_reversal_text(t: &TrackingAnalysis) -> String {
    if t.reversal_reaction_latency_ms_avg > 0.0 {
        format!("{:.1} ms", t.reversal_reaction_latency_ms_avg)
    } else {
        "—".to_string()
    }
}

pub(crate) fn draw_tracking_analysis_section(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    lang: UiLang,
) {
    let tr_data = &report.tracking_analysis;
    if !tr_data.applicable {
        show_inset(ui, |ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "当前为点击/甩枪类场景，未触发持续 >300ms 的移动跟靶段",
                    "No sustained (>300ms) moving-target tracking segments detected.",
                ))
                .size(type_scale::BODY)
                .color(palette::TEXT_MUTED),
            );
        });
        return;
    }

    // 速度增益仪表条 (范围 0.5 ~ 1.5，中心 1.0 为完美同步)
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!(
                "{}: {}  {}",
                tr(lang, "速度增益 (Velocity Gain Mean)", "Velocity Gain Mean"),
                tracking_gain_text(tr_data),
                match tr_data.velocity_gain_p25_p75 {
                    Some([p25, p75]) => format!("[P25–P75: {:.3} ~ {:.3}]", p25, p75),
                    None => String::new(),
                }
            ))
            .size(12.5)
            .bold()
            .color(palette::accent()),
        );
        crate::gui::glossary::help_marker(
            ui,
            crate::gui::glossary::texts::TIME_ON_TARGET_AND_GAIN,
        );
    });
    ui.add_space(4.0);

    let bar_w = ui.available_width().max(260.0);
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(bar_w, 26.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(bar_rect, Rounding::same(INSET_ROUNDING), palette::BG_CANVAS);

    let map_gain = |g: f32| -> f32 {
        let t = ((g - 0.5) / 1.0).clamp(0.0, 1.0);
        bar_rect.min.x + t * bar_rect.width()
    };

    // P25-P75 四分位区间带
    if let Some([p25, p75]) = tr_data.velocity_gain_p25_p75 {
        let x0 = map_gain(p25);
        let x1 = map_gain(p75);
        let iqr_rect = Rect::from_min_max(
            Pos2::new(x0.min(x1), bar_rect.min.y + 4.0),
            Pos2::new(x0.max(x1), bar_rect.max.y - 4.0),
        );
        painter.rect_filled(
            iqr_rect,
            Rounding::same(4.0),
            palette::secondary_soft(72),
        );
    }

    // 1.0 理想参考线
    let x_ideal = map_gain(1.0);
    painter.line_segment(
        [
            Pos2::new(x_ideal, bar_rect.min.y),
            Pos2::new(x_ideal, bar_rect.max.y),
        ],
        Stroke::new(1.5, palette::GREEN),
    );

    // Mean 指针
    if has_tracking_gain(tr_data) {
        let x_mean = map_gain(tr_data.velocity_gain_mean);
        painter.circle_filled(Pos2::new(x_mean, bar_rect.center().y), 5.0, palette::GOLD);
        painter.circle_stroke(
            Pos2::new(x_mean, bar_rect.center().y),
            5.0,
            Stroke::new(1.5, palette::BG_CANVAS),
        );
    }
    painter.text(
        Pos2::new(bar_rect.min.x + 8.0, bar_rect.center().y),
        Align2::LEFT_CENTER,
        tr(lang, "0.5 (滞后)", "0.5 (Lag)"),
        FontId::proportional(type_scale::FOOTNOTE),
        palette::TEXT_MUTED,
    );
    painter.text(
        Pos2::new(bar_rect.max.x - 8.0, bar_rect.center().y),
        Align2::RIGHT_CENTER,
        tr(lang, "1.5 (超前)", "1.5 (Lead)"),
        FontId::proportional(type_scale::FOOTNOTE),
        palette::TEXT_MUTED,
    );

    ui.add_space(8.0);
    ui.columns(3, |cols| {
        render_kpi_card(
            &mut cols[0],
            tr(lang, "折返反应延迟", "Reversal Latency"),
            &tracking_reversal_text(tr_data),
            tr(
                lang,
                "目标变向后的平均反应时间",
                "Avg delay after target direction change",
            ),
            palette::AMBER,
        );
        render_kpi_card(
            &mut cols[1],
            tr(lang, "稳态跟靶 RMSE", "Steady-State RMSE"),
            &format!("{:.3}°", tr_data.steady_state_rmse_deg),
            tr(
                lang,
                "匀速段均方根误差角",
                "Angular RMS error during steady tracking",
            ),
            palette::accent(),
        );
        render_kpi_card_help(
            &mut cols[2],
            tr(lang, "靶上保持率 (Time on Target)", "Time on Target"),
            &format!("{:.1}%", tr_data.time_on_target_pct),
            tr(
                lang,
                "准星停留在靶面内的时间占比",
                "Share of frames inside target radius",
            ),
            palette::GREEN,
            crate::gui::glossary::texts::TIME_ON_TARGET_AND_GAIN,
        );
    });
}

/// 光束逐 tick 会话的视图口径切换横幅（Tab 3 / Tab 4 共用）。
pub(crate) fn render_tracking_view_switch(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    show_click_view: &mut bool,
    lang: UiLang,
) {
    let tr_data = &report.tracking_analysis;
    let tracking_ok = is_continuous_beam_tracking(report);
    let (title, desc, accent) = if *show_click_view {
        (
            tr(
                lang,
                "已强制显示点击口径（诊断用）",
                "Forced Click View (Diagnostics)",
            ),
            if lang == UiLang::Zh {
                format!(
                    "本局为光束武器逐 tick 会话（{} 条事件），下方反应漏斗 / 拉枪动力学 / 点击牵拉均由光束 tick 伪造，不具备物理意义；请优先查看平滑度与震颤指标。",
                    report.shot_events.len()
                )
            } else {
                format!(
                    "Beam per-tick session ({} events): reaction funnel / flick kinetics / click pull are artifacts of weapon ticks. Refer to smoothness & tremor instead.",
                    report.shot_events.len()
                )
            },
            palette::AMBER,
        )
    } else if tracking_ok {
        (
            tr(
                lang,
                "连续光束跟靶会话 — 已自动切换为跟靶同步动力学视图",
                "Continuous Beam Tracking — Switched to Tracking Kinetics View",
            ),
            if lang == UiLang::Zh {
                format!(
                    "光束武器逐 tick 记火（{} 条事件）会把每次 tick 误算成一次甩枪。本视图改展示速度增益 Gain {}、折返延迟 {}、稳态 RMSE {:.3}°、在靶率 {:.1}%。",
                    report.shot_events.len(),
                    tracking_gain_text(tr_data),
                    tracking_reversal_text(tr_data),
                    tr_data.steady_state_rmse_deg,
                    tr_data.time_on_target_pct
                )
            } else {
                format!(
                    "Beam per-tick logging ({} events) cannot be segmented as flicks. Showing Gain {}, Reversal {}, RMSE {:.3}°, On-Target {:.1}%.",
                    report.shot_events.len(),
                    tracking_gain_text(tr_data),
                    tracking_reversal_text(tr_data),
                    tr_data.steady_state_rmse_deg,
                    tr_data.time_on_target_pct
                )
            },
            palette::accent(),
        )
    } else {
        (
            tr(
                lang,
                "光束逐 tick 转火 / 点射会话 — 已隐藏逐 tick 伪造的点击口径",
                "Beam Per-Tick Switching Session — Click Metrics Hidden",
            ),
            if lang == UiLang::Zh {
                format!(
                    "光束武器逐 tick 记火（{} 条事件，四段耗时中位远低于人类点击下限），但本局未产生持续 >300ms 的跟靶段，跟靶同步动力学不可用。本视图保留真实的平滑度、震颤与局内疲劳指标。",
                    report.shot_events.len()
                )
            } else {
                format!(
                    "Beam per-tick logging ({} events) with no >300ms sustained tracking segments. Showing smoothness, tremor and fatigue metrics.",
                    report.shot_events.len()
                )
            },
            palette::accent(),
        )
    };

    show_tinted_notice(ui, accent, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("● {}", title))
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(accent),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if *show_click_view {
                    tr(lang, "恢复光束口径视图", "Restore Beam View")
                } else {
                    tr(lang, "改为显示点击口径（仅诊断）", "Show Click View (Diag)")
                };
                ui.checkbox(show_click_view, label);
            });
        });
        ui.add_space(3.0);
        ui.label(
            RichText::new(desc)
                .size(type_scale::CAPTION)
                .color(palette::TEXT_PRIMARY),
        );
    });
}

/// 光束转火 / 点射场景下替代反应漏斗的说明卡（无跟靶段可展示时的占位）。
pub(crate) fn draw_beam_switching_notice(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    lang: UiLang,
) {
    let f = &report.reaction_time_funnel_ms;
    show_inset(ui, |ui| {
        ui.label(
            RichText::new(tr(
                lang,
                "本局无「一次开火 = 一次点击」口径可展示",
                "Click-based metrics are not applicable to this beam session",
            ))
            .size(type_scale::BODY)
            .bold()
            .color(palette::TEXT_PRIMARY),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(if lang == UiLang::Zh {
                format!(
                    "解算层把 {} 条光束 tick 事件切分成逐条「甩枪」，四段反应漏斗合计仅 {:.1} ms（人类反应下限约 150–250 ms），拉枪幅度中位亦仅数度，因此反应漏斗、拉枪动力学与 Fitts 散点均已隐藏。",
                    report.shot_events.len(),
                    f.total_ttfs_avg
                )
            } else {
                format!(
                    "{} beam tick events yield artificial {:.1} ms reaction funnel (< human floor 150–250 ms), so flick/Fitts charts are hidden.",
                    report.shot_events.len(),
                    f.total_ttfs_avg
                )
            })
            .size(type_scale::CAPTION)
            .color(palette::TEXT_SECONDARY),
        );
        ui.add_space(3.0);
        ui.label(
            RichText::new(tr(
                lang,
                "可查看下方平滑度与高频震颤（源自 RawInput 真实轨迹），或切回点击口径查看原始解算值。",
                "Review smoothness and high-frequency tremor below (derived from true RawInput).",
            ))
            .size(type_scale::CAPTION)
            .color(palette::TEXT_MUTED),
        );
    });
}

/// 平滑度与高频震颤三指标卡：跟靶会话下替代「点击前 12ms 牵拉罗盘」。
pub(crate) fn draw_smoothness_summary(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    lang: UiLang,
) {
    let sm = &report.smoothness_and_mechanics;
    let tremor_alert = sm.high_freq_tremor_8_25hz_power_ratio > 0.18;
    ui.columns(3, |cols| {
        render_kpi_card(
            &mut cols[0],
            tr(lang, "对数无量纲急动度 (LDLJ)", "Smoothness (LDLJ)"),
            &format!("{:.3}", sm.log_dimensionless_jerk_avg),
            tr(
                lang,
                "数值越接近 0 表示轨迹越平滑流畅",
                "Closer to 0 indicates smoother motion",
            ),
            palette::accent(),
        );
        render_kpi_card(
            &mut cols[1],
            tr(lang, "稳态速度变异系数 (Velocity CV)", "Velocity CV"),
            &format!("{:.3}", sm.velocity_cv_steady),
            tr(
                lang,
                "越低表示匀速段速度控制越稳定",
                "Lower means steadier velocity control",
            ),
            palette::TEAL,
        );
        render_kpi_card(
            &mut cols[2],
            tr(lang, "8-25Hz 高频生理震颤功率比", "8-25Hz Tremor Ratio"),
            &format!("{:.3}", sm.high_freq_tremor_8_25hz_power_ratio),
            if tremor_alert {
                tr(
                    lang,
                    "⚠ 超过 0.18 预警阈值！建议检查握鼠张力或垫面摩擦",
                    "⚠ Above 0.18 threshold! Check grip tension",
                )
            } else {
                tr(lang, "处于正常范围 (≤ 0.18)", "Normal range (≤ 0.18)")
            },
            if tremor_alert {
                palette::RED
            } else {
                palette::GREEN
            },
        );
    });
}

/// 解算层未产出逐发点击事件时的说明卡（Tab 3 / Tab 4 共用）。
pub(crate) fn draw_no_shot_events_notice(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    lang: UiLang,
) {
    let ic = &report.session_meta.integrity_check;
    show_inset(ui, |ui| {
        ui.label(
            RichText::new(tr(
                lang,
                "本局未产出逐发点击事件，点击口径指标不可用",
                "No per-shot click events — click metrics unavailable",
            ))
            .size(type_scale::BODY)
            .bold()
            .color(palette::TEXT_PRIMARY),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(if lang == UiLang::Zh {
                format!(
                    "官方记录 {} 发 / 遥测 {} 发，但解算层输出的 shot_events 为 0 条。常见成因：① 光束武器按 tick 记火，伪甩枪事件已被解算层整体抑制；② 本局武器 / Bot 句柄未挂载或对局过短，未采到开火序列。",
                    ic.official_shots_fired, ic.telemetry_shots_fired
                )
            } else {
                format!(
                    "Official {} / Telemetry {} shots, with 0 per-shot events (suppressed beam-tick session or brief unmounted run).",
                    ic.official_shots_fired, ic.telemetry_shots_fired
                )
            })
            .size(type_scale::CAPTION)
            .color(palette::TEXT_SECONDARY),
        );
        ui.add_space(3.0);
        ui.label(
            RichText::new(tr(
                lang,
                "反应漏斗、拉枪动力学、Fitts 散点与点击前牵拉罗盘均依赖逐发事件，故本视图不渲染这些图表；下方平滑度、震颤与局内分段疲劳仍由 RawInput 真实轨迹解算，可正常参考。",
                "Reaction funnel, flick kinetics, Fitts scatter and click-pull compass are omitted; smoothness, tremor and fatigue below remain valid.",
            ))
            .size(type_scale::CAPTION)
            .color(palette::TEXT_MUTED),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn underline_tab_selects_by_badge_and_slides_without_expanding_the_panel() {
        let ctx = Context::default();
        let tabs = [(0, "Heatmap", Some("Misses 12".into())), (1, "Replay", Some("3D".into()))];
        let mut selected = 0;
        let mut target = Pos2::ZERO;
        let mut positions = Vec::new();
        for (i, time) in [0., 1., 1.09, 1.25, 2.].into_iter().enumerate() {
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(if i == 4 { 156. } else { 460. }, 90.))),
                time: Some(time),
                ..Default::default()
            };
            if i == 1 {
                input.events.push(Event::PointerMoved(target));
                for pressed in [true, false] {
                    input.events.push(Event::PointerButton {
                        pos: target, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE,
                    });
                }
            }
            let out = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    let width = ui.available_width();
                    assert_eq!(render_underline_tab_bar(ui, &mut selected, &tabs), i == 1);
                    assert!(ui.min_rect().width() <= width + 1.);
                });
            });
            for shape in out.shapes {
                match shape.shape {
                    Shape::Text(t) if t.galley.text() == "3D" => target = t.pos + t.galley.size() * 0.5,
                    Shape::Rect(r) if r.fill == palette::accent() && r.rect.height() == 2. => {
                        positions.push(r.rect.left());
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(selected, 1);
        assert_eq!(positions.len(), 5);
        assert!(positions[0] < positions[2] && positions[2] < positions[3]);
    }

    #[test]
    fn segmented_motion_tracks_selection_without_idle_repaints() {
        let ctx = egui::Context::default();
        let mut left = 0.;
        let mut mid = 0.;
        for (frame, time) in [0., 1., 1.09, 1.25, 2., 3., 4.].into_iter().enumerate() {
            let out = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    crate::gui::motion::sync_context_config(ctx, frame < 6);
                    let mut value = (1..6).contains(&frame);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        render_segmented_tab_bar(ui, &mut value, &[(false, "A"), (true, "Longer")]);
                    });
                },
            );
            let slider = out
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Rect(r) if r.fill == palette::BG_RAISED => Some(r.rect),
                    _ => None,
                })
                .unwrap();
            match frame {
                0 => left = slider.left(),
                2 => mid = slider.left(),
                3 => assert!(left < mid && mid < slider.left()),
                6 => assert_eq!(slider.left(), left),
                _ => {}
            }
            if frame >= 5 {
                assert_eq!(
                    out.viewport_output[&ViewportId::ROOT].repaint_delay,
                    std::time::Duration::MAX
                );
            }
        }
    }

    #[test]
    fn tracking_text_distinguishes_missing_from_measured_zero() {
        let mut t = TrackingAnalysis {
            applicable: true,
            ..Default::default()
        };
        assert_eq!(tracking_gain_text(&t), "—");
        assert_eq!(tracking_reversal_text(&t), "—");
        t.velocity_gain_p25_p75 = Some([0.0, 0.0]);
        t.reversal_reaction_latency_ms_avg = 152.0;
        assert_eq!(tracking_gain_text(&t), "0.000x");
        assert_eq!(tracking_reversal_text(&t), "152.0 ms");
    }

    #[test]
    fn test_kpi_pb_preserves_compare_row_and_card_bounds() {
        use crate::gui::celebration::{CelebrationMode, CelebrationPlayback};
        use crate::gui::official_history::RunId;
        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);
        let playback = CelebrationPlayback::start_at(
            RunId::Telemetry("live.json".into()), CelebrationMode::PersonalBest, 0.,
        );
        let frame = playback.sample(1.);
        for title in ["官方分数 (Score)", "Official Score"] {
            let mut bounds = [Rect::NOTHING; 2];
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(330.);
                    ui.columns(2, |cols| {
                        for (i, col) in cols.iter_mut().enumerate() {
                            bounds[i] = render_kpi_card_emphasized(
                                col, title, ("11372.5", "Kills 299"), palette::GOLD,
                                Some(("vs +52.5", palette::PACE_GREEN)), None, true,
                                (i == 0).then_some((&frame, 1234.5)),
                            ).rect;
                        }
                    });
                });
            });
            assert_eq!(bounds[0].size(), bounds[1].size());
            assert!(bounds[0].right() < bounds[1].left());
            let (mut badges, mut comparisons, mut scores) = (0, 0, 0);
            for shape in out.shapes {
                if let egui::Shape::Text(t) = shape.shape {
                    let rect = t.galley.rect.translate(t.pos.to_vec2());
                    assert!(bounds.iter().any(|b| b.expand(1.).contains_rect(rect)));
                    match t.galley.text() {
                        "PB +1234.50" => {
                            assert!(bounds[0].contains_rect(rect));
                            badges += 1;
                        }
                        "vs +52.5" => comparisons += 1,
                        "11372.5" => scores += 1,
                        _ => {}
                    }
                }
            }
            assert_eq!((badges, comparisons, scores), (1, 2, 2));
        }
    }

    #[test]
    fn test_kpi_cards_have_uniform_height_and_width_in_narrow_columns() {
        let ctx = egui::Context::default();
        crate::gui::theme::configure_visuals_and_fonts(&ctx);

        let mut normal_rects = Vec::new();
        let mut compare_rects = Vec::new();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0))),
            ..Default::default()
        };

        let _ = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.columns(6, |cols| {
                    normal_rects.push(
                        render_kpi_card_with_compare_row(
                            &mut cols[0],
                            "官方分数 (Score)",
                            ("7446.0", "Kills: 0  •  官方命中 2482/6001"),
                            palette::GOLD,
                            None,
                            None,
                            false,
                        )
                        .rect,
                    );
                    normal_rects.push(
                        render_kpi_card_with_compare_row(
                            &mut cols[1],
                            "命中率 (Accuracy)",
                            ("41.4%", "遥测 2482/6001"),
                            palette::AMBER,
                            None,
                            None,
                            false,
                        )
                        .rect,
                    );
                    normal_rects.push(
                        render_kpi_card_with_compare_row(
                            &mut cols[2],
                            "最长不脱靶时间",
                            ("858 ms", "单次连续锁靶最久时长"),
                            palette::accent(),
                            None,
                            Some("连续在靶说明"),
                            false,
                        )
                        .rect,
                    );
                    normal_rects.push(
                        render_kpi_card_with_compare_row(
                            &mut cols[3],
                            "在靶保持率 / 增益",
                            ("42.1%", "Gain 1.101  [0.58~1.46]"),
                            palette::AMBER,
                            None,
                            Some("在靶说明"),
                            false,
                        )
                        .rect,
                    );
                    normal_rects.push(
                        render_kpi_card_with_compare_row(
                            &mut cols[4],
                            "平滑度 (LDLJ)",
                            ("LDLJ -15.20", "8-25Hz 震颤 0.131"),
                            palette::AMBER,
                            None,
                            Some("平滑度说明"),
                            false,
                        )
                        .rect,
                    );
                    normal_rects.push(
                        render_kpi_card_with_compare_row(
                            &mut cols[5],
                            "准心移动速度",
                            ("9 °/s", "最高速度 46 °/s"),
                            palette::chart_secondary(),
                            None,
                            None,
                            false,
                        )
                        .rect,
                    );
                });

                ui.add_space(12.0);
                ui.columns(6, |cols| {
                    for (idx, col) in cols.iter_mut().enumerate() {
                        let delta = if idx % 2 == 0 {
                            Some(("对比 +12.5 (+3.2%)", palette::GREEN))
                        } else {
                            None
                        };
                        compare_rects.push(
                            render_kpi_card_with_compare_row(
                                col,
                                "对比测试指标标题超长截断",
                                ("1234.5 ms", "超长副标题内容测试截断与等高"),
                                palette::accent(),
                                delta,
                                Some("注释"),
                                true,
                            )
                            .rect,
                        );
                    }
                });
            });
        });

        assert_eq!(normal_rects.len(), 6);
        let base_w = normal_rects[0].width();
        for (i, r) in normal_rects.iter().enumerate() {
            assert!(
                (r.height() - KPI_CARD_HEIGHT).abs() <= 0.5,
                "普通 KPI 卡 #{} 高度应为 {}，实测 {}",
                i,
                KPI_CARD_HEIGHT,
                r.height()
            );
            assert!(
                (r.width() - base_w).abs() <= 0.5,
                "普通 KPI 卡 #{} 宽度应一致，期望 {} 实测 {}",
                i,
                base_w,
                r.width()
            );
        }

        assert_eq!(compare_rects.len(), 6);
        let cmp_w = compare_rects[0].width();
        for (i, r) in compare_rects.iter().enumerate() {
            assert!(
                (r.height() - KPI_CARD_HEIGHT_COMPARE).abs() <= 0.5,
                "对比 KPI 卡 #{} 高度应为 {}，实测 {}",
                i,
                KPI_CARD_HEIGHT_COMPARE,
                r.height()
            );
            assert!(
                (r.width() - cmp_w).abs() <= 0.5,
                "对比 KPI 卡 #{} 宽度应一致，期望 {} 实测 {}",
                i,
                cmp_w,
                r.width()
            );
        }
    }

    #[test]
    fn smoke_render_empty_state_wide_and_narrow() {
        let sessions_dir = Path::new("output/sessions");
        for (width, hint) in [
            (900.0_f32, None),
            (460.0_f32, Some("未定位到游戏目录，请前往设置指定路径")),
        ] {
            let ctx = egui::Context::default();
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 640.0),
                )),
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let state = EmptyStateContext {
                        sessions_dir,
                        game_connected: false,
                        game_dir_ok: false,
                        diagnostic_hint: hint,
                    };
                    let _ = render_empty_state(ui, &state, UiLang::Zh);
                });
            });
        }
    }
}
