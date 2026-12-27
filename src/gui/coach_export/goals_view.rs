//! AI Coach-only training-goal cards. Existing prescription and export cards remain unchanged.
use super::goals::{Condition, Controller, Goal, Kind, Metric, Op, Status};
use crate::gui::{
    data::format_epoch_ms_short_utc,
    i18n::{tr, UiLang},
    settings::{ai_coach_dir_for_save_dir, open_folder_in_explorer},
    theme::{palette, type_scale, RichTextExt},
    widgets::{render_mini_pill, show_card, show_inset},
};
use eframe::egui::{self, RichText};
use std::path::Path;

fn number(v: f64) -> String {
    // Display enough decimals to distinguish typical thresholds. Full unrounded values in ledger.
    format!("{v:.6}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}
fn condition_text(c: &Condition, lang: UiLang) -> String {
    let name = match c.metric {
        Metric::Score => tr(lang, "分数", "Score"),
        Metric::AccuracyPct => tr(lang, "命中率", "Accuracy"),
    };
    let op = match c.op {
        Op::Gt => ">",
        Op::Ge => "≥",
        Op::Lt => "<",
        Op::Le => "≤",
    };
    format!(
        "{name} {op} {}{}",
        c.threshold,
        if c.metric == Metric::AccuracyPct {
            "%"
        } else {
            ""
        }
    )
}
fn rule_text(g: &Goal, lang: UiLang) -> String {
    let r = &g.definition.rule;
    let head = match r.kind {
        Kind::Count => format!(
            "{} {}",
            tr(lang, "累计达标局数", "Cumulative qualifying runs"),
            r.required
        ),
        Kind::Consecutive => format!(
            "{} {}",
            tr(lang, "连续达标局数", "Consecutive qualifying runs"),
            r.required
        ),
        Kind::RollingMean => format!(
            "{} {} {}",
            tr(lang, "最近", "Last"),
            r.window.unwrap_or(0),
            tr(lang, "局平均", "runs' mean")
        ),
        Kind::RollingCount => format!(
            "{} {} {} {}",
            tr(lang, "最近", "Last"),
            r.window.unwrap_or(0),
            tr(lang, "局中至少达标", "runs, at least"),
            r.required
        ),
    };
    let groups = r
        .any_of
        .iter()
        .map(|g| {
            g.iter()
                .map(|c| condition_text(c, lang))
                .collect::<Vec<_>>()
                .join(tr(lang, " 且 ", " AND "))
        })
        .collect::<Vec<_>>();
    if groups.is_empty() {
        head
    } else {
        format!(
            "{head} · {}",
            groups
                .iter()
                .map(|x| format!("({x})"))
                .collect::<Vec<_>>()
                .join(tr(lang, " 或 ", " OR "))
        )
    }
}

fn status_text(g: &Goal, lang: UiLang) -> (&'static str, egui::Color32) {
    match g.status {
        Status::Active if g.progress.as_ref().is_some_and(|p| p.deadline_passed) => (
            tr(lang, "已过截止时间", "Deadline passed"),
            palette::TEXT_MUTED,
        ),
        Status::Active => (tr(lang, "进行中", "In progress"), palette::accent()),
        Status::Completed => (tr(lang, "已达成", "Achieved"), palette::GREEN),
        Status::Archived => (tr(lang, "已归档", "Archived"), palette::TEXT_MUTED),
        Status::Cancelled => (tr(lang, "已取消", "Cancelled"), palette::TEXT_MUTED),
        Status::Superseded => (tr(lang, "已被新版替代", "Superseded"), palette::TEXT_MUTED),
    }
}

fn wrap(ui: &mut egui::Ui, text: impl Into<String>, color: egui::Color32) {
    ui.add(
        egui::Label::new(
            RichText::new(text.into())
                .size(type_scale::CAPTION)
                .color(color),
        )
        .wrap(),
    );
}

fn render_goal(ui: &mut egui::Ui, g: &Goal, lang: UiLang) -> Option<Status> {
    let mut command = None;
    show_inset(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(&g.definition.name)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            let (label, color) = status_text(g, lang);
            render_mini_pill(ui, label, color);
            if g.revision > 1 {
                ui.small(format!("v{}", g.revision));
            }
        });
        wrap(
            ui,
            g.definition.scenarios.join(" / "),
            palette::TEXT_SECONDARY,
        );
        wrap(ui, rule_text(g, lang), palette::TEXT_PRIMARY);
        if !g.definition.reason.is_empty() {
            wrap(
                ui,
                format!("{}: {}", tr(lang, "为什么", "Why"), g.definition.reason),
                palette::TEXT_SECONDARY,
            );
        }
        if !g.definition.action_cue.is_empty() {
            wrap(
                ui,
                format!(
                    "{}: {}",
                    tr(lang, "训练口诀", "Action cue"),
                    g.definition.action_cue
                ),
                palette::TEXT_PRIMARY,
            );
        }
        let r = &g.definition.rule;
        if let Some(p) = &g.progress {
            if let Some(window) = r.window {
                wrap(
                    ui,
                    format!(
                        "{} {}/{}",
                        tr(lang, "有效局窗口", "Eligible-run window"),
                        p.window_seen,
                        window
                    ),
                    palette::TEXT_SECONDARY,
                );
            }
            let label = if r.kind == Kind::RollingMean {
                let score = p.mean_score.map_or_else(|| "—".into(), number);
                let accuracy = p
                    .mean_accuracy_pct
                    .map_or_else(|| "—".into(), |v| format!("{}%", number(v)));
                format!(
                    "{} {score} · {} {accuracy}",
                    tr(lang, "平均分", "Mean score"),
                    tr(lang, "平均命中率", "Mean accuracy")
                )
            } else {
                format!(
                    "{} {}/{}",
                    tr(lang, "当前", "Current"),
                    p.current,
                    r.required
                )
            };
            wrap(ui, label, palette::TEXT_PRIMARY);
            // A full mean window is not achievement. For M-of-N, fullness and successes
            // are both required, so do not paint a full completion bar for a partial window.
            if r.kind != Kind::RollingMean {
                let mut ratio = p.current as f32 / r.required.max(1) as f32;
                if let Some(window) = r.window {
                    ratio = ratio.min(p.window_seen as f32 / window as f32);
                }
                ui.add(egui::ProgressBar::new(ratio.clamp(0.0, 1.0)).fill(palette::accent()));
            }
            wrap(
                ui,
                format!(
                    "{} {} · {} {} · {} {} · {} {}",
                    tr(lang, "有效", "Eligible"),
                    p.eligible,
                    tr(lang, "排除", "Excluded"),
                    p.excluded,
                    tr(lang, "缺指标", "Missing metric"),
                    p.missing_metric,
                    tr(lang, "时间不明", "Unknown time"),
                    p.unknown_time
                ),
                palette::TEXT_MUTED,
            );
            if let Some(at) = p.achieved_at_ms {
                wrap(
                    ui,
                    format!(
                        "{} {} UTC · {}",
                        tr(lang, "达成于", "Achieved"),
                        format_epoch_ms_short_utc(at),
                        p.evidence_key.as_deref().unwrap_or("—")
                    ),
                    palette::GREEN,
                );
                let score = p.evidence_score.map_or_else(|| "—".into(), number);
                let accuracy = p
                    .evidence_accuracy_pct
                    .map_or_else(|| "—".into(), |v| format!("{}%", number(v)));
                wrap(
                    ui,
                    format!(
                        "{} {score} · {} {accuracy}",
                        tr(lang, "达成局分数", "Achieving run score"),
                        tr(lang, "命中率", "Accuracy")
                    ),
                    palette::TEXT_SECONDARY,
                );
            }
        } else {
            wrap(
                ui,
                tr(
                    lang,
                    "等待软件读取历史并计算",
                    "Waiting for the app to evaluate history",
                ),
                palette::TEXT_MUTED,
            );
        }
        let mut date = format!(
            "{} {} UTC",
            tr(lang, "起始", "Start"),
            format_epoch_ms_short_utc(g.definition.start_at_ms)
        );
        if let Some(end) = g.definition.end_at_ms {
            date.push_str(&format!(
                " · {} {} UTC",
                tr(lang, "截止", "Deadline"),
                format_epoch_ms_short_utc(end)
            ));
        }
        wrap(ui, date, palette::TEXT_MUTED);
        ui.horizontal_wrapped(|ui| {
            if g.status == Status::Active {
                // Cancellation retains definition and progress. No deletion or automatic retraining.
                if ui
                    .small_button(tr(lang, "取消目标", "Cancel goal"))
                    .clicked()
                {
                    command = Some(Status::Cancelled);
                }
            } else if g.status != Status::Archived
                && ui.small_button(tr(lang, "归档", "Archive")).clicked()
            {
                command = Some(Status::Archived);
            }
        });
    });
    command
}

pub(super) fn render(
    ui: &mut egui::Ui,
    controller: &mut Controller,
    lang: UiLang,
    save_dir: &Path,
) {
    let mut action = None;
    show_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr(lang, "训练目标", "Training Goals"))
                    .size(type_scale::SECTION_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
            ui.checkbox(
                &mut controller.show_history,
                tr(lang, "显示历史", "Show history"),
            );
            if ui
                .small_button(tr(lang, "目标接口", "Goal tools"))
                .clicked()
            {
                controller.action_error =
                    open_folder_in_explorer(&ai_coach_dir_for_save_dir(save_dir)).err();
            }
        });
        if let Some(err) = &controller.action_error {
            wrap(
                ui,
                format!("{}: {err}", tr(lang, "操作失败", "Action failed")),
                palette::RED,
            );
            if ui.small_button(tr(lang, "关闭提示", "Dismiss")).clicked() {
                controller.action_error = None;
            }
        }
        if let Some(err) = &controller.load_error {
            wrap(
                ui,
                format!(
                    "{}: {err}",
                    tr(
                        lang,
                        "暂未同步，原文件保留",
                        "Not synced; original file preserved"
                    )
                ),
                palette::RED,
            );
            return;
        }
        let Some(ledger) = &controller.ledger else {
            wrap(ui,tr(lang,"在设置中初始化 AI Coach 工作区后，请教练用 training_goals.py 创建目标。",
                        "Initialize the AI Coach workspace in Settings, then ask your coach to create goals with training_goals.py."),palette::TEXT_SECONDARY);
            return;
        };
        if ledger.goals.is_empty() {
            wrap(
                ui,
                tr(
                    lang,
                    "让教练根据你的表现制定目标，软件会在你正常练枪时自动核算。",
                    "Ask your coach for a goal. Progress is evaluated automatically as you train.",
                ),
                palette::TEXT_SECONDARY,
            );
        } else {
            // All active records, newest achievements (or explicit history); no per-row I/O.
            let mut rows: Vec<_> = ledger
                .goals
                .iter()
                .filter(|g| g.status == Status::Active)
                .collect();
            rows.extend(
                ledger
                    .goals
                    .iter()
                    .rev()
                    .filter(|g| {
                        if controller.show_history {
                            g.status != Status::Active
                        } else {
                            g.status == Status::Completed
                        }
                    })
                    .take(if controller.show_history { 40 } else { 3 }),
            );
            for g in rows {
                ui.add_space(7.0);
                ui.push_id((&g.id, g.revision), |ui| {
                    if let Some(next) = render_goal(ui, g, lang) {
                        action = Some((g.id.clone(), g.revision, g.status, next));
                    }
                });
            }
            if controller.show_history {
                wrap(
                    ui,
                    tr(
                        lang,
                        "其他历史可用 training_goals.py query --history 查询（保留全部记录）。",
                        "Use training_goals.py query --history for all retained records.",
                    ),
                    palette::TEXT_MUTED,
                );
            }
            wrap(
                ui,
                tr(
                    lang,
                    "目标达成是客观条件满足，不自动认定长期能力进步。",
                    "Achievement means the rule was met, not proof of long-term skill improvement.",
                ),
                palette::TEXT_MUTED,
            );
        }
    });
    if let Some((id, rev, expected, next)) = action {
        controller.manage(&id, rev, expected, next);
    }
}
