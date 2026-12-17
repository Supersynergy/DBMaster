//! Route the context-menu and keyboard filters through the existing facet.

use dbmaster::data::{CellValue, MarkColor, ViewMode};
use dbmaster::ui::table_view::{FacetPopupResult, cell_filter_colour, cell_filter_value};

use crate::app::state::OctaApp;

impl OctaApp {
    pub(crate) fn selected_cell_filter(&self) -> Result<(usize, &CellValue), &'static str> {
        let tab = self.tabs.get(self.active_tab).ok_or("greyed.need_table")?;
        if tab.view_mode != ViewMode::Table {
            return Err("greyed.need_table_view");
        }
        let (row, col) = tab
            .table_state
            .selected_cell
            .ok_or("bookmarks.need_selection")?;
        if tab.hidden_columns.contains(&col) || tab.visible_row_position(row).is_none() {
            return Err("bookmarks.need_selection");
        }
        let server_values = crate::app::db_view::server_conn(
            tab,
            self.settings.db_pushdown,
            &self.settings.db_connections,
        )
        .is_some();
        Ok((col, cell_filter_value(&tab.table, row, col, server_values)?))
    }

    pub(crate) fn filter_to_selected_cell(&mut self) {
        if let Ok((col, value)) = self.selected_cell_filter() {
            self.apply_column_values(FacetPopupResult {
                col,
                allowed: [value.to_string()].into(),
                cleared: false,
            });
        }
    }

    pub(crate) fn selected_cell_colour_filter(&self) -> Result<(usize, MarkColor), &'static str> {
        let tab = self.tabs.get(self.active_tab).ok_or("greyed.need_table")?;
        if tab.view_mode != ViewMode::Table {
            return Err("greyed.need_table_view");
        }
        if tab.colour_filter_needs_full_table() {
            return Err("facet.colour_full_table");
        }
        let (row, col) = tab
            .table_state
            .selected_cell
            .ok_or("bookmarks.need_selection")?;
        if tab.hidden_columns.contains(&col) || tab.visible_row_position(row).is_none() {
            return Err("bookmarks.need_selection");
        }
        let colour =
            cell_filter_colour(&tab.table, &tab.conditional_format_rules, row, col, false)?;
        Ok((col, colour))
    }

    pub(crate) fn filter_to_selected_cell_colour(&mut self) {
        if let Ok((col, colour)) = self.selected_cell_colour_filter() {
            self.apply_colour_filter(col, colour);
        }
    }

    pub(crate) fn apply_colour_filter(&mut self, col: usize, colour: MarkColor) {
        let tab = &mut self.tabs[self.active_tab];
        if col < tab.table.col_count() && !tab.colour_filter_needs_full_table() {
            tab.filter_dirty |= tab.colour_filters.insert(col, colour) != Some(colour);
        }
    }

    pub(super) fn apply_column_values(&mut self, result: FacetPopupResult) {
        let tab = &mut self.tabs[self.active_tab];
        let changed = if result.cleared {
            tab.column_filters.remove(&result.col).is_some()
        } else if tab.column_filters.get(&result.col) == Some(&result.allowed) {
            false
        } else {
            tab.column_filters.insert(result.col, result.allowed);
            true
        };
        tab.filter_dirty |= changed;
    }
}
