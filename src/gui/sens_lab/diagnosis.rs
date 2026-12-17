use super::{median_f64, CachedSensRun, TargetGameProfile};
use crate::gui::settings::{normalize_mousepad_glide, normalize_mousepad_surface};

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
pub(super) fn evaluate_current_sensitivity_from_history(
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
