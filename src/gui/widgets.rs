//! 公共 UI 卡片、徽章与原生 2D 矢量绘图辅助函数（`src/gui/widgets.rs`）。
//!
//! 所有 Tab 共用的卡片骨架、KPI 卡、图例、Tooltip 与几何绘制原语集中在此，
//! 保证 7 个标签页视觉口径一致。
//!
//! Warm Matte Obsidian 表面层级：一级卡片、浅色内嵌块、深色画布。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{self, *};

use crate::gui::i18n::{tr, UiLang};
use crate::gui::theme::{palette, type_scale, RichTextExt};
use crate::types::ShotEventRecord;

mod empty_state;
mod plot_primitives;
mod tracking_views;
pub(crate) use empty_state::{render_empty_state, EmptyStateAction, EmptyStateContext};
pub(crate) use plot_primitives::{
    draw_annular_sector, draw_arrow, draw_cartesian_grid, draw_cross_marker, draw_dashed_circle,
    draw_dashed_ellipse, draw_dashed_line, draw_diamond_marker, draw_mini_line_chart,
    paint_crosshair_brand_mark, AnnularSector, PlotAxis,
};
pub(crate) use tracking_views::{
    draw_beam_switching_notice, draw_no_shot_events_notice, draw_smoothness_summary,
    draw_tracking_analysis_section, render_tracking_view_switch, tracking_gain_text,
    tracking_reversal_text,
};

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
        ui, title, (big_value, sub_text),
        KpiCardStyle { accent, compare_delta, help, reserve_compare_row, celebration: None },
    )
}

struct KpiCardStyle<'a> {
    accent: Color32,
    compare_delta: Option<(&'a str, Color32)>,
    help: Option<&'a str>,
    reserve_compare_row: bool,
    celebration: Option<(&'a super::celebration::CelebrationFrame, f64)>,
}

fn render_kpi_card_emphasized(
    ui: &mut egui::Ui,
    title: &str,
    (big_value, sub_text): (&str, &str),
    style: KpiCardStyle<'_>,
) -> egui::Response {
    let KpiCardStyle { accent, compare_delta, help, reserve_compare_row, celebration } = style;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::TrackingAnalysis;
    use std::path::Path;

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
                                col, title, ("11372.5", "Kills 299"),
                                KpiCardStyle {
                                    accent: palette::GOLD,
                                    compare_delta: Some(("vs +52.5", palette::PACE_GREEN)),
                                    help: None,
                                    reserve_compare_row: true,
                                    celebration: (i == 0).then_some((&frame, 1234.5)),
                                },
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
