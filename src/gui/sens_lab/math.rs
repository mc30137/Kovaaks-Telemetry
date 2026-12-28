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
            Self::HybridArena => clicking && tracking,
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
    /// 实际计入聚合的计分局数（已排除热身，单局为 0）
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
            let cm = base_cm / (1.0 + pct);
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

/// 试探方向只参考当前档，且只能给出与实际基准同向、尚未覆盖的下一档。
pub(super) fn next_probe(buckets: &[SensBucketMetrics], profile: TargetGameProfile, base: f64) -> Option<f64> {
    let b = buckets.iter().min_by(|a, b| {
        (a.cm_per_360 - base).abs().total_cmp(&(b.cm_per_360 - base).abs())
    })?;
    let clicking = b.clicking_runs >= 2 && profile != TargetGameProfile::PureTracking;
    let tracking = b.tracking_gain_runs >= 2 && profile != TargetGameProfile::TacticalFlick;
    if !super::experiment::within(b.cm_per_360,base) || !profile.has_evidence(clicking, tracking) {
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
    (next > 1.0 && next < 250.0 && buckets.iter().all(|x| !super::experiment::within(x.cm_per_360,next)))
        .then_some(next)
}

/// 灵敏度教练页只读视图模型：将渲染层与拟合算法解耦，不向客观导出层提供主观拟合字段。
#[derive(Debug, Clone, Default)]
pub(crate) struct SensHeroViewModel {
    pub(crate) has_sweet_spot: bool,
    /// 拟合谷底物理灵敏度（仅正式估计；低置信态为 `None`）
    pub(crate) optimal_cm: Option<f64>,
    pub(crate) recommended_band_cm: Option<(f64, f64)>,
}
