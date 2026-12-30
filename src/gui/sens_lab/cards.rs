
use eframe::egui::{self, *};

use crate::collector::sensitivity::{format_sens_for_scale, from_cm_per_360_with_fov, SensScale};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::theme::{palette, RichTextExt};
use crate::gui::widgets::paint_specular_top;

use super::buckets::CachedSensRun;
use super::diagnosis::{SilentSensDiagnosis, SilentSensVerdictLevel};
use super::confidence::{SensEstimateStatus, SensRecommendation};

#[derive(Clone, Copy)]
pub(super) struct Calibration {
    east: f64, west: f64, n: u64,
    horizontal: f64, vertical: f64, paired: usize,
}

pub(super) fn summarize_calibration(runs: &[&CachedSensRun]) -> Calibration {
    let (mut east, mut west, mut n) = (0.0, 0.0, 0u64);
    let (mut horizontal, mut vertical, mut paired) = (0.0, 0.0, 0usize);
    for s in runs
        .iter()
        .filter(|r| !r.mid_run_changed)
        .filter_map(|r| r.calibration.as_ref())
    {
        let count = s.sensor_angle_sample_count;
        let e = s.sensor_angle_east_median_deg;
        let w = s.sensor_angle_west_median_deg;
        if e.is_finite() && w.is_finite() {
            east += f64::from(e) * f64::from(count);
            west += f64::from(w) * f64::from(count);
            n += u64::from(count);
        }
        let x = s.empirical_cm_per_360;
        let y = s.empirical_pitch_cm_per_360;
        if x.is_finite() && x > 0.0 && y.is_finite() && y > 0.0 {
            horizontal += f64::from(x);
            vertical += f64::from(y);
            paired += 1;
        }
    }
    Calibration { east, west, n, horizontal, vertical, paired }
}

#[test]
fn w6_calibration_keeps_large_counts_and_excludes_invalid_pairs() {
    let mut run = CachedSensRun {
        calibration: Some(crate::types::SensitivityMeta {
            sensor_angle_sample_count: u32::MAX,
            sensor_angle_east_median_deg: 2.,
            sensor_angle_west_median_deg: 1.,
            empirical_cm_per_360: 40.,
            empirical_pitch_cm_per_360: 40.,
            ..Default::default()
        }),
        ..Default::default()
    };
    let c = summarize_calibration(&[&run, &run]);
    assert_eq!(c.n, 2 * u64::from(u32::MAX));
    let s = run.calibration.as_mut().unwrap();
    s.sensor_angle_east_median_deg = f32::NAN;
    s.empirical_pitch_cm_per_360 = f32::INFINITY;
    let c = summarize_calibration(&[&run]);
    assert_eq!((c.n, c.paired), (0, 0));
}

pub(super) fn render_sensor_calibration(ui: &mut egui::Ui, lang: UiLang, summary: Calibration) {
    let Calibration { east, west, n, horizontal, vertical, paired } = summary;
    let calc_help = tr(
        lang,
        "• 握鼠偏斜怎么算：\n\
         只统计目标在准星正左/正右（上下夹角 ≤ 15°）且拉枪距离 ≥ 4° 的水平拉枪。\
         测量鼠标从起动到最快速度瞬间（14–95 ms）的实际发力方向与水平线的偏角（正数 = 逆时针，向右飘上/向左飘下；负数 = 顺时针）。\
         要求同局向左、向右各至少 3 次有效横拉，分别取中位数再跨局加权平均：\
         左右往同一方向斜且相差 < 3° 判定为握鼠偏斜；左右往相反方向弯且相差 ≥ 3° 判定为手腕画弧。\n\n\
         • 上下左右快慢怎么算：\n\
         每 4 帧（约 8 ms）把鼠标原始移动计数（RawInput）与游戏视角实际转角做线性回归，结合 DPI 分别算出左右与上下的真实 cm/360°（转满一圈需要划多少厘米）。\
         数值越小越快，横/纵比值接近 1.00 说明上下左右速度一致。",
        "• How Grip Tilt is calculated:\n\
         Uses only near-horizontal flicks (vertical offset ≤ 15°, distance ≥ 4°). \
         Measures the ballistic launch angle between movement onset and peak speed (14–95 ms) relative to horizontal (+ = counterclockwise: right sweeps drift up / left sweeps drift down). \
         Requires at least 3 valid sweeps in each direction within one run, taking per-direction medians and weighting across runs: same-direction tilt within 3° indicates grip/sensor rotation; opposite-direction tilt ≥ 3° indicates wrist arcing.\n\n\
         • How H/V Speed is calculated:\n\
         Regresses RawInput mouse counts against actual in-game camera yaw/pitch angles every 4 frames (~8 ms) using your DPI to measure true horizontal and vertical cm/360°. Smaller cm/360° means faster sensitivity; a ratio near 1.00 means symmetric X/Y speed.",
    );

    crate::gui::widgets::show_card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "握鼠偏斜与上下左右快慢",
                    "Grip Tilt & Horizontal/Vertical Speed",
                ))
                .size(14.5)
                .bold()
                .color(palette::TEXT_PRIMARY),
            );
            crate::gui::glossary::help_badge_tooltip(ui, calc_help);
        });
        ui.add_space(6.0);

        let draw_grip_block = |ui: &mut egui::Ui, min_h: Option<f32>| -> (egui::Response, f32) {
            crate::gui::widgets::show_inset_aligned(ui, min_h, |ui| {
                ui.label(
                    RichText::new(tr(lang, "握鼠有没有拿歪？", "Is your grip tilted?"))
                        .size(12.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                if n > 0 {
                    let east = east / n as f64;
                    let west = west / n as f64;
                    let bias = (east + west) * 0.5;
                    let w = ui.available_width().min(260.0);
                    let (rect, _) =
                        ui.allocate_exact_size(Vec2::new(w, 66.0), egui::Sense::hover());
                    let mid = rect.center();
                    for x in (2..w as i32 - 4).step_by(8) {
                        let p = egui::pos2(rect.left() + x as f32, mid.y);
                        ui.painter().line_segment(
                            [p, p + Vec2::new(4.0, 0.0)],
                            Stroke::new(1.0, palette::TEXT_MUTED),
                        );
                    }
                    for (angle, sign, color) in
                        [(east, 1.0, palette::accent()), (west, -1.0, palette::AMBER)]
                    {
                        let rad = angle.to_radians();
                        ui.painter().arrow(
                            mid,
                            Vec2::new(rad.cos() as f32, -rad.sin() as f32) * sign * (w * 0.45).min(56.0),
                            Stroke::new(2.5, color),
                        );
                    }
                    let dir_e = if east > 0.3 {
                        tr(lang, "偏上", "up")
                    } else if east < -0.3 {
                        tr(lang, "偏下", "down")
                    } else {
                        tr(lang, "平直", "flat")
                    };
                    let dir_w = if west > 0.3 {
                        tr(lang, "偏下", "down")
                    } else if west < -0.3 {
                        tr(lang, "偏上", "up")
                    } else {
                        tr(lang, "平直", "flat")
                    };
                    ui.label(
                        RichText::new(match lang {
                            UiLang::Zh => format!(
                                "向右拉：{dir_e} ({east:+.1}°) · 向左拉：{dir_w} ({west:+.1}°) · 共 {n} 次横拉"
                            ),
                            UiLang::En => format!(
                                "Right: {dir_e} ({east:+.1}°) · Left: {dir_w} ({west:+.1}°) · {n} sweeps"
                            ),
                        })
                        .size(12.0)
                        .color(palette::TEXT_SECONDARY),
                    );
                    if east * west < 0.0 && (east - west).abs() >= 3.0 {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "你左右横拉时像雨刮器一样带了弧度（主要是手腕在拐弯），不是鼠标拿歪了。可以先练着用小臂平推，不用改鼠标驱动里的角度补偿。",
                                "Your left/right sweeps arc like a windshield wiper (wrist pivot), not a tilted mouse. Try sweeping with your forearm and leave driver rotation unchanged.",
                            ))
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                        );
                    } else if (east - west).abs() >= 3.0
                        || (east * west <= 0.0 && east.abs().max(west.abs()) >= 1.8)
                    {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "向左拉和向右拉歪的程度不太一致，目前不好下定论；再多打几局左右横拉项目后再看会更准。",
                                "Left and right tilts don't match closely yet; play a few more horizontal runs for a clear reading.",
                            ))
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                        );
                    } else if east * west > 0.0 && bias.abs() >= 1.8 {
                        let tilt_desc = if bias > 0.0 {
                            tr(
                                lang,
                                "逆时针偏斜：向右拉容易往上飘、向左拉容易往下掉",
                                "counterclockwise tilt: right sweeps drift up, left sweeps drift down",
                            )
                        } else {
                            tr(
                                lang,
                                "顺时针偏斜：向右拉容易往下掉、向左拉容易往上飘",
                                "clockwise tilt: right sweeps drift down, left sweeps drift up",
                            )
                        };
                        ui.label(
                            RichText::new(match lang {
                                UiLang::Zh => format!(
                                    "你平时握鼠标整体略微拿歪了约 {:.1}°（{tilt_desc}）。如果觉得横拉总飘，可以调正握姿，或在鼠标驱动的「传感器角度旋转」里试试 {:+.1}°。",
                                    bias.abs(),
                                    -bias
                                ),
                                UiLang::En => format!(
                                    "Your grip is consistently tilted by ~{:.1}° ({tilt_desc}). Adjust your grip or try {:+.1}° sensor rotation in your mouse driver.",
                                    bias.abs(),
                                    -bias
                                ),
                            })
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                        );
                    } else {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "横拉起步很直，握鼠角度基本端正，不用额外调驱动角度。",
                                "Your opening horizontal sweeps are straight; your grip angle is neutral.",
                            ))
                            .size(12.0)
                            .color(palette::GREEN),
                        );
                    }
                } else {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "样本还不够：需要在同一局里打出至少 3 次向左、3 次向右的水平拉枪，才能测出握鼠有没有拿歪。",
                            "Not enough samples yet: record at least 3 left and 3 right horizontal flicks in a single run.",
                        ))
                        .size(12.0)
                        .color(palette::TEXT_SECONDARY),
                    );
                }
            })
        };

        let draw_xy_block = |ui: &mut egui::Ui, min_h: Option<f32>| -> (egui::Response, f32) {
            crate::gui::widgets::show_inset_aligned(ui, min_h, |ui| {
                ui.label(
                    RichText::new(tr(lang, "上下左右一样快吗？", "Are X and Y speeds matched?"))
                        .size(12.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                if paired > 0 {
                    let x_cm = horizontal / paired as f64;
                    let y_cm = vertical / paired as f64;
                    let ratio = x_cm / y_cm;
                    ui.label(
                        RichText::new(match lang {
                            UiLang::Zh => format!(
                                "左右实测 {x_cm:.1} cm/360°  ·  上下实测 {y_cm:.1} cm/360°（横纵比 {ratio:.2}）"
                            ),
                            UiLang::En => format!(
                                "Horizontal {x_cm:.1} cm/360°  ·  Vertical {y_cm:.1} cm/360° (X/Y {ratio:.2})"
                            ),
                        })
                        .size(12.5)
                        .bold()
                        .color(palette::accent()),
                    );
                    let verdict = if (ratio - 1.0).abs() <= 0.05 {
                        tr(
                            lang,
                            "左右和上下速度基本一致，手感对称。",
                            "Horizontal and vertical speeds match closely (symmetric feel).",
                        )
                    } else if ratio > 1.05 {
                        tr(
                            lang,
                            "上下比左右更快（垂直更灵敏，cm/360° 数字越小代表划得越快）。",
                            "Vertical is faster than horizontal (smaller cm/360° = faster).",
                        )
                    } else {
                        tr(
                            lang,
                            "左右比上下更快（水平更灵敏，cm/360° 数字越小代表划得越快）。",
                            "Horizontal is faster than vertical (smaller cm/360° = faster).",
                        )
                    };
                    ui.label(
                        RichText::new(verdict)
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                    );
                } else {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "还没有同时测到上下和左右的完整滑鼠数据，打几局包含上下移动的场景就会自动算出来。",
                            "No paired horizontal & vertical speed data yet; play a few runs with vertical movement to measure both.",
                        ))
                        .size(12.0)
                        .color(palette::TEXT_SECONDARY),
                    );
                }
            })
        };

        let avail_w = ui.available_width();
        if avail_w >= 760.0 {
            let row_id = ui
                .id()
                .with(("sens_lab_grip_xy_row_h", (avail_w / 16.0).round() as i32));
            let prev_min_h = crate::gui::widgets::cached_row_min_height(ui, row_id);
            let mut max_nat = 0.0_f32;
            ui.columns(2, |cols| {
                max_nat = max_nat.max(draw_grip_block(&mut cols[0], prev_min_h).1);
                max_nat = max_nat.max(draw_xy_block(&mut cols[1], prev_min_h).1);
            });
            crate::gui::widgets::commit_row_natural_height(ui, row_id, prev_min_h, max_nat);
        } else {
            draw_grip_block(ui, None);
            ui.add_space(8.0);
            draw_xy_block(ui, None);
        }
    });
}

pub(super) struct DiagnosisInputs<'a> {
    pub(super) scale: SensScale,
    pub(super) dpi: f64,
    pub(super) fov: f64,
    pub(super) mouse_summary: &'a str,
    pub(super) mousepad_summary: &'a str,
}

pub(super) fn render_silent_diagnosis_card(
    ui: &mut egui::Ui,
    lang: UiLang,
    diag: &SilentSensDiagnosis,
    inputs: DiagnosisInputs<'_>,
) {
    let DiagnosisInputs {
        scale,
        dpi,
        fov,
        mouse_summary,
        mousepad_summary,
    } = inputs;
    let (accent, badge_txt) = match diag.level {
        SilentSensVerdictLevel::Candidate => (palette::AMBER, tr(lang, "复测", "Retest")),
        SilentSensVerdictLevel::Confirmed => (palette::GREEN, tr(lang, "已确认", "Confirmed")),
        SilentSensVerdictLevel::InsufficientData => {
            (palette::AMBER, tr(lang, "样本积累中", "Gathering Data"))
        }
    };

    let diag_resp = egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
        .rounding(crate::gui::widgets::CARD_ROUNDING)
        .inner_margin(Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                egui::Frame::none()
                    .fill(palette::tint(accent, 24))
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(6.0))
                    .inner_margin(Margin::symmetric(8.0, 3.0))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(badge_txt)
                                .size(11.5)
                                .bold()
                                .color(accent),
                        );
                    });
                ui.label(
                    RichText::new(match lang {
                        UiLang::Zh => diag.headline_zh.as_str(),
                        UiLang::En => diag.headline_en.as_str(),
                    })
                    .size(15.0)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new(format!(
                        "· {} {} ({} {} / {} {})",
                        tr(lang, "当前档计分", "Scored at base"),
                        diag.analyzed_runs,
                        tr(lang,"定位","Clicking"), diag.click_runs,
                        tr(lang,"跟枪","Tracking"), diag.tracking_runs
                    ))
                    .size(11.0)
                    .color(palette::TEXT_MUTED),
                );
            });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(14.0, 6.0);
                let cur_sens_str = from_cm_per_360_with_fov(scale, diag.current_cm_per_360, dpi, fov)
                    .map(|v| format_sens_for_scale(scale, v))
                    .unwrap_or_else(|| "—".to_string());
                ui.label(
                    RichText::new(format!(
                        "{}: {:.2} cm/360° ({} {})",
                        tr(lang, "当前基准", "Current"),
                        diag.current_cm_per_360,
                        scale.as_key().to_uppercase(),
                        cur_sens_str
                    ))
                    .size(12.5)
                    .color(palette::TEXT_SECONDARY),
                );

            });

            ui.add_space(4.0);
            ui.label(
                RichText::new(match lang {
                    UiLang::Zh => diag.action_zh.as_str(),
                    UiLang::En => diag.action_en.as_str(),
                })
                .size(12.5)
                .color(palette::TEXT_PRIMARY),
            );

            let bullets = match lang {
                UiLang::Zh => &diag.evidence_zh,
                UiLang::En => &diag.evidence_en,
            };
            if !bullets.is_empty() {
                ui.add_space(4.0);
                for line in bullets {
                    ui.label(
                        RichText::new(format!("• {}", line))
                            .size(11.5)
                            .color(palette::TEXT_SECONDARY),
                    );
                }
            }
            ui.add_space(3.0);
            ui.label(
                RichText::new(format!(
                    "{}: {} | {}: {}  ({})",
                    tr(lang, "外设参考 · 鼠标", "Gear · Mouse"),
                    mouse_summary,
                    tr(lang, "鼠标垫", "Pad"),
                    mousepad_summary,
                    tr(
                        lang,
                        "仅本地应用内静默评估，不会混入 AI 导出包",
                        "In-app silent assessment only; excluded from AI exports",
                    )
                ))
                .size(10.5)
                .color(palette::TEXT_MUTED),
            );
        });
    paint_specular_top(ui, diag_resp.response.rect);
    crate::gui::widgets::paint_left_accent_bar(ui, diag_resp.response.rect, accent);
}

/// Hero 卡头部：状态胶囊 + 一句话口径说明（结论前置，永远是用户看到的第一块信息）。
pub(super) fn render_hero_verdict_header(ui: &mut egui::Ui, lang: UiLang, state_col: Color32, state_text: &str) {
    ui.horizontal_wrapped(|ui| {
        egui::Frame::none()
            .fill(palette::tint(state_col, 24))
            .stroke(Stroke::NONE)
            .rounding(crate::gui::widgets::INSET_ROUNDING)
            .inner_margin(Margin::symmetric(8.0, 3.0))
            .show(ui, |ui| {
                ui.label(
                    RichText::new(state_text)
                        .size(11.5)
                        .bold()
                        .color(state_col),
                );
            });
        ui.label(
            RichText::new(tr(
                lang,
                "本地生物力学拟合结论 · 仅在应用内展示，不随 AI 数据导出",
                "Local biomechanical verdict · In-app only, excluded from AI exports",
            ))
            .size(11.5)
            .color(palette::TEXT_SECONDARY),
        );
    });
}

/// Hero 卡对比区单块数值：小标签 + 大数值 + 可选换算备注。
pub(super) fn render_hero_stat(
    ui: &mut egui::Ui,
    label: &str,
    value: String,
    color: Color32,
    note: Option<String>,
) {
    ui.vertical(|ui| {
        ui.label(RichText::new(label).size(10.5).color(palette::TEXT_MUTED));
        ui.add_space(2.0);
        ui.label(RichText::new(value).size(17.0).bold().color(color));
        if let Some(note) = note {
            ui.add_space(2.0);
            ui.label(
                RichText::new(note)
                    .size(10.0)
                    .color(palette::TEXT_SECONDARY),
            );
        }
    });
}

/// 把物理 cm/360° 换算成当前所选游戏比例的灵敏度文案（换算不可用时返回 `None`）。
pub(super) fn hero_sens_note(scale: SensScale, dpi: f64, fov: f64, cm: f64) -> Option<String> {
    from_cm_per_360_with_fov(scale, cm, dpi, fov).map(|s| {
        let value = format_sens_for_scale(scale, s);
        format!("{} {} · {:.0} DPI", scale.as_key().to_uppercase(), value, dpi)
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_verdict_banner(
    ui: &mut egui::Ui,
    lang: UiLang,
    model: &SensRecommendation,
    scale: SensScale,
    dpi: f64,
    fov: f64,
    base_cm: f64,
) {
    let vm=&model.hero;
    let evidence=&model.evidence;
    let fitted_buckets=evidence.eligible_buckets;
    let scored_runs=evidence.scored_runs;
    let state_col = if vm.has_sweet_spot { palette::GREEN } else { palette::AMBER };
    match (vm.has_sweet_spot,vm.optimal_cm,vm.recommended_band_cm) {
        (true,Some(optimal_cm),Some(band)) => {
            let opt_sens = from_cm_per_360_with_fov(scale, optimal_cm, dpi, fov);
            let verdict_resp = egui::Frame::none()
                .fill(palette::BG_CARD)
                .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
                .rounding(crate::gui::widgets::CARD_ROUNDING)
                .inner_margin(Margin::symmetric(14.0, 12.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let hero_badge_txt = tr(lang, "本轮局部估计 · 已独立确认", "Local estimate · Independently confirmed");
                    render_hero_verdict_header(
                        ui,
                        lang,
                        state_col,
                        hero_badge_txt,
                    );
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(18.0, 6.0);
                        ui.vertical(|ui| {
                            let opt_lbl = tr(lang, "拟合谷底灵敏度", "Fitted Valley");
                            ui.label(
                                RichText::new(opt_lbl)
                                    .size(11.0)
                                    .color(palette::TEXT_MUTED),
                            );
                            ui.label(
                                RichText::new(format!("{:.2} cm/360°", optimal_cm))
                                    .size(24.0)
                                    .bold()
                                    .color(palette::accent()),
                            );
                        });
                        if let Some(gs) = opt_sens {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "{} ({:.0} DPI)",
                                        scale.display_name(),
                                        dpi
                                    ))
                                    .size(11.0)
                                    .color(palette::TEXT_MUTED),
                                );
                                ui.label(
                                    RichText::new(format_sens_for_scale(scale, gs))
                                    .size(24.0)
                                    .bold()
                                    .color(palette::TEXT_PRIMARY),
                                );
                            });
                        }
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(tr(lang, "实用复测区间", "Retest Band"))
                                    .size(11.0)
                                    .color(palette::TEXT_MUTED),
                            );
                            ui.label(
                                RichText::new(format!("{:.2} ~ {:.2} cm", band.0, band.1))
                                    .size(18.0)
                                    .bold()
                                    .color(palette::GREEN),
                            );
                        });
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(tr(lang, "参与拟合", "Fit Coverage"))
                                    .size(11.0)
                                    .color(palette::TEXT_MUTED),
                            );
                            let coverage = match lang {
                                UiLang::Zh => format!("{fitted_buckets} 档 · {scored_runs} 局计分"),
                                UiLang::En => format!("{fitted_buckets} steps · {scored_runs} scored runs"),
                            };
                            ui.label(RichText::new(coverage).size(15.0).bold().color(palette::TEXT_PRIMARY));
                        });
                    });

                    // 参数对比区：仅提示复测范围，不把相邻档位解释为统计置信区间。
                    ui.add_space(8.0);
                    let in_band = base_cm >= band.0 && base_cm <= band.1;
                    let delta = optimal_cm - base_cm;
                    let pct = if base_cm.abs() > f64::EPSILON {
                        delta / base_cm * 100.0
                    } else {
                        0.0
                    };
                    crate::gui::widgets::show_inset(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "参数对比：当前基准 ↔ 拟合谷底（仅供复测）",
                                "Compare: Current Base ↔ Fitted Valley (Retest Only)",
                            ))
                            .size(10.5)
                            .color(palette::TEXT_MUTED),
                        );
                        ui.add_space(4.0);
                        ui.columns(3, |cols| {
                            render_hero_stat(
                                &mut cols[0],
                                tr(lang, "当前基准", "Current Base"),
                                format!("{:.2} cm/360°", base_cm),
                                if in_band {
                                    palette::GREEN
                                } else {
                                    palette::TEXT_PRIMARY
                                },
                                hero_sens_note(scale, dpi, fov, base_cm),
                            );
                            render_hero_stat(
                                &mut cols[1],
                                tr(lang, "拟合谷底", "Fitted Valley"),
                                format!("{:.2} cm/360°", optimal_cm),
                                palette::accent(),
                                hero_sens_note(scale, dpi, fov, optimal_cm),
                            );
                            render_hero_stat(
                                &mut cols[2],
                                tr(lang, "相对差值", "Delta"),
                                format!("{:+.2} cm ({:+.1}%)", delta, pct),
                                if in_band {
                                    palette::GREEN
                                } else {
                                    palette::AMBER
                                },
                                Some(
                                    if in_band {
                                        tr(lang, "位于复测范围内", "Within retest range")
                                    } else {
                                        tr(lang, "建议复测后再调整", "Retest before adjusting")
                                    }
                                    .to_string(),
                                ),
                            );
                        });
                    });

                    if let Some((lo,hi))=evidence.confidence_interval_cm {
                        let label=tr(lang,"95% 重采样区间","95% bootstrap interval");
                        ui.label(format!("{label}  {lo:.2}–{hi:.2} cm · {} {} · Bootstrap {:.1}% · {} {:.2}%",
                            evidence.effective_blocks,tr(lang,"组","blocks"),100.0*evidence.valid_fit_ratio,
                            tr(lang,"留一最大偏移","Max leave-one-out shift"),evidence.leave_one_out_shift_pct.unwrap_or_default()));
                    }
                });
            paint_specular_top(ui, verdict_resp.response.rect);
            crate::gui::widgets::paint_left_accent_bar(ui, verdict_resp.response.rect, state_col);
        }
        _ => {
            let suggested_next_cm=&model.next_probe_cm;
            let card = egui::Frame::none()
                .fill(palette::BG_CARD)
                .stroke(Stroke::new(1.0, palette::BORDER_SUBTLE))
                .rounding(crate::gui::widgets::CARD_ROUNDING)
                .inner_margin(Margin::symmetric(14.0, 12.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    render_hero_verdict_header(
                        ui,
                        lang,
                        state_col,
                        &format!(
                            "{} ({})",
                            if evidence.status == SensEstimateStatus::Candidate {
                                tr(lang,"候选复测 · 合格档数","Retest candidate · Eligible steps")
                            } else { tr(lang,"暂不推荐 · 合格档数","More testing needed · Eligible steps") },
                            fitted_buckets
                        ),
                    );
                    ui.add_space(6.0);
                    let reason_txt = tr(lang, model.reason.0, model.reason.1);
                    ui.label(
                        RichText::new(reason_txt)
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                    );

                    // 探索方向或候选复测值与五档计划的实际出场顺序分开。
                    ui.add_space(8.0);
                    crate::gui::widgets::show_inset(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "当前基准与复测参考",
                                "Baseline and retest reference",
                            ))
                            .size(10.5)
                            .color(palette::TEXT_MUTED),
                        );
                        ui.add_space(4.0);
                        ui.columns(3, |cols| {
                            render_hero_stat(
                                &mut cols[0],
                                tr(lang, "当前基准", "Current Base"),
                                format!("{:.2} cm/360°", base_cm),
                                palette::TEXT_PRIMARY,
                                hero_sens_note(scale, dpi, fov, base_cm),
                            );
                            match suggested_next_cm {
                                Some(next_cm) => {
                                    render_hero_stat(
                                        &mut cols[1],
                                        tr(lang, "复测参考", "Reference"),
                                        format!("{:.2} cm/360°", *next_cm),
                                        palette::accent(),
                                        hero_sens_note(scale, dpi, fov, *next_cm),
                                    );
                                    let delta = *next_cm - base_cm;
                                    let pct = if base_cm.abs() > f64::EPSILON {
                                        delta / base_cm * 100.0
                                    } else {
                                        0.0
                                    };
                                    render_hero_stat(
                                        &mut cols[2],
                                        tr(lang, "相对差值", "Delta"),
                                        format!("{:+.2} cm ({:+.1}%)", delta, pct),
                                        palette::AMBER,
                                        Some(
                                            tr(lang, "仅用于补足样本量", "Sample coverage only")
                                                .to_string(),
                                        ),
                                    );
                                }
                                None => {
                                    render_hero_stat(
                                        &mut cols[1],
                                        tr(lang, "复测参考", "Reference"),
                                        "—".to_string(),
                                        palette::TEXT_MUTED,
                                        None,
                                    );
                                    render_hero_stat(
                                        &mut cols[2],
                                        tr(lang, "相对差值", "Delta"),
                                        "—".to_string(),
                                        palette::TEXT_MUTED,
                                        None,
                                    );
                                }
                            }
                        });
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "复测参考仅提示探索方向，不代表最优灵敏度或本轮出场顺序。",
                                "The reference is exploratory. The practice guide shows the order for this round.",
                            ))
                            .size(10.5)
                            .color(palette::TEXT_SECONDARY),
                        );
                    });
                });
            paint_specular_top(ui, card.response.rect);
            crate::gui::widgets::paint_left_accent_bar(ui, card.response.rect, state_col);
        }

    }
}
