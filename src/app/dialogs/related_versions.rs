//! Named, session-local versions of the open workbook's tracked relationship
//! formulas. A version stores definitions and column proofs, not old lead data.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::*;

const MAX_MEMBERS: usize = 32;
const MAX_VERSIONS: usize = 12;
const MAX_CELLS: usize = 1_000_000;
const MAX_PAYLOAD: usize = 24 * 1024 * 1024;
const MAX_OUTPUT_ROWS: usize = 250_000;

#[derive(Clone, PartialEq, Eq)]
struct Definition {
    id: u64,
    source: Identity,
    reference: Identity,
    output: String,
    choice: Choice,
}

struct Member {
    definition: Definition,
    columns: lineage::ColumnProof,
    types: InputTypes,
}

struct Version {
    name: String,
    members: Vec<Member>,
}

struct Bound<'v, 'a> {
    current: RefreshBinding<'a>,
    target: usize,
    reference: usize,
    fields: ResolvedFields<'v>,
    types: InputTypes,
}

fn tracked_count(app: &OctaApp) -> usize {
    app.tabs.iter().map(|tab| tab.related_recipes.len()).sum()
}

fn bind<'v, 'a>(
    app: &'a OctaApp,
    definition: &'v Definition,
    columns: Option<&lineage::ColumnProof>,
    de: bool,
) -> Result<Bound<'v, 'a>> {
    let absent = label(
        de,
        "Eine Formel der Gruppe fehlt.",
        "A formula in the group is missing.",
    );
    let target = app
        .tabs
        .iter()
        .position(|tab| tab.id.0 == definition.source.tab)
        .context(absent)?;
    let source = &app.tabs[target];
    let current = Draft::bind_tracked(app, source, &definition.output, de)?;
    ensure!(
        current.recipe.lineage.id == definition.id
            && current.recipe.spec.source == definition.source
            && current.recipe.spec.reference == definition.reference
            && current.recipe.lineage.confirms_columns(
                current.fields,
                current.source,
                current.reference
            ),
        "{}",
        t("formula_versions.identity")
    );
    let (fields, _, reference) = Draft::bind_at(&definition.choice, app, source, columns, de)?;
    ensure!(
        Identity::of(reference) == definition.reference,
        "{}",
        t("formula_versions.identity")
    );
    let reference_index = app
        .tabs
        .iter()
        .position(|tab| tab.id == reference.id)
        .context(absent)?;
    Ok(Bound {
        current,
        target,
        reference: reference_index,
        fields,
        types: fields.types(&source.table, &reference.table),
    })
}

impl Version {
    fn make(app: &OctaApp, name: String, definitions: Vec<Definition>, de: bool) -> Result<Self> {
        ensure!(
            !definitions.is_empty() && definitions.len() <= MAX_MEMBERS,
            "{}",
            t("formula_versions.limit")
        );
        let members = definitions
            .into_iter()
            .map(|definition| {
                let b = bind(app, &definition, None, de)?;
                let columns =
                    lineage::ColumnProof::new(b.fields, b.current.source, b.current.reference);
                let types = b.types;
                Ok(Member {
                    definition,
                    columns,
                    types,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Self { name, members })
    }

    fn from_active(app: &OctaApp, name: String, de: bool) -> Result<Self> {
        let count = tracked_count(app);
        ensure!(
            count > 0 && count <= MAX_MEMBERS,
            "{}",
            t("formula_versions.limit")
        );
        let definitions = app
            .tabs
            .iter()
            .flat_map(|tab| tab.related_recipes.iter().map(move |recipe| (tab, recipe)))
            .map(|(tab, recipe)| {
                let b = Draft::bind_tracked(app, tab, &recipe.spec.name, de)?;
                ensure!(
                    recipe
                        .lineage
                        .confirms_columns(b.fields, b.source, b.reference),
                    "{}",
                    t("formula_versions.identity")
                );
                Ok(Definition {
                    id: recipe.lineage.id,
                    source: recipe.spec.source.clone(),
                    reference: recipe.spec.reference.clone(),
                    output: recipe.spec.name.clone(),
                    choice: recipe
                        .spec
                        .choice
                        .with_current_names(b.fields, b.source, b.reference),
                })
            })
            .collect::<Result<_>>()?;
        Self::make(app, name, definitions, de)
    }

    fn effective_definitions(&self, app: &OctaApp, de: bool) -> Result<Vec<Definition>> {
        Ok(self
            .members
            .iter()
            .zip(self.bind(app, de)?)
            .map(|(member, bound)| {
                let mut definition = member.definition.clone();
                definition.choice = definition.choice.with_current_names(
                    bound.fields,
                    bound.current.source,
                    bound.current.reference,
                );
                definition
            })
            .collect())
    }

    fn bind<'v, 'a>(&'v self, app: &'a OctaApp, de: bool) -> Result<Vec<Bound<'v, 'a>>> {
        ensure!(
            tracked_count(app) == self.members.len(),
            "{}",
            t("formula_versions.members_changed")
        );
        self.members
            .iter()
            .map(|member| {
                let b = bind(app, &member.definition, Some(&member.columns), de)?;
                ensure!(
                    b.types == member.types
                        && member.columns.confirms(
                            b.fields,
                            b.current.source,
                            b.current.reference,
                            false
                        ),
                    "{}",
                    t("formula_versions.identity")
                );
                ensure!(
                    !app.tab_is_readonly(b.target),
                    "{}",
                    t("formula_versions.readonly")
                );
                Ok(b)
            })
            .collect()
    }
}

struct Projection {
    columns: BTreeMap<usize, usize>,
    table: DataTable,
}

fn payload_bytes(cell: &CellValue) -> usize {
    match cell {
        CellValue::String(s)
        | CellValue::Date(s)
        | CellValue::DateTime(s)
        | CellValue::Nested(s) => s.len(),
        CellValue::Binary(bytes) => bytes.len(),
        _ => 0,
    }
}

impl Projection {
    fn make(
        table: &DataTable,
        selected: BTreeSet<usize>,
        cells_left: &mut usize,
        bytes_left: &mut usize,
    ) -> Result<Self> {
        let charge = |left: &mut usize, amount: usize| -> Result<()> {
            *left = left
                .checked_sub(amount)
                .context(t("formula_versions.limit"))?;
            Ok(())
        };
        charge(cells_left, selected.len().saturating_mul(table.row_count()))?;
        let mut projected = DataTable::empty();
        projected.columns = selected
            .iter()
            .map(|&col| table.columns[col].clone())
            .collect();
        projected.rows.reserve(table.row_count());
        for row in 0..table.row_count() {
            let mut cells = Vec::with_capacity(selected.len());
            for &col in &selected {
                let cell = table
                    .get(row, col)
                    .context(t("formula_versions.identity"))?;
                charge(bytes_left, payload_bytes(cell))?;
                cells.push(cell.clone());
            }
            projected.rows.push(cells);
        }
        let columns = selected
            .into_iter()
            .enumerate()
            .map(|(i, original)| (original, i))
            .collect();
        Ok(Self {
            columns,
            table: projected,
        })
    }

    fn layout<'a>(&self, reference: &Self, fields: ResolvedFields<'a>) -> ResolvedFields<'a> {
        let source_key = self.columns[&fields.source_key()];
        let ref_col = |col| reference.columns[&col];
        match fields {
            ResolvedFields::Lookup(f) => ResolvedFields::Lookup(Fields {
                source_key,
                reference_key: ref_col(f.reference_key),
                reference_value: ref_col(f.reference_value),
            }),
            ResolvedFields::Aggregate(f) => ResolvedFields::Aggregate(aggregate::Spec {
                source_key,
                reference_key: ref_col(f.reference_key),
                value: f.value.map(ref_col),
                criterion: f.criterion.map(|(col, term)| (ref_col(col), term)),
                program: f.program.map(|program| program.remap(ref_col)),
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    id: u64,
    generation: u64,
    digest: [u8; 32],
    before: [u8; 32],
    changed: usize,
    definition_changed: bool,
    renames: Vec<InputRename>,
    cases: cases::Report,
}

struct Write<'v> {
    member: usize,
    target: usize,
    reference: usize,
    index: usize,
    output: [usize; 2],
    fields: ResolvedFields<'v>,
    types: InputTypes,
    calc: Calculation,
    rows: Vec<usize>,
    baseline: refresh::Baseline,
}

struct Plan<'v> {
    entries: Vec<Entry>,
    writes: Vec<Write<'v>>,
}

fn plan<'v>(app: &OctaApp, version: &'v Version, de: bool) -> Result<Plan<'v>> {
    let bindings = version.bind(app, de)?;
    let mut budget = MAX_OUTPUT_ROWS;
    let indices: HashMap<_, _> = version
        .members
        .iter()
        .enumerate()
        .map(|(i, m)| (m.definition.id, i))
        .collect();
    ensure!(
        indices.len() == bindings.len(),
        "{}",
        t("formula_versions.identity")
    );
    let mut needed = BTreeMap::<usize, BTreeSet<usize>>::new();
    let mut edges = vec![Vec::new(); bindings.len()];
    let mut owners = HashMap::new();
    for (node, b) in bindings.iter().enumerate() {
        budget = budget
            .checked_sub(b.current.source.table.row_count())
            .context(t("formula_versions.limit"))?;
        ensure!(
            b.current.recipe.generation < u64::MAX,
            "{}",
            t("formula_versions.limit")
        );
        for col in b.current.output {
            needed.entry(b.target).or_default().insert(col);
        }
        for (slot, col) in lineage::field_columns(b.fields).into_iter().enumerate() {
            let Some(col) = col else { continue };
            let tab = if slot == 0 { b.target } else { b.reference };
            needed.entry(tab).or_default().insert(col);
            match *owners
                .entry((tab, col))
                .or_insert_with(|| lineage::dependency_owner(&app.tabs[tab], col))
            {
                lineage::Mark::Raw => {}
                lineage::Mark::Formula { id, .. } => {
                    let producer = *indices
                        .get(&id)
                        .context(t("formula_versions.members_changed"))?;
                    edges[node].push(producer);
                }
                lineage::Mark::Unproven => bail!("{}", t("formula_versions.identity")),
            }
        }
        edges[node].sort_unstable();
        edges[node].dedup();
    }
    let order = dependency::verified_order(&edges).context(t("formula_versions.cycle"))?;

    let mut cells_left = MAX_CELLS;
    let mut bytes_left = MAX_PAYLOAD;
    let mut tables = BTreeMap::new();
    for (tab, columns) in needed {
        tables.insert(
            tab,
            Projection::make(
                &app.tabs[tab].table,
                columns,
                &mut cells_left,
                &mut bytes_left,
            )?,
        );
    }
    let mut writes = Vec::with_capacity(bindings.len());
    let mut entries = Vec::with_capacity(bindings.len());
    for member in order {
        let b = &bindings[member];
        let choice = &version.members[member].definition.choice;
        let dest = &tables[&b.target];
        let reference = &tables[&b.reference];
        let fields = dest.layout(reference, b.fields);
        // Reject many-to-one string/binary expansion *before* allocating the
        // answer vector. Sum and count produce bounded-size scalar cells.
        if let ResolvedFields::Lookup(f) = fields {
            let max = (0..reference.table.row_count())
                .filter_map(|row| reference.table.get(row, f.reference_value))
                .map(payload_bytes)
                .max()
                .unwrap_or(0);
            bytes_left = bytes_left
                .checked_sub(max.saturating_mul(dest.table.row_count()))
                .context(t("formula_versions.limit"))?;
        }
        let calc = Draft::calculate_tables(choice, fields, &dest.table, &reference.table)?;
        if let Some(reason) = Draft::refresh_block(b.current.recipe, &calc, de) {
            bail!("{}: {reason}", b.current.recipe.spec.name);
        }
        // Compare with the live baseline and current keys, before considering
        // any prospective change to upstream values (which may also be keys).
        let diff = Draft::compare(&b.current, b.current.fields.source_key(), &calc, true, de)?;
        ensure!(
            diff.protected == 0,
            "{}: {}",
            b.current.recipe.spec.name,
            t("formula_versions.protected")
        );
        let baseline = refresh::Baseline::capture(&dest.table, fields.source_key(), &calc.answers)?;
        let rows = diff
            .rows
            .context("formula version comparison did not return a change plan")?;
        entries.push(Entry {
            id: b.current.recipe.lineage.id,
            generation: b.current.recipe.generation,
            digest: calc.digest,
            before: diff.before,
            changed: diff.changed,
            definition_changed: b.current.recipe.spec.choice.with_current_names(
                b.current.fields,
                b.current.source,
                b.current.reference,
            ) != choice.with_current_names(
                b.fields,
                b.current.source,
                b.current.reference,
            ),
            renames: InputRename::collect(choice, b.fields, b.current.source, b.current.reference),
            cases: b.current.recipe.cases.evaluate(
                &b.current,
                &dest.table,
                fields.source_key(),
                &calc.answers,
            ),
        });
        let dest = tables.get_mut(&b.target).expect("bound destination");
        let [value_col, status_col] = b.current.output.map(|c| dest.columns[&c]);
        for &row in &rows {
            let (value, status) = &calc.answers[row];
            dest.table.rows[row][value_col] = value.clone();
            dest.table.rows[row][status_col] = CellValue::String((*status).into());
        }
        writes.push(Write {
            member,
            target: b.target,
            reference: b.reference,
            index: b.current.index,
            output: b.current.output,
            fields: b.fields,
            types: b
                .fields
                .types(&b.current.source.table, &b.current.reference.table),
            calc,
            rows,
            baseline,
        });
    }
    Ok(Plan { entries, writes })
}

fn apply(app: &mut OctaApp, version: &Version, expected: &[Entry], de: bool) -> Result<()> {
    let plan = plan(app, version, de)?;
    ensure!(plan.entries == expected, "{}", Draft::check_again(de));
    ensure!(
        plan.entries.iter().all(|e| e.cases.passed()),
        "{}",
        t("formula_cases.failed")
    );
    ensure!(
        expected
            .iter()
            .any(|e| e.definition_changed || e.changed > 0),
        "{}",
        t("formula_versions.no_changes")
    );
    // All fallible validation and materialisation precedes the first write.
    // Order is producer first; capture lineage using the new producer
    // generations, never a saved proof of historical row values.
    for w in plan.writes {
        let dest = &mut app.tabs[w.target];
        // A table-local undo entry could revert only half of a group and
        // leave its recipe metadata out of sync. Use the edit overlay for
        // the checked group instead. Its inverse is another named version,
        // not an unbounded undo history of duplicated cell payloads.
        for row in w.rows {
            let (value, status) = &w.calc.answers[row];
            dest.table.edits.insert((row, w.output[0]), value.clone());
            dest.table
                .edits
                .insert((row, w.output[1]), CellValue::String((*status).into()));
        }
        dest.table.redo_stack.clear();
        dest.filter_dirty = true;
        let source = &app.tabs[w.target];
        let reference = &app.tabs[w.reference];
        let lineage = source.related_recipes[w.index].lineage.recalculate_all(
            w.calc.lineage_digest,
            w.fields,
            source,
            reference,
        );
        let updated_choice = version.members[w.member]
            .definition
            .choice
            .with_current_names(w.fields, source, reference);
        let recipe = &mut app.tabs[w.target].related_recipes[w.index];
        recipe.lineage = lineage;
        recipe.generation += 1;
        recipe.baseline = w.baseline;
        recipe.spec.choice = updated_choice;
        recipe.input_types = w.types;
    }
    Ok(())
}

#[derive(Clone)]
struct VariantEdit {
    index: usize,
    base: Choice,
    choice: Choice,
}

#[derive(Clone, Default)]
struct Book {
    open: bool,
    initial_focus: bool,
    versions: Vec<Arc<Version>>,
    selected: usize,
    name: String,
    edit: Option<VariantEdit>,
    delete_confirm: bool,
    preview: Option<Vec<Entry>>,
    notice: Option<(bool, String)>,
}

impl Book {
    fn save(&mut self, app: &OctaApp, variant: bool, de: bool) -> Result<()> {
        let name = self.name.trim().to_owned();
        ensure!(
            !name.is_empty()
                && !self
                    .versions
                    .iter()
                    .any(|v| v.name.to_lowercase() == name.to_lowercase()),
            "{}",
            t("formula_versions.unique_name")
        );
        ensure!(
            self.versions.len() < MAX_VERSIONS,
            "{}",
            t("formula_versions.limit")
        );
        let version = if variant {
            let current = &self.versions[self.selected];
            let edit = self
                .edit
                .as_ref()
                .context(t("formula_versions.select_member"))?;
            let mut members = current.effective_definitions(app, de)?;
            ensure!(
                members[edit.index].choice == edit.base,
                "{}",
                t("formula_versions.identity")
            );
            members[edit.index].choice = edit.choice.clone();
            Version::make(app, name, members, de)?
        } else {
            Version::from_active(app, name, de)?
        };
        self.versions.push(Arc::new(version));
        self.selected = self.versions.len() - 1;
        self.name.clear();
        self.edit = None;
        self.preview = None;
        self.delete_confirm = false;
        Ok(())
    }

    fn remove_selected(&mut self) {
        if std::mem::take(&mut self.delete_confirm) && self.selected < self.versions.len() {
            self.versions.remove(self.selected);
            self.selected = self.selected.min(self.versions.len().saturating_sub(1));
            self.preview = None;
            self.notice = None;
            self.edit = None;
        }
    }

    fn result(&mut self, result: Result<()>, on_success: String) {
        self.notice = Some(match result {
            Ok(()) => (false, on_success),
            Err(error) => (true, error.to_string()),
        });
    }

    fn show(&mut self, app: &mut OctaApp, ui: &mut egui::Ui, de: bool) {
        ui.label(t("formula_versions.scope"));
        let name = ui.add(
            egui::TextEdit::singleline(&mut self.name)
                .char_limit(64)
                .hint_text(t("formula_versions.name")),
        );
        if std::mem::take(&mut self.initial_focus) {
            name.request_focus();
        }
        if ui.button(t("formula_versions.save")).clicked() {
            let result = self.save(app, false, de);
            self.result(result, t("formula_versions.saved"));
        }
        if let Some(selected) = self.versions.get(self.selected) {
            let previous = self.selected;
            egui::ComboBox::from_id_salt("formula_version_selection")
                .selected_text(&selected.name)
                .show_ui(ui, |ui| {
                    for (i, version) in self.versions.iter().enumerate() {
                        ui.selectable_value(&mut self.selected, i, &version.name);
                    }
                });
            if previous != self.selected {
                self.preview = None;
                self.notice = None;
                self.edit = None;
                self.delete_confirm = false;
            }
            let selected = Arc::clone(&self.versions[self.selected]);
            if self.delete_confirm {
                ui.label(format!("{} “{}”?", t("common.delete"), selected.name));
                dbmaster::ui::control_row::control_row(ui, |ui| {
                    if ui.button(t("common.delete")).clicked() {
                        self.remove_selected();
                    }
                    if ui.button(t("common.cancel")).clicked() {
                        self.delete_confirm = false;
                    }
                });
                return;
            }
            if ui.button(t("common.delete")).clicked() {
                self.delete_confirm = true;
                self.preview = None;
                return;
            }
            dbmaster::ui::control_row::control_row(ui, |ui| {
                if ui.button(t("formula_versions.preview")).clicked() {
                    self.preview = None;
                    self.notice = None;
                    match plan(app, &selected, de) {
                        Ok(plan) => self.preview = Some(plan.entries),
                        Err(error) => self.notice = Some((true, error.to_string())),
                    }
                }
                let changes = self.preview.as_ref().is_some_and(|p| {
                    p.iter().all(|e| e.cases.passed())
                        && p.iter().any(|e| e.definition_changed || e.changed > 0)
                });
                if ui
                    .add_enabled(changes, egui::Button::new(t("formula_versions.apply")))
                    .clicked()
                    && let Some(expected) = self.preview.take()
                {
                    let result = apply(app, &selected, &expected, de);
                    self.result(result, t("formula_versions.applied"));
                }
            });
            if let Some(preview) = &self.preview {
                if preview.iter().any(|e| !e.cases.passed()) {
                    ui.colored_label(ui.visuals().error_fg_color, t("formula_cases.failed"));
                } else if !preview
                    .iter()
                    .any(|e| e.definition_changed || e.changed > 0)
                {
                    ui.label(t("formula_versions.no_changes"));
                }
                ui.label(t("formula_versions.order"));
                for entry in preview {
                    let member = selected
                        .members
                        .iter()
                        .find(|m| m.definition.id == entry.id)
                        .expect("planned member");
                    let d = &member.definition;
                    let dest = app.tabs.iter().find(|tab| tab.id.0 == d.source.tab);
                    let active = dest
                        .and_then(|tab| tab.related_recipes.iter().find(|r| r.lineage.id == d.id));
                    ui.label(format!(
                        "{} · {} · {}: {}",
                        dest.map(caption).unwrap_or_default(),
                        d.output,
                        t("formula_versions.changed_rows"),
                        entry.changed,
                    ));
                    ui.push_id(entry.id, |ui| entry.cases.render(ui));
                    InputRename::render(&entry.renames, ui, de);
                    if entry.definition_changed
                        && let Some(recipe) = active
                    {
                        ui.small(format!(
                            "{} → {}",
                            choice_summary(&recipe.spec.choice, de),
                            choice_summary(&d.choice, de)
                        ));
                    }
                }
            }
            ui.collapsing(t("formula_versions.variant"), |ui| {
                let current = self.edit.as_ref().map(|edit| edit.index);
                let mut next = current;
                egui::ComboBox::from_id_salt("formula_version_member")
                    .selected_text(
                        current
                            .map(|i| selected.members[i].definition.output.clone())
                            .unwrap_or_else(|| t("formula_versions.select_member")),
                    )
                    .show_ui(ui, |ui| {
                        for (i, member) in selected.members.iter().enumerate() {
                            let d = &member.definition;
                            let tab = app.tabs.iter().find(|tab| tab.id.0 == d.source.tab);
                            ui.selectable_value(
                                &mut next,
                                Some(i),
                                format!("{} · {}", tab.map(caption).unwrap_or_default(), d.output),
                            );
                        }
                    });
                if next != current {
                    self.edit =
                        next.and_then(|index| match selected.effective_definitions(app, de) {
                            Ok(members) => {
                                let base = members[index].choice.clone();
                                Some(VariantEdit {
                                    index,
                                    choice: base.clone(),
                                    base,
                                })
                            }
                            Err(error) => {
                                self.result(Err(error), t("formula_versions.saved"));
                                None
                            }
                        });
                }
                if let Some(edit) = &mut self.edit {
                    let saved = &edit.base;
                    let choice = &mut edit.choice;
                    let reference = choice
                        .reference
                        .and_then(|id| app.tabs.iter().find(|tab| tab.id.0 == id));
                    if let Some(reference) = reference {
                        if choice.operation != Operation::Count {
                            pick_column(
                                ui,
                                "version_value",
                                &t("formula_deps.reference_value"),
                                &mut choice.reference_value,
                                &reference.table,
                                de,
                            );
                        }
                        if choice.operation != Operation::Lookup {
                            choice.render_filter(&reference.table, ui, de);
                        }
                    }
                    if ui
                        .add_enabled(
                            choice != saved,
                            egui::Button::new(t("formula_versions.save_variant")),
                        )
                        .clicked()
                    {
                        let result = self.save(app, true, de);
                        self.result(result, t("formula_versions.saved"));
                    }
                }
            });
        }
        if let Some((error, notice)) = &self.notice {
            if *error {
                ui.colored_label(ui.visuals().error_fg_color, notice);
            } else {
                ui.label(notice);
            }
        }
        if ui.button(t("formula_versions.close")).clicked() {
            self.open = false;
        }
    }
}

fn choice_summary(choice: &Choice, de: bool) -> String {
    let mut parts = vec![choice.operation.title(de).to_owned()];
    if choice.operation != Operation::Count
        && let Some(value) = &choice.reference_value
    {
        parts.push(value.clone());
    }
    if choice.operation != Operation::Lookup
        && let Some(rules) = &choice.rules
    {
        parts.push(rules.summary(de));
    } else if choice.operation != Operation::Lookup && choice.filter.enabled {
        let filter = &choice.filter;
        let term = if matches!(filter.kind, FilterKind::Integer | FilterKind::Text) {
            format!(" {:?}", filter.term)
        } else {
            String::new()
        };
        parts.push(format!(
            "{} = {}{term}",
            filter.column.as_deref().unwrap_or_default(),
            filter.kind.title(de)
        ));
    }
    parts.join(" · ")
}

impl OctaApp {
    pub(crate) fn open_formula_versions(&mut self, ctx: &egui::Context) {
        ctx.data_mut(|d| {
            let book = d.get_temp_mut_or_default::<Book>(egui::Id::new("formula_version_book"));
            book.open = true;
            book.initial_focus = true;
        });
    }

    pub(crate) fn render_formula_versions(&mut self, ctx: &egui::Context) {
        let id = egui::Id::new("formula_version_book");
        let Some(mut book) = ctx.data_mut(|d| d.remove_temp::<Book>(id)) else {
            return;
        };
        if book.open {
            let mut open = true;
            let de = dbmaster::i18n::current_language() == "de";
            egui::Window::new(t("formula_versions.title"))
                .id(id.with("window"))
                .open(&mut open)
                .default_width(510.0)
                .vscroll(true)
                .show(ctx, |ui| book.show(self, ui, de));
            book.open &= open;
            if !book.open {
                book.delete_confirm = false;
                book.preview = None;
            }
        }
        ctx.data_mut(|d| d.insert_temp(id, book));
    }
}

#[cfg(test)]
#[path = "related_versions_tests.rs"]
mod tests;
