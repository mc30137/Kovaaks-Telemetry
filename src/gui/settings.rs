//! 软件全局配置、对局数据保存目录管理与本地 AI Coach Agent 工作区脚手架（`src/gui/settings.rs`）。
//!
//! 职责：
//! 1. 读写运行根目录下的 `telemetry_settings.json`，持久化保存对局数据根目录、语言偏好及可选的 KovaaK's 游戏目录。
//! 2. 用户选定数据保存目录后，自动在该目录下生成 `sessions/` 与 **`AI Coach/`** 工作区，完整部署
//!    `AGENTS.md`、`CLAUDE.md`、`DATA_SCHEMA.md`、`ac_brief.py`、`route3_evidence.py`、`route3_replay.py`、`route3_sensitivity.py`、`kinematics.py`、`perf_parser.py`、
//!    `sce_parser.py`、`sources.py`、`recorder.py`、`make-brief.bat`、`recorder_ctl.bat` 与记忆/状态模板。
//! 3. 兼容用户将既有的 `AI Coach` 目录（如 `memory/`、`state/`、`.state.json`、`data/`）原封不动迁入新路径：
//!    脚手架仅刷新工具脚本与规范文档，绝不覆盖历史记忆与已分析状态。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::collector::perf_watcher::format_epoch_ms_iso8601;
use crate::collector::sensitivity::{
    compute_cm_per_360_with_fov, normalize_sens_scale, scale_display_name, DetectedKovaaksSens,
    SensScale,
};
use crate::types::SensitivityMeta;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 持久化配置文件名（保存在 `data_root` 下）
pub const SETTINGS_FILE_NAME: &str = "telemetry_settings.json";

/// 自动在保存根目录下生成的 AI Coach 文件夹名称
pub const AI_COACH_DIR_NAME: &str = "AI Coach";

/// 内嵌开源模板资源（位于 `assets/ai_coach_template/`）
const TPL_AGENTS_MD: &str = include_str!("../../assets/ai_coach_template/AGENTS.md");
const TPL_CLAUDE_MD: &str = include_str!("../../assets/ai_coach_template/CLAUDE.md");
const TPL_RESEARCH_PROTOCOL_MD: &str = include_str!("../../assets/ai_coach_template/RESEARCH_PROTOCOL.md");
const TPL_DATA_SCHEMA_MD: &str = include_str!("../../assets/ai_coach_template/DATA_SCHEMA.md");
const TPL_TRAINING_GOALS_PY: &str = include_str!("../../assets/ai_coach_template/training_goals.py");
const TPL_AC_BRIEF_PY: &str = include_str!("../../assets/ai_coach_template/ac_brief.py");
const TPL_ROUTE3_EVIDENCE_PY: &str = include_str!("../../assets/ai_coach_template/route3_evidence.py");
const TPL_ROUTE3_REPLAY_PY: &str = include_str!("../../assets/ai_coach_template/route3_replay.py");
const TPL_ROUTE3_SENSITIVITY_PY: &str = include_str!("../../assets/ai_coach_template/route3_sensitivity.py");
const TPL_KINEMATICS_PY: &str = include_str!("../../assets/ai_coach_template/kinematics.py");
const TPL_PERF_PARSER_PY: &str = include_str!("../../assets/ai_coach_template/perf_parser.py");
const TPL_SCE_PARSER_PY: &str = include_str!("../../assets/ai_coach_template/sce_parser.py");
const TPL_SOURCES_PY: &str = include_str!("../../assets/ai_coach_template/sources.py");
const TPL_RECORDER_PY: &str = include_str!("../../assets/ai_coach_template/recorder.py");
const TPL_MAKE_BRIEF_BAT: &str = include_str!("../../assets/ai_coach_template/make-brief.bat");
const TPL_RECORDER_CTL_BAT: &str = include_str!("../../assets/ai_coach_template/recorder_ctl.bat");

/// 界面信息密度模式。
///
/// - `Simple`：默认模式，仅保留核心入口与核心数据，高阶图表入口隐藏。
/// - `Professional`：展开全部图表、统计视图与本地自动化工作流。
///
/// `#[serde(default)]` + `Default = Simple` 保证旧配置文件可无缝升级。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppUiMode {
    #[default]
    Simple,
    Professional,
}

impl AppUiMode {
    pub fn is_simple(self) -> bool {
        matches!(self, Self::Simple)
    }
}

/// 界面配色预设。
///
/// 仅影响**视觉层**（强调色 / 图表辅助色 / 图表冷暖渐变口径），
/// 严禁写入对局导出 JSON 或任何客观数据包（双层客观隔离红线）。
///
/// `#[serde(default)]` + `Default = AppleBlue` 保证旧配置文件可无缝升级。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccentPreset {
    /// 经典钴蓝 + 靛紫（默认）：冷静克制的专业仪表盘质感
    #[default]
    AppleBlue,
    /// 冰青 + 活力绿：清爽高活力的训练视觉
    FitnessIce,
    /// 混合高辨识度：克制钴蓝控件 + 高对比冷暖热力图（全主题现已统一高辨识度热力配色）
    HybridPro,
    /// 石墨活力橙：深石墨卡片 + 活力橙主强调色与天蓝辅色
    EmberOrange,
    /// 用户自定义：通过取色器自选主强调色与图表辅助色
    Custom,
}

impl AccentPreset {
    /// 全部预设（按设置页展示顺序）。
    pub const ALL: [AccentPreset; 5] = [
        AccentPreset::AppleBlue,
        AccentPreset::FitnessIce,
        AccentPreset::HybridPro,
        AccentPreset::EmberOrange,
        AccentPreset::Custom,
    ];

    /// 预设的稳定 key（用于持久化与日志）。
    pub fn key(self) -> &'static str {
        match self {
            AccentPreset::AppleBlue => "apple_blue",
            AccentPreset::FitnessIce => "fitness_ice",
            AccentPreset::HybridPro => "hybrid_pro",
            AccentPreset::EmberOrange => "ember_orange",
            AccentPreset::Custom => "custom",
        }
    }

    /// 预设的中英文名称。
    pub fn label_i18n(self, zh: bool) -> &'static str {
        match self {
            AccentPreset::AppleBlue => {
                if zh {
                    "经典钴蓝"
                } else {
                    "Cobalt Blue"
                }
            }
            AccentPreset::FitnessIce => {
                if zh {
                    "冰青活力绿"
                } else {
                    "Glacier Mint"
                }
            }
            AccentPreset::HybridPro => {
                if zh {
                    "混合高辨识度"
                } else {
                    "Hybrid Pro"
                }
            }
            AccentPreset::EmberOrange => {
                if zh {
                    "原型活力橙"
                } else {
                    "Ember Orange"
                }
            }
            AccentPreset::Custom => {
                if zh {
                    "自定义配色"
                } else {
                    "Custom"
                }
            }
        }
    }

    /// 预设的一句话说明。
    pub fn hint_i18n(self, zh: bool) -> &'static str {
        match self {
            AccentPreset::AppleBlue => {
                if zh {
                    "钴蓝 + 靛紫，冷静克制的专业仪表盘质感"
                } else {
                    "Cobalt Blue + Indigo for a calm, refined dashboard look"
                }
            }
            AccentPreset::FitnessIce => {
                if zh {
                    "冰青 + 薄荷绿，清爽高活力的训练视觉"
                } else {
                    "Ice Cyan + Mint Green for crisp, energetic training visuals"
                }
            }
            AccentPreset::HybridPro => {
                if zh {
                    "克制钴蓝控件 + 高对比冷暖热力图（全主题现已统一高辨识度热力配色）"
                } else {
                    "Restrained cobalt controls with vivid thermal heatmap (unified across all themes)"
                }
            }
            AccentPreset::EmberOrange => {
                if zh {
                    "石墨深灰卡片 + 活力橙强调色（对齐原型视觉）"
                } else {
                    "Graphite dark surfaces with crisp ember orange accent"
                }
            }
            AccentPreset::Custom => {
                if zh {
                    "用下方取色器自选主强调色与图表辅助色"
                } else {
                    "Pick your own accent and chart secondary colors below"
                }
            }
        }
    }

    /// 预设内置的主强调色 `[R, G, B]`。
    pub fn accent_rgb(self) -> [u8; 3] {
        match self {
            // Cobalt Blue (WCAG white text 5.17:1)
            AccentPreset::AppleBlue | AccentPreset::HybridPro => [37, 99, 235],
            // Ice Cyan
            AccentPreset::FitnessIce => [100, 210, 255],
            // Ember Orange
            AccentPreset::EmberOrange => [255, 122, 26],
            AccentPreset::Custom => [10, 132, 255],
        }
    }

    /// 预设内置的图表辅助色 `[R, G, B]`。
    pub fn secondary_rgb(self) -> [u8; 3] {
        match self {
            // Indigo
            AccentPreset::AppleBlue => [94, 92, 230],
            // Mint Green
            AccentPreset::FitnessIce => [48, 209, 88],
            AccentPreset::HybridPro => [94, 92, 230],
            // Sky Blue
            AccentPreset::EmberOrange => [88, 184, 255],
            AccentPreset::Custom => [94, 92, 230],
        }
    }

    /// 是否让 3D 热力球 / 雷达图保留高对比冷暖渐变（全主题现已统一开启）。
    pub fn hybrid_charts(self) -> bool {
        true
    }
}

/// 把配置里的配色预设 + 自定义色安装到 `theme` 的无锁动态主题色里。
///
/// 纯视觉层操作：不触碰任何导出数据结构。
pub fn apply_accent_preset(settings: &AppSettings) {
    let preset = settings.accent_preset;
    let (accent, secondary) = if preset == AccentPreset::Custom {
        (
            settings
                .custom_accent_rgb
                .unwrap_or_else(|| AccentPreset::AppleBlue.accent_rgb()),
            settings
                .custom_secondary_rgb
                .unwrap_or_else(|| AccentPreset::AppleBlue.secondary_rgb()),
        )
    } else {
        (preset.accent_rgb(), preset.secondary_rgb())
    };
    crate::gui::theme::palette::install(accent, secondary);
}

/// 界面字体缩放允许的最小倍率（85%）
pub const MIN_UI_FONT_SCALE: f32 = 0.85;
/// 界面字体缩放允许的最大倍率（150%）
pub const MAX_UI_FONT_SCALE: f32 = 1.50;
/// 界面字体缩放默认倍率（100%）
pub const DEFAULT_UI_FONT_SCALE: f32 = 1.0;
/// 界面字体缩放步进（5%）
pub const UI_FONT_SCALE_STEP: f32 = 0.05;
/// 快捷字体缩放预设：`(倍率, 中文标签, 英文标签)`
pub const UI_FONT_SCALE_PRESETS: &[(f32, &str, &str)] = &[
    (0.90, "紧凑 90%", "Compact 90%"),
    (1.00, "标准 100%", "Standard 100%"),
    (1.15, "较大 115%", "Large 115%"),
    (1.25, "大号 125%", "XL 125%"),
    (1.40, "特大 140%", "XXL 140%"),
];

/// 将任意输入字体缩放倍率规范化到 `[MIN_UI_FONT_SCALE, MAX_UI_FONT_SCALE]`（保留两位小数）；
/// 0.0 / 负数 / 非有限值统一回退 `DEFAULT_UI_FONT_SCALE` (`1.0`)。
pub fn normalize_ui_font_scale(raw: f32) -> f32 {
    if !raw.is_finite() || raw <= 0.0 {
        return DEFAULT_UI_FONT_SCALE;
    }
    let clamped = raw.clamp(MIN_UI_FONT_SCALE, MAX_UI_FONT_SCALE);
    (clamped * 100.0).round() / 100.0
}

/// 读取用户配置中实际生效的字体与界面缩放倍率（缺省/旧配置自动回退 `1.0`）
pub fn effective_ui_font_scale(settings: &AppSettings) -> f32 {
    normalize_ui_font_scale(settings.ui_font_scale)
}

fn default_enable_animations() -> bool {
    true
}

fn default_true() -> bool {
    true
}

/// F1 广播计分卡底部赛段条宽度模式（仅作用于左上角 F1 卡片，图表下方 S1/S2/S3 始终保持等宽）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum F1SectorBarMode {
    #[default]
    #[serde(alias = "Expand")]
    Expand,
    #[serde(alias = "FixedEqual")]
    FixedEqual,
}

/// F1 广播计分卡与全局同步揭晓动效触发条件。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum F1RevealTrigger {
    #[serde(alias = "Off")]
    Off,
    #[default]
    #[serde(alias = "FirstTime")]
    FirstTime,
    #[serde(alias = "PbOnly")]
    PbOnly,
    #[serde(alias = "Always")]
    Always,
}

pub const MIN_F1_ROLL_SECS: f32 = 0.10;
pub const MAX_F1_ROLL_SECS: f32 = 1.50;
pub const DEFAULT_F1_ROLL_SECS: f32 = 0.20;
pub const MIN_F1_HOLD_SECS: f32 = 0.25;
pub const MAX_F1_HOLD_SECS: f32 = 1.50;
pub const DEFAULT_F1_HOLD_SECS: f32 = 0.55;

fn default_f1_roll_secs() -> f32 {
    DEFAULT_F1_ROLL_SECS
}

fn default_f1_hold_secs() -> f32 {
    DEFAULT_F1_HOLD_SECS
}

/// 将任意输入的 F1 滚表时长规范化到 `[MIN_F1_ROLL_SECS, MAX_F1_ROLL_SECS]`。
pub fn normalize_f1_roll_secs(raw: f32) -> f32 {
    if !raw.is_finite() || raw <= 0.0 {
        return DEFAULT_F1_ROLL_SECS;
    }
    raw.clamp(MIN_F1_ROLL_SECS, MAX_F1_ROLL_SECS)
}

/// 将任意输入的 F1 节点定格时长规范化到 `[MIN_F1_HOLD_SECS, MAX_F1_HOLD_SECS]`。
pub fn normalize_f1_hold_secs(raw: f32) -> f32 {
    if !raw.is_finite() || raw <= 0.0 {
        return DEFAULT_F1_HOLD_SECS;
    }
    raw.clamp(MIN_F1_HOLD_SECS, MAX_F1_HOLD_SECS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScoreCurveMode {
    #[default]
    Record,
    Performance,
}
/// New settings are independent of the compatibility flags used by older versions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MetricPreferences {
    pub hide_score: bool,
    pub spm: bool,
    pub fire_rate: bool,
    pub view_speed: bool,
    pub prior_accuracy: bool,
    pub full_aux_range: bool,
}


/// 软件全局配置结构
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AppSettings {
    /// 用户选择的对局数据保存根目录（为空时回退 `<data_root>/output`）
    #[serde(default)]
    pub data_save_dir: String,
    /// 界面语言偏好（`"zh"` 或 `"en"`，空值默认中文）
    #[serde(default)]
    pub ui_lang: String,
    /// 界面信息密度模式（默认简洁，专业模式展开高阶图表）
    ///
    /// 铁律：新增字段必须带 `#[serde(default)]`，保证旧配置文件反序列化不失败。
    #[serde(default)]
    pub ui_mode: AppUiMode,
    /// 可选手动覆盖 KovaaK's (`FPSAimTrainer`) 游戏目录（为空时自动遍历 Steam 库探测）
    #[serde(default)]
    pub kovaaks_game_dir: String,
    /// 是否启用 Windows 登录开机自启（默认 `false`，仅为可选项；推荐独立托盘监听，避免 Steam 持续追踪遥测进程）
    #[serde(default)]
    pub auto_start_with_windows: bool,
    /// 鼠标 DPI（`0` 表示尚未设置，界面展示与换算时按 800 DPI 作为参考输入）
    #[serde(default)]
    pub mouse_dpi: u32,
    /// 手动填写的水平灵敏度（`0.0` 且未显式开启 `manual_sens_is_zero` 时默认采用自动读取的 KovaaK's 配置）
    #[serde(default)]
    pub horizontal_sens: f32,
    /// 用户是否显式手动设定了合法的 `0.0` 灵敏度（仅对允许零灵敏度的仿射/指数比例如 GTA 5 / BFV / BF6 / PUBG 生效）
    #[serde(default)]
    pub manual_sens_is_zero: bool,
    /// 灵敏度比例模板（`"valorant"` / `"cs2"` / `"ow2"` / `"r6"` / `"cm360"` 等）
    #[serde(default)]
    pub sens_scale: String,
    /// FOV 联动游戏（PUBG / Splitgate / Paladins）使用的水平 FOV（°）；`0.0` 表示按游戏默认 FOV
    #[serde(default)]
    pub fov_deg: f32,
    /// 玩家惯用鼠标握法 key（8 种预设之一，空默认 `"relaxed_claw"`）
    #[serde(default)]
    pub grip_style: String,
    /// 可选鼠标型号（如 `"GPX2"`、`"OP1 8k"`）
    #[serde(default)]
    pub mouse_model: String,
    /// 可选鼠标重量（克，`0` 表示尚未填写；有效范围如 `25..=200`）
    #[serde(default)]
    pub mouse_weight_g: u16,
    /// 鼠标垫基底类型（`""` 未选 / `"soft"` 软垫 / `"hard"` 硬垫）
    #[serde(default)]
    pub mousepad_surface: String,
    /// 鼠标垫滑度/阻尼（`"control"` 控制 / `"balanced"` 均衡 / `"speed"` 速度，兼容旧版自由文本）
    #[serde(default)]
    pub mousepad_type: String,
    /// 概览页训练日历的「每日目标局数」（`0` 表示尚未设置，消费端按 20 局兜底；有效区间 1..=200）
    #[serde(default)]
    pub daily_goal_runs: u32,
    /// 最近一次通过软件内一键更新成功安装的 GitHub Release 标签（如 `"v0.1.4"`）
    #[serde(default)]
    pub installed_release_tag: String,
    /// 对应 `installed_release_tag` 安装时主程序 exe 的精确字节数，用于校验本地是否已被手动覆盖
    #[serde(default)]
    pub installed_exe_size: u64,
    /// 已验证安装的 Release 主程序 SHA-256 摘要，用于在启动及检查更新时核实当前运行文件身份
    #[serde(default)]
    pub installed_exe_sha256: String,
    /// 回放面板：是否隐藏「准心 → 下一个击杀目标」引导线（`false` = 默认显示，`true` = 用户主动关闭）
    #[serde(default)]
    pub replay_hide_next_kill_line: bool,
    /// 回放面板：是否隐藏 3D 房间瓷砖网格（`false` = 默认显示 3D 场景房间，720° 贴合 KovaaK's，3D 空间感更强）
    #[serde(default)]
    pub replay_hide_room_grid: bool,
    /// 回放面板：准心轨迹渐变模式（`""` 或 `"speed"` = Aimlabs 速度连续渐变，`"time"` = 时间彩虹渐变）
    #[serde(default)]
    pub replay_trail_color_mode: String,
    /// 回放面板：3D 背景颜色来源（`""` 或 `"kovaaks"` = 默认同步用户 KovaaK's 颜色，`"custom"` = 用户自定义颜色）
    #[serde(default)]
    pub replay_bg_color_mode: String,
    /// 回放面板：用户自定义 3D 墙体颜色 `[R, G, B]`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_custom_wall_rgb: Option<[u8; 3]>,
    /// 回放面板：用户自定义 3D 地面颜色 `[R, G, B]`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_custom_floor_rgb: Option<[u8; 3]>,
    /// 回放面板：用户自定义 3D 天空/深景底色 `[R, G, B]`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_custom_sky_rgb: Option<[u8; 3]>,
    /// 回放面板：用户自定义 3D 目标靶体颜色 `[R, G, B]`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_custom_target_rgb: Option<[u8; 3]>,
    /// 界面配色预设（纯视觉层；`#[serde(default)]` 保证旧配置无缝升级）
    #[serde(default)]
    pub accent_preset: AccentPreset,
    /// 「自定义配色」模式下的主强调色 `[R, G, B]`（仅在 `accent_preset == Custom` 时生效）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_accent_rgb: Option<[u8; 3]>,
    /// 「自定义配色」模式下的图表辅助色 `[R, G, B]`（仅在 `accent_preset == Custom` 时生效）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_secondary_rgb: Option<[u8; 3]>,
    /// 是否已完成或跳过初次上手引导（`#[serde(default)]` 兼容旧配置）
    #[serde(default)]
    pub onboarding_completed: bool,
    /// 界面字体与整体缩放倍率（`0.0` 表示未设置，按 `1.00` 标准缩放兜底；有效区间 `0.85..=1.50`）
    #[serde(default)]
    pub ui_font_scale: f32,
    /// 界面微动效与实时破纪录庆祝，静态成绩始终保留。
    #[serde(default = "default_enable_animations")]
    pub enable_animations: bool,
    /// F1 广播计分卡底部赛段条模式（仅影响本地 GUI 渲染，严禁写入导出数据）
    #[serde(default)]
    pub f1_sector_bar_mode: F1SectorBarMode,
    /// F1 广播计分卡与全局同步揭晓动效触发条件（默认仅首次）
    #[serde(default)]
    pub f1_reveal_trigger: F1RevealTrigger,
    /// F1 计分卡单段滚表时长（秒）
    #[serde(default = "default_f1_roll_secs")]
    pub f1_roll_secs: f32,
    /// F1 计分卡节点定格时长（秒）
    #[serde(default = "default_f1_hold_secs")]
    pub f1_hold_secs: f32,
    /// 是否在历史记录与趋势图中混排 KovaaK's 官方 `.perf` / `Stats.csv` 记录（默认开启）
    #[serde(default = "default_true")]
    pub include_official_history: bool,
    /// 左侧一级导航栏是否处于折叠态（`56px` 仅图标 / `188px` 展开）
    #[serde(default)]
    pub nav_collapsed: bool,
    /// 宽屏历史页对局列表的折叠偏好。窄窗浮层独立控制。
    #[serde(default)]
    pub history_right_drawer_collapsed: bool,
    /// 「AI 教练」导航角标已读水位（epoch ms；`0` 表示尚未进入过，点进页面时自动清零，仅 `epoch_ms` 大于该值的新对局重新计数）
    #[serde(default)]
    pub ai_coach_badge_seen_ms: u64,
    /// 局内得分与命中率走势图是否收起（`#[serde(default)]` 兼容旧配置）
    #[serde(default)]
    pub score_curve_collapsed: bool,
    #[serde(default)]
    pub score_curve_mode: ScoreCurveMode,
    /// 局内得分与命中率走势图是否隐藏得分曲线
    #[serde(default)]
    pub score_curve_hide_score: bool,
    /// 局内得分与命中率走势图是否隐藏命中率曲线
    #[serde(default)]
    pub score_curve_hide_acc: bool,
    /// Independent opt-in; older settings preserve the previous single-curve view.
    #[serde(default)]
    pub score_curve_show_cumulative_acc: bool,
    #[serde(default)]
    pub history_metrics: MetricPreferences,
    /// 局内得分与命中率走势图是否隐藏最佳赛段高亮
    #[serde(default)]
    pub score_curve_hide_best: bool,
    /// 个人最佳赛段默认窗口秒数（`0` 表示默认 `3`；有效值为 `2 / 3 / 5 / 10`）
    #[serde(default)]
    pub sector_best_window_sec: u8,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            data_save_dir: String::new(),
            ui_lang: String::new(),
            ui_mode: AppUiMode::default(),
            kovaaks_game_dir: String::new(),
            auto_start_with_windows: false,
            mouse_dpi: 0,
            horizontal_sens: 0.0,
            manual_sens_is_zero: false,
            sens_scale: String::new(),
            fov_deg: 0.0,
            grip_style: String::new(),
            mouse_model: String::new(),
            mouse_weight_g: 0,
            mousepad_surface: String::new(),
            mousepad_type: String::new(),
            daily_goal_runs: 0,
            installed_release_tag: String::new(),
            installed_exe_size: 0,
            installed_exe_sha256: String::new(),
            replay_hide_next_kill_line: false,
            replay_hide_room_grid: false,
            replay_trail_color_mode: String::new(),
            replay_bg_color_mode: String::new(),
            replay_custom_wall_rgb: None,
            replay_custom_floor_rgb: None,
            replay_custom_sky_rgb: None,
            replay_custom_target_rgb: None,
            accent_preset: AccentPreset::default(),
            custom_accent_rgb: None,
            custom_secondary_rgb: None,
            onboarding_completed: false,
            ui_font_scale: 0.0,
            enable_animations: default_enable_animations(),
            f1_sector_bar_mode: F1SectorBarMode::default(),
            f1_reveal_trigger: F1RevealTrigger::default(),
            f1_roll_secs: default_f1_roll_secs(),
            f1_hold_secs: default_f1_hold_secs(),
            include_official_history: true,
            nav_collapsed: false,
            history_right_drawer_collapsed: false,
            ai_coach_badge_seen_ms: 0,
            score_curve_collapsed: false,
            score_curve_mode: ScoreCurveMode::default(),
            score_curve_hide_score: false,
            score_curve_hide_acc: false,
            score_curve_show_cumulative_acc: false,
            history_metrics: Default::default(),
            score_curve_hide_best: false,
            sector_best_window_sec: 0,
        }
    }
}

/// 计算「消除当前 AI 教练导航角标」时的水位时间戳（epoch ms）。
///
/// 取当前时间与当前待导出对局中最大时间戳的较大值（至少为 `1`），确保所有当前
/// 待导出对局（包括 `epoch_ms == 0` 或时钟微偏的新对局）立即满足 `<= watermark`。
pub fn compute_badge_clear_watermark_ms(now_epoch_ms: u64, latest_pending_epoch_ms: u64) -> u64 {
    now_epoch_ms.max(latest_pending_epoch_ms).max(1)
}

/// 判断启动时是否应自动弹出「初次上手引导」向导（纯函数，便于单测）。
///
/// 规则：
/// - 若已标记 `onboarding_completed == true`，绝不再自动打扰；
/// - 若配置文件尚不存在且本地尚无任何历史对局（全新用户），自动弹出；
/// - 若配置文件已存在但既未选定保存目录也未设置 DPI，且无历史对局，自动弹出；
/// - 其余情况（已有历史对局或已完成过关键配置的老用户升级），不自动弹窗，可随时在设置页手动唤起。
pub fn should_auto_open_onboarding(
    settings: &AppSettings,
    settings_file_existed: bool,
    existing_sessions_count: usize,
) -> bool {
    if settings.onboarding_completed {
        return false;
    }
    if !settings_file_existed && existing_sessions_count == 0 {
        return true;
    }
    settings_file_existed
        && settings.data_save_dir.trim().is_empty()
        && settings.mouse_dpi == 0
        && existing_sessions_count == 0
}

/// 归一化鼠标垫基底类型：`"soft"`（软垫）/ `"hard"`（硬垫）/ `""`（未选择）
pub fn normalize_mousepad_surface(raw: &str) -> &'static str {
    let s = raw.trim().to_ascii_lowercase();
    if s == "soft" || raw.contains("软") || s.contains("cloth") || s.contains("poron") {
        "soft"
    } else if s == "hard"
        || raw.contains("硬")
        || raw.contains("玻璃")
        || raw.contains("树脂")
        || s.contains("glass")
        || s.contains("resin")
    {
        "hard"
    } else {
        ""
    }
}

/// 归一化鼠标垫滑度档位：`"control"` / `"balanced"` / `"speed"` / `""`
pub fn normalize_mousepad_glide(raw: &str) -> &'static str {
    let s = raw.trim().to_ascii_lowercase();
    if s == "control" || raw.contains("控") {
        "control"
    } else if s == "balanced" || raw.contains("均") || s.contains("balance") {
        "balanced"
    } else if s == "speed" || raw.contains("速") || raw.contains("滑") {
        "speed"
    } else {
        ""
    }
}

/// 格式化鼠标型号与重量摘要（纯客观）
pub fn format_mouse_summary(model: &str, weight_g: u16) -> String {
    let m = model.trim();
    match (m.is_empty(), weight_g > 0) {
        (true, false) => "未填写".to_string(),
        (false, false) => m.to_string(),
        (true, true) => format!("{}g", weight_g),
        (false, true) => format!("{} ({}g)", m, weight_g),
    }
}

/// 格式化鼠标垫基底类型与滑度摘要（纯客观，兼容旧版纯文本 `mousepad_type`）
pub fn format_mousepad_summary(surface: &str, glide: &str) -> String {
    let surf = normalize_mousepad_surface(surface);
    let gl = normalize_mousepad_glide(glide);
    let surf_txt = match surf {
        "soft" => "软垫（布垫等）",
        "hard" => "硬垫（玻璃垫/树脂垫等）",
        _ => "",
    };
    let glide_txt = match gl {
        "control" => "控制 (Control)",
        "balanced" => "均衡 (Balanced)",
        "speed" => "速度 (Speed)",
        _ => glide.trim(),
    };
    match (surf_txt.is_empty(), glide_txt.is_empty()) {
        (false, false) => format!("{} · {}", surf_txt, glide_txt),
        (false, true) => surf_txt.to_string(),
        (true, false) => glide_txt.to_string(),
        (true, true) => "未填写".to_string(),
    }
}

/// 解析生效的每日目标局数：`0`（未设置）回退 20，其余钳制到 `1..=200`
pub fn effective_daily_goal_runs(settings: &AppSettings) -> u32 {
    if settings.daily_goal_runs == 0 {
        20
    } else {
        settings.daily_goal_runs.clamp(1, 200)
    }
}

/// 鼠标握法预设描述
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GripPreset {
    pub key: &'static str,
    pub zh_name: &'static str,
    pub en_name: &'static str,
    pub zh_brief: &'static str,
    pub en_brief: &'static str,
}

/// 内置 8 种常见 FPS 鼠标握法预设
pub const GRIP_PRESETS: &[GripPreset] = &[
    GripPreset {
        key: "palm",
        zh_name: "标准趴握 (Palm)",
        en_name: "Palm Grip",
        zh_brief: "全掌贴合鼠背，手臂发力为主，稳定性高、微调行程较依赖前臂。",
        en_brief: "Full palm contact; arm-driven stability with smooth low-tension sweeps.",
    },
    GripPreset {
        key: "relaxed_claw",
        zh_name: "混合趴抓握 (Relaxed Claw)",
        en_name: "Relaxed Claw",
        zh_brief: "下掌贴合、指节微拱，兼顾大角度拉枪与末段手指微调的均衡握法。",
        en_brief: "Lower palm anchored with gently arched fingers; balanced flick & micro control.",
    },
    GripPreset {
        key: "forward_claw",
        zh_name: "前抓握 (Forward Claw)",
        en_name: "Forward Claw",
        zh_brief: "掌心靠前高拱、指尖下压，爆发启动与急停干脆，需留意后半程手指紧绷。",
        en_brief: "High forward arch; explosive starts and crisp stops, watch late-run tension.",
    },
    GripPreset {
        key: "back_claw",
        zh_name: "后抓握 (Back Claw)",
        en_name: "Back Claw",
        zh_brief: "仅尾掌轻贴、掌前留空，纵向微调幅度大、动态追枪灵活。",
        en_brief: "Rear palm contact only with open mid-palm; agile vertical micro-corrections.",
    },
    GripPreset {
        key: "pincer_claw",
        zh_name: "内扣前抓握 (Pincer Claw)",
        en_name: "Pincer Claw",
        zh_brief: "小鱼际贴尾并伴拇指/无名指内扣夹持，急停锁点稳、防横向过度夹捏。",
        en_brief:
            "Hypothenar contact with thumb/ring finger pinch; steady stops if grip stays light.",
    },
    GripPreset {
        key: "tilted_claw",
        zh_name: "倾腕抓握 (Tilted Claw)",
        en_name: "Tilted Claw",
        zh_brief: "手腕外侧轻倾贴垫，水平横拉顺滑自然，需关注左右向各向异性均衡。",
        en_brief: "Slightly supinated wrist resting on pad; fluid horizontal tracking.",
    },
    GripPreset {
        key: "fingertip",
        zh_name: "纯指握 (Fingertip)",
        en_name: "Fingertip Grip",
        zh_brief: "掌心完全悬空、纯靠五指调节，极致敏捷微调，对低张力耐力要求最高。",
        en_brief: "Zero palm contact; maximum micro precision, sensitive to grip over-tension.",
    },
    GripPreset {
        key: "claw_131",
        zh_name: "1-3-1 三指抓握",
        en_name: "1-3-1 Claw",
        zh_brief: "食中无名指分置左右键与滚轮，按键分离清晰，适合抑制点击牵拉。",
        en_brief: "Index/middle/ring split across LMB/wheel/RMB; clean click isolation.",
    },
];

/// 按 key 查找鼠标握法预设（无效或空串时回退 `relaxed_claw`）
pub fn find_grip_preset(key: &str) -> &'static GripPreset {
    let trimmed = key.trim();
    GRIP_PRESETS
        .iter()
        .find(|p| p.key.eq_ignore_ascii_case(trimmed))
        .unwrap_or(&GRIP_PRESETS[1])
}

/// 判断当前配置是否代表「用户手动设定了合法的 `0.0` 灵敏度」（GTA 5 / BFV / BF6 / PUBG 等），
/// 用于区分「手动 0.0 灵敏度」与「`horizontal_sens == 0.0` 自动跟踪 KovaaK's 配置」哨兵。
pub fn is_manual_zero_sens(
    settings: &AppSettings,
    _detected: Option<&DetectedKovaaksSens>,
) -> bool {
    if !settings.manual_sens_is_zero
        || !settings.horizontal_sens.is_finite()
        || settings.horizontal_sens != 0.0
    {
        return false;
    }
    let scale_trimmed = settings.sens_scale.trim();
    if scale_trimmed.is_empty() {
        return false;
    }
    SensScale::from_config_str(scale_trimmed).allows_zero_sens()
}

/// 合成当前生效的纯客观灵敏度元数据（不含任何主观评价或调参建议）。
pub fn resolve_effective_sensitivity_meta(
    settings: &AppSettings,
    detected: Option<&DetectedKovaaksSens>,
) -> Option<SensitivityMeta> {
    let dpi = if (100..=32000).contains(&settings.mouse_dpi) {
        settings.mouse_dpi
    } else {
        detected
            .and_then(|d| d.dpi)
            .filter(|&v| (100..=32000).contains(&v))
            .unwrap_or(800)
    };

    let is_manual_sens = (settings.horizontal_sens > 0.0 && settings.horizontal_sens.is_finite())
        || is_manual_zero_sens(settings, detected);
    let (sens, scale, source) = if is_manual_sens {
        let sc = if settings.sens_scale.trim().is_empty() {
            detected
                .map(|d| d.sens_scale.as_str())
                .unwrap_or("valorant")
        } else {
            settings.sens_scale.as_str()
        };
        (
            settings.horizontal_sens,
            normalize_sens_scale(sc).to_string(),
            "manual_settings".to_string(),
        )
    } else {
        let d = detected?;
        let sc = if settings.sens_scale.trim().is_empty() {
            d.sens_scale.as_str()
        } else {
            settings.sens_scale.as_str()
        };
        (
            d.horizontal_sens,
            normalize_sens_scale(sc).to_string(),
            "auto_weaponsettings_ini".to_string(),
        )
    };

    let sc_enum = SensScale::from_config_str(&scale);
    let eff_fov = if settings.fov_deg.is_finite() && (60.0..=140.0).contains(&settings.fov_deg) {
        settings.fov_deg
    } else {
        sc_enum.default_fov().unwrap_or(103.0) as f32
    };
    let cm_per_360 = compute_cm_per_360_with_fov(dpi, sens, &scale, eff_fov)?;
    Some(SensitivityMeta {
        dpi,
        horizontal_sens: (sens * 10000.0).round() / 10000.0,
        sens_scale: scale,
        cm_per_360,
        source,
        ..Default::default()
    })
}

/// 生成 Steam 启动选项字符串（兼容模式，Steam 可能持续追踪遥测进程）
pub fn build_steam_launch_option(exe_path: &Path) -> String {
    format!("\"{}\" --launch %command%", exe_path.display())
}

const AUTOSTART_REG_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const AUTOSTART_VALUE_NAME: &str = "KovaaksTelemetryCoach";

/// 生成写入 Windows 开机自启注册表的 `--monitor` 后台监听命令行（参照 RefleK's 方案：
/// 登录后无窗口/零 GPU 占用常驻系统托盘，检测到 KovaaK's 启动时自动弹出主界面）。
pub fn build_autostart_monitor_command(exe_path: &Path) -> String {
    format!("\"{}\" --monitor", exe_path.display())
}

/// 纯逻辑：校验 `reg query` 输出是否指向当前可执行文件。
pub fn autostart_registry_matches_exe(reg_stdout: &str, exe_path: &Path) -> bool {
    let expected_exe = exe_path.to_string_lossy().to_ascii_lowercase();
    reg_stdout.to_ascii_lowercase().contains(&expected_exe)
}

/// 查询当前用户登录开机自启注册表项是否指向当前可执行文件（通过 `reg.exe` 执行，不引入额外链接库）。
#[cfg(windows)]
pub fn query_windows_autostart_enabled(exe_path: &Path) -> bool {
    let Ok(out) = Command::new("reg.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["query", AUTOSTART_REG_KEY, "/v", AUTOSTART_VALUE_NAME])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    autostart_registry_matches_exe(&stdout, exe_path)
}

#[cfg(not(windows))]
pub fn query_windows_autostart_enabled(_exe_path: &Path) -> bool {
    false
}

/// 启动时自动对账 Windows 注册表自启项：
/// - `enabled == true`：将 HKCU Run 键同步更新为当前 `exe_path --monitor`（自动修复搬移目录/升级后的旧路径或旧 `--minimized` 参数）；
/// - `enabled == false`：若存在残留键值则清理，避免退出设置后仍悄悄自启。
pub fn sync_windows_autostart_monitor(exe_path: &Path, enabled: bool) -> Result<(), String> {
    set_windows_autostart(exe_path, enabled)
}

/// 开启或关闭 Windows 开机自启（使用 `--monitor` 零 GPU 托盘待机，检测到 KovaaK's 启动即自动唤起）。
#[cfg(windows)]
pub fn set_windows_autostart(exe_path: &Path, enabled: bool) -> Result<(), String> {
    if enabled {
        let cmd_val = build_autostart_monitor_command(exe_path);
        if cmd_val.len() > 260 {
            return Err(
                "可执行文件路径过长（超过 260 字符），请将软件放到更短路径后再启用跟随 KovaaK's 自动启动。"
                    .to_string(),
            );
        }
        let out = Command::new("reg.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "add",
                AUTOSTART_REG_KEY,
                "/v",
                AUTOSTART_VALUE_NAME,
                "/t",
                "REG_SZ",
                "/d",
                &cmd_val,
                "/f",
            ])
            .output()
            .map_err(|e| format!("调用 reg.exe 写入开机自启失败: {}", e))?;
        if !out.status.success() {
            return Err(format!(
                "写入开机自启注册表失败: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    } else {
        let out = Command::new("reg.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "delete",
                AUTOSTART_REG_KEY,
                "/v",
                AUTOSTART_VALUE_NAME,
                "/f",
            ])
            .output()
            .map_err(|e| format!("调用 reg.exe 删除开机自启失败: {}", e))?;
        // 键值本就不存在时也视为取消成功
        if !out.status.success() {
            let err_txt = String::from_utf8_lossy(&out.stderr).trim().to_string();
            let low = err_txt.to_ascii_lowercase();
            if !low.contains("unable to find") && !err_txt.contains("找不到") {
                return Err(format!("删除开机自启注册表失败: {}", err_txt));
            }
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_windows_autostart(_exe_path: &Path, _enabled: bool) -> Result<(), String> {
    Err("仅支持在 Windows 平台配置注册表开机自启。".to_string())
}

/// Windows「开始」菜单快捷方式文件名。
pub const START_MENU_SHORTCUT_NAME: &str = "KovaaK's Aim Telemetry Coach.lnk";

/// 解析当前用户的 Windows「开始」菜单程序目录（`%APPDATA%\Microsoft\Windows\Start Menu\Programs`）。
pub fn windows_start_menu_programs_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|appdata| {
        PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
    })
}

/// 解析当前用户的 Windows「开始」菜单快捷方式完整路径。
pub fn windows_start_menu_shortcut_path() -> Option<PathBuf> {
    windows_start_menu_programs_dir().map(|dir| dir.join(START_MENU_SHORTCUT_NAME))
}

/// 检查当前用户「开始」菜单中是否已存在本程序的快捷方式（零子进程开销）。
pub fn query_windows_start_menu_pinned() -> bool {
    windows_start_menu_shortcut_path()
        .map(|p| p.is_file())
        .unwrap_or(false)
}

/// 将程序图标添加/固定到 Windows「开始」屏幕与开始菜单，或从中移除。
///
/// 实现细节：
/// 1. 将编译期内嵌的 `assets/app_icon.ico` 同步写出到 `<data_root>/app_icon.ico`，
///    并将快捷方式的 `IconLocation` 指向该独立 `.ico`（若写盘失败则回退指向 `<exe_path>,0`），
///    彻底避免 Windows Explorer 因旧版同名 `.exe` 图标缓存而不刷新图标的问题；
/// 2. 通过 `WScript.Shell` 在 `%APPDATA%\Microsoft\Windows\Start Menu\Programs` 下创建
///    `KovaaK's Aim Telemetry Coach.lnk`，立即支持「开始」菜单所有应用列表与 `Win` 键搜索；
/// 3. 自动尝试调用 Shell 对象的 `pintostartscreen` 动词将其固定到「开始」屏幕磁贴区。
#[cfg(windows)]
pub fn set_windows_start_menu_shortcut(
    exe_path: &Path,
    data_root: &Path,
    enabled: bool,
) -> Result<Option<PathBuf>, String> {
    let programs_dir = windows_start_menu_programs_dir()
        .ok_or_else(|| "无法读取 APPDATA 环境变量以定位 Windows 开始菜单目录。".to_string())?;
    let lnk_path = programs_dir.join(START_MENU_SHORTCUT_NAME);

    if enabled {
        fs::create_dir_all(&programs_dir).map_err(|e| {
            format!(
                "创建 Windows 开始菜单目录失败 ({}): {}",
                programs_dir.display(),
                e
            )
        })?;

        // 将内嵌的 D1 图标释放到 data_root/app_icon.ico，确保快捷方式图标100%最新且不受旧 exe 缓存影响
        const EMBEDDED_ICO: &[u8] = include_bytes!("../../assets/app_icon.ico");
        let icon_file = data_root.join("app_icon.ico");
        let icon_target = if fs::create_dir_all(data_root).is_ok()
            && fs::write(&icon_file, EMBEDDED_ICO).is_ok()
        {
            icon_file
        } else {
            exe_path.to_path_buf()
        };

        let work_dir = exe_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();

        let esc = |p: &Path| p.to_string_lossy().replace('\'', "''");
        let script = format!(
            "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8;              $lnk = '{lnk}';              $exe = '{exe}';              $wd  = '{wd}';              $ico = '{ico},0';              $ws = New-Object -ComObject WScript.Shell;              $sc = $ws.CreateShortcut($lnk);              $sc.TargetPath = $exe;              $sc.WorkingDirectory = $wd;              $sc.IconLocation = $ico;              $sc.Description = 'KovaaK''s Aim Telemetry Coach';              $sc.Save();              try {{                  $shell = New-Object -ComObject Shell.Application;                  $folder = $shell.Namespace('{prog_dir}');                  if ($null -ne $folder) {{                      $item = $folder.ParseName('{lnk_name}');                      if ($null -ne $item) {{                          foreach ($v in $item.Verbs()) {{                              $n = $v.Name.Replace('&', '');                              if ($n -match '固定到.开始.屏幕|Pin to Start|pintostartscreen') {{                                  $v.DoIt();                                  break                              }}                          }}                      }}                  }}              }} catch {{ }}",
            lnk = esc(&lnk_path),
            exe = esc(exe_path),
            wd = esc(&work_dir),
            ico = esc(&icon_target),
            prog_dir = esc(&programs_dir),
            lnk_name = START_MENU_SHORTCUT_NAME.replace('\'', "''"),
        );

        let output = Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .output()
            .map_err(|e| format!("调用 PowerShell 创建开始菜单快捷方式失败: {}", e))?;

        if !output.status.success() || !lnk_path.is_file() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(format!(
                "创建开始菜单快捷方式失败: {}",
                if stderr.is_empty() {
                    "未知错误"
                } else {
                    &stderr
                }
            ));
        }
        Ok(Some(lnk_path))
    } else {
        if lnk_path.is_file() {
            let esc = |p: &Path| p.to_string_lossy().replace('\'', "''");
            let unpin_script = format!(
                "try {{                      $shell = New-Object -ComObject Shell.Application;                      $folder = $shell.Namespace('{prog_dir}');                      if ($null -ne $folder) {{                          $item = $folder.ParseName('{lnk_name}');                          if ($null -ne $item) {{                              foreach ($v in $item.Verbs()) {{                                  $n = $v.Name.Replace('&', '');                                  if ($n -match '从.开始.屏幕取消固定|Unpin from Start|unpinfromstartscreen') {{                                      $v.DoIt();                                      break                                  }}                              }}                          }}                      }}                  }} catch {{ }}",
                prog_dir = esc(&programs_dir),
                lnk_name = START_MENU_SHORTCUT_NAME.replace('\'', "''"),
            );
            let _ = Command::new("powershell.exe")
                .creation_flags(CREATE_NO_WINDOW)
                .args(["-NoProfile", "-NonInteractive", "-Command", &unpin_script])
                .output();
            fs::remove_file(&lnk_path).map_err(|e| {
                format!(
                    "删除开始菜单快捷方式失败 ({}): {}",
                    lnk_path.display(),
                    e
                )
            })?;
        }
        Ok(None)
    }
}

#[cfg(not(windows))]
pub fn set_windows_start_menu_shortcut(
    _exe_path: &Path,
    _data_root: &Path,
    _enabled: bool,
) -> Result<Option<PathBuf>, String> {
    Err("仅支持在 Windows 平台创建「开始」菜单与「开始」屏幕快捷方式。".to_string())
}

const AUTO_HW_START: &str = "<!-- AUTO-HARDWARE-START -->";
const AUTO_HW_END: &str = "<!-- AUTO-HARDWARE-END -->";

/// 将纯客观的硬件、灵敏度与握法档案同步写入 `<save_dir>/AI Coach/memory/player_profile.md`
/// 的 `AUTO-HARDWARE` 标记区块。
///
/// 严格约束：仅写入客观物理事实（DPI、灵敏度数值、换算比例、cm/360°、握法、鼠标/鼠标垫），
/// 绝不写入任何应用内评分、评级或教练结论，且完整保留既有记忆与 `AUTO-BASELINES`/`AUTO-ROUTE3` 内容。
pub fn sync_hardware_profile_to_ai_coach(
    save_dir: &Path,
    settings: &AppSettings,
    detected: Option<&DetectedKovaaksSens>,
) -> Result<(), String> {
    let memory_dir = ai_coach_dir_for_save_dir(save_dir).join("memory");
    fs::create_dir_all(&memory_dir).map_err(|e| {
        format!(
            "创建 AI Coach memory 目录失败 ({}): {}",
            memory_dir.display(),
            e
        )
    })?;
    let profile_path = memory_dir.join("player_profile.md");
    let _lock = super::coach_workspace::lock_document(&profile_path)?;
    let existing = if profile_path.is_file() {
        fs::read_to_string(&profile_path)
            .map_err(|e| format!("读取 player_profile.md 失败: {}", e))?
    } else {
        PLAYER_PROFILE_MD_TEMPLATE.to_string()
    };

    let grip = find_grip_preset(&settings.grip_style);
    let eff_sens = resolve_effective_sensitivity_meta(settings, detected);
    let mouse_desc = format_mouse_summary(&settings.mouse_model, settings.mouse_weight_g);
    let pad_desc = format_mousepad_summary(&settings.mousepad_surface, &settings.mousepad_type);

    let sens_lines = match eff_sens {
        Some(s) => format!(
            "- **鼠标 DPI**：`{}`\n- **游戏内水平灵敏度**：`{:.4}`（比例模板：`{}`，来源：`{}`）\n- **换算物理灵敏度**：`{:.2} cm/360°`",
            s.dpi,
            s.horizontal_sens,
            scale_display_name(&s.sens_scale),
            s.source,
            s.cm_per_360
        ),
        None => {
            let dpi_disp = if settings.mouse_dpi > 0 {
                settings.mouse_dpi.to_string()
            } else {
                "未填写".to_string()
            };
            format!(
                "- **鼠标 DPI**：`{}`\n- **游戏内水平灵敏度**：未检测到 `PrimaryUserSettings.json` / `weaponsettings.ini` 且尚未手动填写",
                dpi_disp
            )
        }
    };

    let block = format!(
        "{}\n> 本区块仅包含桌面端同步的**纯客观硬件与灵敏度事实**（不含任何应用内评分），供本地 Agent 复盘参考。\n\n{}\n- **惯用鼠标握法**：{}\n- **鼠标型号/重量**：{}\n- **鼠标垫类型/滑度**：{}\n{}",
        AUTO_HW_START,
        sens_lines,
        grip.zh_name,
        mouse_desc,
        pad_desc,
        AUTO_HW_END
    );

    let updated = super::coach_workspace::replace_block(&existing, AUTO_HW_START, AUTO_HW_END, &block)?;
    crate::temp_util::write_bytes_atomic(&profile_path, updated.as_bytes())
        .map_err(|e| format!("写入 player_profile.md 失败: {e}"))
}

/// 生成 `AI Coach` 工作区文件的结果明细
#[derive(Debug, Clone, Default)]
pub struct ScaffoldReport {
    pub ai_coach_dir: PathBuf,
    pub created_files: Vec<String>,
    pub updated_files: Vec<String>,
    pub preserved_files: Vec<String>,
}

fn current_iso8601_utc() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    format_epoch_ms_iso8601(ms)
}

/// 从 `data_root/telemetry_settings.json` 读取配置（缺失或格式异常时安全回退默认值）
pub fn load_app_settings(data_root: &Path) -> AppSettings {
    let path = data_root.join(SETTINGS_FILE_NAME);
    let Ok(raw) = fs::read_to_string(&path) else {
        return AppSettings::default();
    };
    serde_json::from_str::<AppSettings>(&raw).unwrap_or_default()
}

/// 将配置原子保存为格式化 JSON 至 `data_root/telemetry_settings.json`
pub fn save_app_settings(data_root: &Path, settings: &AppSettings) -> Result<(), String> {
    let path = data_root.join(SETTINGS_FILE_NAME);
    let json =
        serde_json::to_string_pretty(settings).map_err(|e| format!("序列化配置失败: {}", e))?;
    crate::temp_util::write_bytes_atomic(&path, json.as_bytes())
        .map_err(|e| format!("写入配置文件失败 ({}): {}", path.display(), e))
}

/// 根据用户配置解析生效的界面模式（v2 统一使用完整专业界面，旧 `ui_mode` 字段静默兼容忽略）
pub fn effective_ui_mode(_settings: &AppSettings) -> AppUiMode {
    AppUiMode::Professional
}

/// 根据用户配置解析生效的「对局数据保存根目录」（为空时使用 `<data_root>/output`）
pub fn resolve_data_save_dir(data_root: &Path, settings: &AppSettings) -> PathBuf {
    let trimmed = settings.data_save_dir.trim();
    if trimmed.is_empty() {
        data_root.join("output")
    } else {
        PathBuf::from(trimmed)
    }
}

/// 对局 JSON 保存子目录（`<save_dir>/sessions`）
pub fn sessions_dir_for_save_dir(save_dir: &Path) -> PathBuf {
    save_dir.join("sessions")
}

/// 本地 AI Coach Agent 工作区目录（`<save_dir>/AI Coach`）
pub fn ai_coach_dir_for_save_dir(save_dir: &Path) -> PathBuf {
    save_dir.join(AI_COACH_DIR_NAME)
}

fn write_if_missing(path: &Path, label: &str, content: &str, report: &mut ScaffoldReport) -> Result<(), String> {
    if super::coach_workspace::create_missing(path, content.as_bytes())
        .map_err(|e| format!("初始化 {label} 失败: {e}"))?
    {
        report.created_files.push(label.to_string());
    } else {
        report.preserved_files.push(label.to_string());
    }
    Ok(())
}

/// 在用户选择的保存目录下生成并维护 `AI Coach` 本地 Agent 教练工作区。
///
/// 策略：
/// - 始终同步最新的开源文档与 Python 工具链脚本（`AGENTS.md`、`CLAUDE.md`、`DATA_SCHEMA.md`、
///   `ac_brief.py`、`route3_evidence.py`、`route3_replay.py`、`route3_sensitivity.py`、`kinematics.py`、`perf_parser.py`、`sce_parser.py`、`sources.py`、
///   `recorder.py`、`make-brief.bat`、`recorder_ctl.bat`）；
/// - `state/coach_state.json`、`exported_sessions/manifest.json`、`memory/player_profile.md`、
///   `memory/coaching_log.md` 仅在缺失时初始化，**绝不覆盖**已有的分析状态或跨对话记忆，
///   确保用户把旧版个人 `AI Coach` 数据迁入时完整保留。
pub fn scaffold_ai_coach_workspace(save_dir: &Path) -> Result<ScaffoldReport, String> {
    let sessions_dir = sessions_dir_for_save_dir(save_dir);
    let ai_coach_dir = ai_coach_dir_for_save_dir(save_dir);
    let exported_dir = ai_coach_dir.join("exported_sessions");
    let state_dir = ai_coach_dir.join("state");
    let memory_dir = ai_coach_dir.join("memory");
    let data_runs_dir = ai_coach_dir.join("data").join("runs");
    let research_dir = ai_coach_dir.join("research");

    for dir in [
        &sessions_dir,
        &ai_coach_dir,
        &exported_dir,
        &state_dir,
        &memory_dir,
        &data_runs_dir,
        &research_dir.join("findings"),
        &research_dir.join("hypotheses"),
        &research_dir.join("scripts"),
        &research_dir.join("archive"),
    ] {
        fs::create_dir_all(dir).map_err(|e| format!("创建目录失败 ({}): {}", dir.display(), e))?;
    }

    let _upgrade_lock = super::coach_workspace::lock_document(&ai_coach_dir.join(".template_upgrade"))?;
    let mut report = ScaffoldReport {
        ai_coach_dir: ai_coach_dir.clone(),
        ..Default::default()
    };

    // Publish shared modules first, then their entry points, then the instructions which
    // reference them. Each replacement is atomic and backed up; avoid a newly launched Agent
    // observing a new entry point before its dependency exists.
    for (name, content) in [
        ("route3_evidence.py", TPL_ROUTE3_EVIDENCE_PY),
        ("route3_replay.py", TPL_ROUTE3_REPLAY_PY),
        ("route3_sensitivity.py", TPL_ROUTE3_SENSITIVITY_PY),
        ("kinematics.py", TPL_KINEMATICS_PY),
        ("perf_parser.py", TPL_PERF_PARSER_PY),
        ("sce_parser.py", TPL_SCE_PARSER_PY),
        ("sources.py", TPL_SOURCES_PY),
        ("recorder.py", TPL_RECORDER_PY),
        ("ac_brief.py", TPL_AC_BRIEF_PY),
        ("training_goals.py", TPL_TRAINING_GOALS_PY),
        ("make-brief.bat", TPL_MAKE_BRIEF_BAT),
        ("recorder_ctl.bat", TPL_RECORDER_CTL_BAT),
        ("DATA_SCHEMA.md", TPL_DATA_SCHEMA_MD),
        ("RESEARCH_PROTOCOL.md", TPL_RESEARCH_PROTOCOL_MD),
        ("AGENTS.md", TPL_AGENTS_MD),
        ("CLAUDE.md", TPL_CLAUDE_MD),
    ] {
        let (created, updated) = super::coach_workspace::refresh_managed(
            &ai_coach_dir.join(name), content.as_bytes(), &ai_coach_dir.join("template_backups"),
        ).map_err(|e| format!("{name}: {e}"))?;
        if created { report.created_files.push(name.into()); }
        else if updated { report.updated_files.push(name.into()); }
        else { report.preserved_files.push(name.into()); }
    }

    let empty_state = format!(
        "{{\n  \"schema_version\": 1,\n  \"updated_at\": \"{}\",\n  \"exported\": {{}},\n  \"analyzed\": {{}}\n}}\n",
        current_iso8601_utc()
    );
    write_if_missing(
        &state_dir.join("coach_state.json"),
        "state/coach_state.json",
        &empty_state,
        &mut report,
    )?;

    write_if_missing(&state_dir.join("training_goals.json"), "state/training_goals.json",
        "{\"schema_version\":1,\"goals\":[]}\n", &mut report)?;
    let empty_manifest = format!(
        "{{\n  \"schema_version\": 1,\n  \"updated_at\": \"{}\",\n  \"sessions\": []\n}}\n",
        current_iso8601_utc()
    );
    write_if_missing(
        &exported_dir.join("manifest.json"),
        "exported_sessions/manifest.json",
        &empty_manifest,
        &mut report,
    )?;

    write_if_missing(
        &memory_dir.join("player_profile.md"),
        "memory/player_profile.md",
        PLAYER_PROFILE_MD_TEMPLATE,
        &mut report,
    )?;
    write_if_missing(
        &memory_dir.join("coaching_log.md"),
        "memory/coaching_log.md",
        COACHING_LOG_MD_TEMPLATE,
        &mut report,
    )?;

    write_if_missing(&memory_dir.join("preferences.md"), "memory/preferences.md",
        "# 玩家长期偏好\n\n仅记录用户明确表达的复盘、训练和沟通偏好，可手动编辑。临时情绪与猜测不要长期固化。\n", &mut report)?;
    write_if_missing(&memory_dir.join("research_index.md"), "memory/research_index.md",
        "# 研究索引\n\n按场景/问题/主题记录已有研究、日期、结论状态和相对路径。原始证据留在原处；失效记录注明原因。\n", &mut report)?;
    Ok(report)
}

/// 检查 `AI Coach` 工作区核心文件的存在情况（供设置页可视化展示）
pub fn inspect_ai_coach_workspace(save_dir: &Path) -> Vec<(&'static str, bool)> {
    let dir = ai_coach_dir_for_save_dir(save_dir);
    vec![
        ("AGENTS.md", dir.join("AGENTS.md").is_file()),
        ("CLAUDE.md", dir.join("CLAUDE.md").is_file()),
        ("DATA_SCHEMA.md", dir.join("DATA_SCHEMA.md").is_file()),
        ("RESEARCH_PROTOCOL.md", dir.join("RESEARCH_PROTOCOL.md").is_file()),
        ("memory/preferences.md", dir.join("memory/preferences.md").is_file()),
        ("memory/research_index.md", dir.join("memory/research_index.md").is_file()),
        ("ac_brief.py", dir.join("ac_brief.py").is_file()),
        ("training_goals.py", dir.join("training_goals.py").is_file()),
        ("state/training_goals.json", dir.join("state/training_goals.json").is_file()),
        ("route3_evidence.py", dir.join("route3_evidence.py").is_file()),
        ("route3_replay.py", dir.join("route3_replay.py").is_file()),
        ("route3_sensitivity.py", dir.join("route3_sensitivity.py").is_file()),
        ("kinematics.py", dir.join("kinematics.py").is_file()),
        ("perf_parser.py", dir.join("perf_parser.py").is_file()),
        ("sce_parser.py", dir.join("sce_parser.py").is_file()),
        ("sources.py", dir.join("sources.py").is_file()),
        ("recorder.py", dir.join("recorder.py").is_file()),
        (
            "state/coach_state.json",
            dir.join("state").join("coach_state.json").is_file(),
        ),
        (
            "exported_sessions/manifest.json",
            dir.join("exported_sessions")
                .join("manifest.json")
                .is_file(),
        ),
        (
            "memory/player_profile.md",
            dir.join("memory").join("player_profile.md").is_file(),
        ),
        (
            "memory/coaching_log.md",
            dir.join("memory").join("coaching_log.md").is_file(),
        ),
    ]
}

pub type FolderPickerSlot = Arc<Mutex<Option<Result<Option<PathBuf>, String>>>>;

/// 启动后台线程弹出原生 Windows 文件夹选择框，选定后将结果写入 `result_slot`。
///
/// 通过 `powershell.exe -STA` 调用 `System.Windows.Forms.FolderBrowserDialog`，
/// 不引入任何额外 Cargo 依赖，兼容 `x86_64-pc-windows-gnu` 工具链。
pub fn spawn_windows_folder_picker(initial_dir: Option<PathBuf>, result_slot: FolderPickerSlot) {
    thread::Builder::new()
        .name("kw-folder-picker".to_string())
        .spawn(move || {
            let res = run_windows_folder_picker_sync(initial_dir.as_deref());
            if let Ok(mut guard) = result_slot.lock() {
                *guard = Some(res);
            }
        })
        .ok();
}

#[cfg(windows)]
fn run_windows_folder_picker_sync(initial_dir: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let init_escaped = initial_dir
        .filter(|p| p.exists())
        .map(|p| p.to_string_lossy().replace('\'', "''"))
        .unwrap_or_default();

    let script = format!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
         Add-Type -AssemblyName System.Windows.Forms; \
         $dlg = New-Object System.Windows.Forms.FolderBrowserDialog; \
         $dlg.Description = '选择对局数据保存文件夹（将自动生成 AI Coach 工作区）'; \
         $dlg.ShowNewFolderButton = $true; \
         $dlg.UseDescriptionForTitle = $true; \
         $init = '{}'; \
         if ($init -and (Test-Path -LiteralPath $init)) {{ $dlg.SelectedPath = $init }}; \
         if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ \
             [Console]::WriteLine($dlg.SelectedPath) \
         }}",
        init_escaped
    );

    let output = Command::new("powershell.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-STA", "-Command", &script])
        .output()
        .map_err(|e| format!("拉起 Windows 文件夹选择器失败: {}", e))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("文件夹选择器返回异常状态码: {:?}", output.status.code())
        } else {
            stderr
        });
    }

    let picked = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if picked.is_empty() {
        Ok(None)
    } else {
        Ok(Some(PathBuf::from(picked)))
    }
}

#[cfg(not(windows))]
fn run_windows_folder_picker_sync(_initial_dir: Option<&Path>) -> Result<Option<PathBuf>, String> {
    Err("当前仅在 Windows 平台支持原生文件夹选择弹窗，请直接在输入框填写路径。".to_string())
}

/// 在系统文件资源管理器中打开目标文件夹（若目录不存在则先创建）
pub fn open_folder_in_explorer(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("创建目标目录失败 ({}): {}", dir.display(), e))?;
    #[cfg(windows)]
    {
        Command::new("explorer.exe")
            .arg(dir)
            .spawn()
            .map_err(|e| format!("打开资源管理器失败 ({}): {}", dir.display(), e))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err(format!(
            "非 Windows 环境无法调用 explorer.exe: {}",
            dir.display()
        ))
    }
}

/// 在系统文件资源管理器中打开导出目录；若指定目标文件存在，则在资源管理器中高亮选中该文件，
/// 方便用户直接拖拽上传到网页端 AI 对话框。
pub fn open_folder_or_select_file(dir: &Path, highlight_file: Option<&Path>) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("创建目标目录失败 ({}): {}", dir.display(), e))?;
    #[cfg(windows)]
    {
        if let Some(file) = highlight_file {
            if file.is_file() {
                let win_path = file.to_string_lossy().replace('/', "\\");
                Command::new("explorer.exe")
                    .raw_arg(format!("/select,\"{}\"", win_path))
                    .spawn()
                    .map_err(|e| format!("打开并定位文件失败 ({}): {}", file.display(), e))?;
                return Ok(());
            }
        }
        open_folder_in_explorer(dir)
    }
    #[cfg(not(windows))]
    {
        let _ = highlight_file;
        open_folder_in_explorer(dir)
    }
}

const PLAYER_PROFILE_MD_TEMPLATE: &str = r#"# 玩家档案与长期训练基线（`player_profile.md`）

> 本文件保存玩家的设备配置、全 4 题型历史定量基线与长期稳定特征。
> - `AUTO-BASELINES` 区块由 `py ac_brief.py --sync-memory` 自动维护，请勿手改标记内表格。
> - `AUTO-ROUTE3` 区块由 `--sync-memory` 从 Route 3 实机 3D 遥测会话自动聚合（RawInput 回填与合成演示会话不计入）。
> - 下方「长期稳定特征与当前训练焦点」由本地 AI Coach Agent 在多次复盘后增量沉淀。

## 1. 设备与灵敏度配置

- 鼠标 DPI / 游戏内灵敏度 / 视野 FOV / 分辨率：*（首次复盘时由教练结合遥测元数据或向用户确认补充）*

## 2. 长期稳定特征与近期焦点

- **稳定特征**：*（与个人基线偏差 `< 5%` 的习惯特征记录在此，避免单局误报）*
- **当前训练焦点**：*（由教练 Agent 每次布置后更新）*
"#;

const COACHING_LOG_MD_TEMPLATE: &str = r#"# 跨对话教练复盘日志（`coaching_log.md`）

> **Agent 规则**：
> - 每次复盘前先读取本文件最近 3–5 条，核对上一条布置的「下次任务与指标」是否落实。
> - 每次完成正式分析后，请按统一格式追加一条 4–6 行记录，并同步更新 `state/coach_state.json`。

---
"#;

/// 测试辅助：按真实界面字体缩放逻辑（与 `KovaaksCoachApp::apply_ui_font_scale` 一致）
/// 将倍率写入 egui `zoom_factor`，返回规范化后的倍率。
///
/// `zoom_factor` 会在下一次 `begin_frame` 同时缩放字体与逻辑视口，
/// 比测试里直接改 `pixels_per_point` 更贴近真实窗口行为。
#[cfg(test)]
pub(crate) fn apply_ui_font_scale_for_test(ctx: &eframe::egui::Context, scale: f32) -> f32 {
    let norm = normalize_ui_font_scale(scale);
    ctx.set_zoom_factor(norm);
    norm
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir_for_test(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kw_settings_{}_{}_{}",
            tag,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_app_settings_roundtrip_and_default_fallback() {
        let root = temp_dir_for_test("roundtrip");
        // 文件不存在时返回默认配置
        let def = load_app_settings(&root);
        assert_eq!(def, AppSettings::default());
        assert_eq!(resolve_data_save_dir(&root, &def), root.join("output"));

        let custom = AppSettings {
            data_save_dir: r"D:\AimData\Kovaaks".to_string(),
            ui_lang: "en".to_string(),
            kovaaks_game_dir: r"E:\Steam\steamapps\common\FPSAimTrainer\FPSAimTrainer".to_string(),
            auto_start_with_windows: true,
            mouse_dpi: 1600,
            horizontal_sens: 0.28,
            sens_scale: "valorant".to_string(),
            grip_style: "fingertip".to_string(),
            mouse_model: "OP1 8k".to_string(),
            mouse_weight_g: 51,
            mousepad_surface: "soft".to_string(),
            mousepad_type: "control".to_string(),
            daily_goal_runs: 30,
            installed_release_tag: "v1.0.1".to_string(),
            installed_exe_size: 17_000_000,
            installed_exe_sha256: String::new(),
            ui_mode: AppUiMode::Professional,
            ..Default::default()
        };
        save_app_settings(&root, &custom).expect("应成功保存配置");
        let loaded = load_app_settings(&root);
        assert_eq!(loaded, custom);
        assert_eq!(
            format_mouse_summary(&loaded.mouse_model, loaded.mouse_weight_g),
            "OP1 8k (51g)"
        );
        assert_eq!(
            format_mousepad_summary(&loaded.mousepad_surface, &loaded.mousepad_type),
            "软垫（布垫等） · 控制 (Control)"
        );
        assert_eq!(effective_daily_goal_runs(&loaded), 30);
        assert_eq!(
            resolve_data_save_dir(&root, &loaded),
            PathBuf::from(r"D:\AimData\Kovaaks")
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_effective_daily_goal_runs_fallback_and_clamp() {
        let mut s = AppSettings::default();
        // 0 表示尚未设置，回退 20 局
        assert_eq!(effective_daily_goal_runs(&s), 20);
        s.daily_goal_runs = 1;
        assert_eq!(effective_daily_goal_runs(&s), 1);
        s.daily_goal_runs = 999;
        assert_eq!(effective_daily_goal_runs(&s), 200);
        // 旧版配置文件缺失新字段或包含 `"ui_mode": "simple"` 时仍可无损兼容，且非默认值完整保留
        let legacy = r#"{"ui_lang":"en","mouse_dpi":1600,"data_save_dir":"D:\\Aim","ui_font_scale":1.25,"ui_mode":"simple"}"#;
        let parsed: AppSettings = serde_json::from_str(legacy).expect("旧配置应兼容");
        assert_eq!(parsed.daily_goal_runs, 0);
        assert_eq!(effective_daily_goal_runs(&parsed), 20);
        assert_eq!(parsed.ui_lang, "en");
        assert_eq!(parsed.mouse_dpi, 1600);
        assert_eq!(parsed.data_save_dir, r"D:\Aim");
        assert!((parsed.ui_font_scale - 1.25).abs() < 1e-4);
        assert!(parsed.include_official_history);
        assert!(!parsed.nav_collapsed);
        assert_eq!(effective_ui_mode(&parsed), AppUiMode::Professional);
    }

    #[test]
    fn test_build_steam_launch_option() {
        let exe = PathBuf::from(r"C:\Games\KovaaksTelemetry\kovaaks-telemetry.exe");
        assert_eq!(
            build_steam_launch_option(&exe),
            r#""C:\Games\KovaaksTelemetry\kovaaks-telemetry.exe" --launch %command%"#
        );
    }

    #[test]
    fn test_windows_start_menu_shortcut_path_resolution() {
        if let Some(p) = windows_start_menu_shortcut_path() {
            assert_eq!(
                p.file_name().and_then(|n| n.to_str()),
                Some(START_MENU_SHORTCUT_NAME)
            );
            let full = p.to_string_lossy();
            assert!(full.contains("Start Menu") && full.contains("Programs"));
        }
    }

    #[test]
    fn test_sync_hardware_profile_preserves_existing_sections_and_has_no_scores() {
        let save_dir = temp_dir_for_test("hw_sync");
        scaffold_ai_coach_workspace(&save_dir).expect("工作区初始化应成功");

        let profile_path = ai_coach_dir_for_save_dir(&save_dir)
            .join("memory")
            .join("player_profile.md");
        // 写入模拟既有基线与用户手写笔记
        let initial = "# 玩家档案\n\n## 1. 设备与灵敏度配置\n\n- 旧注释保留\n\n<!-- AUTO-ROUTE3-START -->\n| 场景 | 在靶率 |\n| SmoothBot | 58.2% |\n<!-- AUTO-ROUTE3-END -->\n\n## 2. 长期稳定特征与近期焦点\n\n- **稳定特征**：稳健。\n";
        fs::write(&profile_path, initial).unwrap();

        let settings = AppSettings {
            mouse_dpi: 800,
            horizontal_sens: 0.40,
            sens_scale: "valorant".to_string(),
            grip_style: "relaxed_claw".to_string(),
            mouse_model: "GPX2 (60g)".to_string(),
            mousepad_type: "balanced".to_string(),
            ..Default::default()
        };
        sync_hardware_profile_to_ai_coach(&save_dir, &settings, None).expect("同步硬件档案应成功");
        let synced = fs::read_to_string(&profile_path).unwrap();
        assert!(synced.contains("<!-- AUTO-HARDWARE-START -->"));
        assert!(synced.contains("800"));
        assert!(synced.contains("0.4000"));
        assert!(synced.contains("cm/360°"));
        assert!(synced.contains("GPX2 (60g)"));
        assert!(synced.contains("<!-- AUTO-ROUTE3-START -->"));
        assert!(synced.contains("SmoothBot | 58.2%"));
        assert!(synced.contains("稳定特征"));
        // 严格验证不混入任何主观评分字样
        assert!(!synced.contains("overall_score"));
        assert!(!synced.contains("tension_index"));
        assert!(!synced.contains("recommended_sens"));

        // 二次覆盖更新（换 DPI 与握法），验证平滑替换不重复
        let mut settings2 = settings.clone();
        settings2.mouse_dpi = 1600;
        settings2.grip_style = "fingertip".to_string();
        sync_hardware_profile_to_ai_coach(&save_dir, &settings2, None).expect("二次同步应成功");
        let synced2 = fs::read_to_string(&profile_path).unwrap();
        assert_eq!(synced2.matches("<!-- AUTO-HARDWARE-START -->").count(), 1);
        assert!(synced2.contains("1600"));
        assert!(synced2.contains("纯指握"));
        assert!(synced2.contains("SmoothBot | 58.2%"));

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn test_scaffold_ai_coach_workspace_creates_files_and_preserves_memory() {
        let save_dir = temp_dir_for_test("scaffold");
        let rep1 = scaffold_ai_coach_workspace(&save_dir).expect("首次生成应成功");
        let coach_dir = ai_coach_dir_for_save_dir(&save_dir);
        assert_eq!(coach_dir.file_name().unwrap().to_str().unwrap(), "AI Coach");
        assert_eq!(rep1.ai_coach_dir, coach_dir);
        let assert_template = |name: &str, template: &str| {
            let path = coach_dir.join(name);
            assert!(path.is_file(), "缺少 {name}");
            let actual = fs::read_to_string(path).unwrap();
            assert_eq!(
                actual.replace("\r\n", "\n"),
                template.replace("\r\n", "\n"),
                "{name} 与内嵌模板不一致"
            );
        };
        for (name, template) in [
            ("AGENTS.md", TPL_AGENTS_MD),
            ("CLAUDE.md", TPL_CLAUDE_MD),
            ("DATA_SCHEMA.md", TPL_DATA_SCHEMA_MD),
            ("RESEARCH_PROTOCOL.md", TPL_RESEARCH_PROTOCOL_MD),
            ("ac_brief.py", TPL_AC_BRIEF_PY),
            ("training_goals.py", TPL_TRAINING_GOALS_PY),
            ("route3_evidence.py", TPL_ROUTE3_EVIDENCE_PY),
            ("route3_replay.py", TPL_ROUTE3_REPLAY_PY),
            ("route3_sensitivity.py", TPL_ROUTE3_SENSITIVITY_PY),
            ("kinematics.py", TPL_KINEMATICS_PY),
            ("perf_parser.py", TPL_PERF_PARSER_PY),
            ("sce_parser.py", TPL_SCE_PARSER_PY),
            ("sources.py", TPL_SOURCES_PY),
            ("recorder.py", TPL_RECORDER_PY),
            ("make-brief.bat", TPL_MAKE_BRIEF_BAT),
            ("recorder_ctl.bat", TPL_RECORDER_CTL_BAT),
        ] {
            assert_template(name, template);
        }

        // 二次生成应修复漂移的托管脚本，并原样保留用户状态与记忆。
        fs::write(coach_dir.join("ac_brief.py"), "# drifted runtime copy\n").unwrap();
        let user_files = [
            (
                "state/coach_state.json",
                r#"{"schema_version":1,"analyzed":{"a.json":{}}}"#,
            ),
            (
                "exported_sessions/manifest.json",
                r#"{"sessions":["a.json"]}"#,
            ),
            ("state/training_goals.json", r#"{"schema_version":999,"goals":[],"personal":"retain even if unknown"}"#),
            ("memory/coaching_log.md", "# 历史教练记录\n- kept"),
            ("memory/player_profile.md", "# 玩家档案\r\n- 纯指握\r\n"),
            ("memory/preferences.md", "# 用户手改\n- 要短回复"),
            ("memory/research_index.md", "# 旧研究\n证据"),
        ];
        for (name, content) in user_files {
            let path = coach_dir.join(name);
            assert!(path.is_file(), "缺少 {name}");
            fs::write(path, content).unwrap();
        }

        let private_paths = ["research/findings/old.md", "research/scripts/check.py", "research/archive/old.json", ".state.json", "data/runs/old.krun.gz"];
        for name in private_paths { fs::write(coach_dir.join(name), b"legacy bytes\xff").unwrap(); }
        let raw = sessions_dir_for_save_dir(&save_dir).join("raw.json");
        fs::write(&raw, b"raw telemetry").unwrap();
        let rep2 = scaffold_ai_coach_workspace(&save_dir).expect("二次生成应成功");
        for name in private_paths { assert_eq!(fs::read(coach_dir.join(name)).unwrap(), b"legacy bytes\xff"); }
        assert_eq!(fs::read(raw).unwrap(), b"raw telemetry");
        assert!(rep2.preserved_files.contains(&"AGENTS.md".to_string()));
        assert!(rep2.updated_files.contains(&"ac_brief.py".to_string()));
        assert_template("ac_brief.py", TPL_AC_BRIEF_PY);
        assert!(fs::read_dir(coach_dir.join("template_backups")).unwrap().any(|e|
            fs::read(e.unwrap().path()).unwrap() == b"# drifted runtime copy\n"));
        for (name, content) in user_files {
            assert!(
                rep2.preserved_files.iter().any(|file| file == name),
                "{name}"
            );
            assert_eq!(
                fs::read_to_string(coach_dir.join(name)).unwrap(),
                content,
                "{name}"
            );
        }

        let checks = inspect_ai_coach_workspace(&save_dir);
        assert!(checks.iter().all(|(_, ok)| *ok));

        let _ = fs::remove_dir_all(&save_dir);
    }

    #[test]
    fn test_accent_presets_unified_heatmap_and_neutral_wording() {
        let forbidden = ["苹果", "apple", "macos", "instruments", "fitness"];
        for p in AccentPreset::ALL {
            assert!(
                p.hybrid_charts(),
                "预设 {:?} 应启用高辨识度热力配色",
                p
            );
            for text in [
                p.label_i18n(true),
                p.label_i18n(false),
                p.hint_i18n(true),
                p.hint_i18n(false),
            ] {
                let lower = text.to_lowercase();
                for word in forbidden {
                    assert!(
                        !lower.contains(word),
                        "预设 {:?} 文案 {:?} 不应包含避嫌词 {:?}",
                        p,
                        text,
                        word
                    );
                }
            }
        }

        // 历史 serde key 反序列化兼容性验证
        for (raw, expected) in [
            ("\"apple_blue\"", AccentPreset::AppleBlue),
            ("\"fitness_ice\"", AccentPreset::FitnessIce),
            ("\"hybrid_pro\"", AccentPreset::HybridPro),
            ("\"ember_orange\"", AccentPreset::EmberOrange),
            ("\"custom\"", AccentPreset::Custom),
        ] {
            let parsed: AccentPreset = serde_json::from_str(raw).expect("旧配置 key 应可反序列化");
            assert_eq!(parsed, expected);
        }
    }

    #[test]
    fn test_should_auto_open_onboarding_rules() {
        let mut s = AppSettings::default();
        // 全新安装（无配置文件且无历史对局）应自动弹出引导
        assert!(should_auto_open_onboarding(&s, false, 0));
        // 老用户已有历史对局，即使无配置文件也不强行弹出
        assert!(!should_auto_open_onboarding(&s, false, 3));
        // 配置文件存在但既未选保存目录也未填 DPI 且无历史对局 -> 弹出
        assert!(should_auto_open_onboarding(&s, true, 0));
        // 已有保存目录或 DPI 则不自动打扰
        s.mouse_dpi = 800;
        assert!(!should_auto_open_onboarding(&s, true, 0));
        // 明确标记已完成后永不自动弹出
        s.mouse_dpi = 0;
        s.onboarding_completed = true;
        assert!(!should_auto_open_onboarding(&s, false, 0));
        assert!(!should_auto_open_onboarding(&s, true, 0));
    }

    #[test]
    fn test_build_autostart_monitor_command_and_legacy_serde() {
        let exe = PathBuf::from(r"C:\Games\KovaaksTelemetry\kovaaks-telemetry.exe");
        assert_eq!(
            build_autostart_monitor_command(&exe),
            r#""C:\Games\KovaaksTelemetry\kovaaks-telemetry.exe" --monitor"#
        );
        let reg_out = r#"    KovaaksTelemetryCoach    REG_SZ    "c:\games\kovaakstelemetry\kovaaks-telemetry.exe" --monitor"#;
        assert!(autostart_registry_matches_exe(reg_out, &exe));

        // 缺少 onboarding_completed / ui_font_scale 的旧配置文件必须可反序列化并安全回退默认值
        let legacy: AppSettings = serde_json::from_str(r#"{"mouse_dpi":1600}"#).unwrap();
        assert_eq!(legacy.mouse_dpi, 1600);
        assert!(!legacy.onboarding_completed);
        assert_eq!(effective_ui_font_scale(&legacy), DEFAULT_UI_FONT_SCALE);
    }

    #[test]
    fn history_shell_preserves_wide_drawer_preference_in_legacy_settings() {
        let mut settings: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(!settings.history_right_drawer_collapsed);
        settings.history_right_drawer_collapsed = true;
        let saved = serde_json::to_string(&settings).unwrap();
        let restored: AppSettings = serde_json::from_str(&saved).unwrap();
        assert!(restored.history_right_drawer_collapsed);
        assert!(!restored.nav_collapsed);
    }

    #[test]
    fn legacy_animations_default_and_explicit_opt_out() {
        let legacy: AppSettings = serde_json::from_str(r#"{"mouse_dpi":800}"#).unwrap();
        assert!(legacy.enable_animations && AppSettings::default().enable_animations);
        let off = AppSettings { enable_animations: false, ..legacy };
        let saved = serde_json::to_string(&off).unwrap();
        assert!(!serde_json::from_str::<AppSettings>(&saved).unwrap().enable_animations);
    }

    #[test]
    fn f1_settings_legacy_defaults_aliases_normalization_and_export_isolation() {
        let legacy: AppSettings = serde_json::from_str(r#"{"mouse_dpi":800}"#).unwrap();
        assert_eq!(legacy.f1_sector_bar_mode, F1SectorBarMode::Expand);
        assert_eq!(legacy.f1_reveal_trigger, F1RevealTrigger::FirstTime);
        assert!((legacy.f1_roll_secs - 0.20).abs() < 1e-6);
        assert!((legacy.f1_hold_secs - 0.55).abs() < 1e-6);

        // 兼容 snake_case 与 PascalCase 别名
        for (raw_mode, expected) in [
            (r#""expand""#, F1SectorBarMode::Expand),
            (r#""Expand""#, F1SectorBarMode::Expand),
            (r#""fixed_equal""#, F1SectorBarMode::FixedEqual),
            (r#""FixedEqual""#, F1SectorBarMode::FixedEqual),
        ] {
            assert_eq!(serde_json::from_str::<F1SectorBarMode>(raw_mode).unwrap(), expected);
        }
        for (raw_trig, expected) in [
            (r#""off""#, F1RevealTrigger::Off),
            (r#""Off""#, F1RevealTrigger::Off),
            (r#""first_time""#, F1RevealTrigger::FirstTime),
            (r#""FirstTime""#, F1RevealTrigger::FirstTime),
            (r#""pb_only""#, F1RevealTrigger::PbOnly),
            (r#""PbOnly""#, F1RevealTrigger::PbOnly),
            (r#""always""#, F1RevealTrigger::Always),
            (r#""Always""#, F1RevealTrigger::Always),
        ] {
            assert_eq!(serde_json::from_str::<F1RevealTrigger>(raw_trig).unwrap(), expected);
            let round = serde_json::to_string(&expected).unwrap();
            assert_eq!(serde_json::from_str::<F1RevealTrigger>(&round).unwrap(), expected);
        }

        // 规范化边界
        assert_eq!(normalize_f1_roll_secs(f32::NAN), DEFAULT_F1_ROLL_SECS);
        assert_eq!(normalize_f1_roll_secs(0.0), DEFAULT_F1_ROLL_SECS);
        assert_eq!(normalize_f1_roll_secs(-1.0), DEFAULT_F1_ROLL_SECS);
        assert_eq!(normalize_f1_roll_secs(0.01), MIN_F1_ROLL_SECS);
        assert_eq!(normalize_f1_roll_secs(5.0), MAX_F1_ROLL_SECS);
        assert_eq!(normalize_f1_hold_secs(f32::NAN), DEFAULT_F1_HOLD_SECS);
        assert_eq!(normalize_f1_hold_secs(0.0), DEFAULT_F1_HOLD_SECS);
        assert_eq!(normalize_f1_hold_secs(-1.0), DEFAULT_F1_HOLD_SECS);
        assert_eq!(normalize_f1_hold_secs(0.05), MIN_F1_HOLD_SECS);
        assert_eq!(normalize_f1_hold_secs(5.0), MAX_F1_HOLD_SECS);

        // 导出隔离检查：报告 JSON 与 AI 灵敏度数据包不得包含任何 f1_* 字段
        let report_json = serde_json::to_string(&crate::types::AiCoachSessionReport::default()).unwrap();
        assert!(!report_json.contains("f1_"), "export report must not contain f1_* keys");
        let hw = crate::gui::sens_lab::HardwareContextExport {
            target_game_profile: "valorant".into(),
            sens_scale_name: "Valorant".into(),
            dpi: 1600,
            grip_style: "claw".into(),
            mouse_model: "test".into(),
            mousepad: "cloth".into(),
            scenario_scope: "all".into(),
            current_in_game_sens: Some(0.25),
            effective_fov_deg: None,
            current_cm_per_360: 32.6,
            weakest_octant_summary: String::new(),
        };
        let packet = crate::gui::sens_lab::build_objective_ai_sensitivity_packet(&hw, &[]);
        assert!(!packet.contains("f1_"), "objective sensitivity packet must not contain f1_* keys");
    }

    #[test]
    fn test_ui_font_scale_normalization_and_roundtrip() {
        assert_eq!(normalize_ui_font_scale(0.0), 1.0);
        assert_eq!(normalize_ui_font_scale(-1.0), 1.0);
        assert_eq!(normalize_ui_font_scale(f32::NAN), 1.0);
        assert_eq!(normalize_ui_font_scale(0.20), MIN_UI_FONT_SCALE);
        assert_eq!(normalize_ui_font_scale(3.50), MAX_UI_FONT_SCALE);
        assert_eq!(normalize_ui_font_scale(1.246), 1.25);

        let root = std::env::temp_dir().join("kovaaks_font_scale_roundtrip_test");
        let _ = fs::remove_dir_all(&root);
        let s = AppSettings {
            ui_font_scale: 1.25,
            ..Default::default()
        };
        save_app_settings(&root, &s).unwrap();
        let loaded = load_app_settings(&root);
        assert!((effective_ui_font_scale(&loaded) - 1.25).abs() < 1e-4);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_ai_coach_badge_settings_legacy_roundtrip_and_watermark() {
        let legacy: AppSettings = serde_json::from_str(r#"{"mouse_dpi":800}"#).unwrap();
        assert_eq!(legacy.ai_coach_badge_seen_ms, 0);

        assert_eq!(compute_badge_clear_watermark_ms(0, 0), 1);
        assert_eq!(compute_badge_clear_watermark_ms(1000, 2000), 2000);
        assert_eq!(compute_badge_clear_watermark_ms(3000, 2000), 3000);

        let root = temp_dir_for_test("ai_coach_badge");
        let s = AppSettings {
            ai_coach_badge_seen_ms: 1_795_891_200_000,
            ..Default::default()
        };
        save_app_settings(&root, &s).unwrap();
        let loaded = load_app_settings(&root);
        assert_eq!(loaded.ai_coach_badge_seen_ms, 1_795_891_200_000);
        let _ = fs::remove_dir_all(&root);
    }
}
