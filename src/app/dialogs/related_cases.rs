//! Named assertions of a typed result and status, bound to verified source rows.
//! The suite is session-local and belongs to the tracked formula, not a variant.

use std::collections::HashMap;

use super::*;

const LIMIT: usize = 16;
const MAX_CELL_BYTES: usize = 4096;

#[derive(Default)]
pub(super) struct Suite {
    revision: u64,
    anchor: Option<lineage::RowKeyProof>,
    cases: Vec<Case>,
}

struct Case {
    name: String,
    row: usize,
    key: CellValue,
    value: CellValue,
    status: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Report {
    revision: u64,
    results: Vec<Outcome>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Outcome {
    name: String,
    state: State,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum State {
    Passed,
    Mismatch { expected: String, actual: String },
    Unbound,
    Protected,
}

impl Report {
    pub(super) fn passed(&self) -> bool {
        self.results
            .iter()
            .all(|outcome| matches!(outcome.state, State::Passed))
    }

    pub(super) fn render(&self, ui: &mut egui::Ui) {
        if self.results.is_empty() {
            return;
        }
        let passed = self
            .results
            .iter()
            .filter(|o| matches!(o.state, State::Passed))
            .count();
        let title = format!(
            "{} · {passed}/{}",
            t("formula_cases.title"),
            self.results.len()
        );
        ui.collapsing(title, |ui| {
            for outcome in &self.results {
                let (message, fail) = match &outcome.state {
                    State::Passed => (t("formula_cases.passed"), false),
                    State::Mismatch { expected, actual } => (
                        format!(
                            "{}: {expected} · {}: {actual}",
                            t("formula_cases.expected_value"),
                            t("formula_cases.actual")
                        ),
                        true,
                    ),
                    State::Unbound => (t("formula_cases.unbound"), true),
                    State::Protected => (t("formula_cases.protected"), true),
                };
                if fail {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        format!("{}: {message}", outcome.name),
                    );
                } else {
                    ui.small(format!("{}: {message}", outcome.name));
                }
            }
        });
    }
}

impl Suite {
    pub(super) fn evaluate(
        &self,
        live: &RefreshBinding<'_>,
        candidate: &DataTable,
        key_col: usize,
        answers: &[(CellValue, &str)],
    ) -> Report {
        let anchored = self
            .anchor
            .as_ref()
            .is_some_and(|p| p.confirms(live.source, live.fields.source_key()));
        let mut watched = HashMap::new();
        if anchored
            && !candidate.is_partial()
            && candidate.row_offset == 0
            && candidate.row_count() == answers.len()
            && !self.cases.is_empty()
        {
            for case in &self.cases {
                if let Ok(key) = related_column::Key::parse(&case.key) {
                    watched.insert(key, (0, 0usize));
                }
            }
            for row in 0..candidate.row_count() {
                if let Some(key) = candidate
                    .get(row, key_col)
                    .and_then(|cell| related_column::Key::parse(cell).ok())
                    && let Some((count, seen_row)) = watched.get_mut(&key)
                {
                    if *count == 0 {
                        *seen_row = row;
                    }
                    *count = (*count + 1).min(2);
                }
            }
        }
        let results = self
            .cases
            .iter()
            .map(|case| {
                let state = match related_column::Key::parse(&case.key)
                    .ok()
                    .and_then(|key| watched.get(&key))
                {
                    Some(&(1, row)) if row == case.row => {
                        if !live
                            .recipe
                            .baseline
                            .confirms_row(&live.source.table, live.output, row)
                        {
                            State::Protected
                        } else {
                            let (value, status) = &answers[row];
                            if refresh::same_answer((&case.value, &case.status), (value, status)) {
                                State::Passed
                            } else {
                                State::Mismatch {
                                    expected: answer_text(&case.value, &case.status),
                                    actual: answer_text(value, status),
                                }
                            }
                        }
                    }
                    _ => State::Unbound,
                };
                Outcome {
                    name: case.name.clone(),
                    state,
                }
            })
            .collect();
        Report {
            revision: self.revision,
            results,
        }
    }

    fn remove(&mut self, revision: u64, index: usize) -> Result<()> {
        ensure!(
            revision == self.revision && index < self.cases.len(),
            "{}",
            t("formula_cases.changed")
        );
        self.cases.remove(index);
        if self.cases.is_empty() {
            self.anchor = None;
        }
        self.revision += 1;
        Ok(())
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
enum ValueMode {
    #[default]
    Current,
    Null,
    Text,
    Integer,
    Float,
    Boolean,
}

impl ValueMode {
    fn title(self) -> String {
        match self {
            Self::Current => t("formula_cases.current"),
            Self::Null => "NULL".into(),
            Self::Text => "Text".into(),
            Self::Integer => "Int64".into(),
            Self::Float => "Float64".into(),
            Self::Boolean => "Boolean".into(),
        }
    }

    fn read(self, text: &str, current: &CellValue) -> Result<CellValue> {
        let invalid = || t("formula_cases.invalid_value");
        let value = match self {
            Self::Current => {
                valid_size(current)?;
                current.clone()
            }
            Self::Null => CellValue::Null,
            Self::Text => CellValue::String(text.to_owned()),
            Self::Integer => CellValue::Int(text.trim().parse::<i64>().ok().with_context(invalid)?),
            Self::Float => CellValue::Float(
                text.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .with_context(invalid)?,
            ),
            Self::Boolean => {
                CellValue::Bool(text.trim().parse::<bool>().ok().with_context(invalid)?)
            }
        };
        valid_size(&value)?;
        Ok(value)
    }
}

fn answer_text(value: &CellValue, status: &str) -> String {
    format!(
        "{} ({}) [{status}]",
        compact(Some(value)),
        value.type_name()
    )
}

fn valid_size(cell: &CellValue) -> Result<()> {
    let len = match cell {
        CellValue::String(s)
        | CellValue::Nested(s)
        | CellValue::Date(s)
        | CellValue::DateTime(s) => s.len(),
        CellValue::Binary(bytes) => bytes.len(),
        _ => 0,
    };
    ensure!(len <= MAX_CELL_BYTES, "{}", t("formula_cases.limit"));
    Ok(())
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
struct Expectation {
    mode: ValueMode,
    text: String,
    status: Option<&'static str>,
}

fn status_choices(op: Operation) -> Vec<RowStatus> {
    match op {
        Operation::Lookup => LOOKUP_STATUSES.into_iter().map(RowStatus::Lookup).collect(),
        Operation::Count | Operation::Sum => AGGREGATE_STATUSES
            .into_iter()
            .map(RowStatus::Aggregate)
            .collect(),
    }
}

fn capture(
    app: &mut OctaApp,
    output: &str,
    name: &str,
    row: usize,
    requested: &Expectation,
    de: bool,
) -> Result<()> {
    let tab = app.active_tab;
    let live = Draft::bind_tracked(app, &app.tabs[tab], output, de)?;
    let table = &live.source.table;
    let key_col = live.fields.source_key();
    let suite = &live.recipe.cases;
    let name = name.trim();
    ensure!(
        !name.is_empty()
            && name.chars().count() <= 64
            && !suite
                .cases
                .iter()
                .any(|case| case.name.to_lowercase() == name.to_lowercase()),
        "{}",
        t("formula_cases.unique")
    );
    ensure!(suite.cases.len() < LIMIT, "{}", t("formula_cases.limit"));
    ensure!(
        live.recipe
            .lineage
            .confirms_columns(live.fields, live.source, live.reference)
            && suite
                .anchor
                .as_ref()
                .is_none_or(|p| p.confirms(live.source, key_col))
            && live.recipe.baseline.matches_keys(table, key_col)?,
        "{}",
        t("formula_cases.unbound")
    );
    let cell = table
        .get(row, key_col)
        .context(t("formula_cases.unbound"))?;
    valid_size(cell)?;
    let key = related_column::Key::parse(cell)
        .map_err(|_| anyhow::anyhow!("{}", t("formula_cases.unbound")))?;
    let duplicates = (0..table.row_count())
        .filter_map(|r| table.get(r, key_col))
        .filter_map(|cell| related_column::Key::parse(cell).ok())
        .filter(|&other| other == key)
        .take(2)
        .count();
    ensure!(duplicates == 1, "{}", t("formula_cases.unbound"));
    ensure!(
        live.recipe.baseline.confirms_row(table, live.output, row),
        "{}",
        t("formula_cases.protected")
    );
    let current = table
        .get(row, live.output[0])
        .context(t("formula_cases.unbound"))?;
    let Some(CellValue::String(status)) = table.get(row, live.output[1]) else {
        bail!("{}", t("formula_cases.protected"));
    };
    let value = requested.mode.read(&requested.text, current)?;
    let status = requested.status.unwrap_or(status.as_str());
    ensure!(
        status_choices(live.recipe.spec.choice.operation)
            .iter()
            .any(|s| s.code() == status),
        "{}",
        t("formula_cases.invalid_value")
    );
    let case = Case {
        name: name.into(),
        row,
        key: cell.clone(),
        value,
        status: status.into(),
    };
    let anchor = suite
        .anchor
        .is_none()
        .then(|| lineage::RowKeyProof::new(live.source, key_col));
    let index = live.index;
    let suite = &mut app.tabs[tab].related_recipes[index].cases;
    if anchor.is_some() {
        suite.anchor = anchor;
    }
    suite.cases.push(case);
    suite.revision += 1;
    Ok(())
}

#[derive(Clone, Default)]
pub(super) struct Panel {
    name: String,
    expected: Expectation,
    remove_confirm: Option<(u64, usize)>,
    request: Option<Action>,
}

#[derive(Clone)]
enum Action {
    Capture {
        row: usize,
        name: String,
        expected: Expectation,
    },
    Remove {
        revision: u64,
        index: usize,
    },
}

impl Panel {
    pub(super) fn render(
        &mut self,
        ui: &mut egui::Ui,
        source: &TabState,
        recipe: &Recipe,
        de: bool,
    ) {
        let suite = &recipe.cases;
        ui.collapsing(
            format!("{} ({})", t("formula_cases.title"), suite.cases.len()),
            |ui| {
                ui.small(t("formula_cases.scope"));
                for (index, case) in suite.cases.iter().enumerate() {
                    ui.push_id(index, |ui| {
                        ui.label(format!(
                            "{} · {} {}",
                            case.name,
                            t("formula_cases.row"),
                            case.row + 1
                        ));
                        ui.small(format!(
                            "{}: {}",
                            t("formula_cases.expected_value"),
                            answer_text(&case.value, &case.status)
                        ));
                        control_line(ui, |ui| {
                            if self.remove_confirm == Some((suite.revision, index)) {
                                ui.label(format!("{} “{}”?", t("common.delete"), case.name));
                                if ui.button(t("common.delete")).clicked() {
                                    self.request = Some(Action::Remove {
                                        revision: suite.revision,
                                        index,
                                    });
                                    self.remove_confirm = None;
                                }
                                if ui.button(t("common.cancel")).clicked() {
                                    self.remove_confirm = None;
                                }
                            } else if ui.button(t("common.delete")).clicked() {
                                self.remove_confirm = Some((suite.revision, index));
                            }
                        });
                    });
                }
                let selected = source
                    .table_state
                    .selected_cell
                    .filter(|(row, _)| *row < source.table.row_count())
                    .map(|(row, _)| row);
                if let Some(row) = selected {
                    ui.small(format!("{} {}", t("formula_cases.row"), row + 1));
                } else {
                    ui.small(t("formula_cases.need_row"));
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.name)
                        .char_limit(64)
                        .hint_text(t("formula_cases.name")),
                );
                control_row(ui, |ui| {
                    ui.label(t("formula_cases.expected_value"));
                    egui::ComboBox::from_id_salt("formula_case_value")
                        .selected_text(self.expected.mode.title())
                        .show_ui(ui, |ui| {
                            for mode in [
                                ValueMode::Current,
                                ValueMode::Null,
                                ValueMode::Text,
                                ValueMode::Integer,
                                ValueMode::Float,
                                ValueMode::Boolean,
                            ] {
                                ui.selectable_value(&mut self.expected.mode, mode, mode.title());
                            }
                        });
                    if !matches!(self.expected.mode, ValueMode::Current | ValueMode::Null) {
                        dbmaster::ui::control_row::control_text_edit(
                            ui,
                            128.0,
                            egui::TextEdit::singleline(&mut self.expected.text)
                                .char_limit(MAX_CELL_BYTES)
                                .hint_text(t("formula_cases.expected_value")),
                        );
                    }
                });
                control_row(ui, |ui| {
                    ui.label(t("formula_cases.expected_status"));
                    let choices = status_choices(recipe.spec.choice.operation);
                    let current_text = t("formula_cases.current");
                    let displayed = choices
                        .iter()
                        .find(|status| Some(status.code()) == self.expected.status)
                        .map(|status| status.title(de))
                        .unwrap_or(current_text.as_str());
                    egui::ComboBox::from_id_salt("formula_case_status")
                        .selected_text(displayed)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.expected.status, None, current_text);
                            for status in choices {
                                ui.selectable_value(
                                    &mut self.expected.status,
                                    Some(status.code()),
                                    status.title(de),
                                );
                            }
                        });
                });
                if ui
                    .add_enabled(
                        selected.is_some() && !self.name.trim().is_empty(),
                        egui::Button::new(t("formula_cases.save")),
                    )
                    .clicked()
                    && let Some(row) = selected
                {
                    self.request = Some(Action::Capture {
                        row,
                        name: self.name.clone(),
                        expected: self.expected.clone(),
                    });
                }
            },
        );
    }

    pub(super) fn apply(
        &mut self,
        app: &mut OctaApp,
        output: &str,
        de: bool,
    ) -> Option<Result<()>> {
        let action = self.request.take()?;
        let result = match action {
            Action::Capture {
                row,
                name,
                expected,
            } => {
                let result = capture(app, output, &name, row, &expected, de);
                if result.is_ok() {
                    self.name.clear();
                    self.expected = Expectation::default();
                    self.remove_confirm = None;
                }
                result
            }
            Action::Remove { revision, index } => {
                // Removing a stale case remains possible even if an input
                // column disappeared; it only edits this recipe's case list.
                app.tabs[app.active_tab]
                    .related_recipes
                    .iter_mut()
                    .find(|r| r.spec.name == output)
                    .context(t("formula_cases.changed"))
                    .and_then(|recipe| recipe.cases.remove(revision, index))
            }
        };
        Some(result)
    }
}

#[cfg(test)]
#[path = "related_cases_tests.rs"]
mod tests;

#[cfg(test)]
pub(super) fn capture_current_for_test(
    app: &mut OctaApp,
    output: &str,
    name: &str,
    row: usize,
) -> Result<()> {
    capture(app, output, name, row, &Expectation::default(), false)
}
