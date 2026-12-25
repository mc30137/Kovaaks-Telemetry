use super::*;

/// 项目类型对应的主题强调色
pub(crate) fn category_accent_color(cat: ScenarioCategory) -> Color32 {
    match cat {
        ScenarioCategory::Tracking => palette::accent(),
        ScenarioCategory::Static => palette::GREEN,
        ScenarioCategory::TargetSwitching => palette::VIOLET,
        ScenarioCategory::Other => palette::AMBER,
    }
}
