//! 灵敏度教练与灵敏度实验室（`src/gui/sens_lab.rs`）。
//!
//! 双层解耦架构：
//! - **Layer 1（本地确定性生物力学分析与可视化）**：仅在应用内运行，基于 500Hz 3D 遥测指标
//!   构建多梯度（`±0.35 cm/360°` 聚合）生物力学损失函数 `L(S)`、对数空间加权二次抛物线拟合、
//!   手腕/手臂转轴断层（Pivot Fault）检测与交错式 5 档无盲目实验向导；
//! - **Layer 2（纯客观 AI 灵敏度裁判数据包导出）**：严格遵守防污染铁律，
//!   导出的 Markdown / 剪贴板数据包**只包含客观物理分组统计表、分角度段增益与硬件档案**，
//!   绝不混入本地拟合的 `optimal_cm_per_360`、`FittedSweetSpot`、`kinematic_loss` 或任何主观推荐，
//!   由外部大模型/AI 教练独立给出裁判意见与交叉复核。

#![allow(float_literal_f32_fallback)]

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{self, *};
use serde::{Deserialize, Serialize};

use crate::collector::sensitivity::{
    format_sens_for_scale, from_cm_per_360_with_fov, max_cm_per_360_for_scale,
    to_cm_per_360_with_fov, SensScale,
};
use crate::gui::data::{
    format_epoch_ms_short_local, has_tracking_gain, is_backfill_coordinate_system,
    is_synthetic_scenario_hash, parse_timestamp_utc_to_epoch_ms, SessionSummaryEntry,
};
use crate::gui::i18n::{tr, UiLang};
use crate::gui::settings::{
    ai_coach_dir_for_save_dir, find_grip_preset, normalize_mousepad_glide,
    normalize_mousepad_surface, open_folder_or_select_file,
};
use crate::gui::theme::{palette, RichTextExt};
use crate::gui::widgets::paint_specular_top;
use crate::types::{AiCoachSessionReport, SensitivityMeta};

// ============================================================================
// Layer 1：确定性多维生物力学损失函数 & 加权二次拟合引擎（仅应用内使用）
// ============================================================================

/// 目标游戏瞄准力学侧重配置（仅用于 Layer 1 应用内损失权重，绝不写入 AI 导出包）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetGameProfile {
    /// 战术静点与高精度微调（Valorant / CS2 / 卡拉彼丘狙击与架枪）
    TacticalFlick,
    /// 混合竞技场与转火跟枪均衡（Apex / Overwatch / 卡拉彼丘连射与身法拉扯）
    HybridArena,
    /// 纯粹高频跟靶与折返控制（Quake / 控球跟枪专项）
    PureTracking,
}

impl TargetGameProfile {
    pub const ALL: [TargetGameProfile; 3] = [
        TargetGameProfile::TacticalFlick,
        TargetGameProfile::HybridArena,
        TargetGameProfile::PureTracking,
    ];

    pub fn label(self, lang: UiLang) -> &'static str {
        match self {
            Self::TacticalFlick => tr(
                lang,
                "短 TTK（定位为主）",
                "Short TTK (Clicking-Focused)",
            ),
            Self::HybridArena => tr(
                lang,
                "均衡（定位与跟枪兼顾）",
                "Balanced (Clicking & Tracking)",
            ),
            Self::PureTracking => tr(
                lang,
                "长 TTK（跟枪为主）",
                "Long TTK (Tracking-Focused)",
            ),
        }
    }

    fn has_evidence(self, clicking: bool, tracking: bool) -> bool {
        match self {
            Self::TacticalFlick => clicking,
            Self::PureTracking => tracking,
            Self::HybridArena => clicking || tracking,
        }
    }

    pub fn objective_tag(self) -> &'static str {
        match self {
            Self::TacticalFlick => "Short TTK (Clicking / Precision-Focused)",
            Self::HybridArena => "Balanced (Clicking & Tracking)",
            Self::PureTracking => "Long TTK (Tracking-Focused)",
        }
    }
}

/// 单灵敏度梯度（按 `±0.35 cm/360°` 聚合、剔除首局热身冷启动后）的纯客观生物力学汇总
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SensBucketMetrics {
    pub cm_per_360: f64,
    /// 该梯度下全部有效对局数（含首局冷启动热身）
    pub total_runs: usize,
    /// 实际计入聚合的计分局数（当 total_runs >= 2 时已自动剔除首局冷启动热身）
    pub scored_runs: usize,
    /// 命中率中位数（%）
    pub accuracy_median_pct: f64,
    /// 官方分数中位数
    pub score_median: f64,
    /// 有实际着陆分类的非光束计分局数；无样本时不展示点击指标。
    #[serde(default)]
    pub clicking_runs: usize,
    /// 甩枪一步到位率（%）
    pub on_target_initial_pct: f64,
    /// 过冲占比（%）
    pub overshoot_pct: f64,
    /// 欠冲占比（%）
    pub undershoot_pct: f64,
    /// 微调平均耗时（ms）
    pub micro_corr_ms: f64,
    /// 8-25Hz 高频生理震颤能量占比（0.0 ~ 1.0）
    pub tremor_8_25hz_ratio: f64,
    /// 无量纲加加速度平滑度（LDLJ，越接近 0 越平滑）
    pub ldlj_smoothness: f64,
    /// 点击前 12ms 牵拉漂移（归一化靶半径 R）
    pub click_drift_norm: f64,
    /// 适用跟枪分析的计分局数；低速跟枪可能有 RMSE、折返观测但无可用增益。
    pub tracking_runs: usize,
    #[serde(default)]
    pub tracking_gain_runs: usize,
    /// 稳态跟靶速度增益均值（1.0 = 同步）
    pub tracking_gain_mean: f64,
    /// 稳态角度误差 RMSE（°）
    pub tracking_rmse_deg: f64,
    /// 折返反应延迟（ms）
    pub tracking_reversal_ms: f64,
    /// 小角度微调（<3°）着陆增益中位数（0 表示无样本）
    pub gain_micro_under_3deg: f64,
    /// 中角度手腕区（3–18°）着陆增益中位数（0 表示无样本）
    pub gain_wrist_3_to_18deg: f64,
    /// 大角度手臂区（>18°）着陆增益中位数（0 表示无样本）
    pub gain_arm_over_18deg: f64,
    /// 局内末段较初段的命中率漂移（末段 - 初段，百分比点 pp）
    pub fatigue_acc_drift_pp: f64,
    /// 实测 Yaw 回归线性度 R² 中位数（0 表示旧 JSON 无该字段）
    pub empirical_r2_median: f64,
    /// 该桶内是否存在疑似鼠标加速的对局
    pub any_accel_suspected: bool,
    /// 该桶覆盖的场景列表
    pub scenarios: Vec<String>,
}

impl SensBucketMetrics {
    fn has_tracking_gain(&self) -> bool {
        self.tracking_gain_runs > 0
    }

    /// 均衡型至少有一类达到计分局要求，不把同一局的两类证据算作两局。
    fn eligible_runs(&self, profile: TargetGameProfile) -> usize {
        match profile {
            TargetGameProfile::TacticalFlick => self.clicking_runs,
            TargetGameProfile::PureTracking => self.tracking_gain_runs,
            TargetGameProfile::HybridArena => self.clicking_runs.max(self.tracking_gain_runs),
        }
    }

    fn tracking_summary(&self) -> String {
        if self.tracking_runs == 0 {
            return "—".to_string();
        }
        let gain = if self.has_tracking_gain() {
            format!("{:.2}", self.tracking_gain_mean)
        } else {
            "—".to_string()
        };
        format!("{gain} / {:.2}°", self.tracking_rmse_deg)
    }
}

/// 应用内复合生物力学损失函数 `L(S)`（越低代表该灵敏度下控制代价越小；仅限 Layer 1 展示）
pub fn compute_kinematic_loss(m: &SensBucketMetrics, profile: TargetGameProfile) -> f64 {
    // 1. 甩枪失准率：过冲在实操中比欠冲更难二次修正，赋 1.15x 惩罚系数
    let flick_err = (m.overshoot_pct * 1.15 + m.undershoot_pct * 0.85) / 100.0;
    // 2. 微调时间代价（以 150ms 为归一化参考）
    let micro_cost = (m.micro_corr_ms / 150.0).clamp(0.0, 2.5);
    // 3. 生理震颤代价（8-25Hz 占比 > 0.08 即显著抖动）
    let tremor_cost = (m.tremor_8_25hz_ratio / 0.12).clamp(0.0, 2.5);

    // 4-6. 跟枪维度（无跟枪样本时取中性常量，避免惩罚纯静态测试桶）
    let gain_err = if m.has_tracking_gain() {
        ((m.tracking_gain_mean - 1.0).abs() / 0.25).clamp(0.0, 2.5)
    } else {
        0.35
    };
    let rmse_cost = if m.tracking_runs > 0 {
        (m.tracking_rmse_deg / 3.5).clamp(0.0, 2.5)
    } else {
        0.35
    };
    let rev_cost = if m.tracking_reversal_ms > 0.0 {
        ((m.tracking_reversal_ms - 140.0).max(0.0) / 140.0).clamp(0.0, 2.5)
    } else {
        0.35
    };

    let (w_flick, w_micro, w_tremor, w_gain, w_rmse, w_rev) = match profile {
        TargetGameProfile::TacticalFlick => (0.34, 0.22, 0.24, 0.06, 0.08, 0.06),
        TargetGameProfile::HybridArena => (0.20, 0.14, 0.16, 0.20, 0.16, 0.14),
        TargetGameProfile::PureTracking => (0.05, 0.05, 0.15, 0.30, 0.25, 0.20),
    };

    w_flick * flick_err
        + w_micro * micro_cost
        + w_tremor * tremor_cost
        + w_gain * gain_err
        + w_rmse * rmse_cost
        + w_rev * rev_cost
}

/// 5 档交错式对数梯度向导的单个测试台阶
#[derive(Debug, Clone)]
pub struct GuidedSensStep {
    pub step_index: usize,
    /// 相对基准灵敏度倍率标签（如 `"基准 (0%)"`、`"-8% (更慢)"`）
    pub label_zh: &'static str,
    pub label_en: &'static str,
    /// 相对基准灵敏度速率的偏移（如 -0.08 表示降速 8% -> cm/360° 变大）
    pub pct_delta: f64,
    pub target_cm_per_360: f64,
    /// 换算为当前所选游戏比例的精确数值（方便一键复制填入 KovaaK's）
    pub target_game_sens: Option<f64>,
    pub warmup_runs_required: usize,
    pub scored_runs_required: usize,
}

/// 生成 5 档交错对数梯度（`0%, -8%, +8%, -16%, +16%`）以抵消疲劳单调漂移与热身偏差
pub fn generate_guided_ladder(
    base_cm: f64,
    scale: SensScale,
    dpi: f64,
) -> Vec<GuidedSensStep> {
    let fov = scale.default_fov().unwrap_or(103.0);
    generate_guided_ladder_with_fov(base_cm, scale, dpi, fov)
}

/// 带 FOV 参数的 5 档交错对数梯度生成
pub fn generate_guided_ladder_with_fov(
    base_cm: f64,
    scale: SensScale,
    dpi: f64,
    fov: f64,
) -> Vec<GuidedSensStep> {
    // 试算与导出保留真实基准；超出向导的工作区间时不能捏造 8 或 120 cm 的基准档。
    if !(8.0..=120.0).contains(&base_cm) {
        return Vec::new();
    }
    // 速度倍率 = 1 + pct_delta；物理 cm/360° 与速度成反比
    let specs: [(&str, &str, f64); 5] = [
        ("① 基准 (0%)", "① Base (0%)", 0.00),
        ("② 降速 (-8%)", "② Slower (-8%)", -0.08),
        ("③ 提速 (+8%)", "③ Faster (+8%)", 0.08),
        ("④ 更稳 (-16%)", "④ Much Slower (-16%)", -0.16),
        ("⑤ 更活 (+16%)", "⑤ Much Faster (+16%)", 0.16),
    ];

    specs
        .iter()
        .enumerate()
        .map(|(idx, &(lz, le, pct))| {
            let cm = ((base_cm / (1.0 + pct)) * 100.0).round() / 100.0;
            let game_sens = from_cm_per_360_with_fov(scale, cm, dpi, fov);
            GuidedSensStep {
                step_index: idx + 1,
                label_zh: lz,
                label_en: le,
                pct_delta: pct,
                target_cm_per_360: cm,
                target_game_sens: game_sens,
                warmup_runs_required: 1,
                scored_runs_required: 2,
            }
        })
        .collect()
}

/// Layer 1 二次拟合结论（带严格统计门禁）
#[derive(Debug, Clone)]
pub enum SensFitVerdict {
    /// 档位、证据或谷底形态不足：仅给出复测提示。
    ProbeOnly {
        bucket_count: usize,
        suggested_next_cm: Option<f64>,
        reason_zh: String,
        reason_en: String,
    },
    /// 实测支持单一谷底，给出拟合估计及其两侧的实测档位，供复测。
    FittedSweetSpot {
        fitted_buckets: usize,
        scored_runs: usize,
        optimal_cm_per_360: f64,
        band_min_cm: f64,
        band_max_cm: f64,
        /// `y = a*x^2 + b*x + c`，其中 `x = ln(cm_per_360)`
        quad_a: f64,
        quad_b: f64,
        quad_c: f64,
        /// 是否检测到手腕区（3–18°）与手臂区（>18°）增益断层（|Δgain| >= 0.12）
        pivot_fault_detected: bool,
        pivot_fault_delta: f64,
    },
}

/// 高斯消元求解 3×3 线性方程组 `A * x = b`（无第三方矩阵库依赖）
fn solve_3x3(mut a: [[f64; 3]; 3], mut b: [f64; 3]) -> Option<[f64; 3]> {
    for col in 0..3 {
        // 列主元选取防止病态除法
        let mut pivot_row = col;
        let mut max_val = a[col][col].abs();
        for (r, row) in a.iter().enumerate().skip(col + 1) {
            if row[col].abs() > max_val {
                max_val = row[col].abs();
                pivot_row = r;
            }
        }
        if max_val < 1e-12 {
            return None;
        }
        if pivot_row != col {
            a.swap(col, pivot_row);
            b.swap(col, pivot_row);
        }
        let diag = a[col][col];
        for r in (col + 1)..3 {
            let factor = a[r][col] / diag;
            for c in col..3 {
                a[r][c] -= factor * a[col][c];
            }
            b[r] -= factor * b[col];
        }
    }
    let mut x = [0.0_f64; 3];
    for i in (0..3).rev() {
        let mut sum = b[i];
        for c in (i + 1)..3 {
            sum -= a[i][c] * x[c];
        }
        if a[i][i].abs() < 1e-12 {
            return None;
        }
        x[i] = sum / a[i][i];
    }
    if x.iter().all(|v| v.is_finite()) {
        Some(x)
    } else {
        None
    }
}

const CLUSTER_TOL_CM: f64 = 0.35;

/// 未提供当前试算基准时，不能将排序首档猜作当前档。
pub fn fit_sensitivity_curve(
    buckets: &[SensBucketMetrics],
    profile: TargetGameProfile,
) -> SensFitVerdict {
    let base = match buckets {
        [only] => Some(only.cm_per_360),
        _ => None,
    };
    fit_sensitivity_curve_at(buckets, profile, base)
}

/// 试探方向只参考当前档，且只能给出与实际基准同向、尚未覆盖的下一档。
fn next_probe(buckets: &[SensBucketMetrics], profile: TargetGameProfile, base: f64) -> Option<f64> {
    let b = buckets.iter().min_by(|a, b| {
        (a.cm_per_360 - base).abs().total_cmp(&(b.cm_per_360 - base).abs())
    })?;
    let clicking = b.clicking_runs > 0;
    let tracking = b.has_tracking_gain();
    if (b.cm_per_360 - base).abs() > CLUSTER_TOL_CM || !profile.has_evidence(clicking, tracking) {
        return None;
    }
    let slow = (clicking && b.overshoot_pct > b.undershoot_pct + 6.0)
        || (tracking && b.tracking_gain_mean > 1.08);
    let fast = (clicking && b.undershoot_pct > b.overshoot_pct + 6.0)
        || (tracking && b.tracking_gain_mean < 0.92);
    let factor = match (slow, fast) {
        (true, false) => 1.10,
        (false, true) => 0.90,
        _ => return None,
    };
    let next = (base * factor * 100.0).round() / 100.0;
    (next > 1.0 && next < 250.0 && buckets.iter().all(|x| (x.cm_per_360 - next).abs() > CLUSTER_TOL_CM))
        .then_some(next)
}

/// 在 `x = ln(cm_per_360)` 空间加权拟合；不外推，不拿样本数充当统计置信度。
fn fit_sensitivity_curve_at(
    buckets: &[SensBucketMetrics],
    profile: TargetGameProfile,
    base: Option<f64>,
) -> SensFitVerdict {
    let probe = |suggested_next_cm, zh: &str, en: &str| SensFitVerdict::ProbeOnly {
        bucket_count: buckets.len(),
        suggested_next_cm,
        reason_zh: zh.to_string(),
        reason_en: en.to_string(),
    };
    if buckets.len() < 3 {
        return probe(
            base.and_then(|cm| next_probe(buckets, profile, cm)),
            "至少需要 3 个不同档位。请在同一场景下，每档完成 1 局热身和至少 2 局计分。",
            "Test at least 3 steps on the same scenario, with 1 warmup and 2 scored runs each.",
        );
    }

    // 单局试用或缺少当前类型证据的档位仍保留在原始表中，不干扰已完成的实验。
    let mut points: Vec<_> = buckets
        .iter()
        .filter(|b| b.eligible_runs(profile) >= 2)
        .map(|b| (b, compute_kinematic_loss(b, profile)))
        .collect();
    if points.len() < 3 {
        return probe(
            None,
            "符合训练侧重的档位不足 3 个。请在同一场景下为每档补足至少 2 局有效计分。",
            "Use at least 3 steps with 2 scored runs each for this profile on the same scenario.",
        );
    }
    // 不能把场景本身的难度差异归因于灵敏度。
    let scenarios = &points[0].0.scenarios;
    if scenarios.len() != 1
        || scenarios[0].trim().is_empty()
        || points.iter().any(|(b, _)| b.scenarios != *scenarios)
    {
        return probe(
            None,
            "请将「分析场景」限定为同一个场景。不同任务的难度差异会干扰灵敏度对比。",
            "Filter to one scenario so task difficulty does not bias the comparison.",
        );
    }
    // 不同档混用有/无跟枪或点击的占位值，会人为制造谷底。
    let coverage = |b: &SensBucketMetrics| {
        (
            b.clicking_runs > 0,
            b.tracking_runs > 0,
            b.has_tracking_gain(),
            b.tracking_reversal_ms > 0.0,
        )
    };
    if points.iter().any(|(b, _)| coverage(b) != coverage(points[0].0)) {
        return probe(
            None,
            "各档的定位、跟枪或折返数据不齐。请在相同训练条件下补测。",
            "Clicking, tracking or reversal coverage differs. Retest under the same conditions.",
        );
    }

    // 观察值本身应当先降后升。平坦、单调、锯齿或多谷曲线即使能解出正二次项，也不作推荐。
    points.sort_by(|a, b| a.0.cm_per_360.total_cmp(&b.0.cm_per_360));
    let best = (0..points.len())
        .min_by(|&i, &j| points[i].1.total_cmp(&points[j].1))
        .unwrap();
    let last = points.len() - 1;
    if best == 0 || best == last {
        return probe(
            None,
            "目前没有两侧都更差的实测低点。请复测边缘档位，并在相邻档补充对照。",
            "No observed minimum with higher loss on both sides. Retest the edges and adjacent steps.",
        );
    }
    let unstable = || probe(
        None,
        "实测曲线没有稳定的单一谷底。请在同一场景复测，不要据此直接改灵敏度。",
        "No stable single minimum. Repeat the same scenario before changing sensitivity.",
    );
    if points[best].1 == points[best + 1].1
        || !points[..=best].is_sorted_by(|a, b| a.1 >= b.1)
        || !points[best..].is_sorted_by(|a, b| a.1 <= b.1)
    {
        return unstable();
    }

    // 正规方程加权最小二乘：minimize Σ w_i * (a*x_i^2 + b*x_i + c - y_i)^2
    let mut s0 = 0.0_f64;
    let mut s1 = 0.0_f64;
    let mut s2 = 0.0_f64;
    let mut s3 = 0.0_f64;
    let mut s4 = 0.0_f64;
    let mut sy0 = 0.0_f64;
    let mut sy1 = 0.0_f64;
    let mut sy2 = 0.0_f64;

    let mut pivot_fault_detected = false;
    let mut pivot_fault_delta = 0.0_f64;
    for &(b, y) in &points {
        let x = b.cm_per_360.ln();
        let n = b.scored_runs;
        let w = (n as f64).sqrt();
        let x2 = x * x;
        let x3 = x2 * x;
        let x4 = x2 * x2;
        s0 += w;
        s1 += w * x;
        s2 += w * x2;
        s3 += w * x3;
        s4 += w * x4;
        sy0 += w * y;
        sy1 += w * x * y;
        sy2 += w * x2 * y;

        // 检测手腕区 (3-18°) 与手臂区 (>18°) 的转轴断层（Pivot Fault）
        if b.gain_wrist_3_to_18deg > 0.5 && b.gain_arm_over_18deg > 0.5 {
            let delta = (b.gain_wrist_3_to_18deg - b.gain_arm_over_18deg).abs();
            if delta >= 0.12 {
                pivot_fault_detected = true;
                if delta > pivot_fault_delta {
                    pivot_fault_delta = delta;
                }
            }
        }
    }

    let mat = [[s4, s3, s2], [s3, s2, s1], [s2, s1, s0]];
    let rhs = [sy2, sy1, sy0];
    let Some([quad_a, quad_b, quad_c]) = solve_3x3(mat, rhs) else {
        return unstable();
    };
    if quad_a <= 1e-4 {
        return unstable();
    }
    // 仅在实测最低档的相邻两档间插值。复测范围取这两档，不虚构固定误差带。
    let band_min_cm = points[best - 1].0.cm_per_360;
    let band_max_cm = points[best + 1].0.cm_per_360;
    let optimal_cm_per_360 = ((-quad_b / (2.0 * quad_a)).exp() * 100.0).round() / 100.0;
    if !(band_min_cm < optimal_cm_per_360 && optimal_cm_per_360 < band_max_cm) {
        return unstable();
    }

    SensFitVerdict::FittedSweetSpot {
        fitted_buckets: points.len(),
        scored_runs: points.iter().map(|(b, _)| b.scored_runs).sum(),
        optimal_cm_per_360,
        band_min_cm,
        band_max_cm,
        quad_a,
        quad_b,
        quad_c,
        pivot_fault_detected,
        pivot_fault_delta,
    }
}

// ============================================================================
// 二期算法扩展接口预留（ViewModel 与三大类最佳灵敏度占位，零改动现有拟合）
// ============================================================================

/// 二期大类分项最佳灵敏度占位槽（Clicking / Tracking / Switching）。
#[allow(dead_code)]
#[derive(Debug, Clone, Default)]
pub(crate) struct CategoryBestSlot {
    pub(crate) category_key: &'static str,
    pub(crate) best_cm_per_360: Option<f64>,
    pub(crate) sample_runs: usize,
}

/// 灵敏度教练页只读视图模型：将渲染层与拟合算法解耦，供二期直接替换算法提供方。
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub(crate) struct SensHeroViewModel {
    pub(crate) has_sweet_spot: bool,
    /// 拟合谷底物理灵敏度（`FittedSweetSpot` 专属；低置信态为 `None`）
    pub(crate) optimal_cm: Option<f64>,
    pub(crate) recommended_band_cm: Option<(f64, f64)>,
    pub(crate) category_slots: Vec<CategoryBestSlot>,
}

/// 从现有 `SensFitVerdict` 构造只读视图模型（严禁写入客观导出包）。
#[allow(dead_code)]
pub(crate) fn build_sens_hero_viewmodel(verdict: &SensFitVerdict) -> SensHeroViewModel {
    match verdict {
        SensFitVerdict::FittedSweetSpot {
            optimal_cm_per_360,
            band_min_cm,
            band_max_cm,
            ..
        } => SensHeroViewModel {
            has_sweet_spot: true,
            optimal_cm: Some(*optimal_cm_per_360),
            recommended_band_cm: Some((*band_min_cm, *band_max_cm)),
            category_slots: Vec::new(),
        },
        _ => SensHeroViewModel {
            has_sweet_spot: false,
            optimal_cm: None,
            recommended_band_cm: None,
            category_slots: Vec::new(),
        },
    }
}

// ============================================================================
// 真实历史对局按物理 cm/360° 聚合（±0.35 cm 聚类 + 自动剔除首局热身）
// ============================================================================

/// 轻量缓存：单局提取后的灵敏度实验特征（避免每帧重读 JSON；兼容无 sensitivity 元数据的历史 3D 对局）
#[derive(Debug, Clone, Default)]
struct CachedSensRun {
    calibration: Option<SensitivityMeta>,
    /// 仅全部历史允许用文件时间兜底排序；本轮实验必须有报告记录的开局时间。
    epoch_ms: u64,
    has_recorded_start: bool,
    scenario_name: String,
    /// 该局记录到的物理 cm/360°；旧版未记录灵敏度的历史 3D 局为 `None`（可供静默教练参考，不进多梯度物理桶）
    cm_per_360: Option<f64>,
    is_beam_tracking: bool,
    accuracy_pct: f64,
    official_score: f64,
    on_target_initial_pct: f64,
    overshoot_pct: f64,
    undershoot_pct: f64,
    micro_corr_ms: f64,
    tremor_8_25hz_ratio: f64,
    ldlj: f64,
    click_drift_norm: f64,
    tracking_applicable: bool,
    tracking_gain_mean: Option<f64>,
    tracking_rmse_deg: f64,
    tracking_reversal_ms: f64,
    gain_micro_under_3deg: Option<f64>,
    gain_wrist_3_to_18deg: Option<f64>,
    gain_arm_over_18deg: Option<f64>,
    fatigue_acc_drift_pp: Option<f64>,
    empirical_r2: f64,
    accel_suspected: bool,
    mid_run_changed: bool,
    /// 八方向扇区累计样本数（顺序 `E, NE, N, NW, W, SW, S, SE`）
    octant_counts: [u32; 8],
    /// 八方向扇区累计命中数（`count * acc_pct / 100`），用于跨局加权汇总 weakest octant
    octant_hits: [f32; 8],
}

impl CachedSensRun {
    fn has_click_data(&self) -> bool {
        !self.is_beam_tracking
            && (self.overshoot_pct > 0.5 || self.undershoot_pct > 0.5 || self.on_target_initial_pct > 0.5)
    }
}

fn median_f64(vals: &mut [f64]) -> f64 {
    if vals.is_empty() {
        return 0.0;
    }
    vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = vals.len();
    if n % 2 == 1 {
        vals[n / 2]
    } else {
        0.5 * (vals[n / 2 - 1] + vals[n / 2])
    }
}

fn extract_sens_run_from_report(
    entry: &SessionSummaryEntry,
    report: &AiCoachSessionReport,
) -> Option<CachedSensRun> {
    // 严格剔除逐帧不完整局、回填占位、合成演示与 0 发空局
    if report.session_meta.integrity_check.incomplete_frames()
        || entry.is_backfill
        || entry.is_synthetic
        || entry.is_empty_run
        || is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system)
        || is_synthetic_scenario_hash(&report.session_meta.scenario_hash)
    {
        return None;
    }
    let (cm_per_360, empirical_r2, accel_suspected, mid_run_changed) =
        if let Some(sens) = report.session_meta.sensitivity.as_ref() {
            let cm = if sens.cm_per_360.is_finite()
                && sens.cm_per_360 > 1.0
                && sens.cm_per_360 < 250.0
            {
                Some(sens.cm_per_360 as f64)
            } else if sens.empirical_cm_per_360.is_finite()
                && sens.empirical_cm_per_360 > 1.0
                && sens.empirical_cm_per_360 < 250.0
            {
                Some(sens.empirical_cm_per_360 as f64)
            } else {
                None
            };
            (
                cm,
                sens.empirical_yaw_r2 as f64,
                sens.accel_suspected,
                sens.mid_run_changed,
            )
        } else {
            (None, 0.0, false, false)
        };

    // 从逐发事件提取三角度段着陆增益（<3° 手指微调 / 3–18° 手腕区 / >18° 手臂区）
    let mut g_micro = Vec::new();
    let mut g_wrist = Vec::new();
    let mut g_arm = Vec::new();
    // 与其余 GUI 共用含旧版时序回退的分类，不能把长局或快速点击仅凭发数判作光束。
    let is_beam_tracking = crate::gui::data::is_beam_tick_session(report);
    if !is_beam_tracking {
        for ev in &report.shot_events {
            if !ev.landing_ratio.is_finite() || ev.landing_ratio <= 0.1 || ev.landing_ratio > 3.0 {
                continue;
            }
            let ang = ev.flick_angle_deg.abs();
            if ang < 3.0 {
                g_micro.push(ev.landing_ratio as f64);
            } else if ang <= 18.0 {
                g_wrist.push(ev.landing_ratio as f64);
            } else {
                g_arm.push(ev.landing_ratio as f64);
            }
        }
    }

    let fatigue_drift = if report.intra_run_fatigue_segments.len() >= 2 {
        let first = report.intra_run_fatigue_segments.first().unwrap().acc_pct;
        let last = report.intra_run_fatigue_segments.last().unwrap().acc_pct;
        if first.is_finite() && last.is_finite() {
            Some((last - first) as f64)
        } else {
            None
        }
    } else {
        None
    };

    let landing = &report.flick_kinetics.initial_landing_classification_pct;

    // 八方向扇区命中率样本（顺序 E, NE, N, NW, W, SW, S, SE），仅用于客观包的「薄弱象限」上下文
    let mut octant_counts = [0u32; 8];
    let mut octant_hits = [0f32; 8];
    {
        let da = &report.directional_anisotropy_8way;
        let sectors = [&da.e, &da.ne, &da.n, &da.nw, &da.w, &da.sw, &da.s, &da.se];
        for (i, sec) in sectors.iter().enumerate() {
            if sec.count > 0 {
                octant_counts[i] = sec.count;
                octant_hits[i] = sec.count as f32 * (sec.acc_pct.clamp(0.0, 100.0) / 100.0);
            }
        }
    }

    let start_ms = parse_timestamp_utc_to_epoch_ms(&report.session_meta.timestamp_utc);
    Some(CachedSensRun {
        calibration: report.session_meta.sensitivity.clone(),
        epoch_ms: start_ms.unwrap_or(entry.epoch_ms),
        has_recorded_start: start_ms.is_some(),
        scenario_name: report.session_meta.scenario_name.clone(),
        cm_per_360,
        is_beam_tracking,
        accuracy_pct: report.overall_summary.accuracy_pct as f64,
        official_score: report.session_meta.integrity_check.official_score as f64,
        on_target_initial_pct: landing.on_target_initial as f64,
        overshoot_pct: landing.overshoot as f64,
        undershoot_pct: landing.undershoot as f64,
        micro_corr_ms: report.reaction_time_funnel_ms.micro_correction_avg as f64,
        tremor_8_25hz_ratio: report
            .smoothness_and_mechanics
            .high_freq_tremor_8_25hz_power_ratio as f64,
        ldlj: report.smoothness_and_mechanics.log_dimensionless_jerk_avg as f64,
        click_drift_norm: report
            .smoothness_and_mechanics
            .click_disturbance
            .avg_pre_click_12ms_drift_norm as f64,
        tracking_applicable: report.tracking_analysis.applicable,
        tracking_gain_mean: has_tracking_gain(&report.tracking_analysis)
            .then_some(report.tracking_analysis.velocity_gain_mean as f64),
        tracking_rmse_deg: report.tracking_analysis.steady_state_rmse_deg as f64,
        tracking_reversal_ms: report.tracking_analysis.reversal_reaction_latency_ms_avg as f64,
        gain_micro_under_3deg: (!g_micro.is_empty()).then(|| median_f64(&mut g_micro)),
        gain_wrist_3_to_18deg: (!g_wrist.is_empty()).then(|| median_f64(&mut g_wrist)),
        gain_arm_over_18deg: (!g_arm.is_empty()).then(|| median_f64(&mut g_arm)),
        fatigue_acc_drift_pp: fatigue_drift,
        empirical_r2,
        accel_suspected,
        mid_run_changed,
        octant_counts,
        octant_hits,
    })
}

/// 将若干含有效 `cm/360°` 的对局按 `±0.35 cm/360°` 聚类为物理灵敏度桶（同一桶 >= 2 局时自动丢弃第 1 局冷启动热身）
fn cluster_runs_into_buckets(runs: &[&CachedSensRun]) -> Vec<SensBucketMetrics> {
    let mut sorted_by_cm: Vec<(&CachedSensRun, f64)> = runs
        .iter()
        .copied()
        .filter_map(|r| {
            if r.mid_run_changed {
                return None;
            }
            let cm = r.cm_per_360?;
            (cm > 1.0).then_some((r, cm))
        })
        .collect();
    sorted_by_cm.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));

    let mut groups: Vec<(f64, Vec<&CachedSensRun>)> = Vec::new();
    for (r, cm) in sorted_by_cm {
        if let Some((center, list)) = groups.last_mut() {
            if (cm - *center).abs() <= CLUSTER_TOL_CM {
                list.push(r);
                let sum: f64 = list.iter().filter_map(|x| x.cm_per_360).sum();
                *center = sum / (list.len() as f64);
                continue;
            }
        }
        groups.push((cm, vec![r]));
    }

    let mut out = Vec::with_capacity(groups.len());
    for (center_cm, mut list) in groups {
        list.sort_by_key(|r| r.epoch_ms);
        let total_runs = list.len();
        // 冷启动热身过滤：同梯度 >= 2 局时自动剔除最早的 1 局热身
        let scored_slice: &[&CachedSensRun] = if total_runs >= 2 { &list[1..] } else { &list[..] };
        let scored_runs = scored_slice.len();

        let mut accs: Vec<f64> = scored_slice.iter().map(|r| r.accuracy_pct).collect();
        let mut scores: Vec<f64> = scored_slice.iter().map(|r| r.official_score).collect();
        // 光束或无有效着陆分类的对局没有点击证据，其占位零不能拉低定位局中位数。
        let clicks: Vec<_> = scored_slice.iter().filter(|r| r.has_click_data()).collect();
        let mut on_t: Vec<f64> = clicks.iter().map(|r| r.on_target_initial_pct).collect();
        let mut over: Vec<f64> = clicks.iter().map(|r| r.overshoot_pct).collect();
        let mut under: Vec<f64> = clicks.iter().map(|r| r.undershoot_pct).collect();
        let mut micro: Vec<f64> = clicks.iter().map(|r| r.micro_corr_ms).collect();
        let mut tremor: Vec<f64> = scored_slice.iter().map(|r| r.tremor_8_25hz_ratio).collect();
        let mut ldljs: Vec<f64> = scored_slice
            .iter()
            .filter(|r| r.ldlj.abs() > 1e-4)
            .map(|r| r.ldlj)
            .collect();
        let mut drifts: Vec<f64> = clicks.iter().map(|r| r.click_drift_norm).collect();

        // 低速段可能没有达到速度增益的测量条件，但仍有真实的角误差或折返反应。
        let tr_runs: Vec<_> = scored_slice.iter().filter(|r| r.tracking_applicable).collect();
        let mut tr_gains: Vec<_> = tr_runs.iter().filter_map(|r| r.tracking_gain_mean).collect();
        let mut tr_rmses: Vec<f64> = tr_runs.iter().map(|r| r.tracking_rmse_deg).collect();
        let mut tr_revs: Vec<_> = tr_runs
            .iter()
            .map(|r| r.tracking_reversal_ms)
            .filter(|&ms| ms > 0.0)
            .collect();

        let mut g_micro: Vec<f64> = scored_slice
            .iter()
            .filter_map(|r| r.gain_micro_under_3deg)
            .collect();
        let mut g_wrist: Vec<f64> = scored_slice
            .iter()
            .filter_map(|r| r.gain_wrist_3_to_18deg)
            .collect();
        let mut g_arm: Vec<f64> = scored_slice
            .iter()
            .filter_map(|r| r.gain_arm_over_18deg)
            .collect();
        let mut fatigues: Vec<f64> = scored_slice
            .iter()
            .filter_map(|r| r.fatigue_acc_drift_pp)
            .collect();
        let mut r2s: Vec<f64> = scored_slice
            .iter()
            .filter(|r| r.empirical_r2 > 0.01)
            .map(|r| r.empirical_r2)
            .collect();

        let mut sc_set: BTreeMap<String, usize> = BTreeMap::new();
        for r in scored_slice {
            *sc_set.entry(r.scenario_name.clone()).or_insert(0) += 1;
        }
        let scenarios: Vec<String> = sc_set.into_keys().collect();

        out.push(SensBucketMetrics {
            cm_per_360: (center_cm * 100.0).round() / 100.0,
            total_runs,
            scored_runs,
            accuracy_median_pct: median_f64(&mut accs),
            score_median: median_f64(&mut scores),
            clicking_runs: clicks.len(),
            on_target_initial_pct: median_f64(&mut on_t),
            overshoot_pct: median_f64(&mut over),
            undershoot_pct: median_f64(&mut under),
            micro_corr_ms: median_f64(&mut micro),
            tremor_8_25hz_ratio: median_f64(&mut tremor),
            ldlj_smoothness: median_f64(&mut ldljs),
            click_drift_norm: median_f64(&mut drifts),
            tracking_runs: tr_runs.len(),
            tracking_gain_runs: tr_gains.len(),
            tracking_gain_mean: median_f64(&mut tr_gains),
            tracking_rmse_deg: median_f64(&mut tr_rmses),
            tracking_reversal_ms: median_f64(&mut tr_revs),
            gain_micro_under_3deg: median_f64(&mut g_micro),
            gain_wrist_3_to_18deg: median_f64(&mut g_wrist),
            gain_arm_over_18deg: median_f64(&mut g_arm),
            fatigue_acc_drift_pp: median_f64(&mut fatigues),
            empirical_r2_median: median_f64(&mut r2s),
            any_accel_suspected: scored_slice.iter().any(|r| r.accel_suspected),
            scenarios,
        });
    }

    out
}

// ============================================================================
// 静默历史灵敏度自动评估引擎（仅 Layer 1 应用内展示，绝不写入 AI 导出包）
// ============================================================================

/// 汇总全部有效对局的方向扇区命中率，输出八方向极坐标「最弱象限」的一句话客观摘要。
///
/// 仅统计样本量 >= max(5 发, 总样本 2.5%) 的扇区，避免极小样本噪声误导 AI 裁判；
/// 返回空字符串表示八方向样本不足（调用方应回退为「样本不足」说明）。
fn summarize_weakest_octant(runs: &[&CachedSensRun]) -> String {
    /// 与 [`crate::types::DirectionalAnisotropy8Way`] 字段顺序一致
    const LABELS: [(&str, &str); 8] = [
        ("E", "正右/东"),
        ("NE", "右上/东北"),
        ("N", "正上/北"),
        ("NW", "左上/西北"),
        ("W", "正左/西"),
        ("SW", "左下/西南"),
        ("S", "正下/南"),
        ("SE", "右下/东南"),
    ];

    let mut counts = [0u64; 8];
    let mut hits = [0f64; 8];
    for run in runs {
        for i in 0..8 {
            counts[i] += run.octant_counts[i] as u64;
            hits[i] += run.octant_hits[i] as f64;
        }
    }
    let total: u64 = counts.iter().sum();
    if total < 30 {
        return String::new();
    }
    let min_samples = (total / 40).max(5);
    if counts.iter().filter(|&&n| n >= min_samples).count() < 2 {
        return String::new();
    }

    let mut weakest_idx: Option<usize> = None;
    let mut weakest_acc = f64::INFINITY;
    let mut weakest_samples = 0u64;
    for i in 0..8 {
        if counts[i] < min_samples {
            continue;
        }
        let acc = hits[i] / counts[i] as f64 * 100.0;
        if acc < weakest_acc {
            weakest_acc = acc;
            weakest_idx = Some(i);
            weakest_samples = counts[i];
        }
    }

    let Some(idx) = weakest_idx else {
        return String::new();
    };
    let (letter, dir_zh) = LABELS[idx];
    format!(
        "`{}` 扇区（{}）命中率 `{:.1}%`（样本 {} 发，占八方向共计 {} 发中的 {:.1}%）为最弱象限",
        letter,
        dir_zh,
        weakest_acc,
        weakest_samples,
        total,
        weakest_samples as f64 / total as f64 * 100.0
    )
}

/// 静默自动评估的当前灵敏度状态等级
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SilentSensVerdictLevel {
    InsufficientData,
    TooHigh,
    TooLow,
    Optimal,
}

/// 基于玩家历史 3D 表现自动得出的静默灵敏度结论与修改建议（仅供桌面端展示）
#[derive(Debug, Clone)]
pub struct SilentSensDiagnosis {
    pub level: SilentSensVerdictLevel,
    pub analyzed_runs: usize,
    pub click_runs: usize,
    pub tracking_runs: usize,
    pub current_cm_per_360: f64,
    pub suggested_cm_per_360: Option<f64>,
    /// 正数表示建议降低灵敏度（cm/360° 增大 +X%），负数表示建议提高灵敏度（cm/360° 减小 -X%）
    pub suggested_delta_pct: f64,
    pub headline_zh: String,
    pub headline_en: String,
    pub action_zh: String,
    pub action_en: String,
    pub evidence_zh: Vec<String>,
    pub evidence_en: Vec<String>,
}

/// 静默读取历史 3D 对局（默认取最近 30 局；仅采纳与当前灵敏度 ±1.0cm 匹配的对局），
/// 综合定位过冲/欠冲、8–25Hz 生理震颤、点击前牵拉与跟枪速度增益，判断当前灵敏度过高/过低/合适。
fn evaluate_current_sensitivity_from_history(
    runs: &[&CachedSensRun],
    current_cm: f64,
    profile: TargetGameProfile,
    mousepad_surface: &str,
    mousepad_glide: &str,
) -> SilentSensDiagnosis {
    let mut selected: Vec<&CachedSensRun> = runs
        .iter()
        .copied()
        .filter(|r| {
            !r.mid_run_changed
                && profile.has_evidence(r.has_click_data(), r.tracking_gain_mean.is_some())
                && r.cm_per_360
                    .is_some_and(|cm| (cm - current_cm).abs() <= 1.0)
        })
        .collect();
    selected.sort_by_key(|r| std::cmp::Reverse(r.epoch_ms));
    selected.truncate(30);

    let click_slice: Vec<&CachedSensRun> = selected
        .iter()
        .copied()
        .filter(|r| r.has_click_data())
        .collect();
    let track_slice: Vec<&CachedSensRun> = selected
        .iter()
        .copied()
        .filter(|r| r.tracking_gain_mean.is_some())
        .collect();

    if selected.len() < 3 {
        return SilentSensDiagnosis {
            level: SilentSensVerdictLevel::InsufficientData,
            analyzed_runs: selected.len(),
            click_runs: click_slice.len(),
            tracking_runs: track_slice.len(),
            current_cm_per_360: current_cm,
            suggested_cm_per_360: None,
            suggested_delta_pct: 0.0,
            headline_zh: format!("当前基准下符合训练侧重的样本不足（{}/3 局）", selected.len()),
            headline_en: format!("Not enough runs for this profile at the current setting ({}/3)", selected.len()),
            action_zh: "请补充与训练侧重匹配的定位或跟枪对局。缺少可用数据的对局不计入样本。".to_string(),
            action_en: "Complete more runs with measured clicking or tracking data for this profile.".to_string(),
            evidence_zh: Vec::new(),
            evidence_en: Vec::new(),
        };
    }

    let mut over_v: Vec<f64> = click_slice.iter().map(|r| r.overshoot_pct).collect();
    let mut under_v: Vec<f64> = click_slice.iter().map(|r| r.undershoot_pct).collect();
    let mut micro_v: Vec<f64> = click_slice.iter().map(|r| r.micro_corr_ms).collect();
    let mut drift_v: Vec<f64> = click_slice.iter().map(|r| r.click_drift_norm).collect();
    let mut arm_v: Vec<f64> = click_slice.iter().filter_map(|r| r.gain_arm_over_18deg).collect();
    let mut tremor_v: Vec<f64> = selected.iter().map(|r| r.tremor_8_25hz_ratio).collect();
    let mut t_gain_v: Vec<f64> = track_slice.iter().filter_map(|r| r.tracking_gain_mean).collect();
    let mut t_rmse_v: Vec<f64> = track_slice.iter().map(|r| r.tracking_rmse_deg).collect();

    let over = median_f64(&mut over_v);
    let under = median_f64(&mut under_v);
    let micro_ms = median_f64(&mut micro_v);
    let click_drift = median_f64(&mut drift_v);
    let arm_gain = median_f64(&mut arm_v);
    let tremor = median_f64(&mut tremor_v);
    let track_gain = median_f64(&mut t_gain_v);
    let track_rmse = median_f64(&mut t_rmse_v);

    let (w_click, w_track) = match profile {
        TargetGameProfile::TacticalFlick => (1.25_f64, 0.65_f64),
        TargetGameProfile::HybridArena => (1.0_f64, 1.0_f64),
        TargetGameProfile::PureTracking => (0.65_f64, 1.35_f64),
    };

    let mut high_score = 0.0_f64;
    let mut low_score = 0.0_f64;
    let mut evidence_zh = Vec::new();
    let mut evidence_en = Vec::new();

    if !click_slice.is_empty() {
        let diff = over - under;
        if diff >= 6.0 {
            let pts = if diff >= 14.0 || over >= 34.0 { 1.6 } else { 1.0 };
            high_score += pts * w_click;
            evidence_zh.push(format!(
                "定位局（{} 局）过冲中位数 {:.1}% 明显高于欠冲 {:.1}%，急停容易甩过头",
                click_slice.len(),
                over,
                under
            ));
            evidence_en.push(format!(
                "Clicking ({} runs): median overshoot {:.1}% exceeds undershoot {:.1}%",
                click_slice.len(),
                over,
                under
            ));
        } else if -diff >= 6.0 {
            let pts = if -diff >= 14.0 || under >= 34.0 { 1.6 } else { 1.0 };
            low_score += pts * w_click;
            evidence_zh.push(format!(
                "定位局（{} 局）欠冲中位数 {:.1}% 明显高于过冲 {:.1}%，初段拉枪常落短",
                click_slice.len(),
                under,
                over
            ));
            evidence_en.push(format!(
                "Clicking ({} runs): median undershoot {:.1}% exceeds overshoot {:.1}%",
                click_slice.len(),
                under,
                over
            ));
        } else if over.min(under) >= 28.0 {
            evidence_zh.push(format!(
                "过冲 {:.1}% 和欠冲 {:.1}% 均较多，方向不一致",
                over, under
            ));
            evidence_en.push(format!(
                "Both overshoot ({:.1}%) and undershoot ({:.1}%) are frequent",
                over, under
            ));
        } else {
            evidence_zh.push(format!(
                "定位局（{} 局）过冲 {:.1}% / 欠冲 {:.1}% 分布基本均衡",
                click_slice.len(),
                over,
                under
            ));
            evidence_en.push(format!(
                "Clicking ({} runs): overshoot {:.1}% vs undershoot {:.1}% is balanced",
                click_slice.len(),
                over,
                under
            ));
        }

        if click_drift >= 0.11 {
            high_score += 0.65 * w_click;
            evidence_zh.push(format!(
                "点击前 12ms 牵拉漂移偏高（{:.3}R），高敏下开火发力易带偏准星",
                click_drift
            ));
            evidence_en.push(format!(
                "Elevated pre-click 12ms pull drift ({:.3}R)",
                click_drift
            ));
        }
        if micro_ms >= 145.0 && under > over + 3.0 {
            low_score += 0.65 * w_click;
        }
        if arm_gain > 0.2 && arm_gain < 0.88 && under >= over {
            low_score += 0.65 * w_click;
            evidence_zh.push(format!(
                "大角度(>18°)手臂区间着陆增益中位数仅 {:.2}（略短），大跨度转火偏吃力",
                arm_gain
            ));
            evidence_en.push(format!(
                "Large-angle (>18°) arm landing gain is low ({:.2})",
                arm_gain
            ));
        }
    }

    if tremor >= 0.065 {
        let pts = if tremor >= 0.09 { 1.1 } else { 0.7 };
        high_score += pts;
        evidence_zh.push(format!(
            "8–25Hz 高频运动能量占比 {:.3} 偏高",
            tremor
        ));
        evidence_en.push(format!(
            "8–25Hz motion energy ratio is elevated ({:.3})",
            tremor
        ));
    }

    if !track_slice.is_empty() {
        if track_gain >= 1.09 {
            let pts = if track_gain >= 1.16 { 1.5 } else { 1.0 };
            high_score += pts * w_track;
            evidence_zh.push(format!(
                "跟枪局（{} 局）速度增益中位数 {:.2}，跟枪速度偏高（RMSE {:.2}°）",
                track_slice.len(),
                track_gain,
                track_rmse
            ));
            evidence_en.push(format!(
                "Tracking ({} runs): velocity gain {:.2} (high speed gain, RMSE {:.2}°)",
                track_slice.len(),
                track_gain,
                track_rmse
            ));
        } else if track_gain <= 0.91 {
            let pts = if track_gain <= 0.84 { 1.5 } else { 1.0 };
            low_score += pts * w_track;
            evidence_zh.push(format!(
                "跟枪局（{} 局）速度增益中位数 {:.2}，跟枪速度偏低（RMSE {:.2}°）",
                track_slice.len(),
                track_gain,
                track_rmse
            ));
            evidence_en.push(format!(
                "Tracking ({} runs): velocity gain {:.2} (low speed gain, RMSE {:.2}°)",
                track_slice.len(),
                track_gain,
                track_rmse
            ));
        } else {
            evidence_zh.push(format!(
                "跟枪局（{} 局）速度增益 {:.2} 接近 1.00（稳态误差 {:.2}°）",
                track_slice.len(),
                track_gain,
                track_rmse
            ));
            evidence_en.push(format!(
                "Tracking ({} runs): velocity gain {:.2} near 1.00 (RMSE {:.2}°)",
                track_slice.len(),
                track_gain,
                track_rmse
            ));
        }
    }

    let surf = normalize_mousepad_surface(mousepad_surface);
    let glide = normalize_mousepad_glide(mousepad_glide);
    if surf == "hard" && glide == "speed" && high_score > low_score {
        evidence_zh.push("结合硬垫+速度型表面特性：摩擦阻力极低会放大过冲与震颤，适当调慢 cm/360° 收益更明显。".to_string());
        evidence_en.push("Hard + Speed pad amplifies overshoot/tremor; slowing cm/360° tends to stabilize stops.".to_string());
    } else if surf == "soft" && glide == "control" && low_score > high_score {
        evidence_zh.push("结合软垫+控制型表面特性：启动与静摩擦阻力较大，可适度加快一点 cm/360° 减轻欠冲拖尾。".to_string());
        evidence_en.push("Soft + Control pad adds static friction; speeding up slightly helps reduce undershoot.".to_string());
    }

    let has_directional_high = (!click_slice.is_empty() && (over - under) >= 6.0)
        || (!track_slice.is_empty() && track_gain >= 1.09);
    let has_directional_low = (!click_slice.is_empty() && (under - over) >= 6.0)
        || (!track_slice.is_empty() && track_gain <= 0.91);

    if has_directional_high && high_score >= 1.45 && high_score > low_score + 0.55 {
        let step_pct = (6.0 + (high_score - low_score).clamp(0.0, 3.0) * 2.5).clamp(6.0, 14.0);
        let sug_cm = ((current_cm * (1.0 + step_pct / 100.0)) * 100.0).round() / 100.0;
        SilentSensDiagnosis {
            level: SilentSensVerdictLevel::TooHigh,
            analyzed_runs: selected.len(),
            click_runs: click_slice.len(),
            tracking_runs: track_slice.len(),
            current_cm_per_360: current_cm,
            suggested_cm_per_360: Some(sug_cm),
            suggested_delta_pct: (step_pct * 10.0).round() / 10.0,
            headline_zh: "建议对照测试较低灵敏度（过冲或速度增益偏高）".to_string(),
            headline_en: "Try lower sensitivity (overshoot or high speed gain)".to_string(),
            action_zh: format!(
                "建议适度放慢约 {:.0}%（增大 cm/360° 提升急停余量）：可先调整至 {:.2} cm/360° 进行 3~5 局对比验证。",
                step_pct, sug_cm
            ),
            action_en: format!(
                "Try slowing down ~{:.0}% (higher cm/360°): test {:.2} cm/360° for 3–5 runs.",
                step_pct, sug_cm
            ),
            evidence_zh,
            evidence_en,
        }
    } else if has_directional_low && low_score >= 1.45 && low_score > high_score + 0.55 {
        let step_pct = (6.0 + (low_score - high_score).clamp(0.0, 3.0) * 2.5).clamp(6.0, 14.0);
        let sug_cm = ((current_cm * (1.0 - step_pct / 100.0)) * 100.0).round() / 100.0;
        SilentSensDiagnosis {
            level: SilentSensVerdictLevel::TooLow,
            analyzed_runs: selected.len(),
            click_runs: click_slice.len(),
            tracking_runs: track_slice.len(),
            current_cm_per_360: current_cm,
            suggested_cm_per_360: Some(sug_cm),
            suggested_delta_pct: -((step_pct * 10.0).round() / 10.0),
            headline_zh: "建议对照测试较高灵敏度（欠冲或速度增益偏低）".to_string(),
            headline_en: "Try higher sensitivity (undershoot or low speed gain)".to_string(),
            action_zh: format!(
                "建议适度加快约 {:.0}%（缩小 cm/360° 降低拉枪拖尾）：可先调整至 {:.2} cm/360° 进行 3~5 局对比验证。",
                step_pct, sug_cm
            ),
            action_en: format!(
                "Try speeding up ~{:.0}% (lower cm/360°): test {:.2} cm/360° for 3–5 runs.",
                step_pct, sug_cm
            ),
            evidence_zh,
            evidence_en,
        }
    } else if (!click_slice.is_empty() && click_drift >= 0.11) || tremor >= 0.065 {
        SilentSensDiagnosis {
            level: SilentSensVerdictLevel::Optimal,
            analyzed_runs: selected.len(),
            click_runs: click_slice.len(),
            tracking_runs: track_slice.len(),
            current_cm_per_360: current_cm,
            suggested_cm_per_360: None,
            suggested_delta_pct: 0.0,
            headline_zh: "判断结论：速度基本均衡，优先排查握持与轻点发力".to_string(),
            headline_en: "Verdict: Speed Balanced — Check Grip Tension & Click Release".to_string(),
            action_zh: "当前没有明确的降敏信号，暂不建议调低灵敏度；但检测到高频震颤或按键牵拉偏高，请优先排查握持紧绷与轻点发力。".to_string(),
            action_en: "No clear signal to reduce sensitivity was found, so keep sensitivity steady and address grip tension / pre-click pull first.".to_string(),
            evidence_zh,
            evidence_en,
        }
    } else {
        SilentSensDiagnosis {
            level: SilentSensVerdictLevel::Optimal,
            analyzed_runs: selected.len(),
            click_runs: click_slice.len(),
            tracking_runs: track_slice.len(),
            current_cm_per_360: current_cm,
            suggested_cm_per_360: None,
            suggested_delta_pct: 0.0,
            headline_zh: "当前没有明确的调敏信号".to_string(),
            headline_en: "No clear signal to change sensitivity".to_string(),
            action_zh: "暂不建议大幅改动灵敏度！建议保持当前设置巩固肌肉记忆；如需进一步精雕，可在下方用 ±8% 极小步进做对照验证或导出数据包请 AI 裁判复核。".to_string(),
            action_en: "Keep your current sensitivity steady! Use the ±8% ladder below only for fine verification or AI Coach cross-check.".to_string(),
            evidence_zh,
            evidence_en,
        }
    }
}

// ============================================================================
// Layer 2：纯客观 AI 灵敏度裁判数据包（严格零主观建议、零本地拟合值）
// ============================================================================

/// 导出给 AI 教练的纯客观硬件档案上下文
#[derive(Debug, Clone)]
pub struct HardwareContextExport {
    pub target_game_profile: String,
    pub sens_scale_name: String,
    pub dpi: u32,
    pub grip_style: String,
    pub mouse_model: String,
    pub mousepad: String,
    pub scenario_scope: String,
    /// 试算的游戏内水平灵敏度；部分比例允许 0，只有 None 表示缺失。
    pub current_in_game_sens: Option<f64>,
    /// 仅 FOV 联动比例导出参与计算的有效视场角。
    pub effective_fov_deg: Option<f64>,
    /// 当前物理基准灵敏度（cm/360°）
    pub current_cm_per_360: f64,
    /// 八方向极坐标最弱象限客观摘要（空字符串表示样本不足）
    pub weakest_octant_summary: String,
}

/// 生成供外部 AI 教练 / 网页端大模型独立裁决的**纯客观**灵敏度诊断数据包（Markdown）。
///
/// 安全与防污染铁律：
/// - 仅包含分梯度客观生物力学统计、分角度段增益、实测 Yaw R² 与硬件档案；
/// - 严禁写入任何本地拟合的 `optimal_cm_per_360`、`FittedSweetSpot`、`kinematic_loss`、`overall_score` 或推荐结论。
pub fn build_objective_ai_sensitivity_packet(
    hw: &HardwareContextExport,
    buckets: &[SensBucketMetrics],
) -> String {
    let mut md = String::with_capacity(4096);
    md.push_str("# AI 灵敏度生物力学裁判数据包（纯客观原始聚合）\n\n");
    md.push_str(
        "> **重要协议**：本数据包严格只包含 500Hz 3D 靶面投影与 1000Hz RawInput 采集的客观测量统计，\n",
    );
    md.push_str(
        "> 不包含任何本地预设评分、本地拟合最优值或主观调参结论。请你作为独立生物力学与 FPS 瞄准专家完成审校。\n\n",
    );

    md.push_str("## 1. 玩家硬件档案与实验范围\n");
    md.push_str(&format!("- **目标游戏侧重**: {}\n", hw.target_game_profile));
    md.push_str(&format!(
        "- **灵敏度换算比例**: {} | **鼠标 DPI**: {}\n",
        hw.sens_scale_name, hw.dpi
    ));
    if let Some(fov) = hw.effective_fov_deg {
        md.push_str(&format!("- **换算 FOV**: {fov}°\n"));
    }
    if let Some(sens) = hw.current_in_game_sens {
        md.push_str(&format!(
            "- **当前基准灵敏度**: `{:.4}`（`{}` @ `{}` DPI）→ 物理 **`{:.2} cm/360°`**\n",
            sens, hw.sens_scale_name, hw.dpi, hw.current_cm_per_360
        ));
    } else if hw.current_cm_per_360 > 1.0 {
        md.push_str(&format!(
            "- **当前基准灵敏度**: 未检测到游戏内数值，按物理基准 **`{:.2} cm/360°`** 记录\n",
            hw.current_cm_per_360
        ));
    }
    md.push_str(&format!(
        "- **惯用握法**: {} | **鼠标型号**: {} | **鼠标垫**: {}\n",
        if hw.grip_style.trim().is_empty() { "未填写" } else { hw.grip_style.trim() },
        if hw.mouse_model.trim().is_empty() { "未填写" } else { hw.mouse_model.trim() },
        if hw.mousepad.trim().is_empty() { "未填写" } else { hw.mousepad.trim() }
    ));
    md.push_str(&format!("- **场景聚合范围**: {}\n", hw.scenario_scope));
    md.push_str(&format!(
        "- **八方向极坐标薄弱象限**: {}\n",
        if hw.weakest_octant_summary.trim().is_empty() {
            "样本不足（共需至少 30 发，且至少两个方向达到样本要求）".to_string()
        } else {
            hw.weakest_octant_summary.trim().to_string()
        }
    ));
    md.push_str(&format!(
        "- **有效物理灵敏度档位数**: {} 档（同档位 >= 2 局时已自动剔除首局冷启动热身）\n\n",
        buckets.len()
    ));

    md.push_str("## 2. 多梯度物理灵敏度 6 维客观测量对照表\n\n");
    if buckets.is_empty() {
        md.push_str("_当前筛选范围内暂无包含有效 `cm/360°` 的 3D 遥测对局。_\n\n");
    } else {
        md.push_str("| 物理 cm/360° | 计分局数 (总) | 命中率中位 | 一步到位% | 过冲% | 欠冲% | 微调 ms | 8-25Hz 震颤 | LDLJ 平滑度 | 点击牵拉 R | 跟枪 Gain / RMSE / 折返ms | 局内疲劳ΔAcc |\n");
        md.push_str("|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|\n");
        for b in buckets {
            let track_col = if b.tracking_runs > 0 {
                let reversal = if b.tracking_reversal_ms > 0.0 {
                    format!("{:.0}ms", b.tracking_reversal_ms)
                } else {
                    "—".to_string()
                };
                format!("{} / {reversal}", b.tracking_summary())
            } else {
                "—".to_string()
            };
            let (click_cols, drift) = if b.clicking_runs > 0 {
                (
                    format!(
                        "{:.1}% | {:.1}% | {:.1}% | {:.1}",
                        b.on_target_initial_pct, b.overshoot_pct, b.undershoot_pct, b.micro_corr_ms,
                    ),
                    format!("{:.3}", b.click_drift_norm),
                )
            } else {
                ("— | — | — | —".to_string(), "—".to_string())
            };
            let ldlj_col = if b.ldlj_smoothness.abs() > 1e-4 {
                format!("{:.2}", b.ldlj_smoothness)
            } else {
                "—".to_string()
            };
            md.push_str(&format!(
                "| {:.2} | {} ({}) | {:.1}% | {click_cols} | {:.4} | {ldlj_col} | {drift} | {track_col} | {:+.1}pp |\n",
                b.cm_per_360,
                b.scored_runs,
                b.total_runs,
                b.accuracy_median_pct,
                b.tremor_8_25hz_ratio,
                b.fatigue_acc_drift_pp
            ));
        }
        md.push('\n');

        md.push_str("## 3. 分角度段着陆增益（手指/手腕/手臂力学解耦）与线性度审计\n\n");
        md.push_str("分角度增益先取每局中位数，再取各局中位数，各局等权。— 表示无样本。\n\n");
        md.push_str("| 物理 cm/360° | <3° 微调增益 | 3–18° 手腕增益 | >18° 手臂增益 | 实测 Yaw R² | 鼠标加速告警 | 覆盖场景 |\n");
        md.push_str("|---:|---:|---:|---:|---:|---|---|\n");
        for b in buckets {
            let fmt_g = |v: f64| {
                if v > 0.05 {
                    format!("{:.3}", v)
                } else {
                    "—".to_string()
                }
            };
            let r2_str = if b.empirical_r2_median > 0.01 {
                format!("{:.4}", b.empirical_r2_median)
            } else {
                "—".to_string()
            };
            let accel_str = if b.any_accel_suspected {
                "疑似加速 (R²<0.94)"
            } else {
                "线性正常/未触发"
            };
            let sc_str = if b.scenarios.is_empty() {
                "—".to_string()
            } else {
                b.scenarios.join(", ")
            };
            md.push_str(&format!(
                "| {:.2} | {} | {} | {} | {} | {} | {} |\n",
                b.cm_per_360,
                fmt_g(b.gain_micro_under_3deg),
                fmt_g(b.gain_wrist_3_to_18deg),
                fmt_g(b.gain_arm_over_18deg),
                r2_str,
                accel_str,
                sc_str
            ));
        }
        md.push('\n');
    }

    md.push_str("## 4. 请 AI 教练执行的独立审计任务\n");
    md.push_str("1. **分角度比较**：仅比较同一场景下有重复测量的档位。对照过冲、欠冲与分角度增益，区分普遍偏差和特定角度差异。角度分组不代表实际发力部位。\n");
    md.push_str("2. **高频运动与点击偏移**：比较各档的 `8–25Hz` 分量与点击前偏移，说明变化能否复现，不据此推断肌张力。\n");
    md.push_str("3. **跟枪表现**：分别分析速度增益、稳态 RMSE 和折返延迟。速度比不代表相位延迟，缺失值不当作零。\n");
    md.push_str("4. **方向与局内变化**：结合方向样本量及局内命中率变化，列出值得复测的差异。仅凭这些数据不能确定握姿、阻力或疲劳。\n");
    md.push_str("5. **最终定量处方**：仅在同场景多档复测支持时，在实测范围内给出 `cm/360°` 建议区间；确认游戏、比例和 DPI 后再换算。否则注明「证据不足」，给出复测步骤，不推荐数值。\n");
    md
}

/// 将纯客观 AI 灵敏度数据包落盘至 `<save_dir>/AI Coach/web_exports/sens_audit_<ts>.md`
pub fn export_objective_sensitivity_packet_to_disk(
    save_dir: &Path,
    markdown: &str,
) -> Result<PathBuf, String> {
    let dir = ai_coach_dir_for_save_dir(save_dir).join("web_exports");
    fs::create_dir_all(&dir).map_err(|e| format!("创建导出目录失败: {}", e))?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let path = dir.join(format!("sens_audit_{}.md", ts));
    fs::write(&path, markdown).map_err(|e| format!("写入灵敏度数据包失败: {}", e))?;
    Ok(path)
}

// ============================================================================
// Layer 1 + Layer 2 原生 egui 灵敏度实验室页面
// ============================================================================

/// 灵敏度实验室页面状态（缓存历史 JSON 解析结果，避免 UI 每帧重读磁盘）
pub struct SensLabState {
    show_raw_table: bool,
    show_detailed_charts: bool,
    pub profile: TargetGameProfile,
    pub scale: SensScale,
    pub dpi_text: String,
    pub base_cm: f64,
    pub base_cm_text: String,
    pub in_game_sens_text: String,
    pub fov_text: String,
    pub conversion_warning: Option<String>,
    pub scenario_filter: String,
    /// 只在本次启动期间有效；恢复全部历史只撤销时间筛选，不改场景或对局。
    round_started_ms: Option<u64>,
    /// 是否已经从全局设置/自动检测初始化过默认基准值
    initialized_from_settings: bool,
    /// 按 `(文件路径, 修改时间)` 缓存的单局灵敏度遥测摘要
    run_cache: HashMap<(PathBuf, u64), Option<CachedSensRun>>,
    /// 最近一次复制或导出操作反馈 `(是否成功, 提示文本, 可选文件路径)`
    feedback: Option<(bool, String, Option<PathBuf>)>,
}

impl Default for SensLabState {
    fn default() -> Self {
        let default_scale = SensScale::Valorant;
        let default_cm = 35.0;
        let init_sens = from_cm_per_360_with_fov(default_scale, default_cm, 800.0, 103.0)
            .map(|s| format_sens_for_scale(default_scale, s))
            .unwrap_or_default();
        Self {
            show_raw_table: false,
            show_detailed_charts: true,
            profile: TargetGameProfile::HybridArena,
            scale: default_scale,
            dpi_text: "800".to_string(),
            base_cm: default_cm,
            base_cm_text: "35.00".to_string(),
            in_game_sens_text: init_sens,
            fov_text: "103".to_string(),
            conversion_warning: None,
            scenario_filter: String::new(),
            round_started_ms: None,
            initialized_from_settings: false,
            run_cache: HashMap::new(),
            feedback: None,
        }
    }
}

impl SensLabState {
    fn effective_dpi(&self, fallback: u32) -> u32 {
        self.dpi_text
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|&d| (100..=32000).contains(&d))
            .unwrap_or_else(|| fallback.clamp(100, 32000))
    }

    fn effective_fov(&self) -> f64 {
        self.fov_text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|&f| f.is_finite() && (60.0..=140.0).contains(&f))
            .unwrap_or_else(|| self.scale.default_fov().unwrap_or(103.0))
    }

    /// 保持物理 `base_cm` 不变，重算 `in_game_sens_text` 并更新超限警告。
    fn sync_in_game_sens_from_base_cm(&mut self, dpi: u32) -> Option<f32> {
        let fov = self.effective_fov();
        if let Some(gs) = from_cm_per_360_with_fov(self.scale, self.base_cm, dpi as f64, fov) {
            self.in_game_sens_text = format_sens_for_scale(self.scale, gs);
            self.conversion_warning = None;
            Some(gs as f32)
        } else {
            self.in_game_sens_text.clear();
            let max_cm = max_cm_per_360_for_scale(self.scale, dpi as f64, fov);
            self.conversion_warning = Some(match max_cm {
                Some(m) => format!(
                    "{} 在 {} DPI 下最慢仅支持 {:.2} cm/360°（当前基准 {:.2} cm 已超出范围，物理基准保持不变）",
                    self.scale.display_name(),
                    dpi,
                    m,
                    self.base_cm
                ),
                None => format!(
                    "{} 无法换算当前 {:.2} cm/360°（物理基准保持不变）",
                    self.scale.display_name(),
                    self.base_cm
                ),
            });
            None
        }
    }

    fn build_sync(&self, dpi: u32, horizontal_sens: Option<f32>) -> SensProfileSync {
        SensProfileSync {
            dpi,
            scale: self.scale,
            horizontal_sens,
            base_cm: self.base_cm,
            fov_deg: self.effective_fov() as f32,
        }
    }

    /// 切换游戏比例：严格保持物理 `base_cm` 不变，自动换算目标游戏内灵敏度。
    pub(crate) fn on_scale_changed(
        &mut self,
        new_scale: SensScale,
        fallback_dpi: u32,
    ) -> Option<SensProfileSync> {
        if new_scale == SensScale::Unknown {
            return None;
        }
        let prev_requires_fov = self.scale.requires_fov();
        self.scale = new_scale;
        if self.scale.requires_fov()
            && (!prev_requires_fov
                || self
                    .fov_text
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|f| f.is_finite() && (60.0..=140.0).contains(f))
                    .is_none())
        {
            if let Some(df) = self.scale.default_fov() {
                self.fov_text = format!("{:.0}", df);
            }
        }
        let dpi = self.effective_dpi(fallback_dpi);
        let sens = self.sync_in_game_sens_from_base_cm(dpi);
        Some(self.build_sync(dpi, sens))
    }

    /// 修改 DPI：严格保持物理 `base_cm` 不变，自动缩放游戏内灵敏度。
    pub(crate) fn on_dpi_text_changed(&mut self) -> Option<SensProfileSync> {
        let new_dpi = self
            .dpi_text
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|&d| (100..=32000).contains(&d))?;
        let sens = self.sync_in_game_sens_from_base_cm(new_dpi);
        Some(self.build_sync(new_dpi, sens))
    }

    /// 修改游戏内灵敏度：正算更新 `base_cm` 与 `base_cm_text`。
    pub(crate) fn on_in_game_sens_text_changed(
        &mut self,
        fallback_dpi: u32,
    ) -> Option<SensProfileSync> {
        let val = self.in_game_sens_text.trim().parse::<f64>().ok()?;
        let dpi = self.effective_dpi(fallback_dpi);
        let fov = self.effective_fov();
        let cm = to_cm_per_360_with_fov(self.scale, val, dpi as f64, fov)?;
        if !(cm as f32).is_finite() || !(val as f32).is_finite() {
            return None;
        }
        self.base_cm = cm;
        self.base_cm_text = format!("{:.2}", cm);
        self.conversion_warning = None;
        Some(self.build_sync(dpi, Some(val as f32)))
    }

    /// 修改基准 `cm/360°`：更新 `base_cm` 并反算 `in_game_sens_text`。
    pub(crate) fn on_base_cm_text_changed(
        &mut self,
        fallback_dpi: u32,
    ) -> Option<SensProfileSync> {
        let cm = self
            .base_cm_text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|&c| (1.0..=f32::MAX as f64).contains(&c))?;
        self.base_cm = cm;
        let dpi = self.effective_dpi(fallback_dpi);
        let sens = self.sync_in_game_sens_from_base_cm(dpi);
        Some(self.build_sync(dpi, sens))
    }

    /// 修改 FOV（仅 FOV 联动游戏）：保持物理 `base_cm` 不变，重算游戏内灵敏度。
    pub(crate) fn on_fov_text_changed(
        &mut self,
        fallback_dpi: u32,
    ) -> Option<SensProfileSync> {
        let _fov = self
            .fov_text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|&f| f.is_finite() && (60.0..=140.0).contains(&f))?;
        let dpi = self.effective_dpi(fallback_dpi);
        let sens = self.sync_in_game_sens_from_base_cm(dpi);
        Some(self.build_sync(dpi, sens))
    }

    /// 当设置页或全局探测刷新灵敏度时，同步刷新灵敏度实验室的比例、DPI、FOV、基准值与游戏内灵敏度。
    pub(crate) fn apply_live_sensitivity(
        &mut self,
        s: &SensitivityMeta,
        fov_deg: f32,
        exact_cm: Option<f64>,
    ) {
        self.initialized_from_settings = true;
        if (100..=32000).contains(&s.dpi) {
            self.dpi_text = s.dpi.to_string();
        }
        let sc = SensScale::from_config_str(&s.sens_scale);
        if sc != SensScale::Unknown {
            self.scale = sc;
        }
        if fov_deg.is_finite() && (60.0..=140.0).contains(&fov_deg) {
            self.fov_text = fov_deg.to_string();
        } else if let Some(df) = self.scale.default_fov() {
            self.fov_text = format!("{:.0}", df);
        }
        // 游戏内合法的 0 在低 DPI 下可能超过 300 cm。物理基准不受向导和拟合区间限制。
        let target_cm = [exact_cm, Some(s.cm_per_360 as f64)]
            .into_iter()
            .flatten()
            .find(|&c| c.is_finite() && c > 0.0);
        if let Some(cm) = target_cm {
            self.base_cm = cm;
            self.base_cm_text = format!("{:.2}", cm);
        }
        let eff_dpi = self.effective_dpi(s.dpi);
        if s.horizontal_sens.is_finite()
            && (s.horizontal_sens > 0.0 || (self.scale.allows_zero_sens() && s.horizontal_sens == 0.0))
        {
            self.in_game_sens_text = format_sens_for_scale(self.scale, s.horizontal_sens as f64);
            self.conversion_warning = None;
        } else {
            let _ = self.sync_in_game_sens_from_base_cm(eff_dpi);
        }
    }

    /// 首次进入页面时自动同步全局设置/检测到的 DPI、比例、FOV 与基准 `cm/360°`
    fn ensure_initialized(
        &mut self,
        current_sens: Option<&SensitivityMeta>,
        default_dpi: u32,
        default_scale: &str,
        default_fov: f32,
    ) {
        if self.initialized_from_settings {
            return;
        }
        self.initialized_from_settings = true;
        if let Some(s) = current_sens {
            self.apply_live_sensitivity(s, default_fov, None);
        } else {
            if (100..=32000).contains(&default_dpi) {
                self.dpi_text = default_dpi.to_string();
            }
            let sc = SensScale::from_config_str(default_scale);
            if sc != SensScale::Unknown {
                self.scale = sc;
            }
            if default_fov.is_finite() && (60.0..=140.0).contains(&default_fov) {
                self.fov_text = default_fov.to_string();
            } else if let Some(df) = self.scale.default_fov() {
                self.fov_text = format!("{:.0}", df);
            }
            let eff_dpi = self.effective_dpi(default_dpi);
            let _ = self.sync_in_game_sens_from_base_cm(eff_dpi);
        }
    }

    /// 增量读取并缓存历史对局中的灵敏度遥测特征
    fn refresh_cache(&mut self, sessions: &[SessionSummaryEntry]) {
        for entry in sessions {
            if entry.is_backfill || entry.is_synthetic || entry.is_empty_run {
                continue;
            }
            let key = (entry.path.clone(), entry.modified_epoch_secs);
            if self.run_cache.contains_key(&key) {
                continue;
            }
            let parsed = fs::read_to_string(&entry.path)
                .ok()
                .and_then(|raw| serde_json::from_str::<AiCoachSessionReport>(&raw).ok())
                .map(|mut rep| {
                    crate::gui::data::restore_fov_grid(&mut rep);
                    rep
                })
                .and_then(|rep| extract_sens_run_from_report(entry, &rep));
            self.run_cache.insert(key, parsed);
        }
    }
}

/// 灵敏度教练页面向主应用回传的完整灵敏度同步包（保持设置页与教练页单一真源同步）
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SensProfileSync {
    pub dpi: u32,
    pub scale: SensScale,
    pub horizontal_sens: Option<f32>,
    pub base_cm: f64,
    pub fov_deg: f32,
}

/// 灵敏度教练页面向主应用回传的用户改动
#[derive(Debug, Default, Clone)]
pub(crate) struct SensLabUiActions {
    pub synced_profile: Option<SensProfileSync>,
}

/// 先限定时间再累计场景局数；诊断、分桶、向导、拟合和客观导出共用这一批样本。
fn select_sens_runs<'a>(
    sessions: &[SessionSummaryEntry],
    cache: &'a HashMap<(PathBuf, u64), Option<CachedSensRun>>,
    scenario: &str,
    round: Option<RangeInclusive<u64>>,
) -> (Vec<&'a CachedSensRun>, BTreeMap<String, usize>) {
    let mut all_valid_runs: Vec<&CachedSensRun> = Vec::new();
    let mut scenario_names: BTreeMap<String, usize> = BTreeMap::new();
    for entry in sessions {
        let key = (entry.path.clone(), entry.modified_epoch_secs);
        if let Some(Some(run)) = cache.get(&key) {
            // 允许先开始实验，再从练过的场景中挑选；未开局的场景显示 0。
            let count = scenario_names.entry(run.scenario_name.clone()).or_default();
            if round
                .as_ref()
                .is_some_and(|window| !run.has_recorded_start || !window.contains(&run.epoch_ms))
            {
                continue;
            }
            *count += 1;
            if scenario.is_empty() || run.scenario_name == scenario {
                all_valid_runs.push(run);
            }
        }
    }
    (all_valid_runs, scenario_names)
}

/// 读取当前本轮实验的时间窗口，供样本筛选与导出使用。
fn current_round_window(state: &SensLabState) -> Option<RangeInclusive<u64>> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    state.round_started_ms.map(|start| start..=now_ms)
}

/// 在配置控制条内渲染样本范围开关，返回本帧是否切换了轮次状态。
fn render_round_scope(
    ui: &mut egui::Ui,
    lang: UiLang,
    round_started_ms: &mut Option<u64>,
    feedback: &mut Option<(bool, String, Option<PathBuf>)>,
) -> bool {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let mut changed = false;
    // 让提示只在按钮右侧折行，避免第二行回到最左边覆盖较高的按钮。
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(lang, "样本范围:", "Sample Scope:"))
                .size(11.5)
                .color(palette::TEXT_SECONDARY),
        );
        let active = round_started_ms.is_some();
        let label = if active {
            tr(lang, "恢复全部历史", "Show All History")
        } else {
            tr(lang, "开始本轮实验", "Start New Round")
        };
        let button_tooltip = if active {
            tr(
                lang,
                "结束本轮实验筛选，重新纳入全部历史有效对局（不会删除本轮已采集的数据）。",
                "End this round filter and include all valid historical runs again (no runs from this round are deleted).",
            )
        } else {
            tr(
                lang,
                "开启新一轮灵敏度对比实验：点击后仅统计此刻之后新开的对局（需含有效开局时间），同步作用于静默诊断、拟合结论、5 档测试向导与客观 AI 导出。\n• 建议点击后等 1 秒再开第一局。\n• 不会删除任何历史对局，随时可点「恢复全部历史」或重启恢复。",
                "Start a fresh sensitivity test round: only new runs started after clicking (with recorded start times) are counted across diagnosis, fit, 5-rung ladder, and objective AI export.\n• Wait 1 s before starting the first run.\n• History is never deleted; click 'Show All History' or restart anytime.",
            )
        };
        let btn = if active {
            egui::Button::new(
                RichText::new(label)
                    .size(11.5)
                    .bold()
                    .color(palette::accent()),
            )
            .fill(palette::accent_soft(22))
            .stroke(Stroke::new(1.0, palette::border_accent()))
            .rounding(Rounding::same(8.0))
            .min_size(Vec2::new(0.0, 26.0))
        } else {
            egui::Button::new(
                RichText::new(label)
                    .size(11.5)
                    .color(palette::TEXT_PRIMARY),
            )
            .fill(palette::BG_CARD_ALT)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(8.0))
            .min_size(Vec2::new(0.0, 26.0))
        };
        if ui
            .add_enabled(active || now_ms > 0, btn)
            .on_hover_text(button_tooltip)
            .clicked()
        {
            *round_started_ms = (!active).then_some(now_ms);
            *feedback = None;
            changed = true;
        }
        let (status, status_color) = if let Some(start) = *round_started_ms {
            let since = format_epoch_ms_short_local(start);
            (
                format!(
                    "{} {since}:{:02} · {}",
                    tr(lang, "只看本轮实验 · 开始于", "This round only · Started"),
                    start / 1000 % 60,
                    tr(
                        lang,
                        "等 1 秒再开第一局，重启恢复全部历史",
                        "Wait 1 s before the first run. Restart shows all history.",
                    ),
                ),
                palette::accent(),
            )
        } else {
            (
                tr(
                    lang,
                    "全部历史 · 点击后仅统计新开对局",
                    "All history · Counts only new runs after starting",
                )
                .to_owned(),
                palette::TEXT_SECONDARY,
            )
        };
        let hint = RichText::new(status).size(11.5).color(status_color);
        ui.add(Label::new(hint).wrap())
            .on_hover_text(button_tooltip);
    });
    changed
}

/// 渲染「灵敏度教练」主页面（左侧导航栏独立一级入口）
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_sens_lab_page(
    ctx: &egui::Context,
    lang: UiLang,
    save_dir: &Path,
    sessions: &[SessionSummaryEntry],
    current_sens: Option<&SensitivityMeta>,
    default_dpi: u32,
    default_scale: &str,
    default_fov: f32,
    grip_key: &str,
    mouse_summary: &str,
    mousepad_summary: &str,
    mousepad_surface: &str,
    mousepad_glide: &str,
    state: &mut SensLabState,
) -> SensLabUiActions {
    // 只有已经显式选择手动采集的用户才回写设置；自动读取时，实验基准仅用于换算与对照。
    let manual_capture = current_sens.is_some_and(|s| s.source == "manual_settings");
    let mut actions = SensLabUiActions::default();
    state.ensure_initialized(current_sens, default_dpi, default_scale, default_fov);
    state.refresh_cache(sessions);

    #[derive(Clone, Copy)]
    enum PendingCalcEdit {
        Scale(SensScale, SensScale),
        InGameSens,
        Fov,
        Dpi,
        BaseCm,
        UseLive,
    }
    let mut pending_edit: Option<PendingCalcEdit> = None;

    let dpi_val: u32 = state.effective_dpi(default_dpi);
    let fov_val: f64 = state.effective_fov();
    let base_cm = state.base_cm;

    let ladder = generate_guided_ladder_with_fov(base_cm, state.scale, dpi_val as f64, fov_val);

    egui::CentralPanel::default()
        .frame(
            egui::Frame::none()
                .fill(palette::BG_ROOT)
                .inner_margin(Margin::symmetric(18.0, 14.0)),
        )
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .id_source("sens_lab_main_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // ── 顶部标题栏与纯客观 AI 裁判包操作区 ─────────────────────────────
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "灵敏度教练 · Sensitivity Coach",
                                "Sensitivity Coach",
                            ))
                            .size(21.0)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                        );
                        crate::gui::glossary::help_marker(
                            ui,
                            crate::gui::glossary::texts::SENS_GATING,
                        );
                        ui.add_space(4.0);
                        crate::gui::widgets::render_mini_pill(
                            ui,
                            tr(
                                lang,
                                "仅导出客观数据 · 零主观污染",
                                "Objective AI Export Only",
                            ),
                            palette::TEXT_SECONDARY,
                        );
                    });
                    let round = current_round_window(state);
                    let (all_valid_runs, scenario_names) = select_sens_runs(
                        sessions,
                        &state.run_cache,
                        &state.scenario_filter,
                        round,
                    );
                    let silent_diag = evaluate_current_sensitivity_from_history(
                        &all_valid_runs,
                        base_cm,
                        state.profile,
                        mousepad_surface,
                        mousepad_glide,
                    );
                    let buckets = cluster_runs_into_buckets(&all_valid_runs);
                    let verdict = fit_sensitivity_curve_at(&buckets, state.profile, Some(base_cm));
                    // 只读视图模型：渲染层只消费该模型，二期替换算法提供方时无需改动 Hero 卡排版
                    let hero_vm = build_sens_hero_viewmodel(&verdict);
                    let weakest_octant = summarize_weakest_octant(&all_valid_runs);

                    ui.horizontal_wrapped(|ui| {
                        let grip_preset = find_grip_preset(grip_key);
                        let scenario = if state.scenario_filter.is_empty() {
                            "全部有效 3D 场景"
                        } else {
                            &state.scenario_filter
                        };
                        let hw_ctx = HardwareContextExport {
                            target_game_profile: state.profile.objective_tag().to_string(),
                            sens_scale_name: state.scale.display_name().to_string(),
                            dpi: dpi_val,
                            grip_style: grip_preset.zh_name.to_string(),
                            mouse_model: mouse_summary.to_string(),
                            mousepad: mousepad_summary.to_string(),
                            scenario_scope: if state.round_started_ms.is_some() {
                                let total: usize = buckets.iter().map(|b| b.total_runs).sum();
                                format!("{scenario} · 仅本轮实验 · 有效 {total} 局")
                            } else {
                                scenario.to_owned()
                            },
                            current_in_game_sens: state
                                .in_game_sens_text
                                .trim()
                                .parse::<f64>()
                                .ok()
                                .filter(|v| v.is_finite() && (*v > 0.0 || (*v == 0.0 && state.scale.allows_zero_sens())))
                                .or_else(|| {
                                    from_cm_per_360_with_fov(
                                        state.scale,
                                        base_cm,
                                        dpi_val as f64,
                                        fov_val,
                                    )
                                }),
                            effective_fov_deg: state.scale.requires_fov().then_some(fov_val),
                            current_cm_per_360: base_cm,
                            weakest_octant_summary: weakest_octant.clone(),
                        };

                        // 导出客观包到磁盘并定位文件（给网页端 AI / 本地 Agent）
                        let export_btn = egui::Button::new(
                            RichText::new(tr(
                                lang,
                                "导出客观 AI 裁判包 (.md)",
                                "Export Objective AI Packet (.md)",
                            ))
                            .size(12.0)
                            .bold()
                            .color(palette::on_accent_text()),
                        )
                        .fill(palette::accent())
                        .rounding(Rounding::same(8.0))
                        .min_size(Vec2::new(0.0, 30.0));
                        if ui.add(export_btn).on_hover_text(tr(
                            lang,
                            "【给玩家与 AI 教练用】把各档灵敏度的纯客观 3D 力学数据导出为 .md 文件并复制到剪贴板，方便发给网页端 Gemini / ChatGPT / Claude 或本地 AI 教练当你的灵敏度裁判。",
                            "For players: export pure objective 3D sensitivity data as .md and copy to clipboard for Web AI (Gemini/ChatGPT/Claude) or local AI Coach.",
                        )).clicked() {
                            let md = build_objective_ai_sensitivity_packet(&hw_ctx, &buckets);
                            match export_objective_sensitivity_packet_to_disk(save_dir, &md) {
                                Ok(path) => {
                                    ctx.copy_text(md);
                                    state.feedback = Some((
                                        true,
                                        format!(
                                            "{} ({})",
                                            tr(
                                                lang,
                                                "已导出纯客观灵敏度包并复制到剪贴板",
                                                "Objective packet exported & copied to clipboard",
                                            ),
                                            path.file_name()
                                                .and_then(|s| s.to_str())
                                                .unwrap_or("sens_audit.md")
                                        ),
                                        Some(path),
                                    ));
                                }
                                Err(e) => {
                                    state.feedback = Some((false, e, None));
                                }
                            }
                        }

                        // 仅复制纯客观 Markdown 到剪贴板
                        let copy_btn = egui::Button::new(
                            RichText::new(tr(
                                lang,
                                "复制客观包给网页 AI",
                                "Copy Packet for Web AI",
                            ))
                            .size(12.0)
                            .color(palette::TEXT_PRIMARY),
                        )
                        .fill(palette::BG_CARD)
                        .stroke(Stroke::new(1.0, palette::BORDER))
                        .rounding(Rounding::same(8.0))
                        .min_size(Vec2::new(0.0, 30.0));
                        if ui.add(copy_btn).on_hover_text(tr(
                            lang,
                            "【给玩家与网页 AI 用】一键复制纯客观灵敏度数据表格，直接粘贴到网页版 Gemini / ChatGPT / Claude 里，让外部大模型帮你做深度灵敏度复盘（不含本地主观推荐）。",
                            "For players: copy pure objective sensitivity table and paste directly into Web Gemini / ChatGPT / Claude for unbiased AI review.",
                        )).clicked() {
                            let md = build_objective_ai_sensitivity_packet(&hw_ctx, &buckets);
                            ctx.copy_text(md);
                            state.feedback = Some((
                                true,
                                tr(
                                    lang,
                                    "已复制纯客观灵敏度裁判数据包，可直接粘贴给网页端 Gemini / ChatGPT / Claude！",
                                    "Copied strictly objective sensitivity packet — paste directly into Web Gemini / ChatGPT / Claude!",
                                )
                                .to_string(),
                                None,
                            ));
                        }
                    });

                    // 操作反馈条（带一键定位导出文件）
                    if let Some((ok, msg, file_path)) = state.feedback.clone() {
                        ui.add_space(6.0);
                        let accent = if ok { palette::GREEN } else { palette::RED };
                        egui::Frame::none()
                            .fill(palette::BG_CARD)
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(8.0))
                            .inner_margin(Margin::symmetric(10.0, 6.0))
                            .show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(&msg).size(11.5).color(accent));
                                    if let Some(p) = file_path {
                                        if ui
                                            .small_button(tr(
                                                lang,
                                                "打开导出文件位置",
                                                "Reveal Exported File",
                                            ))
                                            .clicked()
                                        {
                                            let dir = p.parent().unwrap_or(save_dir);
                                            let _ = open_folder_or_select_file(dir, Some(&p));
                                        }
                                    }
                                });
                            });
                    }

                    ui.add_space(10.0);

                    // ── 配置控制条（目标游戏侧重 / 游戏比例含卡拉彼丘 / DPI / 基准 cm / 场景筛选）──
                    egui::Frame::none()
                        .fill(palette::BG_CARD)
                        .stroke(Stroke::new(1.0, palette::BORDER))
                        .rounding(Rounding::same(12.0))
                        .inner_margin(Margin::symmetric(14.0, 10.0))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(10.0, 6.0);

                                ui.label(
                                    RichText::new(tr(lang, "游戏侧重:", "Profile:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                egui::ComboBox::from_id_source("sens_lab_profile_combo")
                                    .selected_text(state.profile.label(lang))
                                    .width(210.0)
                                    .show_ui(ui, |ui| {
                                        for p in TargetGameProfile::ALL {
                                            ui.selectable_value(
                                                &mut state.profile,
                                                p,
                                                p.label(lang),
                                            );
                                        }
                                    });

                                ui.label(
                                    RichText::new(tr(lang, "换算比例:", "Scale:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                let prev_scale = state.scale;
                                egui::ComboBox::from_id_source("sens_lab_scale_combo")
                                    .selected_text(state.scale.display_name())
                                    .width(205.0)
                                    .height(320.0)
                                    .show_ui(ui, |ui| {
                                        for sc in SensScale::ALL_SELECTABLE {
                                            ui.selectable_value(
                                                &mut state.scale,
                                                sc,
                                                sc.display_name(),
                                            );
                                        }
                                    });
                                if state.scale != prev_scale {
                                    pending_edit = Some(PendingCalcEdit::Scale(prev_scale, state.scale));
                                }

                                ui.label(
                                    RichText::new(tr(lang, "游戏内灵敏度:", "In-Game Sens:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                let sens_resp = ui.add(
                                    egui::TextEdit::singleline(&mut state.in_game_sens_text)
                                        .hint_text("0.35")
                                        .desired_width(72.0),
                                );
                                if sens_resp.changed() {
                                    pending_edit = Some(PendingCalcEdit::InGameSens);
                                }

                                if state.scale.requires_fov() {
                                    ui.label(
                                        RichText::new("FOV:")
                                            .size(11.5)
                                            .color(palette::TEXT_SECONDARY),
                                    );
                                    let fov_resp = ui.add(
                                        egui::TextEdit::singleline(&mut state.fov_text)
                                            .hint_text("103")
                                            .desired_width(46.0),
                                    );
                                    ui.label(
                                        RichText::new("°")
                                            .size(11.5)
                                            .color(palette::TEXT_MUTED),
                                    );
                                    if fov_resp.changed() {
                                        pending_edit = Some(PendingCalcEdit::Fov);
                                    }
                                }

                                ui.label(
                                    RichText::new("DPI:")
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                let dpi_resp = ui.add(
                                    egui::TextEdit::singleline(&mut state.dpi_text)
                                        .desired_width(54.0),
                                );
                                if dpi_resp.changed() {
                                    pending_edit = Some(PendingCalcEdit::Dpi);
                                }

                                ui.label(
                                    RichText::new(tr(lang, "基准 cm/360°:", "Base cm/360°:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                let cm_resp = ui.add(
                                    egui::TextEdit::singleline(&mut state.base_cm_text)
                                        .desired_width(58.0),
                                );
                                if cm_resp.changed() {
                                    pending_edit = Some(PendingCalcEdit::BaseCm);
                                }
                                if let Some(cur) = current_sens {
                                    if cur.cm_per_360 > 1.0
                                        && ui
                                            .small_button(format!(
                                                "{} ({:.1}cm)",
                                                tr(lang, "填入当前", "Use Live"),
                                                cur.cm_per_360
                                            ))
                                            .clicked()
                                        {
                                            pending_edit = Some(PendingCalcEdit::UseLive);
                                        }
                                }

                                ui.label(
                                    RichText::new(tr(lang, "分析场景:", "Scenario:"))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                let sc_label = if state.scenario_filter.is_empty() {
                                    format!(
                                        "{} ({})",
                                        tr(lang, "全部有效场景", "All Scenarios"),
                                        all_valid_runs.len()
                                    )
                                } else {
                                    state.scenario_filter.clone()
                                };
                                egui::ComboBox::from_id_source("sens_lab_scenario_combo")
                                    .selected_text(sc_label)
                                    .width(200.0)
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut state.scenario_filter,
                                            String::new(),
                                            tr(lang, "全部有效场景", "All Scenarios"),
                                        );
                                        for (sc, cnt) in &scenario_names {
                                            ui.selectable_value(
                                                &mut state.scenario_filter,
                                                sc.clone(),
                                                format!("{} ({})", sc, cnt),
                                            );
                                        }
                                    });
                            });

                            ui.add_space(4.0);
                            ui.separator();
                            ui.add_space(2.0);
                            if render_round_scope(ui, lang, &mut state.round_started_ms, &mut state.feedback) {
                                ctx.request_repaint();
                            }
                            ui.add_space(2.0);

                            let capture_note = if manual_capture {
                                tr(
                                    lang,
                                    "手动采集：修改基准会同步到设置。测多档前，请在「设置」中点「自动读取 KovaaK's 灵敏度」。",
                                    "Manual capture: edits update Settings. Use Auto-Detect Sens in Settings before testing multiple steps.",
                                )
                            } else if current_sens.is_some() {
                                tr(
                                    lang,
                                    "自动采集：这里只做换算。请复制到游戏中生效，软件按实际读取的灵敏度归档。",
                                    "Auto capture: paste each step into the game. Calculator edits do not override the detected sensitivity.",
                                )
                            } else {
                                tr(
                                    lang,
                                    "暂未读取到灵敏度。这里只做换算，请先在「设置」中配置采集。",
                                    "Sensitivity not detected. Configure capture in Settings before testing.",
                                )
                            };
                            ui.label(RichText::new(capture_note).size(11.0).color(palette::TEXT_MUTED));

                            if let Some(ref warn) = state.conversion_warning {
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(warn)
                                        .size(11.0)
                                        .color(palette::AMBER),
                                );
                            }

                            ui.add_space(4.0);
                            egui::CollapsingHeader::new(
                                RichText::new(tr(
                                    lang,
                                    "？没有你的游戏 / 想手动填入 cm/360°？点此查看说明",
                                    "? Game not listed / how to enter cm/360° manually",
                                ))
                                .size(11.0)
                                .color(palette::TEXT_MUTED),
                            )
                            .id_source("sens_lab_cm360_help_header")
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "• 为保证准确，仅收录有明确线性公式的游戏，且不同游戏已全部拆分为独立选项；含 FOV 非线性缩放的游戏（如 PUBG、战地系列、GTA 5 等）请勿硬套其它游戏比例。",
                                        "• Only games with exact linear formulas are listed individually. For FOV-dependent games (PUBG, Battlefield, GTA 5), do not guess another game's scale.",
                                    ))
                                    .size(11.0)
                                    .color(palette::TEXT_SECONDARY),
                                );
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "• 获取真实物理值的方法：① 在 KovaaK's 主设置填好灵敏度后去本软件「设置」点自动读取（会自动同步 DPI 与 cm/360°）；② 或用在线换算网站 / 实测鼠标水平划动转满 360° 的厘米数，然后把比例选为「cm/360°（通用物理灵敏度）」并在上方「基准 cm/360°」直接填入该数值。",
                                        "• How to get your cm/360°: (1) Set your sens & DPI in KovaaK's and click Auto-Detect in Settings; or (2) use a converter / measure cm per full 360° turn, select 'cm/360°', and type it directly into 'Base cm/360°'.",
                                    ))
                                    .size(11.0)
                                    .color(palette::TEXT_MUTED),
                                );
                            });
                        });

                    ui.add_space(12.0);

                    // ── 区块零：静默历史表现自动评估（直接判断过高/过低/合适并给修改数值建议）──
                    render_sensor_calibration(ui,lang,&all_valid_runs);
                    ui.add_space(8.0);
                    render_silent_diagnosis_card(
                        ui,
                        ctx,
                        lang,
                        &silent_diag,
                        DiagnosisInputs {
                            scale: state.scale,
                            dpi: dpi_val as f64,
                            fov: fov_val,
                            mouse_summary,
                            mousepad_summary,
                        },
                        &mut state.feedback,
                    );

                    ui.add_space(12.0);

                    // ── 区块一（结论前置）：拟合结论 Hero 卡 + 当前值 / 推荐值参数对比区 ──
                    render_verdict_banner(
                        ui,
                        lang,
                        &hero_vm,
                        &verdict,
                        &buckets,
                        state.scale,
                        dpi_val as f64,
                        fov_val,
                        base_cm,
                    );

                    ui.add_space(12.0);

                    // ── 区块二：5 档交错式实验向导（完全只读：复制数值 + 自动匹配进度）──
                    egui::Frame::none()
                        .fill(palette::BG_CARD)
                        .stroke(Stroke::new(1.0, palette::BORDER))
                        .rounding(Rounding::same(12.0))
                        .inner_margin(Margin::symmetric(14.0, 12.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "交错式 5 档测试向导（0% → -8% → +8% → -16% → +16%）",
                                        "5-Rung Interleaved Log Ladder (0% → -8% → +8% → -16% → +16%)",
                                    ))
                                    .size(14.0)
                                    .bold()
                                    .color(palette::TEXT_PRIMARY),
                                );
                            });
                            ui.add_space(8.0);

                            if ladder.is_empty() {
                                ui.label(tr(
                                    lang,
                                    "基准超出向导范围（8–120 cm/360°）。换算和导出仍使用实际基准。",
                                    "Outside the 8–120 cm/360° ladder range. Conversion and export keep the actual base.",
                                ));
                                return;
                            }
                            // 使用 columns(5) 保证每张档位卡内部垂直排布且五档等宽完整铺满容器
                            ui.columns(ladder.len(), |cols| {
                                for (idx, step) in ladder.iter().enumerate() {
                                    let col_ui = &mut cols[idx];
                                    // 与分桶、拟合使用同一物理范围及有效样本口径。
                                    let matched_bucket = buckets
                                        .iter()
                                        .find(|b| (b.cm_per_360 - step.target_cm_per_360).abs() <= CLUSTER_TOL_CM);
                                    let total = matched_bucket.map(|b| b.total_runs).unwrap_or(0);
                                    let warmup_done = total.min(step.warmup_runs_required);
                                    let scored_done = total
                                        .saturating_sub(step.warmup_runs_required)
                                        .min(matched_bucket.map_or(0, |b| b.eligible_runs(state.profile)))
                                        .min(step.scored_runs_required);
                                    let is_complete = scored_done >= step.scored_runs_required;
                                    let is_live_match = current_sens
                                        .map(|s| (s.cm_per_360 as f64 - step.target_cm_per_360).abs() <= CLUSTER_TOL_CM)
                                        .unwrap_or(false);

                                    let status_bar_col = if is_complete {
                                        palette::GREEN
                                    } else if is_live_match {
                                        palette::accent()
                                    } else {
                                        palette::BORDER
                                    };

                                    let ladder_resp = egui::Frame::none()
                                        .fill(if is_live_match {
                                            palette::accent_soft(18)
                                        } else {
                                            palette::BG_CARD_ALT
                                        })
                                        .stroke(Stroke::new(
                                            1.0,
                                            if is_live_match {
                                                palette::border_accent()
                                            } else {
                                                palette::BORDER
                                            },
                                        ))
                                        .rounding(Rounding::same(10.0))
                                        .inner_margin(Margin::symmetric(10.0, 9.0))
                                        .show(col_ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    RichText::new(tr(lang, step.label_zh, step.label_en))
                                                        .size(12.0)
                                                        .bold()
                                                        .color(if is_complete {
                                                            palette::GREEN
                                                        } else {
                                                            palette::TEXT_PRIMARY
                                                        }),
                                                );
                                                if is_live_match {
                                                    ui.label(
                                                        RichText::new(tr(lang, "● 当前", "● Live"))
                                                            .size(10.0)
                                                            .color(palette::accent()),
                                                    );
                                                }
                                            });
                                            ui.add_space(4.0);
                                            ui.label(
                                                RichText::new(format!("{:.2} cm/360°", step.target_cm_per_360))
                                                    .size(15.0)
                                                    .bold()
                                                    .color(palette::accent()),
                                            );
                                            if let Some(gs) = step.target_game_sens {
                                                let gs_text = format_sens_for_scale(state.scale, gs);
                                                ui.add_space(2.0);
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{}: {}",
                                                            state.scale.as_key().to_uppercase(),
                                                            gs_text
                                                        ))
                                                        .size(11.0)
                                                        .color(palette::TEXT_SECONDARY),
                                                    );
                                                    if ui
                                                        .small_button(tr(lang, "复制", "Copy"))
                                                        .clicked()
                                                    {
                                                        ctx.copy_text(gs_text.clone());
                                                        state.feedback = Some((
                                                            true,
                                                            format!(
                                                                "{} {} ({:.2} cm/360°)",
                                                                tr(
                                                                    lang,
                                                                    "已复制游戏内灵敏度数值：",
                                                                    "Copied in-game sens value:",
                                                                ),
                                                                gs_text,
                                                                step.target_cm_per_360
                                                            ),
                                                            None,
                                                        ));
                                                    }
                                                });
                                            }
                                            ui.add_space(4.0);
                                            let prog_text = if is_complete {
                                                tr(
                                                    lang,
                                                    "热身 1/1 · 计分 2/2 · 已完成",
                                                    "Warmup 1/1 · Scored 2/2 · Done",
                                                )
                                                .to_string()
                                            } else {
                                                format!(
                                                    "{} {}/{} · {} {}/{}",
                                                    tr(lang, "热身", "Warmup"),
                                                    warmup_done,
                                                    step.warmup_runs_required,
                                                    tr(lang, "计分", "Scored"),
                                                    scored_done,
                                                    step.scored_runs_required
                                                )
                                            };
                                            ui.label(
                                                RichText::new(prog_text).size(10.5).color(
                                                    if is_complete {
                                                        palette::GREEN
                                                    } else if total > 0 {
                                                        palette::AMBER
                                                    } else {
                                                        palette::TEXT_MUTED
                                                    },
                                                ),
                                            );
                                        });

                                    if is_complete || is_live_match {
                                        let rect = ladder_resp.response.rect;
                                        let bar_rect = Rect::from_center_size(
                                            Pos2::new(rect.min.x + 1.5, rect.center().y),
                                            Vec2::new(3.0, 16.0),
                                        );
                                        col_ui
                                            .painter()
                                            .rect_filled(bar_rect, Rounding::same(1.5), status_bar_col);
                                    }
                                }
                            });
                        });

                    ui.add_space(12.0);

                    // ── 区块三：多维物理灵敏度曲线图（可折叠开关）────────────────────────
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "详细生物力学拟合曲线",
                                "Detailed Biomechanical Fit Curves",
                            ))
                            .size(13.5)
                            .bold()
                            .color(palette::TEXT_PRIMARY),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let toggle_lbl = if state.show_detailed_charts {
                                tr(lang, "收起详细曲线 ▲", "Hide Curves ▲")
                            } else {
                                tr(lang, "展开详细曲线 ▼", "Show Curves ▼")
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(toggle_lbl)
                                            .size(11.0)
                                            .color(palette::TEXT_PRIMARY),
                                    )
                                    .fill(palette::BG_CARD)
                                    .stroke(Stroke::new(1.0, palette::BORDER))
                                    .rounding(Rounding::same(7.0)),
                                )
                                .clicked()
                            {
                                state.show_detailed_charts = !state.show_detailed_charts;
                            }
                        });
                    });
                    if state.show_detailed_charts {
                        ui.add_space(6.0);
                        render_sensitivity_charts(ui, lang, &buckets, &verdict, state.profile);
                    }

                    ui.add_space(12.0);

                    // ── 区块四：6 维客观测量对照矩阵 ─────────────────────────────────────
                    if crate::gui::widgets::raw_table_toggle(ui,&mut state.show_raw_table, lang) {
                        render_bucket_comparison_table(ui, lang, &buckets, state.scale, dpi_val as f64, fov_val);
                    }
                });
        });

    if let Some(edit) = pending_edit {
        let sync = match edit {
            PendingCalcEdit::Scale(prev, sc) => {
                state.scale = prev;
                state.on_scale_changed(sc, dpi_val)
            }
            PendingCalcEdit::InGameSens => state.on_in_game_sens_text_changed(dpi_val),
            PendingCalcEdit::Fov => state.on_fov_text_changed(dpi_val),
            PendingCalcEdit::Dpi => state.on_dpi_text_changed(),
            PendingCalcEdit::BaseCm => state.on_base_cm_text_changed(dpi_val),
            PendingCalcEdit::UseLive => {
                if let Some(live) = current_sens {
                    state.apply_live_sensitivity(live, default_fov, None);
                }
                None
            }
        };
        if manual_capture {
            actions.synced_profile = sync;
        }
    }

    actions
}

#[allow(clippy::too_many_arguments)]
fn render_sensor_calibration(ui: &mut egui::Ui, lang: UiLang, runs: &[&CachedSensRun]) {
    let (mut east, mut west, mut n) = (0.0, 0.0, 0u32);
    let (mut horizontal, mut vertical, mut paired) = (0.0, 0.0, 0u32);
    for s in runs
        .iter()
        .filter(|r| !r.mid_run_changed)
        .filter_map(|r| r.calibration.as_ref())
    {
        let count = s.sensor_angle_sample_count;
        east += s.sensor_angle_east_median_deg * count as f32;
        west += s.sensor_angle_west_median_deg * count as f32;
        n += count;
        if s.empirical_cm_per_360 > 0.0 && s.empirical_pitch_cm_per_360 > 0.0 {
            horizontal += s.empirical_cm_per_360;
            vertical += s.empirical_pitch_cm_per_360;
            paired += 1;
        }
    }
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

        let draw_grip_block = |ui: &mut egui::Ui| {
            crate::gui::widgets::show_inset(ui, |ui| {
                ui.label(
                    RichText::new(tr(lang, "握鼠有没有拿歪？", "Is your grip tilted?"))
                        .size(12.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                if n > 0 {
                    let east = east / n as f32;
                    let west = west / n as f32;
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
                            Vec2::new(rad.cos(), -rad.sin()) * sign * (w * 0.45).min(56.0),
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
            });
        };

        let draw_xy_block = |ui: &mut egui::Ui| {
            crate::gui::widgets::show_inset(ui, |ui| {
                ui.label(
                    RichText::new(tr(lang, "上下左右一样快吗？", "Are X and Y speeds matched?"))
                        .size(12.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                );
                if paired > 0 {
                    let x_cm = horizontal / paired as f32;
                    let y_cm = vertical / paired as f32;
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
            });
        };

        if ui.available_width() >= 760.0 {
            ui.columns(2, |cols| {
                draw_grip_block(&mut cols[0]);
                draw_xy_block(&mut cols[1]);
            });
        } else {
            draw_grip_block(ui);
            ui.add_space(8.0);
            draw_xy_block(ui);
        }
    });
}

struct DiagnosisInputs<'a> {
    scale: SensScale,
    dpi: f64,
    fov: f64,
    mouse_summary: &'a str,
    mousepad_summary: &'a str,
}

fn render_silent_diagnosis_card(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    lang: UiLang,
    diag: &SilentSensDiagnosis,
    inputs: DiagnosisInputs<'_>,
    feedback: &mut Option<(bool, String, Option<PathBuf>)>,
) {
    let DiagnosisInputs {
        scale,
        dpi,
        fov,
        mouse_summary,
        mousepad_summary,
    } = inputs;
    let (accent, badge_txt) = match diag.level {
        SilentSensVerdictLevel::TooHigh => (palette::RED, tr(lang, "偏高 · 建议放慢", "Too High · Slow Down")),
        SilentSensVerdictLevel::TooLow => (palette::chart_secondary(), tr(lang, "偏低 · 建议加快", "Too Low · Speed Up")),
        SilentSensVerdictLevel::Optimal => (palette::GREEN, tr(lang, "暂时保持", "Keep Steady")),
        SilentSensVerdictLevel::InsufficientData => {
            (palette::AMBER, tr(lang, "样本积累中", "Gathering Data"))
        }
    };

    let diag_resp = egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                egui::Frame::none()
                    .fill(palette::tint(accent, 36))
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
                        "· {} {} (定位 {} / 跟枪 {})",
                        tr(lang, "静默分析最近", "Analyzed"),
                        diag.analyzed_runs,
                        diag.click_runs,
                        diag.tracking_runs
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

                if let Some(sug_cm) = diag.suggested_cm_per_360 {
                    if let Some(sug_gs) = from_cm_per_360_with_fov(scale, sug_cm, dpi, fov) {
                        let sug_gs_txt = format_sens_for_scale(scale, sug_gs);
                        ui.label(
                            RichText::new(format!(
                                "→ {}: {:.2} cm/360° ({} {})",
                                tr(lang, "建议调整至", "Suggested"),
                                sug_cm,
                                scale.as_key().to_uppercase(),
                                sug_gs_txt
                            ))
                            .size(13.5)
                            .bold()
                            .color(accent),
                        );
                        let btn_fg = palette::contrast_text_on(accent);
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(lang, "复制建议数值", "Copy Suggested"))
                                        .size(11.5)
                                        .bold()
                                        .color(btn_fg),
                                )
                                .fill(accent)
                                .rounding(Rounding::same(6.0)),
                            )
                            .clicked()
                        {
                            ctx.copy_text(sug_gs_txt.clone());
                            *feedback = Some((
                                true,
                                format!(
                                    "{} {} ({:.2} cm/360°)",
                                    tr(lang, "已复制建议灵敏度数值：", "Copied suggested sens:"),
                                    sug_gs_txt,
                                    sug_cm
                                ),
                                None,
                            ));
                        }
                    }
                }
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
fn render_hero_verdict_header(ui: &mut egui::Ui, lang: UiLang, state_col: Color32, state_text: &str) {
    ui.horizontal_wrapped(|ui| {
        egui::Frame::none()
            .fill(palette::tint(state_col, 44))
            .stroke(Stroke::NONE)
            .rounding(Rounding::same(9.0))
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
                "本地生物力学拟合结论 · 仅应用内参考，不污染 AI 导出包",
                "Local biomechanical verdict · In-app only, excluded from AI exports",
            ))
            .size(11.5)
            .color(palette::TEXT_SECONDARY),
        );
    });
}

/// Hero 卡对比区单块数值：小标签 + 大数值 + 可选换算备注。
fn render_hero_stat(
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
fn hero_sens_note(scale: SensScale, dpi: f64, fov: f64, cm: f64) -> Option<String> {
    from_cm_per_360_with_fov(scale, cm, dpi, fov).map(|s| {
        let value = format_sens_for_scale(scale, s);
        format!("{} {} · {:.0} DPI", scale.as_key().to_uppercase(), value, dpi)
    })
}

#[allow(clippy::too_many_arguments)]
fn render_verdict_banner(
    ui: &mut egui::Ui,
    lang: UiLang,
    vm: &SensHeroViewModel,
    verdict: &SensFitVerdict,
    buckets: &[SensBucketMetrics],
    scale: SensScale,
    dpi: f64,
    fov: f64,
    base_cm: f64,
) {
    let any_accel = buckets.iter().any(|b| b.any_accel_suspected);
    let state_col = if vm.has_sweet_spot { palette::GREEN } else { palette::AMBER };
    match verdict {
        SensFitVerdict::ProbeOnly {
            bucket_count,
            suggested_next_cm,
            reason_zh,
            reason_en,
        } => {
            let card = egui::Frame::none()
                .fill(palette::BG_CARD)
                .stroke(Stroke::new(1.0, palette::BORDER))
                .rounding(Rounding::same(12.0))
                .inner_margin(Margin::symmetric(14.0, 12.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    render_hero_verdict_header(
                        ui,
                        lang,
                        state_col,
                        &format!(
                            "{} ({})",
                            tr(
                                lang,
                                "暂不推荐灵敏度 · 已测档数",
                                "More testing needed · Steps tested"
                            ),
                            bucket_count
                        ),
                    );
                    ui.add_space(6.0);
                    let reason_txt = match lang {
                        UiLang::Zh => reason_zh.as_str(),
                        UiLang::En => reason_en.as_str(),
                    };
                    ui.label(
                        RichText::new(reason_txt)
                            .size(12.0)
                            .color(palette::TEXT_SECONDARY),
                    );

                    // 参数对比区：当前基准 → 下一步试探档位（只给试探方向，不给最优结论）
                    ui.add_space(8.0);
                    crate::gui::widgets::show_inset(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "参数对比：当前基准 → 下一步试探",
                                "Compare: Current Base → Next Probe",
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
                                        tr(lang, "建议下一档", "Next Probe"),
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
                                        tr(lang, "建议下一档", "Next Probe"),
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
                                "样本门禁未通过前，本卡只提示下一步测试方向，绝不给出「最佳灵敏度」结论。",
                                "Until the gate passes, this card only suggests the next probe — never a 'best sensitivity' verdict.",
                            ))
                            .size(10.5)
                            .color(palette::TEXT_SECONDARY),
                        );
                    });
                });
            paint_specular_top(ui, card.response.rect);
            crate::gui::widgets::paint_left_accent_bar(ui, card.response.rect, state_col);
        }
        SensFitVerdict::FittedSweetSpot {
            fitted_buckets,
            scored_runs,
            optimal_cm_per_360,
            band_min_cm,
            band_max_cm,
            pivot_fault_detected,
            pivot_fault_delta,
            ..
        } => {
            // 数值统一取自只读视图模型（`vm`），二期替换算法提供方时 Hero 卡排版保持不变
            let optimal_cm = vm.optimal_cm.unwrap_or(*optimal_cm_per_360);
            let band = vm
                .recommended_band_cm
                .unwrap_or((*band_min_cm, *band_max_cm));
            let opt_sens = from_cm_per_360_with_fov(scale, optimal_cm, dpi, fov);
            let verdict_resp = egui::Frame::none()
                .fill(palette::BG_CARD)
                .stroke(Stroke::new(1.0, palette::BORDER))
                .rounding(Rounding::same(12.0))
                .inner_margin(Margin::symmetric(14.0, 12.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let hero_badge_txt = tr(lang, "拟合结果 · 建议复测", "Fit ready · Retest to confirm");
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
                                RichText::new(tr(lang, "相邻实测档位", "Adjacent Tested Steps"))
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

                    if *pivot_fault_detected {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "⚠ {} (|ΔGain| = {:.2})",
                                tr(
                                    lang,
                                    "检测到手腕(3–18°)与手臂(>18°)转轴断层（Pivot Fault）：建议先排查握姿/支点衔接，或导出客观包交由 AI 教练联合诊断",
                                    "Wrist (3–18°) vs Arm (>18°) Pivot Fault detected: check anchor mechanics or export objective packet to AI Coach",
                                ),
                                pivot_fault_delta
                            ))
                            .size(11.5)
                            .color(palette::ORANGE),
                        );
                    }
                    if any_accel {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(tr(
                                lang,
                                "⚠ 实测 RawInput ΔX 与视角 ΔYaw 回归 R² < 0.94：疑似开启了 Windows 指针精度或鼠标加速驱动，物理 cm/360° 拟合可能受干扰！",
                                "⚠ Empirical RawInput vs ΔYaw regression R² < 0.94: Mouse acceleration / Enhance Pointer Precision suspected!",
                            ))
                            .size(11.5)
                            .color(palette::RED),
                        );
                    }
                });
            paint_specular_top(ui, verdict_resp.response.rect);
            crate::gui::widgets::paint_left_accent_bar(ui, verdict_resp.response.rect, state_col);
        }
    }
}

/// 绘制双联 2D 物理曲线图：左图为综合损失 `L(S)` + 二次抛物线 + 相邻实测档范围；右图为过冲/欠冲交叉与 8-25Hz 震颤曲线
fn render_sensitivity_charts(
    ui: &mut egui::Ui,
    lang: UiLang,
    buckets: &[SensBucketMetrics],
    verdict: &SensFitVerdict,
    profile: TargetGameProfile,
) {
    ui.columns(2, |cols| {
        // 左图：综合生物力学损失 L(S) 与拟合抛物线
        egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(12.0, 10.0))
            .show(&mut cols[0], |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "综合生物力学损失 L(S) 曲线（越低越稳）",
                            "Composite Kinematic Loss L(S) (Lower is Better)",
                        ))
                        .size(12.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                    );
                    crate::gui::glossary::help_marker(
                        ui,
                        crate::gui::glossary::texts::SENS_LOSS_CURVE,
                    );
                });
                ui.add_space(4.0);
                let chart_w = ui.available_width().max(180.0);
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(chart_w, 195.0),
                    Sense::hover(),
                );
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, Rounding::same(8.0), palette::BG_CANVAS);
                painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

                let pts: Vec<_> = buckets
                    .iter()
                    .filter(|b| b.eligible_runs(profile) >= 2)
                    .map(|b| (b.cm_per_360, compute_kinematic_loss(b, profile)))
                    .collect();
                if pts.is_empty() {
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        tr(lang, "暂无多梯度数据", "No multi-step sensitivity data yet"),
                        FontId::proportional(12.0),
                        palette::TEXT_MUTED,
                    );
                    return;
                }

                let pad_l = 44.0_f32;
                let pad_r = 16.0_f32;
                let pad_t = 16.0_f32;
                let pad_b = 28.0_f32;
                let plot = Rect::from_min_max(
                    Pos2::new(rect.min.x + pad_l, rect.min.y + pad_t),
                    Pos2::new(rect.max.x - pad_r, rect.max.y - pad_b),
                );

                let mut x_min = pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
                let mut x_max = pts.iter().map(|p| p.0).fold(0.0_f64, f64::max);
                if (x_max - x_min).abs() < 2.0 {
                    x_min = (x_min - 4.0).max(5.0);
                    x_max += 4.0;
                } else {
                    let margin = (x_max - x_min) * 0.12;
                    x_min = (x_min - margin).max(5.0);
                    x_max += margin;
                }
                let mut y_min = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
                let mut y_max = pts.iter().map(|p| p.1).fold(0.0_f64, f64::max);
                let y_span = (y_max - y_min).max(0.15);
                y_min = (y_min - y_span * 0.25).max(0.0);
                y_max += y_span * 0.25;

                let map_x = |cm: f64| -> f32 {
                    let t = ((cm - x_min) / (x_max - x_min)).clamp(0.0, 1.0) as f32;
                    plot.min.x + t * plot.width()
                };
                let map_y = |loss: f64| -> f32 {
                    let t = ((loss - y_min) / (y_max - y_min)).clamp(0.0, 1.0) as f32;
                    plot.max.y - t * plot.height()
                };

                // 水平网格线
                for i in 0..=3 {
                    let frac = i as f32 / 3.0;
                    let y_px = plot.min.y + frac * plot.height();
                    let y_val = y_max - (frac as f64) * (y_max - y_min);
                    painter.line_segment(
                        [Pos2::new(plot.min.x, y_px), Pos2::new(plot.max.x, y_px)],
                        Stroke::new(1.0, palette::GRID_LINE),
                    );
                    painter.text(
                        Pos2::new(plot.min.x - 6.0, y_px),
                        Align2::RIGHT_CENTER,
                        format!("{:.2}", y_val),
                        FontId::proportional(9.5),
                        palette::TEXT_MUTED,
                    );
                }

                // 若完成拟合：绘制实测复测范围半透明带 + 拟合抛物线 + 谷底竖线
                if let SensFitVerdict::FittedSweetSpot {
                    optimal_cm_per_360,
                    band_min_cm,
                    band_max_cm,
                    quad_a,
                    quad_b,
                    quad_c,
                    ..
                } = verdict
                {
                    let bx0 = map_x(*band_min_cm);
                    let bx1 = map_x(*band_max_cm);
                    painter.rect_filled(
                        Rect::from_min_max(Pos2::new(bx0, plot.min.y), Pos2::new(bx1, plot.max.y)),
                        Rounding::ZERO,
                        palette::GREEN.linear_multiply(0.14),
                    );

                    let mut curve_pts = Vec::with_capacity(48);
                    for i in 0..48 {
                        let cm = *band_min_cm + (*band_max_cm - *band_min_cm) * (i as f64 / 47.0);
                        let lx = cm.max(1.0).ln();
                        let ly = quad_a * lx * lx + quad_b * lx + quad_c;
                        if ly.is_finite() {
                            curve_pts.push(Pos2::new(map_x(cm), map_y(ly)));
                        }
                    }
                    if curve_pts.len() >= 2 {
                        painter.add(Shape::line(
                            curve_pts,
                            Stroke::new(2.0, palette::accent()),
                        ));
                    }

                    let ox = map_x(*optimal_cm_per_360);
                    painter.line_segment(
                        [Pos2::new(ox, plot.min.y), Pos2::new(ox, plot.max.y)],
                        Stroke::new(1.2, palette::GREEN),
                    );
                    painter.text(
                        Pos2::new(ox, plot.min.y + 8.0),
                        Align2::CENTER_TOP,
                        format!("★ {:.1}cm", optimal_cm_per_360),
                        FontId::proportional(10.0),
                        palette::GREEN,
                    );
                }

                // 实测梯度散点
                for (cm, loss) in &pts {
                    let p = Pos2::new(map_x(*cm), map_y(*loss));
                    painter.circle_filled(p, 4.5, palette::TEXT_PRIMARY);
                    painter.circle_stroke(p, 4.5, Stroke::new(1.5, palette::accent()));
                    painter.text(
                        Pos2::new(p.x, plot.max.y + 12.0),
                        Align2::CENTER_CENTER,
                        format!("{:.1}", cm),
                        FontId::proportional(9.5),
                        palette::TEXT_SECONDARY,
                    );
                }
            });

        // 右图：过冲 % (红) vs 欠冲 % (天蓝) + 8-25Hz 震颤×200 (琥珀)
        egui::Frame::none()
            .fill(palette::BG_CARD)
            .stroke(Stroke::new(1.0, palette::BORDER))
            .rounding(Rounding::same(12.0))
            .inner_margin(Margin::symmetric(12.0, 10.0))
            .show(&mut cols[1], |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "过冲 / 欠冲拐点 & 8-25Hz 震颤曲线",
                            "Overshoot / Undershoot Crossover & Tremor",
                        ))
                        .size(12.5)
                        .bold()
                        .color(palette::TEXT_PRIMARY),
                    );
                    crate::gui::glossary::help_marker(
                        ui,
                        crate::gui::glossary::texts::SENS_CROSSOVER_TREMOR_CURVE,
                    );
                    ui.label(RichText::new(tr(lang, "●过冲%", "●Over%")).size(10.0).color(palette::RED));
                    ui.label(RichText::new(tr(lang, "●欠冲%", "●Under%")).size(10.0).color(palette::chart_secondary()));
                    ui.label(RichText::new(tr(lang, "●震颤×200", "●Tremor×200")).size(10.0).color(palette::AMBER));
                });
                ui.add_space(4.0);
                let chart_w = ui.available_width().max(180.0);
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(chart_w, 195.0),
                    Sense::hover(),
                );
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, Rounding::same(8.0), palette::BG_CANVAS);
                painter.rect_stroke(rect, Rounding::same(8.0), Stroke::new(1.0, palette::BORDER));

                if buckets.is_empty() {
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        tr(lang, "暂无多梯度数据", "No multi-step sensitivity data yet"),
                        FontId::proportional(12.0),
                        palette::TEXT_MUTED,
                    );
                    return;
                }

                let pad_l = 40.0_f32;
                let pad_r = 16.0_f32;
                let pad_t = 16.0_f32;
                let pad_b = 28.0_f32;
                let plot = Rect::from_min_max(
                    Pos2::new(rect.min.x + pad_l, rect.min.y + pad_t),
                    Pos2::new(rect.max.x - pad_r, rect.max.y - pad_b),
                );

                let mut x_min = buckets.iter().map(|b| b.cm_per_360).fold(f64::INFINITY, f64::min);
                let mut x_max = buckets.iter().map(|b| b.cm_per_360).fold(0.0_f64, f64::max);
                if (x_max - x_min).abs() < 2.0 {
                    x_min = (x_min - 4.0).max(5.0);
                    x_max += 4.0;
                } else {
                    let m = (x_max - x_min) * 0.12;
                    x_min = (x_min - m).max(5.0);
                    x_max += m;
                }
                let y_max = buckets
                    .iter()
                    .map(|b| {
                        b.overshoot_pct
                            .max(b.undershoot_pct)
                            .max(b.tremor_8_25hz_ratio * 200.0)
                    })
                    .fold(40.0_f64, f64::max)
                    .min(100.0);

                let map_x = |cm: f64| -> f32 {
                    let t = ((cm - x_min) / (x_max - x_min)).clamp(0.0, 1.0) as f32;
                    plot.min.x + t * plot.width()
                };
                let map_y = |v: f64| -> f32 {
                    let t = (v / y_max.max(1.0)).clamp(0.0, 1.0) as f32;
                    plot.max.y - t * plot.height()
                };

                for i in 0..=3 {
                    let frac = i as f32 / 3.0;
                    let y_px = plot.min.y + frac * plot.height();
                    let y_val = y_max * (1.0 - frac as f64);
                    painter.line_segment(
                        [Pos2::new(plot.min.x, y_px), Pos2::new(plot.max.x, y_px)],
                        Stroke::new(1.0, palette::GRID_LINE),
                    );
                    painter.text(
                        Pos2::new(plot.min.x - 5.0, y_px),
                        Align2::RIGHT_CENTER,
                        format!("{:.0}%", y_val),
                        FontId::proportional(9.5),
                        palette::TEXT_MUTED,
                    );
                }

                let mut over_pts = Vec::with_capacity(buckets.len());
                let mut under_pts = Vec::with_capacity(buckets.len());
                let mut trem_pts = Vec::with_capacity(buckets.len());
                for b in buckets {
                    let x = map_x(b.cm_per_360);
                    if b.clicking_runs > 0 {
                        over_pts.push(Pos2::new(x, map_y(b.overshoot_pct)));
                        under_pts.push(Pos2::new(x, map_y(b.undershoot_pct)));
                    }
                    trem_pts.push(Pos2::new(x, map_y(b.tremor_8_25hz_ratio * 200.0)));
                    painter.text(
                        Pos2::new(x, plot.max.y + 12.0),
                        Align2::CENTER_CENTER,
                        format!("{:.1}", b.cm_per_360),
                        FontId::proportional(9.5),
                        palette::TEXT_SECONDARY,
                    );
                }

                if over_pts.len() >= 2 {
                    painter.add(Shape::line(over_pts.clone(), Stroke::new(1.8, palette::RED)));
                    painter.add(Shape::line(under_pts.clone(), Stroke::new(1.8, palette::chart_secondary())));
                }
                if trem_pts.len() >= 2 {
                    painter.add(Shape::line(trem_pts.clone(), Stroke::new(1.6, palette::AMBER)));
                }
                for p in over_pts {
                    painter.circle_filled(p, 3.2, palette::RED);
                }
                for p in under_pts {
                    painter.circle_filled(p, 3.2, palette::chart_secondary());
                }
                for p in trem_pts {
                    painter.circle_filled(p, 3.0, palette::AMBER);
                }
            });
    });
}

fn render_bucket_comparison_table(
    ui: &mut egui::Ui,
    lang: UiLang,
    buckets: &[SensBucketMetrics],
    scale: SensScale,
    dpi: f64,
    fov: f64,
) {
    egui::Frame::none()
        .fill(palette::BG_CARD)
        .stroke(Stroke::new(1.0, palette::BORDER))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::symmetric(14.0, 12.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(tr(
                    lang,
                    "多梯度 6 维客观生物力学对照矩阵（已自动剔除首局热身）",
                    "Multi-Step 6D Objective Biomechanical Matrix (Warmup Auto-Dropped)",
                ))
                .size(13.5)
                .bold()
                .color(palette::TEXT_PRIMARY),
            );
            ui.add_space(6.0);

            if buckets.is_empty() {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "当前筛选条件下暂无已记录物理 cm/360° 的对局。请先在「设置」确认 DPI 或直接打完一局由软件自动读取 PrimaryUserSettings.json / weaponsettings.ini。",
                        "No sessions with cm/360° metadata match current filter. Confirm DPI in Settings or complete a run to auto-read PrimaryUserSettings.json / weaponsettings.ini.",
                    ))
                    .size(12.0)
                    .color(palette::TEXT_MUTED),
                );
                return;
            }

            egui::ScrollArea::horizontal()
                .id_source("sens_lab_matrix_hscroll")
                .show(ui, |ui| {
                    egui::Grid::new("sens_lab_bucket_grid")
                        .striped(true)
                        .spacing(Vec2::new(14.0, 6.0))
                        .show(ui, |ui| {
                            let headers = [
                                tr(lang, "物理 cm/360°", "cm/360°"),
                                tr(lang, "等效游戏值", "Game Sens"),
                                tr(lang, "计分/总局", "Runs"),
                                tr(lang, "命中率", "Acc%"),
                                tr(lang, "一步到位", "On-Target"),
                                tr(lang, "过冲 / 欠冲", "Over / Under"),
                                tr(lang, "微调耗时", "Micro ms"),
                                tr(lang, "8-25Hz 震颤", "Tremor"),
                                tr(lang, "跟枪 Gain/RMSE", "Track G/RMSE"),
                                tr(lang, "<3° / 3-18° / >18° 增益", "Angle Gains"),
                                tr(lang, "实测 R²", "Emp R²"),
                            ];
                            for h in headers {
                                ui.label(
                                    RichText::new(h)
                                        .size(11.0)
                                        .bold()
                                        .color(palette::TEXT_SECONDARY),
                                );
                            }
                            ui.end_row();

                            for b in buckets {
                                let gs_txt = from_cm_per_360_with_fov(scale, b.cm_per_360, dpi, fov)
                                    .map(|v| format_sens_for_scale(scale, v))
                                    .unwrap_or_else(|| "—".to_string());
                                ui.label(
                                    RichText::new(format!("{:.2} cm", b.cm_per_360))
                                        .size(11.5)
                                        .bold()
                                        .color(palette::accent()),
                                );
                                ui.label(RichText::new(gs_txt).size(11.5).color(palette::TEXT_PRIMARY));
                                ui.label(
                                    RichText::new(format!("{} / {}", b.scored_runs, b.total_runs))
                                        .size(11.5)
                                        .color(palette::TEXT_SECONDARY),
                                );
                                ui.label(
                                    RichText::new(format!("{:.1}%", b.accuracy_median_pct))
                                        .size(11.5)
                                        .color(palette::TEXT_PRIMARY),
                                );
                                let click_text = |value: String| {
                                    if b.clicking_runs > 0 { value } else { "—".to_string() }
                                };
                                ui.label(
                                    RichText::new(click_text(format!("{:.1}%", b.on_target_initial_pct)))
                                        .size(11.5)
                                        .color(palette::GREEN),
                                );
                                ui.label(
                                    RichText::new(click_text(format!(
                                        "{:.1}% / {:.1}%",
                                        b.overshoot_pct, b.undershoot_pct
                                    )))
                                    .size(11.5)
                                    .color(if b.overshoot_pct > b.undershoot_pct + 8.0 {
                                        palette::RED
                                    } else if b.undershoot_pct > b.overshoot_pct + 8.0 {
                                        palette::chart_secondary()
                                    } else {
                                        palette::TEXT_PRIMARY
                                    }),
                                );
                                ui.label(
                                    RichText::new(click_text(format!("{:.1} ms", b.micro_corr_ms)))
                                        .size(11.5)
                                        .color(palette::TEXT_PRIMARY),
                                );
                                ui.label(
                                    RichText::new(format!("{:.4}", b.tremor_8_25hz_ratio))
                                        .size(11.5)
                                        .color(if b.tremor_8_25hz_ratio > 0.08 {
                                            palette::AMBER
                                        } else {
                                            palette::TEXT_PRIMARY
                                        }),
                                );
                                let tr_txt = b.tracking_summary();
                                ui.label(RichText::new(tr_txt).size(11.5).color(palette::TEXT_SECONDARY));
                                let fmt_g = |v: f64| {
                                    if v > 0.05 {
                                        format!("{:.2}", v)
                                    } else {
                                        "—".to_string()
                                    }
                                };
                                ui.label(
                                    RichText::new(format!(
                                        "{} / {} / {}",
                                        fmt_g(b.gain_micro_under_3deg),
                                        fmt_g(b.gain_wrist_3_to_18deg),
                                        fmt_g(b.gain_arm_over_18deg)
                                    ))
                                    .size(11.5)
                                    .color(palette::TEXT_SECONDARY),
                                );
                                let r2_txt = if b.empirical_r2_median > 0.01 {
                                    format!("{:.4}", b.empirical_r2_median)
                                } else {
                                    "—".to_string()
                                };
                                ui.label(
                                    RichText::new(r2_txt).size(11.5).color(if b.any_accel_suspected {
                                        palette::RED
                                    } else {
                                        palette::TEXT_SECONDARY
                                    }),
                                );
                                ui.end_row();
                            }
                        });
                });
        });
}

// ============================================================================
// 强制单元测试（规格书第 5 节：门禁 + 二次拟合谷底 + 零污染客观 AI 包断言）
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::sensitivity::to_cm_per_360;

    fn mk_bucket(cm: f64, over: f64, under: f64, micro: f64, tremor: f64, gain: f64) -> SensBucketMetrics {
        SensBucketMetrics {
            cm_per_360: cm,
            total_runs: 3,
            scored_runs: 2,
            clicking_runs: 2,
            accuracy_median_pct: 90.0,
            score_median: 100.0,
            on_target_initial_pct: (100.0 - over - under).max(0.0),
            overshoot_pct: over,
            undershoot_pct: under,
            micro_corr_ms: micro,
            tremor_8_25hz_ratio: tremor,
            ldlj_smoothness: -14.2,
            click_drift_norm: 0.04,
            tracking_runs: 2,
            tracking_gain_runs: 2,
            tracking_gain_mean: gain,
            tracking_rmse_deg: 2.0 + (cm - 34.0).abs() * 0.12,
            tracking_reversal_ms: 165.0 + (cm - 34.0).abs() * 3.0,
            gain_micro_under_3deg: 1.0,
            gain_wrist_3_to_18deg: 1.0,
            gain_arm_over_18deg: 1.0,
            fatigue_acc_drift_pp: -1.2,
            empirical_r2_median: 0.996,
            any_accel_suspected: false,
            scenarios: vec!["1wall 6targets small".to_string()],
        }
    }

    #[test]
    fn test_quadratic_fitter_gate_and_minimum() {
        // 门禁校验：< 3 档梯度绝不可返回 FittedSweetSpot
        let two_buckets = vec![
            mk_bucket(30.0, 26.0, 12.0, 110.0, 0.06, 1.09),
            mk_bucket(38.0, 10.0, 25.0, 115.0, 0.03, 0.92),
        ];
        match fit_sensitivity_curve(&two_buckets, TargetGameProfile::HybridArena) {
            SensFitVerdict::ProbeOnly { bucket_count, .. } => {
                assert_eq!(bucket_count, 2);
            }
            SensFitVerdict::FittedSweetSpot { .. } => {
                panic!("少于 3 个灵敏度档位时必须被门禁拦截，不能输出 FittedSweetSpot");
            }
        }

        // 在对数空间围绕 34.0 cm 构造严格对称 U 型生物力学损失分布
        let center = 34.0_f64;
        let ratios = [0.82_f64, 0.91, 1.0, 1.0 / 0.91, 1.0 / 0.82];
        let five_buckets: Vec<SensBucketMetrics> = ratios
            .iter()
            .map(|&r| {
                let cm = center * r;
                let d = r.ln().abs(); // 对数距离
                let over = 10.0 + 90.0 * d * d;
                let under = 10.0 + 90.0 * d * d;
                let micro = 70.0 + 280.0 * d * d;
                let tremor = 0.025 + 0.18 * d * d;
                let gain = 1.0 + 0.65 * d * d;
                let mut b = mk_bucket(cm, over, under, micro, tremor, gain);
                b.tracking_rmse_deg = 1.6 + 6.0 * d * d;
                b.tracking_reversal_ms = 145.0 + 180.0 * d * d;
                b
            })
            .collect();

        match fit_sensitivity_curve(&five_buckets, TargetGameProfile::HybridArena) {
            SensFitVerdict::FittedSweetSpot {
                optimal_cm_per_360,
                quad_a,
                ..
            } => {
                assert!(quad_a > 0.0, "对称 U 型分布应拟合出凸抛物线");
                assert!(
                    (33.5..=34.5).contains(&optimal_cm_per_360),
                    "拟合谷底应落在 [33.5, 34.5]，实际为 {:.3}",
                    optimal_cm_per_360
                );
            }
            SensFitVerdict::ProbeOnly { .. } => {
                panic!("5 档有效梯度应成功拟合 FittedSweetSpot");
            }
        }
    }

    #[test]
    fn fit_requires_a_single_observed_valley_and_profile_evidence() {
        let steps = |errors: [f64; 5]| {
            [30.60, 32.87, 35.50, 38.59, 42.26]
                .into_iter()
                .zip(errors)
                .map(|(cm, over)| SensBucketMetrics {
                    cm_per_360: cm,
                    scored_runs: 2,
                    clicking_runs: 2,
                    overshoot_pct: over,
                    undershoot_pct: 10.0,
                    on_target_initial_pct: 90.0 - over,
                    scenarios: vec!["Static".into()],
                    ..Default::default()
                })
                .collect::<Vec<_>>()
        };
        let profile = TargetGameProfile::TacticalFlick;
        for errors in [
            [39.0, 32.0, 27.0, 23.0, 20.0], // 边界
            [25.0; 5],                       // 平坦
            [37.0, 18.0, 35.0, 21.0, 36.0], // 双谷
            [37.0, 18.0, 18.0, 22.0, 36.0], // 并列
        ] {
            let verdict = fit_sensitivity_curve(&steps(errors), profile);
            assert!(matches!(verdict, SensFitVerdict::ProbeOnly { .. }), "{verdict:?}");
        }
        let mut u = steps([42.0, 23.0, 14.0, 23.0, 42.0]);
        u.reverse(); // 不能依赖调用方的档位排序
        let SensFitVerdict::FittedSweetSpot {
            optimal_cm_per_360, band_min_cm, band_max_cm, ..
        } = fit_sensitivity_curve(&u, profile) else {
            panic!("有实测支持的单谷曲线应允许插值");
        };
        assert_eq!((band_min_cm, band_max_cm), (32.87, 38.59));
        assert!(band_min_cm < optimal_cm_per_360 && optimal_cm_per_360 < band_max_cm);
        assert!(matches!(
            fit_sensitivity_curve(&u, TargetGameProfile::PureTracking),
            SensFitVerdict::ProbeOnly { .. }
        ));
        // 一档偶然试用不应毁掉其他四档已经完成的实验，也不应虚增展示的样本量。
        u[0].clicking_runs = 1;
        assert!(matches!(
            fit_sensitivity_curve(&u, profile),
            SensFitVerdict::FittedSweetSpot { fitted_buckets: 4, scored_runs: 8, .. }
        ));
        assert!(matches!(fit_sensitivity_curve(&u[..3], profile), SensFitVerdict::ProbeOnly { .. }));
    }

    #[test]
    fn switching_scenario_or_losing_reversals_cannot_create_a_valley() {
        let mut buckets = [32.0, 35.0, 38.0].map(|cm| {
            let mut b = mk_bucket(cm, 10.0, 10.0, 40.0, 0.02, 1.0);
            b.tracking_rmse_deg = 1.0;
            b.tracking_reversal_ms = 230.0;
            b
        });
        let profile = TargetGameProfile::PureTracking;
        buckets[1].tracking_reversal_ms = 0.0;
        assert!(matches!(fit_sensitivity_curve(&buckets, profile), SensFitVerdict::ProbeOnly { .. }));
        buckets[1].tracking_reversal_ms = 150.0;
        assert!(matches!(fit_sensitivity_curve(&buckets, profile), SensFitVerdict::FittedSweetSpot { .. }));
        buckets[1].scenarios = vec!["Easier Task".into()];
        assert!(matches!(fit_sensitivity_curve(&buckets, profile), SensFitVerdict::ProbeOnly { .. }));
    }

    #[test]
    fn probe_direction_follows_current_base_not_fastest_bucket() {
        let mut pair = [
            mk_bucket(30.60, 35.0, 10.0, 80.0, 0.03, 1.0),
            mk_bucket(35.50, 35.0, 10.0, 80.0, 0.03, 1.0),
        ];
        let probe = |buckets: &[SensBucketMetrics], base| {
            let result = fit_sensitivity_curve_at(buckets, TargetGameProfile::TacticalFlick, Some(base));
            let SensFitVerdict::ProbeOnly { suggested_next_cm, .. } = result else {
                panic!("两档不能拟合");
            };
            suggested_next_cm
        };
        assert_eq!(probe(&pair, 35.5), Some(39.05));
        assert_eq!(probe(&pair, 32.0), None);
        pair[1].overshoot_pct = 5.0;
        pair[1].undershoot_pct = 30.0;
        assert_eq!(probe(&pair, 35.5), Some(31.95));
    }

    /// Hero 卡仅在有实测支持的谷底下展示估计；其他情况不把试探档位伪装成结论。
    #[test]
    fn test_sens_hero_viewmodel_separates_probe_from_fit() {
        let low = SensFitVerdict::ProbeOnly {
            bucket_count: 2,
            suggested_next_cm: Some(30.5),
            reason_zh: "样本只有 2 档".to_string(),
            reason_en: "Only 2 buckets".to_string(),
        };
        let vm_low = build_sens_hero_viewmodel(&low);
        assert!(!vm_low.has_sweet_spot, "低置信态不得标记为已拟合");
        assert!(vm_low.optimal_cm.is_none(), "低置信态不得携带谷底数值");
        assert!(vm_low.recommended_band_cm.is_none());

        let convex = SensFitVerdict::FittedSweetSpot {
            fitted_buckets: 5,
            scored_runs: 10,
            optimal_cm_per_360: 34.2,
            band_min_cm: 32.8,
            band_max_cm: 35.7,
            quad_a: 0.42,
            quad_b: -1.1,
            quad_c: 2.0,
            pivot_fault_detected: false,
            pivot_fault_delta: 0.03,
        };
        let vm_convex = build_sens_hero_viewmodel(&convex);
        assert!(vm_convex.has_sweet_spot);
        assert_eq!(vm_convex.optimal_cm, Some(34.2));
        assert_eq!(vm_convex.recommended_band_cm, Some((32.8, 35.7)));
    }

    #[test]
    fn test_objective_ai_packet_contains_zero_subjective_recommendations() {
        let hw = HardwareContextExport {
            target_game_profile: TargetGameProfile::HybridArena.objective_tag().to_string(),
            sens_scale_name: SensScale::Strinova.display_name().to_string(),
            dpi: 800,
            grip_style: "抓握 (Claw)".to_string(),
            mouse_model: "GPX2".to_string(),
            mousepad: "Artisan Zero Soft".to_string(),
            scenario_scope: "1wall 6targets small".to_string(),
            current_in_game_sens: Some(1.24),
            effective_fov_deg: None,
            current_cm_per_360: 29.51,
            weakest_octant_summary:
                "`E` 扇区（正右/东）命中率 `42.1%`（样本 120 发）为最弱象限".to_string(),
        };
        let buckets = vec![
            mk_bucket(28.0, 32.0, 10.0, 105.0, 0.085, 1.14),
            mk_bucket(34.0, 14.0, 14.0, 78.0, 0.032, 1.01),
            mk_bucket(42.0, 8.0, 30.0, 96.0, 0.022, 0.89),
        ];

        let md = build_objective_ai_sensitivity_packet(&hw, &buckets);

        // 有效 0 与缺失值必须可区分，换算时用到的 FOV 要随基准一并导出。
        let mut pubg = HardwareContextExport {
            sens_scale_name: SensScale::Pubg.display_name().to_string(),
            current_in_game_sens: Some(0.0),
            effective_fov_deg: Some(90.25),
            current_cm_per_360: to_cm_per_360_with_fov(SensScale::Pubg, 0.0, 800.0, 90.25).unwrap(),
            ..hw
        };
        let zero = build_objective_ai_sensitivity_packet(&pubg, &[]);
        assert!(zero.contains("`0.0000`") && zero.contains("90.25°"));
        assert!(!zero.contains("未检测到游戏内数值"));
        pubg.current_in_game_sens = None;
        assert!(build_objective_ai_sensitivity_packet(&pubg, &[]).contains("未检测到游戏内数值"));

        // 确认包含客观物理数据
        assert!(md.contains("28.00"));
        assert!(md.contains("34.00"));
        assert!(md.contains("42.00"));
        assert!(md.contains("Strinova"));

        // 客观上下文补全：当前基准灵敏度、八方向薄弱象限与五条审核问题
        assert!(md.contains("当前基准灵敏度"), "缺少当前基准灵敏度上下文");
        assert!(md.contains("八方向极坐标薄弱象限"), "缺少八方向薄弱象限上下文");
        assert!(md.contains("42.1%"), "应包含八方向最弱象限的具体命中率");
        assert!(md.contains("5. **最终定量处方**"), "应包含第五项定量问题");
        assert!(md.contains("证据不足"));
        assert!(!md.contains("请判定为"));

        // 严格防污染红线断言：禁止出现任何本地拟合值、损失值或主观推荐词
        for forbidden in [
            "FittedSweetSpot",
            "optimal_cm_per_360",
            "推荐灵敏度为",
            "kinematic_loss",
            "overall_score",
            "local_insights",
        ] {
            assert!(
                !md.contains(forbidden),
                "客观 AI 灵敏度数据包不得包含主观/拟合词: {}",
                forbidden
            );
        }

        // 额外验证往返换算函数已被正常链接
        let cm = to_cm_per_360(SensScale::Strinova, 1.2, 800.0).unwrap();
        assert!(cm > 40.0);
    }

    #[test]
    fn test_weakest_octant_summary_requires_volume_and_picks_min_accuracy() {
        // 样本不足（< 30 发）时不输出任何象限结论，避免误导 AI 裁判
        let sparse = CachedSensRun {
            octant_counts: [0, 0, 5, 0, 0, 0, 0, 0],
            octant_hits: [0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..Default::default()
        };
        let sparse_refs: Vec<&CachedSensRun> = vec![&sparse];
        assert!(summarize_weakest_octant(&sparse_refs).is_empty());

        let one_direction = CachedSensRun {
            octant_counts: [100, 0, 0, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        assert!(summarize_weakest_octant(&[&one_direction]).is_empty());

        // 足量样本：E 扇区命中率最低，应被判定为最弱象限
        let run = CachedSensRun {
            octant_counts: [100, 100, 100, 100, 100, 100, 100, 100],
            octant_hits: [35.0, 60.0, 66.0, 71.0, 78.0, 64.0, 59.0, 52.0],
            ..Default::default()
        };
        let refs: Vec<&CachedSensRun> = vec![&run];
        let summary = summarize_weakest_octant(&refs);
        assert!(summary.contains("`E`"), "实际摘要: {}", summary);
        assert!(summary.contains("正右/东"), "实际摘要: {}", summary);
        assert!(summary.contains("35.0%"), "实际摘要: {}", summary);
    }

    fn mk_cached_run(over: f64, under: f64, tremor: f64, gain: f64, tracking: bool) -> CachedSensRun {
        CachedSensRun {
            calibration: None,
            epoch_ms: 1_795_900_000_000,
            scenario_name: "TestScenario".to_string(),
            cm_per_360: Some(66.40),
            is_beam_tracking: tracking,
            accuracy_pct: 90.0,
            official_score: 100.0,
            on_target_initial_pct: (100.0 - over - under).max(0.0),
            overshoot_pct: over,
            undershoot_pct: under,
            micro_corr_ms: 110.0,
            tremor_8_25hz_ratio: tremor,
            ldlj: -14.0,
            click_drift_norm: if over > 25.0 { 0.13 } else { 0.04 },
            tracking_applicable: tracking,
            tracking_gain_mean: (tracking && gain > 0.0).then_some(gain),
            tracking_rmse_deg: 2.1,
            tracking_reversal_ms: 170.0,
            gain_micro_under_3deg: Some(1.0),
            gain_wrist_3_to_18deg: Some(1.0),
            gain_arm_over_18deg: Some(if under > 25.0 { 0.82 } else { 1.0 }),
            fatigue_acc_drift_pp: Some(0.0),
            empirical_r2: 0.996,
            accel_suspected: false,
            mid_run_changed: false,
            ..Default::default()
        }
    }

    #[test]
    fn fast_clicking_keeps_click_evidence_and_legacy_beams_stay_excluded() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("sens-history-").unwrap();
        let mut report = AiCoachSessionReport::default();
        report.session_meta.integrity_check.telemetry_shots_fired = 300;
        report.session_meta.integrity_check.official_shots_fired = 300;
        report.session_meta.duration_sec = 60.0;
        report.shot_events = (0..300)
            .map(|i| crate::types::ShotEventRecord {
                t_ms: f64::from(i) * 200.0,
                primary_flick_ms: 150.0,
                landing_ratio: 1.1,
                ..Default::default()
            })
            .collect();
        fs::write(dir.path().join("clicking.json"), serde_json::to_vec(&report).unwrap()).unwrap();
        let mut entries = Vec::new();
        crate::gui::data::scan_sessions_recursive_one_level(dir.path(), &mut entries);
        let entry = entries.first().unwrap();
        let click_run = extract_sens_run_from_report(entry, &report).unwrap();
        assert!(!click_run.is_beam_tracking);
        assert!(click_run.gain_micro_under_3deg.is_some());
        for ev in &mut report.shot_events {
            ev.primary_flick_ms = 15.0;
        }
        let beam_run = extract_sens_run_from_report(entry, &report).unwrap();
        assert!(beam_run.is_beam_tracking);
        assert!(beam_run.gain_micro_under_3deg.is_none());

        // 合格速度下准星静止有实测零值，低速无观测则不能把占位零当证据。
        report.tracking_analysis.applicable = true;
        report.tracking_analysis.velocity_gain_mean = 0.0;
        for (quartiles, measured) in [(None, false), (Some([0.0, 0.0]), true)] {
            report.tracking_analysis.velocity_gain_p25_p75 = quartiles;
            let mut run = extract_sens_run_from_report(entry, &report).unwrap();
            run.cm_per_360 = Some(35.5);
            let b = &cluster_runs_into_buckets(&[&run])[0];
            assert_eq!(b.has_tracking_gain(), measured);
            assert!(b.tracking_summary().starts_with(if measured { "0.00 /" } else { "— /" }));
            let d = evaluate_current_sensitivity_from_history(
                &[&run; 3], 35.5, TargetGameProfile::PureTracking, "", "",
            );
            assert_eq!(d.tracking_runs, if measured { 3 } else { 0 });
        }
    }

    #[test]
    fn beam_placeholders_do_not_dilute_click_medians() {
        let click = mk_cached_run(15.0, 5.0, 0.03, 0.0, false);
        let mut beam = mk_cached_run(0.0, 0.0, 0.02, 1.05, true);
        beam.on_target_initial_pct = 0.0;
        beam.micro_corr_ms = 0.0;
        beam.tracking_reversal_ms = 0.0;
        let mut reversal = beam.clone();
        reversal.tracking_reversal_ms = 180.0;

        let buckets = cluster_runs_into_buckets(&[&click, &click, &beam, &reversal]);
        let b = &buckets[0];
        assert_eq!((b.scored_runs, b.clicking_runs, b.tracking_runs), (3, 1, 2));
        assert_eq!((b.on_target_initial_pct, b.micro_corr_ms), (80.0, 110.0));
        assert_eq!(b.tracking_reversal_ms, 180.0);
    }

    #[test]
    fn tracking_metrics_have_independent_denominators() {
        let mut slow = mk_cached_run(0.0, 0.0, 0.03, 0.0, true);
        slow.tracking_rmse_deg = 1.8;
        slow.tracking_reversal_ms = 160.0;
        let mut fast = slow.clone();
        fast.tracking_gain_mean = Some(1.05);
        fast.tracking_rmse_deg = 2.2;
        fast.tracking_reversal_ms = 0.0;
        let buckets = cluster_runs_into_buckets(&[&slow, &slow, &fast]);
        let b = &buckets[0];
        assert_eq!((b.tracking_runs, b.tracking_gain_runs), (2, 1));
        assert_eq!(b.tracking_gain_mean, 1.05);
        assert_eq!(b.tracking_reversal_ms, 160.0);
        assert_eq!(b.tracking_rmse_deg, 2.0);
        assert_eq!(b.eligible_runs(TargetGameProfile::PureTracking), 1);
        assert_eq!(cluster_runs_into_buckets(&[&slow])[0].tracking_summary(), "— / 1.80°");
    }

    #[test]
    fn low_dpi_legal_zero_keeps_real_base_outside_ladder_range() {
        let live = SensitivityMeta {
            dpi: 400,
            horizontal_sens: 0.0,
            sens_scale: "pubg".into(),
            cm_per_360: 455.98,
            source: "manual_settings".into(),
            ..Default::default()
        };
        let mut state = SensLabState::default();
        state.apply_live_sensitivity(&live, 90.25, None);
        assert_eq!(state.base_cm_text, "455.98");
        assert!(generate_guided_ladder(state.base_cm, state.scale, 400.0).is_empty());
        let edit = state.on_in_game_sens_text_changed(400).unwrap();
        assert_eq!(edit.horizontal_sens, Some(0.0));
        assert!((edit.base_cm - 455.98).abs() < 0.005);
    }

    #[test]
    fn no_eligible_click_or_tracking_sample_cannot_produce_optimal() {
        let no_gain = mk_cached_run(0.0, 0.0, 0.0, 0.0, true);
        let d = evaluate_current_sensitivity_from_history(
            &[&no_gain; 3], 66.4, TargetGameProfile::HybridArena, "", "",
        );
        assert_eq!(d.level, SilentSensVerdictLevel::InsufficientData);
        assert_eq!((d.click_runs, d.tracking_runs), (0, 0));
        assert!(d.suggested_cm_per_360.is_none());
    }

    #[test]
    fn history_needs_actual_evidence_for_the_selected_profile() {
        let click = mk_cached_run(36.0, 9.0, 0.03, 0.0, false);
        let empty = mk_cached_run(0.0, 0.0, 0.0, 0.0, true);
        for (runs, profile) in [
            ([&click, &empty, &empty], TargetGameProfile::HybridArena),
            ([&click; 3], TargetGameProfile::PureTracking),
        ] {
            let d = evaluate_current_sensitivity_from_history(&runs, 66.4, profile, "", "");
            assert_eq!(d.level, SilentSensVerdictLevel::InsufficientData);
            assert!(d.suggested_cm_per_360.is_none());
        }
    }

    #[test]
    fn history_requires_three_runs_at_current_setting() {
        let old = mk_cached_run(36.0, 9.0, 0.03, 1.0, false);
        let mut current = old.clone();
        current.cm_per_360 = Some(50.8);
        let mut runs = vec![&old; 30];
        for n in 0..=3 {
            let d = evaluate_current_sensitivity_from_history(
                &runs,
                50.8,
                TargetGameProfile::HybridArena,
                "",
                "",
            );
            assert_eq!(d.analyzed_runs, n);
            assert_eq!(d.level == SilentSensVerdictLevel::InsufficientData, n < 3);
            runs.push(&current);
        }
    }

    #[test]
    fn mixed_click_errors_follow_the_larger_median() {
        for (over, under, evidence) in [
            (28.03, 50.76, "median undershoot"),
            (50.76, 28.03, "median overshoot"),
            (35.0, 35.0, "Both overshoot"),
        ] {
            let run = mk_cached_run(over, under, 0.03, 1.0, false);
            let d = evaluate_current_sensitivity_from_history(
                &[&run; 3],
                66.4,
                TargetGameProfile::HybridArena,
                "",
                "",
            );
            assert!(d.evidence_en.iter().any(|line| line.contains(evidence)));
        }
    }

    #[test]
    fn test_silent_sensitivity_diagnosis_detects_high_low_and_optimal() {
        // 1. 过高案例：严重过冲 + 震颤偏高 + 牵拉偏高 -> 判定 TooHigh 并建议增大 cm/360°
        let high_runs = [
            mk_cached_run(36.0, 9.0, 0.085, 1.15, false),
            mk_cached_run(33.0, 11.0, 0.075, 1.13, false),
            mk_cached_run(38.0, 8.0, 0.080, 1.16, true),
        ];
        let high_refs: Vec<&CachedSensRun> = high_runs.iter().collect();
        let d_high = evaluate_current_sensitivity_from_history(
            &high_refs,
            66.4,
            TargetGameProfile::HybridArena,
            "hard",
            "speed",
        );
        assert_eq!(d_high.level, SilentSensVerdictLevel::TooHigh);
        assert!(d_high.suggested_cm_per_360.unwrap() > 66.4);

        // 2. 过低案例：严重欠冲 + 手臂增益短 + 跟枪滞后 -> 判定 TooLow 并建议缩小 cm/360°
        let low_runs = [
            mk_cached_run(8.0, 35.0, 0.025, 0.83, false),
            mk_cached_run(9.0, 33.0, 0.030, 0.85, false),
            mk_cached_run(10.0, 32.0, 0.028, 0.84, true),
        ];
        let low_refs: Vec<&CachedSensRun> = low_runs.iter().collect();
        let d_low = evaluate_current_sensitivity_from_history(
            &low_refs,
            66.4,
            TargetGameProfile::HybridArena,
            "soft",
            "control",
        );
        assert_eq!(d_low.level, SilentSensVerdictLevel::TooLow);
        assert!(d_low.suggested_cm_per_360.unwrap() < 66.4);

        // 3. 合适案例：过冲/欠冲均衡、低震颤、跟枪同步接近 1.0 -> 判定 Optimal
        let ok_runs = [
            mk_cached_run(14.0, 13.0, 0.032, 1.01, false),
            mk_cached_run(15.0, 15.0, 0.035, 0.99, false),
            mk_cached_run(13.0, 14.0, 0.031, 1.02, true),
        ];
        let ok_refs: Vec<&CachedSensRun> = ok_runs.iter().collect();
        let d_ok = evaluate_current_sensitivity_from_history(
            &ok_refs,
            66.4,
            TargetGameProfile::HybridArena,
            "soft",
            "balanced",
        );
        assert_eq!(d_ok.level, SilentSensVerdictLevel::Optimal);
        assert!(d_ok.suggested_cm_per_360.is_none());
    }

    #[test]
    fn test_render_sensor_calibration_plain_language_and_widths() {
        let mut tilted = mk_cached_run(14.0, 14.0, 0.03, 1.0, false);
        tilted.calibration = Some(crate::types::SensitivityMeta {
            sensor_angle_east_median_deg: 3.5,
            sensor_angle_west_median_deg: 3.1,
            sensor_angle_sample_count: 14,
            empirical_cm_per_360: 42.0,
            empirical_pitch_cm_per_360: 38.0,
            ..Default::default()
        });
        let mut wrist_arc = mk_cached_run(14.0, 14.0, 0.03, 1.0, false);
        wrist_arc.calibration = Some(crate::types::SensitivityMeta {
            sensor_angle_east_median_deg: 4.0,
            sensor_angle_west_median_deg: -4.2,
            sensor_angle_sample_count: 12,
            empirical_cm_per_360: 40.0,
            empirical_pitch_cm_per_360: 40.0,
            ..Default::default()
        });
        let empty = mk_cached_run(14.0, 14.0, 0.03, 1.0, false);

        for (lang, width, runs_slice) in [
            (UiLang::Zh, 960.0, vec![&tilted]),
            (UiLang::En, 960.0, vec![&wrist_arc]),
            (UiLang::Zh, 520.0, vec![&empty]),
        ] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let out = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(width, 400.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let viewport = ui.max_rect();
                        render_sensor_calibration(ui, lang, &runs_slice);
                        assert!(
                            ui.min_rect().right() <= viewport.right() + 4.0,
                            "sensor calibration overflowed at width={width}"
                        );
                    });
                },
            );
            assert!(!out.shapes.is_empty());
        }
    }

    #[test]
    fn test_tremor_and_drift_without_overshoot_do_not_trigger_too_high_or_biased_probe() {
        // 1. 过冲/欠冲均衡，但高频震颤 + 按键牵拉偏高 -> 不得误报 TooHigh，保持 Optimal 并提示排查握持
        let mut tense_runs = [
            mk_cached_run(14.0, 14.0, 0.11, 1.00, false),
            mk_cached_run(15.0, 15.0, 0.10, 0.99, false),
            mk_cached_run(13.0, 14.0, 0.12, 1.01, true),
        ];
        for r in &mut tense_runs {
            r.click_drift_norm = 0.16;
        }
        let refs: Vec<&CachedSensRun> = tense_runs.iter().collect();
        let diag = evaluate_current_sensitivity_from_history(
            &refs,
            66.4,
            TargetGameProfile::HybridArena,
            "soft",
            "balanced",
        );
        assert_eq!(diag.level, SilentSensVerdictLevel::Optimal);
        assert!(diag.suggested_cm_per_360.is_none());
        assert!(diag.action_zh.contains("握持"));

        // 2. <3 档且过冲/欠冲均衡时，不误报「偏欠冲/滞后」
        let balanced_bucket = vec![SensBucketMetrics {
            cm_per_360: 40.0,
            total_runs: 3,
            scored_runs: 3,
            overshoot_pct: 14.0,
            undershoot_pct: 14.0,
            on_target_initial_pct: 72.0,
            tremor_8_25hz_ratio: 0.04,
            ..Default::default()
        }];
        let verdict = fit_sensitivity_curve(&balanced_bucket, TargetGameProfile::HybridArena);
        match verdict {
            SensFitVerdict::ProbeOnly {
                suggested_next_cm,
                reason_zh,
                ..
            } => {
                assert!(suggested_next_cm.is_none());
                assert!(!reason_zh.contains("偏欠冲"));
            }
            _ => panic!("expected ProbeOnly"),
        }
    }

    fn click_sens_control(
        frame: &mut impl FnMut(Vec<Event>) -> FullOutput,
        label: &str,
    ) -> FullOutput {
        frame(vec![]);
        let pos = frame(vec![])
            .shapes
            .into_iter()
            .find_map(|c| match c.shape {
                Shape::Text(t) if t.galley.text().contains(label) => {
                    let pos = t.galley.rect.translate(t.pos.to_vec2()).center();
                    assert!(c.clip_rect.contains(pos), "{label} 裁切");
                    Some(pos)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("未找到 {label}"));
        let click = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::default(),
        };
        frame(vec![Event::PointerMoved(pos)]);
        frame(vec![click(true)]);
        frame(vec![click(false)])
    }

    fn round_sessions(dir: &Path) -> Vec<SessionSummaryEntry> {
        let mut report = AiCoachSessionReport::default();
        report.session_meta.duration_sec = 60.0;
        report.session_meta.integrity_check.telemetry_shots_fired = 100;
        report.session_meta.integrity_check.official_shots_fired = 100;
        report.session_meta.sensitivity = Some(SensitivityMeta {
            cm_per_360: 35.0,
            ..Default::default()
        });
        report
            .flick_kinetics
            .initial_landing_classification_pct
            .on_target_initial = 75.0;
        for (i, (scene, stamp, acc)) in [
            ("Test", "2023-01-01T23:55:00Z", 10.0),
            ("Test", "2023-01-01T23:59:59Z", 20.0), // 同秒截断，无法证明在点击之后
            ("Test", "2023-01-01T23:59:59.500Z", 30.0), // 精确起点，本轮热身
            ("Test", "2023-01-02T00:00:00Z", 80.0), // 下一整秒
            ("Test", "2023-01-02T08:00:01+08:00", 100.0),
            ("Test", "", 40.0),
            ("Test", "invalid", 50.0),
            ("Test", "2099-01-01T00:00:00Z", 60.0),
            ("Other", "2023-01-02T00:00:00Z", 70.0),
            ("Old", "2023-01-01T23:55:00Z", 10.0),
        ]
        .into_iter()
        .enumerate()
        {
            report.session_meta.scenario_name = scene.into();
            report.session_meta.timestamp_utc = stamp.into();
            report.overall_summary.accuracy_pct = acc;
            fs::write(
                dir.join(format!("{i}.json")),
                serde_json::to_vec(&report).unwrap(),
            )
            .unwrap();
        }
        let mut sessions = vec![];
        crate::gui::data::scan_sessions_recursive_one_level(dir, &mut sessions);
        sessions
    }

    #[test]
    fn round_uses_recorded_starts_across_midnight_before_warmup_and_scenario_counts() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("sens-round-").unwrap();
        let mut sessions = round_sessions(dir.path());
        let start = parse_timestamp_utc_to_epoch_ms("2023-01-01T23:59:59.500Z").unwrap();
        // 模拟历史报告全在本轮复制过，且缺少时间戳的列表行已回退至新的文件时间。
        for entry in &mut sessions {
            entry.modified_epoch_secs = start / 1000 + 1;
            if parse_timestamp_utc_to_epoch_ms(&entry.timestamp_utc).is_none() {
                entry.epoch_ms = entry.modified_epoch_secs * 1000;
            }
        }
        let mut state = SensLabState::default();
        assert_eq!(state.round_started_ms, None);
        state.refresh_cache(&sessions);
        let (runs, counts) = select_sens_runs(
            &sessions,
            &state.run_cache,
            "Test",
            Some(start..=start + 1500),
        );
        assert_eq!((counts["Test"], counts["Other"], counts["Old"]), (3, 1, 0));
        let buckets = cluster_runs_into_buckets(&runs);
        assert_eq!((runs.len(), buckets.len()), (3, 1));
        assert_eq!(buckets[0].scored_runs, 2);
        assert_eq!(buckets[0].accuracy_median_pct, 90.0);
        assert_eq!(
            select_sens_runs(&sessions, &state.run_cache, "", None)
                .0
                .len(),
            10
        );
    }

    #[test]
    fn round_controls_filter_real_ladder_and_packet_then_restore_history() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("sens-round-ui-").unwrap();
        let sessions = round_sessions(dir.path());
        for zoom in [1.0, 1.35] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let mut state = SensLabState {
                scenario_filter: "Test".into(),
                round_started_ms: parse_timestamp_utc_to_epoch_ms("2023-01-01T23:59:59.500Z"),
                ..Default::default()
            };
            let mut frame = |events| {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        Pos2::ZERO,
                        Vec2::new(720.0, 3000.0) / zoom,
                    )),
                    events,
                    ..Default::default()
                };
                ctx.run(input, |ctx| {
                    let actions = render_sens_lab_page(
                        ctx,
                        UiLang::En,
                        dir.path(),
                        &sessions,
                        None,
                        800,
                        "cm360",
                        103.0,
                        "",
                        "",
                        "",
                        "",
                        "",
                        &mut state,
                    );
                    assert!(actions.synced_profile.is_none());
                })
            };
            let copy = "Copy Packet for Web AI";
            let ladder_done = |out: &FullOutput| {
                out.shapes.iter().any(|c| {
                    matches!(&c.shape, Shape::Text(t) if t.galley.text().contains("Scored 2/2 · Done"))
                })
            };
            let scoped = click_sens_control(&mut frame, copy);
            assert!(ladder_done(&scoped));
            let bounds = |prefix: &str| {
                scoped
                    .shapes
                    .iter()
                    .find_map(|c| match &c.shape {
                        Shape::Text(t) if t.galley.text().starts_with(prefix) => {
                            Some(t.galley.rect.translate(t.pos.to_vec2()))
                        }
                        _ => None,
                    })
                    .unwrap()
            };
            assert!(!bounds("Show All History").intersects(bounds("This round only")));
            let md = scoped.platform_output.copied_text;
            assert!(md.contains("Test · 仅本轮实验 · 有效 3 局"));
            assert!(md.contains("| 35.00 | 2 (3) | 90.0%"));
            assert!(!md.contains("2023-01"));
            click_sens_control(&mut frame, "Show All History");
            let all = click_sens_control(&mut frame, copy)
                .platform_output
                .copied_text;
            assert!(all.contains("| 35.00 | 7 (8) |"));
            assert!(!all.contains("仅本轮实验"));
            click_sens_control(&mut frame, "Start New Round");
            let fresh = click_sens_control(&mut frame, copy);
            assert!(fresh
                .platform_output
                .copied_text
                .contains("Test · 仅本轮实验 · 有效 0 局"));
            assert!(!ladder_done(&fresh));
            click_sens_control(&mut frame, "Show All History");
            assert_eq!(
                click_sens_control(&mut frame, copy)
                    .platform_output
                    .copied_text,
                all
            );
            assert_eq!(state.round_started_ms, None);
            assert_eq!(state.scenario_filter, "Test");
        }
    }

    #[test]
    fn round_button_sits_in_control_bar_and_shows_hover_tooltip() {
        for lang in [UiLang::Zh, UiLang::En] {
            for (round_started_ms, btn_label, expected_tip) in [
                (
                    None,
                    tr(lang, "开始本轮实验", "Start New Round"),
                    tr(
                        lang,
                        "开启新一轮灵敏度对比实验",
                        "Start a fresh sensitivity test round",
                    ),
                ),
                (
                    Some(1_705_869_523_512),
                    tr(lang, "恢复全部历史", "Show All History"),
                    tr(lang, "结束本轮实验筛选", "End this round filter"),
                ),
            ] {
                let ctx = egui::Context::default();
                crate::gui::theme::configure_visuals_and_fonts(&ctx);
                ctx.style_mut(|s| s.interaction.tooltip_delay = 0.0);
                let mut state = SensLabState {
                    round_started_ms,
                    ..Default::default()
                };
                let mut t = 0.0_f64;
                let mut frame = |events| {
                    t += 0.1;
                    let input = RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200.0, 900.0))),
                        time: Some(t),
                        events,
                        ..Default::default()
                    };
                    ctx.run(input, |ctx| {
                        render_sens_lab_page(
                            ctx, lang, Path::new("."), &[], None, 1600, "Quake",
                            100.0, "", "", "", "", "", &mut state,
                        );
                    })
                };
                frame(vec![]);
                let out = frame(vec![]);
                let find_text = |label: &str| {
                    out.shapes
                        .iter()
                        .find_map(|c| match &c.shape {
                            Shape::Text(t) if t.galley.text() == label => {
                                Some(t.galley.rect.translate(t.pos.to_vec2()))
                            }
                            _ => None,
                        })
                        .unwrap_or_else(|| panic!("未找到 {label}"))
                };
                let export_rect = find_text(tr(
                    lang,
                    "导出客观 AI 裁判包 (.md)",
                    "Export Objective AI Packet (.md)",
                ));
                let btn_rect = find_text(btn_label);
                assert!(
                    btn_rect.top() > export_rect.bottom(),
                    "{lang:?} {btn_label} 应位于导出按钮下方：{btn_rect:?} vs {export_rect:?}"
                );
                frame(vec![Event::PointerMoved(btn_rect.center())]);
                let hovered = frame(vec![]);
                let tip_visible = hovered.shapes.iter().any(|c| match &c.shape {
                    Shape::Text(t) => t.galley.text().contains(expected_tip),
                    _ => false,
                });
                assert!(
                    tip_visible,
                    "{lang:?} 悬停 {btn_label} 未显示预期注释：{expected_tip}"
                );
            }
        }
    }

    #[test]
    fn objective_export_buttons_fit_narrow_viewports() {
        for lang in [UiLang::Zh, UiLang::En] {
            for (width, scale) in [(1360.0, 1.0), (640.0, 1.5), (520.0, 1.35), (480.0, 1.5)] {
                let ctx = egui::Context::default();
                crate::gui::theme::configure_visuals_and_fonts(&ctx);
                crate::gui::settings::apply_ui_font_scale_for_test(&ctx, scale);
                let frame = |state: &mut SensLabState| {
                    let input = RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 620.0))),
                        ..Default::default()
                    };
                    ctx.run(input, |ctx| {
                        render_sens_lab_page(
                            ctx, lang, Path::new("."), &[], None, 1600, "Quake",
                            100.0, "", "", "", "", "", state,
                        );
                    })
                };
                for round_started_ms in [None, Some(1_705_869_523_512)] {
                    let mut state = SensLabState { round_started_ms, ..Default::default() };
                    frame(&mut state);
                    let out = frame(&mut state);
                    for label in [
                        tr(lang, "导出客观 AI 裁判包 (.md)", "Export Objective AI Packet (.md)"),
                        tr(lang, "复制客观包给网页 AI", "Copy Packet for Web AI"),
                    ] {
                        let visible = out.shapes.iter().any(|s| match &s.shape {
                            Shape::Text(t) if t.galley.text() == label => s.clip_rect
                                .expand(1.0)
                                .contains_rect(t.galley.mesh_bounds.translate(t.pos.to_vec2())),
                            _ => false,
                        });
                        assert!(visible, "{lang:?} {width}pt {scale}x 按钮 {label} 缺失或被裁切");
                    }
                }
            }
        }
    }

    #[test]
    fn use_live_fills_the_calculator_without_writing_a_manual_override() {
        let live = SensitivityMeta {
            dpi: 1600,
            horizontal_sens: 35.5,
            sens_scale: "cm360".into(),
            cm_per_360: 35.5,
            source: "auto_weaponsettings_ini".into(),
            ..Default::default()
        };
        for zoom in [1.0, 1.35] {
            let ctx = egui::Context::default();
            crate::gui::theme::configure_visuals_and_fonts(&ctx);
            let mut state = SensLabState {
                initialized_from_settings: true,
                ..Default::default()
            };
            let mut frame = |events| {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 850.0) / zoom)),
                    events,
                    ..Default::default()
                };
                ctx.run(input, |ctx| {
                    let actions = render_sens_lab_page(
                        ctx, UiLang::En, Path::new("."), &[], Some(&live), live.dpi, "cm360",
                        90.25, "", "", "", "", "", &mut state,
                    );
                    assert!(actions.synced_profile.is_none());
                })
            };
            click_sens_control(&mut frame, "Use Live");
            assert_eq!(state.base_cm, 35.5);
            assert_eq!(state.effective_fov(), 90.25);
        }
    }

    #[test]
    fn sens_lab_calculator_roundtrips_without_drift_and_keeps_cm_on_dpi_and_fov_changes() {
        let mut st = SensLabState {
            dpi_text: "800".into(),
            scale: SensScale::Valorant,
            in_game_sens_text: "0.35".into(),
            ..Default::default()
        };
        let sync1 = st.on_in_game_sens_text_changed(800).unwrap();
        let expected_cm = to_cm_per_360_with_fov(SensScale::Valorant, 0.35, 800.0, 103.0).unwrap();
        assert!((st.base_cm - expected_cm).abs() < 1e-6);
        assert!((sync1.base_cm - expected_cm).abs() < 1e-6);

        // 连续跨 7 款游戏（含仿射 BF6 与 FOV Splitgate）切换再切回 Valorant，base_cm 零漂移
        for sc in [
            SensScale::CounterStrike,
            SensScale::Overwatch,
            SensScale::Strinova,
            SensScale::Battlefield6,
            SensScale::Splitgate,
            SensScale::TheFinals,
            SensScale::Valorant,
        ] {
            let sync = st.on_scale_changed(sc, 800).unwrap();
            assert!((sync.base_cm - expected_cm).abs() < 1e-6);
        }
        let back_val: f64 = st.in_game_sens_text.parse().unwrap();
        assert!((back_val - 0.35).abs() < 1e-4, "back_val={back_val}");

        // 改 DPI 800 -> 1600：保持 base_cm 不变，游戏内灵敏度精确减半
        st.dpi_text = "1600".into();
        let dpi_sync = st.on_dpi_text_changed().unwrap();
        assert!((dpi_sync.base_cm - expected_cm).abs() < 1e-6);
        let half_val: f64 = st.in_game_sens_text.parse().unwrap();
        assert!((half_val - 0.175).abs() < 1e-4, "half_val={half_val}");

        // 切到 GTA 5（@1600 DPI 最慢约 17.42cm），46.65cm 超出范围：诚实警告且不破坏 base_cm
        let gta_sync = st.on_scale_changed(SensScale::Gta5, 1600).unwrap();
        assert!(gta_sync.horizontal_sens.is_none());
        assert!(st.conversion_warning.is_some());
        assert!((st.base_cm - expected_cm).abs() < 1e-6);
        // 切回 Valorant 立即恢复
        let rec_sync = st.on_scale_changed(SensScale::Valorant, 1600).unwrap();
        assert!(st.conversion_warning.is_none());
        assert!(rec_sync.horizontal_sens.is_some());

        // PUBG 改 FOV (90 -> 103)：保持 base_cm 不变，游戏内灵敏度同步更新
        st.on_scale_changed(SensScale::Pubg, 1600);
        let pubg_90: f64 = st.in_game_sens_text.parse().unwrap();
        st.fov_text = "103".into();
        let fov_sync = st.on_fov_text_changed(1600).unwrap();
        assert!((fov_sync.base_cm - expected_cm).abs() < 1e-6);
        let pubg_103: f64 = st.in_game_sens_text.parse().unwrap();
        assert!(pubg_103 < pubg_90, "增大 FOV 应降低 PUBG 灵敏度滑块以维持同 cm/360°");
    }
}
