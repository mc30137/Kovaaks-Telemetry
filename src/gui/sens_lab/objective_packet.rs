//! Layer 2：纯客观 AI 灵敏度裁判数据包导出（`src/gui/sens_lab/objective_packet.rs`）。
//!
//! 严格防污染：仅导出客观物理分组统计表、分角度段增益与硬件档案，
//! 绝不写入本地拟合值（`optimal_cm_per_360`、`FittedSweetSpot`、`kinematic_loss`）
//! 或任何主观推荐结论。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::SensBucketMetrics;
use crate::gui::settings::ai_coach_dir_for_save_dir;

/// 导出给 AI 教练的纯客观硬件档案上下文
#[derive(Debug, Clone, Default)]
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
        "> 各档均按相同规则汇总。请你作为独立生物力学与 FPS 瞄准专家完成审校。\n\n",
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
            "样本不足或最低命中率并列，无法确定单一薄弱方向（共需至少 30 发，且至少两个方向达到样本要求）".to_string()
        } else {
            hw.weakest_octant_summary.trim().to_string()
        }
    ));
    md.push_str(&format!(
        "- **有效物理灵敏度档位数**: {} 档（已剔除热身，单局仅计入总局数）\n\n",
        buckets.len()
    ));

    md.push_str("## 2. 多梯度物理灵敏度 6 维客观测量对照表\n\n");
    if buckets.is_empty() {
        md.push_str("_当前筛选范围内暂无包含有效 `cm/360°` 的 3D 遥测对局。_\n\n");
    } else {
        md.push_str("| 物理 cm/360° | 计分局数 (总) | 命中率中位 | 一步到位% | 过冲% | 欠冲% | 微调 ms | 8-25Hz 震颤 | LDLJ 平滑度 | 点击牵拉 R | 跟枪 Gain / RMSE / 折返ms | 局内疲劳ΔAcc | 官方分中位 |\n");
        md.push_str("|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|\n");
        for b in buckets {
            if b.scored_runs == 0 {
                md.push_str(&format!("| {:.2} | 0 ({}) | — | — | — | — | — | — | — | — | — | — | — |\n",b.cm_per_360,b.total_runs));
                continue;
            }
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
                "| {:.2} | {} ({}) | {:.1}% | {click_cols} | {:.4} | {ldlj_col} | {drift} | {track_col} | {:+.1}pp | {:.2} |\n",
                b.cm_per_360,
                b.scored_runs,
                b.total_runs,
                b.accuracy_median_pct,
                b.tremor_8_25hz_ratio,
                b.fatigue_acc_drift_pp, b.score_median
            ));
        }
        md.push('\n');

        md.push_str("## 3. 分角度段着陆增益（手指/手腕/手臂力学解耦）与线性度审计\n\n");
        md.push_str("分角度增益先取每局中位数，再取各局中位数，各局等权。— 表示无样本。\n\n");
        md.push_str("| 物理 cm/360° | 0.25°<角度<3° 微调增益 | 3–18° 手腕增益 | >18° 手臂增益 | 实测 Yaw R² | 鼠标加速告警 | 覆盖场景 |\n");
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
                "未触发"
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
    md.push_str("5. **最终定量处方**：仅在同场景多档复测支持时，在实测范围内给出 `cm/360°` 建议区间；确认游戏、比例和 DPI 后再换算。否则注明「证据不足」，给出复测步骤，仅列出待补测的客观指标。\n");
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
