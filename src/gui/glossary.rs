//! 指标「大白话」词典与 `(?)` 悬浮注释组件（`src/gui/glossary.rs`）。
//!
//! 文案来源：基础定稿词条 + P0 审校版（去除了无法直接测量的握力/下压力/肌肉状态断定）。
//! Simple / Professional 两种模式都必须保留全部 `(?)` 注释。

use eframe::egui::{self, RichText};

use super::theme::palette;

/// v8 / v9 阶段定稿词条（逐字使用，不得改写）。
///
/// 说明：亚运动 / 离散点击节拍 / Fitts' ID / 吞吐量 这 4 项
/// 目前尚无对应遥测字段，定稿文案先保留在词典中，待底层次指标落库后直接挂载；
/// 其余词条均已在对应视图渲染 `(?)`。
pub(crate) mod texts {
    // ---- 4.1 核心系统与工作流 ----
    /// 命中热力图 (Heatmap)
    pub const HEATMAP: &str =
        "颜色越红代表开火时准星越集中在靶心。最直接反映你定位准不准、有没有手抖的习惯。";
    /// 灵敏度教练门禁 (Sens Lab Gating)
    pub const SENS_GATING: &str = "数据有效性门槛。剔除了你发呆、切屏或无意义乱晃的鼠标轨迹，只保留真正交火时的有效发力数据。";
    /// Perf 对齐 (Perf Reconciliation)
    pub const PERF_ALIGNMENT: &str =
        "官方分数校准。核对后台抓取的实时数据与游戏官方结算面板是否一致，确保数据没算错。";
    /// TTK 四段式反应漏斗 (TTK 4-Stage Funnel)
    pub const TTK_FUNNEL: &str = "一次击杀的时间流逝：1. 看到目标(反应) -> 2. 粗略拉枪 -> 3. 减速微调 -> 4. 确认开火。帮你抓出哪一步拖了后腿。";

    // ---- 4.2 发力与甩枪/点射指标 ----
    /// 亚运动 (Submovement)
    #[allow(dead_code, reason = "定稿文案：对应客观指标尚未落库，不能提前挂载")]
    pub const SUBMOVEMENT: &str =
        "拉枪过程中的『发力修正次数』。一次甩枪如果包含了多次停顿和重新发力，说明肌肉记忆不自信。";
    /// 过冲 (Overshoot) / 欠调 (Undershoot)
    pub const OVER_UNDER: &str =
        "甩过头了 (准星飞出目标) / 没甩到位 (准星还没碰到目标就提前刹车了)。";
    /// 首发落点在靶 (Initial Acquisition)
    pub const INITIAL_ACQUISITION: &str =
        "第一手甩枪直接锁定目标的概率。反映你能不能一步到位，而不是靠后续慢慢挪。";
    /// 过冲 / 速度与跟靶误差 (Overshoot / Tracking Error)
    pub const STOP_REBOUND: &str = "点射参考第一下甩过头的比例与幅度；跟靶参考移动速度比和稳态误差。";
    /// 开火前 12ms 偏移 (Pre-Click 12ms Drift)
    pub const INSTANT_FLICK: &str =
        "开火前约 12 毫秒准星还在目标内、开火瞬间偏出目标的幅度与占比。仅反映轨迹偏移，无法直接断定是否攥紧鼠标；可轻按左键或换键盘键开火做对照。";
    /// 离散点击节拍 (Discrete Click Rhythm)
    #[allow(dead_code, reason = "定稿文案：对应客观指标尚未落库，不能提前挂载")]
    pub const CLICK_RHYTHM: &str = "点射时的节奏稳定性。看你是稳定规律开火，还是慌乱中一顿狂点。";
    /// 菲茨指数 (Fitts' ID)
    #[allow(dead_code, reason = "定稿文案：对应客观指标尚未落库，不能提前挂载")]
    pub const FITTS_ID: &str = "综合拉枪难度。目标越小、距离越远，难度系数越大。";
    /// 吞吐量 (Throughput)
    #[allow(dead_code, reason = "定稿文案：对应客观指标尚未落库，不能提前挂载")]
    pub const THROUGHPUT: &str = "手部信息处理效率。在不同难度下，你拉枪又快又准的综合得分。";
    /// 反应时间 (Reaction Time)
    pub const REACTION_TIME: &str =
        "从目标出现到你鼠标开始产生位移的纯粹神经反射时间（不是到开火的时间）。";

    // ---- 4.3 连续跟枪与转火指标 ----
    /// 加加速度/急动度 (Jerk)
    pub const JERK: &str = "轨迹平滑程度。加减速越突然、修正越频繁，数值越差；高频率变向场景也会自然偏高。";
    /// 轨迹急动与速度波动 (Jerk & Speed Variation)
    pub const VISCOUS_JERK: &str =
        "反映移动速度的起伏与轨迹平滑度。快速变向或连续修正也会推高该值，不代表一定用力往下压鼠标。";
    /// 后半程表现变化 (Late-Run Change)
    pub const LATE_TENSION: &str = "对比一局中前后有效时段的命中率与平滑度变化，可能受节奏、目标刷新或状态波动影响。";
    /// 8-25Hz 高频准星波动 (Crosshair Fluctuation)
    pub const TREMOR: &str = "准星轨迹中 8 到 25 赫兹的小幅快速波动占比。快速变向、频繁修正或握持用力都可能推高该值，单凭数值无法判定具体原因。";
    /// 变向追踪滞后 (Direction-Change Tracking Lag)
    pub const DIRECTION_LAG: &str =
        "神经枪延迟。目标突然反转方向时，你的准星重新跟上所需的反应时间。";
    /// 转火路径效率 (Path Efficiency)
    pub const PATH_EFFICIENCY: &str =
        "拉枪直不直。两个目标切换时，轨迹是不是两点一线，有没有绕大弯。";
    /// 八向极坐标 (Polar 8-way)
    pub const POLAR_8WAY: &str =
        "八个方向的发力习惯图。雷达图凹进去的方向，就是你拉枪最吃力、最容易失误的角度。";
    /// 在靶保持率 / 速度增益 (Time on Target / Velocity Gain)
    pub const TIME_ON_TARGET_AND_GAIN: &str = "在靶保持率：跟枪过程中准星停留在目标判定框内的时间占比，越高说明锁靶越稳。速度增益 (Gain)：你的准星移速与目标移速的比值，1.0 代表完美同步，<1.0 说明跟枪偏慢滞后，>1.0 说明移速过快超前。";
    /// 最长不脱靶时间 (Max On-Target Streak)
    pub const MAX_ON_TARGET_STREAK: &str = "单次连续把准星牢牢贴在目标上不脱靶的最长持续时间。数值越长，说明你长距离跟枪的持久稳定性与抗变向脱靶能力越强。";
    /// 综合生物力学损失曲线 L(S)
    pub const SENS_LOSS_CURVE: &str = "综合损失 L(S) 由定位过冲/欠冲、微调耗时、8–25Hz 高频运动能量、跟枪速度增益、角度误差及折返延迟加权合成，越低表示该组指标的综合代价越小。仅在实测支持单一谷底时显示拟合曲线；绿色区域是损失最低档两侧的相邻实测范围，供复测，不是置信区间。";
    /// 过冲 / 欠冲拐点与 8–25Hz 高频运动能量曲线
    pub const SENS_CROSSOVER_TREMOR_CURVE: &str = "横轴为物理灵敏度（cm/360°）。红线、蓝线分别为过冲和欠冲占比，缺少定位数据时不画该档的过冲、欠冲点。琥珀线为 8–25Hz 高频运动能量占比 × 200，单凭这一项无法判定原因。";
}

/// 将 Rating 页张力信号 `key` 映射到 v9 定稿文案。
pub(crate) fn tension_signal_help(key: &str) -> Option<&'static str> {
    match key {
        "tremor" => Some(texts::TREMOR),
        "twitch" => Some(texts::INSTANT_FLICK),
        "brake" => Some(texts::STOP_REBOUND),
        "stiction" => Some(texts::VISCOUS_JERK),
        "creep" => Some(texts::LATE_TENSION),
        _ => None,
    }
}

/// 在指标标题右侧渲染一个低调的 `(?)`，悬停展示定稿白话解释。
///
/// 注释采用 320px 最大宽度的悬浮卡片，避免长句被拉成一行。
pub(crate) fn help_marker(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new("(?)").size(10.0).color(palette::TEXT_MUTED))
        .on_hover_ui(|ui| {
            ui.set_max_width(320.0);
            ui.label(RichText::new(text).size(12.0).color(palette::TEXT_PRIMARY));
        });
}

/// 在标题旁渲染醒目的圆角 `?` 徽标，悬停时展示最大宽度 380px 的计算说明卡片。
pub(crate) fn help_badge_tooltip(ui: &mut egui::Ui, text: &str) {
    let resp = egui::Frame::none()
        .fill(palette::BG_CARD_ALT)
        .stroke(egui::Stroke::new(1.0_f32, palette::BORDER))
        .rounding(egui::Rounding::same(9.0))
        .inner_margin(egui::Margin::symmetric(6.0, 1.0))
        .show(ui, |ui| {
            ui.label(
                RichText::new("?")
                    .size(11.0)
                    .strong()
                    .color(palette::TEXT_SECONDARY),
            );
        })
        .response;
    resp.on_hover_ui(|ui| {
        ui.set_max_width(380.0);
        ui.label(RichText::new(text).size(12.0).color(palette::TEXT_PRIMARY));
    });
}

#[cfg(test)]
mod tests {
    use super::texts;

    #[test]
    fn glossary_texts_are_non_empty_and_chinese() {
        let all = [
            texts::HEATMAP,
            texts::SENS_GATING,
            texts::PERF_ALIGNMENT,
            texts::TTK_FUNNEL,
            texts::SUBMOVEMENT,
            texts::OVER_UNDER,
            texts::INITIAL_ACQUISITION,
            texts::STOP_REBOUND,
            texts::INSTANT_FLICK,
            texts::CLICK_RHYTHM,
            texts::FITTS_ID,
            texts::THROUGHPUT,
            texts::REACTION_TIME,
            texts::JERK,
            texts::VISCOUS_JERK,
            texts::LATE_TENSION,
            texts::TREMOR,
            texts::DIRECTION_LAG,
            texts::PATH_EFFICIENCY,
            texts::POLAR_8WAY,
            texts::TIME_ON_TARGET_AND_GAIN,
            texts::MAX_ON_TARGET_STREAK,
            texts::SENS_LOSS_CURVE,
            texts::SENS_CROSSOVER_TREMOR_CURVE,
        ];
        for t in all {
            assert!(!t.trim().is_empty());
            assert!(t.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)));
        }
    }
}
