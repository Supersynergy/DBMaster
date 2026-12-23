//! Colour counts for the current view, not a second value filter.
//! A scan borrows the active rows in bounded batches and never clones the table.

use std::time::{Duration, Instant};

use dbmaster::data::conditional_format::{CondRule, FormatRow};
use dbmaster::data::{DataTable, MarkColor};
use dbmaster::i18n::t;
use dbmaster::ui::control_row::{control_line, control_row};
use dbmaster::ui::settings::{DialogSize, dialog_header, remember_dialog_rect, size_dialog_window};
use dbmaster::ui::status_bar::format_number;
use dbmaster::ui::theme::ThemeColors;
use eframe::egui;

use crate::app::state::OctaApp;

const ROWS_PER_FRAME: usize = 4096;

#[derive(Default)]
pub(crate) struct Overview {
    pub(super) column: Option<usize>,
    pub(super) restore_open_focus: bool,
    focus_back: bool,
    scan: Option<Scan>,
}

impl Overview {
    pub(crate) fn invalidate(&mut self) {
        self.scan = None;
    }

    pub(super) fn open(&mut self, column: usize) {
        *self = Self {
            column: Some(column),
            focus_back: true,
            ..Self::default()
        };
    }

    fn back(&mut self) {
        *self = Self {
            restore_open_focus: true,
            ..Self::default()
        };
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Counts {
    // Share finished scans across frames; enum order keeps the named palette first.
    fills: std::sync::Arc<std::collections::BTreeMap<MarkColor, usize>>,
    uncoloured: usize,
}

#[derive(Default)]
struct Scan {
    scanned: usize,
    counts: Counts,
}

impl Scan {
    /// An unformatted column needs no row visits. With formats, at most one
    /// batch runs per frame, and a complete result is not scanned again.
    fn advance(
        &mut self,
        table: &DataTable,
        rules: &[CondRule],
        rows: &[usize],
        column: usize,
    ) -> Option<Counts> {
        if self.scanned == rows.len() {
            return Some(self.counts.clone());
        }
        if table.marks.is_empty() && rules.is_empty() {
            self.counts.uncoloured = rows.len();
            self.scanned = rows.len();
            return Some(self.counts.clone());
        }
        let end = self.scanned.saturating_add(ROWS_PER_FRAME).min(rows.len());
        let deadline = Instant::now() + Duration::from_millis(4);
        let has_marks = !table.marks.is_empty();
        for chunk in rows[self.scanned..end].chunks(64) {
            for &row in chunk {
                let mark = if has_marks {
                    table.get_mark_color(row, column)
                } else {
                    None
                };
                let colour = mark.or_else(|| {
                    if rules.is_empty() {
                        return None;
                    }
                    FormatRow::new(rules, table, row).colour(column, || table.get(row, column))
                });
                match colour {
                    Some(colour) => {
                        *std::sync::Arc::make_mut(&mut self.counts.fills)
                            .entry(colour)
                            .or_default() += 1
                    }
                    None => self.counts.uncoloured += 1,
                }
            }
            self.scanned += chunk.len();
            if Instant::now() >= deadline {
                break;
            }
        }
        (self.scanned == rows.len()).then(|| self.counts.clone())
    }
}

pub(super) fn render(app: &mut OctaApp, ctx: &egui::Context, column: usize) {
    let tab = &mut app.tabs[app.active_tab];
    let Some(info) = tab.table.columns.get(column) else {
        tab.column_colour_overview.back();
        ctx.request_repaint();
        return;
    };
    let columns = &tab.table.columns;
    let name = &info.name;
    let incomplete = tab.colour_filter_needs_full_table();
    let active = tab.colour_filters.get(&column).copied();
    let total = tab.filtered_rows.len();
    let overview = &mut tab.column_colour_overview;
    let mut size = tab.column_filter_size;
    let previous_size = size;
    let minimized = size == DialogSize::Minimized;

    let dialog_id = egui::Id::new("octa_column_filter_dialog");
    let window = egui::Window::new("Column Filter")
        .title_bar(false)
        .collapsible(false);
    let window = size_dialog_window(ctx, dialog_id, size, window, |w| {
        w.resizable(true)
            .default_width(460.0)
            .default_height(540.0)
            .min_width(320.0)
            .min_height(240.0)
    });
    let mut close = false;
    let mut back = false;
    let mut clear = false;
    let mut next = None;
    let mut picked = None;
    let inner = window.show(ctx, |ui| {
        close = dialog_header(
            ui,
            "column_filter_header",
            egui::RichText::new(t("facet.colour_overview")),
            &mut size,
        );
        if minimized {
            return;
        }

        egui::Panel::bottom("column_filter_footer")
            .frame(egui::Frame::default().inner_margin(egui::Margin::symmetric(0, 8)))
            .show(ui, |ui| {
                control_row(ui, |ui| {
                    let back_button = ui
                        .button(t("facet.colours_back"))
                        .on_hover_text(t("facet.colours_back_hint"));
                    if overview.focus_back && back_button.enabled() {
                        back_button.request_focus();
                        overview.focus_back = false;
                    }
                    back = back_button.clicked();
                    let hint = t("facet.colours_clear_hint");
                    clear = ui
                        .add_enabled(active.is_some(), egui::Button::new(t("facet.clear")))
                        .on_hover_text(&hint)
                        .on_disabled_hover_text(hint)
                        .clicked();
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::default())
            .show(ui, |ui| {
                control_line(ui, |ui| {
                    ui.label(t("dialog.cf_column"));
                    egui::ComboBox::from_id_salt("colour_overview_column")
                        .selected_text(name)
                        .truncate()
                        .width(180.0)
                        .show_ui(ui, |ui| {
                            for (idx, info) in columns.iter().enumerate() {
                                if ui.selectable_label(idx == column, &info.name).clicked() {
                                    next = Some(idx);
                                }
                            }
                        })
                        .response
                        .on_hover_text(t("facet.colour_overview_hint"));
                });
                ui.separator();

                if incomplete {
                    ui.weak(t("facet.colour_full_table"));
                    return;
                }
                ui.weak(t("facet.colour_overview_hint"));
                let scan = overview.scan.get_or_insert_with(Scan::default);
                let counts = (!tab.filter_dirty)
                    .then(|| {
                        scan.advance(
                            &tab.table,
                            &tab.conditional_format_rules,
                            &tab.filtered_rows,
                            column,
                        )
                    })
                    .flatten();
                let Some(counts) = counts else {
                    control_line(ui, |ui| {
                        ui.spinner();
                        ui.weak(t("loadall.counting"));
                    });
                    if total != 0 && !tab.filter_dirty {
                        ui.add(
                            egui::ProgressBar::new(scan.scanned as f32 / total as f32)
                                .show_percentage(),
                        );
                    }
                    ctx.request_repaint();
                    return;
                };
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for (&colour, &count) in counts.fills.iter() {
                        control_line(ui, |ui| {
                            let (rect, _) = ui
                                .allocate_exact_size(egui::Vec2::splat(12.0), egui::Sense::hover());
                            ui.painter()
                                .rect_filled(rect, 3.0, ThemeColors::mark_swatch(colour));
                            let label = bucket_label(&colour.label_t(), count);
                            if ui
                                .selectable_label(active == Some(colour), label)
                                .on_hover_text(t("facet.by_colour_hint"))
                                .clicked()
                            {
                                picked = Some(colour);
                            }
                        });
                    }
                    ui.label(bucket_label(&t("facet.uncoloured"), counts.uncoloured));
                });
            });
    });
    if let Some(inner) = inner {
        remember_dialog_rect(ctx, dialog_id, previous_size, inner.response.rect);
    }
    tab.column_filter_size = size;

    if close {
        *overview = Overview::default();
        tab.column_filter_value_search.clear();
        tab.column_filter_draft_allowed.clear();
        tab.column_filter_shape_draft = None;
        tab.show_column_filter = false;
    } else if back {
        overview.back();
        ctx.request_repaint();
    } else if clear {
        overview.focus_back = true;
        tab.filter_dirty |= tab.colour_filters.remove(&column).is_some();
        ctx.request_repaint();
    } else if let Some(next) = next.filter(|&next| next != column) {
        overview.column = Some(next);
        overview.invalidate();
        ctx.request_repaint();
    } else if let Some(colour) = picked {
        app.apply_colour_filter(column, colour);
        ctx.request_repaint();
    }
}

fn bucket_label(label: &str, count: usize) -> String {
    format!("{label} ({})", format_number(count))
}

#[cfg(test)]
#[path = "column_colour_overview_tests.rs"]
mod tests;
