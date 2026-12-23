//! Stage a portable search without changing preferences or starting a worker.

use super::*;
use crate::app::dialogs::{
    model_import::{ImportBindings, ImportPlan, preview_row_tags},
    model_package as package,
};
use anyhow::ensure;
use dbmaster::data::{CellValue, DataTable};

pub(super) struct Scope {
    pub(super) bindings: BTreeMap<SourceKey, u64>,
    pub(super) mappings: mapping::Mappings,
}

pub(super) fn loaded_info(tab: &TabState) -> (String, PathBuf) {
    (
        tab.title_display(),
        tab.table
            .source_path
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_default(),
    )
}

impl Scope {
    pub(super) fn resolve(
        &self,
        tabs: &[TabState],
        sources: &Sources,
        alternatives: &Sources,
    ) -> presets::Resolution {
        let mut result = presets::Resolution::default();
        for (key, id) in &self.bindings {
            let present = tabs.iter().any(|tab| {
                tab.id.0 == *id
                    && tab.protected_origin.is_none()
                    && tab.table.col_count() > 0
                    && match key {
                        SourceKey::Loaded(_) => true,
                        SourceKey::Native(path) => tab_native_path(tab).is_some_and(|p| p == *path),
                    }
            });
            if present && (sources.contains_key(key) || alternatives.contains_key(key)) {
                result.selected.insert(key.clone());
                if let SourceKey::Native(path) = key {
                    result.native_paths.push(path.clone());
                }
            } else {
                result.missing.push(format!("#{id}"));
            }
        }
        result
    }
}

fn tab_native_path(tab: &TabState) -> Option<PathBuf> {
    let path = Path::new(tab.table.source_path.as_deref()?);
    if NativeKind::from_tab(tab, path).is_some() {
        let (asked, canonical, _) = tab.lead_file_binding.as_ref()?;
        return (path == asked
            && path.canonicalize().ok().as_ref() == Some(canonical)
            && !tab.is_modified()
            && !tab.holds_rows()
            && tab.cloud_origin.is_none()
            && tab.compressed_origin.is_none())
        .then(|| canonical.clone());
    }
    (path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("duckdb") || ext.eq_ignore_ascii_case("ddb"))
        && !tab.is_modified()
        && !tab.holds_rows()
        && tab.cloud_origin.is_none()
        && tab.compressed_origin.is_none())
    .then(|| path.to_owned())
}

fn lang(en: &'static str, de: &'static str) -> &'static str {
    label(dbmaster::i18n::current_language() == "de", de, en)
}

fn get_parameter(bindings: &ImportBindings, slot: package::Slot) -> Result<String> {
    bindings.parameters.get(&slot).cloned().context(lang(
        "Choose a value for every search parameter.",
        "Gib einen Wert für jeden Suchparameter an.",
    ))
}

fn optional_parameter(bindings: &ImportBindings, slot: Option<package::Slot>) -> Result<String> {
    slot.map(|id| get_parameter(bindings, id))
        .transpose()
        .map(Option::unwrap_or_default)
}

fn facet(value: package::Facet) -> details::Facet {
    match value {
        package::Facet::Person => details::Facet::Person,
        package::Facet::Company => details::Facet::Company,
        package::Facet::City => details::Facet::City,
    }
}

fn import_rule(rule: &package::Rule, bindings: &ImportBindings) -> Result<rules::Rule> {
    Ok(match rule {
        package::Rule::Match {
            facet: kind,
            parameter,
        } => rules::Rule::Match {
            facet: facet(*kind),
            term: get_parameter(bindings, *parameter)?,
        },
        package::Rule::Group {
            logic,
            rules: children,
        } => rules::Rule::Group {
            op: match logic {
                package::Logic::All => rules::Logic::All,
                package::Logic::Any => rules::Logic::Any,
            },
            rules: children
                .iter()
                .map(|child| import_rule(child, bindings))
                .collect::<Result<_>>()?,
        },
    })
}

fn search_fields(
    search: &package::Search,
    bindings: &ImportBindings,
) -> Result<(String, FieldScope)> {
    let query = optional_parameter(bindings, search.lookup)?;
    let mut criteria = details::Criteria {
        rule: search
            .rule
            .as_ref()
            .map(|rule| import_rule(rule, bindings))
            .transpose()?,
        ..Default::default()
    };
    for detail in &search.details {
        let field = match facet(detail.facet) {
            details::Facet::Person => &mut criteria.person,
            details::Facet::Company => &mut criteria.company,
            details::Facet::City => &mut criteria.city,
        };
        *field = get_parameter(bindings, detail.parameter)?;
        ensure!(
            !field.trim().is_empty(),
            "{}",
            lang(
                "Enter a nonempty value for each selected search detail.",
                "Gib für jedes gewählte Suchdetail einen nichtleeren Wert ein.",
            )
        );
    }
    Ok((
        query,
        FieldScope {
            target: search.target.map(facet),
            schema: optional_parameter(bindings, search.schema)?,
            table: optional_parameter(bindings, search.table)?,
            column: optional_parameter(bindings, search.column)?,
            ranges: None,
            email_domain: false,
            criteria,
        },
    ))
}

fn live_tab<'a>(tabs: &'a [TabState], id: Option<&u64>) -> Result<&'a TabState> {
    tabs.iter()
        .find(|tab| {
            Some(&tab.id.0) == id
                && tab.protected_origin.is_none()
                && tab.table.col_count() > 0
                && !tab.holds_rows()
        })
        .context(lang(
            "Select an available open search source.",
            "Wähle eine verfügbare, geöffnete Suchquelle.",
        ))
}

fn native_table_key(tab: &TabState, canonical: &Path) -> mapping::TableKey {
    let db = tab.table.db_meta.as_ref();
    let schema = db.and_then(|m| m.schema.as_deref()).unwrap_or_else(|| {
        if sqlite::candidate(canonical)
            || (db.is_some() && NativeKind::candidate(canonical).is_none())
        {
            "main"
        } else {
            ""
        }
    });
    let table = db
        .map(|m| m.table_name.as_str())
        .or(tab.sheet_name.as_deref())
        .unwrap_or_default();
    mapping::TableKey::native(canonical, schema, table)
}

fn columns(
    model: &package::Mapping,
    availability: &[(String, String)],
    bindings: &ImportBindings,
    loaded: bool,
) -> Result<(mapping::Rules, mapping::Spaces)> {
    let mismatch = lang(
        "Choose distinct, available columns with compatible types for every search field.",
        "Ordne jedem Suchfeld eine eindeutige, verfügbare Spalte mit passendem Typ zu.",
    );
    let (mut rules, mut spaces, mut used) = (
        mapping::Rules::new(),
        mapping::Spaces::new(),
        BTreeSet::new(),
    );
    for model_column in &model.columns {
        let col = &model_column.column;
        let new_name = match model.native_table {
            Some(table) => bindings
                .native_columns
                .get(&(model.source, table, col.name.clone())),
            None => bindings.columns.get(&(model.source, col.name.clone())),
        }
        .context(mismatch)?;
        ensure!(used.insert(new_name), "{mismatch}");
        let mut exact = availability
            .iter()
            .filter(|(candidate, _)| candidate == new_name);
        let (_, ty) = exact.next().context(mismatch)?;
        ensure!(
            exact.next().is_none() && col.data_type.as_ref().is_none_or(|t| t == ty),
            "{mismatch}"
        );
        let engine_type = if loaded { "VARCHAR" } else { ty.as_str() };
        if let Some(field) = model_column.field {
            let rule = match field {
                package::LeadField::Ignore => mapping::Rule::Ignore,
                package::LeadField::Id => mapping::Rule::Id,
                package::LeadField::Email => mapping::Rule::Email,
                package::LeadField::Company => mapping::Rule::Company,
                package::LeadField::Person => mapping::Rule::Person,
                package::LeadField::City => mapping::Rule::City,
            };
            ensure!(rule.supported(engine_type), "{mismatch}");
            rules.insert(new_name.clone(), rule);
        }
        if let Some(space) = model_column.id_namespace {
            ensure!(
                mapping::role(Some(&rules), new_name, engine_type) == Some(Role::Id),
                "{mismatch}"
            );
            spaces.insert(new_name.clone(), format!("import-model-{space}"));
        }
    }
    Ok((rules, spaces))
}

fn hash_part(hasher: &mut blake3::Hasher, item: &[u8]) {
    hasher.update(&item.len().to_le_bytes());
    hasher.update(item);
}

#[derive(Default)]
struct Budget {
    cells: usize,
    bytes: usize,
}

impl Budget {
    fn check(&self) -> Result<()> {
        ensure!(
            self.cells <= 1_000_000 && self.bytes <= 32 * 1024 * 1024,
            "{}",
            lang(
                "Loaded search sources exceed the import preview limit.",
                "Geöffnete Suchquellen überschreiten die Grenze der Importvorschau."
            )
        );
        Ok(())
    }
}

fn hash_loaded(hasher: &mut blake3::Hasher, tab: &TabState, budget: &mut Budget) -> Result<()> {
    let table = &tab.table;
    let dims = (
        table.row_count(),
        table.col_count(),
        table.total_rows,
        table.row_offset,
    );
    hash_part(hasher, &serde_json::to_vec(&dims)?);
    budget.cells = budget.cells.saturating_add(dims.0.saturating_mul(dims.1));
    budget.check()?;
    for col in &table.columns {
        budget.bytes = budget
            .bytes
            .saturating_add(col.name.len())
            .saturating_add(col.data_type.len());
        budget.check()?;
        hash_part(hasher, col.name.as_bytes());
        hash_part(hasher, col.data_type.as_bytes());
    }
    for row in 0..dims.0 {
        // A DB-backed row's tag can distinguish otherwise equal records.
        if let Some(tag) = table
            .db_meta
            .as_ref()
            .and_then(|meta| meta.row_tags.get(row))
            .copied()
            .flatten()
        {
            hasher.update(&[1]);
            hasher.update(&tag.to_le_bytes());
        } else {
            hasher.update(&[0]);
        }
        for col in 0..dims.1 {
            let (variant, bytes): (u8, &[u8]);
            let numeric: [u8; 8];
            match table.get(row, col) {
                None => (variant, bytes) = (0, &[]),
                Some(CellValue::Null) => (variant, bytes) = (1, &[]),
                Some(CellValue::Bool(v)) => (variant, bytes) = (if *v { 2 } else { 3 }, &[]),
                Some(CellValue::Int(v)) => {
                    numeric = v.to_le_bytes();
                    (variant, bytes) = (4, &numeric);
                }
                Some(CellValue::Float(v)) => {
                    numeric = v.to_bits().to_le_bytes();
                    (variant, bytes) = (5, &numeric);
                }
                Some(CellValue::String(v)) => (variant, bytes) = (6, v.as_bytes()),
                Some(CellValue::Date(v)) => (variant, bytes) = (7, v.as_bytes()),
                Some(CellValue::DateTime(v)) => (variant, bytes) = (8, v.as_bytes()),
                Some(CellValue::Time(v)) => {
                    numeric = v.to_le_bytes();
                    (variant, bytes) = (9, &numeric);
                }
                Some(CellValue::Duration(v)) => {
                    numeric = v.to_le_bytes();
                    (variant, bytes) = (10, &numeric);
                }
                Some(CellValue::Binary(v)) => (variant, bytes) = (11, v),
                Some(CellValue::Nested(v)) => (variant, bytes) = (12, v.as_bytes()),
            }
            budget.bytes = budget.bytes.saturating_add(bytes.len());
            budget.check()?;
            hasher.update(&[variant]);
            hash_part(hasher, bytes);
        }
    }
    Ok(())
}

// Copy effective cells only (not edit history, caches, bookmarks or raw files).
fn freeze(table: &DataTable) -> Arc<DataTable> {
    let mut owned = DataTable::empty();
    owned.columns.clone_from(&table.columns);
    owned.db_meta = preview_row_tags(table);
    owned.rows = (0..table.row_count())
        .map(|row| {
            (0..table.col_count())
                .map(|col| table.get(row, col).cloned().unwrap_or(CellValue::Null))
                .collect()
        })
        .collect();
    Arc::new(owned)
}

pub(super) fn native_stamp(path: &Path) -> Result<String> {
    if let Some(kind) = NativeKind::candidate(path) {
        return Ok(format!("{:?}", kind.capture(path)?));
    }
    Ok(format!("{:?}", origin::SourceVersion::read(path)?))
}

impl OctaApp {
    pub(crate) fn plan_model_search(
        &self,
        doc: &package::Document,
        bindings: &ImportBindings,
        formula_preview: &BTreeMap<u64, DataTable>,
        schedule_scan: bool,
    ) -> Result<ImportPlan> {
        let Some(search) = &doc.search else {
            return Ok(ImportPlan {
                digest: [0; 32],
                summaries: Vec::new(),
                formula_preview: BTreeMap::new(),
                scan: None,
                apply: Box::new(|_| {}),
            });
        };
        let (query, fields) = search_fields(search, bindings)?;
        let parsed = Query::for_scope(&query, &fields)?;
        let alias = parsed.alias_decision(self.multi_search.lead.alias_editor.book());
        let parsed = parsed.with_company_aliases(match &alias {
            aliases::Decision::Unique(expansion) => Some(expansion),
            _ => None,
        });
        let mut digest = blake3::Hasher::new();
        hash_part(&mut digest, format!("{alias:?}").as_bytes());
        hash_part(
            &mut digest,
            &serde_json::to_vec(&(search, &query, &fields))?,
        );
        let mut budget = Budget::default();
        let (sources, alternatives, native_aliases) = lead_sources(self);
        let mut selected = BTreeMap::new();
        let mut by_slot = BTreeMap::new();
        let mut source_slots = BTreeMap::new();
        let mut physical_paths = BTreeSet::new();
        let mut file_seals = Vec::new();
        let mut delimited = BTreeMap::new();
        let current = self.multi_search.lead.effective_mappings();
        let mut summaries = Vec::new();
        for &slot in &search.sources {
            let tab = live_tab(&self.tabs, bindings.sources.get(&slot))?;
            let kind = slot
                .checked_sub(1)
                .and_then(|i| doc.sources.get(usize::from(i)));
            let key = match kind {
                Some(package::SourceKind::Table) => {
                    // A clean paged CSV/TSV already uses the full file in a
                    // normal lead search. Preview it the same way, but only
                    // if no calculated output would change the projection.
                    let file = (!doc.formulas.iter().any(|f| f.destination == slot)
                        && !formula_preview.contains_key(&tab.id.0))
                        .then(|| loaded::Target::from_tab(tab, current).scoped(&fields))
                        .flatten();
                    if let Some((asked, canonical)) = file.as_ref().and_then(loaded::Target::preview_file) {
                        hash_part(&mut digest, canonical.as_os_str().as_encoded_bytes());
                        hash_part(&mut digest, native_stamp(canonical)?.as_bytes());
                        if schedule_scan {
                            file_seals.push(import_preview::FileSeal::capture(asked.to_owned(), canonical.to_owned())?);
                        }
                        delimited.insert(tab.id.0, (asked.to_owned(), canonical.to_owned()));
                    } else {
                        hash_loaded(&mut digest, tab, &mut budget)?;
                    }
                    SourceKey::Loaded(tab.id.0)
                }
                Some(package::SourceKind::NativeFile) => {
                    let path = tab_native_path(tab).context(lang(
                        "Choose an open tab of the native file.",
                        "Wähle einen geöffneten Tab der nativen Datei.",
                    ))?;
                    let canonical = path.canonicalize()?;
                    ensure!(
                        physical_paths.insert(canonical.clone())
                            && (sources.contains_key(&SourceKey::Native(path.clone()))
                                || alternatives.contains_key(&SourceKey::Native(path.clone()))),
                        "{}",
                        lang(
                            "Choose distinct, available native files.",
                            "Wähle unterschiedliche, verfügbare native Dateien."
                        )
                    );
                    hash_part(&mut digest, canonical.as_os_str().as_encoded_bytes());
                    hash_part(&mut digest, native_stamp(&path)?.as_bytes());
                    if schedule_scan {
                        let asked = tab
                            .table
                            .source_path
                            .as_deref()
                            .map(PathBuf::from)
                            .unwrap_or(path.clone());
                        file_seals.push(import_preview::FileSeal::capture(asked, canonical)?);
                    }
                    SourceKey::Native(path)
                }
                None => bail!(
                    "{}",
                    lang(
                        "Invalid search source role.",
                        "Ungültige Rolle der Suchquelle."
                    )
                ),
            };
            hash_part(&mut digest, &tab.id.0.to_le_bytes());
            hash_part(
                &mut digest,
                &serde_json::to_vec(&(
                    tab.table.source_path.as_deref(),
                    tab.sheet_name.as_deref(),
                    tab.table
                        .db_meta
                        .as_ref()
                        .map(|m| (&m.schema, &m.table_name)),
                ))?,
            );
            ensure!(
                selected.insert(key.clone(), tab.id.0).is_none(),
                "{}",
                lang(
                    "Bind each search role to a distinct source.",
                    "Binde jede Suchrolle an eine andere Quelle."
                )
            );
            summaries.push(format!(
                "{} {slot}: {} ({})",
                lang("Search source", "Suchquelle"),
                tab.title_display(),
                if matches!(&key, SourceKey::Native(_)) || delimited.contains_key(&tab.id.0) {
                    lang("whole file", "gesamte Datei")
                } else {
                    lang("open tab", "geöffneter Tab")
                }
            ));
            let diagnostic_key = match &key {
                SourceKey::Native(path) => SourceKey::Native(path.canonicalize()?),
                SourceKey::Loaded(_) => key.clone(),
            };
            source_slots.insert(diagnostic_key, slot);
            by_slot.insert(slot, (tab, key));
        }
        let mut mappings = mapping::Mappings::default();
        let mut seen_native = BTreeSet::new();
        let mut catalogues = BTreeMap::new();
        for model in &search.mappings {
            let (tab, key) = by_slot.get(&model.source).context(lang(
                "Invalid mapping source.",
                "Ungültige Zuordnungsquelle.",
            ))?;
            match key {
                SourceKey::Loaded(id) => {
                    ensure!(
                        model.native_table.is_none(),
                        "{}",
                        lang("Invalid table mapping.", "Ungültige Tabellenzuordnung.")
                    );
                    let mut fields = tab
                        .table
                        .columns
                        .iter()
                        .map(|col| (col.name.clone(), col.data_type.clone()))
                        .collect::<Vec<_>>();
                    let mut chosen = bindings.clone();
                    for output in doc
                        .formulas
                        .iter()
                        .filter(|f| f.destination == model.source)
                        .flat_map(|f| [&f.value_output, &f.status_output])
                    {
                        let ty = output
                            .data_type
                            .as_ref()
                            .context("missing model output type")?;
                        fields.push((output.name.clone(), ty.clone()));
                        chosen
                            .columns
                            .insert((model.source, output.name.clone()), output.name.clone());
                    }
                    let (rules, spaces) = columns(model, &fields, &chosen, true)?;
                    hash_part(&mut digest, &serde_json::to_vec(&(&rules, &spaces))?);
                    mappings.import_tab(*id, rules, spaces);
                }
                SourceKey::Native(path) => {
                    let mismatch = lang(
                        "Select the exact open table or sheet of the same native file.",
                        "Wähle die genaue geöffnete Tabelle oder das Blatt derselben nativen Datei.",
                    );
                    let slot = model.native_table.context(mismatch)?;
                    let native = live_tab(
                        &self.tabs,
                        bindings.native_tables.get(&(model.source, slot)),
                    )?;
                    let canonical = path.canonicalize()?;
                    ensure!(
                        tab_native_path(native)
                            .and_then(|p| p.canonicalize().ok())
                            .as_ref()
                            == Some(&canonical),
                        "{mismatch}"
                    );
                    let key = native_table_key(native, &canonical);
                    ensure!(seen_native.insert(key.clone()), "{mismatch}");
                    if !catalogues.contains_key(path) {
                        catalogues.insert(
                            path.clone(),
                            mapping::catalogue(path).map_err(|_| anyhow::anyhow!("{mismatch}"))?,
                        );
                    }
                    let entries = catalogues.get(path).context(mismatch)?;
                    let (_, fields) = entries
                        .iter()
                        .find(|(candidate, _)| candidate == &key)
                        .context(mismatch)?;
                    let (rules, spaces) = columns(model, fields, bindings, false)?;
                    hash_part(
                        &mut digest,
                        &serde_json::to_vec(&(native.id.0, &key, fields, &rules, &spaces))?,
                    );
                    mappings.import_native(key, rules, spaces);
                }
            }
        }
        for (tab, key) in by_slot.values() {
            if matches!(key, SourceKey::Loaded(_)) {
                let target = loaded::Target::from_tab(tab, &mappings).scoped(&fields);
                hash_part(&mut digest, format!("{target:?}").as_bytes());
            }
        }
        let order = match search.order {
            package::Order::Rank => presets::Order::Rank,
            package::Order::Source => presets::Order::Source,
            package::Order::Company => presets::Order::Company,
        };
        let filter = match search.results {
            package::Results::All => ResultFilter::All,
            package::Results::Exact => ResultFilter::Exact,
            package::Results::Similar => ResultFilter::Similar,
            package::Results::Review => ResultFilter::Review,
        }
        .for_rules(parsed.rules_only);
        let de = dbmaster::i18n::current_language() == "de";
        let result_title = match filter {
            ResultFilter::All => lang("All", "Alle"),
            ResultFilter::Exact => lang("Exact", "Exakt"),
            ResultFilter::Similar => lang("Similar", "Ähnlich"),
            ResultFilter::Review => lang("Review", "Prüfen"),
        };
        summaries.push(format!(
            "{}: {}",
            lang("Search target", "Suchziel"),
            target_title(fields.target),
        ));
        summaries.push(format!(
            "{}: {}; {}: {}; {}: {}",
            lang("Order", "Sortierung"),
            order.title(de),
            lang("Results", "Ergebnisse"),
            result_title,
            lang("Mapped fields", "Zugeordnete Felder"),
            search
                .mappings
                .iter()
                .map(|model| model.columns.len())
                .sum::<usize>()
        ));
        summaries.push(format!(
            "{}: {}; {}: {}; {}: {}",
            lang("Direct detail fields", "Direkte Detailfelder"),
            search.details.len(),
            lang("Search rule", "Suchregel"),
            if search.rule.is_some() {
                lang("yes", "ja")
            } else {
                lang("no", "nein")
            },
            lang("Named filters", "Benannte Filter"),
            [search.schema, search.table, search.column]
                .iter()
                .flatten()
                .count()
        ));
        // Compare the same search and result filter on the same inspected rows.
        // Before: live table and its active mapping. After: staged additions and
        // imported mapping. Old snapshots may belong to a totally different query.
        let mut before_targets = Vec::new();
        let mut after_targets = Vec::new();
        let mut cells = 0usize;
        let mut deferred = Vec::new();
        let mut compared = 0usize;
        const SYNC_CELLS: usize = 40_000;
        const FROZEN_CELLS: usize = 250_000;
        let projected_cells = by_slot
            .values()
            .filter(|(tab, key)| matches!(key, SourceKey::Loaded(_)) && !delimited.contains_key(&tab.id.0))
            .map(|(tab, _)| {
                let table = formula_preview.get(&tab.id.0).unwrap_or(&tab.table);
                table.row_count().saturating_mul(table.col_count())
            })
            .fold(0usize, usize::saturating_add);
        let full = !physical_paths.is_empty() || !delimited.is_empty() || projected_cells > SYNC_CELLS;
        let mut before_files = Vec::new();
        let mut after_files = Vec::new();
        let mut frozen_before = BTreeMap::new();
        let mut frozen_after = BTreeMap::new();
        if full {
            hash_part(&mut digest, &current.decision_context(&physical_paths)?);
        }
        for (&slot, (tab, key)) in &by_slot {
            let staged = formula_preview.get(&tab.id.0);
            let projected = staged.unwrap_or(&tab.table);
            let count = projected.row_count().saturating_mul(projected.col_count());
            if !matches!(key, SourceKey::Loaded(_)) {
                continue;
            }
            if let Some((path, canonical)) = delimited.get(&tab.id.0) {
                let mut prepare_file = |mappings: &mapping::Mappings| -> Result<_> {
                    let target = loaded::Target::from_tab(tab, mappings).scoped(&fields)
                        .context(lang("The search source changed.", "Die Suchquelle hat sich geändert."))?;
                    ensure!(
                        target.preview_file() == Some((path.as_path(), canonical.as_path())),
                        "{}", lang("The search source changed.", "Die Suchquelle hat sich geändert.")
                    );
                    hash_part(&mut digest, format!("{target:?}").as_bytes());
                    Ok(target)
                };
                before_files.push(prepare_file(current)?);
                after_files.push(prepare_file(&mappings)?);
                continue;
            }
            if (staged.is_none() && doc.formulas.iter().any(|f| f.destination == slot))
                || cells.saturating_add(count) > if full { FROZEN_CELLS } else { SYNC_CELLS }
            {
                deferred.push(import_preview::coverage_line(Some(slot), &tab.title_display(), import_preview::Gap::Omitted));
                continue;
            }
            cells += count;
            compared += 1;
            let prior = loaded::Target::from_tab(tab, current).scoped(&fields);
            if full {
                hash_part(&mut digest, format!("{prior:?}").as_bytes());
                if schedule_scan && prior.is_some() {
                    frozen_before.insert(tab.id.0, freeze(&tab.table));
                }
            }
            let next = loaded::Target::from_model_tab(tab, projected, &mappings).scoped(&fields);
            if full && schedule_scan && next.is_some() {
                let table = if staged.is_none() {
                    frozen_before
                        .get(&tab.id.0)
                        .cloned()
                        .unwrap_or_else(|| freeze(projected))
                } else {
                    freeze(projected)
                };
                frozen_after.insert(tab.id.0, table);
            }
            before_targets.extend(prior);
            after_targets.extend(next);
        }
        let scan = if full {
            summaries.push(lang(
                "The background preview compares the same search across all bound sources.",
                "Die Hintergrundvorschau vergleicht dieselbe Suche über alle gebundenen Quellen.",
            ).into());
            schedule_scan.then(|| ModelScan {
                native: NativeInputs {
                    paths: physical_paths.into_iter().collect(),
                    native_aliases,
                },
                files: file_seals,
                before: import_preview::Side {
                    mappings: current.clone(),
                    targets: std::mem::take(&mut before_targets),
                    delimited: before_files,
                    tables: frozen_before,
                },
                after: import_preview::Side {
                    mappings: mappings.clone(),
                    targets: std::mem::take(&mut after_targets),
                    delimited: after_files,
                    tables: frozen_after,
                },
                fields: fields.clone(),
                query: query.clone(),
                aliases: match &alias {
                    aliases::Decision::Unique(expansion) => Some(expansion.clone()),
                    _ => None,
                },
                filter,
                order,
                omitted_sources: deferred.clone(),
                source_slots: source_slots.clone(),
            })
        } else {
            None
        };
        if !full && compared > 0 {
            let empty = BTreeMap::new();
            let (before, before_incomplete) =
                loaded::model_preview(&self.tabs, &empty, before_targets, &parsed, true)?;
            let (after, after_incomplete) = loaded::model_preview(
                &self.tabs,
                formula_preview,
                after_targets,
                &parsed,
                true,
            )?;
            let shown = import_preview::PreviewRows::from_hits(&after, filter, order);
            let prior = import_preview::PreviewRows::from_hits(&before, filter, order);
            let complete = before_incomplete.is_empty() && after_incomplete.is_empty() && deferred.is_empty();
            summaries.extend(shown.describe(complete.then_some(&prior), false, |hit| {
                let title = hit
                    .tab
                    .and_then(|id| self.tabs.iter().find(|tab| tab.id.0 == id))
                    .map_or_else(|| hit.table.clone(), TabState::title_display);
                hit.scan_row.map_or_else(
                    || title.clone(),
                    |row| format!("{title} · {} {}", lang("row", "Zeile"), row + 1),
                )
            }));
            hash_part(&mut digest, &serde_json::to_vec(&before_incomplete)?);
            hash_part(&mut digest, &serde_json::to_vec(&after_incomplete)?);
            hash_part(&mut digest, format!("{:?}", shown.ordered_evidence()).as_bytes());
            hash_part(&mut digest, format!("{:?}", shown.contextual_evidence()).as_bytes());
            if complete {
                hash_part(&mut digest, format!("{:?}", prior.ordered_evidence()).as_bytes());
                hash_part(&mut digest, format!("{:?}", prior.contextual_evidence()).as_bytes());
            } else {
                summaries.push(
                    lang(
                        "No comparison: the preview did not cover all applicable rows.",
                        "Kein Vergleich: Die Vorschau erfasst nicht alle betroffenen Zeilen.",
                    )
                    .into(),
                );
                let annotate = |(id, title): (u64, String)| {
                    import_preview::coverage_line(source_slots.get(&SourceKey::Loaded(id)).copied(),
                        &title, import_preview::Gap::Rows)
                };
                summaries.extend(import_preview::coverage_lines(before_incomplete.into_iter().map(annotate),
                    after_incomplete.into_iter().map(annotate), vec![]));
            }
        }
        if !deferred.is_empty() {
            summaries.push(format!(
                "{}: {}",
                lang(
                    "Sources outside this preview (loaded size limit or pending formulas)",
                    "Quellen außerhalb der Vorschau (Größenlimit oder ausstehende Formeln)"
                ),
                deferred.len(),
            ));
            if !full {
                summaries.extend(import_preview::coverage_lines(vec![], vec![], deferred));
            }
        }
        summaries.push(
            lang(
                "No search is run on import.",
                "Beim Import wird keine Suche ausgeführt.",
            )
            .into(),
        );
        let scope = Scope {
            bindings: selected,
            mappings,
        };
        Ok(ImportPlan {
            digest: *digest.finalize().as_bytes(),
            summaries,
            formula_preview: BTreeMap::new(),
            scan,
            apply: Box::new(move |app| {
                let state = &mut app.multi_search;
                let lead = &mut state.lead;
                lead.cancel();
                lead.snapshot = Snapshot::default();
                lead.submitted.clear();
                lead.submitted_alias = None;
                lead.aliases_stale = false;
                lead.submitted_scope = FieldScope::default();
                lead.submitted_sources.clear();
                lead.submitted_mappings = mapping::Mappings::default();
                lead.failure = None;
                lead.origin_error = None;
                lead.group = None;
                lead.batch_mode = false;
                lead.field_editor_open = false;
                lead.preset_scope = None;
                lead.import_scope = Some(scope);
                lead.scope = fields;
                lead.order = order;
                lead.filter = filter;
                lead.enabled = true;
                state.query = query;
                state.visible = true;
                state.focus_query = false;
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dbmaster::data::ColumnInfo;

    fn scratch_tab(name: &str, data: &str) -> TabState {
        let mut tab = TabState::new(Default::default());
        tab.table.columns.push(ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        });
        tab.table.rows = vec![vec![CellValue::String(data.into())]];
        tab
    }

    fn input(id: u64) -> (package::Document, ImportBindings) {
        let mut doc = package::Document::default();
        doc.sources.push(package::SourceKind::Table);
        doc.parameters = vec![
            package::ParameterKind::IdentityOrName,
            package::ParameterKind::Text,
            package::ParameterKind::Text,
            package::ParameterKind::ColumnName,
        ];
        doc.search = Some(package::Search {
            sources: vec![1],
            lookup: Some(1),
            target: None,
            details: vec![package::Detail {
                facet: package::Facet::City,
                parameter: 2,
            }],
            rule: Some(package::Rule::Match {
                facet: package::Facet::Person,
                parameter: 3,
            }),
            schema: None,
            table: None,
            column: Some(4),
            results: package::Results::Exact,
            order: package::Order::Source,
            mappings: vec![package::Mapping {
                source: 1,
                native_table: None,
                columns: vec![package::LeadColumn {
                    column: package::Column::typed("old", "Utf8").unwrap(),
                    field: Some(package::LeadField::Id),
                    id_namespace: Some(1),
                }],
            }],
            id_namespace_count: 1,
        });
        let bindings = ImportBindings {
            sources: BTreeMap::from([(1, id)]),
            columns: BTreeMap::from([((1, "old".into()), "reference".into())]),
            parameters: BTreeMap::from([
                (1, "  private-query  ".into()),
                (2, "Wien".into()),
                (3, "  private-person  ".into()),
                (4, "reference".into()),
            ]),
            ..Default::default()
        };
        (doc, bindings)
    }

    #[test]
    fn loaded_search_import_is_exact_session_only_and_does_not_run() {
        let mut app = OctaApp::new(
            vec![],
            Default::default(),
            dbmaster::ui::settings::IconVariant::Rose,
        );
        let selected = scratch_tab("reference", "007");
        let id = selected.id.0;
        app.tabs.push(selected);
        app.tabs.push(scratch_tab("reference", "999"));
        let prior = app.multi_search.lead.field_editor.mappings.clone();
        let (doc, bindings) = input(id);
        let plan = app
            .plan_model_search(&doc, &bindings, &BTreeMap::new(), false)
            .unwrap();
        assert!(plan.summaries.iter().all(|line| !line.contains("private-")));
        assert!(app.multi_search.lead.import_scope.is_none());
        app.tabs
            .iter_mut()
            .find(|tab| tab.id.0 == id)
            .unwrap()
            .table
            .rows[0][0] = CellValue::String("008".into());
        let next = app
            .plan_model_search(&doc, &bindings, &BTreeMap::new(), false)
            .unwrap();
        assert_ne!(plan.digest, next.digest);
        (next.apply)(&mut app);
        app.tabs.push(scratch_tab("reference", "011"));
        let (sources, alternatives, _) = lead_sources(&app);
        let lead = &app.multi_search.lead;
        assert_eq!(app.multi_search.query, "  private-query  ");
        assert_eq!(lead.scope.column, "reference");
        assert_eq!(lead.scope.criteria.city, "Wien");
        assert_eq!(
            lead.scope.criteria.rule,
            Some(rules::Rule::Match {
                facet: details::Facet::Person,
                term: "  private-person  ".into(),
            })
        );
        assert_eq!(lead.filter, ResultFilter::Exact);
        assert!(lead.order == presets::Order::Source);
        assert_eq!(lead.field_editor.mappings, prior);
        assert!(lead.rx.is_none() && lead.control.is_none() && !lead.snapshot.finished);
        let scope = lead.import_scope.as_ref().unwrap();
        let resolved = scope.resolve(&app.tabs, &sources, &alternatives);
        assert!(resolved.ready());
        assert_eq!(resolved.selected, BTreeSet::from([SourceKey::Loaded(id)]));
        let tab = app.tabs.iter().find(|tab| tab.id.0 == id).unwrap();
        assert_eq!(
            lead.effective_mappings().tab_rules(tab).unwrap()["reference"],
            mapping::Rule::Id
        );
        assert!(
            lead.effective_mappings()
                .tab_spaces(tab)
                .unwrap()
                .contains_key("reference")
        );
        let mut builder = package::Builder::default();
        let exported = app.portable_lead_model(&mut builder).unwrap();
        assert_eq!(exported.sources.len(), 1);
        assert_eq!(exported.mappings[0].columns[0].column.name, "reference");
        app.tabs.retain(|tab| tab.id.0 != id);
        let (sources, alternatives, _) = lead_sources(&app);
        let scope = app.multi_search.lead.import_scope.as_ref().unwrap();
        assert!(!scope.resolve(&app.tabs, &sources, &alternatives).ready());
    }

    #[test]
    fn loaded_search_import_never_guesses_a_parameter_or_column() {
        let mut app = OctaApp::new(
            vec![],
            Default::default(),
            dbmaster::ui::settings::IconVariant::Rose,
        );
        let selected = scratch_tab("reference", "007");
        let id = selected.id.0;
        app.tabs.push(selected);
        let (doc, mut bindings) = input(id);
        assert!(
            app.plan_model_search(&doc, &bindings, &BTreeMap::new(), false)
                .is_ok()
        );
        bindings.parameters.remove(&2);
        assert!(
            app.plan_model_search(&doc, &bindings, &BTreeMap::new(), false)
                .is_err()
        );
        bindings.parameters.insert(2, "".into());
        assert!(
            app.plan_model_search(&doc, &bindings, &BTreeMap::new(), false)
                .is_err(),
            "empty configured facet may not broaden search"
        );
        bindings.parameters.insert(2, "Wien".into());
        bindings.columns.clear();
        assert!(
            app.plan_model_search(&doc, &bindings, &BTreeMap::new(), false)
                .is_err()
        );
        assert!(app.multi_search.lead.import_scope.is_none());
    }
}
