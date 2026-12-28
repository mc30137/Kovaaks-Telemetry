//! Derived from one merged snapshot. Keep source order, including equal-time ties.
use super::*;
use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
pub(crate) struct HistoryIndex {
    by_id: HashMap<RunId, usize>,
    by_scenario: HashMap<String, Vec<usize>>,
    search: Vec<[String; 3]>,
    pub(super) drawer: Option<DrawerView>,
    pub(super) heights: Vec<Option<(egui::Id, f32)>>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct DrawerView {
    source: HistorySourceFilter,
    scenario: Option<String>,
    query: String,
    pub(super) visible: Vec<usize>,
    pub(super) kpi: DrawerKpiSnapshot,
    pub(super) max_score: f32,
}

impl HistoryShellState {
    pub(crate) fn rebuild_index(&mut self, rows: &[HistoryRunRow]) {
        self.f1_reveal.invalidate_rank();
        self.index = HistoryIndex::new(rows);
    }

    pub(super) fn drawer_view(&mut self, rows: &[HistoryRunRow]) -> &DrawerView {
        if self.index.search.len() != rows.len() {
            self.rebuild_index(rows);
        }
        let scenario = match self.drawer_mode {
            HistoryDrawerMode::ScenarioOnly => self.active_scenario_key.as_deref(),
            HistoryDrawerMode::AllRecent => None,
        };
        let query = self.drawer_search.trim();
        let source = self.source_filter;
        if self.index.drawer.as_ref().is_none_or(|v| {
            v.scenario.as_deref() != scenario
                || v.source != source
                || !v.query.eq_ignore_ascii_case(query)
        }) {
            let query = query.to_ascii_lowercase();
            let mut visible = Vec::new();
            let mut filtered = Vec::new();
            for i in self.index.positions(rows, scenario) {
                let row = &rows[i];
                let include = match source {
                    HistorySourceFilter::All => true,
                    HistorySourceFilter::CompleteOnly => row.badge.is_complete(),
                    HistorySourceFilter::OfficialOnly => row.badge.is_official(),
                };
                if include
                    && (query.is_empty() || self.index.search[i].iter().any(|s| s.contains(&query)))
                {
                    if visible.len() < DRAWER_MAX_VISIBLE_ROWS {
                        visible.push(i);
                    }
                    filtered.push(row);
                }
            }
            self.index.drawer = Some(DrawerView {
                source,
                scenario: scenario.map(str::to_owned),
                query,
                visible,
                kpi: summarize_drawer_rows(&filtered),
                max_score: visible_score_max(&filtered),
            });
        }
        self.index.drawer.as_ref().unwrap()
    }
}

impl HistoryIndex {
    fn new(rows: &[HistoryRunRow]) -> Self {
        let mut index = Self::default();
        index.by_id.reserve(rows.len());
        index.search.reserve(rows.len());
        index.heights.resize(rows.len(), None);
        for (i, row) in rows.iter().enumerate() {
            index.by_id.entry(row.id.clone()).or_insert(i);
            index
                .by_scenario
                .entry(row.scenario_key.clone())
                .or_default()
                .push(i);
            index.search.push([
                row.scenario_name.to_ascii_lowercase(),
                row.date_label.to_ascii_lowercase(),
                row.cm_per_360
                    .map_or_else(String::new, |cm| format!("{cm:.1}")),
            ]);
        }
        index
    }

    pub(crate) fn find<'a>(
        &self,
        rows: &'a [HistoryRunRow],
        id: &RunId,
    ) -> Option<&'a HistoryRunRow> {
        if self.search.len() != rows.len() {
            return rows.iter().find(|r| &r.id == id);
        }
        self.by_id.get(id).map(|&i| &rows[i])
    }

    fn positions(
        &self,
        rows: &[HistoryRunRow],
        scenario: Option<&str>,
    ) -> impl Iterator<Item = usize> + '_ {
        // Standalone renderers can supply an unindexed slice. Consumers still check the key.
        let all = scenario.is_none() || self.search.len() != rows.len();
        let subset = scenario.and_then(|key| self.by_scenario.get(key));
        (0..if all { rows.len() } else { 0 })
            .chain(subset.filter(|_| !all).into_iter().flatten().copied())
    }

    pub(crate) fn scenario_rows<'a>(
        &'a self,
        rows: &'a [HistoryRunRow],
        key: &'a str,
    ) -> impl Iterator<Item = &'a HistoryRunRow> {
        // The rank cache can return without ever touching the scenario map.
        std::iter::once_with(move || self.positions(rows, Some(key)))
            .flatten()
            .map(|i| &rows[i])
    }
}
