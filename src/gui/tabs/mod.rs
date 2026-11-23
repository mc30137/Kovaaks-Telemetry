//! 7 大标签页的子模块集合与跨 Tab 共享上下文（`src/gui/tabs/mod.rs`）。
//!
//! 每个子模块只负责单一 Tab 的状态与绘制；跨 Tab 交互（选中子弹、请求切换标签页、
//! 请求加载其它对局）统一通过 [`TabSharedContext`] 传递，避免相互直接依赖。

#![allow(float_literal_f32_fallback)]

pub(crate) mod heatmap;
pub(crate) mod mechanics;
pub(crate) mod polar8way;
pub(crate) mod progression;
pub(crate) mod reaction_fitts;
pub(crate) mod timeline;

use crate::types::ShotEventRecord;

pub(crate) use heatmap::HeatmapTab;
pub(crate) use mechanics::MechanicsFatigueTab;
pub(crate) use polar8way::Polar8WayTab;
pub(crate) use progression::ProgressionTab;
pub(crate) use reaction_fitts::ReactionFittsTab;
pub(crate) use timeline::TimelineInspectorTab;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActiveTabId {
    Heatmap = 0,
    Polar8Way = 1,
    ReactionFitts = 2,
    MechanicsFatigue = 3,
    TimelineInspector = 4,
    Progression = 5,
    AiCoachBrief = 6,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShotFilter {
    All,
    HitsOnly,
    MissesOnly,
    OvershootOnly,
    UndershootOnly,
    HighClickDrift,
}

impl ShotFilter {
    fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::HitsOnly => "仅命中",
            Self::MissesOnly => "仅脱靶",
            Self::OvershootOnly => "仅过冲",
            Self::UndershootOnly => "仅不足",
            Self::HighClickDrift => "点击漂移 >0.15R",
        }
    }

    fn matches(self, s: &ShotEventRecord) -> bool {
        match self {
            Self::All => true,
            Self::HitsOnly => s.is_hit,
            Self::MissesOnly => !s.is_hit,
            Self::OvershootOnly => s.landing_type.eq_ignore_ascii_case("OVERSHOOT"),
            Self::UndershootOnly => s.landing_type.eq_ignore_ascii_case("UNDERSHOOT"),
            Self::HighClickDrift => s.pre_click_drift_norm > 0.15,
        }
    }
}
