use serde::{Deserialize, Serialize};

use crate::collector::sensitivity::{from_cm_per_360_with_fov, SensScale};
use crate::gui::i18n::{tr, UiLang};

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

    pub(super) fn has_evidence(self, clicking: bool, tracking: bool) -> bool {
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
    pub(super) fn has_tracking_gain(&self) -> bool {
        self.tracking_gain_runs > 0
    }

    /// 均衡型至少有一类达到计分局要求，不把同一局的两类证据算作两局。
    pub(super) fn eligible_runs(&self, profile: TargetGameProfile) -> usize {
        match profile {
            TargetGameProfile::TacticalFlick => self.clicking_runs,
            TargetGameProfile::PureTracking => self.tracking_gain_runs,
            TargetGameProfile::HybridArena => self.clicking_runs.max(self.tracking_gain_runs),
        }
    }

    pub(super) fn tracking_summary(&self) -> String {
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
pub(super) fn solve_3x3(mut a: [[f64; 3]; 3], mut b: [f64; 3]) -> Option<[f64; 3]> {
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

pub(super) const CLUSTER_TOL_CM: f64 = 0.35;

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
pub(super) fn next_probe(buckets: &[SensBucketMetrics], profile: TargetGameProfile, base: f64) -> Option<f64> {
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
pub(super) fn fit_sensitivity_curve_at(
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
