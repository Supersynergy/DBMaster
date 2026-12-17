//! "Insert Column" modal dialog: name + type + insert position + formula.
//! On confirm, evaluate the formula only for the previewed output rows.

use std::collections::HashMap;
use std::fmt::Write;
use std::ops::Range;

use eframe::egui;
use egui::{RichText, Ui};

use dbmaster::data::{self, CellValue};
use dbmaster::i18n::t;
use dbmaster::ui::settings::{
    DialogSize, center_on_first_show, dialog_header, remember_dialog_rect, size_dialog_window,
};

use super::super::init::COLUMN_TYPES;
use super::super::state::{OctaApp, TabState};

// Used by the library evaluator as well. Keep the library's formula API
// unchanged while ensuring E3 in 1E3 isn't mistaken for a cell to shift.
#[path = "../../data/formulas_dispersion.rs"]
mod dispersion;
#[path = "formula_examples.rs"]
mod formula_examples;
#[path = "formula_forecast_fill.rs"]
mod formula_forecast_fill;
#[path = "../../data/formula_lex.rs"]
mod formula_lex;
#[path = "formula_rank_fill.rs"]
mod formula_rank_fill;
#[path = "formula_scope.rs"]
mod formula_scope;
use formula_scope::{Draft, Scope, Targets};
pub(crate) use formula_examples::FormulaExamples;
#[path = "related_column.rs"]
mod related_column;
#[path = "related_column_dialog.rs"]
mod related_column_dialog;
pub(crate) use related_column::hash_cell as hash_relation_cell;
pub(crate) use related_column::sum_proven_cells;
pub(crate) use related_column_dialog::Recipe as RelatedRecipe;

pub(crate) struct HistoryPin {
    checkpoint: usize,
    live: std::sync::Weak<std::sync::atomic::AtomicBool>,
}

impl TabState {
    /// Physical anchor for the current undo prefix. A recreated, byte-identical
    /// prefix after Undo cannot revive a confirmed column or calculation.
    pub(crate) fn pin_related_history(&self) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
        use std::sync::{Arc, atomic::AtomicBool};
        let live = Arc::new(AtomicBool::new(true));
        let mut pins = self
            .related_history_pins
            .lock()
            .expect("related history pins");
        pins.retain(|entry| entry.live.strong_count() > 0);
        pins.push(HistoryPin {
            checkpoint: self.table.undo_stack.len(),
            live: Arc::downgrade(&live),
        });
        live
    }

    pub(crate) fn fence_related_history(&mut self, current: Option<usize>) {
        use std::sync::atomic::Ordering;
        let pins = self
            .related_history_pins
            .get_mut()
            .expect("related history pins");
        pins.retain(|entry| {
            let Some(live) = entry.live.upgrade() else {
                return false;
            };
            if current.is_some_and(|len| len >= entry.checkpoint) {
                true
            } else {
                live.store(false, Ordering::Relaxed);
                false
            }
        });
    }
}

impl OctaApp {
    fn grouped_references(&self) -> impl Iterator<Item = &TabState> {
        self.tabs.iter().enumerate().filter_map(|(index, tab)| {
            (index != self.active_tab
                && tab.table.col_count() > 0
                && related_column_dialog::complete(tab))
            .then_some(tab)
        })
    }

    pub(crate) fn grouped_relationship_unavailable(&self) -> Option<String> {
        if self.is_readonly() {
            return Some(t("context_menu.header_row_readonly"));
        }
        let Some(tab) = self.tabs.get(self.active_tab) else {
            return Some(t("greyed.need_table"));
        };
        if tab.show_add_column_dialog {
            return Some(t("related_group.finish_draft"));
        }
        if tab.table.row_count() == 0
            || !related_column_dialog::complete(tab)
            || self.grouped_references().next().is_none()
        {
            return Some(t("related_group.need_tables"));
        }
        None
    }

    pub(crate) fn open_grouped_relationship(&mut self, ctx: &egui::Context) {
        if self.grouped_relationship_unavailable().is_some() {
            return;
        }
        let reference = {
            let mut candidates = self.grouped_references();
            let first = candidates.next().map(|tab| tab.id.0);
            if candidates.next().is_none() {
                first
            } else {
                None
            }
        };
        let tab = &mut self.tabs[self.active_tab];
        tab.new_col_name.clear();
        tab.new_col_type = "String".into();
        tab.new_col_formula.clear();
        tab.insert_col_at = tab.table_state.selected_cell.map(|(_, c)| c + 1);
        tab.insert_col_at_text.clear();
        tab.show_add_column_dialog = true;
        tab.new_col_examples = None;
        tab.new_col_preview = None;
        let dialog_id = egui::Id::new("octa_add_column_dialog");
        ctx.data_mut(|d| {
            d.insert_temp(
                dialog_id.with(("related_column", tab.id)),
                related_column_dialog::Draft::open_groups(reference),
            );
            d.insert_temp(dialog_id.with("octa_dlg_size"), DialogSize::Normal);
        });
    }

    pub(crate) fn open_related_refresh(&mut self, ctx: &egui::Context) {
        let tab = &mut self.tabs[self.active_tab];
        let Some(draft) = related_column_dialog::Draft::open_refresh(tab) else {
            return;
        };
        let dialog_id = egui::Id::new("octa_add_column_dialog");
        ctx.data_mut(|d| {
            d.insert_temp(dialog_id.with(("related_column", tab.id)), draft);
            d.insert_temp(dialog_id.with("octa_dlg_size"), DialogSize::Normal);
        });
        tab.show_add_column_dialog = true;
        tab.new_col_examples = None;
    }

    pub(crate) fn open_formula_dependencies(&mut self, ctx: &egui::Context) {
        let tab = &self.tabs[self.active_tab];
        let dialog_id = egui::Id::new("octa_add_column_dialog");
        let related_id = dialog_id.with(("related_column", tab.id));
        let existing = tab.show_add_column_dialog.then(|| {
            ctx.data_mut(|d| d.get_temp::<related_column_dialog::Draft>(related_id))
        }).flatten().filter(|draft| draft.enabled);
        let Some(mut draft) = existing.or_else(|| related_column_dialog::Draft::open_refresh(tab)) else {
            return;
        };
        draft.open_graph(self, dbmaster::i18n::current_language() == "de");
        ctx.data_mut(|d| {
            d.insert_temp(related_id, draft);
            d.insert_temp(dialog_id.with("octa_dlg_size"), DialogSize::Normal);
        });
        let tab = &mut self.tabs[self.active_tab];
        tab.show_add_column_dialog = true;
        tab.new_col_examples = None;
    }

    pub(crate) fn open_formula_scope(&mut self, ctx: &egui::Context) {
        if self.is_readonly() {
            return;
        }
        let tab = &mut self.tabs[self.active_tab];
        if !tab.show_add_column_dialog {
            tab.new_col_name.clear();
            tab.new_col_type = "String".into();
            tab.new_col_formula.clear();
            tab.insert_col_at = tab.table_state.selected_cell.map(|(_, c)| c + 1);
            tab.insert_col_at_text.clear();
        }
        if tab.new_col_formula.trim().is_empty() {
            tab.new_col_formula = "=".into();
        }
        tab.show_add_column_dialog = true;
        tab.new_col_examples = None;
        tab.new_col_preview = None;
        let dialog_id = egui::Id::new("octa_add_column_dialog");
        ctx.data_mut(|d| {
            d.remove_temp::<related_column_dialog::Draft>(dialog_id.with(("related_column", tab.id)));
            d.insert_temp(dialog_id.with("octa_dlg_size"), DialogSize::Normal);
        });
    }

    pub(crate) fn open_formula_examples(&mut self) {
        self.open_formula_examples_with_query(None);
    }

    pub(crate) fn open_formula_examples_with_query(&mut self, example: Option<&str>) {
        if self.is_readonly() {
            return;
        }
        let tab = &mut self.tabs[self.active_tab];
        let Some(mut picker) = FormulaExamples::open(tab) else {
            return;
        };
        if let Some(name) = example {
            picker.prefill(name);
        }
        if !tab.show_add_column_dialog {
            tab.show_add_column_dialog = true;
            tab.new_col_name.clear();
            tab.new_col_type = "String".into();
            tab.new_col_formula.clear();
            tab.new_col_preview = None;
            tab.insert_col_at = tab.table_state.selected_cell.map(|(_, c)| c + 1);
            tab.insert_col_at_text.clear();
        }
        tab.new_col_examples = Some(picker);
    }
}

fn formula_input_id(dialog_id: egui::Id, tab: &TabState) -> egui::Id {
    dialog_id.with(("formula", tab.id))
}

pub(crate) fn render_add_column_dialog(app: &mut OctaApp, ctx: &egui::Context) {
    if !app.tabs[app.active_tab].show_add_column_dialog {
        return;
    }
    let mut should_add = false;
    let mut close = false;

    // The dialog has no dedicated state struct (its fields live on TabState),
    // so persist the window-size mode in egui temp memory keyed by the dialog
    // id instead of adding another TabState field.
    let dialog_id = egui::Id::new("octa_add_column_dialog");
    let formula_id = formula_input_id(dialog_id, &app.tabs[app.active_tab]);
    let tab = &app.tabs[app.active_tab];
    let scope_id = dialog_id.with(("formula_scope", tab.id));
    let mut scope = ctx
        .data_mut(|d| d.remove_temp::<Draft>(scope_id))
        .unwrap_or_else(|| Draft::new(tab));
    let related_id = dialog_id.with(("related_column", tab.id));
    let mut related = ctx
        .data_mut(|d| d.remove_temp::<related_column_dialog::Draft>(related_id))
        .unwrap_or_default();
    let mode_before = related.enabled;
    let de = dbmaster::i18n::current_language() == "de";
    let writable = !app.is_readonly();
    let size_key = dialog_id.with("octa_dlg_size");
    let mut size = ctx.data_mut(|d| d.get_temp::<DialogSize>(size_key).unwrap_or_default());
    let minimized = size == DialogSize::Minimized;

    let center = center_on_first_show(ctx, egui::vec2(360.0, 320.0));
    let window = egui::Window::new("octa_add_column")
        .title_bar(false)
        .collapsible(false);
    let window = size_dialog_window(ctx, dialog_id, size, window, |w| {
        w.resizable(true).default_width(360.0).default_pos(center)
    });

    let inner = window.show(ctx, |ui| {
        if dialog_header(
            ui,
            "add_column_header",
            RichText::new(dbmaster::i18n::t("dialog.add_column_title")),
            &mut size,
        ) {
            close = true;
        }

        if minimized {
            return;
        }

        egui::Panel::bottom("add_column_footer")
            .frame(egui::Frame::default().inner_margin(egui::Margin::symmetric(0, 8)))
            .show(ui, |ui| {
                dbmaster::ui::control_row::control_line(ui, |ui| {
                    let refresh = related.is_refresh();
                    let tab = &app.tabs[app.active_tab];
                    let ordinary_formula = !related.enabled
                        && tab.new_col_formula.trim_start().starts_with('=');
                    let enabled = writable
                        && (refresh || !tab.new_col_name.is_empty())
                        && (!related.enabled || related.ready())
                        && (!ordinary_formula || scope.ready(tab));
                    let caption = if refresh {
                        dbmaster::i18n::t("common.apply")
                    } else {
                        dbmaster::i18n::t("common.add")
                    };
                    let button = ui.add_enabled(enabled, egui::Button::new(caption));
                    let button = if refresh {
                        button
                            .on_hover_text(dbmaster::i18n::t("related_refresh.apply_hint"))
                            .on_disabled_hover_text(dbmaster::i18n::t("related_refresh.check_hint"))
                    } else if ordinary_formula {
                        button.on_disabled_hover_text(dbmaster::i18n::t("formula_scope.stale"))
                    } else {
                        button
                    };
                    if button.clicked() {
                        should_add = true;
                    }
                    if ui.button(dbmaster::i18n::t("common.cancel")).clicked() {
                        close = true;
                    }
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            if !related.is_refresh() {
                dbmaster::ui::control_row::control_line(ui, |ui| {
                    ui.label(dbmaster::i18n::t("dialog.field_name"));
                    let tab = &mut app.tabs[app.active_tab];
                    let name = ui.add(
                        egui::TextEdit::singleline(&mut tab.new_col_name)
                            .id(dialog_id.with(("name", tab.id))),
                    );
                    if related.take_name_focus() {
                        name.request_focus();
                    }
                });
                // Autofill: show existing column names that match what the user
                // has typed so far. Clicking one fills the Name field.
                let typed = app.tabs[app.active_tab].new_col_name.clone();
                if !typed.is_empty() {
                    let lower = typed.to_lowercase();
                    let matches: Vec<String> = app.tabs[app.active_tab]
                        .table
                        .columns
                        .iter()
                        .filter(|c| {
                            let n = c.name.to_lowercase();
                            n != lower && n.contains(&lower)
                        })
                        .take(8)
                        .map(|c| c.name.clone())
                        .collect();
                    if !matches.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(dbmaster::i18n::t("dialog.autofill"))
                                    .size(10.0)
                                    .color(ui.visuals().weak_text_color()),
                            );
                            for name in matches {
                                if ui.small_button(&name).clicked() {
                                    app.tabs[app.active_tab].new_col_name = name;
                                }
                            }
                        });
                    }
                }
            }
            dbmaster::ui::control_row::control_line(ui, |ui| {
                ui.checkbox(
                    &mut related.enabled,
                    if de {
                        "Wert aus Beziehung übernehmen"
                    } else {
                        "Look up a value from another tab"
                    },
                );
            });
            if !related.enabled {
                dbmaster::ui::control_row::control_line(ui, |ui| {
                    ui.label(dbmaster::i18n::t("dialog.field_type"));
                    egui::ComboBox::from_id_salt("col_type_combo")
                        .selected_text(app.tabs[app.active_tab].new_col_type.as_str())
                        .show_ui(ui, |ui| {
                            for t in COLUMN_TYPES {
                                ui.selectable_value(
                                    &mut app.tabs[app.active_tab].new_col_type,
                                    t.to_string(),
                                    *t,
                                );
                            }
                        });
                });
            }
            if !related.is_refresh() {
                ui.add_space(4.0);
                dbmaster::ui::control_row::control_line(ui, |ui| {
                    ui.label(dbmaster::i18n::t("dialog.insert_at_position"));
                    let col_count = app.tabs[app.active_tab].table.col_count();
                    // Plain text input instead of DragValue - DragValue draws
                    // hover spinner arrows that look out of place in this dialog
                    // and the value range is small enough that typing it is
                    // easier than dragging. Empty buffer falls back to
                    // `col_count + 1` (append at end).
                    let target_pos =
                        app.tabs[app.active_tab].insert_col_at.unwrap_or(col_count) + 1;
                    if app.tabs[app.active_tab].insert_col_at_text.is_empty() {
                        app.tabs[app.active_tab].insert_col_at_text = target_pos.to_string();
                    }
                    let parsed = app.tabs[app.active_tab]
                        .insert_col_at_text
                        .trim()
                        .parse::<usize>()
                        .ok();
                    let valid = parsed.is_some_and(|v| (1..=col_count + 1).contains(&v));
                    let buf_is_empty = app.tabs[app.active_tab].insert_col_at_text.is_empty();
                    let buf = &mut app.tabs[app.active_tab].insert_col_at_text;
                    let mut text_edit = egui::TextEdit::singleline(buf).desired_width(48.0);
                    if !valid && !buf_is_empty {
                        text_edit = text_edit.text_color(egui::Color32::from_rgb(220, 80, 80));
                    }
                    if ui.add(text_edit).changed()
                        && let Some(v) = app.tabs[app.active_tab]
                            .insert_col_at_text
                            .trim()
                            .parse::<usize>()
                            .ok()
                            .filter(|v| (1..=col_count + 1).contains(v))
                    {
                        app.tabs[app.active_tab].insert_col_at = Some(v - 1);
                    }
                    ui.label(format!("/ {}", col_count + 1));
                });
            }
            if related.enabled {
                // Scroll the entire relationship form, not just its proof list.
                // More operations and filter fields must fit on small screens.
                egui::ScrollArea::vertical()
                    .id_salt("related_form_scroll")
                    .auto_shrink([false, true])
                    .show(ui, |ui| related.render(app, ui, de, writable));
                return;
            }
            let tab = &mut app.tabs[app.active_tab];
            dbmaster::ui::control_row::control_line(ui, |ui| {
                let label = ui.label(dbmaster::i18n::t("dialog.field_formula"));
                ui.add(
                    egui::TextEdit::singleline(&mut tab.new_col_formula)
                        .id(formula_id)
                        .hint_text(dbmaster::i18n::t("dialog.formula_hint")),
                )
                .labelled_by(label.id)
                .on_hover_text(dbmaster::i18n::t("dialog.formula_hint"));
            });
            scope.render(tab, ui);
            dbmaster::ui::control_row::control_row(ui, |ui| {
                render_formula_examples_button(tab, ui, writable);
                render_formula_preview(tab, ui, &mut scope);
            });
            if tab.new_col_type == "Date32" && preview_expression(&tab.new_col_formula).is_some() {
                ui.add(
                    egui::Label::new(
                        RichText::new(dbmaster::i18n::t("dialog.formula_date32_hint")).weak(),
                    )
                    .wrap(),
                );
            }
            ui.label(
                RichText::new(dbmaster::i18n::t("dialog.add_column_tip"))
                    .size(10.0)
                    .color(ui.visuals().weak_text_color()),
            );
        });
    });

    if let Some(inner) = inner {
        remember_dialog_rect(ctx, dialog_id, size, inner.response.rect);
    }
    let tab = &mut app.tabs[app.active_tab];
    if tab.new_col_examples.is_some() && !minimized {
        related.enabled = false;
        // Only the frontmost dialog can handle confirmation in this frame.
        should_add = false;
        close = false;
        formula_examples::render(ctx, tab, formula_id, writable);
    }
    if related.enabled != mode_before {
        should_add = false;
    }
    let mut lineage = None;
    if !close {
        related.take_case_request(app, de);
    }
    if !close && !should_add && related.enabled {
        lineage = related.take_lineage_request(app, de);
        close |= lineage.is_some();
    }
    if should_add && !close && related.enabled {
        should_add = false;
        match related.apply(app, de) {
            Ok(()) => close = true,
            Err(error) => related.report_error(error),
        }
    }
    let mut formula_result = None;
    if should_add && !close {
        should_add = false;
        match apply_formula_scope(app, &scope) {
            Ok(result) => {
                formula_result = result;
                close = true;
            }
            Err(error) => {
                scope.reject(error);
                app.tabs[app.active_tab].new_col_preview = None;
            }
        }
    }
    // Persist size for the next frame; reset to Normal once the dialog closes
    // so a leftover Minimized/Maximized doesn't carry into the next open.
    ctx.data_mut(|d| {
        d.insert_temp(
            size_key,
            if close || should_add {
                DialogSize::Normal
            } else {
                size
            },
        )
    });

    if !close {
        ctx.data_mut(|d| d.insert_temp(scope_id, scope));
    }
    if !close && !should_add && related.enabled {
        ctx.data_mut(|d| d.insert_temp(related_id, related));
    }
    if close {
        let tab = &mut app.tabs[app.active_tab];
        tab.show_add_column_dialog = false;
        tab.insert_col_at_text.clear();
        tab.new_col_preview = None;
        tab.new_col_examples = None;
    }
    if let Some(mut tab) = formula_result {
        tab.filter_dirty = true;
        app.tabs.push(tab);
        app.active_tab = app.tabs.len() - 1;
    }
    if let Some(report) = lineage {
        let mut tab = TabState::new(app.settings.default_search_mode);
        tab.table = report.table;
        tab.custom_tab_label = Some(dbmaster::i18n::t("related_refresh.lineage"));
        tab.tab_hint = Some(report.detail.clone());
        tab.parse_error_banner = Some(report.detail);
        app.tabs.push(tab);
        app.active_tab = app.tabs.len() - 1;
    }
}

fn render_formula_examples_button(tab: &mut TabState, ui: &mut Ui, writable: bool) {
    use dbmaster::i18n::t;
    let picker = writable.then(|| FormulaExamples::open(tab)).flatten();
    let hint = t("dialog.formula_examples_hint");
    let button = ui.add_enabled(
        picker.is_some(),
        egui::Button::new(t("dialog.formula_examples")).small(),
    );
    let button = if picker.is_some() {
        button.on_hover_text(hint)
    } else {
        let why = if writable {
            t("greyed.need_table")
        } else {
            t("context_menu.header_row_readonly")
        };
        button.on_disabled_hover_text(dbmaster::ui::menu_entry::disabled_tip(&hint, &why))
    };
    if button.clicked() {
        tab.new_col_examples = picker;
    }
}

const PREVIEW_ROWS: usize = 3;

#[derive(Clone, Eq, PartialEq)]
struct PreviewStamp {
    rows: usize,
    cols: usize,
    offset: usize,
    undo: usize,
    redo: usize,
    edits: usize,
}

impl PreviewStamp {
    fn new(table: &data::DataTable) -> Self {
        Self {
            rows: table.row_count(),
            cols: table.col_count(),
            offset: table.row_offset,
            undo: table.undo_stack.len(),
            redo: table.redo_stack.len(),
            edits: table.edits.len(),
        }
    }
}

#[derive(Default)]
struct PreviewAnchor {
    selected_row: Option<usize>,
    visible_at: Option<usize>,
}

fn visible_preview_rows(tab: &TabState, at: usize) -> impl Iterator<Item = usize> + '_ {
    tab.filtered_rows
        .get(at..)
        .unwrap_or_default()
        .iter()
        .copied()
        .take(PREVIEW_ROWS)
        .filter(|&row| row < tab.table.row_count())
}

pub(crate) struct FormulaPreview {
    input: String,
    stamp: PreviewStamp,
    anchor: PreviewAnchor,
    rows: Vec<usize>,
    values: Vec<Option<f64>>,
    first_bad: Option<data::FormulaBadCell>,
}

fn preview_expression(input: &str) -> Option<&str> {
    input
        .trim()
        .strip_prefix('=')
        .filter(|f| !f.trim().is_empty())
}

impl FormulaPreview {
    #[cfg(test)]
    fn read(input: &str, table: &data::DataTable) -> Option<Self> {
        let rows = (0..table.row_count().min(PREVIEW_ROWS)).collect();
        Self::read_rows(input, table, PreviewAnchor::default(), rows)
    }

    fn capture(tab: &TabState) -> Option<Self> {
        let selected_row = tab.table_state.selected_cell.map(|(row, _)| row);
        let visible_at = selected_row
            .filter(|&row| row < tab.table.row_count())
            .and_then(|row| tab.filtered_rows.iter().position(|&visible| visible == row));
        let rows = match visible_at {
            Some(at) => visible_preview_rows(tab, at).collect(),
            None => (0..tab.table.row_count().min(PREVIEW_ROWS)).collect(),
        };
        let anchor = PreviewAnchor {
            selected_row,
            visible_at,
        };
        Self::read_rows(&tab.new_col_formula, &tab.table, anchor, rows)
    }

    fn read_rows(
        input: &str,
        table: &data::DataTable,
        anchor: PreviewAnchor,
        rows: Vec<usize>,
    ) -> Option<Self> {
        let formula = preview_expression(input)?;
        if rows.is_empty() {
            return None;
        }
        let template = FormulaRows::new(formula);
        let mut first_bad = None;
        let mut values = Vec::with_capacity(rows.len());
        if let Some(mut forecast) = formula_forecast_fill::Forecast::prepare(formula, table) {
            for &row in &rows {
                let outcome = forecast.at(row);
                first_bad = first_bad.or(outcome.bad_cell);
                values.push(outcome.value);
            }
        } else if template.relative.is_empty() {
            let outcome = data::evaluate_formula_with_diagnostics(formula, table);
            values.resize(rows.len(), outcome.value);
            first_bad = outcome.bad_cell;
        } else {
            let mut shifted = String::with_capacity(formula.len());
            for &row in &rows {
                let outcome = template
                    .at(row, &mut shifted)
                    .map(|formula| data::evaluate_formula_with_diagnostics(formula, table));
                values.push(outcome.as_ref().and_then(|o| o.value));
                if first_bad.is_none() {
                    first_bad = outcome.and_then(|o| o.bad_cell);
                }
            }
        }
        Some(Self {
            input: input.into(),
            stamp: PreviewStamp::new(table),
            anchor,
            rows,
            values,
            first_bad,
        })
    }

    fn still_matches(&self, tab: &TabState) -> bool {
        self.input == tab.new_col_formula
            && self.stamp == PreviewStamp::new(&tab.table)
            && self.anchor.selected_row == tab.table_state.selected_cell.map(|(row, _)| row)
            && self.anchor.visible_at.is_none_or(|at| {
                // Compare only the few saved positions, never scan the
                // filtered list on each frame to find the selected row.
                self.rows.iter().copied().eq(visible_preview_rows(tab, at))
            })
    }
}

fn preview_display_row(table: &data::DataTable, local_row: usize) -> String {
    dbmaster::ui::status_bar::format_number(
        table.row_offset.saturating_add(local_row).saturating_add(1),
    )
}

fn valid_date_serial(n: f64) -> bool {
    (1.0..=2_958_465.0).contains(&n) && n != 60.0 && n.fract() == 0.0
}

fn date_result(n: f64) -> Option<data::CellValue> {
    if !valid_date_serial(n) {
        return None;
    }
    // Same epoch as the formula evaluator. Let the workbook reader's
    // Calamine type convert the serial rather than invent an offset.
    let (year, month, day, ..) =
        calamine::ExcelDateTime::new(n, calamine::ExcelDateTimeType::DateTime, false)
            .to_ymd_hms_milli();
    let day = chrono::NaiveDate::from_ymd_opt(i32::from(year), u32::from(month), u32::from(day))?;
    Some(data::CellValue::Date(day.to_string()))
}

fn preview_value(value: Option<f64>, field_type: &str) -> Option<String> {
    let value = value?;
    if field_type == "Date32" {
        date_result(value).map(|date| date.to_string())
    } else {
        Some(value.to_string())
    }
}

fn render_formula_preview(tab: &mut TabState, ui: &mut Ui, scope: &mut Draft) {
    use dbmaster::i18n::t;
    let unavailable = scope.scope.unavailable(tab);
    let enabled = preview_expression(&tab.new_col_formula).is_some() && unavailable.is_none();
    let hint = t("dialog.formula_preview_hint");
    let button = ui.add_enabled(enabled, egui::Button::new(t("dialog.pv_preview")).small());
    let button = if enabled {
        button.on_hover_text(&hint)
    } else {
        let why = t(unavailable.unwrap_or("dialog.formula_hint"));
        button.on_disabled_hover_text(dbmaster::ui::menu_entry::disabled_tip(&hint, &why))
    };
    let popup_id = egui::Popup::default_response_id(&button);
    if !enabled
        || !scope.ready(tab)
        || tab.filter_dirty
        || !tab
            .new_col_preview
            .as_ref()
            .is_some_and(|p| p.still_matches(tab))
    {
        tab.new_col_preview = None;
        egui::Popup::close_id(ui.ctx(), popup_id);
    }
    if button.clicked() && !egui::Popup::is_id_open(ui.ctx(), popup_id) {
        // Bind all output rows before evaluating any of the examples.
        tab.new_col_preview = scope.preview(tab);
    }
    if let Some(preview) = &tab.new_col_preview {
        egui::Popup::menu(&button).show(|ui| {
            ui.set_max_width(310.0);
            ui.add(egui::Label::new(RichText::new(&hint).weak()).wrap());
            if let Some((area, count)) = scope.caption() {
                ui.label(area);
                ui.label(count);
            }
            ui.separator();
            let mut skipped = 0;
            for (&row, &value) in preview.rows.iter().zip(&preview.values) {
                let value = preview_value(value, &tab.new_col_type).unwrap_or_else(|| {
                    skipped += 1;
                    "-".to_owned()
                });
                let label = format!(
                    "{} {}: {value}",
                    t("dialog.formula_row"),
                    preview_display_row(&tab.table, row)
                );
                ui.add(egui::Label::new(&label).truncate())
                    .on_hover_text(label);
            }
            if skipped > 0 {
                ui.separator();
                ui.label(skipped_message(
                    &tab.table,
                    skipped,
                    preview.values.len(),
                    preview.first_bad.as_ref(),
                ));
            }
        });
    }
}

fn skipped_message(
    table: &data::DataTable,
    skipped: usize,
    total: usize,
    bad: Option<&data::FormulaBadCell>,
) -> String {
    use dbmaster::i18n::t;
    let mut banner = format!(
        "{} {skipped}/{total} {}.",
        t("dialog.formula_skipped"),
        t("dialog.formula_rows")
    );
    if let Some(bad) = bad {
        let name = table
            .columns
            .get(bad.col)
            .map(|c| c.name.as_str())
            .unwrap_or("?");
        let first_ref = t("dialog.formula_first_ref");
        let row = t("dialog.formula_row");
        let number = preview_display_row(table, bad.row);
        let content = &bad.content;
        banner.push_str(&format!(
            " {first_ref} \"{name}\", {row} {number} = {content:?}"
        ));
    }
    banner
}

/// Find the decimal row spans once. The evaluator still validates the whole
/// expression. This template only rewrites a relative row, never its column,
/// an anchored row or an invalid row zero.
struct FormulaRows<'a> {
    source: &'a str,
    relative: Vec<(Range<usize>, usize)>,
}

impl<'a> FormulaRows<'a> {
    fn new(source: &'a str) -> Self {
        let mut relative = Vec::new();
        let bytes = source.as_bytes();
        let mut i = 0;
        while let Some(byte) = bytes.get(i) {
            if *byte == b'"' {
                i += 1;
                // A doubled quote belongs to the criterion text. Never shift
                // a cell-like identifier anywhere inside a quoted literal.
                while let Some(&quoted) = bytes.get(i) {
                    i += 1;
                    if quoted == b'"' {
                        if bytes.get(i) == Some(&b'"') {
                            i += 1;
                        } else {
                            break;
                        }
                    }
                }
                continue;
            }
            if *byte == b'.'
                && let Some(end) = formula_lex::dotted_suffix_end(bytes, i)
            {
                i = end;
                continue;
            }
            if byte.is_ascii_digit() || *byte == b'.' {
                let Some(end) = formula_lex::number_end(bytes, i) else {
                    break; // preserve malformed literals for evaluator rejection
                };
                i = end;
                continue;
            }
            if !byte.is_ascii_alphabetic() {
                i += 1;
                continue;
            }
            let name_start = i;
            while bytes.get(i).is_some_and(u8::is_ascii_alphabetic) {
                i += 1;
            }
            // A dollar sign here ends the match: the following digits don't
            // move, unlike those in e.g. `$A1` where only the column is fixed.
            let start = i;
            while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                i += 1;
            }
            if start != i
                && (name_start == 0 || bytes[name_start - 1] != b'$')
                && formula_lex::numbered_function(bytes, name_start, i)
            {
                continue;
            }
            if start != i
                && let Ok(row @ 1..) = source[start..i].parse::<usize>()
            {
                relative.push((start..i, row));
            }
        }
        Self { source, relative }
    }

    /// Only cache whole calls whose moving references are bare cells in
    /// a supported argument slot. Range endpoints and other expressions
    /// cannot be keyed by those cells' values alone.
    fn memo_inputs(&self) -> Option<Vec<(usize, usize)>> {
        if !(1..=MAX_MEMO_INPUTS).contains(&self.relative.len()) {
            return None;
        }
        let open = self.source.find('(')?;
        let body = self.source[open + 1..].trim_ascii_end().strip_suffix(')')?;
        let name = self.source[..open].trim_ascii().to_uppercase();
        let accepts = |arg: usize| match name.as_str() {
            "XLOOKUP" | "XVERWEIS" | "XMATCH" | "XVERGLEICH" | "MATCH" | "VERGLEICH"
            | "VLOOKUP" | "SVERWEIS" | "HLOOKUP" | "WVERWEIS" | "NUMBERVALUE" | "ZAHLENWERT"
            | "FORECAST.LINEAR" | "PROGNOSE.LINEAR" | "FORECAST" | "PROGNOSE" => arg == 0,
            "COUNTIF" | "ZÄHLENWENN" | "SUMIF" | "SUMMEWENN" | "AVERAGEIF" | "MITTELWERTWENN" => {
                arg == 1
            }
            "COUNTIFS" | "ZÄHLENWENNS" => arg % 2 == 1,
            "PERCENTILE.INC" | "PERCENTILE.EXC" | "PERCENTILE" | "QUANTIL.INKL"
            | "QUANTIL.EXKL" | "QUANTIL" | "QUARTILE.INC" | "QUARTILE.EXC" | "QUARTILE.INKL"
            | "QUARTILE.EXKL" | "QUARTILE" => arg == 1,
            "SUMIFS" | "SUMMEWENNS" | "AVERAGEIFS" | "MITTELWERTWENNS" | "MINIFS" | "MINWENNS"
            | "MAXIFS" | "MAXWENNS" => arg >= 2 && arg % 2 == 0,
            _ => false,
        };
        // Scan just the top-level arguments. Doubled quotes toggle twice,
        // so punctuation inside a quoted string remains part of that string.
        let mut inputs = Vec::with_capacity(self.relative.len());
        let mut moving = self.relative.iter().peekable();
        let (mut start, mut arg, mut depth, mut quoted) = (open + 1, 0, 0usize, false);
        for (relative_end, ch) in body.bytes().chain([b',']).enumerate() {
            let end = open + 1 + relative_end;
            match ch {
                b'"' => quoted = !quoted,
                b'(' if !quoted => depth += 1,
                b')' if !quoted => depth = depth.checked_sub(1)?,
                b',' | b';' if !quoted && depth == 0 => {
                    if let Some((span, row)) = moving.peek()
                        && span.start < end
                    {
                        if !accepts(arg) {
                            return None;
                        }
                        let raw = &self.source[start..end];
                        let trimmed = raw.trim_ascii_start();
                        let leading = raw.len() - trimmed.len();
                        let trimmed = trimmed.trim_ascii_end();
                        let cell = trimmed.strip_prefix('$').unwrap_or(trimmed);
                        let letters = cell.bytes().take_while(u8::is_ascii_alphabetic).count();
                        let (column, digits) = cell.split_at(letters);
                        let digit_start = start + leading + (trimmed.len() - cell.len()) + letters;
                        if letters == 0 || *span != (digit_start..digit_start + digits.len()) {
                            return None;
                        }
                        let col = formula_lex::column_index(column.as_bytes())?;
                        inputs.push((*row, col));
                        moving.next();
                    }
                    start = end + 1;
                    arg += 1;
                }
                _ => {}
            }
        }
        (!quoted && depth == 0 && moving.next().is_none()).then_some(inputs)
    }

    fn at<'b>(&'b self, offset: usize, buffer: &'b mut String) -> Option<&'b str> {
        if offset == 0 || self.relative.is_empty() {
            return Some(self.source);
        }
        buffer.clear();
        let mut copied = 0;
        for (span, row) in &self.relative {
            buffer.push_str(&self.source[copied..span.start]);
            write!(buffer, "{}", row.checked_add(offset)?).ok()?;
            copied = span.end;
        }
        buffer.push_str(&self.source[copied..]);
        Some(buffer)
    }
}

#[derive(Clone, Copy)]
enum RunningAggregate {
    Add(&'static str),
    Average,
    Dispersion(dispersion::Kind),
}

impl RunningAggregate {
    fn named(name: &str) -> Option<Self> {
        for (english, german, kind) in [
            ("SUM", "SUMME", Self::Add("SUM")),
            ("COUNT", "ANZAHL", Self::Add("COUNT")),
            ("COUNTA", "ANZAHL2", Self::Add("COUNTA")),
            ("COUNTBLANK", "ANZAHLLEEREZELLEN", Self::Add("COUNTBLANK")),
            ("AVERAGE", "MITTELWERT", Self::Average),
        ] {
            if name.eq_ignore_ascii_case(english) || name.eq_ignore_ascii_case(german) {
                return Some(kind);
            }
        }
        dispersion::Kind::named(name).map(Self::Dispersion)
    }
}

/// Find one whole single-column call whose first row stays fixed and whose
/// last row advances. Other shapes and modes stay on the regular evaluator.
fn running_range(formula: &str) -> Option<(RunningAggregate, &str, usize, usize)> {
    fn endpoint(s: &str) -> Option<(&str, usize, bool)> {
        let s = s.trim_ascii();
        let s = s.strip_prefix('$').unwrap_or(s);
        let letters = s.bytes().take_while(u8::is_ascii_alphabetic).count();
        let (col, row) = s.split_at(letters);
        let fixed = row.starts_with('$');
        let digits = row.strip_prefix('$').unwrap_or(row);
        if col.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let number = digits.parse::<usize>().ok()?;
        (number > 0).then_some((col, number, fixed))
    }

    let (name, range) = formula.trim().split_once('(')?;
    let kind = RunningAggregate::named(name.trim_ascii_end())?;
    let (a, b) = range.strip_suffix(')')?.split_once(':')?;
    let a = endpoint(a)?;
    let b = endpoint(b)?;
    let (fixed, advancing) = match (a.2, b.2) {
        (true, false) => (a, b),
        (false, true) => (b, a),
        _ => return None,
    };
    (fixed.0.eq_ignore_ascii_case(advancing.0) && fixed.1 <= advancing.1).then_some((
        kind,
        advancing.0,
        fixed.1,
        advancing.1,
    ))
}

type FormulaResults = Vec<(usize, f64)>;

const MAX_MEMO_INPUTS: usize = 8;

#[cfg(test)]
fn fill_running_aggregate(formula: &str, table: &data::DataTable) -> Option<FormulaResults> {
    fill_running_aggregate_rows(formula, table, &Targets::All(table.row_count()))
}

fn fill_running_aggregate_rows(
    formula: &str,
    table: &data::DataTable,
    targets: &Targets,
) -> Option<FormulaResults> {
    let (kind, column, first_start, first_end) = running_range(formula)?;
    let rows = table.row_count();
    if rows == 0 {
        return Some(Vec::new());
    }

    if let RunningAggregate::Dispersion(spread) = kind {
        return running_dispersion(table, spread, column, first_start, first_end, targets);
    }

    // Validate the first range with the ordinary evaluator. Keep the
    // unrounded sum and the count for AVERAGE, not the previous mean.
    let (term_name, mut total, mut count) = match kind {
        RunningAggregate::Add(name) => (name, data::evaluate_formula(formula, table)?, 0.0),
        RunningAggregate::Dispersion(_) => unreachable!("handled before the scalar path"),
        RunningAggregate::Average => {
            let range = format!("{column}{first_start}:{column}{first_end}");
            (
                "AVERAGE",
                data::evaluate_formula(&format!("SUM({range})"), table)?,
                data::evaluate_formula(&format!("COUNT({range})"), table)?,
            )
        }
    };
    let is_mean = matches!(kind, RunningAggregate::Average);
    let fill_rows = rows.min(usize::MAX - first_end + 1);
    let mut results = Vec::with_capacity(targets.len().min(fill_rows));
    let mut next = first_end.min(rows);
    let mut term = format!("{term_name}({column}");
    let prefix = term.len();

    for offset in targets.iter().take_while(|&row| row < fill_rows) {
        let end = (first_end + offset).min(rows);
        for source in next..end {
            term.truncate(prefix);
            write!(term, "{})", source + 1).ok()?;
            let value = data::evaluate_formula(&term, table);
            if is_mean {
                // A one-cell average returns the coerced numeric value,
                // or None for cells the multi-cell average would skip.
                if let Some(number) = value {
                    total += number;
                    count += 1.0;
                }
            } else {
                total += value?;
            }
        }
        next = end;
        if !is_mean {
            results.push((offset, total));
        } else if count > 0.0 {
            results.push((offset, total / count));
        }
    }
    Some(results)
}

fn running_dispersion(
    table: &data::DataTable,
    kind: dispersion::Kind,
    column: &str,
    first_start: usize,
    first_end: usize,
    targets: &Targets,
) -> Option<FormulaResults> {
    let col = formula_lex::column_index(column.as_bytes())?;
    if col >= table.col_count() {
        return Some(Vec::new());
    }
    let rows = table.row_count();
    let fill_rows = rows.min(usize::MAX - first_end + 1);
    let mut next = (first_start - 1).min(rows);
    let mut moments = dispersion::Moments::default();
    let mut results = Vec::with_capacity(targets.len().min(fill_rows));
    for offset in targets.iter().take_while(|&row| row < fill_rows) {
        let end = (first_end + offset).min(rows);
        for source in next..end {
            if let Some(n) = table.get(source, col).and_then(dispersion::cell_number) {
                moments.add(n);
            }
        }
        next = end;
        if let Some(value) = moments.result(kind) {
            results.push((offset, value));
        }
    }
    Some(results)
}

#[cfg(test)]
fn fill_formula_template(
    formula: &str,
    table: &data::DataTable,
) -> (FormulaResults, Option<data::FormulaBadCell>) {
    fill_formula_template_rows(formula, table, &Targets::All(table.row_count()))
}

fn fill_formula_template_rows(
    formula: &str,
    table: &data::DataTable,
    targets: &Targets,
) -> (FormulaResults, Option<data::FormulaBadCell>) {
    if let Some(forecast) = formula_forecast_fill::fill_rows(formula, table, targets.iter()) {
        return forecast;
    }
    if let Some(rank) = formula_rank_fill::fill_rows(formula, table, targets.iter()) {
        return rank;
    }
    let template = FormulaRows::new(formula);
    if template.relative.is_empty() && table.row_count() > 0 {
        // An anchored range and constant criterion cannot change from row
        // to row. Evaluate the whole template once, not once per result.
        let outcome = data::evaluate_formula_with_diagnostics(formula, table);
        let results = match outcome.value {
            Some(value) => targets.iter().map(|row| (row, value)).collect(),
            None => Vec::new(),
        };
        return (results, outcome.bad_cell);
    }
    let inputs = template.memo_inputs().unwrap_or_default();
    fill_shifted_template_rows(
        &template,
        table,
        &inputs,
        targets.iter(),
        data::evaluate_formula_with_diagnostics,
    )
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum FormulaMemoCell<'a> {
    Missing,
    Blank,
    Boolean(bool),
    Integer(i64),
    Float(u64),
    Text(&'a str),
    Date(&'a str),
    DateTime(&'a str),
    Time(i64),
    Duration(i64),
}

impl<'a> FormulaMemoCell<'a> {
    fn from_cell(cell: Option<&'a data::CellValue>) -> Option<Self> {
        use data::CellValue;
        match cell {
            None => Some(Self::Missing),
            Some(CellValue::Null) => Some(Self::Blank),
            Some(CellValue::Bool(value)) => Some(Self::Boolean(*value)),
            Some(CellValue::Int(value)) => Some(Self::Integer(*value)),
            Some(CellValue::Float(value)) if value.is_finite() => {
                Some(Self::Float(value.to_bits()))
            }
            Some(CellValue::String(value)) if value.len() <= 256 => Some(Self::Text(value)),
            Some(CellValue::Date(value)) if value.len() <= 256 => Some(Self::Date(value)),
            Some(CellValue::DateTime(value)) if value.len() <= 256 => Some(Self::DateTime(value)),
            Some(CellValue::Time(ns)) => Some(Self::Time(*ns)),
            Some(CellValue::Duration(ns)) => Some(Self::Duration(*ns)),
            _ => None,
        }
    }
}

#[cfg(test)]
fn fill_shifted_template(
    template: &FormulaRows<'_>,
    table: &data::DataTable,
    inputs: &[(usize, usize)],
    evaluate: impl FnMut(&str, &data::DataTable) -> data::FormulaOutcome,
) -> (FormulaResults, Option<data::FormulaBadCell>) {
    fill_shifted_template_rows(template, table, inputs, 0..table.row_count(), evaluate)
}

fn fill_shifted_template_rows(
    template: &FormulaRows<'_>,
    table: &data::DataTable,
    inputs: &[(usize, usize)],
    rows: impl Iterator<Item = usize>,
    mut evaluate: impl FnMut(&str, &data::DataTable) -> data::FormulaOutcome,
) -> (FormulaResults, Option<data::FormulaBadCell>) {
    // Per fill against the immutable pre-insertion table. A tuple borrows its
    // probe from the stack and only allocates on a new distinct combination.
    const MAX_MEMO_KEYS: usize = 4096;
    let mut singles = HashMap::<FormulaMemoCell<'_>, Option<f64>>::new();
    let mut tuples = HashMap::<Vec<FormulaMemoCell<'_>>, Option<f64>>::new();
    let mut key = [FormulaMemoCell::Missing; MAX_MEMO_INPUTS];
    let mut shifted = String::with_capacity(template.source.len());
    let mut results = Vec::new();
    let mut first_bad = None;
    for row in rows {
        let probe = &mut key[..inputs.len()];
        let usable = inputs
            .iter()
            .zip(probe.iter_mut())
            .all(|(&(base, col), dest)| {
                let Some(cell) = base
                    .checked_add(row)
                    .and_then(|address| FormulaMemoCell::from_cell(table.get(address - 1, col)))
                else {
                    return false;
                };
                *dest = cell;
                true
            });
        let probe: &[FormulaMemoCell<'_>] = if usable { probe } else { &[] };
        let cached = match probe {
            [] => None,
            [one] => singles.get(one),
            many => tuples.get(many),
        };
        if let Some(value) = cached {
            if let Some(value) = value {
                results.push((row, *value));
            }
            continue;
        }
        let Some(formula) = template.at(row, &mut shifted) else {
            continue;
        };
        let outcome = evaluate(formula, table);
        if first_bad.is_none() {
            first_bad = outcome.bad_cell;
        }
        if let Some(value) = outcome.value {
            results.push((row, value));
        }
        // Cached failures have already been evaluated and cannot take
        // precedence over the first diagnostic seen in this fill.
        match probe {
            [] => {}
            [one] if singles.len() < MAX_MEMO_KEYS => {
                singles.insert(*one, outcome.value);
            }
            many if many.len() > 1 && tuples.len() < MAX_MEMO_KEYS => {
                tuples.insert(many.to_vec(), outcome.value);
            }
            _ => {}
        }
    }
    (results, first_bad)
}

fn evaluate_column(tab: &TabState, targets: &Targets) -> (FormulaResults, Option<String>) {
    let Some(formula) = preview_expression(&tab.new_col_formula) else {
        return (Vec::new(), None);
    };
    // Read the pre-insertion table, including existing edits. The output
    // position and row scope do not change the formula's input addresses.
    let (mut results, first_bad) = match fill_running_aggregate_rows(formula, &tab.table, targets) {
        Some(values) => (values, None),
        None => fill_formula_template_rows(formula, &tab.table, targets),
    };
    if tab.new_col_type == "Date32" {
        results.retain(|(_, n)| valid_date_serial(*n));
    }
    let missing = targets.len() - results.len();
    let message = (missing > 0).then(|| {
        skipped_message(&tab.table, missing, targets.len(), first_bad.as_ref())
    });
    (results, message)
}

fn formula_cell(n: f64, field_type: &str) -> CellValue {
    if field_type == "Date32" {
        date_result(n).unwrap_or(CellValue::Null)
    } else if n.fract() == 0.0 && n.abs() < i64::MAX as f64 {
        CellValue::Int(n as i64)
    } else {
        CellValue::Float(n)
    }
}

fn apply_formula_scope(app: &mut OctaApp, draft: &Draft) -> Result<Option<TabState>, &'static str> {
    if app.is_readonly() {
        return Err("formula_scope.not_ready");
    }
    let tab = &mut app.tabs[app.active_tab];
    if !tab.new_col_formula.trim_start().starts_with('=') {
        insert_formula_results(tab, Vec::new());
        return Ok(None);
    }
    let targets = draft.targets(tab)?;
    if Scope::detached(tab) {
        // Do not change the schema underneath a future page append, and
        // never change a backing database's schema for a local calculation.
        if tab.table.row_offset.checked_add(tab.table.row_count())
            .and_then(|r| i64::try_from(r).ok()).is_none()
        {
            return Err("formula_scope.not_ready");
        }
        let (values, warning) = evaluate_column(tab, &targets);
        let mut values = values.into_iter().peekable();
        let mut result = TabState::new(app.settings.default_search_mode);
        let mut source_label = dbmaster::i18n::t("formula_scope.source_row");
        while source_label.eq_ignore_ascii_case(&tab.new_col_name) {
            source_label.push_str(" (1)");
        }
        result.table.columns = vec![
            data::ColumnInfo { name: source_label, data_type: "Int64".into() },
            data::ColumnInfo { name: tab.new_col_name.clone(), data_type: tab.new_col_type.clone() },
        ];
        result.table.rows = targets.iter().map(|row| {
            let value = if values.peek().is_some_and(|&(r, _)| r == row) {
                let (_, n) = values.next().expect("peeked formula result");
                formula_cell(n, &tab.new_col_type)
            } else {
                CellValue::Null
            };
            vec![CellValue::Int((tab.table.row_offset + row + 1) as i64), value]
        }).collect();
        result.custom_tab_label = Some(format!("{} - {}", tab.name(), tab.new_col_name));
        result.tab_hint = Some(dbmaster::i18n::t("formula_scope.detached"));
        result.parse_error_banner = warning;
        return Ok(Some(result));
    }
    let (values, warning) = evaluate_column(tab, &targets);
    if warning.is_some() {
        tab.parse_error_banner = warning;
    }
    insert_formula_results(tab, values);
    Ok(None)
}

/// Add the new column and its scoped values as one undo step.
fn insert_formula_results(tab: &mut TabState, results: FormulaResults) {
    let start = tab.table.undo_stack.len();
    let col_count = tab.table.col_count();
    let idx = tab.insert_col_at.unwrap_or(col_count).min(col_count);
    tab.table
        .insert_column(idx, tab.new_col_name.clone(), tab.new_col_type.clone());
    for (row, result) in results {
        tab.table.set(row, idx, formula_cell(result, &tab.new_col_type));
    }
    tab.table.coalesce_undo_since(start);
    if let Some((row, _)) = tab.table_state.selected_cell {
        tab.table_state.selected_cell = Some((row, idx));
    }
    tab.table_state.widths_initialized = false;
    tab.filter_dirty = true;
    tab.show_add_column_dialog = false;
    tab.insert_col_at_text.clear();
    tab.new_col_preview = None;
    tab.new_col_examples = None;
}

#[cfg(test)]
fn add_formula_column(app: &mut OctaApp) {
    if app.is_readonly() {
        return;
    }
    let tab = &mut app.tabs[app.active_tab];
    let targets = Targets::All(tab.table.row_count());
    let (results, warning) = evaluate_column(tab, &targets);
    if warning.is_some() {
        tab.parse_error_banner = warning;
    }
    insert_formula_results(tab, results);
}

#[cfg(test)]
#[path = "add_column_tests.rs"]
mod tests;
