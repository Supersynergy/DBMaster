//! Thin wrapper around the shared `ui::table_picker` widget; dispatches its
//! [`TablePickerAction`] back to [`OctaApp::load_tables`].

use eframe::egui;

use dbmaster::ui;

use super::super::state::OctaApp;

pub(crate) fn render_table_picker(app: &mut OctaApp, ctx: &egui::Context) {
    let Some(state) = app.pending_table_picker.as_mut() else {
        return;
    };
    let action = ui::table_picker::render_table_picker(ctx, state);
    match action {
        ui::table_picker::TablePickerAction::None => {}
        ui::table_picker::TablePickerAction::OpenAll => {
            let state = app.pending_table_picker.take().expect("picker is open");
            app.gallery_table_picker = false;
            let names = state.tables.iter().map(|t| t.qualified_name()).collect();
            app.load_tables(state.path, names, Some(&state.format_name));
        }

        ui::table_picker::TablePickerAction::Cancel => {
            app.gallery_table_picker = false;
            app.pending_table_picker = None;
        }
        ui::table_picker::TablePickerAction::Open(path, names) => {
            let reader_name = state.format_name.clone();
            app.pending_table_picker = None;
            app.load_tables(path, names, Some(&reader_name));
        }
    }
}

#[cfg(test)]
#[path = "table_picker_tests.rs"]
mod tests;
