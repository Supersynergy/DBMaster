//! A formula over the full local DuckDB source, never over the loaded page.

use std::{path::Path, time::Duration};

use eframe::egui;
use dbmaster::{
    data::{CellValue, ColumnInfo, DataTable},
    i18n::t,
    ui::settings::{
        DialogSize, center_on_first_show, dialog_header, remember_dialog_rect, size_dialog_window,
    },
};

use crate::app::{
    file_io::file_stamp,
    pushdown::{ServerTask, TaskPoll, private_duckdb_cancel, spawn_local_cancellable},
    state::{OctaApp, TabState},
    tabs::TabId,
};

#[path = "full_table_formula_engine.rs"]
mod engine;
use engine::{Aggregate, Function, Source, Table};

fn function_label(function: Function) -> String {
    if function == Function::Distinct {
        t("summary_stat.unique_count")
    } else {
        function.label().into()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Whole,
    Filtered,
}

impl Scope {
    fn key(self) -> &'static str {
        match self {
            Self::Whole => "duckdb_formula.whole",
            Self::Filtered => "duckdb_formula.filtered",
        }
    }

    fn filter(self, tab: &TabState) -> Result<Option<String>, &'static str> {
        if self == Self::Whole {
            return Ok(None);
        }
        let Some(current) = &tab.large_page_key else {
            return Err("duckdb_formula.filter_unavailable");
        };
        let (desired, refused) = crate::app::large_file::view_filter(tab, &tab.search_text);
        if tab.large.is_none()
            || !refused.is_empty()
            || tab.large_filter_pending.is_some()
            || current.filter != desired
            || tab.duplicate_filter.is_some()
            || tab.mark_filter_active
            || !tab.colour_filters.is_empty()
            || !tab.table.hidden_rows.is_empty()
        {
            return Err("duckdb_formula.filter_unavailable");
        }
        Ok(Some(desired))
    }
}

fn has_view_filters(tab: &TabState) -> bool {
    !tab.search_text.trim().is_empty()
        || !tab.column_filters.is_empty()
        || !tab.predicate_filters.is_empty()
        || tab.duplicate_filter.is_some()
        || tab.mark_filter_active
        || !tab.colour_filters.is_empty()
        || !tab.table.hidden_rows.is_empty()
}

fn candidate(tab: &TabState) -> Option<(&Path, Table)> {
    let path = Path::new(tab.table.source_path.as_deref()?);
    if !path.is_absolute()
        || !path.extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("duckdb") || ext.eq_ignore_ascii_case("ddb")
        })
        || tab.table.format_name.as_deref() != Some("DuckDB")
        || tab.db_origin.is_some()
        || tab.api_origin.is_some()
        || tab.cloud_origin.is_some()
        || tab.protected_origin.is_some()
        || tab.is_modified()
        || tab.file_stamp.is_none()
        || tab.table.col_count() == 0
    {
        return None;
    }
    let table = if tab.large.is_some() {
        Table::PagedLabel(tab.sheet_name.clone()?)
    } else {
        let meta = tab.table.db_meta.as_ref()?;
        Table::Exact {
            schema: meta.schema.clone().unwrap_or_else(|| "main".into()),
            name: meta.table_name.clone(),
        }
    };
    Some((path, table))
}

struct Running {
    task: ServerTask<Aggregate>,
    filter: Option<String>,
    formula: String,
}

pub(crate) struct State {
    tab: TabId,
    source: Source,
    function: Function,
    scope: Scope,
    column: Option<usize>,
    size: DialogSize,
    running: Option<Running>,
    error: Option<String>,
}

impl State {
    pub(crate) fn load(&self) -> Option<&crate::app::state::DbLoadJob> {
        self.running.as_ref().map(|running| &running.task.load)
    }

    fn open(tab: &TabState) -> anyhow::Result<Self> {
        let (path, table) =
            candidate(tab).ok_or_else(|| anyhow::anyhow!("{}", t("duckdb_formula.need_source")))?;
        let source = Source::bind(path, table, tab.file_stamp)?;
        Ok(Self {
            tab: tab.id,
            source,
            function: Function::Rows,
            scope: if has_view_filters(tab) {
                Scope::Filtered
            } else {
                Scope::Whole
            },
            column: tab.table_state.selected_cell.map(|(_, c)| c),
            size: DialogSize::Normal,
            running: None,
            error: None,
        })
    }

    fn source_matches(&self, tab: &TabState) -> bool {
        tab.id == self.tab
            && candidate(tab)
                .is_some_and(|(path, table)| path == self.source.path && table == self.source.table)
    }

    fn column_name<'a>(&self, tab: &'a TabState) -> Option<&'a str> {
        self.column
            .and_then(|index| tab.table.columns.get(index))
            .filter(|col| self.function.display_type_allowed(&col.data_type))
            .map(|col| col.name.as_str())
    }

    fn formula(&self, tab: &TabState) -> Option<String> {
        self.function.expression(self.column_name(tab))
    }

    fn start(&mut self, tab: &TabState) -> Result<(), String> {
        if !self.source_matches(tab) {
            return Err(t("duckdb_formula.source_changed"));
        }
        if file_stamp(&self.source.path) != tab.file_stamp {
            return Err(t("duckdb_formula.source_changed"));
        }
        let filter = self.scope.filter(tab).map_err(t)?;
        let formula = self
            .formula(tab)
            .ok_or_else(|| t("duckdb_formula.column_required"))?;
        let source = self.source.clone();
        let column = self.column_name(tab).map(str::to_owned);
        let work_filter = filter.clone();
        let kind = self.function;
        self.running = Some(Running {
            task: spawn_local_cancellable(
                t("duckdb_formula.running"),
                move |stop, cancel, finished| {
                    engine::execute(
                        &source,
                        kind,
                        column.as_deref(),
                        work_filter.as_deref(),
                        stop,
                        |handle| {
                            if let Ok(mut slot) = cancel.lock() {
                                *slot = Some(private_duckdb_cancel(finished, move || {
                                    handle.interrupt()
                                }));
                            }
                        },
                    )
                },
            ),
            filter,
            formula,
        });
        self.error = None;
        Ok(())
    }

    fn label(&self) -> String {
        format!(
            "{} / {}",
            self.source
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy(),
            self.source.table.label(),
        )
    }

    fn result_tab(&self, app: &OctaApp, report: Aggregate, formula: String) -> TabState {
        let mut tab = TabState::new(app.settings.default_search_mode);
        let mut table = DataTable::empty();
        table.columns = [
            ("duckdb_formula.source", "Utf8"),
            ("duckdb_formula.scope", "Utf8"),
            ("duckdb_formula.formula", "Utf8"),
            ("duckdb_formula.rows", "Int64"),
            ("duckdb_formula.result", report.cell_type.as_str()),
            ("duckdb_formula.result_type", "Utf8"),
        ]
        .into_iter()
        .map(|(key, ty)| ColumnInfo {
            name: t(key),
            data_type: ty.into(),
        })
        .collect();
        table.rows = vec![vec![
            CellValue::String(self.label()),
            CellValue::String(t(self.scope.key())),
            CellValue::String(formula),
            CellValue::Int(report.rows),
            report.value,
            CellValue::String(report.native_type),
        ]];
        tab.table = table;
        tab.custom_tab_label = Some(t("duckdb_formula.title"));
        tab.tab_hint = Some(t("duckdb_formula.engine"));
        tab.parse_error_banner = Some(format!(
            "{} / {}: {}",
            t("duckdb_formula.engine"),
            t("duckdb_formula.rows"),
            dbmaster::ui::status_bar::format_number(usize::try_from(report.rows).unwrap_or(usize::MAX)),
        ));
        tab.filter_dirty = true;
        tab
    }
}

impl OctaApp {
    pub(crate) fn full_table_formula_unavailable(&self) -> Option<String> {
        self.tabs
            .get(self.active_tab)
            .and_then(candidate)
            .is_none()
            .then(|| t("duckdb_formula.need_source"))
    }

    pub(crate) fn open_full_table_formula(&mut self) {
        if self.full_table_formula_dialog.is_some() {
            return;
        }
        if let Some(tab) = self.tabs.get(self.active_tab) {
            match State::open(tab) {
                Ok(dialog) => self.full_table_formula_dialog = Some(dialog),
                Err(e) => self.status_message = Some((format!("{e:#}"), std::time::Instant::now())),
            }
        }
    }
}

pub(super) fn render(app: &mut OctaApp, ctx: &egui::Context) {
    let Some(mut draft) = app.full_table_formula_dialog.take() else {
        return;
    };
    let Some(index) = app.tabs.iter().position(|tab| tab.id == draft.tab) else {
        return;
    };
    let tab = &app.tabs[index];
    if let Some(job) = &draft.running {
        match job.task.poll() {
            TaskPoll::Pending => ctx.request_repaint_after(Duration::from_millis(60)),
            TaskPoll::Ready(result) => {
                let Some(job) = draft.running.take() else {
                    return;
                };
                if draft.source_matches(tab)
                    && draft
                        .scope
                        .filter(tab)
                        .ok()
                        .is_some_and(|p| p == job.filter)
                    && draft.source.check().is_ok()
                {
                    let result = draft.result_tab(app, result, job.formula);
                    if app.active_tab == index {
                        app.push_result_tab(result);
                    } else {
                        app.tabs.push(result);
                        app.status_message =
                            Some((t("duckdb_formula.title"), std::time::Instant::now()));
                    }
                    return;
                }
                draft.error = Some(t("duckdb_formula.source_changed"));
            }
            TaskPoll::Failed(error) => {
                draft.running = None;
                draft.error = Some(error);
            }
            TaskPoll::Cancelled => {
                draft.running = None;
                draft.error = Some(t("db.load_cancelled"));
            }
        }
    }
    let mut close = false;
    let mut run = false;
    let mut size = draft.size;
    let running = draft.running.is_some();
    let filter_available = Scope::Filtered.filter(tab).is_ok();
    let id = egui::Id::new("octa_duckdb_formula");
    let centre = center_on_first_show(ctx, egui::vec2(460.0, 330.0));
    let window = egui::Window::new("octa_duckdb_formula")
        .id(id)
        .title_bar(false)
        .collapsible(false);
    let window = size_dialog_window(ctx, id, size, window, |w| {
        w.default_width(460.0).default_pos(centre).resizable(true)
    });
    let inner = window.show(ctx, |ui| {
        if dialog_header(
            ui,
            "duckdb_formula_header",
            egui::RichText::new(t("duckdb_formula.title")),
            &mut size,
        ) {
            close = true;
        }
        if size == DialogSize::Minimized {
            return;
        }
        ui.label(t("duckdb_formula.engine"));
        ui.label(format!("{}: {}", t("duckdb_formula.source"), draft.label()));
        ui.add_enabled_ui(!running, |ui| {
            dbmaster::ui::control_row::control_line(ui, |ui| {
                let label = ui.label(t("duckdb_formula.scope"));
                egui::ComboBox::from_id_salt("duckdb_formula_scope")
                    .selected_text(t(draft.scope.key()))
                    .show_ui(ui, |ui| {
                        for scope in [Scope::Whole, Scope::Filtered] {
                            let available = scope == Scope::Whole || filter_available;
                            let response = ui
                                .add_enabled(
                                    available,
                                    egui::Button::selectable(scope == draft.scope, t(scope.key())),
                                )
                                .on_hover_text(t("duckdb_formula.scope_hint"))
                                .on_disabled_hover_text(t("duckdb_formula.filter_unavailable"));
                            if response.clicked() {
                                draft.scope = scope;
                                draft.error = None;
                            }
                        }
                    })
                    .response
                    .labelled_by(label.id)
                    .on_hover_text(t("duckdb_formula.scope_hint"));
            });
            dbmaster::ui::control_row::control_line(ui, |ui| {
                let label = ui.label(t("duckdb_formula.formula"));
                egui::ComboBox::from_id_salt("duckdb_formula_function")
                    .selected_text(function_label(draft.function))
                    .show_ui(ui, |ui| {
                        for kind in Function::ALL {
                            let hint = if kind == Function::Distinct {
                                "summary_hint.unique_count"
                            } else {
                                "duckdb_formula.formula_hint"
                            };
                            if ui
                                .selectable_value(&mut draft.function, kind, function_label(kind))
                                .on_hover_text(t(hint))
                                .changed()
                            {
                                draft.error = None;
                            }
                        }
                    })
                    .response
                    .labelled_by(label.id)
                    .on_hover_text(t("duckdb_formula.formula_hint"));
            });
            let has_column = draft.function.needs_column();
            ui.add_enabled_ui(has_column, |ui| {
                dbmaster::ui::control_row::control_line(ui, |ui| {
                    let label = ui.label(t("dialog.field_name"));
                    egui::ComboBox::from_id_salt("duckdb_formula_column")
                        .selected_text(draft.column_name(tab).unwrap_or("-"))
                        .show_ui(ui, |ui| {
                            for (i, col) in tab.table.columns.iter().enumerate() {
                                let allowed = draft.function.display_type_allowed(&col.data_type);
                                if ui
                                    .add_enabled(
                                        allowed,
                                        egui::Button::selectable(
                                            Some(i) == draft.column,
                                            &col.name,
                                        ),
                                    )
                                    .on_hover_text(t("duckdb_formula.column_hint"))
                                    .on_disabled_hover_text(t("duckdb_formula.column_required"))
                                    .clicked()
                                {
                                    draft.column = Some(i);
                                    draft.error = None;
                                }
                            }
                        })
                        .response
                        .labelled_by(label.id)
                        .on_hover_text(t("duckdb_formula.column_hint"))
                        .on_disabled_hover_text(t("duckdb_formula.column_hint"));
                });
            });
        });
        if let Some(formula) = draft.formula(tab) {
            ui.label(egui::RichText::new(formula).monospace());
        }
        if let Some(error) = &draft.error {
            dbmaster::ui::message::selectable_message(ui, ui.visuals().error_fg_color, error);
        }
        dbmaster::ui::control_row::control_line(ui, |ui| {
            if running {
                ui.spinner();
                ui.label(t("duckdb_formula.running"));
            } else {
                let why = if !draft.source_matches(tab) {
                    Some("duckdb_formula.source_changed")
                } else if draft.scope == Scope::Filtered && !filter_available {
                    Some("duckdb_formula.filter_unavailable")
                } else if draft.formula(tab).is_none() {
                    Some("duckdb_formula.column_required")
                } else {
                    None
                };
                if ui
                    .add_enabled(why.is_none(), egui::Button::new(t("duckdb_formula.run")))
                    .on_hover_text(t("duckdb_formula.run_hint"))
                    .on_disabled_hover_text(why.map(t).unwrap_or_default())
                    .clicked()
                {
                    run = true;
                }
            }
            close |= ui.button(t("common.cancel")).clicked();
        });
    });
    if let Some(inner) = inner {
        remember_dialog_rect(ctx, id, size, inner.response.rect);
    }
    draft.size = size;
    if run
        && !close
        && let Err(error) = draft.start(tab)
    {
        draft.error = Some(error);
    }
    if !close {
        app.full_table_formula_dialog = Some(draft);
    }
}

#[cfg(test)]
#[path = "full_table_formula_tests.rs"]
mod tests;
