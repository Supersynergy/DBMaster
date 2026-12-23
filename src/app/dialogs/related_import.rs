//! Simulate portable formulas without touching live data, then install tracked pairs.
use super::*;
use crate::app::dialogs::{model_import as import, model_package as model};
use std::collections::{BTreeMap, BTreeSet};

const MAX_ROWS: usize = 100_000;
const MAX_CELLS: usize = 1_000_000;
const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_LOOKUP_COPY_BYTES: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct Budget {
    rows: usize,
    cells: usize,
    bytes: usize,
}

impl Budget {
    fn charge(&mut self, rows: usize, cells: usize, bytes: usize) -> Result<()> {
        self.rows = self.rows.saturating_add(rows);
        self.cells = self.cells.saturating_add(cells);
        self.bytes = self.bytes.saturating_add(bytes);
        ensure!(
            self.rows <= MAX_ROWS && self.cells <= MAX_CELLS && self.bytes <= MAX_BYTES,
            "{}",
            t("model_package.limit")
        );
        Ok(())
    }
}

fn payload(value: &CellValue) -> usize {
    match value {
        CellValue::String(s)
        | CellValue::Date(s)
        | CellValue::DateTime(s)
        | CellValue::Nested(s) => s.len(),
        CellValue::Binary(bytes) => bytes.len(),
        _ => 0,
    }
}

/// Keep only effective cells/column metadata: no undo, redo, DB snapshot or path copy.
fn detach(live: &DataTable, budget: &mut Budget, conflict: &str) -> Result<DataTable> {
    let rows = live.row_count();
    let cols = live.col_count();
    let cells = rows.saturating_mul(cols);
    let meta_bytes = live.columns.iter().fold(0usize, |cost, col| {
        cost.saturating_add(64)
            .saturating_add(col.name.len())
            .saturating_add(col.data_type.len())
    });
    budget.charge(
        rows,
        cells,
        meta_bytes
            .saturating_add(rows.saturating_mul(32))
            .saturating_add(cells.saturating_mul(64)),
    )?;
    let mut copy = DataTable::empty();
    copy.columns.clone_from(&live.columns);
    copy.rows.reserve(rows);
    for (r, live_row) in live.rows.iter().enumerate() {
        ensure!(live_row.len() == cols, "{conflict}");
        let mut row = Vec::with_capacity(cols);
        for c in 0..cols {
            let value = live.get(r, c).context(conflict.to_owned())?;
            budget.charge(0, 0, payload(value))?;
            row.push(value.clone());
        }
        copy.rows.push(row);
    }
    Ok(copy)
}

fn dependencies(f: &model::Formula) -> Vec<model::Slot> {
    let mut inputs = vec![&f.destination_key, &f.reference_key];
    let filter = match &f.calculation {
        model::Calculation::Lookup { value, .. } => {
            inputs.push(value);
            None
        }
        model::Calculation::Count { filter } => filter.as_ref(),
        model::Calculation::Sum { value, filter, .. } => {
            inputs.push(value);
            filter.as_ref()
        }
    };
    if let Some(filter) = filter {
        inputs.push(&filter.column);
    }
    inputs
        .into_iter()
        .filter_map(|input| match input {
            model::Input::Output { formula, .. } => Some(*formula),
            model::Input::Column { .. } => None,
        })
        .collect()
}

fn order(formulas: &[model::Formula], conflict: &str) -> Result<Vec<usize>> {
    ensure!(formulas.len() <= model::MAX_FORMULAS, "{conflict}");
    let mut done = Vec::with_capacity(formulas.len());
    let mut pending = BTreeMap::new();
    for (index, formula) in formulas.iter().enumerate() {
        ensure!(
            pending
                .insert(formula.id, (index, dependencies(formula)))
                .is_none(),
            "{conflict}"
        );
    }
    while !pending.is_empty() {
        let id = pending
            .iter()
            .find(|(_, (_, deps))| {
                deps.iter()
                    .all(|dep| !pending.contains_key(dep) && formulas.iter().any(|f| f.id == *dep))
            })
            .map(|(&id, _)| id)
            .context(conflict.to_owned())?;
        done.push(pending.remove(&id).expect("planned formula").0);
    }
    Ok(done)
}

enum Criterion {
    Text(String),
    Integer(i64),
    Boolean(bool),
    Null,
}

impl Criterion {
    fn as_borrowed(&self) -> aggregate::Criterion<'_> {
        match self {
            Self::Text(s) => aggregate::Criterion::Text(s),
            Self::Integer(i) => aggregate::Criterion::Integer(*i),
            Self::Boolean(b) => aggregate::Criterion::Boolean(*b),
            Self::Null => aggregate::Criterion::Null,
        }
    }

    fn from_parameter(
        kind: model::ParameterKind,
        raw: &str,
        conflict: &str,
    ) -> Result<(FilterKind, Self)> {
        Ok(match kind {
            model::ParameterKind::Text => (FilterKind::Text, Self::Text(raw.to_owned())),
            model::ParameterKind::Integer => (
                FilterKind::Integer,
                Self::Integer(
                    raw.trim()
                        .parse()
                        .map_err(|_| anyhow::anyhow!("{conflict}"))?,
                ),
            ),
            model::ParameterKind::Boolean => {
                let value: bool = raw
                    .trim()
                    .parse()
                    .map_err(|_| anyhow::anyhow!("{conflict}"))?;
                (
                    if value {
                        FilterKind::True
                    } else {
                        FilterKind::False
                    },
                    Self::Boolean(value),
                )
            }
            _ => bail!("{conflict}"),
        })
    }
}

struct Shape {
    source_key: usize,
    reference_key: usize,
    value: Option<usize>,
    filter: Option<(usize, Criterion)>,
}

impl Shape {
    fn fields(&self, op: Operation) -> ResolvedFields<'_> {
        match op {
            Operation::Lookup => ResolvedFields::Lookup(Fields {
                source_key: self.source_key,
                reference_key: self.reference_key,
                reference_value: self.value.expect("planned lookup value"),
            }),
            _ => ResolvedFields::Aggregate(aggregate::Spec {
                source_key: self.source_key,
                reference_key: self.reference_key,
                value: self.value,
                criterion: self
                    .filter
                    .as_ref()
                    .map(|(index, criterion)| (*index, criterion.as_borrowed())),
                program: None,
            }),
        }
    }
}

struct Write {
    dest: usize,
    reference: usize,
    shape: Shape,
    spec: Spec,
    input_types: InputTypes,
    calc: Calculation,
    baseline: refresh::Baseline,
}

impl Write {
    fn install(self, app: &mut OctaApp) {
        let Self {
            dest,
            reference,
            shape,
            spec,
            input_types,
            calc,
            baseline,
        } = self;
        // Producers have already been installed and their pins are live.
        let fields = shape.fields(spec.choice.operation);
        let lineage = lineage::Proof::new(
            calc.lineage_digest,
            fields,
            &app.tabs[dest],
            &app.tabs[reference],
        );
        let dest = &mut app.tabs[dest];
        let start = dest.table.undo_stack.len();
        dest.table
            .insert_column(spec.position, spec.name.clone(), calc.output_type.clone());
        dest.table
            .insert_column(spec.position + 1, spec.status_name.clone(), "Utf8".into());
        for (row, (value, status)) in calc.answers.into_iter().enumerate() {
            if !matches!(value, CellValue::Null) {
                dest.table.set(row, spec.position, value);
            }
            dest.table
                .set(row, spec.position + 1, CellValue::String(status.into()));
        }
        dest.table.coalesce_undo_since(start);
        let output_pin = Some(dest.pin_related_history());
        dest.related_recipes.push(Recipe {
            spec,
            input_types,
            output_type: calc.output_type,
            baseline,
            generation: 0,
            creation_undo: start,
            output_pin,
            lineage,
            cases: cases::Suite::default(),
        });
        dest.table_state.widths_initialized = false;
        dest.filter_dirty = true;
    }
}

fn hash_part(hash: &mut blake3::Hasher, bytes: &[u8]) {
    hash.update(&(bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

impl OctaApp {
    pub(crate) fn plan_model_formulas(
        &self,
        doc: &model::Document,
        bindings: &import::ImportBindings,
    ) -> Result<import::ImportPlan> {
        let de = dbmaster::i18n::current_language() == "de";
        let invalid = label(
            de,
            "Eine Formelbindung fehlt oder ist nicht eindeutig.",
            "A formula binding is missing or ambiguous.",
        );
        let load = label(
            de,
            "Formeln brauchen vollständig geladene, unterschiedliche Tabs und ein beschreibbares Ziel.",
            "Formulas need distinct, fully loaded tabs and a writable destination.",
        );
        let conflict = label(
            de,
            "Die Ergebnisspalten kollidieren mit vorhandenen Spalten oder Rezepten.",
            "The output columns conflict with existing columns or recipes.",
        );
        let ty = label(
            de,
            "Der gebundene Spaltentyp stimmt nicht mit dem Modell überein.",
            "The bound column type does not match the model.",
        );
        let raw = label(
            de,
            "Eine Rohspalte ist eine vorhandene oder nicht nachweisbare Formelausgabe.",
            "A raw input is an existing or unverified formula output.",
        );

        let mut budget = Budget::default();
        let mut staged = BTreeMap::<usize, DataTable>::new();
        let mut produced = BTreeMap::<model::Slot, (model::Slot, [usize; 2])>::new();
        let mut tracking = BTreeMap::<usize, (usize, usize)>::new();
        let mut writes = Vec::new();
        let mut summaries = Vec::new();
        let mut hash = blake3::Hasher::new();
        hash.update(b"dbmaster.import.related.v1");

        let tab_index = |role: model::Slot| -> Result<usize> {
            let id = *bindings.sources.get(&role).context(invalid)?;
            self.tabs
                .iter()
                .position(|tab| tab.id.0 == id)
                .context(invalid)
        };
        for index in order(&doc.formulas, invalid)? {
            let f = &doc.formulas[index];
            let dest = tab_index(f.destination)?;
            let reference = tab_index(f.reference)?;
            let source_live = &self.tabs[dest];
            let ref_live = &self.tabs[reference];
            ensure!(
                dest != reference
                    && !self.tab_is_readonly(dest)
                    && source_live.table.row_count() > 0,
                "{load}"
            );
            for i in [dest, reference] {
                let tab = &self.tabs[i];
                ensure!(complete(tab) && !tab.table.is_partial(), "{load}");
                if let std::collections::btree_map::Entry::Vacant(entry) = staged.entry(i) {
                    entry.insert(detach(&tab.table, &mut budget, load)?);
                }
            }

            let source = &staged[&dest];
            let refer = &staged[&reference];
            let resolve =
                |role, live: &TabState, table: &DataTable, input: &model::Input| -> Result<usize> {
                    match input {
                        model::Input::Column { column: expected } => {
                            let name = bindings
                                .columns
                                .get(&(role, expected.name.clone()))
                                .context(invalid)?;
                            let index = column(&live.table, Some(name), invalid)?;
                            ensure!(
                                expected.data_type.as_deref()
                                    == Some(live.table.columns[index].data_type.as_str()),
                                "{ty}"
                            );
                            ensure!(
                                lineage::dependency_owner(live, index) == lineage::Mark::Raw,
                                "{raw}"
                            );
                            Ok(index)
                        }
                        model::Input::Output { formula, output } => {
                            let (owner, indices) = produced.get(formula).context(invalid)?;
                            ensure!(*owner == role, "{invalid}");
                            let index = indices[match output {
                                model::OutputSlot::Value => 0,
                                model::OutputSlot::Status => 1,
                            }];
                            ensure!(index < table.col_count(), "{invalid}");
                            Ok(index)
                        }
                    }
                };
            let source_key = resolve(f.destination, source_live, source, &f.destination_key)?;
            let from_ref = |input| resolve(f.reference, ref_live, refer, input);
            let reference_key = from_ref(&f.reference_key)?;
            let mut choice = Choice {
                source_key: Some(source.columns[source_key].name.clone()),
                reference: Some(ref_live.id.0),
                reference_key: Some(refer.columns[reference_key].name.clone()),
                abort_missing: f.abort_missing,
                ..Choice::default()
            };
            let (value, filter) = match &f.calculation {
                model::Calculation::Lookup {
                    value,
                    leave_ambiguous_blank,
                } => {
                    choice.leave_ambiguous_blank = *leave_ambiguous_blank;
                    (Some(from_ref(value)?), None)
                }
                model::Calculation::Count { filter } => {
                    choice.operation = Operation::Count;
                    (None, filter.as_ref())
                }
                model::Calculation::Sum {
                    value,
                    filter,
                    leave_invalid_sums_blank,
                } => {
                    choice.operation = Operation::Sum;
                    choice.leave_invalid_sums_blank = *leave_invalid_sums_blank;
                    (Some(from_ref(value)?), filter.as_ref())
                }
            };
            choice.reference_value = value.map(|i| refer.columns[i].name.clone());
            let mut parameter = None;
            let criterion = if let Some(filter) = filter {
                let col = from_ref(&filter.column)?;
                let (kind, criterion) = match filter.criterion {
                    model::Criterion::Parameter { parameter: slot } => {
                        let raw = bindings.parameters.get(&slot).context(invalid)?;
                        let kind = slot
                            .checked_sub(1)
                            .and_then(|slot| doc.parameters.get(usize::from(slot)))
                            .context(invalid)?;
                        parameter = Some(raw);
                        Criterion::from_parameter(*kind, raw, invalid)?
                    }
                    model::Criterion::IsNull => (FilterKind::Null, Criterion::Null),
                };
                choice.filter = Filter {
                    enabled: true,
                    column: Some(refer.columns[col].name.clone()),
                    kind,
                    term: parameter.cloned().unwrap_or_default(),
                };
                Some((col, criterion))
            } else {
                None
            };
            let shape = Shape {
                source_key,
                reference_key,
                value,
                filter: criterion,
            };
            let fields = shape.fields(choice.operation);
            let name = &f.value_output.name;
            let status = &f.status_output.name;
            ensure!(!name.eq_ignore_ascii_case(status), "{conflict}");
            let clashes = |candidate: &str| {
                candidate.eq_ignore_ascii_case(name) || candidate.eq_ignore_ascii_case(status)
            };
            ensure!(
                !source.columns.iter().any(|col| clashes(&col.name))
                    && !source_live
                        .related_recipes
                        .iter()
                        .any(|recipe| clashes(&recipe.spec.name)
                            || clashes(&recipe.spec.status_name)),
                "{conflict}"
            );

            let rows = source.row_count();
            let tracked = tracking.entry(dest).or_insert_with(|| {
                (
                    source_live.related_recipes.len(),
                    source_live
                        .related_recipes
                        .iter()
                        .map(|recipe| recipe.baseline.len())
                        .sum(),
                )
            });
            tracked.0 += 1;
            tracked.1 += rows;
            ensure!(
                tracked.0 <= MAX_RECIPES && tracked.1 <= MAX_TRACKED_ROWS,
                "{}",
                t("model_package.limit")
            );

            // A single large reference cell could be matched by every target row.
            if let (Operation::Lookup, Some(value_col)) = (choice.operation, value) {
                let max = refer
                    .rows
                    .iter()
                    .map(|row| payload(&row[value_col]))
                    .max()
                    .unwrap_or(0);
                let bytes = max.saturating_mul(rows);
                ensure!(
                    bytes <= MAX_LOOKUP_COPY_BYTES,
                    "{}",
                    t("model_package.limit")
                );
                budget.charge(0, 0, bytes.saturating_mul(3))?;
            }
            // Include room for answers, baseline, simulated cells and installed undo.
            budget.charge(0, rows.saturating_mul(2), rows.saturating_mul(384))?;
            let calc = Draft::calculate_tables(&choice, fields, source, refer)?;
            ensure!(
                !calc.blocked,
                "{}",
                label(
                    de,
                    "Die gespeicherten Abbruchregeln sperren diese Formel.",
                    "The saved abort rules block this formula."
                )
            );
            ensure!(
                f.value_output.data_type.as_deref() == Some(calc.output_type.as_str())
                    && f.status_output.data_type.as_deref() == Some("Utf8"),
                "{ty}"
            );
            let input_types = fields.types(source, refer);
            let baseline = refresh::Baseline::capture(source, source_key, &calc.answers)?;
            let position = source.col_count();
            let spec = Spec {
                source: Identity::of(source_live),
                reference: Identity::of(ref_live),
                choice,
                name: name.clone(),
                status_name: status.clone(),
                position,
            };

            hash_part(&mut hash, &serde_json::to_vec(f)?);
            hash.update(&source_live.id.0.to_le_bytes());
            hash.update(&ref_live.id.0.to_le_bytes());
            hash.update(&(position as u64).to_le_bytes());
            hash.update(&calc.digest);
            if let Some(parameter) = parameter {
                hash_part(&mut hash, parameter.as_bytes());
            }
            let mut counts = BTreeMap::<&str, usize>::new();
            for (value, status) in &calc.answers {
                related_column::hash_cell(&mut hash, value);
                hash_part(&mut hash, status.as_bytes());
                *counts.entry(status).or_default() += 1;
            }
            let counts = counts
                .into_iter()
                .map(|(status, count)| format!("{status}: {count}"))
                .collect::<Vec<_>>()
                .join(", ");
            let numeric_text = spec.choice.operation == Operation::Sum
                || decimal_parts(&calc.output_type).is_some();
            let lookup = spec.choice.operation == Operation::Lookup;
            let mut seen_kinds = 0;
            let mut seen_status = BTreeSet::new();
            let examples = calc
                .answers
                .iter()
                .enumerate()
                .filter_map(|(row, (value, status))| {
                    let kind = related_column::example_kind(value, numeric_text);
                    let new_status = seen_status.insert(status);
                    let show = row < 3 || new_status || kind & !seen_kinds != 0;
                    seen_kinds |= kind;
                    show.then(|| {
                        let found = !lookup || matches!(*status, "value" | "null_value");
                        let value = typed_value(found.then_some(value), de, numeric_text);
                        format!("{}: {value} [{status}]", row + 1)
                    })
                })
                .collect::<Vec<_>>()
                .join("; ");
            summaries.push(format!(
                "{}: {} → {} · {} ({}) / {} · {} · {} {} ({counts}) · {}: {examples}",
                f.id,
                ref_live.title_display(),
                source_live.title_display(),
                name,
                calc.output_type,
                status,
                spec.choice.operation.title(de),
                rows,
                label(de, "Zeilen", "rows"),
                label(de, "Beispiele", "examples"),
            ));

            let table = staged.get_mut(&dest).expect("staged destination");
            table.columns.push(dbmaster::data::ColumnInfo {
                name: name.clone(),
                data_type: calc.output_type.clone(),
            });
            table.columns.push(dbmaster::data::ColumnInfo {
                name: status.clone(),
                data_type: "Utf8".into(),
            });
            for (row, (value, status)) in table.rows.iter_mut().zip(&calc.answers) {
                row.push(value.clone());
                row.push(CellValue::String((*status).into()));
            }
            produced.insert(f.id, (f.destination, [position, position + 1]));
            writes.push(Write {
                dest,
                reference,
                shape,
                spec,
                input_types,
                calc,
                baseline,
            });
        }

        let formula_preview = if let Some(search) = &doc.search {
            let destinations = doc
                .formulas
                .iter()
                .filter(|f| search.sources.contains(&f.destination))
                .map(|f| tab_index(f.destination))
                .collect::<Result<BTreeSet<_>>>()?;
            staged
                .into_iter()
                .filter(|(index, _)| destinations.contains(index))
                .map(|(index, mut table)| {
                    let tab = &self.tabs[index];
                    table.db_meta = import::preview_row_tags(&tab.table);
                    (tab.id.0, table)
                })
                .collect()
        } else {
            BTreeMap::new()
        };
        Ok(import::ImportPlan {
            digest: *hash.finalize().as_bytes(),
            summaries,
            formula_preview,
            scan: None,
            apply: Box::new(move |app| {
                for write in writes {
                    write.install(app);
                }
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn formula(id: model::Slot, upstream: Option<model::Slot>) -> model::Formula {
        let col = |name| model::Column::typed(name, "Utf8").unwrap();
        let input = |name| model::Input::Column { column: col(name) };
        model::Formula {
            id,
            destination: 1,
            destination_key: input("key"),
            reference: 2,
            reference_key: input("ref"),
            calculation: model::Calculation::Lookup {
                value: upstream.map_or_else(
                    || input("value"),
                    |formula| model::Input::Output {
                        formula,
                        output: model::OutputSlot::Status,
                    },
                ),
                leave_ambiguous_blank: false,
            },
            value_output: col("result"),
            status_output: col("status"),
            abort_missing: false,
        }
    }

    #[test]
    fn status_dependency_runs_first_and_cycles_fail_closed() {
        assert_eq!(
            order(&[formula(1, Some(2)), formula(2, None)], "invalid").unwrap(),
            vec![1, 0]
        );
        assert!(order(&[formula(1, Some(2)), formula(2, Some(1))], "invalid").is_err());
        assert!(order(&[formula(1, Some(2))], "invalid").is_err());
    }

    #[test]
    fn import_stages_then_installs_tracked_status_dependencies() {
        let mut app = OctaApp::new(
            vec![],
            dbmaster::ui::settings::AppSettings::default(),
            dbmaster::ui::settings::IconVariant::Rose,
        );
        let mode = app.settings.default_search_mode;
        app.tabs = (0..3)
            .map(|_| {
                let mut tab = TabState::new(mode);
                tab.table
                    .insert_column(0, "chosen key".into(), "Utf8".into());
                tab.table
                    .insert_column(1, "chosen value".into(), "Utf8".into());
                tab.table.insert_row(0);
                tab.table.set(0, 0, CellValue::String("shared".into()));
                tab.table.set(0, 1, CellValue::String("original".into()));
                tab
            })
            .collect();
        let mut doc = model::Document::default();
        doc.sources = vec![model::SourceKind::Table; 3];
        let first = formula(1, Some(2));
        let mut second = formula(2, None);
        second.destination = 2;
        second.reference = 3;
        doc.formulas = vec![first, second];
        let mut bindings = import::ImportBindings::default();
        for (i, tab) in app.tabs.iter().enumerate() {
            let role = (i + 1) as model::Slot;
            bindings.sources.insert(role, tab.id.0);
            for name in ["key", "ref"] {
                bindings
                    .columns
                    .insert((role, name.into()), "chosen key".into());
            }
            bindings
                .columns
                .insert((role, "value".into()), "chosen value".into());
        }

        let before = app.tabs[0].table.undo_stack.len();
        let first = app.plan_model_formulas(&doc, &bindings).unwrap();
        assert_eq!(app.tabs[0].table.col_count(), 2);
        assert!(app.tabs.iter().all(|t| t.related_recipes.is_empty()));
        app.tabs[2]
            .table
            .set(0, 1, CellValue::String("changed".into()));
        let current = app.plan_model_formulas(&doc, &bindings).unwrap();
        assert_ne!(first.digest, current.digest);
        (current.apply)(&mut app);
        assert_eq!(
            app.tabs[0].table.get(0, 2),
            Some(&CellValue::String("value".into()))
        );
        assert_eq!(
            app.tabs[1].table.get(0, 2),
            Some(&CellValue::String("changed".into()))
        );
        assert_eq!(app.tabs[0].table.undo_stack.len(), before + 1);
        assert!(Draft::bind_tracked(&app, &app.tabs[0], "result", false).is_ok());
        let exported = app
            .portable_related_model(&mut model::Builder::default())
            .unwrap();
        assert!(matches!(
            exported[0].calculation,
            model::Calculation::Lookup {
                value: model::Input::Output {
                    formula: 2,
                    output: model::OutputSlot::Status
                },
                ..
            }
        ));
        app.tabs[0].hidden_columns.insert(2);
        assert!(app.plan_model_formulas(&doc, &bindings).is_err());
    }

    #[test]
    fn detach_uses_effective_values_without_copying_history() {
        let mut live = DataTable::empty();
        live.insert_column(0, "a".into(), "Utf8".into());
        live.insert_row(0);
        live.set(0, 0, CellValue::String("edited".into()));
        let staged = detach(&live, &mut Budget::default(), "invalid").unwrap();
        assert_eq!(staged.get(0, 0), live.get(0, 0));
        assert!(staged.undo_stack.is_empty() && staged.edits.is_empty());
        assert!(Budget::default().charge(0, MAX_CELLS + 1, 0).is_err());
    }
}
