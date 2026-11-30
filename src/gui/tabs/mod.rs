//! 8 大标签页的子模块集合与跨 Tab 共享上下文（`src/gui/tabs/mod.rs`）。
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

use crate::gui::i18n::{tr, UiLang};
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
    /// 2D/3D 轻量化遥测回放（任务包 G，位于 AI 教练左侧）
    Replay = 6,
    AiCoachBrief = 7,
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
    pub(crate) fn label_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::All => tr(lang, "全部", "All"),
            Self::HitsOnly => tr(lang, "仅命中", "Hits"),
            Self::MissesOnly => tr(lang, "仅脱靶", "Misses"),
            Self::OvershootOnly => tr(lang, "仅过冲", "Overshoot"),
            Self::UndershootOnly => tr(lang, "仅不足", "Undershoot"),
            Self::HighClickDrift => tr(lang, "点击漂移 >0.15R", "Drift >0.15R"),
        }
    }

    pub(crate) fn matches(self, s: &ShotEventRecord) -> bool {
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
