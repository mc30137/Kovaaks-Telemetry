use crate::gui::data::{is_backfill_coordinate_system, is_synthetic_scenario_hash};
use crate::types::AiCoachSessionReport;

pub(crate) fn complete(report: &AiCoachSessionReport) -> bool {
    let meta = &report.session_meta;
    let c = &meta.integrity_check;
    !c.frame_analysis_unavailable()
        && c.telemetry_shots_fired > 0
        && c.telemetry_shots_hit <= c.telemetry_shots_fired
        && meta.duration_sec.is_finite()
        && meta.duration_sec > 0.
        && !is_backfill_coordinate_system(&report.accuracy_heatmap.coordinate_system)
        && !is_synthetic_scenario_hash(&meta.scenario_hash)
}

// data::is_known_dynamic_click is private. Keep this positive list in sync: Other alone
// also contains unknown maps and must never suffice for R2.
pub(super) fn dynamic(name: &str) -> bool {
    let lower = name.to_lowercase();
    [
        "pasu", "bounce", "popcorn", "floating", "skyclick", "arcshot", "b180",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}
