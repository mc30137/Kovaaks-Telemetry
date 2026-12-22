//! Presentation only: qualifying, ordering, deduplication and cooldowns belong to the model.
use super::{pace_label, palette, tr, HistoryRunRow, Review, UiLang};
use crate::gui::data::format_epoch_ms_short_local as when;
use crate::gui::score_sectors::{
    progress::{GapPattern, Metric, MetricKind},
    Calibration, Highlight, HighlightKind, Record,
};
use eframe::egui;

fn metric_name(lang: UiLang, kind: MetricKind) -> &'static str {
    match kind {
        MetricKind::PeakHold => tr(lang, "巅峰维持时间", "Peak hold"),
        MetricKind::Floor => tr(lang, "得分下限（P10）", "Score floor (P10)"),
        MetricKind::Stability => tr(lang, "得分离散度（MAD）", "Score spread (MAD)"),
        MetricKind::RepeatRate => tr(lang, "高分复现率", "High-score repeat rate"),
        MetricKind::Realization => tr(lang, "理论分兑现率", "Theoretical conversion"),
    }
}

fn metric_text(lang: UiLang, m: &Metric) -> String {
    let unit = match m.kind {
        MetricKind::PeakHold => tr(lang, " 秒", "s"),
        MetricKind::Stability | MetricKind::Floor => tr(lang, " 分", " pts"),
        MetricKind::RepeatRate | MetricKind::Realization => "%",
    };
    format!(
        "{} · {:.2}{unit} → {:.2}{unit}",
        metric_name(lang, m.kind),
        m.before,
        m.after
    )
}

fn record_note(lang: UiLang, old: &Record, now: u64, value: f64) -> Option<String> {
    if old.at == 0 || old.at >= now {
        return None;
    }
    let days = (now - old.at) / 86_400_000;
    let count = old.attempts;
    let mut note = match lang {
        UiLang::Zh => format!("已核验记录：原纪录保持 {days} 天，期间 {count} 次同条件挑战。"),
        UiLang::En => {
            format!("Verified history: held {days} days, with {count} intervening attempts.")
        }
    };
    if old.previous > 0. && value > old.previous {
        let pct = (value - old.previous) / old.previous * 100.;
        note.push_str(&format!(" +{pct:.2}%"));
    }
    Some(note)
}

fn event_text(lang: UiLang, r: &Review, h: &Highlight) -> Option<String> {
    use HighlightKind::*;
    if let Progress(i) = h.kind {
        return r.progress.metrics.get(i).map(|m| metric_text(lang, m));
    }
    if h.kind == Bottleneck {
        let b = r.progress.bottleneck.as_ref()?;
        let pattern = match b.pattern {
            GapPattern::Occasional => tr(lang, "偶发", "occasional"),
            GapPattern::Mixed => tr(lang, "间歇", "intermittent"),
            GapPattern::Persistent => tr(lang, "持续", "persistent"),
        };
        return Some(match lang{
            UiLang::Zh=>format!("可改善 S{} · {}–{} 秒：本局 {:.2}，历史 P90 {:.2}（{} 局参照），差 {:.2} 分（{pattern}，此前 5 局中 {} 局）。",b.sector+1,h.start,h.end,b.score,b.target,b.reference_count,b.gap,b.repeated),
            UiLang::En=>format!("Opportunity S{} · {}–{}s: {:.2} vs P90 {:.2} ({} reference runs), {:.2} pts short ({pattern}; {} of the previous 5).",b.sector+1,h.start,h.end,b.score,b.target,b.reference_count,b.gap,b.repeated),
        });
    }
    let title = match h.kind {
        Overall => tr(lang, "本局刷新总分纪录", "New overall best").into(),
        AllTime => tr(lang, "历史赛段新纪录", "New all-time stint").into(),
        Recent => tr(lang, "近期赛段新纪录", "New recent stint").into(),
        Exceptional => tr(lang, "卓越赛段", "Exceptional stint").into(),
        Fixed(i) => format!("S{} {}", i + 1, tr(lang, "赛段新纪录", "sector best")),
        _ => return None,
    };
    let ref_name = match h.kind {
        Exceptional => tr(lang, "同期 P95", "aligned P95"),
        AllTime | Recent | Fixed(_) => tr(lang, "原同期纪录", "prior best at this interval"),
        _ => tr(lang, "原纪录", "prior best"),
    };
    let len = h.end.saturating_sub(h.start);
    let delta = h.score - h.reference;
    Some(match lang{
        UiLang::Zh=>format!("{title} · {}–{} 秒（{len} 秒）\n{:.2} 分，{ref_name} {:.2}，提升 {delta:.2} 分（{} 局可比记录）。",h.start,h.end,h.score,h.reference,h.n),
        UiLang::En=>format!("{title} · {}–{}s ({len}s)\n{:.2} pts, {ref_name} {:.2}; +{delta:.2} pts ({} matched runs).",h.start,h.end,h.score,h.reference,h.n),
    })
}

fn inspect_progress(ui: &mut egui::Ui, lang: UiLang, r: &Review) {
    let p = &r.progress;
    if p.per_window == 0 {
        ui.weak(match lang{
            UiLang::Zh=>format!("近期目标 {} 局，目前 {} 局。长期趋势至少需要两组各 20 局。",p.target_n,p.recent_count),
            UiLang::En=>format!("Recent target: {} runs; {} available. Trends need two windows of at least 20 each.",p.target_n,p.recent_count),
        });
        return;
    }
    ui.weak(match lang{
        UiLang::Zh=>format!("前后两组各 {} 局，更早参照 {} 局。变化按窗口统计，并非单局表现。",p.per_window,p.reference_count),
        UiLang::En=>format!("{} runs per window; {} earlier reference runs. These are window summaries, not single-run results.",p.per_window,p.reference_count),
    });
    for kind in [
        MetricKind::PeakHold,
        MetricKind::Floor,
        MetricKind::Stability,
        MetricKind::RepeatRate,
        MetricKind::Realization,
    ] {
        let Some(m) = p.metrics.iter().find(|m| m.kind == kind) else {
            ui.weak(format!(
                "{} · {}",
                metric_name(lang, kind),
                tr(lang, "参照不足", "insufficient reference")
            ));
            continue;
        };
        ui.label(metric_text(lang, m));
        let basis=match (kind,m.reference,lang){
            (MetricKind::PeakHold,_,UiLang::Zh)=>"每局最长维持时间的中位数。每个 5 秒窗口只能用同期历史最佳均速的 95% 作门槛，容许一次短暂回落。".into(),
            (MetricKind::PeakHold,_,UiLang::En)=>"Median longest hold. Each 5s window uses 95% of past best pace at that exact start; one short dip is tolerated.".into(),
            (MetricKind::Floor,_,UiLang::Zh)=>"每组单局总分的第 10 百分位；越高越好。".into(),
            (MetricKind::Floor,_,UiLang::En)=>"10th percentile of run scores; higher is better.".into(),
            (MetricKind::Stability,_,UiLang::Zh)=>"分数相对中位数的绝对偏差中位数；越低越稳，均分下滑不算进步。".into(),
            (MetricKind::Stability,_,UiLang::En)=>"Median absolute deviation; smaller means tighter scores. A falling mean is not progress.".into(),
            (MetricKind::RepeatRate,Some(v),UiLang::Zh)=>format!("达到前期纪录 95%（{v:.2} 分）的对局占比。"),
            (MetricKind::RepeatRate,Some(v),UiLang::En)=>format!("Share at or above 95% of the earlier PB ({v:.2} pts)."),
            (MetricKind::Realization,Some(v),UiLang::Zh)=>format!("单局分数 ÷ 固定理论分 {v:.2} 的中位数；突破旧参照时可超过 100%。"),
            (MetricKind::Realization,Some(v),UiLang::En)=>format!("Median score / fixed theoretical {v:.2}; beating the old reference can exceed 100%."),
            _=>continue,
        };
        if m.reference_count > 0 {
            ui.weak(match lang {
                UiLang::Zh => format!("{basis} 参照 {} 局。", m.reference_count),
                UiLang::En => format!("{basis} Reference: {} runs.", m.reference_count),
            });
        } else {
            ui.weak(basis);
        }
        if kind == MetricKind::PeakHold && !p.peak_pace_by_start.is_empty() {
            egui::CollapsingHeader::new(tr(
                lang,
                "核对各起点的 5 秒门槛",
                "Inspect aligned 5s thresholds",
            ))
            .id_source("aligned-peak-threshold")
            .show(ui, |ui| {
                let key = ui.make_persistent_id("peak-window-start");
                let last = p.peak_pace_by_start.len() - 1;
                let mut a = ui
                    .ctx()
                    .data(|d| d.get_temp::<usize>(key))
                    .unwrap_or(0)
                    .min(last);
                if last > 0
                    && ui
                        .add(egui::Slider::new(&mut a, 0..=last).text(tr(
                            lang,
                            "起点（秒）",
                            "Start (s)",
                        )))
                        .changed()
                {
                    ui.ctx().data_mut(|d| d.insert_temp(key, a));
                }
                ui.label(match (lang, p.peak_pace_by_start[a]) {
                    (UiLang::Zh, Some(v)) => format!("{}–{} 秒：{v:.2} 分/秒", a, a + 5),
                    (UiLang::En, Some(v)) => format!("{}–{}s: {v:.2} pts/s", a, a + 5),
                    (UiLang::Zh, None) => format!("{}–{} 秒：无可信正门槛", a, a + 5),
                    (UiLang::En, None) => {
                        format!("{}–{}s: no verified positive reference", a, a + 5)
                    }
                });
            });
        }
        if kind == MetricKind::Stability {
            if let Some((old, new, sd0, sd1)) = p.stability_guard {
                ui.weak(match lang {
                    UiLang::Zh => format!("均分 {old:.2} → {new:.2}，标准差 {sd0:.2} → {sd1:.2}。"),
                    UiLang::En => {
                        format!("Mean {old:.2} → {new:.2}; standard deviation {sd0:.2} → {sd1:.2}.")
                    }
                });
            }
        }
    }
}

// One focus across the currently presented events; a record sourced from another run
// is never drawn on this trace. The key follows the run, not the row's list position.
pub(super) fn render(
    ui: &mut egui::Ui,
    lang: UiLang,
    row: &HistoryRunRow,
    r: Option<&Review>,
) -> Option<(usize, usize)> {
    let Some(r) = r else {
        ui.weak(tr(
            lang,
            "历史分段需要同设置、计时和结算分均可核对的完整对局。",
            "Sector history needs matching settings, verified timing and a reconciled final score.",
        ));
        return None;
    };
    ui.strong(match (lang, r.theory_before) {
        (UiLang::Zh, Some(t)) => format!("赛前理论最佳 {t:.2} · 本局 {:.2}", r.actual),
        (UiLang::En, Some(t)) => {
            format!("Pre-run theoretical best {t:.2} · actual {:.2}", r.actual)
        }
        (UiLang::Zh, None) => format!("本局 {:.2} · 暂无赛前理论分", r.actual),
        (UiLang::En, None) => format!("Actual {:.2} · no pre-run theoretical yet", r.actual),
    });
    if let Some(t) = r.theory_before {
        let gap = r.actual - t;
        ui.label(match lang {
            UiLang::Zh => format!("本局 − 赛前理论：{gap:+.2} 分。"),
            UiLang::En => format!("Actual minus pre-run theory: {gap:+.2} pts."),
        });
    }
    if let Some(theory) = r.composite_after() {
        ui.weak(match lang{
            UiLang::Zh=>format!("截至本局，三段各自最佳合计 {theory:.2}；这是组合成绩，不是单局纪录。"),
            UiLang::En=>format!("Through this run: {theory:.2} from three sector bests. This is a composite, not a single-run record."),
        });
    } else {
        ui.weak(tr(
            lang,
            "有赛段缺少已核验得分，暂不计算组合成绩。",
            "Missing verified sector points; no three-sector composite yet.",
        ));
    }
    for (i, s) in r.sectors.iter().enumerate() {
        if !s.observed && s.prior_n == 0 {
            ui.weak(match lang {
                UiLang::Zh => format!("S{} 本局和历史均缺该段记录", i + 1),
                UiLang::En => format!("S{} no verified current or prior segment", i + 1),
            });
            continue;
        }
        if !s.observed {
            ui.weak(match lang {
                UiLang::Zh => format!("S{} 本局未完整记录 · 已知历史最佳 {:.2}", i + 1, s.best),
                UiLang::En => format!(
                    "S{} incomplete this run · known prior best {:.2}",
                    i + 1,
                    s.best
                ),
            });
            continue;
        }
        let (label, color) = s
            .pace
            .map(|p| pace_label(lang, p))
            .unwrap_or((tr(lang, "待比较", "Not rated"), palette::TEXT_MUTED));
        ui.colored_label(
            color,
            match lang {
                UiLang::Zh => format!(
                    "S{} 本局 {:.2}（{label}）· 最佳 {:.2}",
                    i + 1,
                    s.current,
                    s.best
                ),
                UiLang::En => format!(
                    "S{} now {:.2} ({label}) · best {:.2}",
                    i + 1,
                    s.current,
                    s.best
                ),
            },
        );
    }
    if r.prior < 3 {
        ui.weak(match lang {
            UiLang::Zh => format!("已有 {} 局可比历史；累计 3 局后显示表现对比色。", r.prior),
            UiLang::En => format!("{} prior matched runs; pace colors need 3.", r.prior),
        });
    }
    let key = ui.make_persistent_id(("score-stint-focus", &row.id));
    let is_drawable = |h: &Highlight| {
        h.at == row.epoch_ms && h.start < h.end && !matches!(h.kind, HighlightKind::Progress(_))
    };
    let events = &r.highlights[..r.highlights.len().min(3)];
    let default = events.iter().position(is_drawable);
    let mut selected = ui
        .ctx()
        .data(|d| d.get_temp::<usize>(key))
        .filter(|&i| events.get(i).is_some_and(&is_drawable))
        .or(default);
    let selectable = events.iter().filter(|x| is_drawable(x)).count() > 1;
    for (i, h) in events.iter().enumerate() {
        let Some(text) = event_text(lang, r, h) else {
            continue;
        };
        ui.label(text);
        if let Some(note) = h
            .source
            .as_ref()
            .and_then(|s| record_note(lang, s, h.at, h.score))
        {
            ui.weak(note);
        }
        if is_drawable(h) && selectable {
            if ui
                .selectable_label(
                    selected == Some(i),
                    tr(lang, "在曲线上定位", "Locate on curve"),
                )
                .clicked()
            {
                selected = Some(i);
                ui.ctx().data_mut(|d| d.insert_temp(key, i));
            }
        }
    }
    egui::CollapsingHeader::new(tr(lang,"查看纪录来源与长期趋势","Record sources and long-term trends"))
        .id_source(("score-feedback-evidence",&row.id)).show(ui,|ui|{
        ui.weak(match lang{
            UiLang::Zh=>format!("以下为截至本局的三项纪录来源（含本局，共 {} 局）。",r.prior+1),
            UiLang::En=>format!("Sources of the three sector bests through this run ({} runs, including this one).",r.prior+1),
        });
        for (i,s) in r.sectors.iter().enumerate(){
            if !s.observed && s.prior_n==0{continue;}
            let time=when(s.best_at);
            ui.label(match lang{
                UiLang::Zh=>format!("S{} · {}–{} 秒 · 最佳 {:.2} 分 · {time}",i+1,s.start,s.end,s.best),
                UiLang::En=>format!("S{} · {}–{}s · best {:.2} pts · {time}",i+1,s.start,s.end,s.best),
            });
            if let Some(mean)=s.mean.filter(|_|s.observed){
                ui.weak(match lang{
                    UiLang::Zh=>format!("本局 {:.2}，此前 {} 局平均 {mean:.2}，接近平均范围 ±{:.2}。",s.current,s.prior_n,s.margin),
                    UiLang::En=>format!("Now {:.2}; mean {mean:.2} over {} earlier runs, near-average band ±{:.2}.",s.current,s.prior_n,s.margin),
                });
            }else if s.observed{
                ui.weak(match lang{
                    UiLang::Zh=>format!("此前有 {} 局完整记录了这一段；至少 3 局才能比较平均表现。",s.prior_n),
                    UiLang::En=>format!("{} prior runs cover this sector; at least 3 are needed for a pace comparison.",s.prior_n),
                });
            }
        }
        if let Some(w)=&r.longest{
            let time=when(w.at); let len=w.end-w.start;
            ui.label(match lang{
                UiLang::Zh=>format!("历史最长最佳赛段 · {}–{} 秒（{len} 秒）· {:.2} 分；超过其他对局同期最佳 {:.2} 分。来源 {time}。",w.start,w.end,w.score,w.lead),
                UiLang::En=>format!("Longest record stint · {}–{}s ({len}s), {:.2} pts; {:.2} ahead of other runs at the exact same interval. Source: {time}.",w.start,w.end,w.score,w.lead),
            });
        } else{
            ui.weak(tr(lang,"还没有可核验的同期领先区间。","No verified outright record stint yet."));
        }
        ui.weak(match lang{
            UiLang::Zh=>format!("近期候选 {} 局；每个区间只比较相同起止之间完整记录的对局，样本数以该条为准。",r.recent_n),
            UiLang::En=>format!("Recent pool: {} matches. Each stint uses only runs fully observed over that exact interval; see that result for its sample size.",r.recent_n),
        });
        ui.weak(match r.calibration {
            Calibration::Insufficient=>tr(lang,"卓越赛段：完整历史不足，暂不判定。","Exceptional stints: not enough fully observed history."),
            Calibration::Split=>tr(lang,"卓越赛段：同期 P95，加上独立历史样本估计的多区间门槛。","Exceptional stints: aligned P95 plus a multiple-window threshold from held-out prior runs."),
            Calibration::Bonferroni=>tr(lang,"卓越赛段：采用按搜索区间数校正的秩检验；样本不能区分时不提示。","Exceptional stints: rank test adjusted for the number of candidate intervals; no result if sample resolution is insufficient."),
        });
        inspect_progress(ui,lang,r);
    });
    selected
        .and_then(|i| events.get(i))
        .map(|h| (h.start, h.end))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tenure_requires_ordered_source_and_real_positive_denominator() {
        let mut r = Record {
            previous: 100.,
            at: 86_400_000,
            attempts: 326,
        };
        let now = r.at + 47 * 86_400_000;
        let msg = record_note(UiLang::En, &r, now, 102.31).unwrap();
        assert!(
            msg.contains("47 days") && msg.contains("326 intervening") && msg.contains("+2.31%")
        );
        r.previous = 0.;
        assert!(!record_note(UiLang::En, &r, now, 3.).unwrap().contains('%'));
        assert!(record_note(UiLang::En, &r, r.at, 3.).is_none());
        r.at = 0;
        assert!(record_note(UiLang::Zh, &r, now, 3.).is_none());
    }
}
