//! **Show source rows** on a pivot value: open the rows behind it in a new
//! tab, checked by recomputing the value (see `dbmaster::sql::pivot_drill`).

use dbmaster::i18n::t;
use dbmaster::sql::pivot_drill::{DrillRefusal, PivotDrill};

use super::state::OctaApp;

impl OctaApp {
    /// Remember what a pivot tab opened by the caller was computed from.
    /// `before` is the tab count before the call: no new tab, nothing to do.
    pub(crate) fn attach_pivot_drill(&mut self, before: usize, drill: Option<PivotDrill>) {
        if self.tabs.len() <= before {
            return;
        }
        let Some(drill) = drill else {
            return;
        };
        let tab = &mut self.tabs[self.active_tab];
        tab.table_state.pivot_row_labels = Some(drill.group.clone());
        tab.pivot_drill = Some(std::sync::Arc::new(drill));
    }

    /// Why the selected cell has no source rows to show, as an i18n key.
    pub(crate) fn selected_pivot_source(&self) -> Result<(usize, usize), &'static str> {
        let tab = self.tabs.get(self.active_tab).ok_or("greyed.need_table")?;
        if tab.view_mode != dbmaster::data::ViewMode::Table {
            return Err("greyed.need_table_view");
        }
        let (row, col) = tab
            .table_state
            .selected_cell
            .ok_or("bookmarks.need_selection")?;
        match dbmaster::ui::table_view::pivot_source_unavailable(&tab.table_state, &tab.table, col) {
            Some(key) => Err(key),
            None => Ok((row, col)),
        }
    }

    pub(crate) fn show_selected_pivot_source(&mut self) {
        if let Ok((row, col)) = self.selected_pivot_source() {
            self.open_pivot_source(row, col);
        }
    }

    /// Open the source rows behind `(row, col)` of the active pivot tab.
    pub(crate) fn open_pivot_source(&mut self, row: usize, col: usize) {
        let Some(tab) = self.tabs.get(self.active_tab) else {
            return;
        };
        let Some(drill) = tab.pivot_drill.clone() else {
            return;
        };
        let column = tab
            .table
            .columns
            .get(col)
            .map(|c| c.name.clone())
            .unwrap_or_default();
        let label = tab.custom_tab_label.clone().unwrap_or_default();
        let outcome = drill.source_rows(&tab.table, row, col);
        let now = std::time::Instant::now();
        match outcome {
            Ok(table) => {
                let n = table.row_count();
                let mut new_tab =
                    crate::app::state::TabState::new(self.settings.default_search_mode);
                new_tab.table = table;
                new_tab.table.source_path = None;
                new_tab.table.format_name = None;
                new_tab.custom_tab_label = Some(format!("{} - {label}", t("pivot.source_tab")));
                new_tab.filter_dirty = true;
                new_tab.table_state.selected_cell = Some((0, 0));
                self.tabs.push(new_tab);
                self.active_tab = self.tabs.len() - 1;
                self.status_message = Some((
                    t("pivot.source_opened")
                        .replace("{n}", &n.to_string())
                        .replace("{column}", &column),
                    now,
                ));
            }
            Err(refusal) => {
                let text = match refusal {
                    DrillRefusal::RowLabel => t("greyed.pivot_row_label"),
                    DrillRefusal::NoRows => t("pivot.drill_none"),
                    DrillRefusal::Mismatch => t("pivot.drill_mismatch"),
                    DrillRefusal::Failed(e) => format!("{}: {e}", t("pivot.drill_failed")),
                };
                self.status_message = Some((text, now));
            }
        }
    }
}

#[cfg(test)]
#[path = "pivot_source_tests.rs"]
mod tests;
