use super::{CachedSensRun, SensBucketMetrics, confidence::{SensEstimateStatus,SensRecommendation},experiment::within};

// ============================================================================
// 静默历史灵敏度自动评估引擎（仅 Layer 1 应用内展示，绝不写入 AI 导出包）
// ============================================================================

/// 汇总全部有效对局的方向扇区命中率，输出八方向极坐标「最弱象限」的一句话客观摘要。
///
/// 仅统计样本量 >= max(5 发, 总样本 2.5%) 的扇区，避免极小样本噪声误导 AI 裁判；
/// 返回空字符串表示八方向样本不足（调用方应回退为「样本不足」说明）。
pub(super) fn summarize_weakest_octant(runs: &[&CachedSensRun]) -> String {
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
            if !run.octant_hits[i].is_finite() {
                continue;
            }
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
    // Hits are reconstructed from f32 percentages. A tied minimum has no
    // unique direction, even when the sectors have different sample counts.
    if (0..8).any(|i| i != idx && counts[i] >= min_samples
        && (hits[i] / counts[i] as f64 * 100.0 - weakest_acc).abs() <= 100.0 * f64::from(f32::EPSILON))
    {
        return String::new();
    }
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
    Candidate,
    Confirmed,
}

/// 当前档客观证据和同一推荐的状态摘要（仅供桌面端展示）
#[derive(Debug, Clone)]
pub struct SilentSensDiagnosis {
    pub level: SilentSensVerdictLevel,
    pub analyzed_runs: usize,
    pub click_runs: usize,
    pub tracking_runs: usize,
    pub current_cm_per_360: f64,
    pub headline_zh: String,
    pub headline_en: String,
    pub action_zh: String,
    pub action_en: String,
    pub evidence_zh: Vec<String>,
    pub evidence_en: Vec<String>,
}

/// Only describe the current scored bucket. Direction and numbers belong to the single model.
pub(super) fn describe(model:&SensRecommendation,buckets:&[SensBucketMetrics],current_cm:f64)->SilentSensDiagnosis{
    let (level,zh,en)=match model.evidence.status{
        SensEstimateStatus::Explore=>(SilentSensVerdictLevel::InsufficientData,"暂不判断灵敏度","No estimate yet"),
        SensEstimateStatus::Candidate=>(SilentSensVerdictLevel::Candidate,"候选档仅供复测","Candidate for retest only"),
        SensEstimateStatus::Confirmed=>(SilentSensVerdictLevel::Confirmed,"本轮已完成独立确认","Confirmed in this round"),
    };
    let b=buckets.iter().filter(|b|within(b.cm_per_360,current_cm))
        .min_by(|a,b|(a.cm_per_360-current_cm).abs().total_cmp(&(b.cm_per_360-current_cm).abs()));
    let mut evidence_zh=vec![];
    let mut evidence_en=vec![];
    if let Some(b)=b{
        if b.clicking_runs>0{
            let (over,under)=(b.overshoot_pct,b.undershoot_pct);
            evidence_zh.push(format!("过冲中位数 {over:.1}% · 欠冲中位数 {under:.1}%"));
            evidence_en.push(format!("Median overshoot {over:.1}% · median undershoot {under:.1}%"));
            if b.click_drift_norm>=0.11 || b.tremor_8_25hz_ratio>=0.065{
                evidence_zh.push("可结合回放检查握持和点击稳定性。".into());
                evidence_en.push("Review grip and click stability in the replay.".into());
            }
        }
        if b.has_tracking_gain(){
            evidence_zh.push(format!("跟枪增益 / RMSE  {}",b.tracking_summary()));
            evidence_en.push(format!("Tracking gain / RMSE  {}",b.tracking_summary()));
        }
    }
    SilentSensDiagnosis{
        level,analyzed_runs:b.map_or(0,|b|b.scored_runs),click_runs:b.map_or(0,|b|b.clicking_runs),
        tracking_runs:b.map_or(0,|b|b.tracking_gain_runs),current_cm_per_360:current_cm,
        headline_zh:zh.into(),headline_en:en.into(),
        action_zh:model.reason.0.into(),action_en:model.reason.1.into(),evidence_zh,evidence_en,
    }
}
