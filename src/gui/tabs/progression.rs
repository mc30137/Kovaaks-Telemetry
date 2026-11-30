//! Tab 6 —— 同场景跨局历史进化走势（`src/gui/tabs/progression.rs`）。

#![allow(float_literal_f32_fallback)]

use eframe::egui::{self, *};

use crate::gui::app::{TabSharedContext, TelemetryTab};
use crate::gui::comparison_insights::{
    generate_preset_conclusions_i18n, render_conclusions_card, CompareMetrics,
};
use crate::gui::data::*;
use crate::gui::i18n::{tr, UiLang};
use crate::gui::theme::palette;
use crate::gui::widgets::*;
use crate::types::*;

// ============================================================================
// Tab 6: 同场景跨局历史进化走势 (Cross-Session Progression)
// ============================================================================

pub(crate) struct ProgressionTab {
    exclude_synthetic_and_empty: bool,
    include_backfill_sessions: bool,
    max_history_runs: usize,
}

impl Default for ProgressionTab {
    fn default() -> Self {
        Self {
            exclude_synthetic_and_empty: true,
            include_backfill_sessions: true,
            max_history_runs: 20,
        }
    }
}

impl TelemetryTab for ProgressionTab {
    fn name(&self) -> &'static str {
        "历史进化"
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        report: &AiCoachSessionReport,
        ctx_state: &mut TabSharedContext<'_>,
    ) {
        let lang = ctx_state.lang;
        let is_agg = ctx_state.is_aggregated_view;
        let scenario = &report.session_meta.scenario_name;
        let base_scenario = scenario.replace("(Live Capture)", "").trim().to_string();

        ui.horizontal_wrapped(|ui| {
            ui.checkbox(
                &mut self.exclude_synthetic_and_empty,
                tr(
                    lang,
                    "排除 0 发空局与合成演示数据 (live_telemetry_verify / a8f9d2c1e4b5)",
                    "Exclude 0-shot & synthetic demo runs",
                ),
            );
            ui.checkbox(
                &mut self.include_backfill_sessions,
                tr(
                    lang,
                    "包含 RawInput 历史回填会话",
                    "Include backfilled RawInput sessions",
                ),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(tr(lang, "窗口局数:", "Window:"))
                    .size(11.5)
                    .color(palette::TEXT_SECONDARY),
            );
            for n in [10usize, 20, 35, 50] {
                let lbl = match lang {
                    UiLang::Zh => format!("近{}局", n),
                    UiLang::En => format!("{} runs", n),
                };
                if ui.selectable_label(self.max_history_runs == n, lbl).clicked() {
                    self.max_history_runs = n;
                }
            }
        });
        ui.add_space(6.0);

        // 筛选同场景对局（ctx_state.all_sessions 已按 epoch_ms 降序，取最近 N 局后按 epoch_ms 升序排列）
        let mut matched: Vec<&SessionSummaryEntry> = ctx_state
            .all_sessions
            .iter()
            .filter(|s| {
                let s_clean = s.scenario_name.replace("(Live Capture)", "");
                let same_scen = s.scenario_name == *scenario
                    || (!base_scenario.is_empty() && s_clean.trim().eq_ignore_ascii_case(&base_scenario));
                if !same_scen {
                    return false;
                }
                // 若当前选中的就是该文件，始终保留以便在图中高亮定位
                let is_cur = ctx_state
                    .current_session_path
                    .map(|p| p == s.path.as_path())
                    .unwrap_or(false);
                if is_cur {
                    return true;
                }
                if self.exclude_synthetic_and_empty && (s.is_synthetic || s.is_empty_run) {
                    return false;
                }
                if !self.include_backfill_sessions && s.is_backfill {
                    return false;
                }
                true
            })
            .take(self.max_history_runs)
            .collect();
        matched.sort_by(|a, b| {
            a.epoch_ms
                .cmp(&b.epoch_ms)
                .then_with(|| a.modified_epoch_secs.cmp(&b.modified_epoch_secs))
                .then_with(|| a.file_name.cmp(&b.file_name))
        });

        if matched.is_empty() {
            render_section_card(
                ui,
                tr(lang, "同场景跨局历史进化走势", "Cross-Session Progression"),
                |ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "尚未扫描到同场景的历史对局文件。",
                            "No historical runs found for this scenario.",
                        ))
                        .color(palette::TEXT_MUTED),
                    );
                },
            );
            return;
        }

        let current_idx = if is_agg {
            None
        } else {
            ctx_state.current_session_path.and_then(|cur| {
                matched
                    .iter()
                    .position(|s| s.path.as_path() == cur)
            })
        };

        // 顶部：本局 vs 同场景历史均值 vs 历史最佳 (PB) 对比表
        // 均值 / PB 必须排除当前局自身，否则「较均值变化」会被本局稀释
        let mut history_excl: Vec<&SessionSummaryEntry> = matched
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != current_idx)
            .map(|(_, s)| *s)
            .collect();
        if history_excl.is_empty() {
            history_excl = matched.clone();
        }
        let table_title = match (lang, is_agg) {
            (UiLang::Zh, true) => format!(
                "当前聚合均值 ({} 局) vs 同场景历史均值 vs 历史最佳 (PB)  —  {} (历史 {} 局)",
                ctx_state.aggregated_run_count,
                scenario,
                history_excl.len()
            ),
            (UiLang::En, true) => format!(
                "Aggregated Mean ({} runs) vs Scenario Avg vs PB  —  {} ({} runs)",
                ctx_state.aggregated_run_count,
                scenario,
                history_excl.len()
            ),
            (UiLang::Zh, false) => format!(
                "本局 vs 同场景历史均值 (不含本局) vs 历史最佳 (PB)  —  {} (历史 {} 局)",
                scenario,
                history_excl.len()
            ),
            (UiLang::En, false) => format!(
                "Current Run vs Scenario Avg (Excl. Self) vs PB  —  {} ({} runs)",
                scenario,
                history_excl.len()
            ),
        };
        render_section_card(ui, &table_title, |ui| {
            draw_progression_comparison_table(ui, report, &history_excl, lang, is_agg);
        });

        ui.add_space(10.0);

        // 下方：4 张跨局进化折线图（2x2），横轴使用标准化后的 MM-DD HH:MM 时间标签
        let labels: Vec<String> = matched
            .iter()
            .enumerate()
            .map(|(i, s)| format!("#{} {}", i + 1, short_mm_dd_hh_mm(&s.date_label)))
            .collect();

        let is_tracking = kpi_metric_mode(report) == KpiMetricMode::BeamTracking;
        let scores: Vec<f32> = matched.iter().map(|s| s.official_score).collect();
        let accs: Vec<f32> = matched.iter().map(|s| s.accuracy_pct).collect();
        let ttks: Vec<f32> = matched.iter().map(|s| s.avg_ttk_ms).collect();
        let streaks_sec: Vec<f32> = matched
            .iter()
            .map(|s| s.max_on_target_streak_ms / 1000.0)
            .collect();
        let ont_vals: Vec<f32> = matched.iter().map(|s| s.on_target_initial_pct).collect();
        let over_vals: Vec<f32> = matched.iter().map(|s| s.overshoot_pct).collect();

        let mut clicked_idx: Option<usize> = None;

        ui.columns(2, |cols| {
            render_section_card(
                &mut cols[0],
                tr(
                    lang,
                    "① 官方分数 (Official Score) 进化走势",
                    "1. Official Score Progression",
                ),
                |ui| {
                    if let Some(i) = draw_progression_chart(
                        ui,
                        &labels,
                        &scores,
                        None,
                        palette::GOLD,
                        palette::RED,
                        "",
                        current_idx,
                        &matched,
                        lang,
                    ) {
                        clicked_idx = Some(i);
                    }
                },
            );
            render_section_card(
                &mut cols[1],
                tr(
                    lang,
                    "② 命中率 (Accuracy %) 进化走势",
                    "2. Accuracy (%) Progression",
                ),
                |ui| {
                    if let Some(i) = draw_progression_chart(
                        ui,
                        &labels,
                        &accs,
                        None,
                        palette::GREEN,
                        palette::RED,
                        "%",
                        current_idx,
                        &matched,
                        lang,
                    ) {
                        clicked_idx = Some(i);
                    }
                },
            );
        });

        ui.add_space(10.0);

        ui.columns(2, |cols| {
            if is_tracking {
                render_section_card(
                    &mut cols[0],
                    tr(
                        lang,
                        "③ 最长不脱靶时间 (s) 进化走势",
                        "3. Max On-Target Streak (s) Progression",
                    ),
                    |ui| {
                        if let Some(i) = draw_progression_chart(
                            ui,
                            &labels,
                            &streaks_sec,
                            None,
                            palette::CYAN,
                            palette::RED,
                            "s",
                            current_idx,
                            &matched,
                            lang,
                        ) {
                            clicked_idx = Some(i);
                        }
                        if matched.iter().any(|s| s.max_on_target_streak_ms <= 0.0) {
                            ui.label(
                                RichText::new(tr(
                                    lang,
                                    "※ 0 s 点 = 旧存档未记录该字段（点击该局加载回放后将自动补算）",
                                    "* 0 s point = legacy run without cached streak (auto-backfilled on open)",
                                ))
                                .size(10.0)
                                .color(palette::TEXT_MUTED),
                            );
                        }
                    },
                );
            } else {
                render_section_card(
                    &mut cols[0],
                    tr(
                        lang,
                        "③ 平均 TTK (Avg TTK ms) 进化走势",
                        "3. Avg TTK (ms) Progression",
                    ),
                    |ui| {
                        if let Some(i) = draw_progression_chart(
                            ui,
                            &labels,
                            &ttks,
                            None,
                            palette::CYAN,
                            palette::RED,
                            "ms",
                            current_idx,
                            &matched,
                            lang,
                        ) {
                            clicked_idx = Some(i);
                        }
                        if matched
                            .iter()
                            .any(|s| !ttk_sample_valid(s.avg_ttk_ms, s.kills_total))
                        {
                            ui.label(
                                RichText::new(tr(
                                    lang,
                                    "※ 0 ms 点 = 该局 0 击杀（无 TTK 样本），不代表 0ms 击杀",
                                    "* 0 ms point = 0 kills (no TTK samples)",
                                ))
                                .size(10.0)
                                .color(palette::TEXT_MUTED),
                            );
                        }
                    },
                );
            }
            render_section_card(
                &mut cols[1],
                tr(
                    lang,
                    "④ 一步到位率 (绿) vs 过冲率 (红) 进化走势",
                    "4. On-Target % (Green) vs Overshoot % (Red)",
                ),
                |ui| {
                    if let Some(i) = draw_progression_chart(
                        ui,
                        &labels,
                        &ont_vals,
                        Some(&over_vals),
                        palette::GREEN,
                        palette::RED,
                        "%",
                        current_idx,
                        &matched,
                        lang,
                    ) {
                        clicked_idx = Some(i);
                    }
                },
            );
        });

        if matched.len() >= 2 {
            let (base_metrics, cur_metrics) =
                CompareMetrics::pair_from_report_and_history(report, &history_excl);
            let conclusions =
                generate_preset_conclusions_i18n(&base_metrics, &cur_metrics, lang);
            let prog_subtitle = if lang == UiLang::Zh {
                format!(
                    "{} vs 同场景历史均值 ({} 局)",
                    if is_agg { "当前聚合均值" } else { "本局" },
                    history_excl.len()
                )
            } else {
                format!(
                    "{} vs Scenario Avg ({} runs)",
                    if is_agg {
                        "Aggregated Mean"
                    } else {
                        "Current Run"
                    },
                    history_excl.len()
                )
            };
            ui.add_space(10.0);
            render_conclusions_card(
                ui,
                &conclusions,
                lang,
                Some(&prog_subtitle),
                "progression_comparison_insights_scroll",
            );
        }

        if let Some(idx) = clicked_idx {
            if let Some(entry) = matched.get(idx) {
                *ctx_state.requested_session_path = Some(entry.path.clone());
            }
        }
    }
}

fn draw_progression_comparison_table(
    ui: &mut egui::Ui,
    report: &AiCoachSessionReport,
    history: &[&SessionSummaryEntry],
    lang: UiLang,
    is_agg: bool,
) {
    let n = history.len() as f32;
    let avg_score = history.iter().map(|s| s.official_score).sum::<f32>() / n;
    let pb_score = history
        .iter()
        .map(|s| s.official_score)
        .fold(f32::NEG_INFINITY, f32::max);

    let avg_acc = history.iter().map(|s| s.accuracy_pct).sum::<f32>() / n;
    let pb_acc = history
        .iter()
        .map(|s| s.accuracy_pct)
        .fold(f32::NEG_INFINITY, f32::max);

    // TTK 仅统计含击杀样本的对局：0 击杀局（avg_ttk_ms == 0.0）不得计入均值 / PB
    let ttk_hist = history_ttk_values(history);
    let avg_ttk = if ttk_hist.is_empty() {
        f32::NAN
    } else {
        ttk_hist.iter().sum::<f32>() / ttk_hist.len() as f32
    };
    let pb_ttk = ttk_hist.iter().copied().fold(f32::INFINITY, f32::min);

    let avg_over = history.iter().map(|s| s.overshoot_pct).sum::<f32>() / n;
    let pb_over = history
        .iter()
        .map(|s| s.overshoot_pct)
        .fold(f32::INFINITY, f32::min);

    let avg_ont = history.iter().map(|s| s.on_target_initial_pct).sum::<f32>() / n;
    let pb_ont = history
        .iter()
        .map(|s| s.on_target_initial_pct)
        .fold(f32::NEG_INFINITY, f32::max);

    let avg_ldlj = history.iter().map(|s| s.ldlj).sum::<f32>() / n;
    let pb_ldlj = history
        .iter()
        .map(|s| s.ldlj)
        .fold(f32::NEG_INFINITY, f32::max);

    let avg_eff = history.iter().map(|s| s.path_eff_pct).sum::<f32>() / n;
    let pb_eff = history
        .iter()
        .map(|s| s.path_eff_pct)
        .fold(f32::NEG_INFINITY, f32::max);

    let cur_score = report.session_meta.integrity_check.official_score;
    let cur_acc = report.overall_summary.accuracy_pct;
    let cur_ttk = report.overall_summary.avg_ttk_ms;
    let cur_over = report
        .flick_kinetics
        .initial_landing_classification_pct
        .overshoot;
    let cur_ont = report
        .flick_kinetics
        .initial_landing_classification_pct
        .on_target_initial;
    let cur_ldlj = report.smoothness_and_mechanics.log_dimensionless_jerk_avg;
    let cur_eff = report.target_switching.avg_path_efficiency_ratio * 100.0;

    let is_tracking = kpi_metric_mode(report) == KpiMetricMode::BeamTracking;
    let cur_ttk_ok = ttk_sample_valid(
        report.overall_summary.avg_ttk_ms,
        report.overall_summary.kills_total,
    );

    let streak_hist: Vec<f32> = history
        .iter()
        .filter(|s| s.max_on_target_streak_ms > 0.0)
        .map(|s| s.max_on_target_streak_ms / 1000.0)
        .collect();
    let avg_streak_sec = if streak_hist.is_empty() {
        f32::NAN
    } else {
        streak_hist.iter().sum::<f32>() / streak_hist.len() as f32
    };
    let pb_streak_sec = streak_hist.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let cur_streak_sec = report.tracking_analysis.max_on_target_streak_ms.max(0.0) / 1000.0;

    // (指标名, 本局, 均值, PB, 单位, 越高越好, 是否有有效样本)
    let mut rows: Vec<(&str, f32, f32, f32, &str, bool, bool)> = vec![
        ("Official Score", cur_score, avg_score, pb_score, "", true, true),
        ("Accuracy", cur_acc, avg_acc, pb_acc, "%", true, true),
    ];
    if is_tracking {
        rows.push((
            tr(lang, "最长不脱靶时间", "Max On-Target Streak"),
            cur_streak_sec,
            avg_streak_sec,
            pb_streak_sec,
            " s",
            true,
            cur_streak_sec > 0.0 && !streak_hist.is_empty(),
        ));
    } else {
        rows.push((
            "Avg TTK",
            cur_ttk,
            avg_ttk,
            pb_ttk,
            " ms",
            false,
            cur_ttk_ok && !ttk_hist.is_empty(),
        ));
    }
    if !is_tracking {
        rows.push(("Overshoot", cur_over, avg_over, pb_over, "%", false, true));
        rows.push(("On-Target Initial", cur_ont, avg_ont, pb_ont, "%", true, true));
    }
    rows.push((
        tr(lang, "LDLJ (平滑度)", "LDLJ (Smoothness)"),
        cur_ldlj,
        avg_ldlj,
        pb_ldlj,
        "",
        true,
        true,
    ));
    if !is_tracking {
        rows.push(("Path Efficiency", cur_eff, avg_eff, pb_eff, "%", true, true));
    }

    let cur_col_hdr = if is_agg {
        tr(lang, "当前均值", "Current Mean")
    } else {
        tr(lang, "本局表现", "Current Run")
    };

    egui::Grid::new("progression_pb_table")
        .striped(true)
        .spacing([22.0, 6.0])
        .show(ui, |ui| {
            for h in [
                tr(lang, "核心指标", "Core Metric"),
                cur_col_hdr,
                tr(lang, "历史均值", "Hist Avg"),
                tr(lang, "较均值变化", "Delta vs Avg"),
                tr(lang, "历史最佳 (PB)", "Personal Best"),
            ] {
                ui.label(RichText::new(h).size(11.5).strong().color(palette::CYAN));
            }
            ui.end_row();

            for (name, cur, avg, pb, unit, higher_is_better, available) in rows {
                if !available {
                    // 无有效样本：全部显示「—」，既不参与均值，也不参与 PB 判定
                    ui.label(RichText::new(name).strong().color(palette::TEXT_PRIMARY));
                    ui.label(RichText::new("—").strong().color(palette::TEXT_MUTED));
                    ui.label(
                        RichText::new(if is_tracking {
                            tr(lang, "—（暂无历史样本）", "— (no samples)")
                        } else {
                            tr(lang, "—（0 击杀局不计入）", "— (0-kill excluded)")
                        })
                        .color(palette::TEXT_MUTED),
                    );
                    ui.label(RichText::new("—").color(palette::TEXT_MUTED));
                    ui.label(RichText::new("—").strong().color(palette::TEXT_MUTED));
                    ui.end_row();
                    continue;
                }
                let delta = cur - avg;
                let improved = if higher_is_better {
                    delta >= 0.0
                } else {
                    delta <= 0.0
                };
                let is_pb = if higher_is_better {
                    cur >= pb - 1e-4
                } else {
                    cur <= pb + 1e-4
                };

                ui.label(RichText::new(name).strong().color(palette::TEXT_PRIMARY));
                ui.label(
                    RichText::new(format!("{:.2}{}", cur, unit))
                        .strong()
                        .color(if is_pb {
                            palette::GOLD
                        } else {
                            palette::TEXT_PRIMARY
                        }),
                );
                ui.label(
                    RichText::new(format!("{:.2}{}", avg, unit)).color(palette::TEXT_SECONDARY),
                );
                ui.label(
                    RichText::new(format!("{:+.2}{}", delta, unit))
                        .strong()
                        .color(if improved { palette::GREEN } else { palette::RED }),
                );
                ui.label(
                    RichText::new(if is_pb {
                        format!("{:.2}{} ★PB", pb, unit)
                    } else {
                        format!("{:.2}{}", pb, unit)
                    })
                    .strong()
                    .color(palette::GOLD),
                );
                ui.end_row();
            }
        });

    if !is_tracking
        && history
            .iter()
            .any(|s| !ttk_sample_valid(s.avg_ttk_ms, s.kills_total))
    {
            ui.add_space(4.0);
            ui.label(
                RichText::new(match lang {
                    UiLang::Zh => format!(
                        "TTK 有效样本：当前 {}，历史 {}/{} 局；0 击杀局不计入均值与 PB。",
                        if cur_ttk_ok { "有效" } else { "无（0 击杀）" },
                        ttk_hist.len(),
                        history.len()
                    ),
                    UiLang::En => format!(
                        "Valid TTK samples: current {}, history {}/{} runs (0-kill runs excluded).",
                        if cur_ttk_ok { "valid" } else { "none (0 kills)" },
                        ttk_hist.len(),
                        history.len()
                    ),
                })
                .size(10.5)
                .color(palette::TEXT_MUTED),
            );
        }
}

#[allow(clippy::too_many_arguments)]
fn draw_progression_chart(
    ui: &mut egui::Ui,
    labels: &[String],
    series_a: &[f32],
    series_b: Option<&[f32]>,
    color_a: Color32,
    color_b: Color32,
    unit: &str,
    current_idx: Option<usize>,
    sessions: &[&SessionSummaryEntry],
    lang: UiLang,
) -> Option<usize> {
    let width = ui.available_width().max(240.0);
    let height = 185.0;
    let (response, painter) = ui.allocate_painter(Vec2::new(width, height), Sense::click());
    let rect = response.rect;

    painter.rect_filled(rect, Rounding::same(10.0), palette::BG_CANVAS);
    painter.rect_stroke(rect, Rounding::same(10.0), Stroke::new(1.0, palette::BORDER));

    let plot = Rect::from_min_max(
        Pos2::new(rect.min.x + 48.0, rect.min.y + 14.0),
        Pos2::new(rect.max.x - 16.0, rect.max.y - 26.0),
    );

    if series_a.is_empty() {
        return None;
    }

    let mut v_min = series_a.iter().copied().fold(f32::INFINITY, f32::min);
    let mut v_max = series_a.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    if let Some(sb) = series_b {
        for &v in sb {
            v_min = v_min.min(v);
            v_max = v_max.max(v);
        }
    }
    let span = (v_max - v_min).max(1.0);
    let y_min = v_min - span * 0.12;
    let y_max = v_max + span * 0.14;

    let count = series_a.len();
    let map_pt = |idx: usize, val: f32| -> Pos2 {
        let tx = if count <= 1 {
            0.5
        } else {
            idx as f32 / (count - 1) as f32
        };
        let ty = ((val - y_min) / (y_max - y_min).max(1e-4)).clamp(0.0, 1.0);
        Pos2::new(
            plot.min.x + tx * plot.width(),
            plot.max.y - ty * plot.height(),
        )
    };

    // 水平参考网格
    let grid_stroke = Stroke::new(0.7, Color32::from_rgba_unmultiplied(100, 116, 139, 55));
    for step in 0..=3 {
        let frac = step as f32 / 3.0;
        let y = plot.max.y - frac * plot.height();
        painter.line_segment([Pos2::new(plot.min.x, y), Pos2::new(plot.max.x, y)], grid_stroke);
        let val = y_min + frac * (y_max - y_min);
        painter.text(
            Pos2::new(plot.min.x - 4.0, y),
            Align2::RIGHT_CENTER,
            format!("{:.0}{}", val, unit),
            FontId::proportional(9.5),
            palette::TEXT_MUTED,
        );
    }

    // 绘制曲线 B（如过冲率）
    if let Some(sb) = series_b {
        for i in 0..sb.len().saturating_sub(1) {
            painter.line_segment(
                [map_pt(i, sb[i]), map_pt(i + 1, sb[i + 1])],
                Stroke::new(1.8, color_b),
            );
        }
        for (i, &val) in sb.iter().enumerate() {
            let p = map_pt(i, val);
            let is_cur = current_idx == Some(i);
            painter.circle_filled(p, if is_cur { 5.0 } else { 3.0 }, color_b);
            if is_cur {
                painter.circle_stroke(p, 7.5, Stroke::new(1.8, palette::GOLD));
            }
        }
    }

    // 均值虚线参考线（Aimlabs 品红风格）
    let mean_a = series_a.iter().sum::<f32>() / (series_a.len() as f32).max(1.0);
    let mean_y = map_pt(0, mean_a).y;
    draw_dashed_line(
        &painter,
        Pos2::new(plot.min.x, mean_y),
        Pos2::new(plot.max.x, mean_y),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(244, 82, 196, 115)),
        5.0,
        4.0,
    );

    // 曲线 A 下方柔和面积填充
    let area_a = Color32::from_rgba_unmultiplied(color_a.r(), color_a.g(), color_a.b(), 26);
    for i in 0..series_a.len().saturating_sub(1) {
        let p0 = map_pt(i, series_a[i]);
        let p1 = map_pt(i + 1, series_a[i + 1]);
        painter.add(Shape::convex_polygon(
            vec![p0, p1, Pos2::new(p1.x, plot.max.y), Pos2::new(p0.x, plot.max.y)],
            area_a,
            Stroke::NONE,
        ));
    }

    // 绘制曲线 A
    for i in 0..series_a.len().saturating_sub(1) {
        painter.line_segment(
            [map_pt(i, series_a[i]), map_pt(i + 1, series_a[i + 1])],
            Stroke::new(2.2, color_a),
        );
    }

    let hover_pos = response.hover_pos();
    let mut hovered_idx: Option<usize> = None;
    let mut best_dx = 14.0_f32;

    for (i, &val) in series_a.iter().enumerate() {
        let p = map_pt(i, val);
        let is_cur = current_idx == Some(i);
        if is_cur {
            painter.circle_filled(
                p,
                9.5,
                Color32::from_rgba_unmultiplied(250, 204, 21, 55),
            );
            painter.circle_filled(p, 5.5, palette::GOLD);
            painter.circle_stroke(p, 6.5, Stroke::new(1.5, palette::BG_ROOT));
        } else {
            painter.circle_filled(p, 3.4, color_a);
        }

        if let Some(hp) = hover_pos {
            let dx = (hp.x - p.x).abs();
            if dx < best_dx && hp.y >= plot.min.y - 10.0 && hp.y <= plot.max.y + 10.0 {
                best_dx = dx;
                hovered_idx = Some(i);
            }
        }
    }

    // 首尾 X 轴标签
    if let Some(first) = labels.first() {
        painter.text(
            Pos2::new(plot.min.x, plot.max.y + 6.0),
            Align2::LEFT_TOP,
            first,
            FontId::proportional(9.5),
            palette::TEXT_MUTED,
        );
    }
    if labels.len() > 1 {
        if let Some(last) = labels.last() {
            painter.text(
                Pos2::new(plot.max.x, plot.max.y + 6.0),
                Align2::RIGHT_TOP,
                last,
                FontId::proportional(9.5),
                palette::TEXT_MUTED,
            );
        }
    }

    if let Some(idx) = hovered_idx {
        let s = sessions[idx];
        let clicked = response.clicked();
        response.on_hover_ui_at_pointer(|ui| {
            ui.label(
                RichText::new(format!("{}  ({})", labels[idx], s.date_label))
                    .strong()
                    .color(palette::GOLD),
            );
            ui.label(format!(
                "Score: {:.1}  |  Kills: {}  |  Acc: {:.1}%",
                s.official_score, s.kills_total, s.accuracy_pct
            ));
            ui.label(if s.category == ScenarioCategory::Tracking {
                if s.max_on_target_streak_ms > 0.0 {
                    format!(
                        "{}: {}",
                        tr(lang, "最长不脱靶", "Max Streak"),
                        format_streak_duration(s.max_on_target_streak_ms)
                    )
                } else {
                    tr(lang, "最长不脱靶: —", "Max Streak: —").to_string()
                }
            } else if ttk_sample_valid(s.avg_ttk_ms, s.kills_total) {
                format!("Avg TTK: {:.1} ms", s.avg_ttk_ms)
            } else {
                tr(lang, "Avg TTK: —（0 击杀无样本）", "Avg TTK: — (0 kills)").to_string()
            });
            ui.label(match lang {
                UiLang::Zh => format!(
                    "一步到位: {:.1}%  |  过冲: {:.1}%",
                    s.on_target_initial_pct, s.overshoot_pct
                ),
                UiLang::En => format!(
                    "On-Target: {:.1}%  |  Overshoot: {:.1}%",
                    s.on_target_initial_pct, s.overshoot_pct
                ),
            });
            ui.label(
                RichText::new(tr(lang, "点击切换查看该对局", "Click to open this run"))
                    .size(10.5)
                    .color(palette::CYAN),
            );
        });
        if clicked {
            return Some(idx);
        }
    }

    None
}
