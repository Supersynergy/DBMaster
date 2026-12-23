//! Evidence for a checked, materialised relationship formula. Never rebind or write.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use dbmaster::data::{CellValue, ColumnInfo, DataTable, UndoAction};

use super::{
    Draft, INPUT_SLOTS, OctaApp, Recipe, ResolvedFields, TabState, aggregate, caption, column,
    compact, label, related_column,
};

const EXAMPLES_PER_EDGE: usize = 16;
const MAX_DEPTH: usize = 8;
const MAX_RECORDS: usize = 384;
const MAX_WORK: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mark {
    Raw,
    Formula { id: u64, generation: u64 },
    Unproven,
}

/// Keep the audit prefix and follow the selected columns through later edits.
/// A refresh, undo-history rewrite, column replacement or row restructuring
/// cannot be treated as the original input solely because its values match.
struct Seal {
    at: usize,
    prefix: [u8; 32],
    load: Arc<AtomicBool>,
    history: Arc<AtomicBool>,
}

impl Seal {
    fn new(tab: &TabState) -> Self {
        Self {
            at: tab.table.undo_stack.len(),
            prefix: structural_prefix(&tab.table.undo_stack),
            load: Arc::clone(&tab.bg_loading_done),
            history: tab.pin_related_history(),
        }
    }

    fn confirms<const N: usize>(
        &self,
        tab: &TabState,
        original: [Option<usize>; N],
        current: [Option<usize>; N],
        require_rows: bool,
    ) -> bool {
        self.follow(tab, original, require_rows) == Some(current)
    }

    fn follow<const N: usize>(
        &self,
        tab: &TabState,
        mut original: [Option<usize>; N],
        require_rows: bool,
    ) -> Option<[Option<usize>; N]> {
        if !self.history.load(Ordering::Relaxed) || !Arc::ptr_eq(&self.load, &tab.bg_loading_done) {
            return None;
        }
        let history = &tab.table.undo_stack;
        if structural_prefix(history.get(..self.at)?) != self.prefix {
            return None;
        }
        for action in &history[self.at..] {
            if !follow_input(action, &mut original, require_rows) {
                return None;
            }
        }
        Some(original)
    }
}

fn follow_input(action: &UndoAction, columns: &mut [Option<usize>], require_rows: bool) -> bool {
    match action {
        UndoAction::InsertRow { .. }
        | UndoAction::DeleteRow { .. }
        | UndoAction::MoveRow { .. }
        | UndoAction::ReorderRows { .. } => !require_rows,
        // A label change preserves this input's identity. Type conversions
        // and deletion still go through the stricter column trace below.
        UndoAction::RenameColumn { .. } => true,
        UndoAction::Batch(actions) => actions
            .iter()
            .all(|action| follow_input(action, columns, require_rows)),
        _ => columns
            .iter_mut()
            .flatten()
            .all(|index| Recipe::follow_output(action, std::slice::from_mut(index))),
    }
}

fn structural_prefix(actions: &[UndoAction]) -> [u8; 32] {
    fn action(hash: &mut blake3::Hasher, item: &UndoAction) {
        use UndoAction::*;
        let n = |h: &mut blake3::Hasher, i: usize| {
            h.update(&(i as u64).to_le_bytes());
        };
        match item {
            CellEdit { .. } | SetMark { .. } => {}
            InsertRow { index } | DeleteRow { index, .. } => {
                hash.update(&[u8::from(matches!(item, DeleteRow { .. }))]);
                n(hash, *index);
            }
            InsertColumn {
                index,
                name,
                data_type,
            }
            | DeleteColumn {
                index,
                name,
                data_type,
                ..
            } => {
                hash.update(&[2 + u8::from(matches!(item, DeleteColumn { .. }))]);
                n(hash, *index);
                n(hash, name.len());
                hash.update(name.as_bytes());
                n(hash, data_type.len());
                hash.update(data_type.as_bytes());
            }
            MoveRow { from, to } | MoveColumn { from, to } => {
                hash.update(&[4 + u8::from(matches!(item, MoveColumn { .. }))]);
                n(hash, *from);
                n(hash, *to);
            }
            ReorderRows { order, .. } | ReorderColumns { order } => {
                hash.update(&[6 + u8::from(matches!(item, ReorderColumns { .. }))]);
                n(hash, order.len());
                for &i in order {
                    n(hash, i);
                }
            }
            ConvertColumn {
                col_idx,
                old_type,
                new_type,
                ..
            }
            | RenameColumn {
                index: col_idx,
                old: old_type,
                new: new_type,
            } => {
                hash.update(&[8 + u8::from(matches!(item, RenameColumn { .. }))]);
                n(hash, *col_idx);
                n(hash, old_type.len());
                hash.update(old_type.as_bytes());
                n(hash, new_type.len());
                hash.update(new_type.as_bytes());
            }
            Batch(items) => {
                for item in items {
                    action(hash, item);
                }
            }
        }
    }
    let mut hash = blake3::Hasher::new();
    for item in actions {
        action(&mut hash, item);
    }
    *hash.finalize().as_bytes()
}

pub(super) struct RowKeyProof {
    key: usize,
    seal: Seal,
}

impl RowKeyProof {
    pub(super) fn new(source: &TabState, key: usize) -> Self {
        Self {
            key,
            seal: Seal::new(source),
        }
    }

    pub(super) fn confirms(&self, source: &TabState, key: usize) -> bool {
        self.seal.confirms(
            source,
            [Some(self.key), None, None],
            [Some(key), None, None],
            true,
        )
    }
}

pub(super) struct ColumnProof {
    columns: [Option<usize>; INPUT_SLOTS],
    names: [Option<String>; INPUT_SLOTS],
    seals: [Seal; 2],
}

impl ColumnProof {
    pub(super) fn new(fields: ResolvedFields<'_>, source: &TabState, reference: &TabState) -> Self {
        Self {
            columns: field_columns(fields),
            names: super::current_input_names(fields, source, reference)
                .map(|name| name.map(str::to_owned)),
            seals: [Seal::new(source), Seal::new(reference)],
        }
    }

    pub(super) fn confirms(
        &self,
        fields: ResolvedFields<'_>,
        source: &TabState,
        reference: &TabState,
        require_rows: bool,
    ) -> bool {
        self.follow(source, reference, require_rows) == Some(field_columns(fields))
    }

    /// Only follow aliases for the definition that was actually captured.
    /// A differently bound recipe still goes through dependency diagnostics
    /// rather than silently reverting to an old physical plan.
    pub(super) fn captured_names_match(&self, names: [Option<&str>; INPUT_SLOTS]) -> bool {
        self.names.iter().map(|name| name.as_deref()).eq(names)
    }

    pub(super) fn follow(
        &self,
        source: &TabState,
        reference: &TabState,
        require_rows: bool,
    ) -> Option<[Option<usize>; INPUT_SLOTS]> {
        let [key, other @ ..] = self.columns;
        let [key] = self.seals[0].follow(source, [key], require_rows)?;
        let other = self.seals[1].follow(reference, other, require_rows)?;
        let mut columns = [None; INPUT_SLOTS];
        columns[0] = key;
        columns[1..].copy_from_slice(&other);
        Some(columns)
    }
}

pub(super) struct Proof {
    pub(super) id: u64,
    digest: [u8; 32],
    inputs: [Option<Mark>; INPUT_SLOTS],
    binding: ColumnProof,
    // None is the original checked write for every row. After an input
    // change, only rows written in that refresh can cite the new snapshot.
    confirmed: Option<Vec<u64>>,
}

impl Proof {
    pub(super) fn new(
        digest: [u8; 32],
        fields: ResolvedFields<'_>,
        source: &TabState,
        reference: &TabState,
    ) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            digest,
            inputs: origin_marks(fields, source, reference),
            binding: ColumnProof::new(fields, source, reference),
            confirmed: None,
        }
    }

    fn same_structure(
        &self,
        fields: ResolvedFields<'_>,
        source: &TabState,
        reference: &TabState,
    ) -> bool {
        self.binding.confirms(fields, source, reference, true)
    }

    pub(super) fn column_proof(&self) -> &ColumnProof {
        &self.binding
    }

    pub(super) fn confirms_columns(
        &self,
        fields: ResolvedFields<'_>,
        source: &TabState,
        reference: &TabState,
    ) -> bool {
        // Row order and upstream value generations do not make a new
        // physical column or producer in a prospective graph.
        let producer = |mark| match mark {
            Some(Mark::Formula { id, .. }) => (2, id),
            Some(Mark::Raw) => (1, 0),
            Some(Mark::Unproven) => (3, 0),
            None => (0, 0),
        };
        self.binding.confirms(fields, source, reference, false)
            && self.inputs.map(producer) == origin_marks(fields, source, reference).map(producer)
    }

    fn confirms_row(&self, row: usize) -> bool {
        self.confirmed.as_ref().is_none_or(|bits| {
            bits.get(row / 64)
                .is_some_and(|word| word & (1 << (row % 64)) != 0)
        })
    }

    /// Recalculate a complete, verified group without preserving stale generations.
    pub(super) fn recalculate_all(
        &self,
        digest: [u8; 32],
        fields: ResolvedFields<'_>,
        source: &TabState,
        reference: &TabState,
    ) -> Self {
        Self {
            id: self.id,
            digest,
            inputs: origin_marks(fields, source, reference),
            binding: ColumnProof::new(fields, source, reference),
            confirmed: None,
        }
    }

    pub(super) fn refresh(
        &self,
        digest: [u8; 32],
        fields: ResolvedFields<'_>,
        source: &TabState,
        reference: &TabState,
        written: &[usize],
    ) -> Self {
        let inputs = origin_marks(fields, source, reference);
        let same = self.digest == digest
            && self.inputs == inputs
            && self.same_structure(fields, source, reference);
        let mut confirmed = if same {
            self.confirmed.clone()
        } else {
            Some(vec![0u64; source.table.row_count().div_ceil(64)])
        };
        if let Some(bits) = &mut confirmed {
            for &row in written {
                bits[row / 64] |= 1 << (row % 64);
            }
        }
        Self {
            id: self.id,
            digest,
            inputs,
            binding: ColumnProof::new(fields, source, reference),
            confirmed,
        }
    }
}

pub(super) fn field_columns(fields: ResolvedFields<'_>) -> [Option<usize>; INPUT_SLOTS] {
    let mut columns = [None; INPUT_SLOTS];
    columns[0] = Some(fields.source_key());
    match fields {
        ResolvedFields::Lookup(r) => {
            columns[1] = Some(r.reference_key);
            columns[2] = Some(r.reference_value);
        }
        ResolvedFields::Aggregate(r) => {
            columns[1] = Some(r.reference_key);
            columns[2] = r.value;
            for (slot, col) in columns[3..].iter_mut().zip(r.filter_columns()) {
                *slot = Some(col);
            }
        }
    }
    columns
}

fn origin_marks(
    fields: ResolvedFields<'_>,
    source: &TabState,
    reference: &TabState,
) -> [Option<Mark>; INPUT_SLOTS] {
    let columns = field_columns(fields);
    std::array::from_fn(|i| {
        columns[i].map(|col| owner(if i == 0 { source } else { reference }, col))
    })
}

fn owns_name(recipe: &Recipe, field: &str) -> bool {
    recipe.spec.name == field || recipe.spec.status_name == field
}

fn owner(tab: &TabState, col: usize) -> Mark {
    let Some(field) = tab.table.columns.get(col) else {
        return Mark::Unproven;
    };
    let mut recipes = tab
        .related_recipes
        .iter()
        .filter(|item| owns_name(item, &field.name));
    let Some(recipe) = recipes.next() else {
        return Mark::Raw;
    };
    if recipes.next().is_some() {
        return Mark::Unproven;
    }
    let resolve = |name| column(&tab.table, Some(name), "column not unique").ok();
    let (Some(value), Some(status)) = (
        resolve(&recipe.spec.name),
        resolve(&recipe.spec.status_name),
    ) else {
        return Mark::Unproven;
    };
    if !recipe.proves_output(&tab.table, [value, status]) {
        return Mark::Unproven;
    }
    Mark::Formula {
        id: recipe.lineage.id,
        generation: recipe.generation,
    }
}

pub(super) fn dependency_owner(tab: &TabState, col: usize) -> Mark {
    let found = owner(tab, col);
    if found == Mark::Raw
        && tab
            .related_recipes
            .iter()
            .any(|r| r.claims_column(&tab.table, col))
    {
        Mark::Unproven
    } else {
        found
    }
}

pub(in crate::app::dialogs::add_column) struct Report {
    pub(in crate::app::dialogs::add_column) table: DataTable,
    pub(in crate::app::dialogs::add_column) detail: String,
}

struct Walk<'a> {
    app: &'a OctaApp,
    de: bool,
    rows: Vec<Vec<CellValue>>,
    verified: HashMap<u64, Result<(), &'static str>>,
    bindings: HashMap<u64, Result<super::RefreshBinding<'a>, String>>,
    owners: HashMap<(u64, usize), Mark>,
    path: HashSet<(u64, usize)>,
    remaining: usize,
    incomplete: bool,
    bounded: bool,
}

impl<'a> Walk<'a> {
    fn row(
        &mut self,
        depth: usize,
        kind: &str,
        tab: &TabState,
        row: usize,
        field: &str,
        value: &str,
        status: &str,
    ) {
        if self.rows.len() == MAX_RECORDS {
            self.bounded = true;
            return;
        }
        let text = |s: &str| CellValue::String(s.into());
        self.rows.push(vec![
            CellValue::Int(depth as i64),
            text(kind),
            text(&format!("{} [#{}]", caption(tab), tab.id.0)),
            CellValue::Int((row + 1) as i64),
            text(field),
            text(value),
            text(status),
        ]);
    }

    fn charge(&mut self, units: usize) -> bool {
        if units > self.remaining {
            self.bounded = true;
            return false;
        }
        self.remaining -= units;
        true
    }

    fn stop(
        &mut self,
        depth: usize,
        tab: &TabState,
        row: usize,
        field: &str,
        reason: &str,
        note: &str,
    ) {
        self.incomplete = true;
        self.row(depth, "not_proven", tab, row, field, note, reason);
    }

    fn value(
        &mut self,
        depth: usize,
        kind: &str,
        tab: &'a TabState,
        row: usize,
        col: usize,
        mark: Option<Mark>,
    ) {
        if self.rows.len() == MAX_RECORDS {
            self.bounded = true;
            return;
        }
        let field = &tab.table.columns[col].name;
        self.row(
            depth,
            kind,
            tab,
            row,
            field,
            &compact(tab.table.get(row, col)),
            "",
        );
        let seen = *self
            .owners
            .entry((tab.id.0, col))
            .or_insert_with(|| owner(tab, col));
        if mark != Some(seen) || seen == Mark::Unproven {
            self.stop(depth + 1, tab, row, field, "upstream_changed", "");
        } else if let Mark::Formula { id, .. } = seen
            && let Some(dep) = tab.related_recipes.iter().find(|r| r.lineage.id == id)
        {
            self.formula(depth + 1, tab, row, &dep.spec.name);
        }
    }

    fn formula(&mut self, depth: usize, tab: &'a TabState, row: usize, name: &str) {
        if self.rows.len() >= MAX_RECORDS || depth >= MAX_DEPTH {
            self.bounded = true;
            self.stop(depth, tab, row, name, "limit", "");
            return;
        }
        let Some(id) = tab
            .related_recipes
            .iter()
            .find(|r| r.spec.name == name)
            .map(|r| r.lineage.id)
        else {
            self.stop(depth, tab, row, name, "binding_unavailable", "");
            return;
        };
        let bind = match self.bindings.entry(id).or_insert_with(|| {
            Draft::bind_tracked(self.app, tab, name, self.de).map_err(|error| format!("{error:#}"))
        }) {
            Ok(bind) => *bind,
            Err(note) => {
                let note = note.clone();
                self.stop(depth, tab, row, name, "binding_unavailable", &note);
                return;
            }
        };
        let recipe = bind.recipe;
        let path = (recipe.lineage.id, row);
        if !self.path.insert(path) {
            self.stop(depth, tab, row, name, "cycle", "");
            return;
        }
        self.bound_formula(depth, row, bind);
        self.path.remove(&path);
    }

    fn bound_formula(&mut self, depth: usize, row: usize, bind: super::RefreshBinding<'a>) {
        let super::RefreshBinding {
            recipe,
            fields,
            source,
            reference,
            output,
            ..
        } = bind;
        let spec = &recipe.spec;
        let name = &spec.name;
        if row >= source.table.row_count() {
            self.stop(depth, source, row, name, "row_unavailable", "");
            return;
        }
        if !recipe.baseline.confirms_row(&source.table, output, row) {
            self.stop(depth, source, row, name, "output_overridden", "");
            return;
        }
        if !recipe.lineage.confirms_row(row) {
            self.stop(depth, source, row, name, "not_refreshed", "");
            return;
        }
        let proof = if let Some(found) = self.verified.get(&recipe.lineage.id) {
            *found
        } else {
            let proof = if !recipe.lineage.same_structure(fields, source, reference) {
                Err("input_identity_changed")
            } else if !self.charge(
                source
                    .table
                    .row_count()
                    .saturating_add(reference.table.row_count()),
            ) {
                Err("limit")
            } else {
                let digest = match fields {
                    ResolvedFields::Lookup(fields) => {
                        related_column::evaluate(&source.table, &reference.table, fields, false)
                            .map(|r| r.lineage_digest)
                    }
                    ResolvedFields::Aggregate(fields) => {
                        aggregate::evaluate(&source.table, &reference.table, fields, false)
                            .map(|r| r.lineage_digest)
                    }
                };
                if digest.is_ok_and(|digest| digest == recipe.lineage.digest) {
                    Ok(())
                } else {
                    Err("input_snapshot_changed")
                }
            };
            self.verified.insert(recipe.lineage.id, proof);
            proof
        };
        if let Err(reason) = proof {
            self.stop(depth, source, row, name, reason, "");
            return;
        }
        let result_status = compact(source.table.get(row, output[1]));
        self.row(
            depth,
            "formula_result",
            source,
            row,
            name,
            &compact(source.table.get(row, output[0])),
            &result_status,
        );
        let marks = recipe.lineage.inputs;
        let source_col = fields.source_key();
        self.value(depth, "source_key", source, row, source_col, marks[0]);
        let Some(key) = source
            .table
            .get(row, source_col)
            .and_then(|v| related_column::Key::parse(v).ok())
        else {
            return;
        };
        if !self.charge(reference.table.row_count()) {
            self.stop(depth, source, row, name, "limit", "");
            return;
        }
        let (key_col, value_col, aggregate) = match fields {
            ResolvedFields::Lookup(f) => (f.reference_key, Some(f.reference_value), None),
            ResolvedFields::Aggregate(f) => (f.reference_key, f.value, Some(f)),
        };
        let mut matched = 0usize;
        for r in 0..reference.table.row_count() {
            let other = reference
                .table
                .get(r, key_col)
                .and_then(|c| related_column::Key::parse(c).ok());
            if other != Some(key) {
                continue;
            }
            matched += 1;
            if matched > EXAMPLES_PER_EDGE {
                continue;
            }
            let witness = aggregate
                .as_ref()
                .map_or(Ok(Some(0)), |f| f.witness(&reference.table, r, None));
            let Ok(witness) = witness else {
                self.stop(depth, reference, r, name, "input_snapshot_changed", "");
                continue;
            };
            let included = witness.is_some();
            let ambiguous = aggregate.is_none() && result_status == "ambiguous";
            let kind = if ambiguous {
                "duplicate_candidate"
            } else if !included {
                "excluded_key"
            } else {
                "reference_key"
            };
            self.value(depth, kind, reference, r, key_col, marks[1]);
            if let Some(spec) = &aggregate {
                for (slot, col) in spec.filter_columns().enumerate() {
                    let role = match witness {
                        Some(mask) if mask & (1 << slot) != 0 => "filter_included",
                        Some(_) => "filter_not_in_passed_branch",
                        None => "filter_excluded",
                    };
                    self.value(depth, role, reference, r, col, marks[3 + slot]);
                }
            }
            if included
                && !ambiguous
                && let Some(col) = value_col
            {
                self.value(depth, "reference_value", reference, r, col, marks[2]);
            }
        }
        if matched > EXAMPLES_PER_EDGE {
            self.bounded = true;
            self.row(
                depth,
                "member_total",
                source,
                row,
                name,
                &matched.to_string(),
                "examples_limited",
            );
        }
    }
}

pub(super) fn report(app: &OctaApp, source: &TabState, name: &str, row: usize, de: bool) -> Report {
    let mut walk = Walk {
        app,
        de,
        rows: Vec::new(),
        verified: HashMap::new(),
        bindings: HashMap::new(),
        owners: HashMap::new(),
        path: HashSet::new(),
        remaining: MAX_WORK,
        incomplete: false,
        bounded: false,
    };
    walk.formula(0, source, row, name);
    let status = if walk.incomplete || walk.bounded {
        label(
            de,
            "Pfad nicht vollständig. Befunde und Grenzen stehen im Bericht.",
            "Path is incomplete. See the findings and limits in the report.",
        )
    } else {
        label(
            de,
            "Geprüfte Berechnung in dieser Sitzung. Tabellen blieben unverändert.",
            "Verified calculation in this session. Tables were left unchanged.",
        )
    };
    let mut table = DataTable::empty();
    table.columns = [
        ("depth", "Int64"),
        ("role", "Utf8"),
        ("source", "Utf8"),
        ("row", "Int64"),
        ("field", "Utf8"),
        ("value", "Utf8"),
        ("finding", "Utf8"),
    ]
    .into_iter()
    .map(|(name, data_type)| ColumnInfo {
        name: name.into(),
        data_type: data_type.into(),
    })
    .collect();
    table.rows = walk.rows;
    Report {
        table,
        detail: format!("{status} {} / {name} #{}", caption(source), row + 1),
    }
}

#[cfg(test)]
#[path = "related_lineage_tests.rs"]
mod tests;
