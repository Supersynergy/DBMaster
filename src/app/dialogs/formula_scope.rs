//! Choose output rows without changing the address space of the formula.

use std::collections::HashSet;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use eframe::egui;
use dbmaster::data::ViewMode;
use dbmaster::i18n::t;

use super::{FormulaPreview, PREVIEW_ROWS, PreviewAnchor, PreviewStamp, TabState};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Scope {
    Whole,
    #[default]
    Page,
    Filtered,
    Selection,
}

impl Scope {
    fn key(self) -> &'static str {
        match self {
            Self::Whole => "formula_scope.whole",
            Self::Page => "formula_scope.page",
            Self::Filtered => "formula_scope.filtered",
            Self::Selection => "formula_scope.selection",
        }
    }

    fn whole_available(tab: &TabState) -> bool {
        tab.table.row_offset == 0
            && tab.large.is_none()
            && !tab.source_has_more()
            && !tab.bg_can_load_more
            && tab.api_origin.is_none()
            && tab.view_hold.is_none()
            && tab
                .server_view
                .as_ref()
                .is_none_or(|view| view.filters.is_empty())
    }

    pub(super) fn detached(tab: &TabState) -> bool {
        !Self::whole_available(tab) || tab.db_origin.is_some() || tab.table.db_meta.is_some()
    }

    pub(super) fn unavailable(self, tab: &TabState) -> Option<&'static str> {
        if self == Self::Whole && !Self::whole_available(tab) {
            return Some("formula_scope.whole_unavailable");
        }
        if tab.bg_row_buffer.is_some()
            || !tab.bg_loading_done.load(Ordering::Acquire)
            || tab.loading_all
            || tab.view_task.is_some()
            || tab.holds_rows()
            || tab.raw_content_modified
            || tab.view_mode != ViewMode::Table
            || (matches!(self, Self::Filtered | Self::Selection) && tab.filter_dirty)
        {
            return Some("formula_scope.not_ready");
        }
        (tab.table.row_count() == 0).then_some("formula_scope.none")
    }
}

pub(super) enum Targets {
    All(usize),
    Picked(Vec<usize>),
}

impl Targets {
    pub(super) fn len(&self) -> usize {
        match self {
            Self::All(n) => *n,
            Self::Picked(rows) => rows.len(),
        }
    }

    pub(super) fn iter(&self) -> impl ExactSizeIterator<Item = usize> + '_ {
        (0..self.len()).map(|i| match self {
            Self::All(_) => i,
            Self::Picked(rows) => rows[i],
        })
    }

    fn contains(&self, row: usize) -> bool {
        match self {
            Self::All(n) => row < *n,
            Self::Picked(rows) => rows.binary_search(&row).is_ok(),
        }
    }

    fn collect(scope: Scope, tab: &TabState) -> Result<Self, &'static str> {
        if let Some(reason) = scope.unavailable(tab) {
            return Err(reason);
        }
        let count = tab.table.row_count();
        if matches!(scope, Scope::Whole | Scope::Page) {
            return Ok(Self::All(count));
        }

        let state = &tab.table_state;
        let selected_cells = (scope == Scope::Selection
            && state.selected_rows.is_empty()
            && state.selected_cols.is_empty()
            && !state.selected_cells.is_empty())
        .then(|| {
            state
                .selected_cells
                .iter()
                .map(|(row, _)| *row)
                .collect::<HashSet<_>>()
        });
        let mut rows = Vec::new();
        for &row in &tab.filtered_rows {
            if row >= count {
                return Err("formula_scope.not_ready");
            }
            let chosen = scope == Scope::Filtered
                || if !state.selected_rows.is_empty() {
                    state.selected_rows.contains(&row)
                } else if !state.selected_cols.is_empty() {
                    false
                } else if let Some(cells) = &selected_cells {
                    cells.contains(&row)
                } else {
                    state
                        .selected_cell
                        .is_some_and(|(selected, _)| selected == row)
                };
            if chosen {
                rows.push(row);
            }
        }
        if rows.is_empty() {
            return Err("formula_scope.none");
        }
        if !rows.is_sorted() {
            rows.sort_unstable();
        }
        rows.dedup();
        Ok(if rows.len() == count {
            Self::All(count)
        } else {
            Self::Picked(rows)
        })
    }

    fn digest(&self) -> Option<blake3::Hash> {
        match self {
            Self::All(_) => None,
            Self::Picked(rows) => {
                let mut hasher = blake3::Hasher::new();
                for &row in rows {
                    hasher.update(&row.to_le_bytes());
                }
                Some(hasher.finalize())
            }
        }
    }

    fn preview(&self, scope: Scope, tab: &TabState) -> Option<FormulaPreview> {
        if matches!(scope, Scope::Whole | Scope::Page) {
            return FormulaPreview::capture(tab);
        }
        let selected_row = tab.table_state.selected_cell.map(|(row, _)| row);
        let visible = tab.filtered_rows.as_slice();
        let start = selected_row
            .filter(|&row| self.contains(row))
            .and_then(|row| visible.iter().position(|&r| r == row))
            .unwrap_or(0);
        let rows = visible[start..]
            .iter()
            .copied()
            .filter(|&r| self.contains(r))
            .take(PREVIEW_ROWS)
            .collect();
        // Non-contiguous sample: the approval independently rechecks the
        // complete set on Apply, not only these few example rows.
        FormulaPreview::read_rows(
            &tab.new_col_formula,
            &tab.table,
            PreviewAnchor {
                selected_row,
                visible_at: None,
            },
            rows,
        )
    }
}

#[derive(Clone)]
enum RowSelection {
    Rows(HashSet<usize>),
    Cells(HashSet<(usize, usize)>),
    Current(Option<usize>),
}

impl RowSelection {
    fn capture(tab: &TabState) -> Self {
        let state = &tab.table_state;
        if !state.selected_rows.is_empty() {
            Self::Rows(state.selected_rows.clone())
        } else if !state.selected_cells.is_empty() {
            Self::Cells(state.selected_cells.clone())
        } else {
            Self::Current(state.selected_cell.map(|(row, _)| row))
        }
    }

    fn matches(&self, tab: &TabState) -> bool {
        let state = &tab.table_state;
        match self {
            Self::Rows(rows) => *rows == state.selected_rows,
            Self::Cells(cells) => {
                state.selected_rows.is_empty()
                    && state.selected_cols.is_empty()
                    && *cells == state.selected_cells
            }
            Self::Current(row) => {
                state.selected_rows.is_empty()
                    && state.selected_cols.is_empty()
                    && state.selected_cells.is_empty()
                    && *row == state.selected_cell.map(|(r, _)| r)
            }
        }
    }
}

#[derive(Clone)]
struct Approval {
    stamp: PreviewStamp,
    tab: crate::app::tabs::TabId,
    history: Arc<AtomicBool>,
    load: Arc<AtomicBool>,
    scope: Scope,
    detached: bool,
    formula: String,
    field_type: String,
    visibility: Option<(u64, usize)>,
    selection: Option<Arc<RowSelection>>,
    count: usize,
    digest: Option<blake3::Hash>,
}

#[derive(Clone, Default)]
pub(super) struct Draft {
    pub(super) scope: Scope,
    approval: Option<Approval>,
    error: Option<&'static str>,
}

impl Draft {
    pub(super) fn new(tab: &TabState) -> Self {
        Self {
            scope: if Scope::whole_available(tab) {
                Scope::Whole
            } else {
                Scope::Page
            },
            approval: None,
            error: None,
        }
    }

    pub(super) fn ready(&self, tab: &TabState) -> bool {
        self.approval.as_ref().is_some_and(|p| {
            self.scope == p.scope
                && tab.id == p.tab
                && tab.new_col_formula == p.formula
                && tab.new_col_type == p.field_type
                && p.stamp == PreviewStamp::new(&tab.table)
                && Arc::ptr_eq(&tab.bg_loading_done, &p.load)
                && p.history.load(Ordering::Relaxed)
                && Scope::detached(tab) == p.detached
                && p.visibility
                    .is_none_or(|saved| saved == (tab.filter_generation, tab.filtered_rows.len()))
                && p.selection.as_ref().is_none_or(|saved| saved.matches(tab))
                && self.scope.unavailable(tab).is_none()
        })
    }

    pub(super) fn preview(&mut self, tab: &TabState) -> Option<FormulaPreview> {
        self.approval = None;
        self.error = None;
        let targets = match Targets::collect(self.scope, tab) {
            Ok(targets) => targets,
            Err(error) => {
                self.error = Some(error);
                return None;
            }
        };
        let sample = targets.preview(self.scope, tab)?;
        self.approval = Some(Approval {
            tab: tab.id,
            stamp: PreviewStamp::new(&tab.table),
            history: tab.pin_related_history(),
            load: Arc::clone(&tab.bg_loading_done),
            scope: self.scope,
            detached: Scope::detached(tab),
            formula: tab.new_col_formula.clone(),
            field_type: tab.new_col_type.clone(),
            visibility: matches!(self.scope, Scope::Filtered | Scope::Selection)
                .then_some((tab.filter_generation, tab.filtered_rows.len())),
            selection: (self.scope == Scope::Selection)
                .then(|| Arc::new(RowSelection::capture(tab))),
            count: targets.len(),
            digest: targets.digest(),
        });
        Some(sample)
    }

    pub(super) fn targets(&self, tab: &TabState) -> Result<Targets, &'static str> {
        if !self.ready(tab) {
            return Err("formula_scope.stale");
        }
        let targets = Targets::collect(self.scope, tab)?;
        let approved = self.approval.as_ref().ok_or("formula_scope.stale")?;
        if approved.count != targets.len() || approved.digest != targets.digest() {
            return Err("formula_scope.stale");
        }
        Ok(targets)
    }

    pub(super) fn reject(&mut self, error: &'static str) {
        self.approval = None;
        self.error = Some(error);
    }

    pub(super) fn render(&mut self, tab: &mut TabState, ui: &mut egui::Ui) {
        if !tab.new_col_formula.trim_start().starts_with('=') {
            return;
        }
        let previous = self.scope;
        dbmaster::ui::control_row::control_line(ui, |ui| {
            let label = ui.label(t("formula_scope.title"));
            egui::ComboBox::from_id_salt("formula_scope")
                .selected_text(t(self.scope.key()))
                .show_ui(ui, |ui| {
                    for choice in [Scope::Whole, Scope::Page, Scope::Filtered, Scope::Selection] {
                        let why = if choice == Scope::Whole && !Scope::whole_available(tab) {
                            Some("formula_scope.whole_unavailable")
                        } else {
                            None
                        };
                        let response = ui.add_enabled(
                            why.is_none(),
                            egui::Button::selectable(self.scope == choice, t(choice.key())),
                        );
                        if response
                            .on_hover_text(t("formula_scope.hint"))
                            .on_disabled_hover_text(why.map(t).unwrap_or_default())
                            .clicked()
                        {
                            self.scope = choice;
                        }
                    }
                })
                .response
                .labelled_by(label.id)
                .on_hover_text(t("formula_scope.hint"));
        });
        if self.scope != previous {
            self.error = None;
            self.approval = None;
            tab.new_col_preview = None;
        }
        if Scope::detached(tab) {
            ui.label(egui::RichText::new(t("formula_scope.detached")).weak());
        }
        if let Some(error) = self.error.or_else(|| self.scope.unavailable(tab)) {
            ui.label(t(error));
        }
    }

    pub(super) fn caption(&self) -> Option<(String, String)> {
        let p = self.approval.as_ref()?;
        let rows = dbmaster::ui::status_bar::format_number(p.count);
        Some((
            t(p.scope.key()),
            t("formula_scope.count").replace("{rows}", &rows),
        ))
    }
}

#[cfg(test)]
#[path = "formula_scope_tests.rs"]
mod tests;
