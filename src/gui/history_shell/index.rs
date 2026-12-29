//! Derived from one merged snapshot. Keep source order, including equal-time ties.
use super::*;
use std::collections::HashMap;
use std::fmt::Write;
use std::hash::BuildHasher;

#[derive(Clone, Debug, Default)]
pub(crate) struct HistoryIndex {
    by_id: HashMap<u64, usize>,
    by_scenario: HashMap<String, Vec<usize>>,
    search: Option<SearchText>,
    pub(super) drawer: Option<DrawerView>,
    pub(super) heights: Vec<Option<(egui::Id, f32)>>,
}

/// 首次非空搜索才格式化。三个字段分别匹配，不能跨字段命中，也不折叠 cm 的 NaN。
#[derive(Clone, Debug, Default)]
struct SearchText {
    text: String,
    offsets: Vec<[usize; 4]>,
}

impl SearchText {
    fn new(rows: &[HistoryRunRow]) -> Self {
        let mut text = String::with_capacity(rows.len() * 40);
        let mut offsets = Vec::with_capacity(rows.len());
        for row in rows {
            let start = text.len();
            text.push_str(&row.scenario_name);
            let date = text.len();
            text.push_str(&row.date_label);
            text[start..].make_ascii_lowercase();
            let cm_start = text.len();
            if let Some(cm) = row.cm_per_360 {
                write!(text, "{cm:.1}").unwrap();
            }
            offsets.push([start, date, cm_start, text.len()]);
        }
        Self { text, offsets }
    }

    fn contains(&self, i: usize, query: &str) -> bool {
        let [a, b, c, d] = self.offsets[i];
        self.text[a..b].contains(query)
            || self.text[b..c].contains(query)
            || self.text[c..d].contains(query)
    }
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

    pub(crate) fn reset_index_views(&mut self) {
        self.f1_reveal.invalidate_rank();
        self.index.drawer = None;
        self.index.heights.fill(None);
    }

    pub(super) fn drawer_view(&mut self, rows: &[HistoryRunRow]) -> &DrawerView {
        if self.index.heights.len() != rows.len() {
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
            if !query.is_empty() && self.index.search.is_none() {
                self.index.search = Some(SearchText::new(rows));
            }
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
                    && (query.is_empty() || self.index.search.as_ref().is_some_and(|s| s.contains(i, &query)))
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
        index.heights.resize(rows.len(), None);
        for (i, row) in rows.iter().enumerate() {
            let hash = index.by_id.hasher().hash_one(&row.id);
            index.by_id.entry(hash).or_insert(i);
            if let Some(group) = index.by_scenario.get_mut(row.scenario_key.as_str()) {
                group.push(i);
            } else {
                index.by_scenario.insert(row.scenario_key.clone(), vec![i]);
            }
        }
        index
    }

    pub(crate) fn find<'a>(
        &self,
        rows: &'a [HistoryRunRow],
        id: &RunId,
    ) -> Option<&'a HistoryRunRow> {
        if self.heights.len() != rows.len() {
            return rows.iter().find(|r| &r.id == id);
        }
        // 哈希只作定位提示。重复 ID 取首行，碰撞时仍按完整 RunId 比较。
        let hash = self.by_id.hasher().hash_one(id);
        let i = *self.by_id.get(&hash)?;
        if &rows[i].id == id {
            Some(&rows[i])
        } else {
            rows.iter().find(|r| &r.id == id)
        }
    }

    fn positions(
        &self,
        rows: &[HistoryRunRow],
        scenario: Option<&str>,
    ) -> impl Iterator<Item = usize> + '_ {
        // Standalone renderers can supply an unindexed slice. Consumers still check the key.
        let all = scenario.is_none() || self.heights.len() != rows.len();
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
