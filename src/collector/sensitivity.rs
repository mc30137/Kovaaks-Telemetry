//! KovaaK's 本地灵敏度自动读取、`cm/360°` 物理换算与实测 Yaw 增益线性回归（`src/collector/sensitivity.rs`）。
//!
//! 仅记录与计算纯客观物理参数（`dpi`、`horizontal_sens`、`sens_scale`、`cm_per_360`、`empirical_cm_per_360`），
//! 不产生任何主观评分或调参建议；供遥测会话元数据注入、灵敏度实验室与桌面端设置联动使用。

use crate::collector::perf_watcher::detect_kovaaks_game_dir;
use crate::types::WorldFrameSnapshot;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// 游戏灵敏度换算比例枚举（全量拆分独立选项；系数严格对齐 KovaaK's 官方 `FovSensConfig.json`）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SensScale {
    /// 通用物理距离：鼠标在鼠标垫上水平移动多少厘米旋转 360°
    CmPer360,
    /// 通用物理距离：英寸 / 360°
    InPer360,
    /// 通用物理计数：每旋转 360° 所需鼠标原始 counts
    CountsPer360,
    /// Valorant (`0.07` deg/count)
    Valorant,
    /// Counter-Strike 2 / CS:GO (`0.022` deg/count)
    CounterStrike,
    /// Apex Legends (`0.022` deg/count)
    ApexLegends,
    /// Quake / Source 引擎 (`0.022` deg/count)
    QuakeSource,
    /// Quake Champions (`0.022` deg/count)
    QuakeChampions,
    /// Overwatch 2 (`0.0066` deg/count)
    Overwatch,
    /// Call of Duty (`0.0066` deg/count)
    CallOfDuty,
    /// Destiny 2 (`0.0066` deg/count)
    Destiny2,
    /// Rainbow Six Siege (`0.018 / π ≈ 0.00572957795` deg/count)
    RainbowSix,
    /// Reflex Arena (`0.018 / π ≈ 0.00572957795` deg/count)
    ReflexArena,
    /// 卡拉彼丘 Strinova (`0.01388194363` deg/count，来自 KovaaK's 官方 `FovSensConfig.json`)
    Strinova,
    /// 三角洲行动 Delta Force (`0.03` deg/count，来自 `FovSensConfig.json`)
    DeltaForce,
    /// THE FINALS (`0.001` deg/count，来自 `FovSensConfig.json`)
    TheFinals,
    /// 漫威争锋 Marvel Rivals (`0.0175` deg/count，来自 `FovSensConfig.json`)
    MarvelRivals,
    /// Deadlock (`0.044` deg/count，来自 `FovSensConfig.json`)
    Deadlock,
    /// 界外狂潮 FragPunk (`0.05555` deg/count，来自 `FovSensConfig.json`)
    FragPunk,
    /// Fortnite (`0.005555` deg/count，来自 `FovSensConfig.json`)
    Fortnite,
    /// Halo Infinite (`0.022222` deg/count，来自 `FovSensConfig.json`)
    Halo,
    /// Rust (`0.1125` deg/count，来自 `FovSensConfig.json`)
    Rust,
    /// Hunt: Showdown (`0.0429718162181364` deg/count，来自 `FovSensConfig.json`)
    HuntShowdown,
    /// Diabotical (`1/60` deg/count，来自 `FovSensConfig.json`)
    Diabotical,
    /// Battalion 1944 (`0.017501` deg/count，来自 `FovSensConfig.json`)
    Battalion,
    /// Unreal Engine 4 默认比例 (`0.07` deg/count，来自 `FovSensConfig.json`)
    Ue4,
    /// Gundam Evolution (`0.0003888500001` deg/count，来自 `FovSensConfig.json`)
    GundamEvolution,
    /// Roblox (`1.01061008` deg/count，来自 `FovSensConfig.json`)
    Roblox,
    /// Roblox Arsenal (`0.375` deg/count，来自 `FovSensConfig.json`)
    RobloxArsenal,
    /// Battlefield V / 1 / Hardline（仿射：`deg/count = sens * 0.0034377486 + 0.011459162`）
    BattlefieldV,
    /// Battlefield 6（仿射：`deg/count = sens * 0.0017362342283 + 0.002314981532`）
    Battlefield6,
    /// GTA 5（仿射：`deg/count = sens * 0.005446 + 0.032809`）
    Gta5,
    /// PUBG（FOV 联动：`deg/count = 0.00005555 * 10^(sens / 50) * FOV`）
    Pubg,
    /// Splitgate（FOV 联动：`deg/count = sens * 0.104156 * FOV * 0.001`）
    Splitgate,
    /// Paladins（FOV 联动：`deg/count = sens * 0.091176 * FOV * 0.001`）
    Paladins,
    Unknown,
}

impl SensScale {
    /// 全部 35 项独立可选比例列表（通用物理单位置顶/置底，中间 32 款游戏按英文显示名首字母 A–Z 排序；严格对齐 KovaaK's 官方 `FovSensConfig.json`）
    pub const ALL_SELECTABLE: [SensScale; 35] = [
        SensScale::CmPer360,
        SensScale::ApexLegends,
        SensScale::Battalion,
        SensScale::Battlefield6,
        SensScale::BattlefieldV,
        SensScale::CallOfDuty,
        SensScale::CounterStrike,
        SensScale::Deadlock,
        SensScale::DeltaForce,
        SensScale::Destiny2,
        SensScale::Diabotical,
        SensScale::Fortnite,
        SensScale::FragPunk,
        SensScale::Gta5,
        SensScale::GundamEvolution,
        SensScale::Halo,
        SensScale::HuntShowdown,
        SensScale::MarvelRivals,
        SensScale::Overwatch,
        SensScale::Paladins,
        SensScale::Pubg,
        SensScale::QuakeSource,
        SensScale::QuakeChampions,
        SensScale::RainbowSix,
        SensScale::ReflexArena,
        SensScale::Roblox,
        SensScale::RobloxArsenal,
        SensScale::Rust,
        SensScale::Splitgate,
        SensScale::Strinova,
        SensScale::TheFinals,
        SensScale::Ue4,
        SensScale::Valorant,
        SensScale::InPer360,
        SensScale::CountsPer360,
    ];

    /// 从配置或 `PrimaryUserSettings.json` / `weaponsettings.ini` 文本解析标准比例枚举
    pub fn from_config_str(raw: &str) -> Self {
        let trimmed = raw.trim();
        let s = trimmed.to_ascii_lowercase();
        if s == "cm360" || (s.contains("cm") && s.contains("360")) {
            Self::CmPer360
        } else if s == "in360" || (s.contains("in") && s.contains("360")) {
            Self::InPer360
        } else if s == "counts360" || (s.contains("count") && s.contains("360")) {
            Self::CountsPer360
        } else if s.contains("valorant") || s == "val" {
            Self::Valorant
        } else if s.contains("apex") {
            Self::ApexLegends
        } else if s == "quake_champions" || (s.contains("quake") && s.contains("champion")) {
            Self::QuakeChampions
        } else if s.contains("quake") || s == "source" {
            Self::QuakeSource
        } else if s.contains("overwatch") || s == "ow" || s == "ow2" {
            Self::Overwatch
        } else if s.contains("call of duty") || s == "cod" {
            Self::CallOfDuty
        } else if s.contains("destiny") {
            Self::Destiny2
        } else if s.contains("rainbow") || s == "r6" || s.contains("siege") {
            Self::RainbowSix
        } else if s.contains("reflex") {
            Self::ReflexArena
        } else if s.contains("strinova") || s.contains("calabi") || trimmed.contains("卡拉彼丘") {
            Self::Strinova
        } else if s.contains("delta") || trimmed.contains("三角洲") {
            Self::DeltaForce
        } else if s.contains("finals") {
            Self::TheFinals
        } else if s.contains("marvel") || trimmed.contains("漫威") {
            Self::MarvelRivals
        } else if s.contains("deadlock") {
            Self::Deadlock
        } else if s.contains("fragpunk") || trimmed.contains("界外狂潮") {
            Self::FragPunk
        } else if s.contains("fortnite") {
            Self::Fortnite
        } else if s.contains("halo") {
            Self::Halo
        } else if s == "rust" || s.starts_with("rust ") {
            Self::Rust
        } else if s.contains("hunt") {
            Self::HuntShowdown
        } else if s.contains("diabotical") {
            Self::Diabotical
        } else if s.contains("batallion") || s.contains("battalion") {
            Self::Battalion
        } else if s == "ue4" || s.contains("unreal") {
            Self::Ue4
        } else if s.contains("gundam") {
            Self::GundamEvolution
        } else if s == "roblox_arsenal" || s.contains("arsenal") {
            Self::RobloxArsenal
        } else if s.contains("roblox") {
            Self::Roblox
        } else if s == "bf6" || s.contains("battlefield 6") {
            Self::Battlefield6
        } else if s == "bfv" || s.contains("battlefield") {
            Self::BattlefieldV
        } else if s.contains("gta") {
            Self::Gta5
        } else if s.contains("pubg") {
            Self::Pubg
        } else if s.contains("splitgate") {
            Self::Splitgate
        } else if s.contains("paladins") {
            Self::Paladins
        } else if s.contains("counter") || s.starts_with("cs") {
            Self::CounterStrike
        } else {
            Self::Unknown
        }
    }

    /// 转换为与 `AppSettings.sens_scale` 兼容的标准字符串键
    pub fn as_key(self) -> &'static str {
        match self {
            Self::CmPer360 => "cm360",
            Self::InPer360 => "in360",
            Self::CountsPer360 => "counts360",
            Self::Valorant => "valorant",
            Self::CounterStrike => "cs2",
            Self::ApexLegends => "apex",
            Self::QuakeSource => "quake",
            Self::QuakeChampions => "quake_champions",
            Self::Overwatch => "ow2",
            Self::CallOfDuty => "cod",
            Self::Destiny2 => "destiny2",
            Self::RainbowSix => "r6",
            Self::ReflexArena => "reflex",
            Self::Strinova => "strinova",
            Self::DeltaForce => "delta_force",
            Self::TheFinals => "the_finals",
            Self::MarvelRivals => "marvel_rivals",
            Self::Deadlock => "deadlock",
            Self::FragPunk => "fragpunk",
            Self::Fortnite => "fortnite",
            Self::Halo => "halo",
            Self::Rust => "rust",
            Self::HuntShowdown => "hunt",
            Self::Diabotical => "diabotical",
            Self::Battalion => "battalion",
            Self::Ue4 => "ue4",
            Self::GundamEvolution => "gundam",
            Self::Roblox => "roblox",
            Self::RobloxArsenal => "roblox_arsenal",
            Self::BattlefieldV => "bfv",
            Self::Battlefield6 => "bf6",
            Self::Gta5 => "gta5",
            Self::Pubg => "pubg",
            Self::Splitgate => "splitgate",
            Self::Paladins => "paladins",
            Self::Unknown => "cs2",
        }
    }

    /// 界面展示名称（单游戏独立命名，不合并多个游戏）
    pub fn display_name(self) -> &'static str {
        match self {
            Self::CmPer360 => "cm/360°（通用物理灵敏度）",
            Self::InPer360 => "in/360°",
            Self::CountsPer360 => "counts/360°",
            Self::Valorant => "Valorant",
            Self::CounterStrike => "Counter-Strike 2 / CS:GO",
            Self::ApexLegends => "Apex Legends",
            Self::QuakeSource => "Quake / Source",
            Self::QuakeChampions => "Quake Champions",
            Self::Overwatch => "Overwatch 2",
            Self::CallOfDuty => "Call of Duty",
            Self::Destiny2 => "Destiny 2",
            Self::RainbowSix => "Rainbow Six Siege",
            Self::ReflexArena => "Reflex Arena",
            Self::Strinova => "Strinova (卡拉彼丘)",
            Self::DeltaForce => "Delta Force (三角洲行动)",
            Self::TheFinals => "THE FINALS",
            Self::MarvelRivals => "Marvel Rivals (漫威争锋)",
            Self::Deadlock => "Deadlock",
            Self::FragPunk => "FragPunk (界外狂潮)",
            Self::Fortnite => "Fortnite",
            Self::Halo => "Halo Infinite",
            Self::Rust => "Rust",
            Self::HuntShowdown => "Hunt: Showdown",
            Self::Diabotical => "Diabotical",
            Self::Battalion => "Battalion 1944",
            Self::Ue4 => "UE4 (Unreal Engine 4)",
            Self::GundamEvolution => "Gundam Evolution",
            Self::Roblox => "Roblox",
            Self::RobloxArsenal => "Roblox Arsenal",
            Self::BattlefieldV => "Battlefield V / 1 / Hardline",
            Self::Battlefield6 => "Battlefield 6",
            Self::Gta5 => "GTA 5",
            Self::Pubg => "PUBG",
            Self::Splitgate => "Splitgate",
            Self::Paladins => "Paladins",
            Self::Unknown => "Counter-Strike 2 / CS:GO",
        }
    }

    /// 是否需要水平 FOV（16:9）参与灵敏度换算
    pub fn requires_fov(self) -> bool {
        matches!(self, Self::Pubg | Self::Splitgate | Self::Paladins)
    }

    /// 需要 FOV 联动的比例对应的默认 16:9 水平 FOV（°）
    pub fn default_fov(self) -> Option<f64> {
        match self {
            Self::Pubg => Some(90.0),
            Self::Splitgate => Some(103.0),
            Self::Paladins => Some(100.0),
            _ => None,
        }
    }

    /// 是否允许 `0.0` 作为合法游戏内灵敏度（仿射截距项非零或指数映射）
    pub fn allows_zero_sens(self) -> bool {
        matches!(
            self,
            Self::BattlefieldV | Self::Battlefield6 | Self::Gta5 | Self::Pubg
        )
    }

    /// 是否为通用物理距离/计数单位（而非游戏内滑块数字）
    pub fn is_physical_unit(self) -> bool {
        matches!(self, Self::CmPer360 | Self::InPer360 | Self::CountsPer360)
    }

    /// 每 count 偏航角系数（单位：度 / count，仅适用于纯线性视角引擎；严格对应 KovaaK's 官方 `FovSensConfig.json`）
    pub fn yaw_deg_per_count(self) -> Option<f64> {
        match self {
            Self::Valorant | Self::Ue4 => Some(0.07),
            Self::CounterStrike | Self::ApexLegends | Self::QuakeSource | Self::QuakeChampions => {
                Some(0.022)
            }
            Self::Overwatch | Self::CallOfDuty | Self::Destiny2 => Some(0.0066),
            Self::RainbowSix | Self::ReflexArena => Some(0.018 / std::f64::consts::PI),
            Self::Strinova => Some(0.01388194363),
            Self::DeltaForce => Some(0.03),
            Self::TheFinals => Some(0.001),
            Self::MarvelRivals => Some(0.0175),
            Self::Deadlock => Some(0.044),
            Self::FragPunk => Some(0.05555),
            Self::Fortnite => Some(0.005555),
            Self::Halo => Some(0.022222),
            Self::Rust => Some(0.1125),
            Self::HuntShowdown => Some(0.0429718162181364),
            Self::Diabotical => Some(1.0 / 60.0),
            Self::Battalion => Some(0.017501),
            Self::GundamEvolution => Some(0.0003888500001),
            Self::Roblox => Some(1.01061008),
            Self::RobloxArsenal => Some(0.375),
            Self::CmPer360
            | Self::InPer360
            | Self::CountsPer360
            | Self::BattlefieldV
            | Self::Battlefield6
            | Self::Gta5
            | Self::Pubg
            | Self::Splitgate
            | Self::Paladins
            | Self::Unknown => None,
        }
    }

    /// 仿射线性引擎的 `(斜率 a, 截距 b)`，满足 `deg_per_count = sens * a + b`
    pub fn affine_yaw(self) -> Option<(f64, f64)> {
        match self {
            Self::BattlefieldV => Some((0.0034377486, 0.011459162)),
            Self::Battlefield6 => Some((0.0017362342283, 0.002314981532)),
            Self::Gta5 => Some((0.005446, 0.032809)),
            _ => None,
        }
    }
}

/// 将游戏内灵敏度、DPI 与 FOV 转换为物理 `cm/360°`（高精度 `f64` 版本，覆盖线性、仿射与 FOV 联动游戏）
pub fn to_cm_per_360_with_fov(scale: SensScale, sens: f64, dpi: f64, fov: f64) -> Option<f64> {
    if !sens.is_finite() || sens < 0.0 || (!scale.allows_zero_sens() && sens == 0.0) {
        return None;
    }
    match scale {
        SensScale::CmPer360 => Some(sens),
        SensScale::InPer360 => Some(sens * 2.54),
        SensScale::CountsPer360 => {
            if !dpi.is_finite() || dpi <= 0.0 {
                return None;
            }
            let cm = (sens / dpi) * 2.54;
            (cm.is_finite() && cm > 0.0).then_some(cm)
        }
        _ => {
            if !dpi.is_finite() || dpi <= 0.0 {
                return None;
            }
            let deg_per_count = if let Some(yaw) = scale.yaw_deg_per_count() {
                sens * yaw
            } else if let Some((a, b)) = scale.affine_yaw() {
                sens * a + b
            } else {
                let eff_fov = if fov.is_finite() && fov > 0.0 {
                    fov
                } else {
                    scale.default_fov()?
                };
                match scale {
                    SensScale::Splitgate => sens * 0.104156 * eff_fov * 0.001,
                    SensScale::Paladins => sens * 0.091176 * eff_fov * 0.001,
                    SensScale::Pubg => 0.00005555 * 10.0_f64.powf(sens / 50.0) * eff_fov,
                    _ => return None,
                }
            };
            if !deg_per_count.is_finite() || deg_per_count <= 0.0 {
                return None;
            }
            let counts_per_360 = 360.0 / deg_per_count;
            let cm = (counts_per_360 / dpi) * 2.54;
            (cm.is_finite() && cm > 0.0).then_some(cm)
        }
    }
}

/// 将目标物理 `cm/360°`、DPI 与 FOV 反算回目标游戏内灵敏度（高精度 `f64` 版本）
pub fn from_cm_per_360_with_fov(
    scale: SensScale,
    cm_per_360: f64,
    dpi: f64,
    fov: f64,
) -> Option<f64> {
    if !cm_per_360.is_finite() || cm_per_360 <= 0.0 {
        return None;
    }
    match scale {
        SensScale::CmPer360 => Some(cm_per_360),
        SensScale::InPer360 => Some(cm_per_360 / 2.54),
        SensScale::CountsPer360 => {
            if !dpi.is_finite() || dpi <= 0.0 {
                return None;
            }
            let counts = (cm_per_360 / 2.54) * dpi;
            (counts.is_finite() && counts > 0.0).then_some(counts)
        }
        _ => {
            if !dpi.is_finite() || dpi <= 0.0 {
                return None;
            }
            let counts_per_360 = (cm_per_360 / 2.54) * dpi;
            if !counts_per_360.is_finite() || counts_per_360 <= 0.0 {
                return None;
            }
            let deg_per_count = 360.0 / counts_per_360;
            if let Some(yaw) = scale.yaw_deg_per_count() {
                let sens = deg_per_count / yaw;
                return (sens.is_finite() && sens > 0.0).then_some(sens);
            }
            if let Some((a, b)) = scale.affine_yaw() {
                let raw = (deg_per_count - b) / a;
                if !raw.is_finite() {
                    return None;
                }
                if raw < -1e-6 {
                    return None;
                }
                return Some(raw.max(0.0));
            }
            let eff_fov = if fov.is_finite() && fov > 0.0 {
                fov
            } else {
                scale.default_fov()?
            };
            match scale {
                SensScale::Splitgate => {
                    let sens = deg_per_count / (0.104156 * eff_fov * 0.001);
                    (sens.is_finite() && sens > 0.0).then_some(sens)
                }
                SensScale::Paladins => {
                    let sens = deg_per_count / (0.091176 * eff_fov * 0.001);
                    (sens.is_finite() && sens > 0.0).then_some(sens)
                }
                SensScale::Pubg => {
                    let ratio = deg_per_count / (0.00005555 * eff_fov);
                    if !ratio.is_finite() || ratio <= 0.0 {
                        return None;
                    }
                    let raw = 50.0 * ratio.log10();
                    if !raw.is_finite() || raw < -1e-6 {
                        return None;
                    }
                    Some(raw.max(0.0))
                }
                _ => None,
            }
        }
    }
}

/// 将游戏内灵敏度与 DPI 转换为物理 `cm/360°`（高精度 `f64` 版本，供灵敏度实验室与测试使用）
pub fn to_cm_per_360(scale: SensScale, sens: f64, dpi: f64) -> Option<f64> {
    let default_fov = scale.default_fov().unwrap_or(103.0);
    to_cm_per_360_with_fov(scale, sens, dpi, default_fov)
}

/// 将目标物理 `cm/360°` 与 DPI 反算回目标游戏内灵敏度（高精度 `f64` 版本）
pub fn from_cm_per_360(scale: SensScale, cm_per_360: f64, dpi: f64) -> Option<f64> {
    let default_fov = scale.default_fov().unwrap_or(103.0);
    from_cm_per_360_with_fov(scale, cm_per_360, dpi, default_fov)
}

/// 对于存在最慢可达上限（`sens = 0.0`）的仿射/指数游戏，返回其最慢可达 `cm/360°`；其余游戏返回 `None`。
pub fn max_cm_per_360_for_scale(scale: SensScale, dpi: f64, fov: f64) -> Option<f64> {
    if !scale.allows_zero_sens() {
        return None;
    }
    to_cm_per_360_with_fov(scale, 0.0, dpi, fov)
}

/// 按比例特性格式化游戏内灵敏度展示文本（计数取整，物理/极低倍率保留 2 位，其余 4 位）。
pub fn format_sens_for_scale(scale: SensScale, sens: f64) -> String {
    match scale {
        SensScale::CountsPer360 => format!("{:.0}", sens),
        SensScale::CmPer360
        | SensScale::InPer360
        | SensScale::TheFinals
        | SensScale::GundamEvolution => format!("{:.2}", sens),
        _ => format!("{:.4}", sens),
    }
}

/// 由 1000Hz RawInput `ΔX` 与 500Hz 游戏内相机 `ΔYaw` 反推得到的实测灵敏度回归结果
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct EmpiricalYawRegression {
    /// 实测每 count 偏航角（°/count）
    pub deg_per_count: f64,
    /// 线性决定系数 R²（[0.0, 1.0]，越接近 1.0 表示鼠标输入越线性）
    pub r_squared: f64,
    /// 结合用户 DPI 换算得到的实测物理 `cm/360°`
    pub effective_cm_per_360: f64,
    /// 参与拟合的有效采样对数量
    pub sample_pairs: usize,
    /// 若样本充足（>= 80 对）且 R² < 0.94，则高度疑似开启了鼠标加速或非线性缩放
    pub accel_suspected: bool,
}

/// 无截距最小二乘线性回归：`ΔYaw ≈ k * ΔX`，反推真实物理 `cm/360°` 并自动检测鼠标加速
pub fn estimate_empirical_yaw_gain(
    dx_counts: &[f64],
    delta_yaw_degs: &[f64],
    dpi: f64,
) -> Option<EmpiricalYawRegression> {
    if dx_counts.len() != delta_yaw_degs.len() || dx_counts.is_empty() || !dpi.is_finite() || dpi <= 0.0 {
        return None;
    }
    let mut sum_xx = 0.0_f64;
    let mut sum_xy = 0.0_f64;
    let mut sum_yy = 0.0_f64;
    let mut valid_pairs = 0usize;

    for (&dx_raw, &dyaw_raw) in dx_counts.iter().zip(delta_yaw_degs.iter()) {
        let dx = dx_raw.abs();
        let dyaw = dyaw_raw.abs();
        // 过滤静止噪声与 360° 边界跳变/异常大跳变
        if dx >= 2.0 && dyaw > 0.001 && dyaw < 45.0 {
            sum_xx += dx * dx;
            sum_xy += dx * dyaw;
            sum_yy += dyaw * dyaw;
            valid_pairs += 1;
        }
    }

    if valid_pairs < 25 || sum_xx <= 1e-9 || sum_yy <= 1e-9 {
        return None;
    }

    let k_yaw = sum_xy / sum_xx;
    if !k_yaw.is_finite() || k_yaw <= 1e-6 {
        return None;
    }

    let r2 = ((sum_xy * sum_xy) / (sum_xx * sum_yy)).clamp(0.0, 1.0);
    let counts_per_360 = 360.0 / k_yaw;
    let effective_cm = (counts_per_360 / dpi) * 2.54;
    if !effective_cm.is_finite() || effective_cm <= 0.5 || effective_cm > 500.0 {
        return None;
    }

    Some(EmpiricalYawRegression {
        deg_per_count: k_yaw,
        r_squared: r2,
        effective_cm_per_360: effective_cm,
        sample_pairs: valid_pairs,
        accel_suspected: valid_pairs >= 80 && r2 < 0.94,
    })
}

/// 从单局 500Hz `WorldFrameSnapshot` 序列中提取相邻帧 `(mouse_dx, unwrapped_ΔYaw)`，
/// 反推当场实测有效 `cm/360°` 与线性度 `R²`（完全只读、零外部依赖）。
pub fn estimate_empirical_yaw_from_frames(
    frames: &[WorldFrameSnapshot],
    dpi: u32,
) -> Option<EmpiricalYawRegression> {
    estimate_axis_from_frames(frames, dpi, false)
}

/// Windows 鼠标向下为正，与游戏俯仰角符号相反。
pub fn estimate_empirical_pitch_from_frames(
    frames: &[WorldFrameSnapshot],
    dpi: u32,
) -> Option<EmpiricalYawRegression> {
    estimate_axis_from_frames(frames, dpi, true)
}

fn estimate_axis_from_frames(
    frames: &[WorldFrameSnapshot],
    dpi: u32,
    pitch: bool,
) -> Option<EmpiricalYawRegression> {
    if frames.len() < 40 || dpi == 0 {
        return None;
    }
    let mut dx_vec = Vec::with_capacity(frames.len() / 2);
    let mut dyaw_vec = Vec::with_capacity(frames.len() / 2);
    // 按 4 帧（~8ms）小窗口聚合以吸收 500Hz 内存轮询与 1000Hz RawInput 间的 ±1 帧相位抖动
    let stride = 4usize;
    let mut i = stride;
    while i < frames.len() {
        let prev = &frames[i - stride];
        let curr = &frames[i];
        let dt_ms = curr.timestamp_ms - prev.timestamp_ms;
        if dt_ms > 0.5 && dt_ms < 40.0 {
            let mut sum_dx = 0i64;
            for f in &frames[(i - stride + 1)..=i] {
                sum_dx += if pitch { f.mouse_dy } else { f.mouse_dx } as i64;
            }
            let mut dyaw = if pitch {
                prev.cam_rot[0] - curr.cam_rot[0]
            } else {
                curr.cam_rot[1] - prev.cam_rot[1]
            } as f64;
            // 处理 ±180° / 0~360° 偏航角卷绕
            if dyaw > 180.0 {
                dyaw -= 360.0;
            } else if dyaw < -180.0 {
                dyaw += 360.0;
            }
            if sum_dx.abs() >= 2 && dyaw.abs() > 0.001 && dyaw.abs() < 45.0 {
                // 过滤同窗方向相反的相位错位样本（正常单向拖动 ΔX 与 ΔYaw 同号）
                if (sum_dx as f64) * dyaw > 0.0 {
                    dx_vec.push(sum_dx as f64);
                    dyaw_vec.push(dyaw);
                }
            }
        }
        i += stride;
    }
    estimate_empirical_yaw_gain(&dx_vec, &dyaw_vec, dpi as f64)
}

/// 从 KovaaK's 本地 `PrimaryUserSettings.json` 或 `weaponsettings.ini` 解析得到的灵敏度配置
#[derive(Debug, Clone, PartialEq)]
pub struct DetectedKovaaksSens {
    pub horizontal_sens: f32,
    pub sens_scale: String,
    pub source_path: PathBuf,
    /// 从 `PrimaryUserSettings.json` 中自动读取到的 `EIntegerSettingId::DPI`（缺失时为 `None`）
    pub dpi: Option<u32>,
}

/// 将任意游戏/引擎灵敏度比例名称归一化为标准 key（单一数据源托管给 [`SensScale`]）
pub fn normalize_sens_scale(raw: &str) -> &'static str {
    SensScale::from_config_str(raw).as_key()
}

/// 灵敏度比例模板的界面可读名称
pub fn scale_display_name(scale: &str) -> &'static str {
    SensScale::from_config_str(scale).display_name()
}

/// 不同灵敏度比例在 `sens = 1.0` 时每个鼠标 count 对应的偏航角（度/count）。
/// `"cm360"` / `"in360"` 直接代表物理旋转距离，返回 `0.0`。
pub fn yaw_deg_per_count(scale: &str) -> f64 {
    SensScale::from_config_str(scale)
        .yaw_deg_per_count()
        .unwrap_or(0.0)
}

/// 根据 DPI、灵敏度数值、比例模板与 FOV 换算 `cm/360°`（无效输入返回 `None`）。
pub fn compute_cm_per_360_with_fov(dpi: u32, sens: f32, scale: &str, fov: f32) -> Option<f32> {
    if !sens.is_finite() || sens < 0.0 {
        return None;
    }
    let sc = SensScale::from_config_str(scale);
    let cm = to_cm_per_360_with_fov(sc, sens as f64, dpi as f64, fov as f64)?;
    Some(((cm * 100.0).round() / 100.0) as f32)
}

/// 根据 DPI、灵敏度数值与比例模板换算 `cm/360°`（无效输入返回 `None`）。
pub fn compute_cm_per_360(dpi: u32, sens: f32, scale: &str) -> Option<f32> {
    let sc = SensScale::from_config_str(scale);
    let default_fov = sc.default_fov().unwrap_or(103.0) as f32;
    compute_cm_per_360_with_fov(dpi, sens, scale, default_fov)
}

/// 由目标 `cm/360°`、DPI 与 FOV 反算对应游戏内灵敏度（无效输入返回 `None`）。
pub fn sens_from_cm_per_360_with_fov(dpi: u32, cm360: f32, scale: &str, fov: f32) -> Option<f32> {
    if !cm360.is_finite() || cm360 <= 0.0 {
        return None;
    }
    let sc = SensScale::from_config_str(scale);
    let sens = from_cm_per_360_with_fov(sc, cm360 as f64, dpi as f64, fov as f64)?;
    let decimals = match sc {
        SensScale::CountsPer360 => 1.0,
        SensScale::CmPer360
        | SensScale::InPer360
        | SensScale::TheFinals
        | SensScale::GundamEvolution => 100.0,
        _ => 10000.0,
    };
    Some(((sens * decimals).round() / decimals) as f32)
}

/// 由目标 `cm/360°` 与 DPI 反算对应游戏内灵敏度（无效输入返回 `None`）。
pub fn sens_from_cm_per_360(dpi: u32, cm360: f32, scale: &str) -> Option<f32> {
    let sc = SensScale::from_config_str(scale);
    let default_fov = sc.default_fov().unwrap_or(103.0) as f32;
    sens_from_cm_per_360_with_fov(dpi, cm360, scale, default_fov)
}

/// 从 KovaaK's `PrimaryUserSettings.json`（主设置）解析 `(XSens, normalized_SensScaleString, optional_DPI)`。
/// KovaaK's 在主设置保存时把当前灵敏度与 DPI 写入 `floatSettings["EFloatSettingId::XSens"]`、
/// `stringSettings["EStringSettingId::SensScaleString"]` 与 `integerSettings["EIntegerSettingId::DPI"]`。
pub fn parse_primary_user_settings_json_full(content: &str) -> Option<(f32, String, Option<u32>)> {
    let val: serde_json::Value = serde_json::from_str(content).ok()?;
    let xsens_f64 = val
        .get("floatSettings")?
        .get("EFloatSettingId::XSens")?
        .as_f64()?;
    if !xsens_f64.is_finite() || xsens_f64 < 0.0 {
        return None;
    }
    let rounded_sens = ((xsens_f64 * 10000.0).round() / 10000.0) as f32;
    let scale_raw = val
        .get("stringSettings")
        .and_then(|m| m.get("EStringSettingId::SensScaleString"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let scale = if scale_raw.trim().is_empty() {
        "cs2".to_string()
    } else {
        normalize_sens_scale(scale_raw).to_string()
    };
    // 仿射截距非零或指数映射的游戏（GTA5 / Battlefield / PUBG）允许 0 灵敏度作为合法值
    if rounded_sens == 0.0 && !SensScale::from_config_str(&scale).allows_zero_sens() {
        return None;
    }
    let dpi = val
        .get("integerSettings")
        .and_then(|m| m.get("EIntegerSettingId::DPI"))
        .and_then(|v| v.as_u64())
        .filter(|&d| (100..=32000).contains(&d))
        .map(|d| d as u32);
    Some((rounded_sens, scale, dpi))
}

/// 兼容旧签名：仅返回 `(XSens, normalized_SensScaleString)`
pub fn parse_primary_user_settings_json(content: &str) -> Option<(f32, String)> {
    parse_primary_user_settings_json_full(content).map(|(s, sc, _)| (s, sc))
}

/// 从 KovaaK's `weaponsettings.ini` 文本中解析 `(HorizontalSens, normalized_SensScale)`。
/// 优先识别 `OverrideSensScaleString`（新版 KovaaK's 主比例字段），缺失时回退至 `SensScale`。
pub fn parse_weaponsettings_ini(content: &str) -> Option<(f32, String)> {
    let mut horizontal_sens: Option<f32> = None;
    let mut sens_scale: Option<String> = None;
    let mut override_sens_scale: Option<String> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') || line.starts_with('[')
        {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.trim().trim_matches('"');
            if key.eq_ignore_ascii_case("HorizontalSens") {
                if let Ok(parsed) = val.parse::<f32>() {
                    if parsed.is_finite() && parsed >= 0.0 && horizontal_sens.is_none() {
                        horizontal_sens = Some(parsed);
                    }
                }
            } else if key.eq_ignore_ascii_case("OverrideSensScaleString")
                && !val.is_empty()
                && override_sens_scale.is_none()
            {
                override_sens_scale = Some(normalize_sens_scale(val).to_string());
            } else if key.eq_ignore_ascii_case("SensScale") && !val.is_empty() && sens_scale.is_none()
            {
                sens_scale = Some(normalize_sens_scale(val).to_string());
            }
        }
    }

    horizontal_sens.and_then(|s| {
        let scale = override_sens_scale
            .or(sens_scale)
            .unwrap_or_else(|| "valorant".to_string());
        // 仿射截距非零或指数映射的游戏（GTA5 / Battlefield / PUBG）允许 0 灵敏度作为合法值
        if s == 0.0 && !SensScale::from_config_str(&scale).allows_zero_sens() {
            return None;
        }
        Some((s, scale))
    })
}

fn push_candidate_dir(candidates: &mut Vec<PathBuf>, p: PathBuf) {
    if !candidates.contains(&p) {
        candidates.push(p);
    }
}

/// 自动探测本机 KovaaK's 真实生效灵敏度：
/// 1. 优先读取 `Saved/SaveGames/PrimaryUserSettings.json`（主设置真实生效的灵敏度与比例），按修改时间降序；
/// 2. 若未找到有效 `PrimaryUserSettings.json`，再回退至 `Saved/SaveGames/weaponsettings.ini`。
pub fn detect_kovaaks_sensitivity(game_dir: Option<&Path>) -> Option<DetectedKovaaksSens> {
    let mut savegames_dirs = Vec::new();

    if let Some(local_app) = std::env::var_os("LOCALAPPDATA") {
        push_candidate_dir(
            &mut savegames_dirs,
            PathBuf::from(local_app)
                .join("FPSAimTrainer")
                .join("Saved")
                .join("SaveGames"),
        );
    }

    let resolved_game_dir = game_dir
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::from)
        .or_else(detect_kovaaks_game_dir);

    if let Some(gd) = resolved_game_dir {
        push_candidate_dir(&mut savegames_dirs, gd.join("Saved").join("SaveGames"));
        push_candidate_dir(
            &mut savegames_dirs,
            gd.join("FPSAimTrainer").join("Saved").join("SaveGames"),
        );
    }

    // 优先级 1：PrimaryUserSettings.json（KovaaK's 主设置真实灵敏度与 SensScaleString）
    let mut primary_ranked: Vec<(SystemTime, PathBuf)> = Vec::new();
    for dir in &savegames_dirs {
        let path = dir.join("PrimaryUserSettings.json");
        if let Ok(meta) = fs::metadata(&path) {
            if meta.is_file() {
                let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                primary_ranked.push((mtime, path));
            }
        }
    }
    primary_ranked.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    for (_, path) in primary_ranked {
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Some((horizontal_sens, sens_scale, dpi)) =
                parse_primary_user_settings_json_full(&raw)
            {
                return Some(DetectedKovaaksSens {
                    horizontal_sens,
                    sens_scale,
                    source_path: path,
                    dpi,
                });
            }
        }
    }

    // 优先级 2（兜底）：weaponsettings.ini
    let mut ini_ranked: Vec<(SystemTime, PathBuf)> = Vec::new();
    for dir in &savegames_dirs {
        let path = dir.join("weaponsettings.ini");
        if let Ok(meta) = fs::metadata(&path) {
            if meta.is_file() {
                let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                ini_ranked.push((mtime, path));
            }
        }
    }
    ini_ranked.sort_by_key(|entry| std::cmp::Reverse(entry.0));

    for (_, path) in ini_ranked {
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Some((horizontal_sens, sens_scale)) = parse_weaponsettings_ini(&raw) {
                return Some(DetectedKovaaksSens {
                    horizontal_sens,
                    sens_scale,
                    source_path: path,
                    dpi: None,
                });
            }
        }
    }

    None
}


/// 从 KovaaK's 本地 `PrimaryUserSettings.json` 或 `Palette.ini` 只读解析出的用户场景视觉配色。
///
/// 当用户未在 KovaaK's 中自定义某项颜色或配置文件缺失时，对应字段自动采用 KovaaK's 经典灰蓝瓷砖房默认色。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedKovaaksPalette {
    /// 墙体主色 `[R, G, B]`（默认 KovaaK's 经典灰石墙 `[58, 66, 82]`）
    pub wall_rgb: [u8; 3],
    /// 地板主色 `[R, G, B]`（默认 KovaaK's 暗灰地面 `[38, 43, 54]`）
    pub floor_rgb: [u8; 3],
    /// 天花板/天空背景色 `[R, G, B]`（默认 `[18, 22, 30]`）
    pub sky_rgb: [u8; 3],
    /// 网格线/砖缝色 `[R, G, B]`（默认 `[88, 100, 122]`）
    pub grid_rgb: [u8; 3],
    /// 靶体颜色（若检测到 `EnemyBodyColor` 则记录，供可选联动）
    pub target_rgb: Option<[u8; 3]>,
    /// 是否真的从本机 KovaaK's 配置文件中读到了用户颜色（`false` 表示使用 KovaaK's 官方默认色）
    pub from_game_config: bool,
    /// 命中的配置文件路径描述
    pub source_label: String,
}

impl Default for DetectedKovaaksPalette {
    fn default() -> Self {
        Self {
            wall_rgb: [58, 66, 82],
            floor_rgb: [38, 43, 54],
            sky_rgb: [18, 22, 30],
            grid_rgb: [88, 100, 122],
            target_rgb: None,
            from_game_config: false,
            source_label: "KovaaK's Default Theme".to_string(),
        }
    }
}

/// 将任意 JSON 值或 INI 字符串解析为 sRGB `[u8; 3]`。
///
/// 兼容格式：
/// 1. UE4 `FLinearColor` / `FVector` JSON 对象：`{"R": 0.25, "G": 0.30, "B": 0.35}` 或 `{"X": ..., "Y": ..., "Z": ...}`；
/// 2. 浮点或整数数组：`[0.25, 0.3, 0.35]` 或 `[64, 76, 89]`；
/// 3. UE4 INI 括号文本：`"(R=0.250000,G=0.300000,B=0.350000,A=1.000000)"`；
/// 4. 十六进制颜色串：`"#3A4252"` 或 `"3A4252"`。
pub fn parse_flexible_rgb(val: &serde_json::Value) -> Option<[u8; 3]> {
    let to_byte = |f: f64| -> u8 {
        if !f.is_finite() {
            return 0;
        }
        // 若三个分量都在 0.0..=1.0 之间，按比例映射到 0..=255
        f.round().clamp(0.0, 255.0) as u8
    };
    let norms_to_rgb = |r: f64, g: f64, b: f64| -> Option<[u8; 3]> {
        if !r.is_finite() || !g.is_finite() || !b.is_finite() {
            return None;
        }
        if r <= 1.001 && g <= 1.001 && b <= 1.001 && (r > 0.0 || g > 0.0 || b > 0.0) {
            // 仅当最大值 <= 1.0 时视为归一化浮点颜色
            Some([
                (r.clamp(0.0, 1.0) * 255.0).round() as u8,
                (g.clamp(0.0, 1.0) * 255.0).round() as u8,
                (b.clamp(0.0, 1.0) * 255.0).round() as u8,
            ])
        } else {
            Some([to_byte(r), to_byte(g), to_byte(b)])
        }
    };

    match val {
        serde_json::Value::Object(map) => {
            let get_num = |keys: &[&str]| -> Option<f64> {
                for k in keys {
                    if let Some(v) = map.get(*k).and_then(|v| v.as_f64()) {
                        return Some(v);
                    }
                }
                None
            };
            let r = get_num(&["R", "r", "X", "x"])?;
            let g = get_num(&["G", "g", "Y", "y"])?;
            let b = get_num(&["B", "b", "Z", "z"])?;
            norms_to_rgb(r, g, b)
        }
        serde_json::Value::Array(arr) if arr.len() >= 3 => {
            let r = arr[0].as_f64()?;
            let g = arr[1].as_f64()?;
            let b = arr[2].as_f64()?;
            norms_to_rgb(r, g, b)
        }
        serde_json::Value::String(s) => parse_color_text_str(s),
        _ => None,
    }
}

/// 解析数值型 RGB 文本（`(R=...,G=...,B=...)` 或 `"r,g,b"`），返回原始数值。
fn parse_numeric_rgb_text(raw: &str) -> Option<(f64, f64, f64)> {
    let s = raw.trim().trim_matches('"');
    if s.is_empty() {
        return None;
    }
    let inner = s.trim_start_matches('(').trim_end_matches(')');
    let mut r_opt: Option<f64> = None;
    let mut g_opt: Option<f64> = None;
    let mut b_opt: Option<f64> = None;
    let mut plain_nums: Vec<f64> = Vec::new();

    for part in inner.split([',', ';']) {
        let p = part.trim();
        if let Some((k, v)) = p.split_once('=') {
            let key = k.trim().to_ascii_lowercase();
            if let Ok(num) = v.trim().parse::<f64>() {
                match key.as_str() {
                    "r" | "x" => r_opt = Some(num),
                    "g" | "y" => g_opt = Some(num),
                    "b" | "z" => b_opt = Some(num),
                    _ => {}
                }
            }
        } else if let Ok(num) = p.parse::<f64>() {
            plain_nums.push(num);
        }
    }

    match (r_opt, g_opt, b_opt) {
        (Some(r), Some(g), Some(b)) => Some((r, g, b)),
        _ if plain_nums.len() >= 3 => Some((plain_nums[0], plain_nums[1], plain_nums[2])),
        _ => None,
    }
}

/// 从 INI / 文本字符串解析 RGB 颜色（支持 `(R=...,G=...,B=...)`、`"r,g,b"` 与 `"#RRGGBB"`）
pub fn parse_color_text_str(raw: &str) -> Option<[u8; 3]> {
    let s = raw.trim().trim_matches('"');
    if s.is_empty() {
        return None;
    }
    let hex = s.strip_prefix('#').unwrap_or(s);
    if (hex.len() == 6 || hex.len() == 8) && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        return Some([r, g, b]);
    }

    let (r, g, b) = parse_numeric_rgb_text(s)?;

    if r <= 1.001 && g <= 1.001 && b <= 1.001 && (r > 0.0 || g > 0.0 || b > 0.0) {
        Some([
            (r.clamp(0.0, 1.0) * 255.0).round() as u8,
            (g.clamp(0.0, 1.0) * 255.0).round() as u8,
            (b.clamp(0.0, 1.0) * 255.0).round() as u8,
        ])
    } else {
        Some([
            r.round().clamp(0.0, 255.0) as u8,
            g.round().clamp(0.0, 255.0) as u8,
            b.round().clamp(0.0, 255.0) as u8,
        ])
    }
}

#[inline]
fn linear_to_srgb_u8(c: f64) -> u8 {
    let lin = c.clamp(0.0, 1.0);
    let srgb = if lin <= 0.0031308 {
        12.92 * lin
    } else {
        1.055 * lin.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0).round().clamp(0.0, 255.0) as u8
}

/// 解析 UE4 `vectorSettings`（`FLinearColor` 0.0..=1.0 线性空间）并转为 sRGB `[u8; 3]`。
fn parse_linear_vector_rgb(val: &serde_json::Value) -> Option<[u8; 3]> {
    let convert_lin = |r: f64, g: f64, b: f64| -> Option<[u8; 3]> {
        if !r.is_finite() || !g.is_finite() || !b.is_finite() {
            return None;
        }
        if r <= 1.001 && g <= 1.001 && b <= 1.001 {
            Some([linear_to_srgb_u8(r), linear_to_srgb_u8(g), linear_to_srgb_u8(b)])
        } else {
            Some([
                r.round().clamp(0.0, 255.0) as u8,
                g.round().clamp(0.0, 255.0) as u8,
                b.round().clamp(0.0, 255.0) as u8,
            ])
        }
    };
    match val {
        serde_json::Value::Object(map) => {
            let get_num = |keys: &[&str]| -> Option<f64> {
                for k in keys {
                    if let Some(v) = map.get(*k).and_then(|v| v.as_f64()) {
                        return Some(v);
                    }
                }
                None
            };
            let r = get_num(&["R", "r", "X", "x"])?;
            let g = get_num(&["G", "g", "Y", "y"])?;
            let b = get_num(&["B", "b", "Z", "z"])?;
            convert_lin(r, g, b)
        }
        serde_json::Value::Array(arr) if arr.len() >= 3 => {
            convert_lin(arr[0].as_f64()?, arr[1].as_f64()?, arr[2].as_f64()?)
        }
        serde_json::Value::String(s) => {
            let trimmed = s.trim().trim_matches('"');
            let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
            let is_hex =
                (hex.len() == 6 || hex.len() == 8) && hex.chars().all(|c| c.is_ascii_hexdigit());
            if is_hex {
                // 显式 `#RRGGBB` 已是 sRGB，不再做线性→sRGB 转换
                parse_color_text_str(trimmed)
            } else {
                // 浮点向量字符串（如 "0.5,0.5,0.5"）与对象/数组格式同为 FLinearColor，统一走线性转换
                let (r, g, b) = parse_numeric_rgb_text(trimmed)?;
                convert_lin(r, g, b)
            }
        }
        _ => None,
    }
}

/// 取 UE4 设置键的最终字段名（剥离 `EVectorSettingId::` / `EColorSettingId::` 等前缀）。
fn setting_key_leaf(key: &str) -> &str {
    let last = key.rsplit("::").next().unwrap_or(key);
    last.rsplit('.').next().unwrap_or(last).trim()
}

/// 布尔开关键精确匹配（兼容 UE 习惯的 `b` 前缀），防止 `...OnLookAt` 等派生键误命中。
fn matches_bool_setting_key(key: &str, name: &str) -> bool {
    let leaf = setting_key_leaf(key).to_ascii_lowercase();
    let target = name.to_ascii_lowercase();
    leaf == target
        || leaf
            .strip_prefix('b')
            .map(|rest| rest == target)
            .unwrap_or(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaletteField {
    Wall,
    Floor,
    SkyExplicit,
    SkyFallback,
    Target,
}

/// 判断配色键语义；`SkyColor` 是显式天空色，`Ceiling/Horizon/Zenith` 只作回退，防止覆盖显式值。
fn classify_palette_key(key: &str) -> Option<PaletteField> {
    let leaf = setting_key_leaf(key).to_ascii_lowercase();
    if leaf.contains("wall")
        && !leaf.contains("rough")
        && !leaf.contains("metal")
        && !leaf.contains("scale")
    {
        Some(PaletteField::Wall)
    } else if leaf.contains("floor") && !leaf.contains("rough") && !leaf.contains("metal") {
        Some(PaletteField::Floor)
    } else if leaf == "skycolor" {
        Some(PaletteField::SkyExplicit)
    } else if (leaf.contains("ceiling") || leaf.contains("horizon") || leaf.contains("zenith"))
        && !leaf.contains("curve")
    {
        Some(PaletteField::SkyFallback)
    } else if leaf == "enemybodycolor" {
        Some(PaletteField::Target)
    } else {
        None
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct PaletteHits {
    wall: bool,
    floor: bool,
    sky: bool,
    target: bool,
}

impl PaletteHits {
    fn has_non_target(self) -> bool {
        self.wall || self.floor || self.sky
    }
}

/// 应用一条已识别语义的配色，返回是否命中有效字段。
fn apply_palette_field(
    field: PaletteField,
    rgb: [u8; 3],
    palette: &mut DetectedKovaaksPalette,
    sky_explicit: &mut Option<[u8; 3]>,
    sky_fallback: &mut Option<[u8; 3]>,
) -> PaletteHits {
    let mut hits = PaletteHits::default();
    match field {
        PaletteField::Wall => {
            palette.wall_rgb = rgb;
            // 自动由墙体颜色派生协调的砖缝网格色
            palette.grid_rgb = [
                rgb[0].saturating_add(26),
                rgb[1].saturating_add(28),
                rgb[2].saturating_add(34),
            ];
            hits.wall = true;
        }
        PaletteField::Floor => {
            palette.floor_rgb = rgb;
            hits.floor = true;
        }
        PaletteField::SkyExplicit => {
            *sky_explicit = Some(rgb);
            hits.sky = true;
        }
        PaletteField::SkyFallback => {
            if sky_fallback.is_none() {
                *sky_fallback = Some(rgb);
            }
            hits.sky = true;
        }
        PaletteField::Target => {
            palette.target_rgb = Some(rgb);
            hits.target = true;
        }
    }
    hits
}

/// 从 `PrimaryUserSettings.json` 文本解析用户 KovaaK's 场景配色
pub fn parse_primary_user_settings_palette(content: &str) -> Option<DetectedKovaaksPalette> {
    let val: serde_json::Value = serde_json::from_str(content).ok()?;
    let obj = val.as_object()?;
    let mut pal = DetectedKovaaksPalette::default();
    let mut hits = PaletteHits::default();
    let mut sky_explicit: Option<[u8; 3]> = None;
    let mut sky_fallback: Option<[u8; 3]> = None;

    let mut allow_enemy_body_override = true;
    for bool_sec in ["booleanSettings", "mBooleanSettings", "BooleanSettings"] {
        if let Some(sec) = obj.get(bool_sec).and_then(|v| v.as_object()) {
            for (k, v) in sec {
                // 精确匹配开关名：`OverrideEnemyBodyColorOnLookAt` 等派生键不得关闭靶色
                if matches_bool_setting_key(k, "overrideenemybodycolor") {
                    if let Some(b) = v.as_bool() {
                        allow_enemy_body_override = b;
                    }
                }
            }
        }
    }

    // 先读 vectorSettings（FLinearColor → sRGB），再读 colorSettings（显式 sRGB SkyColor 优先于 CeilingColor）
    for section_key in ["vectorSettings", "mVectorSettings", "VectorSettings"] {
        if let Some(sec) = obj.get(section_key).and_then(|v| v.as_object()) {
            for (k, v) in sec {
                if let Some(rgb) = parse_linear_vector_rgb(v) {
                    if let Some(field) = classify_palette_key(k) {
                        let one = apply_palette_field(
                            field,
                            rgb,
                            &mut pal,
                            &mut sky_explicit,
                            &mut sky_fallback,
                        );
                        hits.wall |= one.wall;
                        hits.floor |= one.floor;
                        hits.sky |= one.sky;
                        hits.target |= one.target;
                    }
                }
            }
        }
    }

    for section_key in [
        "colorSettings",
        "mColorSettings",
        "ColorSettings",
        "stringSettings",
    ] {
        if let Some(sec) = obj.get(section_key).and_then(|v| v.as_object()) {
            for (k, v) in sec {
                if let Some(rgb) = parse_flexible_rgb(v) {
                    if let Some(field) = classify_palette_key(k) {
                        let one = apply_palette_field(
                            field,
                            rgb,
                            &mut pal,
                            &mut sky_explicit,
                            &mut sky_fallback,
                        );
                        hits.wall |= one.wall;
                        hits.floor |= one.floor;
                        hits.sky |= one.sky;
                        hits.target |= one.target;
                    }
                }
            }
        }
    }

    // 天空色统一收口：显式 SkyColor 永远优先，Ceiling/Horizon/Zenith 仅作回退
    if let Some(sky) = sky_explicit.or(sky_fallback) {
        pal.sky_rgb = sky;
    }

    if !allow_enemy_body_override {
        pal.target_rgb = None;
        hits.target = false;
    }

    // 只命中「已禁用靶色」时视为空配置，返回 None 让探测继续回退 Palette.ini
    if hits.has_non_target() || hits.target {
        pal.from_game_config = true;
        pal.source_label = "PrimaryUserSettings.json".to_string();
        Some(pal)
    } else {
        None
    }
}

/// 从 `Palette.ini` / `GameUserSettings.ini` 文本解析用户 KovaaK's 场景配色
pub fn parse_palette_ini(content: &str) -> Option<DetectedKovaaksPalette> {
    let mut pal = DetectedKovaaksPalette::default();
    let mut hits = PaletteHits::default();
    let mut sky_explicit: Option<[u8; 3]> = None;
    let mut sky_fallback: Option<[u8; 3]> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with(';')
            || line.starts_with('#')
            || line.starts_with('[')
        {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if let Some(rgb) = parse_color_text_str(v) {
                if let Some(field) = classify_palette_key(k.trim()) {
                    let one = apply_palette_field(
                        field,
                        rgb,
                        &mut pal,
                        &mut sky_explicit,
                        &mut sky_fallback,
                    );
                    hits.wall |= one.wall;
                    hits.floor |= one.floor;
                    hits.sky |= one.sky;
                    hits.target |= one.target;
                }
            }
        }
    }

    if let Some(sky) = sky_explicit.or(sky_fallback) {
        pal.sky_rgb = sky;
    }

    if hits.has_non_target() || hits.target {
        pal.from_game_config = true;
        pal.source_label = "Palette.ini".to_string();
        Some(pal)
    } else {
        None
    }
}

/// 自动探测本机 KovaaK's 场景视觉颜色配置（只读）：
/// 依次检查 `Saved/SaveGames/PrimaryUserSettings.json`、`Palette.ini` 与 `Saved/Config/WindowsNoEditor/GameUserSettings.ini`；
/// 若未找到或用户未配置自定义颜色，则返回 KovaaK's 标准灰蓝瓷砖房默认配色。
pub fn detect_kovaaks_palette(game_dir: Option<&Path>) -> DetectedKovaaksPalette {
    let mut savegames_dirs = Vec::new();
    if let Some(local_app) = std::env::var_os("LOCALAPPDATA") {
        let base = PathBuf::from(local_app).join("FPSAimTrainer").join("Saved");
        push_candidate_dir(&mut savegames_dirs, base.join("SaveGames"));
        push_candidate_dir(&mut savegames_dirs, base.join("Config").join("WindowsNoEditor"));
    }
    let resolved_game_dir = game_dir
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::from)
        .or_else(detect_kovaaks_game_dir);
    if let Some(gd) = resolved_game_dir {
        push_candidate_dir(&mut savegames_dirs, gd.join("Saved").join("SaveGames"));
        push_candidate_dir(
            &mut savegames_dirs,
            gd.join("FPSAimTrainer").join("Saved").join("SaveGames"),
        );
        push_candidate_dir(
            &mut savegames_dirs,
            gd.join("Saved").join("Config").join("WindowsNoEditor"),
        );
    }

    for dir in &savegames_dirs {
        let json_path = dir.join("PrimaryUserSettings.json");
        if let Ok(raw) = fs::read_to_string(&json_path) {
            if let Some(mut pal) = parse_primary_user_settings_palette(&raw) {
                pal.source_label = json_path.display().to_string();
                return pal;
            }
        }
        for ini_name in ["Palette.ini", "visualsettings.ini", "GameUserSettings.ini"] {
            let ini_path = dir.join(ini_name);
            if let Ok(raw) = fs::read_to_string(&ini_path) {
                if let Some(mut pal) = parse_palette_ini(&raw) {
                    pal.source_label = ini_path.display().to_string();
                    return pal;
                }
            }
        }
    }

    DetectedKovaaksPalette::default()
}

#[cfg(test)]
mod pitch_regression_tests {
    use super::*;
    #[test]
    fn pitch_uses_inverted_raw_y_and_independent_gain() {
        let frames: Vec<_> = (0..160)
            .map(|i| WorldFrameSnapshot {
                mouse_dx: 2,
                mouse_dy: 4,
                cam_rot: [-0.12 * i as f32, 0.04 * i as f32, 0.0],
                timestamp_ms: 2.0 * i as f64,
                ..Default::default()
            })
            .collect();
        let x = estimate_empirical_yaw_from_frames(&frames, 800).unwrap();
        let y = estimate_empirical_pitch_from_frames(&frames, 800).unwrap();
        assert!((x.effective_cm_per_360 / y.effective_cm_per_360 - 1.5).abs() < 0.0001);
        assert!(y.r_squared > 0.999);
        let reversed: Vec<_> = frames
            .into_iter()
            .map(|mut f| {
                f.mouse_dy = -f.mouse_dy;
                f
            })
            .collect();
        assert!(estimate_empirical_pitch_from_frames(&reversed, 800).is_none());
    }
}

#[cfg(test)]
mod palette_tests {
    use super::*;

    #[test]
    fn parse_palette_respects_enemy_body_over_lookat_and_converts_linear_srgb() {
        let json = r#"{
            "booleanSettings": {
                "EBooleanSettingId::OverrideEnemyBodyColor": true
            },
            "vectorSettings": {
                "EVectorSettingId::CeilingColor": { "x": 0.212231, "y": 0.212231, "z": 0.212231 },
                "EVectorSettingId::EnemyBodyColor": { "x": 0.029557, "y": 0.029557, "z": 0.029557 },
                "EVectorSettingId::EnemyBodyColorOnHit": { "x": 1, "y": 1, "z": 1 },
                "EVectorSettingId::EnemyBodyColorOnLookAt": { "x": 1, "y": 1, "z": 0 },
                "EVectorSettingId::FloorColor": { "x": 0.5, "y": 0.5, "z": 0.5 },
                "EVectorSettingId::WallColor": { "x": 0.5, "y": 0.5, "z": 0.5 }
            },
            "colorSettings": {
                "EColorSettingId::SkyColor": { "r": 112, "g": 146, "b": 190, "a": 255 }
            }
        }"#;
        let pal = parse_primary_user_settings_palette(json).expect("应成功解析 KovaaK's 配色");
        assert_eq!(pal.target_rgb, Some([48, 48, 48]));
        assert_eq!(pal.sky_rgb, [112, 146, 190]);
        assert_eq!(pal.wall_rgb, [188, 188, 188]);
        assert_eq!(pal.floor_rgb, [188, 188, 188]);
    }

    #[test]
    fn parse_palette_clears_target_rgb_when_override_disabled() {
        let json = r#"{
            "booleanSettings": {
                "EBooleanSettingId::OverrideEnemyBodyColor": false
            },
            "vectorSettings": {
                "EVectorSettingId::EnemyBodyColor": { "x": 0.8, "y": 0.1, "z": 0.1 },
                "EVectorSettingId::WallColor": { "x": 0.2, "y": 0.2, "z": 0.2 }
            }
        }"#;
        let pal = parse_primary_user_settings_palette(json).expect("应成功解析墙色并忽略靶体覆盖");
        assert_eq!(pal.target_rgb, None);
    }

    #[test]
    fn override_key_must_match_exactly_and_not_lookat_variant() {
        let json = r#"{
            "booleanSettings": {
                "EBooleanSettingId::OverrideEnemyBodyColor": true,
                "EBooleanSettingId::OverrideEnemyBodyColorOnLookAt": false
            },
            "vectorSettings": {
                "EVectorSettingId::EnemyBodyColor": { "x": 0.8, "y": 0.1, "z": 0.1 }
            }
        }"#;
        let pal = parse_primary_user_settings_palette(json).expect("命中靶体覆盖开关时应返回配色");
        assert_eq!(
            pal.target_rgb,
            Some([231, 89, 89]),
            "`OverrideEnemyBodyColorOnLookAt` 不得关闭 `OverrideEnemyBodyColor`"
        );
    }

    #[test]
    fn explicit_skycolor_beats_ceiling_color_across_sections() {
        let json = r#"{
            "vectorSettings": {
                "EVectorSettingId::SkyColor": { "x": 0.5, "y": 0.5, "z": 0.5 }
            },
            "colorSettings": {
                "EColorSettingId::CeilingColor": { "r": 10, "g": 20, "b": 30, "a": 255 }
            }
        }"#;
        let pal = parse_primary_user_settings_palette(json).expect("应解析显式天空色");
        assert_eq!(
            pal.sky_rgb,
            [188, 188, 188],
            "显式 SkyColor 必须优先于后读到的 CeilingColor"
        );
    }

    #[test]
    fn only_disabled_target_color_returns_none_for_palette_ini_fallback() {
        let json = r#"{
            "booleanSettings": {
                "EBooleanSettingId::OverrideEnemyBodyColor": false
            },
            "vectorSettings": {
                "EVectorSettingId::EnemyBodyColor": { "x": 0.8, "y": 0.1, "z": 0.1 }
            }
        }"#;
        assert!(
            parse_primary_user_settings_palette(json).is_none(),
            "禁用靶色后没有剩余有效字段时必须返回 None，不能返回空配置阻断 Palette.ini 回退"
        );
    }

    #[test]
    fn vector_float_string_is_linear_converted_while_hex_stays_srgb() {
        let json = r##"{
            "vectorSettings": {
                "EVectorSettingId::EnemyBodyColor": "0.029557,0.029557,0.029557",
                "EVectorSettingId::WallColor": "0.5; 0.5; 0.5",
                "EVectorSettingId::FloorColor": "#3A4252"
            }
        }"##;
        let pal = parse_primary_user_settings_palette(json).expect("应解析向量字符串配色");
        assert_eq!(
            pal.target_rgb,
            Some([48, 48, 48]),
            "浮点向量字符串必须与对象/数组格式一样走线性→sRGB"
        );
        assert_eq!(pal.wall_rgb, [188, 188, 188]);
        assert_eq!(
            pal.floor_rgb,
            [58, 66, 82],
            "显式 #RRGGBB 已是 sRGB，不得重复做线性转换"
        );
    }

    #[test]
    fn palette_ini_keeps_explicit_skycolor_when_ceiling_follows() {
        let ini = "[Colors]\nSkyColor=(R=0.2,G=0.4,B=0.6)\nCeilingColor=(R=1.0,G=0.0,B=0.0)\n";
        let pal = parse_palette_ini(ini).expect("应解析 Palette.ini");
        assert_eq!(
            pal.sky_rgb,
            [51, 102, 153],
            "Palette.ini 中显式 SkyColor 也必须优先于后续 CeilingColor"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_weaponsettings_ini_and_cm360() {
        let sample_ini = r#"
[Default]
MouseSensitivity=0.35
HorizontalSens=0.35
VerticalSens=0.35
SensScale=Valorant
"#;
        let parsed = parse_weaponsettings_ini(sample_ini).expect("应能解析 weaponsettings.ini");
        assert!((parsed.0 - 0.35).abs() < 1e-5);
        assert_eq!(parsed.1, "valorant");

        // Valorant 800 DPI * 0.35 * 0.07: 360*2.54 / (800*0.35*0.07) = 46.65 cm/360°
        let cm_val = compute_cm_per_360(800, 0.35, "valorant").expect("Valorant 换算应成功");
        assert!((cm_val - 46.65).abs() < 0.05, "实际值: {}", cm_val);
        let back_val = sens_from_cm_per_360(800, cm_val, "valorant").unwrap();
        assert!((back_val - 0.35).abs() < 0.002, "反算值: {}", back_val);

        // CS2 800 DPI * 1.1 * 0.022: 360*2.54 / (800*1.1*0.022) = 47.23 cm/360°
        let cm_cs2 = compute_cm_per_360(800, 1.1, "CS2 / Apex").expect("CS2 换算应成功");
        assert!((cm_cs2 - 47.23).abs() < 0.05, "实际值: {}", cm_cs2);
        let back_cs2 = sens_from_cm_per_360(800, cm_cs2, "cs2").unwrap();
        assert!((back_cs2 - 1.1).abs() < 0.005);

        // Overwatch 2 1600 DPI * 3.0 * 0.0066: 360*2.54 / (1600*3.0*0.0066) = 28.86 cm/360°
        let cm_ow = compute_cm_per_360(1600, 3.0, "Overwatch 2").expect("OW2 换算应成功");
        assert!((cm_ow - 28.86).abs() < 0.05, "实际值: {}", cm_ow);

        // 直接 cm/360° 模式保持原值往返
        assert_eq!(compute_cm_per_360(800, 38.5, "cm360"), Some(38.5));
        assert_eq!(sens_from_cm_per_360(800, 38.5, "cm360"), Some(38.5));
    }

    #[test]
    fn test_zero_sens_allowed_only_for_affine_or_exponential_scales() {
        // GTA5 仿射截距非零，0 灵敏度是合法值
        let gta_ini = "[WeaponSettings]\nHorizontalSens=0.000000\nSensScale=GTA 5\n";
        let parsed = parse_weaponsettings_ini(gta_ini).expect("GTA5 的 0 灵敏度应被解析");
        assert_eq!(parsed.0, 0.0);
        assert_eq!(parsed.1, "gta5");
        // Hero 中手动填 0 也必须走 manual_settings，不得回退自动探测
        let settings = crate::gui::settings::AppSettings {
            mouse_dpi: 800,
            horizontal_sens: 0.0,
            manual_sens_is_zero: true,
            sens_scale: "gta5".to_string(),
            ..Default::default()
        };
        let meta = crate::gui::settings::resolve_effective_sensitivity_meta(&settings, None)
            .expect("手动 0 灵敏度不应被当作未设置");
        assert_eq!(meta.source, "manual_settings");

        // 线性游戏 0 灵敏度非法，仍视为未填写
        let val_ini = "[WeaponSettings]\nHorizontalSens=0.000000\nSensScale=Valorant\n";
        assert!(parse_weaponsettings_ini(val_ini).is_none());

        // PrimaryUserSettings.json 同样尊重 allows_zero_sens
        let gta_json = r#"{
            "floatSettings": { "EFloatSettingId::XSens": 0.0 },
            "stringSettings": { "EStringSettingId::SensScaleString": "GTA 5" },
            "integerSettings": { "EIntegerSettingId::DPI": 1600 }
        }"#;
        assert!(parse_primary_user_settings_json(gta_json).is_some());
        let val_json = r#"{
            "floatSettings": { "EFloatSettingId::XSens": 0.0 },
            "stringSettings": { "EStringSettingId::SensScaleString": "Valorant" },
            "integerSettings": { "EIntegerSettingId::DPI": 1600 }
        }"#;
        assert!(parse_primary_user_settings_json(val_json).is_none());
    }

    #[test]
    fn test_sens_scale_roundtrip_conversion() {
        // Valorant: 0.3 @ 800 DPI -> 54.42857 cm/360°
        let val_cm = to_cm_per_360(SensScale::Valorant, 0.3, 800.0).unwrap();
        assert!((val_cm - 54.42857).abs() < 0.01, "Valorant cm={val_cm}");
        let val_back = from_cm_per_360(SensScale::Valorant, val_cm, 800.0).unwrap();
        assert!((val_back - 0.3).abs() < 1e-4, "Valorant back={val_back}");

        // CounterStrike: 1.0 @ 800 DPI -> 51.95455 cm/360°
        let cs_cm = to_cm_per_360(SensScale::CounterStrike, 1.0, 800.0).unwrap();
        assert!((cs_cm - 51.95455).abs() < 0.01, "CS cm={cs_cm}");
        let cs_back = from_cm_per_360(SensScale::CounterStrike, cs_cm, 800.0).unwrap();
        assert!((cs_back - 1.0).abs() < 1e-4, "CS back={cs_back}");

        // Overwatch: 4.0 @ 800 DPI -> 43.29545 cm/360°
        let ow_cm = to_cm_per_360(SensScale::Overwatch, 4.0, 800.0).unwrap();
        assert!((ow_cm - 43.29545).abs() < 0.01, "OW cm={ow_cm}");
        let ow_back = from_cm_per_360(SensScale::Overwatch, ow_cm, 800.0).unwrap();
        assert!((ow_back - 4.0).abs() < 1e-4, "OW back={ow_back}");

        // Strinova (卡拉彼丘): 1.24 @ 800 DPI (yaw=0.01388194363) -> ≈ 66.40 cm/360°
        assert_eq!(
            SensScale::from_config_str("Strinova (卡拉彼丘)"),
            SensScale::Strinova
        );
        let st_cm = to_cm_per_360(SensScale::Strinova, 1.24, 800.0).unwrap();
        assert!((st_cm - 66.40).abs() < 0.05, "Strinova cm={st_cm}");
        let st_back = from_cm_per_360(SensScale::Strinova, st_cm, 800.0).unwrap();
        assert!((st_back - 1.24).abs() < 1e-4, "Strinova back={st_back}");

        // 验证拆分后的独立游戏各自换算精准且名称不含合并项
        for sc in SensScale::ALL_SELECTABLE {
            let name = sc.display_name();
            assert!(!name.contains("CS2 / Apex"), "不应合并多个游戏: {}", name);
            assert!(!name.contains("OW2 / COD"), "不应合并多个游戏: {}", name);
        }
        // Delta Force (三角洲行动): sens=2.0 @ 800 DPI (yaw=0.03) -> 19.05 cm/360°
        let df_cm = to_cm_per_360(SensScale::DeltaForce, 2.0, 800.0).unwrap();
        assert!((df_cm - 19.05).abs() < 0.02, "DeltaForce cm={df_cm}");
        assert!((from_cm_per_360(SensScale::DeltaForce, df_cm, 800.0).unwrap() - 2.0).abs() < 1e-4);

        // THE FINALS: sens=30.0 @ 800 DPI (yaw=0.001) -> 38.10 cm/360°
        let tf_cm = to_cm_per_360(SensScale::TheFinals, 30.0, 800.0).unwrap();
        assert!((tf_cm - 38.10).abs() < 0.02, "TheFinals cm={tf_cm}");
        assert!((from_cm_per_360(SensScale::TheFinals, tf_cm, 800.0).unwrap() - 30.0).abs() < 1e-3);

        // Marvel Rivals: sens=1.5 @ 1600 DPI (yaw=0.0175) -> 21.77 cm/360°
        let mr_cm = to_cm_per_360(SensScale::MarvelRivals, 1.5, 1600.0).unwrap();
        assert!((mr_cm - 21.77).abs() < 0.02, "MarvelRivals cm={mr_cm}");

        // Apex Legends 与 Call of Duty 各自独立
        assert_eq!(SensScale::from_config_str("Apex Legends"), SensScale::ApexLegends);
        assert_eq!(SensScale::from_config_str("Call of Duty"), SensScale::CallOfDuty);
        assert!((to_cm_per_360(SensScale::CallOfDuty, 4.0, 800.0).unwrap() - 43.29545).abs() < 0.01);
        assert!((to_cm_per_360(SensScale::InPer360, 15.0, 800.0).unwrap() - 38.10).abs() < 0.01);
    }

    #[test]
    fn test_all_35_kovaaks_scales_roundtrip_and_official_formulas() {
        assert_eq!(SensScale::ALL_SELECTABLE.len(), 35);
        assert_eq!(SensScale::ALL_SELECTABLE[0], SensScale::CmPer360);
        assert_eq!(
            &SensScale::ALL_SELECTABLE[33..],
            &[SensScale::InPer360, SensScale::CountsPer360]
        );
        let unique: std::collections::HashSet<SensScale> =
            SensScale::ALL_SELECTABLE.iter().copied().collect();
        assert_eq!(unique.len(), 35, "ALL_SELECTABLE 不得含重复项");
        for pair in SensScale::ALL_SELECTABLE[1..33].windows(2) {
            let a = pair[0].display_name().to_ascii_lowercase();
            let b = pair[1].display_name().to_ascii_lowercase();
            assert!(
                a < b,
                "游戏列表应按显示名首字母升序排列: {:?} ({}) >= {:?} ({})",
                pair[0],
                pair[0].display_name(),
                pair[1],
                pair[1].display_name()
            );
        }
        for sc in SensScale::ALL_SELECTABLE {
            assert_eq!(SensScale::from_config_str(sc.as_key()), sc, "key={}", sc.as_key());
            assert_eq!(
                SensScale::from_config_str(sc.display_name()),
                sc,
                "name={}",
                sc.display_name()
            );
            // 在足够快的 15 cm/360° 下，所有 35 项游戏（含仿射与 PUBG）均须可往返
            for dpi in [800.0, 1600.0] {
                let fov = sc.default_fov().unwrap_or(103.0);
                let sens = from_cm_per_360_with_fov(sc, 15.0, dpi, fov)
                    .unwrap_or_else(|| panic!("{sc:?} @ {dpi} DPI 15cm 反算失败"));
                let cm_back = to_cm_per_360_with_fov(sc, sens, dpi, fov)
                    .unwrap_or_else(|| panic!("{sc:?} @ {dpi} DPI 正算失败"));
                assert!(
                    (cm_back - 15.0).abs() < 1e-4,
                    "{sc:?} @ {dpi} DPI 往返误差过大: {cm_back}"
                );
            }
        }

        // Reflex Arena 修正为 0.018/π，不再与 CS2 0.022 混淆
        assert_eq!(SensScale::from_config_str("Reflex Arena"), SensScale::ReflexArena);
        let reflex_cm = to_cm_per_360(SensScale::ReflexArena, 2.0, 800.0).unwrap();
        let r6_cm = to_cm_per_360(SensScale::RainbowSix, 2.0, 800.0).unwrap();
        assert!((reflex_cm - r6_cm).abs() < 1e-6);

        // Battalion 兼容原拼写 Batallion
        assert_eq!(SensScale::from_config_str("Batallion"), SensScale::Battalion);
        assert_eq!(SensScale::from_config_str("Battalion 1944"), SensScale::Battalion);

        // counts/360°
        let counts_cm = to_cm_per_360(SensScale::CountsPer360, 12000.0, 800.0).unwrap();
        assert!((counts_cm - 38.10).abs() < 1e-4);

        // 仿射游戏 GTA 5: sens=0 时 deg_per_count=0.032809 -> @800 DPI ≈ 34.838 cm/360°
        let gta_max = max_cm_per_360_for_scale(SensScale::Gta5, 800.0, 103.0).unwrap();
        assert!((gta_max - 34.838).abs() < 0.02, "gta_max={gta_max}");
        assert!(from_cm_per_360(SensScale::Gta5, 45.0, 800.0).is_none());
        let gta_cm = to_cm_per_360(SensScale::Gta5, 5.0, 800.0).unwrap();
        let gta_back = from_cm_per_360(SensScale::Gta5, gta_cm, 800.0).unwrap();
        assert!((gta_back - 5.0).abs() < 1e-4);

        // Battlefield V/1/Hardline & Battlefield 6
        let bfv_cm = to_cm_per_360(SensScale::BattlefieldV, 12.0, 800.0).unwrap();
        assert!((from_cm_per_360(SensScale::BattlefieldV, bfv_cm, 800.0).unwrap() - 12.0).abs() < 1e-4);
        let bf6_cm = to_cm_per_360(SensScale::Battlefield6, 20.0, 800.0).unwrap();
        assert!((from_cm_per_360(SensScale::Battlefield6, bf6_cm, 800.0).unwrap() - 20.0).abs() < 1e-4);

        // FOV 联动游戏：PUBG / Splitgate / Paladins
        let pubg_90 = to_cm_per_360_with_fov(SensScale::Pubg, 40.0, 800.0, 90.0).unwrap();
        let pubg_103 = to_cm_per_360_with_fov(SensScale::Pubg, 40.0, 800.0, 103.0).unwrap();
        assert!(pubg_103 < pubg_90, "PUBG 增大 FOV 应加快灵敏度（减小 cm/360°）");
        assert!((from_cm_per_360_with_fov(SensScale::Pubg, pubg_103, 800.0, 103.0).unwrap() - 40.0).abs() < 1e-4);

        let sg_cm = to_cm_per_360_with_fov(SensScale::Splitgate, 4.0, 800.0, 103.0).unwrap();
        assert!((from_cm_per_360_with_fov(SensScale::Splitgate, sg_cm, 800.0, 103.0).unwrap() - 4.0).abs() < 1e-4);
        let pal_cm = to_cm_per_360_with_fov(SensScale::Paladins, 4.0, 800.0, 100.0).unwrap();
        assert!((from_cm_per_360_with_fov(SensScale::Paladins, pal_cm, 800.0, 100.0).unwrap() - 4.0).abs() < 1e-4);
    }

    #[test]
    fn test_parse_primary_user_settings_json_strinova() {
        let sample_json = r#"{
            "integerSettings": {
                "EIntegerSettingId::DPI": 1800
            },
            "floatSettings": {
                "EFloatSettingId::XSens": 1.2400000095367432,
                "EFloatSettingId::YSens": 1.2400000095367432
            },
            "stringSettings": {
                "EStringSettingId::FOVScaleString": "Overwatch",
                "EStringSettingId::SensScaleString": "Strinova"
            }
        }"#;
        let (sens, scale, dpi) = parse_primary_user_settings_json_full(sample_json)
            .expect("应能从 PrimaryUserSettings.json 解析 Strinova 主灵敏度与 DPI");
        assert!((sens - 1.24).abs() < 1e-4, "实际灵敏度={}", sens);
        assert_eq!(scale, "strinova");
        assert_eq!(dpi, Some(1800));

        // 1800 DPI * 1.24 * 0.01388194363 -> ≈ 29.51 cm/360°
        let cm = compute_cm_per_360(dpi.unwrap(), sens, &scale).unwrap();
        assert!((cm - 29.51).abs() < 0.05, "cm={cm}");
    }

    #[test]
    fn test_empirical_yaw_regression_detects_linear_and_accel() {
        // 线性输入：CS2 sens=1.0 (0.022 deg/count) @ 800 DPI
        let mut dx_lin = Vec::with_capacity(120);
        let mut dyaw_lin = Vec::with_capacity(120);
        for i in 1..=120 {
            let dx = (i as f64) * 1.5;
            dx_lin.push(dx);
            dyaw_lin.push(0.022 * dx);
        }
        let reg_lin = estimate_empirical_yaw_gain(&dx_lin, &dyaw_lin, 800.0)
            .expect("线性样本应成功反推");
        assert!(reg_lin.r_squared > 0.999, "R²={}", reg_lin.r_squared);
        assert!(!reg_lin.accel_suspected);
        assert!((reg_lin.effective_cm_per_360 - 51.9545).abs() < 0.05);

        // 非线性鼠标加速输入：ΔYaw 随速度二次放大
        let mut dx_acc = Vec::with_capacity(120);
        let mut dyaw_acc = Vec::with_capacity(120);
        for i in 1..=120 {
            let dx = if i % 2 == 0 {
                (i as f64) * 0.25 + 2.0
            } else {
                (i as f64) * 1.6 + 5.0
            };
            // 低速慢、高速急剧加速（分段指数/二次增益）
            let gain = 0.008 + 0.00025 * dx * dx;
            let dyaw = (dx * gain).min(44.0);
            dx_acc.push(dx);
            dyaw_acc.push(dyaw);
        }
        let reg_acc = estimate_empirical_yaw_gain(&dx_acc, &dyaw_acc, 800.0)
            .expect("非线性加速样本也应产出回归诊断");
        assert!(
            reg_acc.r_squared < 0.94,
            "加速样本 R² 应低于 0.94，实际为 {}",
            reg_acc.r_squared
        );
        assert!(reg_acc.accel_suspected, "应正确标红 accel_suspected");
    }
}
