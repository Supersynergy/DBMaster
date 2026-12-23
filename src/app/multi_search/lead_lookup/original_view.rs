//! A read-only view over a verified native record, independent of the grid.

use eframe::egui;
use dbmaster::{
    data::{CellValue, DataTable},
    i18n::t,
};

pub(super) struct Preview<'a> {
    pub(super) table: &'a DataTable,
    pub(super) matched: usize,
}

pub(super) fn show(
    ctx: &egui::Context,
    id: &'static str,
    title: String,
    source: String,
    record: Option<Preview<'_>>,
    notice: Option<String>,
) -> bool {
    let mut close = false;
    let width = ctx.viewport_rect().width();
    let height = ctx.viewport_rect().height();
    egui::Window::new(title)
        .id(egui::Id::new(id))
        .collapsible(false)
        .default_width((width - 32.).clamp(240., 620.))
        .max_height((height - 110.).clamp(135., 470.))
        .show(ctx, |ui| {
            ui.add(egui::Label::new(egui::RichText::new(&source).strong()).truncate())
                .on_hover_text(&source);
            ui.small(t("lead_original.read_only"));
            if let Some(notice) = notice {
                ui.label(notice);
            }
            ui.separator();
            if let Some(record) = record {
                let cols = record.table.col_count();
                let row_height =
                    (ui.text_style_height(&egui::TextStyle::Body) * 2.0 + 8.0).max(43.0);
                egui::ScrollArea::vertical()
                    .max_height((height - 245.).clamp(92., 310.))
                    .show_rows(ui, row_height, cols, |ui, range| {
                        for i in range {
                            // Make the verified cell visible even if it is
                            // the last column of a wide physical row.
                            let index = if i == 0 {
                                record.matched
                            } else if i <= record.matched {
                                i - 1
                            } else {
                                i
                            };
                            let column = &record.table.columns[index].name;
                            let title = if index == record.matched {
                                format!("{}: {column}", t("lead_original.match"))
                            } else {
                                column.clone()
                            };
                            let value = preview(record.table.get(0, index));
                            ui.allocate_ui_with_layout(
                                egui::vec2(ui.available_width(), row_height),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(egui::RichText::new(title).strong())
                                            .truncate(),
                                    )
                                    .on_hover_text(column);
                                    ui.add(egui::Label::new(&value).truncate().selectable(true))
                                        .on_hover_text(value);
                                },
                            );
                        }
                    });
            } else {
                ui.label(t("lead_original.checking"));
            }
            ui.separator();
            close = ui
                .button(t("common.close"))
                .on_hover_text(t("tabmem.close_hint"))
                .clicked();
        });
    !close
}

fn preview(value: Option<&CellValue>) -> String {
    match value {
        None | Some(CellValue::Null) => "NULL".into(),
        Some(CellValue::Binary(bytes)) => format!("BLOB ({} B)", bytes.len()),
        Some(CellValue::String(raw)) => match raw.char_indices().nth(512) {
            Some((end, _)) => format!("{} ...", &raw[..end]),
            None => raw.clone(),
        },
        Some(value) => value.to_string(),
    }
}
