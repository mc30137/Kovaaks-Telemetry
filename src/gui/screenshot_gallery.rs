//! 设计系统截图画廊（仅测试期编译，`src/gui/screenshot_gallery.rs`）。
//!
//! 直接调用**真实的** `widgets.rs` / `app.rs` 组件代码（导航项、历史对局行、
//! KPI 卡、区块卡、内嵌块、分段滑块、提示块、迷你折线图），
//! 通过 `screenshot.rs` 的无头光栅器输出 PNG 到 `docs/screenshots/`。
//!
//! 运行方式：`cargo test --lib screenshot_gallery -- --nocapture`

#![cfg(test)]
#![allow(float_literal_f32_fallback)]

use std::path::PathBuf;

use eframe::egui::{self, Margin, RichText, Stroke, Vec2};

use crate::gui::app::{
    category_accent_color, render_category_filter_chip, render_session_list_row,
};
use crate::gui::data::ScenarioCategory;
use crate::gui::i18n::UiLang;
use crate::gui::screenshot::{capture, screenshot_dir};
use crate::gui::settings::{apply_accent_preset, AccentPreset, AppSettings};
use crate::gui::theme::{
    configure_visuals_and_fonts, palette, type_scale, RichTextExt,
};
use crate::gui::widgets::{
    draw_mini_line_chart, render_kpi_card, render_mini_pill, render_section_card,
    render_segmented_pill_bar, render_segmented_tab_bar, show_card, show_inset,
    show_tinted_notice,
};

fn setup(preset: AccentPreset) -> egui::Context {
    let ctx = egui::Context::default();
    let s = AppSettings {
        accent_preset: preset,
        ..Default::default()
    };
    apply_accent_preset(&s);
    configure_visuals_and_fonts(&ctx);
    ctx
}

/// 左侧一级导航栏（与 `app.rs::render_primary_nav_rail` 同一套生产组件）。
fn gallery_nav_rail(ctx: &egui::Context) {
    use crate::gui::i18n::UiLang;
    use crate::gui::nav_icons::{expanded_nav_button, nav_toggle_button, NavIcon, NAV_WIDTH_EXPANDED};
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
                expanded_nav_button(ui, icon, label, active, badge);
                ui.add_space(2.0);
            }
            ui.add_space(24.0);
            expanded_nav_button(ui, NavIcon::Settings, "设置", false, None);
        });
}

/// 历史对局二级边栏（与 `app.rs::render_left_sidebar` 同一套组件）。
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
            render_segmented_tab_bar(
                ui,
                &mut tab,
                &[
                    (0usize, "热力图"),
                    (1, "八方向"),
                    (2, "反应动力学"),
                    (3, "平滑疲劳"),
                    (4, "逐发时序"),
                    (5, "历史进化"),
                    (6, "回放"),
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
                    render_segmented_tab_bar(ui, &mut tab, &[(0usize, "热力图"), (1, "回放")]);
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
