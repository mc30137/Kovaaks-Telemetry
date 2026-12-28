//! 设计系统截图画廊（仅测试期编译，`src/gui/screenshot_gallery.rs`）。
//!
//! 当前组件直接调用生产绘制入口；旧版历史侧栏另作纯展示样例（导航项、历史对局行、
//! KPI 卡、区块卡、内嵌块、分段滑块、提示块、迷你折线图），
//! 通过 `screenshot.rs` 的无头光栅器输出 PNG 到 `docs/screenshots/`。
//!
//! 运行方式：`cargo test --lib screenshot_gallery -- --nocapture`

#![cfg(test)]
#![allow(float_literal_f32_fallback)]

use std::path::PathBuf;

use eframe::egui::{self, Margin, RichText, Stroke, Vec2};

use crate::gui::app::category_accent_color;
use eframe::egui::{Align2, Color32, Pos2, Rect, Rounding, Sense};
use crate::gui::widgets::truncate_str;
use crate::gui::data::ScenarioCategory;
use crate::gui::i18n::UiLang;
use crate::gui::screenshot::{capture, screenshot_dir};
use crate::gui::settings::{apply_accent_preset, AccentPreset, AppSettings};
use crate::gui::theme::{
    configure_visuals_and_fonts, palette, type_scale, RichTextExt,
};
use crate::gui::widgets::{
    draw_mini_line_chart, render_kpi_card, render_mini_pill, render_section_card,
    render_segmented_pill_bar, render_underline_tab_bar, show_card, show_inset,
    show_tinted_notice,
};

fn setup(preset: AccentPreset) -> egui::Context {
    let ctx = egui::Context::default();
    let s = AppSettings {
        accent_preset: preset,
        // Exercise an actual custom palette instead of Custom's AppleBlue fallback.
        custom_accent_rgb: Some([193, 155, 255]),
        custom_secondary_rgb: Some([73, 223, 183]),
        ..Default::default()
    };
    apply_accent_preset(&s);
    configure_visuals_and_fonts(&ctx);
    ctx
}

/// 左侧一级导航栏（与 `app.rs::render_primary_nav_rail` 同一套生产组件）。
fn gallery_nav_rail(ctx: &egui::Context) {
    use crate::gui::i18n::UiLang;
    use crate::gui::nav_icons::{expanded_nav_button_fade, nav_toggle_button, NavIcon, NAV_WIDTH_EXPANDED};
    egui::SidePanel::left("gallery_nav")
        .resizable(false)
        .exact_width(NAV_WIDTH_EXPANDED)
        .frame(
            egui::Frame::none()
                .fill(palette::BG_PANEL)
                .stroke(Stroke::NONE)
                .inner_margin(Margin::symmetric(10.0, 12.0)),
        )
        .show(ctx, |ui| {
            crate::gui::widgets::paint_panel_edge_hairline(ui, false, Vec2::new(10.0, 12.0));
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("KOVAAK'S")
                        .size(13.0)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                render_mini_pill(ui, "R3", palette::accent());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    nav_toggle_button(ui, UiLang::Zh);
                });
            });
            ui.add_space(12.0);
            for (icon, label, active, badge) in [
                (NavIcon::History, "历史记录", true, None),
                (NavIcon::Overview, "概览", false, None),
                (NavIcon::Rating, "评分", false, None),
                (NavIcon::SensLab, "灵敏度教练", false, None),
                (NavIcon::AiCoach, "AI 教练", false, Some("3")),
            ] {
                expanded_nav_button_fade(ui, icon, label, active, badge, 1.);
                ui.add_space(2.0);
            }
            ui.add_space(24.0);
            expanded_nav_button_fade(ui, NavIcon::Settings, "设置", false, None, 1.);
        });
}

/// 历史对局列表行（Apple 化）。
///
/// - 默认**无描边、无底色**，仅悬停时浮现 5% 白色圆角底；
/// - 选中态给柔和强调色圆角高亮 + 左侧胶囊指示条（约 120ms 淡入淡出）；
/// - 第 1 行：场景名（Semibold）；仅异常状态才追加一枚克制的文字小标；
/// - 第 2 行：1 枚类别彩色小圆点 + 纯净次级灰指标行（Score · Acc · TTK）；
/// - 第 3 行：日期（左）+ 文件名（右），弱化到脚注灰。
///
/// 旧版组件截图样例，不属于当前历史页的生产绘制路径。
#[allow(clippy::too_many_arguments)]
fn render_session_list_row(
    ui: &mut egui::Ui,
    anim_key: &str,
    title: &str,
    category_color: Color32,
    metrics_line: &str,
    date_label: &str,
    file_name: &str,
    flag: Option<(&str, Color32)>,
    is_selected: bool,
) -> egui::Response {
    let anim_id = ui.make_persistent_id(("graphite_session_row", anim_key));
    let t = crate::gui::motion::animate_bool(ui.ctx(), anim_id, is_selected, 0.12);

    let row_w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(row_w, 64.0), Sense::click());
    let rounding = Rounding::same(8.0);
    let painter = ui.painter().with_clip_rect(rect);

    if resp.hovered() && !is_selected {
        painter.rect_filled(
            rect,
            rounding,
            palette::tint(Color32::WHITE, 12),
        );
    }
    if t > 0.002 {
        painter.rect_filled(
            rect,
            rounding,
            palette::accent_soft((52.0 * t).round().clamp(0.0, 255.0) as u8),
        );
        let half = 11.0 * t;
        let bar = Rect::from_min_max(
            Pos2::new(rect.min.x + 4.0, rect.center().y - half),
            Pos2::new(rect.min.x + 7.0, rect.center().y + half),
        );
        painter.rect_filled(bar, Rounding::same(1.5), palette::accent());
    }

    let inner_left = rect.min.x + 13.0;

    painter.text(
        Pos2::new(inner_left, rect.min.y + 15.0),
        Align2::LEFT_CENTER,
        truncate_str(title, 30),
        crate::gui::theme::semibold_font(ui.ctx(), type_scale::BODY),
        palette::TEXT_PRIMARY,
    );
    if let Some((flag_text, flag_col)) = flag {
        painter.text(
            Pos2::new(rect.max.x - 10.0, rect.min.y + 15.0),
            Align2::RIGHT_CENTER,
            flag_text,
            crate::gui::theme::semibold_font(ui.ctx(), type_scale::FOOTNOTE),
            flag_col,
        );
    }

    let y2 = rect.min.y + 34.0;
    painter.circle_filled(Pos2::new(inner_left + 3.0, y2), 3.0, category_color);
    painter.text(
        Pos2::new(inner_left + 11.0, y2),
        Align2::LEFT_CENTER,
        metrics_line,
        egui::FontId::proportional(type_scale::FOOTNOTE),
        palette::TEXT_SECONDARY,
    );

    let y3 = rect.min.y + 51.0;
    painter.text(
        Pos2::new(inner_left, y3),
        Align2::LEFT_CENTER,
        date_label,
        egui::FontId::proportional(type_scale::FOOTNOTE),
        palette::TEXT_MUTED,
    );
    painter.text(
        Pos2::new(rect.max.x - 10.0, y3),
        Align2::RIGHT_CENTER,
        truncate_str(file_name, 22),
        egui::FontId::proportional(type_scale::FOOTNOTE),
        palette::TEXT_MUTED,
    );

    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// 渲染侧边栏项目类型筛选药丸按钮（Apple 化：无描边，激活态为柔和强调色底 + 强调色文字）
fn render_category_filter_chip(
    ui: &mut egui::Ui,
    text: &str,
    active: bool,
    accent: Color32,
) -> egui::Response {
    let btn = egui::Button::new(
        RichText::new(text)
            .size(type_scale::FOOTNOTE)
            .bold()
            .color(if active {
                accent
            } else {
                palette::TEXT_SECONDARY
            }),
    )
    .fill(if active {
        palette::tint(accent, 52)
    } else {
        palette::BG_CARD_ALT
    })
    .stroke(Stroke::NONE)
    .rounding(Rounding::same(11.0))
    .min_size(Vec2::new(0.0, 22.0));
    ui.add(btn)
}

/// 旧版设计系统的二级边栏样例；实际历史抽屉由整页无头截图与导航回归覆盖。
fn gallery_session_sidebar(ctx: &egui::Context) {
    egui::SidePanel::left("gallery_sessions")
        .resizable(false)
        .exact_width(300.0)
        .frame(
            egui::Frame::none()
                .fill(palette::BG_PANEL)
                .stroke(Stroke::NONE)
                .inner_margin(Margin::symmetric(12.0, 12.0)),
        )
        .show(ctx, |ui| {
            ui.label(
                RichText::new("历史对局记录")
                    .size(type_scale::PAGE_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                render_category_filter_chip(ui, "全部 128", true, palette::accent());
                for cat in ScenarioCategory::ALL {
                    render_category_filter_chip(
                        ui,
                        &format!("{} 12", cat.label_i18n(UiLang::Zh)),
                        false,
                        category_accent_color(cat),
                    );
                }
            });
            ui.add_space(10.0);
            ui.label(
                RichText::new("历史对局 (128/128)")
                    .size(type_scale::FOOTNOTE)
                    .color(palette::TEXT_MUTED),
            );
            ui.add_space(6.0);

            let rows: [(&str, ScenarioCategory, &str, &str, &str, bool, bool); 5] = [
                (
                    "1w4tsreload / 中距离跟枪",
                    ScenarioCategory::Tracking,
                    "跟枪   ·   Score 128,450   ·   Acc 71.4%   ·   最长在靶 4.2s",
                    "2026-12-04 14:22",
                    "2026-12-04_1422.json",
                    true,
                    false,
                ),
                (
                    "Sixshot",
                    ScenarioCategory::Static,
                    "静态   ·   Score 96,200   ·   Acc 88.6%   ·   TTK 412ms",
                    "2026-12-04 13:58",
                    "2026-12-04_1358.json",
                    false,
                    false,
                ),
                (
                    "Reflex Flick Easy",
                    ScenarioCategory::TargetSwitching,
                    "目标切换   ·   Score 74,310   ·   Acc 66.2%   ·   TTK 508ms",
                    "2026-12-03 23:41",
                    "2026-12-03_2341.json",
                    false,
                    false,
                ),
                (
                    "Cata IC Long Strafes",
                    ScenarioCategory::Tracking,
                    "跟枪   ·   Score 51,880   ·   Acc 58.9%   ·   最长在靶 2.1s",
                    "2026-12-03 23:15",
                    "2026-12-03_2315.json",
                    false,
                    true,
                ),
                (
                    "Custom Scenario XYZ",
                    ScenarioCategory::Other,
                    "其他   ·   Score 12,004   ·   Acc 41.0%   ·   TTK —",
                    "2026-12-02 21:07",
                    "2026-12-02_2107.json",
                    false,
                    false,
                ),
            ];
            for (i, (title, cat, metrics, date, file, selected, backfill)) in
                rows.iter().enumerate()
            {
                let flag = if *backfill {
                    Some(("Raw回填", palette::AMBER))
                } else {
                    None
                };
                render_session_list_row(
                    ui,
                    &format!("gallery_row_{i}"),
                    title,
                    category_accent_color(*cat),
                    metrics,
                    date,
                    file,
                    flag,
                    *selected,
                );
                ui.add_space(2.0);
            }
        });
}

/// 主工作区：顶栏 Tab + KPI 横幅 + 区块卡 + 内嵌块 + 提示块 + 迷你折线图。
fn gallery_main_area(ctx: &egui::Context) {
    egui::CentralPanel::default()
        .frame(
            egui::Frame::none()
                .fill(palette::BG_ROOT)
                .inner_margin(Margin::symmetric(18.0, 16.0)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("1w4tsreload / 中距离跟枪")
                        .size(type_scale::PAGE_TITLE)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                ui.add_space(8.0);
                render_mini_pill(ui, "官方对齐", palette::GREEN);
                render_mini_pill(ui, "3D 靶面重建", palette::accent());
            });
            ui.add_space(10.0);

            let mut tab = 0usize;
            render_underline_tab_bar(
                ui,
                &mut tab,
                &[
                    (0usize, "热力图", None),
                    (1, "八方向", None),
                    (2, "反应动力学", None),
                    (3, "平滑疲劳", None),
                    (4, "逐发时序", None),
                    (5, "历史进化", None),
                    (6, "回放", None),
                ],
            );
            ui.add_space(14.0);

            ui.columns(4, |cols| {
                render_kpi_card(
                    &mut cols[0],
                    "官方分数",
                    "128,450",
                    "官方 .perf 对账一致",
                    palette::accent(),
                );
                render_kpi_card(
                    &mut cols[1],
                    "命中率",
                    "71.4%",
                    "命中 512 / 开火 717",
                    palette::GREEN,
                );
                render_kpi_card(
                    &mut cols[2],
                    "TTK 中位数",
                    "412 ms",
                    "有效击杀 486",
                    palette::VIOLET,
                );
                render_kpi_card(
                    &mut cols[3],
                    "最长在靶",
                    "4.2 s",
                    "连续跟靶口径",
                    palette::GOLD,
                );
            });
            ui.add_space(14.0);

            ui.columns(2, |cols| {
                render_section_card(&mut cols[0], "速度增益分布", |ui| {
                    show_inset(ui, |ui| {
                        ui.label(
                            RichText::new("均值 0.94 · P25–P75 0.82–1.08")
                                .size(type_scale::CAPTION)
                                .color(palette::TEXT_SECONDARY),
                        );
                    });
                    ui.add_space(8.0);
                    draw_mini_line_chart(
                        ui,
                        "近 7 局命中率",
                        ["12-01", "12-02", "12-03", "12-04"]
                            .map(str::to_string).as_ref(),
                        &[61.2, 66.8, 69.1, 71.4],
                        palette::accent(),
                        "%",
                        Some(3),
                    );
                });

                render_section_card(&mut cols[1], "教练提示", |ui| {
                    show_tinted_notice(ui, palette::AMBER, |ui| {
                        ui.label(
                            RichText::new("⚠ 速度增益偏低")
                                .size(type_scale::SECTION_TITLE)
                                .bold()
                                .color(palette::AMBER),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(
                                "近 5 局平均增益 0.94，说明准心略滞后于目标；建议把水平灵敏度上调约 4%。",
                            )
                            .size(type_scale::CAPTION)
                            .color(palette::TEXT_PRIMARY),
                        );
                    });
                    ui.add_space(10.0);
                    show_inset(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new("界面信息密度:")
                                    .size(type_scale::BODY)
                                    .bold()
                                    .color(palette::TEXT_PRIMARY),
                            );
                            let mut mode = 1usize;
                            render_segmented_pill_bar(
                                ui,
                                &mut mode,
                                &[(0usize, "简洁"), (1, "专业")],
                            );
                        });
                    });
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        render_mini_pill(ui, "Raw回填", palette::AMBER);
                        render_mini_pill(ui, "官方对齐", palette::GREEN);
                        render_mini_pill(ui, "3D 靶面重建", palette::accent());
                        render_mini_pill(ui, "连续跟靶口径", palette::chart_secondary());
                    });
                });
            });
        });
}

/// 组件画廊：单独放大展示设计系统原语。
fn gallery_components(ctx: &egui::Context) {
    egui::CentralPanel::default()
        .frame(
            egui::Frame::none()
                .fill(palette::BG_ROOT)
                .inner_margin(Margin::symmetric(24.0, 20.0)),
        )
        .show(ctx, |ui| {
            ui.label(
                RichText::new("Graphite Design System · 组件原语")
                    .size(20.0)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "外层一级卡片：1px 发丝内描边 + 顶部 1px 反光高光；内层内嵌块：无描边纯色块。",
                )
                .size(type_scale::BODY)
                .color(palette::TEXT_SECONDARY),
            );
            ui.add_space(16.0);

            ui.columns(3, |cols| {
                // 1) 一级卡片 + 内嵌块
                show_card(&mut cols[0], |ui| {
                    ui.label(
                        RichText::new("一级卡片 · Section Card")
                            .size(type_scale::SECTION_TITLE)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                    ui.add_space(8.0);
                    show_inset(ui, |ui| {
                        ui.label(
                            RichText::new("次级内嵌块 · Inset Block（无描边）")
                                .size(type_scale::CAPTION)
                                .color(palette::TEXT_SECONDARY),
                        );
                    });
                    ui.add_space(8.0);
                    show_tinted_notice(ui, palette::RED, |ui| {
                        ui.label(
                            RichText::new("语义提示块 · Tinted Notice")
                                .size(type_scale::CAPTION)
                                .bold()
                                .color(palette::RED),
                        );
                    });
                });

                // 2) 分段滑块 + 小徽章
                show_card(&mut cols[1], |ui| {
                    ui.label(
                        RichText::new("分段滑块 · Segmented Control")
                            .size(type_scale::SECTION_TITLE)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                    );
                    ui.add_space(8.0);
                    let mut seg = 1usize;
                    render_segmented_pill_bar(
                        ui,
                        &mut seg,
                        &[(0usize, "简洁"), (1, "专业"), (2, "自定义")],
                    );
                    ui.add_space(8.0);
                    let mut tab = 0usize;
                    render_underline_tab_bar(ui, &mut tab, &[(0usize, "热力图", None), (1, "回放", None)]);
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        render_mini_pill(ui, "无框小徽章", palette::accent());
                        render_mini_pill(ui, "官方对齐", palette::GREEN);
                        render_mini_pill(ui, "Raw回填", palette::AMBER);
                        render_mini_pill(ui, "TTK", palette::VIOLET);
                    });
                });

                // 3) KPI 卡
                render_kpi_card(
                    &mut cols[2],
                    "Hero Metric",
                    "71.4%",
                    "浅灰小标签 + 紧凑粗体大数字",
                    palette::accent(),
                );
            });
            ui.add_space(16.0);
            show_card(ui, |ui| {
                draw_mini_line_chart(
                    ui,
                    "极淡网格 + 柔和面积渐变",
                    ["W1", "W2", "W3", "W4", "W5", "W6"]
                        .map(str::to_string)
                        .as_ref(),
                    &[58.0, 62.5, 61.0, 66.8, 69.1, 71.4],
                    palette::accent(),
                    "%",
                    Some(5),
                );
            });
        });
}

#[test]
fn exit_prompt_fits_narrow_viewport() {
    for lang in [UiLang::Zh, UiLang::En] {
        for zoom in [1.0, 1.35] {
            let ctx = egui::Context::default();
            configure_visuals_and_fonts(&ctx);
            ctx.set_zoom_factor(zoom);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(960.0, 620.0) / zoom);
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    let rect = super::exit::saving_panel(ctx, lang);
                    assert!(ctx.screen_rect().contains_rect(rect), "{rect:?}");
                    assert!(rect.width() > 200.0 && rect.height() > 60.0);
                    assert!(
                        rect.center().distance(ctx.screen_rect().center()) < 3.0,
                        "{rect:?} vs {:?}", ctx.screen_rect()
                    );
                    assert!(rect.width() <= 370.0 && rect.height() < 240.0, "{rect:?}");
                });
            }
        }
    }
}

#[test]
fn replay_labels_contrast_over_bright_and_dark_maps() {
    let (bg, ink) = crate::gui::replay_panel::replay_label_colors();
    // 预乘底板叠加到黑、白两种地图，复用主题的 WCAG 计算。
    for remainder in [0, 255 - bg.a()] {
        let surface = egui::Color32::from_rgb(
            bg.r().saturating_add(remainder),
            bg.g().saturating_add(remainder),
            bg.b().saturating_add(remainder),
        );
        assert!(palette::wcag_contrast(surface, ink) >= 4.5);
    }
}

#[test]
fn headless_rasterizer_smoke_test() {
    // 默认单测仅在临时目录做一次轻量无头光栅化校验，不切换全局非默认配色、不覆写 docs/screenshots/
    let ctx = egui::Context::default();
    configure_visuals_and_fonts(&ctx);
    let tmp_path = std::env::temp_dir().join(format!(
        "kovaaks_graphite_smoke_{}.png",
        std::process::id()
    ));
    capture(
        &ctx,
        Vec2::new(320.0, 180.0),
        palette::BG_ROOT,
        &tmp_path,
        gallery_components,
    )
    .expect("无头光栅器应能正常输出临时 PNG");
    let meta = std::fs::metadata(&tmp_path).expect("应能读取临时 PNG 元数据");
    assert!(meta.len() > 1_000, "临时 PNG 大小应大于 1KB");
    let _ = std::fs::remove_file(&tmp_path);
}

#[test]
#[ignore = "手工刷新 docs/screenshots 设计系统预览图时显式运行：cargo test --lib screenshot_gallery -- --ignored --nocapture"]
fn generate_apple_ui_screenshots() {
    let dir = screenshot_dir();
    std::fs::create_dir_all(&dir).expect("应能创建截图目录");

    // 1) 完整应用壳层（默认 Apple Blue）
    let ctx = setup(AccentPreset::AppleBlue);
    let path: PathBuf = dir.join("apple_ui_shell.png");
    capture(&ctx, Vec2::new(1440.0, 860.0), palette::BG_ROOT, &path, |ctx| {
        gallery_nav_rail(ctx);
        gallery_session_sidebar(ctx);
        gallery_main_area(ctx);
    })
    .expect("应能输出壳层截图");

    // 2) 完整应用壳层（Fitness Ice 预设）
    let ctx2 = setup(AccentPreset::FitnessIce);
    let path2: PathBuf = dir.join("apple_ui_shell_fitness_ice.png");
    capture(
        &ctx2,
        Vec2::new(1440.0, 860.0),
        palette::BG_ROOT,
        &path2,
        |ctx| {
            gallery_nav_rail(ctx);
            gallery_session_sidebar(ctx);
            gallery_main_area(ctx);
        },
    )
    .expect("应能输出冰青预设截图");

    // 3) 组件原语画廊
    let ctx3 = setup(AccentPreset::AppleBlue);
    let path3: PathBuf = dir.join("apple_ui_components.png");
    capture(
        &ctx3,
        Vec2::new(1240.0, 620.0),
        palette::BG_ROOT,
        &path3,
        gallery_components,
    )
    .expect("应能输出组件画廊截图");

    for p in [&path, &path2, &path3] {
        assert!(p.exists(), "截图文件应存在: {}", p.display());
        let meta = std::fs::metadata(p).expect("应能读取截图元数据");
        assert!(meta.len() > 20_000, "截图内容不应为空: {}", p.display());
    }
    println!("截图已输出到 {}", dir.display());
}

#[test]
#[ignore = "生成 F1 升级与 PB / ALL PURPLE 动效关键帧与 GIF 源帧到 KVK_VERIFY_DIR"]
fn generate_f1_visual_verification() {
    use crate::collector::perf_watcher::{PerfDecodedRun, PerfSecondBucket};
    use crate::gui::celebration::{CelebrationFrame, CelebrationMode, CelebrationPlayback};
    use crate::gui::motion;
    use crate::gui::official_detail::{render_metrics, MetricsContext, PerfCurveUiState};
    use crate::gui::official_history::{
        DisplaySourceBadge, HistoryRunRow, RunCapabilities, RunEvidence, RunId,
    };
    use crate::gui::score_sectors::{
        progress::ProgressReport, Calibration, Highlight, HighlightKind, OverallPbSummary, Pace,
        Record, Review, Sector, Stint, WinningSector,
    };
    use crate::gui::screenshot::render_to_png;
    use std::path::Path;

    let out_root = std::env::var("KVK_VERIFY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("kovaaks_f1_verify"));
    std::fs::create_dir_all(&out_root).expect("创建验证目录");

    // 合成 60 秒真实感曲线：开局稳定、中段爆发（制胜赛段 22–38s）、尾段保持
    let timeline: Vec<PerfSecondBucket> = (0..60u32)
        .map(|s| {
            let delta = match s {
                0..=19 => 1.8 + ((s % 4) as f32) * 0.15,
                20..=21 => 2.0,
                22..=37 => 3.1 + ((s % 3) as f32) * 0.25,
                38..=39 => 2.1,
                _ => 2.3 + ((s % 5) as f32) * 0.18,
            };
            let fired = 3 + (s % 2);
            let hit = if (22..=37).contains(&s) { fired } else { fired.saturating_sub(s % 2) };
            let missed = fired.saturating_sub(hit);
            PerfSecondBucket {
                sec: s,
                shots_fired: fired,
                shots_hit: hit,
                shots_missed: missed,
                accuracy_pct: if fired > 0 { Some(hit as f32 / fired as f32 * 100.0) } else { None },
                kills: if s % 2 == 0 { 1 } else { 0 },
                score_delta: delta,
            }
        })
        .collect();
    let total_score: f64 = timeline.iter().map(|b| f64::from(b.score_delta)).sum();
    let total_fired: u32 = timeline.iter().map(|b| b.shots_fired).sum();
    let total_hit: u32 = timeline.iter().map(|b| b.shots_hit).sum();
    let s1_pts: f64 = timeline[0..20].iter().map(|b| f64::from(b.score_delta)).sum();
    let s2_pts: f64 = timeline[20..40].iter().map(|b| f64::from(b.score_delta)).sum();
    let s3_pts: f64 = timeline[40..60].iter().map(|b| f64::from(b.score_delta)).sum();

    let chart_bins: std::sync::Arc<[crate::collector::perf_watcher::PerfChartBin]> = timeline
        .iter()
        .map(|b| crate::collector::perf_watcher::PerfChartBin {
            start_s: f64::from(b.sec),
            end_s: f64::from(b.sec + 1),
            fired: b.shots_fired,
            hits: b.shots_hit,
            score_delta: f64::from(b.score_delta),
            needs_verified_end: false,
        })
        .collect::<Vec<_>>()
        .into();
    let mut chart_clock = crate::collector::perf_watcher::chart_clock::PerfChartEvidence::default();
    chart_clock.bins = chart_bins;
    chart_clock.verified_end_s = Some(60.0);
    chart_clock.score_clock_ok = true;
    let perf = Ok(PerfDecodedRun {
        timeline,
        has_timed_events: true,
        time_scale: 1.0,
        score_budget: Some(60),
        score_last_tick: 59.8,
        complete_score_ticks: true,
        recorded_score: true,
        score_coverage: vec![true; 60],
        chart_clock,
        summary: crate::types::OfficialPerfSummary {
            official_score: total_score as f32,
            official_shots_fired: total_fired,
            official_shots_hit: total_hit,
            duration_sec: 60.0,
            perf_file_matched: true,
            ..Default::default()
        },
        ..Default::default()
    });

    let mk_row = |id: &str, name: &str, score: f32| HistoryRunRow {
        id: RunId::Telemetry(PathBuf::from(id)),
        scenario_name: name.to_string(),
        scenario_key: name.to_lowercase(),
        date_label: "2026-12-23 01:30".to_string(),
        date_day: "2026-12-23".to_string(),
        epoch_ms: 1_798_000_000_000,
        score,
        accuracy_pct: Some(86.4),
        avg_ttk_ms: Some(412.0),
        kills_total: Some(85),
        duration_sec: Some(60.0),
        cm_per_360: Some(32.5),
        badge: DisplaySourceBadge::OfficialPerf,
        capabilities: RunCapabilities {
            summary: true,
            perf_curve: Ok(()),
            diagnostics_3d: Ok(()),
            timeline_inspector: Ok(()),
            replay_3d: Ok(()),
            compare: Ok(()),
        },
        evidence: RunEvidence::default(),
        is_empty_run: false,
        is_synthetic: false,
        telemetry_index: None,
    };

    let mk_review = |prior: usize, all_purple: bool, with_pb: bool, with_winning: bool| {
        let sector = |start: usize, end: usize, cur: f64, best: f64, mean: f64, pace: Pace, rec: Option<Record>| Sector {
            observed: true,
            prior_n: prior,
            start,
            end,
            current: cur,
            best,
            best_at: 1_794_000_000_000,
            mean: (prior >= 3).then_some(mean),
            margin: 2.0,
            record: rec,
            is_pb: rec.is_some(),
            pace: (prior >= 3).then_some(pace),
        };
        let rec_s = |prev: f64| {
            Record {
                previous: prev,
                at: 1_794_000_000_000,
                attempts: 42,
            }
        };
        let s1 = sector(0, 20, s1_pts, s1_pts, if all_purple { s1_pts - 2.4 } else { s1_pts + 2.8 }, if all_purple { Pace::Above } else { Pace::Below }, all_purple.then(|| rec_s(s1_pts - 1.8)));
        let s2 = sector(20, 40, s2_pts, s2_pts, s2_pts - 6.2, Pace::Above, with_pb.then(|| rec_s(s2_pts - 5.4)));
        let s3 = sector(40, 60, s3_pts, s3_pts, s3_pts - 0.8, if all_purple { Pace::Above } else { Pace::Near }, all_purple.then(|| rec_s(s3_pts - 2.1)));
        let prev_pb = total_score - 11.4;
        let mut highlights = Vec::new();
        if with_pb {
            highlights.push(Highlight {
                kind: HighlightKind::AllTime,
                start: 22,
                end: 38,
                score: 52.0,
                reference: 45.2,
                at: 1_798_000_000_000,
                source: Some(rec_s(45.2)),
                n: prior,
            });
            highlights.push(Highlight {
                kind: HighlightKind::Recent,
                start: 20,
                end: 40,
                score: s2_pts,
                reference: s2_pts - 4.8,
                at: 1_798_000_000_000,
                source: None,
                n: prior.min(20),
            });
        }
        let record_stint = highlights.iter().find(|h| h.kind == HighlightKind::AllTime).cloned();
        Review {
            prior_pb_splits: [None; 3],
            overall_pb: with_pb.then_some(OverallPbSummary {
                score: total_score,
                previous: prev_pb,
                margin: 11.4,
                record: Some(Record {
                    previous: prev_pb,
                    at: 1_793_940_000_000, // ~47 days earlier
                    attempts: 128,
                }),
                prior_n: prior,
            }),
            all_purple,
            winning_sector: (with_pb && with_winning).then_some(WinningSector {
                start: 22,
                end: 38,
                current_pts: 52.0,
                prior_pb_pts: 43.1,
                advantage: 8.9,
                total_pb_margin: 11.4,
                share: 8.9 / 11.4,
            }),
            record_stint,
            local_pace: Vec::new(),
            sectors: [s1, s2, s3],
            actual: total_score,
            theory_before: (prior >= 1).then_some(total_score - 4.2),
            recent_n: prior.min(20),
            highlights,
            calibration: Calibration::Split,
            progress: ProgressReport::default(),
            prior,
            longest: (prior >= 3).then_some(Stint {
                start: 22,
                end: 38,
                score: 52.0,
                lead: 6.8,
                at: 1_798_000_000_000,
            }),
        }
    };

    let capture_scene = |name: &str, size: Vec2, zoom: f32, anim_on: bool, row: &HistoryRunRow, review: &Review, frame: Option<&CelebrationFrame>, save_path: &Path| {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        ctx.set_zoom_factor(zoom);
        let logical = size / zoom;
        let mut state = PerfCurveUiState {
            show_score: true,
            show_acc: true,
            show_best: true,
            ..Default::default()
        };
        let mut full = None;
        for step in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, logical)),
                time: Some(if anim_on { 10.0 + step as f64 * 0.5 } else { 10.0 }),
                ..Default::default()
            };
            full = Some(ctx.run(input, |ctx| {
                motion::sync_context_config(ctx, anim_on);
                if logical.x >= 720.0 {
                    gallery_nav_rail(ctx);
                }
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::none()
                            .fill(palette::BG_ROOT)
                            .inner_margin(Margin::symmetric(16.0, 14.0)),
                    )
                    .show(ctx, |ui| {
                        egui::ScrollArea::vertical().id_source(name).show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(&row.scenario_name)
                                        .size(type_scale::PAGE_TITLE)
                                        .bold()
                                        .color(palette::TEXT_PRIMARY),
                                );
                                render_mini_pill(ui, "官方对齐", palette::GREEN);
                                render_mini_pill(ui, "F1 计时板", palette::RECORD_PURPLE);
                            });
                            ui.add_space(8.0);
                            // KPI row (with score card reacting to PB celebration)
                            let pb_col = frame
                                .map(|f| crate::gui::widgets::lerp_color(palette::GOLD, palette::RECORD_PURPLE, f.score_purple))
                                .unwrap_or(palette::GOLD);
                            let cols_n = if logical.x >= 680.0 { 4 } else { 2 };
                            ui.columns(cols_n, |cols| {
                                render_kpi_card(&mut cols[0], "官方分数", &format!("{:.1}", row.score), "Kills: 85 · 官方命中 168/194", pb_col);
                                render_kpi_card(&mut cols[1], "命中率", "86.4%", "遥测 168/194", palette::GREEN);
                                if cols_n == 4 {
                                    render_kpi_card(&mut cols[2], "TTK 中位数", "412 ms", "有效击杀 85", palette::ACC_CYAN);
                                    render_kpi_card(&mut cols[3], "准心速度", "22.8 °/s", "峰值 214 °/s", palette::TEXT_SECONDARY);
                                }
                            });
                            ui.add_space(10.0);
                            render_metrics(
                                ui,
                                UiLang::Zh,
                                row,
                                &mut state,
                                MetricsContext {
                                    perf_result: Some(&perf),
                                    review: Some(review),
                                    celebration: frame,
                                    ..Default::default()
                                },
                                &mut None,
                            );
                        });
                    });
            }));
        }
        render_to_png(&ctx, full.unwrap(), logical, zoom, palette::BG_ROOT, save_path)
            .expect("写出验证 PNG");
    };

    let main_row = mk_row("f1_demo.json", "Pasu Rasp Intermediate · Voltaic S5", total_score as f32);
    let long_row = mk_row(
        "long.json",
        "1w4ts Reload Multi-Angle Precision Tracking Endurance Benchmark v3.2",
        total_score as f32,
    );

    // 1. 静态常规视图（含制胜赛段与突破卡）
    let normal_review = mk_review(24, false, true, true);
    capture_scene("normal", Vec2::new(1360.0, 860.0), 1.0, false, &main_row, &normal_review, None, &out_root.join("history_f1_normal.png"));

    // 2. 冷启动 0 局与 2 局
    let cold0 = mk_review(0, false, false, false);
    capture_scene("cold0", Vec2::new(1360.0, 820.0), 1.0, false, &main_row, &cold0, None, &out_root.join("history_cold_start_0.png"));
    let cold2 = mk_review(2, false, true, false);
    capture_scene("cold2", Vec2::new(1360.0, 820.0), 1.0, false, &main_row, &cold2, None, &out_root.join("history_cold_start_2.png"));

    // 3. 窄窗 900×640 + 1.35x 缩放 + 长场景名
    capture_scene("narrow", Vec2::new(900.0, 640.0), 1.35, false, &long_row, &normal_review, None, &out_root.join("history_narrow_135x.png"));

    // 4. 关闭动效后的静态 ALL PURPLE
    let ap_review = mk_review(24, true, true, true);
    capture_scene("motion_off", Vec2::new(1360.0, 860.0), 1.0, false, &main_row, &ap_review, None, &out_root.join("history_all_purple_static.png"));

    // 5. 普通 PB 动画关键帧 + 20fps GIF 帧序列（0.00..=2.65s）
    let pb_dir = out_root.join("pb_frames");
    std::fs::create_dir_all(&pb_dir).unwrap();
    let pb_play = CelebrationPlayback::start_at(main_row.id.clone(), CelebrationMode::PersonalBest, 10.0);
    for (idx, step) in (0..=27).enumerate() {
        let t = step as f64 * 0.10;
        let f = pb_play.sample(10.0 + t);
        let p = pb_dir.join(format!("frame_{idx:02}.png"));
        capture_scene("pb", Vec2::new(1240.0, 880.0), 1.0, true, &main_row, &normal_review, Some(&f), &p);
        if matches!(step, 2 | 7 | 15 | 22 | 26) {
            std::fs::copy(&p, out_root.join(format!("pb_key_{:03}ms.png", (t * 1000.0).round() as u32))).unwrap();
        }
    }

    // 6. ALL PURPLE 动画关键帧 + 20fps GIF 帧序列（0.00..=3.45s）
    let ap_dir = out_root.join("all_purple_frames");
    std::fs::create_dir_all(&ap_dir).unwrap();
    let ap_play = CelebrationPlayback::start_at(main_row.id.clone(), CelebrationMode::AllPurple, 10.0);
    for (idx, step) in (0..=35).enumerate() {
        let t = step as f64 * 0.10;
        let f = ap_play.sample(10.0 + t);
        let p = ap_dir.join(format!("frame_{idx:02}.png"));
        capture_scene("ap", Vec2::new(1240.0, 880.0), 1.0, true, &main_row, &ap_review, Some(&f), &p);
        if matches!(step, 2 | 4 | 7 | 10 | 15 | 29 | 34) {
            std::fs::copy(&p, out_root.join(format!("all_purple_key_{:03}ms.png", (t * 1000.0).round() as u32))).unwrap();
        }
    }

    println!("F1 visual verification assets written to {}", out_root.display());
}

#[test]
#[ignore = "生成得分曲线双模式 4 张必需验收截图 + 1s 极短区间核验图到 KVK_DUAL_MODE_DIR"]
fn generate_dual_mode_verification() {
    use crate::collector::perf_watcher::{PerfDecodedRun, PerfSecondBucket};
    use crate::gui::motion;
    use crate::gui::official_detail::{render_metrics, MetricsContext, PerfCurveUiState};
    use crate::gui::official_history::{
        DisplaySourceBadge, HistoryRunRow, RunCapabilities, RunEvidence, RunId,
    };
    use crate::gui::score_sectors::{
        local_pace::{LocalPacePoint, LocalPaceReason},
        progress::ProgressReport,
        Calibration, Highlight, HighlightKind, Pace, Record, Review, Sector, Stint,
    };
    use crate::gui::screenshot::render_to_png;
    use crate::gui::settings::ScoreCurveMode;
    use std::path::Path;

    let out_root = std::env::var("KVK_DUAL_MODE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("kovaaks_dual_mode_verify"));
    std::fs::create_dir_all(&out_root).expect("创建验证目录");

    // 60 秒真实感曲线
    let timeline: Vec<PerfSecondBucket> = (0..60u32)
        .map(|s| {
            let delta = match s {
                0..=11 => 1.9 + ((s % 3) as f32) * 0.15,
                12..=19 => 2.5 + ((s % 2) as f32) * 0.2,
                20..=27 => 1.6 + ((s % 3) as f32) * 0.12,
                28..=43 => 3.2 + ((s % 4) as f32) * 0.22,
                44..=51 => 2.2 + ((s % 3) as f32) * 0.15,
                _ => 2.7 + ((s % 2) as f32) * 0.25,
            };
            let fired = 3 + (s % 2);
            let hit = if (28..=43).contains(&s) { fired } else { fired.saturating_sub(s % 2) };
            let missed = fired.saturating_sub(hit);
            PerfSecondBucket {
                sec: s,
                shots_fired: fired,
                shots_hit: hit,
                shots_missed: missed,
                accuracy_pct: if fired > 0 { Some(hit as f32 / fired as f32 * 100.0) } else { None },
                kills: if s % 2 == 0 { 1 } else { 0 },
                score_delta: delta,
            }
        })
        .collect();
    let total_score: f64 = timeline.iter().map(|b| f64::from(b.score_delta)).sum();
    let total_fired: u32 = timeline.iter().map(|b| b.shots_fired).sum();
    let total_hit: u32 = timeline.iter().map(|b| b.shots_hit).sum();
    let s1_pts: f64 = timeline[0..20].iter().map(|b| f64::from(b.score_delta)).sum();
    let s2_pts: f64 = timeline[20..40].iter().map(|b| f64::from(b.score_delta)).sum();
    let s3_pts: f64 = timeline[40..60].iter().map(|b| f64::from(b.score_delta)).sum();

    let chart_bins: std::sync::Arc<[crate::collector::perf_watcher::PerfChartBin]> = timeline
        .iter()
        .map(|b| crate::collector::perf_watcher::PerfChartBin {
            start_s: f64::from(b.sec),
            end_s: f64::from(b.sec + 1),
            fired: b.shots_fired,
            hits: b.shots_hit,
            score_delta: f64::from(b.score_delta),
            needs_verified_end: false,
        })
        .collect::<Vec<_>>()
        .into();
    let mut chart_clock = crate::collector::perf_watcher::chart_clock::PerfChartEvidence::default();
    chart_clock.bins = chart_bins;
    chart_clock.verified_end_s = Some(60.0);
    chart_clock.score_clock_ok = true;
    let perf = Ok(PerfDecodedRun {
        timeline,
        has_timed_events: true,
        time_scale: 1.0,
        score_budget: Some(60),
        score_last_tick: 59.8,
        complete_score_ticks: true,
        recorded_score: true,
        score_coverage: vec![true; 60],
        chart_clock,
        summary: crate::types::OfficialPerfSummary {
            official_score: total_score as f32,
            official_shots_fired: total_fired,
            official_shots_hit: total_hit,
            duration_sec: 60.0,
            perf_file_matched: true,
            ..Default::default()
        },
        ..Default::default()
    });

    let row = HistoryRunRow {
        id: RunId::Telemetry(PathBuf::from("dual_mode_demo.json")),
        scenario_name: "1wall 6targets small · Dual Mode QA".to_string(),
        scenario_key: "1wall 6targets small".to_string(),
        date_label: "2026-12-23 02:15".to_string(),
        date_day: "2026-12-23".to_string(),
        epoch_ms: 1_798_002_000_000,
        score: total_score as f32,
        accuracy_pct: Some(85.2),
        avg_ttk_ms: Some(430.0),
        kills_total: Some(84),
        duration_sec: Some(60.0),
        cm_per_360: Some(32.5),
        badge: DisplaySourceBadge::OfficialPerf,
        capabilities: RunCapabilities {
            summary: true,
            perf_curve: Ok(()),
            diagnostics_3d: Ok(()),
            timeline_inspector: Ok(()),
            replay_3d: Ok(()),
            compare: Ok(()),
        },
        evidence: RunEvidence::default(),
        is_empty_run: false,
        is_synthetic: false,
        telemetry_index: None,
    };

    let mk_local_pace = || -> Vec<LocalPacePoint> {
        (0..60usize)
            .map(|sec| {
                let win_start = sec.saturating_sub(2);
                let win_end = (sec + 3).min(60);
                // 刻意跨 S1/S2/S3 边界呈现真实局内波动 + 2 秒样本不足中性区（57–59s）
                let (pace, insufficient) = match sec {
                    0..=9 => (Some(Pace::Below), None),
                    10..=17 => (Some(Pace::Above), None),
                    18..=27 => (Some(Pace::Near), None),
                    28..=38 => (Some(Pace::Above), None),
                    39..=47 => (Some(Pace::Below), None),
                    48..=56 => (Some(Pace::Near), None),
                    _ => (None, Some(LocalPaceReason::InsufficientHistory)),
                };
                let prior_n = if insufficient.is_some() { 2 } else { 24 };
                LocalPacePoint {
                    sec,
                    win_start,
                    win_end,
                    current: Some(12.4),
                    mean: if insufficient.is_some() { None } else { Some(11.0) },
                    margin: 0.9,
                    prior_n,
                    pace,
                    insufficient,
                }
            })
            .collect()
    };

    let mk_review = |stint: Option<(usize, usize, f64, f64)>, with_local_pace: bool| {
        let sector = |start: usize, end: usize, cur: f64, best: f64, mean: f64, pace: Pace| Sector {
            observed: true,
            prior_n: 24,
            start,
            end,
            current: cur,
            best,
            best_at: 1_794_000_000_000,
            mean: Some(mean),
            margin: 1.8,
            record: None,
            is_pb: false,
            pace: Some(pace),
        };
        let record_stint = stint.map(|(a, b, sc, prev)| Highlight {
            kind: HighlightKind::AllTime,
            start: a,
            end: b,
            score: sc,
            reference: prev,
            at: 1_798_002_000_000,
            source: Some(Record {
                previous: prev,
                at: 1_793_940_000_000,
                attempts: 64,
            }),
            n: 24,
        });
        let highlights = record_stint.clone().into_iter().collect();
        let longest = stint.map(|(a, b, sc, prev)| Stint {
            start: a,
            end: b,
            score: sc,
            lead: sc - prev,
            at: 1_798_002_000_000,
        });
        Review {
            prior_pb_splits: [None; 3],
            overall_pb: None,
            all_purple: false,
            winning_sector: None,
            record_stint,
            local_pace: if with_local_pace { mk_local_pace() } else { Vec::new() },
            sectors: [
                sector(0, 20, s1_pts, s1_pts + 3.2, s1_pts + 2.5, Pace::Below),
                sector(20, 40, s2_pts, s2_pts + 1.8, s2_pts - 4.1, Pace::Above),
                sector(40, 60, s3_pts, s3_pts + 2.4, s3_pts + 0.4, Pace::Near),
            ],
            actual: total_score,
            theory_before: Some(total_score + 7.4),
            recent_n: 20,
            highlights,
            calibration: Calibration::Split,
            progress: ProgressReport::default(),
            prior: 24,
            longest,
        }
    };

    let capture_mode = |name: &str, mode: ScoreCurveMode, review: &Review, save_path: &Path| {
        let ctx = egui::Context::default();
        configure_visuals_and_fonts(&ctx);
        let size = Vec2::new(1180.0, 740.0);
        let mut state = PerfCurveUiState {
            mode,
            show_score: true,
            show_acc: true,
            show_best: true,
            ..Default::default()
        };
        let mut full = None;
        for step in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                time: Some(10.0 + step as f64 * 0.5),
                ..Default::default()
            };
            full = Some(ctx.run(input, |ctx| {
                motion::sync_context_config(ctx, false);
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::none()
                            .fill(palette::BG_ROOT)
                            .inner_margin(Margin::symmetric(16.0, 14.0)),
                    )
                    .show(ctx, |ui| {
                        render_metrics(
                            ui,
                            UiLang::Zh,
                            &row,
                            &mut state,
                            MetricsContext {
                                perf_result: Some(&perf),
                                review: Some(review),
                                ..Default::default()
                            },
                            &mut None,
                        );
                    });
            }));
        }
        render_to_png(&ctx, full.unwrap(), size, 1.0, palette::BG_ROOT, save_path)
            .unwrap_or_else(|e| panic!("写出 {name} 失败: {e}"));
    };

    capture_mode(
        "1_record_short_stint",
        ScoreCurveMode::Record,
        &mk_review(Some((30, 32, 7.6, 6.2)), true),
        &out_root.join("1_record_short_stint.png"),
    );
    capture_mode(
        "1b_record_1s_stint",
        ScoreCurveMode::Record,
        &mk_review(Some((31, 32, 4.1, 3.0)), true),
        &out_root.join("1b_record_1s_stint.png"),
    );
    capture_mode(
        "2_record_long_stint",
        ScoreCurveMode::Record,
        &mk_review(Some((28, 44, 56.4, 48.9)), true),
        &out_root.join("2_record_long_stint.png"),
    );
    capture_mode(
        "3_record_no_breakthrough",
        ScoreCurveMode::Record,
        &mk_review(None, true),
        &out_root.join("3_record_no_breakthrough.png"),
    );
    capture_mode(
        "4_performance_local_pace",
        ScoreCurveMode::Performance,
        &mk_review(Some((28, 44, 56.4, 48.9)), true),
        &out_root.join("4_performance_local_pace.png"),
    );

    println!("Dual-mode verification PNGs written to {}", out_root.display());
}

fn assert_roll_s2(out: &egui::FullOutput) {
    use crate::gui::f1_reveal::F1_WHITE;
    // Include both the in-run legend and the rolling dock badge, before clipping.
    for label in ["等效分数", "局部 SPM", "局部命中率", "累计命中率", "历史最高分局命中率",
        "射击频率", "视角角速度", "结算中"] {
        let (t, clip) = out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == label => Some((t, s.clip_rect)),
            _ => None,
        }).unwrap_or_else(|| panic!("missing {label}"));
        let rect = t.galley.mesh_bounds.translate(t.pos.to_vec2());
        assert!(clip.expand(1.).contains_rect(rect), "{label}: {rect:?} vs {clip:?}");
        if label == "结算中" {
            assert_eq!(t.galley.job.sections[0].format.color, F1_WHITE);
            // Upper bound for the dock's raised background plus the rolling tint.
            let bg = crate::gui::widgets::lerp_color(palette::BG_RAISED, F1_WHITE, 0.20);
            assert!(palette::wcag_contrast(F1_WHITE, bg) >= 4.5);
        }
    }
}

#[test]
fn w3_roll_s2_badge_and_legend_fit_at_large_zoom() {
    let ctx = egui::Context::default();
    configure_visuals_and_fonts(&ctx);
    let zoom = crate::gui::settings::apply_ui_font_scale_for_test(&ctx, 1.35);
    for width in [720., 840., 960.] {
        let size = Vec2::new(width / zoom - 88., 840.);
        let _ = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            ..Default::default()
        }, |_| {});
        assert_roll_s2(&crate::gui::official_detail::f1_visual_frame(&ctx, size, true));
    }
}

#[test]
#[ignore = "Manual offline PNGs under target/qa_w3_themes"]
fn generate_w3_theme_matrix_check() {
    use crate::gui::{official_detail, screenshot::render_to_png, sens_lab};
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/qa_w3_themes");
    std::fs::create_dir_all(&dir).unwrap();
    for preset in AccentPreset::ALL {
        for (suffix, pixels, narrow) in [
            ("wide", Vec2::new(1600., 1080.), false),
            ("narrow", Vec2::new(720., 1230.), true),
        ] {
            let path = |scene: &str| dir.join(format!("{preset:?}_{scene}_{suffix}_135x.png"));
            let zoom = 1.35;
            let size = pixels / zoom;
            let input = || egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                ..Default::default()
            };
            let context = || {
                let ctx = setup(preset);
                crate::gui::settings::apply_ui_font_scale_for_test(&ctx, zoom);
                let _ = ctx.run(input(), |_| {});
                assert!((ctx.pixels_per_point() - zoom).abs() < 0.001);
                ctx
            };
            let ctx = context();
            let out = official_detail::f1_visual_frame(&ctx, size, true);
            assert_roll_s2(&out);
            render_to_png(&ctx, out, size, zoom, palette::BG_ROOT, &path("F1_RollS2")).unwrap();
            phase2_rating_png(&context(), &path("Rating_V2"), size, narrow);

            // Real scrollable page including export actions, then a populated V2 fit.
            let ctx = context();
            let mut state = sens_lab::SensLabState::default();
            let mut page = || ctx.run(input(), |ctx| {
                sens_lab::render_unindexed_page(
                    ctx, UiLang::Zh, &dir, &[], None, 800, "Valorant", 103.,
                    "", "轻量对称", "布垫", "", "", &mut state,
                );
            });
            let _ = page();
            let out = page();
            assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t)
                if t.galley.text().contains("导出客观 AI 裁判包"))));
            render_to_png(&ctx, out, size, zoom, palette::BG_ROOT, &path("SensLab_V2_export")).unwrap();

            let ctx = context();
            let out = ctx.run(input(), |ctx| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().fill(palette::BG_ROOT).inner_margin(Margin::symmetric(18., 14.)))
                    .show(ctx, |ui| phase2_sens::render(ui, narrow));
            });
            render_to_png(&ctx, out, size, zoom, palette::BG_ROOT, &path("SensLab_V2")).unwrap();
            for scene in ["F1_RollS2", "Rating_V2", "SensLab_V2", "SensLab_V2_export"] {
                let png = std::fs::read(path(scene)).unwrap();
                assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
                assert_eq!(&png[16..20], &(pixels.x as u32).to_be_bytes());
                assert_eq!(&png[20..24], &(pixels.y as u32).to_be_bytes());
            }
        }
    }
}

// Exercise the actual period loader, frozen anchors and rating page. All files
// belong to this test's temporary directory. No history directory is scanned.
fn phase2_rating_png(ctx: &egui::Context, path: &std::path::Path, size: Vec2, narrow: bool) {
    use crate::gui::{data::format_epoch_ms_date_local, pages};
    use crate::types::AiCoachSessionReport;
    use std::time::{Duration, Instant};

    let tmp = crate::temp_util::StagingTempDir::with_prefix("phase2-rating-").unwrap();
    let mut entries = Vec::new();
    let scenarios = ["Static", "Pasu", "SmoothSphere", "Target Switching", "Beam switching"];
    for (kind, name) in scenarios.iter().enumerate().take(if narrow { 3 } else { 5 }) {
        for map in 1..=2 {
            // Four baseline days, then six days of independent observations.
            for day in 0..10 {
                for run in 0..3 {
                    let mut r = AiCoachSessionReport::default();
                    let ms = 1_770_000_000_000u64 + day * 86_400_000 + entries.len() as u64 * 1000;
                    let mut entry = pages::mk_day_entry(&format_epoch_ms_date_local(ms));
                    entry.path = tmp.path().join(format!("{ms}.json"));
                    entry.epoch_ms = ms;
                    entry.timestamp_utc = ms.to_string();
                    entry.scenario_name = format!("{name} {map}");
                    entry.scenario_hash = format!("qa-map-{kind}-{map}");
                    let meta = &mut r.session_meta;
                    meta.scenario_name.clone_from(&entry.scenario_name);
                    meta.scenario_hash.clone_from(&entry.scenario_hash);
                    meta.timestamp_utc.clone_from(&entry.timestamp_utc);
                    meta.duration_sec = 60.;
                    let ic = &mut meta.integrity_check;
                    let gain = if day < 4 { 0 } else { [10, 4, 6, 2, 8][kind] };
                    let hits = 70 + gain + run + (day % 3) as u32;
                    ic.telemetry_shots_fired = 100;
                    ic.official_shots_fired = 100;
                    ic.telemetry_shots_hit = hits;
                    ic.official_shots_hit = hits;
                    ic.official_score = hits as f32;
                    ic.analyzed_frame_span_sec = Some(60.);
                    r.overall_summary.accuracy_pct = hits as f32;
                    r.flick_kinetics.total_flicks_analyzed = 80;
                    r.flick_kinetics.avg_flick_angle_deg = 10.;
                    let landing = &mut r.flick_kinetics.initial_landing_classification_pct;
                    landing.on_target_initial = hits as f32;
                    landing.overshoot = 100. - hits as f32;
                    if matches!(kind, 2 | 4) {
                        r.is_beam_tracking_session = true;
                        let t = &mut r.tracking_analysis;
                        t.applicable = true;
                        t.observed_ms = 45_000.;
                        t.time_on_target_pct = hits as f32;
                        t.cross_track_observed_sec = 20.;
                        t.cross_track_rmse_r = 0.1;
                        t.reversal_count = 20;
                        t.reactive_count = 16;
                        t.reacquisition_count = 10;
                        t.avg_reacquisition_ms = 140. - gain as f32 * 2.;
                        t.reversal_reaction_latency_ms_avg = 155. - gain as f32;
                    }
                    if kind >= 3 {
                        r.overall_summary.kills_total = 30 + gain;
                        r.target_switching.avg_path_efficiency_ratio = 0.92;
                        r.target_switching.avg_overkill_stop_delay_ms = 24.;
                    }
                    std::fs::write(&entry.path, serde_json::to_vec(&r).unwrap()).unwrap();
                    entries.push(entry);
                }
            }
        }
    }
    let mut state = pages::RatingUiState::default();
    state.scope = pages::RatingTimeScope::AllTime;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let out = ctx.run(egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), ..Default::default()
        }, |ctx| {
            pages::render_rating_page(ctx, UiLang::Zh, &entries, None, None, None,
                "", tmp.path(), None, &mut state, &mut None);
        });
        let labels = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(t) => Some(t.galley.text()),
            _ => None,
        }).collect::<Vec<_>>().join(" ");
        if labels.contains("能力雷达图") {
            assert!(labels.contains(if narrow { "4/6" } else { "6/6" }), "{labels}");
            assert_eq!(labels.contains("总分暂不评估"), narrow, "{labels}");
            assert!(narrow || labels.contains("/100"), "{labels}");
            for s in &out.shapes {
                if let egui::Shape::Text(t) = &s.shape {
                    if t.galley.text().contains("总分暂不评估") || t.galley.text().ends_with("/100")
                        || t.galley.text().starts_with("时长 ") {
                        let rect = t.galley.mesh_bounds.translate(t.pos.to_vec2());
                        assert!(s.clip_rect.expand(1.).contains_rect(rect), "rating badge {rect:?} vs {:?}", s.clip_rect);
                    }
                }
            }
            crate::gui::screenshot::render_to_png(ctx, out, size, ctx.pixels_per_point(), palette::BG_ROOT, path).unwrap();
            break;
        }
        assert!(Instant::now() < deadline, "rating worker timed out: {labels}");
        std::thread::sleep(Duration::from_millis(15));
    }
}

// SensLab's estimator and chart are private siblings. Compile the same source
// modules together for the gallery, without exposing them in the application.
#[path = "sens_lab"]
#[allow(dead_code, clippy::duplicate_mod, reason = "compile private sens_lab siblings in test gallery without widening production visibility")]
mod phase2_sens {
    use super::{egui, UiLang};
    use crate::collector::sensitivity::SensScale;
    use crate::gui::data::{parse_timestamp_utc_to_epoch_ms, SessionSummaryEntry};
    use crate::types::{AiCoachSessionReport, SensitivityMeta};
    use std::{ops::RangeInclusive, path::PathBuf, sync::atomic::AtomicBool};
    mod buckets;
    mod cards;
    mod charts;
    mod confidence;
    mod diagnosis;
    mod experiment;
    mod loss;
    mod math;
    mod robust_fit;
    use buckets::CachedSensRun;
    use math::{SensBucketMetrics, TargetGameProfile, CLUSTER_TOL_CM};

    fn help_marker(ui: &mut egui::Ui, _: UiLang, term: &str) {
        crate::gui::glossary::help_marker(ui, term);
    }

    pub(super) fn render(ui: &mut egui::Ui, narrow: bool) {
        // Same interleaved passes as S18. Only the location of the loss
        // minimum varies between passes in the wide-interval case.
        let mut runs = Vec::new();
        for (pass, shift) in (if narrow { [-0.08, -0.08, 0., 0.08, 0.08, 0.] } else { [0.; 6] }).into_iter().enumerate() {
            for pos in 0..5 {
                let j = [0, -1, 1, -2, 2][(pos+pass)%5];
                let x = 0.1 * f64::from(j);
                let cm = 40. * x.exp();
                let y = 0.2 + 8. * (x - shift).powi(2);
                // Distinguish both paths in the crossover chart while preserving
                // the same weighted landing loss at each physical step.
                let over = 50. * y - 0.85 * 45. * x;
                let under = 50. * y + 1.15 * 45. * x;
                for _ in 0..3 {
                    runs.push(CachedSensRun {
                        epoch_ms: 1_795_900_000_000 + 60_000 * runs.len() as u64,
                        has_recorded_start: true,
                        scenario_name: "Static".into(),
                        calibration: Some(SensitivityMeta {
                            cm_per_360: cm as f32, dpi: 800, sens_scale: "cm360".into(),
                            ..Default::default()
                        }),
                        fov: 103.,
                        cm_per_360: Some(cm),
                        accuracy_pct: 90.,
                        official_score: 100.,
                        on_target_initial_pct: 100. - over - under,
                        overshoot_pct: over,
                        undershoot_pct: under,
                        micro_corr_ms: 150. * y,
                        click_drift_norm: 0.15 * y,
                        tremor_8_25hz_ratio: 0.12 * y,
                        ldlj: -14.,
                        empirical_r2: 0.996,
                        ..Default::default()
                    });
                }
            }
        }
        let plan = [0, -1, 1, -2, 2].map(|j| 40. * (0.1 * f64::from(j)).exp());
        let exp = experiment::Experiment::new(&runs.iter().collect::<Vec<_>>(), Some(&plan));
        let profile = TargetGameProfile::TacticalFlick;
        let pending = confidence::SensRecommendation::pending(&exp, &[40.], profile);
        let model = confidence::estimate(&exp, profile, 40., pending, &AtomicBool::new(false));
        let (lo, hi) = model.evidence.confidence_interval_cm.unwrap();
        assert_eq!((hi - lo) / 40. > 0.12, narrow);
        assert_eq!(model.curve.is_none(), narrow);
        assert_eq!(model.hero.optimal_cm.is_none(), narrow);
        if let Some(curve) = &model.curve {
            let minimum = curve.measured.iter().min_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
            assert!((minimum.0 - model.hero.optimal_cm.unwrap()).abs() < 0.1);
            assert_eq!(model.evidence.status, confidence::SensEstimateStatus::Confirmed);
        }
        let lang = UiLang::Zh;
        let scale = SensScale::Valorant;
        let diag = diagnosis::describe(&model, &exp.buckets, 40.);
        cards::render_silent_diagnosis_card(ui, lang, &diag, cards::DiagnosisInputs {
            scale, dpi: 800., fov: 103., mouse_summary: "轻量对称", mousepad_summary: "布垫",
        });
        ui.add_space(12.);
        cards::render_verdict_banner(ui, lang, &model, scale, 800., 103., 40.);
        ui.add_space(12.);
        charts::render_sensitivity_charts(ui, lang, &exp.buckets, &model);
    }
}

#[test]
#[ignore = "Manual offline PNGs under target/qa_visual_w2"]
fn generate_phase2_v2_visual_check() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/qa_visual_w2");
    std::fs::create_dir_all(&dir).unwrap();
    for (narrow, size, suffix) in [
        (false, Vec2::new(1280., 800.), "desktop_zh"),
        (true, Vec2::new(720., 900.), "abstain_narrow"),
    ] {
        let rating = dir.join(format!("rating_v2_{suffix}.png"));
        let sens = dir.join(format!("senslab_v2_{suffix}.png"));
        phase2_rating_png(&setup(AccentPreset::AppleBlue), &rating, size, narrow);
        let ctx = setup(AccentPreset::AppleBlue);
        capture(&ctx, size, palette::BG_ROOT, &sens, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::none().fill(palette::BG_ROOT).inner_margin(Margin::symmetric(18., 14.)))
                .show(ctx, |ui| phase2_sens::render(ui, narrow));
        }).unwrap();
        for path in [rating, sens] {
            let png = std::fs::read(&path).unwrap();
            assert!(png.len() > 20_000);
            assert_eq!(&png[16..20], &(size.x as u32).to_be_bytes());
            assert_eq!(&png[20..24], &(size.y as u32).to_be_bytes());
        }
    }
}
