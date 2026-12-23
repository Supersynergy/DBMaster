//! Dispatch for the Edit menu's [`ToolbarAction`] fields.
//!
//! One file per menu, mirroring `ui::toolbar::edit_menu`, so a menu entry and
//! the code it runs sit in matching files.

use eframe::egui;

use dbmaster::data::{MarkColor, MarkKey};
use dbmaster::ui;

use crate::app::state::OctaApp;

impl OctaApp {
    /// Run every Edit-menu action set on `action`.
    pub(super) fn dispatch_edit_menu(
        &mut self,
        ctx: &egui::Context,
        action: &ui::toolbar::ToolbarAction,
    ) {
        // The menu greys these out; this is the gate that holds regardless.
        let ro = self.is_readonly();
        if let Some(scope) = action.parse_in_new_tab {
            let tab = &self.tabs[self.active_tab];
            self.pending_parse_modal =
                crate::app::dialogs::parse_in_new_tab::build_modal_state(tab, scope);
        }
        if action.add_row && !ro {
            let insert_at = match self.tabs[self.active_tab].table_state.selected_cell {
                Some((row, _)) => row + 1,
                None => self.tabs[self.active_tab].table.row_count(),
            };
            self.tabs[self.active_tab].table.insert_row(insert_at);
            let sel_col = self.tabs[self.active_tab]
                .table_state
                .selected_cell
                .map(|(_, c)| c)
                .unwrap_or(0);
            self.tabs[self.active_tab].table_state.selected_cell = Some((insert_at, sel_col));
            self.tabs[self.active_tab].table_state.editing_cell = None;
            self.tabs[self.active_tab].filter_dirty = true;
        }
        if action.delete_row && !ro {
            self.delete_selected_rows();
        }
        if !ro && (action.move_row_up || action.move_row_down) {
            self.tabs[self.active_tab].move_row_to_neighbour(action.move_row_down);
        }
        if let Some(col_idx) = action.sort_rows_asc_by {
            self.sort_tab_rows(self.active_tab, &[(col_idx, true)]);
            self.record_sort(col_idx, true);
        }
        if let Some(col_idx) = action.sort_rows_desc_by {
            self.sort_tab_rows(self.active_tab, &[(col_idx, false)]);
            self.record_sort(col_idx, false);
        }
        if action.discard_edits && !ro {
            self.tabs[self.active_tab].table.discard_edits();
        }
        if action.toggle_first_row_header && !ro {
            if dbmaster::data::header_rows::has_real_header(&self.tabs[self.active_tab].table.columns) {
                self.apply_header_is_data();
            } else {
                self.apply_header_rows(0, 0);
            }
        }
        // One undo step per click, however many keys share a colour.
        let mut by_colour: Vec<(MarkColor, Vec<MarkKey>)> = Vec::new();
        for (key, color) in action.set_marks.iter().cloned() {
            match by_colour.iter_mut().find(|(c, _)| *c == color) {
                Some((_, keys)) => keys.push(key),
                None => by_colour.push((color, vec![key])),
            }
        }
        if let [(color, keys)] = by_colour.as_slice() {
            self.tabs[self.active_tab]
                .table
                .set_marks(keys.clone(), *color);
        } else {
            for (key, color) in action.set_marks.iter().cloned() {
                self.tabs[self.active_tab].table.set_mark(key, color);
            }
        }
        self.tabs[self.active_tab]
            .table
            .clear_marks(action.clear_marks.iter().cloned());
        if action.clear_all_marks {
            self.tabs[self.active_tab].table.clear_all_marks();
        }
        if action.clear_all_marks || !action.set_marks.is_empty() || !action.clear_marks.is_empty()
        {
            self.tabs[self.active_tab].configured_colours_changed();
        }
        if action.undo && !ro {
            self.do_undo();
        }
        if action.redo && !ro {
            self.do_redo();
        }
        if action.reopen_last_closed_tab {
            self.reopen_last_closed_tab(ctx);
        }
        if action.fit_all_columns {
            self.tabs[self.active_tab]
                .table_state
                .fit_all_columns_requested = true;
        }
        if action.fit_all_rows {
            self.fit_all_rows();
        }
        if let Some(f) = action.copy_as {
            self.do_copy_as(ctx, f);
        }
        if action.fill_down {
            self.fill_down();
        }
        if action.fill_right {
            self.fill_right();
        }
        if action.open_fill_value {
            self.open_value_fill(ctx);
        }
        if action.open_fill_series {
            self.open_fill_series();
        }
    }
}
