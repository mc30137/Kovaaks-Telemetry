//! 对局预设对比结论生成器与 UI 卡片（`src/gui/comparison_insights.rs`）。
//!
//! 通过比对「基准会话（Baseline）」与「当前会话（Current）」的关键遥测指标，
//! 自动计算绝对差值并生成带正向/负向/中立语义标识的中英双语诊断结论，
//! 降低用户直接阅读多维原始对比表格时的认知负担。

use eframe::egui::{self, RichText, Ui};

use crate::gui::data::{
    is_beam_tick_session, ttk_sample_valid, SessionSummaryEntry,
};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::theme::{palette, RichTextExt};
use crate::gui::widgets::render_mini_pill;
use crate::types::AiCoachSessionReport;

// ============================================================================
// 预设诊断阈值（结合 KovaaK's 500Hz 实机遥测波动范围标定）
// ============================================================================

/// 命中率显著变化阈值（百分点）
const ACC_THRESHOLD_PCT: f32 = 2.0;
/// 反应时间显著变化阈值（毫秒：点击适用 TTFM，跟靶适用折返反应延迟）
const RT_THRESHOLD_MS: f32 = 15.0;
/// 平均击杀耗时 (TTK) 显著变化阈值（毫秒）
const TTK_THRESHOLD_MS: f32 = 30.0;
/// 平滑度综合评分（1–99 分制）显著变化阈值
const SMOOTHNESS_THRESHOLD_PTS: f32 = 5.0;
/// 过度拉枪（Overflick / Overshoot）比例显著变化阈值（百分点）
const OVERFLICK_THRESHOLD_PCT: f32 = 3.0;
/// 连续跟靶在靶保持率（Time on Target）显著变化阈值（百分点）
const TIME_ON_TARGET_THRESHOLD_PCT: f32 = 2.5;
/// 跟枪单次最长不脱靶时间（On-Target Streak）显著变化阈值（毫秒）
const STREAK_THRESHOLD_MS: f32 = 100.0;

/// 用于对局自动诊断对比的标准化指标快照。
///
/// 约定：
/// - `ttk_ms <= 0.0`、`reaction_time_ms <= 0.0`、`smoothness_score <= 0.0`
///   分别表示对应维度无有效样本，比对时自动跳过以免产出伪结论；
/// - `overflick_unavailable = true` 表示光束会话或无有效甩枪样本，跳过 Overflick 比对；
/// - `reaction_is_reversal = true` 表示 `reaction_time_ms` 源于跟靶折返反应延迟，而非点击起手视觉确认。
#[derive(Debug, Clone, Default)]
pub struct CompareMetrics {
    /// 命中率（0.0–100.0 %）
    pub accuracy: Option<f32>,
    /// 平均击杀耗时（ms；`<= 0.0` 视为无效/0 击杀）
    pub ttk_ms: f32,
    /// 反应时间（ms；点击为 TTFM，跟靶为折返反应延迟；`<= 0.0` 视为无效）
    pub reaction_time_ms: f32,
    /// 平滑度评分（1.0–99.0，数值越高越好；`<= 0.0` 视为无效）
    pub smoothness_score: f32,
    /// 拉枪过头（Overflick / Overshoot）比例（0.0–100.0 %）
    pub overflick_rate: f32,
    /// 是否缺失有效 Overflick 样本（光束会话或 `total_flicks_analyzed == 0`）
    pub overflick_unavailable: bool,
    /// 反应时间是否来自跟靶折返延迟（用于区分文案中的点击起手 vs 跟靶折返）
    pub reaction_is_reversal: bool,
    /// 连续跟靶在靶保持率（%）；仅当 `tracking_analysis.applicable == true` 时有效
    pub time_on_target_pct: Option<f32>,
    /// 跟枪单次最长不脱靶时间（ms）；仅当 `tracking_analysis.applicable == true` 时有效
    pub max_on_target_streak_ms: Option<f32>,
}

/// 诊断结论的情感极性分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsightType {
    /// 正向提升
    Positive,
    /// 退步或需要留意的隐患
    Negative,
    /// 差异不明显，表现稳定
    Neutral,
}

/// 单条自然语言预设诊断结论。
#[derive(Debug, Clone)]
pub struct Conclusion {
    /// 结论极性（提升 / 隐患 / 稳定）
    pub insight_type: InsightType,
    /// 面向玩家的诊断说明文本
    pub text: String,
}

impl Conclusion {
    /// 转换为 `egui` 富文本，使用微软雅黑原生可渲染符号与 Aimlabs Pro 主题色。
    pub fn to_rich_text(&self) -> RichText {
        match self.insight_type {
            InsightType::Positive => {
                RichText::new(format!("▲ {}", self.text)).color(palette::GREEN)
            }
            InsightType::Negative => {
                RichText::new(format!("▼ {}", self.text)).color(palette::RED)
            }
            InsightType::Neutral => {
                RichText::new(format!("● {}", self.text)).color(palette::TEXT_SECONDARY)
            }
        }
    }
}

/// 将实机 `LDLJ`、8–25Hz 高频震颤占比与稳态速度 CV 映射为评分页同口径的 28–99 综合平滑度评分（越高越稳）。
///
/// 若三项指标全部为 0（无有效运动学样本），返回 `0.0` 作为缺失哨兵值。
pub fn compute_smoothness_score(ldlj: f32, tremor_ratio: f32, velocity_cv: f32) -> f32 {
    if ldlj == 0.0 && tremor_ratio <= 0.0 && velocity_cv == 0.0 {
        return 0.0;
    }
    (98.0
        - (ldlj.abs() - 4.0).max(0.0) * 3.8
        - tremor_ratio * 105.0
        - (velocity_cv - 0.20).max(0.0) * 30.0)
        .clamp(28.0, 99.0)
        .round()
}

/// 仅基于 `LDLJ` 计算平滑度评分（1–99 分），供历史摘要条目与单局同口径横向比对使用。
///
/// 若 `ldlj == 0.0`（缺失平滑度样本），返回 `0.0`。
pub fn compute_ldlj_only_smoothness_score(ldlj: f32) -> f32 {
    if ldlj == 0.0 {
        return 0.0;
    }
    (98.0 - (ldlj.abs() - 4.0).max(0.0) * 3.8).clamp(1.0, 99.0)
}

impl CompareMetrics {
    /// 从完整单局或聚合后的 [`AiCoachSessionReport`] 提取可比对指标快照。
    ///
    /// - 严格遵守 0 击杀无 TTK、光束逐 tick 会话不产出伪 TTFM / 伪 Overflick 等解算契约；
    /// - 跟靶场景在无点击 TTFM 时自动回退到 `reversal_reaction_latency_ms_avg` 并附带在靶率。
    pub fn from_report(report: &AiCoachSessionReport) -> Self {
        let sum = &report.overall_summary;
        let is_beam = is_beam_tick_session(report);

        let ttk_ms = if ttk_sample_valid(sum.avg_ttk_ms, sum.kills_total) {
            sum.avg_ttk_ms
        } else {
            0.0
        };

        let (reaction_time_ms, reaction_is_reversal) =
            if !is_beam && report.reaction_time_funnel_ms.ttfm_visual_confirmation_avg > 0.0 {
                (
                    report.reaction_time_funnel_ms.ttfm_visual_confirmation_avg,
                    false,
                )
            } else if report.tracking_analysis.applicable
                && report.tracking_analysis.reversal_reaction_latency_ms_avg > 0.0
            {
                (
                    report.tracking_analysis.reversal_reaction_latency_ms_avg,
                    true,
                )
            } else {
                (0.0, false)
            };

        let sm = &report.smoothness_and_mechanics;
        let smoothness_score = compute_smoothness_score(
            sm.log_dimensionless_jerk_avg,
            sm.high_freq_tremor_8_25hz_power_ratio,
            sm.velocity_cv_steady,
        );

        let overflick_unavailable = is_beam || report.flick_kinetics.total_flicks_analyzed == 0;
        let overflick_rate = if overflick_unavailable {
            0.0
        } else {
            report
                .flick_kinetics
                .initial_landing_classification_pct
                .overshoot
        };

        let time_on_target_pct = if report.tracking_analysis.applicable {
            Some(report.tracking_analysis.time_on_target_pct)
        } else {
            None
        };

        // 最长不脱靶时间：仅在跟靶适用且已解算出正样本时纳入对比，避免把旧存档的 0 当成「退步」
        let max_on_target_streak_ms = if report.tracking_analysis.applicable
            && report.tracking_analysis.max_on_target_streak_ms > 0.0
            && report.tracking_analysis.max_on_target_streak_ms.is_finite()
        {
            Some(report.tracking_analysis.max_on_target_streak_ms)
        } else {
            None
        };

        Self {
            accuracy: crate::gui::data::evidenced_accuracy(report),
            ttk_ms,
            reaction_time_ms,
            smoothness_score,
            overflick_rate,
            overflick_unavailable,
            reaction_is_reversal,
            time_on_target_pct,
            max_on_target_streak_ms,
        }
    }

    /// 构造「同场景历史均值 (`base`) vs 当前会话 (`current`)」的严格同口径指标对。
    ///
    /// 因轻量级历史摘要 [`SessionSummaryEntry`] 不缓存逐发 TTFM、8–25Hz 震颤与在靶率，
    /// 此处统一将双方平滑度校准为纯 `LDLJ` 口径，并关闭反应时间与在靶率对比，避免跨口径失真。
    pub(crate) fn pair_from_report_and_history(
        report: &AiCoachSessionReport,
        history: &[&SessionSummaryEntry],
    ) -> (Self, Self) {
        if history.is_empty() {
            let missing = Self { overflick_unavailable: true, ..Self::default() };
            return (missing.clone(), missing);
        }

        let n = history.len() as f32;
        let (acc_sum, acc_n) = history.iter()
            .filter(|s| !s.is_empty_run && (0.0..=100.0).contains(&s.accuracy_pct))
            .fold((0.0, 0usize), |(total, n), s| (total + s.accuracy_pct, n + 1));
        let base_acc = (acc_n > 0).then(|| acc_sum / acc_n as f32);
        let cur_acc = crate::gui::data::evidenced_accuracy(report);

        // TTK 仅统计有效击杀局，双方都有效时才纳入对比
        let valid_ttks: Vec<f32> = history
            .iter()
            .filter(|s| ttk_sample_valid(s.avg_ttk_ms, s.kills_total))
            .map(|s| s.avg_ttk_ms)
            .collect();
        let cur_ttk_ok = ttk_sample_valid(
            report.overall_summary.avg_ttk_ms,
            report.overall_summary.kills_total,
        );
        let (base_ttk, cur_ttk) = if !valid_ttks.is_empty() && cur_ttk_ok {
            let avg_ttk = valid_ttks.iter().sum::<f32>() / valid_ttks.len() as f32;
            (avg_ttk, report.overall_summary.avg_ttk_ms)
        } else {
            (0.0, 0.0)
        };

        // 平滑度统一采用 LDLJ 单指标口径，确保历史均值与当前局分制完全一致
        let valid_ldljs: Vec<f32> = history
            .iter()
            .filter(|s| s.ldlj != 0.0)
            .map(|s| s.ldlj)
            .collect();
        let cur_ldlj = report.smoothness_and_mechanics.log_dimensionless_jerk_avg;
        let (base_smooth, cur_smooth) = if !valid_ldljs.is_empty() && cur_ldlj != 0.0 {
            let avg_ldlj = valid_ldljs.iter().sum::<f32>() / valid_ldljs.len() as f32;
            (
                compute_ldlj_only_smoothness_score(avg_ldlj),
                compute_ldlj_only_smoothness_score(cur_ldlj),
            )
        } else {
            (0.0, 0.0)
        };

        let is_beam = is_beam_tick_session(report);
        let history_has_flick = history
            .iter()
            .any(|s| s.overshoot_pct > 0.0 || s.on_target_initial_pct > 0.0);
        let overflick_ok =
            !is_beam && report.flick_kinetics.total_flicks_analyzed > 0 && history_has_flick;
        let (base_overflick, cur_overflick, overflick_unavailable) = if overflick_ok {
            let avg_over = history.iter().map(|s| s.overshoot_pct).sum::<f32>() / n;
            (
                avg_over,
                report
                    .flick_kinetics
                    .initial_landing_classification_pct
                    .overshoot,
                false,
            )
        } else {
            (0.0, 0.0, true)
        };

        // 跟枪单次最长不脱靶时间：`SessionSummaryEntry` 自 `parse_session_summary` 起就已缓存
        // `tracking_analysis.max_on_target_streak_ms`（旧存档由 `.replay.json` 侧车回填），
        // 因此历史一侧可以直接取均值，不再恒为 `None`；任一侧无有效样本则不纳入对比。
        let valid_streaks: Vec<f32> = history
            .iter()
            .map(|s| s.max_on_target_streak_ms)
            .filter(|v| *v > 0.0 && v.is_finite())
            .collect();
        let cur_streak = report.tracking_analysis.max_on_target_streak_ms;
        let has_streak = !valid_streaks.is_empty()
            && report.tracking_analysis.applicable
            && cur_streak > 0.0
            && cur_streak.is_finite();

        let base = Self {
            accuracy: base_acc,
            ttk_ms: base_ttk,
            reaction_time_ms: 0.0,
            smoothness_score: base_smooth,
            overflick_rate: base_overflick,
            overflick_unavailable,
            reaction_is_reversal: false,
            time_on_target_pct: None,
            max_on_target_streak_ms: if has_streak {
                Some(valid_streaks.iter().sum::<f32>() / valid_streaks.len() as f32)
            } else {
                None
            },
        };
        let current = Self {
            accuracy: cur_acc,
            ttk_ms: cur_ttk,
            reaction_time_ms: 0.0,
            smoothness_score: cur_smooth,
            overflick_rate: cur_overflick,
            overflick_unavailable,
            reaction_is_reversal: false,
            time_on_target_pct: None,
            max_on_target_streak_ms: if has_streak { Some(cur_streak) } else { None },
        };
        (base, current)
    }
}

/// 默认中文版预设结论生成器（兼容单语调用入口）。
pub fn generate_preset_conclusions(
    base: &CompareMetrics,
    current: &CompareMetrics,
) -> Vec<Conclusion> {
    generate_preset_conclusions_i18n(base, current, UiLang::Zh)
}

/// 比对两组标准指标并生成中英双语自然语言预设结论。
///
/// 仅当对比双方在某一维度均具备有效遥测样本时才执行阈值判断；
/// 若所有有效维度均未越过显著变化门槛，则输出一条中立稳定提示。
pub fn generate_preset_conclusions_i18n(
    base: &CompareMetrics,
    current: &CompareMetrics,
    lang: UiLang,
) -> Vec<Conclusion> {
    let mut insights = Vec::new();

    // 1. 命中率 (Accuracy)
    let acc_diff = current.accuracy.zip(base.accuracy).map(|(now, old)| now - old);
    if let Some(acc_diff) = acc_diff.filter(|d| *d >= ACC_THRESHOLD_PCT) {
        insights.push(Conclusion {
            insight_type: InsightType::Positive,
            text: match lang {
                UiLang::Zh => format!(
                    "命中率显著提升 (+{:.1} 个百分点)。",
                    acc_diff
                ),
                UiLang::En => format!(
                    "Accuracy improved significantly (+{:.1} percentage points).",
                    acc_diff
                ),
            },
        });
    } else if let Some(acc_diff) = acc_diff.filter(|d| *d <= -ACC_THRESHOLD_PCT) {
        insights.push(Conclusion {
            insight_type: InsightType::Negative,
            text: match lang {
                UiLang::Zh => format!(
                    "命中率出现下滑 ({:.1} 个百分点)。",
                    acc_diff
                ),
                UiLang::En => format!(
                    "Accuracy dropped ({:.1} percentage points).",
                    acc_diff
                ),
            },
        });
    }

    // 2. 反应时间 (点击场景为 TTFM 起手反应，跟靶场景为折返反应延迟)
    if base.reaction_is_reversal == current.reaction_is_reversal
        && base.reaction_time_ms > 0.0
        && current.reaction_time_ms > 0.0
    {
        let rt_diff = base.reaction_time_ms - current.reaction_time_ms;
        let is_reversal = base.reaction_is_reversal;
        if rt_diff >= RT_THRESHOLD_MS {
            insights.push(Conclusion {
                insight_type: InsightType::Positive,
                text: match (lang, is_reversal) {
                    (UiLang::Zh, false) => format!(
                        "起手反应变快 (-{:.0}ms)，视觉确认到肌肉发力的链路更加通畅。",
                        rt_diff
                    ),
                    (UiLang::Zh, true) => format!(
                        "目标折返反应变快 (-{:.0}ms)，变向读秒与手腕跟随衔接更敏捷。",
                        rt_diff
                    ),
                    (UiLang::En, false) => format!(
                        "Initial reaction (TTFM) got faster (-{:.0} ms), showing cleaner visual-to-motor initiation.",
                        rt_diff
                    ),
                    (UiLang::En, true) => format!(
                        "Reversal reaction got faster (-{:.0} ms), adapting quicker to sudden target direction changes.",
                        rt_diff
                    ),
                },
            });
        } else if rt_diff <= -RT_THRESHOLD_MS {
            insights.push(Conclusion {
                insight_type: InsightType::Negative,
                text: match (lang, is_reversal) {
                    (UiLang::Zh, false) => format!(
                        "起手反应变慢 (+{:.0}ms)，可能受到局部肌肉疲劳或精力分散的影响。",
                        -rt_diff
                    ),
                    (UiLang::Zh, true) => format!(
                        "目标折返反应变慢 (+{:.0}ms)，变向瞬间的视觉预测或跟手切换略显滞后。",
                        -rt_diff
                    ),
                    (UiLang::En, false) => format!(
                        "Initial reaction (TTFM) slowed down (+{:.0} ms), likely reflecting localized fatigue or lapse in focus.",
                        -rt_diff
                    ),
                    (UiLang::En, true) => format!(
                        "Reversal reaction slowed down (+{:.0} ms), indicating delayed read or recovery on direction switches.",
                        -rt_diff
                    ),
                },
            });
        }
    }

    // 3. 击杀耗时 (TTK)
    if base.ttk_ms > 0.0 && current.ttk_ms > 0.0 {
        let ttk_diff = base.ttk_ms - current.ttk_ms;
        if ttk_diff >= TTK_THRESHOLD_MS {
            insights.push(Conclusion {
                insight_type: InsightType::Positive,
                text: match lang {
                    UiLang::Zh => format!(
                        "平均击杀耗时缩短 {:.0}ms，目标确认与切换效率有大幅提高。",
                        ttk_diff
                    ),
                    UiLang::En => format!(
                        "Average TTK improved by {:.0} ms, showing faster target confirmation and switching pace.",
                        ttk_diff
                    ),
                },
            });
        } else if ttk_diff <= -TTK_THRESHOLD_MS {
            insights.push(Conclusion {
                insight_type: InsightType::Negative,
                text: match lang {
                    UiLang::Zh => format!(
                        "平均击杀耗时增加 {:.0}ms，清靶效率下降，需注意目标切换时的连贯性。",
                        -ttk_diff
                    ),
                    UiLang::En => format!(
                        "Average TTK slowed by {:.0} ms, lowering clearing efficiency; focus on smoother target transitions.",
                        -ttk_diff
                    ),
                },
            });
        }
    }

    // 4. 平滑度 (Smoothness)
    if base.smoothness_score > 0.0 && current.smoothness_score > 0.0 {
        let smooth_diff = current.smoothness_score - base.smoothness_score;
        if smooth_diff >= SMOOTHNESS_THRESHOLD_PTS {
            insights.push(Conclusion {
                insight_type: InsightType::Positive,
                text: match lang {
                    UiLang::Zh => format!(
                        "平滑度评分提高 (+{:.1})。",
                        smooth_diff
                    ),
                    UiLang::En => format!(
                        "Smoothness score rose (+{:.1}).",
                        smooth_diff
                    ),
                },
            });
        } else if smooth_diff <= -SMOOTHNESS_THRESHOLD_PTS {
            insights.push(Conclusion {
                insight_type: InsightType::Negative,
                text: match lang {
                    UiLang::Zh => format!(
                        "平滑度下降 ({:.1})。",
                        smooth_diff
                    ),
                    UiLang::En => format!(
                        "Smoothness score dropped ({:.1}).",
                        smooth_diff
                    ),
                },
            });
        }
    }

    // 5. 过度拉枪 (Overflick / Overshoot)
    if !base.overflick_unavailable && !current.overflick_unavailable {
        let overflick_diff = current.overflick_rate - base.overflick_rate;
        if overflick_diff >= OVERFLICK_THRESHOLD_PCT {
            insights.push(Conclusion {
                insight_type: InsightType::Negative,
                text: match lang {
                    UiLang::Zh => format!(
                        "Overflick（拉枪过头）比例增加 (+{:.1}%)，发力可能过猛，建议检查末端减速或加强急停控制。",
                        overflick_diff
                    ),
                    UiLang::En => format!(
                        "Overflick rate increased (+{:.1}%), suggesting excessive flick force; refine deceleration and stopping control.",
                        overflick_diff
                    ),
                },
            });
        } else if overflick_diff <= -OVERFLICK_THRESHOLD_PCT {
            insights.push(Conclusion {
                insight_type: InsightType::Positive,
                text: match lang {
                    UiLang::Zh => format!(
                        "拉枪精准度提升，过冲（Overflick）比例减少 ({:.1}%)，末端停枪更干脆。",
                        overflick_diff
                    ),
                    UiLang::En => format!(
                        "Flick stopping improved: overflick rate dropped ({:.1}%), reducing post-flick pull-back corrections.",
                        overflick_diff
                    ),
                },
            });
        }
    }

    // 6. 跟靶在靶保持率 (Time on Target，仅连续跟靶适用)
    if let (Some(base_tot), Some(cur_tot)) = (base.time_on_target_pct, current.time_on_target_pct) {
        let tot_diff = cur_tot - base_tot;
        if tot_diff >= TIME_ON_TARGET_THRESHOLD_PCT {
            insights.push(Conclusion {
                insight_type: InsightType::Positive,
                text: match lang {
                    UiLang::Zh => format!(
                        "在靶保持率提升 (+{:.1}%)，稳态锁靶黏着度明显增强。",
                        tot_diff
                    ),
                    UiLang::En => format!(
                        "Time on Target improved (+{:.1}%), showing stronger steady-state tracking lock.",
                        tot_diff
                    ),
                },
            });
        } else if tot_diff <= -TIME_ON_TARGET_THRESHOLD_PCT {
            insights.push(Conclusion {
                insight_type: InsightType::Negative,
                text: match lang {
                    UiLang::Zh => format!(
                        "在靶保持率下降 ({:.1}%)，跟靶易脱靶或速度匹配出现滞后/超前。",
                        tot_diff
                    ),
                    UiLang::En => format!(
                        "Time on Target declined ({:.1}%), with more off-target drift or speed mismatch.",
                        tot_diff
                    ),
                },
            });
        }
    }

    // 7. 跟枪单次最长不脱靶时间 (On-Target Streak，仅连续跟靶适用)
    if let (Some(base_streak), Some(cur_streak)) =
        (base.max_on_target_streak_ms, current.max_on_target_streak_ms)
    {
        let streak_diff = cur_streak - base_streak;
        if streak_diff >= STREAK_THRESHOLD_MS {
            insights.push(Conclusion {
                insight_type: InsightType::Positive,
                text: match lang {
                    UiLang::Zh => format!(
                        "最长不脱靶时间提升 (+{:.0}ms，{:.2}s)，单段锁靶续航明显更持久。",
                        streak_diff,
                        cur_streak / 1000.0
                    ),
                    UiLang::En => format!(
                        "Longest on-target streak improved (+{:.0} ms, {:.2}s), showing more durable sustained tracking lock.",
                        streak_diff,
                        cur_streak / 1000.0
                    ),
                },
            });
        } else if streak_diff <= -STREAK_THRESHOLD_MS {
            insights.push(Conclusion {
                insight_type: InsightType::Negative,
                text: match lang {
                    UiLang::Zh => format!(
                        "最长不脱靶时间缩短 ({:.0}ms，{:.2}s)，单段锁靶续航下降；可结合速度增益与折返反应延迟排查脱靶原因（看清目标掉头后再跟进，避免提前猜向）。",
                        -streak_diff,
                        cur_streak / 1000.0
                    ),
                    UiLang::En => format!(
                        "Longest on-target streak shortened ({:.0} ms, {:.2}s); review velocity gain and reversal latency to isolate breaks (react to visual turns rather than guessing).",
                        -streak_diff,
                        cur_streak / 1000.0
                    ),
                },
            });
        }
    }

    // 若所有有效维度均在平稳波动区间内，给出中立稳态总结
    if insights.is_empty() {
        let comparable = acc_diff.is_some()
            || (base.ttk_ms > 0. && current.ttk_ms > 0.)
            || (base.reaction_is_reversal == current.reaction_is_reversal && base.reaction_time_ms > 0. && current.reaction_time_ms > 0.)
            || (base.smoothness_score > 0. && current.smoothness_score > 0.)
            || (!base.overflick_unavailable && !current.overflick_unavailable)
            || base.time_on_target_pct.zip(current.time_on_target_pct).is_some()
            || base.max_on_target_streak_ms.zip(current.max_on_target_streak_ms).is_some();
        if !comparable {
            return vec![Conclusion { insight_type: InsightType::Neutral,
                text: tr(lang, "没有双方均有效的指标，暂不判断变化。", "Insufficient comparable measurements.").into() }];
        }
        insights.push(Conclusion {
            insight_type: InsightType::Neutral,
            text: match lang {
                UiLang::Zh => "两组数据差异不明显，各项指标发挥非常稳定。".to_string(),
                UiLang::En => {
                    "No significant difference between the two runs; metrics are highly consistent."
                        .to_string()
                }
            },
        });
    }

    insights
}

/// 兼容单语直接挂载的公开结论卡片入口。
pub fn render_conclusions(ui: &mut Ui, conclusions: &[Conclusion]) {
    render_conclusions_card(
        ui,
        conclusions,
        UiLang::Zh,
        None,
        "comparison_insights_default_scroll",
    );
}

/// 在 Aimlabs Pro 风格区块卡片内渲染中英双语对比结论列表。
pub fn render_conclusions_card(
    ui: &mut Ui,
    conclusions: &[Conclusion],
    lang: UiLang,
    subtitle: Option<&str>,
    scroll_id: &str,
) {
    render_conclusions_card_aligned(ui, conclusions, lang, subtitle, scroll_id, None);
}

/// 支持指定目标外框高度的对比结论卡片（用于双栏底边对齐，滚动区自适应剩余高度）。
pub fn render_conclusions_card_aligned(
    ui: &mut Ui,
    conclusions: &[Conclusion],
    lang: UiLang,
    subtitle: Option<&str>,
    scroll_id: &str,
    target_outer_height: Option<f32>,
) -> (egui::Response, f32) {
    let base_title = tr(lang, "智能对比结论", "Comparison Insights");
    let title = match subtitle {
        Some(sub) if !sub.trim().is_empty() => format!("{base_title}  —  {sub}"),
        _ => base_title.to_string(),
    };

    crate::gui::widgets::show_card_aligned(ui, target_outer_height, |ui| {
        let card_content_top = ui.cursor().top();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(&title)
                    .size(crate::gui::theme::type_scale::SECTION_TITLE)
                    .bold()
                    .color(palette::TEXT_PRIMARY),
            );
        });
        ui.add_space(8.0);
        let header_used = (ui.cursor().top() - card_content_top).max(0.0);
        let scroll_max_h = target_outer_height
            .map(|h| (h - 28.0 - header_used).max(48.0))
            .unwrap_or(220.0);

        egui::ScrollArea::vertical()
            .id_source(scroll_id)
            .min_scrolled_height(scroll_max_h)
            .max_height(scroll_max_h)
            .show(ui, |ui| {
                for (idx, conclusion) in conclusions.iter().enumerate() {
                    let (badge_text, badge_color, text_color) = match conclusion.insight_type {
                        InsightType::Positive => (
                            tr(lang, "提升", "UP"),
                            palette::GREEN,
                            palette::TEXT_PRIMARY,
                        ),
                        InsightType::Negative => (
                            tr(lang, "隐患", "RISK"),
                            palette::RED,
                            palette::TEXT_PRIMARY,
                        ),
                        InsightType::Neutral => (
                            tr(lang, "稳定", "STABLE"),
                            palette::TEXT_SECONDARY,
                            palette::TEXT_SECONDARY,
                        ),
                    };
                    ui.horizontal(|ui| {
                        render_mini_pill(ui, badge_text, badge_color);
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(&conclusion.text)
                                    .size(12.0)
                                    .color(text_color),
                            )
                            .wrap(),
                        );
                    });
                    if idx + 1 < conclusions.len() {
                        ui.add_space(4.0);
                    }
                }
            });
    })
}

/// 基于同场景历史对局（默认排除 0 发空局、合成演示数据与当前局自身）计算「本局 vs 同场景历史均值」智能对比结论。
///
/// 若同场景有效局数不足 2 局则返回 `None`，避免在首局时产出无意义的对比。
pub(crate) fn compute_scenario_history_conclusions(
    report: &AiCoachSessionReport,
    all_sessions: &[SessionSummaryEntry],
    current_session_path: Option<&std::path::Path>,
    is_aggregated_view: bool,
    lang: UiLang,
) -> Option<(Vec<Conclusion>, String)> {
    let scenario = &report.session_meta.scenario_name;
    let base_scenario = scenario.replace("(Live Capture)", "").trim().to_string();

    // A historical review must not use later runs, an ambiguous same-time
    // session, or itself. Aggregate comparisons are descriptive rather than
    // a historical record; their baseline remains separately labelled.
    let now = if is_aggregated_view { None } else {
        let path = current_session_path?;
        Some(all_sessions.iter().find(|s| s.path == path && s.epoch_ms > 0)?.epoch_ms)
    };
    let history_excl: Vec<_> = all_sessions.iter().filter(|s| {
        !s.is_synthetic && !s.is_empty_run && !s.is_incomplete && !s.had_pause
            && current_session_path != Some(s.path.as_path())
            && now.is_none_or(|now| s.epoch_ms > 0 && s.epoch_ms < now)
            && (s.scenario_name == *scenario || (!base_scenario.is_empty()
                && s.scenario_name.replace("(Live Capture)", "").trim().eq_ignore_ascii_case(&base_scenario)))
            && (s.scenario_hash.is_empty() || report.session_meta.scenario_hash.is_empty()
                || s.scenario_hash == report.session_meta.scenario_hash)
    }).take(20).collect();
    if history_excl.is_empty() || (is_aggregated_view && history_excl.len() < 2) { return None; }

    let (base_metrics, cur_metrics) =
        CompareMetrics::pair_from_report_and_history(report, &history_excl);
    let conclusions = generate_preset_conclusions_i18n(&base_metrics, &cur_metrics, lang);
    let subtitle = match lang {
        UiLang::Zh => format!(
            "{} vs 同场景历史均值 ({} 局)",
            if is_aggregated_view { "当前聚合均值" } else { "本局" },
            history_excl.len()
        ),
        UiLang::En => format!(
            "{} vs Scenario Avg ({} runs)",
            if is_aggregated_view {
                "Aggregated Mean"
            } else {
                "Current Run"
            },
            history_excl.len()
        ),
    };
    Some((conclusions, subtitle))
}

// ============================================================================
// 单元测试
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::data::ScenarioCategory;
    use crate::types::{
        FlickKinetics, InitialLandingClassificationPct, OverallSummary, ReactionTimeFunnelMs,
        SmoothnessAndMechanics, TrackingAnalysis,
    };
    use std::path::PathBuf;

    #[test]
    fn missing_accuracy_is_not_zero_percent_or_a_stability_claim() {
        let no = AiCoachSessionReport::default();
        let mut yes = no.clone();
        yes.session_meta.integrity_check.telemetry_shots_fired = 12;
        let a = CompareMetrics::from_report(&no);
        let b = CompareMetrics::from_report(&yes);
        assert_eq!(a.accuracy, None);
        assert_eq!(b.accuracy, Some(0.0));
        for (x, y) in [(&a, &b), (&b, &a)] {
            let result = generate_preset_conclusions_i18n(x, y, UiLang::En);
            assert_eq!(result.len(), 1);
            assert!(result[0].text.contains("Insufficient comparable"));
        }
    }

    fn sample_summary_entry(
        acc: f32,
        kills: u32,
        avg_ttk_ms: f32,
        overshoot_pct: f32,
        ldlj: f32,
    ) -> SessionSummaryEntry {
        SessionSummaryEntry {
            goal_evidence: None,
            path: PathBuf::from("dummy.json"),
            file_name: "dummy.json".to_string(),
            scenario_name: "1wall 6targets small".to_string(),
            scenario_hash: "real_hash".to_string(),
            timestamp_utc: "2026-11-30T10:00:00Z".to_string(),
            epoch_ms: 1_796_000_000_000,
            date_label: "2026-11-30 10:00".to_string(),
            date_day: "2026-11-30".to_string(),
            category: ScenarioCategory::Static,
            coordinate_system: "view_aligned_target_plane_normalized_uv".to_string(),
            is_backfill: false,
            is_synthetic: false,
            is_empty_run: false,
            is_incomplete: false,
            had_pause: false,
            score_known: true,
            official_score: 100.0,
            accuracy_pct: acc,
            kills_total: kills,
            avg_ttk_ms,
            on_target_initial_pct: 55.0,
            overshoot_pct,
            ldlj,
            path_eff_pct: 85.0,
            max_on_target_streak_ms: 0.0,
            sector_settings: None,
            modified_epoch_secs: 1_796_000_000,
            duration_sec: 60.0,
            cm_per_360: Some(35.0),
        }
    }

    #[test]
    fn test_generate_conclusions_positive_and_negative_all_dimensions() {
        let base = CompareMetrics {
            accuracy: Some(85.0),
            ttk_ms: 560.0,
            reaction_time_ms: 195.0,
            smoothness_score: 68.0,
            overflick_rate: 22.0,
            overflick_unavailable: false,
            reaction_is_reversal: false,
            time_on_target_pct: Some(50.0),
            max_on_target_streak_ms: None,
        };
        let improved = CompareMetrics {
            accuracy: Some(88.5),
            ttk_ms: 515.0,
            reaction_time_ms: 175.0,
            smoothness_score: 76.0,
            overflick_rate: 17.5,
            overflick_unavailable: false,
            reaction_is_reversal: false,
            time_on_target_pct: Some(54.0),
            max_on_target_streak_ms: None,
        };

        let pos = generate_preset_conclusions(&base, &improved);
        assert_eq!(pos.len(), 6);
        assert!(pos.iter().all(|c| c.insight_type == InsightType::Positive));
        assert!(pos.iter().any(|c| c.text.contains("命中率显著提升")));
        assert!(pos.iter().any(|c| c.text.contains("起手反应变快")));
        assert!(pos.iter().any(|c| c.text.contains("平均击杀耗时缩短")));
        assert!(pos.iter().any(|c| c.text.contains("平滑度评分提高")));
        assert!(pos.iter().any(|c| c.text.contains("过冲（Overflick）比例减少")));
        assert!(pos.iter().any(|c| c.text.contains("在靶保持率提升")));

        let regressed = CompareMetrics {
            accuracy: Some(81.5),
            ttk_ms: 610.0,
            reaction_time_ms: 218.0,
            smoothness_score: 60.0,
            overflick_rate: 27.5,
            overflick_unavailable: false,
            reaction_is_reversal: false,
            time_on_target_pct: Some(46.0),
            max_on_target_streak_ms: None,
        };
        let neg = generate_preset_conclusions(&base, &regressed);
        assert_eq!(neg.len(), 6);
        assert!(neg.iter().all(|c| c.insight_type == InsightType::Negative));
        assert!(neg.iter().any(|c| c.text.contains("命中率出现下滑")));
        assert!(neg.iter().any(|c| c.text.contains("起手反应变慢")));
        assert!(neg.iter().any(|c| c.text.contains("平均击杀耗时增加")));
        assert!(neg.iter().any(|c| c.text.contains("平滑度下降")));
        assert!(neg.iter().any(|c| c.text.contains("Overflick（拉枪过头）比例增加")));
        assert!(neg.iter().any(|c| c.text.contains("在靶保持率下降")));
    }

    #[test]
    fn test_generate_conclusions_neutral_and_bilingual() {
        let base = CompareMetrics {
            accuracy: Some(90.0),
            ttk_ms: 580.0,
            reaction_time_ms: 180.0,
            smoothness_score: 72.0,
            overflick_rate: 20.0,
            overflick_unavailable: false,
            reaction_is_reversal: false,
            time_on_target_pct: None,
            max_on_target_streak_ms: None,
        };
        let near = CompareMetrics {
            accuracy: Some(90.8),
            ttk_ms: 572.0,
            reaction_time_ms: 174.0,
            smoothness_score: 73.5,
            overflick_rate: 21.0,
            overflick_unavailable: false,
            reaction_is_reversal: false,
            time_on_target_pct: None,
            max_on_target_streak_ms: None,
        };

        let zh = generate_preset_conclusions_i18n(&base, &near, UiLang::Zh);
        assert_eq!(zh.len(), 1);
        assert_eq!(zh[0].insight_type, InsightType::Neutral);
        assert!(zh[0].text.contains("非常稳定"));
        assert!(zh[0].to_rich_text().text().starts_with("● "));

        let en = generate_preset_conclusions_i18n(&base, &near, UiLang::En);
        assert_eq!(en.len(), 1);
        assert_eq!(en[0].insight_type, InsightType::Neutral);
        assert!(en[0].text.contains("consistent"));
    }

    #[test]
    fn test_validity_guards_and_tracking_reversal_wording() {
        // 0 击杀局 (ttk_ms = 0.0)、无平滑度 (0.0)、光束无 Overflick (unavailable = true)
        // 应严格跳过对应维度，绝不触发虚假的 500ms 改善或 Overflick 结论
        let base = CompareMetrics {
            accuracy: Some(60.0),
            ttk_ms: 0.0,
            reaction_time_ms: 210.0,
            smoothness_score: 0.0,
            overflick_rate: 0.0,
            overflick_unavailable: true,
            reaction_is_reversal: true,
            time_on_target_pct: Some(32.0),
            max_on_target_streak_ms: None,
        };
        let current = CompareMetrics {
            accuracy: Some(60.5),
            ttk_ms: 600.0,
            reaction_time_ms: 180.0,
            smoothness_score: 75.0,
            overflick_rate: 25.0,
            overflick_unavailable: true,
            reaction_is_reversal: true,
            time_on_target_pct: Some(33.0),
            max_on_target_streak_ms: None,
        };

        let zh = generate_preset_conclusions_i18n(&base, &current, UiLang::Zh);
        assert_eq!(zh.len(), 1);
        assert_eq!(zh[0].insight_type, InsightType::Positive);
        assert!(zh[0].text.contains("折返反应变快"));

        let en = generate_preset_conclusions_i18n(&base, &current, UiLang::En);
        assert_eq!(en.len(), 1);
        assert!(en[0].text.contains("Reversal reaction got faster"));
    }

    #[test]
    fn missing_click_reaction_does_not_compare_reversal_with_visual_start() {
        let mut report = AiCoachSessionReport::default();
        report.shot_events.push(crate::types::ShotEventRecord::default());
        report.tracking_analysis.applicable = true;
        report.tracking_analysis.reversal_reaction_latency_ms_avg = 157.0;
        report.reaction_time_funnel_ms.ttfm_visual_confirmation_avg = 250.0;
        let start = CompareMetrics::from_report(&report);
        report.reaction_time_funnel_ms.ttfm_visual_confirmation_avg = 0.0;
        let reversal = CompareMetrics::from_report(&report);
        assert!(!start.reaction_is_reversal && reversal.reaction_is_reversal);
        for (a, b) in [(&start, &reversal), (&reversal, &start)] {
            let conclusions = generate_preset_conclusions(a, b);
            assert!(conclusions.iter().all(|c| c.insight_type == InsightType::Neutral));
        }
    }

    #[test]
    fn test_from_report_click_and_beam_tracking() {
        let click_rep = AiCoachSessionReport {
            session_meta: crate::types::SessionMeta { integrity_check: crate::types::IntegrityCheck { telemetry_shots_fired: 1000, ..Default::default() }, ..Default::default() },
            overall_summary: OverallSummary {
                accuracy_pct: 91.2,
                kills_total: 95,
                avg_ttk_ms: 585.0,
                ..Default::default()
            },
            reaction_time_funnel_ms: ReactionTimeFunnelMs {
                ttfm_visual_confirmation_avg: 86.5,
                ..Default::default()
            },
            flick_kinetics: FlickKinetics {
                total_flicks_analyzed: 100,
                initial_landing_classification_pct: InitialLandingClassificationPct {
                    on_target_initial: 58.0,
                    overshoot: 22.0,
                    undershoot: 20.0,
                },
                ..Default::default()
            },
            smoothness_and_mechanics: SmoothnessAndMechanics {
                log_dimensionless_jerk_avg: -14.3,
                velocity_cv_steady: 0.35,
                high_freq_tremor_8_25hz_power_ratio: 0.02,
                ..Default::default()
            },
            ..Default::default()
        };

        let m_click = CompareMetrics::from_report(&click_rep);
        assert!((m_click.accuracy.unwrap() - 91.2).abs() < 1e-4);
        assert!((m_click.ttk_ms - 585.0).abs() < 1e-4);
        assert!((m_click.reaction_time_ms - 86.5).abs() < 1e-4);
        assert!(!m_click.reaction_is_reversal);
        assert!(!m_click.overflick_unavailable);
        assert!((m_click.overflick_rate - 22.0).abs() < 1e-4);
        assert!(m_click.smoothness_score > 0.0);
        assert!(m_click.time_on_target_pct.is_none());

        let beam_rep = AiCoachSessionReport {
            is_beam_tracking_session: true,
            overall_summary: OverallSummary {
                accuracy_pct: 59.0,
                kills_total: 0,
                avg_ttk_ms: 0.0,
                ..Default::default()
            },
            flick_kinetics: FlickKinetics {
                total_flicks_analyzed: 0,
                initial_landing_classification_pct: InitialLandingClassificationPct {
                    overshoot: 40.0,
                    ..Default::default()
                },
                ..Default::default()
            },
            tracking_analysis: TrackingAnalysis {
                applicable: true,
                reversal_reaction_latency_ms_avg: 127.4,
                time_on_target_pct: 27.9,
                max_on_target_streak_ms: 2450.0,
                ..Default::default()
            },
            smoothness_and_mechanics: SmoothnessAndMechanics {
                log_dimensionless_jerk_avg: -15.7,
                velocity_cv_steady: 0.78,
                high_freq_tremor_8_25hz_power_ratio: 0.30,
                ..Default::default()
            },
            ..Default::default()
        };

        let m_beam = CompareMetrics::from_report(&beam_rep);
        assert_eq!(m_beam.ttk_ms, 0.0);
        assert!((m_beam.reaction_time_ms - 127.4).abs() < 1e-4);
        assert!(m_beam.reaction_is_reversal);
        assert!(m_beam.overflick_unavailable);
        assert_eq!(m_beam.overflick_rate, 0.0);
        assert_eq!(m_beam.time_on_target_pct, Some(27.9));
        assert_eq!(m_beam.max_on_target_streak_ms, Some(2450.0));
        assert!(m_beam.smoothness_score > 0.0);
        // 非跟靶局不得产出「最长不脱靶时间」样本
        assert!(m_click.max_on_target_streak_ms.is_none());
    }

    /// 跟枪「最长不脱靶时间」必须参与智能对比结论：显著变长判为正提升，显著变短判为退步。
    #[test]
    fn test_max_on_target_streak_conclusions() {
        let make = |streak: Option<f32>| CompareMetrics {
            accuracy: Some(60.0),
            max_on_target_streak_ms: streak,
            ..Default::default()
        };

        let base = make(Some(1200.0));
        let longer = make(Some(1800.0));
        let shorter = make(Some(700.0));

        let pos = generate_preset_conclusions(&base, &longer);
        assert_eq!(pos.len(), 1);
        assert_eq!(pos[0].insight_type, InsightType::Positive);
        assert!(pos[0].text.contains("最长不脱靶时间"));

        let neg = generate_preset_conclusions(&base, &shorter);
        assert_eq!(neg.len(), 1);
        assert_eq!(neg[0].insight_type, InsightType::Negative);

        // 缺失样本（旧存档补算失败 / 非跟靶）不得产出伪结论
        let neutral = generate_preset_conclusions(&base, &make(None));
        assert_eq!(neutral.len(), 1);
        assert_eq!(neutral[0].insight_type, InsightType::Neutral);
    }

    #[test]
    fn test_pair_from_report_and_history_apples_to_apples() {
        let cur_rep = AiCoachSessionReport {
            session_meta: crate::types::SessionMeta { integrity_check: crate::types::IntegrityCheck { telemetry_shots_fired: 1000, ..Default::default() }, ..Default::default() },
            overall_summary: OverallSummary {
                accuracy_pct: 93.0,
                kills_total: 98,
                avg_ttk_ms: 540.0,
                ..Default::default()
            },
            flick_kinetics: FlickKinetics {
                total_flicks_analyzed: 100,
                initial_landing_classification_pct: InitialLandingClassificationPct {
                    overshoot: 16.0,
                    ..Default::default()
                },
                ..Default::default()
            },
            smoothness_and_mechanics: SmoothnessAndMechanics {
                log_dimensionless_jerk_avg: -12.0,
                ..Default::default()
            },
            tracking_analysis: TrackingAnalysis {
                applicable: true,
                max_on_target_streak_ms: 2_100.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut h1 = sample_summary_entry(88.0, 90, 600.0, 23.0, -14.5);
        h1.max_on_target_streak_ms = 800.0;
        let mut h2 = sample_summary_entry(90.0, 92, 580.0, 21.0, -14.0);
        h2.max_on_target_streak_ms = 1_200.0;
        let history = [&h1, &h2];

        let (base, cur) = CompareMetrics::pair_from_report_and_history(&cur_rep, &history);
        assert!((base.accuracy.unwrap() - 89.0).abs() < 1e-4);
        assert!((cur.accuracy.unwrap() - 93.0).abs() < 1e-4);
        assert!((base.ttk_ms - 590.0).abs() < 1e-4);
        assert!((cur.ttk_ms - 540.0).abs() < 1e-4);
        assert_eq!(base.reaction_time_ms, 0.0);
        assert_eq!(cur.reaction_time_ms, 0.0);
        assert!(!base.overflick_unavailable);
        assert!((base.overflick_rate - 22.0).abs() < 1e-4);
        assert!((cur.overflick_rate - 16.0).abs() < 1e-4);
        assert!(cur.smoothness_score > base.smoothness_score + 5.0);

        // P1-C 回归：历史一侧必须复用 `SessionSummaryEntry` 已缓存的连击峰值，
        // 否则「历史进化」页永远看不到「最长不脱靶时间」对比结论。
        assert_eq!(base.max_on_target_streak_ms, Some(1_000.0));
        assert_eq!(cur.max_on_target_streak_ms, Some(2_100.0));

        let conclusions = generate_preset_conclusions(&base, &cur);
        assert!(conclusions.iter().any(|c| {
            c.insight_type == InsightType::Positive && c.text.contains("最长不脱靶时间")
        }));
        assert!(conclusions
            .iter()
            .any(|c| c.insight_type == InsightType::Positive && c.text.contains("命中率")));
        assert!(conclusions
            .iter()
            .any(|c| c.insight_type == InsightType::Positive && c.text.contains("击杀耗时")));
        assert!(conclusions
            .iter()
            .any(|c| c.insight_type == InsightType::Positive && c.text.contains("平滑度")));
        assert!(conclusions
            .iter()
            .any(|c| c.insight_type == InsightType::Positive && c.text.contains("过冲")));
    }

    #[test]
    fn test_compute_scenario_history_conclusions_excludes_current_and_synthetic() {
        let mut cur_rep = AiCoachSessionReport::default();
        cur_rep.session_meta.scenario_name = "1wall 6targets small (Live Capture)".to_string();
        cur_rep.overall_summary.accuracy_pct = 94.0;
        cur_rep.session_meta.integrity_check.telemetry_shots_fired = 100;
        cur_rep.overall_summary.kills_total = 100;
        cur_rep.overall_summary.avg_ttk_ms = 530.0;

        let mut cur_entry = sample_summary_entry(94.0, 100, 530.0, 15.0, -13.0);
        cur_entry.path = PathBuf::from("cur.json");

        // 仅 1 局有效记录 + 1 局合成数据 -> 不足 2 局有效局，应返回 None
        let mut synth = sample_summary_entry(60.0, 40, 900.0, 40.0, -17.0);
        synth.path = PathBuf::from("synth.json");
        synth.is_synthetic = true;
        assert!(compute_scenario_history_conclusions(
            &cur_rep,
            &[cur_entry.clone(), synth.clone()],
            Some(cur_entry.path.as_path()),
            false,
            UiLang::Zh,
        )
        .is_none());

        // 加入 2 局历史有效记录 -> 排除当前局自身与合成局，仅以 2 局历史均值作基准
        let mut h1 = sample_summary_entry(86.0, 85, 620.0, 22.0, -14.5);
        h1.path = PathBuf::from("h1.json");
        h1.epoch_ms -= 2000;
        let mut h2 = sample_summary_entry(88.0, 87, 600.0, 20.0, -14.2);
        h2.path = PathBuf::from("h2.json");
        h2.epoch_ms -= 1000;

        let mut later = sample_summary_entry(5.0, 3, 1500.0, 60.0, -30.0);
        later.epoch_ms += 10_000;
        later.path = PathBuf::from("future.json");
        let (conclusions, subtitle) = compute_scenario_history_conclusions(
            &cur_rep,
            &[later, cur_entry.clone(), synth, h1, h2],
            Some(cur_entry.path.as_path()),
            false,
            UiLang::Zh,
        )
        .expect("should compute scenario history conclusions with 2 prior valid runs");
        assert!(subtitle.contains("2 局"));
        assert!(conclusions
            .iter()
            .any(|c| c.insight_type == InsightType::Positive && c.text.contains("命中率")));
    }
}
