//! Strict model loading and explicit, preimage-checked application.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::Read,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Result, ensure};
use dbmaster::i18n::t;

use super::model_package::{Column, Document, Input, ParameterKind, Slot, SourceKind};
use crate::app::{
    multi_search::{ModelScan, ModelScanJob, ModelScanStatus},
    state::{OctaApp, TabState},
};

#[path = "model_import_ui.rs"]
mod ui;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ImportBindings {
    pub(crate) sources: BTreeMap<Slot, u64>,
    pub(crate) columns: BTreeMap<(Slot, String), String>,
    pub(crate) native_tables: BTreeMap<(Slot, Slot), u64>,
    pub(crate) native_columns: BTreeMap<(Slot, Slot, String), String>,
    pub(crate) parameters: BTreeMap<Slot, String>,
}

/// Only the row identities needed for the preview's uniqueness check.
/// Do not duplicate the database write-back snapshot in preview memory.
pub(crate) fn preview_row_tags(table: &dbmaster::data::DataTable) -> Option<dbmaster::data::DbRowMeta> {
    let source = table.db_meta.as_ref()?;
    Some(dbmaster::data::DbRowMeta {
        table_name: source.table_name.clone(),
        schema: source.schema.clone(),
        row_tags: source.row_tags.clone(),
        original: Default::default(),
        original_columns: Vec::new(),
    })
}

pub(crate) struct ImportPlan {
    pub(crate) digest: [u8; 32],
    pub(crate) summaries: Vec<String>,
    pub(crate) formula_preview: BTreeMap<u64, dbmaster::data::DataTable>,
    pub(crate) scan: Option<ModelScan>,
    pub(crate) apply: Box<dyn FnOnce(&mut OctaApp)>,
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct ColumnKey {
    source: Slot,
    native: Option<Slot>,
    name: String,
}

struct ColumnNeed {
    key: ColumnKey,
    types: BTreeSet<String>,
}

impl ColumnKey {
    fn tab(&self, bindings: &ImportBindings) -> Option<u64> {
        if let Some(native) = self.native {
            bindings.native_tables.get(&(self.source, native)).copied()
        } else {
            bindings.sources.get(&self.source).copied()
        }
    }

    fn selected<'a>(&self, bindings: &'a ImportBindings) -> Option<&'a str> {
        if let Some(native) = self.native {
            bindings
                .native_columns
                .get(&(self.source, native, self.name.clone()))
                .map(String::as_str)
        } else {
            bindings
                .columns
                .get(&(self.source, self.name.clone()))
                .map(String::as_str)
        }
    }

    fn select(&self, bindings: &mut ImportBindings, column: Option<String>) {
        fn set<K: Ord>(map: &mut BTreeMap<K, String>, key: K, value: Option<String>) {
            if let Some(value) = value {
                map.insert(key, value);
            } else {
                map.remove(&key);
            }
        }
        if let Some(native) = self.native {
            set(
                &mut bindings.native_columns,
                (self.source, native, self.name.clone()),
                column,
            );
        } else {
            set(
                &mut bindings.columns,
                (self.source, self.name.clone()),
                column,
            );
        }
    }

    fn label(&self) -> String {
        match self.native {
            Some(n) => format!(
                "{} {} / {} {} · {}",
                t("model_package.role"),
                self.source,
                t("model_import.table"),
                n,
                self.name
            ),
            None => format!(
                "{} {} · {}",
                t("model_package.role"),
                self.source,
                self.name
            ),
        }
    }
}

fn column_needs(doc: &Document) -> Vec<ColumnNeed> {
    let mut needs = BTreeMap::<ColumnKey, BTreeSet<String>>::new();
    let mut add = |source, native, column: &Column| {
        let types = needs
            .entry(ColumnKey {
                source,
                native,
                name: column.name.clone(),
            })
            .or_default();
        if let Some(ty) = &column.data_type {
            types.insert(ty.clone());
        }
    };
    for formula in &doc.formulas {
        for (role, input) in formula.inputs() {
            if let Input::Column { column } = input {
                add(role, None, column);
            }
        }
    }
    if let Some(search) = &doc.search {
        for mapping in &search.mappings {
            for field in &mapping.columns {
                let is_produced = mapping.native_table.is_none()
                    && doc.formulas.iter().any(|f| {
                        f.destination == mapping.source
                            && (f.value_output.name == field.column.name
                                || f.status_output.name == field.column.name)
                    });
                if !is_produced {
                    add(mapping.source, mapping.native_table, &field.column);
                }
            }
        }
    }
    needs
        .into_iter()
        .map(|(key, types)| ColumnNeed { key, types })
        .collect()
}

fn find_tab(app: &OctaApp, id: u64) -> Option<&TabState> {
    app.tabs.iter().find(|tab| tab.id.0 == id)
}

fn allowed_tab(tab: &TabState) -> bool {
    tab.protected_origin.is_none() && tab.table.col_count() > 0
}

fn compatible_columns<'a>(tab: &'a TabState, need: &ColumnNeed) -> Vec<&'a str> {
    if need.types.len() > 1 {
        return vec![];
    }
    // Count all headers, including mismatched types, before exposing a binding.
    let mut names = BTreeMap::new();
    for column in &tab.table.columns {
        names
            .entry(column.name.as_str())
            .and_modify(|slot| *slot = None)
            .or_insert(Some(column));
    }
    names
        .into_values()
        .flatten()
        .filter(|col| need.types.is_empty() || need.types.contains(&col.data_type))
        .map(|column| column.name.as_str())
        .collect()
}

fn validate_parameter(kind: ParameterKind, raw: &str) -> bool {
    raw.len() <= 4096
        && match kind {
            ParameterKind::Integer => raw.trim().parse::<i64>().is_ok(),
            ParameterKind::Boolean => raw.trim().parse::<bool>().is_ok(),
            ParameterKind::Text => true, // empty string is distinct from an unset slot
            _ => {
                !raw.trim().is_empty()
                    && raw.chars().count() <= 256
                    && !raw.chars().any(char::is_control)
            }
        }
}

fn native_slots(doc: &Document) -> BTreeSet<(Slot, Slot)> {
    doc.search
        .iter()
        .flat_map(|search| search.mappings.iter())
        .filter_map(|mapping| Some((mapping.source, mapping.native_table?)))
        .collect()
}

fn preflight(app: &OctaApp, doc: &Document, bindings: &ImportBindings) -> Vec<String> {
    let mut conflicts = Vec::new();
    let mut tables = BTreeSet::new();
    let mut files = BTreeSet::new();
    for (i, kind) in doc.sources.iter().enumerate() {
        let role = (i + 1) as Slot;
        let found = bindings
            .sources
            .get(&role)
            .and_then(|id| find_tab(app, *id))
            .filter(|tab| allowed_tab(tab));
        let yes = found.is_some_and(|tab| match kind {
            SourceKind::Table => tables.insert(tab.id.0),
            SourceKind::NativeFile => tab.table.source_path.is_some() && files.insert(tab.id.0),
        });
        if !yes {
            conflicts.push(format!(
                "{} {}: {}",
                t("model_package.role"),
                role,
                t("model_import.bad_source")
            ));
        }
    }
    for (i, kind) in doc.sources.iter().enumerate() {
        if *kind != SourceKind::NativeFile {
            continue;
        }
        let role = (i + 1) as Slot;
        let path = |slot| {
            let tab = find_tab(app, *bindings.sources.get(&slot)?)?;
            let path = Path::new(tab.table.source_path.as_deref()?);
            Some(path.canonicalize().unwrap_or_else(|_| path.to_owned()))
        };
        if let Some(native) = path(role)
            && doc
                .formulas
                .iter()
                .any(|f| path(f.destination).as_ref() == Some(&native))
        {
            // New local formula columns can invalidate an otherwise-ready
            // whole-file search binding immediately after import.
            conflicts.push(format!(
                "{} {}: {}",
                t("model_package.role"),
                role,
                t("model_import.bad_source")
            ));
        }
    }
    let mut relation_bindings = BTreeSet::new();
    for (role, relation) in native_slots(doc) {
        let tab = bindings
            .native_tables
            .get(&(role, relation))
            .and_then(|id| find_tab(app, *id));
        if !tab.is_some_and(|tab| allowed_tab(tab) && relation_bindings.insert((role, tab.id.0))) {
            conflicts.push(format!(
                "{} {role} / {} {relation}: {}",
                t("model_package.role"),
                t("model_import.table"),
                t("model_import.bad_source")
            ));
        }
    }
    let mut unique_columns = BTreeSet::new();
    for need in column_needs(doc) {
        let selected = need.key.selected(bindings);
        let yes = need
            .key
            .tab(bindings)
            .and_then(|id| find_tab(app, id))
            .zip(selected)
            .is_some_and(|(tab, name)| {
                compatible_columns(tab, &need).contains(&name)
                    && unique_columns.insert((need.key.source, need.key.native, name.to_owned()))
            });
        if !yes {
            conflicts.push(format!(
                "{}: {}",
                need.key.label(),
                t("model_import.bad_column")
            ));
        }
    }
    for field in doc.parameter_fields() {
        if !bindings
            .parameters
            .get(&field.slot)
            .is_some_and(|raw| validate_parameter(field.kind, raw))
        {
            conflicts.push(format!(
                "{}: {}",
                field.caption(),
                t("model_import.bad_parameter")
            ));
        }
    }
    conflicts
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Report {
    conflicts: Vec<String>,
    formulas: Vec<String>,
    search: Vec<String>,
    digests: [Option<[u8; 32]>; 2],
}

struct Prepared {
    report: Report,
    formulas: Option<ImportPlan>,
    search: Option<ImportPlan>,
}

fn prepare(
    app: &OctaApp,
    doc: &Document,
    inputs: &ImportBindings,
    schedule_scan: bool,
) -> Prepared {
    let mut prepared = Prepared {
        report: Report {
            conflicts: preflight(app, doc, inputs),
            formulas: vec![],
            search: vec![],
            digests: [None, None],
        },
        formulas: None,
        search: None,
    };
    if !prepared.report.conflicts.is_empty() {
        return prepared;
    }
    if !doc.formulas.is_empty() {
        match app.plan_model_formulas(doc, inputs) {
            Ok(plan) => {
                prepared.report.formulas.clone_from(&plan.summaries);
                prepared.report.digests[0] = Some(plan.digest);
                prepared.formulas = Some(plan);
            }
            Err(error) => prepared
                .report
                .conflicts
                .push(format!("{}: {error:#}", t("model_package.formulas"))),
        }
    }
    if doc.search.is_some() {
        let empty = BTreeMap::new();
        let formula_preview = prepared
            .formulas
            .as_ref()
            .map_or(&empty, |plan| &plan.formula_preview);
        match app.plan_model_search(doc, inputs, formula_preview, schedule_scan) {
            Ok(plan) => {
                prepared.report.search.clone_from(&plan.summaries);
                prepared.report.digests[1] = Some(plan.digest);
                prepared.search = Some(plan);
            }
            Err(error) => prepared
                .report
                .conflicts
                .push(format!("{}: {error:#}", t("model_package.search"))),
        }
    }
    prepared
}

#[derive(Clone)]
struct TabSeal {
    id: u64,
    undo: usize,
    load: Arc<AtomicBool>,
    history: Arc<AtomicBool>,
}

impl TabSeal {
    fn new(tab: &TabState) -> Self {
        Self {
            id: tab.id.0,
            undo: tab.table.undo_stack.len(),
            load: Arc::clone(&tab.bg_loading_done),
            history: tab.pin_related_history(),
        }
    }

    fn confirms(&self, app: &OctaApp) -> bool {
        self.history.load(Ordering::Relaxed)
            && find_tab(app, self.id).is_some_and(|tab| {
                Arc::ptr_eq(&self.load, &tab.bg_loading_done)
                    && tab.table.undo_stack.len() == self.undo
            })
    }
}

#[derive(Clone)]
struct Review {
    report: Report,
    document: Document,
    bindings: ImportBindings,
    seals: Vec<TabSeal>,
}

#[cfg(test)]
fn review(app: &OctaApp, doc: &Document, bindings: &ImportBindings) -> Review {
    review_with_scan(app, doc, bindings, false).0
}

fn review_with_scan(
    app: &OctaApp,
    doc: &Document,
    bindings: &ImportBindings,
    schedule_scan: bool,
) -> (Review, Option<ModelScan>) {
    let Prepared { report, search, .. } = prepare(app, doc, bindings, schedule_scan);
    let scan = if report.conflicts.is_empty() {
        search.and_then(|plan| plan.scan)
    } else {
        None
    };
    let seals = if report.conflicts.is_empty() {
        let ids: BTreeSet<_> = bindings
            .sources
            .values()
            .chain(bindings.native_tables.values())
            .copied()
            .collect();
        ids.into_iter()
            .filter_map(|id| find_tab(app, id))
            .map(TabSeal::new)
            .collect()
    } else {
        vec![]
    };
    (
        Review {
            report,
            document: doc.clone(),
            bindings: bindings.clone(),
            seals,
        },
        scan,
    )
}

fn apply(
    app: &mut OctaApp,
    doc: &Document,
    bindings: &ImportBindings,
    reviewed: &Review,
) -> Result<()> {
    ensure!(
        reviewed.report.conflicts.is_empty()
            && reviewed.bindings == *bindings
            && reviewed.document == *doc
            && reviewed.seals.iter().all(|seal| seal.confirms(app)),
        "{}",
        t("model_import.changed")
    );
    let next = prepare(app, doc, bindings, false);
    ensure!(
        next.report.conflicts.is_empty() && next.report == reviewed.report,
        "{}",
        t("model_import.changed")
    );
    // No fallible decision after the first plan is committed. Formula outputs
    // are available before the session-local lead model is installed.
    for plan in [next.formulas, next.search].into_iter().flatten() {
        (plan.apply)(app);
    }
    Ok(())
}

pub(super) fn load(path: &Path) -> Result<Document> {
    const LIMIT: u64 = 512 * 1024;
    ensure!(
        fs::metadata(path)?.is_file(),
        "{}",
        t("model_package.invalid")
    );
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // If a file is replaced by a FIFO after the first stat, opening
        // cannot block the UI; the descriptor type check still rejects it.
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= LIMIT,
        "{}",
        t("model_package.limit")
    );
    let mut bytes = vec![];
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    Document::decode(&bytes)
}

#[cfg(test)]
#[path = "model_import_tests.rs"]
mod tests;
