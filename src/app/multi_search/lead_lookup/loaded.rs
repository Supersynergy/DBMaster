//! An editable table cannot be shared with a worker while the grid mutates it.
//! Instead, project one bounded batch from the live view per frame and feed the
//! very same DuckDB matching SQL used for native tables. The queue retains at
//! most two batches; the search neither reopens nor copies the whole table.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError},
    },
    time::{Duration, Instant},
};

use anyhow::Context;
use duckdb::{Connection, params_from_iter, types::Value};
use dbmaster::data::{CellValue, DataTable};

use super::coverage::{self, Stage, State};
#[cfg(unix)]
use super::delimited_origin;
#[cfg(unix)]
use super::parquet_origin;
#[cfg(unix)]
use super::xlsx_origin;
use super::{
    Control, Event, FieldScope, Hit, MAX_HITS, Phase, Query, Role, RowContext, Scan, Snapshot,
    SourceKey, batch, column_sql_with_company_aliases, delimited, details, keep_best, mapping,
    jsonl, jsonl_origin, origin, parquet_source, sqlite, sqlite_origin, xlsx,
};
use crate::app::state::TabState;

const CHUNK_ROWS: usize = 2_048;
pub(super) const MAX_CELL_BYTES: usize = 2_048;
const MAX_CHECK_BYTES: usize = 1 << 20;

// DuckDB trim() removes Unicode space separators, not tabs or newlines.
// Trim before the byte cap so even heavily padded e-mails retain the same
// exact semantics as the native SQL lookup.
pub(super) fn email_space(ch: char) -> bool {
    matches!(ch, ' ' | ' ' | ' ' | ' '..=' ' | ' ' | ' ' | '　')
}

#[derive(Clone, Debug)]
pub(super) struct Target {
    id: u64,
    path: PathBuf,
    table: String,
    title: String,
    schema: Option<String>,
    columns: Vec<(usize, String, Role)>,
    detail_columns: details::Columns<(usize, String)>,
    company: Option<(usize, String)>,
    person: Option<(usize, String)>,
    city: Option<(usize, String)>,
    emails: Vec<usize>,
    spaces: BTreeMap<usize, String>,
    stamp: Stamp,
    partial: bool,
    file: Option<Arc<delimited::Binding>>,
    file_headers: Vec<String>,
    file_delimiter: u8,
    contact_version: Option<origin::SourceVersion>,
}

/// Only field bindings survive batch validation. Values are read on demand
/// for the displayed witnesses and only after checking their original row.
pub(super) struct NameContext {
    company: Option<(usize, String)>,
    city: Option<(usize, String)>,
}

impl NameContext {
    pub(super) fn verified(&self, hit: &Hit, tabs: &[TabState]) -> Option<RowContext> {
        let origin::Anchor::Loaded(anchor) = hit.origin.as_ref()? else {
            return None;
        };
        let row = hit.scan_row?;
        let id = hit.tab?;
        let tab = tabs
            .iter()
            .find(|tab| tab.id.0 == id && tab.protected_origin.is_none())?;
        let table = &tab.table;
        let relation = table
            .db_meta
            .as_ref()
            .map(|m| m.table_name.as_str())
            .or(tab.sheet_name.as_deref());
        if std::path::Path::new(table.source_path.as_deref().unwrap_or_default()) != hit.path.as_path()
            || relation.is_some_and(|relation| relation != hit.table)
        {
            return None;
        }
        let unique = |name: &str| table.columns.iter().filter(|c| c.name == name).count() == 1;
        let col = table.columns.iter().position(|c| c.name == hit.column)?;
        if !unique(&hit.column)
            || !origin::cell_matches(table, row, col, &hit.value, false)
            || !anchor.matches(table, row)
        {
            return None;
        }
        let read = |col: &Option<(usize, String)>| {
            let (col, name) = col.as_ref()?;
            if column_context_name(table, *col, name) && unique(name) {
                context_value(table, row, *col, name)
            } else {
                None
            }
        };
        let company = read(&self.company);
        let city = read(&self.city);
        (company.is_some() || city.is_some()).then_some(RowContext {
            company,
            city,
            ..RowContext::default()
        })
    }
}

fn column_context_name(table: &DataTable, col: usize, name: &str) -> bool {
    table
        .columns
        .get(col)
        .is_some_and(|current| current.name == name)
}

fn context_value(
    table: &DataTable,
    row: usize,
    col: usize,
    name: &str,
) -> Option<(String, String)> {
    let CellValue::String(value) = table.get(row, col)? else {
        return None;
    };
    let value = value.trim().chars().take(128).collect::<String>();
    (!value.is_empty()).then(|| (name.to_owned(), value))
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Stamp {
    rows: usize,
    offset: usize,
    buffer: usize,
    edits: usize,
    undo: usize,
    redo: usize,
    total: Option<usize>,
}

fn stamp(tab: &TabState) -> Stamp {
    let table = &tab.table;
    Stamp {
        rows: table.row_count(),
        offset: table.row_offset,
        buffer: table.rows.as_ptr() as usize,
        edits: table.edits.len(),
        undo: table.undo_stack.len(),
        redo: table.redo_stack.len(),
        total: table.total_rows,
    }
}

// Protected/cache-backed/edited views are not interchangeable with their file.
fn delimited_tab(tab: &TabState) -> Option<(&std::path::Path, &std::path::Path, u8)> {
    if tab.is_modified()
        || tab.holds_rows()
        || tab.api_origin.is_some()
        || tab.cloud_origin.is_some()
        || tab.compressed_origin.is_some()
        || tab.protected_origin.is_some()
        || tab.db_origin.is_some()
    {
        return None;
    }
    let path = std::path::Path::new(tab.table.source_path.as_deref()?);
    let super::NativeKind::Delimited { tsv, codec: None } = super::NativeKind::delimited(path)? else {
        return None;
    };
    let (opened_as, pinned, _) = tab.lead_file_binding.as_ref()?;
    let stamp = tab.file_stamp?;
    // Search the file that supplied the tab, not a later target of its path.
    if path != opened_as
        || path.canonicalize().ok().as_ref() != Some(pinned)
        || crate::app::file_io::file_stamp(pinned)? != stamp
    {
        return None;
    }
    let delimiter = match tab.table.format_name.as_deref() {
        Some("CSV") if !tsv => tab.csv_delimiter,
        Some("TSV") if tsv => b'\t',
        None if tab.large.is_some() && !tsv => {
            dbmaster::formats::csv_reader::detect_delimiter(pinned)?
        }
        None if tab.large.is_some() && tsv => b'\t',
        _ => return None,
    };
    Some((path, pinned, delimiter))
}

fn contact_eligible(tab: &TabState) -> bool {
    !tab.is_modified()
        && !tab.holds_rows()
        && tab.protected_origin.is_none()
        && tab.db_origin.is_none()
        && tab.api_origin.is_none()
        && tab.cloud_origin.is_none()
        && tab.compressed_origin.is_none()
}

impl Target {
    pub(super) fn from_tab(tab: &TabState, mappings: &mapping::Mappings) -> Self {
        Self::from_model_tab(tab, &tab.table, mappings)
    }

    pub(super) fn from_model_tab(
        tab: &TabState,
        projection: &DataTable,
        mappings: &mapping::Mappings,
    ) -> Self {
        debug_assert_eq!(projection.row_count(), tab.table.row_count());
        let title = tab.title_display();
        let db = tab.table.db_meta.as_ref();
        let table = db
            .map(|m| m.table_name.clone())
            .or_else(|| tab.sheet_name.clone())
            .or_else(|| {
                tab.table.source_path.as_deref().and_then(|p| {
                    std::path::Path::new(p)
                        .file_name()?
                        .to_str()
                        .map(str::to_owned)
                })
            })
            .unwrap_or_else(|| title.clone());
        let schema = db.and_then(|m| m.schema.clone());
        let rules = mappings.tab_rules(tab);
        let saved_spaces = mappings.tab_spaces(tab);
        let mut spaces = BTreeMap::new();
        let mut counts = std::collections::BTreeMap::new();
        for c in &projection.columns {
            *counts.entry(c.name.as_str()).or_insert(0_u32) += 1;
        }
        let mut columns = Vec::new();
        let mut detail_columns = details::Columns::default();
        let mut company = None;
        let mut person = None;
        let mut city = None;
        let mut emails = Vec::new();
        for (i, c) in projection.columns.iter().enumerate() {
            let unique = counts[c.name.as_str()] == 1;
            let rules = if unique { rules } else { None };
            let (org, place) = mapping::context_columns(rules, &c.name, "VARCHAR");
            let role = mapping::role(rules, &c.name, "VARCHAR").or(place.map(|_| Role::City));
            if let Some(role) = role {
                columns.push((i, c.name.clone(), role));
                if let Some(facet) = details::Facet::from_role(role) {
                    detail_columns.push(facet, (i, c.name.clone()));
                }
                if unique
                    && role == Role::Id
                    && let Some(space) = mapping::namespace(saved_spaces, &c.name)
                {
                    spaces.insert(i, space);
                }
            }
            if !unique {
                continue;
            }
            if mapping::role(rules, &c.name, "VARCHAR") == Some(Role::Email) {
                emails.push(i);
            }
            if org.is_some() {
                mapping::keep_context(&mut company, org, (i, c.name.clone()));
            }
            if place.is_some() {
                mapping::keep_context(&mut city, place, (i, c.name.clone()));
            }
            let name = mapping::person_context(rules, &c.name, "VARCHAR");
            if name.is_some() {
                mapping::keep_context(&mut person, name, (i, c.name.clone()));
            }
        }
        let partial = tab.table.is_partial()
            || tab.table.row_offset > 0
            || tab.bg_can_load_more
            || tab.large.is_some();
        let file_headers: Vec<_> = tab.table.columns.iter().map(|column| column.name.clone()).collect();
        let mut file_delimiter = 0;
        let file = partial
            .then(|| {
                let (path, pinned, delimiter) = delimited_tab(tab)?;
                file_delimiter = delimiter;
                delimited::Binding::capture(path, delimiter, file_headers.clone())
                    .ok()
                    .filter(|binding| {
                        binding.canonical() == pinned
                            && crate::app::file_io::file_stamp(pinned) == tab.file_stamp
                    })
                    .map(Arc::new)
            })
            .flatten();
        Self {
            id: tab.id.0,
            path: tab
                .table
                .source_path
                .as_deref()
                .map(PathBuf::from)
                .unwrap_or_default(),
            title,
            table,
            schema,
            columns,
            detail_columns,
            company: company.map(|(_, c)| c),
            person: person.map(|(_, c)| c),
            city: city.map(|(_, c)| c),
            emails,
            spaces,
            stamp: stamp(tab),
            partial,
            file,
            file_headers,
            file_delimiter,
            contact_version: if contact_eligible(tab) {
                tab.lead_file_binding
                    .as_ref()
                    .and_then(|(asked, pinned, captured)| {
                        captured
                            .as_ref()
                            .filter(|version| {
                                asked == pinned
                                    && tab.file_stamp.is_some()
                                    && tab.file_stamp == crate::app::file_io::file_stamp(pinned)
                                    && version.check(pinned).is_ok()
                            })
                            .cloned()
                    })
            } else {
                None
            },
        }
    }

    fn matches(&self, tab: &TabState) -> bool {
        self.matches_projection(tab, &tab.table)
    }

    fn matches_projection(&self, tab: &TabState, projection: &DataTable) -> bool {
        tab.protected_origin.is_none()
            && projection.row_count() == self.stamp.rows
            && stamp(tab) == self.stamp
            && std::path::Path::new(tab.table.source_path.as_deref().unwrap_or_default())
                == self.path.as_path()
            && self
                .columns
                .iter()
                .all(|(i, name, _)| projection.columns.get(*i).is_some_and(|c| &c.name == name))
            && self
                .detail_columns
                .iter()
                .all(|(i, name)| projection.columns.get(*i).is_some_and(|c| &c.name == name))
    }

    pub(super) fn batch_name_context(&self) -> Option<NameContext> {
        (self.file.is_none() && (self.company.is_some() || self.city.is_some())).then(|| {
            NameContext {
                company: self.company.clone(),
                city: self.city.clone(),
            }
        })
    }

    fn context(&self, table: &DataTable, row: usize) -> RowContext {
        let read = |col: &Option<(usize, String)>| {
            let (col, name) = col.as_ref()?;
            if !column_context_name(table, *col, name) {
                return None;
            }
            context_value(table, row, *col, name)
        };
        RowContext {
            company: read(&self.company),
            person: read(&self.person),
            city: read(&self.city),
            emails: self
                .emails
                .iter()
                .filter_map(|col| {
                    let CellValue::String(value) = table.get(row, *col)? else {
                        return None;
                    };
                    let value = value.trim_matches(email_space);
                    (!value.is_empty() && value.chars().take(257).count() <= 256)
                        .then(|| value.to_owned())
                })
                .collect(),
            scoped_ids: self
                .spaces
                .iter()
                .filter_map(|(col, space)| {
                    let value = match table.get(row, *col)? {
                        CellValue::String(s)
                            if !s.is_empty() && s.chars().take(257).count() <= 256 =>
                        {
                            s.clone()
                        }
                        CellValue::Int(i) => i.to_string(),
                        _ => return None,
                    };
                    Some((space.clone(), value))
                })
                .collect(),
        }
    }

    pub(super) fn batch_lane(&self, request: &batch::Request, tabs: &[TabState]) -> batch::Lane {
        let mut lane = batch::Lane::new(SourceKey::Loaded(self.id), self.title.clone());
        let query = request.projection();
        lane.checked.extend(
            self.columns
                .iter()
                .filter_map(|(_, _, role)| query.accepts(request.phase(), *role).then_some(*role)),
        );
        lane.tables = usize::from(!lane.checked.is_empty());
        lane.partial = self.file.is_none()
            && (self.partial
                || tabs
                    .iter()
                    .find(|tab| tab.id.0 == self.id)
                    .is_none_or(|tab| {
                        tab.api_origin.is_some() || tab.bg_can_load_more || tab.holds_rows()
                    }));
        lane
    }

    pub(super) fn verifies_batch(&self, id: u64, tabs: &[TabState]) -> bool {
        self.id == id
            && tabs.iter().find(|tab| tab.id.0 == id).is_some_and(|tab| {
                let Some(file) = &self.file else {
                    return self.matches(tab);
                };
                delimited_tab(tab).is_some_and(|(path, pinned, delimiter)| {
                    path == self.path
                        && pinned == file.canonical()
                        && self.file_delimiter == delimiter
                        && tab
                            .table
                            .columns
                            .iter()
                            .map(|c| &c.name)
                            .eq(&self.file_headers)
                        && file.unchanged()
                })
            })
    }

    pub(super) fn contact_bound(&self) -> bool {
        self.contact_version.is_some()
    }

    pub(super) fn contact_current(&self, tabs: &[TabState]) -> bool {
        let Some(version) = &self.contact_version else {
            return false;
        };
        tabs.iter()
            .find(|tab| tab.id.0 == self.id)
            .is_some_and(|tab| {
                let Some((asked, pinned, captured)) = &tab.lead_file_binding else {
                    return false;
                };
                contact_eligible(tab)
                    && asked == &self.path
                    && captured.as_ref() == Some(version)
                    && asked.canonicalize().ok().as_ref() == Some(pinned)
                    && version.check(pinned).is_ok()
                    && self.verifies_batch(self.id, tabs)
            })
    }

    pub(super) fn plan_coverage(&self, ledger: &coverage::Ledger, stage: Stage) {
        ledger.loaded_plan(stage, self.id, &self.title);
    }

    pub(super) fn has_file(&self) -> bool {
        self.file.is_some()
    }

    pub(super) fn preview_file(&self) -> Option<(&Path, &Path)> {
        self.file.as_ref().map(|file| (self.path.as_path(), file.canonical()))
    }

    #[cfg(unix)]
    fn decision_scope(&self) -> Option<super::decisions::DelimitedScope> {
        let binding = self.file.clone()?;
        let roles: Vec<_> = self
            .columns
            .iter()
            .map(|(index, name, role)| (index, name, *role as u8))
            .collect();
        let facets = [
            self.detail_columns.get(details::Facet::Person),
            self.detail_columns.get(details::Facet::Company),
            self.detail_columns.get(details::Facet::City),
        ];
        // No tab id, page address or edit history in the persistent key.
        // Include the effective projection, even for imported tab mappings.
        let config = serde_json::to_vec(&(
            &self.table,
            &self.schema,
            roles,
            facets,
            &self.spaces,
            &self.company,
            &self.person,
            &self.city,
            &self.emails,
        ))
        .ok()?;
        Some(super::decisions::DelimitedScope {
            binding,
            tab: self.id,
            table: self.table.clone(),
            config: config.into(),
        })
    }

    pub(super) fn id(&self) -> u64 {
        self.id
    }

    pub(super) fn scoped(mut self, fields: &FieldScope) -> Option<Self> {
        let source = SourceKey::Loaded(self.id);
        if !fields.allows_relation(&source, self.schema.as_deref(), &self.table)
            || !fields.loaded_ranges_unique(self.id, self.file_headers.iter().map(String::as_str))
        {
            return None;
        }
        self.columns.retain(|(_, name, _)| {
            fields.allows_column(&source, self.schema.as_deref(), &self.table, name)
        });
        Some(self)
    }
}

#[derive(Debug)]
pub(super) enum Feed {
    Batch {
        id: u64,
        path: PathBuf,
        table: String,
        column: String,
        role: Role,
        namespace: Option<String>,
        values: Vec<Value>,
        checks: Vec<Vec<Value>>,
        earlier: Vec<Vec<usize>>,
        anchors: Vec<Option<origin::LoadedAnchor>>,
        rows: Vec<usize>,
        omitted: usize,
        limited: bool,
    },
    Coverage {
        id: u64,
        title: String,
        rows: usize,
        total: Option<usize>,
        partial: bool,
        covered: bool,
        phase_covered: bool,
        changed: bool,
        missing_details: Vec<details::Facet>,
    },
    TableEnd {
        id: u64,
    },
    End,
}

#[derive(Default)]
struct BatchEmailAnchors {
    ascii_values: HashSet<String>,
    ascii_domains: HashSet<String>,
    unicode_local_domains: HashSet<String>,
    unicode_domain: bool,
}

impl BatchEmailAnchors {
    fn new<'a>(terms: impl IntoIterator<Item = &'a str>) -> Self {
        let mut keys = Self::default();
        for term in terms {
            let term = term.trim_matches(email_space);
            let Some((_, domain)) = term.rsplit_once('@') else {
                continue;
            };
            if domain.is_ascii() {
                let key = domain.to_ascii_lowercase();
                if term.is_ascii() {
                    keys.ascii_values.insert(term.to_ascii_lowercase());
                } else {
                    keys.unicode_local_domains.insert(key.clone());
                }
                keys.ascii_domains.insert(key);
            } else {
                keys.unicode_domain = true;
            }
        }
        keys
    }

    fn is_empty(&self) -> bool {
        self.ascii_domains.is_empty() && !self.unicode_domain
    }

    fn contains_ascii(set: &HashSet<String>, value: &str) -> bool {
        if set.is_empty() {
            return false;
        }
        if value.bytes().any(|b| b.is_ascii_uppercase()) {
            set.contains(&value.to_ascii_lowercase())
        } else {
            set.contains(value)
        }
    }

    fn may_match(&self, value: &str) -> bool {
        self.may_match_address(value)
            || (super::email_list::looks_like_list(value)
                && value.split([',', ';']).any(|part| {
                    self.may_match_address(part.trim_matches(email_space))
                }))
    }

    fn may_match_address(&self, value: &str) -> bool {
        let ascii = value.is_ascii();
        if ascii {
            if Self::contains_ascii(&self.ascii_values, value) {
                return true;
            }
            if self.unicode_local_domains.is_empty() && !self.unicode_domain {
                return false;
            }
        }
        let Some((_, domain)) = value.rsplit_once('@') else {
            return false;
        };
        // DuckDB is the authority for Unicode case mappings. An ASCII
        // domain can only rule out another ASCII domain; a Unicode one
        // might become ASCII (e.g. the Kelvin sign). This gate controls
        // fingerprinting only, never which rows SQL finds.
        self.unicode_domain
            || !domain.is_ascii()
            || Self::contains_ascii(
                if ascii {
                    &self.unicode_local_domains
                } else {
                    &self.ascii_domains
                },
                domain,
            )
    }
}

pub(super) struct Producer {
    tx: SyncSender<Feed>,
    targets: Vec<Target>,
    phase: Option<Phase>,
    target: usize,
    column: usize,
    row: usize,
    reported: bool,
    pending: Option<Feed>,
    batch: bool,
    batch_mode: batch::Mode,
    batch_id_terms: HashSet<String>,
    batch_numeric_ids: Option<HashSet<i64>>,
    batch_email_terms: BatchEmailAnchors,
    batch_ascii_emails: Option<HashSet<String>>,
}

impl Producer {
    pub(super) fn new(tx: SyncSender<Feed>, targets: Vec<Target>) -> Self {
        Self {
            tx,
            targets,
            phase: None,
            target: 0,
            column: 0,
            row: 0,
            reported: false,
            pending: None,
            batch: false,
            batch_mode: batch::Mode::Exact,
            batch_id_terms: HashSet::new(),
            batch_numeric_ids: None,
            batch_email_terms: BatchEmailAnchors::default(),
            batch_ascii_emails: None,
        }
    }

    pub(super) fn for_batch(
        tx: SyncSender<Feed>,
        targets: Vec<Target>,
        request: &batch::Request,
    ) -> Self {
        let batch_email_terms = if request.mode.searches_exact() {
            BatchEmailAnchors::new(request.entries.iter().map(String::as_str))
        } else {
            BatchEmailAnchors::default()
        };
        let batch_id_terms: HashSet<String> = if request.mode.searches_exact() {
            request.entries.iter().cloned().collect()
        } else {
            HashSet::new()
        };
        Self {
            batch: true,
            batch_mode: request.mode,
            batch_numeric_ids: request.mode.searches_exact()
                .then(|| batch_id_terms.iter().filter_map(|id| canonical_signed_id(id)).collect()),
            batch_id_terms,
            batch_email_terms,
            ..Self::new(tx, targets)
        }
    }

    pub(super) fn begin(&mut self, phase: Phase) {
        self.phase = Some(phase);
        self.target = 0;
        self.column = 0;
        self.row = 0;
        self.reported = false;
        self.pending = None;
    }

    pub(super) fn begin_with_email_filter(
        &mut self,
        phase: Phase,
        ascii_emails: Option<HashSet<String>>,
    ) {
        self.batch_ascii_emails = ascii_emails;
        self.begin(phase);
    }

    fn advance_target(&mut self) {
        self.target += 1;
        self.column = 0;
        self.row = 0;
        self.reported = false;
    }

    fn next(&mut self, tabs: &[TabState], query: &Query<'_>) -> Option<Feed> {
        self.next_projected(tabs, query, None)
    }

    fn next_projected(
        &mut self,
        tabs: &[TabState],
        query: &Query<'_>,
        model_tables: Option<&BTreeMap<u64, DataTable>>,
    ) -> Option<Feed> {
        self.next_from(query, model_tables.is_some(), |target| {
            let tab = tabs.iter().find(|t| t.id.0 == target.id)?;
            let table = model_tables
                .and_then(|tables| tables.get(&target.id))
                .unwrap_or(&tab.table);
            target.matches_projection(tab, table).then_some(table)
        })
    }

    fn next_from<'a>(
        &mut self,
        query: &Query<'_>,
        preview: bool,
        resolve: impl FnOnce(&Target) -> Option<&'a DataTable>,
    ) -> Option<Feed> {
        let phase = self.phase?;
        let Some(target) = self.targets.get(self.target) else {
            self.phase = None;
            return Some(Feed::End);
        };
        let projection = resolve(target);
        let valid = projection.is_some();
        let covered = target.columns.iter().any(|(_, _, role)| {
            query.accepts(Phase::Exact, *role) || query.accepts(Phase::Similar, *role)
        });
        let missing_details = target.detail_columns.missing(query);
        let missing = !target.detail_columns.can_search(query);
        if !valid || !self.reported {
            let item = Feed::Coverage {
                id: target.id,
                title: target.title.clone(),
                rows: target.stamp.rows,
                total: target.stamp.total,
                partial: target.partial,
                covered: covered && !missing,
                phase_covered: !missing
                    && target
                        .columns
                        .iter()
                        .any(|(_, _, role)| query.accepts(phase, *role)),
                changed: !valid,
                missing_details,
            };
            self.reported = true;
            if !valid || missing {
                self.advance_target();
            }
            return Some(item);
        }
        let values_table = projection.expect("valid tab");
        let Some((col, name, role)) = target.columns.get(self.column) else {
            let id = target.id;
            self.advance_target();
            return Some(Feed::TableEnd { id });
        };
        if !query.accepts(phase, *role) || self.row == target.stamp.rows {
            self.column += 1;
            self.row = 0;
            return None;
        }
        let end = (self.row + CHUNK_ROWS).min(target.stamp.rows);
        let mut omitted = 0;
        let mut limited = false;
        let mut values = Vec::new();
        let mut anchors = Vec::new();
        let mut rows = Vec::new();
        let mut checks: Vec<Vec<Value>> = vec![Vec::new(); query.check_facets.len()];
        let mut check_bytes = 0;
        let start = Instant::now();
        while self.row < end {
            let idx = self.row;
            self.row += 1;
            let value = match values_table.get(idx, *col) {
                Some(CellValue::String(value))
                    if *role == Role::Email && super::email_list::over_limit(value) => None,
                Some(CellValue::String(value)) => {
                    let value = if matches!(*role, Role::Email | Role::City) {
                        value.trim_matches(email_space)
                    } else {
                        value.as_str()
                    };
                    let excluded = match role {
                        Role::Email if query.domain_only => !super::email_domain::maybe_matches(value, query.text),
                        Role::Email => !email_eligible(self.batch_ascii_emails.as_ref(), value),
                        Role::Id => self.batch_numeric_ids.is_some()
                            && !self.batch_id_terms.contains(value),
                        _ => false,
                    };
                    if excluded {
                        None
                    } else if !value.is_empty() && value.len() <= MAX_CELL_BYTES {
                        Some(Value::Text(value.to_owned()))
                    } else {
                        if !role.exact() && value.len() > MAX_CELL_BYTES {
                            omitted += 1;
                        }
                        None
                    }
                }
                Some(CellValue::Int(value)) if *role == Role::Id => self
                    .batch_numeric_ids
                    .as_ref()
                    .is_none_or(|ids| ids.contains(value))
                    .then(|| Value::Text(value.to_string())),
                _ => None,
            };
            if let Some(value) = value {
                let mut row_bytes = 0;
                let row_checks: Vec<_> = query
                    .check_facets
                    .iter()
                    .map(|facet| {
                        if target.detail_columns.get(*facet).is_empty() {
                            return Value::List(vec![Value::Text(String::new())]);
                        }
                        Value::List(
                            target
                                .detail_columns
                                .get(*facet)
                                .iter()
                                .map(|(col, _)| {
                                    let value = match values_table.get(idx, *col) {
                                        Some(CellValue::String(value))
                                            if *facet == details::Facet::City =>
                                        {
                                            value.trim_matches(email_space)
                                        }
                                        Some(CellValue::String(value)) => value.as_str(),
                                        _ => "",
                                    };
                                    let value = if value.len() <= MAX_CELL_BYTES {
                                        value
                                    } else {
                                        limited = true;
                                        ""
                                    };
                                    row_bytes += value.len() + 16;
                                    Value::Text(value.to_owned())
                                })
                                .collect(),
                        )
                    })
                    .collect();
                // Retain full eligible terms, but bound the additional
                // projection per batch. At worst one row is over the cap.
                if !values.is_empty() && check_bytes + row_bytes > MAX_CHECK_BYTES {
                    self.row -= 1;
                    break;
                }
                check_bytes += row_bytes;
                let batch_anchor = self.batch
                    && match role {
                        Role::Id => !self.batch_id_terms.is_empty(),
                        Role::Email => !self.batch_email_terms.is_empty(),
                        _ => self.batch_mode.searches_names(*role),
                    };
                if !self.batch || batch_anchor {
                    // SQL ranks the names asynchronously. Capture evidence now,
                    // while the candidate and the row are from the same view.
                    let capture = !self.batch
                        || self.batch_mode.searches_names(*role)
                        || match (&value, role) {
                            (Value::Text(value), Role::Id) => self.batch_id_terms.contains(value),
                            (Value::Text(value), Role::Email) => {
                                self.batch_email_terms.may_match(value)
                            }
                            _ => false,
                        };
                    anchors.push(
                        (capture && !preview)
                            .then(|| origin::LoadedAnchor::capture(values_table, idx))
                            .flatten(),
                    );
                }
                values.push(value);
                rows.push(idx);
                for (column, field) in checks.iter_mut().zip(row_checks) {
                    column.push(field);
                }
            }
            if start.elapsed() >= Duration::from_millis(3) {
                break;
            }
        }
        if values.is_empty() && omitted == 0 {
            return None;
        }
        Some(Feed::Batch {
            id: target.id,
            path: target.path.clone(),
            table: target.table.clone(),
            column: name.clone(),
            role: *role,
            namespace: target.spaces.get(col).cloned(),
            values,
            checks,
            earlier: target.detail_columns.earlier(query, |(col, _)| {
                target.columns[..self.column]
                    .iter()
                    .any(|(index, _, role)| index == col && query.accepts(phase, *role))
            }),
            anchors,
            rows,
            omitted,
            limited,
        })
    }

    // At most one bounded projection per frame. If the receiver is busy, the
    // batch is retained and retried without cloning any more cells.
    pub(super) fn pump(&mut self, tabs: &[TabState], query: &Query<'_>) -> bool {
        if let Some(item) = self.pending.take().or_else(|| self.next(tabs, query)) {
            match self.tx.try_send(item) {
                Ok(()) => {}
                Err(TrySendError::Full(item)) => self.pending = Some(item),
                Err(TrySendError::Disconnected(_)) => self.phase = None,
            }
        }
        self.phase.is_some() || self.pending.is_some()
    }
}

#[derive(Clone, Debug)]
pub(super) struct Coverage {
    pub(super) title: String,
    pub(super) rows: usize,
    pub(super) total: Option<usize>,
    pub(super) partial: bool,
    pub(super) covered: bool,
    pub(super) changed: bool,
    pub(super) omitted: usize,
    pub(super) missing_details: Vec<details::Facet>,
}

const DISK_BATCH_ROWS: usize = 8_192;
const DISK_BATCH_BYTES: usize = 4 << 20;
const FILE_INCOMPLETE: &str = "The complete file could not be verified.";

type NameFields = [Option<(usize, String)>; 2];

struct DiskColumn<'a> {
    index: usize,
    name: &'a str,
    role: Role,
    earlier: Vec<Vec<usize>>,
    values: Vec<Value>,
    checks: Vec<Vec<Value>>,
    rows: Vec<usize>,
    proofs: Vec<(usize, DiskProof)>,
    name_context: Vec<(usize, RowContext)>,
}

enum DiskProof {
    Jsonl(jsonl_origin::Candidate),
    #[cfg(unix)]
    Delimited(delimited_origin::Candidate),
    Sqlite(sqlite_origin::Candidate),
    #[cfg(unix)]
    Xlsx(xlsx_origin::Candidate),
    #[cfg(unix)]
    Parquet(parquet_origin::Candidate),
}

impl DiskProof {
    fn cost(&self) -> usize {
        match self {
            #[cfg(unix)]
            Self::Delimited(proof) => proof.cost(),
            Self::Sqlite(proof) => proof.cost(),
            Self::Jsonl(proof) => proof.cost(),
            #[cfg(unix)]
            Self::Xlsx(proof) => proof.cost(),
            #[cfg(unix)]
            Self::Parquet(proof) => proof.cost(),
        }
    }
}

fn identity_value(raw: &str, role: Role) -> (Option<String>, bool) {
    let raw = if matches!(role, Role::Email | Role::City) {
        raw.trim_matches(email_space)
    } else {
        raw
    };
    if raw.is_empty() {
        return (None, false);
    }
    if raw.len() > MAX_CELL_BYTES {
        return (None, !role.exact());
    }
    // A delimited file is the original source for an ID, not a numerically
    // inferred display value. Preserve leading zeroes, signs and whitespace.
    if role == Role::Id {
        return (Some(raw.to_owned()), false);
    }
    match dbmaster::formats::csv_reader::infer_cell_value(raw) {
        CellValue::String(value) => (Some(value), false),
        _ => (None, false),
    }
}

// Only the spelling an integer cell would send to SQL can match it.
fn canonical_signed_id(raw: &str) -> Option<i64> {
    let value: i64 = raw.parse().ok()?;
    (value.to_string() == raw).then_some(value)
}

// Prune values only when the comparison is provably identical to the
// SQL predicate. Non-ASCII e-mail casing is left to DuckDB.
struct ExactNeedles<'a> {
    ids: std::collections::HashSet<&'a str>,
    endings: Box<[u64; 1024]>,
    signed_ids: std::collections::HashSet<i64>,
    unsigned_ids: std::collections::HashSet<u64>,
    emails: Option<std::collections::HashSet<String>>,
    domain: Option<&'a str>,
}

impl<'a> ExactNeedles<'a> {
    fn new(terms: impl IntoIterator<Item = &'a str>) -> Self {
        let ids: std::collections::HashSet<_> = terms.into_iter().collect();
        let mut endings = Box::new([0_u64; 1024]);
        for id in &ids {
            let key = id_ending(id);
            endings[key / 64] |= 1_u64 << (key % 64);
        }
        let emails = ids.iter().all(|term| term.is_ascii()).then(|| {
            ids.iter()
                .map(|term| term.trim_matches(email_space).to_ascii_lowercase())
                .collect()
        });
        let signed_ids = ids.iter().filter_map(|id| canonical_signed_id(id)).collect();
        let unsigned_ids = ids
            .iter()
            .filter_map(|id| {
                let value: u64 = id.parse().ok()?;
                (value.to_string() == *id).then_some(value)
            })
            .collect();
        Self {
            ids,
            endings,
            emails,
            signed_ids,
            unsigned_ids,
            domain: None,
        }
    }

    fn for_lookup(query: &Query<'a>) -> Self {
        let mut filter = Self::new(std::iter::once(query.id_text));
        filter.domain = query.domain_only.then_some(query.text);
        filter
    }

    fn for_batch(conn: &Connection, request: &'a batch::Request) -> Self {
        let mut filter = Self::new(request.entries.iter().map(String::as_str));
        if request.mode.searches_exact()
            && filter.emails.is_none()
            && request.entries.iter().any(|term| term.contains('@'))
        {
            // Derive keys with the same lower/trim as the final exact SQL.
            // Rust's Unicode case mappings are not identical (for example
            // dotted I). A failed preparation must keep the unfiltered path.
            let prepare = || -> duckdb::Result<HashSet<String>> {
                let mut stmt = conn.prepare_cached(
                    "SELECT lower(trim(term)) FROM UNNEST($1::VARCHAR[]) AS u(term)
                     WHERE contains(term, '@')",
                )?;
                let rows = stmt.query_map([request.terms()], |row| row.get::<_, String>(0))?;
                rows.filter_map(|row| match row {
                    Ok(value) if !value.is_ascii() => None,
                    _ => Some(row),
                })
                .collect()
            };
            filter.emails = prepare().ok();
        }
        filter
    }

    fn accepts(&self, raw: &str, role: Role) -> bool {
        match role {
            Role::Id => {
                let key = id_ending(raw);
                self.endings[key / 64] & (1_u64 << (key % 64)) != 0 && self.ids.contains(raw)
            }
            Role::Email => if let Some(domain) = self.domain {
                super::email_domain::maybe_matches(raw, domain)
            } else { self.emails.as_ref().is_none_or(|emails| {
                email_eligible(Some(emails), raw.trim_matches(email_space))
            }) },
            _ => true,
        }
    }
}

// A missing filter means SQL must see every candidate. A non-ASCII
// address always goes through to SQL, whatever set was prepared.
fn email_eligible(keys: Option<&HashSet<String>>, value: &str) -> bool {
    keys.is_none_or(|keys| {
        !value.is_ascii()
            || BatchEmailAnchors::contains_ascii(keys, value)
            || (value.len() <= MAX_CELL_BYTES
                && super::email_list::looks_like_list(value)
                && value.split([',', ';']).any(|part| {
                    BatchEmailAnchors::contains_ascii(keys, part.trim_matches(email_space))
                }))
    })
}

// A cheap reject check for long textual IDs. A suffix collision still
// requires exact equality in the set; no candidate is admitted by suffix.
fn id_ending(id: &str) -> usize {
    match id.as_bytes() {
        [.., a, b] => usize::from(u16::from_be_bytes([*a, *b])),
        [a] => usize::from(*a),
        [] => 0,
    }
}

#[derive(Clone, Copy)]
struct CsvRow<'a> {
    record: &'a csv::StringRecord,
    // Loaded scans use physical slots; native projections use dense slots.
    projection: Option<&'a [usize]>,
}

impl<'a> CsvRow<'a> {
    fn get(self, slot: usize) -> Option<&'a str> {
        let physical = match self.projection {
            Some(indices) => *indices.get(slot)?,
            None => slot,
        };
        self.record.get(physical)
    }
}

#[derive(Clone, Copy)]
enum ProjectedRow<'a> {
    Jsonl(&'a [jsonl::Cell], jsonl::Position, &'a [u8], &'a std::cell::OnceCell<[u8; 32]>),
    Csv(CsvRow<'a>, #[cfg(unix)] delimited::Position),
    Sqlite(&'a [sqlite::Cell<'a>], Option<sqlite::Locator<'a>>),
    Xlsx(
        &'a [xlsx::Cell],
        #[cfg(unix)] usize,
        #[cfg(unix)] &'a [bool],
    ),
    Parquet(
        &'a [parquet_source::Cell<'a>],
        #[cfg(unix)] parquet_source::Position,
    ),
}

impl ProjectedRow<'_> {
    fn candidate(
        self,
        index: usize,
        value: &str,
        key: &mut Option<Option<Arc<sqlite::RowKey>>>,
    ) -> Option<DiskProof> {
        if let Self::Jsonl(_, position, raw, digest) = self {
            return Some(DiskProof::Jsonl(jsonl_origin::Candidate::new(
                position, *digest.get_or_init(|| jsonl::digest(raw)),
            )));
        }
        #[cfg(unix)]
        match self {
            Self::Csv(cells, pos) => {
                return delimited_origin::Candidate::from_raw(pos, cells.get(index)?)
                    .map(DiskProof::Delimited);
            }
            Self::Xlsx(cells, physical, formula) => {
                return xlsx_origin::Candidate::from_cell(
                    u32::try_from(physical).ok()?,
                    cells.get(index)?,
                    *formula.get(index)?,
                )
                .map(DiskProof::Xlsx);
            }
            Self::Parquet(cells, pos) => {
                return parquet_origin::Candidate::from_cell(pos, *cells.get(index)?)
                    .map(DiskProof::Parquet);
            }
            _ => {}
        }
        self.sqlite_candidate(index, value, key)
            .map(DiskProof::Sqlite)
    }

    fn sqlite_candidate(
        self,
        index: usize,
        value: &str,
        key: &mut Option<Option<Arc<sqlite::RowKey>>>,
    ) -> Option<sqlite_origin::Candidate> {
        let Self::Sqlite(cells, Some(locator)) = self else {
            return None;
        };
        let (raw, integer) = match cells.get(index)? {
            sqlite::Cell::Text(raw) if raw.len() <= MAX_CELL_BYTES => (*raw, false),
            sqlite::Cell::Integer(_) => (value, true),
            _ => return None,
        };
        let key = key
            .get_or_insert_with(|| locator.key().map(Arc::new))
            .as_ref()?;
        Some(sqlite_origin::Candidate::new(Arc::clone(key), raw, integer))
    }

    fn value(
        self,
        index: usize,
        role: Role,
        exact: Option<&ExactNeedles<'_>>,
    ) -> (Option<String>, bool) {
        let eligible = |raw: &str| {
            (role != Role::Email || !super::email_list::over_limit(raw))
                && exact.is_none_or(|filter| filter.accepts(raw, role))
        };
        match self {
            Self::Jsonl(cells, ..) => match cells.get(index) {
                // JSON provides a real string type. Unlike CSV, never
                // infer a date, number or boolean from its spelling.
                Some(jsonl::Cell::Text(raw)) if eligible(raw) => {
                    let raw = if matches!(role, Role::Email | Role::City) { raw.trim_matches(email_space) } else { raw };
                    if raw.is_empty() { (None, false) }
                    else if raw.len() > MAX_CELL_BYTES { (None, !role.exact()) }
                    else { (Some(raw.to_owned()), false) }
                }
                Some(jsonl::Cell::Integer(raw)) if role == Role::Id && eligible(raw) => identity_value(raw, role),
                Some(jsonl::Cell::Unsupported(_)) => (None, true),
                Some(jsonl::Cell::Integer(_)) if role != Role::Id => (None, true),
                _ => (None, false),
            },
            Self::Csv(row, ..) => {
                let raw = row.get(index).unwrap_or_default();
                if !eligible(raw) {
                    return (None, false);
                }
                identity_value(raw, role)
            }
            Self::Sqlite(row, _) => match row.get(index) {
                Some(sqlite::Cell::Text(raw)) if eligible(raw) => {
                    let raw = if matches!(role, Role::Email | Role::City) {
                        raw.trim_matches(email_space)
                    } else {
                        raw
                    };
                    if raw.is_empty() {
                        return (None, false);
                    }
                    if raw.len() > MAX_CELL_BYTES {
                        return (None, !role.exact());
                    }
                    (Some(raw.to_owned()), false)
                }
                Some(sqlite::Cell::Integer(value)) if role == Role::Id => {
                    let raw = value.to_string();
                    (eligible(&raw).then_some(raw), false)
                }
                _ => (None, false),
            },
            Self::Xlsx(row, ..) => match row.get(index) {
                Some(xlsx::Cell::Text(raw)) if eligible(raw) => {
                    let raw = if matches!(role, Role::Email | Role::City) {
                        raw.trim_matches(email_space)
                    } else {
                        raw
                    };
                    if raw.is_empty() {
                        return (None, false);
                    }
                    if raw.len() > MAX_CELL_BYTES {
                        return (None, !role.exact());
                    }
                    (Some(raw.to_owned()), false)
                }
                Some(xlsx::Cell::Integer(value)) if role == Role::Id => {
                    let raw = value.to_string();
                    (eligible(&raw).then_some(raw), false)
                }
                Some(xlsx::Cell::Unavailable) => (None, true),
                _ => (None, false),
            },
            Self::Parquet(row, ..) => match row.get(index) {
                Some(parquet_source::Cell::Text(raw)) if eligible(raw) => {
                    let raw = if matches!(role, Role::Email | Role::City) {
                        raw.trim_matches(email_space)
                    } else {
                        raw
                    };
                    if raw.is_empty() {
                        return (None, false);
                    }
                    if raw.len() > MAX_CELL_BYTES {
                        return (None, !role.exact());
                    }
                    (Some(raw.to_owned()), false)
                }
                Some(parquet_source::Cell::Signed(value)) if role == Role::Id => (
                    exact
                        .is_none_or(|filter| filter.signed_ids.contains(value))
                        .then(|| value.to_string()),
                    false,
                ),
                Some(parquet_source::Cell::Unsigned(value)) if role == Role::Id => (
                    exact
                        .is_none_or(|filter| filter.unsigned_ids.contains(value))
                        .then(|| value.to_string()),
                    false,
                ),
                // A numeric cell in a mapped name/email column is not valid
                // text evidence. Do not equate it with a confirmed absence.
                Some(
                    parquet_source::Cell::Unavailable
                    | parquet_source::Cell::Signed(_)
                    | parquet_source::Cell::Unsigned(_),
                ) => (None, true),
                _ => (None, false),
            },
        }
    }
}

fn scan_projection(
    projected: &[(usize, String, Role)],
    operands: &details::Columns<(usize, String)>,
    name_fields: Option<&NameFields>,
    q: &Query<'_>,
    phase: Phase,
    control: &Control,
    exact: &ExactNeedles<'_>,
    stream: impl FnOnce(
        &mut dyn FnMut(usize, ProjectedRow<'_>) -> anyhow::Result<()>,
    ) -> anyhow::Result<usize>,
    mut emit: impl FnMut(&mut DiskColumn<'_>) -> anyhow::Result<()>,
) -> anyhow::Result<(usize, usize)> {
    let mut columns: Vec<_> = projected
        .iter()
        .enumerate()
        .filter(|(_, (_, _, role))| q.accepts(phase, *role))
        .map(|(position, (index, name, role))| DiskColumn {
            index: *index,
            name,
            role: *role,
            earlier: operands.earlier(q, |(col, _)| {
                projected[..position]
                    .iter()
                    .any(|(i, _, role)| i == col && q.accepts(phase, *role))
            }),
            values: Vec::new(),
            rows: Vec::new(),
            proofs: Vec::new(),
            name_context: Vec::new(),
            checks: vec![Vec::new(); q.check_facets.len()],
        })
        .collect();
    if columns.is_empty() {
        return Ok((0, 0));
    }
    let mut buffered_bytes = 0;
    let mut omitted = 0;
    let mut flush = |columns: &mut [DiskColumn<'_>]| {
        for column in columns {
            if !column.values.is_empty() {
                emit(column)?;
                column.rows.clear();
                column.proofs.clear();
                column.name_context.clear();
            }
        }
        Ok::<_, anyhow::Error>(())
    };
    let rows = stream(&mut |row, record| {
        if row % DISK_BATCH_ROWS == 0 && row != 0 {
            flush(&mut columns)?;
            buffered_bytes = 0;
        }
        // All matches in a record see the same additional rule operands.
        let mut detail_bytes = 0;
        let mut checks = None;
        let mut sqlite_key = None;
        let mut name_context = None;
        for i in 0..columns.len() {
            let (value, skipped) = record.value(columns[i].index, columns[i].role, Some(exact));
            omitted += usize::from(skipped);
            let Some(value) = value else { continue };
            let checks = checks.get_or_insert_with(|| {
                q.check_facets
                    .iter()
                    .map(|facet| {
                        let operands = operands.get(*facet);
                        if operands.is_empty() {
                            return Value::List(vec![Value::Text(String::new())]);
                        }
                        Value::List(
                            operands
                                .iter()
                                .map(|(index, _)| {
                                    let (value, skipped) = record.value(*index, facet.role(), None);
                                    omitted += usize::from(skipped);
                                    let value = value.unwrap_or_default();
                                    detail_bytes += value.len() + 32;
                                    Value::Text(value)
                                })
                                .collect(),
                        )
                    })
                    .collect::<Vec<_>>()
            });
            let evidence = record.candidate(columns[i].index, &value, &mut sqlite_key);
            let context = name_fields.filter(|_| evidence.is_some() && (!q.mixed_batch || !columns[i].role.exact())).map(|fields| {
                name_context.get_or_insert_with(|| {
                    let display = |field: &Option<(usize, String)>, role| {
                        let (index, name) = field.as_ref()?;
                        #[cfg(unix)]
                        if let ProjectedRow::Xlsx(_, _, formulas) = record
                            && formulas.get(*index) != Some(&false)
                        {
                            return None;
                        }
                        let value = record.value(*index, role, None).0?;
                        let value = value.trim().chars().take(128).collect::<String>();
                        (!value.is_empty()).then(|| (name.clone(), value))
                    };
                    let company = display(&fields[0], Role::Company);
                    let city = display(&fields[1], Role::City);
                    let size = [&company, &city]
                        .into_iter()
                        .flatten()
                        .map(|(field, value)| field.len() + value.len())
                        .sum::<usize>();
                    (
                        RowContext {
                            company,
                            city,
                            ..Default::default()
                        },
                        size,
                    )
                })
            });
            let context_bytes = context.as_ref().map_or(0, |(_, size)| 160 + *size);
            let bytes = value.len()
                + detail_bytes
                + context_bytes
                + 64
                + evidence.as_ref().map_or(0, DiskProof::cost);
            if buffered_bytes + bytes > DISK_BATCH_BYTES {
                flush(&mut columns)?;
                buffered_bytes = 0;
            }
            buffered_bytes += bytes;
            let col = &mut columns[i];
            if let Some(evidence) = evidence {
                col.proofs.push((col.values.len(), evidence));
            }
            if let Some((context, _)) = context
                && (context.company.is_some() || context.city.is_some())
            {
                col.name_context.push((col.values.len(), context.clone()));
            }
            col.values.push(Value::Text(value));
            col.rows.push(row);
            for (list, fields) in col.checks.iter_mut().zip(checks.iter()) {
                list.push(fields.clone());
            }
        }
        Ok(())
    })?;
    flush(&mut columns)?;
    anyhow::ensure!(!control.stopped(), "{FILE_INCOMPLETE}");
    Ok((rows, omitted))
}
fn scan_file(
    target: &Target,
    q: &Query<'_>,
    phase: Phase,
    control: &Control,
    exact: &ExactNeedles<'_>,
    with_name_context: bool,
    emit: impl FnMut(&mut DiskColumn<'_>) -> anyhow::Result<()>,
) -> anyhow::Result<(usize, usize)> {
    let source = target.file.as_ref().expect("full file scan target");
    let name_fields = with_name_context.then(|| [target.company.clone(), target.city.clone()]);
    let result = scan_projection(
        &target.columns,
        &target.detail_columns,
        name_fields.as_ref(),
        q,
        phase,
        control,
        exact,
        |visitor| {
            #[cfg(unix)]
            {
                source.visit_with_positions(control, |row, record, position| {
                    visitor(row, ProjectedRow::Csv(CsvRow { record, projection: None }, position))
                })
            }
            #[cfg(not(unix))]
            {
                source.visit(control, |row, record| {
                    visitor(row, ProjectedRow::Csv(CsvRow { record, projection: None }))
                })
            }
        },
        emit,
    )?;
    anyhow::ensure!(source.unchanged(), "{FILE_INCOMPLETE}");
    Ok(result)
}

struct NativeProjection {
    indices: Vec<usize>,
    names: Vec<String>,
    roles: Vec<(usize, String, Role)>,
    operands: details::Columns<(usize, String)>,
    name_fields: Option<NameFields>,
    relevant: bool,
}

impl NativeProjection {
    fn new(
        fields: &[String],
        allow: impl Fn(&str) -> bool,
        rules: Option<&mapping::Rules>,
        query: &Query<'_>,
        phase: Phase,
        with_name_context: bool,
    ) -> Self {
        let mut out = Self {
            indices: Vec::new(),
            names: Vec::new(),
            roles: Vec::new(),
            operands: details::Columns::default(),
            name_fields: None,
            relevant: false,
        };
        let mut counts = BTreeMap::new();
        for name in fields {
            *counts.entry(name.as_str()).or_insert(0_u32) += 1;
        }
        let mut preferred = [None, None];
        for (physical, name) in fields.iter().enumerate() {
            // Sources can store several types in a field. Only actual text
            // or exact integer IDs are accepted by the row projection.
            // A mapping by name cannot distinguish duplicate header labels.
            let rules = if counts[name.as_str()] == 1 {
                rules
            } else {
                None
            };
            let (company, city) = mapping::context_columns(rules, name, "VARCHAR");
            let Some(role) = mapping::role(rules, name, "VARCHAR").or(city.map(|_| Role::City))
            else {
                continue;
            };
            let in_scope = allow(name);
            out.relevant |= in_scope
                && (query.accepts(Phase::Exact, role) || query.accepts(Phase::Similar, role));
            let active = in_scope && query.accepts(phase, role);
            let facet = details::Facet::from_role(role);
            let operand = facet.is_some_and(|facet| query.check_facets.contains(&facet));
            let context = with_name_context
                && counts[name.as_str()] == 1
                && (company.is_some() || city.is_some());
            if !active && !operand && !context {
                continue;
            }
            let index = out.names.len();
            if context {
                mapping::keep_context(&mut preferred[0], company, (index, name.clone()));
                mapping::keep_context(&mut preferred[1], city, (index, name.clone()));
            }
            out.names.push(name.clone());
            out.indices.push(physical);
            if active {
                out.roles.push((index, name.clone(), role));
            }
            if let Some(facet) = facet {
                out.operands.push(facet, (index, name.clone()));
            }
        }
        if preferred.iter().any(Option::is_some) {
            out.name_fields = Some(preferred.map(|v| v.map(|(_, field)| field)));
        }
        out
    }

    fn scan(
        &self,
        reader: &mut ProjectedReader<'_, '_>,
        table: &ProjectedTable,
        q: &Query<'_>,
        phase: Phase,
        control: &Control,
        exact: &ExactNeedles<'_>,
        emit: impl FnMut(&mut DiskColumn<'_>) -> anyhow::Result<()>,
    ) -> anyhow::Result<(usize, usize)> {
        scan_projection(
            &self.roles,
            &self.operands,
            self.name_fields.as_ref(),
            q,
            phase,
            control,
            exact,
            |visitor| reader.visit(table, self, control, visitor),
            emit,
        )
    }
}

enum ProjectedReader<'a, 'b> {
    Sqlite(&'a sqlite::Reader<'b>),
    Xlsx(&'a mut xlsx::Reader<'b>),
    Parquet(&'a mut parquet_source::Reader<'b>, String),
    Delimited(&'a delimited::Binding, String),
    Jsonl(&'a jsonl::Binding, String),
}

enum ProjectedTable {
    Sqlite(sqlite::Table),
    Xlsx(Arc<xlsx::Sheet>),
    Parquet { name: String, columns: Vec<String> },
    Delimited { name: String, columns: Vec<String> },
    Jsonl { name: String, columns: Vec<String> },
}

impl ProjectedTable {
    fn columns(&self) -> &[String] {
        match self {
            Self::Sqlite(table) => &table.columns,
            Self::Xlsx(sheet) => &sheet.columns,
            Self::Parquet { columns, .. } | Self::Delimited { columns, .. } | Self::Jsonl { columns, .. } => columns,
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Sqlite(table) => format!("main.{}", dbmaster::sql::quote_ident(&table.name)),
            Self::Xlsx(sheet) => sheet.name.clone(),
            Self::Parquet { name, .. } | Self::Delimited { name, .. } | Self::Jsonl { name, .. } => name.clone(),
        }
    }
}

fn needs_numbered_headers(
    scope: &FieldScope,
    source: &SourceKey,
    schema: Option<&str>,
    table: &str,
    rules: Option<&mapping::Rules>,
) -> bool {
    fn numbered(value: &str) -> bool {
        let value = value.trim().as_bytes();
        value.len() > 6
            && value[..6].eq_ignore_ascii_case(b"column")
            && value[6..].iter().all(u8::is_ascii_digit)
    }
    numbered(&scope.column)
        || scope
            .ranges
            .iter()
            .flatten()
            .any(|pick| pick.relation_matches(source, schema, table) && numbered(&pick.column))
        || rules.is_some_and(|rules| rules.keys().any(|key| numbered(key)))
}

impl ProjectedReader<'_, '_> {
    fn schema(&self) -> Option<&'static str> {
        match self {
            Self::Sqlite(_) => Some("main"),
            Self::Xlsx(_) | Self::Parquet(_, _) | Self::Delimited(_, _) | Self::Jsonl(_, _) => None,
        }
    }

    fn coverage_label(&self, name: &str) -> String {
        match self {
            Self::Sqlite(_) => format!("main.{}", dbmaster::sql::quote_ident(name)),
            _ => name.to_owned(),
        }
    }

    fn mapping_relation<'a>(&self, name: &'a str) -> &'a str {
        // A standalone file had an empty table key in saved tab mappings.
        match self {
            Self::Parquet(_, _) | Self::Delimited(_, _) | Self::Jsonl(_, _) => "",
            _ => name,
        }
    }

    fn names(&self, scope: &FieldScope, source: &SourceKey) -> Vec<String> {
        let keep = |name| scope.allows_relation(source, self.schema(), name);
        match self {
            Self::Sqlite(reader) => reader
                .tables()
                .iter()
                .filter(|t| keep(&t.name))
                .map(|t| t.name.clone())
                .collect(),
            Self::Xlsx(reader) => reader
                .sheet_names()
                .iter()
                .filter(|name| keep(name))
                .cloned()
                .collect(),
            Self::Parquet(_, name) | Self::Delimited(_, name) | Self::Jsonl(_, name) if keep(name) => vec![name.clone()],
            Self::Parquet(_, _) | Self::Delimited(_, _) | Self::Jsonl(_, _) => vec![],
        }
    }

    fn layout(
        &mut self,
        name: &str,
        control: &Control,
        numbered_headers: bool,
    ) -> anyhow::Result<Option<ProjectedTable>> {
        match self {
            Self::Sqlite(reader) => Ok(reader
                .tables()
                .iter()
                .find(|table| table.name == name)
                .cloned()
                .map(ProjectedTable::Sqlite)),
            Self::Xlsx(reader) => {
                let sheet = if numbered_headers {
                    reader.layout(name, control)?
                } else {
                    reader.layout_named(name, control)?
                };
                Ok(sheet.map(Arc::new).map(ProjectedTable::Xlsx))
            }
            Self::Parquet(reader, table) if table == name => Ok(Some(ProjectedTable::Parquet {
                name: table.clone(),
                columns: reader
                    .columns()
                    .iter()
                    .map(|column| column.name.clone())
                    .collect(),
            })),
            Self::Delimited(binding, label) if label == name => {
                Ok(Some(ProjectedTable::Delimited {
                    name: label.clone(),
                    columns: binding.headers().to_vec(),
                }))
            }
            Self::Jsonl(binding, label) if label == name => Ok(Some(ProjectedTable::Jsonl {
                name: label.clone(),
                columns: binding.fields(control)?.to_vec(),
            })),
            Self::Parquet(_, _) | Self::Delimited(_, _) | Self::Jsonl(_, _) => Ok(None),
        }
    }

    fn visit(
        &mut self,
        table: &ProjectedTable,
        columns: &NativeProjection,
        control: &Control,
        visitor: &mut dyn FnMut(usize, ProjectedRow<'_>) -> anyhow::Result<()>,
    ) -> anyhow::Result<usize> {
        match (self, table) {
            (Self::Sqlite(reader), ProjectedTable::Sqlite(table)) => {
                reader.visit_with_keys(table, &columns.names, control, |row, cells, key| {
                    visitor(row, ProjectedRow::Sqlite(cells, key))
                })
            }
            (Self::Xlsx(reader), ProjectedTable::Xlsx(sheet)) => {
                #[cfg(unix)]
                {
                    reader.visit_with_kinds(
                        sheet,
                        &columns.indices,
                        control,
                        |row, cells, kinds| visitor(row, ProjectedRow::Xlsx(cells, row, kinds)),
                    )
                }
                #[cfg(not(unix))]
                {
                    reader.visit(sheet, &columns.indices, control, |row, cells| {
                        visitor(row, ProjectedRow::Xlsx(cells))
                    })
                }
            }
            (Self::Parquet(reader, _), ProjectedTable::Parquet { .. }) => {
                #[cfg(unix)]
                {
                    reader.visit_with_positions(
                        &columns.indices,
                        control,
                        |row, cells, position| visitor(row, ProjectedRow::Parquet(cells, position)),
                    )
                }
                #[cfg(not(unix))]
                {
                    reader.visit(&columns.indices, control, |row, cells| {
                        visitor(row, ProjectedRow::Parquet(cells))
                    })
                }
            }
            (Self::Jsonl(binding, _), ProjectedTable::Jsonl { .. }) => binding
                .visit(control, &columns.names, |row, cells, position, raw| {
                    let digest = std::cell::OnceCell::new();
                    visitor(row, ProjectedRow::Jsonl(cells, position, raw, &digest))
                }),
            (Self::Delimited(binding, _), ProjectedTable::Delimited { .. }) => binding
                .visit_with_positions(control, |row, record, _position| {
                    visitor(
                        row,
                        ProjectedRow::Csv(
                            CsvRow { record, projection: Some(&columns.indices) },
                            #[cfg(unix)]
                            _position,
                        ),
                    )
                }),
            _ => anyhow::bail!("Source and projection do not agree."),
        }
    }
}

fn read_projected<T>(
    binding: &super::NativeBinding,
    control: &Control,
    visit: impl FnOnce(ProjectedReader<'_, '_>) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    match binding {
        super::NativeBinding::DuckDb(_) => anyhow::bail!("DuckDB uses the native search engine."),
        super::NativeBinding::Sqlite(binding) => {
            binding.read(control, |reader| visit(ProjectedReader::Sqlite(reader)))
        }
        super::NativeBinding::Xlsx(binding) => {
            binding.read(control, |reader| visit(ProjectedReader::Xlsx(reader)))
        }
        super::NativeBinding::Jsonl(binding) => visit(ProjectedReader::Jsonl(
            binding,
            super::file_label(binding.canonical()),
        )),
        super::NativeBinding::Delimited(binding) => visit(ProjectedReader::Delimited(
            binding,
            super::file_label(binding.canonical()),
        )),
        super::NativeBinding::Parquet(binding) => {
            let name = super::file_label(binding.canonical());
            binding.read(control, |reader| {
                visit(ProjectedReader::Parquet(reader, name))
            })
        }
    }
}

enum ProofSource {
    Jsonl(Arc<jsonl::Binding>),
    Sqlite(Arc<sqlite::Binding>),
    #[cfg(unix)]
    Xlsx(Arc<xlsx::Binding>),
    #[cfg(unix)]
    Parquet(Arc<parquet_source::Binding>),
    #[cfg(unix)]
    Delimited(Arc<delimited::Binding>),
}

impl ProofSource {
    fn new(binding: &super::NativeBinding) -> Option<Self> {
        match binding {
            super::NativeBinding::DuckDb(_) => None,
            super::NativeBinding::Jsonl(source) => Some(Self::Jsonl(Arc::new(source.clone()))),
            super::NativeBinding::Sqlite(source) => Some(Self::Sqlite(Arc::new(source.clone()))),
            #[cfg(unix)]
            super::NativeBinding::Xlsx(source) => Some(Self::Xlsx(Arc::new(source.clone()))),
            #[cfg(unix)]
            super::NativeBinding::Parquet(source) => Some(Self::Parquet(Arc::new(source.clone()))),
            #[cfg(unix)]
            super::NativeBinding::Delimited(source) => {
                Some(Self::Delimited(Arc::new(source.clone())))
            }
            #[cfg(not(unix))]
            super::NativeBinding::Xlsx(_)
            | super::NativeBinding::Parquet(_)
            | super::NativeBinding::Delimited(_) => None,
        }
    }
}

enum DiskEvidenceSource<'a> {
    // The logical sheet column is independent of the SQL and projection slots.
    Native(
        &'a ProofSource,
        &'a ProjectedTable,
        #[cfg(unix)] Option<usize>,
    ),
    #[cfg(unix)]
    Delimited(&'a Arc<delimited::Binding>),
}

struct DiskEvidence<'a> {
    source: DiskEvidenceSource<'a>,
    slots: &'a [(usize, DiskProof)],
}

impl<'a> DiskEvidence<'a> {
    fn for_table(
        source: Option<&'a ProofSource>,
        table: &'a ProjectedTable,
        slots: &'a [(usize, DiskProof)],
        _logical_column: Option<usize>,
    ) -> Option<Self> {
        Some(Self {
            source: DiskEvidenceSource::Native(
                source?,
                table,
                #[cfg(unix)]
                _logical_column,
            ),
            slots,
        })
    }

    fn for_delimited(
        _source: &'a Arc<delimited::Binding>,
        _slots: &'a [(usize, DiskProof)],
    ) -> Option<Self> {
        #[cfg(unix)]
        {
            Some(Self {
                source: DiskEvidenceSource::Delimited(_source),
                slots: _slots,
            })
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    fn at(&self, slot: usize) -> Option<origin::Anchor> {
        let index = self
            .slots
            .binary_search_by_key(&slot, |(slot, _)| *slot)
            .ok()?;
        match (&self.source, &self.slots[index].1) {
            (
                DiskEvidenceSource::Native(ProofSource::Jsonl(source), ProjectedTable::Jsonl { .. }, ..),
                DiskProof::Jsonl(proof),
            ) => Some(origin::Anchor::Jsonl(proof.bookmark(source))),
            (
                DiskEvidenceSource::Native(
                    ProofSource::Sqlite(source),
                    ProjectedTable::Sqlite(table),
                    ..,
                ),
                DiskProof::Sqlite(proof),
            ) => Some(origin::Anchor::Sqlite(proof.bookmark(source, &table.name))),
            #[cfg(unix)]
            (
                DiskEvidenceSource::Native(
                    ProofSource::Xlsx(source),
                    ProjectedTable::Xlsx(sheet),
                    Some(logical_column),
                ),
                DiskProof::Xlsx(proof),
            ) => Some(origin::Anchor::Xlsx(proof.bookmark(
                source,
                sheet,
                *logical_column,
            ))),
            #[cfg(unix)]
            (
                DiskEvidenceSource::Native(
                    ProofSource::Parquet(source),
                    ProjectedTable::Parquet { .. },
                    ..,
                ),
                DiskProof::Parquet(proof),
            ) => Some(origin::Anchor::Parquet(proof.bookmark(source))),
            #[cfg(unix)]
            (DiskEvidenceSource::Delimited(source), DiskProof::Delimited(proof)) => {
                Some(origin::Anchor::Delimited(proof.bookmark(source)))
            }
            #[cfg(unix)]
            (
                DiskEvidenceSource::Native(
                    ProofSource::Delimited(source),
                    ProjectedTable::Delimited { .. },
                    ..,
                ),
                DiskProof::Delimited(proof),
            ) => Some(origin::Anchor::Delimited(proof.bookmark(source))),
            _ => None,
        }
    }
}

/// File readers supply rows; the shared SQL decides rank and matching reasons.
pub(super) struct ProjectedSearch {
    conn: Connection,
}

impl ProjectedSearch {
    pub(super) fn new() -> anyhow::Result<Self> {
        Ok(Self {
            conn: matching_connection()?,
        })
    }

    pub(super) fn single(
        &self,
        binding: &super::NativeBinding,
        scope: &FieldScope,
        mappings: &mapping::Mappings,
        control: &Control,
        query: &Query<'_>,
        phase: Phase,
        mut checkpoint: impl FnMut(&Snapshot),
    ) -> anyhow::Result<Snapshot> {
        anyhow::ensure!(control.attach(&self.conn), "Search cancelled.");
        let path = binding.canonical();
        let source = SourceKey::Native(path.to_owned());
        let proofs = ProofSource::new(binding);
        let exact = ExactNeedles::for_lookup(query);
        let stage = Stage::from(phase);
        let mark = |label: &str, state| control.coverage.native_table(stage, path, label, state);
        let mut labels = Vec::new();
        let result = read_projected(binding, control, |mut reader| {
            let mut out = Snapshot::default();
            let names = reader.names(scope, &source);
            labels = names
                .iter()
                .map(|name| reader.coverage_label(name))
                .collect();
            control.coverage.native_catalog(stage, path, &labels);
            let schema = reader.schema().unwrap_or_default();
            if names.is_empty() {
                out.native_unmatched
                    .insert((path.to_owned(), schema.into()));
            }
            let table_count = labels.len();
            for (index, (name, coverage_label)) in names.into_iter().zip(&labels).enumerate() {
                anyhow::ensure!(!control.stopped(), "Search cancelled.");
                mark(coverage_label, State::Running);
                let relation = reader.mapping_relation(&name);
                let rules = mappings.native_rules(path, schema, relation);
                let table = match reader.layout(
                    &name,
                    control,
                    needs_numbered_headers(scope, &source, reader.schema(), &name, rules),
                ) {
                    Ok(Some(table)) => table,
                    Ok(None) => {
                        mark(coverage_label, State::Skipped);
                        continue;
                    }
                    Err(_) => {
                        if !control.stopped() {
                            mark(coverage_label, State::Failed);
                        }
                        out.native_failed.insert((path.to_owned(), name));
                        continue;
                    }
                };
                let label = table.label();
                let key = (path.to_path_buf(), label.clone());
                let columns = NativeProjection::new(
                    table.columns(),
                    |field| scope.allows_column(&source, reader.schema(), &name, field),
                    rules,
                    query,
                    phase,
                    false,
                );
                let missing = columns.operands.missing(query);
                let partial_details = !missing.is_empty();
                if partial_details {
                    out.missing_details.insert(key.clone(), missing);
                }
                if !columns.relevant || !columns.operands.can_search(query) {
                    out.native_unmatched.insert(key);
                    mark(coverage_label, State::Skipped);
                    continue;
                }
                if columns.roles.is_empty() {
                    mark(coverage_label, State::Skipped);
                    continue;
                }
                let spaces = mappings.native_spaces(path, schema, relation);
                let scanned =
                    columns.scan(&mut reader, &table, query, phase, control, &exact, |col| {
                        let namespace = (col.role == Role::Id)
                            .then(|| mapping::namespace(spaces, col.name))
                            .flatten();
                        Consumer::search_column(
                            &self.conn,
                            query,
                            phase,
                            &mut out,
                            None,
                            path,
                            &label,
                            col.name,
                            col.role,
                            namespace,
                            std::mem::take(&mut col.values),
                            col.checks.iter_mut().map(std::mem::take).collect(),
                            &col.earlier,
                            &[],
                            &col.rows,
                            DiskEvidence::for_table(
                                proofs.as_ref(),
                                &table,
                                &col.proofs,
                                columns.indices.get(col.index).copied(),
                            ),
                        )
                    });
                match scanned {
                    Ok((_, omitted)) => {
                        if omitted > 0 {
                            out.native_failed.insert(key.clone());
                        }
                        out.tables.insert(key);
                        mark(
                            coverage_label,
                            if omitted > 0 || partial_details {
                                State::Limited
                            } else {
                                State::Checked
                            },
                        );
                        if index + 1 < table_count {
                            checkpoint(&out);
                        }
                    }
                    Err(error) => {
                        // Remove all partial witnesses from this table, not
                        // the evidence from other valid sheets/tables.
                        out.hits.retain(|hit| hit.table != label);
                        out.native_failed.insert(key);
                        if control.stopped() {
                            return Err(error);
                        }
                        mark(coverage_label, State::Failed);
                    }
                }
            }
            Ok(out)
        });
        if result.is_err() && !control.stopped() && !binding.unchanged() {
            for label in &labels {
                mark(label, State::Failed);
            }
        }
        result
    }

    pub(super) fn batch(
        &self,
        binding: &super::NativeBinding,
        scope: &FieldScope,
        mappings: &mapping::Mappings,
        control: &Control,
        search: &batch::ColumnSearch<'_>,
    ) -> anyhow::Result<batch::Lane> {
        anyhow::ensure!(control.attach(&self.conn), "Search cancelled.");
        let path = binding.canonical();
        let source = SourceKey::Native(path.to_owned());
        let proofs = ProofSource::new(binding);
        let query = search.request.projection();
        let phase = search.request.phase();
        let exact = ExactNeedles::for_batch(&self.conn, search.request);
        let stage = Stage::Batch;
        let mark = |label: &str, state| control.coverage.native_table(stage, path, label, state);
        let mut labels = Vec::new();
        let result = read_projected(binding, control, |mut reader| {
            let mut lane =
                batch::Lane::new(SourceKey::Native(path.to_owned()), super::file_label(path));
            search.mark_invalid(&mut lane);
            let schema = reader.schema().unwrap_or_default();
            let names = reader.names(scope, &source);
            labels = names
                .iter()
                .map(|name| reader.coverage_label(name))
                .collect();
            control.coverage.native_catalog(stage, path, &labels);
            for (name, coverage_label) in names.into_iter().zip(&labels) {
                anyhow::ensure!(!control.stopped(), "Search cancelled.");
                mark(coverage_label, State::Running);
                let relation = reader.mapping_relation(&name);
                let rules = mappings.native_rules(path, schema, relation);
                let table = match reader.layout(
                    &name,
                    control,
                    needs_numbered_headers(scope, &source, reader.schema(), &name, rules),
                ) {
                    Ok(Some(table)) => table,
                    Ok(None) => {
                        mark(coverage_label, State::Skipped);
                        continue;
                    }
                    Err(_) => {
                        if !control.stopped() {
                            mark(coverage_label, State::Failed);
                        }
                        lane.partial = true;
                        continue;
                    }
                };
                let label = table.label();
                let columns = NativeProjection::new(
                    table.columns(),
                    |field| scope.allows_column(&source, reader.schema(), &name, field),
                    rules,
                    &query,
                    phase,
                    search.request.mode != batch::Mode::Exact,
                );
                if columns.roles.is_empty() {
                    mark(coverage_label, State::Skipped);
                    continue;
                }
                let missing = columns.operands.missing_filters(&query);
                lane.missing_filters(&missing);
                if !columns.operands.can_test_filters(&query) {
                    mark(coverage_label, State::Limited);
                    continue;
                }
                let roles = columns.roles.iter().map(|(_, _, role)| *role).collect();
                search.mark_missing_roles(&mut lane, &roles);
                let spaces = mappings.native_spaces(path, schema, relation);
                let scanned =
                    columns.scan(&mut reader, &table, &query, phase, control, &exact, |col| {
                        let namespace = (col.role == Role::Id)
                            .then(|| mapping::namespace(spaces, col.name))
                            .flatten();
                        Consumer::search_batch_column(
                            &self.conn,
                            search,
                            control,
                            &mut lane,
                            None,
                            path,
                            &label,
                            col.name,
                            col.role,
                            namespace,
                            std::mem::take(&mut col.values),
                            col.checks.iter_mut().map(std::mem::take).collect(),
                            &col.rows,
                            &[],
                            &col.name_context,
                            DiskEvidence::for_table(
                                proofs.as_ref(),
                                &table,
                                &col.proofs,
                                columns.indices.get(col.index).copied(),
                            ),
                        )
                    });
                let (_, omitted) = match scanned {
                    Ok(result) => result,
                    Err(error) => {
                        if !control.stopped() {
                            mark(coverage_label, State::Failed);
                        }
                        return Err(error);
                    }
                };
                mark(
                    coverage_label,
                    if omitted > 0 || !missing.is_empty() {
                        State::Limited
                    } else {
                        State::Checked
                    },
                );
                lane.checked.extend(roles);
                lane.tables += 1;
                if omitted > 0 {
                    lane.partial = true;
                }
            }
            if lane.tables == 0 {
                lane.partial = true;
            }
            Ok(lane)
        });
        if result.is_err() && !control.stopped() && !binding.unchanged() {
            for label in &labels {
                mark(label, State::Failed);
            }
        }
        result
    }
}

fn matching_connection() -> anyhow::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("SET enable_external_access = false; SET threads = 1")?;
    Ok(conn)
}

// Completion belongs to the consumer, not the producer: every matching
// batch must have run before the end marker can confirm this phase.
struct LoadedProgress<'a> {
    ledger: &'a coverage::Ledger,
    stage: Stage,
    running: BTreeMap<u64, State>,
}

impl<'a> LoadedProgress<'a> {
    fn new(control: &'a Control, stage: Stage) -> Self {
        Self {
            ledger: &control.coverage,
            stage,
            running: BTreeMap::new(),
        }
    }

    fn begin(&mut self, id: u64, active: bool, limited: bool, changed: bool) {
        let state = if changed {
            self.running.remove(&id);
            self.ledger.invalidate(&SourceKey::Loaded(id));
            State::Failed
        } else if active {
            self.running.insert(
                id,
                if limited {
                    State::Limited
                } else {
                    State::Checked
                },
            );
            State::Running
        } else {
            State::Skipped
        };
        self.ledger.loaded(self.stage, id, state);
    }

    fn filter_limited(&mut self, id: u64) {
        self.running.remove(&id);
        self.ledger.loaded(self.stage, id, State::Limited);
    }

    fn limit(&mut self, id: u64) {
        if let Some(state) = self.running.get_mut(&id) {
            *state = State::Limited;
        }
    }

    fn finish(&mut self, id: u64) {
        if let Some(state) = self.running.remove(&id) {
            self.ledger.loaded(self.stage, id, state);
        }
    }

    fn fail(&mut self, id: u64) {
        self.running.remove(&id);
        self.ledger.loaded(self.stage, id, State::Failed);
    }

    fn fail_open(&mut self) {
        for (id, _) in std::mem::take(&mut self.running) {
            self.ledger.loaded(self.stage, id, State::Failed);
        }
    }
}

fn record_file_progress(
    progress: &mut LoadedProgress<'_>,
    id: u64,
    result: &anyhow::Result<(usize, usize)>,
) {
    match result {
        Ok((_, omitted)) => {
            if *omitted > 0 {
                progress.limit(id);
            }
            progress.finish(id);
        }
        Err(_) => progress.fail(id),
    }
}

pub(super) struct Consumer {
    rx: Receiver<Feed>,
    events: Sender<Event>,
    cx: eframe::egui::Context,
    conn: Connection,
    files: Vec<Target>,
    only_file_targets: bool,
}

impl Consumer {
    pub(super) fn new(
        rx: Receiver<Feed>,
        events: Sender<Event>,
        cx: eframe::egui::Context,
        files: Vec<Target>,
        only_file_targets: bool,
    ) -> anyhow::Result<Self> {
        let conn = matching_connection()?;
        Ok(Self {
            rx,
            events,
            cx,
            conn,
            files,
            only_file_targets,
        })
    }

    pub(super) fn stop(&self) {
        let _ = self.events.send(Event::StopFeed);
        self.cx.request_repaint();
    }

    pub(super) fn search_batch(
        &self,
        search: &batch::ColumnSearch<'_>,
        control: &Control,
        lanes: &mut [batch::Lane],
    ) -> anyhow::Result<()> {
        if !control.attach(&self.conn) {
            return Ok(());
        }
        let exact = ExactNeedles::for_batch(&self.conn, search.request);
        if !self.only_file_targets {
            // The UI can reject ASCII non-matches before cloning values,
            // but SQL on the worker decides Unicode case mappings.
            let ascii_emails = (search.request.mode.searches_exact()
                && search.request.projection().email_only)
                .then(|| exact.emails.clone())
                .flatten();
            self.events
                .send(Event::Feed(search.request.phase(), ascii_emails))?;
            self.cx.request_repaint();
        }
        let mut progress = LoadedProgress::new(control, Stage::Batch);
        let indices: BTreeMap<_, _> = lanes
            .iter()
            .enumerate()
            .filter_map(|(i, lane)| match lane.key {
                SourceKey::Loaded(id) => Some((id, i)),
                SourceKey::Native(_) => None,
            })
            .collect();
        // Complete files are read here on the worker, not by the UI.
        while !self.only_file_targets && !control.stopped() {
            match self.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Feed::End) => break,
                Ok(Feed::TableEnd { id }) => {
                    if !control.stopped() {
                        progress.finish(id);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    if !control.stopped() {
                        progress.fail_open();
                    }
                    anyhow::bail!("Loaded source stream ended early.")
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Ok(Feed::Coverage {
                    id,
                    partial,
                    covered,
                    phase_covered,
                    changed,
                    missing_details,
                    ..
                }) => {
                    let Some(&index) = indices.get(&id) else {
                        continue;
                    };
                    let lane = &mut lanes[index];
                    if !control.stopped() {
                        progress.begin(
                            id,
                            phase_covered,
                            partial || lane.partial || !missing_details.is_empty(),
                            changed,
                        );
                    }
                    if changed {
                        lane.invalidate("Source changed during the search.".into());
                    } else {
                        if search.request.has_row_filters() {
                            lane.missing_filters(&missing_details);
                            if !covered && !missing_details.is_empty() && !lane.checked.is_empty() {
                                progress.filter_limited(id);
                            }
                        }
                        if partial || !covered {
                            lane.partial = true;
                        }
                    }
                }
                Ok(Feed::Batch {
                    id,
                    path,
                    table,
                    column,
                    role,
                    namespace,
                    values,
                    checks,
                    rows,
                    anchors,
                    omitted,
                    limited,
                    ..
                }) => {
                    if omitted > 0 || limited {
                        progress.limit(id);
                    }
                    let Some(&index) = indices.get(&id) else {
                        continue;
                    };
                    let lane = &mut lanes[index];
                    if !lane.checked.contains(&role) || values.is_empty() {
                        continue;
                    }
                    let result = Self::search_batch_column(
                        &self.conn,
                        search,
                        control,
                        lane,
                        Some(id),
                        &path,
                        &table,
                        &column,
                        role,
                        namespace,
                        values,
                        checks,
                        &rows,
                        &anchors,
                        &[],
                        None,
                    );
                    if result.is_err() && !control.stopped() {
                        progress.fail(id);
                    }
                    result?;
                }
            }
        }
        for target in &self.files {
            if control.stopped() {
                break;
            }
            let Some(&index) = indices.get(&target.id) else {
                continue;
            };
            let lane = &mut lanes[index];
            let source = target.file.as_ref().expect("file target");
            let path = source.canonical();
            let query = search.request.projection();
            let missing = target.detail_columns.missing_filters(&query);
            lane.missing_filters(&missing);
            if !target.detail_columns.can_test_filters(&query) {
                if lane.checked.is_empty() {
                    progress.begin(target.id, false, true, false);
                } else {
                    progress.filter_limited(target.id);
                }
                continue;
            }
            let active = target.detail_columns.can_search(&query)
                && target
                    .columns
                    .iter()
                    .any(|(_, _, role)| query.accepts(search.request.phase(), *role));
            progress.begin(
                target.id,
                active,
                !target.detail_columns.missing(&query).is_empty(),
                false,
            );
            let scanned = scan_file(
                target,
                &query,
                search.request.phase(),
                control,
                &exact,
                search.request.mode != batch::Mode::Exact,
                |col| {
                    Self::search_batch_column(
                        &self.conn,
                        search,
                        control,
                        lane,
                        Some(target.id),
                        path,
                        &target.table,
                        col.name,
                        col.role,
                        target.spaces.get(&col.index).cloned(),
                        std::mem::take(&mut col.values),
                        col.checks.iter_mut().map(std::mem::take).collect(),
                        &col.rows,
                        &[],
                        &col.name_context,
                        DiskEvidence::for_delimited(source, &col.proofs),
                    )
                },
            );
            if !control.stopped() {
                record_file_progress(&mut progress, target.id, &scanned);
            }
            match scanned {
                Ok((_, omitted)) if omitted > 0 => {
                    lane.partial = true;
                    lane.issues
                        .push("Some values exceeded the file search limit.".into());
                }
                Ok(_) => {}
                Err(_) => lane.invalidate(FILE_INCOMPLETE.into()),
            }
        }
        Ok(())
    }

    pub(super) fn search(
        &self,
        phase: Phase,
        q: &Query<'_>,
        control: &Control,
        snapshot: &mut Snapshot,
    ) -> anyhow::Result<()> {
        if !control.attach(&self.conn) || self.events.send(Event::Feed(phase, None)).is_err() {
            return Ok(());
        }
        self.cx.request_repaint();
        let mut progress = LoadedProgress::new(control, Stage::from(phase));
        while !control.stopped() {
            match self.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Feed::End) => break,
                Ok(Feed::TableEnd { id }) => {
                    if !control.stopped() {
                        progress.finish(id);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    if !control.stopped() {
                        progress.fail_open();
                    }
                    anyhow::bail!("Loaded source stream ended early.")
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Ok(Feed::Coverage {
                    id,
                    title,
                    rows,
                    total,
                    partial,
                    covered,
                    phase_covered,
                    changed,
                    missing_details,
                }) => {
                    if changed {
                        snapshot.hits.retain(|hit| hit.tab != Some(id));
                    }
                    let changed = changed || snapshot.loaded.get(&id).is_some_and(|c| c.changed);
                    if !control.stopped() {
                        progress.begin(
                            id,
                            phase_covered,
                            partial || !missing_details.is_empty(),
                            changed,
                        );
                    }
                    let omitted = snapshot.loaded.get(&id).map_or(0, |c| c.omitted);
                    snapshot.loaded.insert(
                        id,
                        Coverage {
                            title,
                            rows,
                            total,
                            partial,
                            covered,
                            changed,
                            omitted,
                            missing_details,
                        },
                    );
                }
                Ok(Feed::Batch {
                    id,
                    path,
                    table,
                    column,
                    role,
                    namespace,
                    values,
                    checks,
                    earlier,
                    anchors,
                    rows,
                    omitted,
                    limited,
                }) => {
                    if omitted > 0 || limited {
                        progress.limit(id);
                    }
                    if let Some(coverage) = snapshot.loaded.get_mut(&id) {
                        if coverage.changed {
                            continue;
                        }
                        coverage.omitted += omitted;
                    }
                    if values.is_empty() {
                        continue;
                    }
                    let result = Self::search_column(
                        &self.conn,
                        q,
                        phase,
                        snapshot,
                        Some(id),
                        &path,
                        &table,
                        &column,
                        role,
                        namespace,
                        values,
                        checks,
                        &earlier,
                        &anchors,
                        &rows,
                        None,
                    );
                    if result.is_err() && !control.stopped() {
                        progress.fail(id);
                    }
                    result?;
                }
            }
        }
        for target in &self.files {
            if control.stopped() {
                break;
            }
            let id = target.id;
            if snapshot.loaded.get(&id).is_some_and(|c| c.changed) {
                progress.begin(id, false, false, true);
                continue;
            }
            let mut staged = Snapshot::default();
            let source = target.file.as_ref().expect("file target");
            let path = source.canonical();
            let missing_details = target.detail_columns.missing(q);
            let covered = target.detail_columns.can_search(q)
                && target.columns.iter().any(|(_, _, role)| {
                    q.accepts(Phase::Exact, *role) || q.accepts(Phase::Similar, *role)
                });
            let active = covered
                && target
                    .columns
                    .iter()
                    .any(|(_, _, role)| q.accepts(phase, *role));
            progress.begin(id, active, !missing_details.is_empty(), false);
            let (rows, total, partial, changed, omitted) = if active {
                let exact = ExactNeedles::for_lookup(q);
                let scanned = scan_file(target, q, phase, control, &exact, false, |col| {
                    Self::search_column(
                        &self.conn,
                        q,
                        phase,
                        &mut staged,
                        Some(id),
                        path,
                        &target.table,
                        col.name,
                        col.role,
                        target.spaces.get(&col.index).cloned(),
                        std::mem::take(&mut col.values),
                        col.checks.iter_mut().map(std::mem::take).collect(),
                        &col.earlier,
                        &[],
                        &col.rows,
                        DiskEvidence::for_delimited(source, &col.proofs),
                    )
                });
                if !control.stopped() {
                    record_file_progress(&mut progress, id, &scanned);
                }
                match scanned {
                    Ok((rows, omitted)) => {
                        snapshot.hits.extend(staged.hits);
                        keep_best(&mut snapshot.hits);
                        let omitted = omitted + snapshot.loaded.get(&id).map_or(0, |c| c.omitted);
                        (rows, Some(rows), omitted > 0, false, omitted)
                    }
                    Err(_) => {
                        snapshot.hits.retain(|hit| hit.tab != Some(id));
                        snapshot
                            .errors
                            .insert(format!("{}: {FILE_INCOMPLETE}", target.title));
                        (0, None, true, true, 0)
                    }
                }
            } else if let Some(previous) = snapshot.loaded.get(&id) {
                (
                    previous.rows,
                    previous.total,
                    previous.partial,
                    previous.changed,
                    previous.omitted,
                )
            } else {
                (0, None, true, false, 0)
            };
            snapshot.loaded.insert(
                id,
                Coverage {
                    title: target.title.clone(),
                    rows,
                    total,
                    partial,
                    covered,
                    changed,
                    omitted,
                    missing_details,
                },
            );
        }
        Ok(())
    }

    fn search_batch_column(
        conn: &Connection,
        search: &batch::ColumnSearch<'_>,
        control: &Control,
        lane: &mut batch::Lane,
        tab_id: Option<u64>,
        path: &std::path::Path,
        table: &str,
        column: &str,
        role: Role,
        namespace: Option<String>,
        values: Vec<Value>,
        checks: Vec<Vec<Value>>,
        rows: &[usize],
        anchors: &[Option<origin::LoadedAnchor>],
        name_context: &[(usize, RowContext)],
        disk: Option<DiskEvidence<'_>>,
    ) -> anyhow::Result<()> {
        // Use the same normalisation and bounded two-witness
        // aggregate as the native scan, with UI row indices
        // carried separately from the DuckDB slot.
        let query = search.request.projection();
        anyhow::ensure!(
            checks.len() == query.check_facets.len()
                && checks.iter().all(|list| list.len() == values.len()),
            "Lead batch filter values lost their row alignment."
        );
        let mut args = search.params(role, Some(values));
        args.extend(checks.into_iter().map(Value::List));
        let source = details::loaded_source(&query, role, &[], &mut args);
        let (found, retried) = search.with_primary_retry(control, role, |search| {
            let sql = search.query(&source, "value", role, Some("lead_slot"), false);
            let mut stmt = conn.prepare_cached(&sql)?;
            let mut found = stmt.query(params_from_iter(&args))?;
            let mut staged = Vec::new();
            while let Some(row) = found.next()? {
                staged.push(search.read_row(role, row)?);
            }
            Ok(staged)
        })?;
        if retried {
            search.mark_spelling_unchecked(lane, role);
        }
        for row in found {
            let index = row
                .locator
                .and_then(|r| usize::try_from(r).ok())
                .ok_or_else(|| anyhow::anyhow!("Unverified loaded row index"))?;
            let index = index
                .checked_sub(1)
                .ok_or_else(|| anyhow::anyhow!("Unverified loaded row index"))?;
            let scan_row = *rows
                .get(index)
                .ok_or_else(|| anyhow::anyhow!("Unverified loaded row index"))?;
            let origin = anchors
                .get(index)
                .cloned()
                .flatten()
                .map(origin::Anchor::Loaded)
                .or_else(|| disk.as_ref().and_then(|proof| proof.at(index)));
            let context = name_context
                .binary_search_by_key(&index, |(position, _)| *position)
                .ok()
                .filter(|_| origin.is_some())
                .map(|i| name_context[i].1.clone())
                .unwrap_or_default();
            search.add_to(
                lane,
                row.slot,
                row.alternate,
                row.orthographic,
                row.raw_spelling,
                Hit {
                    path: path.to_path_buf(),
                    table: table.to_owned(),
                    column: column.to_owned(),
                    role,
                    value: row.value,
                    quality: row.quality,
                    distance: row.distance,
                    alias_match: row.alias_match,
                    tab: tab_id,
                    scan_row: Some(scan_row),
                    origin,
                    context,
                    namespace: namespace.clone(),
                    rule_mask: row.rule_mask,
                },
            )?;
        }
        Ok(())
    }

    fn search_column(
        conn: &Connection,
        q: &Query<'_>,
        phase: Phase,
        snapshot: &mut Snapshot,
        tab_id: Option<u64>,
        path: &std::path::Path,
        table: &str,
        column: &str,
        role: Role,
        namespace: Option<String>,
        values: Vec<Value>,
        checks: Vec<Vec<Value>>,
        earlier: &[Vec<usize>],
        anchors: &[Option<origin::LoadedAnchor>],
        rows: &[usize],
        disk: Option<DiskEvidence<'_>>,
    ) -> anyhow::Result<()> {
        let scan = if values.len() > MAX_HITS
            && phase == Phase::Similar
            && matches!(role, Role::Company | Role::Person)
            && q.scan() == Scan::Lookup
        {
            Scan::LookupDiverseProjection
        } else {
            q.scan()
        };
        let mut params = vec![Value::Text(q.needle_for(role).to_owned()), Value::List(values)];
        params.extend(checks.into_iter().map(Value::List));
        let source = details::loaded_source(q, role, earlier, &mut params);
        let alias_param = q.alias_parameter(role, phase, &mut params);
        let sql_role = q.result_role(role);
        let sql = column_sql_with_company_aliases(
            &source,
            "value",
            sql_role,
            phase,
            Some("lead_slot"),
            false,
            scan,
            alias_param,
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        let matches = stmt.query_map(params_from_iter(params.iter()), |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get::<_, u64>(3)?,
                if q.rules.is_some() {
                    r.get::<_, u64>(5)?
                } else {
                    0
                },
                alias_param.is_some() && r.get(if q.rules.is_some() { 6 } else { 5 })?,
            ))
        })?;
        for found in matches {
            let (value, distance, quality, slot, rule_mask, alias_match) = found?;
            let index = slot.checked_sub(1).and_then(|i| usize::try_from(i).ok());
            let origin = index.and_then(|i| {
                anchors
                    .get(i)
                    .cloned()
                    .flatten()
                    .map(origin::Anchor::Loaded)
                    .or_else(|| disk.as_ref().and_then(|proof| proof.at(i)))
            });
            snapshot.hits.push(Hit {
                path: path.to_path_buf(),
                table: table.to_owned(),
                column: column.to_owned(),
                value,
                role: sql_role,
                distance,
                quality,
                alias_match,
                tab: tab_id,
                scan_row: index.and_then(|i| rows.get(i)).copied(),
                origin,
                context: RowContext::default(),
                namespace: namespace.clone(),
                rule_mask,
            });
        }
        keep_best(&mut snapshot.hits);
        Ok(())
    }
}

/// Only retained results are checked, so uniqueness proof uses bounded memory
/// without an identity index or a copy of the input. Verify against the same
/// loaded state used during search; if it changed, keep the hit but don't
/// authorize navigation. This prevents a surviving duplicate from inheriting
/// the deleted duplicate's bookmark.
pub(super) struct Proof {
    targets: Vec<(Target, Vec<Probe>)>,
    target: usize,
    row: usize,
}

struct Probe {
    hit: usize,
    column: usize,
    snippet: String,
    trim_space: bool,
    anchor: origin::LoadedAnchor,
    count: u8,
    context: RowContext,
}

impl Producer {
    pub(super) fn proof(&self, hits: &mut [Hit]) -> Option<Proof> {
        let mut targets = Vec::new();
        for target in &self.targets {
            let mut probes = Vec::new();
            for (hit, entry) in hits.iter_mut().enumerate() {
                // A verified full-file match also carries this tab ID,
                // but its bookmark must survive the in-memory proof pass.
                if entry.tab != Some(target.id)
                    || !matches!(entry.origin.as_ref(), Some(origin::Anchor::Loaded(_)))
                {
                    continue;
                }
                if let Some(origin::Anchor::Loaded(anchor)) = entry.origin.take()
                    && let Some((column, _, _)) = target
                        .columns
                        .iter()
                        .find(|(_, name, _)| name == &entry.column)
                    && target
                        .columns
                        .iter()
                        .filter(|(_, name, _)| name == &entry.column)
                        .count()
                        == 1
                {
                    probes.push(Probe {
                        hit,
                        column: *column,
                        snippet: entry.value.clone(),
                        trim_space: matches!(entry.role, Role::Email | Role::City),
                        anchor,
                        count: 0,
                        context: RowContext::default(),
                    });
                }
            }
            if !probes.is_empty() {
                targets.push((target.clone(), probes));
            }
        }
        (!targets.is_empty()).then_some(Proof {
            targets,
            target: 0,
            row: 0,
        })
    }

    fn preview_context<'a>(
        &self,
        hits: &mut [Hit],
        resolve: impl Fn(&Target) -> Option<&'a DataTable>,
        running: impl Fn() -> bool,
    ) {
        // Only retained witnesses need temporary anchors. Reuse the normal
        // uniqueness proof for the firm sort, then remove the anchors again.
        // The preview never produces a row/contact action.
        for hit in hits.iter_mut().filter(|hit| hit.origin.is_none()) {
            if let Some((id, row)) = hit.tab.zip(hit.scan_row)
                && let Some(target) = self.targets.iter().find(|t| t.id == id)
                && let Some(table) = resolve(target)
            {
                hit.origin = origin::LoadedAnchor::capture(table, row).map(origin::Anchor::Loaded);
            }
        }
        if let Some(mut proof) = self.proof(hits) {
            while running() && proof.step_from(hits, &resolve) {}
        }
        for hit in hits {
            if matches!(hit.origin, Some(origin::Anchor::Loaded(_))) {
                hit.origin = None;
            }
        }
    }
}

impl Proof {
    /// Returns true while more bounded verification work remains.
    pub(super) fn step(&mut self, tabs: &[TabState], hits: &mut [Hit]) -> bool {
        self.step_from(hits, |target| {
            let tab = tabs.iter().find(|tab| tab.id.0 == target.id)?;
            target.matches(tab).then_some(&tab.table)
        })
    }

    fn step_from<'a>(
        &mut self,
        hits: &mut [Hit],
        resolve: impl FnOnce(&Target) -> Option<&'a DataTable>,
    ) -> bool {
        let Some((target, probes)) = self.targets.get_mut(self.target) else {
            return false;
        };
        if let Some(table) = resolve(target) {
            let start = Instant::now();
            while self.row < table.row_count() {
                let row = self.row;
                self.row += 1;
                // Hash only rows whose cell could have yielded a retained hit.
                // Reuse that digest for every candidate in this row.
                let mut actual = None;
                for probe in probes.iter_mut() {
                    if probe.count < 2
                        && origin::cell_matches(
                            table,
                            row,
                            probe.column,
                            &probe.snippet,
                            probe.trim_space,
                        )
                    {
                        let found =
                            actual.get_or_insert_with(|| origin::LoadedAnchor::capture(table, row));
                        if found.as_ref() == Some(&probe.anchor) {
                            probe.count += 1;
                            if probe.count == 1 {
                                probe.context = target.context(table, row);
                            }
                        }
                    }
                }
                if start.elapsed() >= Duration::from_millis(3) {
                    return true;
                }
            }
            for probe in probes.iter_mut() {
                if probe.count == 1 {
                    hits[probe.hit].origin = Some(origin::Anchor::Loaded(probe.anchor.clone()));
                    hits[probe.hit].context = std::mem::take(&mut probe.context);
                }
            }
        }
        self.target += 1;
        self.row = 0;
        self.target < self.targets.len()
    }
}

/// The same phase boundary for streaming live tabs or frozen model inputs.
pub(super) trait SearchInput {
    fn decision_files(&self) -> Option<Vec<super::decisions::DelimitedScope>> {
        None
    }
    fn stop(&self);
    fn search(
        &self,
        phase: Phase,
        q: &Query<'_>,
        control: &Control,
        snapshot: &mut Snapshot,
    ) -> anyhow::Result<()>;
}

impl SearchInput for Consumer {
    fn decision_files(&self) -> Option<Vec<super::decisions::DelimitedScope>> {
        if !self.only_file_targets || self.files.is_empty() {
            return None;
        }
        #[cfg(unix)]
        return self.files.iter().map(Target::decision_scope).collect();
        #[cfg(not(unix))]
        None
    }

    fn stop(&self) {
        Consumer::stop(self);
    }

    fn search(
        &self,
        phase: Phase,
        q: &Query<'_>,
        control: &Control,
        snapshot: &mut Snapshot,
    ) -> anyhow::Result<()> {
        Consumer::search(self, phase, q, control, snapshot)
    }
}

fn model_item(
    conn: &Connection,
    q: &Query<'_>,
    phase: Phase,
    snapshot: &mut Snapshot,
    incomplete: &mut BTreeSet<u64>,
    item: Option<Feed>,
) -> anyhow::Result<()> {
    match item {
        Some(Feed::Coverage {
            id,
            partial,
            changed,
            ..
        }) => {
            // Ineligible roles/details are known exclusions, not unread
            // data. This includes formula outputs not yet present.
            if partial || changed {
                incomplete.insert(id);
            }
        }
        Some(Feed::Batch {
            id,
            path,
            table,
            column,
            role,
            namespace,
            values,
            checks,
            earlier,
            anchors,
            rows,
            omitted,
            limited,
        }) => {
            if omitted > 0 || limited {
                incomplete.insert(id);
            }
            if !values.is_empty() {
                Consumer::search_column(
                    conn,
                    q,
                    phase,
                    snapshot,
                    Some(id),
                    &path,
                    &table,
                    &column,
                    role,
                    namespace,
                    values,
                    checks,
                    &earlier,
                    &anchors,
                    &rows,
                    None,
                )?;
            }
        }
        Some(Feed::End) => {}
        Some(Feed::TableEnd { .. }) | None => {}
    }
    Ok(())
}

pub(super) type FrozenTables = BTreeMap<u64, Arc<DataTable>>;

pub(super) struct FrozenInput {
    conn: Connection,
    feeder: std::cell::RefCell<Producer>,
    tables: FrozenTables,
    files: Vec<Target>,
    incomplete: std::cell::RefCell<BTreeSet<u64>>,
    failed_files: std::cell::RefCell<BTreeSet<u64>>,
}

impl FrozenInput {
    pub(super) fn new(tables: FrozenTables, targets: Vec<Target>, files: Vec<Target>) -> anyhow::Result<Self> {
        let (unused, _rx) = std::sync::mpsc::sync_channel(1);
        Ok(Self {
            conn: matching_connection()?,
            feeder: std::cell::RefCell::new(Producer::new(unused, targets)),
            tables,
            files,
            incomplete: Default::default(),
            failed_files: Default::default(),
        })
    }

    pub(super) fn incomplete(&self) -> bool {
        !self.incomplete.borrow().is_empty()
    }

    pub(super) fn coverage_gaps(&self) -> Vec<(u64, String, super::import_preview::Gap)> {
        use super::import_preview::Gap;
        let incomplete = self.incomplete.borrow();
        let failed = self.failed_files.borrow();
        self.feeder.borrow().targets.iter().chain(&self.files)
            .filter(|target| incomplete.contains(&target.id))
            .map(|target| (target.id, target.title.clone(),
                if failed.contains(&target.id) { Gap::Check } else { Gap::Rows }))
            .collect()
    }

    fn search_preview_file(
        &self, target: &Target, q: &Query<'_>, phase: Phase, control: &Control, snapshot: &mut Snapshot,
    ) -> anyhow::Result<bool> {
        if !target.detail_columns.can_search(q)
            || !target.columns.iter().any(|(_, _, role)| q.accepts(phase, *role))
        {
            return Ok(true); // Known exclusion, not missing coverage.
        }
        let source = target.file.as_ref().context("missing model preview file binding")?;
        let exact = ExactNeedles::for_lookup(q);
        let mut staged = Snapshot::default();
        let (_, omitted) = scan_file(target, q, phase, control, &exact, true, |col| {
            let mut part = Snapshot::default();
            Consumer::search_column(
                &self.conn, q, phase, &mut part, Some(target.id),
                source.canonical(), &target.table, col.name, col.role,
                target.spaces.get(&col.index).cloned(),
                std::mem::take(&mut col.values),
                col.checks.iter_mut().map(std::mem::take).collect(),
                &col.earlier, &[], &col.rows, DiskEvidence::for_delimited(source, &col.proofs),
            )?;
            for hit in &mut part.hits {
                if let Some(row) = hit.scan_row
                    && hit.origin.is_some()
                    && let Ok(index) = col.rows.binary_search(&row)
                    && let Ok(context) = col.name_context.binary_search_by_key(&index, |(i, _)| *i)
                {
                    hit.context = col.name_context[context].1.clone();
                }
            }
            staged.hits.extend(part.hits);
            keep_best(&mut staged.hits);
            Ok(())
        })?;
        if omitted != 0 {
            return Ok(false);
        }
        snapshot.hits.extend(staged.hits);
        keep_best(&mut snapshot.hits);
        Ok(true)
    }

    pub(super) fn preview_context(&self, hits: &mut [Hit], control: &Control) {
        self.feeder.borrow().preview_context(
            hits,
            |target| self.tables.get(&target.id).map(Arc::as_ref),
            || !control.stopped(),
        );
    }
}

impl SearchInput for FrozenInput {
    fn search(
        &self,
        phase: Phase,
        q: &Query<'_>,
        control: &Control,
        snapshot: &mut Snapshot,
    ) -> anyhow::Result<()> {
        if !control.attach(&self.conn) {
            return Ok(());
        }
        let mut feeder = self.feeder.borrow_mut();
        let mut incomplete = self.incomplete.borrow_mut();
        feeder.begin(phase);
        while feeder.phase.is_some() && !control.stopped() {
            let item = feeder.next_from(q, true, |target| {
                self.tables.get(&target.id).map(Arc::as_ref)
            });
            model_item(&self.conn, q, phase, snapshot, &mut incomplete, item)?;
        }
        for file in &self.files {
            if control.stopped() {
                break;
            }
            match self.search_preview_file(file, q, phase, control, snapshot) {
                Ok(true) => {}
                Ok(false) => { incomplete.insert(file.id); }
                Err(_) => {
                    incomplete.insert(file.id);
                    self.failed_files.borrow_mut().insert(file.id);
                }
            }
        }
        keep_best(&mut snapshot.hits);
        Ok(())
    }

    fn stop(&self) {}
}

/// Synchronous, strictly bounded loaded-tab preview for a reviewed import.
/// It uses the same feed and SQL ranking as a real lookup but has no live
/// search worker, cache, source-file scanner or application-side effects.
pub(super) fn model_preview(
    tabs: &[TabState],
    tables: &BTreeMap<u64, DataTable>,
    targets: Vec<Target>,
    q: &Query<'_>,
    with_context: bool,
) -> anyhow::Result<(Vec<Hit>, Vec<(u64, String)>)> {
    if targets.is_empty() {
        return Ok((vec![], vec![]));
    }
    let conn = matching_connection()?;
    let (unused, _rx) = std::sync::mpsc::sync_channel(1);
    let mut feeder = Producer::new(unused, targets);
    let mut snapshot = Snapshot::default();
    let mut incomplete = BTreeSet::new();
    for stage in 0..2 {
        let phase = if stage == 0 {
            if q.rules_only || q.primary.is_some() {
                continue;
            }
            Phase::Exact
        } else if !q.similar {
            break;
        } else if q.technical_id
            && snapshot
                .hits
                .iter()
                .any(|hit| hit.role == Role::Id && hit.distance == 0)
        {
            Phase::SameName
        } else {
            Phase::Similar
        };
        feeder.begin(phase);
        while feeder.phase.is_some() {
            match feeder.next_projected(tabs, q, Some(tables)) {
                item => model_item(&conn, q, phase, &mut snapshot, &mut incomplete, item)?,
            }
        }
        keep_best(&mut snapshot.hits);
    }
    if with_context {
        feeder.preview_context(
            &mut snapshot.hits,
            |target| {
                let tab = tabs.iter().find(|tab| tab.id.0 == target.id)?;
                let table = tables.get(&target.id).unwrap_or(&tab.table);
                target.matches_projection(tab, table).then_some(table)
            },
            || true,
        );
    }
    let gaps = feeder.targets.iter().filter(|target| incomplete.contains(&target.id))
        .map(|target| (target.id, target.title.clone()))
        .collect();
    Ok((snapshot.hits, gaps))
}

#[cfg(test)]
#[path = "loaded_prefilter_tests.rs"]
mod prefilter_tests;
